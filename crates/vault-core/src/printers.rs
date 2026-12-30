//! Bambu Lab printer status over the local network (read-only).
//!
//! The printer runs an MQTT broker on port 8883 (TLS). With the username
//! `bblp` and the LAN access code shown on the printer, a client may subscribe
//! to `device/<serial>/report`, where the printer publishes its state as JSON.
//! Since Bambu's 2025 "authorization" firmware, unsigned clients can still read
//! this; only commands that control the printer need Bambu's own software or
//! Developer Mode. Mothball never sends control commands. The one message it
//! publishes is `pushall` (asks for a full report); a printer that ignores it
//! still sends incremental reports, which are merged here.
//!
//! The core speaks MQTT over any byte stream. The TLS layer is injected by the
//! host (the desktop shell uses rustls with the printer's certificate pinned on
//! first use); the dev server and tests use plain TCP against a fake printer.
//!
//! When a job ends (finished, failed or stopped) it is recorded once in the
//! printer history and, if it can be matched to a project, appended to that
//! project's print log and timeline.

use crate::db::DbResult;
use crate::json::Json;
use crate::util::{new_id, now_ms};
use crate::{p, timeline, watch, Vault};
use std::collections::{BTreeMap, HashMap};
use std::io::{ErrorKind, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod mqtt;
mod jobs;
mod history;
mod discovery;
mod worker;
#[cfg(test)]
mod tests;

pub use mqtt::*;
pub use jobs::*;
pub use history::*;
pub use discovery::*;
pub use worker::*;

pub const PORT: u16 = 8883;
const HISTORY_MAX: usize = 300;
/// A finished job first seen after the fact (app was closed while it ran) is
/// still logged if it started within this window.
const LATE_WINDOW_MS: i64 = 7 * 24 * 3600 * 1000;

// ---------------------------------------------------------------- host hooks

pub trait Stream: Read + Write + Send {}
impl<T: Read + Write + Send> Stream for T {}

/// What a connector needs to open a connection.
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub serial: String,
    /// SHA-256 (hex) of the certificate seen on the first successful
    /// connection; a different certificate must be refused.
    pub pinned_sha256: Option<String>,
}

pub struct Connected {
    /// Must have a read timeout of about a second, so the worker can notice
    /// shutdown and send keep-alives; timeouts are not treated as errors.
    pub stream: Box<dyn Stream>,
    /// Certificate fingerprint presented by the printer (None for plain TCP).
    pub cert_sha256: Option<String>,
}

pub type Connector = Arc<dyn Fn(&Endpoint) -> Result<Connected, String> + Send + Sync>;
/// Runs a closure with the vault locked; does nothing when no vault is open.
pub type Locker = Arc<dyn Fn(&mut dyn FnMut(&Vault)) + Send + Sync>;

/// Plain TCP, for the dev server and tests only (real printers require TLS).
pub fn plain_tcp_connector() -> Connector {
    Arc::new(|e: &Endpoint| {
        let s = std::net::TcpStream::connect((e.host.as_str(), e.port)).map_err(|err| format!("Cannot reach the printer at {}: {err}", e.host))?;
        s.set_read_timeout(Some(Duration::from_millis(500))).ok();
        Ok(Connected { stream: Box::new(s), cert_sha256: None })
    })
}

// ---------------------------------------------------------------- settings

#[derive(Clone, Debug, PartialEq)]
pub struct Printer {
    pub id: String,
    pub name: String,
    pub host: String,
    pub serial: String,
    pub access_code: String,
    pub cert_sha256: Option<String>,
}

fn meta_get(v: &Vault, key: &str) -> DbResult<Json> {
    let s = v.db.one("SELECT value FROM meta WHERE key=?", p![key])?.map(|r| r.s("value")).unwrap_or_default();
    Ok(Json::parse(&s).unwrap_or(Json::Null))
}
fn meta_set(v: &Vault, key: &str, j: &Json) -> DbResult<()> {
    v.db.exec("INSERT OR REPLACE INTO meta(key,value) VALUES (?,?)", p![key, j.to_string()])?;
    Ok(())
}

pub fn configs(v: &Vault) -> DbResult<Vec<Printer>> {
    let j = meta_get(v, "printers")?;
    Ok(j.as_arr()
        .map(|a| {
            a.iter()
                .map(|x| Printer {
                    id: x.str_of("id").unwrap_or_default(),
                    name: x.str_of("name").unwrap_or_default(),
                    host: x.str_of("host").unwrap_or_default(),
                    serial: x.str_of("serial").unwrap_or_default(),
                    access_code: x.str_of("accessCode").unwrap_or_default(),
                    cert_sha256: x.str_of("certSha256"),
                })
                .filter(|p| !p.id.is_empty())
                .collect()
        })
        .unwrap_or_default())
}

fn save_configs(v: &Vault, list: &[Printer]) -> DbResult<()> {
    let a = Json::Arr(
        list.iter()
            .map(|p| {
                Json::obj()
                    .with("id", p.id.as_str())
                    .with("name", p.name.as_str())
                    .with("host", p.host.as_str())
                    .with("serial", p.serial.as_str())
                    .with("accessCode", p.access_code.as_str())
                    .with("certSha256", p.cert_sha256.clone())
            })
            .collect(),
    );
    meta_set(v, "printers", &a)
}

/// "192.168.1.5" → port 8883; "127.0.0.1:1883" keeps its port (dev/tests).
fn split_host(host: &str) -> (String, u16) {
    let h = host.trim();
    if let Some((a, b)) = h.rsplit_once(':') {
        if !a.contains(':') {
            if let Ok(port) = b.parse() {
                return (a.to_string(), port);
            }
        }
    }
    (h.to_string(), PORT)
}

pub fn save(v: &Vault, a: &Json) -> DbResult<Json> {
    let mut list = configs(v)?;
    let name = a.str_of("name").unwrap_or_default().trim().to_string();
    let host = a.str_of("host").unwrap_or_default().trim().to_string();
    let serial = a.str_of("serial").unwrap_or_default().trim().to_uppercase();
    let code = a.str_of("accessCode").map(|c| c.trim().to_string()).filter(|c| !c.is_empty());
    if host.is_empty() {
        return Err("Enter the printer's IP address (shown in its network settings).".into());
    }
    if serial.is_empty() {
        return Err("Enter the printer's serial number.".into());
    }
    let id = match a.str_of("id").filter(|s| !s.is_empty()) {
        Some(id) => {
            let p = list.iter_mut().find(|p| p.id == id).ok_or("Printer not found")?;
            // a different device at that address must not inherit the old pin
            if p.host != host || p.serial != serial {
                p.cert_sha256 = None;
            }
            p.name = if name.is_empty() { serial.clone() } else { name };
            p.host = host;
            p.serial = serial;
            if let Some(c) = code {
                p.access_code = c;
            }
            id
        }
        None => {
            let c = code.ok_or("Enter the LAN access code shown on the printer.")?;
            if list.iter().any(|p| p.serial == serial) {
                return Err("That printer is already added.".into());
            }
            let id = new_id();
            list.push(Printer { id: id.clone(), name: if name.is_empty() { serial.clone() } else { name }, host, serial, access_code: c, cert_sha256: None });
            id
        }
    };
    save_configs(v, &list)?;
    Ok(Json::obj().with("id", id))
}

pub fn remove(v: &Vault, id: &str) -> DbResult<Json> {
    let mut list = configs(v)?;
    list.retain(|p| p.id != id);
    save_configs(v, &list)?;
    live().lock().unwrap_or_else(|e| e.into_inner()).remove(id);
    v.db.exec("DELETE FROM meta WHERE key=?", p![format!("printer-job:{id}")])?;
    Ok(Json::obj().with("ok", true))
}

/// Forget the pinned certificate (after a firmware update replaced it).
pub fn reset_certificate(v: &Vault, id: &str) -> DbResult<Json> {
    let mut list = configs(v)?;
    list.iter_mut().find(|p| p.id == id).ok_or("Printer not found")?.cert_sha256 = None;
    save_configs(v, &list)?;
    Ok(Json::obj().with("ok", true))
}

fn pin_certificate(v: &Vault, id: &str, sha: &str) -> DbResult<()> {
    let mut list = configs(v)?;
    if let Some(p) = list.iter_mut().find(|p| p.id == id) {
        if p.cert_sha256.is_none() {
            p.cert_sha256 = Some(sha.to_string());
            save_configs(v, &list)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- live state

#[derive(Clone, Debug)]
pub struct Live {
    /// connecting | online | offline | error
    pub state: String,
    pub message: Option<String>,
    /// The printer's report ("print" object), merged across incremental updates.
    pub report: Json,
    pub updated_at: i64,
}

fn live() -> &'static Mutex<HashMap<String, Live>> {
    static L: std::sync::OnceLock<Mutex<HashMap<String, Live>>> = std::sync::OnceLock::new();
    L.get_or_init(|| Mutex::new(HashMap::new()))
}

fn set_live(id: &str, f: impl FnOnce(&mut Live)) {
    let mut m = live().lock().unwrap_or_else(|e| e.into_inner());
    let e = m.entry(id.to_string()).or_insert_with(|| Live { state: "connecting".into(), message: None, report: Json::obj(), updated_at: 0 });
    f(e);
}

fn num(r: &Json, k: &str) -> Option<f64> {
    match r.get(k)? {
        Json::Num(n) => Some(*n),
        Json::Str(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// Job name as the printer reports it, tidied for display and matching.
fn job_name(r: &Json) -> String {
    let raw = r.str_of("subtask_name").filter(|s| !s.trim().is_empty()).or_else(|| {
        r.str_of("gcode_file").map(|g| g.rsplit(['/', '\\']).next().unwrap_or(&g).to_string())
    });
    let mut s = raw.unwrap_or_default().trim().to_string();
    for suffix in [".gcode.3mf", ".3mf", ".gcode"] {
        if s.to_lowercase().ends_with(suffix) {
            s.truncate(s.len() - suffix.len());
        }
    }
    s
}

/// Bambu shows print errors as two hex groups, e.g. 0300-4000.
fn error_code(r: &Json) -> Option<String> {
    let n = num(r, "print_error")? as i64;
    (n != 0).then(|| format!("{:04X}-{:04X}", (n >> 16) & 0xFFFF, n & 0xFFFF))
}

/// "FFFFFFFF" / "#ffffff" → "#FFFFFF" (alpha dropped); None if not a colour.
fn hex_color(s: &str) -> Option<String> {
    let h = s.trim().trim_start_matches('#');
    (h.len() >= 6 && h[..6].chars().all(|c| c.is_ascii_hexdigit())).then(|| format!("#{}", h[..6].to_uppercase()))
}

fn int_of(j: &Json, k: &str) -> Option<i64> {
    match j.get(k)? {
        Json::Num(n) => Some(*n as i64),
        Json::Str(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// Spools the printer reports: AMS slots (ams.ams[].tray[]) and external
/// spools (vt_tray, or vir_slot on dual-nozzle printers). Each has a stable
/// key ("a0.2", "ext0"), type, brand, colour, remaining % (Bambu RFID spools
/// only) and whether it's feeding now.
pub fn spools(r: &Json) -> Vec<Json> {
    let mut active: Vec<String> = Vec::new();
    let ams = r.get("ams");
    // single-nozzle printers: ams.tray_now = unit*4 + slot (254 external, 255 none)
    if let Some(n) = ams.and_then(|a| int_of(a, "tray_now")) {
        match n {
            0..=127 => active.push(format!("a{}.{}", n / 4, n % 4)),
            254 => active.push("ext0".into()),
            _ => {}
        }
    }
    // dual-nozzle printers (H2D, X2D): device.extruder.info[].snow = (ams id << 8) | slot
    if let Some(list) = r.get("device").and_then(|d| d.get("extruder")).and_then(|e| e.get("info")).and_then(|i| i.as_arr()) {
        for e in list {
            if let Some(snow) = int_of(e, "snow") {
                let (unit, slot) = (snow >> 8, snow & 0xFF);
                if unit == 255 && slot != 255 {
                    active.push(format!("ext{}", slot.min(1)));
                } else if unit < 255 && slot < 255 {
                    active.push(format!("a{unit}.{slot}"));
                }
            }
        }
    }
    let mut out = Vec::new();
    let mut push = |key: String, label: String, t: &Json| {
        let ty = t.str_of("tray_type").unwrap_or_default();
        if ty.trim().is_empty() {
            return; // empty slot
        }
        let remain = int_of(t, "remain").filter(|n| (0..=100).contains(n));
        out.push(
            Json::obj()
                .with("key", key.as_str())
                .with("slot", label)
                .with("type", ty.trim())
                .with("brand", t.str_of("tray_sub_brands").map(|b| b.trim().to_string()).filter(|b| !b.is_empty()))
                .with("color", t.str_of("tray_color").and_then(|c| hex_color(&c)))
                .with("remain", remain)
                .with("weight", int_of(t, "tray_weight").filter(|w| *w > 0))
                .with("active", active.contains(&key)),
        );
    };
    for unit in ams.and_then(|a| a.get("ams")).and_then(|a| a.as_arr()).cloned().unwrap_or_default() {
        let uid = int_of(&unit, "id").unwrap_or(0);
        // AMS HT units report ids from 128
        let name = if uid >= 128 { format!("AMS HT {}", uid - 127) } else { format!("AMS {}", uid + 1) };
        for t in unit.get("tray").and_then(|t| t.as_arr()).cloned().unwrap_or_default() {
            let sid = int_of(&t, "id").unwrap_or(0);
            push(format!("a{uid}.{sid}"), if uid >= 128 { name.clone() } else { format!("{name} · slot {}", sid + 1) }, &t);
        }
    }
    if let Some(slots) = r.get("vir_slot").and_then(|v| v.as_arr()) {
        for (i, t) in slots.iter().enumerate() {
            push(format!("ext{i}"), if slots.len() > 1 { format!("External spool {}", i + 1) } else { "External spool".into() }, t);
        }
    } else if let Some(t) = r.get("vt_tray") {
        push("ext0".into(), "External spool".into(), t);
    }
    out
}

fn status_json(p: &Printer, l: Option<&Live>) -> Json {
    let mut j = Json::obj()
        .with("id", p.id.as_str())
        .with("name", p.name.as_str())
        .with("host", p.host.as_str())
        .with("serial", p.serial.as_str())
        .with("hasCode", !p.access_code.is_empty())
        .with("certPinned", p.cert_sha256.is_some());
    let Some(l) = l else { return j.with("state", "connecting") };
    j.set("state", l.state.as_str());
    j.set("message", l.message.clone());
    j.set("updatedAt", l.updated_at);
    let r = &l.report;
    if l.state == "online" {
        let stage = r.str_of("gcode_state").unwrap_or_default();
        j.set("stage", stage.to_lowercase());
        j.set("job", Some(job_name(r)).filter(|s| !s.is_empty()));
        j.set("file", r.str_of("gcode_file"));
        j.set("progress", num(r, "mc_percent").map(|n| n as i64));
        j.set("remainingMin", num(r, "mc_remaining_time").map(|n| n as i64));
        j.set("layer", num(r, "layer_num").map(|n| n as i64));
        j.set("totalLayers", num(r, "total_layer_num").map(|n| n as i64));
        j.set("nozzle", num(r, "nozzle_temper").map(|n| n.round() as i64));
        j.set("bed", num(r, "bed_temper").map(|n| n.round() as i64));
        j.set("error", error_code(r));
        j.set("hms", r.get("hms").and_then(|h| h.as_arr()).map(|a| a.len()).unwrap_or(0));
        j.set("spools", Json::Arr(spools(r)));
    }
    j
}

/// The printer's last full report, for troubleshooting (no access code in it).
pub fn raw(v: &Vault, id: &str) -> DbResult<Json> {
    configs(v)?.iter().find(|p| p.id == id).ok_or("Printer not found")?;
    let m = live().lock().unwrap_or_else(|e| e.into_inner());
    Ok(m.get(id).map(|l| l.report.clone()).unwrap_or(Json::obj()))
}

type Playing = HashMap<(String, String), (Instant, Option<crate::prints::PlateRef>)>;
/// The plate a running job is. Asked every few seconds by the window, so the
/// answer is kept for half a minute.
fn playing(v: &Vault, job: &str, file: &str) -> Option<crate::prints::PlateRef> {
    static SEEN: std::sync::OnceLock<Mutex<Playing>> = std::sync::OnceLock::new();
    let k = (format!("{}|{job}", v.data_dir.display()), file.to_string());
    let mut m = SEEN.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    m.retain(|_, x| x.0.elapsed() < Duration::from_secs(30));
    if let Some(x) = m.get(&k) {
        return x.1.clone();
    }
    let pid = match_project(v, job, file).ok().flatten();
    let at = pid.and_then(|p| crate::prints::find_plate(v, Some(&p), job, file).ok().flatten());
    m.insert(k, (Instant::now(), at.clone()));
    at
}

pub fn list(v: &Vault) -> DbResult<Json> {
    let cfgs = configs(v)?;
    let mut out: Vec<Json> = {
        let m = live().lock().unwrap_or_else(|e| e.into_inner());
        cfgs.iter().map(|p| status_json(p, m.get(&p.id))).collect()
    };
    for j in out.iter_mut().filter(|j| matches!(j.str_of("stage").as_deref(), Some("prepare" | "running" | "pause" | "slicing"))) {
        if let Some(at) = playing(v, &j.str_of("job").unwrap_or_default(), &j.str_of("file").unwrap_or_default()) {
            j.set("plate", Json::obj().with("projectId", at.project_id).with("fileId", at.file_id).with("plate", at.plate));
        }
    }
    Ok(Json::Arr(out))
}

// ---------------------------------------------------------------- tests
