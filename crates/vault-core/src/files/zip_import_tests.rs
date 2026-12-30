use crate::json::Json;
use std::fs;

#[test]
fn a_dropped_zip_is_unpacked_into_the_project() {
    let (t, v) = crate::testutil::vault();
    let src = t.0.join("dl/Weapons");
    fs::create_dir_all(src.join("sounds")).unwrap();
    fs::write(src.join("ak47.json"), "{}").unwrap();
    fs::write(src.join("sounds/shot.wav"), "wav").unwrap();
    let z = t.0.join("dl/Weapons.zip");
    crate::zip::zip_dir(&src, &z).unwrap();
    let pid = crate::api::dispatch(&v, "projects.create", &Json::obj().with("name", "Mod")).unwrap().str_of("id").unwrap();
    let paths = || Json::Arr(vec![Json::from(z.to_string_lossy().to_string())]);
    let pv = crate::api::dispatch(&v, "files.importPreview", &Json::obj().with("projectId", pid.as_str()).with("paths", paths()).with("unzip", true)).unwrap();
    assert_eq!(pv.get("items").unwrap().as_arr().unwrap().len(), 2, "{}", pv.to_string());
    let r = crate::api::dispatch(&v, "files.import", &Json::obj().with("projectId", pid.as_str()).with("paths", paths()).with("unzip", true).with("operation", "move")).unwrap();
    assert_eq!(r.get("imported").unwrap().as_arr().unwrap().len(), 2);
    let root = std::path::PathBuf::from(crate::projects::get(&v, &pid).unwrap().str_of("rootPath").unwrap());
    assert_eq!(fs::read_to_string(root.join("Weapons/sounds/shot.wav")).unwrap(), "wav");
    assert!(z.exists(), "the zip itself is never moved");
    // without unzip, the zip is copied as a file
    let r = crate::api::dispatch(&v, "files.import", &Json::obj().with("projectId", pid.as_str()).with("paths", paths())).unwrap();
    assert_eq!(r.get("imported").unwrap().as_arr().unwrap().len(), 1);
    assert!(root.join("Weapons.zip").exists());
}
