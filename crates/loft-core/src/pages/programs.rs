//! Which browser pages run in: the one the person named, else an installed
//! one, else the one Aere set up (`browser_app.rs`). An installed one that
//! doesn't start (some Linux packages keep it from working for us) gives way
//! to the next.

use super::{chrome, lock};
use aere_chrome::Copies;
use loft_protocol::{ErrorBody, ErrorCode};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Lists the installed browsers, the one to prefer first.
pub type Installed = Arc<dyn Fn() -> Vec<PathBuf> + Send + Sync>;

pub struct Programs {
    installed: Installed,
    copies: Option<Arc<Copies>>,
    /// Installed ones that didn't start, tried last until the daemon ends.
    broken: Mutex<HashSet<PathBuf>>,
}

impl Default for Programs {
    fn default() -> Self {
        Self::new(Arc::new(chrome::installed), None)
    }
}

/// What to try, in order.
pub struct Choice {
    pub programs: Vec<PathBuf>,
    /// The person named it: there is no other.
    pub named: bool,
}

impl Programs {
    pub fn new(installed: Installed, copies: Option<Arc<Copies>>) -> Self {
        Self {
            installed,
            copies,
            broken: Mutex::default(),
        }
    }

    pub fn copies(&self) -> Option<&Arc<Copies>> {
        self.copies.as_ref()
    }

    /// `configured`: what the settings name.
    pub fn choose(&self, configured: Option<&str>) -> Result<Choice, ErrorBody> {
        if let Some(named) = chrome::configured(configured) {
            let program = named.map_err(|reason| ErrorBody::new(ErrorCode::Unsupported, reason))?;
            return Ok(Choice {
                programs: vec![program],
                named: true,
            });
        }
        let copy = self.copies.as_ref().and_then(|copies| copies.current());
        let broken = lock(&self.broken).clone();
        let (last, mut programs): (Vec<_>, Vec<_>) = (self.installed)()
            .into_iter()
            .partition(|program| broken.contains(program));
        programs.extend(copy.map(|copy| copy.program));
        programs.extend(last);
        if programs.is_empty() {
            return Err(none());
        }
        Ok(Choice {
            programs,
            named: false,
        })
    }

    /// The program the next browser starts, as far as is known; one that is
    /// known not to start is none.
    pub fn current(&self, configured: Option<&str>) -> Result<PathBuf, ErrorBody> {
        let choice = self.choose(configured)?;
        let broken = lock(&self.broken);
        choice
            .programs
            .into_iter()
            .find(|program| !broken.contains(program))
            .ok_or_else(none)
    }

    /// Whether it is known not to start.
    pub fn is_broken(&self, program: &Path) -> bool {
        lock(&self.broken).contains(program)
    }

    /// `program` didn't start.
    pub fn broke(&self, program: &Path) {
        lock(&self.broken).insert(program.to_owned());
    }

    /// `program` did.
    pub fn works(&self, program: &Path) {
        lock(&self.broken).remove(program);
    }
}

/// There is none: the app offers to set one up.
pub fn none() -> ErrorBody {
    ErrorBody::new(
        ErrorCode::NoBrowser,
        "There's no browser that works on this computer yet. Set one up in Settings ▸ More ▸ Browser.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use aere_chrome::Platform;

    fn installed(names: &'static [&'static str]) -> Installed {
        Arc::new(move || names.iter().map(PathBuf::from).collect())
    }

    /// A copy that is ready, as `aere-chrome` leaves one.
    fn copy(dir: &Path) -> (Arc<Copies>, PathBuf) {
        let platform = Platform::of("linux", "x86_64").unwrap();
        let program = dir.join("1.2.3.4/chrome-linux64/chrome");
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(&program, "").unwrap();
        std::fs::write(dir.join("1.2.3.4/ready"), "").unwrap();
        (Arc::new(Copies::new(dir, platform)), program)
    }

    #[test]
    fn an_installed_browser_comes_before_the_copy_and_a_broken_one_last() {
        let dir = tempfile::tempdir().unwrap();
        let (copies, copy) = copy(dir.path());
        let programs = Programs::new(installed(&["/a", "/b"]), Some(copies));
        let order = || programs.choose(None).unwrap().programs;
        assert_eq!(order(), [Path::new("/a"), Path::new("/b"), &copy]);
        programs.broke(Path::new("/a"));
        assert_eq!(order(), [Path::new("/b"), &copy, Path::new("/a")]);
        programs.broke(Path::new("/b"));
        assert_eq!(programs.current(None).unwrap(), copy);
        programs.works(Path::new("/a"));
        assert_eq!(programs.current(None).unwrap(), Path::new("/a"));
    }

    #[test]
    fn the_named_one_is_the_only_one() {
        let dir = tempfile::tempdir().unwrap();
        let named = dir.path().join("mine");
        let programs = Programs::new(installed(&["/a"]), None);
        // Not there: an error of its own, not an offer to set one up.
        let err = programs.choose(named.to_str()).err().unwrap();
        assert_eq!(err.code, ErrorCode::Unsupported);
        std::fs::write(&named, "").unwrap();
        let choice = programs.choose(named.to_str()).unwrap();
        assert!(choice.named);
        assert_eq!(choice.programs, [named]);
    }

    #[test]
    fn none_or_only_broken_ones_is_no_browser() {
        let programs = Programs::new(installed(&[]), None);
        let none = |programs: &Programs| programs.current(None).unwrap_err().code;
        assert_eq!(none(&programs), ErrorCode::NoBrowser);
        let programs = Programs::new(installed(&["/a"]), None);
        programs.broke(Path::new("/a"));
        assert_eq!(none(&programs), ErrorCode::NoBrowser);
        // Still tried: it may have been put right.
        assert_eq!(programs.choose(None).unwrap().programs, [Path::new("/a")]);
    }
}
