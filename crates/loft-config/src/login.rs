//! Start at login: macOS's login item is asked for once, and only what Aere
//! itself asked for is taken back. State is kept in `<home>/private/login-item`.

use std::io;
use std::path::Path;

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
        match raw.trim() {
            "aere" => Some(Self::Aere),
            "person" => Some(Self::Person),
            _ => None,
        }
    }
}

/// What macOS (or a test's stand-in) does with the login item.
pub trait Service {
    fn is_on(&self) -> bool;
    fn turn_on(&self) -> io::Result<()>;
    fn turn_off(&self) -> io::Result<()>;
}

/// Whether start-at-login should be registered for the current settings.
pub fn wanted(keep_working: bool, start_at_login: bool) -> bool {
    keep_working && start_at_login
}

/// The state file under the private folder.
pub fn state_file(private_dir: &Path) -> std::path::PathBuf {
    private_dir.join("login-item")
}

/// Reads whose login item was recorded.
pub fn whose_at(state_file: &Path) -> Option<Whose> {
    std::fs::read_to_string(state_file)
        .ok()
        .and_then(|text| Whose::parse(&text))
}

/// Follows the wanted state, returning false if the service refused.
pub fn follow(wanted: bool, state_file: &Path, service: &dyn Service) -> bool {
    let whose = whose_at(state_file);
    if wanted && whose.is_none() {
        let is_theirs = service.is_on();
        if !is_theirs && let Err(err) = service.turn_on() {
            tracing::debug!(%err, "login item wasn't turned on");
            return false;
        }
        let who = if is_theirs {
            Whose::Person
        } else {
            Whose::Aere
        };
        if let Some(folder) = state_file.parent() {
            let _ = crate::private_dir(folder);
        }
        if let Err(err) = crate::replace_private(state_file, who.as_str().as_bytes()) {
            tracing::warn!(%err, "login item state wasn't saved");
            if !is_theirs && let Err(err) = service.turn_off() {
                tracing::warn!(%err, "login item couldn't be turned back off");
            }
            return false;
        }
        return true;
    }
    if !wanted && let Some(whose) = whose {
        if whose == Whose::Aere
            && service.is_on()
            && let Err(err) = service.turn_off()
        {
            tracing::debug!(%err, "login item wasn't turned off");
            return false;
        }
        let _ = std::fs::remove_file(state_file);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct Fake {
        is_on: RefCell<bool>,
        refuses: RefCell<bool>,
        calls: RefCell<Vec<&'static str>>,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                is_on: RefCell::new(false),
                refuses: RefCell::new(false),
                calls: RefCell::new(Vec::new()),
            }
        }
    }

    impl Service for Fake {
        fn is_on(&self) -> bool {
            *self.is_on.borrow()
        }

        fn turn_on(&self) -> io::Result<()> {
            self.calls.borrow_mut().push("on");
            if *self.refuses.borrow() {
                return Err(io::Error::other("refused"));
            }
            *self.is_on.borrow_mut() = true;
            Ok(())
        }

        fn turn_off(&self) -> io::Result<()> {
            self.calls.borrow_mut().push("off");
            *self.is_on.borrow_mut() = false;
            Ok(())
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
        assert!(follow(true, &file, &fake));
        assert_eq!(*fake.calls.borrow(), ["on"]);
        // Turned off under System Settings: next launches leave it.
        *fake.is_on.borrow_mut() = false;
        assert!(follow(true, &file, &fake));
        assert_eq!(*fake.calls.borrow(), ["on"]);
        assert!(follow(false, &file, &fake));
        assert_eq!(*fake.calls.borrow(), ["on"]);
        assert!(follow(true, &file, &fake));
        assert!(follow(false, &file, &fake));
        assert_eq!(*fake.calls.borrow(), ["on", "on", "off"]);
    }

    #[test]
    fn a_state_that_cannot_be_saved_turns_a_new_item_back_off() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("not-a-folder");
        std::fs::write(&blocker, b"x").unwrap();
        let file = blocker.join("login-item");
        let fake = Fake::new();
        assert!(!follow(true, &file, &fake));
        assert_eq!(*fake.calls.borrow(), ["on", "off"]);
        assert!(!fake.is_on());
    }

    #[test]
    fn a_persons_own_login_item_stays_and_a_refusal_is_retried() {
        let dir = tempfile::tempdir().unwrap();
        let file = state_file(dir.path());
        let theirs = Fake::new();
        *theirs.is_on.borrow_mut() = true;
        assert!(follow(true, &file, &theirs));
        assert!(follow(false, &file, &theirs));
        assert!(theirs.calls.borrow().is_empty());
        assert!(theirs.is_on());

        let other = state_file(&dir.path().join("refused"));
        let refused = Fake::new();
        *refused.refuses.borrow_mut() = true;
        assert!(!follow(true, &other, &refused));
        *refused.refuses.borrow_mut() = false;
        assert!(follow(true, &other, &refused));
        assert!(refused.is_on());
        assert!(wanted(true, true));
        assert!(!wanted(false, true));
    }
}
