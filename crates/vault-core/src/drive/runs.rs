//! Backup runs: planning, resuming, finishing, and keeping only some.

use super::*;

struct PlanFile {
    rel: String,
    sha: Option<String>,
    size: i64,
    mtime: i64,
}
struct PlanProject {
    id: String,
    name: String,
    root: PathBuf,
    files: Vec<PlanFile>,
}
pub(super) struct Plan {
    dest: PathBuf,
    pub(super) root: PathBuf,
    pub(super) run_id: String,
    created_at: i64,
    pub(super) db_tmp: PathBuf,
    store: PathBuf,
    data_dir: PathBuf,
    managed_root: PathBuf,
    vault_id: String,
    keep: usize,
    projects: Vec<PlanProject>,
}

/// Under the vault lock: copies the database (locally, fast) and lists files.
pub(super) fn prepare(v: &Vault, dest: &Path) -> DbResult<Plan> {
    if !dest.is_dir() {
        return Err(format!("The backup drive isn't connected ({})", projects::display_path(dest)));
    }
    let root = root_of(dest);
    for sub in ["objects", "runs"] {
        std::fs::create_dir_all(root.join(sub)).map_err(|e| format!("Can't write to {}: {e}", projects::display_path(&root)))?;
    }
    let created_at = now_ms();
    let vid = vault_id(v)?;
    let run_id = format!("{}-{}", iso_utc(created_at).replace([' ', ':'], "-").replace("-UTC", ""), &new_id()[..8]);
    let db_tmp = v.data_dir.join("backups").join(format!(".drive-{run_id}.db"));
    let _ = std::fs::remove_file(&db_tmp);
    std::fs::create_dir_all(db_tmp.parent().unwrap()).map_err(|e| e.to_string())?;
    v.db.exec("VACUUM INTO ?", p![db_tmp.to_string_lossy().to_string()])?;
    let mut list = Vec::new();
    for pr in v.db.query("SELECT id, name, root_path FROM projects ORDER BY name", p![])? {
        let files = v
            .db
            .query("SELECT rel_path, sha256, size, mtime FROM files WHERE project_id=? AND state='present' ORDER BY rel_path", p![pr.s("id")])?
            .into_iter()
            .map(|f| PlanFile { rel: f.s("rel_path"), sha: f.os("sha256"), size: f.i("size"), mtime: f.i("mtime") })
            .collect();
        // viewing the past: the folder holds old files, so keep the previous backup of it
        let root = if crate::timetravel::active(v, &pr.s("id")) { PathBuf::new() } else { PathBuf::from(pr.s("root_path")) };
        list.push(PlanProject { id: pr.s("id"), name: pr.s("name"), root, files });
    }
    let keep = settings(v)?.get("keep").and_then(|x| x.as_i64()).unwrap_or(30).max(1) as usize;
    Ok(Plan {
        dest: dest.to_path_buf(),
        root,
        run_id,
        created_at,
        db_tmp,
        store: versions::storage_root(v),
        data_dir: v.data_dir.clone(),
        managed_root: crate::storage::root(v),
        vault_id: vid,
        keep,
        projects: list,
    })
}

pub(super) struct RunInfo {
    pub(super) id: String,
    pub(super) dir: PathBuf,
    pub(super) summary: Json,
}

pub(super) fn list_runs_in(root: &Path) -> Vec<RunInfo> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(root.join("runs")) else { return out };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || !e.path().join("manifest.json").is_file() {
            continue;
        }
        let summary = std::fs::read_to_string(e.path().join("summary.json")).ok().and_then(|s| Json::parse(&s).ok()).unwrap_or(Json::obj());
        out.push(RunInfo { id: name, dir: e.path(), summary });
    }
    out.sort_by_key(|r| -r.summary.get("createdAt").and_then(|x| x.as_i64()).unwrap_or(0));
    out
}

pub(super) fn read_manifest(dir: &Path) -> DbResult<Json> {
    let s = std::fs::read_to_string(dir.join("manifest.json")).map_err(|e| format!("This backup can't be read: {e}"))?;
    Json::parse(&s).map_err(|_| "This backup's file list is damaged".to_string())
}

pub(super) fn manifest_files(pj: &Json) -> Vec<(String, String, i64, i64)> {
    pj.get("files")
        .and_then(|x| x.as_arr())
        .map(|a| {
            a.iter()
                .filter_map(|f| {
                    let f = f.as_arr()?;
                    Some((f.first()?.as_str()?.to_string(), f.get(1)?.as_str()?.to_string(), f.get(2)?.as_i64()?, f.get(3).and_then(|x| x.as_i64()).unwrap_or(0)))
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(super) const README: &str = "This folder is a Mothball backup.\r\n\r\n\
It holds your projects' files, every saved version, snapshot and checkpoint, and Mothball's database, \
as they were at each backup in runs/. File contents are stored once in objects/ (named by their SHA-256), \
so later backups only add what changed.\r\n\r\n\
To get things back, open Mothball → Settings → Backups → Backup drive, choose this folder, and pick a backup. \
You can restore one project's files, or everything (for example on a new PC).\r\n\r\n\
Don't edit or delete files in here by hand: Mothball removes old backups itself, as set in Settings.\r\n";

/// One file that isn't backed up as it is now. `carried_from` is the date of
/// the older copy this run keeps instead; None means this run has no copy.
struct Issue {
    project: String,
    path: String,
    kind: &'static str,
    reason: String,
    carried_from: Option<i64>,
}
impl Issue {
    fn json(&self) -> Json {
        let mut j = Json::obj().with("project", self.project.as_str()).with("path", self.path.as_str()).with("kind", self.kind).with("reason", self.reason.as_str());
        if let Some(t) = self.carried_from {
            j.set("carriedFrom", t);
        }
        j
    }
}

/// How many issues go into the result (the run's problems.json has them all).
pub(super) const ISSUES_SHOWN: usize = 200;

/// A file row of a manifest: [path, sha, size, mtime, carriedFrom?].
pub(super) fn row(rel: &str, sha: &str, size: i64, mtime: i64, carried_from: Option<i64>) -> Json {
    let mut r = vec![Json::from(rel), Json::from(sha), Json::from(size), Json::from(mtime)];
    if let Some(t) = carried_from {
        r.push(Json::from(t));
    }
    Json::Arr(r)
}

/// The previous run's copy of each file of a project: path → (sha, size,
/// mtime, date of that copy).
fn previous_copies(prev: Option<&Json>, prev_at: i64, project_id: &str) -> HashMap<String, (String, i64, i64, i64)> {
    let mut out = HashMap::new();
    let Some(pj) = prev.and_then(|m| m.get("projects")?.as_arr()?.iter().find(|p| p.str_of("id").as_deref() == Some(project_id)).cloned()) else { return out };
    let at = pj.get("at").and_then(|x| x.as_i64()).unwrap_or(prev_at);
    for f in pj.get("files").and_then(|x| x.as_arr()).cloned().unwrap_or_default() {
        let Some(a) = f.as_arr() else { continue };
        let (Some(rel), Some(sha), Some(size)) = (a.first().and_then(|x| x.as_str()), a.get(1).and_then(|x| x.as_str()), a.get(2).and_then(|x| x.as_i64())) else { continue };
        let mtime = a.get(3).and_then(|x| x.as_i64()).unwrap_or(0);
        let from = a.get(4).and_then(|x| x.as_i64()).unwrap_or(at);
        out.insert(rel.to_string(), (sha.to_string(), size, mtime, from));
    }
    out
}

/// Whether the object is on the drive and the right size.
pub(super) fn have_object(root: &Path, sha: &str, size: i64) -> bool {
    valid_sha(sha) && std::fs::metadata(obj_path(root, sha)).map(|m| m.len() as i64 == size).unwrap_or(false)
}

/// About how many bytes a run will copy: objects not on the drive yet.
fn bytes_to_copy(plan: &Plan) -> u64 {
    let root = &plan.root;
    let mut n = std::fs::metadata(&plan.db_tmp).map(|m| m.len()).unwrap_or(0);
    let w = crate::files::walk(&plan.store.join("objects"), &crate::files::Ignore::parse(""));
    for (rel, seen) in &w.files {
        let sha: String = rel.split('/').collect();
        if valid_sha(&sha) && !obj_path(root, &sha).exists() {
            n += seen.size.max(0) as u64;
        }
    }
    for pr in &plan.projects {
        for f in &pr.files {
            if f.sha.as_deref().map(|s| !obj_path(root, s).exists()).unwrap_or(true) {
                n += f.size.max(0) as u64;
            }
        }
    }
    n
}

/// Space the backup drive keeps free, beyond what a run copies.
pub(super) const SPACE_MARGIN: u64 = 64 << 20;

pub(super) fn human(n: u64) -> String {
    let f = n as f64;
    if f >= 1e9 {
        format!("{:.1} GB", f / 1e9)
    } else {
        format!("{:.0} MB", (f / 1e6).max(1.0))
    }
}

/// Without the vault: copies everything new to the drive and writes the run.
/// Errors are (kind, message); kind is "driveMissing", "noSpace" or "failed".
pub(super) fn execute(plan: &Plan, progress: Progress) -> Result<Json, (&'static str, String)> {
    let started = now_ms();
    let root = &plan.root;
    let fail = |e: &std::io::Error| -> (&'static str, String) {
        let msg = drive_error(&plan.dest, e);
        let kind = if !plan.dest.is_dir() {
            "driveMissing"
        } else if msg.contains("is full") {
            "noSpace"
        } else {
            "failed"
        };
        (kind, msg)
    };
    let derr = |e: &std::io::Error| fail(e).1;

    // enough room? If not, first remove backups beyond what's kept (never the
    // protected ones), then check again
    let need = bytes_to_copy(plan);
    let mut pre_pruned = (0, 0);
    if let Some(free) = free_space(root) {
        if free < need + SPACE_MARGIN {
            progress("Making room: removing backups beyond what's kept", 0, 1, 0);
            pre_pruned = prune(root, &plan.vault_id, plan.keep).map_or((0, 0), |p| (p.removed, p.freed));
            let free = free_space(root).unwrap_or(free);
            if free < need + SPACE_MARGIN {
                return Err((
                    "noSpace",
                    format!(
                        "Not enough space on the backup drive: this backup needs about {} and {} is free. Free some space on the drive, keep fewer backups (Settings below), or choose a bigger drive. Your existing backups were left as they are.",
                        human(need + SPACE_MARGIN),
                        human(free)
                    ),
                ));
            }
        }
    }

    let partial = root.join("runs").join(format!(".{}.partial", plan.run_id));
    std::fs::create_dir(&partial).map_err(|e| fail(&e))?;
    let res = (|| -> Result<Json, (&'static str, String)> {
        if !root.join("README.txt").exists() {
            let _ = atomic_write(&root.join("README.txt"), README.as_bytes());
        }
        let mut issues: Vec<Issue> = Vec::new();
        // database
        progress("Copying the database", 0, 1, 0);
        let db_sha = hash_file(&plan.db_tmp).map_err(|e| ("failed", e.to_string()))?;
        let mut bytes = match copy_verified(&plan.db_tmp, &partial.join("vault.db"), &db_sha) {
            Ok(n) => n,
            Err(CopyErr::Dst(e)) => return Err(fail(&e)),
            Err(_) => return Err(("failed", "Couldn't copy the database".into())),
        };

        // history store (versions, snapshots, checkpoints)
        let mut store: Vec<(String, i64)> = Vec::new();
        let local_objects = plan.store.join("objects");
        if local_objects.is_dir() {
            let w = crate::files::walk(&local_objects, &crate::files::Ignore::parse(""));
            for e in &w.errors {
                issues.push(Issue { project: String::new(), path: "saved versions".into(), kind: "io", reason: e.clone(), carried_from: None });
            }
            for (rel, seen) in &w.files {
                let sha: String = rel.split('/').collect();
                if valid_sha(&sha) && rel.len() == 65 {
                    store.push((sha, seen.size));
                }
            }
        }
        let (mut new_hist, total_hist) = (0i64, store.len() as i64);
        let mut gone = HashSet::new();
        for (i, (sha, _)) in store.iter().enumerate() {
            if i % 64 == 0 {
                progress("Copying file history", i as i64, total_hist, bytes);
            }
            let dst = obj_path(root, sha);
            if dst.exists() {
                continue;
            }
            let src = obj_path(&plan.store, sha);
            match copy_verified(&src, &dst, sha) {
                Ok(n) => {
                    new_hist += 1;
                    bytes += n;
                }
                Err(CopyErr::Dst(e)) => return Err(fail(&e)),
                // removed (pruned) since it was listed: nothing to keep
                Err(CopyErr::Src(e)) if e.kind() == std::io::ErrorKind::NotFound && !src.exists() => {
                    gone.insert(sha.clone());
                }
                Err(CopyErr::Src(e)) => {
                    let (kind, reason) = classify(&e, false);
                    issues.push(Issue { project: String::new(), path: format!("saved version {}", &sha[..12]), kind, reason, carried_from: None });
                    gone.insert(sha.clone());
                }
                Err(CopyErr::Changed) => {
                    issues.push(Issue {
                        project: String::new(),
                        path: format!("saved version {}", &sha[..12]),
                        kind: "damaged",
                        reason: "the stored copy on this PC doesn't match its checksum (damaged on this PC); it wasn't copied".into(),
                        carried_from: None,
                    });
                    gone.insert(sha.clone());
                }
            }
        }
        store.retain(|(s, _)| !gone.contains(s));
        for sub in ["history", "snapshots"] {
            let (_, b, unread) = mirror_dir(&plan.store.join(sub), &root.join("store").join(sub), root).map_err(|e| fail(&e))?;
            bytes += b;
            for (rel, reason) in unread {
                issues.push(Issue { project: String::new(), path: format!("{sub}/{rel}"), kind: "io", reason, carried_from: None });
            }
        }
        let (_, b, unread) = mirror_dir(&plan.data_dir.join("pictures"), &root.join("pictures"), root).map_err(|e| fail(&e))?;
        bytes += b;
        for (rel, reason) in unread {
            issues.push(Issue { project: String::new(), path: format!("pictures/{rel}"), kind: "io", reason, carried_from: None });
        }

        // project files
        let prev = list_runs_in(root).into_iter().find(|r| r.summary.str_of("vaultId").as_deref() == Some(plan.vault_id.as_str()));
        let prev_manifest = prev.as_ref().and_then(|r| read_manifest(&r.dir).ok());
        let prev_at = prev.as_ref().and_then(|r| r.summary.get("createdAt").and_then(|x| x.as_i64())).unwrap_or(0);
        let total: i64 = plan.projects.iter().map(|p| p.files.len() as i64).sum();
        let (mut done, mut files_n, mut new_files) = (0i64, 0i64, 0i64);
        let mut deleted: Vec<Json> = Vec::new();
        let mut deleted_n = 0i64;
        let mut carried: Vec<Json> = Vec::new();
        let mut sizes: HashMap<String, i64> = store.iter().cloned().collect();
        let mut pjs = Vec::new();
        for pr in &plan.projects {
            let mut entry = Json::obj().with("id", pr.id.as_str()).with("name", pr.name.as_str()).with("root", pr.root.to_string_lossy().to_string());
            let mut rows: Vec<Json> = Vec::new();
            let old = previous_copies(prev_manifest.as_ref(), prev_at, &pr.id);
            if !pr.root.is_dir() {
                // folder not reachable (drive unplugged?): keep what the
                // previous backup had for it rather than backing up nothing
                if prev_manifest.as_ref().and_then(|m| m.get("projects")?.as_arr()?.iter().find(|p| p.str_of("id").as_deref() == Some(pr.id.as_str())).cloned()).is_some() {
                    let mut oldest = i64::MAX;
                    let mut lost = 0;
                    let mut keys: Vec<&String> = old.keys().collect();
                    keys.sort();
                    for rel in keys {
                        let (sha, size, mtime, from) = &old[rel];
                        if !have_object(root, sha, *size) {
                            lost += 1;
                            issues.push(Issue { project: pr.name.clone(), path: rel.clone(), kind: "missingOnDrive", reason: "its older copy is no longer on the backup drive".into(), carried_from: None });
                            continue;
                        }
                        sizes.insert(sha.clone(), *size);
                        oldest = oldest.min(*from);
                        rows.push(row(rel, sha, *size, *mtime, Some(*from)));
                    }
                    let from = if oldest == i64::MAX { prev_at } else { oldest };
                    entry.set("carriedFrom", from);
                    entry.set("at", from);
                    carried.push(Json::from(pr.name.as_str()));
                    issues.push(Issue {
                        project: pr.name.clone(),
                        path: String::new(),
                        kind: "unavailable",
                        reason: format!("project folder not reachable; {} file(s) kept from older backups{}", rows.len(), if lost > 0 { format!(", {lost} with no copy") } else { String::new() }),
                        carried_from: Some(from),
                    });
                } else {
                    issues.push(Issue { project: pr.name.clone(), path: String::new(), kind: "unavailable", reason: format!("project folder not reachable and never backed up before ({} file(s) with no copy)", pr.files.len()), carried_from: None });
                }
                done += pr.files.len() as i64;
                entry.set("files", Json::Arr(rows));
                pjs.push(entry);
                continue;
            }
            entry.set("at", plan.created_at);
            for f in &pr.files {
                done += 1;
                if done % 64 == 0 {
                    progress("Copying project files", done, total, bytes);
                }
                // can't back it up now: keep the previous copy if there is one
                let mut problem = |kind: &'static str, reason: String| {
                    let keep = old.get(&f.rel).filter(|(sha, size, _, _)| have_object(root, sha, *size));
                    if let Some((sha, size, mtime, from)) = keep {
                        sizes.insert(sha.clone(), *size);
                        rows.push(row(&f.rel, sha, *size, *mtime, Some(*from)));
                    }
                    issues.push(Issue { project: pr.name.clone(), path: f.rel.clone(), kind, reason, carried_from: keep.map(|k| k.3) });
                };
                let Ok(path) = safe_join(&pr.root, &f.rel) else {
                    problem("unsafe", "unsafe path".into());
                    continue;
                };
                let meta = match meta(&path) {
                    Ok(m) => m,
                    Err(e) => {
                        // gone, and the project folder is still there: really
                        // deleted (the next scan records it); anything else is
                        // a problem, never a deletion
                        let root_gone = !pr.root.is_dir();
                        if e.kind() == std::io::ErrorKind::NotFound && !root_gone {
                            deleted_n += 1;
                            if deleted.len() < ISSUES_SHOWN {
                                deleted.push(Json::obj().with("project", pr.name.as_str()).with("path", f.rel.as_str()));
                            }
                        } else {
                            let (kind, reason) = classify(&e, root_gone);
                            problem(kind, reason);
                        }
                        continue;
                    }
                };
                if crate::files::is_cloud_placeholder(&meta) {
                    problem("cloudOnly", "only in OneDrive, not downloaded to this PC".into());
                    continue;
                }
                let size = meta.len() as i64;
                let mtime = meta.modified().map(crate::util::system_time_ms).unwrap_or(0);
                let mut ok = None;
                for attempt in 0..2 {
                    let sha = match (&f.sha, attempt) {
                        (Some(s), 0) if size == f.size && mtime == f.mtime => s.clone(),
                        _ => match hash_file(&path) {
                            Ok(h) => h,
                            Err(e) => {
                                let (kind, reason) = classify(&e, !pr.root.is_dir());
                                problem(kind, reason);
                                break;
                            }
                        },
                    };
                    if have_object(root, &sha, size) {
                        ok = Some(sha);
                        break;
                    }
                    match copy_verified(&path, &obj_path(root, &sha), &sha) {
                        Ok(n) => {
                            bytes += n;
                            new_files += 1;
                            ok = Some(sha);
                            break;
                        }
                        Err(CopyErr::Dst(e)) => return Err(fail(&e)),
                        Err(CopyErr::Src(e)) => {
                            let (kind, reason) = classify(&e, !pr.root.is_dir());
                            problem(kind, reason);
                            break;
                        }
                        Err(CopyErr::Changed) if attempt == 0 => continue,
                        Err(CopyErr::Changed) => problem("changing", "it kept changing while being copied".into()),
                    }
                }
                if let Some(sha) = ok {
                    files_n += 1;
                    sizes.insert(sha.clone(), size);
                    rows.push(row(&f.rel, &sha, size, mtime, None));
                }
            }
            entry.set("files", Json::Arr(rows));
            pjs.push(entry);
        }

        // check every object this run refers to is on the drive, complete
        progress("Checking the backup", 0, sizes.len() as i64, bytes);
        for (sha, size) in &sizes {
            match std::fs::metadata(obj_path(root, sha)) {
                Ok(m) if m.len() as i64 == *size => {}
                Ok(_) => {
                    let _ = std::fs::remove_file(obj_path(root, sha));
                    return Err(("failed", format!("A file on the backup drive was incomplete ({}); it will be copied again next time.", &sha[..12])));
                }
                Err(e) => return Err(fail(&e)),
            }
        }

        // complete: every file is in, as it is now; warnings: every file has a
        // copy but some are older ones (or a saved version/picture wasn't
        // copied); incomplete: some file has no copy at all in this run
        let no_copy = issues.iter().filter(|i| i.carried_from.is_none() && !i.project.is_empty()).count() as i64;
        let older = issues.iter().filter(|i| i.carried_from.is_some()).count() as i64;
        let other = issues.iter().filter(|i| i.project.is_empty()).count() as i64;
        let status = if no_copy > 0 {
            "incomplete"
        } else if older > 0 || other > 0 {
            "warnings"
        } else {
            "complete"
        };
        let problems = Json::obj()
            .with("status", status)
            .with("issues", Json::Arr(issues.iter().map(Issue::json).collect()))
            .with("deleted", Json::Arr(deleted.clone()))
            .with("deletedCount", deleted_n);

        let manifest = Json::obj()
            .with("format", FORMAT)
            .with("app", crate::APP_VERSION)
            .with("schemaVersion", schema::latest_version())
            .with("vaultId", plan.vault_id.as_str())
            .with("createdAt", plan.created_at)
            .with("dataDir", plan.data_dir.to_string_lossy().to_string())
            .with("storageRoot", plan.store.to_string_lossy().to_string())
            .with("managedRoot", plan.managed_root.to_string_lossy().to_string())
            .with("dbSha256", db_sha.as_str())
            .with("status", status)
            .with("projects", Json::Arr(pjs.clone()));
        let w = |name: &str, data: &[u8]| atomic_write(&partial.join(name), data).map_err(|e| fail(&e));
        let objs: String = store.iter().map(|(s, n)| format!("{s} {n}\n")).collect();
        w("objects.txt", objs.as_bytes())?;
        w("problems.json", problems.to_string().as_bytes())?;
        w("manifest.json", manifest.to_string().as_bytes())?;
        let summary = Json::obj()
            .with("format", FORMAT)
            .with("app", crate::APP_VERSION)
            .with("vaultId", plan.vault_id.as_str())
            .with("createdAt", plan.created_at)
            .with("status", status)
            .with("noCopy", no_copy)
            .with("olderCopies", older)
            .with("otherIssues", other)
            .with("files", files_n)
            .with("historyItems", store.len())
            .with("bytes", sizes.values().sum::<i64>())
            .with(
                "projects",
                Json::Arr(
                    pjs.iter()
                        .map(|p| {
                            Json::obj()
                                .with("id", p.str_of("id").unwrap_or_default())
                                .with("name", p.str_of("name").unwrap_or_default())
                                .with("files", p.get("files").and_then(|x| x.as_arr()).map(|a| a.len()).unwrap_or(0))
                                .with("carriedFrom", p.get("carriedFrom").cloned().unwrap_or(Json::Null))
                        })
                        .collect(),
                ),
            );
        w("summary.json", summary.to_string().as_bytes())?;
        std::fs::rename(&partial, root.join("runs").join(&plan.run_id)).map_err(|e| fail(&e))?;

        progress("Removing old backups", 0, 1, bytes);
        let pr = prune(root, &plan.vault_id, plan.keep).unwrap_or_default();
        let shown: Vec<&Issue> = issues.iter().take(ISSUES_SHOWN).collect();
        let skipped: Vec<Json> = issues.iter().filter(|i| i.carried_from.is_none()).take(50).map(Issue::json).collect();
        Ok(Json::obj()
            .with("ok", true)
            .with("status", status)
            .with("runId", plan.run_id.as_str())
            .with("files", files_n)
            .with("newFiles", new_files)
            .with("historyItems", store.len())
            .with("newHistoryItems", new_hist)
            .with("bytesCopied", bytes)
            .with("carriedOver", Json::Arr(carried))
            .with("issues", Json::Arr(shown.iter().map(|i| i.json()).collect()))
            .with("issueCount", issues.len())
            .with("noCopyCount", no_copy)
            .with("olderCopyCount", older)
            .with("otherIssueCount", other)
            .with("skipped", Json::Arr(skipped))
            .with("skippedCount", no_copy + other)
            .with("deleted", Json::Arr(deleted))
            .with("deletedCount", deleted_n)
            .with("removedRuns", pr.removed + pre_pruned.0)
            .with("freedBytes", pr.freed + pre_pruned.1)
            .with("keptExtra", Json::Arr(pr.kept_extra))
            .with("ms", now_ms() - started))
    })();
    if res.is_err() {
        let _ = std::fs::remove_dir_all(&partial);
    }
    let _ = derr;
    res
}

#[derive(Default)]
pub(super) struct Pruned {
    removed: i64,
    freed: i64,
    /// runs kept beyond the "keep newest N" setting, and why
    kept_extra: Vec<Json>,
}

/// Whether a run backed up every file as it was (runs from before 0.16 have
/// no status: complete unless a whole project was carried over).
pub(super) fn run_complete(summary: &Json) -> bool {
    match summary.str_of("status") {
        Some(s) => s == "complete",
        None => !summary.get("projects").and_then(|x| x.as_arr()).map(|a| a.iter().any(|p| p.get("carriedFrom").and_then(|c| c.as_i64()).is_some())).unwrap_or(false),
    }
}

/// Which of this vault's runs to keep (newest first in, same order out) and
/// why: the newest `keep`, plus the newest complete run and the newest
/// verified one, so incomplete runs never push out the last good recovery
/// point. At most two runs over the setting.
pub(super) fn retained(mine: &[&RunInfo], keep: usize) -> Vec<Option<&'static str>> {
    let mut why: Vec<Option<&'static str>> = mine.iter().enumerate().map(|(i, _)| (i < keep.max(1)).then_some("newest")).collect();
    if let Some(i) = mine.iter().position(|r| run_complete(&r.summary)) {
        why[i].get_or_insert("newest complete backup");
    }
    if let Some(i) = mine.iter().position(|r| r.summary.get("verifiedAt").and_then(|x| x.as_i64()).is_some()) {
        why[i].get_or_insert("newest backup checked file by file");
    }
    why
}

/// Removes this vault's runs beyond what's kept (see [`retained`]), stale
/// unfinished runs, and objects no remaining run refers to.
///
/// Crash-safe: a run is first renamed to `runs/.<id>.deleting` (one atomic
/// step, after which it's no longer a backup), then deleted; leftovers are
/// finished next time. Objects are only collected when every remaining run's
/// lists can be read, and only objects older than a day.
pub(super) fn prune(root: &Path, vault_id: &str, keep: usize) -> Option<Pruned> {
    let mut out = Pruned::default();
    let now = now_ms();
    // finish deletions an earlier prune started
    if let Ok(rd) = std::fs::read_dir(root.join("runs")) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().ends_with(".deleting") {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
    let runs = list_runs_in(root);
    let mine: Vec<&RunInfo> = runs.iter().filter(|r| r.summary.str_of("vaultId").as_deref() == Some(vault_id)).collect();
    let why = retained(&mine, keep);
    for (r, w) in mine.iter().zip(&why) {
        match w {
            Some("newest") => {}
            Some(reason) => out.kept_extra.push(Json::obj().with("id", r.id.as_str()).with("createdAt", r.summary.get("createdAt").cloned().unwrap_or(Json::Null)).with("reason", *reason)),
            None => {
                let gone = root.join("runs").join(format!(".{}.deleting", r.id));
                if std::fs::rename(&r.dir, &gone).is_ok() {
                    out.removed += 1;
                    let _ = std::fs::remove_dir_all(&gone);
                }
            }
        }
    }
    // unfinished runs: another Mothball could be writing one right now, so
    // only clean up old ones, and don't collect objects while one is young
    let mut young_partial = false;
    if let Ok(rd) = std::fs::read_dir(root.join("runs")) {
        for e in rd.flatten() {
            if !e.file_name().to_string_lossy().ends_with(".partial") {
                continue;
            }
            let age = e.metadata().and_then(|m| m.modified()).map(|t| now - crate::util::system_time_ms(t)).unwrap_or(0);
            if age > 6 * HOUR {
                let _ = std::fs::remove_dir_all(e.path());
            } else {
                young_partial = true;
            }
        }
    }
    if out.removed == 0 || young_partial {
        return Some(out);
    }
    let Some(live) = referenced(root) else { return Some(out) };
    let w = crate::files::walk(&root.join("objects"), &crate::files::Ignore::parse(""));
    for (rel, seen) in &w.files {
        let p = root.join("objects").join(rel);
        let old = now - seen.mtime > DAY;
        let name = rel.rsplit('/').next().unwrap_or("");
        if name.starts_with(".tmp-") {
            if old {
                let _ = std::fs::remove_file(&p);
            }
            continue;
        }
        let sha: String = rel.split('/').collect();
        if old && valid_sha(&sha) && !live.contains(&sha) && std::fs::remove_file(&p).is_ok() {
            out.freed += seen.size;
        }
    }
    Some(out)
}

/// Every object any complete run refers to; None if a run can't be read (then
/// nothing is collected, to be safe). Includes runs of other PCs.
pub(super) fn referenced(root: &Path) -> Option<HashSet<String>> {
    let mut live = HashSet::new();
    for r in list_runs_in(root) {
        let m = read_manifest(&r.dir).ok()?;
        for pj in m.get("projects")?.as_arr()? {
            for (_, sha, _, _) in manifest_files(pj) {
                live.insert(sha);
            }
        }
        let objs = std::fs::read_to_string(r.dir.join("objects.txt")).ok()?;
        for l in objs.lines() {
            if let Some(s) = l.split(' ').next() {
                live.insert(s.to_string());
            }
        }
    }
    Some(live)
}

/// Marks a run as started, so one cut short by the app closing or crashing
/// is reported as interrupted (and its unfinished folder removed) next time.
pub(super) fn begin(v: &Vault, root: &Path, run_id: &str) -> DbResult<()> {
    let mut st = state(v);
    if let Some(r) = st.get("running").cloned() {
        if let Some(id) = r.str_of("runId") {
            if !id.is_empty() && !id.contains(['/', '\\']) {
                let _ = std::fs::remove_dir_all(root.join("runs").join(format!(".{id}.partial")));
            }
        }
        st.set("lastInterrupted", r.get("at").cloned().unwrap_or(Json::Null));
    }
    st.set("running", Json::obj().with("runId", run_id).with("at", now_ms()));
    meta_put(v, "backup_drive_state", &st)
}

pub(super) fn finish(v: &Vault, result: &Json) -> DbResult<()> {
    let mut st = state(v);
    st.remove("running");
    st.set("lastRun", now_ms());
    if result.get("ok").and_then(|x| x.as_bool()) == Some(true) {
        st.set("lastOk", now_ms());
        if result.str_of("status").as_deref() == Some("complete") {
            st.set("lastComplete", now_ms());
            st.remove("lastInterrupted");
        }
    }
    st.set("lastResult", result.clone());
    meta_put(v, "backup_drive_state", &st)
}

/// Makes one backup run now (whether or not it's due).
pub fn backup(w: With, progress: Progress) -> DbResult<Json> {
    let dest = with(w, |v| Ok(PathBuf::from(settings(v)?.str_of("dest").unwrap_or_default())))?;
    if dest.as_os_str().is_empty() {
        return Err("Choose a backup drive first".into());
    }
    let plan = match with(w, |v| prepare(v, &dest).and_then(|p| begin(v, &p.root, &p.run_id).map(|_| p))) {
        Ok(p) => p,
        Err(e) => {
            let kind = if !dest.is_dir() { "driveMissing" } else { "failed" };
            let r = Json::obj().with("ok", false).with("status", kind).with("error", e.as_str());
            with(w, |v| finish(v, &r))?;
            return Ok(r);
        }
    };
    let r = execute(&plan, progress).unwrap_or_else(|(kind, e)| Json::obj().with("ok", false).with("status", kind).with("error", e));
    let _ = std::fs::remove_file(&plan.db_tmp);
    with(w, |v| finish(v, &r))?;
    Ok(r)
}
