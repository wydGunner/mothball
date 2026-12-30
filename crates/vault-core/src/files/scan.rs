//! Comparing a folder with what is recorded, and recording what changed.

use super::*;

#[derive(Default, Debug)]
pub struct ScanReport {
    pub total: usize,
    pub added: usize,
    pub modified: usize,
    pub moved: usize,
    pub missing: usize,
    pub restored: usize,
    pub needs_review: usize,
    pub errors: Vec<String>,
    pub hashed: usize,
    pub versioned: usize,
    /// records dropped because an ignore rule now covers them
    pub dropped_ignored: usize,
    /// known files in places that couldn't be read this time: left as they were
    pub unseen: usize,
    /// changed content behind an unchanged size and date (full checks only)
    pub silent: usize,
}

impl ScanReport {
    pub fn json(&self) -> Json {
        Json::obj()
            .with("total", self.total)
            .with("added", self.added)
            .with("modified", self.modified)
            .with("moved", self.moved)
            .with("missing", self.missing)
            .with("restored", self.restored)
            .with("needsReview", self.needs_review)
            .with("hashed", self.hashed)
            .with("versioned", self.versioned)
            .with("unseen", self.unseen)
            .with("silent", self.silent)
            .with("errors", Json::Arr(self.errors.iter().take(50).map(|e| Json::from(e.as_str())).collect()))
            .with("errorCount", self.errors.len())
    }
    pub fn changes(&self) -> usize {
        self.added + self.modified + self.moved + self.missing + self.restored
    }
}

pub(super) fn event(v: &Vault, pid: &str, fid: &str, kind: &str, detail: &str, sha: Option<&str>) -> DbResult<()> {
    event_m(v, pid, fid, kind, detail, sha, None)
}

/// Like `event`, also recording the file's modified time (when the change
/// actually happened, which can be before it was detected).
fn event_m(v: &Vault, pid: &str, fid: &str, kind: &str, detail: &str, sha: Option<&str>, mtime: Option<i64>) -> DbResult<()> {
    v.db.exec(
        "INSERT INTO file_events(id,project_id,file_id,kind,detail,sha256,at,mtime) VALUES (?,?,?,?,?,?,?,?)",
        p![new_id(), pid, fid, kind, detail, sha.map(String::from), now_ms(), mtime],
    )?;
    Ok(())
}

pub(super) fn file_name_of(rel: &str) -> String {
    rel.rsplit('/').next().unwrap_or(rel).to_string()
}

pub fn scan(v: &Vault, project_id: &str) -> DbResult<ScanReport> {
    scan_opts(v, project_id, false)
}

/// Brings a project's file list up to date (before a backup, so files added a
/// moment ago are in it). A project that can't be scanned is left as it is: the
/// backup says so itself.
pub fn refresh(w: With, project_id: &str) {
    if scan_shared(w, project_id, false).is_ok_and(|r| r.changes() > 0) {
        let _ = with(w, crate::watch::bump);
    }
}
pub fn refresh_all(w: With) -> DbResult<()> {
    let ids: Vec<String> = with(w, |v| Ok(v.db.query("SELECT id FROM projects", p![])?.iter().map(|r| r.s("id")).collect()))?;
    ids.iter().for_each(|id| refresh(w, id));
    Ok(())
}

/// Content read ahead of a scan: size and modified time of the file when it was
/// read, when that was, and its SHA-256.
struct ReadAhead {
    size: i64,
    mtime: i64,
    at: i64,
    sha: String,
}
type KnownContent = HashMap<String, ReadAhead>;

/// Unchanged (same size and modified time): no read, keeps rescans of big trees
/// cheap. But only trust that when the file was last modified well before it was
/// last read: a same-size edit in the same timestamp tick as that read would
/// otherwise go unnoticed forever (Git's "racy timestamp" problem). 2 s also
/// covers FAT/exFAT drives, which store times in 2 s steps.
pub(super) fn settled(mtime: i64, last_read: i64) -> bool {
    mtime < last_read - 2000
}

/// [`scan_opts`] for hosts that share the vault between threads: files are read
/// *without* holding it, so the app stays usable however big the project is.
/// The vault is only held to look up what's known and to record the result,
/// and what was read is only used for files that haven't changed since.
pub fn scan_shared(w: With, project_id: &str, deep: bool) -> DbResult<ScanReport> {
    let plan = with(w, |v| {
        if crate::timetravel::active(v, project_id) {
            return Ok(None);
        }
        let pr = v.db.one("SELECT root_path, ignore_globs FROM projects WHERE id=?", p![project_id])?.ok_or("Project not found")?;
        let known: HashMap<String, (i64, i64, i64, bool)> = v
            .db
            .query("SELECT rel_path, size, mtime, last_seen, state, sha256 IS NOT NULL AS has FROM files WHERE project_id=?", p![project_id])?
            .iter()
            .map(|r| (r.s("rel_path"), (r.i("size"), r.i("mtime"), r.i("last_seen"), r.b("has") && r.s("state") == "present")))
            .collect();
        Ok(Some((PathBuf::from(pr.s("root_path")), Ignore::parse(&pr.s("ignore_globs")), known)))
    })?;
    let mut read: KnownContent = HashMap::new();
    let none = KnownContent::new();
    let mut from = String::new();
    if let Some((root, ig, known)) = plan {
        from = root.to_string_lossy().to_string();
        let _p = crate::progress::begin_background(if deep { "Reading every file" } else { "Reading changed files" }, 0);
        let seen = walk(&root, &ig);
        let todo: Vec<(&String, &Seen)> = seen
            .files
            .iter()
            .filter(|(rel, s)| {
                let same = known.get(*rel).is_some_and(|k| k.3 && k.0 == s.size && k.1 == s.mtime && settled(s.mtime, k.2));
                !s.cloud_only && (deep || !same)
            })
            .collect();
        crate::progress::set_total(todo.len() as i64);
        for (rel, s) in todo {
            crate::progress::tick();
            let at = now_ms();
            // one that can't be read is tried again, and reported, by the scan
            if let Some(sha) = safe_join(&root, rel).ok().and_then(|p| read_hash(&p).ok()) {
                read.insert(rel.clone(), ReadAhead { size: s.size, mtime: s.mtime, at, sha });
            }
        }
    }
    let mut rep = with(w, |v| {
        // re-linked to another folder meanwhile: what was read isn't about it
        let same_folder = v.db.one("SELECT root_path FROM projects WHERE id=?", p![project_id])?.is_some_and(|r| r.s("root_path") == from);
        scan_with(v, project_id, deep, if same_folder { &read } else { &none }, false)
    })?;
    drop(read);
    if rep.added + rep.modified + rep.moved + rep.restored > 0 {
        // a print that had no project may be of one of these files
        if let Err(e) = with(w, |v| crate::printers::rematch(v).map(|_| ())) {
            eprintln!("[printers] could not look for matching prints: {e}");
        }
    }
    // versions of new and changed files, a little at a time
    let mut errs: std::collections::BTreeSet<String> = Default::default();
    loop {
        match with(w, |v| crate::versions::capture(v, project_id, Some(std::time::Duration::from_millis(200)))) {
            Ok((n, e, more)) => {
                rep.versioned += n;
                errs.extend(e);
                if !more || n == 0 {
                    break;
                }
            }
            Err(e) => {
                errs.insert(format!("Saving versions failed: {e}"));
                break;
            }
        }
        // let anything that's waiting for the vault go first
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    rep.errors.extend(errs);
    Ok(rep)
}

/// `deep` reads every file instead of trusting an unchanged size and modified
/// time. Finds edits by tools that put the old date back, and files damaged
/// on disk. Slow for big projects.
pub fn scan_opts(v: &Vault, project_id: &str, deep: bool) -> DbResult<ScanReport> {
    scan_with(v, project_id, deep, &KnownContent::new(), true)
}

fn scan_with(v: &Vault, project_id: &str, deep: bool, read: &KnownContent, save_versions: bool) -> DbResult<ScanReport> {
    // viewing the past: the folder holds old files on purpose; record nothing
    if crate::timetravel::active(v, project_id) {
        return Ok(ScanReport::default());
    }
    let pr = v.db.one("SELECT root_path, ignore_globs FROM projects WHERE id=?", p![project_id])?.ok_or("Project not found")?;
    let root = PathBuf::from(pr.s("root_path"));
    let unreachable = || -> DbResult<ScanReport> {
        v.db.exec("UPDATE projects SET root_available=0 WHERE id=?", p![project_id])?;
        Err(format!(
            "The project folder {} is not reachable (drive disconnected, renamed or deleted?). Nothing was changed. \
             Reconnect the drive or use \"Re-link folder\".",
            root.display()
        ))
    };
    if !root.is_dir() {
        return unreachable();
    }
    let ig = Ignore::parse(&pr.s("ignore_globs"));
    let _p = crate::progress::begin("Reading the project's files", 0);
    let mut w = walk(&root, &ig);
    if !root.is_dir() {
        return unreachable(); // went away while looking
    }
    let mut rep = ScanReport { errors: std::mem::take(&mut w.errors), ..Default::default() };
    rep.total = w.files.len();
    crate::progress::set_total(w.files.len() as i64);
    let now = now_ms();
    let first_scan = v.db.scalar_i64("SELECT count(*) FROM files WHERE project_id=?", p![project_id])? == 0;

    let existing = v.db.query("SELECT * FROM files WHERE project_id=?", p![project_id])?;
    let by_path: HashMap<String, &Row> = existing.iter().map(|r| (r.s("rel_path"), r)).collect();

    let hash = |rel: &str, rep: &mut ScanReport| -> Option<String> {
        if w.files.get(rel).map(|s| s.cloud_only).unwrap_or(false) {
            return None;
        }
        // read ahead, and not touched since
        if let (Some(k), Some(s)) = (read.get(rel), w.files.get(rel)) {
            if k.size == s.size && k.mtime == s.mtime && settled(k.mtime, k.at) {
                rep.hashed += 1;
                return Some(k.sha.clone());
            }
        }
        let ap = safe_join(&root, rel).ok()?;
        match read_hash(&ap) {
            Ok(h) => {
                rep.hashed += 1;
                Some(h)
            }
            Err(e) => {
                rep.errors.push(format!("{rel}: {e}"));
                None
            }
        }
    };

    // known files whose content could be read for the first time
    let mut first_read: Vec<String> = Vec::new();
    // What this scan changed, for the timeline entry's "what changed" list.
    let mut changes: Vec<Json> = Vec::new();
    let change = |kind: &str, fid: &str, path: &str| Json::obj().with("change", kind).with("fileId", fid).with("path", path);
    v.db.tx(|db| {
        // content of files that came back or changed this scan -> which file
        let mut came_back: HashMap<String, (String, String)> = HashMap::new();
        // 1. paths that exist both on disk and in the index
        for (rel, seen) in &w.files {
            crate::progress::tick();
            let Some(r) = by_path.get(rel) else { continue };
            let fid = r.s("id");
            let was_missing = r.s("state") != "present"; // missing, or deleted earlier and now back
            let settled = settled(seen.mtime, r.i("last_seen"));
            let same_stamp = !was_missing && r.i("size") == seen.size && r.i("mtime") == seen.mtime && r.os("sha256").is_some();
            if same_stamp && settled && !deep {
                continue;
            }
            let h = hash(rel, &mut rep);
            if h.is_none() && r.os("sha256").is_some() {
                // Couldn't be read (in use, no access, only in the cloud). Keep
                // the old size and time: recording the new ones next to the old
                // content would make this change look already seen, for good.
                if was_missing {
                    db.exec("UPDATE files SET state='present' WHERE id=?", p![fid.clone()])?;
                    rep.restored += 1;
                    event(v, project_id, &fid, "restored", "File is present again", None)?;
                    changes.push(change("restored", &fid, rel));
                }
                continue;
            }
            // the first time its content could be read isn't a change to it
            let content_changed = h.is_some() && r.os("sha256").is_some() && h != r.os("sha256");
            let silent = content_changed && same_stamp && settled;
            if deep && same_stamp && settled && !content_changed {
                continue; // read, and exactly as recorded: nothing to write
            }
            if r.os("sha256").is_none() && h.is_some() {
                first_read.push(fid.clone());
            }
            db.exec(
                "UPDATE files SET size=?, mtime=?, sha256=COALESCE(?, sha256), state='present', last_seen=?,
                   last_changed=CASE WHEN ? THEN ? ELSE last_changed END,
                   changed_since_review=CASE WHEN ? THEN 1 ELSE changed_since_review END
                 WHERE id=?",
                p![seen.size, seen.mtime, h.clone(), now, content_changed, now, content_changed, fid.clone()],
            )?;
            if let (true, Some(hh)) = (was_missing || content_changed, h.as_ref()) {
                came_back.insert(hh.clone(), (fid.clone(), rel.clone()));
            }
            // the change first, then "present again": the change's "before" is
            // the content it had when it went missing, so it can be diffed
            if content_changed {
                rep.modified += 1;
                rep.silent += silent as usize;
                let what = if silent { "Content changed, but its size and date didn't" } else { "Content changed outside Mothball" };
                event_m(v, project_id, &fid, "modified", what, h.as_deref(), Some(seen.mtime))?;
                let mut c = change("modified", &fid, rel).with("to", h.clone().unwrap_or_default());
                if let Some(old) = r.os("sha256") { c.set("from", old); }
                changes.push(c);
            }
            if was_missing {
                rep.restored += 1;
                event(v, project_id, &fid, "restored", "File is present again", h.as_deref())?;
                changes.push(change("restored", &fid, rel));
            }
        }

        // 2. vanished (present in index, absent on disk) + previously missing
        let disk: HashSet<&String> = w.files.keys().collect();
        // files deleted through Mothball stay deleted; they don't take part in matching
        // and files where the walk couldn't look are left exactly as they are
        let (gone, unseen): (Vec<&Row>, Vec<&Row>) = existing.iter().filter(|r| !disk.contains(&r.s("rel_path")) && r.s("state") != "deleted").partition(|r| !w.is_unseen(&r.s("rel_path")));
        rep.unseen = unseen.iter().filter(|r| r.s("state") == "present").count();
        // 3. brand-new paths
        let mut new_files: Vec<(String, i64, i64, Option<String>)> = Vec::new();
        for (rel, seen) in &w.files {
            if !by_path.contains_key(rel) {
                let h = hash(rel, &mut rep);
                new_files.push((rel.clone(), seen.size, seen.mtime, h));
            }
        }

        // 4. hash matching between gone and new
        let mut gone_by_hash: HashMap<String, Vec<&Row>> = HashMap::new();
        for g in &gone {
            if let Some(h) = g.os("sha256") {
                gone_by_hash.entry(h).or_default().push(g);
            }
        }
        let mut new_by_hash: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, n) in new_files.iter().enumerate() {
            if let Some(h) = &n.3 {
                new_by_hash.entry(h.clone()).or_default().push(i);
            }
        }
        let mut consumed_new: HashSet<usize> = HashSet::new();
        let mut consumed_gone: HashSet<String> = HashSet::new();
        for (h, gs) in &gone_by_hash {
            let Some(ns) = new_by_hash.get(h) else { continue };
            if gs.len() == 1 && ns.len() == 1 {
                // also require the hash to be unique among files still present,
                // otherwise a copy could be mistaken for the moved original
                let present_dupes = db.scalar_i64(
                    "SELECT count(*) FROM files WHERE project_id=? AND sha256=? AND state='present' AND id!=?",
                    p![project_id, h.clone(), gs[0].s("id")],
                )?;
                let gone_present = gs[0].s("state") == "present";
                if present_dupes == 0 {
                    let g = gs[0];
                    let n = &new_files[ns[0]];
                    let fid = g.s("id");
                    db.exec(
                        "UPDATE files SET rel_path=?, name=?, ext=?, kind=?, size=?, mtime=?, state='present', last_seen=? WHERE id=?",
                        p![n.0.clone(), file_name_of(&n.0), extension_of(&n.0), classify(&extension_of(&n.0)), n.1, n.2, now, fid.clone()],
                    )?;
                    event(v, project_id, &fid, "moved", &format!("{} → {}", g.s("rel_path"), n.0), Some(h))?;
                    changes.push(change(if gone_present { "moved" } else { "restored" }, &fid, &n.0).with("fromPath", g.s("rel_path")));
                    if gone_present { rep.moved += 1 } else { rep.restored += 1 }
                    consumed_new.insert(ns[0]);
                    consumed_gone.insert(fid);
                }
            }
        }

        // 5. remaining new files are inserted as new identities
        let mut inserted: Vec<(String, usize)> = Vec::new();
        for (i, n) in new_files.iter().enumerate() {
            if consumed_new.contains(&i) {
                continue;
            }
            let fid = new_id();
            let ext = extension_of(&n.0);
            db.exec(
                "INSERT INTO files(id,project_id,rel_path,name,ext,kind,size,mtime,sha256,state,first_seen,last_seen,last_changed)
                 VALUES (?,?,?,?,?,?,?,?,?,'present',?,?,?)",
                p![fid.clone(), project_id, n.0.clone(), file_name_of(&n.0), ext.clone(), classify(&ext), n.1, n.2, n.3.clone(), now, now, now],
            )?;
            if !first_scan {
                event_m(v, project_id, &fid, "added", "", n.3.as_deref(), Some(n.2))?;
                changes.push(change("added", &fid, &n.0).with("to", n.3.clone().unwrap_or_default()));
            }
            rep.added += 1;
            inserted.push((fid, i));
        }

        // 6. remaining gone files become missing; queue reviews for ambiguity
        for g in &gone {
            let gid = g.s("id");
            if consumed_gone.contains(&gid) {
                continue;
            }
            // Gone because an ignore rule now covers it (not deleted): drop the
            // record quietly unless it holds something of yours.
            if ig.ignores_path(&g.s("rel_path")) && !has_user_data(db, &gid)? {
                drop_record(v, db, &gid)?;
                rep.dropped_ignored += 1;
                continue;
            }
            // Renamed onto an older name: `a(1).gsc` disappeared and its exact
            // content is now in `a.gsc`, which came back or changed this scan.
            // Same file: its history lives on in a.gsc, so the temporary
            // record goes instead of being reported missing (unless it holds
            // notes, links, tags or backups of yours).
            if g.s("state") == "present" {
                if let Some((tid, trel)) = g.os("sha256").and_then(|h| came_back.get(&h)) {
                    if *tid != gid && !has_user_data(db, &gid)? {
                        drop_record(v, db, &gid)?;
                        event(v, project_id, tid, "moved", &format!("Renamed from {} (onto its old name)", g.s("rel_path")), g.os("sha256").as_deref())?;
                        changes.push(change("moved", tid, trel).with("from", g.s("rel_path")));
                        rep.moved += 1;
                        rep.dropped_ignored += 1; // its automatic copies are freed after the scan
                        continue;
                    }
                }
            }
            if g.s("state") == "present" {
                db.exec("UPDATE files SET state='missing' WHERE id=?", p![gid.clone()])?;
                event(v, project_id, &gid, "missing", &format!("No longer at {}", g.s("rel_path")), None)?;
                changes.push(change("missing", &gid, &g.s("rel_path")));
                rep.missing += 1;
            }
            let gname = g.s("name").to_lowercase();
            let gh = g.os("sha256");
            for (nid, i) in &inserted {
                let n = &new_files[*i];
                let reason = if gh.is_some() && gh == n.3 {
                    Some("identical content")
                } else if file_name_of(&n.0).to_lowercase() == gname {
                    Some("same file name, different content")
                } else {
                    None
                };
                if let Some(reason) = reason {
                    let c = db.exec(
                        "INSERT OR IGNORE INTO reconcile_reviews(id,project_id,missing_file_id,candidate_file_id,reason,created_at) VALUES (?,?,?,?,?,?)",
                        p![new_id(), project_id, gid.clone(), nid.clone(), reason, now],
                    )?;
                    rep.needs_review += c;
                }
            }
        }

        db.exec("UPDATE projects SET last_scan_at=?, root_available=1 WHERE id=?", p![now, project_id])?;
        if first_scan && rep.added > 0 {
            timeline::add(v, project_id, "files", &format!("Indexed {} files", rep.added), "", None, false)?;
        } else if rep.changes() > 0 {
            let mut parts = Vec::new();
            for (n, label) in [(rep.added, "added"), (rep.modified, "modified"), (rep.moved, "moved/renamed"), (rep.missing, "missing"), (rep.restored, "restored")] {
                if n > 0 {
                    parts.push(format!("{n} {label}"));
                }
            }
            changes.sort_by_key(|a| a.str_of("path"));
            let total = changes.len();
            changes.truncate(500);
            let data = Json::obj().with("changes", Json::Arr(changes.clone())).with("total", total);
            timeline::add_with_data(v, project_id, "files", &format!("File changes detected: {}", parts.join(", ")), "", None, false, Some(&data))?;
        }
        Ok(())
    })?;

    // index text for new/changed rows (outside the scan tx keeps it short)
    let touched = v.db.query(
        "SELECT id FROM files WHERE project_id=? AND first_seen=?
         UNION SELECT file_id FROM file_events WHERE project_id=? AND at>=?",
        p![project_id, now, project_id, now],
    )?;
    v.db.tx(|_| {
        for r in &touched {
            search::index_file(v, &r.s("id"))?;
        }
        for id in &first_read {
            search::index_file(v, id)?;
        }
        Ok(())
    })?;
    // keep versions of eligible files (see versions.rs); failures are reported, not fatal
    if save_versions {
        match crate::versions::capture(v, project_id, None) {
            Ok((n, errs, _)) => {
                rep.versioned = n;
                rep.errors.extend(errs);
            }
            Err(e) => rep.errors.push(format!("Saving versions failed: {e}")),
        }
    }
    if rep.dropped_ignored > 0 {
        crate::versions::gc(v)?;
    }
    Ok(rep)
}
