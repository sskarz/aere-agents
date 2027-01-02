//! Start at login: the computer's login item is asked for once, and only what
//! Aere itself installed is taken back. State is kept in
//! `<home>/private/login-item`, with a token that identifies the entry Aere
//! made so a replacement at the same place is never removed.
//!
//! macOS writes a per-install LaunchAgent plist (and removes legacy
//! `SMAppService` registrations); Linux writes an XDG autostart entry; Windows
//! writes a per-install Run value through the registry API. All of them launch
//! Aere Agents with `--background` (a legacy macOS login item opens the app
//! through `kAELaunchedAsLogInItem`). Elsewhere this is quietly a no-op.

use std::io;
use std::path::{Path, PathBuf};

mod platform;

/// The argument that asks the app to start its engine without a window.
pub const BACKGROUND_ARG: &str = "--background";

/// Whose login item it is: Aere's own, or one the person made.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Whose {
    Aere,
    Person,
}

impl Whose {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Aere => "aere",
            Self::Person => "person",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Marker::parse(raw).map(|marker| marker.whose())
    }
}

/// An entry moved aside to be verified, kept in the marker so a later call
/// can put it back if restoring it failed.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Moved {
    original: PathBuf,
    aside: PathBuf,
}

/// What was recorded about the entry: whose it is, and for Aere's own the
/// token that identifies the exact entry it made (and any entry moved aside
/// for recovery).
#[derive(Clone, Debug, Eq, PartialEq)]
enum Marker {
    Person,
    Aere { token: String, moved: Option<Moved> },
}

impl Marker {
    fn whose(&self) -> Whose {
        match self {
            Self::Person => Whose::Person,
            Self::Aere { .. } => Whose::Aere,
        }
    }

    fn parse(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        match lines.next()?.trim() {
            "person" => Some(Self::Person),
            "aere" => {
                let token = lines.next().map(str::trim).unwrap_or("").to_owned();
                let mut moved = None;
                for line in lines {
                    let Some(rest) = line.trim().strip_prefix("moved=") else {
                        continue;
                    };
                    let mut parts = rest.splitn(2, ':');
                    let original = parts.next().and_then(path_from_hex)?;
                    let aside = parts.next().and_then(path_from_hex)?;
                    moved = Some(Moved { original, aside });
                }
                Some(Self::Aere { token, moved })
            }
            _ => None,
        }
    }

    fn text(&self) -> io::Result<String> {
        match self {
            Self::Person => Ok("person\n".into()),
            Self::Aere { token, moved } => {
                let mut out = format!("aere\n{token}\n");
                if let Some(moved) = moved {
                    out.push_str(&format!(
                        "moved={}:{}\n",
                        hex_encode(recovery_path(&moved.original)?.as_bytes()),
                        hex_encode(recovery_path(&moved.aside)?.as_bytes())
                    ));
                }
                Ok(out)
            }
        }
    }
}

/// A recovery path has to survive the marker file exactly, so one that is not
/// valid UTF-8 is refused before anything is moved.
fn recovery_path(path: &Path) -> io::Result<&str> {
    path.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "the login item recovery path isn't valid UTF-8",
        )
    })
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes.iter().copied() {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let digit = |byte: u8| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    };
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks(2) {
        out.push((digit(pair[0])? << 4) | digit(pair[1])?);
    }
    Some(out)
}

fn path_from_hex(text: &str) -> Option<PathBuf> {
    let bytes = hex_decode(text)?;
    Some(PathBuf::from(String::from_utf8(bytes).ok()?))
}

/// Whether an entry is there (enabled, or waiting for the person's approval).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Presence {
    Absent,
    Present,
}

/// What turning the login item on did.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Installed {
    /// Aere created the entry; `token` identifies it for taking it back.
    Created(String),
    /// Something was already there; it is left as it is.
    AlreadyThere,
}

/// What taking the login item back did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Removal {
    Removed,
    AlreadyGone,
    /// The entry there now is not the one Aere made.
    NotOurs,
}

/// What the computer (or a test's stand-in) does with the login item.
pub trait Service {
    /// Whether an entry exists. Errors mean the state couldn't be read, not
    /// that it is absent.
    fn presence(&self) -> io::Result<Presence>;
    /// Installs Aere's entry without replacing one that is already there.
    fn turn_on(&self, state_file: &Path) -> io::Result<Installed>;
    /// Removes the entry only if `token` still identifies it.
    fn turn_off(&self, token: &str, state_file: &Path) -> io::Result<Removal>;
}

/// Whether start-at-login should be registered for the current settings.
pub fn wanted(keep_working: bool, start_at_login: bool) -> bool {
    keep_working && start_at_login
}

/// The state file under the private folder.
pub fn state_file(private_dir: &Path) -> std::path::PathBuf {
    private_dir.join("login-item")
}

fn marker_at(state_file: &Path) -> Option<Marker> {
    std::fs::read_to_string(state_file)
        .ok()
        .and_then(|text| Marker::parse(&text))
}

/// Reads whose login item was recorded.
pub fn whose_at(state_file: &Path) -> Option<Whose> {
    marker_at(state_file).map(|marker| marker.whose())
}

fn save_marker(state_file: &Path, marker: &Marker) -> bool {
    if let Some(folder) = state_file.parent() {
        let _ = crate::private_dir(folder);
    }
    let text = match marker.text() {
        Ok(text) => text,
        Err(err) => {
            tracing::warn!(%err, "login item state wasn't saved");
            return false;
        }
    };
    if let Err(err) = crate::replace_private(state_file, text.as_bytes()) {
        tracing::warn!(%err, "login item state wasn't saved");
        return false;
    }
    true
}

fn remove_marker(state_file: &Path) {
    match std::fs::remove_file(state_file) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => tracing::warn!(%err, "login item state wasn't removed"),
    }
}

/// Moves `from` back to `to` only when `to` is free, atomically, so a newer
/// entry that arrived at the original path is never replaced.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[allow(
    unsafe_code,
    reason = "no-replace rename has no safe wrapper in the libc crate"
)]
fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt as _;
    let cstring = |path: &Path| {
        CString::new(path.as_os_str().as_bytes()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "the login item path contains a NUL byte",
            )
        })
    };
    let from = cstring(from)?;
    let to = cstring(to)?;
    #[cfg(target_os = "macos")]
    // SAFETY: both paths are live NUL-terminated C strings and the flag is valid for renameatx_np.
    let result = unsafe {
        libc::renameatx_np(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_EXCL,
        )
    };
    #[cfg(target_os = "linux")]
    // SAFETY: both paths are live NUL-terminated C strings; renameat2 takes no other pointers.
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Fallback for filesystems without a no-replace rename: `hard_link` also
/// refuses an existing destination, and only regular files can use it.
fn hard_link_then_unlink(src: &Path, dst: &Path) -> io::Result<()> {
    std::fs::hard_link(src, dst)?;
    match std::fs::remove_file(src) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn restore_moved(moved: &Moved) -> io::Result<()> {
    let meta = match std::fs::symlink_metadata(&moved.aside) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        match rename_noreplace(&moved.aside, &moved.original) {
            Ok(()) => Ok(()),
            Err(err) if err.raw_os_error() == Some(libc::ENOSYS) && meta.file_type().is_file() => {
                hard_link_then_unlink(&moved.aside, &moved.original)
            }
            Err(err) => Err(err),
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        if meta.file_type().is_file() {
            hard_link_then_unlink(&moved.aside, &moved.original)
        } else {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "this login item can't be restored without a no-replace rename",
            ))
        }
    }
}

/// Puts a moved entry back at its original path without overwriting a newer
/// one there.
#[cfg(any(all(target_os = "macos", not(test)), target_os = "linux"))]
pub(crate) fn restore_moved_paths(original: &Path, aside: &Path) -> io::Result<()> {
    restore_moved(&Moved {
        original: original.to_path_buf(),
        aside: aside.to_path_buf(),
    })
}

/// Records an entry about to be moved aside, before it is touched.
#[cfg(any(
    all(target_os = "macos", not(test)),
    target_os = "linux",
    all(test, unix)
))]
pub(crate) fn record_moved(
    state_file: &Path,
    token: &str,
    original: &Path,
    aside: &Path,
) -> io::Result<()> {
    recovery_path(original)?;
    recovery_path(aside)?;
    let marker = Marker::Aere {
        token: token.to_owned(),
        moved: Some(Moved {
            original: original.to_path_buf(),
            aside: aside.to_path_buf(),
        }),
    };
    if save_marker(state_file, &marker) {
        Ok(())
    } else {
        Err(io::Error::other(
            "login item recovery state couldn't be saved",
        ))
    }
}

/// Clears a recorded move once the entry was removed or put back.
#[cfg(any(all(target_os = "macos", not(test)), target_os = "linux"))]
pub(crate) fn clear_moved(state_file: &Path, token: &str) {
    let Some(marker) = marker_at(state_file) else {
        return;
    };
    if let Marker::Aere { token: saved, .. } = marker
        && saved == token
    {
        let _ = save_marker(
            state_file,
            &Marker::Aere {
                token: saved,
                moved: None,
            },
        );
    }
}

fn restores_pending(state_file: &Path, marker: &mut Option<Marker>) -> bool {
    let Some(Marker::Aere {
        token,
        moved: Some(moved),
    }) = marker.as_ref()
    else {
        return true;
    };
    let (token, moved) = (token.clone(), moved.clone());
    if let Err(err) = restore_moved(&moved) {
        tracing::debug!(%err, "a moved login item couldn't be put back yet");
        return false;
    }
    let updated = Marker::Aere { token, moved: None };
    *marker = Some(updated.clone());
    save_marker(state_file, &updated)
}

/// Follows the wanted state, returning false if the service refused.
pub fn follow(wanted: bool, state_file: &Path, service: &dyn Service) -> bool {
    let mut marker = marker_at(state_file);
    if !restores_pending(state_file, &mut marker) {
        return false;
    }
    if wanted {
        if marker.is_some() {
            return true;
        }
        return match service.presence() {
            Ok(Presence::Present) => save_marker(state_file, &Marker::Person),
            Ok(Presence::Absent) => match service.turn_on(state_file) {
                Ok(Installed::AlreadyThere) => save_marker(state_file, &Marker::Person),
                Ok(Installed::Created(token)) => {
                    let marker = Marker::Aere {
                        token: token.clone(),
                        moved: None,
                    };
                    if save_marker(state_file, &marker) {
                        true
                    } else {
                        match service.turn_off(&token, state_file) {
                            Ok(_) => {}
                            Err(err) => {
                                tracing::warn!(%err, "login item couldn't be turned back off")
                            }
                        }
                        false
                    }
                }
                Err(err) => {
                    tracing::debug!(%err, "login item wasn't turned on");
                    false
                }
            },
            Err(err) => {
                tracing::debug!(%err, "login item state couldn't be read");
                false
            }
        };
    }
    let Some(marker) = marker else {
        return true;
    };
    match marker {
        Marker::Person => {
            remove_marker(state_file);
            true
        }
        Marker::Aere { token, .. } => match service.turn_off(&token, state_file) {
            Ok(Removal::Removed | Removal::AlreadyGone | Removal::NotOurs) => {
                remove_marker(state_file);
                true
            }
            Err(err) => {
                tracing::debug!(%err, "login item wasn't turned off");
                false
            }
        },
    }
}

/// Whether macOS opened this app as Aere's login item (an Apple event that is
/// only current while the app is launching). Elsewhere: never.
pub fn launched_at_login() -> bool {
    platform::launched_at_login()
}

pub use platform::System;

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct Fake {
        entry: RefCell<Option<String>>,
        next: RefCell<u32>,
        calls: RefCell<Vec<String>>,
        presence_fails: RefCell<bool>,
        turn_on_fails: RefCell<bool>,
        turn_off_fails: RefCell<bool>,
        race_creates: RefCell<bool>,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                entry: RefCell::new(None),
                next: RefCell::new(0),
                calls: RefCell::new(Vec::new()),
                presence_fails: RefCell::new(false),
                turn_on_fails: RefCell::new(false),
                turn_off_fails: RefCell::new(false),
                race_creates: RefCell::new(false),
            }
        }
    }

    impl Service for Fake {
        fn presence(&self) -> io::Result<Presence> {
            self.calls.borrow_mut().push("presence".into());
            if *self.presence_fails.borrow() {
                return Err(io::Error::other("query failed"));
            }
            Ok(if self.entry.borrow().is_some() {
                Presence::Present
            } else {
                Presence::Absent
            })
        }

        fn turn_on(&self, _state_file: &Path) -> io::Result<Installed> {
            self.calls.borrow_mut().push("on".into());
            if *self.turn_on_fails.borrow() {
                return Err(io::Error::other("refused"));
            }
            if *self.race_creates.borrow() {
                *self.race_creates.borrow_mut() = false;
                *self.entry.borrow_mut() = Some("someone-else".into());
                return Ok(Installed::AlreadyThere);
            }
            if self.entry.borrow().is_some() {
                return Ok(Installed::AlreadyThere);
            }
            let mut next = self.next.borrow_mut();
            *next += 1;
            let token = format!("token-{}", *next);
            *self.entry.borrow_mut() = Some(token.clone());
            Ok(Installed::Created(token))
        }

        fn turn_off(&self, token: &str, _state_file: &Path) -> io::Result<Removal> {
            self.calls.borrow_mut().push("off".into());
            if *self.turn_off_fails.borrow() {
                return Err(io::Error::other("refused"));
            }
            let Some(current) = self.entry.borrow().clone() else {
                return Ok(Removal::AlreadyGone);
            };
            let ours = (token.is_empty() && current == "legacy-aere") || current == token;
            if ours {
                *self.entry.borrow_mut() = None;
                Ok(Removal::Removed)
            } else {
                Ok(Removal::NotOurs)
            }
        }
    }

    #[test]
    fn aere_asks_once_and_takes_back_only_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let file = state_file(dir.path());
        let fake = Fake::new();
        assert!(follow(false, &file, &fake));
        assert!(fake.calls.borrow().is_empty());
        assert!(follow(true, &file, &fake));
        assert_eq!(*fake.calls.borrow(), ["presence", "on"]);
        assert!(matches!(marker_at(&file), Some(Marker::Aere { .. })));
        assert_eq!(whose_at(&file), Some(Whose::Aere));
        fake.calls.borrow_mut().clear();
        assert!(follow(true, &file, &fake));
        assert!(fake.calls.borrow().is_empty(), "asked once only");
        // Turned off under System Settings: next launches leave it.
        *fake.entry.borrow_mut() = None;
        assert!(follow(true, &file, &fake));
        assert!(fake.calls.borrow().is_empty());
        assert!(follow(false, &file, &fake));
        assert_eq!(*fake.calls.borrow(), ["off"]);
        assert!(marker_at(&file).is_none());
        // On again, then off: only Aere's own entry is removed.
        fake.calls.borrow_mut().clear();
        assert!(follow(true, &file, &fake));
        assert!(follow(false, &file, &fake));
        assert_eq!(*fake.calls.borrow(), ["presence", "on", "off"]);
        assert!(fake.entry.borrow().is_none());
        assert!(marker_at(&file).is_none());
    }

    #[test]
    fn a_replaced_entry_is_left_alone_and_only_the_marker_is_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let file = state_file(dir.path());
        let fake = Fake::new();
        assert!(follow(true, &file, &fake));
        *fake.entry.borrow_mut() = Some("someone-else".into());
        fake.calls.borrow_mut().clear();
        assert!(follow(false, &file, &fake));
        assert_eq!(*fake.calls.borrow(), ["off"]);
        assert_eq!(fake.entry.borrow().as_deref(), Some("someone-else"));
        assert!(marker_at(&file).is_none());
        // On again: it is recorded as the person's, not replaced.
        fake.calls.borrow_mut().clear();
        assert!(follow(true, &file, &fake));
        assert_eq!(*fake.calls.borrow(), ["presence"]);
        assert!(matches!(marker_at(&file), Some(Marker::Person)));
        assert_eq!(fake.entry.borrow().as_deref(), Some("someone-else"));
        fake.calls.borrow_mut().clear();
        assert!(follow(false, &file, &fake));
        assert!(fake.calls.borrow().is_empty());
        assert_eq!(fake.entry.borrow().as_deref(), Some("someone-else"));
    }

    #[test]
    fn a_query_failure_is_not_absence_and_keeps_the_marker() {
        let dir = tempfile::tempdir().unwrap();
        let file = state_file(dir.path());
        let fake = Fake::new();
        *fake.presence_fails.borrow_mut() = true;
        assert!(!follow(true, &file, &fake));
        assert_eq!(*fake.calls.borrow(), ["presence"]);
        assert!(marker_at(&file).is_none());

        *fake.presence_fails.borrow_mut() = false;
        fake.calls.borrow_mut().clear();
        assert!(follow(true, &file, &fake));
        *fake.turn_off_fails.borrow_mut() = true;
        assert!(!follow(false, &file, &fake));
        assert!(matches!(marker_at(&file), Some(Marker::Aere { .. })));
        assert!(fake.entry.borrow().is_some());
        *fake.turn_off_fails.borrow_mut() = false;
        assert!(follow(false, &file, &fake));
        assert!(marker_at(&file).is_none());
        assert!(fake.entry.borrow().is_none());
    }

    #[test]
    fn an_existing_entry_is_recorded_as_the_persons_without_replacing_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = state_file(dir.path());
        let fake = Fake::new();
        *fake.entry.borrow_mut() = Some("theirs".into());
        assert!(follow(true, &file, &fake));
        assert_eq!(*fake.calls.borrow(), ["presence"]);
        assert!(matches!(marker_at(&file), Some(Marker::Person)));
        assert_eq!(fake.entry.borrow().as_deref(), Some("theirs"));
        fake.calls.borrow_mut().clear();
        assert!(follow(false, &file, &fake));
        assert!(fake.calls.borrow().is_empty());
        assert_eq!(fake.entry.borrow().as_deref(), Some("theirs"));
        assert!(marker_at(&file).is_none());
    }

    #[test]
    fn a_race_at_creation_records_the_existing_entry_as_the_persons() {
        let dir = tempfile::tempdir().unwrap();
        let file = state_file(dir.path());
        let fake = Fake::new();
        *fake.race_creates.borrow_mut() = true;
        assert!(follow(true, &file, &fake));
        assert_eq!(fake.entry.borrow().as_deref(), Some("someone-else"));
        assert!(matches!(marker_at(&file), Some(Marker::Person)));
    }

    #[test]
    fn a_state_that_cannot_be_saved_turns_a_new_item_back_off() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("not-a-folder");
        std::fs::write(&blocker, b"x").unwrap();
        let file = blocker.join("login-item");
        let fake = Fake::new();
        assert!(!follow(true, &file, &fake));
        assert_eq!(*fake.calls.borrow(), ["presence", "on", "off"]);
        assert!(fake.entry.borrow().is_none());
    }

    #[test]
    fn a_moved_entry_recorded_in_the_marker_is_restored() {
        let dir = tempfile::tempdir().unwrap();
        let state = state_file(dir.path());
        let original = dir.path().join("entry");
        let aside = dir.path().join(".entry.aere-test");
        std::fs::write(&aside, b"foreign").unwrap();
        let moved = Moved {
            original: original.clone(),
            aside: aside.clone(),
        };
        let token = "v2:0:0:abc";
        assert!(save_marker(
            &state,
            &Marker::Aere {
                token: token.into(),
                moved: Some(moved.clone()),
            }
        ));
        assert!(matches!(
            marker_at(&state),
            Some(Marker::Aere { moved: Some(found), .. }) if found == moved
        ));
        // While the original name is occupied, nothing is overwritten.
        std::fs::write(&original, b"newer").unwrap();
        let fake = Fake::new();
        assert!(!follow(false, &state, &fake));
        assert_eq!(std::fs::read_to_string(&original).unwrap(), "newer");
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), "foreign");
        assert!(matches!(
            marker_at(&state),
            Some(Marker::Aere { moved: Some(_), .. })
        ));
        // Once it is free again, the marker puts the moved entry back.
        std::fs::remove_file(&original).unwrap();
        assert!(follow(false, &state, &fake));
        assert_eq!(std::fs::read_to_string(&original).unwrap(), "foreign");
        assert!(!aside.exists());
        assert!(marker_at(&state).is_none());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn restoring_never_replaces_a_replacement_directory() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("entry");
        let aside = dir.path().join(".entry.aere-test");
        std::fs::create_dir(&aside).unwrap();
        std::fs::write(aside.join("inside"), b"foreign").unwrap();
        // An empty replacement directory is enough to make the old fallback
        // rename over it.
        std::fs::create_dir(&original).unwrap();
        let moved = Moved {
            original: original.clone(),
            aside: aside.clone(),
        };
        let err = restore_moved(&moved).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(aside.join("inside")).unwrap(), b"foreign");
        assert!(std::fs::read_dir(&original).unwrap().next().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_non_utf8_recovery_path_is_rejected_before_anything_moves() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt as _;
        let dir = tempfile::tempdir().unwrap();
        let state = state_file(dir.path());
        let name = OsString::from_vec(vec![b'b', 0xff, b'd']);
        let original = dir.path().join(&name);
        std::fs::write(&original, b"foreign").unwrap();
        let aside = dir.path().join(".entry.aere-test");
        let err = record_moved(&state, "v2:0:0:abc", &original, &aside).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(std::fs::read(&original).unwrap(), b"foreign");
        assert!(!aside.exists());
        assert!(marker_at(&state).is_none());
        // Writing a marker with such a path directly also refuses rather than
        // persisting a lossy version.
        let marker = Marker::Aere {
            token: "v2:0:0:abc".into(),
            moved: Some(Moved {
                original: original.clone(),
                aside: aside.clone(),
            }),
        };
        assert!(!save_marker(&state, &marker));
        assert!(marker_at(&state).is_none());
    }

    #[test]
    fn old_markers_still_read_and_empty_tokens_never_remove() {
        let dir = tempfile::tempdir().unwrap();
        let file = state_file(dir.path());
        std::fs::write(&file, b"aere").unwrap();
        assert_eq!(whose_at(&file), Some(Whose::Aere));
        let fake = Fake::new();
        *fake.entry.borrow_mut() = Some("legacy-aere".into());
        assert!(follow(false, &file, &fake));
        assert_eq!(*fake.calls.borrow(), ["off"]);
        assert!(fake.entry.borrow().is_none());
        assert!(marker_at(&file).is_none());
        // A legacy marker doesn't remove an entry that isn't the old one.
        std::fs::write(&file, b"aere").unwrap();
        fake.calls.borrow_mut().clear();
        *fake.entry.borrow_mut() = Some("someone-else".into());
        assert!(follow(false, &file, &fake));
        assert_eq!(*fake.calls.borrow(), ["off"]);
        assert_eq!(fake.entry.borrow().as_deref(), Some("someone-else"));
        assert!(marker_at(&file).is_none());
        assert!(wanted(true, true));
        assert!(!wanted(false, true));
    }
}
