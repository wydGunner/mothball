//! What is in a project folder: ignore rules and the walk itself.

use super::*;

pub struct Ignore {
    paths: HashSet<String>,
    dirs: HashSet<String>,
    dir_paths: Vec<String>,
    exts: HashSet<String>,
    names: HashSet<String>,
}

impl Ignore {
    /// One rule per line: `Name/` (directory name anywhere), `a/b/` (directory
    /// at a project-relative path), `*.ext`, or an exact file name.
    pub fn parse(rules: &str) -> Ignore {
        let mut ig = Ignore { paths: HashSet::new(), dirs: HashSet::new(), dir_paths: Vec::new(), exts: HashSet::new(), names: HashSet::new() };
        for d in ALWAYS_IGNORE_DIRS {
            ig.dirs.insert(d.to_lowercase());
        }
        for f in ALWAYS_IGNORE_FILES {
            ig.names.insert(f.to_lowercase());
        }
        for line in rules.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let l = line.replace('\\', "/").to_lowercase();
            if let Some(e) = l.strip_prefix("*.") {
                ig.exts.insert(e.to_string());
            } else if let Some(d) = l.strip_suffix('/') {
                // `/name/` is that folder at the project root only; `name/` is any folder with that name
                let rooted = d.starts_with('/');
                let d = d.trim_start_matches('/');
                if d.contains('/') || rooted { ig.dir_paths.push(d.to_string()) } else { ig.dirs.insert(d.to_string()); }
            } else if l.contains('/') {
                ig.paths.insert(l.trim_start_matches('/').to_string());
            } else {
                ig.names.insert(l);
            }
        }
        ig
    }
    pub(crate) fn skip_dir(&self, name: &str, rel: &str) -> bool {
        let n = name.to_lowercase();
        let r = rel.to_lowercase();
        self.dirs.contains(&n) || self.dir_paths.contains(&r)
    }
    pub(crate) fn skip_file(&self, name: &str, rel: &str) -> bool {
        let n = name.to_lowercase();
        self.paths.contains(&rel.to_lowercase()) || self.names.contains(&n) || self.exts.contains(&extension_of(&n)) || n.starts_with(".pv-tmp-")
    }
    /// Whether a project-relative file path is excluded by these rules,
    /// directly or through one of its folders.
    pub fn ignores_path(&self, rel: &str) -> bool {
        let parts: Vec<&str> = rel.split('/').collect();
        for i in 0..parts.len().saturating_sub(1) {
            if self.skip_dir(parts[i], &parts[..=i].join("/")) {
                return true;
            }
        }
        self.skip_file(parts.last().copied().unwrap_or(""), rel)
    }
}

// ------------------------------------------------------------------ walk

pub struct Seen {
    pub size: i64,
    pub mtime: i64,
    /// OneDrive/cloud placeholder whose content is not on this PC. Reading it
    /// would force a download, so it is indexed without hashing.
    pub cloud_only: bool,
}

#[cfg(windows)]
pub(crate) fn is_cloud_placeholder(m: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
    const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x40000;
    const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x400000;
    m.file_attributes() & (FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS) != 0
}
#[cfg(not(windows))]
pub(crate) fn is_cloud_placeholder(_m: &std::fs::Metadata) -> bool {
    false
}

pub struct Walk {
    pub files: BTreeMap<String, Seen>,
    pub errors: Vec<String>,
    /// Places that couldn't be looked at: relative paths of folders and files
    /// ("" = the whole project, or the walk stopped early). What's known to be
    /// there may still be: not finding it in `files` says nothing.
    pub unseen: Vec<String>,
}
impl Walk {
    /// Whether `rel` is somewhere this walk couldn't look.
    pub fn is_unseen(&self, rel: &str) -> bool {
        self.unseen.iter().any(|u| u.is_empty() || rel == u || rel.strip_prefix(u.as_str()).is_some_and(|x| x.starts_with('/')))
    }
    fn failed(&mut self, root: &Path, p: &Path, e: &std::io::Error) {
        // deleted between being listed and being looked at: simply gone (a
        // whole drive going away is caught at the end of the walk)
        if e.kind() == std::io::ErrorKind::NotFound && p != root {
            return;
        }
        self.errors.push(format!("{}: {e}", p.display()));
        self.unseen.push(rel_path(root, p).unwrap_or_default());
    }
}

// The three ways a scan reads the disk, where tests can make them fail
// (see `drive::fault`).
fn list_dir(p: &Path) -> std::io::Result<std::fs::ReadDir> {
    #[cfg(test)]
    if let Some(e) = crate::drive::fault::get(p, "list") {
        return Err(e);
    }
    std::fs::read_dir(p)
}
fn entry_meta(e: &std::fs::DirEntry) -> std::io::Result<std::fs::Metadata> {
    #[cfg(test)]
    if let Some(e) = crate::drive::fault::get(&e.path(), "meta") {
        return Err(e);
    }
    e.metadata()
}
pub(super) fn read_hash(p: &Path) -> std::io::Result<String> {
    #[cfg(test)]
    if let Some(e) = crate::drive::fault::get(p, "read") {
        return Err(e);
    }
    sha256_file(p)
}

/// Read-only walk. Never locks or opens files for writing, never follows
/// symlinks/junctions (avoids loops and escaping the project root).
pub fn walk(root: &Path, ig: &Ignore) -> Walk {
    let mut w = Walk { files: BTreeMap::new(), errors: Vec::new(), unseen: Vec::new() };
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let rd = match list_dir(&dir) {
            Ok(r) => r,
            Err(e) => {
                w.failed(root, &dir, &e);
                continue;
            }
        };
        for ent in rd {
            let ent = match ent {
                Ok(e) => e,
                Err(e) => {
                    w.failed(root, &dir, &e);
                    continue;
                }
            };
            let path = ent.path();
            let name = ent.file_name().to_string_lossy().to_string();
            let ft = match ent.file_type() {
                Ok(t) => t,
                Err(e) => {
                    w.failed(root, &path, &e);
                    continue;
                }
            };
            if ft.is_symlink() {
                continue;
            }
            let Some(rel) = rel_path(root, &path) else { continue };
            if ft.is_dir() {
                if !ig.skip_dir(&name, &rel) {
                    stack.push(path);
                }
            } else if ft.is_file() && !ig.skip_file(&name, &rel) {
                match entry_meta(&ent) {
                    Ok(m) => {
                        let mtime = m.modified().map(system_time_ms).unwrap_or(0);
                        w.files.insert(rel, Seen { size: m.len() as i64, mtime, cloud_only: is_cloud_placeholder(&m) });
                    }
                    Err(e) => w.failed(root, &path, &e),
                }
                if w.files.len() > MAX_FILES_PER_PROJECT {
                    w.errors.push(format!("Stopped after {MAX_FILES_PER_PROJECT} files; add ignore rules for generated folders."));
                    w.unseen.push(String::new());
                    return w;
                }
            }
        }
    }
    // the drive went away while looking: nothing about what's missing is known
    if !root.is_dir() {
        w.unseen.push(String::new());
    }
    w
}
