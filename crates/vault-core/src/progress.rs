//! What a long operation is doing right now, readable WITHOUT the vault lock
//! (the operation holds that lock), so the window can show "Copying files,
//! 1,234 of 20,000" instead of looking frozen.
//!
//! Operations nest (an import ends with a scan): [`begin`] returns a guard that
//! puts the outer operation's progress back when the inner one finishes.

use crate::json::Json;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Mutex;

static DONE: AtomicI64 = AtomicI64::new(0);
static TOTAL: AtomicI64 = AtomicI64::new(0);
static STACK: Mutex<Vec<(String, i64, i64)>> = Mutex::new(Vec::new());
static LABEL: Mutex<String> = Mutex::new(String::new());

pub struct Guard(());

impl Drop for Guard {
    fn drop(&mut self) {
        let prev = STACK.lock().ok().and_then(|mut s| s.pop());
        let (label, total, done) = prev.unwrap_or_default();
        if let Ok(mut l) = LABEL.lock() {
            *l = label;
        }
        TOTAL.store(total, Ordering::Relaxed);
        DONE.store(done, Ordering::Relaxed);
    }
}

/// Starts reporting `label` with `total` steps (0 if not known yet).
pub fn begin(label: &str, total: i64) -> Guard {
    let cur = LABEL.lock().map(|l| l.clone()).unwrap_or_default();
    if let Ok(mut s) = STACK.lock() {
        s.push((cur, TOTAL.load(Ordering::Relaxed), DONE.load(Ordering::Relaxed)));
    }
    if let Ok(mut l) = LABEL.lock() {
        *l = label.to_string();
    }
    TOTAL.store(total, Ordering::Relaxed);
    DONE.store(0, Ordering::Relaxed);
    Guard(())
}

pub fn set_total(total: i64) {
    TOTAL.store(total, Ordering::Relaxed);
}

/// One more step done.
pub fn tick() {
    DONE.fetch_add(1, Ordering::Relaxed);
}

pub fn get() -> Json {
    let label = LABEL.lock().map(|l| l.clone()).unwrap_or_default();
    Json::obj().with("label", label).with("done", DONE.load(Ordering::Relaxed)).with("total", TOTAL.load(Ordering::Relaxed))
}
