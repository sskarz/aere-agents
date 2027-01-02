// Changed for Aere Agents: new here.
//! The computer's own login item service.

/// Hex of `bytes`, for ownership tokens kept in the marker file.
#[cfg(any(
    all(target_os = "macos", not(test)),
    target_os = "linux",
    target_os = "windows"
))]
fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes.iter().copied() {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// A fresh id for one installed entry, so a replacement can't share its name
/// or nonce.
#[cfg(any(target_os = "linux", target_os = "windows"))]
fn install_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let count = NEXT.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    format!("{:x}{:x}{:x}", std::process::id(), nanos, count)
}

/// Whether macOS opened this app as Aere's login item (an Apple event that is
/// only current while the app is launching). Elsewhere: never.
pub(super) fn launched_at_login() -> bool {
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

    use super::hex_encode;
    use crate::login::{Installed, Presence, Removal, Service};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send};
    use objc2_foundation::NSError;
    use std::io;

    #[link(name = "ServiceManagement", kind = "framework")]
    unsafe extern "C" {}

    pub struct System;

    const LEGACY_TOKEN: &str = "macos-main-app";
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

    /// The app this entry belongs to: its executable path, so a registration
    /// from another copy doesn't match.
    fn app_token() -> io::Result<String> {
        let exe = std::env::current_exe()?;
        let bytes: Vec<u8> = exe.as_os_str().as_encoded_bytes().to_vec();
        Ok(format!("macos-v2:{}", hex_encode(&bytes)))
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
                Ok(Installed::Created(app_token()?))
            } else {
                Err(io::Error::other("macOS refused the login item"))
            }
        }

        fn turn_off(&self, token: &str) -> io::Result<Removal> {
            let is_legacy = token.is_empty() || token == LEGACY_TOKEN;
            if !is_legacy && token != app_token()? {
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
    use super::{hex_encode, install_id};
    use crate::login::{BACKGROUND_ARG, Installed, Presence, Removal, Service};
    use std::fs::{Metadata, OpenOptions};
    use std::io::{self, Read as _, Write as _};
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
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

    fn entry_for(exe: &Path, install: Option<&str>) -> io::Result<String> {
        let argument = exec_argument(exe)?;
        let tag = match install {
            Some(nonce) => format!("X-Aere-Install={nonce}\n"),
            None => String::new(),
        };
        Ok(format!(
            "[Desktop Entry]\nType=Application\nName=Aere Agents\nExec={argument} {BACKGROUND_ARG}\nX-GNOME-Autostart-enabled=true\n{tag}"
        ))
    }

    fn parse_token(token: &str) -> Option<(u64, u64, &str)> {
        let mut parts = token.strip_prefix("v2:")?.splitn(3, ':');
        let device = parts.next()?.parse().ok()?;
        let inode = parts.next()?.parse().ok()?;
        let nonce = parts.next()?;
        (!nonce.is_empty()).then_some((device, inode, nonce))
    }

    fn move_aside(path: &Path) -> io::Result<Option<PathBuf>> {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(FILE_NAME);
        for _ in 0..4 {
            let aside = path.with_file_name(format!(".{name}.aere-{}", install_id()));
            if std::fs::symlink_metadata(&aside).is_ok() {
                continue;
            }
            match std::fs::rename(path, &aside) {
                Ok(()) => return Ok(Some(aside)),
                Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(err) => return Err(err),
            }
        }
        Err(io::Error::other(
            "couldn't reserve a temporary name for the login item",
        ))
    }

    fn restore_aside(aside: &Path, path: &Path) {
        if let Err(err) = std::fs::hard_link(aside, path) {
            tracing::warn!(%err, "login item moved aside wasn't restored");
            return;
        }
        let _ = std::fs::remove_file(aside);
    }

    fn read_regular(path: &Path) -> io::Result<Option<(Metadata, Vec<u8>)>> {
        let mut options = OpenOptions::new();
        options
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        let mut handle = match options.open(path) {
            Ok(handle) => handle,
            Err(err)
                if err.kind() == io::ErrorKind::NotFound
                    || err.raw_os_error() == Some(libc::ELOOP) =>
            {
                return Ok(None);
            }
            Err(err) => return Err(err),
        };
        let meta = handle.metadata()?;
        if !meta.file_type().is_file() {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        handle.read_to_end(&mut bytes)?;
        Ok(Some((meta, bytes)))
    }

    /// Moves the entry aside, verifies it is still the one whose identity and
    /// contents are expected, and only then deletes it. A replacement is put
    /// back where it was.
    fn remove_owned(
        path: &Path,
        verify: impl FnOnce(&Metadata, &[u8]) -> bool,
    ) -> io::Result<Removal> {
        let Some(aside) = move_aside(path)? else {
            return Ok(Removal::AlreadyGone);
        };
        let ours = match read_regular(&aside) {
            Ok(Some((meta, bytes))) => verify(&meta, &bytes),
            Ok(None) => false,
            Err(err) => {
                restore_aside(&aside, path);
                return Err(err);
            }
        };
        if !ours {
            restore_aside(&aside, path);
            return Ok(Removal::NotOurs);
        }
        match std::fs::remove_file(&aside) {
            Ok(()) => Ok(Removal::Removed),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Removal::AlreadyGone),
            Err(err) => Err(err),
        }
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
            let exe = std::env::current_exe()?;
            let nonce = install_id();
            let entry = entry_for(&exe, Some(&nonce))?;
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
            let meta = handle.metadata()?;
            let (device, inode) = (meta.dev(), meta.ino());
            let written = handle
                .write_all(entry.as_bytes())
                .and_then(|()| handle.sync_all());
            drop(handle);
            if let Err(err) = written {
                if let Err(cleanup) =
                    remove_owned(&file, |meta, _| meta.dev() == device && meta.ino() == inode)
                {
                    tracing::debug!(%cleanup, "failed login item wasn't removed");
                }
                return Err(err);
            }
            Ok(Installed::Created(format!("v2:{device}:{inode}:{nonce}")))
        }

        fn turn_off(&self, token: &str) -> io::Result<Removal> {
            let file = autostart_file()?;
            let exe = std::env::current_exe()?;
            if !token.starts_with("v2:") {
                let legacy = entry_for(&exe, None)?;
                let is_legacy_ours = token.is_empty() || token == hex_encode(legacy.as_bytes());
                if !is_legacy_ours {
                    return Ok(Removal::NotOurs);
                }
                return remove_owned(&file, |_, bytes| bytes == legacy.as_bytes());
            }
            let Some((device, inode, nonce)) = parse_token(token) else {
                return Ok(Removal::NotOurs);
            };
            let expected = entry_for(&exe, Some(nonce))?;
            remove_owned(&file, |meta, bytes| {
                meta.dev() == device && meta.ino() == inode && bytes == expected.as_bytes()
            })
        }
    }
}

#[cfg(target_os = "windows")]
mod system {
    #![expect(
        unsafe_code,
        reason = "the Win32 registry API has no safe wrapper among our dependencies"
    )]

    use super::{hex_encode, install_id};
    use crate::login::{BACKGROUND_ARG, Installed, Presence, Removal, Service};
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
    const LEGACY_VALUE: &str = "Aere Agents";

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

    fn query_named(key: &Key, value: &str) -> io::Result<Option<(REG_VALUE_TYPE, Vec<u8>)>> {
        let name = wide(value);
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

    fn command_line(install: Option<&str>) -> io::Result<Vec<u8>> {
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
        if let Some(id) = install {
            line.push(' ' as u16);
            line.extend(format!("--aere-login={id}").encode_utf16());
        }
        let mut bytes = Vec::with_capacity(line.len() * 2 + 2);
        for unit in line.iter().copied().chain(std::iter::once(0)) {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        Ok(bytes)
    }

    fn parse_token(token: &str) -> Option<(&str, &str)> {
        let rest = token.strip_prefix("v2|")?;
        let (value, bytes) = rest.split_once('|')?;
        (!value.is_empty() && !bytes.is_empty()).then_some((value, bytes))
    }

    fn delete_named(key: &Key, value: &str) -> io::Result<Removal> {
        let name = wide(value);
        // SAFETY: `key` is open for delete and `name` is NUL-terminated UTF-16.
        let code = unsafe { RegDeleteValueW(key.0, name.as_ptr()) };
        match code {
            ERROR_SUCCESS => Ok(Removal::Removed),
            ERROR_FILE_NOT_FOUND => Ok(Removal::AlreadyGone),
            other => Err(win_error(other)),
        }
    }

    impl Service for System {
        fn presence(&self) -> io::Result<Presence> {
            let Some(key) = open(KEY_READ)? else {
                return Ok(Presence::Absent);
            };
            Ok(match query_named(&key, LEGACY_VALUE)? {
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
            let id = install_id();
            let value = format!("Aere Agents ({id})");
            if query_named(&key, &value)?.is_some() {
                return Ok(Installed::AlreadyThere);
            }
            let bytes = command_line(Some(&id))?;
            let name = wide(&value);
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
            Ok(Installed::Created(format!(
                "v2|{value}|{}",
                hex_encode(&bytes)
            )))
        }

        fn turn_off(&self, expected: &str) -> io::Result<Removal> {
            let Some(key) = open(KEY_READ | KEY_SET_VALUE)? else {
                return Ok(Removal::AlreadyGone);
            };
            if !expected.starts_with("v2|") {
                let legacy = command_line(None)?;
                if !expected.is_empty() && expected != hex_encode(&legacy) {
                    return Ok(Removal::NotOurs);
                }
                let Some((kind, bytes)) = query_named(&key, LEGACY_VALUE)? else {
                    return Ok(Removal::AlreadyGone);
                };
                if kind != REG_SZ || bytes != legacy {
                    return Ok(Removal::NotOurs);
                }
                return delete_named(&key, LEGACY_VALUE);
            }
            let Some((value, bytes_token)) = parse_token(expected) else {
                return Ok(Removal::NotOurs);
            };
            let Some((kind, bytes)) = query_named(&key, value)? else {
                return Ok(Removal::AlreadyGone);
            };
            if kind != REG_SZ || hex_encode(&bytes) != bytes_token {
                return Ok(Removal::NotOurs);
            }
            delete_named(&key, value)
        }
    }
}

#[cfg(any(
    all(target_os = "macos", test),
    not(any(target_os = "macos", target_os = "linux", target_os = "windows"))
))]
mod system {
    use crate::login::{Installed, Presence, Removal, Service};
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
