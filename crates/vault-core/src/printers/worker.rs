//! The connection to each printer.

use super::*;

struct Worker {
    config: Printer,
    stop: Arc<AtomicBool>,
}

/// Starts the background printer connections. Call once per process. The
/// returned flag stops everything when set (used by tests).
pub fn start(connector: Connector, locker: Locker) -> Arc<AtomicBool> {
    let shutdown = Arc::new(AtomicBool::new(false));
    start_discovery(&DISCOVERY_PORTS, locker.clone(), shutdown.clone());
    let down = shutdown.clone();
    std::thread::spawn(move || {
        let mut workers: HashMap<String, Worker> = HashMap::new();
        loop {
            if down.load(Ordering::SeqCst) {
                workers.values().for_each(|w| w.stop.store(true, Ordering::SeqCst));
                return;
            }
            let mut list: Option<Vec<Printer>> = None;
            locker(&mut |v: &Vault| list = configs(v).ok());
            let list = list.unwrap_or_default();
            // stop workers whose printer was removed or edited
            workers.retain(|id, w| {
                let same = list.iter().any(|p| &p.id == id && p.host == w.config.host && p.serial == w.config.serial && p.access_code == w.config.access_code && (p.cert_sha256.is_none() || p.cert_sha256 == w.config.cert_sha256 || w.config.cert_sha256.is_none()));
                if !same {
                    w.stop.store(true, Ordering::SeqCst);
                }
                same
            });
            for p in list {
                if !workers.contains_key(&p.id) {
                    let stop = Arc::new(AtomicBool::new(false));
                    let (c, l, s, cfg) = (connector.clone(), locker.clone(), stop.clone(), p.clone());
                    std::thread::spawn(move || run_worker(cfg, c, l, s));
                    workers.insert(p.id.clone(), Worker { config: p, stop });
                }
            }
            sleep_unless_stopped(&down, Duration::from_secs(2));
        }
    });
    shutdown
}

fn sleep_unless_stopped(stop: &AtomicBool, d: Duration) {
    let until = Instant::now() + d;
    while Instant::now() < until && !stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn run_worker(mut cfg: Printer, connector: Connector, locker: Locker, stop: Arc<AtomicBool>) {
    let job_id = format!("printer-job:{}", cfg.id);
    let mut tracker = Tracker::default();
    locker(&mut |v: &Vault| tracker = Tracker::restore(&meta_get(v, &job_id).unwrap_or(Json::Null)));
    let mut backoff = Duration::from_secs(5);
    while !stop.load(Ordering::SeqCst) {
        set_live(&cfg.id, |l| {
            if l.state != "error" {
                l.state = "connecting".into();
            }
        });
        let (host, port) = split_host(&cfg.host);
        let ep = Endpoint { host, port, serial: cfg.serial.clone(), pinned_sha256: cfg.cert_sha256.clone() };
        let outcome = connector(&ep).and_then(|c| {
            if let (None, Some(sha)) = (&cfg.cert_sha256, &c.cert_sha256) {
                cfg.cert_sha256 = Some(sha.clone());
                let (id, sha) = (cfg.id.clone(), sha.clone());
                locker(&mut |v: &Vault| {
                    let _ = pin_certificate(v, &id, &sha);
                });
            }
            session(&cfg, c.stream, &locker, &stop, &mut tracker)
        });
        if stop.load(Ordering::SeqCst) {
            break;
        }
        match outcome {
            Ok(()) => {
                backoff = Duration::from_secs(5);
                set_live(&cfg.id, |l| {
                    l.state = "offline".into();
                    l.message = Some("Connection to the printer dropped; reconnecting.".into());
                });
            }
            Err(e) => {
                set_live(&cfg.id, |l| {
                    l.state = "error".into();
                    l.message = Some(e);
                });
                backoff = (backoff * 2).min(Duration::from_secs(60));
            }
        }
        sleep_unless_stopped(&stop, backoff);
    }
}

fn io_err(e: std::io::Error) -> String {
    format!("Connection error: {e}")
}

/// One connected session. Ok(()) = the connection dropped after working.
pub(super) fn session(cfg: &Printer, mut s: Box<dyn Stream>, locker: &Locker, stop: &AtomicBool, tracker: &mut Tracker) -> Result<(), String> {
    let client = format!("mothball-{}", &new_id()[..8]);
    s.write_all(&connect_packet(&client, "bblp", &cfg.access_code, 60)).map_err(io_err)?;
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    let mut connected = false;
    let started = Instant::now();
    let mut last_rx = Instant::now();
    let mut last_ping = Instant::now();
    let report_topic = format!("device/{}/report", cfg.serial);
    let mut kept = tracker.state().to_string();
    tracker.gap = true;
    loop {
        if stop.load(Ordering::SeqCst) {
            let _ = s.write_all(&[0xE0, 0]);
            return Ok(());
        }
        match s.read(&mut chunk) {
            Ok(0) => {
                return if connected { Ok(()) } else { Err("The printer closed the connection. Check the IP address and that LAN mode is on.".into()) };
            }
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                last_rx = Instant::now();
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => {}
            Err(e) => return if connected { Ok(()) } else { Err(io_err(e)) },
        }
        while let Some((pk, used)) = parse_packet(&buf)? {
            buf.drain(..used);
            match pk {
                Packet::ConnAck(0) => {
                    connected = true;
                    s.write_all(&subscribe_packet(1, &report_topic)).map_err(io_err)?;
                    let push = br#"{"pushing":{"sequence_id":"0","command":"pushall","version":1,"push_target":1}}"#;
                    s.write_all(&publish_packet(&format!("device/{}/request", cfg.serial), push)).map_err(io_err)?;
                    set_live(&cfg.id, |l| {
                        l.state = "online".into();
                        l.message = None;
                        l.updated_at = now_ms();
                        // a full status comes next; don't mix it with an old one
                        l.report = Json::obj();
                    });
                }
                Packet::ConnAck(4) | Packet::ConnAck(5) => {
                    return Err("The printer refused the access code. Check the LAN access code on the printer's screen (it changes when LAN mode is switched on or off).".into());
                }
                Packet::ConnAck(rc) => return Err(format!("The printer refused the connection (code {rc}).")),
                Packet::Publish { topic, payload } if topic == report_topic => {
                    let Ok(j) = Json::parse(&String::from_utf8_lossy(&payload)) else { continue };
                    let Some(print) = j.get("print") else { continue };
                    let mut merged = Json::obj();
                    set_live(&cfg.id, |l| {
                        if !matches!(l.report, Json::Obj(_)) {
                            l.report = Json::obj();
                        }
                        merge(&mut l.report, print);
                        l.state = "online".into();
                        l.message = None;
                        l.updated_at = now_ms();
                        merged = l.report.clone();
                    });
                    let done = tracker.update(&merged, now_ms());
                    let state = tracker.state();
                    let text = state.to_string();
                    if !done.is_empty() || text != kept {
                        locker(&mut |v: &Vault| {
                            for f in &done {
                                if let Err(e) = record(v, cfg, f) {
                                    eprintln!("[printers] could not record print: {e}");
                                }
                            }
                            let _ = meta_set(v, &format!("printer-job:{}", cfg.id), &state);
                        });
                        kept = text;
                    }
                }
                _ => {}
            }
        }
        if !connected && started.elapsed() > Duration::from_secs(15) {
            return Err("The printer did not answer. Check the IP address and that the printer is on.".into());
        }
        if connected && last_ping.elapsed() > Duration::from_secs(30) {
            s.write_all(&[0xC0, 0]).map_err(io_err)?;
            last_ping = Instant::now();
        }
        if last_rx.elapsed() > Duration::from_secs(120) {
            return Ok(()); // silent for too long; reconnect
        }
    }
}
