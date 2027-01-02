//! Start at login: the computer's login item is asked for once, and only what
//! Aere itself installed is taken back. State is kept in
//! `<home>/private/login-item`, with a token that identifies the entry Aere
//! made so a replacement at the same place is never removed.
//!
//! macOS asks its own `SMAppService`; Linux writes an XDG autostart entry;
//! Windows writes the per-user Run value through the registry API. All of them
//! launch Aere Agents with `--background` (macOS's main-app login item has no
//! arguments; the app sees `kAELaunchedAsLogInItem` instead). Elsewhere this is
//! quietly a no-op.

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

/// Hex of `bytes`, for ownership tokens kept in the marker file.
fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes.iter().copied() {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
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

    use super::{Installed, Presence, Removal, Service};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send};
    use objc2_foundation::NSError;
    use std::io;

    #[link(name = "ServiceManagement", kind = "framework")]
    unsafe extern "C" {}

    pub struct System;

    const MAIN_APP: &str = "macos-main-app";
    const NOT_REGISTERED: isize = 0;
    const ENABLED: isize = 1;
    const REQUIRES_APPROVAL: isize = 2;
    const NOT_FOUND: isize = 3;

    fn main_service() -> io::Result<Retained<AnyObject>> {
        // SAFETY: `SMAppService.mainAppService` exists on macOS 13+ and returns a retained object.
        let service: Option<Retained<AnyObject>> =
            unsafe { msg_send![class!(SMAppService), mainAppService] };
        service.ok_or_else(|| io::Error::other("the login item service isn't available"))
    }

    fn status() -> io::Result<isize> {
        let service = main_service()?;
        // SAFETY: `status` returns an integer status for the main app service.
        Ok(unsafe { msg_send![&*service, status] })
    }

    impl Service for System {
        fn presence(&self) -> io::Result<Presence> {
            match status()? {
                NOT_REGISTERED | NOT_FOUND => Ok(Presence::Absent),
                ENABLED | REQUIRES_APPROVAL => Ok(Presence::Present),
                other => Err(io::Error::other(format!(
                    "unknown login item status {other}"
                ))),
            }
        }

        fn turn_on(&self) -> io::Result<Installed> {
            if self.presence()? == Presence::Present {
                return Ok(Installed::AlreadyThere);
            }
            let service = main_service()?;
            let mut error: *mut NSError = std::ptr::null_mut();
            let place: *mut *mut NSError = &raw mut error;
            // SAFETY: `registerAndReturnError:` takes an optional NSError out-parameter and returns BOOL.
            let ok: Bool = unsafe { msg_send![&*service, registerAndReturnError: place] };
            if ok.as_bool() {
                Ok(Installed::Created(MAIN_APP.into()))
            } else {
                Err(io::Error::other("macOS refused the login item"))
            }
        }

        fn turn_off(&self, token: &str) -> io::Result<Removal> {
            if token != MAIN_APP {
                return Ok(Removal::NotOurs);
            }
            if self.presence()? == Presence::Absent {
                return Ok(Removal::AlreadyGone);
            }
            let service = main_service()?;
            let mut error: *mut NSError = std::ptr::null_mut();
            let place: *mut *mut NSError = &raw mut error;
            // SAFETY: `unregisterAndReturnError:` takes an optional NSError out-parameter and returns BOOL.
            let ok: Bool = unsafe { msg_send![&*service, unregisterAndReturnError: place] };
            if ok.as_bool() {
                Ok(Removal::Removed)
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
    use super::{BACKGROUND_ARG, Installed, Presence, Removal, Service, hex_encode};
    use std::fs::OpenOptions;
    use std::io::{self, Read as _, Write as _};
    use std::os::unix::fs::OpenOptionsExt as _;
    use std::path::{Path, PathBuf};

    pub struct System;

    const FILE_NAME: &str = "aere-agents.desktop";

    fn autostart_file() -> io::Result<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| {
                std::env::home_dir()
                    .filter(|home| home.is_absolute())
                    .map(|home| home.join(".config"))
            })
            .ok_or_else(|| io::Error::other("there is no config folder for autostart"))?;
        Ok(base.join("autostart").join(FILE_NAME))
    }

    /// Quotes one argument for the Exec key, then escapes the Desktop Entry
    /// string value layer that is unescaped before Exec parsing.
    fn exec_argument(exe: &Path) -> io::Result<String> {
        if !exe.is_absolute() {
            return Err(io::Error::other("the executable path isn't absolute"));
        }
        let path = exe.to_str().ok_or_else(|| {
            io::Error::other("the executable path isn't valid UTF-8 for a desktop entry")
        })?;
        if path.is_empty() || path.chars().any(char::is_control) {
            return Err(io::Error::other(
                "the executable path can't be written in a desktop entry",
            ));
        }
        let mut quoted = String::from("\"");
        for ch in path.chars() {
            match ch {
                '"' | '`' | '$' | '\\' => {
                    quoted.push('\\');
                    quoted.push(ch);
                }
                '%' => quoted.push_str("%%"),
                other => quoted.push(other),
            }
        }
        quoted.push('"');
        // Desktop Entry string values unescape backslashes before Exec sees them.
        let mut value = String::with_capacity(quoted.len() + 8);
        for ch in quoted.chars() {
            if ch == '\\' {
                value.push_str("\\\\");
            } else {
                value.push(ch);
            }
        }
        Ok(value)
    }

    fn entry_for(exe: &Path) -> io::Result<String> {
        let argument = exec_argument(exe)?;
        Ok(format!(
            "[Desktop Entry]\nType=Application\nName=Aere Agents\nExec={argument} {BACKGROUND_ARG}\nX-GNOME-Autostart-enabled=true\n"
        ))
    }

    impl Service for System {
        fn presence(&self) -> io::Result<Presence> {
            let file = autostart_file()?;
            match std::fs::symlink_metadata(&file) {
                Ok(_) => Ok(Presence::Present),
                Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Presence::Absent),
                Err(err) => Err(err),
            }
        }

        fn turn_on(&self) -> io::Result<Installed> {
            let file = autostart_file()?;
            let entry = entry_for(&std::env::current_exe()?)?;
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            // `create_new` is O_CREAT|O_EXCL: it never follows a symlink or
            // replaces an entry someone else made at the same path.
            let mut options = OpenOptions::new();
            options.write(true).create_new(true).mode(0o600);
            let mut handle = match options.open(&file) {
                Ok(handle) => handle,
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                    return Ok(Installed::AlreadyThere);
                }
                Err(err) => return Err(err),
            };
            let written = handle
                .write_all(entry.as_bytes())
                .and_then(|()| handle.sync_all());
            drop(handle);
            if let Err(err) = written {
                let _ = std::fs::remove_file(&file);
                return Err(err);
            }
            Ok(Installed::Created(hex_encode(entry.as_bytes())))
        }

        fn turn_off(&self, token: &str) -> io::Result<Removal> {
            let file = autostart_file()?;
            let mut options = OpenOptions::new();
            options.read(true).custom_flags(libc::O_NOFOLLOW);
            let mut handle = match options.open(&file) {
                Ok(handle) => handle,
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    return Ok(Removal::AlreadyGone);
                }
                Err(err) if err.raw_os_error() == Some(libc::ELOOP) => {
                    return Ok(Removal::NotOurs);
                }
                Err(err) => return Err(err),
            };
            if !handle.metadata()?.file_type().is_file() {
                return Ok(Removal::NotOurs);
            }
            let mut bytes = Vec::new();
            handle.read_to_end(&mut bytes)?;
            if hex_encode(&bytes) != token {
                return Ok(Removal::NotOurs);
            }
            match std::fs::remove_file(&file) {
                Ok(()) => Ok(Removal::Removed),
                Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Removal::AlreadyGone),
                Err(err) => Err(err),
            }
        }
    }
}

#[cfg(target_os = "windows")]
mod system {
    #![expect(
        unsafe_code,
        reason = "the Win32 registry API has no safe wrapper among our dependencies"
    )]

    use super::{BACKGROUND_ARG, Installed, Presence, Removal, Service, hex_encode};
    use std::io;
    use std::os::windows::ffi::OsStrExt as _;
    use std::ptr;
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
        REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW,
        RegQueryValueExW, RegSetValueExW,
    };

    pub struct System;

    const SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const VALUE: &str = "Aere Agents";

    struct Key(HKEY);

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: `self.0` came from RegOpenKeyExW or RegCreateKeyExW and is closed once.
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn win_error(code: WIN32_ERROR) -> io::Error {
        io::Error::from_raw_os_error(code as i32)
    }

    fn open(access: u32) -> io::Result<Option<Key>> {
        let subkey = wide(SUBKEY);
        let mut key: HKEY = ptr::null_mut();
        // SAFETY: `subkey` is a NUL-terminated UTF-16 string and `key` is a valid out pointer.
        let code =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, access, &mut key) };
        match code {
            ERROR_SUCCESS => Ok(Some(Key(key))),
            ERROR_FILE_NOT_FOUND => Ok(None),
            other => Err(win_error(other)),
        }
    }

    fn create(access: u32) -> io::Result<Key> {
        let subkey = wide(SUBKEY);
        let mut key: HKEY = ptr::null_mut();
        let mut disposition: u32 = 0;
        // SAFETY: all pointers are valid for the call; null class and security attributes are allowed.
        let code = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                ptr::null(),
                REG_OPTION_NON_VOLATILE,
                access,
                ptr::null(),
                &mut key,
                &mut disposition,
            )
        };
        if code == ERROR_SUCCESS {
            Ok(Key(key))
        } else {
            Err(win_error(code))
        }
    }

    fn query(key: &Key) -> io::Result<Option<(REG_VALUE_TYPE, Vec<u8>)>> {
        let name = wide(VALUE);
        let mut kind: REG_VALUE_TYPE = 0;
        let mut size: u32 = 0;
        // SAFETY: `key` is open; a null data pointer asks for the size only.
        let mut code = unsafe {
            RegQueryValueExW(
                key.0,
                name.as_ptr(),
                ptr::null(),
                &mut kind,
                ptr::null_mut(),
                &mut size,
            )
        };
        if code == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if code != ERROR_SUCCESS {
            return Err(win_error(code));
        }
        if size == 0 {
            return Ok(Some((kind, Vec::new())));
        }
        let mut data = vec![0u8; size as usize];
        // SAFETY: `data` has `size` bytes; Windows writes at most that many.
        code = unsafe {
            RegQueryValueExW(
                key.0,
                name.as_ptr(),
                ptr::null(),
                &mut kind,
                data.as_mut_ptr(),
                &mut size,
            )
        };
        if code == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if code != ERROR_SUCCESS {
            return Err(win_error(code));
        }
        data.truncate(size as usize);
        Ok(Some((kind, data)))
    }

    fn command_line() -> io::Result<Vec<u8>> {
        let exe = std::env::current_exe()?;
        if !exe.is_absolute() {
            return Err(io::Error::other("the executable path isn't absolute"));
        }
        let mut line: Vec<u16> = Vec::new();
        line.push('"' as u16);
        line.extend(exe.as_os_str().encode_wide());
        line.push('"' as u16);
        line.push(' ' as u16);
        line.extend(BACKGROUND_ARG.encode_utf16());
        let mut bytes = Vec::with_capacity(line.len() * 2 + 2);
        for unit in line.iter().copied().chain(std::iter::once(0)) {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        Ok(bytes)
    }

    fn token(bytes: &[u8]) -> String {
        hex_encode(bytes)
    }

    impl Service for System {
        fn presence(&self) -> io::Result<Presence> {
            let Some(key) = open(KEY_READ)? else {
                return Ok(Presence::Absent);
            };
            Ok(match query(&key)? {
                Some(_) => Presence::Present,
                None => Presence::Absent,
            })
        }

        fn turn_on(&self) -> io::Result<Installed> {
            let access = KEY_READ | KEY_SET_VALUE;
            let key = match open(access)? {
                Some(key) => key,
                None => create(access)?,
            };
            if query(&key)?.is_some() {
                return Ok(Installed::AlreadyThere);
            }
            let bytes = command_line()?;
            let name = wide(VALUE);
            // SAFETY: `bytes` is a valid UTF-16LE REG_SZ buffer of the given length.
            let code = unsafe {
                RegSetValueExW(
                    key.0,
                    name.as_ptr(),
                    0,
                    REG_SZ,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                )
            };
            if code != ERROR_SUCCESS {
                return Err(win_error(code));
            }
            Ok(Installed::Created(token(&bytes)))
        }

        fn turn_off(&self, expected: &str) -> io::Result<Removal> {
            let Some(key) = open(KEY_READ | KEY_SET_VALUE)? else {
                return Ok(Removal::AlreadyGone);
            };
            let Some((kind, bytes)) = query(&key)? else {
                return Ok(Removal::AlreadyGone);
            };
            if kind != REG_SZ || token(&bytes) != expected {
                return Ok(Removal::NotOurs);
            }
            let name = wide(VALUE);
            // SAFETY: `key` is open for delete and `name` is NUL-terminated UTF-16.
            let code = unsafe { RegDeleteValueW(key.0, name.as_ptr()) };
            match code {
                ERROR_SUCCESS => Ok(Removal::Removed),
                ERROR_FILE_NOT_FOUND => Ok(Removal::AlreadyGone),
                other => Err(win_error(other)),
            }
        }
    }
}

#[cfg(any(
    all(target_os = "macos", test),
    not(any(target_os = "macos", target_os = "linux", target_os = "windows"))
))]
mod system {
    use super::{Installed, Presence, Removal, Service};
    use std::io;

    pub struct System;

    impl Service for System {
        fn presence(&self) -> io::Result<Presence> {
            Ok(Presence::Absent)
        }

        fn turn_on(&self) -> io::Result<Installed> {
            Ok(Installed::AlreadyThere)
        }

        fn turn_off(&self, _token: &str) -> io::Result<Removal> {
            Ok(Removal::AlreadyGone)
        }
    }
}

pub use system::System;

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
            if current == token {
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
        *fake.entry.borrow_mut() = Some("old-entry".into());
        assert!(follow(false, &file, &fake));
        assert_eq!(*fake.calls.borrow(), ["off"]);
        assert_eq!(fake.entry.borrow().as_deref(), Some("old-entry"));
        assert!(marker_at(&file).is_none());
        assert!(wanted(true, true));
        assert!(!wanted(false, true));
    }
}
