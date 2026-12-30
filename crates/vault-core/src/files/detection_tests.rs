use super::*;

/// Runs `w` like the app does: one vault, shared behind a lock.
fn shared<T>(v: Vault, f: impl FnOnce(With, &std::sync::Mutex<Vault>) -> T) -> (Vault, T) {
    let m = std::sync::Mutex::new(v);
    let t = f(&|g: &mut dyn FnMut(&Vault)| g(&m.lock().unwrap()), &m);
    (m.into_inner().unwrap(), t)
}

/// Reading happens without the vault, and gives what a plain scan gives.
#[test]
fn a_shared_scan_reads_without_holding_the_vault() {
    let (_t, v, d, pid) = proj(&[("a.txt", "one"), ("b.txt", "bbb"), ("c.txt", "c")]);
    std::fs::write(d.join("a.txt"), "two!").unwrap();
    aged(&d.join("a.txt"), 30);
    std::fs::write(d.join("new.txt"), "new").unwrap();
    std::fs::remove_file(d.join("c.txt")).unwrap();
    let (v, r) = shared(v, |w, _| scan_shared(w, &pid, false).unwrap());
    assert_eq!((r.added, r.modified, r.missing, r.errors.len()), (1, 1, 1, 0));
    assert!(r.versioned >= 2, "versions are saved too");
    let sha = |rel: &str| v.db.one("SELECT sha256 FROM files WHERE rel_path=?", p![rel]).unwrap().unwrap().s("sha256");
    assert_eq!((sha("a.txt"), sha("new.txt")), (crate::util::sha256_bytes(b"two!"), crate::util::sha256_bytes(b"new")));
    assert_eq!(scan(&v, &pid).unwrap().changes(), 0, "nothing left for a plain scan");
    // a full check, with someone else getting the vault while files are read
    for i in 0..40 {
        let p = d.join(format!("big{i}.bin"));
        std::fs::write(&p, vec![i as u8; 4 << 20]).unwrap();
        aged(&p, 60);
    }
    scan(&v, &pid).unwrap();
    let (_, turns) = shared(v, |w, m| {
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            let (done_r, m2) = (&done, m);
            let other = s.spawn(move || {
                let mut n = 0;
                while !done_r.load(std::sync::atomic::Ordering::Relaxed) {
                    drop(m2.lock().unwrap());
                    n += 1;
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                n
            });
            let r = scan_shared(w, &pid, true).unwrap();
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            assert_eq!((r.hashed, r.modified), (43, 0));
            other.join().unwrap()
        })
    });
    assert!(turns > 5, "others got the vault while files were read: {turns} times");
}

/// A file saved between being read and being recorded: what was read is
/// out of date and must not be used.
#[test]
fn content_read_ahead_is_dropped_if_the_file_changed_since() {
    let (_t, v, d, pid) = proj(&[("a.txt", "one")]);
    let f = d.join("a.txt");
    std::fs::write(&f, "two").unwrap();
    aged(&f, 30);
    let turn = std::cell::Cell::new(0);
    let w = |g: &mut dyn FnMut(&Vault)| {
        turn.set(turn.get() + 1);
        if turn.get() == 2 {
            std::fs::write(&f, "six").unwrap(); // after reading, before recording
            aged(&f, 10);
        }
        g(&v)
    };
    scan_shared(&w, &pid, false).unwrap();
    assert_eq!(v.db.one("SELECT sha256 FROM files", p![]).unwrap().unwrap().s("sha256"), crate::util::sha256_bytes(b"six"));
}

fn proj(files: &[(&str, &str)]) -> (crate::testutil::TempDir, Vault, PathBuf, String) {
    let (t, v) = crate::testutil::vault();
    let d = t.0.join("proj");
    for (rel, s) in files {
        let p = d.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, s).unwrap();
        aged(&p, 60);
    }
    let pid = crate::api::dispatch(&v, "projects.create", &Json::obj().with("name", "P").with("category", "software").with("linkPath", d.to_string_lossy().to_string())).unwrap().str_of("id").unwrap();
    scan(&v, &pid).unwrap();
    (t, v, d, pid)
}
/// Same size, same date, different content: only a full check can tell.
#[test]
fn a_full_check_finds_changes_that_keep_the_date() {
    let (_t, v, d, pid) = proj(&[("a.txt", "one"), ("b.txt", "bbb")]);
    let f = d.join("a.txt");
    let was = std::fs::metadata(&f).unwrap().modified().unwrap();
    std::fs::write(&f, "two").unwrap();
    std::fs::File::options().append(true).open(&f).unwrap().set_modified(was).unwrap();
    assert_eq!(scan(&v, &pid).unwrap().modified, 0, "a normal check trusts size and date");
    let r = scan_opts(&v, &pid, true).unwrap();
    assert_eq!((r.modified, r.silent, r.hashed), (1, 1, 2));
    let r = scan_opts(&v, &pid, true).unwrap();
    assert_eq!((r.modified, r.silent), (0, 0), "reported once");
    // the content from before is still in its history
    let old = crate::versions::object_path(&v, &crate::util::sha256_bytes(b"one")).unwrap();
    assert_eq!(std::fs::read(old).unwrap(), b"one");
}
/// Sets the modified time to `secs` ago.
fn aged(p: &Path, secs: u64) {
    std::fs::File::options().append(true).open(p).unwrap().set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(secs)).unwrap();
}
fn states(v: &Vault) -> Vec<(String, String)> {
    v.db.query("SELECT rel_path, state FROM files ORDER BY rel_path", p![]).unwrap().iter().map(|r| (r.s("rel_path"), r.s("state"))).collect()
}
use crate::drive::fault;
const DENIED: std::io::ErrorKind = std::io::ErrorKind::PermissionDenied;

/// The file is in use while it's checked: its change must be picked up by
/// a later scan, not recorded as "seen" with the old content.
#[test]
fn a_change_to_a_locked_file_is_not_lost() {
    let (_t, v, d, pid) = proj(&[("a.txt", "one")]);
    let f = d.join("a.txt");
    std::fs::write(&f, "two, longer").unwrap();
    aged(&f, 30);
    fault::set(&f, "read", DENIED);
    let r = scan(&v, &pid).unwrap();
    fault::clear();
    assert_eq!((r.modified, r.errors.len()), (0, 1));
    let r = scan(&v, &pid).unwrap();
    assert_eq!(r.modified, 1, "noticed once it can be read");
    let row = v.db.one("SELECT * FROM files", p![]).unwrap().unwrap();
    assert_eq!(row.os("sha256"), Some(crate::util::sha256_bytes(b"two, longer")));
}

/// A folder that can't be opened hides its files; it doesn't delete them.
#[test]
fn an_unreadable_folder_doesnt_make_its_files_missing() {
    let (_t, v, d, pid) = proj(&[("a.txt", "a"), ("sub/b.txt", "b"), ("sub/deep/c.txt", "c"), ("subway.txt", "d")]);
    std::fs::remove_file(d.join("subway.txt")).unwrap();
    fault::set(&d.join("sub"), "list", DENIED);
    let r = scan(&v, &pid).unwrap();
    fault::clear();
    assert_eq!(r.missing, 1, "only the one really deleted: {:?}", states(&v));
    assert_eq!(r.unseen, 2);
    assert!(!r.errors.is_empty());
    std::fs::remove_file(d.join("sub/b.txt")).unwrap();
    assert_eq!(scan(&v, &pid).unwrap().missing, 1, "real deletions there are noticed once it opens");
}

/// One file's details can't be read, or the drive drops out partway.
#[test]
fn failed_lookups_never_mean_missing() {
    let (_t, v, d, pid) = proj(&[("a.txt", "a"), ("b.txt", "b")]);
    fault::set(&d.join("a.txt"), "meta", DENIED);
    let r = scan(&v, &pid).unwrap();
    fault::clear();
    assert_eq!(r.missing, 0, "{:?}", states(&v));
    fault::set(&d, "list", std::io::ErrorKind::Other);
    let r = scan(&v, &pid);
    fault::clear();
    assert!(r.map(|r| r.missing == 0).unwrap_or(true));
    assert!(states(&v).iter().all(|s| s.1 == "present"));
}

/// A new file that was locked at first: reading it later isn't a "change".
#[test]
fn a_new_file_read_late_is_added_once_not_modified() {
    let (_t, v, d, pid) = proj(&[("a.txt", "a")]);
    let f = d.join("new.txt");
    std::fs::write(&f, "hello").unwrap();
    fault::set(&f, "read", DENIED);
    assert_eq!(scan(&v, &pid).unwrap().added, 1);
    fault::clear();
    let r = scan(&v, &pid).unwrap();
    assert_eq!(r.modified, 0);
    let row = v.db.one("SELECT * FROM files WHERE rel_path='new.txt'", p![]).unwrap().unwrap();
    assert_eq!(row.os("sha256"), Some(crate::util::sha256_bytes(b"hello")));
    assert!(!crate::versions::list(&v, &row.s("id")).unwrap().as_arr().unwrap().is_empty(), "and versioned");
}

/// Two files whose names differ only by case (possible on Linux, and in
/// folders set case-sensitive on Windows) each get their own new content.
#[test]
fn an_update_tells_names_apart_by_case() {
    let (t, v, d, pid) = proj(&[("x/note 45.md", "one"), ("x/Note 45.md", "two")]);
    if std::fs::read_dir(d.join("x")).unwrap().count() < 2 {
        return; // this drive doesn't tell them apart
    }
    let dl = t.0.join("dl/P/x");
    std::fs::create_dir_all(&dl).unwrap();
    std::fs::write(dl.join("note 45.md"), "new one").unwrap();
    std::fs::write(dl.join("Note 45.md"), "new two").unwrap();
    crate::update::apply(&v, &pid, &[t.0.join("dl/P")], false).unwrap();
    assert_eq!(std::fs::read_to_string(d.join("x/note 45.md")).unwrap(), "new one");
    assert_eq!(std::fs::read_to_string(d.join("x/Note 45.md")).unwrap(), "new two");
}
