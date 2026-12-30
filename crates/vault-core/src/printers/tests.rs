use super::*;
use std::net::{TcpListener, TcpStream};

fn read_packet(s: &mut TcpStream, buf: &mut Vec<u8>) -> Option<(u8, Vec<u8>)> {
    let mut chunk = [0u8; 4096];
    loop {
        if buf.len() >= 2 {
            let (mut len, mut mul, mut i) = (0usize, 1usize, 1usize);
            loop {
                let b = *buf.get(i)?;
                len += (b & 0x7F) as usize * mul;
                i += 1;
                if b & 0x80 == 0 {
                    break;
                }
                mul *= 128;
            }
            if buf.len() >= i + len {
                let kind = buf[0];
                let body = buf[i..i + len].to_vec();
                buf.drain(..i + len);
                return Some((kind, body));
            }
        }
        let n = s.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

/// A pretend printer: checks the login, then sends the scripted reports.
fn fake_printer(code: &'static str, serial: &'static str, sessions: Vec<Vec<String>>) -> (u16, std::thread::JoinHandle<Vec<String>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let h = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for reports in sessions {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = Vec::new();
            let (kind, body) = read_packet(&mut s, &mut buf).unwrap();
            assert_eq!(kind, 0x10);
            let pass_ok = body.windows(code.len()).any(|w| w == code.as_bytes()) && body.windows(4).any(|w| w == b"bblp");
            s.write_all(&[0x20, 2, 0, if pass_ok { 0 } else { 5 }]).unwrap();
            if !pass_ok {
                seen.push("refused".into());
                continue;
            }
            let (kind, body) = read_packet(&mut s, &mut buf).unwrap();
            assert_eq!(kind, 0x82);
            seen.push(format!("sub {}", String::from_utf8_lossy(&body[4..body.len() - 1])));
            s.write_all(&[0x90, 3, 0, 1, 0]).unwrap();
            let (kind, body) = read_packet(&mut s, &mut buf).unwrap();
            assert_eq!(kind >> 4, 3);
            seen.push(if String::from_utf8_lossy(&body).contains("pushall") { "pushall".into() } else { "publish?".into() });
            for r in reports {
                s.write_all(&publish_packet(&format!("device/{serial}/report"), r.as_bytes())).unwrap();
                std::thread::sleep(Duration::from_millis(150));
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        seen
    });
    (port, h)
}

fn rep(stage: &str, name: &str, pct: i64, start: i64, err: i64) -> String {
    format!(r#"{{"print":{{"command":"push_status","gcode_state":"{stage}","subtask_name":"{name}","gcode_file":"/data/Metadata/plate_1.gcode","mc_percent":{pct},"mc_remaining_time":42,"layer_num":10,"total_layer_num":200,"gcode_start_time":"{start}","print_error":{err},"nozzle_temper":219.6,"bed_temper":55.0}}}}"#)
}

fn wait_for(mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(20), "timed out");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn setup(port: u16, code: &str, serial: &str) -> (crate::testutil::TempDir, Arc<Mutex<Vault>>, String, Locker) {
    let (t, v) = crate::testutil::vault();
    let folder = t.0.join("Desk Cat");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("Desk Cat.3mf"), b"PK").unwrap();
    let pr = crate::api::dispatch(&v, "projects.create", &Json::obj().with("name", "Desk Cat").with("category", "3d-printing").with("linkPath", folder.to_string_lossy().to_string())).unwrap();
    let pid = pr.str_of("id").unwrap();
    crate::api::dispatch(&v, "files.scan", &Json::obj().with("projectId", pid.as_str())).ok();
    save(&v, &Json::obj().with("name", "X2D").with("host", format!("127.0.0.1:{port}")).with("serial", serial).with("accessCode", code)).unwrap();
    let v = Arc::new(Mutex::new(v));
    let vv = v.clone();
    let locker: Locker = Arc::new(move |f: &mut dyn FnMut(&Vault)| f(&vv.lock().unwrap()));
    (t, v, pid, locker)
}

fn ams_report(stage: &str, remain0: i64, remain1: i64, tray_now: &str) -> Json {
    Json::parse(&format!(r#"{{"gcode_state":"{stage}","subtask_name":"Dry Pods","gcode_file":"/data/Metadata/plate_2.gcode","gcode_start_time":"1790000000",
      "ams":{{"tray_now":"{tray_now}","ams":[{{"id":"0","tray":[
        {{"id":"0","tray_type":"PLA","tray_sub_brands":"PLA Basic","tray_color":"FF6A13FF","remain":{remain0},"tray_weight":"1000"}},
        {{"id":"1","tray_type":"PETG","tray_sub_brands":"PETG HF","tray_color":"000000FF","remain":{remain1},"tray_weight":"1000"}},
        {{"id":"2","tray_type":"","tray_color":"00000000"}},
        {{"id":"3","tray_type":"PLA","tray_color":"FFFFFFFF","remain":-1}}]}}]}},
      "vt_tray":{{"id":"254","tray_type":"TPU","tray_color":"2850E0FF","remain":-1}}}}"#)).unwrap()
}

#[test]
fn reads_loaded_spools_and_what_a_print_used() {
    let r = ams_report("RUNNING", 80, 50, "0");
    let sp = spools(&r);
    assert_eq!(sp.len(), 4, "empty slot skipped: {}", Json::Arr(sp.clone()).to_string());
    assert_eq!(sp[0].str_of("slot").as_deref(), Some("AMS 1 · slot 1"));
    assert_eq!(sp[0].str_of("color").as_deref(), Some("#FF6A13"));
    assert_eq!(sp[0].get("active").and_then(|a| a.as_bool()), Some(true));
    assert_eq!(sp[2].get("remain"), None, "non-RFID spool: level unknown");
    assert_eq!(sp[3].str_of("slot").as_deref(), Some("External spool"));
    // dual-nozzle printers say which slot feeds each nozzle
    let mut dual = ams_report("RUNNING", 80, 50, "255");
    dual.set("device", Json::parse(r#"{"extruder":{"info":[{"id":0,"snow":1},{"id":1,"snow":65280}]}}"#).unwrap());
    let act: Vec<String> = spools(&dual).iter().filter(|x| x.get("active").and_then(|a| a.as_bool()) == Some(true)).filter_map(|x| x.str_of("key")).collect();
    assert_eq!(act, vec!["a0.1".to_string(), "ext0".to_string()]);

    // a job: starts on slot 1, switches to slot 2; levels drop 80→74 and 50→48
    let mut t = Tracker::default();
    assert_eq!(t.update(&ams_report("RUNNING", 80, 50, "0"), 1), vec![]);
    t.update(&ams_report("RUNNING", 77, 50, "1"), 2);
    let f = t.update(&ams_report("FINISH", 74, 48, "255"), 3).pop().unwrap();
    let used: Vec<(String, Option<i64>)> = f.filaments.iter().map(|x| (x.str_of("brand").unwrap_or_default(), x.get("grams").and_then(|g| g.as_i64()))).collect();
    assert_eq!(used, vec![("PLA Basic".to_string(), Some(60)), ("PETG HF".to_string(), Some(20))]);

    // joined mid-print (app opened at 40%): spools are listed, grams aren't guessed
    let mut late = Tracker::default();
    let mut mid = ams_report("RUNNING", 77, 50, "0");
    mid.set("mc_percent", 40);
    late.update(&mid, 1);
    let f = late.update(&ams_report("FINISH", 74, 50, "255"), 2).pop().unwrap();
    assert_eq!(f.filaments.len(), 1);
    assert_eq!(f.filaments[0].get("grams"), None);
}

#[test]
fn slicer_estimate_comes_from_the_matching_plate() {
    let (t, v) = crate::testutil::vault();
    let folder = t.0.join("Dry Pods");
    let src = t.0.join("3mf-src/Metadata");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(src.join("slice_info.config"), r##"<config><plate><metadata key="index" value="1"/><metadata key="weight" value="5"/><filament id="1" type="PLA" color="#FFFFFF" used_g="5"/></plate><plate><metadata key="index" value="2"/><metadata key="weight" value="83.4"/><filament id="1" type="PLA" color="#FF6A13" used_g="61.2"/><filament id="2" type="PETG" color="#000000" used_g="22.2"/></plate></config>"##).unwrap();
    crate::zip::zip_dir(&t.0.join("3mf-src"), &folder.join("Dry Pods.3mf")).unwrap();
    let pid = crate::api::dispatch(&v, "projects.create", &Json::obj().with("name", "Dry Pods").with("category", "3d-printing").with("linkPath", folder.to_string_lossy().to_string())).unwrap().str_of("id").unwrap();
    crate::files::scan(&v, &pid).unwrap();
    save(&v, &Json::obj().with("name", "X2D").with("host", "127.0.0.1:1").with("serial", "S1").with("accessCode", "x")).unwrap();
    let printer = configs(&v).unwrap().remove(0);
    // no spool levels known (non-Bambu spools): only the slicer's estimate
    let f = Finished { key: "Dry Pods|1".into(), name: "Dry Pods".into(), file: "/data/Metadata/plate_2.gcode".into(), result: "success".into(), error: None, started_at: Some(now_ms() - 3_600_000), ended_at: now_ms(), late: false, gap: false, filaments: vec![] };
    assert!(record(&v, &printer, &f).unwrap());
    let h = history_json(&v, 5).unwrap().as_arr().unwrap()[0].clone();
    assert_eq!(h.get("estimatedGrams").and_then(|g| g.as_f64()), Some(83.4));
    assert_eq!(h.get("estimatedFilaments").unwrap().as_arr().unwrap().len(), 2);
    let log = crate::projects::get(&v, &pid).unwrap().get("module").unwrap().get("printLog").unwrap().as_arr().unwrap()[0].clone();
    assert_eq!(log.str_of("grams").as_deref(), Some("~83"), "estimate marked with ~");
    assert!(log.str_of("notes").unwrap().contains("PLA, PETG"), "{}", log.to_string());
    assert_eq!(log.get("filaments").unwrap().as_arr().unwrap()[0].str_of("color").as_deref(), Some("#FF6A13"));
}

const ANNOUNCE: &str = "NOTIFY * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nServer: UPnP/1.0\r\nLocation: 10.0.0.41\r\nNT: urn:bambulab-com:device:3dprinter:1\r\nUSN: 0938abc123\r\nCache-Control: max-age=1800\r\nDevModel.bambu.com: N6\r\nDevName.bambu.com: Big Boi\r\nDevConnect.bambu.com: lan\r\n\r\n";

#[test]
fn reads_printer_announcements_and_ignores_other_ssdp() {
    let from: std::net::IpAddr = "10.0.0.41".parse().unwrap();
    let f = parse_announcement(ANNOUNCE, from).unwrap();
    assert_eq!((f.serial.as_str(), f.ip.as_str(), f.name.as_str(), f.model.as_str()), ("0938ABC123", "10.0.0.41", "Big Boi", "N6"));
    let router = "NOTIFY * HTTP/1.1\r\nNT: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\nUSN: uuid:x\r\nLocation: http://10.0.0.1:5000/\r\n\r\n";
    assert_eq!(parse_announcement(router, from), None);
    let bad_loc = ANNOUNCE.replace("Location: 10.0.0.41", "Location: http://evil/");
    assert_eq!(parse_announcement(&bad_loc, "10.0.0.77".parse().unwrap()).unwrap().ip, "10.0.0.77", "falls back to the sender");
}

#[test]
fn a_printer_that_changed_address_is_followed_and_keeps_its_certificate_pin() {
    let (_t, v) = crate::testutil::vault();
    save(&v, &Json::obj().with("name", "Big Boi").with("host", "10.0.0.38").with("serial", "0938abc123").with("accessCode", "x")).unwrap();
    let id = configs(&v).unwrap()[0].id.clone();
    pin_certificate(&v, &id, "ab12").unwrap();
    let v = Arc::new(Mutex::new(v));
    let vv = v.clone();
    let locker: Locker = Arc::new(move |f: &mut dyn FnMut(&Vault)| f(&vv.lock().unwrap()));
    // listen on a free port and announce to it, like the printer would
    let port = { let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap(); s.local_addr().unwrap().port() };
    let stop = Arc::new(AtomicBool::new(false));
    assert_eq!(start_discovery(&[port], locker, stop.clone()), 1);
    let tx = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let t0 = Instant::now();
    loop {
        tx.send_to(ANNOUNCE.as_bytes(), ("127.0.0.1", port)).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let p = configs(&v.lock().unwrap()).unwrap().remove(0);
        if p.host == "10.0.0.41" {
            assert_eq!(p.cert_sha256.as_deref(), Some("ab12"), "the pin survives the move");
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(10), "address never followed");
    }
    let f = found_json(&v.lock().unwrap()).unwrap();
    assert!(f.as_arr().unwrap().iter().any(|x| x.str_of("serial").as_deref() == Some("0938ABC123") && x.get("added").and_then(|a| a.as_bool()) == Some(true)));
    stop.store(true, Ordering::SeqCst);
}

#[test]
fn mqtt_codec_round_trips() {
    let big = vec![b'x'; 300];
    let pkt = publish_packet("device/S/report", &big);
    let (p, used) = parse_packet(&pkt).unwrap().unwrap();
    assert_eq!(used, pkt.len());
    assert_eq!(p, Packet::Publish { topic: "device/S/report".into(), payload: big });
    assert_eq!(parse_packet(&pkt[..pkt.len() - 1]).unwrap(), None);
    assert_eq!(parse_packet(&[0x20, 2, 0, 5]).unwrap().unwrap().0, Packet::ConnAck(5));
}

#[test]
fn tracker_reports_each_job_once() {
    let mut t = Tracker::default();
    let r = |s: &str, e: i64| Json::parse(&rep(s, "Desk Cat_plate_1", 50, 1_790_000_000, e)).unwrap().get("print").unwrap().clone();
    assert_eq!(t.update(&r("RUNNING", 0), 1), vec![]);
    let f = t.update(&r("FINISH", 0), 2).pop().unwrap();
    assert_eq!((f.result.as_str(), f.late, f.started_at), ("success", false, Some(1_790_000_000_000)));
    assert_eq!(t.update(&r("FINISH", 0), 3), vec![], "repeated reports of the same finish are not new jobs");
    let mut t2 = Tracker::default();
    let f = t2.update(&r("FAILED", 0x0300_4000), 5).pop().unwrap();
    assert_eq!((f.result.as_str(), f.error.as_deref(), f.late), ("failure", Some("0300-4000"), true));
    let mut t3 = Tracker::default();
    t3.update(&r("RUNNING", 0), 1);
    assert_eq!(t3.update(&r("IDLE", 0), 2).pop().unwrap().result, "stopped");
    assert_eq!(norm("Desk Cat_plate_12"), "desk cat");
    assert_eq!(utc_date(0), "1970-01-01");
    assert_eq!(utc_date(1_793_577_600_000), "2026-11-02");
    assert_eq!(utc_date(1_709_164_800_000), "2024-02-29");
}

#[test]
fn a_job_that_ended_unseen_is_never_credited_with_another_ones_result() {
    let r = |s: &str, n: &str, start: i64| Json::parse(&rep(s, n, 50, start, 0)).unwrap().get("print").unwrap().clone();
    let short = |f: &[Finished]| f.iter().map(|x| format!("{} {}", x.name, x.result)).collect::<Vec<_>>();
    // lost the connection during A; B finished meanwhile
    let mut t = Tracker::default();
    t.update(&r("RUNNING", "A", 1_790_000_000), 1);
    t.gap = true;
    assert_eq!(short(&t.update(&r("FINISH", "B", 1_790_009_000), 2)), ["A unknown", "B success"]);
    assert_eq!(t.update(&r("FINISH", "B", 1_790_009_000), 3), vec![]);
    // B still running
    let mut t = Tracker::default();
    t.update(&r("RUNNING", "A", 1_790_000_000), 1);
    t.gap = true;
    assert_eq!(short(&t.update(&r("RUNNING", "B", 1_790_009_000), 2)), ["A unknown"]);
    assert_eq!(short(&t.update(&r("FINISH", "B", 1_790_009_000), 3)), ["B success"]);
    // printer idle again: finished or stopped, nobody saw
    let mut t = Tracker::default();
    t.update(&r("RUNNING", "A", 1_790_000_000), 1);
    t.gap = true;
    assert_eq!(t.update(&Json::parse(r#"{"gcode_state":"FINISH"}"#).unwrap(), 2), vec![], "waits for the whole status");
    assert_eq!(short(&t.update(&r("IDLE", "", 0), 2)), ["A unknown"]);
    // the same job finished during the gap, also across a restart of the app
    let mut t = Tracker::default();
    t.update(&r("RUNNING", "A", 1_790_000_000), 1);
    let mut t = Tracker::restore(&Json::parse(&t.state().to_string()).unwrap());
    let f = t.update(&r("FINISH", "A", 1_790_000_000), 2);
    assert_eq!(short(&f), ["A success"]);
    assert!(f[0].gap && !f[0].late);
}

#[test]
fn copies_on_a_printer_that_gives_no_start_time_all_count() {
    let r = |s: &str| Json::parse(&rep(s, "Coin", 50, 0, 0)).unwrap().get("print").unwrap().clone();
    let mut t = Tracker::default();
    let mut keys = std::collections::HashSet::new();
    for i in 0..3 {
        t.update(&r("RUNNING"), i * 100);
        t.update(&r("RUNNING"), i * 100 + 50);
        let f = t.update(&r("FINISH"), i * 100 + 90);
        assert_eq!(f.len(), 1);
        keys.insert(f[0].key.clone());
    }
    assert_eq!(keys.len(), 3);
}

#[test]
fn a_print_can_be_moved_answered_and_found_later() {
    let (t, v) = crate::testutil::vault();
    let project = |name: &str, files: &[&str]| {
        let d = t.0.join(name);
        std::fs::create_dir_all(&d).unwrap();
        for f in files {
            std::fs::write(d.join(f), b"solid x").unwrap();
        }
        let pid = crate::api::dispatch(&v, "projects.create", &Json::obj().with("name", name).with("category", "3d-printing").with("linkPath", d.to_string_lossy().to_string())).unwrap().str_of("id").unwrap();
        crate::files::scan_shared(&|f: &mut dyn FnMut(&Vault)| f(&v), &pid, false).unwrap();
        pid
    };
    let done = |pid: &str| crate::prints::summaries(&v).unwrap().get(pid).and_then(|x| x.get("done")).and_then(|x| x.as_i64()).unwrap_or(0);
    let log = |pid: &str| crate::projects::get(&v, pid).unwrap().get("module").and_then(|m| m.get("printLog")).and_then(|l| l.as_arr()).map(|l| l.len()).unwrap_or(0);
    let lamp = project("Lamp", &["shade.stl"]);
    save(&v, &Json::obj().with("name", "X2D").with("host", "127.0.0.1:1").with("serial", "S1").with("accessCode", "x")).unwrap();
    let printer = configs(&v).unwrap().remove(0);
    let f = |name: &str, result: &str| Finished { key: format!("{name}|1"), name: name.into(), file: String::new(), result: result.into(), error: None, started_at: Some(now_ms() - 600_000), ended_at: now_ms(), late: false, gap: false, filaments: vec![] };

    record(&v, &printer, &f("shade", "success")).unwrap();
    assert_eq!((done(&lamp), log(&lamp)), (1, 1));
    // it was for another lamp: moved, and no longer counted here
    let other = project("Other Lamp", &["foot.stl"]);
    assign(&v, "shade|1", Some(&other), false).unwrap();
    assert_eq!((done(&lamp), log(&lamp), log(&other)), (0, 0, 1));

    // ended unseen: only logged and counted once answered
    record(&v, &printer, &f("foot", "unknown")).unwrap();
    assert_eq!((done(&other), log(&other)), (0, 1));
    outcome(&v, "foot|1", true).unwrap();
    assert_eq!((done(&other), log(&other)), (1, 2));
    assert!(outcome(&v, "foot|1", true).is_err());

    // printed before its project was in Mothball: suggested nothing, then found
    record(&v, &printer, &f("rocket", "success")).unwrap();
    let find = |key: &str| history_json(&v, 50).unwrap().as_arr().unwrap().iter().find(|h| h.str_of("key").as_deref() == Some(key)).unwrap().clone();
    assert_eq!(find("rocket|1").str_of("suggestId"), None);
    let rocket = project("Space", &["rocket.stl"]);
    assert_eq!(find("rocket|1").str_of("projectId").as_deref(), Some(rocket.as_str()));
    assert_eq!((done(&rocket), log(&rocket)), (1, 1));

    // no sure match: a suggestion, nothing logged
    record(&v, &printer, &f("rocket v2 final", "success")).unwrap();
    assert_eq!(find("rocket v2 final|1").str_of("suggestName").as_deref(), Some("Space"));
    assert_eq!(log(&rocket), 1);
}

#[test]
fn records_a_finished_print_into_the_matching_project() {
    let serial = "TESTSERIAL01";
    let began = now_ms() / 1000 - 3600;
    let s1 = vec![rep("RUNNING", "Desk Cat", 40, began, 0), rep("FINISH", "Desk Cat", 100, began, 0)];
    // after a reconnect the printer still shows the same finished job
    let s2 = vec![rep("FINISH", "Desk Cat", 100, began, 0)];
    let (port, fake) = fake_printer("12345678", serial, vec![s1, s2]);
    let (_t, v, pid, locker) = setup(port, "12345678", serial);
    let stop = start(plain_tcp_connector(), locker.clone());
    wait_for(|| history_json(&v.lock().unwrap(), 10).unwrap().as_arr().map(|a| !a.is_empty()).unwrap_or(false));
    // live status was online and parsed
    wait_for(|| list(&v.lock().unwrap()).unwrap().as_arr().unwrap()[0].str_of("state").as_deref() != Some("connecting"));
    let seen = fake.join().unwrap();
    assert_eq!(seen[..2], [format!("sub device/{serial}/report"), "pushall".to_string()]);
    std::thread::sleep(Duration::from_millis(500));
    let vg = v.lock().unwrap();
    let h = history_json(&vg, 10).unwrap();
    let a = h.as_arr().unwrap();
    assert_eq!(a.len(), 1, "one job, recorded once across the reconnect: {}", h.to_string());
    assert_eq!(a[0].str_of("projectId").as_deref(), Some(pid.as_str()));
    assert_eq!(a[0].str_of("result").as_deref(), Some("success"));
    let p = crate::api::dispatch(&vg, "projects.get", &Json::obj().with("id", pid.as_str())).unwrap();
    let log = p.get("module").unwrap().get("printLog").unwrap().as_arr().unwrap().clone();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].str_of("result").as_deref(), Some("success"));
    assert!(log[0].str_of("notes").unwrap().contains("Desk Cat on X2D"));
    assert!(log[0].str_of("time").unwrap().starts_with("1h"), "{}", log[0].to_string());
    let tl = vg.db.one("SELECT summary FROM timeline WHERE project_id=? AND kind='print'", p![pid.as_str()]).unwrap().unwrap();
    assert_eq!(tl.s("summary"), "Printed Desk Cat");
    drop(vg);
    stop.store(true, Ordering::SeqCst);
}

#[test]
fn wrong_access_code_is_explained_and_unmatched_prints_can_be_assigned() {
    let serial = "TESTSERIAL02";
    let (port, fake) = fake_printer("right-code", serial, vec![vec![]]);
    let (_t, v, pid, locker) = setup(port, "wrong-code", serial);
    let stop = start(plain_tcp_connector(), locker);
    wait_for(|| list(&v.lock().unwrap()).unwrap().as_arr().unwrap().iter().any(|p| p.str_of("message").unwrap_or_default().contains("access code")));
    assert_eq!(fake.join().unwrap(), vec!["refused".to_string()]);
    stop.store(true, Ordering::SeqCst);

    // a job whose name matches no file stays unassigned until assigned
    let vg = v.lock().unwrap();
    let printer = configs(&vg).unwrap().remove(0);
    let f = Finished { key: "Benchy|1".into(), name: "Benchy".into(), file: String::new(), result: "failure".into(), error: Some("0300-4000".into()), started_at: Some(now_ms() - 600_000), ended_at: now_ms(), late: false, gap: false, filaments: vec![] };
    assert!(record(&vg, &printer, &f).unwrap());
    assert!(!record(&vg, &printer, &f).unwrap(), "same job again is ignored");
    assert_eq!(history_json(&vg, 10).unwrap().as_arr().unwrap()[0].get("projectId"), None);
    assign(&vg, "Benchy|1", Some(&pid), true).unwrap();
    assert_eq!(match_project(&vg, "benchy_plate_3", "").unwrap().as_deref(), Some(pid.as_str()), "remembered for next time");
    let p = crate::api::dispatch(&vg, "projects.get", &Json::obj().with("id", pid.as_str())).unwrap();
    let log = p.get("module").unwrap().get("printLog").unwrap().as_arr().unwrap().clone();
    assert!(log[0].str_of("notes").unwrap().contains("error 0300-4000"));
    assign(&vg, "Benchy|1", Some(&pid), false).unwrap();
    assert_eq!(crate::api::dispatch(&vg, "projects.get", &Json::obj().with("id", pid.as_str())).unwrap().get("module").unwrap().get("printLog").unwrap().as_arr().unwrap().len(), 1, "assigning twice logs once");
    // stale finish screens (job started long ago) are not logged
    let old = Finished { key: "Old|1".into(), started_at: Some(now_ms() - 30 * 86_400_000), late: true, ..f.clone() };
    assert!(!record(&vg, &printer, &old).unwrap());
}
