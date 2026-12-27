//! Whether a Chrome that isn't installed runs on this computer.
//!
//! Chrome keeps each page in a sandbox. On Linux it needs the kernel's
//! unprivileged user namespaces for that, or a program installed by the
//! administrator. Ubuntu, since 23.10, gives those only to programs that were
//! installed where it expects them: Google's own Chrome package is, a copy in
//! the person's folder isn't. Running without the sandbox is no way out.

use std::path::Path;

/// Why a copy won't do here, and Chrome has to be installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The system lets only installed browsers keep pages in a sandbox.
    Sandbox,
    /// Google has no Chrome for this kind of computer.
    NoneMade,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Sandbox => "This system runs only installed browsers safely.",
            Self::NoneMade => "Google has no Chrome for this kind of computer.",
        })
    }
}

/// Why this computer refuses a copy, as far as can be told without one.
/// `proc`: `/proc`.
pub fn refused(proc: &Path) -> Option<Refusal> {
    if crate::Platform::here().is_none() {
        return Some(Refusal::NoneMade);
    }
    let says = |setting: &str, value: &str| {
        std::fs::read_to_string(proc.join("sys").join(setting)).is_ok_and(|v| v.trim() == value)
    };
    (says("kernel/apparmor_restrict_unprivileged_userns", "1")
        || says("kernel/unprivileged_userns_clone", "0")
        || says("user/max_user_namespaces", "0"))
    .then_some(Refusal::Sandbox)
}

/// Why Chrome didn't start, from what it (or the system's loader) wrote.
pub fn why(wrote: &str) -> Option<String> {
    const LOADER: &str = "error while loading shared libraries: ";
    if let Some((_, rest)) = wrote.split_once(LOADER) {
        let library = rest.split(':').next().unwrap_or_default().trim();
        let known = library.len() <= 64
            && library.contains(".so")
            && library
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b));
        return Some(if known {
            format!("This system lacks a part Chrome needs: {library}.")
        } else {
            "This system lacks a part Chrome needs.".into()
        });
    }
    wrote
        .contains("No usable sandbox")
        .then(|| Refusal::Sandbox.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_system_that_keeps_the_sandbox_for_installed_programs_is_known() {
        if crate::Platform::here().is_none() {
            return;
        }
        let proc = tempfile::tempdir().unwrap();
        assert_eq!(refused(proc.path()), None);
        for (setting, fine, refuses) in [
            ("kernel/apparmor_restrict_unprivileged_userns", "0\n", "1\n"),
            ("kernel/unprivileged_userns_clone", "1\n", "0\n"),
            ("user/max_user_namespaces", "63432\n", "0\n"),
        ] {
            let file = proc.path().join("sys").join(setting);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, refuses).unwrap();
            assert_eq!(refused(proc.path()), Some(Refusal::Sandbox), "{setting}");
            std::fs::write(&file, fine).unwrap();
            assert_eq!(refused(proc.path()), None, "{setting}");
        }
    }

    #[test]
    fn what_chrome_wrote_is_said_in_plain_words() {
        let lacks = why(
            "/x/chrome: error while loading shared libraries: libnss3.so: cannot open shared \
             object file: No such file or directory\n",
        );
        assert_eq!(
            lacks.unwrap(),
            "This system lacks a part Chrome needs: libnss3.so."
        );
        let odd = why("error while loading shared libraries: <b>\u{1b}[31m.so</b>: x");
        assert_eq!(odd.unwrap(), "This system lacks a part Chrome needs.");
        let sandbox = why("[7:7:FATAL:zygote_host_impl_linux.cc(132)] No usable sandbox! If …");
        assert_eq!(sandbox.unwrap(), Refusal::Sandbox.to_string());
        assert_eq!(why("[1:1:ERROR:dbus/bus.cc(408)] Failed to connect"), None);
    }
}
