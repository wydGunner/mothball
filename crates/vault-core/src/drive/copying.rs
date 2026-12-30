//! Copying files to the backup drive, each checked by its hash.

use super::*;

pub(super) enum CopyErr {
    /// reading the source failed (file gone, locked…)
    Src(std::io::Error),
    /// the content isn't what was expected (changed while copying)
    Changed,
    /// writing to the backup drive failed: stop the run
    Dst(std::io::Error),
}

pub(super) fn hash_file(p: &Path) -> std::io::Result<String> {
    #[cfg(test)]
    if let Some(e) = fault::get(p, "read") {
        return Err(e);
    }
    sha256_file(p)
}

/// `std::fs::metadata`, with test faults.
pub(super) fn meta(p: &Path) -> std::io::Result<std::fs::Metadata> {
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
pub(super) fn classify(e: &std::io::Error, root_gone: bool) -> (&'static str, String) {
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
pub(super) fn free_space(p: &Path) -> Option<u64> {
    #[cfg(test)]
    if let Some(n) = TEST_FREE.with(|f| f.get()) {
        return Some(n);
    }
    sys_free_space(p)
}
#[cfg(test)]
thread_local!(pub(super) static TEST_FREE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) });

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
pub(super) fn copy_verified(src: &Path, dst: &Path, expect: &str) -> Result<i64, CopyErr> {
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

pub(super) fn obj_path(root: &Path, sha: &str) -> PathBuf {
    root.join("objects").join(&sha[..2]).join(&sha[2..])
}

pub(super) fn valid_sha(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit())
}

/// A friendlier message for a failed write to the backup drive.
pub(super) fn drive_error(dest: &Path, e: &std::io::Error) -> String {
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

pub(super) fn mirror_dir(from: &Path, to: &Path, base: &Path) -> Result<Mirrored, std::io::Error> {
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
