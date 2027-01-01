//! Keep this computer awake while remote devices may open its projects (piece 52).
//!
//! Prevents idle *system* sleep only: the display may still dim and closing a
//! laptop lid still sleeps. Off by default (`threads.keep_awake = false`).
//!
//! macOS holds `IOPMAssertionCreateWithName` (`PreventUserIdleSystemSleep`),
//! Windows calls `SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED)`
//! on a thread of its own (the state is per thread), and Linux keeps
//! `systemd-inhibit --what=idle ... cat` alive with an open stdin pipe
//! (quietly skipped when `systemd-inhibit` is absent). Elsewhere it is a
//! no-op.
//!
//! Event-driven with zero polling: follows `config_rx`, `door_status`, and
//! `shutdown_rx`. Releases immediately when sharing stops, the setting turns
//! off, the daemon shuts down, or on drop, retaining the assertion handle if
//! release fails so later calls can retry.

use std::sync::{Arc, Mutex};

use loft_protocol::DoorStatus;
use tokio::sync::watch;

const AWAKE_REASON: &str = "Aere's projects can be opened from your other devices";

/// Platform power-management assertion backend (injectable for unit tests).
pub trait SleepGuard: Send + Sync + 'static {
    /// Acquire an idle-system-sleep prevention assertion for `reason`.
    /// Returns an opaque assertion handle, or `None` if unsupported/failed.
    fn acquire(&self, reason: &str) -> Option<u32>;

    /// Release a previously acquired assertion handle.
    /// Returns `true` if released, or `false` if release failed and the handle
    /// should be retained for retry.
    fn release(&self, id: u32) -> bool;
}

/// No-op sleep guard used on non-macOS platforms and in test daemons.
struct NoopSleepGuard;

impl SleepGuard for NoopSleepGuard {
    fn acquire(&self, _reason: &str) -> Option<u32> {
        None
    }

    fn release(&self, _id: u32) -> bool {
        true
    }
}

/// Owns at most one idle-system-sleep prevention assertion and releases it on drop.
pub struct KeepAwake {
    backend: Arc<dyn SleepGuard>,
    held: Mutex<Option<u32>>,
}

impl KeepAwake {
    pub fn new(backend: Arc<dyn SleepGuard>) -> Self {
        Self {
            backend,
            held: Mutex::new(None),
        }
    }

    pub fn system() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::new(Arc::new(mac::MacSleepGuard))
        }
        #[cfg(target_os = "windows")]
        {
            Self::new(Arc::new(windows::WindowsSleepGuard::default()))
        }
        #[cfg(target_os = "linux")]
        {
            Self::new(Arc::new(linux::LinuxSleepGuard::default()))
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            Self::noop()
        }
    }

    pub fn noop() -> Self {
        Self::new(Arc::new(NoopSleepGuard))
    }

    /// Synchronize the OS assertion with whether keeping awake is currently wanted.
    pub fn update(&self, wanted: bool) {
        let Ok(mut slot) = self.held.lock() else {
            return;
        };
        if wanted && slot.is_none() {
            if let Some(id) = self.backend.acquire(AWAKE_REASON) {
                *slot = Some(id);
            } else {
                tracing::debug!("idle-sleep prevention assertion was not acquired");
            }
        } else if !wanted && let Some(id) = *slot {
            if self.backend.release(id) {
                *slot = None;
            } else {
                tracing::warn!(
                    id,
                    "failed to release idle-sleep prevention assertion; keeping handle for retry"
                );
            }
        }
    }

    /// Attempt to release any held assertion immediately.
    pub fn release(&self) {
        self.update(false);
    }

    #[cfg(test)]
    pub fn is_active(&self) -> bool {
        self.held.lock().is_ok_and(|slot| slot.is_some())
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        self.release();
    }
}

/// Spawn an event-driven watcher that keeps the assertion synchronized with
/// `threads.keep_awake` and `door_status.is_sharing` until `shutdown_rx` fires.
pub fn spawn_watcher(
    awake: Arc<KeepAwake>,
    keep_awake_enabled: impl Fn() -> bool + Send + 'static,
    mut config_rx: watch::Receiver<u64>,
    door_status: Option<watch::Receiver<DoorStatus>>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let Some(mut door_rx) = door_status else {
            awake.release();
            let _ = shutdown_rx.wait_for(|done| *done).await;
            return;
        };
        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            let sharing = door_rx.borrow_and_update().is_sharing;
            config_rx.mark_unchanged();
            let wanted = keep_awake_enabled() && sharing;
            awake.update(wanted);
            let keep_going = tokio::select! {
                changed = shutdown_rx.changed() => changed.is_ok() && !*shutdown_rx.borrow(),
                changed = config_rx.changed() => changed.is_ok(),
                changed = door_rx.changed() => changed.is_ok(),
            };
            if !keep_going {
                break;
            }
        }
        awake.release();
    })
}

#[cfg(target_os = "linux")]
mod linux {
    use std::process::{Child, Command, Stdio};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::SleepGuard;

    #[derive(Default)]
    pub(super) struct LinuxSleepGuard {
        next: AtomicU32,
        held: Mutex<Option<(u32, Child)>>,
    }

    impl LinuxSleepGuard {
        fn reap(mut child: Child) {
            child.wait().ok();
        }

        fn stop(mut child: Child) {
            // Closing the pipe lets `cat` finish; `systemd-inhibit` then exits
            // and drops the idle inhibitor. Reap without blocking a Tokio worker.
            drop(child.stdin.take());
            if child.try_wait().is_ok_and(|status| status.is_some()) {
                return;
            }
            std::thread::spawn(move || Self::reap(child));
        }
    }

    impl SleepGuard for LinuxSleepGuard {
        fn acquire(&self, reason: &str) -> Option<u32> {
            let Ok(mut held) = self.held.lock() else {
                return None;
            };
            if held.is_some() {
                return None;
            }
            let why = format!("--why={reason}");
            let mut child = Command::new("systemd-inhibit")
                .args([
                    "--what=idle",
                    "--who=Aere Agents",
                    why.as_str(),
                    "--mode=block",
                    "cat",
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok()?;
            // (A program that is there but has no systemd/logind exits at once:
            // reap it, hold nothing, and let a later update try again.)
            if child.try_wait().is_ok_and(|status| status.is_some()) {
                return None;
            }
            let id = self.next.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
            *held = Some((id, child));
            Some(id)
        }

        fn release(&self, id: u32) -> bool {
            let child = {
                let Ok(mut held) = self.held.lock() else {
                    return false;
                };
                let is_ours = matches!(held.as_ref(), Some((of, _)) if *of == id);
                if is_ours {
                    held.take().map(|(_, child)| child)
                } else {
                    None
                }
            };
            if let Some(child) = child {
                Self::stop(child);
            }
            true
        }
    }

    impl Drop for LinuxSleepGuard {
        fn drop(&mut self) {
            let child = self
                .held
                .lock()
                .ok()
                .and_then(|mut held| held.take().map(|(_, child)| child));
            if let Some(child) = child {
                Self::stop(child);
            }
        }
    }
}

#[cfg(target_os = "windows")]
#[deny(clippy::undocumented_unsafe_blocks)]
#[expect(
    unsafe_code,
    reason = "SetThreadExecutionState has no safe wrapper among aere-door's dependencies"
)]
mod windows {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::mpsc::{self, Sender};
    use std::thread::JoinHandle;

    use super::SleepGuard;

    const ES_CONTINUOUS: u32 = 0x8000_0000;
    const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetThreadExecutionState(flags: u32) -> u32;
    }

    struct Hold {
        stop: Sender<()>,
        thread: JoinHandle<()>,
    }

    #[derive(Default)]
    pub(super) struct WindowsSleepGuard {
        next: AtomicU32,
        held: Mutex<Option<(u32, Hold)>>,
    }

    impl WindowsSleepGuard {
        fn stopped(hold: Hold) {
            hold.stop.send(()).ok();
            hold.thread.join().ok();
        }
    }

    impl SleepGuard for WindowsSleepGuard {
        fn acquire(&self, _reason: &str) -> Option<u32> {
            let Ok(mut held) = self.held.lock() else {
                return None;
            };
            if held.is_some() {
                return None;
            }
            let (started_tx, started_rx) = mpsc::channel();
            let (stop_tx, stop_rx) = mpsc::channel::<()>();
            let thread = std::thread::Builder::new()
                .name("aere-keep-awake".into())
                .spawn(move || {
                    // SAFETY: setting this thread's execution state has no
                    // pointer arguments and is valid for its lifetime.
                    let acquired =
                        unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) != 0 };
                    started_tx.send(acquired).ok();
                    if !acquired {
                        return;
                    }
                    // (While this thread lives with ES_CONTINUOUS, the
                    // system stays awake; the flag clears on the call below.)
                    stop_rx.recv().ok();
                    // SAFETY: ES_CONTINUOUS is valid on its own and clears
                    // the ES_SYSTEM_REQUIRED this thread set.
                    unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
                })
                .ok()?;
            if matches!(started_rx.recv(), Ok(true)) {
                let id = self.next.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
                *held = Some((
                    id,
                    Hold {
                        stop: stop_tx,
                        thread,
                    },
                ));
                Some(id)
            } else {
                drop(stop_tx);
                thread.join().ok();
                None
            }
        }

        fn release(&self, id: u32) -> bool {
            let hold = {
                let Ok(mut held) = self.held.lock() else {
                    return false;
                };
                let is_ours = matches!(held.as_ref(), Some((of, _)) if *of == id);
                if is_ours {
                    held.take().map(|(_, hold)| hold)
                } else {
                    None
                }
            };
            if let Some(hold) = hold {
                Self::stopped(hold);
            }
            true
        }
    }

    impl Drop for WindowsSleepGuard {
        fn drop(&mut self) {
            let hold = self
                .held
                .lock()
                .ok()
                .and_then(|mut held| held.take().map(|(_, hold)| hold));
            if let Some(hold) = hold {
                Self::stopped(hold);
            }
        }
    }
}

#[cfg(target_os = "macos")]
#[deny(clippy::undocumented_unsafe_blocks)]
#[expect(
    unsafe_code,
    reason = "IOKit power management has no safe wrapper among aere-door's dependencies"
)]
mod mac {
    use std::ffi::{CStr, CString, c_char, c_void};
    use std::ptr::null;

    use super::SleepGuard;

    const K_IOPM_ASSERTION_LEVEL_ON: u32 = 255;
    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const ASSERTION_TYPE_PREVENT_IDLE_SYSTEM_SLEEP: &CStr = c"PreventUserIdleSystemSleep";

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOPMAssertionCreateWithName(
            assertion_type: *const c_void,
            assertion_level: u32,
            assertion_name: *const c_void,
            assertion_id: *mut u32,
        ) -> i32;
        fn IOPMAssertionRelease(assertion_id: u32) -> i32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithCString(
            allocator: *const c_void,
            c_str: *const c_char,
            encoding: u32,
        ) -> *const c_void;
        fn CFRelease(cf: *const c_void);
    }

    pub(super) struct MacSleepGuard;

    impl SleepGuard for MacSleepGuard {
        fn acquire(&self, reason: &str) -> Option<u32> {
            let clean_reason = reason.replace('\0', "");
            let reason_c = CString::new(clean_reason).ok()?;
            // SAFETY: Both C strings are valid NUL-terminated UTF-8 strings; returned
            // CFStrings are released immediately after `IOPMAssertionCreateWithName`.
            unsafe {
                let kind_cf = CFStringCreateWithCString(
                    null(),
                    ASSERTION_TYPE_PREVENT_IDLE_SYSTEM_SLEEP.as_ptr(),
                    K_CF_STRING_ENCODING_UTF8,
                );
                if kind_cf.is_null() {
                    return None;
                }
                let reason_cf =
                    CFStringCreateWithCString(null(), reason_c.as_ptr(), K_CF_STRING_ENCODING_UTF8);
                if reason_cf.is_null() {
                    CFRelease(kind_cf);
                    return None;
                }
                let mut id: u32 = 0;
                let status = IOPMAssertionCreateWithName(
                    kind_cf,
                    K_IOPM_ASSERTION_LEVEL_ON,
                    reason_cf,
                    &raw mut id,
                );
                CFRelease(reason_cf);
                CFRelease(kind_cf);
                (status == 0).then_some(id)
            }
        }

        fn release(&self, id: u32) -> bool {
            // SAFETY: `id` was returned by a successful `IOPMAssertionCreateWithName` call.
            let status = unsafe { IOPMAssertionRelease(id) };
            if status != 0 {
                tracing::warn!(status, id, "IOPMAssertionRelease failed");
                return false;
            }
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    #[derive(Default)]
    struct FakeState {
        next_id: u32,
        fail_next_acquire: bool,
        fail_next_release: bool,
        acquired: Vec<(u32, String)>,
        release_attempts: Vec<(u32, bool)>,
    }

    #[derive(Clone, Default)]
    struct FakeGuard(Arc<Mutex<FakeState>>);

    impl SleepGuard for FakeGuard {
        fn acquire(&self, reason: &str) -> Option<u32> {
            let mut state = self.0.lock().unwrap();
            if state.fail_next_acquire {
                state.fail_next_acquire = false;
                return None;
            }
            state.next_id += 1;
            let id = state.next_id;
            state.acquired.push((id, reason.to_owned()));
            Some(id)
        }

        fn release(&self, id: u32) -> bool {
            let mut state = self.0.lock().unwrap();
            if state.fail_next_release {
                state.fail_next_release = false;
                state.release_attempts.push((id, false));
                return false;
            }
            state.release_attempts.push((id, true));
            true
        }
    }

    #[test]
    fn acquire_and_release_are_idempotent_and_safe_on_retry() {
        let guard = FakeGuard::default();
        let awake = KeepAwake::new(Arc::new(guard.clone()));

        assert!(!awake.is_active());
        awake.update(false);
        assert!(guard.0.lock().unwrap().release_attempts.is_empty());

        // Transient failure leaves state inactive and retries on the next wanted update.
        guard.0.lock().unwrap().fail_next_acquire = true;
        awake.update(true);
        assert!(!awake.is_active());

        awake.update(true);
        assert!(awake.is_active());
        awake.update(true);
        {
            let state = guard.0.lock().unwrap();
            assert_eq!(state.acquired.len(), 1);
            assert_eq!(state.acquired[0].0, 1);
            assert!(state.acquired[0].1.contains("other devices"));
            assert!(state.release_attempts.is_empty());
        }

        awake.update(false);
        awake.update(false);
        assert!(!awake.is_active());
        assert_eq!(guard.0.lock().unwrap().release_attempts, vec![(1, true)]);
    }

    #[test]
    fn release_failure_retains_handle_and_retries() {
        let guard = FakeGuard::default();
        let awake = KeepAwake::new(Arc::new(guard.clone()));

        awake.update(true);
        assert!(awake.is_active());

        // First release fails: handle MUST stay owned and active.
        guard.0.lock().unwrap().fail_next_release = true;
        awake.update(false);
        assert!(awake.is_active());
        assert_eq!(guard.0.lock().unwrap().release_attempts, vec![(1, false)]);

        // Calling update(true) while retained does NOT acquire a duplicate assertion.
        awake.update(true);
        assert_eq!(guard.0.lock().unwrap().acquired.len(), 1);

        // Next release retries the same handle and clears it on success.
        awake.update(false);
        assert!(!awake.is_active());
        assert_eq!(
            guard.0.lock().unwrap().release_attempts,
            vec![(1, false), (1, true)]
        );
    }

    #[test]
    fn drop_releases_active_assertion() {
        let guard = FakeGuard::default();
        {
            let awake = KeepAwake::new(Arc::new(guard.clone()));
            awake.update(true);
            assert!(awake.is_active());
        }
        assert_eq!(guard.0.lock().unwrap().release_attempts, vec![(1, true)]);
    }

    #[tokio::test]
    async fn watcher_tracks_setting_sharing_disable_and_shutdown() {
        let guard = FakeGuard::default();
        let awake = Arc::new(KeepAwake::new(Arc::new(guard.clone())));
        let enabled = Arc::new(AtomicBool::new(false));
        let (cfg_tx, cfg_rx) = watch::channel(0_u64);
        let (door_tx, door_rx) = watch::channel(DoorStatus {
            is_sharing: false,
            ..DoorStatus::default()
        });
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let seq = Arc::new(AtomicU32::new(0));

        let enabled_flag = enabled.clone();
        let task = spawn_watcher(
            awake.clone(),
            move || enabled_flag.load(Ordering::SeqCst),
            cfg_rx,
            Some(door_rx),
            shutdown_rx,
        );

        let bump = || {
            let n = seq.fetch_add(1, Ordering::SeqCst) + 1;
            cfg_tx.send(u64::from(n)).unwrap();
        };

        let wait_for = |want: bool| {
            let awake = awake.clone();
            async move {
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
                while awake.is_active() != want {
                    assert!(
                        tokio::time::Instant::now() < deadline,
                        "timed out waiting for active={want}"
                    );
                    tokio::task::yield_now().await;
                }
            }
        };

        tokio::task::yield_now().await;
        assert!(!awake.is_active(), "off by default");

        // The setting alone, while sharing is off, stays inactive.
        enabled.store(true, Ordering::SeqCst);
        bump();
        tokio::task::yield_now().await;
        assert!(!awake.is_active());
        enabled.store(false, Ordering::SeqCst);
        bump();
        tokio::task::yield_now().await;

        // Sharing alone without the setting stays inactive.
        door_tx
            .send(DoorStatus {
                is_sharing: true,
                ..DoorStatus::default()
            })
            .unwrap();
        tokio::task::yield_now().await;
        assert!(!awake.is_active());

        // Turning setting on while sharing acquires assertion.
        enabled.store(true, Ordering::SeqCst);
        bump();
        wait_for(true).await;

        // Turning setting off while sharing stays on releases immediately.
        enabled.store(false, Ordering::SeqCst);
        bump();
        wait_for(false).await;

        // Re-enabling while sharing acquires again.
        enabled.store(true, Ordering::SeqCst);
        bump();
        wait_for(true).await;

        // Stopping sharing releases immediately.
        door_tx
            .send(DoorStatus {
                is_sharing: false,
                ..DoorStatus::default()
            })
            .unwrap();
        wait_for(false).await;

        // Re-enabling sharing re-acquires; shutdown releases immediately.
        door_tx
            .send(DoorStatus {
                is_sharing: true,
                ..DoorStatus::default()
            })
            .unwrap();
        wait_for(true).await;

        shutdown_tx.send(true).unwrap();
        task.await.unwrap();
        assert!(!awake.is_active());
        assert_eq!(
            guard.0.lock().unwrap().release_attempts,
            vec![(1, true), (2, true), (3, true)]
        );
    }

    #[tokio::test]
    async fn without_a_door_any_assertion_is_released() {
        let guard = FakeGuard::default();
        let awake = Arc::new(KeepAwake::new(Arc::new(guard.clone())));
        awake.update(true);
        assert!(awake.is_active());
        let (_cfg_tx, cfg_rx) = watch::channel(0_u64);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let task = spawn_watcher(awake.clone(), || true, cfg_rx, None, shutdown_rx);
        tokio::task::yield_now().await;
        assert!(!awake.is_active());
        shutdown_tx.send(true).unwrap();
        task.await.unwrap();
        assert_eq!(guard.0.lock().unwrap().release_attempts, vec![(1, true)]);
    }
}
