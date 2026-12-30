//! Bringing files in, undoing that, and moving files between projects.

use super::*;

/// Copies external files into the project (managed storage or a folder of a
/// linked project). Never overwrites: name collisions get " (2)" suffixes.
/// Files whose content already exists in the project are skipped unless
/// `allow_duplicates`. Each copy is verified by hash before it is kept.
pub fn import(v: &Vault, project_id: &str, sources: &[PathBuf], dest_rel_dir: &str, allow_duplicates: bool) -> DbResult<Json> {
    import_op(v, project_id, sources, dest_rel_dir, allow_duplicates, false)
}

/// Copies (or, with `move_files`, moves) files into the project. A move is a
/// rename when source and project are on the same drive; otherwise the copy
/// is verified first and only then is the original sent to the Recycle Bin.
pub fn import_op(v: &Vault, project_id: &str, sources: &[PathBuf], dest_rel_dir: &str, allow_duplicates: bool, move_files: bool) -> DbResult<Json> {
    let root = projects::root_of(v, project_id)?;
    if !root.is_dir() {
        return Err(format!("Project folder {} is not reachable", root.display()));
    }
    let dest_dir = safe_join(&root, dest_rel_dir)?;
    std::fs::create_dir_all(&dest_dir).map_err(|e| format!("Cannot create {}: {e}", dest_dir.display()))?;
    let mut imported = Vec::new();
    let mut skipped = Vec::new();
    let mut errors = Vec::new();
    // expand folders
    let mut queue: Vec<(PathBuf, PathBuf)> = Vec::new();
    for s in sources {
        if s.is_dir() {
            let base = s.parent().unwrap_or(s).to_path_buf();
            let w = walk(s, &Ignore::parse(""));
            for (rel, _) in w.files {
                let src = s.join(&rel);
                let sub = rel_path(&base, &src).unwrap_or(rel.clone());
                queue.push((src, PathBuf::from(sub)));
            }
            errors.extend(w.errors);
        } else {
            queue.push((s.clone(), PathBuf::from(s.file_name().map(|x| x.to_os_string()).unwrap_or_default())));
        }
    }
    let _p = crate::progress::begin(if move_files { "Moving files" } else { "Copying files" }, queue.len() as i64);
    for (src, sub) in queue {
        crate::progress::tick();
        if src.starts_with(&root) {
            skipped.push(Json::obj().with("source", src.to_string_lossy().to_string()).with("reason", "already inside the project folder"));
            continue;
        }
        let h = match sha256_file(&src) {
            Ok(h) => h,
            Err(e) => {
                errors.push(format!("{}: {e}", src.display()));
                continue;
            }
        };
        if !allow_duplicates {
            if let Some(d) = v.db.one("SELECT rel_path FROM files WHERE project_id=? AND sha256=? AND state='present'", p![project_id, h.clone()])? {
                skipped.push(Json::obj().with("source", src.to_string_lossy().to_string()).with("reason", format!("duplicate of {}", d.s("rel_path"))));
                continue;
            }
        }
        let sub_s = sub.to_string_lossy().replace('\\', "/");
        let target_dir = match sub_s.rsplit_once('/') {
            Some((d, _)) => match safe_join(&dest_dir, d) {
                Ok(p) => p,
                Err(e) => {
                    errors.push(e);
                    continue;
                }
            },
            None => dest_dir.clone(),
        };
        if let Err(e) = std::fs::create_dir_all(&target_dir) {
            errors.push(format!("{}: {e}", target_dir.display()));
            continue;
        }
        let name = src.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file".into());
        let dest = unique_dest(&target_dir, &name);
        if move_files && std::fs::rename(&src, &dest).is_ok() {
            imported.push(
                Json::obj()
                    .with("source", src.to_string_lossy().to_string())
                    .with("path", rel_path(&root, &dest).unwrap_or_default())
                    .with("sha256", h)
                    .with("moved", true),
            );
            continue;
        }
        let tmp = target_dir.join(format!(".pv-tmp-{}", &new_id()[..8]));
        let res = std::fs::copy(&src, &tmp).map_err(|e| e.to_string()).and_then(|_| {
            let h2 = sha256_file(&tmp).map_err(|e| e.to_string())?;
            if h2 != h {
                return Err("verification failed (source changed during copy?)".into());
            }
            if dest.exists() {
                return Err("destination appeared during copy".into());
            }
            std::fs::rename(&tmp, &dest).map_err(|e| e.to_string())
        });
        if let Err(e) = res {
            let _ = std::fs::remove_file(&tmp);
            errors.push(format!("{}: {e}", src.display()));
            continue;
        }
        let mut item = Json::obj().with("source", src.to_string_lossy().to_string()).with("path", rel_path(&root, &dest).unwrap_or_default()).with("sha256", h);
        if move_files {
            // the verified copy is in place; now retire the original
            match to_recycle_bin(&src) {
                Ok(()) => item.set("moved", true),
                Err(e) => errors.push(format!("{}: copied, but the original could not be removed ({e})", src.display())),
            }
        }
        imported.push(item);
    }
    let n = imported.len();
    let scan_rep = scan(v, project_id)?;
    let mut batch_id = Json::Null;
    if n > 0 {
        let id = new_id();
        v.db.exec(
            "INSERT INTO import_batches(id,project_id,dest_dir,files_json,created_at) VALUES (?,?,?,?,?)",
            p![id.clone(), project_id, dest_rel_dir, Json::Arr(imported.clone()).to_string(), now_ms()],
        )?;
        let verb = if move_files { "Moved" } else { "Imported" };
        timeline::add(v, project_id, "import", &format!("{verb} {n} file{} in", if n == 1 { "" } else { "s" }), &format!("into /{}", dest_rel_dir.trim_matches('/')), Some(("import", &id)), false)?;
        batch_id = Json::from(id);
    }
    Ok(Json::obj()
        .with("batchId", batch_id)
        .with("imported", Json::Arr(imported))
        .with("skipped", Json::Arr(skipped))
        .with("errors", Json::Arr(errors.into_iter().map(Json::from).collect()))
        .with("scan", scan_rep.json()))
}

/// Dry run of an import: what would be copied where, with conflicts.
/// Nothing on disk changes.
/// Dropped .zip files, unpacked (to a temporary folder named after the zip)
/// so their contents can be imported like a dropped folder. Other paths pass
/// through. The same zip is unpacked once and reused (preview, then import);
/// old unpacked copies are cleaned up.
pub fn expand_zips(v: &Vault, sources: &[PathBuf]) -> DbResult<Vec<PathBuf>> {
    let base = v.data_dir.join("tmp").join("unzip");
    let mut out = Vec::new();
    for src in sources {
        let is_zip = src.is_file() && src.extension().map(|e| e.eq_ignore_ascii_case("zip")).unwrap_or(false);
        if !is_zip {
            out.push(src.clone());
            continue;
        }
        let m = std::fs::metadata(src).map_err(|e| format!("{}: {e}", src.display()))?;
        let mt = m.modified().map(crate::util::system_time_ms).unwrap_or(0);
        let key = &crate::util::sha256_bytes(format!("{}|{}|{mt}", src.display(), m.len()).as_bytes())[..16];
        let stem = src.file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "zip".into());
        let dir = base.join(key);
        let dest = dir.join(&stem);
        if !dir.join(".done").exists() {
            // tidy up copies from earlier drops (a day old)
            if let Ok(rd) = std::fs::read_dir(&base) {
                for e in rd.flatten() {
                    let old = e.metadata().and_then(|m| m.modified()).map(|t| now_ms() - crate::util::system_time_ms(t) > 86_400_000).unwrap_or(false);
                    if old {
                        let _ = std::fs::remove_dir_all(e.path());
                    }
                }
            }
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
            let mut a = crate::zip::Archive::open(src).map_err(|e| format!("{}: {e}", src.display()))?;
            let entries: Vec<_> = a.entries.iter().filter(|e| !e.name.ends_with('/') && !e.name.starts_with("__MACOSX/")).cloned().collect();
            let _p = crate::progress::begin("Unpacking the zip", entries.len() as i64);
            for e in &entries {
                crate::progress::tick();
                // never outside the folder ("zip slip")
                let to = safe_join(&dest, &e.name.replace('\\', "/")).map_err(|_| format!("{} has an unsafe path inside: {}", src.display(), e.name))?;
                let data = a.read(e, 4 << 30).map_err(|err| format!("{}: {err}", e.name))?;
                if let Some(d) = to.parent() {
                    std::fs::create_dir_all(d).map_err(|err| err.to_string())?;
                }
                std::fs::write(&to, data).map_err(|err| format!("{}: {err}", e.name))?;
            }
            std::fs::write(dir.join(".done"), b"").map_err(|e| e.to_string())?;
        }
        out.push(dest);
    }
    Ok(out)
}

pub fn import_preview(v: &Vault, project_id: &str, sources: &[PathBuf], dest_rel_dir: &str) -> DbResult<Json> {
    let pr = v.db.one("SELECT name, root_path, mode FROM projects WHERE id=?", p![project_id])?.ok_or("Project not found")?;
    let root = PathBuf::from(pr.s("root_path"));
    if !root.is_dir() {
        return Err(format!("Project folder {} is not reachable", root.display()));
    }
    let dest_dir = safe_join(&root, dest_rel_dir)?;
    let _p = crate::progress::begin("Checking the dropped files", 0);
    let mut items = Vec::new();
    let mut planned: HashSet<PathBuf> = HashSet::new();
    let mut add = |src: PathBuf, sub: String, items: &mut Vec<Json>| -> DbResult<()> {
        let mut status = "copy";
        let mut detail = String::new();
        if src.starts_with(&root) {
            status = "skip";
            detail = "already inside this project's folder".into();
        }
        crate::progress::tick();
        // "identical to" needs the content, but only a same-size file can be
        // identical: read it only then (a big drop opens in seconds, not minutes)
        let size = std::fs::metadata(&src).map(|m| m.len() as i64);
        if status == "copy" && size.is_err() {
            status = "error";
            detail = "can't be read".into();
        }
        let maybe_dup = status == "copy" && size.as_ref().is_ok_and(|n| v.db.one("SELECT 1 FROM files WHERE project_id=? AND size=? AND state='present' LIMIT 1", p![project_id, *n]).ok().flatten().is_some());
        let h = if maybe_dup { sha256_file(&src).ok() } else { None };
        if let (Some(h), "copy") = (&h, status) {
            if let Some(d) = v.db.one("SELECT rel_path FROM files WHERE project_id=? AND sha256=? AND state='present'", p![project_id, h.clone()])? {
                status = "skip";
                detail = format!("identical to {}", d.s("rel_path"));
            }
        }
        let mut dest_rel = String::new();
        if status == "copy" {
            let target_dir = match sub.rsplit_once('/') { Some((d, _)) => safe_join(&dest_dir, d)?, None => dest_dir.clone() };
            let name = src.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let mut dest = target_dir.join(&name);
            if dest.exists() || planned.contains(&dest) {
                let mut n = 2;
                let (stem, ext) = match name.rfind('.') { Some(i) if i > 0 => (name[..i].to_string(), name[i..].to_string()), _ => (name.clone(), String::new()) };
                while dest.exists() || planned.contains(&dest) {
                    dest = target_dir.join(format!("{stem} ({n}){ext}"));
                    n += 1;
                }
                status = "rename";
                detail = format!("“{name}” already exists there; the copy will be named “{}”", dest.file_name().unwrap().to_string_lossy());
            }
            planned.insert(dest.clone());
            dest_rel = rel_path(&root, &dest).unwrap_or_default();
        }
        items.push(Json::obj().with("source", src.to_string_lossy().to_string()).with("dest", dest_rel).with("status", status).with("detail", detail));
        Ok(())
    };
    for s in sources {
        if s.is_dir() {
            let base = s.parent().unwrap_or(s).to_path_buf();
            for (rel, _) in walk(s, &Ignore::parse("")).files {
                let src = s.join(&rel);
                let sub = rel_path(&base, &src).unwrap_or(rel.clone());
                add(src, sub, &mut items)?;
            }
        } else if s.is_file() {
            let name = s.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            add(s.clone(), name, &mut items)?;
        } else {
            items.push(Json::obj().with("source", s.to_string_lossy().to_string()).with("dest", "").with("status", "error").with("detail", "not found"));
        }
    }
    Ok(Json::obj()
        .with("projectName", pr.s("name"))
        .with("mode", pr.s("mode"))
        .with("destDir", dest_rel_dir.trim_matches('/'))
        .with("destAbs", projects::display_path(&dest_dir))
        .with("root", projects::display_path(&root))
        .with("fileCount", v.db.scalar_i64("SELECT count(*) FROM files WHERE project_id=? AND state='present'", p![project_id])?)
        .with("operation", "copy")
        .with("items", Json::Arr(items)))
}

pub fn import_batches(v: &Vault, project_id: &str) -> DbResult<Json> {
    Ok(Json::Arr(
        v.db.query("SELECT * FROM import_batches WHERE project_id=? ORDER BY created_at DESC LIMIT 50", p![project_id])?
            .iter()
            .map(|r| {
                Json::obj()
                    .with("id", r.s("id"))
                    .with("destDir", r.s("dest_dir"))
                    .with("files", Json::parse(&r.s("files_json")).unwrap_or(Json::Arr(vec![])))
                    .with("at", r.i("created_at"))
                    .with("undoneAt", r.oi("undone_at"))
            })
            .collect(),
    ))
}

/// Undo an import: removes only the copies that import created, and only if
/// they are byte-for-byte unchanged since (hash check). Anything edited since,
/// or not created by the import, is left alone and reported.
pub fn undo_import(v: &Vault, batch_id: &str) -> DbResult<Json> {
    let b = v.db.one("SELECT * FROM import_batches WHERE id=?", p![batch_id])?.ok_or("Import not found")?;
    if b.oi("undone_at").is_some() {
        return Err("This import was already undone".into());
    }
    let pid = b.s("project_id");
    let root = projects::root_of(v, &pid)?;
    let list = Json::parse(&b.s("files_json")).unwrap_or(Json::Arr(vec![]));
    let mut removed = Vec::new();
    let mut kept = Vec::new();
    for it in list.as_arr().cloned().unwrap_or_default() {
        let rel = it.str_of("path").unwrap_or_default();
        let sha = it.str_of("sha256").unwrap_or_default();
        let path = safe_join(&root, &rel)?;
        if !path.exists() {
            kept.push(Json::obj().with("path", rel).with("reason", "already gone"));
            continue;
        }
        if sha256_file(&path).ok().as_deref() != Some(sha.as_str()) {
            kept.push(Json::obj().with("path", rel).with("reason", "changed since the import, kept"));
            continue;
        }
        if it.get("moved").and_then(|x| x.as_bool()).unwrap_or(false) {
            // put it back where it was; never overwrite something that's there now
            let src = PathBuf::from(it.str_of("source").unwrap_or_default());
            if src.exists() {
                kept.push(Json::obj().with("path", rel).with("reason", format!("{} exists again, kept both", src.display())));
                continue;
            }
            let back = (|| -> Result<(), String> {
                if let Some(parent) = src.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                if std::fs::rename(&path, &src).is_ok() {
                    return Ok(());
                }
                std::fs::copy(&path, &src).map_err(|e| e.to_string())?;
                if sha256_file(&src).ok().as_deref() != Some(sha.as_str()) {
                    let _ = std::fs::remove_file(&src);
                    return Err("verification failed".into());
                }
                std::fs::remove_file(&path).map_err(|e| e.to_string())
            })();
            match back {
                Ok(()) => {
                    if let Some(r) = v.db.one("SELECT id FROM files WHERE project_id=? AND rel_path=?", p![pid.clone(), rel.clone()])? {
                        search::unindex(v, "file", &r.s("id"))?;
                        v.db.exec("DELETE FROM files WHERE id=?", p![r.s("id")])?;
                    }
                    removed.push(Json::from(rel));
                }
                Err(e) => kept.push(Json::obj().with("path", rel).with("reason", format!("could not move back: {e}"))),
            }
            continue;
        }
        match to_recycle_bin(&path) {
            Ok(()) => {
                if let Some(r) = v.db.one("SELECT id FROM files WHERE project_id=? AND rel_path=?", p![pid.clone(), rel.clone()])? {
                    search::unindex(v, "file", &r.s("id"))?;
                    v.db.exec("DELETE FROM files WHERE id=?", p![r.s("id")])?;
                }
                removed.push(Json::from(rel));
            }
            Err(e) => kept.push(Json::obj().with("path", rel).with("reason", format!("could not remove: {e}"))),
        }
    }
    v.db.exec("UPDATE import_batches SET undone_at=? WHERE id=?", p![now_ms(), batch_id])?;
    timeline::add(v, &pid, "import", &format!("Undid import ({} removed, {} kept)", removed.len(), kept.len()), "", None, false)?;
    scan(v, &pid)?;
    Ok(Json::obj().with("removed", Json::Arr(removed)).with("kept", Json::Arr(kept)))
}

/// Moves files to another project: copies (verified) into the target folder,
/// carries over notes, tags and stored versions, then sends the original to
/// the Recycle Bin. Links to other items stay behind (links are per project).
pub fn move_to_project(v: &Vault, file_ids: &[String], target_pid: &str, dest_rel_dir: &str) -> DbResult<Json> {
    let troot = projects::root_of(v, target_pid)?;
    if !troot.is_dir() {
        return Err("The target project's folder is not reachable".into());
    }
    let tdir = safe_join(&troot, dest_rel_dir)?;
    std::fs::create_dir_all(&tdir).map_err(|e| e.to_string())?;
    let mut moved = Vec::new();
    let mut errors = Vec::new();
    let mut sources = HashSet::new();
    for fid in file_ids {
        let res = (|| -> DbResult<String> {
            let f = v.db.one("SELECT * FROM files WHERE id=?", p![fid.clone()])?.ok_or("File not found")?;
            if f.s("project_id") == target_pid {
                return Err(format!("{} is already in that project", f.s("rel_path")));
            }
            if f.s("state") != "present" {
                return Err(format!("{} is not on disk", f.s("rel_path")));
            }
            let sroot = projects::root_of(v, &f.s("project_id"))?;
            let src = safe_join(&sroot, &f.s("rel_path"))?;
            let sha = sha256_file(&src).map_err(|e| e.to_string())?;
            let dest = unique_dest(&tdir, &f.s("name"));
            let tmp = tdir.join(format!(".pv-tmp-{}", &new_id()[..8]));
            std::fs::copy(&src, &tmp).map_err(|e| e.to_string())?;
            if sha256_file(&tmp).ok().as_deref() != Some(sha.as_str()) {
                let _ = std::fs::remove_file(&tmp);
                return Err("copy verification failed".into());
            }
            std::fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;
            let new_rel = rel_path(&troot, &dest).unwrap_or_default();
            // move the identity: same file id, new project + path (keeps notes, tags, versions)
            to_recycle_bin(&src).map_err(|e| {
                let _ = std::fs::remove_file(&dest);
                format!("the original couldn't be moved to the Recycle Bin ({e}); the move was cancelled")
            })?;
            v.db.tx(|db| {
                db.exec("DELETE FROM links WHERE (a_type='file' AND a_id=?) OR (b_type='file' AND b_id=?)", p![fid.clone(), fid.clone()])?;
                db.exec("DELETE FROM reconcile_reviews WHERE missing_file_id=? OR candidate_file_id=?", p![fid.clone(), fid.clone()])?;
                let ext = extension_of(&new_rel);
                db.exec(
                    "UPDATE files SET project_id=?, rel_path=?, name=?, ext=?, kind=?, sha256=?, state='present' WHERE id=?",
                    p![target_pid, new_rel.clone(), file_name_of(&new_rel), ext.clone(), classify(&ext), sha.clone(), fid.clone()],
                )?;
                db.exec("UPDATE file_versions SET project_id=? WHERE file_id=?", p![target_pid, fid.clone()])?;
                db.exec("UPDATE file_events SET project_id=? WHERE file_id=?", p![target_pid, fid.clone()])?;
                Ok(())
            })?;
            event(v, target_pid, fid, "moved", &format!("Moved here from another project ({})", f.s("rel_path")), Some(&sha))?;
            timeline::add(v, &f.s("project_id"), "files", &format!("Moved {} to another project", f.s("rel_path")), "", None, false)?;
            sources.insert(f.s("project_id"));
            search::index_file(v, fid)?;
            for r in v.db.query("SELECT id FROM file_versions WHERE file_id=?", p![fid.clone()])? {
                crate::versions::index_backup(v, &r.s("id"))?;
            }
            Ok(new_rel)
        })();
        match res {
            Ok(p) => moved.push(Json::from(p)),
            Err(e) => errors.push(Json::from(e)),
        }
    }
    if !moved.is_empty() {
        timeline::add(v, target_pid, "files", &format!("Received {} file(s) from another project", moved.len()), "", None, false)?;
    }
    for s in &sources {
        scan(v, s)?;
    }
    scan(v, target_pid)?;
    Ok(Json::obj().with("moved", Json::Arr(moved)).with("errors", Json::Arr(errors)))
}
