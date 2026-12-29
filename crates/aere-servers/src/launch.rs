//! What is to be started or reached.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use url::Url;

/// A tool with its keys filled in. Never saved, never sent anywhere, and never printed with a key.
#[derive(Clone, PartialEq, Eq)]
pub enum Launch {
    Program {
        command: String,
        args: Vec<String>,
        /// Variables with the tool's keys in them.
        keys: BTreeMap<String, String>,
        /// Where programs are looked for: the person's own `PATH`.
        path: Option<String>,
        /// Where it runs; else in the home folder.
        folder: Option<PathBuf>,
    },
    Web {
        url: Url,
        headers: BTreeMap<String, String>,
    },
}

/// (The arguments may hold a key too, and an address.)
impl fmt::Debug for Launch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Program { command, keys, .. } => f
                .debug_struct("Program")
                .field("command", command)
                .field("keys", &keys.keys())
                .finish_non_exhaustive(),
            Self::Web { url, headers } => f
                .debug_struct("Web")
                .field("host", &url.host_str())
                .field("headers", &headers.keys())
                .finish_non_exhaustive(),
        }
    }
}

impl Launch {
    /// What mustn't show in anything the tool says.
    pub fn secrets(&self) -> Vec<String> {
        match self {
            Self::Program { keys, .. } => keys.values().cloned().collect(),
            Self::Web { headers, .. } => headers.values().cloned().collect(),
        }
    }

    /// Why this can't start on this computer, if that is known before trying.
    pub fn problem(&self) -> Option<String> {
        match self {
            Self::Program { command, path, .. } if program(command, path.as_deref()).is_none() => {
                Some(missing(command))
            }
            _ => None,
        }
    }
}

pub(crate) fn missing(command: &str) -> String {
    let name = command.rsplit(['/', '\\']).next().unwrap_or(command);
    format!("There is no program called {name} on this computer.")
}

/// Where `command` is: itself when it is a whole path, else the first program of that name on `path`. One that is relative to a folder
/// ("./server") is never run: which program that is would depend on the folder.
pub fn program(command: &str, path: Option<&str>) -> Option<PathBuf> {
    let whole = PathBuf::from(command);
    let is_name = !command.contains('/') && !(cfg!(windows) && command.contains('\\'));
    if command.is_empty() || !(whole.is_absolute() || is_name) {
        return None;
    }
    let usual = if cfg!(windows) { "" } else { "/usr/bin:/bin" };
    // (What `PATH` names relative to a folder isn't looked at either.)
    let path = path.unwrap_or(usual).split(loft_config::PATH_SEPARATOR);
    let path: Vec<&str> = path
        .filter(|folder| std::path::Path::new(folder).is_absolute())
        .collect();
    let separator = loft_config::PATH_SEPARATOR.to_string();
    loft_config::which(command, &path.join(&separator))
}
