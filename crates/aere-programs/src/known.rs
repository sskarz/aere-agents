//! Which agents there is a program for, and where npm, or Google, has it.

use crate::{Error, Source, Sum, Version, sum_of};
use serde_json::Value;
use std::path::Path;

const NPM: &str = "https://registry.npmjs.org";

/// Antigravity isn't on npm. Google has each version of it for good at an
/// address of its own, and nothing there says which is the newest: the
/// version and what its files have to be stand here. (It updates itself.)
///
/// The files were fetched from there on 29 December 2026. The two for Macs
/// are those today's Aere sets up, which it has from the list of agents that
/// speak ACP.
const ANTIGRAVITY: &str = "https://storage.googleapis.com/antigravity-public/antigravity-cli";
const ANTIGRAVITY_IS: Version = Version([1, 5, 32]);
const ANTIGRAVITY_BUILD: &str = "6473668667244544";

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
    from: Where,
    /// The program in the folder it is unpacked to.
    inside: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Where {
    Npm {
        /// The package whose newest version counts.
        main: &'static str,
        /// The package with the program for this computer.
        package: String,
        /// What follows the version in that package: Codex has one package
        /// for all computers, and a version of it for each.
        ending: String,
    },
    Google {
        file: &'static str,
        /// Its SHA-256.
        sum: &'static str,
    },
}

/// What is downloaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A package of npm's.
    Package,
    /// Packed, and nothing else beside it.
    One { name: &'static str },
    /// The program itself.
    Bare,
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
        let of_npm = |main, package: String, ending, inside: String| Self {
            from: Where::Npm {
                main,
                package,
                ending,
            },
            inside: format!("package/{inside}{exe}"),
        };
        let program = |main, package, inside| of_npm(main, package, String::new(), inside);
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
                of_npm(
                    codex,
                    codex.into(),
                    format!("-{node}-{arch}"),
                    format!("vendor/{processor}-{kind}/bin/codex"),
                )
            }
            "opencode" => {
                let system = if system == "windows" { "windows" } else { node };
                let old = if is_old { "-baseline" } else { "" };
                // (Its second version, which today's Aere sets up too.
                // `opencode-ai` is the first.)
                program(
                    "@opencode/cli",
                    format!("@opencode/cli-{system}-{arch}{old}{musl}"),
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
            "antigravity" => {
                let (file, sum) = match (system, arch) {
                    ("macos", "arm64") => (
                        "darwin-arm/cli_mac_arm64.tar.gz",
                        "635d63a0ef40890a9f5ed2079278925e3de568ae543e777309ead23b33699c82",
                    ),
                    ("macos", _) => (
                        "darwin-x64/cli_mac_x64.tar.gz",
                        "788ffe1d0044d2b927a3764d51abbc60d2a03cb45882489d4f149dfd473db992",
                    ),
                    // It needs glibc.
                    ("linux", _) if is_musl => return None,
                    ("linux", "arm64") => (
                        "linux-arm/cli_linux_arm64.tar.gz",
                        "81645d3773b58e47a172b714110cc86ac98ff3533d60bd6169b736234817fa32",
                    ),
                    ("linux", _) => (
                        "linux-x64/cli_linux_x64.tar.gz",
                        "e27ebe5049e0dd31d5d7340ac02375e15cacc892e879050343ad2446ffb35a5b",
                    ),
                    ("windows", "arm64") => (
                        "windows-arm/cli_windows_arm64.exe",
                        "04dcd41f2356e2ce9f63b1735ea1f2c325dace717b5c1bbaa5666030db88baa0",
                    ),
                    _ => (
                        "windows-x64/cli_windows_x64.exe",
                        "bf14c83056131bbb96e0c33ce2596483664cfe94cd3702744f1644f41280902a",
                    ),
                };
                Self {
                    from: Where::Google { file, sum },
                    // As everybody calls it, and as it is looked for.
                    inside: format!("agy{exe}"),
                }
            }
            _ => return None,
        })
    }

    /// Where the program is in what is unpacked.
    pub fn inside(&self) -> &Path {
        Path::new(&self.inside)
    }

    pub(crate) fn kind(&self) -> Kind {
        match &self.from {
            Where::Npm { .. } => Kind::Package,
            Where::Google { file, .. } if file.ends_with(".tar.gz") => Kind::One {
                name: "antigravity",
            },
            Where::Google { .. } => Kind::Bare,
        }
    }

    /// Who has it.
    pub(crate) fn whose(&self) -> &'static str {
        match self.from {
            Where::Npm { .. } => "npm",
            Where::Google { .. } => "Google",
        }
    }

    /// Where npm says which versions there are.
    pub fn versions(&self) -> Option<String> {
        match self.from {
            Where::Npm { main, .. } => Some(format!("{NPM}/-/package/{main}/dist-tags")),
            Where::Google { .. } => None,
        }
    }

    /// Where npm says what it knows of `version`.
    pub fn about(&self, version: Version) -> Option<String> {
        match &self.from {
            Where::Npm {
                package, ending, ..
            } => Some(format!("{NPM}/{package}/{version}{ending}")),
            Where::Google { .. } => None,
        }
    }

    /// Where the file is.
    pub fn address(&self, version: Version) -> String {
        match &self.from {
            Where::Npm {
                package, ending, ..
            } => {
                let name = package.rsplit('/').next().unwrap_or(package);
                format!("{NPM}/{package}/-/{name}-{version}{ending}.tgz")
            }
            Where::Google { file, .. } => {
                format!("{ANTIGRAVITY}/{version}-{ANTIGRAVITY_BUILD}/{file}")
            }
        }
    }

    /// The newest version.
    pub(crate) fn newest(&self, source: &dyn Source) -> Result<Version, Error> {
        let Some(address) = self.versions() else {
            return Ok(ANTIGRAVITY_IS);
        };
        let says = ask(source, &address)?;
        says.get("latest")
            .and_then(Value::as_str)
            .and_then(Version::parse)
            .ok_or_else(|| Error::Unreachable("npm named no version".into()))
    }

    /// The hash of the file.
    pub(crate) fn sum(&self, version: Version, source: &dyn Source) -> Result<Sum, Error> {
        let address = match &self.from {
            Where::Google { sum, .. } => return Ok(Sum::Known(sum)),
            Where::Npm { .. } => self.about(version).unwrap_or_default(),
        };
        let says = ask(source, &address)?;
        says.pointer("/dist/integrity")
            .and_then(Value::as_str)
            .and_then(sum_of)
            .map(Sum::Said)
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
