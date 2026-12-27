use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io;
use std::os::unix::fs::{
    DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _,
};
use std::path::Path;

use rustix::fs::OFlags;
use rustix::process::geteuid;

/// Everyone but the owner.
const OTHERS: u32 = 0o077;

pub fn make_folder(folder: &Path) -> io::Result<()> {
    match DirBuilder::new().mode(0o700).create(folder) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    // Not `metadata`: a link to a folder isn't one here.
    let is_ours = |found: fs::Metadata| found.is_dir() && found.uid() == geteuid().as_raw();
    if !is_ours(fs::symlink_metadata(folder)?) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    // And another one may stand there by now.
    let opened = private(OpenOptions::new().read(true)).open(folder)?;
    if !is_ours(opened.metadata()?) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    if opened.metadata()?.mode() & OTHERS != 0 {
        opened.set_permissions(Permissions::from_mode(0o700))?;
    }
    close_to_others(&opened)
}

/// Made for this person only, and never through a link. A pipe that somebody put there isn't waited for.
pub fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK;
    options.mode(0o600).custom_flags(flags.bits() as i32)
}

pub fn is_private(file: &File) -> io::Result<bool> {
    let found = file.metadata()?;
    let is_closed = found.mode() & OTHERS == 0 && !access_list::lets_somebody_in(file)?;
    Ok(found.is_file() && found.uid() == geteuid().as_raw() && is_closed)
}

/// A new file has its mode from the start. On a Mac it may have got more from the folder it is in.
pub fn close_to_others(file: &File) -> io::Result<()> {
    access_list::clear(file)
}

/// A file that came or went is so on the disk too.
pub fn settle(folder: &Path) -> io::Result<()> {
    File::open(folder)?.sync_all()
}

/// On Linux the mode says it all: a list can't let in more than its middle digit.
#[cfg(not(target_os = "macos"))]
mod access_list {
    use std::fs::File;
    use std::io;

    pub fn lets_somebody_in(_file: &File) -> io::Result<bool> {
        Ok(false)
    }

    pub fn clear(_file: &File) -> io::Result<()> {
        Ok(())
    }
}

/// A Mac's files may have a list beside the mode (`chmod +a`), which the mode doesn't show, and new ones get it from their folder.
#[cfg(target_os = "macos")]
mod access_list;
