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
        /// Variables with nothing in them to keep to oneself.
        vars: BTreeMap<String, String>,
        /// Where programs are looked for: the person's own `PATH`.
        path: Option<String>,
        /// Where it runs; else in the home folder.
        folder: Option<PathBuf>,
        /// Keys that are in none of `keys`, but in an argument, say.
        secrets: Vec<String>,
    },
    Web {
        url: Url,
        headers: BTreeMap<String, String>,
        /// Keys that are somewhere in the address.
        secrets: Vec<String>,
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
            Self::Web { url, headers, .. } => f
                .debug_struct("Web")
                .field("host", &url.host_str())
                .field("headers", &headers.keys())
                .finish_non_exhaustive(),
        }
    }
}

impl Launch {
    /// What mustn't show in anything the tool says: its keys, and what looks like one among its arguments and in its address.
    pub fn secrets(&self) -> Vec<String> {
        let mut secrets = Vec::new();
        match self {
            Self::Program {
                args,
                keys,
                secrets: more,
                ..
            } => {
                secrets.extend(keys.values().chain(more).cloned());
                let mut is_after_flag = false;
                for arg in args {
                    // ("API_KEY=…", "Authorization: Bearer …")
                    let named = ['=', ':'].iter().find_map(|between| {
                        let (name, value) = arg.split_once(*between)?;
                        names_key(name).then_some(value)
                    });
                    // ("--url=…", "DATABASE_URL=…", or all of it)
                    let value = arg.split_once('=').map(|(_, value)| value);
                    let whole = (!arg.starts_with('-')).then_some(arg.as_str());
                    if let Some(key) = named {
                        secrets.push(key.trim().to_owned());
                    } else if is_after_flag && !arg.starts_with('-') {
                        secrets.push(arg.to_owned());
                    }
                    for value in [value, whole].into_iter().flatten() {
                        if is_random(value) {
                            secrets.push(value.to_owned());
                        } else if let Ok(url) = Url::parse(value) {
                            of_address(&url, &mut secrets);
                        }
                    }
                    is_after_flag = arg.starts_with('-') && !arg.contains('=') && names_key(arg);
                }
            }
            Self::Web {
                url,
                headers,
                secrets: more,
            } => {
                secrets.extend(headers.values().chain(more).cloned());
                of_address(url, &mut secrets);
            }
        }
        secrets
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

/// Whether a flag or a variable of this name holds a key.
fn names_key(name: &str) -> bool {
    let name = name.to_lowercase();
    let words = [
        "key",
        "token",
        "secret",
        "passw",
        "auth",
        "credential",
        "pat",
    ];
    let mut parts = name.split(|c: char| !c.is_ascii_alphanumeric());
    let is_name = name.len() <= 64 && !name.contains(char::is_whitespace);
    is_name
        && (parts.any(|part| {
            words
                .iter()
                .any(|w| part == *w || (w.len() > 3 && part.contains(w)))
        }) || name.ends_with("key"))
}

/// A long word that nobody would type.
fn is_random(word: &str) -> bool {
    let is_one = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+' | '=' | '.');
    let digits = word.chars().filter(char::is_ascii_digit).count();
    word.len() >= 20 && word.chars().all(is_one) && digits >= 3 && !word.contains("..")
}

pub(crate) fn of_address(url: &Url, secrets: &mut Vec<String>) {
    secrets.extend(url.password().map(str::to_owned));
    let name = url.username();
    if url.password().is_none() && (name.len() >= 12 || is_random(name)) {
        secrets.push(name.to_owned());
    }
    let query = url.query().unwrap_or_default().split('&');
    for part in query.filter_map(|part| part.split_once('=')) {
        secrets.push(part.1.to_owned());
    }
    secrets.extend(url.query_pairs().map(|(_, value)| value.into_owned()));
    let folders = url.path_segments().into_iter().flatten();
    secrets.extend(folders.filter(|name| is_random(name)).map(str::to_owned));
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
