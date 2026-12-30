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
        if (phase == "Copying project files" || phase == "Checking the backup")
            && !pulled.get() {
                pulled.set(true);
                fs::rename(&drive, drive.with_file_name("E-unplugged")).unwrap();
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
