//! Purpose, notes and warnings of a file.

use super::*;

pub fn docs_get(v: &Vault, file_id: &str) -> DbResult<Json> {
    let d = v.db.one("SELECT * FROM file_docs WHERE file_id=?", p![file_id])?;
    let f = v.db.one("SELECT sha256 FROM files WHERE id=?", p![file_id])?.ok_or("File not found")?;
    Ok(match d {
        Some(d) => Json::obj()
            .with("purpose", d.s("purpose"))
            .with("notes", d.s("notes_md"))
            .with("warnings", d.s("warnings"))
            .with("custom", Json::parse(&d.s("custom_json")).unwrap_or(Json::obj()))
            .with("updatedAt", d.i("updated_at"))
            .with("docSha256", d.os("doc_sha256"))
            .with("fileChangedSinceDoc", d.os("doc_sha256").is_some() && d.os("doc_sha256") != f.os("sha256")),
        None => Json::obj().with("purpose", "").with("notes", "").with("warnings", "").with("custom", Json::obj()).with("updatedAt", Json::Null).with("fileChangedSinceDoc", false),
    })
}

/// Saves documentation. A revision of the *previous* content is kept when it
/// differs and the last revision is older than 10 minutes (autosave-friendly).
pub fn docs_save(v: &Vault, file_id: &str, d: &Json) -> DbResult<Json> {
    let f = v.db.one("SELECT project_id, sha256, rel_path FROM files WHERE id=?", p![file_id])?.ok_or("File not found")?;
    let purpose = d.str_of("purpose").unwrap_or_default();
    let notes = d.str_of("notes").unwrap_or_default();
    let warnings = d.str_of("warnings").unwrap_or_default();
    let custom = d.get("custom").cloned().unwrap_or(Json::obj());
    if !matches!(custom, Json::Obj(_)) {
        return Err("custom fields must be an object".into());
    }
    let now = now_ms();
    v.db.tx(|db| {
        if let Some(old) = db.one("SELECT * FROM file_docs WHERE file_id=?", p![file_id])? {
            let changed = old.s("purpose") != purpose || old.s("notes_md") != notes || old.s("warnings") != warnings;
            let last_rev = db.scalar_i64("SELECT COALESCE(MAX(created_at),0) FROM file_doc_revisions WHERE file_id=?", p![file_id])?;
            if changed && now - last_rev > 10 * 60 * 1000 && (!old.s("purpose").is_empty() || !old.s("notes_md").is_empty()) {
                db.exec(
                    "INSERT INTO file_doc_revisions(id,file_id,purpose,notes_md,warnings,file_sha256,created_at) VALUES (?,?,?,?,?,?,?)",
                    p![new_id(), file_id, old.s("purpose"), old.s("notes_md"), old.s("warnings"), old.os("doc_sha256"), now],
                )?;
            }
        }
        db.exec(
            "INSERT INTO file_docs(file_id,purpose,notes_md,warnings,custom_json,doc_sha256,updated_at) VALUES (?,?,?,?,?,?,?)
             ON CONFLICT(file_id) DO UPDATE SET purpose=excluded.purpose, notes_md=excluded.notes_md, warnings=excluded.warnings,
               custom_json=excluded.custom_json, doc_sha256=excluded.doc_sha256, updated_at=excluded.updated_at",
            p![file_id, purpose.clone(), notes.clone(), warnings.clone(), custom.to_string(), f.os("sha256"), now],
        )?;
        db.exec("UPDATE files SET changed_since_review=0 WHERE id=?", p![file_id])?;
        if let Some(Json::Arr(tags)) = d.get("tags") {
            let t: Vec<String> = tags.iter().filter_map(|x| x.as_str().map(String::from)).collect();
            projects::set_tags(v, "file", file_id, &t)?;
        }
        timeline::add_coalesced(v, &f.s("project_id"), "file-doc", &format!("Documented {}", f.s("rel_path")), "file", file_id)?;
        Ok(())
    })?;
    search::index_file(v, file_id)?;
    docs_get(v, file_id)
}

pub fn doc_revisions(v: &Vault, file_id: &str) -> DbResult<Json> {
    let rows = v.db.query("SELECT * FROM file_doc_revisions WHERE file_id=? ORDER BY created_at DESC LIMIT 200", p![file_id])?;
    Ok(Json::Arr(
        rows.iter()
            .map(|r| {
                Json::obj()
                    .with("id", r.s("id"))
                    .with("purpose", r.s("purpose"))
                    .with("notes", r.s("notes_md"))
                    .with("warnings", r.s("warnings"))
                    .with("fileSha256", r.os("file_sha256"))
                    .with("at", r.i("created_at"))
            })
            .collect(),
    ))
}
