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

#[inline]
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

#[inline]
fn give_back(bytes: usize) {
    if MOST.load(Relaxed) != 0 {
        HELD.fetch_sub(bytes as isize, Relaxed);
    }
}

/// Ask the platform's system allocator to return unused freed pages to the OS
/// after a burst of large allocations (document/PDF decoding, SVG rendering).
pub fn release_unused() {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: `malloc_zone_pressure_relief` is provided by macOS libSystem
        // with this C signature (`<malloc/malloc.h>`).
        #[allow(unsafe_code, reason = "FFI call to macOS malloc_zone_pressure_relief")]
        unsafe extern "C" {
            fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
        }
        // SAFETY: `malloc_zone_pressure_relief(NULL, 0)` is thread-safe and
        // accepts a null zone pointer to trim all zones in the process.
        #[allow(unsafe_code, reason = "FFI call to macOS malloc_zone_pressure_relief")]
        unsafe {
            let _released = malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
        }
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        // SAFETY: `malloc_trim` is provided by glibc (`<malloc.h>`) with this C signature.
        #[allow(unsafe_code, reason = "FFI call to glibc malloc_trim")]
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> std::ffi::c_int;
        }
        // SAFETY: `malloc_trim(0)` is thread-safe and takes no pointers.
        #[allow(unsafe_code, reason = "FFI call to glibc malloc_trim")]
        unsafe {
            let _trimmed = malloc_trim(0);
        }
    }
}

// SAFETY: every call goes to the system's allocator with what the caller handed in, and its answer comes back as it is. Counting
// touches only atomics, so it neither allocates nor panics.
#[allow(unsafe_code, reason = "GlobalAlloc is an unsafe trait")]
unsafe impl GlobalAlloc for Memory {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        take(layout.size());
        // SAFETY: the caller's promise about `layout` is the one asked for here.
        unsafe { System.alloc(layout) }
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        take(layout.size());
        // SAFETY: as in `alloc`.
        unsafe { System.alloc_zeroed(layout) }
    }

    #[inline]
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        give_back(layout.size());
        // SAFETY: `at` came from `System` with this `layout`: all of them do.
        unsafe { System.dealloc(at, layout) }
    }

    #[inline]
    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // Both are there while the bytes are moved.
        take(size);
        // SAFETY: as in `dealloc`, and the caller's promise about `size` is the one asked for here.
        let moved = unsafe { System.realloc(at, layout, size) };
        give_back(if moved.is_null() { size } else { layout.size() });
        moved
    }
}
