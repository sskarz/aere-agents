//! An allocator that ends the program when it holds more than it may.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};

/// How a reader ends that needed too much memory.
pub(crate) const TOO_MUCH: i32 = 77;

/// The most bytes that may be held, 0 for no limit.
static MOST: AtomicIsize = AtomicIsize::new(0);
/// The bytes held since there is a limit. Below zero when what was there before is given back.
static HELD: AtomicIsize = AtomicIsize::new(0);

/// The system's allocator. Without a limit it only looks whether there is one.
#[derive(Debug, Default)]
pub struct Memory;

/// Hold at most `most` bytes from now on. False if this program's allocator isn't [`Memory`].
pub(crate) fn limit(most: usize) -> bool {
    MOST.store(isize::try_from(most).unwrap_or(isize::MAX), Relaxed);
    let before = HELD.load(Relaxed);
    let probe = std::hint::black_box(Vec::<u8>::with_capacity(4096));
    let counted = HELD.load(Relaxed) > before;
    drop(probe);
    counted
}

fn take(bytes: usize) {
    let most = MOST.load(Relaxed);
    if most == 0 {
        return;
    }
    // A layout's size fits an isize.
    let bytes = bytes as isize;
    let held = HELD.fetch_add(bytes, Relaxed);
    if held.saturating_add(bytes) > most {
        // Ending takes a little memory too.
        MOST.store(0, Relaxed);
        std::process::exit(TOO_MUCH);
    }
}

fn give_back(bytes: usize) {
    if MOST.load(Relaxed) != 0 {
        HELD.fetch_sub(bytes as isize, Relaxed);
    }
}

// SAFETY: every call goes to the system's allocator with what the caller handed in, and its answer comes back as it is. Counting
// touches only atomics, so it neither allocates nor panics.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Memory {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        take(layout.size());
        // SAFETY: the caller's promise about `layout` is the one asked for here.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        take(layout.size());
        // SAFETY: as in `alloc`.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        give_back(layout.size());
        // SAFETY: `at` came from `System` with this `layout`: all of them do.
        unsafe { System.dealloc(at, layout) }
    }

    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // Both are there while the bytes are moved.
        take(size);
        // SAFETY: as in `dealloc`, and the caller's promise about `size` is the one asked for here.
        let moved = unsafe { System.realloc(at, layout, size) };
        give_back(if moved.is_null() { size } else { layout.size() });
        moved
    }
}
