//! Keep this computer awake while remote devices may open its projects (piece 52).
//!
//! Prevents idle *system* sleep only (`PreventUserIdleSystemSleep` on macOS):
//! the display may still dim and closing a laptop lid still sleeps. Off by
//! default (`threads.keep_awake = false`).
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
        #[cfg(not(target_os = "macos"))]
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
        } else if !wanted
            && let Some(id) = *slot
        {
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
        assert!(!awake.is_active());

        // Sharing alone without setting stays inactive.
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
}
