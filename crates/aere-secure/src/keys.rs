use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};

use aere_wire::Id;
use zeroize::Zeroizing;

use crate::identity::{GrantStamp, Identity};
use crate::ssh::SshKey;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as system;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as system;

const IDENTITY: &str = "identity";
const GRANTS: &str = "grants";

/// The file of the SSH key for reaching the machine with this id.
fn ssh_file(machine: Id) -> String {
    format!("ssh-{machine}").to_ascii_lowercase()
}

/// What is wrong with a key. Never what is in it.
#[derive(Debug, thiserror::Error)]
pub enum KeyProblem {
    #[error("{} isn't this person's alone", .0.display())]
    OpenToOthers(PathBuf),
    #[error("{} isn't a key", .0.display())]
    NotAKey(PathBuf),
    #[error("{}: {error}", path.display())]
    System { path: PathBuf, error: io::Error },
}

/// This machine's secrets: one file each, in a folder of their own, and only the person can read either. A program that runs as the
/// person can too: this keeps other accounts out.
///
/// The folder it is in has to be the person's own: whoever may write there can put another one in its place.
///
/// It waits for the disk, so not on a thread that must not wait. Several programs may use the same folder.
pub struct KeyStore {
    folder: PathBuf,
}

impl KeyStore {
    /// Makes the folder if there is none. One that isn't the person's own, or a link to another, is refused. One that others may read is
    /// closed to them, but on Windows refused too.
    pub fn open(folder: impl AsRef<Path>) -> Result<Self, KeyProblem> {
        // Without a "/" at its end, with which a link is followed.
        let folder: PathBuf = folder.as_ref().components().collect();
        let in_folder = |error| problem(&folder, error);
        if let Some(parent) = folder.parent() {
            fs::create_dir_all(parent).map_err(in_folder)?;
        }
        system::make_folder(&folder).map_err(in_folder)?;
        Ok(Self { folder })
    }

    /// This machine's key, made the first time. A file that is there and can't be used is an error and never replaced: the person's other
    /// machines know this one by the old key.
    pub fn identity(&self) -> Result<Identity, KeyProblem> {
        let _lock = self.lock()?;
        if let Some(secret) = self.read(IDENTITY)? {
            return Ok(Identity::from_secret(&secret));
        }
        let made = Identity::new();
        self.write(IDENTITY, &made.secret())?;
        Ok(made)
    }

    /// For [`crate::Gate::read_grants`]. `None`: no device may anything yet.
    pub fn grant_stamp(&self) -> Result<Option<GrantStamp>, KeyProblem> {
        Ok(self.read(GRANTS)?.map(GrantStamp::from_secret))
    }

    /// Before the list of devices that is signed with it. Whole or not at all, as [`Self::save_ssh_key`].
    pub fn save_grant_stamp(&self, stamp: &GrantStamp) -> Result<(), KeyProblem> {
        let _lock = self.lock()?;
        self.write(GRANTS, stamp.secret())
    }

    /// `None`: there is none.
    pub fn ssh_key(&self, machine: Id) -> Result<Option<SshKey>, KeyProblem> {
        let secret = self.read(&ssh_file(machine))?;
        Ok(secret.map(|secret| SshKey::from_secret(&secret)))
    }

    /// Whole or not at all: a full disk or a crash leaves the one from before.
    pub fn save_ssh_key(&self, machine: Id, key: &SshKey) -> Result<(), KeyProblem> {
        let _lock = self.lock()?;
        self.write(&ssh_file(machine), &key.secret())
    }

    /// Fine if there is none.
    pub fn remove_ssh_key(&self, machine: Id) -> Result<(), KeyProblem> {
        let _lock = self.lock()?;
        let name = ssh_file(machine);
        for path in [self.path(&name), self.new_path(&name)] {
            match fs::remove_file(&path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    return Err(problem(&path, error));
                }
                _ => {}
            }
        }
        system::settle(&self.folder).map_err(|error| problem(&self.folder, error))
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.join(name)
    }

    /// Where it is written before it takes the other's place. Under the lock there is only one of them, so one that a crash left is
    /// written over by the next.
    fn new_path(&self, name: &str) -> PathBuf {
        self.folder.join(name.to_owned() + ".new")
    }

    /// One program at a time writes. The system lets go of it when the file is closed or the program ends, however it ends.
    fn lock(&self) -> Result<File, KeyProblem> {
        let path = self.folder.join("lock");
        let lock = || {
            let file = system::private(OpenOptions::new().write(true).create(true)).open(&path)?;
            // Somebody else's could be held for ever.
            if !system::is_private(&file)? {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            file.lock()?;
            Ok(file)
        };
        lock().map_err(|error| problem(&path, error))
    }

    fn read(&self, name: &str) -> Result<Option<Zeroizing<[u8; 32]>>, KeyProblem> {
        let path = self.path(name);
        let mut file = match system::private(OpenOptions::new().read(true)).open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(problem(&path, error)),
        };
        // What was opened is what is looked at: nobody can put another file there in between.
        if !system::is_private(&file).map_err(|error| problem(&path, error))? {
            return Err(KeyProblem::OpenToOthers(path));
        }
        // One byte more than there may be.
        let mut bytes = Zeroizing::new([0; 33]);
        let mut count = 0;
        while count < bytes.len() {
            match file.read(&mut bytes[count..]) {
                Ok(0) => break,
                Ok(more) => count += more,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(problem(&path, error)),
            }
        }
        match bytes.first_chunk::<32>() {
            Some(secret) if count == 32 => Ok(Some(Zeroizing::new(*secret))),
            _ => Err(KeyProblem::NotAKey(path)),
        }
    }

    fn write(&self, name: &str, secret: &[u8; 32]) -> Result<(), KeyProblem> {
        let (path, new) = (self.path(name), self.new_path(name));
        let write = || {
            match fs::remove_file(&new) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            let options = &mut OpenOptions::new();
            let mut file = system::private(options.write(true).create_new(true)).open(&new)?;
            system::close_to_others(&file)?;
            // Before there is anything in it.
            if !system::is_private(&file)? {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            file.write_all(secret)?;
            // On the disk before it takes the other's place.
            file.sync_all()?;
            drop(file);
            fs::rename(&new, &path)?;
            system::settle(&self.folder)
        };
        write().map_err(|error| {
            let _ = fs::remove_file(&new);
            problem(&path, error)
        })
    }
}

fn problem(path: &Path, error: io::Error) -> KeyProblem {
    let path = path.to_owned();
    if error.kind() == io::ErrorKind::PermissionDenied && error.raw_os_error().is_none() {
        return KeyProblem::OpenToOthers(path);
    }
    KeyProblem::System { path, error }
}
