//! This computer's screen backend for `aere-door` (pieces 42 and 43).
//!
//! - On macOS (`host_screen/mac.rs`): ScreenCaptureKit + VideoToolbox H.264
//!   capture, live `CGPreflightScreenCaptureAccess()` and `AXIsProcessTrusted()`
//!   checks, `CGSessionCopyCurrentDictionary()` lock detection, `CGEvent` input
//!   injection with display bounds clamping and `"AereHand"` source marking,
//!   passive local-input priority yielding (pointer + keyboard + modifiers),
//!   and Carbon `HIToolbox` keyboard layout mapping. Remote `Copy` stays
//!   unavailable until clipboard content can be attributed to the authorized
//!   action (macOS `NSPasteboard` exposes no source-PID metadata).
//! - On Linux and Windows: clean unsupported stubs so cross-platform builds stay green.
//! - Privacy invariant: `shows_marks` stays `false` until a real local red-border
//!   and pill overlay confirms visibility for `(device, display)`.
//! - Crash recovery: held mouse buttons, modifiers, and keys are persisted
//!   atomically to `<door_dir>/screen-held.json` (mode `0600` on Unix, with parent
//!   directory fsync on Unix) and cleared ONLY AFTER release events succeed.

#[cfg(target_os = "macos")]
mod mac;

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use aere_wire::{
    DisplayInfo, HandAct, HandsHeld, ScreenButton, ScreenModifiers, ScreenPoint, ScreenSize,
};
use futures::FutureExt as _;
use futures::future::BoxFuture;

use crate::engine::{CopyGate, PreparedAct, Screen, ScreenCapture, ScreenShareInfo};

const HELD_FILE: &str = "screen-held.json";
/// Hard cap when reading `screen-held.json` from disk.
const MAX_HELD_BYTES: u64 = 64 * 1024;
const MAX_HELD_KEYS: usize = 128;
/// Hardware encoder maximum cap.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(super) const MAX_CAPTURE_WIDTH: i64 = 3_840;
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(super) const MAX_CAPTURE_HEIGHT: i64 = 2_304;
/// Local person input takes priority over remote input for 1 s.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(super) const PERSON_PRIORITY: Duration = Duration::from_secs(1);

/// macOS virtual key codes for held modifier release recovery.
pub(super) const VK_SHIFT: u16 = 0x38;
pub(super) const VK_CONTROL: u16 = 0x3B;
pub(super) const VK_OPTION: u16 = 0x3A;
pub(super) const VK_COMMAND: u16 = 0x37;
pub(super) const VK_FUNCTION: u16 = 0x3F;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) const VK_ANSI_V: u16 = 0x09;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) const VK_RETURN: u16 = 0x24;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) const VK_TAB: u16 = 0x30;

/// Display rectangle in global desktop points.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct DisplayRect {
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) width: f64,
    pub(super) height: f64,
}

/// Clamp a display-local point into `rect` bounds and offset by `rect`'s origin.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(super) fn clamp_display_point(point: ScreenPoint, rect: DisplayRect) -> (f64, f64) {
    if !rect.x.is_finite() || !rect.y.is_finite() {
        return (0.0, 0.0);
    }
    if !rect.width.is_finite()
        || !rect.height.is_finite()
        || rect.width <= 0.0
        || rect.height <= 0.0
    {
        return (rect.x, rect.y);
    }
    let max_x = (rect.width - 1.0).max(0.0);
    let max_y = (rect.height - 1.0).max(0.0);
    let local_x = if point.x.is_finite() {
        point.x.clamp(0.0, max_x)
    } else {
        0.0
    };
    let local_y = if point.y.is_finite() {
        point.y.clamp(0.0, max_y)
    } else {
        0.0
    };
    (rect.x + local_x, rect.y + local_y)
}

/// Fit physical display pixels into the viewer's `room`, capped for VideoToolbox.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(super) fn scale_capture_size(
    pixel_width: i64,
    pixel_height: i64,
    room: ScreenSize,
) -> ScreenSize {
    let capped_room = ScreenSize::new(
        room.width.clamp(2, MAX_CAPTURE_WIDTH),
        room.height.clamp(2, MAX_CAPTURE_HEIGHT),
    );
    ScreenSize::new(pixel_width.max(0), pixel_height.max(0)).fitted(capped_room)
}

/// Split text into UTF-16 chunks of at most `max_utf16` code units without splitting surrogate pairs.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(super) fn split_unicode_chunks(text: &str, max_utf16: usize) -> Vec<Vec<u16>> {
    if max_utf16 == 0 || text.is_empty() {
        return Vec::new();
    }
    let mut chunks = Vec::new();
    let mut current = Vec::new();
    for ch in text.chars() {
        let mut buf = [0_u16; 2];
        let encoded = ch.encode_utf16(&mut buf);
        if !current.is_empty() && current.len() + encoded.len() > max_utf16 {
            chunks.push(std::mem::take(&mut current));
        }
        current.extend_from_slice(encoded);
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

/// Decide whether remote input must yield to the local person.
///
/// Fails **closed** when the local-input watcher was requested (`watcher_wanted`)
/// but is unavailable (`!watcher_active`), because the backend has no usable
/// signal to guarantee local-person priority.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(super) fn should_yield_to_person(
    watcher_wanted: bool,
    watcher_active: bool,
    person_moved_at: Option<Instant>,
    now: Instant,
    window: Duration,
) -> bool {
    if watcher_wanted && !watcher_active {
        return true;
    }
    person_moved_at.is_some_and(|at| now.saturating_duration_since(at) < window)
}

/// Reason reading `screen-held.json` failed during crash-recovery inspection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeldReadError {
    Io,
    TooLarge,
    Invalid,
}

/// Check whether an encoded picture's parameter sets plus units fit within protocol limits.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(super) fn units_fit_picture_limits(
    units: &[Vec<u8>],
    max_units: usize,
    max_bytes: usize,
) -> bool {
    if units.is_empty() || units.len() > max_units {
        return false;
    }
    let mut total: usize = 0;
    for unit in units {
        if unit.is_empty() {
            return false;
        }
        let Some(next) = total.checked_add(4).and_then(|n| n.checked_add(unit.len())) else {
            return false;
        };
        if next > max_bytes {
            return false;
        }
        total = next;
    }
    true
}

/// Deduplicated release plan for crash recovery.
/// Caps Lock is a toggle key rather than a held modifier, so it is omitted.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(super) fn held_release_plan(held: &HandsHeld) -> (Vec<ScreenButton>, Vec<u16>) {
    let mut buttons = Vec::new();
    for button in ScreenButton::ALL {
        if held.buttons.contains(&button) {
            buttons.push(button);
        }
    }
    let modifiers = [
        (ScreenModifiers::SHIFT, VK_SHIFT),
        (ScreenModifiers::CONTROL, VK_CONTROL),
        (ScreenModifiers::OPTION, VK_OPTION),
        (ScreenModifiers::COMMAND, VK_COMMAND),
        (ScreenModifiers::FUNCTION, VK_FUNCTION),
    ];
    let mut keys = Vec::new();
    for (flag, code) in modifiers {
        if held.modifiers.contains(flag) && !keys.contains(&code) {
            keys.push(code);
        }
    }
    for &code in &held.keys {
        if code < 128 && !keys.contains(&code) {
            keys.push(code);
        }
    }
    (buttons, keys)
}

/// Post leftover release events FIRST and clear the journal file ONLY if posting succeeded.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(super) fn release_leftovers_with(
    held: &HandsHeld,
    poster: impl FnOnce(&HandsHeld) -> bool,
    clear: impl FnOnce() -> bool,
) -> bool {
    if !poster(held) {
        return false;
    }
    clear()
}

/// Fsync a directory on Unix so rename/unlink is durable across power loss.
#[cfg(unix)]
fn sync_parent_dir(path: &Path) -> bool {
    let Some(parent) = path.parent() else {
        return true;
    };
    let dir = match std::fs::File::open(parent) {
        Ok(dir) => dir,
        Err(err) => {
            tracing::warn!(%err, path = %parent.display(), "failed to open parent directory for fsync");
            return false;
        }
    };
    if let Err(err) = dir.sync_all() {
        tracing::warn!(%err, path = %parent.display(), "failed to fsync parent directory");
        return false;
    }
    true
}

#[cfg(not(unix))]
fn sync_parent_dir(_path: &Path) -> bool {
    true
}

/// Platform screen backend owned by the daemon's door.
pub struct HostScreen {
    held_path: PathBuf,
    asked_screen: AtomicBool,
    asked_control: AtomicBool,
}

impl HostScreen {
    pub fn new(door_dir: &Path) -> Self {
        Self {
            held_path: door_dir.join(HELD_FILE),
            asked_screen: AtomicBool::new(false),
            asked_control: AtomicBool::new(false),
        }
    }

    /// Read previously persisted held buttons, modifiers, and keys, if any.
    ///
    /// Returns `Ok(None)` only when the file does not exist or decodes cleanly
    /// to an empty held state. Unreadable, oversized, or corrupt files return
    /// `Err(...)` so crash recovery fails closed instead of treating them as
    /// recovered.
    pub fn read_held(&self) -> Result<Option<HandsHeld>, HeldReadError> {
        let file = match std::fs::File::open(&self.held_path) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => {
                tracing::warn!(%err, path = %self.held_path.display(), "failed to open screen-held.json");
                return Err(HeldReadError::Io);
            }
        };
        let mut bytes = Vec::new();
        if let Err(err) = file.take(MAX_HELD_BYTES + 1).read_to_end(&mut bytes) {
            tracing::warn!(%err, path = %self.held_path.display(), "failed to read screen-held.json");
            return Err(HeldReadError::Io);
        }
        if bytes.len() as u64 > MAX_HELD_BYTES {
            tracing::warn!(path = %self.held_path.display(), "screen-held.json exceeded size cap");
            return Err(HeldReadError::TooLarge);
        }
        let mut held: HandsHeld = match serde_json::from_slice(&bytes) {
            Ok(held) => held,
            Err(err) => {
                tracing::warn!(%err, path = %self.held_path.display(), "screen-held.json is invalid JSON");
                return Err(HeldReadError::Invalid);
            }
        };
        held.keys.retain(|&key| key < 128);
        held.keys.truncate(MAX_HELD_KEYS);
        Ok((!held.is_empty()).then_some(held))
    }

    fn write_held(&self, held: Option<&HandsHeld>) -> bool {
        let Some(held) = held.filter(|held| !held.is_empty()) else {
            return match std::fs::remove_file(&self.held_path) {
                Ok(()) => sync_parent_dir(&self.held_path),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
                Err(err) => {
                    tracing::warn!(%err, path = %self.held_path.display(), "failed to clear screen-held.json");
                    false
                }
            };
        };
        let Ok(json) = serde_json::to_vec(held) else {
            return false;
        };
        if let Some(parent) = self.held_path.parent()
            && !parent.exists()
        {
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
            if let Err(err) = builder.create(parent) {
                tracing::warn!(%err, path = %parent.display(), "failed to create door directory for screen-held.json");
                return false;
            }
        }
        let tmp = self.held_path.with_extension("json.new");
        let _ = std::fs::remove_file(&tmp);
        let mut options = std::fs::File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = match options.open(&tmp) {
            Ok(file) => file,
            Err(err) => {
                tracing::warn!(%err, path = %tmp.display(), "failed to open screen-held.json.new");
                return false;
            }
        };
        if let Err(err) = file.write_all(&json).and_then(|()| file.sync_all()) {
            tracing::warn!(%err, path = %tmp.display(), "failed to write screen-held.json.new");
            let _ = std::fs::remove_file(&tmp);
            return false;
        }
        match std::fs::rename(&tmp, &self.held_path) {
            Ok(()) => sync_parent_dir(&self.held_path),
            Err(err) => {
                tracing::warn!(%err, path = %self.held_path.display(), "failed to replace screen-held.json");
                let _ = std::fs::remove_file(&tmp);
                false
            }
        }
    }
}

impl Screen for HostScreen {
    fn is_offered(&self) -> bool {
        cfg!(target_os = "macos")
    }

    fn is_allowed(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            mac::is_screen_capture_allowed()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    fn may_control(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            mac::is_process_trusted()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    fn is_locked(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            mac::is_session_locked()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    fn displays(&self) -> Vec<DisplayInfo> {
        #[cfg(target_os = "macos")]
        {
            mac::list_displays()
        }
        #[cfg(not(target_os = "macos"))]
        {
            Vec::new()
        }
    }

    fn shows_marks(&self, _device: &str, _display: i64) -> bool {
        // Privacy invariant: keep false until a real local red-border and pill overlay
        // confirms visibility for `(device, display)`. `aere-door` blocks both frame
        // delivery and remote input while this returns false.
        false
    }

    fn update_marks(&self, shares: &[ScreenShareInfo]) {
        #[cfg(target_os = "macos")]
        {
            let controlled = shares.iter().any(|share| share.is_controlled);
            mac::watch_person(controlled);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = shares;
        }
    }

    fn start(&self, display: i64, size: ScreenSize, rate: f64) -> Option<Box<dyn ScreenCapture>> {
        #[cfg(target_os = "macos")]
        {
            if !self.is_allowed() || self.is_locked() {
                return None;
            }
            mac::start_capture(display, size, rate)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (display, size, rate);
            None
        }
    }

    fn act(&self, display: i64, act: HandAct) -> bool {
        if matches!(act, HandAct::Copy) {
            // Keep remote Copy unavailable until clipboard content can be attributed.
            return false;
        }
        #[cfg(target_os = "macos")]
        {
            if !self.may_control() || self.is_locked() {
                return false;
            }
            if mac::must_yield_to_person() {
                return false;
            }
            mac::perform_act(display, act)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (display, act);
            false
        }
    }

    fn generated_keys(&self, act: &HandAct) -> Vec<u16> {
        self.prepare_act(act.clone()).generated_keys
    }

    fn prepare_act(&self, act: HandAct) -> PreparedAct {
        if matches!(act, HandAct::Copy) {
            return PreparedAct::plain(act, Vec::new());
        }
        #[cfg(target_os = "macos")]
        {
            mac::prepare_act(act)
        }
        #[cfg(not(target_os = "macos"))]
        {
            PreparedAct::plain(act, Vec::new())
        }
    }

    fn act_prepared(&self, display: i64, prepared: &PreparedAct) -> bool {
        if matches!(prepared.act, HandAct::Copy) {
            return false;
        }
        #[cfg(target_os = "macos")]
        {
            if !self.may_control() || self.is_locked() {
                return false;
            }
            if mac::must_yield_to_person() {
                return false;
            }
            mac::perform_prepared(display, prepared)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (display, prepared);
            false
        }
    }

    fn copy(&self, display: i64) -> BoxFuture<'static, Option<String>> {
        let prepared = self.prepare_act(HandAct::Copy);
        let gate = Arc::new(CopyGate::new());
        self.copy_prepared(display, &prepared, gate)
    }

    fn copy_prepared(
        &self,
        _display: i64,
        _prepared: &PreparedAct,
        _gate: Arc<CopyGate>,
    ) -> BoxFuture<'static, Option<String>> {
        // macOS NSPasteboard carries no source-PID or action-attribution metadata,
        // so a single unrelated clipboard write with no observed local input cannot
        // be distinguished from a synthetic Copy. Keep remote Copy unavailable and
        // never inject Cmd+C until the content can be attributed to the authorized action.
        std::future::ready(None).boxed()
    }

    fn ask_screen_access(&self) {
        if !self.asked_screen.swap(true, Ordering::SeqCst) {
            #[cfg(all(target_os = "macos", not(test)))]
            mac::prompt_screen_capture_once();
        }
    }

    fn ask_control_access(&self) {
        if !self.asked_control.swap(true, Ordering::SeqCst) {
            #[cfg(all(target_os = "macos", not(test)))]
            mac::prompt_accessibility_once();
        }
    }

    fn save_held(&self, held: Option<&HandsHeld>) -> bool {
        self.write_held(held)
    }

    fn let_go_of_leftovers(&self) -> bool {
        let held = match self.read_held() {
            Ok(Some(held)) => held,
            Ok(None) => return true,
            Err(err) => {
                tracing::warn!(
                    ?err,
                    path = %self.held_path.display(),
                    "keeping screen-held.json recovery pending because the journal could not be read"
                );
                return false;
            }
        };
        if !self.may_control() {
            // Keep it on disk until Accessibility permission is granted.
            return false;
        }
        #[cfg(target_os = "macos")]
        {
            if !release_leftovers_with(&held, mac::release_leftovers, || self.write_held(None)) {
                tracing::warn!(
                    "kept screen-held.json because leftover release events or clearing did not complete"
                );
                return false;
            }
            true
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = held;
            false
        }
    }

    fn person_moved_at(&self) -> Option<Instant> {
        #[cfg(target_os = "macos")]
        {
            if mac::must_yield_to_person() {
                // Fail closed when the watcher was requested but unavailable,
                // or when recent local input occurred.
                return mac::person_moved_at().or_else(|| Some(Instant::now()));
            }
            None
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn held_buttons_and_modifiers_persist_and_clear_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let screen = HostScreen::new(dir.path());
        assert_eq!(screen.read_held(), Ok(None));

        let held = HandsHeld {
            buttons: vec![ScreenButton::Left, ScreenButton::Right],
            modifiers: ScreenModifiers::COMMAND.union(ScreenModifiers::SHIFT),
            keys: vec![0x37, 8],
        };
        assert!(screen.save_held(Some(&held)));
        assert_eq!(screen.read_held(), Ok(Some(held)));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(dir.path().join(HELD_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        // Oversized file fails closed with TooLarge instead of Ok(None).
        std::fs::write(
            dir.path().join(HELD_FILE),
            vec![b' '; (MAX_HELD_BYTES + 1) as usize],
        )
        .unwrap();
        assert_eq!(screen.read_held(), Err(HeldReadError::TooLarge));

        // Empty held state clears the file.
        assert!(screen.save_held(Some(&HandsHeld::default())));
        assert_eq!(screen.read_held(), Ok(None));
        assert!(!dir.path().join(HELD_FILE).exists());
    }

    #[cfg(unix)]
    #[test]
    fn write_held_creates_missing_parent_dir_with_0700() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("door");
        let screen = HostScreen::new(&nested);
        let held = HandsHeld {
            buttons: vec![ScreenButton::Left],
            modifiers: ScreenModifiers::NONE,
            keys: Vec::new(),
        };
        assert!(screen.save_held(Some(&held)));
        let mode = std::fs::metadata(&nested).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        assert_eq!(screen.read_held(), Ok(Some(held)));
    }

    #[test]
    fn clamp_display_point_bounds_and_offsets_secondary_displays() {
        let secondary = DisplayRect {
            x: -1_920.0,
            y: 120.0,
            width: 1_920.0,
            height: 1_080.0,
        };
        assert_eq!(
            clamp_display_point(ScreenPoint::new(10.0, 20.0), secondary),
            (-1_910.0, 140.0)
        );
        assert_eq!(
            clamp_display_point(ScreenPoint::new(-50.0, 9_999.0), secondary),
            (-1_920.0, 1_199.0)
        );
        assert_eq!(
            clamp_display_point(ScreenPoint::new(f64::NAN, f64::INFINITY), secondary),
            (-1_920.0, 120.0)
        );
        let degenerate = DisplayRect {
            x: 100.0,
            y: 200.0,
            width: 0.0,
            height: -5.0,
        };
        assert_eq!(
            clamp_display_point(ScreenPoint::new(50.0, 50.0), degenerate),
            (100.0, 200.0)
        );
    }

    #[test]
    fn scale_capture_size_caps_at_hardware_limit_and_stays_even() {
        assert_eq!(
            scale_capture_size(5_120, 2_880, ScreenSize::new(5_120, 2_880)),
            ScreenSize::new(3_840, 2_160)
        );
        assert_eq!(
            scale_capture_size(1_001, 501, ScreenSize::new(1_280, 720)),
            ScreenSize::new(1_002, 502)
        );
        assert_eq!(
            scale_capture_size(0, 0, ScreenSize::new(1_280, 720)),
            ScreenSize::new(2, 2)
        );
    }

    #[test]
    fn split_unicode_chunks_never_splits_surrogate_pairs() {
        let emoji = "😀"; // 2 UTF-16 code units
        let text = format!("{}{}{}a", emoji, emoji, emoji);
        let chunks = split_unicode_chunks(&text, 3);
        assert_eq!(chunks.len(), 3);
        for chunk in chunks {
            assert!(chunk.len() <= 3);
            assert!(String::from_utf16(&chunk).is_ok());
        }
        assert!(split_unicode_chunks("", 20).is_empty());
        assert!(split_unicode_chunks("abc", 0).is_empty());
    }

    #[test]
    fn local_input_priority_fails_closed_when_watcher_missing() {
        let start = Instant::now();
        // Watcher not wanted (idle): does not block.
        assert!(!should_yield_to_person(
            false,
            false,
            None,
            start,
            PERSON_PRIORITY
        ));
        // Watcher wanted but failed to start: FAILS CLOSED.
        assert!(should_yield_to_person(
            true,
            false,
            None,
            start,
            PERSON_PRIORITY
        ));
        // Watcher active and idle: allows.
        assert!(!should_yield_to_person(
            true,
            true,
            None,
            start,
            PERSON_PRIORITY
        ));
        // Watcher active and recent input: yields.
        assert!(should_yield_to_person(
            true,
            true,
            Some(start),
            start + Duration::from_millis(500),
            PERSON_PRIORITY
        ));
        // Watcher active and input aged out: allows.
        assert!(!should_yield_to_person(
            true,
            true,
            Some(start),
            start + PERSON_PRIORITY,
            PERSON_PRIORITY
        ));
    }

    #[test]
    fn held_read_errors_fail_closed_in_let_go_of_leftovers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(HELD_FILE);
        let screen = HostScreen::new(dir.path());

        // Missing file means there are genuinely no leftovers to recover.
        assert_eq!(screen.read_held(), Ok(None));
        assert!(screen.let_go_of_leftovers());

        // Successfully decoded empty held state also means nothing to recover.
        let empty_json = serde_json::to_vec(&HandsHeld::default()).unwrap();
        std::fs::write(&path, empty_json).unwrap();
        assert_eq!(screen.read_held(), Ok(None));
        assert!(screen.let_go_of_leftovers());

        // Invalid JSON must fail closed and stay on disk.
        std::fs::write(&path, b"{not json").unwrap();
        assert_eq!(screen.read_held(), Err(HeldReadError::Invalid));
        assert!(!screen.let_go_of_leftovers());
        assert!(path.exists());

        // Oversized file must fail closed and stay on disk.
        std::fs::write(&path, vec![b' '; (MAX_HELD_BYTES + 1) as usize]).unwrap();
        assert_eq!(screen.read_held(), Err(HeldReadError::TooLarge));
        assert!(!screen.let_go_of_leftovers());
        assert!(path.exists());

        // Directory at the journal path triggers an I/O read error and fails closed.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert_eq!(screen.read_held(), Err(HeldReadError::Io));
        assert!(!screen.let_go_of_leftovers());
        assert!(path.is_dir());
    }

    #[tokio::test]
    async fn copy_prepared_stays_unavailable_without_posting_or_returning_clipboard() {
        let dir = tempfile::tempdir().unwrap();
        let screen = HostScreen::new(dir.path());
        let prepared = screen.prepare_act(HandAct::Copy);
        assert!(prepared.generated_keys.is_empty());
        assert!(prepared.resolved_key.is_none());
        let gate = Arc::new(CopyGate::new());
        let result = screen.copy_prepared(1, &prepared, gate.clone()).await;
        assert_eq!(result, None);
        assert!(!gate.was_posted());
        assert!(!screen.act(1, HandAct::Copy));
        assert!(!screen.act_prepared(1, &prepared));
    }

    #[test]
    fn picture_limits_account_for_parameter_sets_and_prefixes() {
        // Two 4-byte param sets (8 + 8 = 16 bytes) + one 4-byte slice (8 bytes) = 24 bytes.
        let units = vec![
            vec![0x67, 1, 2, 3],
            vec![0x68, 1, 2, 3],
            vec![0x65, 1, 2, 3],
        ];
        assert!(units_fit_picture_limits(&units, 3, 24));
        assert!(!units_fit_picture_limits(&units, 3, 23));
        assert!(!units_fit_picture_limits(&units, 2, 100));
        assert!(!units_fit_picture_limits(&[], 10, 100));
        assert!(!units_fit_picture_limits(&[vec![]], 10, 100));
    }

    #[test]
    fn held_release_plan_deduplicates_and_omits_caps_lock() {
        let held = HandsHeld {
            buttons: vec![ScreenButton::Right, ScreenButton::Left, ScreenButton::Right],
            modifiers: ScreenModifiers::COMMAND
                .union(ScreenModifiers::SHIFT)
                .union(ScreenModifiers::CAPS_LOCK),
            keys: vec![VK_COMMAND, 8, 200, 8],
        };
        let (buttons, keys) = held_release_plan(&held);
        assert_eq!(buttons, vec![ScreenButton::Left, ScreenButton::Right]);
        assert_eq!(keys, vec![VK_SHIFT, VK_COMMAND, 8]);
    }

    #[test]
    fn release_leftovers_clears_only_after_posting_succeeds() {
        let held = HandsHeld {
            buttons: vec![ScreenButton::Left],
            modifiers: ScreenModifiers::COMMAND,
            keys: vec![8],
        };

        let steps = RefCell::new(Vec::new());
        let ok = release_leftovers_with(
            &held,
            |_| {
                steps.borrow_mut().push("post_fail");
                false
            },
            || {
                steps.borrow_mut().push("clear");
                true
            },
        );
        assert!(!ok);
        assert_eq!(*steps.borrow(), vec!["post_fail"]);

        let steps = RefCell::new(Vec::new());
        let ok = release_leftovers_with(
            &held,
            |_| {
                steps.borrow_mut().push("post_ok");
                true
            },
            || {
                steps.borrow_mut().push("clear");
                true
            },
        );
        assert!(ok);
        assert_eq!(*steps.borrow(), vec!["post_ok", "clear"]);
    }

    #[test]
    fn marks_invariant_always_fails_closed_without_overlay() {
        let dir = tempfile::tempdir().unwrap();
        let screen = HostScreen::new(dir.path());
        assert!(!screen.shows_marks("device-1", 1));
        assert_eq!(screen.is_offered(), cfg!(target_os = "macos"));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn non_macos_screen_backend_is_unsupported() {
        let dir = tempfile::tempdir().unwrap();
        let screen = HostScreen::new(dir.path());
        assert!(!screen.is_offered());
        assert!(!screen.is_allowed());
        assert!(!screen.may_control());
        assert!(screen.displays().is_empty());
        assert!(
            screen
                .start(1, ScreenSize::new(640, 480), 1_000_000.0)
                .is_none()
        );
        assert!(!screen.act(1, HandAct::Copy));
        assert!(screen.generated_keys(&HandAct::Copy).is_empty());
        assert!(screen.person_moved_at().is_none());
    }
}
