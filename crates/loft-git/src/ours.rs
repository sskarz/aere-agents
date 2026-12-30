// Added for Aere Agents.
//! How git is started, all of it in one place.
//!
//! A repository's own settings (`.git/config` and what that includes) can name
//! programs that git starts while it does something else: to sign in, to
//! connect, before and after a command, for each file it reads or writes. Who
//! types a git command in there asked for that. The engine asks git all day by
//! itself, so it doesn't follow them ([`git`]): no hooks, and what the
//! repository says about signing in, connecting and merging is as if it weren't
//! there. What the person set for themselves (`~/.gitconfig`) always counts.
//!
//! Filters are different: without them, files may be wrong (git-crypt, git-lfs
//! set up for one repository). Whoever uses this crate can say that a
//! repository's own may run ([`programs`], [`Driver::let_run`]). Until then git
//! goes without ([`left_out`]), and whoever starts it leaves the files alone
//! that have one ([`with_filter`]): they are in no snapshot, and nothing is
//! written over them.

use anyhow::{Context as _, Result, bail};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};

/// Who wants to know.
#[derive(Clone, Copy, PartialEq, Eq)]
enum For {
    /// The engine by itself.
    Us,
    /// The person pressed something: their hooks run, and the repository's
    /// settings for signing in and connecting count.
    Person,
}

/// [`git`] with nothing but what the person set for themselves.
pub(crate) fn git(dir: &Path) -> Command {
    git_env(dir, &HashMap::new())
}

/// [`git`] in the environment `env` (the login shell's).
pub(crate) fn git_env(dir: &Path, env: &HashMap<String, String>) -> Command {
    ask(&At::folder(dir), env, For::Us)
}

/// [`git`] for a command that looks at the files, and so into the repositories
/// inside this one. `index`: another one than its own.
pub(crate) fn git_files(dir: &Path, index: Option<&Path>) -> Command {
    let at = At {
        index,
        looks_inside: true,
        ..At::folder(dir)
    };
    ask(&at, &HashMap::new(), For::Us)
}

/// [`git`] in a worktree whose own folder in the repository is `git_dir`,
/// whatever `.git` says.
pub(crate) fn git_as(dir: &Path, git_dir: &Path) -> Command {
    let at = At {
        git_dir: Some(git_dir),
        ..At::folder(dir)
    };
    ask(&at, &HashMap::new(), For::Us)
}

/// [`git`] for files' names. A name is only that file's: `*` and `:/x` are
/// names an agent can give a file, and patterns to git otherwise.
pub(crate) fn git_paths(dir: &Path) -> Command {
    literal(git(dir))
}

/// [`git_paths`] for a command that looks at the files, as [`git_files`] does.
pub(crate) fn git_paths_files(dir: &Path) -> Command {
    literal(git_files(dir, None))
}

/// Those of `paths` (with a NUL between them, from where `git` works) that have
/// one of the filters `names`: as the folder says now which files do.
pub(crate) fn with_filter(
    git: impl Fn() -> Command,
    paths: &[u8],
    names: &[String],
) -> Result<HashMap<Vec<u8>, String>> {
    ask_attributes(
        git().args(["check-attr", "-z", "--stdin", "filter"]),
        paths,
        names,
    )
}

/// The same, as `commit` says it.
pub(crate) fn with_filter_in(
    dir: &Path,
    commit: &str,
    paths: &[u8],
    names: &[String],
) -> Result<HashMap<Vec<u8>, String>> {
    let index = crate::own_index(dir)?;
    let git = || git_files(dir, Some(&index));
    // (Git knows `--source` only since 2.40.)
    let found = crate::run(git().args(["read-tree", commit])).and_then(|_| {
        let mut cmd = git();
        cmd.args(["check-attr", "--cached", "-z", "--stdin", "filter"]);
        ask_attributes(&mut cmd, paths, names)
    });
    let _ = std::fs::remove_file(&index);
    found
}

fn ask_attributes(
    cmd: &mut Command,
    paths: &[u8],
    names: &[String],
) -> Result<HashMap<Vec<u8>, String>> {
    if names.is_empty() || paths.is_empty() {
        return Ok(HashMap::new());
    }
    let said = bytes(cmd, paths)?;
    let mut fields = said.split(|b| *b == 0);
    let mut found = HashMap::new();
    while let (Some(path), Some(_), Some(value)) = (fields.next(), fields.next(), fields.next()) {
        if let Some(name) = names.iter().find(|name| name.as_bytes() == value) {
            found.insert(path.to_vec(), name.clone());
        }
    }
    Ok(found)
}

/// What git says to `input`, which need not be text.
fn bytes(cmd: &mut Command, input: &[u8]) -> Result<Vec<u8>> {
    let mut out = crate::output_with_input(cmd, input)?;
    let said = std::mem::take(&mut out.stdout);
    crate::checked(cmd, out)?;
    Ok(said)
}

/// Fails if one of `paths` has a filter that may not run. `from`: the commit
/// they are taken from.
pub(crate) fn can_write(dir: &Path, paths: &[&str], from: Option<&str>) -> Result<()> {
    can_all(dir, paths.join("\0").as_bytes(), from)
}

fn can_all(dir: &Path, paths: &[u8], from: Option<&str>) -> Result<()> {
    let names = left_out(&git_files(dir, None));
    if names.is_empty() {
        return Ok(());
    }
    // What says which file has one may be among them.
    let mut found = with_filter(|| git(dir), paths, &names)?;
    if let Some(from) = from {
        found.extend(with_filter_in(dir, from, paths, &names)?);
    }
    match found.iter().min() {
        Some((path, name)) => Err(not_allowed(path, name)),
        None => Ok(()),
    }
}

fn not_allowed(path: &[u8], name: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "{} has the filter `{name}`: the repository's own settings name the program for it, and \
         it wasn't allowed",
        String::from_utf8_lossy(path)
    )
}

/// Files that have one of some filters, and what can't be brought back from a
/// commit because of them.
pub(crate) struct LeftAlone {
    its: HashMap<Vec<u8>, String>,
    /// Folders that such a file lies in now.
    above: HashMap<Vec<u8>, Vec<u8>>,
}

impl LeftAlone {
    /// `paths` are from `dir` on. The filters are `names`, by what the folder
    /// says now and by what `commit` says.
    pub(crate) fn find(dir: &Path, commit: &str, paths: &[&str], names: &[String]) -> Result<Self> {
        let list = ["ls-files", "-z", "--cached", "--others"];
        let there = bytes(git(dir).args(list).arg("--exclude-standard"), b"")?;
        let mut all = there.clone();
        all.extend(paths.join("\0").as_bytes());
        let mut its = with_filter(|| git(dir), &all, names)?;
        its.extend(with_filter_in(dir, commit, &all, names)?);
        let mut above = HashMap::new();
        for path in there.split(|b| *b == 0) {
            let is_there = || dir.join(crate::contents::native(path)).symlink_metadata();
            if !its.contains_key(path) || is_there().is_err() {
                continue;
            }
            for folder in folders(path) {
                above.insert(folder.to_vec(), path.to_vec());
            }
        }
        Ok(Self { its, above })
    }

    /// The file that is written over, or removed, if git writes `path`.
    fn by(&self, path: &[u8]) -> Option<&[u8]> {
        if let Some((its, _)) = self.its.get_key_value(path) {
            return Some(its);
        }
        // A folder is in its place now, or a file in the place of its folder.
        let mut folders = folders(path);
        let file = folders.find_map(|folder| self.its.get_key_value(folder));
        let file = file.map(|(file, _)| file);
        file.or_else(|| self.above.get(path)).map(Vec::as_slice)
    }

    pub(crate) fn has(&self, path: &str) -> bool {
        self.by(path.as_bytes()).is_some()
    }

    /// Fails if one of `paths` can't be written.
    pub(crate) fn allows(&self, paths: &[&str]) -> Result<()> {
        match paths.iter().find_map(|path| self.by(path.as_bytes())) {
            Some(file) => Err(not_allowed(file, self.its.get(file).map_or("", |n| n))),
            None => Ok(()),
        }
    }
}

/// The folders that `path` lies in.
fn folders(path: &[u8]) -> impl Iterator<Item = &[u8]> {
    let ends = path.iter().enumerate().filter(|(_, b)| **b == b'/');
    ends.map(|(end, _)| &path[..end])
}

/// `git add -A` as part of what the person asked for. Fails if there is
/// something new in a file whose filter may not run.
pub(crate) fn add_all(dir: &Path, env: &HashMap<String, String>) -> Result<()> {
    let mut add = git_asked(dir, env);
    add.args(["add", "-A"]);
    if !left_out(&add).is_empty() {
        let mut status = git_files(dir, None);
        status.args(["status", "--porcelain", "-z", "--no-renames"]);
        let status = bytes(status.arg("--untracked-files=all"), b"")?;
        let entries = status.split(|b| *b == 0);
        let paths: Vec<&[u8]> = entries.filter_map(|entry| entry.get(3..)).collect();
        // (They are named from there.)
        let root = crate::repo_root(dir).context("not a repository any more")?;
        can_all(&root, &paths.join(&0), None)?;
    }
    crate::run(&mut add).map(drop)
}

/// git for something that the person asked for, as if they had typed it.
pub(crate) fn git_asked(dir: &Path, env: &HashMap<String, String>) -> Command {
    let at = At {
        looks_inside: true,
        ..At::folder(dir)
    };
    ask(&at, env, For::Person)
}

fn literal(mut cmd: Command) -> Command {
    cmd.env("GIT_LITERAL_PATHSPECS", "1");
    cmd
}

struct At<'a> {
    dir: &'a Path,
    git_dir: Option<&'a Path>,
    index: Option<&'a Path>,
    /// Whether git starts itself in the repositories inside.
    looks_inside: bool,
    /// Filters may run though the files were made without ([`fill_in`]).
    fills_in: bool,
}

impl<'a> At<'a> {
    fn folder(dir: &'a Path) -> Self {
        Self {
            dir,
            git_dir: None,
            index: None,
            looks_inside: false,
            fills_in: false,
        }
    }

    /// git to find out what it would do.
    fn quiet(&self, env: &HashMap<String, String>) -> Command {
        let mut cmd = self.plain(env);
        let ours = ALWAYS.into_iter().chain(UNASKED);
        let ours: Vec<_> = ours.map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
        set(&mut cmd, env, &ours);
        cmd
    }

    /// git with nothing of ours.
    fn plain(&self, env: &HashMap<String, String>) -> Command {
        let mut cmd = Command::new("git");
        cmd.current_dir(self.dir).stdin(Stdio::null());
        #[cfg(test)]
        only_the_repositorys_settings(&mut cmd);
        cmd.envs(env)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C");
        if let Some(own) = self.git_dir {
            // (Windows' way to write what a path really is, which git doesn't
            // read.)
            let plain = own.to_str().and_then(|own| own.strip_prefix(r"\\?\"));
            let plain = plain.filter(|own| own.as_bytes().get(1) == Some(&b':'));
            cmd.env("GIT_DIR", plain.map_or(own, Path::new))
                .env("GIT_WORK_TREE", self.dir);
        }
        if let Some(index) = self.index {
            cmd.env("GIT_INDEX_FILE", index);
        }
        cmd
    }
}

/// Whatever the person who runs the tests set for themselves.
#[cfg(test)]
pub(crate) fn only_the_repositorys_settings(cmd: &mut Command) {
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/nowhere/gitconfig");
}

/// git as whoever types it has it.
#[cfg(all(test, unix))]
pub(crate) fn typed(dir: &Path) -> Command {
    At::folder(dir).plain(&HashMap::new())
}

/// Always, whoever asks.
const ALWAYS: [(&str, &str); 2] = [
    // Runs whenever git looks at the files.
    ("core.fsmonitor", "false"),
    // Names as they are, not `"\303\244"`.
    ("core.quotePath", "false"),
];

/// Whenever the engine asks. (Programs that show a diff are turned off where
/// we ask for one.)
const UNASKED: [(&str, &str); 7] = [
    (
        "core.hooksPath",
        if cfg!(windows) {
            r"\\.\NUL"
        } else {
            "/dev/null"
        },
    ),
    // An address that is a command.
    ("protocol.ext.allow", "never"),
    // See `GIT_PROTOCOL_FROM_USER` below, which is about this one too.
    ("protocol.file.allow", "always"),
    // What else there is inside has settings of its own.
    ("submodule.recurse", "false"),
    ("fetch.recurseSubmodules", "false"),
    ("diff.submodule", "short"),
    // Starts the program that checks signatures.
    ("log.showSignature", "false"),
];

/// Names of filters that git goes without, a line each: for [`left_out`].
const LEFT_OUT: &str = "AERE_GIT_LEFT_OUT";

fn ask(at: &At, env: &HashMap<String, String>, who: For) -> Command {
    let mut cmd = at.plain(env);
    let mut own: Vec<(String, String)> = Vec::new();
    let mut add = |key: &str, value: &str| own.push((key.to_owned(), value.to_owned()));
    for (key, value) in ALWAYS {
        add(key, value);
    }
    if who == For::Us {
        for (key, value) in UNASKED {
            add(key, value);
        }
        // An address can name any program called `git-remote-…`. Now only those
        // that git knows, or the person allowed.
        cmd.env("GIT_PROTOCOL_FROM_USER", "0");
    }
    match look(at, env) {
        Ok(found) => {
            if who == For::Us {
                own.extend(found.instead);
                if found.has_proxy {
                    cmd.env("GIT_PROXY_COMMAND", "");
                }
            }
            let mut names = Vec::new();
            for (name, driver) in found.drivers {
                own.extend(driver.settings(&name));
                if driver == Instead::Nothing {
                    names.push(name);
                }
            }
            if !names.is_empty() {
                cmd.env(LEFT_OUT, names.join("\n"));
            }
        }
        Err(err) => {
            // Not without knowing: git stops at this one.
            tracing::debug!(dir = %at.dir.display(), "a repository's settings: {err:#}");
            cmd.env("GIT_CONFIG_COUNT", "unknown");
            return cmd;
        }
    }
    set(&mut cmd, env, &own);
    cmd
}

/// Adds settings to those the person's environment has. (Not as arguments: a
/// name with a `=` in it can't be said there.)
fn set(cmd: &mut Command, env: &HashMap<String, String>, settings: &[(String, String)]) {
    const COUNT: &str = "GIT_CONFIG_COUNT";
    let count = env
        .get(COUNT)
        .cloned()
        .or_else(|| std::env::var(COUNT).ok());
    let first: usize = count.and_then(|n| n.trim().parse().ok()).unwrap_or(0);
    for (at, (key, value)) in settings.iter().enumerate() {
        cmd.env(format!("GIT_CONFIG_KEY_{}", first + at), key)
            .env(format!("GIT_CONFIG_VALUE_{}", first + at), value);
    }
    cmd.env(COUNT, (first + settings.len()).to_string());
}

/// The filters `cmd` goes without.
pub(crate) fn left_out(cmd: &Command) -> Vec<String> {
    let mut envs = cmd.get_envs();
    let names = envs.find_map(|(key, value)| value.filter(|_| key == LEFT_OUT));
    let names = names.map(|names| names.to_string_lossy().into_owned());
    names.map_or_else(Vec::new, |names| names.lines().map(str::to_owned).collect())
}

/// What a driver is set to for one command.
#[derive(Debug, PartialEq, Eq)]
enum Instead {
    /// What the person has under that name (or, in a repository inside, what
    /// the one around it has).
    Other(Values),
    Nothing,
}

const FILTER: [&str; 4] = ["clean", "smudge", "process", "required"];

/// Of [`FILTER`].
type Values = [Option<String>; 4];

/// Whether a driver that sets `own` can be put back to `other`: a setting can
/// be changed for a command, not taken away.
fn covers(other: &Values, own: &[(String, String)]) -> bool {
    let is_filter = other[..3].iter().any(Option::is_some);
    let is_there = |at: usize| at == 3 || other[at].is_some();
    is_filter
        && own
            .iter()
            .all(|(key, _)| word_of(key).is_some_and(is_there))
}

/// Which of [`FILTER`] a setting is. (No name has a `.` after it that isn't
/// the last.)
fn word_of(key: &str) -> Option<usize> {
    let (_, word) = key.strip_prefix("filter.")?.rsplit_once('.')?;
    FILTER.iter().position(|w| *w == word)
}

impl Instead {
    fn settings(&self, name: &str) -> Vec<(String, String)> {
        let value = |at: usize| match self {
            Self::Other(has) => has[at].clone().or((at == 3).then(|| "false".to_owned())),
            Self::Nothing => Some(if at == 3 { "false" } else { "" }.to_owned()),
        };
        let all = FILTER.iter().enumerate();
        all.filter_map(|(at, word)| Some((format!("filter.{name}.{word}"), value(at)?)))
            .collect()
    }
}

/// A repository's own filter: what git starts for each file that has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Driver {
    /// The repository's `.git`, which all its worktrees share.
    pub repo: PathBuf,
    pub name: String,
    /// What the repository sets for it, as git tells it.
    pub settings: Vec<(String, String)>,
}

/// How often each may run ([`Lets`]).
static MAY_RUN: Mutex<BTreeMap<String, usize>> = Mutex::new(BTreeMap::new());

fn may_run() -> std::sync::MutexGuard<'static, BTreeMap<String, usize>> {
    MAY_RUN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// As long as one of these is there, that filter runs.
#[derive(Debug, Clone)]
pub struct Lets(#[expect(dead_code, reason = "only held")] Arc<Let>);

#[derive(Debug)]
struct Let(String);

impl Drop for Let {
    fn drop(&mut self) {
        let mut all = may_run();
        if let Some(n) = all.get_mut(&self.0) {
            *n -= 1;
            if *n == 0 {
                all.remove(&self.0);
            }
        }
    }
}

/// Lets the filter run that [`Driver::print`] stands for.
pub fn let_run(print: &str) -> Lets {
    *may_run().entry(print.to_owned()).or_default() += 1;
    Lets(Arc::new(Let(print.to_owned())))
}

impl Driver {
    /// All of it in one text. Another place or another word is another one.
    pub fn print(&self) -> String {
        format!("{:?}", (&self.repo, &self.name, &self.settings))
    }

    pub fn may_run(&self) -> bool {
        may_run().contains_key(&self.print())
    }

    pub fn let_run(&self) -> Lets {
        let_run(&self.print())
    }
}

/// The filters that the settings of `dir`'s own repository bring, and that the
/// person doesn't have for themselves.
pub fn programs(dir: &Path) -> Result<Vec<Driver>> {
    programs_as(dir, &HashMap::new())
}

fn programs_as(dir: &Path, env: &HashMap<String, String>) -> Result<Vec<Driver>> {
    let at = At::folder(dir);
    let Some(settings) = settings(&at, env)? else {
        return Ok(Vec::new());
    };
    drivers(&at, env, &settings)
}

/// What to tell git because of what the repository says.
#[derive(Default)]
struct Found {
    instead: Vec<(String, String)>,
    /// The first proxy counts, so it can't be put right by a setting.
    has_proxy: bool,
    drivers: BTreeMap<String, Instead>,
    /// The repository's own that may run.
    runs: BTreeMap<String, Values>,
}

fn look(at: &At, env: &HashMap<String, String>) -> Result<Found> {
    let mut found = Found::default();
    look_into(at, env, &mut found, 0)?;
    Ok(found)
}

/// Repositories in repositories in …
const DEEPEST: usize = 8;

fn look_into(
    at: &At,
    env: &HashMap<String, String>,
    found: &mut Found,
    depth: usize,
) -> Result<()> {
    if let Some(settings) = settings(at, env)? {
        instead(&settings, found);
        let drivers = drivers(at, env, &settings)?;
        let raw = match depth == 0 && !at.fills_in && !drivers.is_empty() {
            true => raw_mark(at, env).map_or_else(Vec::new, |mark| marked(&mark)),
            false => Vec::new(),
        };
        for driver in drivers {
            let name = driver.name.clone();
            if driver.may_run() && !raw.contains(&name) {
                if depth == 0 {
                    found
                        .runs
                        .insert(name, values(&settings, &driver.name, true));
                }
                continue;
            }
            let persons = values(&settings, &name, false);
            let other = match found.drivers.get(&name) {
                // Whatever it was put back to goes for this one too, if it can.
                Some(Instead::Other(other)) if covers(other, &driver.settings) => continue,
                Some(Instead::Nothing) => continue,
                Some(Instead::Other(_)) => None,
                None => Some(found.runs.get(&name).unwrap_or(&persons)),
            };
            let instead = match other {
                Some(other) if covers(other, &driver.settings) => Instead::Other(other.clone()),
                // (For one of a repository inside too: it goes for all of them.)
                _ => Instead::Nothing,
            };
            found.drivers.insert(name, instead);
        }
    }
    if !at.looks_inside {
        return Ok(());
    }
    // To see whether a repository inside has changes, git starts itself in
    // there. What it is told here holds for that one too, by name.
    for inside in inside(at, env)? {
        if depth == DEEPEST {
            bail!("too many repositories in one another");
        }
        let at = At {
            looks_inside: true,
            ..At::folder(&inside)
        };
        look_into(&at, env, found, depth + 1)?;
    }
    Ok(())
}

/// What the filter `name` is, with the repository's own word or without.
fn values(settings: &[Setting], name: &str, with_its: bool) -> Values {
    FILTER.map(|word| {
        let key = format!("filter.{name}.{word}");
        let its = last(settings, true, &key).filter(|_| with_its);
        its.or_else(|| last(settings, false, &key))
            .map(str::to_owned)
    })
}

/// One setting, as git tells it.
struct Setting {
    /// It is in the repository, not the person's or the computer's.
    is_its: bool,
    key: String,
    value: String,
}

impl Setting {
    /// `filter`, `lfs`, `clean` of `filter.lfs.clean`.
    fn parts(&self) -> (&str, &str, &str) {
        let (section, rest) = self.key.split_once('.').unwrap_or((&self.key, ""));
        let (name, word) = rest.rsplit_once('.').unwrap_or(("", rest));
        (section, name, word)
    }

    /// It is about the filter that git-lfs sets up for a person.
    fn is_of_lfs(&self) -> bool {
        self.key.starts_with("filter.lfs.")
    }
}

/// Of a setting that says it more than once, the last one counts.
fn last<'a>(all: &'a [Setting], is_its: bool, key: &str) -> Option<&'a str> {
    let mut all = all.iter().rev();
    let last = all.find(|s| s.is_its == is_its && s.key == key);
    last.map(|s| s.value.as_str())
}

/// How the engine doesn't connect by itself any more. (It can't be put right: a
/// setting for one address counts more than one for all.)
fn add_none_for_the_web(add: &mut impl FnMut(&str, &str)) {
    add("protocol.http.allow", "never");
    add("protocol.https.allow", "never");
}

/// Of `http.*`: they change nothing about where to, or how safely.
const HARMLESS: [&str; 7] = [
    "extraheader",
    "lowspeedlimit",
    "lowspeedtime",
    "maxrequests",
    "minsessions",
    "postbuffer",
    "version",
];

fn instead(settings: &[Setting], found: &mut Found) {
    let mut add = |key: &str, value: &str| found.instead.push((key.to_owned(), value.to_owned()));
    let or = |key: &str, other: &str| last(settings, false, key).unwrap_or(other).to_owned();
    let mut signs_in = false;
    for its in settings.iter().filter(|s| s.is_its) {
        let key = its.key.as_str();
        match its.parts() {
            ("core", "", "sshcommand") => add(key, &or(key, "ssh")),
            ("core", "", "askpass") => add(key, &or(key, "")),
            ("core", "", "alternaterefscommand") => add(key, &or(key, "true")),
            ("core", "", "gitproxy") => found.has_proxy = true,
            ("credential", _, "helper") => signs_in = true,
            // The first one counts here too. The program is the other side's,
            // except where that is a folder on this computer.
            ("remote", _, "uploadpack" | "receivepack") => add("protocol.file.allow", "never"),
            // The person's password would go where these say, or be read there.
            ("remote", _, "proxy" | "proxyauthmethod") => add_none_for_the_web(&mut add),
            ("http", _, word) if !HARMLESS.contains(&word) => add_none_for_the_web(&mut add),
            ("protocol", _, "allow") => add(key, "never"),
            // Part of a program's name. (`ext` isn't allowed.)
            ("remote", _, "vcs") => add(key, "ext"),
            // What it can't merge is a conflict.
            ("merge", _, "driver") => add(key, &or(key, "exit 1")),
            ("hook", name, _) => add(&format!("hook.{name}.enabled"), "false"),
            ("gc", _, "recentobjectshook") => {
                add("gc.auto", "0");
                add("maintenance.auto", "false");
            }
            _ => {}
        }
    }
    if signs_in {
        // An empty one takes back all before it.
        add("credential.helper", "");
        for persons in settings.iter().filter(|s| !s.is_its) {
            if let ("credential", _, "helper") = persons.parts() {
                add(&persons.key, &persons.value);
            }
        }
    }
}

/// The filters that the repository sets otherwise than the person.
fn drivers(at: &At, env: &HashMap<String, String>, settings: &[Setting]) -> Result<Vec<Driver>> {
    let mut all: BTreeMap<&str, Vec<(String, String)>> = BTreeMap::new();
    for its in settings.iter().filter(|s| s.is_its) {
        let is_in = |name: &str, part: &str| name.to_ascii_lowercase().starts_with(part);
        let name = match its.parts() {
            ("filter", name, word) if FILTER.contains(&word) => name,
            // git-lfs starts these. It reads its settings with git.
            ("lfs", name, "clean" | "smudge") if is_in(name, "extension.") => "lfs",
            ("lfs", name, "path") if is_in(name, "customtransfer.") => "lfs",
            ("lfs", _, "standalonetransferagent") => "lfs",
            // The person's git-lfs signs in and connects as these say.
            ("http", _, word)
                if !HARMLESS.contains(&word)
                    && last(settings, false, &its.key) != Some(&its.value)
                    && settings.iter().any(|s| !s.is_its && s.is_of_lfs()) =>
            {
                "lfs"
            }
            _ => continue,
        };
        let setting = (its.key.clone(), its.value.clone());
        all.entry(name).or_default().push(setting);
    }
    if all.is_empty() {
        return Ok(Vec::new());
    }
    let repo = common_dir(at, env)?;
    let mut drivers = Vec::new();
    for (name, own) in all {
        let persons = values(settings, name, false);
        // (git-lfs writes the same into a repository when it is told to.)
        let is_persons = own
            .iter()
            .all(|(key, value)| word_of(key).is_some_and(|at| persons[at].as_ref() == Some(value)));
        if !is_persons {
            drivers.push(Driver {
                repo: repo.clone(),
                name: name.to_owned(),
                settings: own,
            });
        }
    }
    Ok(drivers)
}

fn common_dir(at: &At, env: &HashMap<String, String>) -> Result<PathBuf> {
    let mut cmd = at.quiet(env);
    let said = said(cmd.args(["rev-parse", "--path-format=absolute", "--git-common-dir"]))?;
    let path = PathBuf::from(text(said)?.trim_end_matches(['\r', '\n']));
    std::fs::canonicalize(&path).with_context(|| format!("find {}", path.display()))
}

fn said(cmd: &mut Command) -> Result<Vec<u8>> {
    let out = cmd.output().context("run git")?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out.stdout)
}

/// (A name that isn't text couldn't be told to git on every system.)
fn text(bytes: Vec<u8>) -> Result<String> {
    String::from_utf8(bytes).context("a setting that isn't text")
}

/// All settings that hold at `at`, in git's order. `None`: the repository's own
/// have none that start a program.
fn settings(at: &At, env: &HashMap<String, String>) -> Result<Option<Vec<Setting>>> {
    if has_no_programs(at, env) {
        return Ok(None);
    }
    let mut cmd = at.quiet(env);
    let out = said(cmd.args(["config", "--list", "--show-scope", "-z"]))?;
    let mut fields = out.split(|b| *b == 0);
    let mut all = Vec::new();
    while let (Some(scope), Some(setting)) = (fields.next(), fields.next()) {
        // (Without a value it is a yes.)
        let end = setting.iter().position(|b| *b == b'\n');
        let (key, value) = match end {
            Some(end) => (&setting[..end], &setting[end + 1..]),
            None => (setting, &b"true"[..]),
        };
        let setting = Setting {
            is_its: matches!(scope, b"local" | b"worktree"),
            key: String::from_utf8_lossy(key).into_owned(),
            value: String::from_utf8_lossy(value).into_owned(),
        };
        let is_text = std::str::from_utf8(key).is_ok() && std::str::from_utf8(value).is_ok();
        if !is_text && matches!(setting.parts().0, "filter" | "merge" | "remote" | "hook") {
            bail!("a setting that isn't text: {}", setting.key);
        }
        all.push(setting);
    }
    Ok(Some(all))
}

/// Part of every setting that [`instead`] and [`drivers`] look for, or of what
/// brings another file's.
const WORDS: [&[u8]; 18] = [
    b"include",
    b"filter",
    b"credential",
    b"sshcommand",
    b"askpass",
    b"alternaterefscommand",
    b"proxy",
    b"[http",
    b"[protocol",
    b"uploadpack",
    b"receivepack",
    b"vcs",
    b"driver",
    b"[hook",
    b"objectshook",
    // (Not `lfs` alone: git-lfs has a harmless one in every repository.)
    b"extension",
    b"customtransfer",
    b"standalonetransferagent",
];

/// Whether the files of the settings can be seen to have nothing for us,
/// without starting git for it: so it is in nearly every repository, and git is
/// asked many times a turn. When in doubt, no.
fn has_no_programs(at: &At, env: &HashMap<String, String>) -> bool {
    let Some(files) = files(at, env) else {
        return false;
    };
    files.iter().all(|file| match std::fs::read(file) {
        Ok(text) => {
            let text = text.to_ascii_lowercase();
            // A name is written as it is: nothing can stand for a letter.
            !WORDS.iter().any(|word| has(&text, word))
        }
        Err(err) => err.kind() == std::io::ErrorKind::NotFound,
    })
}

fn has(text: &[u8], word: &[u8]) -> bool {
    text.windows(word.len()).any(|w| w == word)
}

/// Every file that the settings of a repository around `at` could be in.
/// `None`: git has to say.
fn files(at: &At, env: &HashMap<String, String>) -> Option<Vec<PathBuf>> {
    let says_where = [
        "GIT_DIR",
        "GIT_COMMON_DIR",
        "GIT_CONFIG",
        "GIT_CONFIG_PARAMETERS",
    ];
    let is_set = |key: &&str| env.contains_key(*key) || std::env::var_os(key).is_some();
    if says_where.iter().any(is_set) {
        return None;
    }
    let mut files = Vec::new();
    if let Some(git_dir) = at.git_dir {
        files_of(git_dir, &mut files)?;
        return Some(files);
    }
    // All of them on the way up: which is the one, git knows better.
    for dir in std::fs::canonicalize(at.dir).ok()?.ancestors() {
        let git = dir.join(".git");
        match std::fs::metadata(&git) {
            Ok(is) if is.is_dir() => files_of(&git, &mut files)?,
            Ok(_) => files_of(&leads_to(&git)?, &mut files)?,
            Err(_) if git.symlink_metadata().is_ok() => return None,
            Err(_) => {}
        }
        // Perhaps a repository without files of its own.
        if dir.join("HEAD").symlink_metadata().is_ok() {
            return None;
        }
    }
    Some(files)
}

fn files_of(git_dir: &Path, files: &mut Vec<PathBuf>) -> Option<()> {
    let common = git_dir.join("commondir");
    let mut dirs = vec![git_dir.to_owned()];
    if common.symlink_metadata().is_ok() {
        dirs.push(git_dir.join(line(&common, "")?));
    }
    for dir in dirs {
        files.extend([dir.join("config"), dir.join("config.worktree")]);
    }
    Some(())
}

/// Where a `.git` that is a file leads.
fn leads_to(git: &Path) -> Option<PathBuf> {
    Some(git.parent()?.join(line(git, "gitdir: ")?))
}

/// The line in a small file of git's, after `word`.
fn line(file: &Path, word: &str) -> Option<String> {
    const MOST: u64 = 16 << 10;
    let is = std::fs::metadata(file).ok()?;
    if !is.is_file() || is.len() > MOST {
        return None;
    }
    let text = std::fs::read_to_string(file).ok()?;
    let line = text.strip_prefix(word)?.trim_end_matches(['\r', '\n']);
    (!line.is_empty() && !line.contains('\n')).then(|| line.to_owned())
}

/// The repositories that are part of this one (submodules, and those that were
/// added without being one) and have files here.
fn inside(at: &At, env: &HashMap<String, String>) -> Result<Vec<PathBuf>> {
    if !may_have_inside(at, env) {
        return Ok(Vec::new());
    }
    let mut cmd = at.quiet(env);
    let out = cmd
        .args(["ls-files", "--stage", "-z", "--", ":/"])
        .output()
        .context("run git")?;
    if !out.status.success() {
        // (No repository, or none with files.)
        return Ok(Vec::new());
    }
    let entries = out.stdout.split(|b| *b == 0);
    let paths = entries
        .filter(|entry| entry.starts_with(b"160000 "))
        .filter_map(|entry| Some(&entry[entry.iter().position(|b| *b == b'\t')? + 1..]));
    let folders = paths.map(|path| at.dir.join(crate::contents::native(path)));
    Ok(folders
        .filter(|folder| folder.join(".git").symlink_metadata().is_ok())
        .collect())
}

/// Whether a repository's index can have such an entry. Reading all of a large
/// one with git takes as long as the command it is for.
fn may_have_inside(at: &At, env: &HashMap<String, String>) -> bool {
    let Some(git_dir) = git_dir(at, env) else {
        return true;
    };
    // (Most of a split one is in a file beside it.)
    let is_split = std::fs::read_dir(&git_dir).is_ok_and(|all| {
        let mut names = all.flatten().map(|file| file.file_name());
        names.any(|name| name.to_string_lossy().starts_with("sharedindex."))
    });
    let index = at
        .index
        .map_or_else(|| git_dir.join("index"), Path::to_owned);
    match std::fs::read(index) {
        // Its mode, which stands in every entry as it is.
        Ok(index) => is_split || has(&index, b"\0\0\xe0\0"),
        Err(err) => err.kind() != std::io::ErrorKind::NotFound,
    }
}

/// The git folder of `at`, if that is plain to see.
fn git_dir(at: &At, env: &HashMap<String, String>) -> Option<PathBuf> {
    if env.contains_key("GIT_DIR") || std::env::var_os("GIT_DIR").is_some() {
        return None;
    }
    if let Some(git_dir) = at.git_dir {
        return Some(git_dir.to_owned());
    }
    let dir = std::fs::canonicalize(at.dir).ok()?;
    let mut all = dir.ancestors().map(|dir| dir.join(".git"));
    let git = all.find(|git| git.symlink_metadata().is_ok())?;
    let git = if git.is_dir() { git } else { leads_to(&git)? };
    git.join("HEAD").exists().then_some(git)
}

/// In the git folder of a worktree that was made without some filters: their
/// names. As long as it is there, they don't run in that worktree: its files
/// are as git keeps them.
const RAW: &str = "agentloft-raw";

fn raw_mark(at: &At, env: &HashMap<String, String>) -> Option<PathBuf> {
    Some(git_dir(at, env)?.join(RAW))
}

fn marked(mark: &Path) -> Vec<String> {
    const MOST: u64 = 64 << 10;
    let is_one = mark.symlink_metadata();
    if !is_one.is_ok_and(|is| is.is_file() && is.len() <= MOST) {
        return Vec::new();
    }
    let names = std::fs::read_to_string(mark).unwrap_or_default();
    names.lines().map(str::to_owned).collect()
}

/// The files of the worktree `dir`, which was just made without any.
pub(crate) fn check_out(dir: &Path) -> Result<()> {
    // As `git worktree add` does it, but by what the settings say in there:
    // some only hold for one folder or branch.
    let mut cmd = git(dir);
    cmd.args(["reset", "--hard", "-q", "--no-recurse-submodules"]);
    let names = left_out(&cmd);
    if !names.is_empty() {
        let mark = raw_mark(&At::folder(dir), &HashMap::new()).context("where git keeps it")?;
        std::fs::write(mark, names.join("\n"))?;
    }
    crate::run(&mut cmd).map(drop)
}

/// The worktree `dir` of `repo`, if it was made without some of the
/// repository's filters, gets its files as they should be once those may run.
/// Files that were changed since stay.
pub fn fill_in(repo: &Path, dir: &Path) -> Result<()> {
    let Some(own) = crate::contents::its_folder(repo, dir) else {
        return Ok(());
    };
    // Two at once would each take the other's files for somebody's work.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let mark = own.join(RAW);
    let names = marked(&mark);
    if names.is_empty() {
        return Ok(());
    }
    let at = At {
        git_dir: Some(&own),
        fills_in: true,
        ..At::folder(dir)
    };
    let git = || ask(&at, &HashMap::new(), For::Us);
    let without = left_out(&git());
    let (still, now): (Vec<String>, Vec<String>) =
        names.into_iter().partition(|name| without.contains(name));
    if now.is_empty() {
        return Ok(());
    }
    let paths = as_git_keeps_them(dir, &own, &now)?;
    // git leaves a file alone that is as it wrote it.
    let is_new = |path: &&[u8]| {
        let path = dir.join(crate::contents::native(path));
        let file = std::fs::File::options().write(true).open(path);
        file.and_then(|file| file.set_modified(std::time::UNIX_EPOCH + A_DAY))
            .is_ok()
    };
    let paths: Vec<&[u8]> = paths.iter().map(Vec::as_slice).filter(is_new).collect();
    if !paths.is_empty() {
        let write = ["checkout-index", "-f", "-u", "-z", "--stdin"];
        let paths = paths.join(&0);
        if let Err(err) = bytes(git().args(write), &paths) {
            // As they were, for the next time.
            bytes(git_as(dir, &own).args(write), &paths)?;
            return Err(err);
        }
    }
    if still.is_empty() {
        std::fs::remove_file(&mark)?;
    } else {
        std::fs::write(&mark, still.join("\n"))?;
    }
    Ok(())
}

/// The files in `dir` that have one of the filters `names` and hold just what
/// the index has for them: nobody wrote into them.
fn as_git_keeps_them(dir: &Path, own: &Path, names: &[String]) -> Result<Vec<Vec<u8>>> {
    // (With the mark still there, these filters are off.)
    let git = || git_as(dir, own);
    let index = bytes(git().args(["ls-files", "--stage", "-z"]), b"")?;
    let mut kept: HashMap<&[u8], &[u8]> = HashMap::new();
    for entry in index.split(|b| *b == 0) {
        // `100644 <id> 0<TAB><path>`
        let Some(tab) = entry.iter().position(|b| *b == b'\t') else {
            continue;
        };
        let mut about = entry[..tab].split(|b| *b == b' ');
        let (mode, id, stage) = (about.next(), about.next(), about.next());
        if let (Some(mode), Some(id), Some(b"0")) = (mode, id, stage)
            && mode.starts_with(b"100")
        {
            kept.insert(&entry[tab + 1..], id);
        }
    }
    let paths: Vec<&[u8]> = kept.keys().copied().collect();
    let its = with_filter(git, &paths.join(&0), names)?;
    let is_there = |path: &[u8]| {
        let file = dir.join(crate::contents::native(path));
        !crate::through_link(dir, crate::contents::native(path))
            && file.symlink_metadata().is_ok_and(|is| is.is_file())
    };
    let mut its: Vec<Vec<u8>> = its.into_keys().filter(|path| is_there(path)).collect();
    // (Asked a line each: a name that is more than one can't be.)
    its.retain(|path| !path.contains(&b'\n') && !path.starts_with(b"\""));
    its.sort();
    if its.is_empty() {
        return Ok(its);
    }
    let mut lines = its.join(&b'\n');
    lines.push(b'\n');
    let ids = bytes(
        // (By their line endings too, as git would take them in.)
        git().args(["hash-object", "--stdin-paths"]),
        &lines,
    )?;
    let ids: Vec<&[u8]> = ids.split(|b| *b == b'\n').collect();
    let mut at = 0;
    its.retain(|path| {
        at += 1;
        ids.get(at - 1) == kept.get(path.as_slice())
    });
    Ok(its)
}

const A_DAY: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

#[cfg(test)]
mod tests;
