// Added for Aere Agents.
//! What of the pictures, videos and sounds that an agent names a chat may show, and where they are got from. The app asks for each once it
//! is about to be seen. The rules:
//!
//! - A picture on the web loads by itself only when asking for it tells nobody more than they could have learned already: it is on a big
//!   public host where the picture's owner sees no requests (`address::is_open`); the agent got a page of its site itself and this very
//!   address stood in one; the person let the agent use that site, typed the address in this chat, or pressed it (or another of that
//!   host while it waited). Any other waits for a press.
//! - A file is read by itself only from the chat's folders, its own pictures, temporary folders and where agents put the pictures they make,
//!   or when a finished step of the chat worked with it (`places`). Any other waits for a press.
//! - Of videos and sounds nothing is loaded before they are played.
//!
//! Pictures from the web are kept with the chat's attachments: opened again, it shows them without asking the web, and they go with it.

mod address;
mod format;
mod places;
#[cfg(test)]
mod tests;
mod web;

pub use web::{NoPicture, PictureWeb, WebAnswer};

use crate::sites::{Site, Wanted};
use crate::{Core, CoreResult, internal, lock};
use address::{is_open, is_refused, may_be_asked, most_of, place, site, web_address};
use format::Format;
use loft_protocol::{
    Event, Item, ItemBody, ItemStatus, MediaFound, MediaKind, Thread, ThreadId, ThreadWorkspace,
    ToolKind,
};
use places::Places;
use sha2::Digest as _;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use tokio::sync::Semaphore;
use url::Url;
use web::{Got, Leave};

/// How long a picture from the web may take, and looking for a file.
const LOADING: Duration = Duration::from_secs(25);
const FINDING: Duration = Duration::from_secs(10);
/// How many load at a time, and how many files are looked at.
const AT_ONCE: usize = 4;
/// How many pictures of sites that a chat's agent read are asked for by themselves, all sites together. A page can offer thousands and have
/// the agent choose, and the choice says something too.
const MOST_OF_ALL_SITES: usize = 32;
const MOST_READ: usize = 5_000;
const MOST_WAITING: usize = 500;
/// The biggest an agent puts into its answer itself (`data:`).
const MOST_DATA: usize = 32 * 1024 * 1024;
/// Pictures from the web are kept so long, and at most so many bytes of them.
const KEPT_FOR: Duration = Duration::from_secs(90 * 24 * 60 * 60);
const MOST_KEPT: u64 = 1024 * 1024 * 1024;
const FROM_WEB: &str = "web-";

type Turn = Arc<tokio::sync::Mutex<()>>;

pub(crate) struct ChatMedia {
    desks: Mutex<HashMap<ThreadId, Desk>>,
    /// Those that are looked for, so that one that stands in a chat twice loads once.
    finding: Mutex<HashMap<(ThreadId, String), Turn>>,
    loading: Semaphore,
    looking: Semaphore,
}

/// What the person did about one, as their app says.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Said {
    pub pressed: bool,
    pub typed: bool,
}

impl Default for ChatMedia {
    fn default() -> Self {
        Self {
            desks: Mutex::default(),
            finding: Mutex::default(),
            loading: Semaphore::new(AT_ONCE),
            looking: Semaphore::new(AT_ONCE),
        }
    }
}

/// What is known for one chat, until the engine stops.
#[derive(Default)]
struct Desk {
    /// Addresses the person pressed, and those of the same host that waited in the chat at that moment. One written later waits for a press
    /// of its own: the agent could put anything into it.
    pressed: HashSet<String>,
    waited_with_pressed: HashSet<String>,
    waiting: HashSet<String>,
    allowed_files: HashSet<PathBuf>,
    /// Addresses whose site sends on to where they may not go without a press. Each look would be another request there.
    sent_elsewhere: HashSet<String>,
    /// Those that are gone or no pictures: not asked for again without a press.
    failed: HashMap<String, MediaFound>,
    /// What was asked for by itself, by place.
    asked: HashMap<String, HashSet<String>>,
    asked_of_sites: usize,
    /// Sites the agent got pages of with its own web tool, and the addresses that stood in them.
    fetched_sites: HashSet<String>,
    read: HashSet<String>,
}

impl Desk {
    /// The person pressed `url`: it shows, and so do others of its host that wait beside it.
    fn allow(&mut self, url: &Url) {
        self.pressed.insert(url.as_str().to_owned());
        let host = address::host(url);
        let is_beside = |other: &String| {
            let other = Url::parse(other).ok();
            other.is_some_and(|other| address::host(&other) == host)
        };
        let others: Vec<_> = self.waiting.extract_if(is_beside).collect();
        self.waited_with_pressed.extend(others);
        // What it asked for by itself there was fine with them.
        if let Some(before) = place(url).and_then(|place| self.asked.remove(&place))
            && !is_open(url)
        {
            self.asked_of_sites = self.asked_of_sites.saturating_sub(before.len());
        }
    }

    /// Whether one more may be asked for by itself; then it counts as asked for.
    fn has_room(&mut self, url: &Url) -> bool {
        let Some(place) = place(url) else {
            return false;
        };
        let (is_open, most) = (is_open(url), most_of(&place));
        let asked = self.asked.entry(place).or_default();
        if asked.contains(url.as_str()) {
            return true;
        }
        if asked.len() >= most || (!is_open && self.asked_of_sites >= MOST_OF_ALL_SITES) {
            return false;
        }
        asked.insert(url.as_str().to_owned());
        if !is_open {
            self.asked_of_sites += 1;
        }
        true
    }

    /// Whether this very address stood in a page the agent got, and it got a page of the address's own site.
    fn was_read(&self, url: &Url) -> bool {
        self.read.contains(url.as_str())
            && site(url).is_some_and(|site| self.fetched_sites.contains(&site))
    }

    /// Whether it may be asked for, and where it may be sent on to. `None`: a press shows it.
    fn leave(
        &mut self,
        url: &Url,
        may_use_site: impl FnOnce() -> bool,
        person_typed: bool,
    ) -> Option<Leave> {
        if self.pressed.contains(url.as_str()) {
            return Some(Leave::Anywhere);
        }
        // (One with a key or a "delete" in it isn't asked for unless the person pressed it.)
        if !may_be_asked(url) {
            return None;
        }
        let by_place = if is_open(url) {
            Leave::OpenHosts
        } else {
            Leave::ItsSite
        };
        let leave = if self.waited_with_pressed.contains(url.as_str()) {
            by_place
        } else if may_use_site() {
            Leave::ItsSite
        } else if is_open(url) {
            Leave::OpenHosts
        } else if person_typed {
            Leave::Anywhere
        } else if self.was_read(url) {
            Leave::ItsSite
        } else {
            return None;
        };
        self.has_room(url).then_some(leave)
    }

    /// A step ended. Only a page that the agent got with its own web tool counts: it can ask that site for any address already, so a picture
    /// of it tells the site nothing new. What a shell printed, a script returned, a search listed or a file holds can come from anywhere.
    fn hear_page(&mut self, input: &serde_json::Value, output: &str) {
        let pages = fetched(input);
        if pages.is_empty() || self.read.len() >= MOST_READ {
            return;
        }
        // (Claude Code's answers a question about the page, so the agent has a say in what stands there: then only the very hosts it asked.)
        let hosts: Option<HashSet<String>> =
            has_question(input).then(|| pages.iter().map(address::host).collect());
        let is_fine = |found: &String| {
            hosts.as_ref().is_none_or(|hosts| {
                let host = Url::parse(found).ok().map(|url| address::host(&url));
                host.is_some_and(|host| hosts.contains(&host))
            })
        };
        self.read.extend(address::addresses(output).filter(is_fine));
        self.fetched_sites.extend(pages.iter().filter_map(site));
    }
}

/// The addresses in the input's own fields for them, not those in a question that goes with them.
fn fetched(input: &serde_json::Value) -> Vec<Url> {
    let fields = input.as_object().into_iter().flatten();
    fields
        .filter(|(key, _)| ["url", "urls", "uri"].contains(&key.to_lowercase().as_str()))
        .flat_map(|(_, value)| match value.as_array() {
            Some(all) => all.iter().collect(),
            None => vec![value],
        })
        .filter_map(|value| web_address(value.as_str()?))
        .collect()
}

fn has_question(input: &serde_json::Value) -> bool {
    let mut fields = input.as_object().into_iter().flatten();
    fields.any(|(key, value)| {
        ["prompt", "question", "query", "instructions"].contains(&key.to_lowercase().as_str())
            && value.as_str().is_some_and(|words| !words.is_empty())
    })
}

/// The files that a finished step of the agent's own worked with. (Not what is in its result: a tool's server can name any file there.)
fn worked_with(item: &Item) -> Vec<&str> {
    let ItemBody::ToolCall {
        tool_kind: ToolKind::FileRead | ToolKind::FileChange,
        input,
        is_error: false,
        ..
    } = &item.body
    else {
        return Vec::new();
    };
    if item.status != ItemStatus::Completed {
        return Vec::new();
    }
    let one = ["file_path", "path", "Path", "notebook_path"];
    let one = one.iter().filter_map(|key| input.get(key)?.as_str());
    let many = ["locations", "files"].iter();
    let many = many.filter_map(|key| input.get(key)?.as_array()).flatten();
    one.chain(many.filter_map(|path| path.as_str())).collect()
}

fn hash(bytes: &[u8]) -> String {
    let digest = sha2::Sha256::digest(bytes);
    digest[..16].iter().map(|b| format!("{b:02x}")).collect()
}

/// The picture of a web address, when the chat has it.
fn kept(folder: &Path, name: &str) -> Option<PathBuf> {
    Format::picture_endings()
        .map(|(_, ending)| folder.join(format!("{name}.{ending}")))
        .find(|file| file.is_file())
}

/// Puts `bytes` into the chat's folder, unless they are no picture that can be shown.
fn keep(folder: &Path, name: &str, format: Format, bytes: &[u8]) -> Option<MediaFound> {
    let size = match format.kind() {
        MediaKind::Picture => Some(format::size(format, bytes)?),
        _ => None,
    };
    let file = folder.join(format!("{name}.{}", format.ending()));
    let written = std::fs::create_dir_all(folder)
        .and_then(|()| loft_config::replace_private(&file, bytes))
        .inspect_err(|err| tracing::warn!(%err, "a chat's picture couldn't be kept"));
    written.ok()?;
    Some(MediaFound::File {
        path: file.to_string_lossy().into_owned(),
        kind: format.kind(),
        size,
        version: file.metadata().map_or(0, |about| places::version(&about)),
    })
}

/// What an agent put into its answer whole: `data:image/png;base64,…`.
fn of_data(target: &str, folder: &Path) -> Option<MediaFound> {
    use base64::Engine as _;
    let (about, data) = target.get(5..)?.split_once(',')?;
    if data.len() / 4 * 3 > MOST_DATA || !about.to_ascii_lowercase().ends_with(";base64") {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD.decode(data);
    let bytes = bytes.ok()?;
    let format = Format::of_bytes(&bytes).or_else(|| Format::of_mime(about))?;
    let is_shown = format.is_shown();
    is_shown.then(|| keep(folder, &hash(&bytes), format, &bytes))?
}

/// Pictures from the web that were kept too long go, and the oldest while all are too much together.
fn tidy(attachments: &Path, now: SystemTime, most: u64) {
    let folders = std::fs::read_dir(attachments).into_iter().flatten();
    let files = folders
        .flatten()
        .filter(|folder| folder.file_type().is_ok_and(|kind| kind.is_dir()))
        .flat_map(|folder| std::fs::read_dir(folder.path()).into_iter().flatten())
        .flatten()
        .filter(|file| file.file_name().to_string_lossy().starts_with(FROM_WEB));
    let mut all: Vec<_> = files
        .filter_map(|file| {
            let about = file.metadata().ok().filter(|about| about.is_file())?;
            Some((about.modified().ok()?, about.len(), file.path()))
        })
        .collect();
    all.sort();
    let mut total: u64 = all.iter().map(|(_, bytes, _)| bytes).sum();
    for (at, bytes, file) in all {
        let is_old = now.duration_since(at).is_ok_and(|age| age > KEPT_FOR);
        if is_old || total > most {
            let _ = std::fs::remove_file(file);
            total -= bytes;
        }
    }
}

impl ChatMedia {
    /// Hears what agents did, from what is written down of it.
    pub(crate) fn hear<'a>(&self, events: impl Iterator<Item = &'a Event>) {
        for event in events {
            let Event::ItemUpserted { item } = event else {
                continue;
            };
            if let ItemBody::ToolCall {
                tool_kind: ToolKind::WebFetch,
                input,
                output: Some(output),
                is_error: false,
                ..
            } = &item.body
                && item.status == ItemStatus::Completed
            {
                let mut desks = lock(&self.desks);
                let desk = desks.entry(item.thread_id.clone()).or_default();
                desk.hear_page(input, output);
            }
        }
    }

    pub(crate) fn thread_deleted(&self, thread: &ThreadId) {
        lock(&self.desks).remove(thread);
    }
}

impl Core {
    /// What the chat may show for `target`, which its agent named; `pressed`: the person pressed it.
    pub(crate) async fn find_media(
        self: &Arc<Self>,
        thread: &ThreadId,
        target: &str,
        said: Said,
    ) -> CoreResult<MediaFound> {
        let thread = self.load_thread(thread)?;
        let address = web_address(target);
        let key = address.as_ref().map_or(target, Url::as_str).to_owned();
        let key = (thread.id.clone(), key);
        let turn = {
            let mut finding = lock(&self.media.finding);
            // Nobody waits for these any more.
            finding.retain(|_, turn| Arc::strong_count(turn) > 1);
            finding.entry(key).or_default().clone()
        };
        let _turn = turn.lock().await;
        let folder = self.opts().attachments_dir.join(thread.id.as_str());
        let scheme = target.get(..5);
        if scheme.is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:")) {
            let target = target.to_owned();
            let _looking = self.media.looking.acquire().await.map_err(internal)?;
            let found = blocking(move || of_data(&target, &folder)).await?;
            return Ok(found.unwrap_or(MediaFound::Missing));
        }
        match address {
            Some(url) => self.find_on_web(&thread, url, folder, said).await,
            None => self.find_file(thread, target, folder, said.pressed).await,
        }
    }

    async fn find_file(
        self: &Arc<Self>,
        thread: Thread,
        target: &str,
        folder: PathBuf,
        pressed: bool,
    ) -> CoreResult<MediaFound> {
        let (core, target) = (self.clone(), target.to_owned());
        let _looking = self.media.looking.acquire().await.map_err(internal)?;
        let look = blocking(move || -> CoreResult<MediaFound> {
            let project = core.with_store(|s| s.project(&thread.project_id))?;
            let home = core.opts().persons_home.clone();
            let mut folders = vec![folder];
            if !thread.cwd.is_empty() {
                folders.push(thread.cwd.clone().into());
            }
            folders.extend(thread.folder.iter().map(PathBuf::from));
            // (An entry of a workbench is a link to the folder, or a copy of it.)
            if let ThreadWorkspace::Workbench { parts, .. } = &thread.workspace {
                folders.extend(parts.iter().map(|part| PathBuf::from(&part.folder)));
            }
            for added in thread.added_folders() {
                folders.push(PathBuf::from(&added.path));
                folders.extend(crate::chat_folders::place_in(added));
            }
            folders.extend(project.map(|project| PathBuf::from(project.root_path)));
            folders.extend(home.iter().flat_map(|home| places::agents_folders(home)));
            folders.retain(|folder| folder.is_absolute());
            let mut temporary = vec![std::env::temp_dir()];
            if cfg!(unix) {
                temporary.push("/tmp".into());
            }
            let places = Places {
                base: thread.cwd.clone().into(),
                folders,
                temporary,
                home,
            };
            let spelled =
                |target: &str| places::spellings(target, &places.base, places.home.as_deref());
            if pressed {
                let mut desks = lock(&core.media.desks);
                let desk = desks.entry(thread.id.clone()).or_default();
                desk.allowed_files.extend(spelled(&target));
            }
            let mut allowed: HashSet<PathBuf> = {
                let desks = lock(&core.media.desks);
                let desk = desks.get(&thread.id);
                desk.map(|desk| desk.allowed_files.clone())
                    .unwrap_or_default()
            };
            let found = places.find(&target, |path| allowed.contains(path));
            if found != MediaFound::Asks {
                return Ok(found);
            }
            // (Reading what the agent did takes the longest.)
            let items = core.with_store(|s| s.items(&thread.id))?;
            allowed.extend(items.iter().flat_map(worked_with).flat_map(spelled));
            Ok(places.find(&target, |path| allowed.contains(path)))
        });
        match tokio::time::timeout(FINDING, look).await {
            Ok(found) => found?,
            // (A drive that is gone can take for ever.)
            Err(_) => Ok(MediaFound::Offline),
        }
    }

    async fn find_on_web(
        self: &Arc<Self>,
        thread: &Thread,
        url: Url,
        folder: PathBuf,
        said: Said,
    ) -> CoreResult<MediaFound> {
        let address = url.as_str().to_owned();
        let link = || MediaFound::Link {
            address: address.clone(),
        };
        if is_refused(&url) {
            return Ok(link());
        }
        let by_name = Format::of_name(url.path());
        if let Some(kind) = by_name
            .map(Format::kind)
            .filter(|k| *k != MediaKind::Picture)
        {
            return Ok(MediaFound::Web { address, kind });
        }
        let name = format!("{FROM_WEB}{}", hash(address.as_bytes()));
        let here = (folder.clone(), name.clone());
        let found = blocking(move || {
            let file = kept(&here.0, &here.1)?;
            Some(places::found(&file))
        });
        if let Some(found @ MediaFound::File { .. }) = found.await? {
            return Ok(found);
        }
        let leave = {
            let may_use_site = || {
                let site = Site::of(&address).map(Wanted::Site);
                site.is_some_and(|site| self.sites.allows(&thread.id, &site))
            };
            // (In a project other agents write to a chat, too, and the message box can hold their words.)
            let person_typed = said.typed && self.is_persons_own(thread)?;
            let mut desks = lock(&self.media.desks);
            let desk = desks.entry(thread.id.clone()).or_default();
            if said.pressed {
                desk.allow(&url);
                desk.failed.remove(&address);
            }
            if let Some(failed) = desk.failed.get(&address) {
                return Ok(failed.clone());
            }
            let is_elsewhere = !said.pressed && desk.sent_elsewhere.contains(&address);
            let leave = (!is_elsewhere)
                .then(|| desk.leave(&url, may_use_site, person_typed))
                .flatten();
            if leave.is_none() && desk.waiting.len() < MOST_WAITING {
                desk.waiting.insert(address.clone());
            }
            leave
        };
        let Some(leave) = leave else {
            return Ok(MediaFound::Asks);
        };
        let Some(web) = self.opts().pictures.clone() else {
            return Ok(MediaFound::Offline);
        };
        let _loading = self.media.loading.acquire().await.map_err(internal)?;
        let is_pressed = leave == Leave::Anywhere && self.is_pressed(&thread.id, &address);
        let got = blocking(move || {
            let got = web::fetch(&*web, url, leave, is_pressed, LOADING);
            let Got::Bytes(bytes, mime) = got else {
                return Err(got);
            };
            let format = Format::of_bytes(&bytes).or_else(|| Format::of_mime(&mime));
            let format = format
                .filter(|format| format.is_shown())
                .ok_or(Got::Nothing)?;
            if format.kind() != MediaKind::Picture {
                return Err(Got::Plays(mime));
            }
            keep(&folder, &name, format, &bytes)
                .map(|found| (found, folder))
                .ok_or(Got::Nothing)
        });
        let found = match got.await? {
            Ok((found, folder)) => {
                // Deleted while it loaded: nothing of the chat stays.
                if self.with_store(|s| s.thread(&thread.id))?.is_none() {
                    let _ = blocking(move || std::fs::remove_dir_all(folder)).await;
                    return Ok(MediaFound::Missing);
                }
                found
            }
            // (A video behind an address without an ending.)
            Err(Got::Plays(mime)) => MediaFound::Web {
                address: address.clone(),
                kind: Format::of_mime(&mime).map_or(
                    if mime.starts_with("audio/") {
                        MediaKind::Audio
                    } else {
                        MediaKind::Video
                    },
                    Format::kind,
                ),
            },
            Err(Got::Elsewhere) => {
                let mut desks = lock(&self.media.desks);
                let desk = desks.entry(thread.id.clone()).or_default();
                desk.sent_elsewhere.insert(address.clone());
                desk.waiting.insert(address.clone());
                MediaFound::Asks
            }
            Err(Got::Missing) => MediaFound::Missing,
            Err(Got::Offline) => MediaFound::Offline,
            Err(Got::Nothing | Got::Bytes(..)) => link(),
        };
        if matches!(found, MediaFound::Missing | MediaFound::Link { .. }) {
            let mut desks = lock(&self.media.desks);
            let desk = desks.entry(thread.id.clone()).or_default();
            if desk.failed.len() < MOST_WAITING {
                desk.failed.insert(address, found.clone());
            }
        }
        Ok(found)
    }

    fn is_pressed(&self, thread: &ThreadId, address: &str) -> bool {
        let desks = lock(&self.media.desks);
        let desk = desks.get(thread);
        desk.is_some_and(|desk| desk.pressed.contains(address))
    }

    /// Whether only the person writes to it.
    fn is_persons_own(&self, thread: &Thread) -> CoreResult<bool> {
        let project = self.with_store(|s| s.project(&thread.project_id))?;
        let is_chat = project.is_some_and(|project| self.is_chats(&project));
        Ok(is_chat && thread.parent.is_none())
    }

    /// Once a start: what was kept too long.
    pub(crate) fn tidy_media(&self) {
        let attachments = self.opts().attachments_dir.clone();
        tokio::task::spawn_blocking(move || tidy(&attachments, SystemTime::now(), MOST_KEPT));
    }
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> CoreResult<T> {
    tokio::task::spawn_blocking(work).await.map_err(internal)
}
