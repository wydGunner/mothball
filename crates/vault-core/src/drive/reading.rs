//! Reading, checking and restoring what is on the backup drive.

use super::*;

/// Backups on the drive (newest first). `dest` defaults to the configured one.
pub fn runs(v: &Vault, dest: Option<&Path>) -> DbResult<Json> {
    let dest = match dest {
        Some(d) => d.to_path_buf(),
        None => PathBuf::from(settings(v)?.str_of("dest").unwrap_or_default()),
    };
    let root = root_of(&dest);
    if !dest.is_dir() {
        return Err("The backup drive isn't connected".into());
    }
    let me = vault_id(v)?;
    let keep = settings(v)?.get("keep").and_then(|x| x.as_i64()).unwrap_or(30).max(1) as usize;
    let all = list_runs_in(&root);
    let mine: Vec<&RunInfo> = all.iter().filter(|r| r.summary.str_of("vaultId").as_deref() == Some(me.as_str())).collect();
    let why: HashMap<&str, &str> = mine.iter().zip(retained(&mine, keep)).filter_map(|(r, w)| Some((r.id.as_str(), w?))).collect();
    let list: Vec<Json> = all
        .iter()
        .map(|r| {
            let mine = r.summary.str_of("vaultId").as_deref() == Some(me.as_str());
            let mut j = r.summary.clone();
            j.set("id", r.id.as_str());
            j.set("mine", mine);
            j.set("status", r.summary.str_of("status").unwrap_or_else(|| (if run_complete(&r.summary) { "complete" } else { "warnings" }).into()));
            if let Some(w) = why.get(r.id.as_str()).filter(|w| **w != "newest") {
                j.set("keptBecause", *w);
            }
            j
        })
        .collect();
    Ok(Json::obj().with("root", projects::display_path(&root)).with("runs", Json::Arr(list)))
}

fn run_dir(dest: &Path, run_id: &str) -> DbResult<PathBuf> {
    if run_id.is_empty() || run_id.contains(['/', '\\']) || run_id.starts_with('.') {
        return Err("invalid backup".into());
    }
    let d = root_of(dest).join("runs").join(run_id);
    if !d.join("manifest.json").is_file() {
        return Err("That backup isn't on the drive (disconnected, or removed as an old backup)".into());
    }
    Ok(d)
}

fn dest_of(v: &Vault, a: Option<&Path>) -> DbResult<PathBuf> {
    Ok(match a {
        Some(d) => d.to_path_buf(),
        None => PathBuf::from(settings(v)?.str_of("dest").unwrap_or_default()),
    })
}

pub(super) fn project_in(m: &Json, project_id: &str) -> DbResult<Json> {
    m.get("projects")
        .and_then(|x| x.as_arr())
        .and_then(|a| a.iter().find(|p| p.str_of("id").as_deref() == Some(project_id)).cloned())
        .ok_or_else(|| "That project isn't in this backup".to_string())
}

fn target_root(v: &Vault, pj: &Json) -> DbResult<PathBuf> {
    Ok(match v.db.one("SELECT root_path FROM projects WHERE id=?", p![pj.str_of("id").unwrap_or_default()])? {
        Some(r) => PathBuf::from(r.s("root_path")),
        None => PathBuf::from(pj.str_of("root").unwrap_or_default()),
    })
}

/// Whether the file at `target` already has `sha` — using the scan's record
/// when size and time still match, to avoid reading big files.
fn same_as(v: &Vault, project_id: &str, rel: &str, target: &Path, sha: &str) -> bool {
    let Ok(m) = std::fs::metadata(target) else { return false };
    if let Ok(Some(r)) = v.db.one("SELECT sha256, size, mtime FROM files WHERE project_id=? AND rel_path=? AND state='present'", p![project_id, rel]) {
        let mt = m.modified().map(crate::util::system_time_ms).unwrap_or(0);
        if r.i("size") == m.len() as i64 && r.i("mtime") == mt && r.os("sha256").is_some() {
            return r.os("sha256").as_deref() == Some(sha);
        }
    }
    hash_file(target).ok().as_deref() == Some(sha)
}

/// What restoring one project from a backup would do.
pub fn restore_preview(v: &Vault, dest: Option<&Path>, run_id: &str, project_id: &str) -> DbResult<Json> {
    let dir = run_dir(&dest_of(v, dest)?, run_id)?;
    let m = read_manifest(&dir)?;
    let pj = project_in(&m, project_id)?;
    let root = target_root(v, &pj)?;
    let (from, store) = (root_of(&dest_of(v, dest)?), versions::storage_root(v));
    let (mut recreate, mut differs, mut same, mut no_copy) = (0, 0, 0, 0);
    let mut items = Vec::new();
    for (rel, sha, size, _) in manifest_files(&pj) {
        let Ok(t) = safe_join(&root, &rel) else { continue };
        let state = if !crate::util::there(&t).unwrap_or(true) {
            recreate += 1;
            "recreate"
        } else if same_as(v, project_id, &rel, &t, &sha) {
            same += 1;
            "same"
        } else {
            differs += 1;
            "differs"
        };
        let gone = state != "same" && !have_object(&from, &sha, size) && !have_object(&store, &sha, size);
        if gone {
            no_copy += 1;
        }
        if state != "same" && items.len() < 500 {
            items.push(Json::obj().with("path", rel).with("state", state).with("size", size).with("noCopy", gone));
        }
    }
    Ok(Json::obj()
        .with("root", projects::display_path(&root))
        .with("rootExists", root.is_dir())
        .with("recreate", recreate)
        .with("differs", differs)
        .with("same", same)
        .with("noCopy", no_copy)
        .with("items", Json::Arr(items))
        .with("at", pj.get("at").cloned().unwrap_or(Json::Null)))
}

/// Writes object `sha` to `target` (checked), via a temp file. If the backup's
/// copy is missing or damaged, the same content from this PC's own history
/// (`local`) will do.
fn write_from(root: &Path, local: &Path, sha: &str, target: &Path) -> Result<i64, String> {
    let dir = target.parent().ok_or("bad path")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("can't create the folder: {e}"))?;
    let tmp = dir.join(format!(".pv-tmp-{}", &new_id()[..8]));
    let src = obj_path(root, sha);
    let mut got = if src.is_file() { copy_verified(&src, &tmp, sha) } else { Err(CopyErr::Src(std::io::ErrorKind::NotFound.into())) };
    if matches!(got, Err(CopyErr::Changed | CopyErr::Src(_))) {
        if let Ok(n) = copy_verified(&obj_path(local, sha), &tmp, sha) {
            got = Ok(n);
        }
    }
    match got {
        Ok(n) => {
            std::fs::rename(&tmp, target).map_err(|e| {
                let _ = std::fs::remove_file(&tmp);
                format!("couldn't write it (open in another program?): {e}")
            })?;
            Ok(n)
        }
        Err(CopyErr::Changed) => Err("its copy on the backup drive is damaged".into()),
        Err(CopyErr::Src(e)) if e.kind() == std::io::ErrorKind::NotFound => Err("its copy is missing from the backup drive".into()),
        Err(CopyErr::Src(e)) => Err(format!("couldn't read it from the backup drive: {e}")),
        Err(CopyErr::Dst(e)) => Err(format!("couldn't write it: {e}")),
    }
}

/// Restores one project's files from a backup. Missing files are recreated;
/// different ones are replaced only with `overwrite`, after keeping the
/// current content (as a version, or beside it if Mothball has no record of
/// the file). Nothing is deleted.
pub fn restore_project(w: With, dest: Option<&Path>, run_id: &str, project_id: &str, overwrite: bool, progress: Progress) -> DbResult<Json> {
    let dest = with(w, |v| dest_of(v, dest))?;
    let dir = run_dir(&dest, run_id)?;
    let root = root_of(&dest);
    let m = read_manifest(&dir)?;
    let pj = project_in(&m, project_id)?;
    let (target, tracked, store) = with(w, |v| Ok((target_root(v, &pj)?, v.db.one("SELECT id FROM projects WHERE id=?", p![project_id])?.is_some(), versions::storage_root(v))))?;
    let files = manifest_files(&pj);
    let (mut restored, mut kept, mut errors) = (0i64, 0i64, Vec::new());

    // look first, write second: what changes, and does it fit?
    let mut todo = Vec::new();
    let mut need = 0u64;
    for (i, (rel, sha, size, _)) in files.iter().enumerate() {
        if i % 32 == 0 {
            progress("Comparing files", i as i64, files.len() as i64, 0);
        }
        let looked = safe_join(&target, rel).and_then(|t| {
            let exists = crate::util::there(&t)?;
            let same = exists && with(w, |v| Ok(same_as(v, project_id, rel, &t, sha))).unwrap_or(false);
            Ok((t, exists, same))
        });
        match looked {
            Ok((_, _, true)) => {}
            Ok((_, true, _)) if !overwrite => kept += 1,
            Ok((t, _, _)) => {
                need += (*size).max(0) as u64;
                todo.push((rel, sha, t));
            }
            Err(e) => errors.push(Json::from(format!("{rel}: {e}"))),
        }
    }
    check_space(&[(target.clone(), need)])?;
    std::fs::create_dir_all(&target).map_err(|e| format!("The project folder {} can't be created: {e}", projects::display_path(&target)))?;

    let mut aside = Vec::new();
    for (i, (rel, sha, t)) in todo.iter().enumerate() {
        if i % 32 == 0 {
            progress("Restoring files", i as i64, todo.len() as i64, 0);
        }
        let res = (|| -> Result<(), String> {
            if crate::util::there(t)? {
                if let Some(p) = with(w, |v| versions::keep_before_replace(v, project_id, rel, t))? {
                    aside.push(Json::from(projects::display_path(&p)));
                }
            }
            write_from(&root, &store, sha, t).map(|_| ())
        })();
        match res {
            Ok(()) => restored += 1,
            Err(e) => errors.push(Json::from(format!("{rel}: {e}"))),
        }
    }
    let at = pj.get("at").and_then(|x| x.as_i64()).unwrap_or(0);
    if tracked {
        // the files are already back: a scan that fails is worth a line, not an error
        if let Err(e) = with(w, |v| crate::files::scan(v, project_id).map(|_| ())) {
            errors.push(Json::from(format!("The files were restored, but the project couldn't be rescanned: {e}")));
        }
        with(w, |v| {
            crate::timeline::add(
                v,
                project_id,
                "backup",
                "Restored project files from the backup drive",
                &format!("Backup from {}: {restored} restored, {kept} left as they are", iso_utc(at)),
                None,
                false,
            )
        })?;
    }
    Ok(Json::obj()
        .with("ok", errors.is_empty())
        .with("kind", "restoreProject")
        .with("project", pj.str_of("name").unwrap_or_default())
        .with("restored", restored)
        .with("keptDifferent", kept)
        .with("setAside", Json::Arr(aside))
        .with("errorCount", errors.len())
        .with("errors", Json::Arr(errors))
        .with("root", projects::display_path(&target)))
}

fn remap(p: &str, from: &Path, to: &Path) -> Option<String> {
    let rest = Path::new(p).strip_prefix(from).ok()?;
    Some(to.join(rest).to_string_lossy().to_string())
}

/// Restores everything from a backup — for a new PC, or after losing the
/// drive Mothball was on. Copies the file history into this PC's store,
/// recreates project files that are missing (never overwrites), and stages
/// the backup's database to replace the current one at the next start (the
/// current one is kept in backups/).
pub fn restore_all(w: With, dest: Option<&Path>, run_id: &str, progress: Progress) -> DbResult<Json> {
    let dest = with(w, |v| dest_of(v, dest))?;
    let dir = run_dir(&dest, run_id)?;
    let root = root_of(&dest);
    let m = read_manifest(&dir)?;
    if m.get("schemaVersion").and_then(|x| x.as_i64()).unwrap_or(0) > schema::latest_version() {
        return Err("This backup was made by a newer version of Mothball. Update the app first.".into());
    }
    if crate::backup::database_ok(&dir.join("vault.db")).is_err() {
        return Err("The database in this backup failed its check, so nothing was changed.".into());
    }
    let (data_dir, store, managed) = with(w, |v| Ok((v.data_dir.clone(), versions::storage_root(v), crate::storage::root(v))))?;
    // where things go on this PC
    let old_data = PathBuf::from(m.str_of("dataDir").unwrap_or_default());
    let old_managed = PathBuf::from(m.str_of("managedRoot").unwrap_or_default());
    let place = |root: &str| -> String {
        if !old_managed.as_os_str().is_empty() && !old_managed.is_dir() {
            if let Some(p) = remap(root, &old_managed, &managed) {
                return p;
            }
        }
        if !old_data.as_os_str().is_empty() && old_data != data_dir {
            if let Some(p) = remap(root, &old_data, &data_dir) {
                return p;
            }
        }
        root.to_string()
    };

    // file history
    let objs = std::fs::read_to_string(dir.join("objects.txt")).map_err(|e| format!("This backup can't be read: {e}"))?;
    let list: Vec<&str> = objs.lines().filter_map(|l| l.split(' ').next()).filter(|s| valid_sha(s)).collect();

    // does it all fit?
    let mut needs = vec![(data_dir.clone(), std::fs::metadata(dir.join("vault.db")).map(|m| m.len()).unwrap_or(0))];
    for sha in &list {
        if !obj_path(&store, sha).exists() {
            needs.push((store.clone(), std::fs::metadata(obj_path(&root, sha)).map(|m| m.len()).unwrap_or(0)));
        }
    }
    for pj in m.get("projects").and_then(|x| x.as_arr()).cloned().unwrap_or_default() {
        let to = PathBuf::from(place(&pj.str_of("root").unwrap_or_default()));
        let n: u64 = manifest_files(&pj).iter().filter(|f| safe_join(&to, &f.0).map(|t| !t.exists()).unwrap_or(false)).map(|f| f.2.max(0) as u64).sum();
        needs.push((to, n));
    }
    check_space(&needs)?;
    std::fs::create_dir_all(store.join("objects")).map_err(|e| e.to_string())?;

    // every failure is counted; the first ones are listed
    let mut errors: Vec<Json> = Vec::new();
    let mut error_count = 0i64;
    let mut fail = |errors: &mut Vec<Json>, e: String| {
        error_count += 1;
        if errors.len() < ISSUES_SHOWN {
            errors.push(Json::from(e));
        }
    };
    let mut bytes = 0;
    for (i, sha) in list.iter().enumerate() {
        if i % 64 == 0 {
            progress("Restoring file history", i as i64, list.len() as i64, bytes);
        }
        let to = obj_path(&store, sha);
        if to.exists() {
            if hash_file(&to).ok().as_deref() == Some(*sha) {
                continue;
            }
            // this PC's copy is damaged: replace it, but only with a good one
            if hash_file(&obj_path(&root, sha)).ok().as_deref() != Some(*sha) {
                fail(&mut errors, format!("history item {}: damaged here and on the backup drive", &sha[..12]));
                continue;
            }
            let _ = std::fs::remove_file(&to);
        }
        match copy_verified(&obj_path(&root, sha), &to, sha) {
            Ok(n) => bytes += n,
            Err(CopyErr::Dst(e)) => return Err(format!("Couldn't write to {}: {e}", projects::display_path(&store))),
            Err(_) => fail(&mut errors, format!("history item {}: missing or damaged on the backup drive", &sha[..12])),
        }
    }
    for sub in ["history", "snapshots"] {
        for (rel, why) in mirror_dir(&root.join("store").join(sub), &store.join(sub), &store).map_err(|e| e.to_string())?.2 {
            fail(&mut errors, format!("{sub} details {rel}: {why}"));
        }
    }
    for (rel, why) in mirror_dir(&root.join("pictures"), &data_dir.join("pictures"), &data_dir).map_err(|e| e.to_string())?.2 {
        fail(&mut errors, format!("picture {rel}: {why}"));
    }

    // project files: only missing ones
    let pjs = m.get("projects").and_then(|x| x.as_arr()).cloned().unwrap_or_default();
    let total: i64 = pjs.iter().map(|p| manifest_files(p).len() as i64).sum();
    let (mut done, mut restored, mut kept) = (0i64, 0i64, 0i64);
    let mut moved: Vec<(String, String)> = Vec::new();
    for pj in &pjs {
        let name = pj.str_of("name").unwrap_or_default();
        let old_root = pj.str_of("root").unwrap_or_default();
        let new_root = place(&old_root);
        if new_root != old_root {
            moved.push((pj.str_of("id").unwrap_or_default(), new_root.clone()));
        }
        let target = PathBuf::from(&new_root);
        let files = manifest_files(pj);
        if let Err(e) = std::fs::create_dir_all(&target) {
            fail(&mut errors, format!("{name}: the folder {} can't be created ({e}). Restore this project later from Settings", projects::display_path(&target)));
            done += files.len() as i64;
            continue;
        }
        for (rel, sha, _, _) in files {
            done += 1;
            if done % 32 == 0 {
                progress("Restoring project files", done, total, bytes);
            }
            let looked = safe_join(&target, &rel).and_then(|t| crate::util::there(&t).map(|x| (t, x)));
            let t = match looked {
                Ok((t, false)) => t,
                Ok((t, true)) => {
                    let id = pj.str_of("id").unwrap_or_default();
                    if !with(w, |v| Ok(same_as(v, &id, &rel, &t, &sha))).unwrap_or(true) {
                        kept += 1;
                    }
                    continue;
                }
                Err(e) => {
                    fail(&mut errors, format!("{name}/{rel}: {e}"));
                    continue;
                }
            };
            match write_from(&root, &store, &sha, &t) {
                Ok(n) => {
                    restored += 1;
                    bytes += n;
                }
                Err(e) => fail(&mut errors, format!("{name}/{rel}: {e}")),
            }
        }
    }

    // the database, adjusted to this PC, applied at the next start
    progress("Preparing the database", 0, 1, bytes);
    let pending = data_dir.join(crate::backup::PENDING_DB);
    let staging = data_dir.join(format!("{}.staging", crate::backup::PENDING_DB));
    let _ = std::fs::remove_file(&staging);
    std::fs::copy(dir.join("vault.db"), &staging).map_err(|e| format!("Couldn't copy the database: {e}"))?;
    let adjust = (|| -> DbResult<()> {
        let db = Db::open(&staging)?;
        let set = |k: &str, val: String| db.exec("INSERT INTO meta(key,value) VALUES (?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", p![k, val]);
        set("storage_root", store.to_string_lossy().to_string())?;
        if let Some(r) = db.one("SELECT value FROM meta WHERE key='managed_root'", p![])? {
            set("managed_root", place(&r.s("value")))?;
        }
        for (id, root) in &moved {
            db.exec("UPDATE projects SET root_path=? WHERE id=?", p![root.as_str(), id.as_str()])?;
        }
        // keep backing up to the drive this came from (its letter may differ here)
        if let Some(r) = db.one("SELECT value FROM meta WHERE key='backup_drive'", p![])? {
            let mut s = Json::parse(&r.s("value")).unwrap_or(Json::obj());
            s.set("dest", dest.to_string_lossy().to_string());
            set("backup_drive", s.to_string())?;
        }
        db.batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        drop(db);
        crate::backup::database_ok(&staging)
    })();
    if let Err(e) = adjust {
        let _ = std::fs::remove_file(&staging);
        return Err(format!("Couldn't prepare the database: {e}"));
    }
    for ext in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{ext}", staging.display()));
    }
    std::fs::rename(&staging, &pending).map_err(|e| e.to_string())?;
    with(w, |v| crate::backup::set_restore_problem(v, None))?;
    Ok(Json::obj()
        .with("ok", error_count == 0)
        .with("kind", "restoreAll")
        .with("restoredFiles", restored)
        .with("keptDifferent", kept)
        .with("errorCount", error_count)
        .with("historyItems", list.len())
        .with("errors", Json::Arr(errors))
        .with("restartRequired", true))
}

/// Re-reads every file the newest backup of this vault refers to and checks
/// its content. Slow (reads the whole backup): run on request.
///
/// A damaged copy is replaced from this PC when it still has the same content
/// (the project file, or the version store). Otherwise it's moved to `damaged/`
/// on the drive: most of a damaged file is often still usable, and it may be
/// the only copy. A copy that can't be *read* is left where it is, because that
/// can be the drive or cable rather than the file.
pub fn verify(w: With, progress: Progress) -> DbResult<Json> {
    let (dest, me, store) = with(w, |v| Ok((PathBuf::from(settings(v)?.str_of("dest").unwrap_or_default()), vault_id(v)?, versions::storage_root(v))))?;
    if !dest.is_dir() {
        return Err("The backup drive isn't connected".into());
    }
    let root = root_of(&dest);
    let run = list_runs_in(&root).into_iter().find(|r| r.summary.str_of("vaultId").as_deref() == Some(me.as_str())).ok_or("There's no backup on this drive yet")?;
    let m = read_manifest(&run.dir)?;
    // content -> the files that have it: (label, where it is on this PC)
    let mut want: BTreeMap<String, Vec<(String, Option<PathBuf>)>> = BTreeMap::new();
    for pj in m.get("projects").and_then(|x| x.as_arr()).cloned().unwrap_or_default() {
        let name = pj.str_of("name").unwrap_or_default();
        let here = with(w, |v| target_root(v, &pj)).ok();
        for (rel, sha, _, _) in manifest_files(&pj) {
            let at = here.as_ref().and_then(|h| safe_join(h, &rel).ok());
            want.entry(sha).or_default().push((format!("{name}/{rel}"), at));
        }
    }
    let history = std::fs::read_to_string(run.dir.join("objects.txt")).map_err(|e| format!("The backup's list of saved versions can't be read: {e}"))?;
    for s in history.lines().filter_map(|l| l.split(' ').next()).filter(|s| valid_sha(s)) {
        want.entry(s.to_string()).or_default();
    }
    let aside = root.join("damaged");
    let (mut damaged, mut repaired, mut missing, mut unreadable) = (0i64, 0i64, 0i64, 0i64);
    let mut items: Vec<Json> = Vec::new();
    let mut bytes = 0i64;
    for (i, (sha, files)) in want.iter().enumerate() {
        if i % 32 == 0 {
            progress("Checking every file on the drive", i as i64, want.len() as i64, bytes);
        }
        let p = obj_path(&root, sha);
        bytes += std::fs::metadata(&p).map(|m| m.len() as i64).unwrap_or(0);
        let what = match hash_file(&p) {
            Ok(h) if h == *sha => {
                let _ = std::fs::remove_file(aside.join(sha)); // a good copy is back
                continue;
            }
            Ok(_) => "damaged",
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && root.is_dir() => "missing",
            Err(_) if !root.is_dir() => return Err("The backup drive was disconnected during the check. Nothing was changed; run it again when it's connected.".into()),
            Err(_) => "unreadable",
        };
        let mut fixed = false;
        if what != "unreadable" {
            if what == "damaged" && std::fs::create_dir_all(&aside).and_then(|_| std::fs::rename(&p, aside.join(sha))).is_err() {
                // can't move it out of the way: leave it, and say it's damaged
            } else {
                let mut from: Vec<PathBuf> = files.iter().filter_map(|f| f.1.clone()).collect();
                from.push(obj_path(&store, sha));
                fixed = from.iter().any(|f| f.is_file() && copy_verified(f, &p, sha).is_ok());
            }
        }
        if fixed {
            repaired += 1;
            let _ = std::fs::remove_file(aside.join(sha));
            continue;
        }
        match what {
            "damaged" => damaged += 1,
            "missing" => missing += 1,
            _ => unreadable += 1,
        }
        if files.is_empty() && items.len() < ISSUES_SHOWN {
            items.push(Json::obj().with("file", format!("a saved version ({})", &sha[..12])).with("problem", what));
        }
        for (label, _) in files {
            if items.len() < ISSUES_SHOWN {
                items.push(Json::obj().with("file", label.as_str()).with("problem", what));
            }
        }
    }
    let _ = std::fs::remove_dir(&aside); // only if it's empty
    let db_ok = crate::backup::database_ok(&run.dir.join("vault.db")).is_ok();
    let bad = damaged + missing + unreadable;
    let ok = bad == 0 && db_ok;
    if ok {
        // protected from pruning as the newest checked backup (see `retained`)
        let mut sm = run.summary.clone();
        sm.set("verifiedAt", now_ms());
        let _ = atomic_write(&run.dir.join("summary.json"), sm.to_string().as_bytes());
    }
    let r = Json::obj()
        .with("ok", ok)
        .with("kind", "verify")
        .with("at", now_ms())
        .with("checked", want.len())
        .with("bytes", bytes)
        .with("damaged", damaged)
        .with("missing", missing)
        .with("unreadable", unreadable)
        .with("repaired", repaired)
        .with("items", Json::Arr(items))
        .with("databaseOk", db_ok);
    with(w, |v| {
        let mut st = state(v);
        st.set("lastVerify", r.clone());
        if !ok {
            // make sure the next run comes soon and replaces what it can
            st.remove("lastOk");
        }
        meta_put(v, "backup_drive_state", &st)
    })?;
    Ok(r)
}
