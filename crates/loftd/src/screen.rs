// Added for Aere Agents.
//! This computer's screen backend for `aere-door` (pieces 42 and 43).
//!
//! - On macOS, control permission is always queried live via `AXIsProcessTrusted`
//!   (never `CGPreflightPostEventAccess`, which caches start-time state).
//! - Held mouse buttons and modifier keys are persisted atomically to
//!   `<door_dir>/screen-held.json` (mode `0600` on Unix) so the next start
//!   releases anything left held down after a crash.
//! - Live H.264 display capture (ScreenCaptureKit + VideoToolbox on macOS,
//!   PipeWire on Linux, Graphics Capture on Windows) is not yet enabled here;
//!   `is_offered` returns `false` until a platform capture backend is linked.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use aere_door::{Screen, ScreenCapture, ScreenShareInfo};
use aere_wire::{DisplayInfo, HandAct, HandsHeld, ScreenSize};
use futures::FutureExt as _;
use futures::future::BoxFuture;

const HELD_FILE: &str = "screen-held.json";
/// Hard cap when reading `screen-held.json` from disk.
const MAX_HELD_BYTES: u64 = 64 * 1024;
const MAX_HELD_KEYS: usize = 128;

/// Platform screen backend owned by the daemon's door.
pub(crate) struct HostScreen {
    held_path: PathBuf,
    asked_control: AtomicBool,
}

impl HostScreen {
    pub(crate) fn new(door_dir: &Path) -> Self {
        Self {
            held_path: door_dir.join(HELD_FILE),
            asked_control: AtomicBool::new(false),
        }
    }

    /// Read previously persisted held buttons, modifiers, and keys, if any.
    pub(crate) fn read_held(&self) -> Option<HandsHeld> {
        let file = std::fs::File::open(&self.held_path).ok()?;
        let mut bytes = Vec::new();
        file.take(MAX_HELD_BYTES + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 > MAX_HELD_BYTES {
            return None;
        }
        let mut held: HandsHeld = serde_json::from_slice(&bytes).ok()?;
        held.keys.retain(|&key| key < 128);
        held.keys.truncate(MAX_HELD_KEYS);
        (!held.is_empty()).then_some(held)
    }

    fn write_held(&self, held: Option<&HandsHeld>) {
        let Some(held) = held.filter(|held| !held.is_empty()) else {
            let _ = std::fs::remove_file(&self.held_path);
            return;
        };
        let Ok(json) = serde_json::to_vec(held) else {
            return;
        };
        if let Some(parent) = self.held_path.parent()
            && !parent.exists()
        {
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
            let _ = builder.create(parent);
        }
        let tmp = self.held_path.with_extension("json.new");
        let _ = std::fs::remove_file(&tmp);
        let mut options = std::fs::File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let Ok(mut file) = options.open(&tmp) else {
            return;
        };
        if file.write_all(&json).is_ok() && file.sync_all().is_ok() {
            let _ = std::fs::rename(&tmp, &self.held_path);
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

impl Screen for HostScreen {
    fn is_offered(&self) -> bool {
        // Real ScreenCaptureKit / PipeWire / Graphics Capture encoders are added per platform.
        false
    }

    fn is_allowed(&self) -> bool {
        false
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
        false
    }

    fn displays(&self) -> Vec<DisplayInfo> {
        Vec::new()
    }

    fn shows_marks(&self, _device: &str, _display: i64) -> bool {
        false
    }

    fn update_marks(&self, _shares: &[ScreenShareInfo]) {}

    fn start(
        &self,
        _display: i64,
        _size: ScreenSize,
        _rate: f64,
    ) -> Option<Box<dyn ScreenCapture>> {
        None
    }

    fn act(&self, _display: i64, _act: HandAct) {}

    fn copy(&self, _display: i64) -> BoxFuture<'static, Option<String>> {
        std::future::ready(None).boxed()
    }

    fn ask_screen_access(&self) {}

    fn ask_control_access(&self) {
        if !self.asked_control.swap(true, Ordering::SeqCst) {
            #[cfg(target_os = "macos")]
            mac::prompt_accessibility_once();
        }
    }

    fn save_held(&self, held: Option<&HandsHeld>) {
        self.write_held(held);
    }

    fn let_go_of_leftovers(&self) {
        let Some(held) = self.read_held() else {
            return;
        };
        if !self.may_control() {
            // Keep it on disk until Accessibility permission is granted.
            return;
        }
        // Clear the file before posting release events so a failing post cannot cause a crash loop.
        self.write_held(None);
        #[cfg(target_os = "macos")]
        {
            mac::release_leftovers(&held);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = held;
        }
    }

    fn person_moved_at(&self) -> Option<Instant> {
        None
    }
}

#[cfg(target_os = "macos")]
#[deny(clippy::undocumented_unsafe_blocks)]
#[expect(
    unsafe_code,
    reason = "ApplicationServices and CoreGraphics have no safe wrappers among our dependencies"
)]
mod mac {
    use std::ffi::c_void;

    use aere_wire::{HandsHeld, ScreenButton, ScreenModifiers};

    /// "AereHand" marker stored in `kCGEventSourceUserData` so local checks ignore synthetic events.
    const MARK: i64 = 0x4165_7265_4861_6E64;

    const K_CG_HID_EVENT_TAP: u32 = 0;
    const K_CG_EVENT_SOURCE_STATE_PRIVATE: i32 = -1;
    const K_CG_EVENT_LEFT_MOUSE_UP: u32 = 2;
    const K_CG_EVENT_RIGHT_MOUSE_UP: u32 = 4;
    const K_CG_EVENT_OTHER_MOUSE_UP: u32 = 26;
    const K_CG_MOUSE_BUTTON_LEFT: u32 = 0;
    const K_CG_MOUSE_BUTTON_RIGHT: u32 = 1;
    const K_CG_MOUSE_BUTTON_CENTER: u32 = 2;
    const K_CG_EVENT_SOURCE_USER_DATA: u32 = 42;

    const K_VK_SHIFT: u16 = 0x38;
    const K_VK_CONTROL: u16 = 0x3B;
    const K_VK_OPTION: u16 = 0x3A;
    const K_VK_COMMAND: u16 = 0x37;
    const K_VK_FUNCTION: u16 = 0x3F;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXIsProcessTrusted() -> u8;
        fn AXIsProcessTrustedWithOptions(options: *const c_void) -> u8;
        static kAXTrustedCheckOptionPrompt: *const c_void;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFDictionaryCreate(
            allocator: *const c_void,
            keys: *const *const c_void,
            values: *const *const c_void,
            num_values: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> *mut c_void;
        fn CFRelease(cf: *const c_void);
        static kCFBooleanTrue: *const c_void;
        static kCFTypeDictionaryKeyCallBacks: u8;
        static kCFTypeDictionaryValueCallBacks: u8;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceCreate(state_id: i32) -> *mut c_void;
        fn CGEventCreate(source: *const c_void) -> *mut c_void;
        fn CGEventGetLocation(event: *const c_void) -> CGPoint;
        fn CGEventCreateMouseEvent(
            source: *const c_void,
            mouse_type: u32,
            mouse_cursor_position: CGPoint,
            mouse_button: u32,
        ) -> *mut c_void;
        fn CGEventCreateKeyboardEvent(
            source: *const c_void,
            virtual_key: u16,
            key_down: u8,
        ) -> *mut c_void;
        fn CGEventSetIntegerValueField(event: *mut c_void, field: u32, value: i64);
        fn CGEventSetFlags(event: *mut c_void, flags: u64);
        fn CGEventPost(tap: u32, event: *mut c_void);
    }

    /// Ask macOS live whether this process may post Accessibility input events.
    /// Deliberately uses `AXIsProcessTrusted`, not `CGPreflightPostEventAccess` (which caches start-time state).
    pub(super) fn is_process_trusted() -> bool {
        // SAFETY: `AXIsProcessTrusted` takes no arguments and returns a C Boolean (0 or 1).
        unsafe { AXIsProcessTrusted() != 0 }
    }

    /// Ask macOS once to show the Accessibility prompt so Aere appears in System Settings.
    pub(super) fn prompt_accessibility_once() {
        // SAFETY: `keys` and `values` are valid single-element arrays of CoreFoundation pointers
        // pointing to immortal framework globals; callbacks point to immortal CoreFoundation callback tables.
        // The created dictionary is released immediately after `AXIsProcessTrustedWithOptions`.
        unsafe {
            let keys = [kAXTrustedCheckOptionPrompt];
            let values = [kCFBooleanTrue];
            let dict = CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                1,
                (&raw const kCFTypeDictionaryKeyCallBacks).cast::<c_void>(),
                (&raw const kCFTypeDictionaryValueCallBacks).cast::<c_void>(),
            );
            if !dict.is_null() {
                let _ = AXIsProcessTrustedWithOptions(dict);
                CFRelease(dict);
            }
        }
    }

    /// Release any mouse buttons or modifier keys that were left down by a crashed run.
    pub(super) fn release_leftovers(held: &HandsHeld) {
        // SAFETY: `CGEventSourceCreate` returns either null or an owned CoreFoundation object released below.
        let source = unsafe { CGEventSourceCreate(K_CG_EVENT_SOURCE_STATE_PRIVATE) };
        let location = {
            // SAFETY: `CGEventCreate(null)` returns either null or an owned event; `CGEventGetLocation` reads its cursor point.
            unsafe {
                let current = CGEventCreate(std::ptr::null());
                if current.is_null() {
                    CGPoint { x: 0.0, y: 0.0 }
                } else {
                    let point = CGEventGetLocation(current);
                    CFRelease(current);
                    point
                }
            }
        };
        for &button in &held.buttons {
            let (event_type, cg_button) = match button {
                ScreenButton::Left => (K_CG_EVENT_LEFT_MOUSE_UP, K_CG_MOUSE_BUTTON_LEFT),
                ScreenButton::Right => (K_CG_EVENT_RIGHT_MOUSE_UP, K_CG_MOUSE_BUTTON_RIGHT),
                ScreenButton::Middle => (K_CG_EVENT_OTHER_MOUSE_UP, K_CG_MOUSE_BUTTON_CENTER),
            };
            // SAFETY: `source` is valid or null; created event is checked non-null before use and released.
            unsafe {
                let event = CGEventCreateMouseEvent(source, event_type, location, cg_button);
                if !event.is_null() {
                    CGEventSetIntegerValueField(event, K_CG_EVENT_SOURCE_USER_DATA, MARK);
                    CGEventPost(K_CG_HID_EVENT_TAP, event);
                    CFRelease(event);
                }
            }
        }
        // Caps Lock is a toggle key rather than a held modifier, so it is intentionally omitted here.
        let modifiers = [
            (ScreenModifiers::SHIFT, K_VK_SHIFT),
            (ScreenModifiers::CONTROL, K_VK_CONTROL),
            (ScreenModifiers::OPTION, K_VK_OPTION),
            (ScreenModifiers::COMMAND, K_VK_COMMAND),
            (ScreenModifiers::FUNCTION, K_VK_FUNCTION),
        ];
        let mut released_keys = Vec::new();
        for (flag, key_code) in modifiers {
            if held.modifiers.contains(flag) {
                released_keys.push(key_code);
                // SAFETY: `source` is valid or null; created event is checked non-null before use and released.
                unsafe {
                    let event = CGEventCreateKeyboardEvent(source, key_code, 0);
                    if !event.is_null() {
                        CGEventSetFlags(event, 0);
                        CGEventSetIntegerValueField(event, K_CG_EVENT_SOURCE_USER_DATA, MARK);
                        CGEventPost(K_CG_HID_EVENT_TAP, event);
                        CFRelease(event);
                    }
                }
            }
        }
        for &key_code in &held.keys {
            if key_code >= 128 || released_keys.contains(&key_code) {
                continue;
            }
            released_keys.push(key_code);
            // SAFETY: `source` is valid or null; created event is checked non-null before use and released.
            unsafe {
                let event = CGEventCreateKeyboardEvent(source, key_code, 0);
                if !event.is_null() {
                    CGEventSetFlags(event, 0);
                    CGEventSetIntegerValueField(event, K_CG_EVENT_SOURCE_USER_DATA, MARK);
                    CGEventPost(K_CG_HID_EVENT_TAP, event);
                    CFRelease(event);
                }
            }
        }
        if !source.is_null() {
            // SAFETY: `source` was returned by `CGEventSourceCreate` and is non-null.
            unsafe {
                CFRelease(source);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aere_wire::{ScreenButton, ScreenModifiers};

    #[test]
    fn held_buttons_and_modifiers_persist_and_clear_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let screen = HostScreen::new(dir.path());
        assert_eq!(screen.read_held(), None);

        let held = HandsHeld {
            buttons: vec![ScreenButton::Left, ScreenButton::Right],
            modifiers: ScreenModifiers::COMMAND.union(ScreenModifiers::SHIFT),
            keys: vec![0x37, 8],
        };
        screen.save_held(Some(&held));
        assert_eq!(screen.read_held(), Some(held));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(dir.path().join(HELD_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        // Oversized file is ignored safely.
        std::fs::write(
            dir.path().join(HELD_FILE),
            vec![b' '; (MAX_HELD_BYTES + 1) as usize],
        )
        .unwrap();
        assert_eq!(screen.read_held(), None);

        // Empty held state clears the file.
        screen.save_held(Some(&HandsHeld::default()));
        assert_eq!(screen.read_held(), None);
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
        screen.save_held(Some(&held));
        let mode = std::fs::metadata(&nested).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        assert_eq!(screen.read_held(), Some(held));
    }
}
