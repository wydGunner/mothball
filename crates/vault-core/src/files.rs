//! File indexing, reconciliation, imports, and file-level documentation.
//!
//! Identity model
//! --------------
//! Every file gets a random, stable `id` the first time it is seen. Notes,
//! tags, links and history hang off that id, never off the path. A scan
//! compares the folder with the index and classifies each difference:
//!
//! * same path, same size+mtime        -> unchanged (not re-hashed)
//! * same path, content changed        -> modified (doc kept, flagged)
//! * path gone + new path, same SHA-256,
//!   and that hash is unique on both sides -> moved/renamed (doc follows)
//! * anything ambiguous (duplicate hashes, same name elsewhere with different
//!   content)                            -> both kept separate, and a review
//!   item is created for the user
//! * path gone, no match                -> marked missing (doc retained)
//!
//! Documentation is therefore never silently attached to a different file.
//! If the project folder itself is unreachable (unplugged drive), the scan
//! aborts without marking anything missing.

use crate::drive::{with, With};
use crate::db::{DbResult, Row};
use crate::json::Json;
use crate::util::{extension_of, new_id, now_ms, rel_path, safe_join, sha256_file, system_time_ms, unique_dest};
use crate::{p, projects, search, timeline, Vault};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

mod walk;
mod scan;
mod reviews;
mod listing;
mod import;
mod edit;
mod docs;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod zip_import_tests;
#[cfg(test)]
mod detection_tests;

pub use walk::*;
pub use scan::*;
pub use reviews::*;
pub use listing::*;
pub use import::*;
pub use edit::*;
pub use docs::*;

const ALWAYS_IGNORE_DIRS: &[&str] = &[".git", ".hg", ".svn", "node_modules", "__pycache__", ".vs", "$RECYCLE.BIN", "System Volume Information"];
const ALWAYS_IGNORE_FILES: &[&str] = &["Thumbs.db", "desktop.ini", ".DS_Store"];
const MAX_FILES_PER_PROJECT: usize = 500_000;

pub fn classify(ext: &str) -> &'static str {
    match ext {
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "cs" | "c" | "h" | "cpp" | "hpp" | "cc" | "go"
        | "java" | "kt" | "lua" | "gsc" | "csc" | "gsh" | "gd" | "shader" | "hlsl" | "glsl" | "sh" | "bat" | "ps1" | "cmd"
        | "rb" | "php" | "swift" | "sql" | "css" | "scss" | "html" | "vue" | "svelte" | "ino" => "code",
        "md" | "markdown" | "txt" | "rtf" | "pdf" | "doc" | "docx" | "odt" | "xls" | "xlsx" | "csv" | "ppt" | "pptx" | "srt" | "vtt" => "document",
        "json" | "yaml" | "yml" | "toml" | "xml" | "ini" | "cfg" | "conf" | "env" | "lock" | "toc" | "menu" | "inc" | "str" | "arena" | "vision"
        | "sun" | "shock" | "rumble" | "graph" | "def" | "properties" | "editorconfig" | "gitignore" | "gitattributes" => "config",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "ico" | "tga" | "psd" | "psb" | "tif" | "tiff" | "exr" | "hdr" | "ai" | "afdesign"
        | "afphoto" | "afpub" | "kra" | "xcf" | "clip" | "indd" | "sketch" | "fig" | "xd" | "procreate" | "blp" | "dds" => "image",
        "stl" | "obj" | "3mf" | "ply" | "amf" => "mesh",
        "step" | "stp" | "f3d" | "f3z" | "fcstd" | "iges" | "igs" | "scad" | "blend" | "fbx" | "dae" | "gltf" | "glb" | "max" | "ma" | "mb" | "c4d"
        | "hip" | "hipnc" | "ztl" | "zpr" | "usd" | "usda" | "usdz" | "abc" | "spp" | "sbs" | "sbsar" | "sldprt" | "sldasm" | "slddrw" | "ipt" | "iam"
        | "idw" | "dwg" | "dxf" | "3dm" | "catpart" | "catproduct" | "x_t" | "x_b" => "model",
        "gcode" | "bgcode" | "gco" | "nc" | "tap" | "ngc" => "gcode",
        "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "bz2" | "iwd" | "ff" => "archive",
        "unity" | "prefab" | "asset" | "mat" | "meta" | "controller" | "anim" | "asmdef" | "uasset" | "umap" | "tscn" | "tres" => "engine",
        "wav" | "mp3" | "ogg" | "flac" | "aiff" | "m4a" | "als" | "flp" | "rpp" => "audio",
        "mp4" | "mov" | "mkv" | "webm" | "avi" | "mxf" | "m4v" | "veg" | "vf" | "prproj" | "drp" | "fcpxml" | "kdenlive" | "mlt" | "wfp" | "aep"
        | "aepx" | "mogrt" | "comp" => "video",
        "kicad_pcb" | "kicad_sch" | "kicad_pro" | "sch" | "brd" | "gbr" | "drl" | "fzz" => "electronics",
        "exe" | "dll" | "so" | "dylib" | "bin" | "elf" | "hex" | "uf2" => "binary",
        "otf" | "ttf" | "woff" | "woff2" => "font",
        _ => "other",
    }
}

/// The extensions `classify` calls "config" that older builds called "other".
/// A migration re-labels files already indexed with these.
pub const NEWLY_CONFIG_EXTS: &[&str] = &["menu", "inc", "str", "arena", "vision", "sun", "shock", "rumble", "graph", "def", "properties", "editorconfig", "gitignore", "gitattributes"];

/// Whether these bytes (the start of a file) read as text: no NUL bytes, and
/// valid UTF-8 apart from a character cut off at the end of the sample, or
/// almost entirely printable single-byte text (Windows-1252 configs).
pub fn looks_text(sample: &[u8]) -> bool {
    if sample.is_empty() || sample.contains(&0) {
        return false;
    }
    // control characters other than whitespace: rare in text, common in binaries
    let odd = sample.iter().filter(|&&b| b < 0x20 && !matches!(b, b'\n' | b'\r' | b'\t' | 0x0c | 0x1b)).count();
    if odd * 100 > sample.len() {
        return false;
    }
    match std::str::from_utf8(sample) {
        Ok(_) => true,
        Err(e) if e.error_len().is_none() && sample.len() - e.valid_up_to() < 4 => true,
        // not UTF-8: accept single-byte text (Windows-1252) that is mostly ASCII
        Err(_) => sample.iter().filter(|&&b| b >= 0x80).count() * 10 <= sample.len(),
    }
}

/// Reads the first 8 KB of a file and checks it with `looks_text`.
pub fn sniff_text(path: &Path) -> bool {
    use std::io::Read;
    let mut buf = vec![0u8; 8192];
    let Ok(mut f) = std::fs::File::open(path) else { return false };
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(_) => return false,
        }
    }
    looks_text(&buf[..n])
}

pub fn is_text_ext(ext: &str) -> bool {
    matches!(classify(ext), "code" | "config")
        || matches!(ext, "md" | "markdown" | "txt" | "csv" | "log" | "gitignore" | "gcode" | "scad" | "meta" | "asmdef" | "kicad_sch" | "kicad_pro" | "tres" | "tscn" | "srt" | "vtt" | "fcpxml" | "kdenlive" | "mlt" | "aepx" | "jsx" | "nc" | "ngc" | "tap")
}
