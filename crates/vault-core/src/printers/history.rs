//! Finished prints: finding their project, logging, moving, answering.

use super::*;

pub(super) fn history(v: &Vault) -> DbResult<Vec<Json>> {
    Ok(meta_get(v, "printer-history")?.as_arr().cloned().unwrap_or_default())
}

fn rules(v: &Vault) -> DbResult<BTreeMap<String, String>> {
    let j = meta_get(v, "printer-rules")?;
    let mut m = BTreeMap::new();
    if let Json::Obj(o) = j {
        for (k, x) in o {
            if let Some(s) = x.as_str() {
                m.insert(k, s.to_string());
            }
        }
    }
    Ok(m)
}

pub(super) fn norm(s: &str) -> String {
    let s = s.trim().to_lowercase();
    // Bambu Studio may append the plate: "desk cat_plate_2"
    match s.rfind("_plate_") {
        Some(i) if s[i + 7..].chars().all(|c| c.is_ascii_digit()) && i + 7 < s.len() => s[..i].to_string(),
        _ => s,
    }
}

/// The project a job belongs to: a remembered rule, else the one project that
/// has a model or plate file with the job's name (3D-printing projects first).
pub fn match_project(v: &Vault, name: &str, gcode_file: &str) -> DbResult<Option<String>> {
    let n = norm(name);
    if n.is_empty() {
        return Ok(None);
    }
    if let Some(pid) = rules(v)?.get(&n) {
        if v.db.one("SELECT 1 FROM projects WHERE id=?", p![pid.as_str()])?.is_some() {
            return Ok(Some(pid.clone()));
        }
    }
    // "Clock_Red parts": the file's name plus the plate's
    if let Some(at) = crate::prints::find_plate(v, None, name, gcode_file)? {
        return Ok(Some(at.project_id));
    }
    let rows = v.db.query(
        "SELECT DISTINCT f.project_id, p.category, f.name FROM files f JOIN projects p ON p.id=f.project_id
         WHERE f.state='present' AND f.ext IN ('3mf','gcode','stl','obj','step','stp','f3d','scad','amf','ply')",
        p![],
    )?;
    let mut hits: Vec<(String, bool)> = Vec::new();
    for r in rows {
        let file = r.s("name");
        let stem = file.to_lowercase();
        let stem = stem.strip_suffix(".gcode.3mf").or_else(|| stem.rsplit_once('.').map(|x| x.0)).unwrap_or(&stem).to_string();
        if norm(&stem) == n && !hits.iter().any(|h| h.0 == r.s("project_id")) {
            hits.push((r.s("project_id"), r.s("category") == "3d-printing"));
        }
    }
    let printing: Vec<_> = hits.iter().filter(|h| h.1).collect();
    Ok(match (hits.len(), printing.len()) {
        (1, _) => Some(hits[0].0.clone()),
        (_, 1) => Some(printing[0].0.clone()),
        _ => None,
    })
}

fn fmt_minutes(m: i64) -> String {
    if m >= 60 { format!("{}h {:02}m", m / 60, m % 60) } else { format!("{m}m") }
}

pub(super) fn utc_date(ms: i64) -> String {
    // civil-from-days (Howard Hinnant), UTC
    let z = ms.div_euclid(86_400_000) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}

/// Adds the job to the project's print log and timeline.
fn log_to_project(v: &Vault, pid: &str, h: &Json) -> DbResult<()> {
    let row = v.db.one("SELECT module_json FROM projects WHERE id=?", p![pid])?.ok_or("Project not found")?;
    let mut module = Json::parse(&row.s("module_json")).unwrap_or(Json::obj());
    let mut log = module.get("printLog").and_then(|l| l.as_arr()).cloned().unwrap_or_default();
    let key = h.str_of("key").unwrap_or_default();
    if log.iter().any(|e| e.str_of("key").as_deref() == Some(key.as_str())) {
        return Ok(());
    }
    let result = h.str_of("result").unwrap_or_default();
    if result == "unknown" {
        return Ok(()); // once it's known how it went, see `outcome`
    }
    let printer = h.str_of("printer").unwrap_or_default();
    let name = h.str_of("name").unwrap_or_default();
    let mins = h.get("minutes").and_then(|m| m.as_i64());
    let ended = h.get("endedAt").and_then(|x| x.as_i64()).unwrap_or_else(now_ms);
    // which plate it was: counted when it succeeded
    let file = h.str_of("file").unwrap_or_default();
    let plate = if result == "success" { crate::prints::finished(v, pid, &name, &file, ended)? } else { crate::prints::find_plate(v, Some(pid), &name, &file)? };
    let what = plate.as_ref().map(|at| crate::prints::label(v, at)).filter(|l| !l.is_empty()).unwrap_or_else(|| name.clone());
    let mut notes = format!("{what} on {printer}");
    let fils = h.get("filaments").and_then(|x| x.as_arr()).cloned().unwrap_or_default();
    let fils = if fils.is_empty() { h.get("estimatedFilaments").and_then(|x| x.as_arr()).cloned().unwrap_or_default() } else { fils };
    let fil_text: Vec<String> = fils.iter().map(|x| x.str_of("brand").or_else(|| x.str_of("type")).unwrap_or_default()).filter(|t| !t.is_empty()).collect();
    if !fil_text.is_empty() {
        let mut uniq = fil_text.clone();
        uniq.dedup();
        notes.push_str(&format!(" · {}", uniq.join(", ")));
    }
    let grams = h.get("grams").and_then(|g| g.as_i64()).map(|g| g.to_string())
        .or_else(|| h.get("estimatedGrams").and_then(|g| g.as_f64()).map(|g| format!("~{}", g.round() as i64)))
        .unwrap_or_default();
    match (result.as_str(), h.str_of("error")) {
        ("stopped", _) => notes.push_str(" (stopped before finishing)"),
        (_, Some(e)) => notes.push_str(&format!(" (error {e})")),
        _ => {}
    }
    log.push(
        Json::obj()
            .with("date", utc_date(ended))
            .with("at", ended)
            .with("result", if result == "success" { "success" } else { "failure" })
            .with("notes", notes)
            .with("grams", grams)
            .with("filaments", Json::Arr(fils.clone()))
            .with("time", mins.map(fmt_minutes).unwrap_or_default())
            .with("source", "printer")
            .with("fileId", plate.as_ref().map(|x| x.file_id.clone()))
            .with("plate", plate.as_ref().map(|x| x.plate))
            .with("key", key),
    );
    module.set("printLog", Json::Arr(log));
    v.db.exec("UPDATE projects SET module_json=? WHERE id=?", p![module.to_string(), pid])?;
    let summary = match result.as_str() {
        "success" => format!("Printed {what}"),
        "stopped" => format!("Print stopped: {what}"),
        _ => format!("Print failed: {what}"),
    };
    let detail = format!("{printer}{}", mins.map(|m| format!(" · {}", fmt_minutes(m))).unwrap_or_default());
    timeline::add(v, pid, "print", &summary, &detail, None, false)?;
    Ok(())
}

/// The slicer's filament estimate for this job, from the plate it was.
fn sliced_estimate(v: &Vault, pid: &str, name: &str, file: &str) -> Option<(f64, Vec<Json>)> {
    let at = crate::prints::find_plate(v, Some(pid), name, file).ok()??;
    let list = crate::prints::list(v, pid).ok()?;
    let file = list.get("files")?.as_arr()?.iter().find(|x| x.str_of("fileId").as_deref() == Some(at.file_id.as_str()))?.clone();
    let plate = file.get("plates")?.as_arr()?.iter().find(|p| p.get("index").and_then(|x| x.as_i64()) == Some(at.plate))?.clone();
    let fils: Vec<Json> = plate.get("filaments").and_then(|x| x.as_arr()).cloned().unwrap_or_default().into_iter()
        .filter(|x| x.get("grams").and_then(|g| g.as_f64()).unwrap_or(0.0) > 0.0)
        .map(|x| Json::obj().with("type", x.str_of("type")).with("color", x.str_of("color").and_then(|c| hex_color(&c))).with("grams", x.get("grams").cloned()))
        .collect();
    let total = plate.get("grams").and_then(|x| x.as_f64()).filter(|w| *w > 0.0).unwrap_or_else(|| fils.iter().filter_map(|x| x.get("grams").and_then(|g| g.as_f64())).sum());
    (total > 0.0).then_some(((total * 10.0).round() / 10.0, fils))
}

/// Stores a finished job once. Returns false when it was already recorded or
/// is a stale "late" finish.
pub fn record(v: &Vault, printer: &Printer, f: &Finished) -> DbResult<bool> {
    let mut hist = history(v)?;
    if hist.iter().any(|h| h.str_of("key").as_deref() == Some(f.key.as_str()) && h.str_of("printerId").as_deref() == Some(printer.id.as_str())) {
        return Ok(false);
    }
    if f.late {
        // only if we know it started recently; an old FINISH screen is not news
        match f.started_at {
            Some(s) if now_ms() - s < LATE_WINDOW_MS => {}
            _ => return Ok(false),
        }
    }
    let pid = match_project(v, &f.name, &f.file)?;
    let minutes = f.started_at.filter(|_| !f.late && !f.gap).map(|s| ((f.ended_at - s) / 60_000).max(0));
    let measured: i64 = f.filaments.iter().filter_map(|x| x.get("grams").and_then(|g| g.as_i64())).sum();
    let estimate = pid.as_deref().and_then(|p| sliced_estimate(v, p, &f.name, &f.file));
    let h = Json::obj()
        .with("key", f.key.as_str())
        .with("printerId", printer.id.as_str())
        .with("printer", printer.name.as_str())
        .with("name", f.name.as_str())
        .with("file", f.file.as_str())
        .with("result", f.result.as_str())
        .with("error", f.error.clone())
        .with("startedAt", f.started_at)
        .with("endedAt", f.ended_at)
        .with("minutes", minutes)
        .with("filaments", Json::Arr(f.filaments.clone()))
        .with("grams", (measured > 0).then_some(measured))
        .with("estimatedGrams", estimate.as_ref().map(|e| e.0))
        .with("estimatedFilaments", estimate.map(|e| Json::Arr(e.1)))
        .with("projectId", pid.clone());
    if let Some(pid) = &pid {
        log_to_project(v, pid, &h)?;
    }
    hist.insert(0, h);
    hist.sort_by_key(|h| -h.get("endedAt").and_then(|x| x.as_i64()).unwrap_or(0));
    hist.truncate(HISTORY_MAX);
    meta_set(v, "printer-history", &Json::Arr(hist))?;
    watch::bump(v)?;
    Ok(true)
}

pub fn history_json(v: &Vault, limit: usize) -> DbResult<Json> {
    let names: HashMap<String, String> = v.db.query("SELECT id, name FROM projects", p![])?.into_iter().map(|r| (r.s("id"), r.s("name"))).collect();
    let hist = history(v)?;
    let waiting = |h: &Json| h.get("dismissed").and_then(|d| d.as_bool()) != Some(true) && !h.str_of("projectId").is_some_and(|id| names.contains_key(&id));
    let known = if hist.iter().take(limit).any(waiting) { candidates(v)? } else { Vec::new() };
    let out = hist
        .into_iter()
        .filter(|h| h.get("dismissed").and_then(|d| d.as_bool()) != Some(true))
        .take(limit)
        .map(|mut h| {
            if let Some(n) = h.str_of("projectId").and_then(|id| names.get(&id).cloned()) {
                h.set("projectName", n);
            } else if h.str_of("projectId").is_some() {
                h.set("projectId", Json::Null); // project was removed
            }
            if h.str_of("projectName").is_none() {
                if let Some(id) = suggest(&known, &h.str_of("name").unwrap_or_default()) {
                    h.set("suggestName", names.get(&id).cloned());
                    h.set("suggestId", id);
                }
            }
            h
        })
        .collect();
    Ok(Json::Arr(out))
}

/// Names that say which 3D printing project a print may be for.
fn candidates(v: &Vault) -> DbResult<Vec<(String, String)>> {
    let rows = v.db.query(
        "SELECT id AS pid, name FROM projects WHERE category='3d-printing'
         UNION SELECT f.project_id, f.name FROM files f JOIN projects p ON p.id=f.project_id
           WHERE p.category='3d-printing' AND f.state='present' AND f.ext IN ('3mf','stl','obj','step','stp','f3d','scad')",
        p![],
    )?;
    let mut out: Vec<(String, String)> = rows.iter().map(|r| {
        let n = r.s("name");
        let n = n.rsplit_once('.').filter(|x| ["3mf", "stl", "obj", "step", "stp", "f3d", "scad"].contains(&x.1.to_lowercase().as_str())).map(|x| x.0.to_string()).unwrap_or(n);
        (r.s("pid"), crate::prints::key(n.strip_suffix(".gcode").unwrap_or(&n)))
    }).collect();
    out.extend(rules(v)?.into_iter().map(|(name, pid)| (pid, crate::prints::key(name.rsplit_once('_').map(|x| x.0).unwrap_or(&name)))));
    out.retain(|x| x.1.chars().count() >= 4);
    Ok(out)
}

/// A guess for a print that couldn't be matched for sure: the one project with
/// the longest name found in the job's name. Only ever offered, never used alone.
fn suggest(known: &[(String, String)], job: &str) -> Option<String> {
    let job = crate::prints::key(job);
    let best = known.iter().filter(|x| job.contains(&x.1)).map(|x| x.1.len()).max()?;
    let mut ids: Vec<&String> = known.iter().filter(|x| x.1.len() == best && job.contains(&x.1)).map(|x| &x.0).collect();
    ids.dedup();
    ids.iter().all(|x| *x == ids[0]).then(|| ids[0].clone())
}

/// Takes a print back out of a project it was logged to by mistake.
fn unlog(v: &Vault, pid: &str, key: &str) -> DbResult<()> {
    let Some(row) = v.db.one("SELECT module_json FROM projects WHERE id=?", p![pid])? else { return Ok(()) };
    let mut module = Json::parse(&row.s("module_json")).unwrap_or(Json::obj());
    let mut log = module.get("printLog").and_then(|l| l.as_arr()).cloned().unwrap_or_default();
    let Some(i) = log.iter().position(|e| e.str_of("key").as_deref() == Some(key)) else { return Ok(()) };
    let e = log.remove(i);
    module.set("printLog", Json::Arr(log));
    v.db.exec("UPDATE projects SET module_json=? WHERE id=?", p![module.to_string(), pid])?;
    if let (Some("success"), Some(file_id), Some(plate)) = (e.str_of("result").as_deref(), e.str_of("fileId"), e.get("plate").and_then(|x| x.as_i64())) {
        crate::prints::take_back(v, &crate::prints::PlateRef { project_id: pid.to_string(), file_id, plate });
    }
    timeline::add(v, pid, "print", &format!("Not a print of this project: {}", e.str_of("notes").unwrap_or_default()), "", None, false)?;
    Ok(())
}

/// Puts a recorded job in a project: fills in the slicer's estimate and logs it.
fn attach(v: &Vault, h: &mut Json, pid: &str) -> DbResult<()> {
    h.set("projectId", pid);
    h.remove("dismissed");
    let est = sliced_estimate(v, pid, &h.str_of("name").unwrap_or_default(), &h.str_of("file").unwrap_or_default());
    h.set("estimatedGrams", est.as_ref().map(|e| e.0));
    h.set("estimatedFilaments", est.map(|e| Json::Arr(e.1)));
    log_to_project(v, pid, h)
}

/// Assign a recorded job to a project, move it to another one, or dismiss it
/// with no project. With `remember`, later jobs with the same name go to that
/// project automatically.
pub fn assign(v: &Vault, key: &str, project_id: Option<&str>, remember: bool) -> DbResult<Json> {
    let mut hist = history(v)?;
    let h = hist.iter_mut().find(|h| h.str_of("key").as_deref() == Some(key)).ok_or("That print is no longer in the history")?;
    if let Some(pid) = project_id {
        v.db.one("SELECT 1 FROM projects WHERE id=?", p![pid])?.ok_or("Project not found")?;
    }
    if let Some(old) = h.str_of("projectId").filter(|old| project_id != Some(old.as_str())) {
        unlog(v, &old, key)?;
    }
    match project_id {
        Some(pid) => {
            if remember {
                let mut r = meta_get(v, "printer-rules")?;
                if !matches!(r, Json::Obj(_)) {
                    r = Json::obj();
                }
                r.set(&norm(&h.str_of("name").unwrap_or_default()), pid);
                meta_set(v, "printer-rules", &r)?;
            }
            attach(v, h, pid)?;
        }
        None => {
            h.set("projectId", Json::Null);
            h.set("dismissed", true);
        }
    }
    meta_set(v, "printer-history", &Json::Arr(hist))?;
    if remember {
        rematch(v)?;
    }
    watch::bump(v)?;
    Ok(Json::obj().with("ok", true))
}

/// How a print went that ended while Mothball wasn't connected.
pub fn outcome(v: &Vault, key: &str, success: bool) -> DbResult<Json> {
    let mut hist = history(v)?;
    let h = hist.iter_mut().find(|h| h.str_of("key").as_deref() == Some(key) && h.str_of("result").as_deref() == Some("unknown")).ok_or("That print is no longer waiting for an answer")?;
    h.set("result", if success { "success" } else { "failure" });
    if let Some(pid) = h.str_of("projectId") {
        if v.db.one("SELECT 1 FROM projects WHERE id=?", p![pid.as_str()])?.is_some() {
            log_to_project(v, &pid, h)?;
        }
    }
    meta_set(v, "printer-history", &Json::Arr(hist))?;
    watch::bump(v)?;
    Ok(Json::obj().with("ok", true))
}

/// Looks again for the project of recent prints that had none: its files may
/// have been saved or added after the print. Returns how many found one.
pub fn rematch(v: &Vault) -> DbResult<usize> {
    let mut hist = history(v)?;
    let mut n = 0;
    for h in hist.iter_mut() {
        let recent = h.get("endedAt").and_then(|x| x.as_i64()).is_some_and(|t| now_ms() - t < LATE_WINDOW_MS);
        if !recent || h.str_of("projectId").is_some() || h.get("dismissed").and_then(|d| d.as_bool()) == Some(true) {
            continue;
        }
        if let Some(pid) = match_project(v, &h.str_of("name").unwrap_or_default(), &h.str_of("file").unwrap_or_default())? {
            attach(v, h, &pid)?;
            n += 1;
        }
    }
    if n > 0 {
        meta_set(v, "printer-history", &Json::Arr(hist))?;
        watch::bump(v)?;
    }
    Ok(n)
}
