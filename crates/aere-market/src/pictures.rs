//! The plugins' own pictures, as their marketplaces show them. Codex has them as files, Antigravity on the server its marketplace is on;
//! Claude Code's marketplace has none, so its plugins have the picture another marketplace has for the same one.
//!
//! One from the web is kept in a folder of its own, so a project's plugins have theirs without asking for them again. Nothing here draws
//! them: whoever does takes them for what they are, a stranger's file.

use crate::catalog::raw;
use crate::web::{Patience, Web, get};
use aere_kit::CODEX_REPO;
use sha2::{Digest as _, Sha256};
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use url::Url;

const MAX_BYTES: u64 = 2 * 1024 * 1024;
const MAX_KEPT: usize = 1_000;

fn is_picture(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    [".png", ".svg"].iter().any(|end| path.ends_with(end))
}

/// On the server Antigravity's marketplace is on, or in OpenAI's public repository of plugins, and nowhere else.
pub(crate) fn is_web(logo: &str) -> bool {
    let is_there = |url: &Url| {
        let host = url.host_str();
        url.scheme() == "https"
            && (host == Some("www.gstatic.com") || url.as_str().starts_with(&raw(CODEX_REPO, "")))
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && is_picture(url.path())
    };
    // (Its address as it would be asked for: nothing in it leads up any more.)
    !logo.contains("..") && Url::parse(logo).is_ok_and(|url| is_there(&url))
}

/// A file on this computer, which Codex names for a marketplace the person added to it.
pub(crate) fn is_file(logo: &str) -> bool {
    Path::new(logo).is_absolute() && is_picture(logo)
}

/// Whether the bytes begin like one of the two kinds there are.
fn is_one(bytes: &[u8]) -> bool {
    let start = &bytes[..bytes.len().min(4096)];
    start.starts_with(b"\x89PNG\r\n\x1a\n") || start.windows(4).any(|word| word == b"<svg")
}

#[derive(Debug)]
pub struct Pictures {
    folder: PathBuf,
}

impl Pictures {
    pub fn new(folder: PathBuf) -> Self {
        Self { folder }
    }

    fn file(&self, logo: &str) -> PathBuf {
        let sum = Sha256::digest(logo.as_bytes());
        let name: String = sum.iter().map(|byte| format!("{byte:02x}")).collect();
        self.folder.join(name)
    }

    /// A PNG or an SVG. `None`: there is none that can be had now. The caller sees to it that `logo` is what a marketplace says.
    pub fn get(&self, logo: &str, web: &dyn Web) -> Option<Vec<u8>> {
        if is_file(logo) {
            return read(Path::new(logo));
        }
        if !is_web(logo) {
            return None;
        }
        let file = self.file(logo);
        if let Some(kept) = read(&file) {
            return Some(kept);
        }
        let mut bytes = Vec::new();
        get(web, logo, MAX_BYTES, &mut bytes, Patience::LONG, &|| false).ok()?;
        if !is_one(&bytes) {
            return None;
        }
        self.keep(&file, &bytes);
        Some(bytes)
    }

    fn keep(&self, file: &Path, bytes: &[u8]) {
        // (Far more than anyone looks at: then it begins anew.)
        if fs::read_dir(&self.folder).is_ok_and(|all| all.count() >= MAX_KEPT) {
            let _ = fs::remove_dir_all(&self.folder);
        }
        let kept = fs::create_dir_all(&self.folder)
            .and_then(|()| loft_config::replace_private(file, bytes));
        if let Err(err) = kept {
            tracing::debug!(%err, "a plugin's picture isn't kept");
        }
    }
}

fn read(file: &Path) -> Option<Vec<u8>> {
    // (Asked before it is opened: a pipe would never end.)
    if !fs::metadata(file).ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    let file = fs::File::open(file).ok()?;
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= MAX_BYTES && is_one(&bytes)).then_some(bytes)
}
