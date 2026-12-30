//! Renaming, deleting, and editing text files.

use super::*;

/// Validates a new file name for Windows and other platforms.
pub fn validate_file_name(name: &str) -> Result<String, String> {
    let n = name.trim().trim_end_matches(['.', ' ']).to_string();
    if n.is_empty() || n == "." || n == ".." {
        return Err("Enter a file name".into());
    }
    if let Some(c) = n.chars().find(|c| matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || (*c as u32) < 32) {
        return Err(format!("File names can't contain {}", if c.is_control() { "control characters".to_string() } else { format!("“{c}”") }));
    }
    let stem = n.split('.').next().unwrap_or("").to_ascii_uppercase();
    const RESERVED: &[&str] = &["CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9"];
    if RESERVED.contains(&stem.as_str()) {
        return Err(format!("“{n}” is a reserved name on Windows"));
    }
    if n.len() > 240 {
        return Err("That name is too long".into());
    }
    Ok(n)
}

/// Renames a file on disk, keeping its identity (notes, links, history).
pub fn rename(v: &Vault, file_id: &str, new_name: &str) -> DbResult<Json> {
    let f = v.db.one("SELECT * FROM files WHERE id=?", p![file_id])?.ok_or("File not found")?;
    if f.s("state") != "present" {
        return Err("Only files that exist on disk can be renamed".into());
    }
    let name = validate_file_name(new_name)?;
    if name == f.s("name") {
        return get(v, file_id);
    }
    let pid = f.s("project_id");
    let root = projects::root_of(v, &pid)?;
    let old_rel = f.s("rel_path");
    let new_rel = match old_rel.rsplit_once('/') {
        Some((dir, _)) => format!("{dir}/{name}"),
        None => name.clone(),
    };
    let from = safe_join(&root, &old_rel)?;
    let to = safe_join(&root, &new_rel)?;
    let case_only = old_rel.to_lowercase() == new_rel.to_lowercase();
    if !case_only && to.exists() {
        return Err(format!("“{name}” already exists in that folder"));
    }
    // a remembered missing/deleted record may still hold that path
    if let Some(o) = v.db.one("SELECT id, state FROM files WHERE project_id=? AND rel_path=? AND id!=?", p![pid.clone(), new_rel.clone(), file_id])? {
        let has_docs = v.db.scalar_i64("SELECT count(*) FROM file_docs WHERE file_id=? AND (purpose!='' OR notes_md!='')", p![o.s("id")])? > 0;
        if o.s("state") == "present" || has_docs {
            return Err(format!("Mothball still has notes for an earlier “{name}” in this folder. Forget that record first (it's listed under Filter → Missing/Deleted)."));
        }
        v.db.exec("DELETE FROM files WHERE id=?", p![o.s("id")])?;
        search::unindex(v, "file", &o.s("id"))?;
    }
    std::fs::rename(&from, &to).map_err(|e| format!("Could not rename (is the file open in another program?): {e}"))?;
    let ext = extension_of(&name);
    v.db.exec(
        "UPDATE files SET rel_path=?, name=?, ext=?, kind=? WHERE id=?",
        p![new_rel.clone(), name.clone(), ext.clone(), classify(&ext), file_id],
    )?;
    event(v, &pid, file_id, "renamed", &format!("{old_rel} → {new_rel} (in Mothball)"), f.os("sha256").as_deref())?;
    timeline::add(v, &pid, "files", &format!("Renamed {old_rel} → {name}"), "", Some(("file", file_id)), false)?;
    search::index_file(v, file_id)?;
    get(v, file_id)
}

#[cfg(windows)]
pub(crate) fn to_recycle_bin(path: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let method = if path.is_dir() { "DeleteDirectory" } else { "DeleteFile" };
    // Path goes through an environment variable, never into the script text.
    let script = format!("Add-Type -AssemblyName Microsoft.VisualBasic; [Microsoft.VisualBasic.FileIO.FileSystem]::{method}($env:PV_TARGET, 'OnlyErrorDialogs', 'SendToRecycleBin')");
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script.as_str()])
        .env("PV_TARGET", path)
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| format!("could not start PowerShell: {e}"))?;
    if !out.status.success() || path.exists() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn to_recycle_bin(path: &Path) -> Result<(), String> {
    // No system trash here (tests and the dev server only).
    if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) }.map_err(|e| e.to_string())
}

/// Deletes files: keeps a verified copy in the version store, then moves the
/// file to the Recycle Bin. The record stays (state `deleted`) so notes and
/// history survive and the file can be restored from Mothball.
pub fn delete(v: &Vault, file_ids: &[String]) -> DbResult<Json> {
    let mut deleted = Vec::new();
    let mut errors = Vec::new();
    let mut projects_touched = HashSet::new();
    for fid in file_ids {
        let res = (|| -> DbResult<String> {
            let f = v.db.one("SELECT * FROM files WHERE id=?", p![fid.clone()])?.ok_or("File not found")?;
            if f.s("state") != "present" {
                return Err(format!("{} is not on disk", f.s("rel_path")));
            }
            let pid = f.s("project_id");
            let root = projects::root_of(v, &pid)?;
            let path = safe_join(&root, &f.s("rel_path"))?;
            let sha = sha256_file(&path).map_err(|e| format!("{}: {e}", f.s("rel_path")))?;
            crate::versions::ensure_stored(v, &f, &path, &sha, "before-delete")?;
            to_recycle_bin(&path).map_err(|e| format!("{}: could not move to the Recycle Bin ({e}). Nothing was deleted.", f.s("rel_path")))?;
            v.db.exec("UPDATE files SET state='deleted', changed_since_review=0, sha256=? WHERE id=?", p![sha.clone(), fid.clone()])?;
            v.db.exec("DELETE FROM reconcile_reviews WHERE missing_file_id=? OR candidate_file_id=?", p![fid.clone(), fid.clone()])?;
            event(v, &pid, fid, "deleted", "Deleted in Mothball (moved to the Recycle Bin; a copy is kept in History)", Some(&sha))?;
            search::unindex(v, "file", fid)?;
            projects_touched.insert(pid);
            Ok(f.s("rel_path"))
        })();
        match res {
            Ok(p) => deleted.push(Json::from(p)),
            Err(e) => errors.push(Json::from(e)),
        }
    }
    for pid in &projects_touched {
        let n = deleted.len();
        timeline::add(v, pid, "files", &format!("Deleted {n} file{}", if n == 1 { "" } else { "s" }), "", None, false)?;
    }
    Ok(Json::obj().with("deleted", Json::Arr(deleted)).with("errors", Json::Arr(errors)))
}

/// "Remove from Mothball": stops tracking a file without touching it on
/// disk. Adds an exact-path ignore rule (so the next scan doesn't re-add it)
/// and removes its record, notes, links and tags. Stored versions are removed
/// too unless `keep_versions`.
pub fn stop_tracking(v: &Vault, file_ids: &[String], keep_versions: bool) -> DbResult<Json> {
    let mut removed = Vec::new();
    for fid in file_ids {
        let Some(f) = v.db.one("SELECT * FROM files WHERE id=?", p![fid.clone()])? else { continue };
        let pid = f.s("project_id");
        let rel = f.s("rel_path");
        let rules = v.db.one("SELECT ignore_globs FROM projects WHERE id=?", p![pid.clone()])?.map(|r| r.s("ignore_globs")).unwrap_or_default();
        let rule = if rel.contains('/') { rel.clone() } else { format!("./{rel}").replace("./", "/") };
        if !rules.lines().any(|l| l.trim().eq_ignore_ascii_case(&rule)) {
            let new_rules = if rules.trim().is_empty() { rule.clone() } else { format!("{}\n{rule}", rules.trim_end()) };
            v.db.exec("UPDATE projects SET ignore_globs=? WHERE id=?", p![new_rules, pid.clone()])?;
        }
        if keep_versions {
            // versions reference the file row; keep it hidden as 'untracked' instead of deleting
            v.db.exec("UPDATE files SET state='deleted' WHERE id=?", p![fid.clone()])?;
        } else {
            v.db.exec("DELETE FROM links WHERE (a_type='file' AND a_id=?) OR (b_type='file' AND b_id=?)", p![fid.clone(), fid.clone()])?;
            v.db.exec("DELETE FROM entity_tags WHERE entity_type='file' AND entity_id=?", p![fid.clone()])?;
            for r in v.db.query("SELECT id FROM file_versions WHERE file_id=?", p![fid.clone()])? {
                search::unindex(v, "backup", &r.s("id"))?;
            }
            v.db.exec("DELETE FROM files WHERE id=?", p![fid.clone()])?;
        }
        search::unindex(v, "file", fid)?;
        timeline::add(v, &pid, "files", &format!("Stopped tracking {rel} (file left on disk)"), "", None, false)?;
        removed.push(Json::from(rel));
    }
    if !keep_versions {
        crate::versions::gc(v)?;
    }
    Ok(Json::obj().with("removed", Json::Arr(removed)))
}

/// Brings back a file deleted through Mothball from its stored copy.
pub fn restore_deleted(v: &Vault, file_id: &str) -> DbResult<Json> {
    let f = v.db.one("SELECT * FROM files WHERE id=?", p![file_id])?.ok_or("File not found")?;
    if f.s("state") == "present" {
        return Err("The file is already on disk".into());
    }
    let root = projects::root_of(v, &f.s("project_id"))?;
    if safe_join(&root, &f.s("rel_path"))?.exists() {
        return Err("A file already exists at that location; rescan the project".into());
    }
    // the content it had when it was deleted (or last seen), which may be an
    // older version than the newest one: deleting doesn't store it again when
    // an earlier version already has the same bytes
    let ver = v
        .db
        .one("SELECT id FROM file_versions WHERE file_id=? AND sha256=? ORDER BY created_at DESC LIMIT 1", p![file_id, f.os("sha256").unwrap_or_default()])?
        .or(v.db.one("SELECT id FROM file_versions WHERE file_id=? ORDER BY created_at DESC LIMIT 1", p![file_id])?)
        .ok_or("No stored copy of this file exists, so it can't be restored here. Check the Recycle Bin.")?;
    crate::versions::restore(v, &ver.s("id"))?;
    get(v, file_id)
}

// ------------------------------------------------------------------ editing

pub const MAX_EDIT_BYTES: u64 = 8 * 1024 * 1024;

/// Loads a file for the built-in editor. Only UTF-8 text is editable, so a
/// save can never mangle a binary or differently-encoded file.
pub fn read_text(v: &Vault, file_id: &str) -> DbResult<Json> {
    let f = v.db.one("SELECT * FROM files WHERE id=?", p![file_id])?.ok_or("File not found")?;
    if f.s("state") != "present" {
        return Err("The file is missing on disk".into());
    }
    let root = projects::root_of(v, &f.s("project_id"))?;
    let path = safe_join(&root, &f.s("rel_path"))?;
    let md = std::fs::metadata(&path).map_err(|e| e.to_string())?;
    if md.len() > MAX_EDIT_BYTES {
        return Err(format!("This file is {} MB, too large for the built-in editor. Open it in its own program.", md.len() / 1048576));
    }
    let bytes = std::fs::read(&path).map_err(|e| format!("Cannot read the file: {e}"))?;
    if bytes.iter().take(8000).any(|b| *b == 0) {
        return Err("This is a binary file; it can't be edited as text.".into());
    }
    let bom = bytes.starts_with(&[0xEF, 0xBB, 0xBF]);
    let body = if bom { &bytes[3..] } else { &bytes[..] };
    let text = String::from_utf8(body.to_vec()).map_err(|_| "This file isn't UTF-8 text, so editing it here could damage it. Open it in its own program.".to_string())?;
    let crlf = text.contains("\r\n");
    let readonly = md.permissions().readonly();
    Ok(Json::obj()
        .with("text", text)
        .with("sha256", crate::util::sha256_bytes(&bytes))
        .with("eol", if crlf { "crlf" } else { "lf" })
        .with("bom", bom)
        .with("readonly", readonly)
        .with("path", f.s("rel_path")))
}

/// Saves editor content. Refuses if the file changed on disk since it was
/// opened (`expected_sha`), unless the caller passes the new on-disk hash.
/// The previous content is stored as a version first; the write is atomic.
pub fn write_text(v: &Vault, file_id: &str, text: &str, expected_sha: &str, eol: &str, bom: bool) -> DbResult<Json> {
    let f = v.db.one("SELECT * FROM files WHERE id=?", p![file_id])?.ok_or("File not found")?;
    let pid = f.s("project_id");
    let root = projects::root_of(v, &pid)?;
    let path = safe_join(&root, &f.s("rel_path"))?;
    let current = sha256_file(&path).map_err(|e| format!("Cannot read the file before saving: {e}"))?;
    if current != expected_sha {
        return Err(format!("CONFLICT:{current}:The file was changed on disk after you opened it."));
    }
    crate::versions::ensure_stored(v, &f, &path, &current, "before-edit")?;
    let normalized = text.replace("\r\n", "\n");
    let body = if eol == "crlf" { normalized.replace('\n', "\r\n") } else { normalized };
    let mut bytes = Vec::with_capacity(body.len() + 3);
    if bom {
        bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    }
    bytes.extend_from_slice(body.as_bytes());
    let dir = path.parent().ok_or("bad path")?;
    let tmp = dir.join(format!(".pv-tmp-{}", &new_id()[..8]));
    std::fs::write(&tmp, &bytes).map_err(|e| format!("Cannot write: {e}"))?;
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("Could not save (is the file open and locked in another program?): {e}"));
    }
    let new_sha = crate::util::sha256_bytes(&bytes);
    // Record the save on the file row, so the scan below sees it as already
    // known instead of reporting it as a change made outside the app.
    if let Ok(m) = std::fs::metadata(&path) {
        let mtime = m.modified().map(system_time_ms).unwrap_or(0);
        let now = now_ms();
        v.db.exec(
            "UPDATE files SET size=?, mtime=?, sha256=?, last_seen=?, last_changed=? WHERE id=?",
            p![m.len() as i64, mtime, new_sha.clone(), now, now, file_id],
        )?;
        if current != new_sha {
            event(v, &pid, file_id, "modified", "Edited in Mothball", Some(&new_sha))?;
        }
    }
    if current != new_sha {
        timeline::add_file_edit(v, &pid, file_id, &f.s("rel_path"), &current, &new_sha)?;
    }
    scan(v, &pid)?;
    v.db.exec("UPDATE files SET changed_since_review=0 WHERE id=?", p![file_id])?;
    Ok(Json::obj().with("sha256", new_sha))
}
