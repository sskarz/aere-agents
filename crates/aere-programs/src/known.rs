//! Which agents there is a program for, and where npm has it.

use crate::{Error, Source, Version, sum_of};
use serde_json::Value;
use std::path::Path;

const NPM: &str = "https://registry.npmjs.org";

/// The kind of computer, by the names Rust has for systems and processors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Computer {
    pub system: &'static str,
    pub processor: &'static str,
    /// Linux with musl and without glibc (Alpine).
    pub is_musl: bool,
    /// An x86 processor from before about 2013, without AVX2.
    pub is_old: bool,
}

impl Computer {
    pub fn here() -> Self {
        Self {
            system: std::env::consts::OS,
            processor: std::env::consts::ARCH,
            is_musl: cfg!(target_os = "linux") && is_musl(Path::new("/")),
            is_old: is_old(),
        }
    }
}

#[cfg(target_arch = "x86_64")]
fn is_old() -> bool {
    !std::arch::is_x86_feature_detected!("avx2")
}

#[cfg(not(target_arch = "x86_64"))]
fn is_old() -> bool {
    false
}

/// By the program that starts programs, which each of the two has its own of.
fn is_musl(root: &Path) -> bool {
    let has = |start: &str| {
        ["lib", "lib64"].iter().any(|dir| {
            let entries = std::fs::read_dir(root.join(dir));
            entries
                .into_iter()
                .flatten()
                .flatten()
                .any(|entry| entry.file_name().to_string_lossy().starts_with(start))
        })
    };
    has("ld-musl-") && !has("ld-linux")
}

/// An agent's program for one kind of computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    /// The package whose newest version counts.
    main: &'static str,
    /// The package with the program for this computer.
    package: String,
    /// What follows the version in that package: Codex has one package for
    /// all computers, and a version of it for each.
    ending: String,
    /// The program in it.
    inside: String,
}

impl Program {
    /// `agent` by the name Aere has for it. `None`: npm has none, or none
    /// for this computer.
    pub fn of(agent: &str, computer: Computer) -> Option<Self> {
        let Computer {
            system,
            processor,
            is_musl,
            is_old,
        } = computer;
        let arch = match processor {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            _ => return None,
        };
        // As Node calls them, which most packages do too.
        let node = match system {
            "linux" => "linux",
            "macos" => "darwin",
            "windows" => "win32",
            _ => return None,
        };
        let exe = if system == "windows" { ".exe" } else { "" };
        let musl = if is_musl { "-musl" } else { "" };
        let program = |main, package: String, inside: String| Self {
            main,
            package,
            ending: String::new(),
            inside: format!("package/{inside}{exe}"),
        };
        Some(match agent {
            "claude" => program(
                "@anthropic-ai/claude-code",
                format!("@anthropic-ai/claude-code-{node}-{arch}{musl}"),
                "claude".into(),
            ),
            "codex" => {
                // One for every Linux: it brings musl with it.
                let kind = match system {
                    "linux" => "unknown-linux-musl",
                    "macos" => "apple-darwin",
                    _ => "pc-windows-msvc",
                };
                let codex = "@openai/codex";
                Self {
                    ending: format!("-{node}-{arch}"),
                    ..program(
                        codex,
                        codex.into(),
                        format!("vendor/{processor}-{kind}/bin/codex"),
                    )
                }
            }
            "opencode" => {
                let system = if system == "windows" { "windows" } else { node };
                let old = if is_old { "-baseline" } else { "" };
                program(
                    "opencode-ai",
                    format!("opencode-{system}-{arch}{old}{musl}"),
                    "bin/opencode".into(),
                )
            }
            "copilot" => {
                let system = if is_musl { "linuxmusl" } else { node };
                program(
                    "@github/copilot",
                    format!("@github/copilot-{system}-{arch}"),
                    "copilot".into(),
                )
            }
            _ => return None,
        })
    }

    /// Where the program is in what is unpacked.
    pub fn inside(&self) -> &Path {
        Path::new(&self.inside)
    }

    /// Where npm says which versions there are.
    pub fn versions(&self) -> String {
        format!("{NPM}/-/package/{}/dist-tags", self.main)
    }

    /// Where npm says what it knows of `version`.
    pub fn about(&self, version: Version) -> String {
        format!("{NPM}/{}/{version}{}", self.package, self.ending)
    }

    /// Where npm has the file.
    pub fn address(&self, version: Version) -> String {
        let package = &self.package;
        let name = package.rsplit('/').next().unwrap_or(package);
        format!("{NPM}/{package}/-/{name}-{version}{}.tgz", self.ending)
    }

    /// The newest version.
    pub(crate) fn newest(&self, source: &dyn Source) -> Result<Version, Error> {
        let says = ask(source, &self.versions())?;
        says.get("latest")
            .and_then(Value::as_str)
            .and_then(Version::parse)
            .ok_or_else(|| Error::Unreachable("npm named no version".into()))
    }

    /// The hash of the file.
    pub(crate) fn sum(&self, version: Version, source: &dyn Source) -> Result<[u8; 64], Error> {
        let says = ask(source, &self.about(version))?;
        says.pointer("/dist/integrity")
            .and_then(Value::as_str)
            .and_then(sum_of)
            .ok_or_else(|| Error::Unreachable("npm said nothing to check it by".into()))
    }
}

fn ask(source: &dyn Source, address: &str) -> Result<Value, Error> {
    let said = source.text(address).map_err(Error::Unreachable)?;
    serde_json::from_str(&said).map_err(|_| Error::Unreachable("npm's answer made no sense".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_linux_with_musl_alone_is_told_from_the_others() {
        let system = |files: &[&str]| {
            let root = tempfile::tempdir().unwrap();
            for file in files {
                let file = root.path().join(file);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, "").unwrap();
            }
            is_musl(root.path())
        };
        assert!(system(&["lib/ld-musl-x86_64.so.1"]));
        // Debian with musl beside its own.
        assert!(!system(&[
            "lib/ld-musl-x86_64.so.1",
            "lib64/ld-linux-x86-64.so.2"
        ]));
        assert!(!system(&[
            "lib/ld-musl-aarch64.so.1",
            "lib/ld-linux-aarch64.so.1"
        ]));
        assert!(!system(&[]));
    }
}
