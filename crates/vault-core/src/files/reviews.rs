//! Changes that need a look, notes on changes, and forgetting files.

use super::*;

pub fn reviews(v: &Vault, project_id: &str) -> DbResult<Json> {
    let rows = v.db.query(
        "SELECT r.id, r.reason, r.created_at,
                m.id AS mid, m.rel_path AS mpath, m.size AS msize,
                c.id AS cid, c.rel_path AS cpath, c.size AS csize,
                (SELECT count(*) FROM file_docs d WHERE d.file_id=m.id AND (d.purpose!='' OR d.notes_md!='')) AS mdoc
         FROM reconcile_reviews r JOIN files m ON m.id=r.missing_file_id JOIN files c ON c.id=r.candidate_file_id
         WHERE r.project_id=? ORDER BY r.created_at",
        p![project_id],
    )?;
    Ok(Json::Arr(
        rows.iter()
            .map(|r| {
                Json::obj()
                    .with("id", r.s("id"))
                    .with("reason", r.s("reason"))
                    .with("missing", Json::obj().with("id", r.s("mid")).with("path", r.s("mpath")).with("size", r.i("msize")).with("hasDocs", r.i("mdoc") > 0))
                    .with("candidate", Json::obj().with("id", r.s("cid")).with("path", r.s("cpath")).with("size", r.i("csize")))
            })
            .collect(),
    ))
}

/// Resolves a review. `accept` = the candidate IS the missing file: the
/// candidate's location is merged into the original identity (keeping all
/// documentation/history) and the candidate row is removed. `reject` = they
/// are different files; the review is dismissed.
pub fn resolve_review(v: &Vault, review_id: &str, accept: bool) -> DbResult<Json> {
    let r = v.db.one("SELECT * FROM reconcile_reviews WHERE id=?", p![review_id])?.ok_or("Review not found")?;
    let (pid, mid, cid) = (r.s("project_id"), r.s("missing_file_id"), r.s("candidate_file_id"));
    v.db.tx(|db| {
        if accept {
            let c = db.one("SELECT * FROM files WHERE id=?", p![cid.clone()])?.ok_or("Candidate no longer exists")?;
            let m = db.one("SELECT * FROM files WHERE id=?", p![mid.clone()])?.ok_or("File no longer exists")?;
            if m.s("state") != "missing" {
                return Err("The original file is present again; this review is obsolete.".into());
            }
            // move candidate-owned data to the original identity, then drop candidate
            db.exec("UPDATE OR IGNORE links SET a_id=? WHERE a_type='file' AND a_id=?", p![mid.clone(), cid.clone()])?;
            db.exec("UPDATE OR IGNORE links SET b_id=? WHERE b_type='file' AND b_id=?", p![mid.clone(), cid.clone()])?;
            db.exec("UPDATE OR IGNORE entity_tags SET entity_id=? WHERE entity_type='file' AND entity_id=?", p![mid.clone(), cid.clone()])?;
            let cand_doc = db.one("SELECT 1 FROM file_docs WHERE file_id=? AND (purpose!='' OR notes_md!='')", p![cid.clone()])?;
            let orig_doc = db.one("SELECT 1 FROM file_docs WHERE file_id=?", p![mid.clone()])?;
            if cand_doc.is_some() && orig_doc.is_some() {
                return Err("Both files have documentation. Copy what you need from the newer one, clear it, then accept.".into());
            }
            if cand_doc.is_some() {
                db.exec("UPDATE file_docs SET file_id=? WHERE file_id=?", p![mid.clone(), cid.clone()])?;
            }
            search::unindex(v, "file", &cid)?;
            db.exec("DELETE FROM files WHERE id=?", p![cid.clone()])?;
            let changed = c.os("sha256") != m.os("sha256");
            db.exec(
                "UPDATE files SET rel_path=?, name=?, ext=?, kind=?, size=?, mtime=?, sha256=?, state='present', last_seen=?,
                   changed_since_review = CASE WHEN ? THEN 1 ELSE changed_since_review END,
                   last_changed = CASE WHEN ? THEN ? ELSE last_changed END WHERE id=?",
                p![c.s("rel_path"), c.s("name"), c.s("ext"), c.s("kind"), c.i("size"), c.i("mtime"), c.os("sha256"), now_ms(), changed, changed, now_ms(), mid.clone()],
            )?;
            event(v, &pid, &mid, "relinked", &format!("{} → {} (confirmed by user)", m.s("rel_path"), c.s("rel_path")), c.os("sha256").as_deref())?;
            db.exec("DELETE FROM reconcile_reviews WHERE missing_file_id=? OR candidate_file_id=? OR candidate_file_id=?", p![mid.clone(), cid.clone(), mid.clone()])?;
        } else {
            db.exec("DELETE FROM reconcile_reviews WHERE id=?", p![review_id])?;
        }
        Ok(())
    })?;
    if accept {
        search::index_file(v, &mid)?;
    }
    Ok(Json::obj().with("ok", true))
}

/// Permanently forgets a missing file's record (and its documentation).
/// Drops a file record (the file on disk is untouched), with its automatic
/// copies' search entries; call versions::gc afterwards to free their data.
pub(super) fn drop_record(v: &Vault, db: &crate::db::Db, fid: &str) -> DbResult<()> {
    for r in db.query("SELECT id FROM file_versions WHERE file_id=?", p![fid])? {
        search::unindex(v, "backup", &r.s("id"))?;
    }
    search::unindex(v, "file", fid)?;
    db.exec("DELETE FROM files WHERE id=?", p![fid])?;
    Ok(())
}

/// Whether a file record holds anything the user made: notes, links, tags or
/// a backup they made (named, or kept on save). Automatic copies don't count:
/// Mothball made those itself. Records without any can be dropped without
/// losing work.
pub fn has_user_data(db: &crate::db::Db, fid: &str) -> DbResult<bool> {
    Ok(db.scalar_i64(
        "SELECT EXISTS(SELECT 1 FROM file_docs WHERE file_id=?1 AND (purpose!='' OR notes_md!='' OR warnings!='' OR custom_json NOT IN ('','{}')))
             OR EXISTS(SELECT 1 FROM links WHERE (a_type='file' AND a_id=?1) OR (b_type='file' AND b_id=?1))
             OR EXISTS(SELECT 1 FROM entity_tags WHERE entity_type='file' AND entity_id=?1)
             OR EXISTS(SELECT 1 FROM file_versions WHERE file_id=?1 AND (name!='' OR note!='' OR reason IN ('manual','pre-save','post-save')))",
        p![fid],
    )? == 1)
}

/// "Ignore folder": stops tracking a whole folder. With `anywhere`, every
/// folder with that name (`name/`); otherwise just this folder (`/a/b/`).
/// Records under it that hold nothing of yours are dropped now; ones with
/// notes, links, tags or backups are kept (and counted) so nothing you wrote
/// disappears without you seeing it.
pub fn ignore_folder(v: &Vault, project_id: &str, dir: &str, anywhere: bool) -> DbResult<Json> {
    let dir = dir.replace('\\', "/").trim_matches('/').to_string();
    if dir.is_empty() {
        return Err("Pick a folder inside the project".into());
    }
    if anywhere && dir.contains('/') {
        return Err("Only a single folder name can be ignored everywhere".into());
    }
    let rule = if anywhere { format!("{dir}/") } else { format!("/{dir}/") };
    let rules = v.db.one("SELECT ignore_globs FROM projects WHERE id=?", p![project_id])?.ok_or("Project not found")?.s("ignore_globs");
    if !rules.lines().any(|l| l.trim().eq_ignore_ascii_case(&rule)) {
        let new_rules = if rules.trim().is_empty() { rule.clone() } else { format!("{}\n{rule}", rules.trim_end()) };
        v.db.exec("UPDATE projects SET ignore_globs=? WHERE id=?", p![new_rules, project_id])?;
    }
    let ig = Ignore::parse(&rule);
    let (mut dropped, mut kept) = (0i64, 0i64);
    v.db.tx(|db| {
        for f in db.query("SELECT id, rel_path FROM files WHERE project_id=? AND state IN ('present','missing')", p![project_id])? {
            if !ig.ignores_path(&f.s("rel_path")) {
                continue;
            }
            if has_user_data(db, &f.s("id"))? {
                kept += 1;
                continue;
            }
            drop_record(v, db, &f.s("id"))?;
            dropped += 1;
        }
        Ok(())
    })?;
    crate::versions::gc(v)?;
    timeline::add(v, project_id, "files", &format!("Stopped tracking {} ({} file{})", if anywhere { format!("every {dir}/ folder") } else { format!("{dir}/") }, dropped, if dropped == 1 { "" } else { "s" }), "", None, false)?;
    Ok(Json::obj().with("rule", rule).with("dropped", dropped).with("kept", kept))
}

/// Your "why" for one change to a file (shown in its History). Empty clears it.
pub fn set_event_note(v: &Vault, id: &str, note: &str) -> DbResult<Json> {
    let note = note.trim();
    if note.chars().count() > 2000 {
        return Err("Keep the note under 2000 characters".into());
    }
    let fid = v.db.one("SELECT file_id FROM file_events WHERE id=?", p![id])?.ok_or("Change not found")?.s("file_id");
    v.db.exec("UPDATE file_events SET note=? WHERE id=?", p![note, id])?;
    search::index_file(v, &fid)?; // notes on a file's changes find the file in search
    Ok(Json::obj().with("id", id).with("note", note))
}

/// Puts `note` on the file's latest content change (an outside edit, a save,
/// a file that was added or came back). An existing note is kept and the new
/// one added after it. Returns the change's id, if there is one.
pub fn note_latest_change(v: &Vault, file_id: &str, note: &str) -> DbResult<Option<String>> {
    let note = note.trim();
    if note.is_empty() {
        return Ok(None);
    }
    let Some(e) = v.db.one(
        "SELECT id, note FROM file_events WHERE file_id=? AND kind IN ('modified','added','restored','relinked') ORDER BY at DESC, rowid DESC LIMIT 1",
        p![file_id],
    )?
    else {
        return Ok(None);
    };
    let old = e.s("note");
    let joined = if old.is_empty() || old == note { note.to_string() } else { format!("{old}; {note}") };
    set_event_note(v, &e.s("id"), &joined)?;
    Ok(Some(e.s("id")))
}

/// "Why?" in Needs your attention: say why a file changed and dismiss it.
pub fn review_with_note(v: &Vault, file_id: &str, note: &str) -> DbResult<Json> {
    let note = note.trim();
    if note.is_empty() {
        return Err("Write why it changed, or use Dismiss".into());
    }
    let ev = note_latest_change(v, file_id, note)?.ok_or("This file has no change to note")?;
    mark_reviewed(v, &[file_id.to_string()])?;
    Ok(Json::obj().with("eventId", ev).with("note", note))
}

pub fn forget_missing(v: &Vault, file_id: &str) -> DbResult<()> {
    let r = v.db.one("SELECT state FROM files WHERE id=?", p![file_id])?.ok_or("File not found")?;
    if r.s("state") != "missing" {
        return Err("Only missing files can be forgotten".into());
    }
    v.db.tx(|db| {
        db.exec("DELETE FROM links WHERE (a_type='file' AND a_id=?) OR (b_type='file' AND b_id=?)", p![file_id, file_id])?;
        db.exec("DELETE FROM entity_tags WHERE entity_type='file' AND entity_id=?", p![file_id])?;
        search::unindex(v, "file", file_id)?;
        db.exec("DELETE FROM files WHERE id=?", p![file_id])?;
        Ok(())
    })
}
