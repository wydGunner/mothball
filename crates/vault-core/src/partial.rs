//! Undoing part of a change: put back individual change blocks of a file
//! ("hunks"), keeping the rest, even when the file has changed since.
//!
//! A change is a pair of contents, `before` and `after` (one update, one
//! edit). Its blocks are the runs of changed lines between them; they are the
//! same blocks the diff window shows. To undo block k today:
//!
//!   1. compare `after` with the file as it is now, to find where block k's
//!      lines are today;
//!   2. it's safe only if those lines are all still there, unchanged and in a
//!      row, and the line right before and right after them are still their
//!      neighbours (so nothing was edited into or around the block since);
//!   3. then exactly those lines are swapped for the block's `before` lines.
//!
//! Anything else is refused ("changed since"), or reported as already undone
//! when the file already has the `before` lines there. It never guesses.
//! Line endings (CRLF / LF) and a missing final newline are kept as the file
//! has them now.

use crate::db::DbResult;
use crate::diff::{diff_lines, Op};
use crate::json::Json;

/// One run of changed lines: `before[old]` became `after[new]` (half-open,
/// 0-based line ranges).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Block {
    pub old: (usize, usize),
    pub new: (usize, usize),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum State {
    /// can be undone; its lines are at this line in the current file
    Ok(usize),
    /// the file already has the before-lines there
    Already,
    /// the lines (or the lines right around them) changed since
    Changed,
    /// the block only adds or removes a line identical to its neighbour, and
    /// the text reads both as undone and not undone: no guessing
    Unclear,
}

/// Lines with their line endings, and the text compared (without them).
struct Text<'a> {
    raw: Vec<&'a str>,
    keys: Vec<&'a str>,
}

fn split(s: &str) -> Text<'_> {
    let raw: Vec<&str> = s.split_inclusive('\n').collect();
    let keys = raw
        .iter()
        .map(|l| match l.strip_suffix('\n') {
            Some(x) => x.strip_suffix('\r').unwrap_or(x),
            None => l,
        })
        .collect();
    Text { raw, keys }
}

/// The change blocks of an edit script (consecutive non-equal lines).
pub fn runs(ops: &[(Op, usize, usize)]) -> Vec<Block> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0usize, 0usize); // lines of old / new consumed so far
    let mut cur: Option<Block> = None;
    for &(op, _, _) in ops {
        match op {
            Op::Eq => {
                if let Some(b) = cur.take() {
                    out.push(b);
                }
                i += 1;
                j += 1;
            }
            Op::Del => {
                let b = cur.get_or_insert(Block { old: (i, i), new: (j, j) });
                i += 1;
                b.old.1 = i;
            }
            Op::Add => {
                let b = cur.get_or_insert(Block { old: (i, i), new: (j, j) });
                j += 1;
                b.new.1 = j;
            }
        }
    }
    if let Some(b) = cur {
        out.push(b);
    }
    out
}

/// The change blocks between two texts (None: too different to list).
pub fn blocks(before: &str, after: &str) -> Option<Vec<Block>> {
    let (a, b) = (split(before), split(after));
    Some(runs(&diff_lines(&a.keys, &b.keys)?))
}

/// For each line of `from`, where it is in `to` (None: changed or removed).
fn mapping(from: &[&str], to: &[&str]) -> Option<Vec<Option<usize>>> {
    let ops = diff_lines(from, to)?;
    let mut m = vec![None; from.len()];
    for (op, i, j) in ops {
        if op == Op::Eq {
            m[i] = Some(j);
        }
    }
    Some(m)
}

/// How far a block can slide up and down: removing one of two identical
/// lines (or adding a copy of a neighbour) reads the same at several places.
/// `lines`/`range` are the side where the block has lines.
fn slide(lines: &[&str], range: (usize, usize)) -> (usize, usize) {
    let (s, e) = range;
    if s == e {
        return (0, 0);
    }
    let mut up = 0;
    while s > up && lines[s - 1 - up] == lines[e - 1 - up] {
        up += 1;
    }
    let mut down = 0;
    while e + down < lines.len() && lines[s + down] == lines[e + down] {
        down += 1;
    }
    (up, down)
}

/// Where the lines `range` of `from` are in `to`, if they are all there, in a
/// row, and nothing in `to` changed anywhere the block could slide to, nor in
/// the line just outside that on each side.
fn locate(m: &[Option<usize>], range: (usize, usize), sl: (usize, usize), to_len: usize) -> Option<usize> {
    let (s, e) = range;
    let (ws, we) = (s.saturating_sub(sl.0), (e + sl.1).min(m.len()));
    // the window start, from the line before it (or the top of the file)
    let wstart = if ws == 0 { 0 } else { m[ws - 1]? + 1 };
    for (k, idx) in (ws..we).enumerate() {
        if m[idx]? != wstart + k {
            return None;
        }
    }
    let wend = wstart + (we - ws);
    let ok_after = if we == m.len() { wend == to_len } else { m[we]? == wend };
    ok_after.then_some(wstart + (s - ws))
}

/// Whether each block of the change before→after can be undone in `current`.
pub fn states(before: &str, after: &str, current: &str) -> Option<(Vec<Block>, Vec<State>)> {
    let (b0, a, c) = (split(before), split(after), split(current));
    let bl = runs(&diff_lines(&b0.keys, &a.keys)?);
    let ac = mapping(&a.keys, &c.keys)?;
    let unchanged_since = a.keys == c.keys;
    let st = bl
        .iter()
        .map(|blk| {
            // a block slides the same amount on both sides
            let sl = if blk.new.1 > blk.new.0 && blk.old.1 == blk.old.0 {
                slide(&a.keys, blk.new)
            } else if blk.old.1 > blk.old.0 && blk.new.1 == blk.new.0 {
                slide(&b0.keys, blk.old)
            } else {
                (0, 0)
            };
            let ok = locate(&ac, blk.new, sl, c.keys.len());
            // "already undone": compare with `after` with only this block put
            // back (U), whose only differences from the file now are later
            // edits; comparing with all of `before` adds every other block's
            // changes as noise
            let mut u: Vec<&str> = Vec::with_capacity(a.keys.len());
            u.extend_from_slice(&a.keys[..blk.new.0]);
            u.extend_from_slice(&b0.keys[blk.old.0..blk.old.1]);
            u.extend_from_slice(&a.keys[blk.new.1..]);
            let in_u = (blk.new.0, blk.new.0 + (blk.old.1 - blk.old.0));
            let undone = mapping(&u, &c.keys).map(|m| locate(&m, in_u, sl, c.keys.len()).is_some()).unwrap_or(false);
            match (ok, undone) {
                // the file is exactly what the change left: certainly not undone yet
                (Some(at), _) if unchanged_since => State::Ok(at),
                (Some(_), true) => State::Unclear,
                (Some(at), false) => State::Ok(at),
                (None, true) => State::Already,
                (None, false) => State::Changed,
            }
        })
        .collect();
    Some((bl, st))
}

/// Undoes the chosen blocks (indexes into [`blocks`]) in `current`. Errors if
/// any of them can't be undone safely; then nothing is changed.
pub fn undo(before: &str, after: &str, current: &str, chosen: &[usize]) -> Result<String, String> {
    let (bl, st) = states(before, after, current).ok_or("The change is too large to undo in parts")?;
    let (b0, c) = (split(before), split(current));
    let mut todo: Vec<(usize, Block)> = Vec::new();
    for &k in chosen {
        let blk = *bl.get(k).ok_or("That part of the change no longer exists")?;
        match st[k] {
            State::Ok(at) => todo.push((at, blk)),
            State::Already => return Err(format!("Part {} is already undone", k + 1)),
            State::Changed => return Err(format!("Part {} has been changed since, so it can't be put back safely", k + 1)),
            State::Unclear => return Err(format!("Part {} only adds or removes a line identical to the one next to it, and the file has changed since, so Mothball can't tell whether it's already undone. Change that line by hand.", k + 1)),
        }
    }
    todo.sort_by_key(|x| std::cmp::Reverse(x.0)); // from the bottom up: earlier positions stay valid
    todo.dedup_by_key(|x| x.0);
    // the file's own line ending
    // (one with no line endings yet, like an emptied file, goes by `before`)
    let style = |t: &Text| {
        let crlf = t.raw.iter().filter(|l| l.ends_with("\r\n")).count();
        let lf = t.raw.iter().filter(|l| l.ends_with('\n')).count() - crlf;
        (crlf, lf)
    };
    let (crlf, lf) = match style(&c) {
        (0, 0) => style(&b0),
        x => x,
    };
    let nl = if crlf > lf { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = c.raw.iter().map(|s| s.to_string()).collect();
    // does the result end with a block put back from the end of `before`?
    // then the file ends as `before` did; otherwise as it does now
    let mut ends_with_before = false;
    for (at, blk) in todo {
        if at + (blk.new.1 - blk.new.0) == c.raw.len() && blk.old.1 == b0.raw.len() && blk.old.1 > blk.old.0 {
            ends_with_before = true;
        }
        let n_new = blk.new.1 - blk.new.0;
        let put: Vec<String> = (blk.old.0..blk.old.1)
            .map(|i| if b0.raw[i].ends_with('\n') { format!("{}{nl}", b0.keys[i]) } else { b0.keys[i].to_string() })
            .collect();
        lines.splice(at..at + n_new, put);
    }
    // every line but the last needs its line ending (a block put back at the
    // end, or before a last line that had none); the last keeps what it has
    let n = lines.len();
    for (i, l) in lines.iter_mut().enumerate() {
        if i + 1 < n && !l.ends_with('\n') {
            l.push_str(nl);
        }
    }
    let final_newline = if ends_with_before { before.ends_with('\n') } else { current.is_empty() || current.ends_with('\n') };
    if let Some(last) = lines.last_mut() {
        while last.ends_with('\n') || last.ends_with('\r') {
            last.pop();
        }
        if final_newline {
            last.push_str(nl);
        }
    }
    Ok(lines.concat())
}

/// JSON for the UI: each block with where it is and whether it can be undone.
pub fn states_json(before: &str, after: &str, current: &str) -> Json {
    let Some((bl, st)) = states(before, after, current) else {
        return Json::obj().with("tooLarge", true).with("blocks", Json::Arr(vec![]));
    };
    let list = bl
        .iter()
        .zip(st.iter())
        .enumerate()
        .map(|(k, (b, s))| {
            Json::obj()
                .with("i", k)
                .with("oldLine", b.old.0 + 1)
                .with("newLine", b.new.0 + 1)
                .with("removed", b.old.1 - b.old.0)
                .with("added", b.new.1 - b.new.0)
                .with("state", match s {
                    State::Ok(_) => "ok",
                    State::Already => "already",
                    State::Changed => "changed",
                    State::Unclear => "unclear",
                })
        })
        .collect();
    Json::obj().with("tooLarge", false).with("blocks", Json::Arr(list))
}

// ---------------------------------------------------------------- with the vault

use crate::{files, p, projects, versions, Vault};

fn text_of(path: &std::path::Path) -> DbResult<String> {
    let b = std::fs::read(path).map_err(|e| format!("Can't read the file: {e}"))?;
    if b.iter().take(8000).any(|c| *c == 0) {
        return Err("This isn't a text file, so it can only be undone as a whole".into());
    }
    String::from_utf8(b).map_err(|_| "This file isn't plain UTF-8 text, so it can only be undone as a whole".into())
}

fn sides(v: &Vault, file_id: &str, old: &str, new: &str) -> DbResult<(String, String, std::path::PathBuf, crate::db::Row)> {
    let f = v.db.one("SELECT * FROM files WHERE id=?", p![file_id])?.ok_or("File not found")?;
    if f.s("state") != "present" {
        return Err("The file isn't on disk any more".into());
    }
    let (pa, ..) = versions::side(v, file_id, old)?;
    let (pb, ..) = versions::side(v, file_id, new)?;
    let root = projects::root_of(v, &f.s("project_id"))?;
    let cur = crate::util::safe_join(&root, &f.s("rel_path"))?;
    Ok((text_of(&pa)?, text_of(&pb)?, cur, f))
}

/// Which parts of the change old→new can be undone in the file as it is now.
pub fn plan(v: &Vault, file_id: &str, old: &str, new: &str) -> DbResult<Json> {
    let (before, after, cur, _) = sides(v, file_id, old, new)?;
    Ok(states_json(&before, &after, &text_of(&cur)?))
}

/// Undoes the chosen parts of the change old→new in the file on disk. The
/// file's current content is kept in its history first.
pub fn apply(v: &Vault, file_id: &str, old: &str, new: &str, chosen: &[usize], note: &str) -> DbResult<Json> {
    let (before, after, cur, f) = sides(v, file_id, old, new)?;
    let current = text_of(&cur)?;
    let out = undo(&before, &after, &current, chosen)?;
    let cur_sha = crate::util::sha256_bytes(current.as_bytes());
    versions::store(v, &cur, &cur_sha)?;
    versions::ensure_stored(v, &f, &cur, &cur_sha, "before-restore")?;
    // write next to it, check, then swap in
    let dir = cur.parent().ok_or("bad path")?;
    let tmp = dir.join(format!(".pv-tmp-{}", &crate::util::new_id()[..8]));
    std::fs::write(&tmp, out.as_bytes()).map_err(|e| e.to_string())?;
    if std::fs::read(&tmp).ok().as_deref() != Some(out.as_bytes()) {
        let _ = std::fs::remove_file(&tmp);
        return Err("The new content didn't verify; nothing was changed".into());
    }
    // the file must not have changed while we worked
    if crate::util::sha256_file(&cur).ok().as_deref() != Some(cur_sha.as_str()) {
        let _ = std::fs::remove_file(&tmp);
        return Err("The file changed while undoing; nothing was changed. Try again.".into());
    }
    std::fs::rename(&tmp, &cur).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("Couldn't write the file (open in another program?): {e}")
    })?;
    let pid = f.s("project_id");
    files::scan(v, &pid)?;
    let n = chosen.len();
    let entry = crate::timeline::add(
        v,
        &pid,
        "version",
        &format!("Undid {n} part{} of {}", if n == 1 { "" } else { "s" }, f.s("rel_path")),
        "The rest of the change was kept. The file as it was just before is in its history.",
        None,
        false,
    )?;
    if !note.trim().is_empty() {
        crate::timeline::set_note(v, &entry, note.trim())?;
    }
    Ok(Json::obj().with("ok", true).with("undone", n).with("plan", states_json(&before, &after, &out)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn undo1(b: &str, a: &str, c: &str, k: &[usize]) -> Result<String, String> {
        undo(b, a, c, k)
    }

    const BEFORE: &str = "fn avatar() {\n  old_avatar();\n}\n\nfn other() {}\n\nfn username() {\n  old_name();\n}\n";
    const AFTER: &str = "fn avatar() {\n  new_avatar();\n}\n\nfn other() {}\n\nfn username() {\n  broken_name();\n}\n";

    #[test]
    fn undo_one_part_keep_the_other() {
        let bl = blocks(BEFORE, AFTER).unwrap();
        assert_eq!(bl.len(), 2);
        // undo just the username part
        let r = undo1(BEFORE, AFTER, AFTER, &[1]).unwrap();
        assert!(r.contains("new_avatar") && r.contains("old_name") && !r.contains("broken_name"), "{r}");
        // and both: back to before exactly
        assert_eq!(undo1(BEFORE, AFTER, AFTER, &[0, 1]).unwrap(), BEFORE);
    }

    #[test]
    fn later_edits_elsewhere_are_kept() {
        let now = AFTER.replace("fn other() {}", "fn other() { added_later(); }") + "fn more() {}\n";
        let r = undo1(BEFORE, AFTER, &now, &[1]).unwrap();
        assert!(r.contains("added_later") && r.contains("fn more") && r.contains("old_name") && r.contains("new_avatar"), "{r}");
    }

    #[test]
    fn later_edits_inside_or_next_to_the_block_are_refused() {
        // inside
        let now = AFTER.replace("broken_name()", "broken_name2()");
        assert!(undo1(BEFORE, AFTER, &now, &[1]).unwrap_err().contains("changed since"));
        // a line added right after the block
        let now = AFTER.replace("  broken_name();\n", "  broken_name();\n  extra();\n");
        assert!(undo1(BEFORE, AFTER, &now, &[1]).unwrap_err().contains("changed since"));
        // and nothing was changed for the other block either (all or nothing)
        assert!(undo1(BEFORE, AFTER, &now, &[0, 1]).is_err());
        // but the avatar part still can be
        assert!(undo1(BEFORE, AFTER, &now, &[0]).unwrap().contains("old_avatar"));
    }

    #[test]
    fn already_undone_is_reported() {
        let once = undo1(BEFORE, AFTER, AFTER, &[1]).unwrap();
        let (_, st) = states(BEFORE, AFTER, &once).unwrap();
        assert_eq!(st[1], State::Already);
        assert!(matches!(st[0], State::Ok(_)));
        assert!(undo1(BEFORE, AFTER, &once, &[1]).unwrap_err().contains("already undone"));
    }

    #[test]
    fn line_endings_and_final_newline() {
        let crlf = |s: &str| s.replace('\n', "\r\n");
        // a CRLF file stays CRLF
        let r = undo1(&crlf(BEFORE), &crlf(AFTER), &crlf(AFTER), &[1]).unwrap();
        assert!(!r.replace("\r\n", "").contains('\n'), "LF crept into a CRLF file");
        // the file was converted to CRLF after the change: lines put back use CRLF
        let r = undo1(BEFORE, AFTER, &crlf(AFTER), &[1]).unwrap();
        assert!(r.contains("  old_name();\r\n") && !r.replace("\r\n", "").contains('\n'));
        // no final newline is kept
        let (b, a) = ("a\nb\nc", "a\nB\nc");
        assert_eq!(undo1(b, a, a, &[0]).unwrap(), "a\nb\nc");
        // a block at the very end, before was longer
        let (b, a) = ("a\nb\nc\nd", "a\nb");
        assert_eq!(undo1(b, a, a, &[0]).unwrap(), "a\nb\nc\nd");
        let (b, a) = ("a\nb\nc\nd\n", "a\nb\n");
        assert_eq!(undo1(b, a, a, &[0]).unwrap(), "a\nb\nc\nd\n");
        // insertion-only and deletion-only blocks, at the start
        assert_eq!(undo1("x\ny\n", "new\nx\ny\n", "new\nx\ny\n", &[0]).unwrap(), "x\ny\n");
        assert_eq!(undo1("gone\nx\ny\n", "x\ny\n", "x\ny\n", &[0]).unwrap(), "gone\nx\ny\n");
        // empty file before / after
        assert_eq!(undo1("", "a\nb\n", "a\nb\n", &[0]).unwrap(), "");
        assert_eq!(undo1("a\nb\n", "", "", &[0]).unwrap(), "a\nb\n");
    }

    #[test]
    fn repeated_lines_only_touch_the_block() {
        let b = "}\n}\n}\nx\n}\n}\n";
        let a = "}\n}\n}\nX\n}\n}\n";
        let now = format!("{a}}}\n");
        let r = undo1(b, a, &now, &[0]).unwrap();
        assert_eq!(r, format!("{b}}}\n"));
    }

    // ------------------------------------------------ randomized property test

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n.max(1) as u64) as usize
        }
    }

    fn line(r: &mut Rng) -> String {
        // a small vocabulary on purpose: lots of repeated lines, like real code
        const W: &[&str] = &["}", "{", "", "  return x;", "  let a = 1;", "  call();", "fn f() {", "// note", "  if a {", "  }"];
        if r.below(4) == 0 {
            format!("  v{} = {};", r.below(50), r.below(9))
        } else {
            W[r.below(W.len())].to_string()
        }
    }

    /// An independent model of the expected result: the lines of `after`,
    /// with block k's lines replaced by the before-lines, plus later edits
    /// applied at their own positions.
    #[test]
    fn random_changes_undo_exactly_the_chosen_parts() {
        let seed: u64 = std::env::var("PV_PARTIAL_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(0x9e3779b97f4a7c15);
        let cases: usize = std::env::var("PV_PARTIAL_CASES").ok().and_then(|s| s.parse().ok()).unwrap_or(4000);
        let mut rng = Rng(seed | 1);
        let (mut tested, mut refused, mut already, mut weak, mut untouched_refused, mut twice, mut unclear, mut twins, mut twin_refused) = (0, 0, 0, 0, 0, 0, 0, 0, 0);
        for case in 0..cases {
            let n = 3 + rng.below(40);
            let before: Vec<String> = (0..n).map(|_| line(&mut rng)).collect();
            // the change: a few random edits
            let mut after = before.clone();
            for _ in 0..1 + rng.below(4) {
                let at = rng.below(after.len() + 1);
                match rng.below(3) {
                    0 => after.insert(at, line(&mut rng)),
                    1 if at < after.len() => {
                        after.remove(at);
                    }
                    _ if at < after.len() => after[at] = format!("{} // changed {case}", after[at]),
                    _ => after.push(line(&mut rng)),
                }
            }
            let nl = if rng.below(3) == 0 { "\r\n" } else { "\n" };
            let end = if rng.below(4) == 0 { "" } else { nl };
            let join = |v: &[String]| if v.is_empty() { String::new() } else { v.join(nl) + end };
            // "…\n" + an empty last line with no newline is the same text as
            // "…\n": the model can't tell them apart, so skip that one shape
            if end.is_empty() && [&before, &after].iter().any(|v| v.last().map(|l| l.is_empty()).unwrap_or(false)) {
                continue;
            }
            let (b, a) = (join(&before), join(&after));
            let Some(bl) = blocks(&b, &a) else { continue };
            if bl.is_empty() {
                continue;
            }
            let k = rng.below(bl.len());
            let blk = bl[k];
            // later edits to the current file, each either well away from
            // the block (must be kept) or touching it (must be refused)
            let mut cur = after.clone();
            let mut touched = false;
            let mut expected: Vec<String> = after.clone();
            // a later edit: insert, change or delete a line somewhere
            let mut later: Option<(usize, usize, String)> = None; // (kind, at, text)
            if rng.below(3) > 0 && !after.is_empty() {
                let kind = rng.below(3);
                let at = if kind == 0 { rng.below(after.len() + 1) } else { rng.below(after.len()) };
                let l = format!("  later_{case}();");
                touched = match kind {
                    // inserted inside the block or right against either end
                    0 => at >= blk.new.0 && at <= blk.new.1,
                    // changing / deleting a block line or one of its neighbours
                    _ => at + 1 >= blk.new.0 && at <= blk.new.1,
                };
                match kind {
                    0 => cur.insert(at, l.clone()),
                    1 => cur[at] = l.clone(),
                    _ => {
                        cur.remove(at);
                    }
                }
                later = Some((kind, at, l));
            }
            let undone_block: Vec<String> = before[blk.old.0..blk.old.1].to_vec();
            expected.splice(blk.new.0..blk.new.1, undone_block.clone());
            if let (Some((kind, at, l)), false) = (&later, touched) {
                let pos = if *at > blk.new.1 || (*kind != 0 && *at >= blk.new.1) { at + undone_block.len() - (blk.new.1 - blk.new.0) } else { *at };
                match kind {
                    0 => expected.insert(pos, l.clone()),
                    1 => expected[pos] = l.clone(),
                    _ => {
                        expected.remove(pos);
                    }
                }
            }
            if end.is_empty() && [&cur, &expected].iter().any(|v| v.last().map(|l| l.is_empty()).unwrap_or(false)) {
                continue;
            }
            let c = join(&cur);
            let want = join(&expected);
            match undo(&b, &a, &c, &[k]) {
                Ok(got) => {
                    if touched {
                        // only acceptable when the later edit deleted one of two identical
                        // lines: the same text as deleting its twin, away from the block
                        let Some((2, at, _)) = later else { panic!("case {case}: an edit touching the block was not refused\nbefore:{b:?}\nafter:{a:?}\ncur:{c:?}\ngot:{got:?}") };
                        // any line in the run of identical lines around it
                        let (mut rs, mut re) = (at, at + 1);
                        while rs > 0 && after[rs - 1] == after[at] {
                            rs -= 1;
                        }
                        while re < after.len() && after[re] == after[at] {
                            re += 1;
                        }
                        let ok = (rs..re).filter(|&t| !(t + 1 >= blk.new.0 && t <= blk.new.1)).any(|t| {
                            let mut alt = after.clone();
                            alt.splice(blk.new.0..blk.new.1, undone_block.clone());
                            let pos = if t >= blk.new.1 { t + undone_block.len() - (blk.new.1 - blk.new.0) } else { t };
                            alt.remove(pos);
                            got == join(&alt)
                        });
                        assert!(ok, "case {case}: not refused, and no identical line away from the block explains the result\nbefore:{b:?}\nafter:{a:?}\ncur:{c:?}\ngot:{got:?}");
                        twins += 1;
                    } else {
                        assert_eq!(got, want, "case {case}: block {k} {blk:?}\nbefore:{b:?}\nafter:{a:?}\ncur:{c:?}");
                    }
                    // undoing the same part again must never succeed
                    assert!(undo(&b, &a, &got, &[k]).is_err(), "case {case}: part {k} could be undone twice\nB:{b:?}\nA:{a:?}\nC:{c:?}\nGOT:{got:?}\nblocks:{bl:?}\nlater:{later:?}");
                    // with no later edit: any set of parts gives after with
                    // those parts put back, and all of them give `before`
                    if later.is_none() {
                        let pick: Vec<usize> = (0..bl.len()).filter(|_| rng.below(2) == 0).collect();
                        if !pick.is_empty() {
                            let mut exp = after.clone();
                            for &i in pick.iter().rev() {
                                exp.splice(bl[i].new.0..bl[i].new.1, before[bl[i].old.0..bl[i].old.1].to_vec());
                            }
                            if !(end.is_empty() && exp.last().map(|l| l.is_empty()).unwrap_or(false)) {
                                assert_eq!(undo(&b, &a, &c, &pick).unwrap(), join(&exp), "case {case}: parts {pick:?}");
                            }
                        }
                        let all: Vec<usize> = (0..bl.len()).collect();
                        assert_eq!(undo(&b, &a, &c, &all).unwrap(), b, "case {case}: undoing every block must give before\nB:{b:?}\nA:{a:?}\nblocks:{bl:?}");
                    }
                    // and the undone block now reads as already undone
                    let (_, st) = states(&b, &a, &got).unwrap();
                    match st[k] {
                        State::Already => {}
                        State::Changed | State::Unclear => weak += 1, // no button: harmless
                        State::Ok(_) => {
                            // offered again: undoing it twice must still only
                            // swap lines that equal the block's after-lines
                            twice += 1;
                            if std::env::var("PV_DBG").is_ok() { eprintln!("TWICE case {case}\nB:{b:?}\nA:{a:?}\nC:{c:?}\nGOT:{got:?}"); }
                        }
                    }
                    tested += 1;
                }
                Err(e) if e.contains("can't tell") => unclear += 1,
                Err(e) if e.contains("changed since") => {
                    if !touched {
                        // fine only when the edited line has an identical twin next to
                        // it: then the same text also reads as touching the block
                        // or when the edit is where the block could slide to (by design)
                        let al: Vec<&str> = after.iter().map(|x| x.as_str()).collect();
                        let bl0: Vec<&str> = before.iter().map(|x| x.as_str()).collect();
                        let sl = if blk.new.1 > blk.new.0 && blk.old.1 == blk.old.0 { slide(&al, blk.new) } else if blk.old.1 > blk.old.0 && blk.new.1 == blk.new.0 { slide(&bl0, blk.old) } else { (0, 0) };
                        let in_window = matches!(later, Some((_, at, _)) if at + 1 + sl.0 >= blk.new.0 && at <= blk.new.1 + sl.1);
                        let twin = in_window || matches!(later, Some((k2, at, _)) if k2 != 0 && ((at > 0 && after[at - 1] == after[at]) || (at + 1 < after.len() && after[at + 1] == after[at])));
                        if twin {
                            twin_refused += 1;
                        } else {
                            untouched_refused += 1;
                            eprintln!("UNTOUCHED case {case} blk={blk:?} later={later:?}\nB:{b:?}\nA:{a:?}\nC:{c:?}");
                        }
                    }
                    refused += 1
                }
                Err(e) if e.contains("already undone") => already += 1,
                Err(e) => panic!("case {case}: unexpected error {e}"),
            }
        }
        // the model must actually be exercised
        assert!(tested > cases / 2, "only {tested} cases were undone ({refused} refused, {already} already)");
        assert!(refused > cases / 40, "the refusal path was barely exercised: {refused}");
        assert_eq!(twice, 0, "a part that was just undone must never be offered again");
        assert_eq!(untouched_refused, 0, "an edit away from the block must never cause a refusal");
        eprintln!("random parts: {tested} undone exactly, {refused} refused ({untouched_refused} of them with the later edit not touching the block), {already} already undone, {unclear} unclear (duplicate-line blocks after later edits), {weak} with no button afterwards, {twice} offered again, {twins} read as editing the far twin, {twin_refused} refused as editing the near twin");
    }
}

#[cfg(test)]
mod app_tests {
    use super::*;
    use crate::json::Json;
    use std::fs;

    /// The diff window's block numbers must be the blocks undone here, or a
    /// button would undo the wrong part.
    #[test]
    fn diff_window_blocks_are_the_undo_blocks() {
        let mut x = 12345u64;
        let mut r = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        for _ in 0..2000 {
            let n = 2 + r(30) as usize;
            let b: Vec<String> = (0..n).map(|_| format!("l{}", r(6))).collect();
            let mut a = b.clone();
            for _ in 0..1 + r(4) {
                let at = r(a.len() as u64 + 1) as usize;
                match r(3) {
                    0 => a.insert(at, format!("n{}", r(6))),
                    1 if at < a.len() => {
                        a.remove(at);
                    }
                    _ if at < a.len() => a[at] = format!("c{}", r(6)),
                    _ => {}
                }
            }
            let (bs, as_) = (b.join("\n") + "\n", a.join("\n") + "\n");
            let bl = blocks(&bs, &as_).unwrap();
            let d = crate::diff::diff_json(&bs, &as_, 3);
            // first old/new line of each numbered block, from the diff window's data
            let mut firsts: std::collections::BTreeMap<i64, (Option<i64>, Option<i64>)> = Default::default();
            for h in d.get("hunks").unwrap().as_arr().unwrap() {
                for l in h.get("lines").unwrap().as_arr().unwrap() {
                    if let Some(k) = l.get("b").and_then(|x| x.as_i64()) {
                        let e = firsts.entry(k).or_insert((None, None));
                        if e.0.is_none() { e.0 = l.get("o").and_then(|x| x.as_i64()); }
                        if e.1.is_none() { e.1 = l.get("n").and_then(|x| x.as_i64()); }
                    }
                }
            }
            assert_eq!(firsts.len(), bl.len(), "{bs:?} -> {as_:?}");
            for (k, blk) in bl.iter().enumerate() {
                let (o, nn) = firsts[&(k as i64)];
                if blk.old.1 > blk.old.0 { assert_eq!(o, Some(blk.old.0 as i64 + 1)); }
                if blk.new.1 > blk.new.0 { assert_eq!(nn, Some(blk.new.0 as i64 + 1)); }
            }
        }
    }

    #[test]
    fn undo_one_part_of_an_update_in_a_real_project() {
        let (t, v) = crate::testutil::vault();
        let d = t.0.join("Gunsmith");
        fs::create_dir_all(&d).unwrap();
        let before = "function avatar() {\r\n  return oldAvatar();\r\n}\r\n\r\nfunction username() {\r\n  return oldName();\r\n}\r\n";
        fs::write(d.join("profile.js"), before).unwrap();
        let pid = crate::api::dispatch(&v, "projects.create", &Json::obj().with("name", "Gunsmith").with("category", "software").with("linkPath", d.to_string_lossy().to_string())).unwrap().str_of("id").unwrap();
        files::scan(&v, &pid).unwrap();
        // an update that changes both
        let dl = t.0.join("dl/Gunsmith");
        fs::create_dir_all(&dl).unwrap();
        let after = before.replace("oldAvatar()", "newAvatar(size)").replace("oldName()", "brokenName(");
        fs::write(dl.join("profile.js"), &after).unwrap();
        let paths = Json::Arr(vec![Json::from(dl.to_string_lossy().to_string())]);
        crate::api::dispatch(&v, "files.update", &Json::obj().with("projectId", pid.as_str()).with("paths", paths)).unwrap();
        // and a later edit elsewhere in the file
        let now = after.replace("}\r\n\r\nfunction username", "}\r\n// later note\r\n\r\nfunction username");
        fs::write(d.join("profile.js"), &now).unwrap();
        files::scan(&v, &pid).unwrap();
        let f = v.db.one("SELECT id FROM files WHERE rel_path='profile.js'", p![]).unwrap().unwrap().s("id");
        let (bs, as_) = (crate::util::sha256_bytes(before.as_bytes()), crate::util::sha256_bytes(after.as_bytes()));
        let args = || Json::obj().with("fileId", f.as_str()).with("old", format!("sha:{bs}")).with("new", format!("sha:{as_}"));
        let plan = crate::api::dispatch(&v, "versions.partsPlan", &args()).unwrap();
        let blocks = plan.get("blocks").unwrap().as_arr().unwrap().clone();
        assert_eq!(blocks.len(), 2);
        assert!(blocks.iter().all(|b| b.str_of("state").as_deref() == Some("ok")), "{}", plan.pretty());
        // undo only the username part, with a why
        let r = crate::api::dispatch(&v, "versions.undoParts", &args().with("parts", Json::Arr(vec![Json::from(1)])).with("note", "username edit broke login")).unwrap();
        assert_eq!(r.get("undone").and_then(|x| x.as_i64()), Some(1));
        let got = fs::read_to_string(d.join("profile.js")).unwrap();
        assert!(got.contains("newAvatar(size)") && got.contains("oldName()") && got.contains("// later note") && !got.contains("brokenName"), "{got}");
        assert!(!got.replace("\r\n", "").contains('\n'), "line endings kept");
        // the part now reads as undone, the other one can still be undone
        let plan = crate::api::dispatch(&v, "versions.partsPlan", &args()).unwrap();
        let st: Vec<String> = plan.get("blocks").unwrap().as_arr().unwrap().iter().map(|b| b.str_of("state").unwrap()).collect();
        assert_eq!(st, vec!["ok", "already"]);
        // the version from just before is in history, and the Timeline says what happened
        let hist = versions::list(&v, &f).unwrap();
        let prev = crate::util::sha256_bytes(now.as_bytes());
        assert!(hist.as_arr().unwrap().iter().any(|x| x.str_of("sha256").as_deref() == Some(prev.as_str())));
        let e = v.db.one("SELECT summary, note FROM timeline WHERE summary LIKE 'Undid 1 part of profile.js'", p![]).unwrap().unwrap();
        assert_eq!(e.s("note"), "username edit broke login");
        // undoing it again is refused, the file untouched
        let err = crate::api::dispatch(&v, "versions.undoParts", &args().with("parts", Json::Arr(vec![Json::from(1)]))).unwrap_err();
        assert!(err.contains("already undone"), "{err}");
        assert_eq!(fs::read_to_string(d.join("profile.js")).unwrap(), got);
    }
}
