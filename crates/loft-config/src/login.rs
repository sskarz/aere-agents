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
use std::path::Path;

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

/// What was recorded about the entry: whose it is, and for Aere's own the
/// token that identifies the exact entry it made.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Marker {
    Person,
    Aere { token: String },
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
            "aere" => Some(Self::Aere {
                token: lines.next().map(str::trim).unwrap_or("").to_owned(),
            }),
            _ => None,
        }
    }

    fn text(&self) -> String {
        match self {
            Self::Person => "person\n".into(),
            Self::Aere { token } => format!("aere\n{token}\n"),
        }
    }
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
    fn turn_on(&self) -> io::Result<Installed>;
    /// Removes the entry only if `token` still identifies it.
    fn turn_off(&self, token: &str) -> io::Result<Removal>;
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
    if let Err(err) = crate::replace_private(state_file, marker.text().as_bytes()) {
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

/// Follows the wanted state, returning false if the service refused.
pub fn follow(wanted: bool, state_file: &Path, service: &dyn Service) -> bool {
    let marker = marker_at(state_file);
    if wanted {
        if marker.is_some() {
            return true;
        }
        return match service.presence() {
            Ok(Presence::Present) => save_marker(state_file, &Marker::Person),
            Ok(Presence::Absent) => match service.turn_on() {
                Ok(Installed::AlreadyThere) => save_marker(state_file, &Marker::Person),
                Ok(Installed::Created(token)) => {
                    let marker = Marker::Aere {
                        token: token.clone(),
                    };
                    if save_marker(state_file, &marker) {
                        true
                    } else {
                        match service.turn_off(&token) {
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
        Marker::Aere { token } => match service.turn_off(&token) {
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

        fn turn_on(&self) -> io::Result<Installed> {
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

        fn turn_off(&self, token: &str) -> io::Result<Removal> {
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
