// Changed for Aere Agents: new here.
//! macOS start at login: a per-install LaunchAgent plist, so ownership is the
//! file's identity, with legacy `SMAppService` cleanup for earlier markers.

#![expect(
    unsafe_code,
    reason = "SMAppService legacy cleanup has no safe wrapper among our dependencies"
)]

use super::install_id;
use crate::login::{
    BACKGROUND_ARG, Installed, Presence, Removal, Service, clear_moved, hex_encode, record_moved,
    restore_moved_paths,
};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{class, msg_send};
use objc2_foundation::NSError;
use std::fs::{Metadata, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

pub struct System;

const LABEL_PREFIX: &str = "dev.sanskar.aere-agents.";
const LEGACY_TOKEN: &str = "macos-main-app";
const NOT_REGISTERED: isize = 0;
const ENABLED: isize = 1;
const REQUIRES_APPROVAL: isize = 2;
const NOT_FOUND: isize = 3;

#[link(name = "ServiceManagement", kind = "framework")]
unsafe extern "C" {}

fn agents_dir() -> io::Result<PathBuf> {
    let home = std::env::home_dir()
        .filter(|home| home.is_absolute())
        .ok_or_else(|| io::Error::other("there is no home folder for a launch agent"))?;
    Ok(home.join("Library").join("LaunchAgents"))
}

fn valid_nonce(nonce: &str) -> bool {
    !nonce.is_empty() && nonce.len() <= 64 && nonce.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn plist_path(nonce: &str) -> io::Result<PathBuf> {
    if !valid_nonce(nonce) {
        return Err(io::Error::other("invalid login item id"));
    }
    Ok(agents_dir()?.join(format!("{LABEL_PREFIX}{nonce}.plist")))
}

fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

fn plist_for(exe: &Path, nonce: &str) -> io::Result<String> {
    if !valid_nonce(nonce) {
        return Err(io::Error::other("invalid login item id"));
    }
    if !exe.is_absolute() {
        return Err(io::Error::other("the executable path isn't absolute"));
    }
    let path = exe
        .to_str()
        .filter(|path| !path.is_empty() && !path.chars().any(char::is_control))
        .ok_or_else(|| io::Error::other("the executable path can't be in a launch agent"))?;
    let label = xml_escape(&format!("{LABEL_PREFIX}{nonce}"));
    Ok(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\">\n\
<dict>\n\
  <key>Label</key><string>{label}</string>\n\
  <key>ProgramArguments</key>\n\
  <array>\n\
    <string>{}</string>\n\
    <string>{BACKGROUND_ARG}</string>\n\
    <string>--aere-login={nonce}</string>\n\
  </array>\n\
  <key>RunAtLoad</key><true/>\n\
</dict>\n\
</plist>\n",
        xml_escape(path)
    ))
}

fn new_aside(path: &Path) -> io::Result<PathBuf> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("login-item");
    for _ in 0..8 {
        let aside = path.with_file_name(format!(".{name}.aere-{}", install_id()));
        if std::fs::symlink_metadata(&aside).is_err() {
            return Ok(aside);
        }
    }
    Err(io::Error::other(
        "couldn't reserve a temporary name for the login item",
    ))
}

fn read_regular(path: &Path) -> io::Result<Option<(Metadata, Vec<u8>)>> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let mut handle = match options.open(path) {
        Ok(handle) => handle,
        Err(err)
            if err.kind() == io::ErrorKind::NotFound || err.raw_os_error() == Some(libc::ELOOP) =>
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

fn remove_owned(
    state_file: &Path,
    token: &str,
    path: &Path,
    verify: impl Fn(&Metadata, &[u8]) -> bool,
) -> io::Result<Removal> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if !meta.file_type().is_file() => return Ok(Removal::NotOurs),
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Removal::AlreadyGone),
        Err(err) => return Err(err),
    }
    match read_regular(path)? {
        Some((meta, bytes)) if verify(&meta, &bytes) => {}
        Some(_) => return Ok(Removal::NotOurs),
        None => return Ok(Removal::AlreadyGone),
    }
    let aside = new_aside(path)?;
    record_moved(state_file, token, path, &aside)?;
    match std::fs::rename(path, &aside) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            clear_moved(state_file, token);
            return Ok(Removal::AlreadyGone);
        }
        Err(err) => {
            clear_moved(state_file, token);
            return Err(err);
        }
    }
    let ours = match read_regular(&aside) {
        Ok(Some((meta, bytes))) => verify(&meta, &bytes),
        Ok(None) => false,
        Err(err) => {
            if restore_moved_paths(path, &aside).is_ok() {
                clear_moved(state_file, token);
            }
            return Err(err);
        }
    };
    if !ours {
        return match restore_moved_paths(path, &aside) {
            Ok(()) => {
                clear_moved(state_file, token);
                Ok(Removal::NotOurs)
            }
            Err(err) => Err(io::Error::new(
                err.kind(),
                format!("a foreign login item couldn't be put back: {err}"),
            )),
        };
    }
    let removal = match std::fs::remove_file(&aside) {
        Ok(()) => Ok(Removal::Removed),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Removal::AlreadyGone),
        Err(err) => Err(err),
    };
    if removal.is_ok() {
        clear_moved(state_file, token);
    }
    removal
}

fn main_service() -> io::Result<Retained<AnyObject>> {
    // SAFETY: `SMAppService.mainAppService` exists on macOS 13+ and returns a retained object.
    let service: Option<Retained<AnyObject>> =
        unsafe { msg_send![class!(SMAppService), mainAppService] };
    service.ok_or_else(|| io::Error::other("the login item service isn't available"))
}

fn legacy_status() -> io::Result<isize> {
    let service = main_service()?;
    // SAFETY: `status` returns an integer status for the main app service.
    Ok(unsafe { msg_send![&*service, status] })
}

fn legacy_presence() -> io::Result<Presence> {
    match legacy_status()? {
        NOT_REGISTERED | NOT_FOUND => Ok(Presence::Absent),
        ENABLED | REQUIRES_APPROVAL => Ok(Presence::Present),
        other => Err(io::Error::other(format!(
            "unknown login item status {other}"
        ))),
    }
}

fn legacy_turn_off() -> io::Result<Removal> {
    if legacy_presence()? == Presence::Absent {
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

impl Service for System {
    fn presence(&self) -> io::Result<Presence> {
        let dir = agents_dir()?;
        match std::fs::read_dir(&dir) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry?;
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    if name.starts_with(LABEL_PREFIX) && name.ends_with(".plist") {
                        return Ok(Presence::Present);
                    }
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        legacy_presence()
    }

    fn turn_on(&self, state_file: &Path) -> io::Result<Installed> {
        if self.presence()? == Presence::Present {
            return Ok(Installed::AlreadyThere);
        }
        let exe = std::env::current_exe()?;
        let nonce = install_id();
        let contents = plist_for(&exe, &nonce)?;
        let dir = agents_dir()?;
        std::fs::create_dir_all(&dir)?;
        let file = plist_path(&nonce)?;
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
        let token = format!("agent-v2:{device}:{inode}:{nonce}");
        let written = handle
            .write_all(contents.as_bytes())
            .and_then(|()| handle.sync_all());
        drop(handle);
        if let Err(err) = written {
            if let Err(cleanup) = remove_owned(state_file, &token, &file, |meta, _| {
                meta.dev() == device && meta.ino() == inode
            }) {
                tracing::debug!(%cleanup, "failed login item wasn't removed");
            }
            return Err(err);
        }
        Ok(Installed::Created(token))
    }

    fn turn_off(&self, token: &str, state_file: &Path) -> io::Result<Removal> {
        if token.is_empty() || token == LEGACY_TOKEN {
            return legacy_turn_off();
        }
        if let Some(hex) = token.strip_prefix("macos-v2:") {
            let current = hex_encode(std::env::current_exe()?.as_os_str().as_encoded_bytes());
            if hex != current {
                return Ok(Removal::NotOurs);
            }
            return legacy_turn_off();
        }
        let Some(rest) = token.strip_prefix("agent-v2:") else {
            return Ok(Removal::NotOurs);
        };
        let mut parts = rest.splitn(3, ':');
        let Some(device) = parts.next().and_then(|part| part.parse::<u64>().ok()) else {
            return Ok(Removal::NotOurs);
        };
        let Some(inode) = parts.next().and_then(|part| part.parse::<u64>().ok()) else {
            return Ok(Removal::NotOurs);
        };
        let Some(nonce) = parts.next() else {
            return Ok(Removal::NotOurs);
        };
        if !valid_nonce(nonce) {
            return Ok(Removal::NotOurs);
        }
        let file = plist_path(nonce)?;
        let expected = plist_for(&std::env::current_exe()?, nonce)?;
        remove_owned(state_file, token, &file, |meta, bytes| {
            meta.dev() == device && meta.ino() == inode && bytes == expected.as_bytes()
        })
    }
}

/// Whether the current Apple event says macOS started us at login (legacy
/// `SMAppService` registration). A LaunchAgent starts with `--background`.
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
