//! A counting allocator: calls, bytes and reallocations while switched on,
//! with one backtrace sampled every `SAMPLE` allocations and keyed by its
//! first frames inside rusty_pdf_core, so a census names its call sites.
//!
//! This binary is a deliverable, so it may own `#[global_allocator]`; no
//! library crate does.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

pub struct Counting;

static ON: AtomicBool = AtomicBool::new(false);
static CALLS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);
static REALLOCS: AtomicU64 = AtomicU64::new(0);
static REALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
const SAMPLE: u64 = 997;
static SITES: Mutex<BTreeMap<String, u64>> = Mutex::new(BTreeMap::new());

thread_local! {
    static INSIDE: Cell<bool> = const { Cell::new(false) };
}

fn sample() {
    // Re-entry guard: capturing and formatting a backtrace allocates.
    let first = INSIDE.with(|g| !g.replace(true));
    if !first {
        return;
    }
    let bt = std::backtrace::Backtrace::force_capture().to_string();
    let frames: Vec<String> = bt
        .lines()
        .filter_map(|l| {
            let l = l.trim();
            let name = l.split_once(": ")?.1;
            name.starts_with("rusty_pdf_core::").then(|| {
                // Drop the hash suffix.
                name.rsplit_once("::h").map_or(name, |(head, _)| head).trim_start_matches("rusty_pdf_core::").to_owned()
            })
        })
        .take(3)
        .collect();
    let key = if frames.is_empty() { "(outside rusty_pdf_core)".to_owned() } else { frames.join(" < ") };
    if let Ok(mut sites) = SITES.lock() {
        *sites.entry(key).or_default() += 1;
    }
    INSIDE.with(|g| g.set(false));
}

fn count(size: usize) {
    if ON.load(Ordering::Relaxed) {
        let n = CALLS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(size as u64, Ordering::Relaxed);
        if n.is_multiple_of(SAMPLE) {
            sample();
        }
    }
}

// SAFETY: every method forwards to `System` with the caller's own arguments;
// the counting touches only atomics and a guarded mutex.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if ON.load(Ordering::Relaxed) {
            REALLOCS.fetch_add(1, Ordering::Relaxed);
            REALLOC_BYTES.fetch_add(new_size as u64, Ordering::Relaxed);
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

/// What one counted phase did.
pub struct Census {
    pub calls: u64,
    pub bytes: u64,
    pub reallocs: u64,
    pub realloc_bytes: u64,
    pub sites: Vec<(String, u64)>,
}

/// Count the allocations `f` makes.
pub fn census(f: impl FnOnce()) -> Census {
    CALLS.store(0, Ordering::Relaxed);
    BYTES.store(0, Ordering::Relaxed);
    REALLOCS.store(0, Ordering::Relaxed);
    REALLOC_BYTES.store(0, Ordering::Relaxed);
    if let Ok(mut s) = SITES.lock() {
        s.clear();
    }
    ON.store(true, Ordering::SeqCst);
    f();
    ON.store(false, Ordering::SeqCst);
    let mut sites: Vec<(String, u64)> = SITES.lock().map(|s| s.iter().map(|(k, v)| (k.clone(), *v)).collect()).unwrap_or_default();
    sites.sort_by_key(|s| std::cmp::Reverse(s.1));
    Census {
        calls: CALLS.load(Ordering::Relaxed),
        bytes: BYTES.load(Ordering::Relaxed),
        reallocs: REALLOCS.load(Ordering::Relaxed),
        realloc_bytes: REALLOC_BYTES.load(Ordering::Relaxed),
        sites,
    }
}

pub const SAMPLE_EVERY: u64 = SAMPLE;
