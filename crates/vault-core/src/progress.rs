//! What a long operation is doing right now, readable WITHOUT the vault lock,
//! so the window can show "Copying files, 1,234 of 20,000" instead of looking
//! frozen.
//!
//! Operations nest (an import ends with a scan) and can run side by side (a
//! full check in the background while a file is saved), so each is tracked per
//! thread: [`begin`] returns a guard that ends it. [`get`] reports the one that
//! has been running longest.

use crate::json::Json;
use std::sync::Mutex;
use std::thread::ThreadId;

struct Op {
    thread: ThreadId,
    label: String,
    done: i64,
    total: i64,
    /// runs without holding the vault: the rest of the app keeps working
    background: bool,
}

static OPS: Mutex<Vec<Op>> = Mutex::new(Vec::new());

pub struct Guard(ThreadId);

impl Drop for Guard {
    fn drop(&mut self) {
        with_ops(|ops| {
            if let Some(i) = ops.iter().rposition(|o| o.thread == self.0) {
                ops.remove(i);
            }
        });
    }
}

fn with_ops<T>(f: impl FnOnce(&mut Vec<Op>) -> T) -> T {
    f(&mut OPS.lock().unwrap_or_else(|p| p.into_inner()))
}
fn current(f: impl FnOnce(&mut Op)) {
    let me = std::thread::current().id();
    with_ops(|ops| {
        if let Some(o) = ops.iter_mut().rev().find(|o| o.thread == me) {
            f(o);
        }
    });
}

fn start(label: &str, total: i64, background: bool) -> Guard {
    let thread = std::thread::current().id();
    with_ops(|ops| ops.push(Op { thread, label: label.to_string(), done: 0, total, background }));
    Guard(thread)
}

/// Starts reporting `label` with `total` steps (0 if not known yet).
pub fn begin(label: &str, total: i64) -> Guard {
    start(label, total, false)
}

/// Like [`begin`], for work that doesn't hold the vault while it runs.
pub fn begin_background(label: &str, total: i64) -> Guard {
    start(label, total, true)
}

pub fn set_total(total: i64) {
    current(|o| o.total = total);
}

/// One more step done.
pub fn tick() {
    current(|o| o.done += 1);
}

pub fn get() -> Json {
    with_ops(|ops| {
        let Some(first) = ops.first().map(|o| o.thread) else {
            return Json::obj().with("label", "").with("done", 0).with("total", 0).with("background", false);
        };
        let innermost = ops.iter().rev().find(|o| o.thread == first).unwrap();
        // short steps inside background work do hold the vault, but only briefly
        let background = ops.iter().any(|o| o.thread == first && o.background);
        Json::obj().with("label", innermost.label.as_str()).with("done", innermost.done).with("total", innermost.total).with("background", background)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operations_nest_and_run_side_by_side() {
        let mine = std::thread::current().id();
        let top = || with_ops(|ops| ops.iter().rev().find(|o| o.thread == mine).map(|o| (o.label.clone(), o.done, o.total)));
        let a = begin_background("outer", 10);
        tick();
        {
            let _b = begin("inner", 3);
            tick();
            tick();
            std::thread::spawn(|| {
                let _c = begin("elsewhere", 99);
                tick();
            })
            .join()
            .unwrap();
            assert_eq!(top(), Some(("inner".into(), 2, 3)));
        }
        assert_eq!(top(), Some(("outer".into(), 1, 10)), "the outer one goes on where it was");
        drop(a);
        assert_eq!(top(), None);
    }
}
