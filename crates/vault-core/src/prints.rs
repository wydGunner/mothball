//! What there is to print in a project, and how far along it is.
//!
//! The list comes from the project's own files: every plate of every .3mf, with
//! the name, picture, parts, filament, time and weight the slicer put there.
//! Projects without a .3mf list their model files instead. What's kept in the
//! database is only what the files can't say: how many you want, how many are
//! done, and what you're leaving out. Finished prints from a printer are counted
//! by themselves (see [`finished`]).

use crate::db::{DbResult, Row};
use crate::json::Json;
use crate::util::{now_ms, safe_join};
use crate::{models, p, timeline, Vault};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

/// Model files that count as something to print when there's no .3mf.
const LOOSE: &str = "'stl','obj','step','stp','amf','ply'";
/// Bump when `models::threemf_plates` reads more than before.
const CACHE_VERSION: i64 = 1;

/// A plate (or, with plate 0, a whole model file).
#[derive(Clone, Debug, PartialEq)]
pub struct PlateRef {
    pub project_id: String,
    pub file_id: String,
    pub plate: i64,
}

/// The plates in a .3mf. Read once per content: the files can be big, and the
/// answer only changes when they do.
fn plates_of(v: &Vault, root: &Path, f: &Row) -> Json {
    let sha = f.os("sha256");
    if let Some(sha) = &sha {
        if let Ok(Some(r)) = v.db.one("SELECT json FROM plate_cache WHERE sha256=? AND version=?", p![sha.as_str(), CACHE_VERSION]) {
            if let Ok(j) = Json::parse(&r.s("json")) {
                return j;
            }
        }
    }
    let Ok(j) = safe_join(root, &f.s("rel_path")).and_then(|path| models::threemf_plates(&path)) else {
        return Json::obj(); // unreadable right now, or not really a .3mf: ask again next time
    };
    if let Some(sha) = sha {
        let _ = v.db.exec("INSERT OR REPLACE INTO plate_cache(sha256,version,json) VALUES (?,?,?)", p![sha, CACHE_VERSION, j.to_string()]);
    }
    j
}

fn stem(name: &str) -> &str {
    let l = name.to_lowercase();
    for ext in [".gcode.3mf", ".3mf", ".gcode"] {
        if l.ends_with(ext) && name.is_char_boundary(name.len() - ext.len()) {
            return &name[..name.len() - ext.len()];
        }
    }
    name.rsplit_once('.').map(|x| x.0).unwrap_or(name)
}

/// The project's files to print from. `X.gcode.3mf` next to `X.3mf` is the same
/// thing sliced for sending, so it isn't listed twice.
fn sources(v: &Vault, pid: &str) -> DbResult<(Vec<Row>, bool)> {
    let all = v.db.query("SELECT id, rel_path, name, ext, size, sha256, mtime FROM files WHERE project_id=? AND state='present' AND ext='3mf' ORDER BY rel_path", p![pid])?;
    let plain: HashSet<String> = all.iter().map(|f| f.s("rel_path").to_lowercase()).filter(|r| !r.ends_with(".gcode.3mf")).collect();
    let files: Vec<Row> = all
        .into_iter()
        .filter(|f| {
            let rel = f.s("rel_path").to_lowercase();
            rel.strip_suffix(".gcode.3mf").is_none_or(|s| !plain.contains(&format!("{s}.3mf")))
        })
        .collect();
    if !files.is_empty() {
        return Ok((files, false));
    }
    let loose = v.db.query(&format!("SELECT id, rel_path, name, ext, size, sha256, mtime FROM files WHERE project_id=? AND state='present' AND ext IN ({LOOSE}) ORDER BY rel_path LIMIT 500"), p![pid])?;
    Ok((loose, true))
}

/// What a plate holds, so progress stays with it when plates are reordered.
fn signature(plate: &Json) -> String {
    let mut parts: Vec<String> = plate.get("objects").and_then(|x| x.as_arr()).cloned().unwrap_or_default().iter().map(|o| format!("{}x{}", o.get("count").and_then(|c| c.as_i64()).unwrap_or(1), o.str_of("name").unwrap_or_default())).collect();
    parts.sort();
    format!("{}|{}", plate.str_of("name").unwrap_or_default(), parts.join(","))
}

#[derive(Clone, Default)]
struct Kept {
    want: i64,
    done: i64,
    skipped: bool,
    last_at: Option<i64>,
}

/// Which saved progress belongs to which plate: the same number if it still
/// holds the same things, else wherever those things moved to, else the same
/// number (the plate was edited).
fn place(plates: &[Json], saved: &[Row]) -> HashMap<i64, (i64, Kept)> {
    let index = |p: &Json| p.get("index").and_then(|x| x.as_i64()).unwrap_or(0);
    let sigs: BTreeMap<i64, String> = plates.iter().map(|p| (index(p), signature(p))).collect();
    let kept = |r: &Row| (r.i("plate"), Kept { want: r.i("want").max(1), done: r.i("done"), skipped: r.b("skipped"), last_at: r.oi("last_at") });
    let mut out: HashMap<i64, (i64, Kept)> = HashMap::new();
    let mut rest: Vec<&Row> = Vec::new();
    for r in saved {
        if sigs.get(&r.i("plate")) == Some(&r.s("sig")) {
            out.insert(r.i("plate"), kept(r));
        } else {
            rest.push(r);
        }
    }
    let mut edited = Vec::new();
    for r in rest {
        let hits: Vec<i64> = sigs.iter().filter(|(i, s)| **s == r.s("sig") && !out.contains_key(i)).map(|(i, _)| *i).collect();
        match hits.as_slice() {
            [one] => {
                out.insert(*one, kept(r));
            }
            _ => edited.push(r),
        }
    }
    for r in edited {
        if sigs.contains_key(&r.i("plate")) {
            out.entry(r.i("plate")).or_insert_with(|| kept(r));
        }
    }
    out
}

/// Every plate of one file with its progress.
fn plates_with_progress(v: &Vault, root: &Path, f: &Row, loose: bool) -> DbResult<(Json, Vec<Json>)> {
    let info = if loose { Json::obj() } else { plates_of(v, root, f) };
    let mut plates = info.get("plates").and_then(|x| x.as_arr()).cloned().unwrap_or_default();
    if plates.is_empty() {
        // a model file, or a .3mf that isn't from a slicer
        plates.push(Json::obj().with("index", 0));
    }
    let saved = v.db.query("SELECT * FROM print_items WHERE file_id=?", p![f.s("id")])?;
    let placed = place(&plates, &saved);
    for pl in plates.iter_mut() {
        let i = pl.get("index").and_then(|x| x.as_i64()).unwrap_or(0);
        let k = placed.get(&i).map(|x| x.1.clone()).unwrap_or(Kept { want: 1, ..Default::default() });
        pl.set("want", k.want);
        pl.set("done", k.done);
        pl.set("skipped", k.skipped);
        pl.set("lastAt", k.last_at);
    }
    Ok((info, plates))
}

fn root_of(v: &Vault, pid: &str) -> DbResult<std::path::PathBuf> {
    crate::projects::root_of(v, pid)
}

/// Everything there is to print in a project.
pub fn list(v: &Vault, pid: &str) -> DbResult<Json> {
    let root = root_of(v, pid)?;
    let (files, loose) = sources(v, pid)?;
    let mut out = Vec::new();
    for f in &files {
        let (info, plates) = plates_with_progress(v, &root, f, loose)?;
        let mut j = Json::obj().with("fileId", f.s("id")).with("path", f.s("rel_path")).with("name", stem(&f.s("name"))).with("ext", f.s("ext")).with("size", f.i("size")).with("plates", Json::Arr(plates));
        for k in ["printer", "nozzle", "layerHeight", "infill", "supports", "bed"] {
            if let Some(x) = info.get(k) {
                j.set(k, x.clone());
            }
        }
        out.push(j);
    }
    let log = module_of(v, pid)?.get("printLog").cloned().unwrap_or(Json::Arr(vec![]));
    Ok(Json::obj().with("files", Json::Arr(out)).with("loose", loose).with("log", log))
}

/// Printed / wanted counts for every 3D printing project, for the dashboard.
pub fn summaries(v: &Vault) -> DbResult<Json> {
    let mut out = Json::obj();
    for pr in v.db.query("SELECT id, root_path FROM projects WHERE category='3d-printing'", p![])? {
        let pid = pr.s("id");
        let (files, loose) = sources(v, &pid)?;
        let (mut want, mut done, mut seconds) = (0, 0, 0);
        for f in &files {
            for pl in plates_with_progress(v, Path::new(&pr.s("root_path")), f, loose)?.1 {
                let n = |k: &str| pl.get(k).and_then(|x| x.as_i64()).unwrap_or(0);
                if pl.get("skipped").and_then(|x| x.as_bool()) == Some(true) {
                    continue;
                }
                want += n("want");
                done += n("done").min(n("want"));
                seconds += (n("want") - n("done")).max(0) * n("seconds");
            }
        }
        if want > 0 {
            out.set(&pid, Json::obj().with("want", want).with("done", done).with("secondsLeft", seconds));
        }
    }
    Ok(out)
}

/// One plate's picture as a data URL.
pub fn picture(v: &Vault, file_id: &str, plate: i64) -> DbResult<Json> {
    let f = v.db.one("SELECT f.*, p.root_path FROM files f JOIN projects p ON p.id=f.project_id WHERE f.id=?", p![file_id])?.ok_or("File not found")?;
    let path = safe_join(Path::new(&f.s("root_path")), &f.s("rel_path"))?;
    Ok(models::threemf_plate_picture(&path, plate).map(Json::from).unwrap_or(Json::Null))
}

fn save(v: &Vault, at: &PlateRef, change: impl FnOnce(&mut Kept)) -> DbResult<Kept> {
    let f = v.db.one("SELECT id, rel_path, name, ext, sha256 FROM files WHERE id=?", p![at.file_id.as_str()])?.ok_or("File not found")?;
    let info = if f.s("ext") == "3mf" { plates_of(v, &root_of(v, &at.project_id)?, &f) } else { Json::obj() };
    let plates = info.get("plates").and_then(|x| x.as_arr()).cloned().unwrap_or_default();
    // write every plate back under its number now, so later moves are tracked from here
    let placed = place(&plates, &v.db.query("SELECT * FROM print_items WHERE file_id=?", p![at.file_id.as_str()])?);
    let mut now: BTreeMap<i64, Kept> = placed.into_iter().map(|(i, (_, k))| (i, k)).collect();
    if plates.is_empty() {
        if let Some(r) = v.db.one("SELECT * FROM print_items WHERE file_id=? AND plate=0", p![at.file_id.as_str()])? {
            now.insert(0, Kept { want: r.i("want").max(1), done: r.i("done"), skipped: r.b("skipped"), last_at: r.oi("last_at") });
        }
    } else if !plates.iter().any(|p| p.get("index").and_then(|x| x.as_i64()) == Some(at.plate)) {
        return Err("That plate isn't in the file any more".into());
    }
    let k = now.entry(at.plate).or_insert(Kept { want: 1, ..Default::default() });
    change(k);
    k.want = k.want.clamp(1, 999);
    k.done = k.done.clamp(0, 999);
    let after = k.clone();
    v.db.tx(|db| {
        db.exec("DELETE FROM print_items WHERE file_id=?", p![at.file_id.as_str()])?;
        for (i, k) in &now {
            let sig = plates.iter().find(|p| p.get("index").and_then(|x| x.as_i64()) == Some(*i)).map(signature).unwrap_or_default();
            db.exec("INSERT INTO print_items(file_id,plate,sig,want,done,skipped,last_at) VALUES (?,?,?,?,?,?,?)", p![at.file_id.as_str(), *i, sig, k.want, k.done, k.skipped, k.last_at])?;
        }
        Ok(())
    })?;
    Ok(after)
}

/// Changes how many are wanted or done, or leaves a plate out. Marking one done
/// by hand goes on the timeline, like a print the printer reported.
pub fn set(v: &Vault, file_id: &str, plate: i64, patch: &Json) -> DbResult<Json> {
    let f = v.db.one("SELECT project_id, name FROM files WHERE id=?", p![file_id])?.ok_or("File not found")?;
    let at = PlateRef { project_id: f.s("project_id"), file_id: file_id.to_string(), plate };
    let mut before = 0;
    let k = save(v, &at, |k| {
        before = k.done;
        if let Some(n) = patch.get("want").and_then(|x| x.as_i64()) {
            k.want = n;
        }
        if let Some(n) = patch.get("done").and_then(|x| x.as_i64()) {
            if n > k.done {
                k.last_at = Some(now_ms());
            }
            k.done = n;
        }
        if let Some(b) = patch.get("skipped").and_then(|x| x.as_bool()) {
            k.skipped = b;
        }
    })?;
    if k.done > before {
        timeline::add(v, &at.project_id, "print", &format!("Marked as printed: {}", label(v, &at)), "", None, false)?;
    }
    Ok(Json::obj().with("want", k.want).with("done", k.done).with("skipped", k.skipped).with("lastAt", k.last_at))
}

/// "Mario Clock: Red parts" / "Mario Clock: plate 3" / "Desk Cat".
pub fn label(v: &Vault, at: &PlateRef) -> String {
    let Ok(Some(f)) = v.db.one("SELECT * FROM files WHERE id=?", p![at.file_id.as_str()]) else { return String::new() };
    let file = stem(&f.s("name")).to_string();
    if at.plate == 0 {
        return file;
    }
    let plates = root_of(v, &at.project_id).ok().map(|r| plates_of(v, &r, &f)).and_then(|j| j.get("plates").and_then(|x| x.as_arr()).cloned()).unwrap_or_default();
    let name = plates.iter().find(|p| p.get("index").and_then(|x| x.as_i64()) == Some(at.plate)).and_then(|p| p.str_of("name")).unwrap_or_default();
    match (name.is_empty(), plates.len()) {
        (false, _) => format!("{file}: {name}"),
        (true, 0 | 1) => file,
        _ => format!("{file}: plate {}", at.plate),
    }
}

// ---------------------------------------------------------------- jobs from a printer

/// For comparing names: Bambu Studio drops characters Windows can't have in file
/// names, and printers may change spaces.
pub(crate) fn key(s: &str) -> String {
    s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
}

/// Plate number in the job itself: "/data/Metadata/plate_2.gcode", or a job
/// called "Desk Cat_plate_2".
fn plate_number(job: &str, gcode_file: &str) -> Option<i64> {
    let file = gcode_file.rsplit(['/', '\\']).next().unwrap_or("").to_lowercase();
    let from_file = file.strip_prefix("plate_").and_then(|x| x.split('.').next()).and_then(|x| x.parse().ok());
    from_file.or_else(|| {
        let l = job.trim().to_lowercase();
        l.rfind("_plate_").and_then(|i| l[i + 7..].parse().ok())
    })
}

/// A job's name the way Bambu Studio writes it, without what it leaves out.
fn plain(s: &str) -> String {
    s.trim().to_lowercase().chars().filter(|c| !r#"<>[]:/\|?*""#.contains(*c)).collect()
}

/// The plate a print job is, if that can be told for sure. Bambu Studio calls a
/// job after the project file, plus the plate's name if it has one, else its
/// number when there's more than one: "Clock", "Clock_plate_2", "Clock_Red parts".
/// Looks in one project, or in all of them.
pub fn find_plate(v: &Vault, project_id: Option<&str>, job: &str, gcode_file: &str) -> DbResult<Option<PlateRef>> {
    let want = key(job);
    if want.is_empty() {
        return Ok(None);
    }
    let rows = v.db.query(
        &format!("SELECT f.id, f.project_id, f.rel_path, f.name, f.ext, f.size, f.sha256, f.mtime, p.root_path, p.category FROM files f JOIN projects p ON p.id=f.project_id
         WHERE f.state='present' AND f.ext IN ('3mf',{LOOSE}) AND (? IS NULL OR f.project_id=?)"),
        p![project_id, project_id],
    )?;
    let listed: HashSet<String> = {
        let mut s = HashSet::new();
        for pid in rows.iter().map(|r| r.s("project_id")).collect::<HashSet<_>>() {
            s.extend(sources(v, &pid)?.0.iter().map(|f| f.s("id")));
        }
        s
    };
    let number = plate_number(job, gcode_file);
    let mut hits: Vec<(PlateRef, bool, bool, i64)> = Vec::new(); // plate, 3D printing project, still to print, newest file
    let mut to_the_letter: Vec<bool> = Vec::new();
    for f in rows.iter().filter(|f| listed.contains(&f.s("id"))) {
        let file = key(stem(&f.s("name")));
        if file.is_empty() || !want.starts_with(&file) {
            continue;
        }
        let rest = &want[file.len()..];
        let (_, plates) = plates_with_progress(v, Path::new(&f.s("root_path")), f, f.s("ext") != "3mf")?;
        let index = |p: &Json| p.get("index").and_then(|x| x.as_i64()).unwrap_or(0);
        let named = |p: &&Json| !rest.is_empty() && p.str_of("name").is_some_and(|n| key(&n) == rest);
        let exact = rest.is_empty() || rest.strip_prefix("plate").is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()));
        let pl = if exact {
            match number {
                _ if plates.len() == 1 && index(&plates[0]) == 0 => plates.first(), // a whole file
                Some(n) => plates.iter().find(|p| index(p) == n),
                None if plates.len() == 1 => plates.first(),
                None => None,
            }
        } else {
            // two plates with the same name: the number decides
            let same: Vec<&Json> = plates.iter().filter(named).collect();
            match same.as_slice() {
                [one] => Some(*one),
                many => many.iter().copied().find(|p| Some(index(p)) == number),
            }
        };
        if let Some(pl) = pl {
            let n = |k: &str| pl.get(k).and_then(|x| x.as_i64()).unwrap_or(0);
            let open = pl.get("skipped").and_then(|x| x.as_bool()) != Some(true) && n("done") < n("want");
            let named = pl.str_of("name").filter(|n| !n.is_empty());
            let stem = stem(&f.s("name")).to_string();
            let written = [stem.clone(), format!("{stem}_plate_{}", index(pl)), format!("{stem}_{}", named.unwrap_or_default())];
            to_the_letter.push(written.iter().any(|w| plain(w) == plain(job)));
            hits.push((PlateRef { project_id: f.s("project_id"), file_id: f.s("id"), plate: index(pl) }, f.s("category") == "3d-printing", open, f.i("mtime")));
        }
    }
    // "Clock Red.3mf" is a better answer for "Clock Red" than plate Red of "Clock.3mf"
    if to_the_letter.contains(&true) {
        let mut keep = to_the_letter.iter();
        hits.retain(|_| *keep.next().unwrap());
    }
    // the same file in several projects: only when one of them is for printing
    let projects: HashSet<&str> = hits.iter().map(|h| h.0.project_id.as_str()).collect();
    if projects.len() > 1 {
        let printing: HashSet<String> = hits.iter().filter(|h| h.1).map(|h| h.0.project_id.clone()).collect();
        if printing.len() != 1 {
            return Ok(None);
        }
        hits.retain(|h| h.1);
    }
    // copies in one project: one that's still to print, then the newest
    hits.sort_by_key(|h| (!h.2, -h.3));
    Ok(hits.into_iter().next().map(|h| h.0))
}

/// A printer finished `job` for this project: one more of that plate is done.
/// Returns which plate it was, if that could be told.
pub fn finished(v: &Vault, project_id: &str, job: &str, gcode_file: &str, ended_at: i64) -> DbResult<Option<PlateRef>> {
    let Some(at) = find_plate(v, Some(project_id), job, gcode_file)? else { return Ok(None) };
    save(v, &at, |k| {
        k.done += 1;
        k.last_at = Some(ended_at);
    })?;
    Ok(Some(at))
}

/// The print turned out to be of something else: one fewer done.
pub fn take_back(v: &Vault, at: &PlateRef) {
    // a file that's gone since has nothing left to correct
    let _ = save(v, at, |k| k.done -= 1);
}

// ---------------------------------------------------------------- print log

fn module_of(v: &Vault, pid: &str) -> DbResult<Json> {
    let r = v.db.one("SELECT module_json FROM projects WHERE id=?", p![pid])?.ok_or("Project not found")?;
    Ok(Json::parse(&r.s("module_json")).unwrap_or(Json::obj()))
}

/// Adds a print by hand (`entry`), or changes or removes the one at `index`.
/// `was` is its note as shown, so a log that changed meanwhile isn't mixed up.
pub fn edit_log(v: &Vault, pid: &str, a: &Json) -> DbResult<Json> {
    let mut m = module_of(v, pid)?;
    let mut log = m.get("printLog").and_then(|x| x.as_arr()).cloned().unwrap_or_default();
    if let Some(e) = a.get("entry") {
        let mut e = e.clone();
        if e.get("at").is_none() && e.str_of("date").is_none() {
            e.set("at", now_ms());
        }
        log.push(e);
    } else {
        let i = a.get("index").and_then(|x| x.as_i64()).unwrap_or(-1);
        let e = usize::try_from(i).ok().and_then(|i| log.get_mut(i)).filter(|e| e.str_of("notes").unwrap_or_default() == a.str_of("was").unwrap_or_default()).ok_or("The print history changed meanwhile. Try again.")?;
        if a.get("remove").and_then(|x| x.as_bool()) == Some(true) {
            log.remove(i as usize);
        } else if let Some(n) = a.str_of("notes") {
            e.set("notes", n.trim());
        }
    }
    m.set("printLog", Json::Arr(log.clone()));
    v.db.exec("UPDATE projects SET module_json=?, updated_at=? WHERE id=?", p![m.to_string(), now_ms(), pid])?;
    Ok(Json::Arr(log))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use std::path::PathBuf;

    /// (plate name, objects on it, sliced: seconds + grams)
    type P<'a> = (&'a str, &'a [&'a str], Option<(i64, f64)>);

    /// A .3mf laid out like Bambu Studio writes them.
    fn write_3mf(at: &Path, plates: &[P]) {
        let src = at.with_extension("src");
        let _ = std::fs::remove_dir_all(&src);
        std::fs::create_dir_all(src.join("Metadata")).unwrap();
        let names: Vec<&str> = plates.iter().flat_map(|p| p.1.iter().copied()).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
        let id = |n: &str| names.iter().position(|x| *x == n).unwrap() + 2;
        let mut m = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<config>\n");
        for n in &names {
            m += &format!("  <object id=\"{}\">\n    <metadata key=\"name\" value=\"{n}\"/>\n    <metadata key=\"extruder\" value=\"1\"/>\n    <metadata face_count=\"12\"/>\n    <part id=\"1\" subtype=\"normal_part\">\n      <metadata key=\"name\" value=\"inner {n}\"/>\n      <metadata key=\"extruder\" value=\"2\"/>\n    </part>\n  </object>\n", id(n));
        }
        let mut s = String::from("<config>\n  <header>\n    <header_item key=\"X-BBL-Client-Type\" value=\"slicer\"/>\n  </header>\n");
        for (i, (name, objs, sliced)) in plates.iter().enumerate() {
            m += &format!("  <plate>\n    <metadata key=\"plater_id\" value=\"{}\"/>\n    <metadata key=\"plater_name\" value=\"{name}\"/>\n    <metadata key=\"locked\" value=\"false\"/>\n", i + 1);
            for o in *objs {
                m += &format!("    <model_instance>\n      <metadata key=\"object_id\" value=\"{}\"/>\n      <metadata key=\"instance_id\" value=\"0\"/>\n    </model_instance>\n", id(o));
            }
            m += "  </plate>\n";
            std::fs::write(src.join(format!("Metadata/plate_{}.png", i + 1)), format!("png{}", i + 1)).unwrap();
            if let Some((sec, g)) = sliced {
                s += &format!("  <plate>\n    <metadata key=\"index\" value=\"{}\"/>\n    <metadata key=\"prediction\" value=\"{sec}\"/>\n    <metadata key=\"weight\" value=\"{g}\"/>\n    <object identify_id=\"9\" name=\"x\" skipped=\"false\" />\n    <filament id=\"1\" tray_info_idx=\"GFA00\" type=\"PLA\" color=\"#C12E1F\" used_m=\"1\" used_g=\"{g}\" />\n  </plate>\n", i + 1);
            }
        }
        m += "  <assemble>\n   <assemble_item object_id=\"2\" instance_id=\"0\" />\n  </assemble>\n</config>\n";
        std::fs::write(src.join("Metadata/model_settings.config"), m).unwrap();
        std::fs::write(src.join("Metadata/slice_info.config"), s + "</config>\n").unwrap();
        std::fs::write(src.join("Metadata/project_settings.config"), r##"{"printer_model":"Bambu Lab X2D","nozzle_diameter":["0.4","0.4"],"layer_height":"0.2","filament_type":["PLA","PETG"],"filament_colour":["#C12E1F","#FFFFFF"]}"##).unwrap();
        let _ = std::fs::remove_file(at);
        crate::zip::zip_dir(&src, at).unwrap();
        std::fs::remove_dir_all(&src).unwrap();
    }

    fn project(v: &Vault, dir: &Path, name: &str) -> String {
        let pid = crate::api::dispatch(v, "projects.create", &Json::obj().with("name", name).with("category", "3d-printing").with("linkPath", dir.to_string_lossy().to_string())).unwrap().str_of("id").unwrap();
        crate::files::scan(v, &pid).unwrap();
        pid
    }
    fn clock() -> (TempDir, Vault, PathBuf, String) {
        let (t, v) = vault();
        let d = t.0.join("clock");
        std::fs::create_dir_all(&d).unwrap();
        write_3mf(&d.join("Mario Clock.3mf"), &[("Red parts", &["Hat", "Hat", "Shirt"], Some((3600, 40.5))), ("", &["Face"], Some((1800, 12.0))), ("Pipes / green", &["Pipe"], None)]);
        let pid = project(&v, &d, "Clock");
        (t, v, d, pid)
    }
    fn plates(v: &Vault, pid: &str) -> Vec<Json> {
        list(v, pid).unwrap().get("files").unwrap().as_arr().unwrap()[0].get("plates").unwrap().as_arr().unwrap().clone()
    }
    fn done(v: &Vault, pid: &str) -> Vec<i64> {
        plates(v, pid).iter().map(|p| p.get("done").unwrap().as_i64().unwrap()).collect()
    }

    #[test]
    fn a_file_with_exactly_the_jobs_name_wins_over_a_plate_that_sounds_like_it() {
        let (_t, v, d, pid) = clock();
        write_3mf(&d.join("Mario Clock Red parts.3mf"), &[("", &["Lid"], None)]);
        crate::files::scan(&v, &pid).unwrap();
        let file = |job: &str| { let at = find_plate(&v, None, job, "").unwrap().unwrap(); v.db.one("SELECT name FROM files WHERE id=?", p![at.file_id.as_str()]).unwrap().unwrap().s("name") };
        assert_eq!(file("Mario Clock Red parts"), "Mario Clock Red parts.3mf");
        assert_eq!(file("Mario Clock_Red parts"), "Mario Clock.3mf");
    }

    #[test]
    fn lists_every_plate_with_what_the_slicer_knows() {
        let (_t, v, _d, pid) = clock();
        let p = plates(&v, &pid);
        assert_eq!(p.len(), 3);
        assert_eq!(p[0].str_of("name").as_deref(), Some("Red parts"));
        assert_eq!(p[0].get("objects").unwrap().to_string(), r#"[{"count":2,"name":"Hat"},{"count":1,"name":"Shirt"}]"#);
        assert_eq!((p[0].get("seconds").unwrap().as_i64(), p[0].get("grams").unwrap().as_f64()), (Some(3600), Some(40.5)));
        assert_eq!(p[0].get("sliced").unwrap().as_bool(), Some(true));
        // not sliced yet: the filaments come from the parts' slots
        assert_eq!(p[2].get("sliced").unwrap().as_bool(), Some(false));
        assert_eq!(p[2].get("filaments").unwrap().as_arr().unwrap().len(), 2);
        let f = &list(&v, &pid).unwrap().get("files").unwrap().as_arr().unwrap()[0].clone();
        assert_eq!(f.str_of("printer").as_deref(), Some("Bambu Lab X2D"));
        let fid = f.str_of("fileId").unwrap();
        assert_eq!(picture(&v, &fid, 2).unwrap().as_str(), Some(format!("data:image/png;base64,{}", crate::files::base64(b"png2")).as_str()));
        let s = summaries(&v).unwrap();
        assert_eq!(s.get(&pid).unwrap().to_string(), r#"{"done":0,"secondsLeft":5400,"want":3}"#);
    }

    #[test]
    fn counts_wants_and_leaves_out() {
        let (_t, v, _d, pid) = clock();
        let fid = list(&v, &pid).unwrap().get("files").unwrap().as_arr().unwrap()[0].str_of("fileId").unwrap();
        set(&v, &fid, 1, &Json::obj().with("want", 3)).unwrap();
        set(&v, &fid, 1, &Json::obj().with("done", 1)).unwrap();
        set(&v, &fid, 3, &Json::obj().with("skipped", true)).unwrap();
        assert_eq!(summaries(&v).unwrap().get(&pid).unwrap().to_string(), r#"{"done":1,"secondsLeft":9000,"want":4}"#);
        assert!(timeline::list(&v, &pid, 5, None).unwrap().to_string().contains("Marked as printed: Mario Clock: Red parts"));
        assert!(set(&v, &fid, 9, &Json::obj().with("done", 1)).is_err(), "no such plate");
    }

    /// Plates get moved, renamed and added while a project is being printed.
    #[test]
    fn progress_follows_plates_that_move() {
        let (_t, v, d, pid) = clock();
        let f = d.join("Mario Clock.3mf");
        let fid = list(&v, &pid).unwrap().get("files").unwrap().as_arr().unwrap()[0].str_of("fileId").unwrap();
        set(&v, &fid, 1, &Json::obj().with("done", 1)).unwrap();
        // a new plate in front pushes the others back
        write_3mf(&f, &[("New", &["Coin"], None), ("Red parts", &["Hat", "Hat", "Shirt"], None), ("", &["Face"], None)]);
        std::fs::File::options().append(true).open(&f).unwrap().set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(9)).unwrap();
        crate::files::scan(&v, &pid).unwrap();
        assert_eq!(done(&v, &pid), vec![0, 1, 0]);
        set(&v, &fid, 3, &Json::obj().with("done", 1)).unwrap();
        assert_eq!(done(&v, &pid), vec![0, 1, 1]);
        // edited in place: still the same plate
        write_3mf(&f, &[("New", &["Coin"], None), ("Red parts", &["Hat", "Hat", "Shirt", "Button"], None), ("", &["Face"], None)]);
        std::fs::File::options().append(true).open(&f).unwrap().set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(19)).unwrap();
        crate::files::scan(&v, &pid).unwrap();
        assert_eq!(done(&v, &pid), vec![0, 1, 1]);
    }

    #[test]
    fn tells_which_plate_a_job_is() {
        let (t, v, _d, pid) = clock();
        let plate = |job: &str, file: &str| find_plate(&v, None, job, file).unwrap().map(|x| x.plate);
        assert_eq!(plate("Mario Clock_Red parts", ""), Some(1), "named plate");
        assert_eq!(plate("Mario Clock_plate_2", ""), Some(2), "numbered plate");
        assert_eq!(plate("Mario Clock_Pipes  green", ""), Some(3), "characters Windows can't have are dropped");
        assert_eq!(plate("Mario Clock", "/data/Metadata/plate_2.gcode"), Some(2), "the printer says the number");
        assert_eq!(plate("Mario Clock", ""), None, "could be any of three");
        assert_eq!(plate("Mario Clock_Something else", ""), None);
        assert_eq!(plate("Other", "/data/Metadata/plate_1.gcode"), None);
        // named plates used to match no project at all
        assert_eq!(crate::printers::match_project(&v, "Mario Clock_Red parts", "").unwrap().as_deref(), Some(pid.as_str()));
        // a sliced copy beside the project file isn't a second thing to print
        let d = t.0.join("clock");
        std::fs::copy(d.join("Mario Clock.3mf"), d.join("Mario Clock.gcode.3mf")).unwrap();
        crate::files::scan(&v, &pid).unwrap();
        assert_eq!(list(&v, &pid).unwrap().get("files").unwrap().as_arr().unwrap().len(), 1);
        assert_eq!(finished(&v, &pid, "Mario Clock_Red parts", "", 5).unwrap().map(|x| x.plate), Some(1));
        assert_eq!(done(&v, &pid), vec![1, 0, 0]);
    }

    #[test]
    fn model_files_are_listed_when_there_is_no_3mf() {
        let (t, v) = vault();
        let d = t.0.join("lamp");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("shade.stl"), "solid").unwrap();
        std::fs::write(d.join("notes.txt"), "x").unwrap();
        let pid = project(&v, &d, "Lamp");
        let l = list(&v, &pid).unwrap();
        assert_eq!(l.get("loose").unwrap().as_bool(), Some(true));
        let fid = l.get("files").unwrap().as_arr().unwrap()[0].str_of("fileId").unwrap();
        set(&v, &fid, 0, &Json::obj().with("want", 2).with("done", 1)).unwrap();
        assert_eq!(done(&v, &pid), vec![1]);
        assert_eq!(finished(&v, &pid, "shade", "/data/Metadata/plate_1.gcode", 7).unwrap().map(|x| x.plate), Some(0), "printed under the model's name");
        assert_eq!(summaries(&v).unwrap().get(&pid).unwrap().get("done").unwrap().as_i64(), Some(2));
        // broken .3mf files don't break the list
        std::fs::write(d.join("broken.3mf"), "PK").unwrap();
        crate::files::scan(&v, &pid).unwrap();
        assert_eq!(list(&v, &pid).unwrap().get("files").unwrap().as_arr().unwrap().len(), 1);
    }

    /// A form saving a project's details while a print is logged must not
    /// wipe the history.
    #[test]
    fn the_print_history_survives_the_details_form() {
        let (_t, v, _d, pid) = clock();
        edit_log(&v, &pid, &Json::obj().with("entry", Json::obj().with("result", "success").with("notes", "one"))).unwrap();
        crate::projects::update(&v, &pid, &Json::obj().with("module", Json::obj().with("material", "PLA"))).unwrap();
        let m = module_of(&v, &pid).unwrap();
        assert_eq!((m.str_of("material").as_deref(), m.get("printLog").unwrap().as_arr().unwrap().len()), (Some("PLA"), 1));
        assert!(edit_log(&v, &pid, &Json::obj().with("index", 0).with("was", "other").with("remove", true)).is_err());
        edit_log(&v, &pid, &Json::obj().with("index", 0).with("was", "one").with("notes", "warped")).unwrap();
        assert_eq!(edit_log(&v, &pid, &Json::obj().with("index", 0).with("was", "warped").with("remove", true)).unwrap().as_arr().unwrap().len(), 0);
    }
}
