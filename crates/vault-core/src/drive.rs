//! Backup drive: a complete, incremental backup on another drive.
//!
//! Unlike the export-style backups in `backup.rs`, a backup drive holds
//! everything needed to get back to where you were if this PC's drive dies:
//! the current project files, every stored version, snapshot and checkpoint
//! (the `objects/` store), and the database.
//!
//! Layout, inside `<chosen folder>/Mothball Backup/`:
//!   objects/ab/cdef…            file contents, named by SHA-256 (shared by
//!                               every run, so unchanged files are copied once)
//!   runs/<run id>/vault.db      the database at that point
//!   runs/<run id>/manifest.json every project file at that point → object
//!   runs/<run id>/objects.txt   the history objects that database refers to
//!   runs/<run id>/summary.json  small summary for listing runs
//!   store/history, store/snapshots, pictures/   portable metadata
//!
//! A run is written to `runs/.<id>.partial/` and only renamed into place once
//! every object it refers to has been checked, so a drive pulled out halfway
//! leaves an incomplete folder that is never mistaken for a backup.
//!
//! Copying happens without holding the vault: the vault is only used briefly
//! to plan a run (database copy + file list) and to record the result, so the
//! app stays usable while gigabytes are copied.

use crate::db::{Db, DbResult};
use crate::json::Json;
use crate::util::{atomic_write, iso_utc, new_id, now_ms, safe_join, sha256_file, Sha256};
use crate::{p, projects, schema, versions, Vault};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

mod copying;
mod runs;
mod reading;
#[cfg(test)]
mod tests;

pub(crate) use copying::*;
pub use runs::*;
pub use reading::*;

pub const FOLDER: &str = "Mothball Backup";
const FORMAT: i64 = 1;
const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;

/// Gives a closure access to the vault (under the app's lock).
pub type With<'a> = &'a dyn Fn(&mut dyn FnMut(&Vault));
/// Progress: what is happening, items done, items total, bytes copied.
pub type Progress<'a> = &'a dyn Fn(&str, i64, i64, i64);

pub(crate) fn with<T>(w: With, f: impl FnOnce(&Vault) -> DbResult<T>) -> DbResult<T> {
    let mut f = Some(f);
    let mut out = None;
    w(&mut |v| {
        if let Some(f) = f.take() {
            out = Some(f(v));
        }
    });
    out.unwrap_or_else(|| Err("The vault isn't open".into()))
}

// ---------------------------------------------------------------- settings

fn meta_json(v: &Vault, key: &str) -> Json {
    let s = v.db.one("SELECT value FROM meta WHERE key=?", p![key]).ok().flatten().map(|r| r.s("value")).unwrap_or_default();
    Json::parse(&s).unwrap_or(Json::obj())
}
fn meta_put(v: &Vault, key: &str, j: &Json) -> DbResult<()> {
    v.db.exec("INSERT INTO meta(key,value) VALUES (?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", p![key, j.to_string()])?;
    Ok(())
}

fn vault_id(v: &Vault) -> DbResult<String> {
    if let Some(r) = v.db.one("SELECT value FROM meta WHERE key='vault_id'", p![])? {
        if !r.s("value").is_empty() {
            return Ok(r.s("value"));
        }
    }
    let id = new_id();
    v.db.exec("INSERT INTO meta(key,value) VALUES ('vault_id',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", p![id.clone()])?;
    Ok(id)
}

pub fn settings(v: &Vault) -> DbResult<Json> {
    let j = meta_json(v, "backup_drive");
    Ok(Json::obj()
        .with("enabled", j.get("enabled").and_then(|x| x.as_bool()).unwrap_or(false))
        .with("dest", j.str_of("dest").unwrap_or_default())
        .with("everyHours", j.get("everyHours").and_then(|x| x.as_f64()).unwrap_or(24.0))
        .with("keep", j.get("keep").and_then(|x| x.as_i64()).unwrap_or(30))
        .with("enabledAt", j.get("enabledAt").cloned().unwrap_or(Json::Null)))
}

pub fn set_settings(v: &Vault, s: &Json) -> DbResult<Json> {
    let mut cur = settings(v)?;
    let was_on = cur.get("enabled").and_then(|x| x.as_bool()).unwrap_or(false);
    for k in ["enabled", "dest", "everyHours", "keep"] {
        if let Some(x) = s.get(k) {
            cur.set(k, x.clone());
        }
    }
    let on = cur.get("enabled").and_then(|x| x.as_bool()).unwrap_or(false);
    let dest = cur.str_of("dest").unwrap_or_default();
    if on && (dest.trim().is_empty() || !Path::new(&dest).is_dir()) {
        return Err("Choose a folder on the backup drive (the drive has to be connected) before turning this on".into());
    }
    let h = cur.get("everyHours").and_then(|x| x.as_f64()).unwrap_or(24.0);
    if !(1.0..=720.0).contains(&h) {
        return Err("Back up between every hour and every 30 days".into());
    }
    let keep = cur.get("keep").and_then(|x| x.as_i64()).unwrap_or(30);
    if !(3..=1000).contains(&keep) {
        return Err("Keep between 3 and 1000 backups".into());
    }
    if on && !was_on {
        cur.set("enabledAt", now_ms());
    }
    meta_put(v, "backup_drive", &cur)?;
    settings(v)
}

/// The `Mothball Backup` folder for a chosen destination (which may itself
/// already be that folder).
pub fn root_of(dest: &Path) -> PathBuf {
    if dest.file_name().map(|n| n == FOLDER).unwrap_or(false) {
        dest.to_path_buf()
    } else {
        dest.join(FOLDER)
    }
}

// ---------------------------------------------------------------- same drive?

#[cfg(unix)]
fn disk_id(p: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(p).ok().map(|m| m.dev().to_string())
}
#[cfg(windows)]
fn disk_id(p: &Path) -> Option<String> {
    use std::path::{Component, Prefix};
    let c = std::fs::canonicalize(p).ok()?;
    match c.components().next()? {
        Component::Prefix(px) => Some(match px.kind() {
            Prefix::Disk(d) | Prefix::VerbatimDisk(d) => format!("{}:", (d as char).to_ascii_uppercase()),
            Prefix::UNC(s, h) | Prefix::VerbatimUNC(s, h) => format!(r"\\{}\{}", s.to_string_lossy(), h.to_string_lossy()).to_lowercase(),
            _ => px.as_os_str().to_string_lossy().to_uppercase(),
        }),
        _ => None,
    }
}
#[cfg(not(any(unix, windows)))]
fn disk_id(_p: &Path) -> Option<String> {
    None
}

fn drive_label(p: &Path) -> String {
    #[cfg(windows)]
    {
        if let Some(d) = disk_id(p) {
            return d;
        }
    }
    projects::display_path(p)
}

/// What would be lost together with the backup if the drive holding `dest`
/// failed: Mothball's own data, its version store, and projects on it.
pub fn check(v: &Vault, dest: &Path) -> DbResult<Json> {
    let available = dest.is_dir();
    let mut same: Vec<Json> = Vec::new();
    if let Some(d) = available.then(|| disk_id(dest)).flatten() {
        let mut add = |what: String, p: &Path| {
            if disk_id(p).as_deref() == Some(d.as_str()) {
                same.push(Json::obj().with("what", what).with("path", projects::display_path(p)));
            }
        };
        add("Mothball's data".into(), &v.data_dir);
        let store = versions::storage_root(v);
        if store != v.data_dir {
            add("File history".into(), &store);
        }
        for r in v.db.query("SELECT name, root_path FROM projects ORDER BY name", p![])? {
            add(r.s("name"), Path::new(&r.s("root_path")));
        }
    }
    let root = root_of(dest);
    let runs = if root.join("runs").is_dir() { list_runs_in(&root).len() } else { 0 };
    Ok(Json::obj()
        .with("available", available)
        .with("drive", if available { drive_label(dest) } else { String::new() })
        .with("sameDisk", Json::Arr(same))
        .with("existingRuns", runs))
}

// ---------------------------------------------------------------- status

static PROGRESS: Mutex<Option<Json>> = Mutex::new(None);
static LAST_JOB: Mutex<Option<Json>> = Mutex::new(None);
static QUEUE: Mutex<Vec<Job>> = Mutex::new(Vec::new());

fn state(v: &Vault) -> Json {
    meta_json(v, "backup_drive_state")
}

pub fn status(v: &Vault) -> DbResult<Json> {
    let s = settings(v)?;
    let st = state(v);
    let dest = s.str_of("dest").unwrap_or_default();
    let enabled = s.get("enabled").and_then(|x| x.as_bool()).unwrap_or(false);
    let available = !dest.is_empty() && Path::new(&dest).is_dir();
    let every = (s.get("everyHours").and_then(|x| x.as_f64()).unwrap_or(24.0) * HOUR as f64) as i64;
    let last_ok = st.get("lastOk").and_then(|x| x.as_i64());
    let since = last_ok.or(s.get("enabledAt").and_then(|x| x.as_i64()));
    let overdue = enabled && since.map(|t| now_ms() - t > (3 * DAY).max(3 * every)).unwrap_or(false);
    let mut out = s.clone();
    out.set("available", available);
    out.set("lastRun", st.get("lastRun").cloned().unwrap_or(Json::Null));
    out.set("lastOk", st.get("lastOk").cloned().unwrap_or(Json::Null));
    out.set("lastResult", st.get("lastResult").cloned().unwrap_or(Json::Null));
    out.set("lastVerify", st.get("lastVerify").cloned().unwrap_or(Json::Null));
    out.set("lastComplete", st.get("lastComplete").cloned().unwrap_or(Json::Null));
    // a run marked started with no job running: the app closed or crashed mid-run
    let busy = PROGRESS.lock().map(|p| p.is_some()).unwrap_or(true);
    let interrupted = if !busy { st.get("running").and_then(|r| r.get("at")).cloned() } else { None };
    out.set("interrupted", interrupted.or_else(|| st.get("lastInterrupted").cloned()).unwrap_or(Json::Null));
    // one word for the state of backups, for the UI
    let res = st.get("lastResult");
    let state_word = if !busy && st.get("running").is_some() {
        "interrupted"
    } else if !available {
        "waitingForDrive"
    } else {
        match (res.and_then(|r| r.get("ok")).and_then(|x| x.as_bool()), res.and_then(|r| r.str_of("status"))) {
            (None, _) => "none",
            (Some(true), Some(s)) if s == "warnings" => "completedWithWarnings",
            (Some(true), Some(s)) if s == "incomplete" => "incomplete",
            (Some(true), _) => "completed",
            (Some(false), Some(s)) if s == "noSpace" => "noSpace",
            (Some(false), Some(s)) if s == "driveMissing" => "waitingForDrive",
            (Some(false), _) => "failed",
        }
    };
    out.set("state", state_word);
    out.set("nextRun", if enabled { Json::from(last_ok.map(|t| t + every).unwrap_or_else(now_ms)) } else { Json::Null });
    out.set("overdue", overdue);
    out.set("running", PROGRESS.lock().map(|p| p.clone()).unwrap_or(None).unwrap_or(Json::Null));
    out.set("queued", QUEUE.lock().map(|q| q.len()).unwrap_or(0));
    out.set("lastJob", LAST_JOB.lock().map(|p| p.clone()).unwrap_or(None).unwrap_or(Json::Null));
    Ok(out)
}

/// Whether a scheduled backup should start now.
fn due(v: &Vault, became_available: bool) -> bool {
    let Ok(s) = settings(v) else { return false };
    if !s.get("enabled").and_then(|x| x.as_bool()).unwrap_or(false) {
        return false;
    }
    let dest = s.str_of("dest").unwrap_or_default();
    if dest.is_empty() || !Path::new(&dest).is_dir() {
        return false;
    }
    let st = state(v);
    let now = now_ms();
    let every = (s.get("everyHours").and_then(|x| x.as_f64()).unwrap_or(24.0) * HOUR as f64) as i64;
    let last_ok = st.get("lastOk").and_then(|x| x.as_i64()).unwrap_or(0);
    if now - last_ok < every {
        return false;
    }
    // after a failure, wait a bit before trying again — unless the drive was
    // just plugged back in
    let failed = st.get("lastResult").and_then(|r| r.get("ok")).and_then(|x| x.as_bool()) == Some(false);
    let last_try = st.get("lastRun").and_then(|x| x.as_i64()).unwrap_or(0);
    !(failed && !became_available && now - last_try < 15 * 60_000)
}

// ---------------------------------------------------------------- background

#[derive(Clone)]
pub enum Job {
    Backup,
    Verify,
    RestoreProject { dest: Option<PathBuf>, run: String, project: String, overwrite: bool },
    RestoreAll { dest: Option<PathBuf>, run: String },
}

/// Queues a job for the background worker (see [`start`]).
pub fn enqueue(job: Job) -> DbResult<Json> {
    let busy = PROGRESS.lock().map(|p| p.is_some()).unwrap_or(false);
    let mut q = QUEUE.lock().map_err(|_| "busy")?;
    if busy || !q.is_empty() {
        return Err("The backup drive is busy. Wait for the current job to finish".into());
    }
    q.push(job);
    Ok(Json::obj().with("queued", true))
}

pub fn run_job(w: With, job: &Job, progress: Progress) -> Json {
    let r = match job {
        Job::Backup => {
            // files added since the last check belong in it too; one project
            // at a time, so the app stays usable in between
            let ids = with(w, |v| Ok(v.db.query("SELECT id FROM projects", p![])?.iter().map(|r| r.s("id")).collect::<Vec<_>>())).unwrap_or_default();
            for (i, id) in ids.iter().enumerate() {
                progress("Looking for changes", i as i64, ids.len() as i64, 0);
                crate::files::refresh(w, id);
            }
            backup(w, progress)
        }
        Job::Verify => verify(w, progress),
        Job::RestoreProject { dest, run, project, overwrite } => restore_project(w, dest.as_deref(), run, project, *overwrite, progress),
        Job::RestoreAll { dest, run } => restore_all(w, dest.as_deref(), run, progress),
    };
    let kind = match job {
        Job::Backup => "backup",
        Job::Verify => "verify",
        Job::RestoreProject { .. } => "restoreProject",
        Job::RestoreAll { .. } => "restoreAll",
    };
    let mut j = r.unwrap_or_else(|e| Json::obj().with("ok", false).with("error", e));
    if j.get("kind").is_none() {
        j.set("kind", kind);
    }
    j.set("finishedAt", now_ms());
    j
}

/// Background worker: makes scheduled backups (including as soon as the drive
/// is plugged back in) and runs queued jobs, copying without holding the vault.
pub fn start(locker: crate::printers::Locker) {
    std::thread::spawn(move || {
        let w = |f: &mut dyn FnMut(&Vault)| locker(f);
        let mut was_available = true;
        let mut tick = 0u64;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            tick += 1;
            let mut job = QUEUE.lock().ok().and_then(|mut q| if q.is_empty() { None } else { Some(q.remove(0)) });
            if job.is_none() && tick % 30 == 1 {
                let available = with(&w, |v| {
                    let d = settings(v)?.str_of("dest").unwrap_or_default();
                    Ok(!d.is_empty() && Path::new(&d).is_dir())
                })
                .unwrap_or(false);
                let became = available && !was_available;
                was_available = available;
                if with(&w, |v| Ok(due(v, became))).unwrap_or(false) {
                    job = Some(Job::Backup);
                }
            }
            let Some(job) = job else { continue };
            if let Ok(mut p) = PROGRESS.lock() {
                *p = Some(Json::obj().with("phase", "Starting").with("done", 0).with("total", 0).with("bytes", 0));
            }
            let started = now_ms();
            let progress = |phase: &str, done: i64, total: i64, bytes: i64| {
                if let Ok(mut p) = PROGRESS.lock() {
                    *p = Some(Json::obj().with("phase", phase).with("done", done).with("total", total).with("bytes", bytes).with("startedAt", started));
                }
            };
            let r = run_job(&w, &job, &progress);
            if let Ok(mut l) = LAST_JOB.lock() {
                *l = Some(r);
            }
            if let Ok(mut p) = PROGRESS.lock() {
                *p = None;
            }
        }
    });
}
