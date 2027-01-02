// Added for Aere Agents.
//! How git is started, all of it in one place.
//!
//! A repository's own settings (`.git/config` and what that includes) can name
//! programs that git starts while it does something else: to sign in, to
//! connect, before and after a command, for each file it reads or writes. Who
//! types a git command in there asked for that. The engine asks git all day by
//! itself, so it doesn't follow them ([`git`]): no hooks, and what the
//! repository says about signing in, connecting and merging is as if it weren't
//! there. What the person set for themselves (`~/.gitconfig`) always counts,
//! but for their hooks: those are for what they do.
//!
//! Two things are different, since something is wrong without them. Whoever uses
//! this crate can say that a repository's own may run ([`programs`],
//! [`Driver::let_run`]):
//! - Filters (git-crypt, git-lfs set up for one repository). Until then git goes
//!   without ([`left_out`]), and whoever starts it leaves the files alone that
//!   have one ([`with_filter`]): they are in no snapshot, and nothing is written
//!   over them.
//! - How it signs in and connects (a key of its own for this one repository).
//!   Until then a fetch may fail ([`connects_otherwise`]).
//!
//! All of this is told to git as settings for one command. When a repository has
//! nothing to be told about, that takes no other git, and works with every
//! version of it. When it has, git is asked for all settings, once as long as
//! the files stay the same ([`KNOWN`]).

use anyhow::{Context as _, Result, bail};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::SystemTime;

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

/// [`git`] with another index than the repository's.
pub(crate) fn git_index(dir: &Path, index: &Path) -> Command {
    let at = At {
        index: Some(index),
        ..At::folder(dir)
    };
    ask(&at, &HashMap::new(), For::Us)
}

/// [`git`] for a command that looks at the files (`add`, `status`), and so into
/// the repositories inside this one. `index`: another one than its own.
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
    let git = || git_index(dir, &index);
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
    let mut out = crate::limit::output(cmd, Some(input))?;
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
        as_arguments(&mut cmd, ALWAYS.into_iter().chain(UNASKED));
        // A repository can leave some of itself out, to be fetched when it is
        // looked at. Nothing is allowed.
        cmd.env(ALLOWED, "none").env("GIT_NO_LAZY_FETCH", "1");
        cmd
    }

    /// git with nothing of ours.
    fn plain(&self, env: &HashMap<String, String>) -> Command {
        let mut cmd = crate::program::git(env.get("PATH").map(String::as_str));
        cmd.current_dir(as_git_reads(self.dir)).stdin(Stdio::null());
        #[cfg(test)]
        {
            only_the_repositorys_settings(&mut cmd);
            MADE.with(|made| made.set(made.get() + 1));
        }
        cmd.envs(env)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C");
        if let Some(own) = self.git_dir {
            cmd.env("GIT_DIR", as_git_reads(own))
                .env("GIT_WORK_TREE", as_git_reads(self.dir));
        }
        if let Some(index) = self.index {
            cmd.env("GIT_INDEX_FILE", index);
        }
        cmd
    }
}

#[cfg(test)]
thread_local! {
    /// How many gits were made ready here.
    static MADE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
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
const UNASKED: [(&str, &str); 9] = [
    // More places to fetch from, which can be files of this computer.
    ("fetch.bundleURI", ""),
    ("transfer.bundleURI", "false"),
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
    if who == For::Person {
        crate::limit::none(&mut cmd);
    }
    let told = match tell(at, env, who) {
        Ok(told) => told,
        Err(err) => {
            // Not without knowing.
            tracing::debug!(dir = %at.dir.display(), "a repository's settings: {err:#}");
            stop(&mut cmd, &err);
            return cmd;
        }
    };
    cmd.envs(told.env);
    if told.own.is_empty() {
        as_arguments(&mut cmd, told.always);
    } else {
        let count = env
            .get(COUNT)
            .cloned()
            .or_else(|| std::env::var(COUNT).ok());
        cmd.envs(counted(count.as_deref(), &all_of(&told.always, told.own)));
    }
    cmd
}

/// The environment, on top of `env` and nothing else, in which another program
/// starts git at `dir` as the engine would.
pub fn for_another(
    dir: &Path,
    env: &HashMap<String, String>,
) -> Result<impl Iterator<Item = (String, OsString)> + use<>> {
    if crate::program::needs_tools() {
        bail!("{}", crate::program::NEEDS_TOOLS);
    }
    let at = At {
        looks_inside: true,
        ..At::folder(dir)
    };
    let mut told = tell(&at, env, For::Us)?;
    let mut settings = Vec::new();
    if told.own.is_empty() {
        // How git hands its own arguments on, which every git knows.
        const KEY: &str = "GIT_CONFIG_PARAMETERS";
        let before = env.get(KEY).cloned().into_iter();
        let ours = told
            .always
            .iter()
            .map(|(key, value)| format!("'{key}={value}'"));
        let all: Vec<String> = before.chain(ours).collect();
        told.env.push((KEY.to_owned(), all.join(" ").into()));
    } else {
        let count = env.get(COUNT).map(String::as_str);
        settings = counted(count, &all_of(&told.always, told.own));
    }
    let settings = settings.into_iter().map(|(key, value)| (key, value.into()));
    Ok(told.env.into_iter().chain(settings))
}

/// What git is told for one command.
struct Told {
    always: Vec<(&'static str, &'static str)>,
    /// Because of what the repository says: these come after the others.
    own: Vec<(String, String)>,
    env: Vec<(String, OsString)>,
}

fn tell(at: &At, env: &HashMap<String, String>, who: For) -> Result<Told> {
    let found = look(at, env)?;
    let mut told = Told {
        always: ALWAYS.to_vec(),
        own: Vec::new(),
        env: Vec::new(),
    };
    let mut set = |key: &str, value: OsString| told.env.push((key.to_owned(), value));
    if let Some(place) = found.place {
        set("GIT_DIR", as_git_reads(&place.git_dir).into());
        set("GIT_WORK_TREE", as_git_reads(&place.top).into());
    }
    if found.is_whole {
        // Else git may put another in its place, by what it kept of its folders.
        told.always.push(("index.sparse", "false"));
    }
    if who == For::Us {
        told.always.extend(UNASKED);
        // An address can name any program called `git-remote-…`. Now only those
        // that git knows, or the person allowed.
        set("GIT_PROTOCOL_FROM_USER", "0".into());
        told.own.extend(found.instead);
        if found.has_proxy {
            set("GIT_PROXY_COMMAND", "".into());
        }
    }
    let mut names = Vec::new();
    for (name, driver) in found.drivers {
        told.own.extend(driver.settings(&name));
        if driver == Instead::Nothing {
            names.push(name);
        }
    }
    if who == For::Us
        && let Some(allowed) = still_allowed(env, &told.always, &told.own)
    {
        set(ALLOWED, allowed.into());
    }
    if !names.is_empty() {
        set(LEFT_OUT, names.join("\n").into());
    }
    Ok(told)
}

const ALLOWED: &str = "GIT_ALLOW_PROTOCOL";

/// [`ALLOWED`] counts more than every `protocol.*.allow`: it loses what we turn
/// off.
fn still_allowed(
    env: &HashMap<String, String>,
    always: &[(&str, &str)],
    own: &[(String, String)],
) -> Option<String> {
    let allowed = env.get(ALLOWED).cloned();
    let allowed = allowed.or_else(|| std::env::var(ALLOWED).ok())?;
    let own = own.iter().map(|(k, v)| (k.as_str(), v.as_str()));
    let all: Vec<(&str, &str)> = always.iter().copied().chain(own).collect();
    let is_off = |name: &&str| all.contains(&(&format!("protocol.{name}.allow"), "never"));
    let left: Vec<&str> = allowed.split(':').filter(|name| !is_off(name)).collect();
    Some(left.join(":"))
}

/// Windows' way to write what a path really is (`\\?\C:\x`), which git doesn't
/// read, without what makes it so.
fn as_git_reads(path: &Path) -> &Path {
    let plain = path.to_str().and_then(|path| path.strip_prefix(r"\\?\"));
    let plain = plain.filter(|path| path.as_bytes().get(1) == Some(&b':'));
    plain.map_or(path, Path::new)
}

/// Every git knows this way to be told a setting.
fn as_arguments<'a>(cmd: &mut Command, settings: impl IntoIterator<Item = (&'a str, &'a str)>) {
    for (key, value) in settings {
        cmd.arg("-c").arg(format!("{key}={value}"));
    }
}

/// `cmd` does nothing but say why: any git ends at a setting that is none.
fn stop(cmd: &mut Command, why: &anyhow::Error) {
    let why = why.to_string().replace(['.', '=', '\n', '\0'], " ");
    let why: String = why.chars().take(200).collect();
    cmd.arg("-c").arg(format!("stopped: {why}"));
}

const COUNT: &str = "GIT_CONFIG_COUNT";

/// All of them one way: arguments would count more.
fn all_of(always: &[(&str, &str)], own: Vec<(String, String)>) -> Vec<(String, String)> {
    let always = always.iter().map(|(k, v)| ((*k).into(), (*v).into()));
    always.chain(own).collect()
}

/// Adds settings to those the environment has (`count` of them). Only git from
/// 2.31 on takes them ([`HEARD`]), but as an argument a name with a `=` in it
/// can't be said.
fn counted(count: Option<&str>, settings: &[(String, String)]) -> Vec<(String, String)> {
    let first: usize = count.and_then(|n| n.trim().parse().ok()).unwrap_or(0);
    let mut all = vec![(COUNT.to_owned(), (first + settings.len()).to_string())];
    for (at, (key, value)) in settings.iter().enumerate() {
        all.push((format!("GIT_CONFIG_KEY_{}", first + at), key.clone()));
        all.push((format!("GIT_CONFIG_VALUE_{}", first + at), value.clone()));
    }
    all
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

/// What a repository's own settings have git start: a filter, for each file that
/// has it, or what is there to sign in and connect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Driver {
    /// The repository's `.git`, which all its worktrees share.
    pub repo: PathBuf,
    /// The filter's. `None`: it is how git signs in and connects.
    pub filter: Option<String>,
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
    /// What stands for all of it: another place or another word is another one.
    /// (There can be a password in the settings.)
    pub fn print(&self) -> String {
        let all = format!("{:?}", (&self.repo, &self.filter, &self.settings));
        format!("{:x}", Sha256::digest(all))
    }

    pub fn may_run(&self) -> bool {
        may_run().contains_key(&self.print())
    }

    pub fn let_run(&self) -> Lets {
        let_run(&self.print())
    }
}

/// What the settings of `dir`'s own repository bring that may run after a yes,
/// and that the person doesn't have for themselves.
pub fn programs(dir: &Path) -> Result<Vec<Driver>> {
    programs_as(dir, &HashMap::new())
}

/// Whether the repository around `dir` has a file with this filter: without one
/// it never runs.
pub fn has_filtered_files(dir: &Path, filter: &str) -> bool {
    let mut cmd = git(dir);
    cmd.args([
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
    ]);
    let its = format!(":(top,attr:filter={filter})");
    // (When in doubt.)
    bytes(cmd.arg("--").arg(its), b"").map_or(true, |files| !files.is_empty())
}

fn programs_as(dir: &Path, env: &HashMap<String, String>) -> Result<Vec<Driver>> {
    let at = At::folder(dir);
    let Some(settings) = settings(&at, env)? else {
        return Ok(Vec::new());
    };
    drivers(&at, env, &settings)
}

/// Whether git, asked by the engine, doesn't connect as the repository's own
/// settings say.
pub(crate) fn connects_otherwise(dir: &Path, env: &HashMap<String, String>) -> bool {
    let at = At::folder(dir);
    let Ok(Some(settings)) = settings(&at, env) else {
        return false;
    };
    let is_off = |its: &Setting| match its.parts() {
        ("protocol", _, "allow") | ("remote", _, "vcs") => true,
        _ => connects(&settings.all, its),
    };
    if !settings.all.iter().any(|s| s.is_its && is_off(s)) {
        return false;
    }
    let its = drivers(&at, env, &settings).unwrap_or_default();
    !its.iter().any(|its| its.filter.is_none() && its.may_run())
}

/// What to tell git because of what the repository says.
#[derive(Default)]
struct Found {
    /// The repository says that its files are elsewhere: this is where git works
    /// all the same.
    place: Option<Nearest>,
    /// An index, here or inside, was read as one with an entry for each file.
    is_whole: bool,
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
        if let Some(place) = settings.elsewhere(at, env)? {
            if depth > 0 && !place.is_its_own(env)? {
                // (git starts itself there, and would follow it.)
                bail!("a repository inside this one whose files are elsewhere");
            }
            if depth == 0 {
                found.place = Some(place);
            }
        }
        let mut drivers = drivers(at, env, &settings)?;
        let connection = drivers.pop_if(|last| last.filter.is_none());
        // (Nothing connects from inside another one.)
        let may_connect = depth == 0 && connection.is_some_and(|its| its.may_run());
        let settings = &settings.all;
        instead(settings, may_connect, found);
        let raw = match depth == 0 && !at.fills_in && !drivers.is_empty() {
            true => raw_mark(at, env).map_or_else(Vec::new, |mark| marked(&mark)),
            false => Vec::new(),
        };
        for driver in drivers {
            let Some(name) = driver.filter.clone() else {
                continue;
            };
            if driver.may_run() && !raw.contains(&name) {
                if depth == 0 {
                    let runs = values(settings, &name, true);
                    found.runs.insert(name, runs);
                }
                continue;
            }
            let persons = values(settings, &name, false);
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
    let place = match depth {
        0 => found.place.clone(),
        _ => None,
    };
    let there = place.as_ref().map(|place| At {
        index: at.index,
        ..place.at()
    });
    let inside = inside(there.as_ref().unwrap_or(at), env)?;
    found.is_whole |= inside.is_none();
    for inside in inside.unwrap_or_default() {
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

/// Of `credential.*`. The others tell the person's own helper which program shows
/// its window, or where it keeps a password, or turn off what git checks.
const HARMLESS_TO_SIGN_IN: [&str; 2] = ["username", "usehttppath"];

/// Whether `its` is one of the repository's own by which git signs in and
/// connects, and the person doesn't have the same.
fn connects(all: &[Setting], its: &Setting) -> bool {
    let is_one = match its.parts() {
        ("core", "", word) => matches!(word, "sshcommand" | "askpass" | "gitproxy"),
        ("credential", _, "helper") => {
            // (All of them are asked, one after the other.)
            let is_same = |s: &Setting| !s.is_its && s.key == its.key && s.value == its.value;
            return !all.iter().any(is_same);
        }
        ("credential", _, word) => !HARMLESS_TO_SIGN_IN.contains(&word),
        ("remote", _, "uploadpack" | "receivepack" | "proxy" | "proxyauthmethod") => true,
        ("http", _, word) => !HARMLESS.contains(&word),
        // What is in it comes into this one, where an agent can read it.
        ("remote", _, "url") => is_here(&its.value) && its.value != ".",
        ("url", other, "insteadof") => is_here(other),
        _ => false,
    };
    is_one && last(all, false, &its.key) != Some(&its.value)
}

/// Whether git could take this address for a folder of this computer.
fn is_here(url: &str) -> bool {
    match url.split_once(':') {
        // (Or it becomes one with what comes after it: `file:` and `///x`.)
        Some((before, _)) => {
            let is_drive = before.len() == 1 && before.as_bytes()[0].is_ascii_alphabetic();
            is_drive
                || before.is_empty()
                || before.eq_ignore_ascii_case("file")
                || before.contains(['/', '\\'])
        }
        None => true,
    }
}

/// See [`has_address`].
fn has_address_in(settings: &[Setting], remote: &str) -> bool {
    let key = format!("remote.{remote}.url");
    let last = settings.iter().rfind(|s| s.key == key);
    last.is_some_and(|url| !url.value.is_empty())
}

/// `may_connect`: as the repository says it.
fn instead(settings: &[Setting], may_connect: bool, found: &mut Found) {
    let mut add = |key: &str, value: &str| found.instead.push((key.to_owned(), value.to_owned()));
    let or = |key: &str, other: &str| last(settings, false, key).unwrap_or(other).to_owned();
    let mut signs_in = false;
    for its in settings.iter().filter(|s| s.is_its) {
        let key = its.key.as_str();
        let as_it_says = may_connect || !connects(settings, its);
        match its.parts() {
            ("core", "", "sshcommand" | "askpass" | "gitproxy")
            | ("credential", _, _)
            | ("remote", _, "uploadpack" | "receivepack" | "proxy" | "proxyauthmethod")
            | ("http", _, _)
            | ("remote", _, "url")
            | ("url", _, _)
                if as_it_says => {}
            ("remote", _, "url") | ("url", _, _) => add("protocol.file.allow", "never"),
            // What is missing is fetched from there, whenever git wants it.
            ("remote", name, "promisor" | "partialclonefilter")
                if !has_address_in(settings, name) =>
            {
                add("protocol.file.allow", "never");
            }
            ("extensions", "", "partialclone") if !has_address_in(settings, &its.value) => {
                add("protocol.file.allow", "never");
            }
            ("core", "", "sshcommand") => add(key, &or(key, "ssh")),
            ("core", "", "askpass") => add(key, &or(key, "")),
            ("core", "", "alternaterefscommand") => add(key, &or(key, "true")),
            ("core", "", "gitproxy") => found.has_proxy = true,
            ("credential", _, "helper") => signs_in = true,
            ("credential", _, _) => add_none_for_the_web(&mut add),
            // The first one counts here too. The program is the other side's,
            // except where that is a folder on this computer.
            ("remote", _, "uploadpack" | "receivepack") => add("protocol.file.allow", "never"),
            // The person's password would go where these say, or be read there.
            ("remote", _, "proxy" | "proxyauthmethod") => add_none_for_the_web(&mut add),
            ("http", _, word) if !HARMLESS.contains(&word) => add_none_for_the_web(&mut add),
            ("protocol", _, "allow") => add(key, "never"),
            // Part of a program's name. (`ext` isn't allowed.)
            ("remote", _, "vcs") => add(key, "ext"),
            // The usual way to say that ours is right. It starts nothing.
            ("merge", _, "driver") if its.value == "true" => {}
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

/// What the repository sets otherwise than the person: its filters, and last how
/// it connects.
fn drivers(at: &At, env: &HashMap<String, String>, its: &Settings) -> Result<Vec<Driver>> {
    let settings = &its.all[..];
    let mut all: BTreeMap<&str, Vec<(String, String)>> = BTreeMap::new();
    let connection: Vec<(String, String)> = (settings.iter())
        .filter(|s| s.is_its && connects(settings, s))
        .map(|s| (s.key.clone(), s.value.clone()))
        .collect();
    for its in settings.iter().filter(|s| s.is_its) {
        let is_in = |name: &str, part: &str| name.to_ascii_lowercase().starts_with(part);
        let name = match its.parts() {
            ("filter", name, word) if FILTER.contains(&word) => name,
            // git-lfs starts these. It reads its settings with git.
            // (Arguments are read by a shell too.)
            ("lfs", name, _) if is_in(name, "extension.") => "lfs",
            ("lfs", name, _) if is_in(name, "customtransfer.") => "lfs",
            // (And it writes where the last one says.)
            ("lfs", _, "standalonetransferagent" | "storage") => "lfs",
            // git-lfs signs in and connects as these say.
            ("http", _, word)
                if !HARMLESS.contains(&word)
                    && last(settings, false, &its.key) != Some(&its.value)
                    && settings.iter().any(Setting::is_of_lfs) =>
            {
                "lfs"
            }
            _ => continue,
        };
        let setting = (its.key.clone(), its.value.clone());
        all.entry(name).or_default().push(setting);
    }
    if all.is_empty() && connection.is_empty() {
        return Ok(Vec::new());
    }
    let repo = match its.repo.get() {
        Some(repo) => repo,
        None => {
            let repo = match &its.nearest {
                Some(nearest) => common_dir(&nearest.at(), env)?,
                None => common_dir(at, env)?,
            };
            its.repo.get_or_init(|| repo)
        }
    };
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
                filter: Some(name.to_owned()),
                settings: own,
            });
        }
    }
    if !connection.is_empty() {
        drivers.push(Driver {
            repo: repo.clone(),
            filter: None,
            settings: connection,
        });
    }
    Ok(drivers)
}

/// Whether the settings have an address for a remote. For one without, git looks
/// in places of its own from before, and then takes the name for a folder: nobody
/// would be asked about that.
pub(crate) fn has_address(repo: &Path, remote: &str) -> bool {
    let key = format!("remote.{remote}.url");
    let urls = crate::run(git(repo).args(["config", "-z", "--get-all", &key]));
    // (An empty one takes back those before it.)
    let last = |urls: String| urls.strip_suffix('\0')?.rsplit('\0').next().map(str::len);
    urls.ok().and_then(last).is_some_and(|len| len > 0)
}

fn common_dir(at: &At, env: &HashMap<String, String>) -> Result<PathBuf> {
    let mut cmd = at.quiet(env);
    let said = said(cmd.args(["rev-parse", "--path-format=absolute", "--git-common-dir"]))?;
    let path = PathBuf::from(text(said)?.trim_end_matches(['\r', '\n']));
    std::fs::canonicalize(&path).with_context(|| format!("find {}", path.display()))
}

fn said(cmd: &mut Command) -> Result<Vec<u8>> {
    let out = crate::limit::output(cmd, None)?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out.stdout)
}

/// (A name that isn't text couldn't be told to git on every system.)
fn text(bytes: Vec<u8>) -> Result<String> {
    String::from_utf8(bytes).context("a setting that isn't text")
}

/// All settings that hold at one place, in git's order.
struct Settings {
    all: Vec<Setting>,
    /// Which repository's they are, if that is sure.
    nearest: Option<Nearest>,
    /// [`common_dir`], once somebody wanted it.
    repo: OnceLock<PathBuf>,
    /// [`Nearest::ask`], once somebody wanted it.
    place: OnceLock<Nearest>,
}

impl Settings {
    /// Where the files of the repository are, if it says that they are somewhere
    /// else, or could.
    fn elsewhere(&self, at: &At, env: &HashMap<String, String>) -> Result<Option<Nearest>> {
        let is_one = |its: &&Setting| its.is_its && its.key == "core.worktree";
        let mut all = self.all.iter().filter(is_one).peekable();
        if at.git_dir.is_some() || all.peek().is_none() {
            return Ok(None);
        }
        let place = match self.place.get() {
            Some(place) => place,
            None => {
                let place = Nearest::ask(at, env)?;
                self.place.get_or_init(|| place)
            }
        };
        // Which of them counts depends on the file it is in. A folder can be
        // another one the next time.
        let is_here = all.all(|its| leads_back(&place.git_dir, &its.value, &place.top));
        Ok((!is_here).then(|| place.clone()))
    }
}

/// `None`: the repository's own have none that start a program.
fn settings(at: &At, env: &HashMap<String, String>) -> Result<Option<Arc<Settings>>> {
    let own = Own::of(at, env);
    if let Some(own) = &own
        && !own.texts.iter().any(Its::has_some)
    {
        return Ok(None);
    }
    let place = Place::of(at, env);
    if let Some(own) = &own
        && let Some(known) = known().get(&place)
        && known.holds(own)
    {
        return Ok(Some(known.settings.clone()));
    }
    let nearest = own.as_ref().and_then(|own| own.nearest.clone());
    let asked = match &nearest {
        Some(nearest) => ask_all(&nearest.at(), env)?,
        None => ask_all(at, env)?,
    };
    // (git says nothing of a folder's settings that it takes for none.)
    let is_told = asked.0.iter().any(|setting| setting.is_its);
    let is_named = nearest.is_some() || at.git_dir.is_some();
    let (asked, is_sure) = match is_told || nearest.is_none() {
        true => (asked, is_told && is_named),
        // They may count the next moment.
        false if own.as_ref().is_some_and(Own::has_programs_nearby) => {
            bail!("not a repository that git takes")
        }
        // Then it takes one around it instead.
        false => (ask_all(at, env)?, false),
    };
    let (all, others) = asked;
    let settings = Arc::new(Settings {
        all,
        nearest: nearest.filter(|_| is_sure),
        repo: OnceLock::new(),
        place: OnceLock::new(),
    });
    // (What git read may be newer than what was read here.)
    if let (Some(own), Some(others), true) = (own, others, is_sure)
        && Own::of(at, env).as_ref() == Some(&own)
    {
        let mut all = known();
        if all.len() >= MOST_KNOWN {
            all.clear();
        }
        let settings = settings.clone();
        all.insert(
            place,
            Known {
                own,
                others,
                settings,
            },
        );
    }
    Ok(Some(settings))
}

/// What the repositories around a place say of themselves.
#[derive(PartialEq)]
struct Own {
    /// Their settings.
    texts: Vec<Its>,
    /// The one that git takes, if it takes it for one.
    nearest: Option<Nearest>,
    /// Whether it does goes by these.
    signs: Vec<Sign>,
}

/// Where a file of settings could be: see [`Its`].
struct ItsPlace {
    top: PathBuf,
    file: PathBuf,
    is_shared: bool,
}

/// A file of settings.
#[derive(PartialEq)]
struct Its {
    /// The folder with the `.git` that leads to it.
    top: PathBuf,
    file: PathBuf,
    /// Its settings are for more than this folder, and what they say of a place
    /// git reads from another one.
    is_shared: bool,
    /// `None`: it isn't there.
    text: Option<Vec<u8>>,
}

impl Its {
    /// `None`: it can't be read.
    fn read(place: ItsPlace) -> Option<Self> {
        let ItsPlace {
            top,
            file,
            is_shared,
        } = place;
        let text = text_of(&file, MOST_SETTINGS)?;
        Some(Self {
            top,
            file,
            is_shared,
            text,
        })
    }

    /// There may be something for us in it.
    fn has_some(&self) -> bool {
        let git_dir = self.file.parent().filter(|_| !self.is_shared);
        let leads_back = |to: &str| git_dir.is_some_and(|dir| leads_back(dir, to, &self.top));
        let text = self.text.as_ref();
        text.is_some_and(|text| !has_no_programs(text, leads_back))
    }
}

/// Whether the `core.worktree` of a git folder is plainly the folder it is for.
fn leads_back(git_dir: &Path, to: &str, top: &Path) -> bool {
    plain(git_dir, to).is_some_and(|to| is_same(&to, top))
}

fn is_same(one: &Path, other: &Path) -> bool {
    #[cfg(unix)]
    {
        // (On a Mac one folder can be written in many ways.)
        use std::os::unix::fs::MetadataExt as _;
        let id = |path: &Path| std::fs::metadata(path).map(|is| (is.dev(), is.ino())).ok();
        id(one).is_some_and(|its| Some(its) == id(other))
    }
    #[cfg(not(unix))]
    {
        let real = |path: &Path| std::fs::canonicalize(path).ok();
        real(one).is_some_and(|its| Some(its) == real(other))
    }
}

#[derive(Clone, PartialEq)]
struct Nearest {
    /// Where its files are.
    top: PathBuf,
    git_dir: PathBuf,
}

impl Nearest {
    /// The one that git takes when nobody says which: it fails for one that it
    /// refuses, as somebody else's.
    fn ask(at: &At, env: &HashMap<String, String>) -> Result<Self> {
        let said = said(at.quiet(env).args(["rev-parse", "--absolute-git-dir"]))?;
        let git_dir = PathBuf::from(text(said)?.trim_end_matches(['\r', '\n']));
        let dir = std::fs::canonicalize(at.dir)?;
        let leads_there = |dir: &&Path| {
            let git = dir.join(".git");
            // (However it is said: this is only held against git's word.)
            let git = match git.is_dir() {
                true => Some(git),
                false => std::fs::canonicalize(&git)
                    .ok()
                    .and_then(|file| line(&file, "gitdir: "))
                    .map(|to| dir.join(to)),
            };
            git.is_some_and(|git| is_same(&git, &git_dir))
        };
        let top = dir.ancestors().find(leads_there);
        let top = top.context("a repository whose files are elsewhere")?;
        Ok(Self {
            top: top.to_owned(),
            git_dir,
        })
    }

    /// Whether git, started there, works there: a setting that is shared with
    /// others needn't count.
    fn is_its_own(&self, env: &HashMap<String, String>) -> Result<bool> {
        let at = At::folder(&self.top);
        let said = said(at.quiet(env).args(["rev-parse", "--show-toplevel"]))?;
        let top = text(said)?;
        Ok(is_same(
            Path::new(top.trim_end_matches(['\r', '\n'])),
            &self.top,
        ))
    }

    /// git told where it is: it never looks further up.
    fn at(&self) -> At<'_> {
        At {
            git_dir: Some(&self.git_dir),
            ..At::folder(&self.top)
        }
    }
}

/// A file or folder, what it may be used for, and what is in the file.
type Sign = (PathBuf, Option<std::fs::Permissions>, Option<Vec<u8>>);

impl Own {
    /// `None`: git has to say.
    fn of(at: &At, env: &HashMap<String, String>) -> Option<Self> {
        let (files, nearest) = files(at, env)?;
        let texts: Vec<Its> = files.into_iter().map(Its::read).collect::<Option<_>>()?;
        let git_dir = at.git_dir.or(nearest.as_ref().map(|its| &*its.git_dir));
        // (Nobody needs them for a repository that brings nothing.)
        let signs = match git_dir.filter(|_| texts.iter().any(Its::has_some)) {
            Some(git_dir) => signs(git_dir)?,
            None => Vec::new(),
        };
        Some(Self {
            texts,
            nearest,
            signs,
        })
    }

    /// The nearest one brings something itself.
    fn has_programs_nearby(&self) -> bool {
        let Some(dirs) = self.nearest.as_ref().and_then(|its| dirs_of(&its.git_dir)) else {
            return false;
        };
        let is_near = |its: &&Its| dirs.iter().any(|dir| its.file.parent() == Some(dir));
        self.texts.iter().filter(is_near).any(Its::has_some)
    }
}

/// What git looks at to see whether a folder is a repository's.
fn signs(git_dir: &Path) -> Option<Vec<Sign>> {
    let common = dirs_of(git_dir)?.pop()?;
    let head = git_dir.join("HEAD");
    let text = text_of(&head, MOST_LINE)?;
    let may = |path: PathBuf| {
        let may = std::fs::metadata(&path).ok().map(|is| is.permissions());
        (path, may, None)
    };
    Some(vec![
        (head, None, text),
        may(git_dir.to_owned()),
        may(common.join("objects")),
        may(common.join("refs")),
        may(common),
    ])
}

/// More than any file of settings has.
const MOST_SETTINGS: u64 = 4 << 20;

/// What is in a file of a repository, if it is there. `None`: git has to say.
/// That goes for whatever isn't an ordinary file: a link can lead somewhere else
/// for git than for us, and a device never ends.
fn text_of(file: &Path, most: u64) -> Option<Option<Vec<u8>>> {
    use std::io::Read as _;
    let mut open = std::fs::File::options();
    open.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        open.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(not(unix))]
    if file.is_symlink() {
        return None;
    }
    let file = match open.open(file) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Some(None),
        Err(_) => return None,
    };
    let is = file.metadata().ok()?;
    if !is.is_file() || is.len() > most {
        return None;
    }
    let mut text = Vec::new();
    // (It may be growing.)
    file.take(most + 1).read_to_end(&mut text).ok()?;
    (text.len() as u64 <= most).then_some(Some(text))
}

/// What git said about the settings of a repository that brings something. Git
/// is asked many times a turn, and this would double that.
static KNOWN: OnceLock<Mutex<HashMap<Place, Known>>> = OnceLock::new();

const MOST_KNOWN: usize = 100;

fn known() -> std::sync::MutexGuard<'static, HashMap<Place, Known>> {
    let all = KNOWN.get_or_init(Mutex::default);
    all.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where git was asked, and in which environment.
#[derive(PartialEq, Eq, Hash)]
struct Place {
    dir: PathBuf,
    git_dir: Option<PathBuf>,
    env: Vec<(String, String)>,
}

impl Place {
    fn of(at: &At, env: &HashMap<String, String>) -> Self {
        let counts = |key: &str| key.starts_with("GIT_") || HOMES.contains(&key);
        let env = env.iter().filter(|(key, _)| counts(key));
        let mut env: Vec<_> = env.map(|(k, v)| (k.clone(), v.clone())).collect();
        env.sort();
        Self {
            dir: at.dir.to_owned(),
            git_dir: at.git_dir.map(Path::to_owned),
            env,
        }
    }
}

struct Known {
    /// Word for word: what is said about them must be about these.
    own: Own,
    /// The person's, by when they were written.
    others: Vec<(PathBuf, Stamp)>,
    settings: Arc<Settings>,
}

impl Known {
    fn holds(&self, own: &Own) -> bool {
        self.own == *own && (self.others.iter()).all(|(file, then)| stamp(file) == *then)
    }
}

type Stamp = Option<(u64, SystemTime)>;

fn stamp(file: &Path) -> Stamp {
    let is = std::fs::metadata(file).ok()?;
    Some((is.len(), is.modified().ok()?))
}

/// Where the person's settings can be under.
const HOMES: [&str; 3] = ["HOME", "USERPROFILE", "XDG_CONFIG_HOME"];

/// The files where the person could have settings, whether they are there or not.
fn persons_files(env: &HashMap<String, String>) -> Vec<PathBuf> {
    let var = |key: &str| {
        let its = env.get(key).map(PathBuf::from);
        its.or_else(|| std::env::var_os(key).map(PathBuf::from))
    };
    let mut all: Vec<PathBuf> = HOMES[..2]
        .iter()
        .filter_map(|key| var(key))
        .flat_map(|home| [home.join(".gitconfig"), home.join(".config/git/config")])
        .collect();
    all.extend(var("XDG_CONFIG_HOME").map(|dir| dir.join("git/config")));
    all.extend(var("GIT_CONFIG_GLOBAL"));
    all
}

/// All settings as git tells them, and the files that weren't looked into here.
/// `None` instead of these: it may be otherwise the next time, whatever the files
/// say.
#[expect(clippy::type_complexity, reason = "one of a kind")]
fn ask_all(
    at: &At,
    env: &HashMap<String, String>,
) -> Result<(Vec<Setting>, Option<Vec<(PathBuf, Stamp)>>)> {
    let mut others = persons_files(env);
    let stamps: HashMap<PathBuf, Stamp> = (others.drain(..))
        .map(|file| (file.clone(), stamp(&file)))
        .collect();
    let mut cmd = at.quiet(env);
    let count = env
        .get(COUNT)
        .cloned()
        .or_else(|| std::env::var(COUNT).ok());
    let heard = [(HEARD.to_owned(), "true".to_owned())];
    cmd.envs(counted(count.as_deref(), &heard));
    cmd.args(["config", "--list", "--show-scope", "--show-origin", "-z"]);
    let out = match said(&mut cmd) {
        Ok(out) => out,
        // (Known since 2.26.)
        Err(err) if err.to_string().contains("show-scope") => bail!(TOO_OLD),
        Err(err) => return Err(err),
    };
    let mut fields = out.split(|b| *b == 0);
    let (mut all, mut stays, mut is_heard) = (Vec::new(), true, false);
    let mut stamps = stamps;
    while let (Some(scope), Some(origin), Some(setting)) =
        (fields.next(), fields.next(), fields.next())
    {
        // (Without a value it is a yes.)
        let end = setting.iter().position(|b| *b == b'\n');
        let (key, value) = match end {
            Some(end) => (&setting[..end], &setting[end + 1..]),
            None => (setting, &b"true"[..]),
        };
        let setting = Setting {
            // (Apple's git says `unknown` of its own file, which is no less
            // the computer's.)
            is_its: matches!(scope, b"local" | b"worktree"),
            key: String::from_utf8_lossy(key).into_owned(),
            value: String::from_utf8_lossy(value).into_owned(),
        };
        is_heard |= scope == b"command" && setting.key == HEARD;
        let is_text = std::str::from_utf8(key).is_ok() && std::str::from_utf8(value).is_ok();
        let (section, when, word) = setting.parts();
        let counts = || {
            matches!(section, "filter" | "merge" | "remote" | "hook" | "lfs")
                || (setting.is_its && matters(section, word, &setting.value, |_| false))
        };
        if !is_text && counts() {
            bail!("a setting that isn't text: {}", setting.key);
        }
        let origin = std::str::from_utf8(origin).ok();
        stays &= origin.is_some();
        let file = origin.and_then(|origin| origin.strip_prefix("file:"));
        if !setting.is_its
            && let Some(file) = file
        {
            let file = Path::new(file);
            stays &= file.is_absolute();
            stamps.entry(file.to_owned()).or_insert_with(|| stamp(file));
        }
        if matches!(section, "include" | "includeif") {
            // Another file of the repository's isn't looked into here, and the
            // branch changes.
            let path = included(&setting.value, file.map(Path::new), env);
            stays &= is_text && !setting.is_its && !when.starts_with("onbranch:") && path.is_some();
            if let Some(path) = path {
                stamps.entry(path.clone()).or_insert_with(|| stamp(&path));
            }
        }
        all.push(setting);
    }
    if !is_heard {
        bail!(TOO_OLD);
    }
    Ok((all, stays.then(|| stamps.into_iter().collect())))
}

/// The file that `path` in a setting of `file` means.
fn included(path: &str, file: Option<&Path>, env: &HashMap<String, String>) -> Option<PathBuf> {
    if let Some(at_home) = path.strip_prefix("~/") {
        let home = env.get("HOME").map(PathBuf::from);
        let home = home.or_else(|| std::env::var_os("HOME").map(PathBuf::from));
        return Some(home?.join(at_home));
    }
    // (`%(prefix)/…`, `~somebody/…`)
    let is_plain = !path.starts_with(['~', '%']);
    is_plain.then(|| Some(file?.parent()?.join(path)))?
}

/// A setting of ours, to see whether git hears those that [`counted`] tells it.
const HEARD: &str = "aere.heard";

const TOO_OLD: &str = "this git is too old for a repository whose settings start programs, it \
                       takes one from March 2021 or later (2 31)";

/// What [`instead`] and [`drivers`] look for, or what brings another file's.
/// `value`: as it stands in the file.
fn matters(section: &str, word: &str, value: &str, leads_back: impl Fn(&str) -> bool) -> bool {
    // (git's words for a space aren't everyone's.)
    let is_plain =
        value.bytes().all(|b| b.is_ascii_graphic()) && !value.contains(['"', '\\', '#', ';']);
    match section {
        "include" | "includeif" | "filter" | "hook" | "url" => true,
        // (Every submodule has one.)
        "core" if word == "worktree" => !is_plain || !leads_back(value),
        "core" => matches!(
            word,
            "sshcommand" | "askpass" | "alternaterefscommand" | "gitproxy"
        ),
        "credential" => !HARMLESS_TO_SIGN_IN.contains(&word),
        "http" => !HARMLESS.contains(&word),
        "protocol" => word == "allow",
        "extensions" => word == "partialclone",
        "remote" if word == "url" => !is_plain || is_here(value),
        "remote" => matches!(
            word,
            "uploadpack"
                | "receivepack"
                | "proxy"
                | "proxyauthmethod"
                | "vcs"
                | "promisor"
                | "partialclonefilter"
        ),
        "merge" => word == "driver",
        "gc" => word == "recentobjectshook",
        // (git-lfs has a harmless one in every repository.)
        "lfs" => matches!(
            word,
            "clean" | "smudge" | "path" | "args" | "standalonetransferagent" | "storage"
        ),
        _ => false,
    }
}

/// Whether the text of a file of settings can be seen to have nothing for us,
/// without starting git for it: so it is in nearly every repository, and git is
/// asked many times a turn. When in doubt, no. `leads_back`: whether a
/// `core.worktree` says no more than what is so without it.
fn has_no_programs(text: &[u8], leads_back: impl Fn(&str) -> bool) -> bool {
    let text = text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(text);
    // (A value ends at a NUL.)
    if (text.iter()).any(|b| b.is_ascii_control() && !matches!(b, b'\t' | b'\r' | b'\n')) {
        return false;
    }
    let mut section = String::new();
    let mut word = String::new();
    for line in text.split(|b| *b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.contains(&b'\r') {
            return false;
        }
        let mut rest = line.trim_ascii();
        // A value that goes on in the next line, which may look like anything.
        if rest.ends_with(b"\\") {
            return false;
        }
        while let Some(head) = rest.strip_prefix(b"[") {
            let is_name = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.');
            let end = head.iter().take_while(|b| is_name(b)).count();
            let Some(after) = after_head(&head[end..]) else {
                return false;
            };
            // (`[filter.its]` is an old way to say `[filter "its"]`.)
            section.clear();
            for &b in head[..end].split(|b| *b == b'.').next().unwrap_or(&[]) {
                section.push(b.to_ascii_lowercase() as char);
            }
            rest = after.trim_ascii_start();
        }
        if rest.is_empty() || matches!(rest[0], b'#' | b';') {
            continue;
        }
        let is_word = |b: &u8| b.is_ascii_alphanumeric() || *b == b'-';
        let end = rest.iter().take_while(|b| is_word(b)).count();
        word.clear();
        for &b in &rest[..end] {
            word.push(b.to_ascii_lowercase() as char);
        }
        let value = String::from_utf8_lossy(rest[end..].trim_ascii_start());
        let value = value.strip_prefix('=').unwrap_or("");
        let value = value.trim_matches([' ', '\t']);
        if word.is_empty() || matters(&section, &word, value, &leads_back) {
            return false;
        }
    }
    true
}

/// What comes after the `]` of a section's head: `text` is all after its name.
fn after_head(text: &[u8]) -> Option<&[u8]> {
    if let Some(after) = text.strip_prefix(b"]") {
        return Some(after);
    }
    let name = text.trim_ascii_start().strip_prefix(b"\"")?;
    let mut at = 0;
    loop {
        match name.get(at)? {
            b'\\' => at += 2,
            b'"' => return name[at + 1..].strip_prefix(b"]"),
            _ => at += 1,
        }
    }
}

#[cfg(all(test, unix))]
fn has(text: &[u8], word: &[u8]) -> bool {
    text.windows(word.len()).any(|w| w == word)
}

/// Every file that the settings of a repository around `at` could be in, and the
/// nearest one, unless `at` says which. `None`: git has to say.
fn files(at: &At, env: &HashMap<String, String>) -> Option<(Vec<ItsPlace>, Option<Nearest>)> {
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
        let top = std::fs::canonicalize(at.dir).ok()?;
        files_of(&top, git_dir, &mut files)?;
        return Some((files, None));
    }
    let mut nearest = None;
    // All of them on the way up: which is the one, git knows better.
    for dir in std::fs::canonicalize(at.dir).ok()?.ancestors() {
        let git = dir.join(".git");
        let git_dir = match git.symlink_metadata() {
            Ok(_) => Some(leads_to(&git)?),
            Err(_) => None,
        };
        if let Some(git_dir) = git_dir {
            files_of(dir, &git_dir, &mut files)?;
            let top = dir.to_owned();
            nearest.get_or_insert(Nearest { top, git_dir });
        }
        // Perhaps a repository without files of its own.
        let has = |name: &str| dir.join(name).symlink_metadata().is_ok();
        if has("HEAD") && (has("commondir") || (has("objects") && has("refs"))) {
            return None;
        }
    }
    Some((files, nearest))
}

/// Where `to`, which stands in a file of a repository, leads from the folder
/// `from`. `None`: git has to say. That goes for all but the way git writes it,
/// without links: some lead every program somewhere else (`/proc/self/cwd`), and
/// so does `C:x`.
fn plain(from: &Path, to: &str) -> Option<PathBuf> {
    use std::path::Component;
    let to = Path::new(to);
    let mut path = match (to.is_absolute(), to.has_root()) {
        (true, _) => PathBuf::new(),
        (false, false) => from.to_owned(),
        (false, true) => return None,
    };
    let mut goes_up = !to.is_absolute();
    for part in to.components() {
        match part {
            Component::Prefix(_) if goes_up => return None,
            Component::ParentDir if goes_up && path.pop() => {}
            Component::ParentDir => return None,
            Component::CurDir => {}
            Component::Normal(_) => {
                goes_up = false;
                path.push(part);
            }
            Component::Prefix(_) | Component::RootDir => path.push(part),
        }
    }
    let is_link = |path: &Path| path.symlink_metadata().map(|is| is.is_symlink());
    let mut on_the_way = path.ancestors().take_while(|path| *path != from);
    (on_the_way.all(|path| is_link(path).is_ok_and(|is| !is))).then_some(path)
}

/// A git folder, and after it the one it shares with others.
fn dirs_of(git_dir: &Path) -> Option<Vec<PathBuf>> {
    let mut dirs = vec![git_dir.to_owned()];
    let common = git_dir.join("commondir");
    if common.symlink_metadata().is_ok() {
        dirs.push(plain(git_dir, &line(&common, "")?)?);
    }
    Some(dirs)
}

fn files_of(top: &Path, git_dir: &Path, files: &mut Vec<ItsPlace>) -> Option<()> {
    for (at, dir) in dirs_of(git_dir)?.into_iter().enumerate() {
        files.extend(["config", "config.worktree"].map(|name| ItsPlace {
            top: top.to_owned(),
            file: dir.join(name),
            is_shared: at > 0,
        }));
    }
    Some(())
}

/// The git folder that a `.git` is, or leads to.
fn leads_to(git: &Path) -> Option<PathBuf> {
    let is = git.symlink_metadata().ok()?;
    if is.is_dir() {
        return Some(git.to_owned());
    }
    let to = match is.is_symlink() {
        true => std::fs::read_link(git).ok()?.to_str()?.to_owned(),
        false => line(git, "gitdir: ")?,
    };
    plain(git.parent()?, &to).filter(|dir| dir.is_dir())
}

const MOST_LINE: u64 = 16 << 10;

/// The line in a small file of git's, after `word`.
fn line(file: &Path, word: &str) -> Option<String> {
    let text = String::from_utf8(text_of(file, MOST_LINE)??).ok()?;
    let line = text.strip_prefix(word)?.trim_end_matches(['\r', '\n']);
    (!line.is_empty() && !line.contains('\n')).then(|| line.to_owned())
}

/// The repositories that are part of this one (submodules, and those that were
/// added without being one) and have files here. `None`: nothing in the index
/// is one, as long as git takes it as it is.
fn inside(at: &At, env: &HashMap<String, String>) -> Result<Option<Vec<PathBuf>>> {
    if let Some(git_dir) = &git_dir(at, env).filter(|dir| is_repository(dir)) {
        let index = git_dir.join("index");
        let index = at.index.unwrap_or(&index);
        if !may_have_inside(git_dir, index) {
            return Ok(None);
        }
    }
    let mut cmd = at.quiet(env);
    let out = cmd
        .args(["ls-files", "--stage", "-z", "--", ":/"])
        .output()
        .context("run git")?;
    // It goes on without a folder that isn't all here.
    let said = String::from_utf8_lossy(&out.stderr);
    let is_wrong = |line: &&str| line.starts_with("error:") || line.starts_with("fatal:");
    if !out.status.success() && said.contains("not a git repository") {
        return Ok(Some(Vec::new()));
    }
    if let Some(why) = said.lines().find(is_wrong) {
        // (Each git has its own word for it.)
        let words = [
            "ould not read",
            "nable to read",
            "invalid object",
            "ould not fetch",
        ];
        if words.iter().any(|word| why.contains(word)) {
            // (git fetches them for whoever types that. Nothing is fetched here.)
            bail!(
                "folders of it aren't here. In a partial clone \
                 `git sparse-checkout reapply --no-sparse-index` gets them ({why})"
            );
        }
        bail!("which repositories are inside: {why}");
    }
    if !out.status.success() {
        bail!("which repositories are inside: git ended early");
    }
    let entries = out.stdout.split(|b| *b == 0);
    let paths = entries.filter_map(|entry| {
        let mode = entry.split(|b| *b == b' ').next()?;
        let mode = u32::from_str_radix(std::str::from_utf8(mode).ok()?, 8).ok()?;
        let path = &entry[entry.iter().position(|b| *b == b'\t')? + 1..];
        // (git looks at no more of it.)
        (mode & 0o170_000 == 0o160_000).then_some(path)
    });
    let folders = paths.map(|path| at.dir.join(crate::contents::native(path)));
    let is_there = |folder: &PathBuf| folder.join(".git").symlink_metadata().is_ok();
    Ok(Some(folders.filter(is_there).collect()))
}

/// Whether a repository's index can have such an entry. Reading all of a large
/// one with git takes as long as the command it is for.
fn may_have_inside(git_dir: &Path, index: &Path) -> bool {
    // (Most of a split one is in a file beside it.)
    let is_split = std::fs::read_dir(git_dir).is_ok_and(|all| {
        let mut names = all.flatten().map(|file| file.file_name());
        names.any(|name| name.to_string_lossy().starts_with("sharedindex."))
    });
    // (More than a million files.)
    const MOST: u64 = 256 << 20;
    match text_of(index, MOST) {
        // (A new repository, unless most of it is in the other file.)
        Some(None) => is_split,
        Some(Some(index)) => is_split || !has_files_only(&index) || has_other_ids(git_dir),
        None => true,
    }
}

/// Whether the ids in a repository aren't the usual ones, as far as can be seen.
fn has_other_ids(git_dir: &Path) -> bool {
    let config = || text_of(&dirs_of(git_dir)?.pop()?.join("config"), MOST_SETTINGS)?;
    config().is_none_or(|text| {
        text.windows(12)
            .any(|w| w.eq_ignore_ascii_case(b"objectformat"))
    })
}

/// Whether an index has only files and links, each as an entry of its own. It is
/// read as git reads it; when in doubt, no.
fn has_files_only(index: &[u8]) -> bool {
    const ID: usize = 20;
    fn number(index: &[u8], at: usize) -> Option<usize> {
        let bytes = index.get(at..at.checked_add(4)?)?;
        usize::try_from(u32::from_be_bytes(bytes.try_into().ok()?)).ok()
    }
    let length = |at: usize| index.get(at..)?.iter().position(|b| *b == 0);
    let read = || {
        let version = number(index, 4).filter(|_| index.starts_with(b"DIRC"))?;
        let (mut at, mut before) = (12, 0_usize);
        for _ in 0..number(index, 8)? {
            // Times and places, the mode among them, the id, and flags.
            if !matches!(number(index, at + 24)?, 0o100_644 | 0o100_755 | 0o120_000) {
                return None;
            }
            let flags = number(index, at + 40 + ID - 2)? & 0xffff;
            let start = at + 40 + ID + if flags & 0x4000 == 0 { 2 } else { 4 };
            let named = Some(flags & 0xfff).filter(|length| *length < 0xfff);
            at = match version {
                2 | 3 => {
                    let end = start + named.or_else(|| length(start))?;
                    // At least one NUL, up to a multiple of eight.
                    at + ((end - at + 8) & !7)
                }
                // Without what the name has in common with the one before.
                4 => {
                    let mut start = start;
                    let mut next = || {
                        start += 1;
                        index.get(start - 1).map(|byte| usize::from(*byte))
                    };
                    let mut byte = next()?;
                    let mut less = byte & 0x7f;
                    while byte & 0x80 != 0 {
                        byte = next()?;
                        less = less.checked_add(1)?.checked_mul(0x80)? | (byte & 0x7f);
                    }
                    let same = before.checked_sub(less)?;
                    let all = length(start)? + same;
                    // (Which of the two counts depends on the git.)
                    if named.is_some_and(|named| named != all) {
                        return None;
                    }
                    before = all;
                    start + all.checked_sub(same)? + 1
                }
                _ => return None,
            };
        }
        // What else is in it: some of that is about where entries are.
        let end = index.len().checked_sub(ID)?;
        // (With this at its end, wherever that is, git may begin elsewhere.)
        if index.get(end.checked_sub(32)?..)?.starts_with(b"EOIE") {
            return None;
        }
        while at + 8 <= end {
            if !matches!(&index[at..at + 4], b"TREE" | b"REUC" | b"UNTR" | b"FSMN") {
                return None;
            }
            at = at.checked_add(8)?.checked_add(number(index, at + 4)?)?;
        }
        (at == end).then_some(())
    };
    read().is_some()
}

/// Whether git takes a file for the `HEAD` of a repository.
fn is_head(file: &Path) -> bool {
    // (As git writes it. It takes more.)
    line(file, "").is_some_and(|text| {
        let is_id = matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit());
        is_id || text.starts_with("ref: refs/")
    })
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
    leads_to(&git)
}

/// Whether git takes a git folder for one, as far as can be seen: else it takes
/// one further up. (It has to get into the folders.)
fn is_repository(git_dir: &Path) -> bool {
    let common = dirs_of(git_dir).and_then(|mut dirs| dirs.pop());
    let is_folder = |name: &str| {
        let dir = common.as_ref().map(|common| common.join(name));
        dir.is_some_and(|dir| !dir.is_symlink() && dir.join(".").is_dir())
    };
    is_head(&git_dir.join("HEAD")) && is_folder("objects") && is_folder("refs")
}

/// In the git folder of a worktree that was made without some filters: their
/// names. As long as it is there, they don't run in that worktree: its files
/// are as git keeps them.
const RAW: &str = "aere-agents-raw";

fn raw_mark(at: &At, env: &HashMap<String, String>) -> Option<PathBuf> {
    Some(git_dir(at, env)?.join(RAW))
}

fn marked(mark: &Path) -> Vec<String> {
    const MOST: u64 = 64 << 10;
    let names = text_of(mark, MOST).flatten().unwrap_or_default();
    let names = String::from_utf8(names).unwrap_or_default();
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
    // Nearly no copy was, and this is asked before every start: without git.
    // (Whoever changes where `.git` leads only keeps their files as they are.)
    let mark = raw_mark(&At::folder(dir), &HashMap::new());
    if mark.is_some_and(|mark| marked(&mark).is_empty()) {
        return Ok(());
    }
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
