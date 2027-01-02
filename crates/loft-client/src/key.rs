// Added for Aere Agents.
//! The keys that say who is calling on the daemon's local socket
//! (`docs/who-may.md`). The socket itself only says which user of the
//! computer it is, and an agent runs as the same user as the app.
//!
//! - **The app's key**, for the person's own programs: made by the daemon
//!   each time it starts, in a file only the person can read
//!   (`Paths::app_key_file`).
//! - **An agent's key**, for the programs its session starts: in their
//!   environment (`loft_config::SESSION_PASS_ENV`), good until that session
//!   ends.
//!
//! Either is the first message on the connection.

use loft_config::Paths;
use loft_protocol::{ClientMsg, SecretString};
use std::io;
use std::path::Path;
use tokio::io::{AsyncWrite, AsyncWriteExt as _};

/// Longest first message the daemon reads from somebody it doesn't know yet.
pub const MAX_KEY_FRAME_LEN: usize = 1024;

/// The key of the agent's session this program was started in, if it was.
pub fn from_env() -> Option<SecretString> {
    loft_config::env_string("SESSION_PASS").map(SecretString::new)
}

/// Say on a new connection to the daemon of `paths` that this is one of the
/// person's own programs.
///
/// The key is read now that the daemon is reached: it writes its key before
/// it listens, so this is its own and not the one's before it. No key at all
/// means a daemon from before there were any, still running after an update.
/// It is greeted as it knows, so that it can be asked to make way.
pub async fn show_app(stream: &mut (impl AsyncWrite + Unpin), paths: &Paths) -> io::Result<()> {
    match read(paths) {
        Ok(key) => send(stream, &key).await,
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// The app's key, as the running daemon wrote it.
pub fn read(paths: &Paths) -> io::Result<SecretString> {
    use std::io::Read as _;
    let mut key = String::new();
    std::fs::File::open(paths.app_key_file())?
        .take(MAX_KEY_FRAME_LEN as u64)
        .read_to_string(&mut key)?;
    Ok(SecretString::new(key))
}

/// Keep `key` as the app's: whole or not at all, and never readable by
/// anyone but this user, not even for a moment.
pub fn write(paths: &Paths, key: &SecretString) -> io::Result<()> {
    use std::io::Write as _;
    let file = paths.app_key_file();
    let new = file.with_extension("new");
    // Left by a daemon that was stopped half-way.
    match std::fs::remove_file(&new) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    let mut to = create_private(&new)?;
    to.write_all(key.expose().as_bytes())?;
    drop(to);
    std::fs::rename(&new, &file)
}

/// Say who is calling: the first thing on a new connection.
pub async fn send(stream: &mut (impl AsyncWrite + Unpin), key: &SecretString) -> io::Result<()> {
    let mut frame = Vec::with_capacity(128);
    frame.extend_from_slice(&[0u8; 4]);
    serde_json::to_writer(&mut frame, &ClientMsg::Key { key: key.clone() })?;
    let len = u32::try_from(frame.len() - 4).map_err(io::Error::other)?;
    frame[..4].copy_from_slice(&len.to_be_bytes());
    stream.write_all(&frame).await?;
    stream.flush().await
}

/// A new file only this user can read and write. Fails if it is there.
#[cfg(unix)]
fn create_private(path: &Path) -> io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    std::fs::File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

/// A new file only this user, and Windows itself, can read and write,
/// whatever its folder passes on. Fails if it is there.
#[cfg(windows)]
#[allow(unsafe_code)]
fn create_private(path: &Path) -> io::Result<std::fs::File> {
    use std::os::windows::ffi::OsStrExt as _;
    use std::os::windows::io::FromRawHandle as _;
    use windows_sys::Win32::Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows_sys::Win32::Storage::FileSystem::{CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL};

    let me = crate::local::user_sid()
        .ok_or_else(|| io::Error::other("Windows didn't say who this user is"))?;
    // Protected (nothing comes from the folder): this user and the system.
    let rules: Vec<u16> = format!("D:P(A;;FA;;;{me})(A;;FA;;;SY)\0")
        .encode_utf16()
        .collect();
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: both strings end in a zero and outlive the calls; the
    // descriptor is checked before it is used and freed once after; the
    // handle is checked and then owned by the file alone.
    unsafe {
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            rules.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let security = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let handle = CreateFileW(
            path.as_ptr(),
            GENERIC_WRITE,
            0,
            &security,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        );
        let failed = (handle == INVALID_HANDLE_VALUE).then(io::Error::last_os_error);
        LocalFree(descriptor);
        match failed {
            Some(err) => Err(err),
            None => Ok(std::fs::File::from_raw_handle(handle)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> (tempfile::TempDir, Paths) {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().join("home"));
        paths.ensure_dirs().unwrap();
        (dir, paths)
    }

    #[test]
    fn a_key_replaces_the_one_before() {
        let (_dir, paths) = home();
        assert!(read(&paths).is_err());
        write(&paths, &SecretString::new("one")).unwrap();
        write(&paths, &SecretString::new("two")).unwrap();
        assert_eq!(read(&paths).unwrap().expose(), "two");
        // A daemon stopped while it wrote.
        std::fs::write(paths.app_key_file().with_extension("new"), "ha").unwrap();
        write(&paths, &SecretString::new("three")).unwrap();
        assert_eq!(read(&paths).unwrap().expose(), "three");
        assert!(!paths.app_key_file().with_extension("new").exists());
    }

    /// A daemon from before there were keys is greeted as it knows.
    #[tokio::test]
    async fn no_key_is_shown_where_there_is_none() {
        use tokio::io::AsyncReadExt as _;
        let (_dir, paths) = home();
        let shown = async |paths: &Paths| {
            let (mut to, mut from) = tokio::io::duplex(4096);
            show_app(&mut to, paths).await.unwrap();
            drop(to);
            let mut said = Vec::new();
            from.read_to_end(&mut said).await.unwrap();
            said
        };
        assert!(shown(&paths).await.is_empty());
        write(&paths, &SecretString::new("one")).unwrap();
        let said = shown(&paths).await;
        assert_eq!(
            said[..4],
            u32::try_from(said.len() - 4).unwrap().to_be_bytes()
        );
        let ClientMsg::Key { key } = serde_json::from_slice(&said[4..]).unwrap() else {
            panic!()
        };
        assert_eq!(key.expose(), "one");
    }

    #[cfg(unix)]
    #[test]
    fn only_the_person_can_read_the_key() {
        use std::os::unix::fs::PermissionsExt as _;
        let (_dir, paths) = home();
        write(&paths, &SecretString::new("one")).unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&paths.app_key_file()), 0o600);
        assert_eq!(mode(&paths.run_dir()), 0o700);
    }

    /// Windows says itself who may open the file: this user and the system.
    #[cfg(windows)]
    #[test]
    fn only_the_person_can_read_the_key() {
        let (_dir, paths) = home();
        write(&paths, &SecretString::new("one")).unwrap();
        // Accounts by number: their names are in the computer's language.
        let ask = "$acl = Get-Acl -LiteralPath $env:KEY_FILE; $acl.AreAccessRulesProtected; \
                   $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier]) | \
                   ForEach-Object { \"$($_.AccessControlType) $($_.IdentityReference.Value)\" }";
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", ask])
            .env("KEY_FILE", paths.app_key_file())
            // PowerShell 7's, if these tests were started from there: this
            // older one can't load its modules.
            .env_remove("PSModulePath")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        let mut said: Vec<&str> = said.lines().map(str::trim).collect();
        said.sort_unstable();
        let me = format!("Allow {}", crate::local::user_sid().unwrap());
        let mut expected = ["True", "Allow S-1-5-18", &me];
        expected.sort_unstable();
        assert_eq!(said, expected, "{}", String::from_utf8_lossy(&out.stderr));
    }
}
