//! Log files that stay small: past [`LIMIT`] the file is set aside as
//! `<name>.1`, over the one set aside before, and a new one begun. (A program
//! that writes little to a log shared with others can lose lines: it keeps
//! writing to the file it opened, which others may have set aside twice.)

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// How long a log gets (4 MiB, so at most 8 MiB of each are kept).
const LIMIT: u64 = 4 * 1024 * 1024;

pub struct LogFile {
    path: PathBuf,
    limit: u64,
    file: File,
    len: u64,
}

impl LogFile {
    pub fn open(path: PathBuf) -> io::Result<Self> {
        Self::with_limit(path, LIMIT)
    }

    fn with_limit(path: PathBuf, limit: u64) -> io::Result<Self> {
        let (file, len) = append_to(&path)?;
        Ok(Self {
            path,
            limit,
            file,
            len,
        })
    }

    fn begin_anew(&mut self) -> io::Result<()> {
        // Several agents' bridges write one log: another may have set it
        // aside already, and what it began must not replace that.
        let grown = std::fs::metadata(&self.path).is_ok_and(|m| m.len() >= self.limit);
        if grown {
            let mut aside = self.path.clone().into_os_string();
            aside.push(".1");
            std::fs::rename(&self.path, aside)?;
        }
        (self.file, self.len) = append_to(&self.path)?;
        Ok(())
    }
}

/// The user's alone: a log names their projects and files.
fn append_to(path: &Path) -> io::Result<(File, u64)> {
    let mut options = File::options();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(path)?;
    let meta = file.metadata()?;
    // One from before could be read by others. Not ours to change, it still
    // is a log.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if meta.is_file() && meta.permissions().mode() & 0o077 != 0 {
            let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
        }
    }
    Ok((file, meta.len()))
}

impl Write for LogFile {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        if self.len >= self.limit && self.begin_anew().is_err() {
            // The disk is full or the folder gone: into the old file, and
            // tried again after as much more, not at every line.
            self.len = 0;
        }
        let written = self.file.write(line)?;
        self.len += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_never_grows_past_twice_its_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.log");
        // Two programs with the same log, as agents' bridges are.
        let mut one = LogFile::with_limit(path.clone(), 100).unwrap();
        let mut two = LogFile::with_limit(path.clone(), 100).unwrap();
        let mut last = String::new();
        for i in 0..200 {
            last = format!("line {i:04}\n");
            let log = if i % 3 == 0 { &mut two } else { &mut one };
            log.write_all(last.as_bytes()).unwrap();
            // What was just begun is never set aside by the other.
            if let Ok(aside) = std::fs::metadata(dir.path().join("a.log.1")) {
                assert!(aside.len() >= 100, "line {i}: {}", aside.len());
            }
        }
        let files: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap())
            .collect();
        assert_eq!(files.len(), 2, "{files:?}");
        for file in files {
            // Each writer may add its own limit before it looks again.
            let len = file.metadata().unwrap().len();
            assert!(len <= 220, "{file:?}: {len}");
        }
        let newest = std::fs::read_to_string(&path).unwrap()
            + &std::fs::read_to_string(dir.path().join("a.log.1")).unwrap();
        assert!(newest.contains(&last), "the last line is kept");
    }

    #[test]
    fn an_old_log_that_is_too_long_is_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.log");
        std::fs::write(&path, "x".repeat(500)).unwrap();
        let mut log = LogFile::with_limit(path.clone(), 100).unwrap();
        log.write_all(b"new\n").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new\n");
        let aside = std::fs::metadata(dir.path().join("a.log.1")).unwrap();
        assert_eq!(aside.len(), 500);
    }

    #[cfg(unix)]
    #[test]
    fn a_log_is_the_users_alone() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.log");
        for _ in 0..2 {
            LogFile::open(path.clone()).unwrap();
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0);
            // And one from before that others could read.
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
    }

    #[test]
    fn a_log_that_cannot_be_set_aside_goes_on() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.log");
        std::fs::create_dir_all(dir.path().join("a.log.1/in-the-way")).unwrap();
        let mut log = LogFile::with_limit(path.clone(), 100).unwrap();
        for _ in 0..20 {
            log.write_all(b"a line of 20 letters").unwrap();
        }
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 400);
    }
}
