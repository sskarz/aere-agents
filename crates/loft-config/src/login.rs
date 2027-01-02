//! Start at login: the computer's login item is asked for once, and only what
//! Aere itself asked for is taken back. State is kept in
//! `<home>/private/login-item`.
//!
//! macOS asks its own `SMAppService`; Linux writes an XDG autostart entry;
//! Windows writes the per-user Run value. All of them launch Aere Agents with
//! `--background` (macOS's main-app login item has no arguments; the app sees
//! `kAELaunchedAsLogInItem` instead). Elsewhere this is quietly a no-op.

use std::io;
use std::path::Path;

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
        match raw.trim() {
            "aere" => Some(Self::Aere),
            "person" => Some(Self::Person),
            _ => None,
        }
    }
}

/// What the computer (or a test's stand-in) does with the login item.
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

/// Whether macOS opened this app as Aere's login item (an Apple event that is
/// only current while the app is launching). Elsewhere: never.
pub fn launched_at_login() -> bool {
    #[cfg(all(target_os = "macos", not(test)))]
    {
        system::launched_at_login()
    }
    #[cfg(not(all(target_os = "macos", not(test))))]
    {
        false
    }
}

/// The computer's own login item service.
#[cfg(all(target_os = "macos", not(test)))]
mod system {
    #![expect(
        unsafe_code,
        reason = "SMAppService and NSAppleEventManager have no safe wrapper among our dependencies"
    )]

    use super::Service;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send};
    use objc2_foundation::NSError;
    use std::io;

    #[link(name = "ServiceManagement", kind = "framework")]
    unsafe extern "C" {}

    pub struct System;

    fn main_service() -> io::Result<Retained<AnyObject>> {
        // SAFETY: `SMAppService.mainAppService` exists on macOS 13+ and returns a retained object.
        let service: Option<Retained<AnyObject>> =
            unsafe { msg_send![class!(SMAppService), mainAppService] };
        service.ok_or_else(|| io::Error::other("the login item service isn't available"))
    }

    impl Service for System {
        fn is_on(&self) -> bool {
            let status: isize = match main_service() {
                Ok(service) => {
                    // SAFETY: `status` returns an integer status for the main app service.
                    unsafe { msg_send![&*service, status] }
                }
                Err(_) => 3,
            };
            status == 1
        }

        fn turn_on(&self) -> io::Result<()> {
            let service = main_service()?;
            let mut error: *mut NSError = std::ptr::null_mut();
            let place: *mut *mut NSError = &raw mut error;
            // SAFETY: `registerAndReturnError:` takes an optional NSError out-parameter and returns BOOL.
            let ok: Bool = unsafe { msg_send![&*service, registerAndReturnError: place] };
            if ok.as_bool() {
                Ok(())
            } else {
                Err(io::Error::other("macOS refused the login item"))
            }
        }

        fn turn_off(&self) -> io::Result<()> {
            let service = main_service()?;
            let mut error: *mut NSError = std::ptr::null_mut();
            let place: *mut *mut NSError = &raw mut error;
            // SAFETY: `unregisterAndReturnError:` takes an optional NSError out-parameter and returns BOOL.
            let ok: Bool = unsafe { msg_send![&*service, unregisterAndReturnError: place] };
            if ok.as_bool() {
                Ok(())
            } else {
                Err(io::Error::other("macOS refused to remove the login item"))
            }
        }
    }

    /// Whether the current Apple event says macOS started us at login.
    pub fn launched_at_login() -> bool {
        const OPEN_APPLICATION: u32 = u32::from_be_bytes(*b"oapp");
        const PROP_DATA: u32 = u32::from_be_bytes(*b"prdt");
        const LOGIN_ITEM: u32 = u32::from_be_bytes(*b"lgit");
        // SAFETY: both are AppKit/Foundation singletons; the descriptors are retained.
        let event: Option<Retained<AnyObject>> = unsafe {
            let manager: Option<Retained<AnyObject>> =
                msg_send![class!(NSAppleEventManager), sharedAppleEventManager];
            let Some(manager) = manager else {
                return false;
            };
            msg_send![&*manager, currentAppleEvent]
        };
        let Some(event) = event else {
            return false;
        };
        // SAFETY: `eventID` and `paramDescriptorForKeyword:` are NSAppleEventDescriptor's own accessors.
        let (id, param): (u32, Option<Retained<AnyObject>>) = unsafe {
            (
                msg_send![&*event, eventID],
                msg_send![&*event, paramDescriptorForKeyword: PROP_DATA],
            )
        };
        if id != OPEN_APPLICATION {
            return false;
        }
        let Some(param) = param else {
            return false;
        };
        // SAFETY: `enumCodeValue` returns the descriptor's OSType.
        let code: u32 = unsafe { msg_send![&*param, enumCodeValue] };
        code == LOGIN_ITEM
    }
}

#[cfg(target_os = "linux")]
mod system {
    use super::{BACKGROUND_ARG, Service};
    use std::io;
    use std::path::{Path, PathBuf};

    pub struct System;

    fn autostart_file() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|home| home.join(".config")))?;
        Some(base.join("autostart").join("aere-agents.desktop"))
    }

    fn quote_executable(exe: &Path) -> String {
        let mut out = String::from("\"");
        for ch in exe.to_string_lossy().chars() {
            match ch {
                '"' | '`' | '$' | '\\' => {
                    out.push('\\');
                    out.push(ch);
                }
                '%' => out.push_str("%%"),
                other => out.push(other),
            }
        }
        out.push('"');
        out
    }

    impl Service for System {
        fn is_on(&self) -> bool {
            autostart_file().is_some_and(|file| file.is_file())
        }

        fn turn_on(&self) -> io::Result<()> {
            let file = autostart_file()
                .ok_or_else(|| io::Error::other("there is no config folder for autostart"))?;
            let exe = std::env::current_exe()?;
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let entry = format!(
                "[Desktop Entry]\nType=Application\nName=Aere Agents\nExec={} {BACKGROUND_ARG}\nX-GNOME-Autostart-enabled=true\n",
                quote_executable(&exe)
            );
            std::fs::write(file, entry)
        }

        fn turn_off(&self) -> io::Result<()> {
            let Some(file) = autostart_file() else {
                return Ok(());
            };
            match std::fs::remove_file(&file) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(err) => Err(err),
            }
        }
    }
}

#[cfg(target_os = "windows")]
mod system {
    use super::{BACKGROUND_ARG, Service};
    use std::io;
    use std::os::windows::process::CommandExt as _;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};

    pub struct System;

    const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    const VALUE: &str = "Aere Agents";
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn reg() -> PathBuf {
        let root = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        root.join("System32").join("reg.exe")
    }

    fn run(args: &[&str]) -> io::Result<bool> {
        let status = Command::new(reg())
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status()?;
        Ok(status.success())
    }

    impl Service for System {
        fn is_on(&self) -> bool {
            run(&["query", RUN_KEY, "/v", VALUE]).unwrap_or(false)
        }

        fn turn_on(&self) -> io::Result<()> {
            let exe = std::env::current_exe()?;
            let command = format!("\"{}\" {BACKGROUND_ARG}", exe.display());
            if run(&[
                "add",
                RUN_KEY,
                "/v",
                VALUE,
                "/t",
                "REG_SZ",
                "/d",
                command.as_str(),
                "/f",
            ])? {
                Ok(())
            } else {
                Err(io::Error::other("the registry refused the startup entry"))
            }
        }

        fn turn_off(&self) -> io::Result<()> {
            if run(&["delete", RUN_KEY, "/v", VALUE, "/f"])? || !self.is_on() {
                Ok(())
            } else {
                Err(io::Error::other(
                    "the registry refused to remove the startup entry",
                ))
            }
        }
    }
}

#[cfg(any(
    all(target_os = "macos", test),
    not(any(target_os = "macos", target_os = "linux", target_os = "windows"))
))]
mod system {
    use super::Service;
    use std::io;

    pub struct System;

    impl Service for System {
        fn is_on(&self) -> bool {
            false
        }

        fn turn_on(&self) -> io::Result<()> {
            Ok(())
        }

        fn turn_off(&self) -> io::Result<()> {
            Ok(())
        }
    }
}

pub use system::System;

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
