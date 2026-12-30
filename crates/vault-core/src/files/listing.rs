//! Reading: lists, details, history, previews.

use super::*;

fn file_json(r: &Row) -> Json {
    Json::obj()
        .with("id", r.s("id"))
        .with("path", r.s("rel_path"))
        .with("name", r.s("name"))
        .with("ext", r.s("ext"))
        .with("kind", r.s("kind"))
        .with("size", r.i("size"))
        .with("mtime", r.i("mtime"))
        .with("sha256", r.os("sha256"))
        .with("state", r.s("state"))
        .with("firstSeen", r.i("first_seen"))
        .with("lastChanged", r.i("last_changed"))
        .with("changedSinceReview", r.b("changed_since_review"))
        .with("hasDocs", r.i("has_docs") > 0)
        .with("purpose", r.s("purpose"))
        .with("versions", r.i("version_count"))
}

const FILE_SELECT: &str = "SELECT f.*, COALESCE(d.purpose,'') AS purpose,
    (d.file_id IS NOT NULL AND (d.purpose!='' OR d.notes_md!='' OR d.warnings!='')) AS has_docs,
    (SELECT count(*) FROM file_versions fv WHERE fv.file_id=f.id) AS version_count
    FROM files f LEFT JOIN file_docs d ON d.file_id=f.id";

pub fn list(v: &Vault, project_id: &str, filter: &Json) -> DbResult<Json> {
    let q = filter.str_of("query").unwrap_or_default().to_lowercase();
    let kind = filter.str_of("kind");
    let state = filter.str_of("state");
    let dir = filter.str_of("dir");
    let only_changed = filter.get("changedOnly").and_then(|x| x.as_bool()).unwrap_or(false);
    let undocumented = filter.get("undocumented").and_then(|x| x.as_bool()).unwrap_or(false);
    let limit = filter.get("limit").and_then(|x| x.as_i64()).unwrap_or(5000).clamp(1, 50000);
    let ext_list: Option<Vec<String>> = filter.get("exts").and_then(|x| x.as_arr()).map(|a| a.iter().filter_map(|e| e.as_str()).map(|e| e.to_lowercase()).collect());
    let has_exts = ext_list.is_some();
    let exts = ext_list.unwrap_or_default().join(",");
    let like = format!("%{}%", q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
    let dir_like = dir.as_ref().map(|d| format!("{}/%", d.trim_end_matches('/').replace('%', "\\%").replace('_', "\\_")));
    // column headers: each has a natural first direction (biggest, newest,
    // A to Z); "reverse" flips it. The path breaks ties so the order is stable.
    let rev = filter.get("reverse").and_then(|x| x.as_bool()).unwrap_or(false);
    let (col, desc) = match filter.str_of("sort").as_deref() {
        Some("size") => ("f.size", true),
        Some("changed") => ("f.last_changed", true),
        Some("name") => ("f.name COLLATE NOCASE", false),
        _ => ("f.rel_path COLLATE NOCASE", false),
    };
    let sort = format!("{col} {}, f.rel_path COLLATE NOCASE", if desc != rev { "DESC" } else { "ASC" });
    let rows = v.db.query(
        &format!(
            "{FILE_SELECT} WHERE f.project_id=? AND (?='' OR lower(f.rel_path) LIKE ? ESCAPE '\\')
             AND (? IS NULL OR f.kind=?) AND (CASE WHEN ? IS NULL THEN f.state!='deleted' ELSE f.state=? END) AND (? IS NULL OR f.rel_path LIKE ? ESCAPE '\\')
             AND (?=0 OR f.changed_since_review=1) AND (?=0 OR d.file_id IS NULL OR (d.purpose='' AND d.notes_md=''))
             AND (?=0 OR instr(',' || ? || ',', ',' || f.ext || ',')>0)
             ORDER BY {sort} LIMIT ?"
        ),
        p![project_id, q.clone(), like, kind.clone(), kind, state.clone(), state, dir_like.clone(), dir_like, only_changed, undocumented, has_exts, exts, limit],
    )?;
    Ok(Json::Arr(rows.iter().map(file_json).collect()))
}

pub fn get(v: &Vault, file_id: &str) -> DbResult<Json> {
    let r = v.db.one(&format!("{FILE_SELECT} WHERE f.id=?"), p![file_id])?.ok_or("File not found")?;
    let mut j = file_json(&r);
    let root = projects::root_of(v, &r.s("project_id"))?;
    j.set("projectId", r.s("project_id"));
    j.set("absPath", safe_join(&root, &r.s("rel_path"))?.to_string_lossy().to_string());
    j.set("tags", projects::tags_for(v, "file", file_id)?);
    j.set("docs", docs_get(v, file_id)?);
    j.set("events", events(v, file_id, 100)?);
    j.set("links", crate::knowledge::links_for(v, "file", file_id)?);
    j.set("duplicates", Json::Arr(match r.os("sha256") {
        Some(h) => v
            .db
            .query("SELECT id, rel_path FROM files WHERE project_id=? AND sha256=? AND id!=? AND state='present'", p![r.s("project_id"), h, file_id])?
            .iter()
            .map(|d| Json::obj().with("id", d.s("id")).with("path", d.s("rel_path")))
            .collect(),
        None => vec![],
    }));
    if r.s("ext") == "stl" && r.s("state") == "present" {
        if let Ok(ap) = safe_join(&root, &r.s("rel_path")) {
            if let Some((x, y, z)) = stl_dimensions(&ap) {
                j.set("meshDimensionsMm", Json::Arr(vec![x.into(), y.into(), z.into()]));
            }
        }
    }
    Ok(j)
}

/// Folder tree of present+missing files: [{path, files, bytes}] per directory.
pub fn dirs(v: &Vault, project_id: &str) -> DbResult<Json> {
    let rows = v.db.query("SELECT rel_path, size FROM files WHERE project_id=? AND state!='deleted'", p![project_id])?;
    let mut agg: BTreeMap<String, (i64, i64)> = BTreeMap::new();
    for r in &rows {
        let rp = r.s("rel_path");
        let mut cur = String::new();
        let parts: Vec<&str> = rp.split('/').collect();
        agg.entry(String::new()).or_default();
        for seg in &parts[..parts.len().saturating_sub(1)] {
            cur = if cur.is_empty() { seg.to_string() } else { format!("{cur}/{seg}") };
            let e = agg.entry(cur.clone()).or_default();
            e.0 += 1;
            e.1 += r.i("size");
        }
        let e = agg.entry(String::new()).or_default();
        e.0 += 1;
        e.1 += r.i("size");
    }
    Ok(Json::Arr(agg.into_iter().map(|(k, (n, b))| Json::obj().with("path", k).with("files", n).with("bytes", b)).collect()))
}

/// The project's file-type groups (from its category) with file counts, plus
/// an "Other files" group for every extension no group covers, so nothing in
/// the project is ever hidden by the type chips. `found` lists the extensions
/// actually present in each group, most common first.
pub fn groups(v: &Vault, project_id: &str) -> DbResult<Json> {
    let pr = v.db.one("SELECT category FROM projects WHERE id=?", p![project_id])?.ok_or("Project not found")?;
    let rows = v.db.query("SELECT ext, count(*) AS n, coalesce(sum(size),0) AS b FROM files WHERE project_id=? AND state='present' GROUP BY ext ORDER BY n DESC, ext", p![project_id])?;
    let mut counts: Vec<(String, i64)> = rows.iter().map(|r| (r.s("ext"), r.i("n"))).collect();
    let sizes: std::collections::HashMap<String, i64> = rows.iter().map(|r| (r.s("ext"), r.i("b"))).collect();
    let found = |exts: &[String], counts: &[(String, i64)]| -> (i64, Json) {
        let hits: Vec<&(String, i64)> = counts.iter().filter(|(e, _)| exts.contains(e)).collect();
        (hits.iter().map(|(_, n)| n).sum(), Json::Arr(hits.iter().map(|(e, n)| Json::obj().with("ext", e.as_str()).with("count", *n).with("bytes", sizes.get(e).copied().unwrap_or(0))).collect()))
    };
    let bytes_of = |exts: &[String]| -> i64 { exts.iter().filter_map(|e| sizes.get(e)).sum() };
    let mut out = Vec::new();
    let mut covered: Vec<String> = Vec::new();
    let defs = crate::profiles::groups(&pr.s("category"));
    for g in &defs {
        let exts: Vec<String> = g.exts.iter().map(|e| e.to_string()).collect();
        let (n, f) = found(&exts, &counts);
        let b = bytes_of(&exts);
        covered.extend(exts.iter().cloned());
        out.push(
            Json::obj()
                .with("id", g.id)
                .with("label", g.label)
                .with("hint", g.hint)
                .with("count", n)
                .with("bytes", b)
                .with("found", f)
                .with("exts", Json::Arr(exts.into_iter().map(Json::from).collect())),
        );
    }
    if !defs.is_empty() {
        counts.retain(|(e, _)| !covered.contains(e));
        let other: Vec<String> = counts.iter().map(|(e, _)| e.clone()).collect();
        let (n, f) = found(&other, &counts);
        if n > 0 {
            out.push(
                Json::obj()
                    .with("id", "other")
                    .with("label", "Other files")
                    .with("hint", "File types this project type doesn't group")
                    .with("count", n)
                    .with("bytes", bytes_of(&other))
                    .with("found", f)
                    .with("exts", Json::Arr(other.into_iter().map(Json::from).collect())),
            );
        }
    }
    Ok(Json::Arr(out))
}

/// A file's activity, newest first. Content changes carry `from` (what it
/// was before) and `to`, so the change can be shown as a diff whether it was
/// made in Mothball or outside it (another editor, a dropped-in file).
pub fn events(v: &Vault, file_id: &str, limit: i64) -> DbResult<Json> {
    let rows = v.db.query("SELECT * FROM file_events WHERE file_id=? ORDER BY at ASC, rowid ASC", p![file_id])?;
    let versions = v.db.query("SELECT sha256, created_at FROM file_versions WHERE file_id=? ORDER BY created_at ASC", p![file_id])?;
    let mut last: Option<String> = None;
    let mut out: Vec<Json> = Vec::new();
    for r in &rows {
        let sha = r.os("sha256");
        let mut j = Json::obj().with("id", r.s("id")).with("kind", r.s("kind")).with("detail", r.s("detail")).with("sha256", sha.clone()).with("at", r.i("at")).with("note", r.s("note"));
        if matches!(r.s("kind").as_str(), "modified" | "restored-version") {
            // before this change: the last content seen, or the last version stored before it
            // (a stored copy can share the change's millisecond; the new content itself is not "before")
            let before = last.clone().or_else(|| versions.iter().rfind(|x| x.i("created_at") <= r.i("at") && x.os("sha256") != sha).map(|x| x.s("sha256")));
            if let (Some(b), Some(a)) = (before, sha.clone()) {
                if b != a {
                    j.set("from", b);
                    j.set("to", a);
                }
            }
        }
        if sha.is_some() {
            last = sha;
        }
        out.push(j);
    }
    out.reverse();
    out.truncate(limit.max(0) as usize);
    Ok(Json::Arr(out))
}

pub fn mark_reviewed(v: &Vault, file_ids: &[String]) -> DbResult<()> {
    v.db.tx(|db| {
        for id in file_ids {
            db.exec("UPDATE files SET changed_since_review=0 WHERE id=?", p![id.clone()])?;
        }
        Ok(())
    })
}

/// Text preview (first `max` bytes) for supported text formats.
pub fn preview_text(v: &Vault, file_id: &str, max: usize) -> DbResult<Json> {
    let r = v.db.one("SELECT project_id, rel_path, ext, size, state FROM files WHERE id=?", p![file_id])?.ok_or("File not found")?;
    if r.s("state") != "present" {
        return Err("File is missing on disk".into());
    }
    let root = projects::root_of(v, &r.s("project_id"))?;
    let ap = safe_join(&root, &r.s("rel_path"))?;
    use std::io::Read;
    let mut f = std::fs::File::open(&ap).map_err(|e| format!("Cannot read {}: {e}", ap.display()))?;
    let mut buf = vec![0u8; max.min(2 * 1024 * 1024)];
    let n = f.read(&mut buf).map_err(|e| e.to_string())?;
    buf.truncate(n);
    let binary = buf.iter().take(8000).any(|b| *b == 0);
    if binary && !is_text_ext(&r.s("ext")) {
        return Ok(Json::obj().with("binary", true));
    }
    Ok(Json::obj()
        .with("binary", false)
        .with("text", String::from_utf8_lossy(&buf).to_string())
        .with("truncated", (n as i64) < r.i("size")))
}

/// Reads an image as base64 (for previews) — bounded size.
pub fn read_base64(v: &Vault, file_id: &str, max_bytes: u64) -> DbResult<Json> {
    let r = v.db.one("SELECT project_id, rel_path, size, ext FROM files WHERE id=?", p![file_id])?.ok_or("File not found")?;
    if r.i("size") as u64 > max_bytes {
        return Err("File too large to preview".into());
    }
    let root = projects::root_of(v, &r.s("project_id"))?;
    let data = std::fs::read(safe_join(&root, &r.s("rel_path"))?).map_err(|e| e.to_string())?;
    let mime = match r.s("ext").as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        _ => "application/octet-stream",
    };
    Ok(Json::obj().with("mime", mime).with("base64", base64(&data)))
}

fn model_path(v: &Vault, file_id: &str) -> DbResult<(std::path::PathBuf, String)> {
    let r = v.db.one("SELECT project_id, rel_path, ext, state FROM files WHERE id=?", p![file_id])?.ok_or("File not found")?;
    if r.s("state") != "present" {
        return Err("The file is not on disk".into());
    }
    let root = projects::root_of(v, &r.s("project_id"))?;
    Ok((safe_join(&root, &r.s("rel_path"))?, r.s("ext")))
}

/// Triangles for the 3D preview (STL, OBJ, 3MF).
pub fn mesh(v: &Vault, file_id: &str) -> DbResult<Json> {
    let (path, ext) = model_path(v, file_id)?;
    crate::models::preview_mesh(&path, &ext)
}

/// Print information stored in a .3mf (printer, filaments, time, thumbnail…).
pub fn threemf_info(v: &Vault, file_id: &str) -> DbResult<Json> {
    let (path, ext) = model_path(v, file_id)?;
    if ext != "3mf" {
        return Err("Not a .3mf file".into());
    }
    crate::models::threemf_info(&path)
}

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        s.push(T[(n >> 18) as usize & 63] as char);
        s.push(T[(n >> 12) as usize & 63] as char);
        s.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        s.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    s
}

/// Bounding box of an STL (binary or ASCII), in model units (normally mm).
pub fn stl_dimensions(p: &Path) -> Option<(f64, f64, f64)> {
    let md = std::fs::metadata(p).ok()?;
    if md.len() > 512 * 1024 * 1024 {
        return None;
    }
    let data = std::fs::read(p).ok()?;
    let mut mn = [f64::MAX; 3];
    let mut mx = [f64::MIN; 3];
    let mut push = |v: [f64; 3]| {
        for i in 0..3 {
            mn[i] = mn[i].min(v[i]);
            mx[i] = mx[i].max(v[i]);
        }
    };
    let binary_ok = data.len() >= 84 && {
        let n = u32::from_le_bytes([data[80], data[81], data[82], data[83]]) as usize;
        84 + n * 50 == data.len()
    };
    let mut any = false;
    if binary_ok {
        let n = (data.len() - 84) / 50;
        for t in 0..n {
            let base = 84 + t * 50 + 12;
            for k in 0..3 {
                let o = base + k * 12;
                let f = |i: usize| f32::from_le_bytes([data[o + i], data[o + i + 1], data[o + i + 2], data[o + i + 3]]) as f64;
                push([f(0), f(4), f(8)]);
                any = true;
            }
        }
    } else {
        let text = String::from_utf8_lossy(&data);
        for line in text.lines() {
            let mut it = line.split_whitespace();
            if it.next().map(|w| w.eq_ignore_ascii_case("vertex")) == Some(true) {
                let v: Vec<f64> = it.filter_map(|x| x.parse().ok()).collect();
                if v.len() == 3 {
                    push([v[0], v[1], v[2]]);
                    any = true;
                }
            }
        }
    }
    if !any {
        return None;
    }
    let r = |x: f64| (x * 1000.0).round() / 1000.0;
    Some((r(mx[0] - mn[0]), r(mx[1] - mn[1]), r(mx[2] - mn[2])))
}
