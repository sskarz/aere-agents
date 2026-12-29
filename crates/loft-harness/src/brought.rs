// Added for Aere Agents.
//! What a project's own files have an agent do by itself.
//!
//! Agents read settings from the folder they work in: tool servers and hooks
//! to start, permissions to take as given. In a terminal an agent asks
//! whether the folder is trusted first. Started by us it doesn't, so the
//! core asks the person, with what the harness finds here.

use serde_json::Value;
use sha2::{Digest as _, Sha256};
use std::collections::HashMap;
use std::io::{ErrorKind, Read as _};
use std::path::{Component, Path, PathBuf, Prefix};

/// One thing a project's file sets up for an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Brought {
    /// The file it stands in, seen from the agent's folder.
    pub file: String,
    /// Its name in there; empty when it is all of the file.
    pub name: String,
    /// What it is, as the file has it; the start of it when it is long.
    pub what: String,
    /// All of it: an answer counts for as long as this stays the same.
    /// `None` when it can't be told whether it did.
    pub whole: Option<String>,
    /// Whether `what` isn't all that it starts or allows.
    pub is_cut: bool,
}

/// What a session does with the files of its project.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ProjectFiles {
    /// They bring nothing that runs or is allowed by itself.
    #[default]
    BringNothing,
    /// The person agreed to what they bring.
    Allowed,
    /// The agent starts without what they bring.
    LeftOut,
}

/// The largest file that is read, and how much of a folder is looked at.
const MOST_BYTES: u64 = 4 * 1024 * 1024;
const MOST_ENTRIES: usize = 20_000;
const MOST_DEEP: usize = 32;
const MOST_LINKS: usize = 40;
/// How much is read for one agent altogether, what a file that is only seen
/// counts, and how many things are brought at most.
const MOST_ALTOGETHER: usize = 16 * 1024 * 1024;
const A_LOOK: usize = 200;
const MOST_THINGS: usize = 1000;
/// How much of one thing the person is shown.
const MOST_SHOWN: usize = 2000;

/// The root of the repository `cwd` is in.
pub fn repository(cwd: &Path) -> Option<&Path> {
    // Git passes over a folder of that name without anything in it.
    let is_root = |dir: &&Path| {
        let git = dir.join(".git");
        git.is_file() || git.join("HEAD").symlink_metadata().is_ok()
    };
    cwd.ancestors().find(is_root)
}

/// `cwd` and the folders above it, up to the repository's; without one all
/// of them.
pub fn folders_up(cwd: &Path) -> Vec<PathBuf> {
    let root = repository(cwd);
    let within = |dir: &&Path| root.is_none_or(|root| dir.starts_with(root));
    let folders = cwd.ancestors().take_while(within);
    folders.map(Path::to_path_buf).collect()
}

/// The checkout that the one with this root was added to by
/// `git worktree add`. More than one when a link on the way leads each
/// program elsewhere; none at all in most repositories, and in submodules.
/// An error when there may be one that can't be told.
fn main_checkouts(root: &Path) -> Result<Vec<PathBuf>, Unclear> {
    let line = |file: &Path| match read(file) {
        Some(Ok(text)) => Ok(Some(text.trim_end_matches(['\r', '\n']).to_owned())),
        Some(Err(_)) => Err(Unclear),
        None => Ok(None),
    };
    let path = |from: &Path, to: &str| {
        // Git never writes these, and each agent takes other ones off.
        let odd = |c: char| c.is_whitespace() || "\u{feff}\u{200b}".contains(c);
        let is_plain = !to.is_empty() && !to.contains(char::is_control);
        let is_plain = is_plain && !to.starts_with(odd) && !to.ends_with(odd);
        let path = from.join(to);
        let is_near = !is_on_another_computer(&path, root);
        (is_plain && is_near).then_some(path).ok_or(Unclear)
    };
    let Some(git) = line(&root.join(".git"))? else {
        return Ok(Vec::new());
    };
    let Some(to) = git.strip_prefix("gitdir: ") else {
        let may_be = git.to_ascii_lowercase().contains("gitdir");
        return if may_be { Err(Unclear) } else { Ok(Vec::new()) };
    };
    let real = loft_config::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let own = path(root, to)?;
    let own = [without_dots(&own), without_dots(&real.join(to)), own];
    let mut mains = Vec::new();
    for own in &own {
        let Some(to) = line(&own.join("commondir"))? else {
            continue;
        };
        let shared = path(own, &to)?;
        let followed = loft_config::canonicalize(&shared).ok();
        for shared in followed.into_iter().chain([without_dots(&shared)]) {
            // One with another name, as of a bare repository, Claude Code
            // takes for the checkout itself.
            let itself = shared.file_name().is_none_or(|name| name != ".git");
            let itself = itself.then_some(&*shared);
            for main in shared.parent().into_iter().chain(itself) {
                // By its real name, so that one is there once.
                let main = loft_config::canonicalize(main).unwrap_or_else(|_| main.to_path_buf());
                if main != real && !mains.contains(&main) {
                    mains.push(main);
                }
            }
        }
    }
    Ok(mains)
}

/// It can't be told where a checkout belongs.
#[derive(Debug)]
struct Unclear;

/// `path` without `.` and `..`, as programs that go by its letters alone
/// see it: one that asks the system goes through a link before the `..`.
fn without_dots(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                plain.pop();
            }
            _ => plain.push(part),
        }
    }
    plain
}

/// Only to look there would sign in to a computer that a file names, on
/// Windows. The one the project itself is on is fine.
fn is_on_another_computer(path: &Path, root: &Path) -> bool {
    let computer = |path: &Path| match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(_) | Prefix::VerbatimDisk(_) => None,
            Prefix::UNC(name, _) | Prefix::VerbatimUNC(name, _) => Some(name.to_ascii_lowercase()),
            _ => Some(prefix.as_os_str().to_ascii_lowercase()),
        },
        _ => None,
    };
    let its = computer(path);
    its.is_some() && its != computer(root)
}

/// `path` as the person knows it, from `cwd`.
fn shown(path: &Path, cwd: &Path) -> String {
    let text = |path: &Path| {
        let text = path.to_string_lossy();
        if cfg!(windows) {
            text.replace('\\', "/")
        } else {
            text.into_owned()
        }
    };
    for (up, dir) in cwd.ancestors().enumerate().take(4) {
        if let Ok(rest) = path.strip_prefix(dir) {
            return "../".repeat(up) + &text(rest);
        }
    }
    text(path)
}

/// Whether a link on the way to `path` leads somewhere else for each
/// program: an agent can find another file there than we do.
fn unclear(path: &Path) -> bool {
    // What is left to walk, the next one last, and whether a link said so.
    let mut left: Vec<(PathBuf, bool)> = Vec::new();
    let walk = |path: &Path, linked: bool, left: &mut Vec<(PathBuf, bool)>| {
        let parts = path.components().rev();
        left.extend(parts.map(|part| (PathBuf::from(part.as_os_str()), linked)));
    };
    walk(path, false, &mut left);
    let (mut at, mut links) = (PathBuf::new(), 0);
    while let Some((part, linked)) = left.pop() {
        match part.to_str() {
            Some(".") => continue,
            Some("..") => {
                at.pop();
                continue;
            }
            _ => at.push(part),
        }
        let own = at.starts_with("/proc") || at == Path::new("/dev/fd");
        if linked && own {
            return true;
        }
        match at.symlink_metadata() {
            Ok(found) if found.is_symlink() => {
                links += 1;
                match std::fs::read_link(&at) {
                    Ok(to) if links <= MOST_LINKS => {
                        at.pop();
                        walk(&to, true, &mut left);
                    }
                    _ => return false,
                }
            }
            Ok(_) => {}
            // A drive or a share of Windows by itself.
            Err(_) if at.file_name().is_none() => {}
            Err(_) => return false,
        }
    }
    false
}

/// Why a file isn't read as text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unread {
    why: String,
    /// What stands for all of it, when that is known.
    whole: Option<String>,
}

impl Unread {
    fn new(why: impl Into<String>) -> Self {
        let why = why.into();
        Self { why, whole: None }
    }
}

fn absent(err: &std::io::Error) -> bool {
    // The second: a file stands where its folder would.
    matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

const ELSEWHERE: &str = "a link that leads elsewhere for each program";

/// The text of a settings file, or why it can't be read; `None` when there
/// is none.
fn read(path: &Path) -> Option<Result<String, Unread>> {
    if unclear(path) {
        return Some(Err(Unread::new(ELSEWHERE)));
    }
    match path.metadata() {
        Ok(found) if found.is_dir() => return None,
        Ok(found) if !found.is_file() => return Some(Err(Unread::new("not a plain file"))),
        Ok(_) => {}
        Err(err) => return (!absent(&err)).then(|| Err(Unread::new(err.to_string()))),
    }
    let mut bytes = Vec::new();
    let read = std::fs::File::open(path)
        .and_then(|file| file.take(MOST_BYTES + 1).read_to_end(&mut bytes));
    Some(match read {
        Ok(_) if bytes.len() as u64 > MOST_BYTES => Err(Unread::new(format!(
            "larger than {} MB, not looked at",
            MOST_BYTES / 1024 / 1024
        ))),
        // An agent may know how to read it, we don't.
        Ok(_) if bytes.contains(&0) || std::str::from_utf8(&bytes).is_err() => Err(Unread {
            why: "not plain text".into(),
            whole: Some(bytes.into_iter().map(char::from).collect()),
        }),
        Ok(_) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Err(err) => Err(Unread::new(err.to_string())),
    })
}

const FILLED_IN: [&str; 2] = ["{env:", "{file:"];

/// As [`from_text`], of a text the agent fills in first: `{env:A}` and
/// `{file:a}` stand for something else, wherever they are. That says the
/// same to all only within a text, so not in one with comments.
fn from_filled_in(text: &str) -> Option<Value> {
    let plain = |c: char| c.is_alphanumeric() || " _-./~\\:".contains(c);
    let clear = FILLED_IN.iter().all(|start| {
        let mut places = text.split(start).skip(1);
        places.all(|rest| {
            rest.split_once('}')
                .is_some_and(|(name, _)| name.chars().all(plain))
        })
    });
    if FILLED_IN.iter().any(|start| text.contains(start)) {
        return serde_json::from_str(text).ok().filter(|_| clear);
    }
    from_text(text)
}

/// JSON with comments or without. `None` when it can't be made sense of.
pub fn from_text(text: &str) -> Option<Value> {
    let strict = serde_json::from_str(text).ok();
    strict.or_else(|| serde_json::from_str(&without_comments(text)?).ok())
}

/// Looks through a folder and those in it, whatever they are called: agents
/// pass none over for its name either.
struct Walk<'a> {
    /// All files when there are none of these.
    extensions: &'a [&'a str],
    files: Vec<PathBuf>,
    looked_at: usize,
    /// Why these may not be all.
    more: Option<&'static str>,
}

impl Walk<'_> {
    /// `within`: the folders `dir` was reached through. Links can lead back
    /// to them. Any other folder is looked into under each of its names: what
    /// a file in it is to an agent can go by that.
    fn folder(&mut self, dir: &Path, within: &mut Vec<PathBuf>) {
        let real = match dir.canonicalize() {
            Ok(real) if !within.contains(&real) => real,
            Ok(_) => return,
            Err(err) if absent(&err) => return,
            Err(_) => {
                self.more = Some("a folder that can't be read");
                return;
            }
        };
        let entries = std::fs::read_dir(dir).and_then(|entries| {
            let paths = entries.take(MOST_ENTRIES).map(|e| Ok(e?.path()));
            paths.collect::<std::io::Result<Vec<PathBuf>>>()
        });
        let Ok(mut entries) = entries else {
            self.more = Some("a folder that can't be read");
            return;
        };
        self.looked_at += entries.len();
        if self.looked_at >= MOST_ENTRIES || within.len() >= MOST_DEEP {
            self.more = Some("more files than are looked at");
            return;
        }
        entries.sort();
        within.push(real);
        for path in entries {
            let there = path.symlink_metadata();
            if there.is_err_and(|err| !absent(&err)) {
                self.more = Some("a file that can't be read");
            } else if path.is_symlink() && unclear(&path) {
                // Its name doesn't say what it will be.
                self.files.push(path);
            } else if path.is_dir() {
                self.folder(&path, within);
            } else if path.exists() && self.wants(&path) {
                self.files.push(path);
            }
        }
        within.pop();
    }

    fn wants(&self, path: &Path) -> bool {
        // The Mac's own, about how a folder is shown.
        if path.file_name().is_some_and(|name| name == ".DS_Store") {
            return false;
        }
        let ends = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let named = |e: &&str| e.eq_ignore_ascii_case(ends);
        self.extensions.is_empty() || self.extensions.iter().any(named)
    }
}

/// The files in `dir` with one of `extensions` (all of them when that is
/// empty), those of folders in it too, in order.
fn files_in<'a>(dir: &Path, extensions: &'a [&'a str]) -> Walk<'a> {
    let mut walk = Walk {
        extensions,
        files: Vec::new(),
        looked_at: 0,
        more: None,
    };
    if unclear(dir) {
        walk.more = Some(ELSEWHERE);
    } else {
        walk.folder(dir, &mut Vec::new());
    }
    walk
}

/// Collects what is brought to an agent that works in `cwd`.
pub struct Finder<'a> {
    cwd: &'a Path,
    /// This checkout's root, and where the main one is when this is another.
    root: Option<&'a Path>,
    mains: Result<Vec<PathBuf>, Unclear>,
    found: Vec<Brought>,
    /// How much more is read.
    left: usize,
    /// There is more than is looked at: that was said, and no more is.
    is_full: bool,
    /// The folder that what is found now goes with, whole.
    goes_with: Option<PathBuf>,
    prints: HashMap<PathBuf, Option<String>>,
    prints_left: usize,
}

impl<'a> Finder<'a> {
    pub fn new(cwd: &'a Path) -> Self {
        let root = repository(cwd);
        Self {
            cwd,
            root,
            mains: root.map_or(Ok(Vec::new()), main_checkouts),
            found: Vec::new(),
            left: MOST_ALTOGETHER,
            is_full: false,
            goes_with: None,
            prints: HashMap::new(),
            prints_left: MOST_ALTOGETHER,
        }
    }

    /// The main checkout's folders that `cwd` and those above it are in this
    /// one, its root last. Some agents take settings from there, too.
    pub fn in_main_checkout(&mut self) -> Vec<PathBuf> {
        let Some(root) = self.root else {
            return Vec::new();
        };
        let Ok(mains) = &self.mains else {
            let what = "may take settings from another folder that can't be told";
            self.push(&root.join(".git"), "", what.into(), None);
            return Vec::new();
        };
        let folders = folders_up(self.cwd);
        let up = folders.iter().filter_map(|dir| dir.strip_prefix(root).ok());
        let up: Vec<&Path> = up.collect();
        let there = |main: &PathBuf| up.iter().map(|dir| main.join(dir)).collect::<Vec<_>>();
        mains.iter().flat_map(there).collect()
    }

    fn spend(&mut self, bytes: usize) {
        self.left = self.left.saturating_sub(bytes);
        if self.left == 0 {
            self.no_more();
        }
    }

    fn no_more(&mut self) {
        if !std::mem::replace(&mut self.is_full, true) {
            self.found.push(Brought {
                file: "everything else".into(),
                name: String::new(),
                what: "more settings than are looked at".into(),
                whole: None,
                is_cut: true,
            });
        }
    }

    /// The text of a settings file, or why it can't be read; `None` when
    /// there is none, or no more is looked at.
    pub fn read(&mut self, path: &Path) -> Option<Result<String, Unread>> {
        if self.is_full {
            return None;
        }
        let size = path.metadata().map_or(0, |found| found.len());
        self.spend(size.min(MOST_BYTES) as usize);
        read(path).filter(|_| !self.is_full)
    }

    /// The JSON of a settings file, with comments or without. `None` when
    /// there is none, or it can't be made sense of.
    pub fn parsed(&mut self, path: &Path) -> Option<Value> {
        from_text(&self.read(path)?.ok()?)
    }

    /// As [`Self::parsed`], for an agent that fills in `{env:A}` and
    /// `{file:a}`.
    pub fn parsed_when_filled_in(&mut self, path: &Path) -> Option<Value> {
        from_filled_in(&self.read(path)?.ok()?)
    }

    pub fn found(self) -> Vec<Brought> {
        self.found
    }

    /// As [`Self::found`], for an agent that fills in `{file:a}`: what the
    /// other file says can change, so a yes to that is for once.
    pub fn found_when_filled_in(mut self) -> Vec<Brought> {
        for brought in &mut self.found {
            // `{fi{env:A}le:a}` is one, too.
            let from_a_file = |text: &String| {
                let mut parts = text.split("{env:");
                let first = parts.next().unwrap_or_default().to_owned();
                let rest =
                    |part: &str| part.split_once('}').map_or("", |(_, rest)| rest).to_owned();
                let without = first + &parts.map(rest).collect::<String>();
                text.contains("{file:") || without.contains("{file:")
            };
            brought.whole = brought.whole.take().filter(|text| !from_a_file(text));
        }
        self.found
    }

    fn add(&mut self, path: &Path, name: &str, whole: String) {
        self.part(path, name, whole.clone(), whole);
    }

    /// `what` is all that `whole` starts or allows.
    fn part(&mut self, path: &Path, name: &str, what: String, whole: String) {
        let (what, is_cut) = match what.char_indices().nth(MOST_SHOWN) {
            Some((end, _)) => {
                let more = what[end..].chars().count();
                let cut = format!("{}… ({more} more characters)", &what[..end]);
                (cut, true)
            }
            None => (what, false),
        };
        self.put(path, name, what, Some(whole), is_cut);
    }

    fn push(&mut self, path: &Path, name: &str, what: String, whole: Option<String>) {
        self.put(path, name, what, whole, true);
    }

    fn put(&mut self, path: &Path, name: &str, what: String, whole: Option<String>, is_cut: bool) {
        if self.is_full || self.found.len() >= MOST_THINGS {
            return self.no_more();
        }
        let whole = whole.and_then(|whole| self.with_its_folder(whole));
        // The same in the main checkout: said once.
        let mut mains = self.mains.iter().flatten();
        let here = mains.find_map(|main| {
            let path = path.strip_prefix(main).ok()?;
            Some(shown(&self.root?.join(path), self.cwd))
        });
        let same = |b: &Brought| Some(&b.file) == here.as_ref() && b.name == name;
        if whole.is_some() && self.found.iter().any(|b| same(b) && b.whole == whole) {
            return;
        }
        self.found.push(Brought {
            file: shown(path, self.cwd),
            name: name.to_owned(),
            what,
            whole,
            is_cut,
        });
    }

    /// All of a file, whatever it says.
    pub fn whole(&mut self, path: &Path) {
        match self.read(path) {
            Some(Ok(text)) if !text.trim().is_empty() => {
                self.add(path, "", text.trim().to_owned());
            }
            Some(Err(unread)) => self.push(path, "", unread.why, unread.whole),
            _ => {}
        }
    }

    /// Hands each file in `dir` with one of `extensions` to `look`.
    pub fn each(&mut self, dir: &Path, extensions: &[&str], look: impl Fn(&mut Self, &Path)) {
        if self.is_full {
            return;
        }
        let walk = files_in(dir, extensions);
        self.spend(walk.looked_at * A_LOOK);
        for file in walk.files {
            look(self, &file);
        }
        if let Some(why) = walk.more {
            self.push(dir, "", why.into(), None);
        }
    }

    /// A program the agent loads: that it does says enough.
    pub fn program(&mut self, path: &Path) {
        if let Some(text) = self.read(path) {
            let whole = text.map_or_else(|unread| unread.whole, Some);
            self.push(path, "", "runs in the agent".into(), whole);
        }
    }

    /// The settings of a file, but not those in `plain`, which start and
    /// allow nothing; the ones in `lists` entry by entry. A file that can't
    /// be made sense of is brought whole: the agent may see more in it.
    pub fn settings(&mut self, path: &Path, plain: &[&str], lists: &[&str]) {
        match self.parsed(path) {
            Some(value) => self.value(path, &value, plain, lists),
            None => self.whole(path),
        }
    }

    /// As [`Self::settings`], of a file that was read already.
    pub fn value(&mut self, path: &Path, value: &Value, plain: &[&str], lists: &[&str]) {
        let Some(settings) = value.as_object() else {
            return self.whole(path);
        };
        for (key, value) in settings {
            let plain = key == "$schema" || plain.contains(&key.as_str());
            if plain || crate::says_nothing(value) {
                continue;
            }
            match value.as_object().filter(|_| lists.contains(&key.as_str())) {
                Some(entries) => {
                    for (name, entry) in entries {
                        self.add(path, name, entry_text(entry));
                    }
                }
                None => self.add(path, key, entry_text(value)),
            }
        }
    }

    /// A Markdown file whose front matter has one of `keys`, but not when all
    /// they do is say no or ask ([`MAY_REFUSE`]). Agents differ in what they
    /// read there, so it is passed over only when each line of it is plain.
    pub fn front_matter(&mut self, path: &Path, keys: &[&str]) {
        let text = match self.read(path) {
            Some(Ok(text)) => text.replace("\r\n", "\n"),
            Some(Err(_)) => return self.whole(path),
            None => return,
        };
        let odd = |c: char| c.is_whitespace() || c.is_control() || "\u{feff}\u{200b}".contains(c);
        let front = text.trim_start_matches(odd).strip_prefix("---");
        let Some(front) = front.filter(|front| !front.starts_with('-')) else {
            return;
        };
        let (opening, front) = front.split_once('\n').unwrap_or((front, ""));
        if !opening.trim_matches([' ', '\t']).is_empty() {
            // `---json`: what follows can be another language, which some
            // agents run.
            return self.add(path, "", text.trim().to_owned());
        }
        let lines = front.split('\n').take_while(|line| *line != "---");
        let lines: Vec<&str> = lines.collect();
        if !keys.is_empty() && !starts_nothing(&lines, keys) {
            // `!` and a command in the text run too, for some agents.
            let runs = text.contains("!`") || text.contains("`!");
            let what = match runs {
                true => text.trim().to_owned(),
                false => lines.join("\n").trim().to_owned(),
            };
            // The text goes with what is allowed: another one is asked about.
            self.part(path, "", what, text);
        }
    }

    /// All of a YAML file, when it has one of `keys` or can't be made sense
    /// of.
    pub fn yaml(&mut self, path: &Path, keys: &[&str]) {
        let Some(Ok(text)) = self.read(path) else {
            return self.whole(path);
        };
        let text = text.replace("\r\n", "\n");
        let lines: Vec<&str> = text.split('\n').collect();
        if !starts_nothing(&lines, keys) {
            self.add(path, "", text.trim().to_owned());
        }
    }

    /// What `look` finds can use any file in `folder`: a yes to it counts
    /// for as long as all of them stay the same.
    pub fn with_all_of(&mut self, folder: &Path, look: impl FnOnce(&mut Self)) {
        let outer = self.goes_with.replace(folder.to_owned());
        look(self);
        self.goes_with = outer;
    }

    /// `whole`, with all it goes with.
    fn with_its_folder(&mut self, whole: String) -> Option<String> {
        let Some(folder) = &self.goes_with else {
            return Some(whole);
        };
        let print = self.prints.entry(folder.clone()).or_insert_with(|| {
            let (bytes, print) = print_of_all(folder, self.prints_left)?;
            self.prints_left -= bytes;
            Some(print)
        });
        Some(format!("{whole}\n{}", print.as_ref()?))
    }
}

/// What tells a folder with all that is in it from one with other names, links
/// or bytes, and how many bytes that is. `None`: more than `most`, or it can't
/// be told.
fn print_of_all(folder: &Path, most: usize) -> Option<(usize, String)> {
    const MOST_FILES: usize = 1000;
    let mut hash = Sha256::new();
    let mut add = |part: &[u8]| {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    };
    let (mut open, mut seen, mut bytes) = (vec![folder.to_owned()], 0, 0);
    while let Some(dir) = open.pop() {
        let entries = std::fs::read_dir(&dir).ok()?;
        let entries: std::io::Result<Vec<_>> = entries.collect();
        let mut entries = entries.ok()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let kind = entry.file_type().ok()?;
            let path = entry.path();
            seen += 1;
            if seen > MOST_FILES {
                return None;
            }
            add(path
                .strip_prefix(folder)
                .ok()?
                .as_os_str()
                .as_encoded_bytes());
            if kind.is_dir() {
                add(b"folder");
                open.push(path);
            } else if kind.is_file() {
                let size = entry.metadata().ok()?.len();
                let left = (most - bytes) as u64;
                if size > left {
                    return None;
                }
                let mut file = std::fs::File::open(&path).ok()?.take(left + 1);
                let mut text = Vec::new();
                file.read_to_end(&mut text).ok()?;
                bytes += text.len();
                if bytes > most {
                    return None;
                }
                add(&text);
            } else {
                // What a link out of here leads to changes without a trace.
                let leads_to = path.canonicalize().ok()?;
                if !leads_to.starts_with(folder.canonicalize().ok()?) {
                    return None;
                }
                add(b"link");
                add(path.read_link().ok()?.as_os_str().as_encoded_bytes());
            }
        }
    }
    Some((bytes, format!("{:x}", hash.finalize())))
}

/// Keys of a front matter that can also say no.
const MAY_REFUSE: [&str; 2] = ["permission", "tools"];

/// Whether each line of a front matter is one all agents read alike, and
/// none gives one of `keys` more than a no or a question.
fn starts_nothing(lines: &[&str], keys: &[&str]) -> bool {
    // Some end a line at these.
    let ends = |c: char| c.is_control() && c != '\t' || "\u{2028}\u{2029}".contains(c);
    if lines.iter().any(|line| line.contains(ends)) {
        return false;
    }
    let same = |a: &str, b: &str| {
        let letters = |key: &str| key.replace(['-', '_'], "").to_ascii_lowercase();
        letters(a) == letters(b)
    };
    // What a line that is set in belongs to.
    enum Under {
        Nothing,
        Key,
        Refusing,
    }
    let mut under = Under::Nothing;
    for line in lines {
        let inner = line.trim_start_matches([' ', '\t']);
        if inner.is_empty() {
            continue;
        }
        if line[..line.len() - inner.len()].contains('\t') {
            // Set in for some, for others not.
            return false;
        }
        if inner.starts_with('#') {
            continue;
        }
        // A list can stand as far left as its key.
        let item = *inner == **line && (inner == "-" || inner.starts_with("- "));
        if inner.len() < line.len() || item {
            let fits = match under {
                Under::Key => true,
                Under::Refusing => entry(inner, true).is_some_and(|(_, value)| refuses(value)),
                Under::Nothing => !inner.contains(':'),
            };
            if !fits {
                return false;
            }
        } else if let Some((key, value)) = entry(line, false) {
            under = Under::Key;
            if keys.iter().any(|k| same(k, key)) {
                if !MAY_REFUSE.iter().any(|k| same(k, key)) || !refuses(value) {
                    return false;
                }
                under = Under::Refusing;
            } else if value.starts_with('!') {
                return false;
            }
        } else {
            // Text that went on without being set in: no key by itself.
            let text = |c: char| c.is_alphanumeric() || "<*".contains(c);
            if !line.starts_with(text) || line.starts_with("<<") || line.contains(':') {
                return false;
            }
            under = Under::Nothing;
        }
    }
    true
}

fn refuses(value: &str) -> bool {
    let words = [
        "", "false", "deny", "ask", "\"deny\"", "\"ask\"", "'deny'", "'ask'",
    ];
    words.contains(&value)
}

/// The key and the value of a line of YAML that can't be read otherwise.
/// `inner`: one below a key, where names can be patterns.
fn entry(line: &str, inner: bool) -> Option<(&str, &str)> {
    let quote = line.chars().next().filter(|c| inner && "\"'".contains(*c));
    let (key, rest) = match quote {
        Some(quote) => line[1..].split_once(quote)?,
        None => line.split_at(line.find(':')?),
    };
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-.".contains(c) || inner && c == '*';
    let fits = match quote {
        Some(_) => !key.contains(['\\', '"', '\'']),
        None => {
            key.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                && key.chars().all(plain)
        }
    };
    let value = rest.strip_prefix(':').filter(|_| fits)?;
    let apart = value.is_empty() || value.starts_with([' ', '\t']);
    apart.then(|| (key, value.trim_matches([' ', '\t'])))
}

/// A server or another entry in a line: the command it runs first.
fn entry_text(entry: &Value) -> String {
    let Some(fields) = entry.as_object() else {
        return match entry {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
    };
    let word = |v: &Value| match v {
        Value::String(s) if !s.is_empty() && !s.contains(|c: char| " \t\n\"'\\".contains(c)) => {
            s.clone()
        }
        other => other.to_string(),
    };
    let mut fields = fields.clone();
    let command = match fields.get("command") {
        Some(Value::String(command)) => {
            let command = command.clone();
            fields.remove("command");
            let mut words = vec![command];
            if let Some(Value::Array(args)) = fields.get("args") {
                words.extend(args.iter().map(word));
                fields.remove("args");
            }
            Some(words.join(" "))
        }
        Some(Value::Array(words)) => {
            let command = words.iter().map(word).collect::<Vec<_>>().join(" ");
            fields.remove("command");
            Some(command)
        }
        _ => None,
    };
    match command {
        Some(command) if fields.is_empty() => command,
        Some(command) => format!("{command} {}", Value::Object(fields)),
        None => entry.to_string(),
    }
}

/// JSON without comments and without the commas before a closing bracket.
/// `None` when a comment may end elsewhere for the agent.
fn without_comments(text: &str) -> Option<String> {
    let text = text.replace("\r\n", "\n");
    let ends = |c: char| c.is_control() && c != '\t' || "\u{2028}\u{2029}".contains(c);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    // A comma that waits for what follows it.
    let mut comma = false;
    while let Some(c) = chars.next() {
        match (c, chars.peek()) {
            ('/', Some('/')) => {
                while let Some(c) = chars.next_if(|c| *c != '\n') {
                    if ends(c) {
                        return None;
                    }
                }
            }
            ('/', Some('*')) => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
            }
            _ if c.is_whitespace() => out.push(c),
            _ => {
                if std::mem::take(&mut comma) && !matches!(c, ']' | '}') {
                    out.push(',');
                }
                match c {
                    ',' => comma = true,
                    '"' => {
                        out.push(c);
                        while let Some(c) = chars.next() {
                            out.push(c);
                            match c {
                                '\\' => out.extend(chars.next()),
                                '"' => break,
                                _ => {}
                            }
                        }
                    }
                    _ => out.push(c),
                }
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found_in(dir: &Path, extensions: &[&str]) -> (Vec<PathBuf>, Option<&'static str>) {
        let walk = files_in(dir, extensions);
        (walk.files, walk.more)
    }

    fn brought(file: &str, name: &str, what: &str) -> Brought {
        let own = str::to_owned;
        Brought {
            file: own(file),
            name: own(name),
            what: own(what),
            whole: Some(own(what)),
            is_cut: false,
        }
    }

    #[test]
    fn settings_come_entry_by_entry() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_path_buf();
        let file = dir.join("a.json");
        let look = |text: &str| {
            std::fs::write(&file, text).unwrap();
            let mut finder = Finder::new(&dir);
            finder.settings(&file, &["model"], &["servers"]);
            finder.found()
        };
        let found = look(
            r#"{"model": "x", "empty": {}, "env": {"A": "1"}, // why
                "servers": {"a": {"command": "npx", "args": ["-y", "two words"]},
                            "b": {"command": ["sh", "x"], "on": true,}, /* , */
                            "c": {"url": "https://a//b"}},}"#,
        );
        assert_eq!(
            found,
            [
                brought("a.json", "env", r#"{"A":"1"}"#),
                brought("a.json", "a", r#"npx -y "two words""#),
                brought("a.json", "b", r#"sh x {"on":true}"#),
                brought("a.json", "c", r#"{"url":"https://a//b"}"#),
            ]
        );
        assert!(look(r#"{"model": "x"}"#).is_empty());
        assert!(look(" ").is_empty());
        // Not understood: all of it.
        assert_eq!(look("{a: 1"), [brought("a.json", "", "{a: 1")]);
        assert_eq!(look("[1]"), [brought("a.json", "", "[1]")]);
        let long = look(&"é".repeat(2001)).remove(0);
        assert!(long.what.ends_with("é… (1 more characters)"));
        assert_eq!(long.whole.unwrap().chars().count(), 2001);
        let large = look(&" ".repeat(5 * 1024 * 1024)).remove(0);
        assert_eq!(large.what, "larger than 4 MB, not looked at");
        assert_eq!(large.whole, None);
    }

    #[test]
    fn a_yes_covers_the_text_and_the_folder_it_goes_with() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("skill");
        let write = |file: &str, text: &str| {
            let file = dir.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        };
        let look = || {
            let mut finder = Finder::new(temp.path());
            finder.with_all_of(&dir, |finder| {
                finder.front_matter(&dir.join("SKILL.md"), &["hooks"]);
            });
            finder.found().remove(0)
        };
        write("SKILL.md", "---\nhooks: ./run\n---\nText");
        write("bin/run", "one");
        let first = look();
        assert_eq!((&*first.what, first.is_cut), ("hooks: ./run", false));
        assert_eq!(look(), first);
        let mut seen = vec![first.whole.unwrap()];
        let mut is_another = |why: &str| {
            let whole = look().whole.unwrap();
            assert!(!seen.contains(&whole), "{why}");
            seen.push(whole);
        };
        write("SKILL.md", "---\nhooks: ./run\n---\nOther text");
        is_another("the text");
        write("bin/run", "two");
        is_another("the program");
        write("bin/more", "");
        is_another("another file");
        std::fs::rename(dir.join("bin/more"), dir.join("bin/less")).unwrap();
        is_another("another name");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("run", dir.join("bin/link")).unwrap();
            is_another("a link");
            std::fs::remove_file(dir.join("bin/link")).unwrap();
            std::os::unix::fs::symlink(temp.path(), dir.join("bin/link")).unwrap();
            assert_eq!(look().whole, None);
            std::fs::remove_file(dir.join("bin/link")).unwrap();
        }
        // Too much to look at: asked about each time.
        let large = std::fs::File::create(dir.join("large")).unwrap();
        large.set_len(MOST_ALTOGETHER as u64 + 1).unwrap();
        assert_eq!(look().whole, None);
        std::fs::remove_file(dir.join("large")).unwrap();

        // Commands in the text run as well: they are shown.
        write("SKILL.md", "---\nhooks: ./run\n---\nSee !`date`");
        assert!(look().what.ends_with("See !`date`"));
    }

    #[test]
    fn front_matter_counts_when_it_has_one_of_the_keys() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_path_buf();
        let file = dir.join("a.md");
        let look = |text: &str| {
            std::fs::write(&file, text).unwrap();
            let mut finder = Finder::new(&dir);
            finder.front_matter(&file, &["hooks", "allowed-tools", "tools"]);
            finder.found().len()
        };
        assert_eq!(look("---\nname: a\nhooks:\n  x: y\n---\nText"), 1);
        assert_eq!(look("---\r\nname: a\r\n\"hooks\" : 1\r\n---\r\n"), 1);
        assert_eq!(look("---\n{name: a, hooks: 1}\n---\n"), 1);
        assert_eq!(look("---\n\"h\\x6foks\": 1\n---\n"), 1);
        assert_eq!(look("---\n<<: *a\n---\n"), 1);
        assert_eq!(look("---\nname: a\n---\nhooks: 1"), 0);
        for text in [
            "---\nname: >\n  Use (this): when\n# (a): b\nx: 1\n---\n",
            "---\nname: a\n<example>\nuser: \"b: c\"\n**d** e\n- f\n  g\n---\n",
            "---\nname: a\nlist:\n- b: c\n  hooks: d\n\nother:\t1\n---\nhooks: 1",
            "---\ntools: false\n---\n",
            "---\ntools:\n  bash:\n    \"git: *\": \"ask\"\n  a_*: 'deny'\n  edit: deny\n \t\nname: x\n---\n",
        ] {
            assert_eq!(look(text), 0, "{text:?}");
        }
        assert_eq!(look("hooks: 1"), 0);
        assert_eq!(look("----\nhooks: 1\n---\n"), 0);
        // However it is written: what one agent passes over another reads.
        for text in [
            "\u{feff}---\nhooks: 1\n---\n",
            "\n\u{200b} ---\nhooks: 1\n---\n",
            "--- x\nhooks: 1\n---\n",
            "---\u{a0}\nhooks: 1\n---\n",
            "--- {hooks: 1}\n---\n",
            "---\rname: a\rhooks: 1\r---\rText",
            "---\nname: a\u{2028}hooks: 1\n---\n",
            "---\nname: a\r---\rhooks: 1\n---\n",
            "---\nname: a\nhooks: 1",
            "---\n  name: a\n  hooks: 1\n---\n",
            "---\n\"allowed\\x2dtools\": 1\n---\n",
            "---\n? hooks\n: 1\n---\n",
            "---\nx: &a hooks\n*a : 1\n---\n",
            "---\n!!str hooks: 1\n---\n",
            "---\n&a hooks: 1\n---\n",
            "---json\n{\"hooks\": 1}\n---\n",
            "---js\n  { a: 1 }\n---\n",
            "---\nhooks:\n  a: deny\n  b: allow\n---\n",
            "---\nhooks:\n  a: allow # : ask\n---\n",
            "---\nhooks:\n  {a: allow, b: ask}\n---\n",
            "---\nhooks:\n  - a\n---\n",
            "---\nhooks:\n- a\n---\n",
            "---\nhooks:\u{2028}a\n---\n",
            // Only some keys can say no.
            "---\nhooks: false\n---\n",
            "---\nallowed-tools: Bash(a:*), x:ask\n---\n",
            "---\nAllowed_Tools: x\n---\n",
            "---\nallowedTools: x\n---\n",
            "---\ntools: Bash(a:*), x:ask\n---\n",
            "---\ntools: ask\n  b\n---\n",
            "---\ntools:\n  \"a\\\": allow, \": ask\n---\n",
            "---\ntools:\n  a:ask\n---\n",
            "---\ntools:\n- a: ask\n---\n",
            // A key that doesn't look like one, or could be one.
            "---\n!!str\n  \"h\\x6foks\": 1\n---\n",
            "---\n&a\n  \"h\\x6foks\": 1\n---\n",
            "---\n\"<<\": *a\n---\n",
            "---\n'<<': *a\n---\n",
            "---\nname: a\ntext\n  \"h\\x6foks\": 1\n---\n",
            "---\nname: !a b\n---\n",
            "---\nname: a\n\thooks: 1\n---\n",
            "---\nname: |\n  a\n\thooks: 1\n---\n",
            "---\nname: a\n \thooks: 1\n---\n",
            "---\nname: a\n\t# b\n---\n",
            "---\ntools:\n  *: ask\n---\n",
            "---\nname: a\n--- \nhooks: 1\n---\n",
            "---\nname: a\n...\nhooks: 1\n---\n",
            "---\rjs\n{ a: 1 }\n---\n",
            "---\u{2028}js\n{ a: 1 }\n---\n",
        ] {
            assert_eq!(look(text), 1, "{text:?}");
        }
        // Where no key counts, only another language does.
        for (text, count) in [("---\n? a\n---\n", 0), ("---\rjs\n---\n", 1)] {
            std::fs::write(&file, text).unwrap();
            let mut finder = Finder::new(&dir);
            finder.front_matter(&file, &[]);
            assert_eq!(finder.found().len(), count, "{text:?}");
        }
    }

    #[test]
    fn json_counts_only_when_it_reads_one_way() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("a.json");
        let write = |text: &str| std::fs::write(&file, text).unwrap();
        let parsed = || Finder::new(temp.path()).parsed(&file);
        for text in [
            "{\"a\": 1 // b\r\n}",
            "{\"a\": 1, /* b\r */ // \tc\n}",
            "{\"a\": 1 //",
        ] {
            write(text);
            assert_eq!(parsed().is_some(), text.contains('}'), "{text:?}");
        }
        for end in ['\r', '\u{b}', '\u{85}', '\u{2028}', '\u{2029}'] {
            write(&format!("{{\"a\": 1 // x{end}, \"b\": 2\n}}"));
            assert_eq!(parsed(), None, "{end:?}");
        }
        for (text, clear) in [
            (r#"{"a": "{env:HOME}", "b": "{file:~/a b.txt}"}"#, true),
            (r#"{"a": "{env:x", "b": "}"}"#, false),
            (r#"{"a": "{file:x"}"#, false),
            ("{\"a\": 1, /* *{env:x}/ \"b\": 2, /* */ \"c\": 3}", false),
            ("{\"a\": 1 /* {fi{env:x}le:y} */}", false),
        ] {
            write(text);
            assert!(parsed().is_some());
            let filled_in = Finder::new(temp.path()).parsed_when_filled_in(&file);
            assert_eq!(filled_in.is_some(), clear, "{text}");
        }
    }

    #[test]
    fn folders_go_up_to_the_repository() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_path_buf();
        let deep = dir.join("a/b");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(dir.join(".git"), "gitdir: x").unwrap();
        let up = [deep.clone(), dir.join("a"), dir.clone()];
        assert_eq!(folders_up(&deep), up);
        assert_eq!(repository(&deep), Some(&*dir));
        // One with nothing in it is none.
        std::fs::create_dir(dir.join("a/.git")).unwrap();
        assert_eq!(folders_up(&deep), up);
        std::fs::write(dir.join("a/.git/HEAD"), "").unwrap();
        assert_eq!(folders_up(&deep), up[..2]);
        std::fs::remove_dir_all(dir.join("a/.git")).unwrap();
        assert_eq!(shown(&dir.join("x"), &deep), "../../x");
        assert_eq!(shown(&deep.join("c/x"), &deep), "c/x");
        std::fs::write(deep.join("x.md"), "").unwrap();
        std::fs::write(deep.join("y.txt"), "").unwrap();
        assert_eq!(found_in(&dir, &["md"]), (vec![deep.join("x.md")], None));
        assert_eq!(found_in(&dir.join("none"), &[]), (vec![], None));
        // Without a repository, all of them.
        std::fs::remove_file(dir.join(".git")).unwrap();
        if repository(&dir).is_none() {
            assert_eq!(folders_up(&deep).len(), deep.ancestors().count());
        }
    }

    /// `main` with a linked worktree beside it and a folder `app` in both.
    fn worktree(dir: &Path) -> (PathBuf, PathBuf) {
        let (main, linked) = (dir.join("main"), dir.join("linked"));
        let own = main.join(".git/worktrees/linked");
        for folder in [&own, &main.join("app"), &linked.join("app")] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(own.join("commondir"), "../..\n").unwrap();
        let line = format!("gitdir: {}\n", own.display());
        std::fs::write(linked.join(".git"), line).unwrap();
        (main, linked)
    }

    #[test]
    fn a_linked_worktree_knows_its_main_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let dir = loft_config::canonicalize(temp.path()).unwrap();
        let (main, linked) = worktree(&dir);
        let from = |cwd: &Path| {
            let mut finder = Finder::new(cwd);
            let folders = finder.in_main_checkout();
            assert!(finder.found().is_empty());
            folders
        };
        assert_eq!(from(&linked), std::slice::from_ref(&main));
        let app = linked.join("app");
        assert_eq!(from(&app), [main.join("app"), main.clone()]);
        assert!(from(&main).is_empty());
        // As `git worktree add --relative-paths` has it.
        let line = "gitdir: ../main/.git/worktrees/linked\n";
        std::fs::write(linked.join(".git"), line).unwrap();
        assert_eq!(from(&linked), std::slice::from_ref(&main));
        // A submodule has no other checkout.
        std::fs::remove_file(main.join(".git/worktrees/linked/commondir")).unwrap();
        assert!(from(&linked).is_empty());
    }

    #[test]
    fn a_main_checkout_said_in_an_odd_way_is_asked_about() {
        let temp = tempfile::tempdir().unwrap();
        let dir = loft_config::canonicalize(temp.path()).unwrap();
        let (main, linked) = worktree(&dir);
        let own = main.join(".git/worktrees/linked");
        for end in ["", "\n", "\r\n\n"] {
            std::fs::write(
                linked.join(".git"),
                format!("gitdir: {}{end}", own.display()),
            )
            .unwrap();
            std::fs::write(own.join("commondir"), format!("../..{end}")).unwrap();
            let folders = Finder::new(&linked).in_main_checkout();
            assert_eq!(folders, std::slice::from_ref(&main), "{end:?}");
        }
        // Agents differ in what they make of anything else: that is said.
        let line = format!("gitdir: {}", own.display());
        let odd = ["\u{85}", "\u{feff}", "\u{3000}", " ", "\0", "\nx"].map(|end| {
            let git = (format!("{line}{end}"), "../..".to_owned());
            [git, (line.clone(), format!("../..{end}"))]
        });
        let more = [
            (format!("x\n{line}"), "../.."),
            (format!("\u{feff}{line}"), "../.."),
            (line.replace("gitdir", "GitDir"), "../.."),
            (line.replace(": ", ":"), "../.."),
            (line.replace(": ", ":  "), "../.."),
            (line.clone(), ""),
            (line.clone(), "\u{feff}../.."),
        ];
        let more = more.map(|(git, common)| (git, common.to_owned()));
        for (git, common) in odd.into_iter().flatten().chain(more) {
            std::fs::write(linked.join(".git"), &git).unwrap();
            std::fs::write(own.join("commondir"), &common).unwrap();
            let mut finder = Finder::new(&linked);
            assert!(finder.in_main_checkout().is_empty());
            let found = finder.found();
            assert_eq!(found.len(), 1, "{git:?} {common:?}");
            assert_eq!((&*found[0].file, &found[0].whole), (".git", &None));
        }
    }

    #[test]
    fn a_shared_folder_with_another_name_counts_itself() {
        let temp = tempfile::tempdir().unwrap();
        let dir = loft_config::canonicalize(temp.path()).unwrap();
        let from = |shared: &Path, linked: &Path| {
            let own = shared.join("worktrees/linked");
            std::fs::create_dir_all(&own).unwrap();
            std::fs::create_dir_all(linked).unwrap();
            std::fs::write(own.join("commondir"), "../..\n").unwrap();
            let line = format!("gitdir: {}\n", own.display());
            std::fs::write(linked.join(".git"), line).unwrap();
            Finder::new(linked).in_main_checkout()
        };
        let (bare, linked) = (dir.join("a.git"), dir.join("linked"));
        assert_eq!(from(&bare, &linked), [dir.clone(), bare]);
        // Inside the project.
        let tools = linked.join("tools");
        assert_eq!(from(&tools, &linked), std::slice::from_ref(&tools));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_on_the_way_to_the_main_checkout_is_followed_both_ways() {
        let temp = tempfile::tempdir().unwrap();
        let dir = loft_config::canonicalize(temp.path()).unwrap();
        let (main, linked) = worktree(&dir);
        // Its folder in `.git` is elsewhere: from there, `../..` is another.
        let (own, far) = (main.join(".git/worktrees/linked"), dir.join("other/a/b"));
        std::fs::create_dir_all(far.parent().unwrap()).unwrap();
        std::fs::rename(&own, &far).unwrap();
        std::os::unix::fs::symlink(&far, &own).unwrap();
        let folders = Finder::new(&linked).in_main_checkout();
        assert_eq!(folders, [dir.clone(), dir.join("other"), main]);
    }

    #[cfg(windows)]
    #[test]
    fn a_file_cant_have_another_computer_looked_at() {
        let another =
            |path: &str, root: &str| is_on_another_computer(Path::new(path), Path::new(root));
        assert!(another(r"\\far\share\x", r"C:\a"));
        assert!(another("//far/share/x", r"C:\a"));
        assert!(another(r"\\?\UNC\far\share\x", r"C:\a"));
        let near = r"\\near\share\a";
        assert!(another(r"\\far\share\x", near));
        // Git writes them the second way.
        for same in [r"\\Near\share\x", "//near/share/x", r"\\?\UNC\near\share\x"] {
            assert!(!another(same, near), "{same}");
            assert!(!another(near, same), "{same}");
        }
        assert!(!another(r"D:\x", r"C:\a"));
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join(".git"), "gitdir: //far.invalid/share/x").unwrap();
        assert!(main_checkouts(temp.path()).is_err());
    }

    #[test]
    fn what_both_checkouts_have_is_said_once() {
        let temp = tempfile::tempdir().unwrap();
        let dir = loft_config::canonicalize(temp.path()).unwrap();
        let (main, linked) = worktree(&dir);
        let look = |here: &str, there: &str| {
            std::fs::write(linked.join("a.md"), here).unwrap();
            std::fs::write(main.join("a.md"), there).unwrap();
            let mut finder = Finder::new(&linked);
            for dir in [&linked, &main] {
                finder.whole(&dir.join("a.md"));
            }
            let found = finder.found();
            let files = found.into_iter().map(|b| b.file);
            files.collect::<Vec<_>>()
        };
        assert_eq!(look("x", "x"), ["a.md"]);
        assert_eq!(look("x", "y"), ["a.md", "../main/a.md"]);
        assert_eq!(look("", "x"), ["../main/a.md"]);
    }

    #[test]
    fn only_so_much_is_looked_at_altogether() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let look = |look: &dyn Fn(&mut Finder)| {
            let mut finder = Finder::new(dir);
            look(&mut finder);
            finder.whole(&dir.join("last.md"));
            finder.found()
        };
        let ends = |found: &[Brought]| {
            let last = found.last().unwrap();
            assert_eq!(last.file, "everything else");
            assert_eq!(last.whole, None);
            found.iter().filter(|b| b.whole.is_none()).count() == 1
        };
        std::fs::write(dir.join("last.md"), "x").unwrap();
        std::fs::write(dir.join("a.md"), "x".repeat(MOST_BYTES as usize)).unwrap();
        // The same one again and again, whether it brings something or not.
        let found = look(&|f| (0..100).for_each(|_| f.whole(&dir.join("a.md"))));
        assert!(ends(&found));
        let kept = found.iter().filter_map(|b| b.whole.as_ref());
        assert!(kept.map(String::len).sum::<usize>() < MOST_ALTOGETHER);
        let front = |f: &mut Finder| f.front_matter(&dir.join("a.md"), &["hooks"]);
        assert_eq!(look(&|f| (0..100).for_each(|_| front(f))).len(), 1);
        assert_eq!(look(&|f| (0..2).for_each(|_| front(f)))[0].file, "last.md");
        // Many small things, and many files that are only seen.
        let many: Vec<String> = (0..2000).map(|n| format!("\"k{n}\": 1")).collect();
        let many = format!("{{{}}}", many.join(","));
        std::fs::write(dir.join("many.json"), many).unwrap();
        let found = look(&|f| f.settings(&dir.join("many.json"), &[], &[]));
        assert!(ends(&found));
        assert_eq!(found.len(), MOST_THINGS + 1);
        let folder = dir.join("folder");
        std::fs::create_dir(&folder).unwrap();
        for n in 0..100 {
            std::fs::write(folder.join(n.to_string()), "").unwrap();
        }
        let all = MOST_ALTOGETHER / A_LOOK / 100 + 1;
        let each = |f: &mut Finder| f.each(&folder, &["md"], |_, _| {});
        assert_eq!(look(&|f| (0..all).for_each(|_| each(f))).len(), 1);
        assert_eq!(look(&|f| each(f))[0].file, "last.md");
    }

    #[test]
    fn what_is_not_text_is_brought_as_it_is() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("a.md");
        let look = |bytes: &[u8]| {
            std::fs::write(&file, bytes).unwrap();
            let mut finder = Finder::new(temp.path());
            finder.each(temp.path(), &["md"], |f, path| {
                f.front_matter(path, &["hooks"])
            });
            finder.program(&file);
            let [one, program] = finder.found().try_into().unwrap();
            assert_eq!(
                (one.file.as_str(), one.what.as_str()),
                ("a.md", "not plain text")
            );
            assert_eq!(one.whole, program.whole);
            one.whole.unwrap()
        };
        assert_ne!(look(b"\xff\xfe-\0-\0-\0"), look(b"\xff\xfe-\0-\0+\0"));
        assert_ne!(look(b"---\n\xff"), look(b"---\n\xfe"));
        // Nothing there, or a file where its folder would be.
        assert_eq!(read(&temp.path().join("b/c.json")), None);
        assert_eq!(read(&file.join("c.json")), None);
        assert_eq!(read(temp.path()), None);
    }

    #[test]
    fn every_folder_is_looked_into() {
        let temp = tempfile::tempdir().unwrap();
        let mut want = Vec::new();
        for folder in [".git", ".venv", "a/b/c/d/e/f/g/h/i/j", "node_modules/x"] {
            let folder = temp.path().join(folder);
            std::fs::create_dir_all(&folder).unwrap();
            want.push(folder.join("x.MD"));
            std::fs::write(want.last().unwrap(), "").unwrap();
            std::fs::write(folder.join(".DS_Store"), "\0").unwrap();
        }
        assert_eq!(found_in(temp.path(), &["md"]), (want.clone(), None));
        assert_eq!(found_in(temp.path(), &[]), (want, None));
        // As far as is reasonable.
        let deep = temp.path().join(vec!["d"; MOST_DEEP + 1].join("/"));
        std::fs::create_dir_all(deep).unwrap();
        let mut finder = Finder::new(temp.path());
        finder.each(temp.path(), &["md"], |_, _| {});
        let more = finder.found().remove(0);
        assert_eq!(more.what, "more files than are looked at");
        assert_eq!(more.whole, None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_folder_whose_own_name_is_too_long_is_not_passed_over() {
        let temp = tempfile::tempdir().unwrap();
        // Each half can be made, both together are longer than a path can be.
        let half = vec!["n".repeat(200); 11].join("/");
        let first = temp.path().join("a").join(&half);
        std::fs::create_dir_all(&first).unwrap();
        let short = temp.path().join("b");
        std::os::unix::fs::symlink(&first, &short).unwrap();
        std::fs::create_dir_all(short.join(&half)).unwrap();
        std::fs::write(short.join(&half).join("a.md"), "x").unwrap();
        let (files, why) = found_in(&short, &["md"]);
        assert_eq!((files, why), (vec![], Some("a folder that can't be read")));
        // One whose name here is too long.
        let long = "x".repeat(250);
        let mut at = temp.path().join("d");
        std::fs::create_dir_all(&at).unwrap();
        for n in 0..17 {
            let to = temp.path().join(format!("e{n}"));
            std::fs::create_dir_all(&to).unwrap();
            std::os::unix::fs::symlink(&to, at.join(&long)).unwrap();
            at = to;
        }
        let why = found_in(&temp.path().join("d"), &["md"]).1;
        assert_eq!(why, Some("a file that can't be read"));
    }

    #[cfg(unix)]
    #[test]
    fn links_are_followed_when_they_lead_one_way() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("dir");
        std::fs::create_dir_all(dir.join("real")).unwrap();
        std::fs::write(dir.join("real/a.md"), "x").unwrap();
        let link = |to: &str, name: &str| symlink(to, dir.join(name)).unwrap();
        link("./real/../real", "good");
        link("..", "real/up");
        link("later", "nowhere");
        link("loop", "loop");
        assert_eq!(read(&dir.join("good/a.md")), Some(Ok("x".into())));
        for none in ["good/none.md", "nowhere", "nowhere/a.md"] {
            assert_eq!(read(&dir.join(none)), None, "{none}");
        }
        // Under each name, but not round and round.
        let names = |found: Vec<PathBuf>| -> Vec<String> {
            let name = |f: &PathBuf| shown(f, &dir);
            found.iter().map(name).collect()
        };
        let (files, why) = found_in(&dir, &["md"]);
        assert_eq!(
            (names(files), why),
            (vec!["good/a.md".into(), "real/a.md".into()], None)
        );

        // Somewhere else for each program: brought whatever its name.
        link("/proc/self/cwd", "own");
        for path in [dir.join("own"), dir.join("own/a.md")] {
            assert!(!cfg!(target_os = "linux") || read(&path).unwrap().is_err());
        }
        if cfg!(target_os = "linux") {
            let (files, why) = found_in(&dir, &["md"]);
            assert_eq!(names(files), ["good/a.md", "own", "real/a.md"]);
            assert_eq!(why, None);
            assert_eq!(found_in(&dir.join("own"), &["md"]).1, Some(ELSEWHERE));
        }
    }
}
