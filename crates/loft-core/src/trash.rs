// Changed for Aere Agents: new here.
//! The computer's trash, for a skill or a command that the person removes
//! from an agent. What is in there can be put back for as long as Aere runs,
//! except on Windows, where the person takes it out themselves.
//!
//! On Linux it is freedesktop.org's trash: a file goes into `files`, and
//! where it was into `info`. What isn't on the disk of the person's home goes
//! into the trash of its own disk. Nothing is ever copied, or deleted.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

/// Something that is in the trash.
#[derive(Debug)]
pub(crate) struct Trashed {
    /// Where it was.
    was: PathBuf,
    now: PathBuf,
    /// What the trash says of it.
    note: Option<PathBuf>,
}

/// Moves what is at `place` there. A link goes itself, not what it leads to.
/// `None`: it can't be put back from here. `env`: the person's, which may say
/// where their files are.
pub(crate) fn put(place: &Path, env: &HashMap<String, String>) -> io::Result<Option<Trashed>> {
    let gone = || io::Error::new(io::ErrorKind::NotFound, "It isn’t there any more.");
    place.symlink_metadata().map_err(|_| gone())?;
    let moved = system::put(place, env)?;
    Ok(moved.map(|(now, note)| Trashed {
        was: place.to_owned(),
        now,
        note,
    }))
}

/// Puts it back where it was, if nothing else is there by now.
pub(crate) fn put_back(it: &Trashed) -> io::Result<()> {
    let is_free = it.was.symlink_metadata().is_err();
    if !is_free || it.now.symlink_metadata().is_err() {
        return Err(io::ErrorKind::NotFound.into());
    }
    if let Some(folder) = it.was.parent() {
        std::fs::create_dir_all(folder)?;
    }
    rename_to_free(&it.now, &it.was)?;
    if let Some(note) = &it.note {
        _ = std::fs::remove_file(note);
    }
    Ok(())
}

/// Never over something that came there meanwhile, where the system has a way
/// to say so.
fn rename_to_free(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::OsStrExt as _;
        let path = |path: &Path| std::ffi::CString::new(path.as_os_str().as_bytes());
        let (old, new) = (path(from)?, path(to)?);
        let here = libc::AT_FDCWD;
        // SAFETY: both paths end with a zero and outlive the call.
        #[allow(unsafe_code)]
        let done = unsafe {
            libc::renameat2(
                here,
                old.as_ptr(),
                here,
                new.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        let err = io::Error::last_os_error();
        // (Not every disk knows how.)
        if done == 0 || !matches!(err.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS)) {
            return if done == 0 { Ok(()) } else { Err(err) };
        }
    }
    std::fs::rename(from, to)
}

type Moved = Option<(PathBuf, Option<PathBuf>)>;

#[cfg(all(unix, not(target_os = "macos")))]
mod system {
    use super::Moved;
    use std::collections::HashMap;
    use std::io::{self, Write as _};
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
    use std::path::{Path, PathBuf};

    pub(super) fn put(place: &Path, env: &HashMap<String, String>) -> io::Result<Moved> {
        let data = env.get("XDG_DATA_HOME").map(PathBuf::from);
        let data = data.filter(|data| data.is_absolute());
        let home = data.or_else(|| Some(std::env::home_dir()?.join(".local/share")));
        let home = home.ok_or(io::ErrorKind::NotFound)?.join("Trash");
        put_into(place, &home)
    }

    pub(super) fn put_into(place: &Path, home: &Path) -> io::Result<Moved> {
        // (Its folder as it really is; the thing itself may be a link.)
        let folder = loft_config::canonicalize(place.parent().ok_or(io::ErrorKind::NotFound)?)?;
        let place = folder.join(place.file_name().ok_or(io::ErrorKind::NotFound)?);
        match move_to(&place, home, None) {
            Err(err) if err.kind() == io::ErrorKind::CrossesDevices => {}
            done => return done,
        }
        let about = place.symlink_metadata()?;
        let is_same = |folder: &&Path| {
            let on = folder.symlink_metadata();
            on.is_ok_and(|on| on.dev() == about.dev())
        };
        let top = folder.ancestors().take_while(is_same).last();
        let top = top.ok_or(io::ErrorKind::CrossesDevices)?;
        let own = top.join(format!(".Trash-{}", about.uid()));
        move_to(&place, &own, Some(top))
    }

    /// `top`: the disk that trash is of, which its notes leave out.
    fn move_to(place: &Path, trash: &Path, top: Option<&Path>) -> io::Result<Moved> {
        let (files, notes) = (trash.join("files"), trash.join("info"));
        for folder in [trash, &files, &notes] {
            let mut make = std::fs::DirBuilder::new();
            make.recursive(true).mode(0o700).create(folder)?;
            let about = folder.symlink_metadata()?;
            if !about.is_dir() {
                return Err(io::ErrorKind::NotADirectory.into());
            }
            // (Everybody may write to the top of some disks: whoever made it there first could change what is in it.)
            let is_mine = about.uid() == me() && about.mode() & 0o022 == 0;
            if top.is_some() && !is_mine {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
        let path = top.map_or(Ok(place), |top| place.strip_prefix(top));
        let path = path.map_err(io::Error::other)?;
        let day = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S");
        let text = format!("[Trash Info]\nPath={}\nDeletionDate={day}\n", written(path));
        let name = place.file_name().unwrap_or_default().to_string_lossy();
        for number in 1..1000 {
            let called = match number {
                1 => name.to_string(),
                _ => format!("{name}.{number}"),
            };
            let note = notes.join(format!("{called}.trashinfo"));
            // (Whoever makes the note has the name.)
            let mut file = match std::fs::File::create_new(&note) {
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                file => file?,
            };
            let to = files.join(&called);
            if to.symlink_metadata().is_ok() {
                _ = std::fs::remove_file(&note);
                continue;
            }
            let done = file
                .write_all(text.as_bytes())
                .and_then(|()| std::fs::rename(place, &to));
            if let Err(err) = done {
                _ = std::fs::remove_file(&note);
                return Err(err);
            }
            return Ok(Some((to, Some(note))));
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }

    /// This account.
    #[allow(unsafe_code)]
    fn me() -> u32 {
        // SAFETY: geteuid has no preconditions and can't fail.
        unsafe { libc::geteuid() }
    }

    /// As in a web address.
    fn written(path: &Path) -> String {
        let bytes = path.as_os_str().as_bytes().iter();
        let written = bytes.map(|byte| match byte {
            b'/' | b'-' | b'_' | b'.' | b'~' => char::from(*byte).to_string(),
            byte if byte.is_ascii_alphanumeric() => char::from(*byte).to_string(),
            byte => format!("%{byte:02X}"),
        });
        written.collect()
    }
}

#[cfg(target_os = "macos")]
mod system {
    use super::Moved;
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    use std::collections::HashMap;
    use std::io;
    use std::path::{Path, PathBuf};

    pub(super) fn put(place: &Path, _: &HashMap<String, String>) -> io::Result<Moved> {
        let path = place.to_str().ok_or(io::ErrorKind::InvalidFilename)?;
        let mut now = None;
        let url = NSURL::fileURLWithPath(&NSString::from_str(path));
        let files = NSFileManager::defaultManager();
        files
            .trashItemAtURL_resultingItemURL_error(&url, Some(&mut now))
            .map_err(|err| io::Error::other(err.localizedDescription().to_string()))?;
        let now = now.and_then(|now| now.path());
        Ok(now.map(|now| (PathBuf::from(now.to_string()), None)))
    }
}

#[cfg(windows)]
mod system {
    use super::Moved;
    use std::collections::HashMap;
    use std::io;
    use std::os::windows::ffi::OsStrExt as _;
    use std::path::Path;
    use windows_sys::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
        FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW,
    };

    #[allow(unsafe_code)]
    pub(super) fn put(place: &Path, _: &HashMap<String, String>) -> io::Result<Moved> {
        // (A list of paths, which ends with an empty one.)
        let from: Vec<u16> = place.as_os_str().encode_wide().chain([0, 0]).collect();
        let how = FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT;
        let mut ask = SHFILEOPSTRUCTW {
            wFunc: FO_DELETE,
            pFrom: from.as_ptr(),
            // (Rather not at all than deleted for good.)
            fFlags: (how | FOF_WANTNUKEWARNING) as u16,
            ..Default::default()
        };
        // SAFETY: `ask` and the text it points to outlive the call, and the
        // text ends with two zeros, as this function wants its list of paths.
        let said = unsafe { SHFileOperationW(&mut ask) };
        if said != 0 || ask.fAnyOperationsAborted != 0 {
            return Err(io::Error::other("Windows didn’t take it."));
        }
        Ok(None)
    }
}

#[cfg(all(test, unix, not(target_os = "macos")))]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn what_goes_there_comes_back() {
        let home = tempfile::tempdir().unwrap();
        let (skills, trash) = (home.path().join("my skills"), home.path().join("Trash"));
        let make = |text: &str| {
            fs::create_dir_all(skills.join("tidy")).unwrap();
            fs::write(skills.join("tidy/SKILL.md"), text).unwrap();
        };
        let put_one = |name: &str| {
            let was = skills.join(name);
            let (now, note) = system::put_into(&was, &trash).unwrap().unwrap();
            Trashed { was, now, note }
        };
        make("one");
        let one = put_one("tidy");
        assert!(!skills.join("tidy").exists());
        let note = fs::read_to_string(trash.join("info/tidy.trashinfo")).unwrap();
        assert!(note.contains("/my%20skills/tidy\n"), "{note}");

        // Another one of that name has one of its own there.
        make("two");
        let two = put_one("tidy");
        assert_ne!(one.now, two.now);
        put_back(&one).unwrap();
        let text = || fs::read_to_string(skills.join("tidy/SKILL.md")).unwrap();
        assert_eq!(text(), "one");
        assert!(!trash.join("info/tidy.trashinfo").exists());
        // Nothing takes the place of what is there by now.
        put_back(&two).unwrap_err();
        assert_eq!(text(), "one");

        // A link goes, not what it leads to.
        std::os::unix::fs::symlink("tidy", skills.join("linked")).unwrap();
        put_back(&put_one("linked")).unwrap();
        assert_eq!(
            fs::read_link(skills.join("linked")).unwrap(),
            Path::new("tidy")
        );
        assert_eq!(text(), "one");
        put(&skills.join("never"), &HashMap::new()).unwrap_err();
    }
}
