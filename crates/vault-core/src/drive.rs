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

pub const FOLDER: &str = "Mothball Backup";
const FORMAT: i64 = 1;
const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;

/// Gives a closure access to the vault (under the app's lock).
pub type With<'a> = &'a dyn Fn(&mut dyn FnMut(&Vault));
/// Progress: what is happening, items done, items total, bytes copied.
pub type Progress<'a> = &'a dyn Fn(&str, i64, i64, i64);

fn with<T>(w: With, f: impl FnOnce(&Vault) -> DbResult<T>) -> DbResult<T> {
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

// ---------------------------------------------------------------- copying

enum CopyErr {
    /// reading the source failed (file gone, locked…)
    Src(std::io::Error),
    /// the content isn't what was expected (changed while copying)
    Changed,
    /// writing to the backup drive failed: stop the run
    Dst(std::io::Error),
}

fn hash_file(p: &Path) -> std::io::Result<String> {
    #[cfg(test)]
    if let Some(e) = fault::get(p, "read") {
        return Err(e);
    }
    sha256_file(p)
}

/// `std::fs::metadata`, with test faults.
fn meta(p: &Path) -> std::io::Result<std::fs::Metadata> {
    #[cfg(test)]
    if let Some(e) = fault::get(p, "meta") {
        return Err(e);
    }
    std::fs::metadata(p)
}

/// Tests make chosen paths fail with a chosen error (permission denied, a
/// locked file…), which can't be produced for real everywhere (root, Linux).
#[cfg(test)]
pub(crate) mod fault {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};
    thread_local!(static F: RefCell<Vec<(PathBuf, &'static str, std::io::ErrorKind, Option<i32>)>> = const { RefCell::new(Vec::new()) });
    pub fn set(p: &Path, op: &'static str, kind: std::io::ErrorKind) {
        F.with(|f| f.borrow_mut().push((p.to_path_buf(), op, kind, None)));
    }
    pub fn clear() {
        F.with(|f| f.borrow_mut().clear());
    }
    pub fn get(p: &Path, op: &str) -> Option<std::io::Error> {
        F.with(|f| f.borrow().iter().find(|x| x.0 == p && x.1 == op).map(|x| x.3.map(std::io::Error::from_raw_os_error).unwrap_or_else(|| std::io::Error::new(x.2, "injected"))))
    }
}

/// Why a file couldn't be backed up: a short code and words for people.
/// "Not found" is never passed here unless the folder it was in went away;
/// a file that's simply gone was deleted and isn't a problem.
fn classify(e: &std::io::Error, root_gone: bool) -> (&'static str, String) {
    use std::io::ErrorKind as K;
    if root_gone {
        return ("unavailable", "the project folder went away during the backup (drive unplugged or network folder offline)".into());
    }
    // Windows: sharing / lock violation, device not ready, network gone
    match e.raw_os_error() {
        #[cfg(windows)]
        Some(32) | Some(33) => return ("locked", "another program has it open and locked".into()),
        #[cfg(windows)]
        Some(21) | Some(53) | Some(59) | Some(64) | Some(67) | Some(1231) => return ("unavailable", format!("the drive or network folder isn't responding ({e})")),
        _ => {}
    }
    match e.kind() {
        K::PermissionDenied => ("permission", "access was denied (no permission, or another program has it locked)".into()),
        K::Interrupted | K::TimedOut | K::WouldBlock => ("temporary", format!("a temporary error, it'll be tried again next time ({e})")),
        _ => ("io", format!("couldn't read it ({e})")),
    }
}

/// Free space on the drive holding `p`, in bytes (None if unknown).
fn free_space(p: &Path) -> Option<u64> {
    #[cfg(test)]
    if let Some(n) = TEST_FREE.with(|f| f.get()) {
        return Some(n);
    }
    sys_free_space(p)
}
#[cfg(test)]
thread_local!(static TEST_FREE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) });

#[cfg(windows)]
fn sys_free_space(p: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    extern "system" {
        fn GetDiskFreeSpaceExW(dir: *const u16, avail: *mut u64, total: *mut u64, free: *mut u64) -> i32;
    }
    let w: Vec<u16> = p.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let (mut a, mut t, mut f) = (0u64, 0u64, 0u64);
    (unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut a, &mut t, &mut f) } != 0).then_some(a)
}
#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
fn sys_free_space(p: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    // glibc/musl struct statvfs on 64-bit Linux
    #[repr(C)]
    struct StatVfs {
        bsize: u64,
        frsize: u64,
        blocks: u64,
        bfree: u64,
        bavail: u64,
        rest: [u64; 6],
        spare: [i32; 6],
    }
    extern "C" {
        fn statvfs(path: *const std::os::raw::c_char, buf: *mut StatVfs) -> i32;
    }
    let c = std::ffi::CString::new(p.as_os_str().as_bytes()).ok()?;
    let mut b: StatVfs = unsafe { std::mem::zeroed() };
    (unsafe { statvfs(c.as_ptr(), &mut b) } == 0).then(|| b.bavail.saturating_mul(b.frsize.max(1)))
}
#[cfg(not(any(windows, all(target_os = "linux", target_pointer_width = "64"))))]
fn sys_free_space(_p: &Path) -> Option<u64> {
    None
}

/// Refuses early when a restore won't fit. `needs`: folder (may not exist yet)
/// and bytes; folders on the same drive are added up.
pub(crate) fn check_space(needs: &[(PathBuf, u64)]) -> DbResult<()> {
    let mut by_disk: BTreeMap<String, (PathBuf, u64)> = BTreeMap::new();
    for (p, n) in needs.iter().filter(|x| x.1 > 0) {
        let Some(at) = p.ancestors().find(|a| a.is_dir()) else { continue };
        let e = by_disk.entry(disk_id(at).unwrap_or_else(|| at.to_string_lossy().to_string())).or_insert((at.to_path_buf(), 0));
        e.1 += n;
    }
    for (at, need) in by_disk.values() {
        if let Some(free) = free_space(at) {
            if free < need + SPACE_MARGIN {
                return Err(format!("Not enough space on {}: this needs {}, and {} is free. Nothing was changed.", drive_label(at), human(*need + SPACE_MARGIN), human(free)));
            }
        }
    }
    Ok(())
}

/// Copies `src` to the object `dst`, via a temporary file that is synced,
/// read back and checked before being renamed into place.
fn copy_verified(src: &Path, dst: &Path, expect: &str) -> Result<i64, CopyErr> {
    let dir = dst.parent().unwrap();
    // only the last level (objects/ab) is ever created: if the drive went
    // away, this fails instead of quietly re-creating the folders elsewhere
    if !dir.is_dir() {
        if let Err(e) = std::fs::create_dir(dir) {
            if !dir.is_dir() {
                return Err(CopyErr::Dst(e));
            }
        }
    }
    let tmp = dir.join(format!(".tmp-{}", &new_id()[..12]));
    #[cfg(test)]
    if let Some(e) = fault::get(src, "read") {
        return Err(CopyErr::Src(e));
    }
    let mut input = std::fs::File::open(src).map_err(CopyErr::Src)?;
    let res = (|| {
        let mut out = std::fs::File::create(&tmp).map_err(CopyErr::Dst)?;
        let mut h = Sha256::new();
        let mut buf = vec![0u8; 1 << 20];
        let mut n = 0i64;
        loop {
            let k = input.read(&mut buf).map_err(CopyErr::Src)?;
            if k == 0 {
                break;
            }
            h.update(&buf[..k]);
            out.write_all(&buf[..k]).map_err(CopyErr::Dst)?;
            n += k as i64;
        }
        out.sync_all().map_err(CopyErr::Dst)?;
        drop(out);
        if h.hex() != expect {
            return Err(CopyErr::Changed);
        }
        if hash_file(&tmp).map_err(CopyErr::Dst)? != expect {
            return Err(CopyErr::Dst(std::io::Error::other("the copy on the backup drive doesn't match (failing drive?)")));
        }
        if dst.exists() {
            let _ = std::fs::remove_file(&tmp);
        } else {
            std::fs::rename(&tmp, dst).map_err(CopyErr::Dst)?;
        }
        Ok(n)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

fn obj_path(root: &Path, sha: &str) -> PathBuf {
    root.join("objects").join(&sha[..2]).join(&sha[2..])
}

fn valid_sha(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit())
}

/// A friendlier message for a failed write to the backup drive.
fn drive_error(dest: &Path, e: &std::io::Error) -> String {
    if !dest.is_dir() {
        return "The backup drive was disconnected during the backup. Nothing was lost. It will finish the next time the drive is connected.".into();
    }
    if matches!(e.raw_os_error(), Some(28) | Some(39) | Some(112)) || e.kind() == std::io::ErrorKind::StorageFull {
        return "The backup drive is full. Free some space on it, or keep fewer backups.".into();
    }
    format!("Writing to the backup drive failed: {e}")
}

/// Copies files that are new or a different size into `to` (never deletes).
/// `base` (an ancestor of `to`) must exist: folders are never created above it.
/// Files that can't be read are returned with the reason, never dropped quietly.
/// (files copied, bytes copied, unreadable files with the reason)
type Mirrored = (i64, i64, Vec<(String, String)>);

fn mirror_dir(from: &Path, to: &Path, base: &Path) -> Result<Mirrored, std::io::Error> {
    let (mut n, mut bytes, mut unread) = (0, 0, Vec::new());
    if !from.is_dir() {
        return Ok((0, 0, unread));
    }
    let w = crate::files::walk(from, &crate::files::Ignore::parse(""));
    for e in &w.errors {
        unread.push((String::new(), e.clone()));
    }
    for (rel, seen) in &w.files {
        let (Ok(src), Ok(dst)) = (safe_join(from, rel), safe_join(to, rel)) else {
            unread.push((rel.clone(), "unsafe path".into()));
            continue;
        };
        if std::fs::metadata(&dst).map(|m| m.len() as i64 == seen.size).unwrap_or(false) {
            continue;
        }
        if !base.is_dir() {
            return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "the folder went away"));
        }
        std::fs::create_dir_all(dst.parent().unwrap())?;
        let tmp = dst.with_file_name(format!(".tmp-{}", &new_id()[..12]));
        match std::fs::copy(&src, &tmp) {
            Ok(b) => {
                std::fs::rename(&tmp, &dst)?;
                n += 1;
                bytes += b as i64;
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                match std::fs::File::open(&src) {
                    // deleted since it was listed: nothing to back up
                    Err(se) if se.kind() == std::io::ErrorKind::NotFound => {}
                    // the source can't be read: say so, try again next run
                    Err(se) => unread.push((rel.clone(), classify(&se, false).1)),
                    // the source reads fine, so writing failed: stop the run
                    Ok(_) => return Err(e),
                }
            }
        }
    }
    Ok((n, bytes, unread))
}

// ---------------------------------------------------------------- runs

struct PlanFile {
    rel: String,
    sha: Option<String>,
    size: i64,
    mtime: i64,
}
struct PlanProject {
    id: String,
    name: String,
    root: PathBuf,
    files: Vec<PlanFile>,
}
struct Plan {
    dest: PathBuf,
    root: PathBuf,
    run_id: String,
    created_at: i64,
    db_tmp: PathBuf,
    store: PathBuf,
    data_dir: PathBuf,
    managed_root: PathBuf,
    vault_id: String,
    keep: usize,
    projects: Vec<PlanProject>,
}

/// Under the vault lock: copies the database (locally, fast) and lists files.
fn prepare(v: &Vault, dest: &Path) -> DbResult<Plan> {
    if !dest.is_dir() {
        return Err(format!("The backup drive isn't connected ({})", projects::display_path(dest)));
    }
    let root = root_of(dest);
    for sub in ["objects", "runs"] {
        std::fs::create_dir_all(root.join(sub)).map_err(|e| format!("Can't write to {}: {e}", projects::display_path(&root)))?;
    }
    let created_at = now_ms();
    let vid = vault_id(v)?;
    let run_id = format!("{}-{}", iso_utc(created_at).replace([' ', ':'], "-").replace("-UTC", ""), &new_id()[..8]);
    let db_tmp = v.data_dir.join("backups").join(format!(".drive-{run_id}.db"));
    let _ = std::fs::remove_file(&db_tmp);
    std::fs::create_dir_all(db_tmp.parent().unwrap()).map_err(|e| e.to_string())?;
    v.db.exec("VACUUM INTO ?", p![db_tmp.to_string_lossy().to_string()])?;
    let mut list = Vec::new();
    for pr in v.db.query("SELECT id, name, root_path FROM projects ORDER BY name", p![])? {
        let files = v
            .db
            .query("SELECT rel_path, sha256, size, mtime FROM files WHERE project_id=? AND state='present' ORDER BY rel_path", p![pr.s("id")])?
            .into_iter()
            .map(|f| PlanFile { rel: f.s("rel_path"), sha: f.os("sha256"), size: f.i("size"), mtime: f.i("mtime") })
            .collect();
        // viewing the past: the folder holds old files, so keep the previous backup of it
        let root = if crate::timetravel::active(v, &pr.s("id")) { PathBuf::new() } else { PathBuf::from(pr.s("root_path")) };
        list.push(PlanProject { id: pr.s("id"), name: pr.s("name"), root, files });
    }
    let keep = settings(v)?.get("keep").and_then(|x| x.as_i64()).unwrap_or(30).max(1) as usize;
    Ok(Plan {
        dest: dest.to_path_buf(),
        root,
        run_id,
        created_at,
        db_tmp,
        store: versions::storage_root(v),
        data_dir: v.data_dir.clone(),
        managed_root: crate::storage::root(v),
        vault_id: vid,
        keep,
        projects: list,
    })
}

struct RunInfo {
    id: String,
    dir: PathBuf,
    summary: Json,
}

fn list_runs_in(root: &Path) -> Vec<RunInfo> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(root.join("runs")) else { return out };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || !e.path().join("manifest.json").is_file() {
            continue;
        }
        let summary = std::fs::read_to_string(e.path().join("summary.json")).ok().and_then(|s| Json::parse(&s).ok()).unwrap_or(Json::obj());
        out.push(RunInfo { id: name, dir: e.path(), summary });
    }
    out.sort_by_key(|r| -r.summary.get("createdAt").and_then(|x| x.as_i64()).unwrap_or(0));
    out
}

fn read_manifest(dir: &Path) -> DbResult<Json> {
    let s = std::fs::read_to_string(dir.join("manifest.json")).map_err(|e| format!("This backup can't be read: {e}"))?;
    Json::parse(&s).map_err(|_| "This backup's file list is damaged".to_string())
}

fn manifest_files(pj: &Json) -> Vec<(String, String, i64, i64)> {
    pj.get("files")
        .and_then(|x| x.as_arr())
        .map(|a| {
            a.iter()
                .filter_map(|f| {
                    let f = f.as_arr()?;
                    Some((f.first()?.as_str()?.to_string(), f.get(1)?.as_str()?.to_string(), f.get(2)?.as_i64()?, f.get(3).and_then(|x| x.as_i64()).unwrap_or(0)))
                })
                .collect()
        })
        .unwrap_or_default()
}

const README: &str = "This folder is a Mothball backup.\r\n\r\n\
It holds your projects' files, every saved version, snapshot and checkpoint, and Mothball's database, \
as they were at each backup in runs/. File contents are stored once in objects/ (named by their SHA-256), \
so later backups only add what changed.\r\n\r\n\
To get things back, open Mothball → Settings → Backups → Backup drive, choose this folder, and pick a backup. \
You can restore one project's files, or everything (for example on a new PC).\r\n\r\n\
Don't edit or delete files in here by hand: Mothball removes old backups itself, as set in Settings.\r\n";

/// One file that isn't backed up as it is now. `carried_from` is the date of
/// the older copy this run keeps instead; None means this run has no copy.
struct Issue {
    project: String,
    path: String,
    kind: &'static str,
    reason: String,
    carried_from: Option<i64>,
}
impl Issue {
    fn json(&self) -> Json {
        let mut j = Json::obj().with("project", self.project.as_str()).with("path", self.path.as_str()).with("kind", self.kind).with("reason", self.reason.as_str());
        if let Some(t) = self.carried_from {
            j.set("carriedFrom", t);
        }
        j
    }
}

/// How many issues go into the result (the run's problems.json has them all).
const ISSUES_SHOWN: usize = 200;

/// A file row of a manifest: [path, sha, size, mtime, carriedFrom?].
fn row(rel: &str, sha: &str, size: i64, mtime: i64, carried_from: Option<i64>) -> Json {
    let mut r = vec![Json::from(rel), Json::from(sha), Json::from(size), Json::from(mtime)];
    if let Some(t) = carried_from {
        r.push(Json::from(t));
    }
    Json::Arr(r)
}

/// The previous run's copy of each file of a project: path → (sha, size,
/// mtime, date of that copy).
fn previous_copies(prev: Option<&Json>, prev_at: i64, project_id: &str) -> HashMap<String, (String, i64, i64, i64)> {
    let mut out = HashMap::new();
    let Some(pj) = prev.and_then(|m| m.get("projects")?.as_arr()?.iter().find(|p| p.str_of("id").as_deref() == Some(project_id)).cloned()) else { return out };
    let at = pj.get("at").and_then(|x| x.as_i64()).unwrap_or(prev_at);
    for f in pj.get("files").and_then(|x| x.as_arr()).cloned().unwrap_or_default() {
        let Some(a) = f.as_arr() else { continue };
        let (Some(rel), Some(sha), Some(size)) = (a.first().and_then(|x| x.as_str()), a.get(1).and_then(|x| x.as_str()), a.get(2).and_then(|x| x.as_i64())) else { continue };
        let mtime = a.get(3).and_then(|x| x.as_i64()).unwrap_or(0);
        let from = a.get(4).and_then(|x| x.as_i64()).unwrap_or(at);
        out.insert(rel.to_string(), (sha.to_string(), size, mtime, from));
    }
    out
}

/// Whether the object is on the drive and the right size.
fn have_object(root: &Path, sha: &str, size: i64) -> bool {
    valid_sha(sha) && std::fs::metadata(obj_path(root, sha)).map(|m| m.len() as i64 == size).unwrap_or(false)
}

/// About how many bytes a run will copy: objects not on the drive yet.
fn bytes_to_copy(plan: &Plan) -> u64 {
    let root = &plan.root;
    let mut n = std::fs::metadata(&plan.db_tmp).map(|m| m.len()).unwrap_or(0);
    let w = crate::files::walk(&plan.store.join("objects"), &crate::files::Ignore::parse(""));
    for (rel, seen) in &w.files {
        let sha: String = rel.split('/').collect();
        if valid_sha(&sha) && !obj_path(root, &sha).exists() {
            n += seen.size.max(0) as u64;
        }
    }
    for pr in &plan.projects {
        for f in &pr.files {
            if f.sha.as_deref().map(|s| !obj_path(root, s).exists()).unwrap_or(true) {
                n += f.size.max(0) as u64;
            }
        }
    }
    n
}

/// Space the backup drive keeps free, beyond what a run copies.
const SPACE_MARGIN: u64 = 64 << 20;

fn human(n: u64) -> String {
    let f = n as f64;
    if f >= 1e9 {
        format!("{:.1} GB", f / 1e9)
    } else {
        format!("{:.0} MB", (f / 1e6).max(1.0))
    }
}

/// Without the vault: copies everything new to the drive and writes the run.
/// Errors are (kind, message); kind is "driveMissing", "noSpace" or "failed".
fn execute(plan: &Plan, progress: Progress) -> Result<Json, (&'static str, String)> {
    let started = now_ms();
    let root = &plan.root;
    let fail = |e: &std::io::Error| -> (&'static str, String) {
        let msg = drive_error(&plan.dest, e);
        let kind = if !plan.dest.is_dir() {
            "driveMissing"
        } else if msg.contains("is full") {
            "noSpace"
        } else {
            "failed"
        };
        (kind, msg)
    };
    let derr = |e: &std::io::Error| fail(e).1;

    // enough room? If not, first remove backups beyond what's kept (never the
    // protected ones), then check again
    let need = bytes_to_copy(plan);
    let mut pre_pruned = (0, 0);
    if let Some(free) = free_space(root) {
        if free < need + SPACE_MARGIN {
            progress("Making room: removing backups beyond what's kept", 0, 1, 0);
            pre_pruned = prune(root, &plan.vault_id, plan.keep).map_or((0, 0), |p| (p.removed, p.freed));
            let free = free_space(root).unwrap_or(free);
            if free < need + SPACE_MARGIN {
                return Err((
                    "noSpace",
                    format!(
                        "Not enough space on the backup drive: this backup needs about {} and {} is free. Free some space on the drive, keep fewer backups (Settings below), or choose a bigger drive. Your existing backups were left as they are.",
                        human(need + SPACE_MARGIN),
                        human(free)
                    ),
                ));
            }
        }
    }

    let partial = root.join("runs").join(format!(".{}.partial", plan.run_id));
    std::fs::create_dir(&partial).map_err(|e| fail(&e))?;
    let res = (|| -> Result<Json, (&'static str, String)> {
        if !root.join("README.txt").exists() {
            let _ = atomic_write(&root.join("README.txt"), README.as_bytes());
        }
        let mut issues: Vec<Issue> = Vec::new();
        // database
        progress("Copying the database", 0, 1, 0);
        let db_sha = hash_file(&plan.db_tmp).map_err(|e| ("failed", e.to_string()))?;
        let mut bytes = match copy_verified(&plan.db_tmp, &partial.join("vault.db"), &db_sha) {
            Ok(n) => n,
            Err(CopyErr::Dst(e)) => return Err(fail(&e)),
            Err(_) => return Err(("failed", "Couldn't copy the database".into())),
        };

        // history store (versions, snapshots, checkpoints)
        let mut store: Vec<(String, i64)> = Vec::new();
        let local_objects = plan.store.join("objects");
        if local_objects.is_dir() {
            let w = crate::files::walk(&local_objects, &crate::files::Ignore::parse(""));
            for e in &w.errors {
                issues.push(Issue { project: String::new(), path: "saved versions".into(), kind: "io", reason: e.clone(), carried_from: None });
            }
            for (rel, seen) in &w.files {
                let sha: String = rel.split('/').collect();
                if valid_sha(&sha) && rel.len() == 65 {
                    store.push((sha, seen.size));
                }
            }
        }
        let (mut new_hist, total_hist) = (0i64, store.len() as i64);
        let mut gone = HashSet::new();
        for (i, (sha, _)) in store.iter().enumerate() {
            if i % 64 == 0 {
                progress("Copying file history", i as i64, total_hist, bytes);
            }
            let dst = obj_path(root, sha);
            if dst.exists() {
                continue;
            }
            let src = obj_path(&plan.store, sha);
            match copy_verified(&src, &dst, sha) {
                Ok(n) => {
                    new_hist += 1;
                    bytes += n;
                }
                Err(CopyErr::Dst(e)) => return Err(fail(&e)),
                // removed (pruned) since it was listed: nothing to keep
                Err(CopyErr::Src(e)) if e.kind() == std::io::ErrorKind::NotFound && !src.exists() => {
                    gone.insert(sha.clone());
                }
                Err(CopyErr::Src(e)) => {
                    let (kind, reason) = classify(&e, false);
                    issues.push(Issue { project: String::new(), path: format!("saved version {}", &sha[..12]), kind, reason, carried_from: None });
                    gone.insert(sha.clone());
                }
                Err(CopyErr::Changed) => {
                    issues.push(Issue {
                        project: String::new(),
                        path: format!("saved version {}", &sha[..12]),
                        kind: "damaged",
                        reason: "the stored copy on this PC doesn't match its checksum (damaged on this PC); it wasn't copied".into(),
                        carried_from: None,
                    });
                    gone.insert(sha.clone());
                }
            }
        }
        store.retain(|(s, _)| !gone.contains(s));
        for sub in ["history", "snapshots"] {
            let (_, b, unread) = mirror_dir(&plan.store.join(sub), &root.join("store").join(sub), root).map_err(|e| fail(&e))?;
            bytes += b;
            for (rel, reason) in unread {
                issues.push(Issue { project: String::new(), path: format!("{sub}/{rel}"), kind: "io", reason, carried_from: None });
            }
        }
        let (_, b, unread) = mirror_dir(&plan.data_dir.join("pictures"), &root.join("pictures"), root).map_err(|e| fail(&e))?;
        bytes += b;
        for (rel, reason) in unread {
            issues.push(Issue { project: String::new(), path: format!("pictures/{rel}"), kind: "io", reason, carried_from: None });
        }

        // project files
        let prev = list_runs_in(root).into_iter().find(|r| r.summary.str_of("vaultId").as_deref() == Some(plan.vault_id.as_str()));
        let prev_manifest = prev.as_ref().and_then(|r| read_manifest(&r.dir).ok());
        let prev_at = prev.as_ref().and_then(|r| r.summary.get("createdAt").and_then(|x| x.as_i64())).unwrap_or(0);
        let total: i64 = plan.projects.iter().map(|p| p.files.len() as i64).sum();
        let (mut done, mut files_n, mut new_files) = (0i64, 0i64, 0i64);
        let mut deleted: Vec<Json> = Vec::new();
        let mut deleted_n = 0i64;
        let mut carried: Vec<Json> = Vec::new();
        let mut sizes: HashMap<String, i64> = store.iter().cloned().collect();
        let mut pjs = Vec::new();
        for pr in &plan.projects {
            let mut entry = Json::obj().with("id", pr.id.as_str()).with("name", pr.name.as_str()).with("root", pr.root.to_string_lossy().to_string());
            let mut rows: Vec<Json> = Vec::new();
            let old = previous_copies(prev_manifest.as_ref(), prev_at, &pr.id);
            if !pr.root.is_dir() {
                // folder not reachable (drive unplugged?): keep what the
                // previous backup had for it rather than backing up nothing
                if prev_manifest.as_ref().and_then(|m| m.get("projects")?.as_arr()?.iter().find(|p| p.str_of("id").as_deref() == Some(pr.id.as_str())).cloned()).is_some() {
                    let mut oldest = i64::MAX;
                    let mut lost = 0;
                    let mut keys: Vec<&String> = old.keys().collect();
                    keys.sort();
                    for rel in keys {
                        let (sha, size, mtime, from) = &old[rel];
                        if !have_object(root, sha, *size) {
                            lost += 1;
                            issues.push(Issue { project: pr.name.clone(), path: rel.clone(), kind: "missingOnDrive", reason: "its older copy is no longer on the backup drive".into(), carried_from: None });
                            continue;
                        }
                        sizes.insert(sha.clone(), *size);
                        oldest = oldest.min(*from);
                        rows.push(row(rel, sha, *size, *mtime, Some(*from)));
                    }
                    let from = if oldest == i64::MAX { prev_at } else { oldest };
                    entry.set("carriedFrom", from);
                    entry.set("at", from);
                    carried.push(Json::from(pr.name.as_str()));
                    issues.push(Issue {
                        project: pr.name.clone(),
                        path: String::new(),
                        kind: "unavailable",
                        reason: format!("project folder not reachable; {} file(s) kept from older backups{}", rows.len(), if lost > 0 { format!(", {lost} with no copy") } else { String::new() }),
                        carried_from: Some(from),
                    });
                } else {
                    issues.push(Issue { project: pr.name.clone(), path: String::new(), kind: "unavailable", reason: format!("project folder not reachable and never backed up before ({} file(s) with no copy)", pr.files.len()), carried_from: None });
                }
                done += pr.files.len() as i64;
                entry.set("files", Json::Arr(rows));
                pjs.push(entry);
                continue;
            }
            entry.set("at", plan.created_at);
            for f in &pr.files {
                done += 1;
                if done % 64 == 0 {
                    progress("Copying project files", done, total, bytes);
                }
                // can't back it up now: keep the previous copy if there is one
                let mut problem = |kind: &'static str, reason: String| {
                    let keep = old.get(&f.rel).filter(|(sha, size, _, _)| have_object(root, sha, *size));
                    if let Some((sha, size, mtime, from)) = keep {
                        sizes.insert(sha.clone(), *size);
                        rows.push(row(&f.rel, sha, *size, *mtime, Some(*from)));
                    }
                    issues.push(Issue { project: pr.name.clone(), path: f.rel.clone(), kind, reason, carried_from: keep.map(|k| k.3) });
                };
                let Ok(path) = safe_join(&pr.root, &f.rel) else {
                    problem("unsafe", "unsafe path".into());
                    continue;
                };
                let meta = match meta(&path) {
                    Ok(m) => m,
                    Err(e) => {
                        // gone, and the project folder is still there: really
                        // deleted (the next scan records it); anything else is
                        // a problem, never a deletion
                        let root_gone = !pr.root.is_dir();
                        if e.kind() == std::io::ErrorKind::NotFound && !root_gone {
                            deleted_n += 1;
                            if deleted.len() < ISSUES_SHOWN {
                                deleted.push(Json::obj().with("project", pr.name.as_str()).with("path", f.rel.as_str()));
                            }
                        } else {
                            let (kind, reason) = classify(&e, root_gone);
                            problem(kind, reason);
                        }
                        continue;
                    }
                };
                if crate::files::is_cloud_placeholder(&meta) {
                    problem("cloudOnly", "only in OneDrive, not downloaded to this PC".into());
                    continue;
                }
                let size = meta.len() as i64;
                let mtime = meta.modified().map(crate::util::system_time_ms).unwrap_or(0);
                let mut ok = None;
                for attempt in 0..2 {
                    let sha = match (&f.sha, attempt) {
                        (Some(s), 0) if size == f.size && mtime == f.mtime => s.clone(),
                        _ => match hash_file(&path) {
                            Ok(h) => h,
                            Err(e) => {
                                let (kind, reason) = classify(&e, !pr.root.is_dir());
                                problem(kind, reason);
                                break;
                            }
                        },
                    };
                    if have_object(root, &sha, size) {
                        ok = Some(sha);
                        break;
                    }
                    match copy_verified(&path, &obj_path(root, &sha), &sha) {
                        Ok(n) => {
                            bytes += n;
                            new_files += 1;
                            ok = Some(sha);
                            break;
                        }
                        Err(CopyErr::Dst(e)) => return Err(fail(&e)),
                        Err(CopyErr::Src(e)) => {
                            let (kind, reason) = classify(&e, !pr.root.is_dir());
                            problem(kind, reason);
                            break;
                        }
                        Err(CopyErr::Changed) if attempt == 0 => continue,
                        Err(CopyErr::Changed) => problem("changing", "it kept changing while being copied".into()),
                    }
                }
                if let Some(sha) = ok {
                    files_n += 1;
                    sizes.insert(sha.clone(), size);
                    rows.push(row(&f.rel, &sha, size, mtime, None));
                }
            }
            entry.set("files", Json::Arr(rows));
            pjs.push(entry);
        }

        // check every object this run refers to is on the drive, complete
        progress("Checking the backup", 0, sizes.len() as i64, bytes);
        for (sha, size) in &sizes {
            match std::fs::metadata(obj_path(root, sha)) {
                Ok(m) if m.len() as i64 == *size => {}
                Ok(_) => {
                    let _ = std::fs::remove_file(obj_path(root, sha));
                    return Err(("failed", format!("A file on the backup drive was incomplete ({}); it will be copied again next time.", &sha[..12])));
                }
                Err(e) => return Err(fail(&e)),
            }
        }

        // complete: every file is in, as it is now; warnings: every file has a
        // copy but some are older ones (or a saved version/picture wasn't
        // copied); incomplete: some file has no copy at all in this run
        let no_copy = issues.iter().filter(|i| i.carried_from.is_none() && !i.project.is_empty()).count() as i64;
        let older = issues.iter().filter(|i| i.carried_from.is_some()).count() as i64;
        let other = issues.iter().filter(|i| i.project.is_empty()).count() as i64;
        let status = if no_copy > 0 {
            "incomplete"
        } else if older > 0 || other > 0 {
            "warnings"
        } else {
            "complete"
        };
        let problems = Json::obj()
            .with("status", status)
            .with("issues", Json::Arr(issues.iter().map(Issue::json).collect()))
            .with("deleted", Json::Arr(deleted.clone()))
            .with("deletedCount", deleted_n);

        let manifest = Json::obj()
            .with("format", FORMAT)
            .with("app", crate::APP_VERSION)
            .with("schemaVersion", schema::latest_version())
            .with("vaultId", plan.vault_id.as_str())
            .with("createdAt", plan.created_at)
            .with("dataDir", plan.data_dir.to_string_lossy().to_string())
            .with("storageRoot", plan.store.to_string_lossy().to_string())
            .with("managedRoot", plan.managed_root.to_string_lossy().to_string())
            .with("dbSha256", db_sha.as_str())
            .with("status", status)
            .with("projects", Json::Arr(pjs.clone()));
        let w = |name: &str, data: &[u8]| atomic_write(&partial.join(name), data).map_err(|e| fail(&e));
        let objs: String = store.iter().map(|(s, n)| format!("{s} {n}\n")).collect();
        w("objects.txt", objs.as_bytes())?;
        w("problems.json", problems.to_string().as_bytes())?;
        w("manifest.json", manifest.to_string().as_bytes())?;
        let summary = Json::obj()
            .with("format", FORMAT)
            .with("app", crate::APP_VERSION)
            .with("vaultId", plan.vault_id.as_str())
            .with("createdAt", plan.created_at)
            .with("status", status)
            .with("noCopy", no_copy)
            .with("olderCopies", older)
            .with("otherIssues", other)
            .with("files", files_n)
            .with("historyItems", store.len())
            .with("bytes", sizes.values().sum::<i64>())
            .with(
                "projects",
                Json::Arr(
                    pjs.iter()
                        .map(|p| {
                            Json::obj()
                                .with("id", p.str_of("id").unwrap_or_default())
                                .with("name", p.str_of("name").unwrap_or_default())
                                .with("files", p.get("files").and_then(|x| x.as_arr()).map(|a| a.len()).unwrap_or(0))
                                .with("carriedFrom", p.get("carriedFrom").cloned().unwrap_or(Json::Null))
                        })
                        .collect(),
                ),
            );
        w("summary.json", summary.to_string().as_bytes())?;
        std::fs::rename(&partial, root.join("runs").join(&plan.run_id)).map_err(|e| fail(&e))?;

        progress("Removing old backups", 0, 1, bytes);
        let pr = prune(root, &plan.vault_id, plan.keep).unwrap_or_default();
        let shown: Vec<&Issue> = issues.iter().take(ISSUES_SHOWN).collect();
        let skipped: Vec<Json> = issues.iter().filter(|i| i.carried_from.is_none()).take(50).map(Issue::json).collect();
        Ok(Json::obj()
            .with("ok", true)
            .with("status", status)
            .with("runId", plan.run_id.as_str())
            .with("files", files_n)
            .with("newFiles", new_files)
            .with("historyItems", store.len())
            .with("newHistoryItems", new_hist)
            .with("bytesCopied", bytes)
            .with("carriedOver", Json::Arr(carried))
            .with("issues", Json::Arr(shown.iter().map(|i| i.json()).collect()))
            .with("issueCount", issues.len())
            .with("noCopyCount", no_copy)
            .with("olderCopyCount", older)
            .with("otherIssueCount", other)
            .with("skipped", Json::Arr(skipped))
            .with("skippedCount", no_copy + other)
            .with("deleted", Json::Arr(deleted))
            .with("deletedCount", deleted_n)
            .with("removedRuns", pr.removed + pre_pruned.0)
            .with("freedBytes", pr.freed + pre_pruned.1)
            .with("keptExtra", Json::Arr(pr.kept_extra))
            .with("ms", now_ms() - started))
    })();
    if res.is_err() {
        let _ = std::fs::remove_dir_all(&partial);
    }
    let _ = derr;
    res
}

#[derive(Default)]
struct Pruned {
    removed: i64,
    freed: i64,
    /// runs kept beyond the "keep newest N" setting, and why
    kept_extra: Vec<Json>,
}

/// Whether a run backed up every file as it was (runs from before 0.16 have
/// no status: complete unless a whole project was carried over).
fn run_complete(summary: &Json) -> bool {
    match summary.str_of("status") {
        Some(s) => s == "complete",
        None => !summary.get("projects").and_then(|x| x.as_arr()).map(|a| a.iter().any(|p| p.get("carriedFrom").and_then(|c| c.as_i64()).is_some())).unwrap_or(false),
    }
}

/// Which of this vault's runs to keep (newest first in, same order out) and
/// why: the newest `keep`, plus the newest complete run and the newest
/// verified one, so incomplete runs never push out the last good recovery
/// point. At most two runs over the setting.
fn retained(mine: &[&RunInfo], keep: usize) -> Vec<Option<&'static str>> {
    let mut why: Vec<Option<&'static str>> = mine.iter().enumerate().map(|(i, _)| (i < keep.max(1)).then_some("newest")).collect();
    if let Some(i) = mine.iter().position(|r| run_complete(&r.summary)) {
        why[i].get_or_insert("newest complete backup");
    }
    if let Some(i) = mine.iter().position(|r| r.summary.get("verifiedAt").and_then(|x| x.as_i64()).is_some()) {
        why[i].get_or_insert("newest backup checked file by file");
    }
    why
}

/// Removes this vault's runs beyond what's kept (see [`retained`]), stale
/// unfinished runs, and objects no remaining run refers to.
///
/// Crash-safe: a run is first renamed to `runs/.<id>.deleting` (one atomic
/// step, after which it's no longer a backup), then deleted; leftovers are
/// finished next time. Objects are only collected when every remaining run's
/// lists can be read, and only objects older than a day.
fn prune(root: &Path, vault_id: &str, keep: usize) -> Option<Pruned> {
    let mut out = Pruned::default();
    let now = now_ms();
    // finish deletions an earlier prune started
    if let Ok(rd) = std::fs::read_dir(root.join("runs")) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().ends_with(".deleting") {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
    let runs = list_runs_in(root);
    let mine: Vec<&RunInfo> = runs.iter().filter(|r| r.summary.str_of("vaultId").as_deref() == Some(vault_id)).collect();
    let why = retained(&mine, keep);
    for (r, w) in mine.iter().zip(&why) {
        match w {
            Some("newest") => {}
            Some(reason) => out.kept_extra.push(Json::obj().with("id", r.id.as_str()).with("createdAt", r.summary.get("createdAt").cloned().unwrap_or(Json::Null)).with("reason", *reason)),
            None => {
                let gone = root.join("runs").join(format!(".{}.deleting", r.id));
                if std::fs::rename(&r.dir, &gone).is_ok() {
                    out.removed += 1;
                    let _ = std::fs::remove_dir_all(&gone);
                }
            }
        }
    }
    // unfinished runs: another Mothball could be writing one right now, so
    // only clean up old ones, and don't collect objects while one is young
    let mut young_partial = false;
    if let Ok(rd) = std::fs::read_dir(root.join("runs")) {
        for e in rd.flatten() {
            if !e.file_name().to_string_lossy().ends_with(".partial") {
                continue;
            }
            let age = e.metadata().and_then(|m| m.modified()).map(|t| now - crate::util::system_time_ms(t)).unwrap_or(0);
            if age > 6 * HOUR {
                let _ = std::fs::remove_dir_all(e.path());
            } else {
                young_partial = true;
            }
        }
    }
    if out.removed == 0 || young_partial {
        return Some(out);
    }
    let Some(live) = referenced(root) else { return Some(out) };
    let w = crate::files::walk(&root.join("objects"), &crate::files::Ignore::parse(""));
    for (rel, seen) in &w.files {
        let p = root.join("objects").join(rel);
        let old = now - seen.mtime > DAY;
        let name = rel.rsplit('/').next().unwrap_or("");
        if name.starts_with(".tmp-") {
            if old {
                let _ = std::fs::remove_file(&p);
            }
            continue;
        }
        let sha: String = rel.split('/').collect();
        if old && valid_sha(&sha) && !live.contains(&sha) && std::fs::remove_file(&p).is_ok() {
            out.freed += seen.size;
        }
    }
    Some(out)
}

/// Every object any complete run refers to; None if a run can't be read (then
/// nothing is collected, to be safe). Includes runs of other PCs.
fn referenced(root: &Path) -> Option<HashSet<String>> {
    let mut live = HashSet::new();
    for r in list_runs_in(root) {
        let m = read_manifest(&r.dir).ok()?;
        for pj in m.get("projects")?.as_arr()? {
            for (_, sha, _, _) in manifest_files(pj) {
                live.insert(sha);
            }
        }
        let objs = std::fs::read_to_string(r.dir.join("objects.txt")).ok()?;
        for l in objs.lines() {
            if let Some(s) = l.split(' ').next() {
                live.insert(s.to_string());
            }
        }
    }
    Some(live)
}

/// Marks a run as started, so one cut short by the app closing or crashing
/// is reported as interrupted (and its unfinished folder removed) next time.
fn begin(v: &Vault, root: &Path, run_id: &str) -> DbResult<()> {
    let mut st = state(v);
    if let Some(r) = st.get("running").cloned() {
        if let Some(id) = r.str_of("runId") {
            if !id.is_empty() && !id.contains(['/', '\\']) {
                let _ = std::fs::remove_dir_all(root.join("runs").join(format!(".{id}.partial")));
            }
        }
        st.set("lastInterrupted", r.get("at").cloned().unwrap_or(Json::Null));
    }
    st.set("running", Json::obj().with("runId", run_id).with("at", now_ms()));
    meta_put(v, "backup_drive_state", &st)
}

fn finish(v: &Vault, result: &Json) -> DbResult<()> {
    let mut st = state(v);
    st.remove("running");
    st.set("lastRun", now_ms());
    if result.get("ok").and_then(|x| x.as_bool()) == Some(true) {
        st.set("lastOk", now_ms());
        if result.str_of("status").as_deref() == Some("complete") {
            st.set("lastComplete", now_ms());
            st.remove("lastInterrupted");
        }
    }
    st.set("lastResult", result.clone());
    meta_put(v, "backup_drive_state", &st)
}

/// Makes one backup run now (whether or not it's due).
pub fn backup(w: With, progress: Progress) -> DbResult<Json> {
    let dest = with(w, |v| Ok(PathBuf::from(settings(v)?.str_of("dest").unwrap_or_default())))?;
    if dest.as_os_str().is_empty() {
        return Err("Choose a backup drive first".into());
    }
    let plan = match with(w, |v| prepare(v, &dest).and_then(|p| begin(v, &p.root, &p.run_id).map(|_| p))) {
        Ok(p) => p,
        Err(e) => {
            let kind = if !dest.is_dir() { "driveMissing" } else { "failed" };
            let r = Json::obj().with("ok", false).with("status", kind).with("error", e.as_str());
            with(w, |v| finish(v, &r))?;
            return Ok(r);
        }
    };
    let r = execute(&plan, progress).unwrap_or_else(|(kind, e)| Json::obj().with("ok", false).with("status", kind).with("error", e));
    let _ = std::fs::remove_file(&plan.db_tmp);
    with(w, |v| finish(v, &r))?;
    Ok(r)
}

// ---------------------------------------------------------------- reading backups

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

fn project_in(m: &Json, project_id: &str) -> DbResult<Json> {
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
                let _ = with(w, |v| {
                    crate::files::refresh(v, id);
                    Ok(())
                });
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::{create, NewProject};
    use crate::testutil::*;
    use std::fs;

    fn sync<'a>(v: &'a Vault) -> impl Fn(&mut dyn FnMut(&Vault)) + 'a {
        move |f: &mut dyn FnMut(&Vault)| f(v)
    }
    fn quiet(_: &str, _: i64, _: i64, _: i64) {}

    fn setup() -> (TempDir, Vault, PathBuf, String, PathBuf) {
        let (t, v) = vault();
        let d = t.path().join("proj");
        fs::create_dir_all(d.join("maps")).unwrap();
        fs::write(d.join("main.gsc"), "init()\n{\n  a();\n}\n").unwrap();
        fs::write(d.join("maps/big.bin"), vec![7u8; 300_000]).unwrap();
        let pid = create(&v, NewProject { name: "Golf".into(), description: "".into(), category: "iw4x".into(), status: "".into(), link_path: Some(d.clone()), module: Json::obj() })
            .unwrap()
            .str_of("id")
            .unwrap();
        crate::files::scan(&v, &pid).unwrap();
        let drive = t.path().join("E");
        fs::create_dir_all(&drive).unwrap();
        set_settings(&v, &Json::obj().with("enabled", true).with("dest", drive.to_string_lossy().to_string()).with("keep", 3)).unwrap();
        (t, v, d, pid, drive)
    }

    fn bump(p: &Path, s: &str) {
        fs::write(p, s).unwrap();
        let f = fs::File::options().append(true).open(p).unwrap();
        f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5)).unwrap();
    }

    #[test]
    fn complete_incremental_backup_and_restore() {
        let (_t, v, d, pid, drive) = setup();
        let w = sync(&v);
        // a stored version exists in the history store
        assert!(versions::storage_root(&v).join("objects").is_dir());
        let r1 = backup(&w, &quiet).unwrap();
        assert_eq!(r1.get("ok").and_then(|x| x.as_bool()), Some(true), "{}", r1.pretty());
        assert_eq!(r1.get("files").and_then(|x| x.as_i64()), Some(2));
        assert!(r1.get("historyItems").and_then(|x| x.as_i64()).unwrap() >= 1, "file history included");
        let root = root_of(&drive);
        assert!(root.join("README.txt").exists());
        assert!(status(&v).unwrap().get("lastOk").and_then(|x| x.as_i64()).is_some());
        assert!(!due(&v, false), "not due right after a backup");

        // nothing changed: nothing new copied
        let r2 = backup(&w, &quiet).unwrap();
        assert_eq!(r2.get("newFiles").and_then(|x| x.as_i64()), Some(0));
        assert_eq!(r2.get("newHistoryItems").and_then(|x| x.as_i64()), Some(0));

        // edit, back up, then lose the file and restore it from the first run
        bump(&d.join("main.gsc"), "init()\n{\n  b();\n}\n");
        crate::files::scan(&v, &pid).unwrap();
        let r3 = backup(&w, &quiet).unwrap();
        let n = |k: &str| r3.get(k).and_then(|x| x.as_i64()).unwrap();
        assert_eq!(n("newFiles") + n("newHistoryItems"), 1, "only the edited file is copied, once");
        let runs_j = runs(&v, None).unwrap();
        let list = runs_j.get("runs").unwrap().as_arr().unwrap();
        assert_eq!(list.len(), 3);
        let first = list.last().unwrap().str_of("id").unwrap();

        fs::remove_file(d.join("maps/big.bin")).unwrap();
        let pv = restore_preview(&v, None, &first, &pid).unwrap();
        assert_eq!((pv.get("recreate").and_then(|x| x.as_i64()), pv.get("differs").and_then(|x| x.as_i64())), (Some(1), Some(1)));
        // without overwrite: recreate the missing one, leave the edited one
        let r = restore_project(&w, None, &first, &pid, false, &quiet).unwrap();
        assert_eq!((r.get("restored").and_then(|x| x.as_i64()), r.get("keptDifferent").and_then(|x| x.as_i64())), (Some(1), Some(1)));
        assert_eq!(fs::read(d.join("maps/big.bin")).unwrap().len(), 300_000);
        assert!(fs::read_to_string(d.join("main.gsc")).unwrap().contains("b();"));
        // with overwrite: the edited one goes back, and is kept as a version first
        restore_project(&w, None, &first, &pid, true, &quiet).unwrap();
        assert!(fs::read_to_string(d.join("main.gsc")).unwrap().contains("a();"));
        let fid = v.db.one("SELECT id FROM files WHERE rel_path='main.gsc'", p![]).unwrap().unwrap().s("id");
        let edited = crate::util::sha256_bytes(b"init()\n{\n  b();\n}\n");
        let hist = versions::list(&v, &fid).unwrap();
        assert!(hist.as_arr().unwrap().iter().any(|x| x.str_of("sha256").as_deref() == Some(edited.as_str())), "the replaced content is still in history");
    }

    #[test]
    fn keeps_newest_runs_and_collects_unused_objects() {
        let (_t, v, d, pid, drive) = setup();
        let w = sync(&v);
        // big.bin isn't versioned, so its old contents only live in old backups
        for i in 0..5 {
            bump(&d.join("maps/big.bin"), &format!("blob {i}"));
            crate::files::scan(&v, &pid).unwrap();
            assert_eq!(backup(&w, &quiet).unwrap().get("ok").and_then(|x| x.as_bool()), Some(true));
        }
        let root = root_of(&drive);
        assert_eq!(list_runs_in(&root).len(), 3, "keep = 3");
        // objects are only collected when a day old; age them and prune again
        let w2 = crate::files::walk(&root.join("objects"), &crate::files::Ignore::parse(""));
        for rel in w2.files.keys() {
            let f = fs::File::options().append(true).open(root.join("objects").join(rel)).unwrap();
            f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 86400)).unwrap();
        }
        // another run removes the oldest and collects what nothing refers to
        bump(&d.join("maps/big.bin"), "final");
        crate::files::scan(&v, &pid).unwrap();
        let r = backup(&w, &quiet).unwrap();
        assert!(r.get("freedBytes").and_then(|x| x.as_i64()).unwrap() > 0, "{}", r.pretty());
        // every remaining run is still complete
        let live = referenced(&root).unwrap();
        for sha in &live {
            assert!(obj_path(&root, sha).exists(), "object {sha} referenced but missing");
        }
        assert_eq!(verify(&w, &quiet).unwrap().get("ok").and_then(|x| x.as_bool()), Some(true));
    }

    #[test]
    fn drive_missing_or_pulled_out() {
        let (_t, v, d, _pid, drive) = setup();
        let w = sync(&v);
        fs::rename(&drive, drive.with_file_name("E-unplugged")).unwrap();
        assert!(!due(&v, false), "not due while the drive is missing");
        let r = backup(&w, &quiet).unwrap();
        assert_eq!(r.get("ok").and_then(|x| x.as_bool()), Some(false));
        assert!(r.str_of("error").unwrap().contains("isn't connected"));
        fs::rename(drive.with_file_name("E-unplugged"), &drive).unwrap();
        assert!(due(&v, true), "plugged back in: due at once, despite the failure");
        assert!(!due(&v, false), "otherwise wait before retrying");

        // pulled out halfway: no run appears, and the next one completes
        let plan = prepare(&v, &drive).unwrap();
        let pulled = std::cell::Cell::new(false);
        let r = execute(&plan, &|phase, _, _, _| {
            if phase == "Copying project files" || phase == "Checking the backup" {
                if !pulled.get() {
                    pulled.set(true);
                    fs::rename(&drive, drive.with_file_name("E-unplugged")).unwrap();
                }
            }
        });
        assert!(pulled.get());
        assert!(r.is_err(), "the run fails");
        let (kind, msg) = r.unwrap_err();
        assert!(msg.contains("disconnected") && kind == "driveMissing", "{kind}: {msg}");
        fs::rename(drive.with_file_name("E-unplugged"), &drive).unwrap();
        assert_eq!(list_runs_in(&root_of(&drive)).len(), 0, "no half-written backup is listed");
        let _ = fs::remove_file(&plan.db_tmp);
        assert_eq!(backup(&w, &quiet).unwrap().get("ok").and_then(|x| x.as_bool()), Some(true));
        let _ = d;
    }

    #[test]
    fn unreachable_project_keeps_previous_backup() {
        let (_t, v, d, pid, drive) = setup();
        let w = sync(&v);
        backup(&w, &quiet).unwrap();
        fs::rename(&d, d.with_file_name("proj-away")).unwrap();
        let r = backup(&w, &quiet).unwrap();
        assert_eq!(r.get("carriedOver").unwrap().as_arr().unwrap().len(), 1);
        let latest = list_runs_in(&root_of(&drive)).remove(0);
        let m = read_manifest(&latest.dir).unwrap();
        assert_eq!(manifest_files(&project_in(&m, &pid).unwrap()).len(), 2, "files still in the newest backup");
    }

    #[test]
    fn same_drive_warning() {
        let (_t, v, _d, _pid, drive) = setup();
        let c = check(&v, &drive).unwrap();
        // in tests everything is on one disk
        assert!(c.get("sameDisk").unwrap().as_arr().unwrap().len() >= 2, "{}", c.pretty());
        assert_eq!(c.get("available").and_then(|x| x.as_bool()), Some(true));
    }

    #[test]
    fn restore_everything_on_a_new_pc() {
        let (t, v, d, pid, drive) = setup();
        let w = sync(&v);
        bump(&d.join("main.gsc"), "init() { two(); }\n");
        crate::files::scan(&v, &pid).unwrap();
        backup(&w, &quiet).unwrap();
        let fid = v.db.one("SELECT id FROM files WHERE rel_path='main.gsc'", p![]).unwrap().unwrap().s("id");
        let n_versions = versions::list(&v, &fid).unwrap().as_arr().unwrap().len();
        assert!(n_versions >= 2);
        let run = list_runs_in(&root_of(&drive)).remove(0).id;
        drop(w);
        drop(v);
        // the old PC is gone, project folder included
        fs::remove_dir_all(&d).unwrap();
        fs::remove_dir_all(t.path().join("data")).unwrap();

        let v2 = Vault::open(&t.path().join("newpc")).unwrap();
        let w2 = sync(&v2);
        let r = restore_all(&w2, Some(&drive), &run, &quiet).unwrap();
        assert_eq!(r.get("ok").and_then(|x| x.as_bool()), Some(true), "{}", r.pretty());
        assert!(d.join("maps/big.bin").exists() && fs::read_to_string(d.join("main.gsc")).unwrap().contains("two"));
        drop(w2);
        drop(v2);
        let v3 = Vault::open(&t.path().join("newpc")).unwrap();
        assert_eq!(v3.db.scalar_i64("SELECT count(*) FROM projects", p![]).unwrap(), 1);
        assert_eq!(versions::storage_root(&v3), t.path().join("newpc"));
        // old versions can be read back on the new PC
        let vers = versions::list(&v3, &fid).unwrap();
        assert_eq!(vers.as_arr().unwrap().len(), n_versions);
        for x in vers.as_arr().unwrap() {
            let sha = x.str_of("sha256").unwrap();
            assert!(versions::object_path(&v3, &sha).unwrap().exists(), "version content restored");
        }
        assert_eq!(settings(&v3).unwrap().str_of("dest").unwrap(), drive.to_string_lossy());
    }

    // ------------------------------------------------ Phase 1 reliability

    fn ok(r: &Json) -> bool {
        r.get("ok").and_then(|x| x.as_bool()) == Some(true)
    }
    fn st(r: &Json) -> String {
        r.str_of("status").unwrap_or_default()
    }
    fn newest(drive: &Path) -> Json {
        read_manifest(&list_runs_in(&root_of(drive)).remove(0).dir).unwrap()
    }
    /// The newest run's row for a file: (sha, carriedFrom).
    fn row_of(drive: &Path, pid: &str, rel: &str) -> Option<(String, Option<i64>)> {
        let m = newest(drive);
        let pj = project_in(&m, pid).unwrap();
        pj.get("files")?.as_arr()?.iter().find_map(|f| {
            let a = f.as_arr()?;
            (a[0].as_str()? == rel).then(|| (a[1].as_str().unwrap().to_string(), a.get(4).and_then(|x| x.as_i64())))
        })
    }
    fn first_issue(r: &Json) -> Json {
        r.get("issues").unwrap().as_arr().unwrap()[0].clone()
    }

    #[test]
    fn permission_denied_keeps_the_last_good_copy_and_says_so() {
        let (_t, v, d, pid, drive) = setup();
        let w = sync(&v);
        let r1 = backup(&w, &quiet).unwrap();
        assert_eq!(st(&r1), "complete");
        let (sha1, _) = row_of(&drive, &pid, "main.gsc").unwrap();
        let at1 = list_runs_in(&root_of(&drive))[0].summary.get("createdAt").and_then(|x| x.as_i64()).unwrap();
        // edited, then Windows refuses to let us look at it
        bump(&d.join("main.gsc"), "init() { changed(); }\n");
        fault::set(&d.join("main.gsc"), "meta", std::io::ErrorKind::PermissionDenied);
        let r = backup(&w, &quiet).unwrap();
        fault::clear();
        assert!(ok(&r));
        assert_eq!(st(&r), "warnings", "{}", r.pretty());
        let i = first_issue(&r);
        assert_eq!((i.str_of("project").unwrap(), i.str_of("path").unwrap(), i.str_of("kind").unwrap()), ("Golf".into(), "main.gsc".into(), "permission".into()));
        assert!(i.str_of("reason").unwrap().contains("denied"));
        assert_eq!(i.get("carriedFrom").and_then(|x| x.as_i64()), Some(at1), "the date of the copy kept");
        // still in the newest backup: the previous copy, marked as such
        assert_eq!(row_of(&drive, &pid, "main.gsc"), Some((sha1.clone(), Some(at1))));
        assert_eq!(r.get("deletedCount").and_then(|x| x.as_i64()), Some(0), "a failed lookup is never a deletion");
        // and the whole list is kept with the run
        let pj = Json::parse(&fs::read_to_string(list_runs_in(&root_of(&drive))[0].dir.join("problems.json")).unwrap()).unwrap();
        assert_eq!(pj.get("issues").unwrap().as_arr().unwrap().len(), 1);
        // the carried copy keeps its original date through later runs too
        fault::set(&d.join("main.gsc"), "meta", std::io::ErrorKind::PermissionDenied);
        backup(&w, &quiet).unwrap();
        fault::clear();
        assert_eq!(row_of(&drive, &pid, "main.gsc"), Some((sha1, Some(at1))));
        // readable again: the new content is backed up, nothing carried
        let r = backup(&w, &quiet).unwrap();
        assert_eq!(st(&r), "complete");
        assert_eq!(row_of(&drive, &pid, "main.gsc").unwrap().1, None);
        assert!(status(&v).unwrap().get("lastComplete").and_then(|x| x.as_i64()).is_some());
    }

    #[test]
    fn unreadable_and_locked_files_are_reported_never_dropped() {
        let (_t, v, d, pid, drive) = setup();
        let w = sync(&v);
        backup(&w, &quiet).unwrap();
        // can be looked at but not read (locked, damaged sector…)
        bump(&d.join("maps/big.bin"), "new contents");
        crate::files::scan(&v, &pid).unwrap();
        bump(&d.join("maps/big.bin"), "newer contents"); // so it must be read again
        fault::set(&d.join("maps/big.bin"), "read", std::io::ErrorKind::Other);
        let r = backup(&w, &quiet).unwrap();
        fault::clear();
        assert_eq!(st(&r), "warnings", "{}", r.pretty());
        assert_eq!(first_issue(&r).str_of("kind").as_deref(), Some("io"));
        assert!(row_of(&drive, &pid, "maps/big.bin").unwrap().1.is_some(), "older copy kept");

        // a new file that can't be read has no older copy: the run is incomplete
        fs::write(d.join("new.gsc"), "x").unwrap();
        crate::files::scan(&v, &pid).unwrap();
        fault::set(&d.join("new.gsc"), "meta", std::io::ErrorKind::PermissionDenied);
        let r = backup(&w, &quiet).unwrap();
        fault::clear();
        assert!(ok(&r));
        assert_eq!(st(&r), "incomplete");
        assert_eq!(r.get("noCopyCount").and_then(|x| x.as_i64()), Some(1));
        let i = r.get("issues").unwrap().as_arr().unwrap().iter().find(|i| i.str_of("path").as_deref() == Some("new.gsc")).cloned().unwrap();
        assert!(i.get("carriedFrom").is_none());
        assert_eq!(status(&v).unwrap().str_of("state").as_deref(), Some("incomplete"));
    }

    #[test]
    #[cfg(unix)]
    fn real_permission_denied() {
        use std::os::unix::fs::PermissionsExt;
        let (_t, v, d, pid, drive) = setup();
        let w = sync(&v);
        backup(&w, &quiet).unwrap();
        bump(&d.join("main.gsc"), "secret();\n");
        fs::set_permissions(d.join("main.gsc"), fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(d.join("main.gsc")).is_ok() {
            fs::set_permissions(d.join("main.gsc"), fs::Permissions::from_mode(0o644)).unwrap();
            eprintln!("running as root: real permission errors can't happen here (CI covers this)");
            return;
        }
        let r = backup(&w, &quiet).unwrap();
        fs::set_permissions(d.join("main.gsc"), fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(st(&r), "warnings", "{}", r.pretty());
        assert_eq!(first_issue(&r).str_of("kind").as_deref(), Some("permission"));
        assert!(row_of(&drive, &pid, "main.gsc").unwrap().1.is_some());
    }

    #[test]
    fn a_missing_file_is_a_deletion_not_a_problem() {
        let (_t, v, d, pid, drive) = setup();
        let w = sync(&v);
        backup(&w, &quiet).unwrap();
        // deleted, not yet rescanned: the database still lists it
        fs::remove_file(d.join("maps/big.bin")).unwrap();
        let r = backup(&w, &quiet).unwrap();
        assert_eq!(st(&r), "complete", "{}", r.pretty());
        assert_eq!(r.get("deletedCount").and_then(|x| x.as_i64()), Some(1));
        assert_eq!(r.get("deleted").unwrap().as_arr().unwrap()[0].str_of("path").as_deref(), Some("maps/big.bin"));
        assert!(row_of(&drive, &pid, "maps/big.bin").is_none(), "not carried into the new backup");
        // still in the older one, where it can be restored from
        let runs = list_runs_in(&root_of(&drive));
        let older = read_manifest(&runs[1].dir).unwrap();
        assert!(manifest_files(&project_in(&older, &pid).unwrap()).iter().any(|f| f.0 == "maps/big.bin"));
    }

    #[test]
    fn project_folder_disconnected_mid_backup_is_not_a_deletion() {
        let (_t, v, d, pid, drive) = setup();
        let w = sync(&v);
        for i in 0..100 {
            fs::write(d.join(format!("f{i:03}.txt")), format!("{i}")).unwrap();
        }
        crate::files::scan(&v, &pid).unwrap();
        assert!(ok(&backup(&w, &quiet).unwrap()));
        let away = d.with_file_name("proj-unplugged");
        let pulled = std::cell::Cell::new(false);
        let r = backup(&w, &|phase, done, _, _| {
            if phase == "Copying project files" && done >= 64 && !pulled.get() {
                pulled.set(true);
                fs::rename(&d, &away).unwrap();
            }
        })
        .unwrap();
        assert!(pulled.get());
        assert_eq!(r.get("deletedCount").and_then(|x| x.as_i64()), Some(0), "{}", r.pretty());
        assert_eq!(st(&r), "warnings");
        assert!(r.get("issues").unwrap().as_arr().unwrap().iter().all(|i| i.str_of("kind").as_deref() == Some("unavailable") && i.get("carriedFrom").is_some()));
        // every file is still in the newest backup
        let m = newest(&drive);
        assert_eq!(manifest_files(&project_in(&m, &pid).unwrap()).len(), 102);
        fs::rename(&away, &d).unwrap();
    }

    #[test]
    fn interrupted_backup_is_reported_and_cleaned_up() {
        let (_t, v, _d, _pid, drive) = setup();
        let w = sync(&v);
        // the app closes in the middle of a run: started, never finished
        let plan = prepare(&v, &drive).unwrap();
        begin(&v, &plan.root, &plan.run_id).unwrap();
        fs::create_dir(plan.root.join("runs").join(format!(".{}.partial", plan.run_id))).unwrap();
        let _ = fs::remove_file(&plan.db_tmp);
        let s = status(&v).unwrap();
        assert_eq!(s.str_of("state").as_deref(), Some("interrupted"));
        assert!(s.get("interrupted").and_then(|x| x.as_i64()).is_some());
        // next run: the half-written folder is gone, and the run completes
        let r = backup(&w, &quiet).unwrap();
        assert_eq!(st(&r), "complete");
        assert!(!plan.root.join("runs").join(format!(".{}.partial", plan.run_id)).exists());
        assert_eq!(list_runs_in(&plan.root).len(), 1);
        assert_eq!(status(&v).unwrap().str_of("state").as_deref(), Some("completed"));
    }

    /// Makes every object look a few days old, so pruning may collect them.
    fn age_objects(root: &Path) {
        let w = crate::files::walk(&root.join("objects"), &crate::files::Ignore::parse(""));
        for rel in w.files.keys() {
            let f = fs::File::options().append(true).open(root.join("objects").join(rel)).unwrap();
            f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 86400)).unwrap();
        }
    }
    fn assert_every_run_restorable(root: &Path) {
        for sha in referenced(root).unwrap() {
            assert!(obj_path(root, &sha).exists(), "object {sha} referenced by a kept backup but missing");
        }
    }

    #[test]
    fn repeated_incomplete_backups_never_push_out_the_last_complete_one() {
        let (_t, v, d, pid, drive) = setup();
        let w = sync(&v);
        let root = root_of(&drive);
        let good = backup(&w, &quiet).unwrap();
        assert_eq!(st(&good), "complete");
        let good_id = good.str_of("runId").unwrap();
        // from now on one file can never be read: every run is incomplete
        fs::write(d.join("locked.bin"), "x").unwrap();
        crate::files::scan(&v, &pid).unwrap();
        fault::set(&d.join("locked.bin"), "meta", std::io::ErrorKind::PermissionDenied);
        for i in 0..6 {
            bump(&d.join("maps/big.bin"), &format!("blob {i}"));
            crate::files::scan(&v, &pid).unwrap();
            age_objects(&root);
            let r = backup(&w, &quiet).unwrap();
            assert_eq!(st(&r), "incomplete");
        }
        fault::clear();
        let runs = list_runs_in(&root);
        assert_eq!(runs.len(), 4, "keep = 3, plus the last complete one");
        assert!(runs.iter().any(|r| r.id == good_id), "the last complete backup is still there");
        let listed = super::runs(&v, None).unwrap();
        let g = listed.get("runs").unwrap().as_arr().unwrap().iter().find(|r| r.str_of("id").as_deref() == Some(good_id.as_str())).cloned().unwrap();
        assert_eq!(g.str_of("keptBecause").as_deref(), Some("newest complete backup"));
        assert_eq!(g.str_of("status").as_deref(), Some("complete"));
        // and it can still be restored in full
        assert_every_run_restorable(&root);
        let m = read_manifest(&runs.iter().find(|r| r.id == good_id).unwrap().dir).unwrap();
        for (_, sha, size, _) in manifest_files(&project_in(&m, &pid).unwrap()) {
            assert!(have_object(&root, &sha, size));
        }
        // once a complete one exists again, the old one may go
        let r = backup(&w, &quiet).unwrap();
        assert_eq!(st(&r), "complete");
        assert_eq!(list_runs_in(&root).len(), 3);
        assert!(!list_runs_in(&root).iter().any(|r| r.id == good_id));
    }

    #[test]
    fn pruning_keeps_objects_shared_with_kept_backups() {
        let (_t, v, d, pid, drive) = setup();
        let w = sync(&v);
        let root = root_of(&drive);
        // the first backup holds big.bin; later ones can't read it and carry
        // that same object forward, long after the first backup is pruned
        backup(&w, &quiet).unwrap();
        let (big_sha, _) = row_of(&drive, &pid, "maps/big.bin").unwrap();
        for i in 0..6 {
            bump(&d.join("main.gsc"), &format!("edit {i}\n"));
            crate::files::scan(&v, &pid).unwrap();
            fault::set(&d.join("maps/big.bin"), "meta", std::io::ErrorKind::PermissionDenied);
            age_objects(&root);
            let r = backup(&w, &quiet).unwrap();
            fault::clear();
            assert_eq!(st(&r), "warnings");
        }
        // pruned down, objects collected, but the shared one stays
        assert!(list_runs_in(&root).len() <= 4);
        assert!(have_object(&root, &big_sha, 300_000), "carried object kept");
        assert_eq!(row_of(&drive, &pid, "maps/big.bin").unwrap().0, big_sha);
        assert_every_run_restorable(&root);
        assert!(ok(&verify(&w, &quiet).unwrap()));
    }

    #[test]
    fn verified_backup_is_protected_too() {
        let (_t, v, d, pid, drive) = setup();
        let w = sync(&v);
        let root = root_of(&drive);
        backup(&w, &quiet).unwrap();
        assert!(ok(&verify(&w, &quiet).unwrap()));
        let checked = list_runs_in(&root)[0].id.clone();
        for i in 0..5 {
            bump(&d.join("main.gsc"), &format!("edit {i}\n"));
            crate::files::scan(&v, &pid).unwrap();
            backup(&w, &quiet).unwrap();
        }
        // all complete: the checked one is the only extra
        let runs = list_runs_in(&root);
        assert_eq!(runs.len(), 4);
        assert!(runs.iter().any(|r| r.id == checked));
    }

    #[test]
    fn intentional_deletions_still_age_out() {
        let (_t, v, d, pid, drive) = setup();
        let w = sync(&v);
        backup(&w, &quiet).unwrap();
        fs::remove_file(d.join("maps/big.bin")).unwrap();
        crate::files::scan(&v, &pid).unwrap(); // Mothball records it as deleted
        for i in 0..4 {
            bump(&d.join("main.gsc"), &format!("edit {i}\n"));
            crate::files::scan(&v, &pid).unwrap();
            let r = backup(&w, &quiet).unwrap();
            assert_eq!(st(&r), "complete", "a recorded deletion isn't a problem");
            assert_eq!(r.get("deletedCount").and_then(|x| x.as_i64()), Some(0), "nor reported again");
        }
        for r in list_runs_in(&root_of(&drive)) {
            let m = read_manifest(&r.dir).unwrap();
            assert!(!manifest_files(&project_in(&m, &pid).unwrap()).iter().any(|f| f.0 == "maps/big.bin"), "deleted file not carried");
        }
    }

    #[test]
    fn crash_while_pruning_leaves_no_half_backup() {
        let (_t, v, _d, _pid, drive) = setup();
        let w = sync(&v);
        backup(&w, &quiet).unwrap();
        let root = root_of(&drive);
        // a prune was cut off after renaming a run, halfway through deleting it
        let half = root.join("runs").join(".2020-01-01-x.deleting");
        fs::create_dir_all(&half).unwrap();
        fs::write(half.join("manifest.json"), "{").unwrap();
        assert_eq!(list_runs_in(&root).len(), 1, "never listed as a backup");
        assert!(referenced(&root).is_some(), "and doesn't block collecting");
        backup(&w, &quiet).unwrap();
        assert!(!half.exists(), "finished next time");
    }

    #[test]
    fn not_enough_space_fails_early_and_keeps_existing_backups() {
        let (_t, v, d, pid, drive) = setup();
        let w = sync(&v);
        backup(&w, &quiet).unwrap();
        bump(&d.join("maps/big.bin"), &"z".repeat(1000));
        crate::files::scan(&v, &pid).unwrap();
        TEST_FREE.with(|f| f.set(Some(1000)));
        let r = backup(&w, &quiet).unwrap();
        TEST_FREE.with(|f| f.set(None));
        assert!(!ok(&r));
        assert_eq!(st(&r), "noSpace");
        let e = r.str_of("error").unwrap();
        assert!(e.contains("Not enough space") && e.contains("keep fewer backups") && e.contains("left as they are"), "{e}");
        assert_eq!(list_runs_in(&root_of(&drive)).len(), 1, "the existing backup is untouched");
        assert_eq!(status(&v).unwrap().str_of("state").as_deref(), Some("noSpace"));
        assert!(status(&v).unwrap().get("lastComplete").and_then(|x| x.as_i64()).is_some(), "last complete backup still shown");
    }

    #[test]
    fn backups_from_before_this_version_still_work() {
        let (_t, v, d, pid, drive) = setup();
        let w = sync(&v);
        backup(&w, &quiet).unwrap();
        // make it look like a 0.15 run: no status, 4-element rows, no problems.json
        let root = root_of(&drive);
        let run = list_runs_in(&root).remove(0);
        let mut sm = run.summary.clone();
        sm.remove("status");
        atomic_write(&run.dir.join("summary.json"), sm.to_string().as_bytes()).unwrap();
        let _ = fs::remove_file(run.dir.join("problems.json"));
        assert!(run_complete(&sm), "a pre-0.16 run with no carried project counts as complete");
        // later runs carry from it, and restore from it works
        fault::set(&d.join("main.gsc"), "meta", std::io::ErrorKind::PermissionDenied);
        bump(&d.join("main.gsc"), "x\n");
        let r = backup(&w, &quiet).unwrap();
        fault::clear();
        assert_eq!(st(&r), "warnings");
        assert_eq!(row_of(&drive, &pid, "main.gsc").unwrap().1, sm.get("createdAt").and_then(|x| x.as_i64()));
        let pv = restore_preview(&v, None, &run.id, &pid).unwrap();
        assert!(pv.get("differs").and_then(|x| x.as_i64()).is_some());
    }

    // ------------------------------------------------ Phase 2: checks and restores

    fn only_run(drive: &Path) -> String {
        list_runs_in(&root_of(drive)).remove(0).id
    }

    /// A drive that hiccups while being checked isn't damage: the copy stays.
    #[test]
    fn check_never_removes_a_copy_it_only_failed_to_read() {
        let (_t, v, d, _pid, drive) = setup();
        let w = sync(&v);
        backup(&w, &quiet).unwrap();
        let sha = crate::util::sha256_file(&d.join("maps/big.bin")).unwrap();
        let obj = obj_path(&root_of(&drive), &sha);
        fault::set(&obj, "read", std::io::ErrorKind::Other);
        let r = verify(&w, &quiet);
        fault::clear();
        assert!(!r.map(|r| ok(&r)).unwrap_or(false), "not reported as fine");
        assert!(obj.exists(), "the copy is still on the drive");
        assert!(ok(&verify(&w, &quiet).unwrap()), "and good once it can be read");
    }

    /// Really damaged, and this PC no longer has the file: nothing is thrown
    /// away, and the result names the file.
    #[test]
    fn check_sets_damaged_copies_aside_and_names_the_files() {
        let (_t, v, d, pid, drive) = setup();
        let w = sync(&v);
        backup(&w, &quiet).unwrap();
        let sha = crate::util::sha256_file(&d.join("maps/big.bin")).unwrap();
        let root = root_of(&drive);
        let mut bytes = fs::read(d.join("maps/big.bin")).unwrap();
        bytes[1000] ^= 1;
        fs::write(obj_path(&root, &sha), &bytes).unwrap();
        fs::remove_file(d.join("maps/big.bin")).unwrap();
        let _ = fs::remove_file(versions::object_path(&v, &sha).unwrap());
        let r = verify(&w, &quiet).unwrap();
        assert!(!ok(&r));
        assert_eq!(fs::read(root.join("damaged").join(&sha)).unwrap(), bytes, "kept, 299,999 good bytes and all");
        assert!(r.to_string().contains("maps/big.bin"), "{}", r.pretty());
        // it can't be restored from here, and says so before starting
        let pv = restore_preview(&v, None, &only_run(&drive), &pid).unwrap();
        assert_eq!(pv.get("noCopy").and_then(|x| x.as_i64()), Some(1));
    }

    /// Damaged on the drive, still fine on this PC: repaired on the spot.
    #[test]
    fn check_repairs_damaged_copies_from_this_pc() {
        let (_t, v, d, _pid, drive) = setup();
        let w = sync(&v);
        backup(&w, &quiet).unwrap();
        let sha = crate::util::sha256_file(&d.join("maps/big.bin")).unwrap();
        let obj = obj_path(&root_of(&drive), &sha);
        fs::write(&obj, vec![0u8; 300_000]).unwrap();
        let r = verify(&w, &quiet).unwrap();
        assert!(ok(&r), "{}", r.pretty());
        assert_eq!(r.get("repaired").and_then(|x| x.as_i64()), Some(1));
        assert_eq!(hash_file(&obj).unwrap(), sha);
        assert!(!root_of(&drive).join("damaged").join(&sha).exists(), "no longer needed");
    }

    /// Replacing a file Mothball has no record of must still keep it.
    #[test]
    fn overwriting_an_unindexed_file_keeps_it_beside_the_restored_one() {
        let (_t, v, d, pid, drive) = setup();
        let w = sync(&v);
        backup(&w, &quiet).unwrap();
        v.db.exec("DELETE FROM files WHERE rel_path='main.gsc'", p![]).unwrap();
        fs::write(d.join("main.gsc"), "unsaved new work").unwrap();
        let r = restore_project(&w, None, &only_run(&drive), &pid, true, &quiet).unwrap();
        assert!(ok(&r), "{}", r.pretty());
        assert!(fs::read_to_string(d.join("main.gsc")).unwrap().contains("a();"));
        assert_eq!(fs::read_to_string(d.join("main (before restore).gsc")).unwrap(), "unsaved new work");
    }

    /// History already lists this content, but its stored copy is damaged:
    /// store it again before the only good copy is replaced.
    #[test]
    fn overwriting_repairs_a_damaged_stored_copy_first() {
        let (_t, v, d, pid, drive) = setup();
        let w = sync(&v);
        backup(&w, &quiet).unwrap();
        let run = only_run(&drive);
        bump(&d.join("main.gsc"), "newer work\n");
        crate::files::scan(&v, &pid).unwrap();
        let sha = crate::util::sha256_bytes(b"newer work\n");
        let kept = versions::object_path(&v, &sha).unwrap();
        fs::write(&kept, "damaged!!!\n").unwrap();
        restore_project(&w, None, &run, &pid, true, &quiet).unwrap();
        assert_eq!(fs::read_to_string(&kept).unwrap(), "newer work\n");
    }

    #[test]
    fn restore_checks_free_space_first() {
        let (_t, v, d, pid, drive) = setup();
        let w = sync(&v);
        backup(&w, &quiet).unwrap();
        let run = only_run(&drive);
        fs::remove_dir_all(d.join("maps")).unwrap();
        TEST_FREE.with(|f| f.set(Some(1000)));
        let r = restore_project(&w, None, &run, &pid, false, &quiet);
        let all = restore_all(&w, None, &run, &quiet);
        TEST_FREE.with(|f| f.set(None));
        assert!(r.unwrap_err().contains("Not enough space"));
        assert!(all.unwrap_err().contains("Not enough space"));
        assert!(!d.join("maps").exists(), "nothing was written");
        assert!(!v.data_dir.join(crate::backup::PENDING_DB).exists());
        assert!(ok(&restore_project(&w, None, &run, &pid, false, &quiet).unwrap()));
    }

    /// The drive's copy is damaged but this PC's history has the same content.
    #[test]
    fn restore_falls_back_to_this_pcs_history() {
        let (_t, v, d, pid, drive) = setup();
        let w = sync(&v);
        backup(&w, &quiet).unwrap();
        let sha = crate::util::sha256_file(&d.join("main.gsc")).unwrap();
        assert!(versions::object_path(&v, &sha).unwrap().exists());
        fs::write(obj_path(&root_of(&drive), &sha), "xxxx").unwrap();
        fs::remove_file(d.join("main.gsc")).unwrap();
        let r = restore_project(&w, None, &only_run(&drive), &pid, false, &quiet).unwrap();
        assert!(ok(&r), "{}", r.pretty());
        assert_eq!(crate::util::sha256_file(&d.join("main.gsc")).unwrap(), sha);
    }

    /// Many failures: all are counted, not just the first 50.
    #[test]
    fn restore_everything_counts_every_failure() {
        let (_t, v, d, pid, drive) = setup();
        for i in 0..70 {
            fs::write(d.join(format!("f{i}.bin")), format!("content {i}")).unwrap();
        }
        crate::files::scan(&v, &pid).unwrap();
        let w = sync(&v);
        backup(&w, &quiet).unwrap();
        for i in 0..70 {
            let c = format!("content {i}");
            let sha = crate::util::sha256_bytes(c.as_bytes());
            let _ = fs::remove_file(obj_path(&root_of(&drive), &sha));
            let _ = fs::remove_file(versions::object_path(&v, &sha).unwrap());
            fs::remove_file(d.join(format!("f{i}.bin"))).unwrap();
        }
        let r = restore_all(&w, None, &only_run(&drive), &quiet).unwrap();
        assert!(!ok(&r));
        assert!(r.get("errorCount").and_then(|x| x.as_i64()).unwrap_or(0) >= 70, "{}", r.pretty());
    }

    /// Files added since the last scan are in the backup too.
    #[test]
    fn a_backup_includes_files_added_since_the_last_scan() {
        let (_t, v, d, pid, drive) = setup();
        let w = sync(&v);
        fs::write(d.join("brand new.gsc"), "new()").unwrap();
        let r = run_job(&w, &Job::Backup, &quiet);
        assert!(ok(&r), "{}", r.pretty());
        fs::remove_file(d.join("brand new.gsc")).unwrap();
        restore_project(&w, None, &only_run(&drive), &pid, false, &quiet).unwrap();
        assert_eq!(fs::read_to_string(d.join("brand new.gsc")).unwrap(), "new()");
    }
}
