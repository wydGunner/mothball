/// A file replaced outside Mothball (an editor, a file dropped in) gets a
/// diff in its activity, like an edit made in Mothball.
#[test]
fn outside_changes_carry_before_and_after_for_a_diff() {
    let (t, v) = crate::testutil::vault();
    let dir = t.0.join("P");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.gsc"), "init()\n{\n}\n").unwrap();
    let pid = crate::api::dispatch(&v, "projects.create", &Json::obj().with("name", "P").with("category", "addon").with("linkPath", dir.to_string_lossy().to_string())).unwrap().str_of("id").unwrap();
    scan(&v, &pid).unwrap();
    let fid = v.db.one("SELECT id FROM files WHERE project_id=?", p![pid.as_str()]).unwrap().unwrap().s("id");
    let before = crate::util::sha256_bytes(b"init()\n{\n}\n");
    std::fs::write(dir.join("a.gsc"), "init()\n{\n    level.x = 1;\n}\n").unwrap(); // the dropped-in version
    scan(&v, &pid).unwrap();
    let ev = events(&v, &fid, 10).unwrap();
    let m = ev.as_arr().unwrap().iter().find(|e| e.str_of("kind").as_deref() == Some("modified")).cloned().expect("a modified event");
    assert_eq!(m.str_of("from").as_deref(), Some(before.as_str()));
    let to = m.str_of("to").unwrap();
    // and the two contents can be compared (both are kept)
    let d = crate::api::dispatch(&v, "versions.compare", &Json::obj().with("fileId", fid.as_str()).with("old", format!("sha:{before}")).with("new", format!("sha:{to}"))).unwrap();
    assert_eq!(d.get("diff").unwrap().get("added").and_then(|x| x.as_i64()), Some(1));
}

/// User report: editing an IW4X .menu file outside Mothball only said
/// "changed on disk" — .menu was filed as "other", so nothing was kept to
/// diff against. Mod text formats and unknown-extension text are versioned
/// now; binaries of unknown type are not (and aren't re-read every scan).
#[test]
fn outside_edits_to_mod_text_formats_can_be_diffed() {
    let (t, v) = crate::testutil::vault();
    let dir = t.0.join("P");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("connect.menu"), "menuDef\n{\n  name connect\n}\n").unwrap();
    std::fs::write(dir.join("notes.zzz"), "plain text with an odd extension\n").unwrap();
    std::fs::write(dir.join("blob.zzz"), [0u8, 1, 2, 3, 0, 9]).unwrap();
    let pid = crate::api::dispatch(&v, "projects.create", &Json::obj().with("name", "P").with("category", "addon").with("linkPath", dir.to_string_lossy().to_string())).unwrap().str_of("id").unwrap();
    scan(&v, &pid).unwrap();
    let id = |n: &str| v.db.one("SELECT id FROM files WHERE project_id=? AND name=?", p![pid.as_str(), n]).unwrap().unwrap().s("id");
    let nver = |n: &str| v.db.scalar_i64("SELECT COUNT(*) FROM file_versions WHERE file_id=?", p![id(n)]).unwrap();
    assert_eq!(nver("connect.menu"), 1, "a baseline of the menu is kept");
    assert_eq!(nver("notes.zzz"), 1, "unknown extension, but it's text");
    assert_eq!(nver("blob.zzz"), 0, "binary of unknown type isn't versioned");
    assert_eq!(v.db.scalar_i64("SELECT COUNT(*) FROM text_sniff WHERE is_text=0", p![]).unwrap(), 1, "the binary's verdict is remembered");

    std::fs::write(dir.join("connect.menu"), "menuDef\n{\n  name connect\n  rect 0 0 640 480\n}\n").unwrap();
    std::fs::write(dir.join("notes.zzz"), "plain text with an odd extension\nsecond line\n").unwrap();
    scan(&v, &pid).unwrap();
    for n in ["connect.menu", "notes.zzz"] {
        let fid = id(n);
        let h = crate::versions::history(&v, &fid).unwrap();
        let m = h.as_arr().unwrap().iter().find(|e| e.str_of("kind").as_deref() == Some("modified")).cloned().expect("a modified entry in the timeline");
        let (a, b) = (m.str_of("from").expect("timeline entry has before"), m.str_of("to").expect("and after"));
        let d = crate::api::dispatch(&v, "versions.compare", &Json::obj().with("fileId", fid.as_str()).with("old", format!("sha:{a}")).with("new", format!("sha:{b}"))).unwrap();
        assert_eq!(d.str_of("kind").as_deref(), Some("text"), "{n}");
        assert_eq!(d.get("diff").unwrap().get("added").and_then(|x| x.as_i64()), Some(1), "{n}");
    }
    assert_eq!(nver("connect.menu"), 2);
}

/// User report: restoring a version was followed by "Content changed
/// outside Mothball", and the restore itself didn't show what it changed.
#[test]
fn restoring_a_version_is_not_an_outside_change_and_shows_its_diff() {
    let (t, v) = crate::testutil::vault();
    let dir = t.0.join("P");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.gsc"), "init()\n{\n}\n").unwrap();
    let pid = crate::api::dispatch(&v, "projects.create", &Json::obj().with("name", "P").with("category", "addon").with("linkPath", dir.to_string_lossy().to_string())).unwrap().str_of("id").unwrap();
    scan(&v, &pid).unwrap();
    let fid = v.db.one("SELECT id FROM files WHERE project_id=?", p![pid.as_str()]).unwrap().unwrap().s("id");
    let first = v.db.one("SELECT id FROM file_versions WHERE file_id=?", p![fid.as_str()]).unwrap().unwrap().s("id");
    std::fs::write(dir.join("a.gsc"), "init()\n{\n    level.x = 1;\n}\n").unwrap();
    scan(&v, &pid).unwrap();
    let mods = || v.db.scalar_i64("SELECT COUNT(*) FROM file_events WHERE file_id=? AND kind='modified'", p![fid.as_str()]).unwrap();
    let before = mods();
    crate::versions::restore(&v, &first).unwrap();
    scan(&v, &pid).unwrap();
    assert_eq!(mods(), before, "the restore isn't logged as an outside change");
    let ev = events(&v, &fid, 10).unwrap();
    let r = ev.as_arr().unwrap().iter().find(|e| e.str_of("kind").as_deref() == Some("restored-version")).cloned().unwrap();
    let (a, b) = (r.str_of("from").expect("restore has before"), r.str_of("to").expect("and after"));
    let d = crate::api::dispatch(&v, "versions.compare", &Json::obj().with("fileId", fid.as_str()).with("old", format!("sha:{a}")).with("new", format!("sha:{b}"))).unwrap();
    assert_eq!(d.get("diff").unwrap().get("removed").and_then(|x| x.as_i64()), Some(1));
}

/// User report: IW4X writes demos/auto_*.dm_13 (+ .json) on every match
/// and deletes old ones, flooding "Needs your attention" with missing files.
#[test]
fn ignoring_a_folder_stops_the_missing_file_flood_but_keeps_your_notes() {
    let (t, v) = crate::testutil::vault();
    let dir = t.0.join("P");
    std::fs::create_dir_all(dir.join("demos")).unwrap();
    std::fs::create_dir_all(dir.join("scripts/demos")).unwrap();
    std::fs::write(dir.join("main.gsc"), "init() {}\n").unwrap();
    std::fs::write(dir.join("scripts/demos/keep.gsc"), "x() {}\n").unwrap();
    for i in 0..6 {
        std::fs::write(dir.join(format!("demos/auto_{i}.dm_13")), [0u8, 1, 2, i]).unwrap();
    }
    std::fs::write(dir.join("demos/notes.txt"), "best clip").unwrap();
    let pid = crate::api::dispatch(&v, "projects.create", &Json::obj().with("name", "P").with("category", "addon").with("linkPath", dir.to_string_lossy().to_string())).unwrap().str_of("id").unwrap();
    scan(&v, &pid).unwrap();
    let noted = v.db.one("SELECT id FROM files WHERE rel_path='demos/notes.txt'", p![]).unwrap().unwrap().s("id");
    docs_save(&v, &noted, &Json::obj().with("purpose", "the good one")).unwrap();
    // the game rotates its demos: old ones gone, new ones in
    for i in 0..3 {
        std::fs::remove_file(dir.join(format!("demos/auto_{i}.dm_13"))).unwrap();
    }
    scan(&v, &pid).unwrap();
    let missing = || v.db.scalar_i64("SELECT COUNT(*) FROM files WHERE project_id=? AND state='missing'", p![pid.as_str()]).unwrap();
    assert_eq!(missing(), 3);

    // "Ignore folder" on demos/ (this folder only)
    let r = ignore_folder(&v, &pid, "demos", false).unwrap();
    assert_eq!(r.str_of("rule").as_deref(), Some("/demos/"));
    assert_eq!(r.get("dropped").and_then(|x| x.as_i64()), Some(6), "3 missing + 3 present demos");
    assert_eq!(r.get("kept").and_then(|x| x.as_i64()), Some(1), "the file with notes");
    std::fs::write(dir.join("demos/auto_9.dm_13"), b"new").unwrap();
    scan(&v, &pid).unwrap();
    assert_eq!(v.db.scalar_i64("SELECT COUNT(*) FROM files WHERE rel_path LIKE 'demos/auto_%'", p![]).unwrap(), 0, "new demos aren't picked up");
    assert_eq!(missing(), 1, "only the file you documented is shown as gone");
    assert!(v.db.one("SELECT 1 FROM files WHERE rel_path='scripts/demos/keep.gsc' AND state='present'", p![]).unwrap().is_some(), "/demos/ is only the root folder");
}

#[test]
fn adding_an_ignore_rule_by_hand_does_not_turn_files_into_missing() {
    let (t, v) = crate::testutil::vault();
    let dir = t.0.join("P");
    std::fs::create_dir_all(dir.join("logs")).unwrap();
    std::fs::write(dir.join("logs/a.log"), "x").unwrap();
    std::fs::write(dir.join("main.gsc"), "init() {}\n").unwrap();
    let pid = crate::api::dispatch(&v, "projects.create", &Json::obj().with("name", "P").with("linkPath", dir.to_string_lossy().to_string())).unwrap().str_of("id").unwrap();
    scan(&v, &pid).unwrap();
    crate::api::dispatch(&v, "projects.update", &Json::obj().with("id", pid.as_str()).with("patch", Json::obj().with("ignoreGlobs", "logs/"))).unwrap();
    scan(&v, &pid).unwrap();
    assert_eq!(v.db.scalar_i64("SELECT COUNT(*) FROM files WHERE project_id=? AND state='missing'", p![pid.as_str()]).unwrap(), 0);
    assert_eq!(v.db.scalar_i64("SELECT COUNT(*) FROM files WHERE project_id=?", p![pid.as_str()]).unwrap(), 1);
}

/// Found by the stress test: a same-size edit in the same timestamp tick
/// as the scan that read the file kept the old checksum forever.
#[test]
fn a_same_size_edit_in_the_same_timestamp_tick_is_still_noticed() {
    let (t, v) = crate::testutil::vault();
    let dir = t.0.join("P");
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("a.bin");
    std::fs::write(&f, b"AAAA").unwrap();
    let pid = crate::api::dispatch(&v, "projects.create", &Json::obj().with("name", "P").with("linkPath", dir.to_string_lossy().to_string())).unwrap().str_of("id").unwrap();
    scan(&v, &pid).unwrap();
    let mt = std::fs::metadata(&f).unwrap().modified().unwrap();
    std::fs::write(&f, b"BBBB").unwrap(); // same size…
    std::fs::File::options().write(true).open(&f).unwrap().set_modified(mt).unwrap(); // …same modified time
    scan(&v, &pid).unwrap();
    let sha = v.db.one("SELECT sha256 FROM files WHERE project_id=?", p![pid.as_str()]).unwrap().unwrap().s("sha256");
    assert_eq!(sha, crate::util::sha256_bytes(b"BBBB"));
}

/// User request: history says what changed but not why. A "why" note on
/// a project activity entry and on a single file change.
#[test]
fn why_notes_on_activity_entries_and_file_changes() {
    let (t, v) = crate::testutil::vault();
    let dir = t.0.join("P");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("connect.menu"), "menuDef {}\n").unwrap();
    let pid = crate::api::dispatch(&v, "projects.create", &Json::obj().with("name", "P").with("linkPath", dir.to_string_lossy().to_string())).unwrap().str_of("id").unwrap();
    scan(&v, &pid).unwrap();
    std::fs::write(dir.join("connect.menu"), "menuDef { rect 0 0 640 480 }\n").unwrap();
    scan(&v, &pid).unwrap();
    // the project activity entry for that scan
    let tl = crate::timeline::list(&v, &pid, 10, None).unwrap();
    let e = tl.as_arr().unwrap().iter().find(|x| x.str_of("summary").unwrap_or_default().contains("modified")).cloned().expect("scan entry");
    crate::api::dispatch(&v, "timeline.setNote", &Json::obj().with("id", e.str_of("id").unwrap()).with("note", "  LLM fix for the back button overlap ")).unwrap();
    let tl = crate::timeline::list(&v, &pid, 10, None).unwrap();
    let e2 = tl.as_arr().unwrap().iter().find(|x| x.str_of("id") == e.str_of("id")).cloned().unwrap();
    assert_eq!(e2.str_of("note").as_deref(), Some("LLM fix for the back button overlap"));
    let hits = crate::api::dispatch(&v, "search", &Json::obj().with("query", "overlap")).unwrap();
    assert!(hits.to_string().contains("back button overlap"), "the note is searchable: {}", hits.to_string());
    // clearing it removes it from search
    crate::api::dispatch(&v, "timeline.setNote", &Json::obj().with("id", e.str_of("id").unwrap()).with("note", "")).unwrap();
    assert!(!crate::api::dispatch(&v, "search", &Json::obj().with("query", "overlap")).unwrap().to_string().contains("overlap"));

    // the file's own change
    let fid = v.db.one("SELECT id FROM files WHERE project_id=?", p![pid.as_str()]).unwrap().unwrap().s("id");
    let ev = events(&v, &fid, 10).unwrap();
    let m = ev.as_arr().unwrap().iter().find(|x| x.str_of("kind").as_deref() == Some("modified")).cloned().unwrap();
    crate::api::dispatch(&v, "files.setEventNote", &Json::obj().with("id", m.str_of("id").unwrap()).with("note", "widened the menu for 16:9")).unwrap();
    let ev = events(&v, &fid, 10).unwrap();
    assert_eq!(ev.as_arr().unwrap().iter().find(|x| x.str_of("kind").as_deref() == Some("modified")).unwrap().str_of("note").as_deref(), Some("widened the menu for 16:9"));
    let h = crate::versions::history(&v, &fid).unwrap();
    assert!(h.as_arr().unwrap().iter().any(|x| x.str_of("note").as_deref() == Some("widened the menu for 16:9") && x.str_of("eventId").is_some()), "the file Timeline shows it too");
}

/// User report: dropped in `_tips(1).gsc`, deleted `_tips.gsc`, renamed
/// `_tips(1).gsc` to `_tips.gsc`. _tips.gsc came back with its history
/// (good), but `_tips(1).gsc` stayed behind as "missing".
#[test]
fn renaming_a_dropped_in_copy_onto_the_old_name_leaves_nothing_missing() {
    let (t, v) = crate::testutil::vault();
    let dir = t.0.join("P");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("_tips.gsc"), "tips() { old(); }\n").unwrap();
    let pid = crate::api::dispatch(&v, "projects.create", &Json::obj().with("name", "P").with("linkPath", dir.to_string_lossy().to_string())).unwrap().str_of("id").unwrap();
    scan(&v, &pid).unwrap();
    let tips = v.db.one("SELECT id FROM files WHERE rel_path='_tips.gsc'", p![]).unwrap().unwrap().s("id");
    std::fs::write(dir.join("_tips(1).gsc"), "tips() { new(); }\n").unwrap(); // dragged in
    scan(&v, &pid).unwrap();
    std::fs::remove_file(dir.join("_tips.gsc")).unwrap(); // old one deleted
    scan(&v, &pid).unwrap();
    std::fs::rename(dir.join("_tips(1).gsc"), dir.join("_tips.gsc")).unwrap(); // copy renamed onto the old name
    scan(&v, &pid).unwrap();
    let rows: Vec<(String, String)> = v.db.query("SELECT rel_path, state FROM files WHERE project_id=?", p![pid.as_str()]).unwrap().iter().map(|r| (r.s("rel_path"), r.s("state"))).collect();
    assert_eq!(rows, vec![("_tips.gsc".to_string(), "present".to_string())], "nothing left missing");
    // _tips.gsc kept its history, and the change can be shown
    let ev = events(&v, &tips, 20).unwrap();
    let kinds: Vec<String> = ev.as_arr().unwrap().iter().map(|e| e.str_of("kind").unwrap()).collect();
    assert!(kinds.contains(&"modified".to_string()) && kinds.contains(&"moved".to_string()), "{kinds:?}");
    let m = ev.as_arr().unwrap().iter().find(|e| e.str_of("kind").as_deref() == Some("modified")).cloned().unwrap();
    assert!(m.str_of("from").is_some(), "old -> new diff available");
}

/// "Why?" in Needs your attention; Smart Save's note as the why; file
/// change notes searchable.
#[test]
fn why_from_review_and_from_smart_save_and_searchable() {
    let (t, v) = crate::testutil::vault();
    let dir = t.0.join("P");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("_binds.gsc"), "binds() {}\n").unwrap();
    let pid = crate::api::dispatch(&v, "projects.create", &Json::obj().with("name", "P").with("linkPath", dir.to_string_lossy().to_string())).unwrap().str_of("id").unwrap();
    scan(&v, &pid).unwrap();
    let fid = v.db.one("SELECT id FROM files WHERE project_id=?", p![pid.as_str()]).unwrap().unwrap().s("id");
    // dropped in from an LLM
    std::fs::write(dir.join("_binds.gsc"), "binds() { nudge(); }\n").unwrap();
    scan(&v, &pid).unwrap();
    assert!(crate::api::dispatch(&v, "files.reviewWithNote", &Json::obj().with("id", fid.as_str()).with("note", " ")).is_err(), "an empty why is refused");
    crate::api::dispatch(&v, "files.reviewWithNote", &Json::obj().with("id", fid.as_str()).with("note", "Added the nudge bind from Claude")).unwrap();
    let f = v.db.one("SELECT changed_since_review FROM files WHERE id=?", p![fid.as_str()]).unwrap().unwrap();
    assert_eq!(f.i("changed_since_review"), 0, "dismissed");
    let ev = events(&v, &fid, 10).unwrap();
    let m = ev.as_arr().unwrap().iter().find(|e| e.str_of("kind").as_deref() == Some("modified")).cloned().unwrap();
    assert_eq!(m.str_of("note").as_deref(), Some("Added the nudge bind from Claude"));
    let hits = crate::api::dispatch(&v, "search", &Json::obj().with("query", "nudge bind")).unwrap().to_string();
    assert!(hits.contains("_binds.gsc"), "the file is found by its change note: {}", hits);

    // Smart Save with "What changed in this version?"
    let sha = v.db.one("SELECT sha256 FROM files WHERE id=?", p![fid.as_str()]).unwrap().unwrap().s("sha256");
    crate::versions::smart_save(&v, &fid, "binds() { nudge(); stuck(); }\n", &sha, "lf", false, &crate::versions::SmartSave { backup_before: true, backup_after: false, name: "", description: "Stuck bind for trickshot golf", tags: "" }).unwrap();
    let ev = events(&v, &fid, 10).unwrap();
    let last = ev.as_arr().unwrap().iter().find(|e| e.str_of("detail").as_deref() == Some("Edited in Mothball")).cloned().unwrap();
    assert_eq!(last.str_of("note").as_deref(), Some("Stuck bind for trickshot golf"));
    let tl = crate::timeline::list(&v, &pid, 20, None).unwrap();
    assert!(tl.as_arr().unwrap().iter().any(|e| e.str_of("note").as_deref() == Some("Stuck bind for trickshot golf")), "and on the project activity entry");
}

#[test]
fn rooted_folder_rules_match_only_that_folder() {
    let ig = Ignore::parse("/demos/\nlogs/");
    assert!(ig.ignores_path("demos/a.dm_13"));
    assert!(!ig.ignores_path("mods/x/demos/a.dm_13"));
    assert!(ig.ignores_path("mods/x/logs/console.log"));
    assert!(!ig.ignores_path("demos.gsc"));
}

#[test]
fn text_sniffing() {
    assert!(looks_text(b"hello\r\nworld\t"));
    assert!(looks_text("caf\u{e9} \u{2014} ok".as_bytes()));
    assert!(looks_text(&"ab\u{e9}".as_bytes()[..3]), "a character cut off at the end of the sample");
    assert!(looks_text(b"Windows-1252 caf\xe9 text"));
    assert!(!looks_text(b"PK\x03\x04\x00\x00"));
    assert!(!looks_text(b""));
    assert!(!looks_text(&[0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, b'a']));
}

/// Found by the stress test: deleting relied on an existing automatic
/// version, which pruning later removed — the deleted file's only copy.
#[test]
fn pruning_never_removes_the_copy_of_a_deleted_file() {
    let (t, v) = crate::testutil::vault();
    let dir = t.0.join("P");
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("a.txt");
    std::fs::write(&f, b"keep me").unwrap();
    let pid = crate::api::dispatch(&v, "projects.create", &Json::obj().with("name", "P").with("linkPath", dir.to_string_lossy().to_string())).unwrap().str_of("id").unwrap();
    scan(&v, &pid).unwrap(); // automatic version of "keep me"
    let fid = v.db.one("SELECT id FROM files WHERE project_id=?", p![pid.as_str()]).unwrap().unwrap().s("id");
    for i in 0..3 {
        std::fs::write(&f, format!("edit {i}")).unwrap();
        scan(&v, &pid).unwrap();
    }
    std::fs::write(&f, b"keep me").unwrap(); // back to content an old automatic version has
    scan(&v, &pid).unwrap();
    delete(&v, std::slice::from_ref(&fid)).unwrap();
    crate::versions::prune_impl(&v, &pid, 1, true, false).unwrap(); // even "including named"
    restore_deleted(&v, &fid).unwrap();
    assert_eq!(std::fs::read(&f).unwrap(), b"keep me");
}

/// Found by the stress test: deleting a file whose content matches an older
/// backup doesn't store it again, and restoring then picked the newest
/// version (different content) instead of what was deleted.
#[test]
fn restoring_a_deleted_file_brings_back_what_was_deleted() {
    let (t, v) = crate::testutil::vault();
    let dir = t.0.join("P");
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("a.bin");
    std::fs::write(&f, b"first").unwrap();
    let pid = crate::api::dispatch(&v, "projects.create", &Json::obj().with("name", "P").with("linkPath", dir.to_string_lossy().to_string())).unwrap().str_of("id").unwrap();
    scan(&v, &pid).unwrap();
    let fid = v.db.one("SELECT id FROM files WHERE project_id=?", p![pid.as_str()]).unwrap().unwrap().s("id");
    crate::versions::backup_now(&v, &fid, "", "", "").unwrap(); // "first" stored
    std::fs::write(&f, b"second").unwrap();
    crate::versions::backup_now(&v, &fid, "", "", "").unwrap(); // "second" stored, newest
    std::fs::write(&f, b"first").unwrap(); // back to the old content
    scan(&v, &pid).unwrap();
    delete(&v, std::slice::from_ref(&fid)).unwrap();
    assert!(!f.exists());
    restore_deleted(&v, &fid).unwrap();
    assert_eq!(std::fs::read(&f).unwrap(), b"first", "must bring back the content it had when deleted");
}

use super::*;
use crate::projects::{create, NewProject};
use crate::testutil::*;
use std::fs;

fn linked(v: &Vault, dir: &Path) -> String {
    create(v, NewProject { name: "OMEN v2".into(), description: "".into(), category: "software".into(), status: "".into(), link_path: Some(dir.to_path_buf()), module: Json::obj() })
        .unwrap()
        .str_of("id")
        .unwrap()
}
fn id_at(v: &Vault, pid: &str, rel: &str) -> String {
    v.db.one("SELECT id FROM files WHERE project_id=? AND rel_path=?", p![pid, rel]).unwrap().unwrap().s("id")
}
fn bump_mtime(p: &Path) {
    // ensure mtime differs even on coarse-grained filesystems
    let f = fs::File::options().append(true).open(p).unwrap();
    f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5)).unwrap();
}

#[test]
fn modify_move_missing_and_docs_follow() {
    let (t, v) = vault();
    let d = t.path().join("omen");
    fs::create_dir_all(d.join("scripts")).unwrap();
    fs::create_dir_all(d.join(".git")).unwrap();
    fs::write(d.join(".git/HEAD"), "x").unwrap();
    fs::write(d.join("scripts/weapon_tuner.gsc"), "init() {}").unwrap();
    fs::write(d.join("scripts/util.gsc"), "util() {}").unwrap();
    let pid = linked(&v, &d);
    let r = scan(&v, &pid).unwrap();
    assert_eq!(r.added, 2, "ignored .git");
    let wid = id_at(&v, &pid, "scripts/weapon_tuner.gsc");
    docs_save(&v, &wid, &Json::parse(r#"{"purpose":"Handles weapon tuning","notes":"- instashoot config","tags":["weapons"]}"#).unwrap()).unwrap();

    // rescan right away: files written moments ago are read again once (racy
    // timestamps), and found unchanged
    let r = scan(&v, &pid).unwrap();
    assert_eq!((r.hashed, r.added, r.modified), (2, 0, 0));
    // once they've settled, an unchanged rescan reads nothing
    v.db.exec("UPDATE files SET last_seen=last_seen+10000 WHERE project_id=?", p![pid.as_str()]).unwrap();
    let r = scan(&v, &pid).unwrap();
    assert_eq!((r.hashed, r.added, r.modified), (0, 0, 0));

    // external modification
    fs::write(d.join("scripts/weapon_tuner.gsc"), "init() { tune(); }").unwrap();
    bump_mtime(&d.join("scripts/weapon_tuner.gsc"));
    let r = scan(&v, &pid).unwrap();
    assert_eq!(r.modified, 1);
    let g = get(&v, &wid).unwrap();
    assert_eq!(g.get("changedSinceReview").unwrap().as_bool(), Some(true));
    assert_eq!(g.get("docs").unwrap().get("fileChangedSinceDoc").unwrap().as_bool(), Some(true));

    // rename + move: identity and docs follow
    fs::create_dir_all(d.join("weapons")).unwrap();
    fs::rename(d.join("scripts/weapon_tuner.gsc"), d.join("weapons/tuner.gsc")).unwrap();
    let r = scan(&v, &pid).unwrap();
    assert_eq!((r.moved, r.added, r.missing), (1, 0, 0));
    assert_eq!(id_at(&v, &pid, "weapons/tuner.gsc"), wid);
    assert_eq!(get(&v, &wid).unwrap().get("docs").unwrap().str_of("purpose").unwrap(), "Handles weapon tuning");

    // delete -> missing, docs retained
    fs::remove_file(d.join("weapons/tuner.gsc")).unwrap();
    let r = scan(&v, &pid).unwrap();
    assert_eq!(r.missing, 1);
    assert_eq!(get(&v, &wid).unwrap().str_of("state").unwrap(), "missing");
    assert!(search::search(&v, "weapon tuning", None, &[], 10).unwrap().to_string().contains(&wid));
}

#[test]
fn ambiguous_matches_go_to_review_not_auto_attach() {
    let (t, v) = vault();
    let d = t.path().join("p");
    fs::create_dir_all(&d).unwrap();
    fs::write(d.join("a.cfg"), "same").unwrap();
    let pid = linked(&v, &d);
    scan(&v, &pid).unwrap();
    let aid = id_at(&v, &pid, "a.cfg");
    docs_save(&v, &aid, &Json::parse(r#"{"purpose":"A's purpose"}"#).unwrap()).unwrap();
    // a.cfg disappears; two identical copies appear -> ambiguous
    fs::remove_file(d.join("a.cfg")).unwrap();
    fs::write(d.join("b.cfg"), "same").unwrap();
    fs::write(d.join("c.cfg"), "same").unwrap();
    let r = scan(&v, &pid).unwrap();
    assert_eq!((r.moved, r.added, r.missing, r.needs_review), (0, 2, 1, 2));
    let bid = id_at(&v, &pid, "b.cfg");
    assert_eq!(get(&v, &bid).unwrap().get("docs").unwrap().str_of("purpose").unwrap(), "", "docs must not jump to a guess");
    // user confirms b.cfg is the original
    let revs = reviews(&v, &pid).unwrap();
    let rv = revs.as_arr().unwrap().iter().find(|x| x.get("candidate").unwrap().str_of("path").unwrap() == "b.cfg").unwrap();
    resolve_review(&v, &rv.str_of("id").unwrap(), true).unwrap();
    assert_eq!(id_at(&v, &pid, "b.cfg"), aid);
    assert_eq!(get(&v, &aid).unwrap().get("docs").unwrap().str_of("purpose").unwrap(), "A's purpose");
    assert_eq!(reviews(&v, &pid).unwrap().as_arr().unwrap().len(), 0);
}

#[test]
fn rename_with_edit_is_flagged_for_review() {
    let (t, v) = vault();
    let d = t.path().join("p");
    fs::create_dir_all(d.join("x")).unwrap();
    fs::write(d.join("x/main.lua"), "v1").unwrap();
    let pid = linked(&v, &d);
    scan(&v, &pid).unwrap();
    fs::create_dir_all(d.join("y")).unwrap();
    fs::remove_file(d.join("x/main.lua")).unwrap();
    fs::write(d.join("y/main.lua"), "v2").unwrap();
    let r = scan(&v, &pid).unwrap();
    assert_eq!((r.moved, r.needs_review), (0, 1));
}

#[test]
fn unreachable_root_changes_nothing() {
    let (t, v) = vault();
    let d = t.path().join("ext");
    fs::create_dir_all(&d).unwrap();
    fs::write(d.join("f.txt"), "x").unwrap();
    let pid = linked(&v, &d);
    scan(&v, &pid).unwrap();
    fs::rename(&d, t.path().join("ext-unplugged")).unwrap();
    assert!(scan(&v, &pid).is_err());
    assert_eq!(v.db.scalar_i64("SELECT count(*) FROM files WHERE state='missing'", p![]).unwrap(), 0);
    crate::projects::relink(&v, &pid, &t.path().join("ext-unplugged")).unwrap();
    let r = scan(&v, &pid).unwrap();
    assert_eq!((r.added, r.missing), (0, 0));
}

#[test]
fn import_never_overwrites_and_dedupes() {
    let (t, v) = vault();
    let pid = create(&v, NewProject { name: "Prints".into(), description: "".into(), category: "3d-printing".into(), status: "".into(), link_path: None, module: Json::obj() }).unwrap().str_of("id").unwrap();
    let src = t.path().join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("cat.stl"), "solid c\nvertex 0 0 0\nvertex 10 5 2\nendsolid").unwrap();
    fs::write(src.join("other.stl"), "solid d\nvertex 0 0 0\nvertex 1 1 1\nendsolid").unwrap();
    let r = import(&v, &pid, &[src.join("cat.stl")], "models", false).unwrap();
    assert_eq!(r.get("imported").unwrap().as_arr().unwrap().len(), 1);
    let r = import(&v, &pid, &[src.join("cat.stl")], "models", false).unwrap();
    assert_eq!(r.get("skipped").unwrap().as_arr().unwrap().len(), 1, "duplicate content skipped");
    // same name, different content -> suffixed, original intact
    fs::write(src.join("cat.stl"), "solid c2\nvertex 0 0 0\nvertex 3 3 3\nendsolid").unwrap();
    let r = import(&v, &pid, &[src.join("cat.stl")], "models", false).unwrap();
    assert_eq!(r.get("imported").unwrap().as_arr().unwrap()[0].str_of("path").unwrap(), "models/cat (2).stl");
    let fid = id_at(&v, &pid, "models/cat.stl");
    let dims = get(&v, &fid).unwrap();
    assert_eq!(dims.get("meshDimensionsMm").unwrap().to_string(), "[10,5,2]");
    assert!(import(&v, &pid, &[src.join("other.stl")], "../escape", false).is_err());
}

#[test]
fn edit_text_with_conflict_detection() {
    let (t, v) = vault();
    let d = t.path().join("p");
    fs::create_dir_all(&d).unwrap();
    fs::write(d.join("cfg.ini"), "\u{feff}a=1\r\nb=2\r\n").unwrap();
    fs::write(d.join("blob.bin"), [0u8, 1, 2]).unwrap();
    let pid = linked(&v, &d);
    scan(&v, &pid).unwrap();
    let fid = id_at(&v, &pid, "cfg.ini");
    let r = read_text(&v, &fid).unwrap();
    assert_eq!(r.str_of("eol").unwrap(), "crlf");
    assert_eq!(r.get("bom").unwrap().as_bool(), Some(true));
    assert_eq!(r.str_of("text").unwrap(), "a=1\r\nb=2\r\n");
    assert!(read_text(&v, &id_at(&v, &pid, "blob.bin")).is_err());
    let sha = r.str_of("sha256").unwrap();
    // editor (textarea) sends LF; CRLF + BOM are preserved on disk
    let w = write_text(&v, &fid, "a=1\nb=3\n", &sha, "crlf", true).unwrap();
    assert_eq!(fs::read(d.join("cfg.ini")).unwrap(), b"\xEF\xBB\xBFa=1\r\nb=3\r\n");
    // previous content kept as a version (baseline from the scan), new content captured too
    let vs = crate::versions::list(&v, &fid).unwrap();
    assert_eq!(vs.as_arr().unwrap().len(), 2);
    // external change -> conflict, nothing written
    fs::write(d.join("cfg.ini"), "external").unwrap();
    let e = write_text(&v, &fid, "mine", &w.str_of("sha256").unwrap(), "lf", false).unwrap_err();
    assert!(e.starts_with("CONFLICT:"));
    assert_eq!(fs::read_to_string(d.join("cfg.ini")).unwrap(), "external");
}

#[test]
fn timeline_records_what_changed() {
    let (t, v) = vault();
    let d = t.path().join("p");
    fs::create_dir_all(&d).unwrap();
    fs::write(d.join("notes.txt"), "one\ntwo\n").unwrap();
    let pid = linked(&v, &d);
    scan(&v, &pid).unwrap();
    let fid = id_at(&v, &pid, "notes.txt");
    let tl = |kind: &str| -> Vec<Json> {
        crate::timeline::list(&v, &pid, 100, None).unwrap().as_arr().unwrap().iter().filter(|e| e.str_of("kind").as_deref() == Some(kind)).cloned().collect()
    };
    // two saves in the editor: one entry spanning both, and no "changes detected" entry
    let s0 = read_text(&v, &fid).unwrap().str_of("sha256").unwrap();
    let s1 = write_text(&v, &fid, "one\nTWO\n", &s0, "lf", false).unwrap().str_of("sha256").unwrap();
    let s2 = write_text(&v, &fid, "one\nTWO\nthree\n", &s1, "lf", false).unwrap().str_of("sha256").unwrap();
    let edits = tl("edit");
    assert_eq!(edits.len(), 1);
    let dd = edits[0].get("data").unwrap();
    assert_eq!((dd.str_of("from").unwrap(), dd.str_of("to").unwrap()), (s0.clone(), s2.clone()));
    assert!(tl("files").iter().all(|e| !e.str_of("summary").unwrap().contains("modified")), "in-app edit isn't reported as an outside change");
    let c = crate::versions::compare(&v, &fid, &format!("sha:{s0}"), &format!("sha:{s2}")).unwrap();
    assert_eq!(c.get("diff").unwrap().get("added").unwrap().as_i64(), Some(2));
    // an outside change, a new file and a removed file show up in one scan entry
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(d.join("notes.txt"), "outside\n").unwrap();
    fs::write(d.join("new.cfg"), "x=1").unwrap();
    let f = fs::File::options().write(true).open(d.join("notes.txt")).unwrap();
    f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5)).unwrap();
    scan(&v, &pid).unwrap();
    let files = tl("files");
    let ch = files[0].get("data").unwrap().get("changes").unwrap().as_arr().unwrap().clone();
    let kinds: Vec<String> = ch.iter().map(|c| format!("{}:{}", c.str_of("change").unwrap(), c.str_of("path").unwrap())).collect();
    assert_eq!(kinds, vec!["added:new.cfg", "modified:notes.txt"]);
    assert_eq!(ch[1].str_of("from").unwrap(), s2);
    // a further editor save after an outside change starts a new entry
    let cur = read_text(&v, &fid).unwrap().str_of("sha256").unwrap();
    write_text(&v, &fid, "outside\nmore\n", &cur, "lf", false).unwrap();
    assert_eq!(tl("edit").len(), 2);
    // content that was never kept gives a clear error
    let e = crate::versions::compare(&v, &fid, &format!("sha:{}", "0".repeat(64)), "current").unwrap_err();
    assert!(e.starts_with("NOT_KEPT:"));
}

#[test]
fn import_move_and_undo_moves_back() {
    let (t, v) = vault();
    let d = t.path().join("p");
    fs::create_dir_all(&d).unwrap();
    let pid = linked(&v, &d);
    let src = t.path().join("Downloads");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("glock.3mf"), "model").unwrap();
    fs::write(src.join("mag.stl"), "mag").unwrap();
    let r = import_op(&v, &pid, &[src.join("glock.3mf"), src.join("mag.stl")], "prints", false, true).unwrap();
    assert!(d.join("prints/glock.3mf").exists() && !src.join("glock.3mf").exists(), "moved, not copied");
    // undo: unchanged file goes back where it came from; edited one stays
    fs::write(d.join("prints/mag.stl"), "edited").unwrap();
    let u = undo_import(&v, &r.str_of("batchId").unwrap()).unwrap();
    assert_eq!(u.get("removed").unwrap().as_arr().unwrap().len(), 1);
    assert_eq!(fs::read_to_string(src.join("glock.3mf")).unwrap(), "model");
    assert!(!d.join("prints/glock.3mf").exists());
    assert!(d.join("prints/mag.stl").exists() && !src.join("mag.stl").exists());
}

#[test]
fn managed_project_can_switch_to_working_in_place() {
    let (t, v) = vault();
    let pid = create(&v, NewProject { name: "3D Prints".into(), description: "".into(), category: "3d-printing".into(), status: "".into(), link_path: None, module: Json::obj() }).unwrap().str_of("id").unwrap();
    let src = t.path().join("dl");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("old.stl"), "in vault").unwrap();
    import(&v, &pid, &[src.join("old.stl")], "", false).unwrap();
    let fid = id_at(&v, &pid, "old.stl");
    docs_save(&v, &fid, &Json::parse(r#"{"purpose":"keep my notes"}"#).unwrap()).unwrap();
    // the user's own folder, with a different file of the same name already in it
    let mine = t.path().join("My Prints");
    fs::create_dir_all(&mine).unwrap();
    fs::write(mine.join("glock.3mf"), "edit me in place").unwrap();
    fs::write(mine.join("old.stl"), "something else").unwrap();
    let r = projects::use_folder(&v, &pid, &mine).unwrap();
    assert_eq!(r.str_of("mode").unwrap(), "linked");
    assert_eq!(fs::read_to_string(mine.join("old.stl")).unwrap(), "something else", "never overwritten");
    let moved_rel = r.get("renamed").unwrap().as_arr().unwrap()[0].as_str().unwrap().to_string();
    assert_eq!(fs::read_to_string(mine.join(&moved_rel)).unwrap(), "in vault");
    assert_eq!(id_at(&v, &pid, &moved_rel), fid, "notes stay with the vault's copy");
    assert!(!id_at(&v, &pid, "glock.3mf").is_empty(), "files in the folder are now part of the project");
    assert!(projects::use_folder(&v, &pid, &mine).is_err(), "only managed projects");
}

#[test]
fn type_groups_never_hide_files() {
    let (t, v) = vault();
    let d = t.path().join("g");
    fs::create_dir_all(d.join("maps")).unwrap();
    fs::write(d.join("a.gsc"), "x").unwrap();
    fs::write(d.join("b.iwi"), "x").unwrap();
    fs::write(d.join("maps/c.d3dbsp"), "x").unwrap();
    fs::write(d.join("README"), "no extension").unwrap();
    let pid = create(&v, NewProject { name: "Old Omen".into(), description: "".into(), category: "game".into(), status: "".into(), link_path: Some(d.clone()), module: Json::obj() }).unwrap().str_of("id").unwrap();
    scan(&v, &pid).unwrap();
    let gs = groups(&v, &pid).unwrap();
    let g = |id: &str| gs.as_arr().unwrap().iter().find(|x| x.str_of("id").as_deref() == Some(id)).cloned().unwrap();
    assert_eq!(g("scripts").get("count").and_then(|x| x.as_i64()), Some(1), "gsc is a script in game projects");
    assert_eq!(g("art").get("count").and_then(|x| x.as_i64()), Some(1), "iwi is a texture");
    let other = g("other");
    assert_eq!(other.get("count").and_then(|x| x.as_i64()), Some(2));
    // every group's exts filter finds exactly its files, including files without an extension
    let total: usize = gs.as_arr().unwrap().iter().map(|x| list(&v, &pid, &Json::obj().with("exts", x.get("exts").cloned().unwrap())).unwrap().as_arr().unwrap().len()).sum();
    assert_eq!(total, 4);
}

#[test]
fn rename_and_safe_delete() {
    let (t, v) = vault();
    let d = t.path().join("p");
    fs::create_dir_all(d.join("scripts")).unwrap();
    fs::create_dir_all(d.join("menus")).unwrap();
    fs::write(d.join("scripts/createserver.menu"), "menu a").unwrap();
    fs::write(d.join("menus/createserver.menu"), "menu b").unwrap();
    fs::write(d.join("scripts/other.gsc"), "x").unwrap();
    let pid = linked(&v, &d);
    scan(&v, &pid).unwrap();
    // identically named files are distinguishable in search by path + absolute path
    let hits = search::search(&v, "createserver", None, &["file".into()], 10).unwrap();
    let paths: Vec<String> = hits.as_arr().unwrap().iter().map(|h| h.str_of("path").unwrap()).collect();
    assert!(paths.contains(&"scripts/createserver.menu".to_string()) && paths.contains(&"menus/createserver.menu".to_string()));
    let abs = hits.as_arr().unwrap()[0].str_of("absPath").unwrap();
    // substring match inside a word: "server" finds "createserver.menu"
    let sub = search::search(&v, "server", None, &[], 10).unwrap();
    assert_eq!(sub.as_arr().unwrap().iter().filter(|h| h.str_of("name").as_deref() == Some("createserver.menu")).count(), 2);
    assert!(std::path::Path::new(&abs).is_file(), "absPath must be the real file: {abs}");

    let fid = id_at(&v, &pid, "scripts/createserver.menu");
    docs_save(&v, &fid, &Json::parse(r#"{"purpose":"Server creation menu"}"#).unwrap()).unwrap();
    // validation
    for bad in ["", "a/b", "x:y", "CON.txt", "..", "a?b"] {
        assert!(rename(&v, &fid, bad).is_err(), "{bad}");
    }
    assert!(rename(&v, &fid, "other.gsc").is_err(), "existing target refused");
    let r = rename(&v, &fid, "create_server.menu").unwrap();
    assert_eq!(r.str_of("path").unwrap(), "scripts/create_server.menu");
    assert!(d.join("scripts/create_server.menu").is_file() && !d.join("scripts/createserver.menu").exists());
    assert_eq!(r.get("docs").unwrap().str_of("purpose").unwrap(), "Server creation menu", "identity kept");
    let rs = scan(&v, &pid).unwrap();
    assert_eq!((rs.added, rs.missing, rs.moved), (0, 0, 0), "index already consistent");

    // delete: copy kept, file gone, record hidden from lists/search/counts, rescan doesn't resurrect
    let res = delete(&v, std::slice::from_ref(&fid)).unwrap();
    assert_eq!(res.get("deleted").unwrap().as_arr().unwrap().len(), 1);
    assert!(!d.join("scripts/create_server.menu").exists());
    assert!(!list(&v, &pid, &Json::obj()).unwrap().to_string().contains(&fid));
    assert!(search::search(&v, "create_server", None, &[], 10).unwrap().as_arr().unwrap().is_empty());
    assert_eq!(crate::projects::get(&v, &pid).unwrap().get("fileCount").unwrap().as_i64(), Some(2));
    let rs = scan(&v, &pid).unwrap();
    assert_eq!((rs.missing, rs.added), (0, 0));
    assert!(list(&v, &pid, &Json::obj().with("state", "deleted")).unwrap().to_string().contains(&fid));
    // restore from the stored copy
    restore_deleted(&v, &fid).unwrap();
    assert_eq!(fs::read_to_string(d.join("scripts/create_server.menu")).unwrap(), "menu a");
    let g = get(&v, &fid).unwrap();
    assert_eq!(g.str_of("state").unwrap(), "present");
    assert_eq!(g.get("docs").unwrap().str_of("purpose").unwrap(), "Server creation menu");
}

#[test]
fn stop_tracking_import_undo_and_move() {
    let (t, v) = vault();
    let d = t.path().join("p");
    fs::create_dir_all(&d).unwrap();
    fs::write(d.join("keep.txt"), "pre-existing").unwrap();
    fs::write(d.join("noise.log"), "x").unwrap();
    let pid = linked(&v, &d);
    scan(&v, &pid).unwrap();
    // stop tracking: file stays on disk, doesn't come back on rescan
    let nid = id_at(&v, &pid, "noise.log");
    stop_tracking(&v, &[nid], false).unwrap();
    assert!(d.join("noise.log").exists());
    scan(&v, &pid).unwrap();
    assert_eq!(v.db.scalar_i64("SELECT count(*) FROM files WHERE rel_path='noise.log'", p![]).unwrap(), 0);

    // import preview shows destination + conflicts, changes nothing
    let src = t.path().join("downloads");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("keep.txt"), "different content").unwrap();
    fs::write(src.join("model.stl"), "solid m").unwrap();
    let pv = import_preview(&v, &pid, &[src.join("keep.txt"), src.join("model.stl")], "").unwrap();
    let items = pv.get("items").unwrap().as_arr().unwrap().clone();
    assert_eq!(items[0].str_of("status").unwrap(), "rename");
    assert_eq!(items[0].str_of("dest").unwrap(), "keep (2).txt");
    assert!(!d.join("keep (2).txt").exists());
    // import, edit one copy, undo: only the untouched copy is removed; pre-existing file intact
    let r = import(&v, &pid, &[src.join("keep.txt"), src.join("model.stl")], "", false).unwrap();
    let batch = r.str_of("batchId").unwrap();
    fs::write(d.join("model.stl"), "edited after import").unwrap();
    let u = undo_import(&v, &batch).unwrap();
    assert_eq!(u.get("removed").unwrap().as_arr().unwrap().len(), 1);
    assert!(!d.join("keep (2).txt").exists());
    assert!(d.join("model.stl").exists(), "changed since import -> kept");
    assert_eq!(fs::read_to_string(d.join("keep.txt")).unwrap(), "pre-existing");
    assert!(undo_import(&v, &batch).is_err());

    // move to another project keeps identity, notes and versions
    let d2 = t.path().join("q");
    fs::create_dir_all(&d2).unwrap();
    let pid2 = create(&v, NewProject { name: "Other".into(), description: "".into(), category: "general".into(), status: "".into(), link_path: Some(d2.clone()), module: Json::obj() }).unwrap().str_of("id").unwrap();
    let kid = id_at(&v, &pid, "keep.txt");
    docs_save(&v, &kid, &Json::parse(r#"{"purpose":"wrong project"}"#).unwrap()).unwrap();
    let versions_before = crate::versions::list(&v, &kid).unwrap().as_arr().unwrap().len();
    let m = move_to_project(&v, std::slice::from_ref(&kid), &pid2, "imported").unwrap();
    assert_eq!(m.get("moved").unwrap().as_arr().unwrap()[0].str_of("").unwrap_or_default(), "");
    assert!(d2.join("imported/keep.txt").exists() && !d.join("keep.txt").exists());
    let g = get(&v, &kid).unwrap();
    assert_eq!(g.str_of("projectId").unwrap(), pid2);
    assert_eq!(g.get("docs").unwrap().str_of("purpose").unwrap(), "wrong project");
    assert_eq!(crate::versions::list(&v, &kid).unwrap().as_arr().unwrap().len(), versions_before);
    let r1 = scan(&v, &pid).unwrap();
    assert_eq!(r1.missing, 0, "source project doesn't report it missing");
}

#[test]
fn stl_binary_dims() {
    let t = TempDir::new("stl");
    let mut b = vec![0u8; 80];
    b.extend_from_slice(&1u32.to_le_bytes());
    b.extend_from_slice(&[0u8; 12]);
    for v in [[0f32, 0., 0.], [20., 0., 0.], [0., 7.5, 3.]] {
        for x in v {
            b.extend_from_slice(&x.to_le_bytes());
        }
    }
    b.extend_from_slice(&[0, 0]);
    let p = t.path().join("b.stl");
    fs::write(&p, b).unwrap();
    assert_eq!(stl_dimensions(&p), Some((20.0, 7.5, 3.0)));
}

#[test]
fn ignore_rules() {
    let ig = Ignore::parse("Library/\nAssets/Gen/\n*.log\nsecret.txt");
    assert!(ig.skip_dir("Library", "Library"));
    assert!(ig.skip_dir("node_modules", "a/node_modules"));
    assert!(ig.skip_dir("Gen", "Assets/Gen"));
    assert!(!ig.skip_dir("Gen", "Other/Gen"));
    assert!(ig.skip_file("x.LOG", "x.LOG"));
    assert!(ig.skip_file("secret.txt", "a/secret.txt"));
    assert!(!ig.skip_file("main.rs", "main.rs"));
    let ig2 = Ignore::parse("scripts/old/test.gsc");
    assert!(ig2.skip_file("test.gsc", "scripts/old/test.gsc"));
    assert!(!ig2.skip_file("test.gsc", "scripts/test.gsc"));
}
