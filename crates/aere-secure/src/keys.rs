use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};

use aere_wire::Id;
use zeroize::Zeroizing;

use crate::identity::Identity;
use crate::ssh::SshKey;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as system;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as system;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyName {
    /// This machine's own ([`Identity`]): one for being opened and for opening others.
    Identity,
    /// The SSH key for reaching the machine with this id.
    Ssh(Id),
}

impl KeyName {
    fn file(self) -> String {
        match self {
            Self::Identity => "identity".to_owned(),
            Self::Ssh(machine) => format!("ssh-{machine}").to_ascii_lowercase(),
        }
    }
}

/// What is wrong with a key. Never what is in it.
#[derive(Debug, thiserror::Error)]
pub enum KeyProblem {
    #[error("{} can be read or changed by others", .0.display())]
    OpenToOthers(PathBuf),
    #[error("{} isn't a key", .0.display())]
    NotAKey(PathBuf),
    #[error("{}: {error}", path.display())]
    System { path: PathBuf, error: io::Error },
}

/// This machine's secrets: one file each, in a folder of their own, and only the person can read either. A program that runs as the
/// person can too: this keeps other accounts out.
///
/// It waits for the disk, so not on a thread that must not wait. Several programs may use the same folder.
pub struct KeyStore {
    folder: PathBuf,
}

impl KeyStore {
    /// Makes the folder if there is none. One that isn't the person's own, or a link to another, is refused.
    pub fn open(folder: impl Into<PathBuf>) -> Result<Self, KeyProblem> {
        let folder = folder.into();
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
        if let Some(secret) = self.read(KeyName::Identity)? {
            return Ok(Identity::from_secret(&secret));
        }
        let made = Identity::new();
        self.write(KeyName::Identity, &made.secret())?;
        Ok(made)
    }

    /// `None`: there is none.
    pub fn ssh_key(&self, machine: Id) -> Result<Option<SshKey>, KeyProblem> {
        let secret = self.read(KeyName::Ssh(machine))?;
        Ok(secret.map(|secret| SshKey::from_secret(&secret)))
    }

    /// Whole or not at all: a full disk or a crash leaves the one from before.
    pub fn save_ssh_key(&self, machine: Id, key: &SshKey) -> Result<(), KeyProblem> {
        let _lock = self.lock()?;
        self.write(KeyName::Ssh(machine), &key.secret())
    }

    /// Fine if there is none.
    pub fn remove(&self, name: KeyName) -> Result<(), KeyProblem> {
        let _lock = self.lock()?;
        for path in [self.path(name), self.new_path(name)] {
            match fs::remove_file(&path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    return Err(problem(&path, error));
                }
                _ => {}
            }
        }
        system::settle(&self.folder).map_err(|error| problem(&self.folder, error))
    }

    fn path(&self, name: KeyName) -> PathBuf {
        self.folder.join(name.file())
    }

    /// Where it is written before it takes the other's place. Under the lock there is only one of them, so one that a crash left is
    /// written over by the next.
    fn new_path(&self, name: KeyName) -> PathBuf {
        self.folder.join(name.file() + ".new")
    }

    /// One program at a time writes. The system lets go of it when the file is closed or the program ends, however it ends.
    fn lock(&self) -> Result<File, KeyProblem> {
        let path = self.folder.join("lock");
        let lock = || {
            let file = system::private(OpenOptions::new().write(true).create(true)).open(&path)?;
            file.lock()?;
            Ok(file)
        };
        lock().map_err(|error| problem(&path, error))
    }

    fn read(&self, name: KeyName) -> Result<Option<Zeroizing<[u8; 32]>>, KeyProblem> {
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

    fn write(&self, name: KeyName, secret: &[u8; 32]) -> Result<(), KeyProblem> {
        let (path, new) = (self.path(name), self.new_path(name));
        let write = || {
            match fs::remove_file(&new) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            let options = &mut OpenOptions::new();
            let mut file = system::private(options.write(true).create_new(true)).open(&new)?;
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
