//! Which job is running, and noticing that it ended.

use super::*;

#[derive(Clone, Debug, PartialEq)]
pub struct Finished {
    pub key: String,
    pub name: String,
    pub file: String,
    /// success | failure | stopped | unknown (it ended while not connected, nobody saw how)
    pub result: String,
    pub error: Option<String>,
    pub started_at: Option<i64>,
    pub ended_at: i64,
    /// True when the job was never seen running (the app was closed).
    pub late: bool,
    /// Ended while not connected, so when it ended isn't known.
    pub gap: bool,
    /// Spools used: type, brand, colour, and grams where the spool's level is known.
    pub filaments: Vec<Json>,
}

pub(super) struct Job {
    key: String,
    name: String,
    file: String,
    /// as the printer says; not every printer does
    start: Option<i64>,
    seen_at: i64,
}

#[derive(Default)]
pub struct Tracker {
    running: Option<Job>,
    /// reports were missed since the last one (reconnected, or just opened)
    pub gap: bool,
    last_final: Option<String>,
    /// spool levels when the job started, and every spool seen feeding during it
    start_spools: Vec<Json>,
    used: std::collections::BTreeMap<String, Json>,
    /// first seen already well under way (app opened mid-print): the starting
    /// spool levels are unknown, so measured grams would undercount
    joined_late: bool,
}

impl Tracker {
    fn note_spools(&mut self, r: &Json) {
        for sp in spools(r) {
            if sp.get("active").and_then(|a| a.as_bool()) == Some(true) {
                self.used.insert(sp.str_of("key").unwrap_or_default(), sp);
            }
        }
    }

    /// What this job used: spools seen feeding, plus spools whose level dropped.
    fn usage(&mut self, r: &Json) -> Vec<Json> {
        let now = spools(r);
        let mut out = Vec::new();
        let mut keys: Vec<String> = self.used.keys().cloned().collect();
        for sp in &self.start_spools {
            let k = sp.str_of("key").unwrap_or_default();
            let before = sp.get("remain").and_then(|x| x.as_i64());
            let after = now.iter().find(|n| n.str_of("key").as_deref() == Some(k.as_str())).and_then(|n| n.get("remain")).and_then(|x| x.as_i64());
            if matches!((before, after), (Some(b), Some(a)) if a < b) && !keys.contains(&k) {
                keys.push(k);
            }
        }
        for k in keys {
            let start = self.start_spools.iter().find(|x| x.str_of("key").as_deref() == Some(k.as_str()));
            let end = now.iter().find(|x| x.str_of("key").as_deref() == Some(k.as_str()));
            let Some(info) = end.or(start).or_else(|| self.used.get(&k)) else { continue };
            let grams = if self.joined_late { None } else { match (start.and_then(|s| s.get("remain")).and_then(|x| x.as_i64()), end.and_then(|e| e.get("remain")).and_then(|x| x.as_i64()), info.get("weight").and_then(|w| w.as_i64())) {
                (Some(b), Some(a), Some(w)) if b > a => Some(((b - a) as f64 * w as f64 / 100.0).round() as i64),
                _ => None,
            } };
            out.push(Json::obj().with("type", info.str_of("type")).with("brand", info.str_of("brand")).with("color", info.str_of("color")).with("slot", info.str_of("slot")).with("grams", grams));
        }
        self.used.clear();
        self.start_spools.clear();
        out
    }
}

fn start_ms(r: &Json) -> Option<i64> {
    let s = num(r, "gcode_start_time")? as i64;
    (s > 0).then(|| if s < 10_000_000_000 { s * 1000 } else { s })
}

impl Tracker {
    /// Feed the merged report; returns the jobs that ended since the last one.
    pub fn update(&mut self, r: &Json, now: i64) -> Vec<Finished> {
        let mut out = Vec::new();
        let stage = r.str_of("gcode_state").unwrap_or_default().to_uppercase();
        let name = job_name(r);
        let file = r.str_of("gcode_file").unwrap_or_default();
        let start = start_ms(r);
        // Reports in between were missed. The job that was running may have ended
        // and others may have come and gone, so check it's still the same one.
        let after_gap = self.gap;
        if after_gap {
            if stage.is_empty() || (name.is_empty() && r.get("subtask_name").is_none()) {
                return out; // only part of the status so far
            }
            self.gap = false;
            if let Some(run) = &self.running {
                let same = run.name == name && !matches!((run.start, start), (Some(a), Some(b)) if a != b);
                // idle again: it may just as well have finished as been stopped
                if !same || stage == "IDLE" {
                    let run = self.running.take().unwrap();
                    self.last_final = Some(run.key.clone());
                    self.used.clear();
                    self.start_spools.clear();
                    if now - run.seen_at < LATE_WINDOW_MS {
                        out.push(Finished { key: run.key, name: run.name, file: run.file, result: "unknown".into(), error: None, started_at: run.start, ended_at: now, late: false, gap: true, filaments: vec![] });
                    }
                }
            }
        }
        match stage.as_str() {
            "PREPARE" | "RUNNING" | "PAUSE" | "SLICING" if !name.is_empty() => {
                // without a start time from the printer, a job of the same name is the same one until it ends
                let same = self.running.as_ref().is_some_and(|x| x.name == name && (x.start == start || start.is_none()));
                if !same {
                    let named = self.running.as_ref().is_some_and(|x| x.name == name && x.start.is_none());
                    let key = format!("{name}|{}", start.map(|s| s.to_string()).unwrap_or_else(|| format!("seen{now}")));
                    if !named {
                        self.start_spools = spools(r);
                        self.used.clear();
                        self.joined_late = num(r, "mc_percent").unwrap_or(0.0) > 2.0;
                    }
                    self.running = Some(Job { key, name, file, start, seen_at: now });
                }
                self.note_spools(r);
            }
            "FINISH" | "FAILED" => {
                let (key, name, file, start, late) = match self.running.take() {
                    Some(j) => (j.key, j.name, j.file, j.start, false),
                    None if !name.is_empty() => (format!("{name}|{}", start.map(|s| s.to_string()).unwrap_or_else(|| "unseen".into())), name, file, start, true),
                    None => return out,
                };
                if self.last_final.as_deref() == Some(&key) {
                    return out;
                }
                self.last_final = Some(key.clone());
                let ok = stage == "FINISH" && error_code(r).is_none();
                let filaments = if late { Vec::new() } else { self.usage(r) };
                out.push(Finished {
                    key,
                    name,
                    file,
                    result: if ok { "success" } else { "failure" }.into(),
                    error: error_code(r),
                    started_at: start,
                    ended_at: now,
                    late,
                    gap: after_gap,
                    filaments,
                });
            }
            "IDLE" => {
                // went idle without finishing: stopped from the printer
                if let Some(j) = self.running.take() {
                    self.last_final = Some(j.key.clone());
                    let filaments = self.usage(r);
                    out.push(Finished { key: j.key, name: j.name, file: j.file, result: "stopped".into(), error: error_code(r), started_at: j.start, ended_at: now, late: false, gap: false, filaments });
                }
            }
            _ => {}
        }
        out
    }

    /// The running job, kept so a print that ends while Mothball is closed is
    /// still known when it's opened again.
    pub(super) fn state(&self) -> Json {
        let Some(j) = &self.running else { return Json::Null };
        Json::obj()
            .with("key", j.key.as_str()).with("name", j.name.as_str()).with("file", j.file.as_str()).with("start", j.start).with("seenAt", j.seen_at)
            .with("joinedLate", self.joined_late)
            .with("startSpools", Json::Arr(self.start_spools.clone()))
            .with("used", Json::Arr(self.used.values().cloned().collect()))
    }

    pub(super) fn restore(j: &Json) -> Tracker {
        let list = |k: &str| j.get(k).and_then(|x| x.as_arr()).cloned().unwrap_or_default();
        let n = |k: &str| j.get(k).and_then(|x| x.as_i64());
        let running = j.str_of("key").map(|key| Job { key, name: j.str_of("name").unwrap_or_default(), file: j.str_of("file").unwrap_or_default(), start: n("start"), seen_at: n("seenAt").unwrap_or(0) });
        Tracker {
            running,
            start_spools: list("startSpools"),
            used: list("used").into_iter().map(|s| (s.str_of("key").unwrap_or_default(), s)).collect(),
            joined_late: j.get("joinedLate").and_then(|x| x.as_bool()).unwrap_or(true),
            gap: true,
            ..Default::default()
        }
    }
}
