//! Going back in time: put a project's folder back to how it was at a Timeline
//! point, flip between points, then return to now exactly.
//!
//! Safety, in order:
//!   1. Before the first jump, every current file is saved in a snapshot
//!      ("now"), images and all. Returning restores that snapshot, checked.
//!   2. While viewing the past nothing is recorded: scans pause, and actions
//!      that would change files or history are refused (see [`blocks`]).
//!      Deploying still works, to try an old version in the game.
//!   3. Edits made while viewing the past aren't thrown away: returning saves
//!      them into each file's history first.
//!   4. The state is kept in the database, so a crash or restart while
//!      viewing the past still returns to now.
//!
//! What a file looked like at time T: its newest saved version from before T.
//! A file with no saved version from then (images, unless they're versioned)
//! can only go back if it hasn't changed since; otherwise it stays as it is
//! now and is listed as "couldn't go back".

use crate::db::DbResult;
use crate::json::Json;
use crate::util::{new_id, now_ms, safe_join, sha256_file};
use crate::{files, p, projects, snapshots, timeline, versions, Vault};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Timeline entries that change files: the points you can go back to.
const POINT_KINDS: &[&str] = &["files", "import", "snapshot", "version", "backup", "project"];
/// Changes written in the moments around an entry still belong to it.
const SLACK_MS: i64 = 2000;

fn key(pid: &str) -> String {
    format!("timetravel:{pid}")
}

fn load(v: &Vault, pid: &str) -> Option<Json> {
    let r = v.db.one("SELECT value FROM meta WHERE key=?", p![key(pid)]).ok()??;
    Json::parse(&r.s("value")).ok()
}

fn save(v: &Vault, pid: &str, j: &Json) -> DbResult<()> {
    v.db.exec("INSERT INTO meta(key,value) VALUES (?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", p![key(pid), j.to_string()])?;
    Ok(())
}

/// Whether this project is showing the past right now.
pub fn active(v: &Vault, pid: &str) -> bool {
    load(v, pid).is_some()
}

/// Commands that would change files or history; refused while viewing the past.
pub fn blocks(cmd: &str) -> bool {
    matches!(
        cmd,
        "files.import"
            | "projects.useFolder"
            | "files.rename"
            | "files.delete"
            | "files.restoreDeleted"
            | "files.writeText"
            | "files.forgetMissing"
            | "files.forgetMissingMany"
            | "files.stopTracking"
            | "files.update"
            | "files.undoImport"
            | "files.moveToProject"
            | "versions.save"
            | "versions.restore"
            | "versions.restoreOpts"
            | "versions.backupNow"
            | "versions.smartSave"
            | "versions.delete"
            | "versions.prune"
            | "snapshots.create"
            | "snapshots.restore"
            | "timeline.undo"
            | "versions.undoParts"
            | "git.commit"
            | "git.pull"
            | "drive.restoreProject"
            | "projects.relink"
    )
}

/// The Timeline entries you can go back to (newest first).
fn points(v: &Vault, pid: &str) -> DbResult<Vec<(String, i64, String)>> {
    let q = format!(
        // only once Mothball knew some files ("Project created" comes before that)
        "SELECT t.id, t.at, t.summary FROM timeline t WHERE t.project_id=? AND t.kind IN ({}) \
         AND EXISTS (SELECT 1 FROM files f WHERE f.project_id=t.project_id AND f.first_seen<=t.at+2000) ORDER BY t.at DESC, t.rowid DESC LIMIT 500",
        POINT_KINDS.iter().map(|k| format!("'{k}'")).collect::<Vec<_>>().join(",")
    );
    Ok(v.db.query(&q, p![pid])?.iter().map(|r| (r.s("id"), r.i("at"), r.s("summary"))).collect())
}

/// When an entry's state counts as complete: its own changes, not the next one's.
fn moment(pts: &[(String, i64, String)], entry: &str) -> Option<i64> {
    let i = pts.iter().position(|p| p.0 == entry)?;
    let at = pts[i].1;
    let next_newer = if i > 0 { Some(pts[i - 1].1) } else { None };
    Some(match next_newer {
        Some(n) if n > at => (at + SLACK_MS).min(n - 1),
        _ => at + SLACK_MS,
    })
}

/// One file as it was at time T.
struct Then {
    rel: String,
    sha: Option<String>, // None: no copy from then
}

/// Every tracked file's state at `t`: which existed, and their content.
fn state_at(v: &Vault, pid: &str, t: i64) -> DbResult<Vec<Then>> {
    let mut out = Vec::new();
    for f in v.db.query("SELECT id, rel_path, sha256, state, first_seen, last_changed FROM files WHERE project_id=?", p![pid])? {
        let fid = f.s("id");
        if f.i("first_seen") > t {
            continue; // not there yet
        }
        // gone at T? (the last appear/disappear event up to T says)
        let last = v.db.one("SELECT kind FROM file_events WHERE file_id=? AND at<=? ORDER BY at DESC, rowid DESC LIMIT 1", p![fid.as_str(), t])?;
        if matches!(last.map(|r| r.s("kind")).as_deref(), Some("deleted") | Some("missing")) {
            continue;
        }
        let ver = v.db.one("SELECT sha256, rel_path FROM file_versions WHERE file_id=? AND created_at<=? ORDER BY created_at DESC, rowid DESC LIMIT 1", p![fid.as_str(), t])?;
        let (sha, rel) = match ver {
            // a version from then, unless the file changed again before T without one
            Some(r) if f.i("last_changed") > t || r.s("sha256") == f.s("sha256") => (Some(r.s("sha256")), r.s("rel_path")),
            Some(r) => (if f.i("last_changed") <= t { f.os("sha256") } else { Some(r.s("sha256")) }, f.s("rel_path")),
            // no version: only right if it hasn't changed since
            None => (if f.i("last_changed") <= t { f.os("sha256") } else { None }, f.s("rel_path")),
        };
        out.push(Then { rel, sha });
    }
    Ok(out)
}

/// Writes object `sha` to `rel`, checked, via a temporary file.
fn put(v: &Vault, root: &Path, rel: &str, sha: &str) -> Result<(), String> {
    let target = safe_join(root, rel)?;
    if target.is_file() && sha256_file(&target).ok().as_deref() == Some(sha) {
        return Ok(());
    }
    let obj = versions::object_path(v, sha)?;
    let dir = target.parent().ok_or("bad path")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!(".pv-tmp-{}", &new_id()[..8]));
    std::fs::copy(&obj, &tmp).map_err(|e| format!("its saved copy can't be read: {e}"))?;
    if sha256_file(&tmp).ok().as_deref() != Some(sha) {
        let _ = std::fs::remove_file(&tmp);
        return Err("its saved copy is damaged".into());
    }
    std::fs::rename(&tmp, &target).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("couldn't write it (open in another program?): {e}")
    })
}

fn label_of(v: &Vault, entry: &str) -> String {
    let at = v.db.one("SELECT at FROM timeline WHERE id=?", p![entry]).ok().flatten().map(|r| r.i("at")).unwrap_or(0);
    crate::util::iso_utc(at)
}

/// Puts the project folder back to how it was right after Timeline entry `entry`.
/// The first jump saves "now" first; later jumps flip between points.
pub fn go(v: &Vault, pid: &str, entry: &str) -> DbResult<Json> {
    let root = projects::root_of(v, pid)?;
    if !root.is_dir() {
        return Err("The project folder isn't reachable".into());
    }
    let pts = points(v, pid)?;
    let t = moment(&pts, entry).ok_or("That Timeline entry isn't a point you can go back to")?;
    let mut st = match load(v, pid) {
        Some(s) => s,
        None => {
            // save exactly how things are now (this also records any edits
            // that haven't been picked up yet)
            let snap = snapshots::create_quiet(v, pid, "Now (before going back in time)", "Saved automatically when you went back to an earlier point; used to return to now.", 1_000_000.0)?;
            let sid = snap.str_of("id").unwrap_or_default();
            let skipped = snap.get("skipped").and_then(|x| x.as_arr()).map(|a| a.len()).unwrap_or(0);
            if skipped > 0 {
                snapshots::delete(v, &sid)?;
                return Err(format!("{skipped} file(s) couldn't be saved first (open in another program?), so nothing was changed. Close them and try again."));
            }
            Json::obj().with("snapshotId", sid).with("startedAt", now_ms()).with("written", Json::obj())
        }
    };
    let sid = st.str_of("snapshotId").unwrap_or_default();
    let now_files: HashMap<String, String> = v.db.query("SELECT rel_path, sha256 FROM snapshot_files WHERE snapshot_id=?", p![sid.as_str()])?.iter().map(|r| (r.s("rel_path"), r.s("sha256"))).collect();
    let then = state_at(v, pid, t)?;
    let then_rels: HashSet<&str> = then.iter().map(|x| x.rel.as_str()).collect();
    let mut written: HashMap<String, String> = st
        .get("written")
        .and_then(|w| match w {
            Json::Obj(m) => Some(m.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string())).collect()),
            _ => None,
        })
        .unwrap_or_default();
    let (mut changed, mut removed) = (0i64, 0i64);
    // removals first, then writes: on Windows "a.GSC" and "a.gsc" are one
    // file, so a removal after the writes could delete what was just put back.
    // files that didn't exist then: out of the way (their content is in "now"),
    // plus anything an earlier jump wrote that this point doesn't have
    let present: Vec<String> = v.db.query("SELECT rel_path FROM files WHERE project_id=? AND state='present'", p![pid])?.iter().map(|r| r.s("rel_path")).collect();
    let mut extra: Vec<String> = present.into_iter().filter(|r| !then_rels.contains(r.as_str())).collect();
    extra.extend(written.keys().filter(|r| !then_rels.contains(r.as_str())).cloned());
    extra.sort();
    extra.dedup();
    for rel in extra {
        let Ok(path) = safe_join(&root, &rel) else { continue };
        let Ok(disk) = sha256_file(&path) else {
            written.remove(&rel);
            continue;
        };
        // only remove what is safely saved (in "now", or written by us)
        if now_files.get(&rel) == Some(&disk) || written.get(&rel) == Some(&disk) {
            if std::fs::remove_file(&path).is_ok() {
                removed += 1;
                written.remove(&rel);
            }
        }
    }
    let mut unavailable = Vec::new();
    let mut errors = Vec::new();
    let _p = crate::progress::begin("Going back in time", then.len() as i64);
    for x in &then {
        crate::progress::tick();
        match &x.sha {
            Some(sha) if versions::object_path(v, sha).map(|p| p.is_file()).unwrap_or(false) || now_files.get(&x.rel) == Some(sha) => {
                let before = safe_join(&root, &x.rel).ok().and_then(|p| sha256_file(&p).ok());
                match put(v, &root, &x.rel, sha) {
                    Ok(()) => {
                        if before.as_deref() != Some(sha.as_str()) {
                            changed += 1;
                        }
                        written.insert(x.rel.clone(), sha.clone());
                    }
                    Err(e) => errors.push(Json::from(format!("{}: {e}", x.rel))),
                }
            }
            _ => unavailable.push(Json::from(x.rel.as_str())),
        }
    }
    let label = label_of(v, entry);
    let summary = pts.iter().find(|p| p.0 == entry).map(|p| p.2.clone()).unwrap_or_default();
    st.set("entryId", entry);
    st.set("at", t);
    st.set("label", label.as_str());
    st.set("summary", summary.as_str());
    st.set("written", Json::Obj(written.into_iter().map(|(k, v)| (k, Json::from(v))).collect()));
    st.set("unavailable", Json::Arr(unavailable.clone()));
    save(v, pid, &st)?;
    Ok(Json::obj()
        .with("ok", errors.is_empty())
        .with("changed", changed)
        .with("removed", removed)
        .with("unavailable", Json::Arr(unavailable))
        .with("errors", Json::Arr(errors))
        .with("state", status(v, pid)?))
}

/// Where the project is: viewing the past (and which point), plus the points
/// around it for Older / Newer.
pub fn status(v: &Vault, pid: &str) -> DbResult<Json> {
    let pts = points(v, pid)?;
    let Some(st) = load(v, pid) else {
        return Ok(Json::obj().with("active", false));
    };
    let entry = st.str_of("entryId").unwrap_or_default();
    let i = pts.iter().position(|p| p.0 == entry);
    let older = i.and_then(|i| pts.get(i + 1)).map(|p| Json::obj().with("id", p.0.as_str()).with("at", p.1).with("summary", p.2.as_str()));
    let newer = i.and_then(|i| if i > 0 { pts.get(i - 1) } else { None }).map(|p| Json::obj().with("id", p.0.as_str()).with("at", p.1).with("summary", p.2.as_str()));
    let at = pts.iter().find(|p| p.0 == entry).map(|p| p.1).unwrap_or(0);
    Ok(Json::obj()
        .with("active", true)
        .with("entryId", entry.as_str())
        .with("at", at)
        .with("summary", st.str_of("summary").unwrap_or_default())
        .with("unavailable", st.get("unavailable").cloned().unwrap_or(Json::Arr(vec![])))
        .with("older", older.unwrap_or(Json::Null))
        .with("newer", newer.unwrap_or(Json::Null))
        .with("startedAt", st.get("startedAt").cloned().unwrap_or(Json::Null)))
}

/// Saves edits made while viewing the past into each file's history: any
/// file that is neither as the past point had it nor as it was now.
fn keep_edits(v: &Vault, pid: &str, root: &Path, st: &Json, now_files: &[(String, String)]) -> DbResult<i64> {
    let label = st.str_of("label").unwrap_or_default();
    let written: HashMap<String, String> = match st.get("written") {
        Some(Json::Obj(w)) => w.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string())).collect(),
        _ => HashMap::new(),
    };
    let now: HashMap<&str, &str> = now_files.iter().map(|(r, s)| (r.as_str(), s.as_str())).collect();
    let mut rels: Vec<&str> = written.keys().map(|k| k.as_str()).chain(now.keys().copied()).collect();
    rels.sort();
    rels.dedup();
    let mut n = 0;
    {
        for rel in rels {
            let Ok(path) = safe_join(root, rel) else { continue };
            let Ok(disk) = sha256_file(&path) else { continue };
            if written.get(rel).map(|s| s.as_str()) == Some(disk.as_str()) || now.get(rel) == Some(&disk.as_str()) {
                continue;
            }
            if let Some(f) = v.db.one("SELECT * FROM files WHERE project_id=? AND rel_path=?", p![pid, rel])? {
                versions::store(v, &path, &disk)?;
                let size = std::fs::metadata(&path).map(|m| m.len() as i64).unwrap_or(0);
                versions::insert_version(v, &f, &disk, size, "manual", &format!("Edited while viewing {label}"), "", "")?;
                n += 1;
            }
        }
    }
    Ok(n)
}

/// Back to now: every file exactly as it was before going back.
pub fn back(v: &Vault, pid: &str) -> DbResult<Json> {
    let st = load(v, pid).ok_or("This project isn't viewing the past")?;
    let root = projects::root_of(v, pid)?;
    let sid = st.str_of("snapshotId").unwrap_or_default();
    let now_files: Vec<(String, String)> = v.db.query("SELECT rel_path, sha256 FROM snapshot_files WHERE snapshot_id=?", p![sid.as_str()])?.iter().map(|r| (r.s("rel_path"), r.s("sha256"))).collect();
    let kept = keep_edits(v, pid, &root, &st, &now_files)?;
    let in_now: HashSet<&str> = now_files.iter().map(|x| x.0.as_str()).collect();
    // removals first (see go): files a jump put back that aren't part of now (their edits were saved above)
    if let Some(Json::Obj(w)) = st.get("written") {
        for (rel, _) in w {
            if !in_now.contains(rel.as_str()) {
                if let Ok(path) = safe_join(&root, rel) {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
    }
    let mut errors = Vec::new();
    let _p = crate::progress::begin("Going back to now", now_files.len() as i64);
    for (rel, sha) in &now_files {
        crate::progress::tick();
        if let Err(e) = put(v, &root, rel, sha) {
            errors.push(Json::from(format!("{rel}: {e}")));
        }
    }
    if !errors.is_empty() {
        // stay in the past view so Back can be tried again
        return Ok(Json::obj().with("ok", false).with("errors", Json::Arr(errors)).with("keptEdits", kept));
    }
    v.db.exec("DELETE FROM meta WHERE key=?", p![key(pid)])?;
    snapshots::delete(v, &sid)?;
    files::scan(v, pid)?;
    Ok(Json::obj().with("ok", true).with("keptEdits", kept).with("state", status(v, pid)?))
}

/// Make the version being viewed the current one. The saved "now" is kept for
/// 30 days as a snapshot, so you can still return to it.
pub fn keep(v: &Vault, pid: &str) -> DbResult<Json> {
    let st = load(v, pid).ok_or("This project isn't viewing the past")?;
    let sid = st.str_of("snapshotId").unwrap_or_default();
    let label = st.str_of("label").unwrap_or_default();
    let summary = st.str_of("summary").unwrap_or_default();
    v.db.exec("UPDATE snapshots SET name=? WHERE id=?", p![format!("Before going back to {label}"), sid.as_str()])?;
    snapshots::set_expiry(v, &sid, Some(now_ms() + 30 * 86_400_000))?;
    v.db.exec("DELETE FROM meta WHERE key=?", p![key(pid)])?;
    let rep = files::scan(v, pid)?;
    timeline::add(
        v,
        pid,
        "snapshot",
        &format!("Went back to {label}"),
        &format!("The project is now as it was after “{summary}” ({} files changed back). How it was before is kept for 30 days as the snapshot “Before going back to {label}”.", rep.modified + rep.added + rep.missing),
        Some(("snapshot", &sid)),
        false,
    )?;
    Ok(Json::obj().with("ok", true).with("snapshotId", sid).with("state", status(v, pid)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::Json;
    use std::fs;

    fn bump(p: &Path, s: &str, secs: u64) {
        fs::write(p, s).unwrap();
        let f = fs::File::options().append(true).open(p).unwrap();
        f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(secs)).unwrap();
    }

    fn entry(v: &Vault, pid: &str, like: &str) -> String {
        v.db.one("SELECT id FROM timeline WHERE project_id=? AND summary LIKE ? ORDER BY at DESC LIMIT 1", p![pid, like]).unwrap().unwrap().s("id")
    }

    #[test]
    fn go_back_flip_and_return_exactly() {
        let (t, v) = crate::testutil::vault();
        let d = t.0.join("Gunsmith");
        fs::create_dir_all(d.join("img")).unwrap();
        fs::write(d.join("app.js"), "v1").unwrap();
        fs::write(d.join("img/logo.png"), "png1").unwrap();
        fs::write(d.join("old.css"), "body{}").unwrap();
        let pid = crate::api::dispatch(&v, "projects.create", &Json::obj().with("name", "Gunsmith").with("category", "software").with("linkPath", d.to_string_lossy().to_string())).unwrap().str_of("id").unwrap();
        files::scan(&v, &pid).unwrap();
        let first = entry(&v, &pid, "Indexed%");
        std::thread::sleep(std::time::Duration::from_millis(2100));
        // edit 1: app.js v2 + a new file
        bump(&d.join("app.js"), "v2", 5);
        fs::write(d.join("new.js"), "added later").unwrap();
        files::scan(&v, &pid).unwrap();
        let second = entry(&v, &pid, "File changes%");
        std::thread::sleep(std::time::Duration::from_millis(2100));
        // edit 2: app.js v3, delete a stylesheet and the logo (images aren't
        // versioned in a software project, so the logo can't come back)
        bump(&d.join("app.js"), "v3 now", 10);
        fs::remove_file(d.join("old.css")).unwrap();
        fs::remove_file(d.join("img/logo.png")).unwrap();
        files::scan(&v, &pid).unwrap();

        // back to the start
        let r = go(&v, &pid, &first).unwrap();
        assert_eq!(r.get("ok").and_then(|x| x.as_bool()), Some(true), "{}", r.pretty());
        assert_eq!(fs::read_to_string(d.join("app.js")).unwrap(), "v1");
        assert!(!d.join("new.js").exists(), "didn't exist then");
        assert_eq!(fs::read_to_string(d.join("old.css")).unwrap(), "body{}", "deleted since: back");
        let un = r.get("unavailable").unwrap().as_arr().unwrap();
        assert_eq!(un.len(), 1, "{}", r.pretty());
        assert_eq!(un[0].as_str(), Some("img/logo.png"), "no copy from then: reported, not faked");
        assert!(active(&v, &pid));
        // scans are paused: nothing recorded
        let n_events = v.db.scalar_i64("SELECT count(*) FROM file_events", p![]).unwrap();
        files::scan(&v, &pid).unwrap();
        assert_eq!(v.db.scalar_i64("SELECT count(*) FROM file_events", p![]).unwrap(), n_events);
        // flip to the middle point
        let s = status(&v, &pid).unwrap();
        assert!(s.get("newer").unwrap().str_of("id").is_some());
        go(&v, &pid, &second).unwrap();
        assert_eq!(fs::read_to_string(d.join("app.js")).unwrap(), "v2");
        assert_eq!(fs::read_to_string(d.join("new.js")).unwrap(), "added later");
        // edit while in the past, then back to now
        fs::write(d.join("app.js"), "tried something").unwrap();
        let b = back(&v, &pid).unwrap();
        assert_eq!(b.get("ok").and_then(|x| x.as_bool()), Some(true), "{}", b.pretty());
        assert_eq!(b.get("keptEdits").and_then(|x| x.as_i64()), Some(1));
        assert_eq!(fs::read_to_string(d.join("app.js")).unwrap(), "v3 now");
        assert!(!d.join("old.css").exists(), "still deleted now");
        assert!(d.join("new.js").exists());
        assert!(!active(&v, &pid));
        // the edit is in history, and returning recorded no changes
        let fid = v.db.one("SELECT id FROM files WHERE rel_path='app.js'", p![]).unwrap().unwrap().s("id");
        let tried = crate::util::sha256_bytes(b"tried something");
        assert!(versions::list(&v, &fid).unwrap().as_arr().unwrap().iter().any(|x| x.str_of("sha256").as_deref() == Some(tried.as_str())));
        let r = files::scan(&v, &pid).unwrap();
        assert_eq!(r.modified + r.added + r.missing, 0, "back to now exactly");
    }

    #[test]
    fn keep_makes_the_past_current_and_blocks_writes_meanwhile() {
        let (t, v) = crate::testutil::vault();
        let d = t.0.join("P");
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("a.txt"), "old").unwrap();
        let pid = crate::api::dispatch(&v, "projects.create", &Json::obj().with("name", "P").with("linkPath", d.to_string_lossy().to_string())).unwrap().str_of("id").unwrap();
        files::scan(&v, &pid).unwrap();
        let first = entry(&v, &pid, "Indexed%");
        std::thread::sleep(std::time::Duration::from_millis(2100));
        bump(&d.join("a.txt"), "new", 5);
        files::scan(&v, &pid).unwrap();
        crate::api::dispatch(&v, "timeTravel.go", &Json::obj().with("projectId", pid.as_str()).with("entryId", first.as_str())).unwrap();
        let fid = v.db.one("SELECT id FROM files WHERE rel_path='a.txt'", p![]).unwrap().unwrap().s("id");
        let e = crate::api::dispatch(&v, "versions.save", &Json::obj().with("fileId", fid.as_str()).with("note", "x")).unwrap_err();
        assert!(e.contains("Back to now"), "{e}");
        crate::api::dispatch(&v, "timeTravel.keep", &Json::obj().with("projectId", pid.as_str())).unwrap();
        assert_eq!(fs::read_to_string(d.join("a.txt")).unwrap(), "old");
        assert!(!active(&v, &pid));
        let snap = v.db.one("SELECT name, expires_at FROM snapshots WHERE project_id=?", p![pid.as_str()]).unwrap().unwrap();
        assert!(snap.s("name").starts_with("Before going back to"));
        assert!(snap.oi("expires_at").is_some());
        assert!(v.db.one("SELECT 1 FROM timeline WHERE summary LIKE 'Went back to%'", p![]).unwrap().is_some());
    }
}
