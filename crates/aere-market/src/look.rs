//! A plugin's files, from where its marketplace says they are: from GitHub, as one archive of the very commit the marketplace names (or the
//! newest, where it names none); from Google, as the very zip Antigravity's marketplace names; or from a folder on this computer, for a
//! marketplace the person added to Codex. They are read, shown, and kept only when the person presses Add.

use crate::archive::{untar, unzip};
use crate::web::{Patience, Web, get};
use aere_kit::{Contents, Files, MANIFESTS, Market, Offer, Refusal, Source, folded};
use aere_servers::recipe::within;
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use std::collections::BTreeSet;
use std::fmt;
use std::fs::File;
use std::io::{self, BufReader, Seek as _, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use url::Url;

const MAX_ARCHIVE: u64 = 80 * 1024 * 1024;
/// How long the last archive is kept for the next card.
pub const KEPT_FOR: Duration = Duration::from_secs(600);

/// What the person is shown before they add it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    pub files: Files,
    /// What it came from: the commit it really was, when that is known.
    pub source: Source,
    pub contents: Contents,
}

impl Look {
    /// Why it can't be, in a sentence. With `is_stopped` it ends soon after nobody waits for it any more.
    pub fn at(
        offer: &Offer,
        web: &dyn Web,
        archives: &Archives,
        is_stopped: &dyn Fn() -> bool,
    ) -> Result<Self, Refusal> {
        let (mut files, source) = fetched(offer, web, archives, is_stopped)?;
        let contents = Contents::read(&mut files, offer.market.0 == Market::ANTIGRAVITY)?;
        if contents.is_empty() {
            return Err(Refusal(NOTHING.into()));
        }
        Ok(Self {
            files,
            source,
            contents,
        })
    }

    /// The same for an agent that is given the plugin itself ([`Contents::read_whole`]).
    pub fn whole(
        offer: &Offer,
        web: &dyn Web,
        archives: &Archives,
        is_stopped: &dyn Fn() -> bool,
    ) -> Result<Self, Refusal> {
        let (files, source) = fetched(offer, web, archives, is_stopped)?;
        let is_antigravity = offer.market.agent() == Some("antigravity");
        // (One without a manifest of its own has this as its manifest by now.)
        let entry = offer.manifest.as_deref();
        let contents = Contents::read_whole(&files, is_antigravity, entry)?;
        if contents.is_nothing() {
            return Err(Refusal(NOTHING.into()));
        }
        Ok(Self {
            files,
            source,
            contents,
        })
    }
}

const NOTHING: &str = "There is nothing in it that agents can use.";

/// The files of `offer`, and what they came from.
fn fetched(
    offer: &Offer,
    web: &dyn Web,
    archives: &Archives,
    is_stopped: &dyn Fn() -> bool,
) -> Result<(Files, Source), Refusal> {
    let mut source = offer.source.clone();
    let mut files = if let Some(archive) = &source.archive {
        let mut packed = Vec::new();
        let once = Patience::ONCE;
        get(web, archive, MAX_ARCHIVE, &mut packed, once, is_stopped)?;
        if source.version != Some(sum(&packed)) {
            let why = "Its files aren’t the ones its marketplace describes. Try again later.";
            return Err(Refusal(why.into()));
        }
        unzip(&packed)?
    } else if source.repo.is_none() {
        Files::of_folder(Path::new(&source.path))?
    } else {
        let address = address(&source)
            .ok_or_else(|| Refusal("Its marketplace doesn’t say where its files are.".into()))?;
        let archive = archives.get(&address, web, is_stopped)?;
        let mut archive = archive.lock().unwrap_or_else(PoisonError::into_inner);
        archive.rewind().map_err(Refusal::from)?;
        let unpacked = untar(BufReader::new(&*archive), &source.path, is_stopped);
        // (A broken one would be broken for ten minutes.)
        let (files, commit) = unpacked.inspect_err(|_| {
            if !is_stopped() {
                archives.tidy(true);
            }
        })?;
        let really = Source {
            version: commit,
            ..source.clone()
        };
        if really.is_fixed() {
            source = really;
        }
        files
    };
    if let Some(manifest) = &offer.manifest {
        complete(&mut files, manifest)?;
    }
    Ok((files, source))
}

fn sum(bytes: &[u8]) -> String {
    let sum = Sha256::digest(bytes);
    sum.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A plugin with no manifest of its own is what its marketplace says it is. Several of them may share one folder of skills: the others' are
/// taken out, but for what this one names anywhere, which must be shown.
pub(crate) fn complete(files: &mut Files, manifest: &str) -> Result<(), Refusal> {
    let said: Option<Value> = serde_json::from_str(manifest).ok();
    let Some(said) = said.filter(Value::is_object) else {
        return Ok(());
    };
    if files.get(MANIFESTS[0]).is_some() {
        return Ok(());
    }
    files.put(MANIFESTS[0], manifest.into())?;
    const SHARED: &str = "skills";
    let listed = said
        .get(SHARED)
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    let listed = listed.filter_map(|path| within(path.as_str()?, ""));
    let listed: BTreeSet<String> = listed.collect();
    let is_shared = |path: &String| path.starts_with("skills/");
    if listed.contains(SHARED) || !listed.iter().any(is_shared) {
        return Ok(());
    }
    let there: BTreeSet<String> = files
        .below(SHARED)
        .map(|(rest, _)| format!("{SHARED}/{}", rest.split('/').next().unwrap_or(rest)))
        .collect();
    let mut named = Vec::new();
    texts(&said, &mut named);
    for path in there.iter().filter(|path| !is_named(path, &named)) {
        files.take_folder(path);
        files.take(path);
    }
    Ok(())
}

/// Every text in it, as a disk that knows no capitals reads it, and as the path it may be.
fn texts(value: &Value, all: &mut Vec<String>) {
    match value {
        Value::String(text) => {
            all.push(folded(text));
            all.extend(within(text, "").map(|path| folded(&path)));
        }
        Value::Array(values) => values.iter().for_each(|value| texts(value, all)),
        Value::Object(values) => values.values().for_each(|value| texts(value, all)),
        _ => {}
    }
}

/// Whether one of them has this folder in it: "skills/pdf", and not "skills/pdf-forms".
fn is_named(path: &str, texts: &[String]) -> bool {
    let path = folded(path);
    let goes_on = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.');
    texts.iter().any(|text| {
        let mut found = text.match_indices(&path);
        found.any(|(at, _)| !text[at + path.len()..].starts_with(goes_on))
    })
}

/// A repository's archive.
pub(crate) fn address(source: &Source) -> Option<String> {
    let mut url = Url::parse("https://codeload.github.com").ok()?;
    let version = source.version.as_deref().unwrap_or("HEAD");
    url.path_segments_mut()
        .ok()?
        .extend(source.repo.as_deref()?.split('/'))
        .push("tar.gz")
        .extend(version.split('/'));
    Some(url.into())
}

/// The last repository that was downloaded, for the next card from the same one: OpenAI's, with all its plugins, is 31 MB. A file without a
/// name, so nothing is left of it when Aere ends, however it ends.
pub struct Archives {
    /// Where it is while it is kept.
    folder: PathBuf,
    kept: Mutex<Option<Kept>>,
}

struct Kept {
    address: String,
    file: Arc<Mutex<File>>,
    since: Instant,
}

impl fmt::Debug for Archives {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Archives")
    }
}

/// So that a file can't grow past what is asked for, whatever the way to the network lets through.
struct Capped<'a>(&'a File, u64);

impl Write for Capped<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let left = self.1.checked_sub(bytes.len() as u64);
        self.1 = left.ok_or(io::ErrorKind::FileTooLarge)?;
        self.0.write_all(bytes)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Archives {
    pub fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            kept: Mutex::default(),
        }
    }

    fn kept(&self) -> std::sync::MutexGuard<'_, Option<Kept>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn get(
        &self,
        address: &str,
        web: &dyn Web,
        is_stopped: &dyn Fn() -> bool,
    ) -> Result<Arc<Mutex<File>>, Refusal> {
        if let Some(kept) = &*self.kept()
            && kept.address == address
            && kept.since.elapsed() < KEPT_FOR
        {
            return Ok(kept.file.clone());
        }
        std::fs::create_dir_all(&self.folder).map_err(Refusal::from)?;
        let file = tempfile::tempfile_in(&self.folder).map_err(Refusal::from)?;
        let mut into = Capped(&file, MAX_ARCHIVE);
        get(
            web,
            address,
            MAX_ARCHIVE,
            &mut into,
            Patience::ONCE,
            is_stopped,
        )?;
        let file = Arc::new(Mutex::new(file));
        *self.kept() = Some(Kept {
            address: address.to_owned(),
            file: file.clone(),
            since: Instant::now(),
        });
        Ok(file)
    }

    /// Lets go of what is older than ten minutes, or of all of it. How long the rest still has.
    pub fn tidy(&self, is_all: bool) -> Option<Duration> {
        let mut kept = self.kept();
        let left = KEPT_FOR.checked_sub(kept.as_ref()?.since.elapsed());
        let left = left.filter(|left| !left.is_zero() && !is_all);
        if left.is_none() {
            *kept = None;
        }
        left
    }
}
