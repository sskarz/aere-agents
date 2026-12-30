// Changed for Aere Agents: new here.
//! What an agent has for all of its chats: its plugins, which of its servers
//! and skills are off, and where its own files are. It is read from the agent
//! and changed the way the agent itself changes it, only when the person
//! presses something, and never anything else in its settings.
//!
//! ```text
//!              plugins                      a server off          a skill off
//! Claude Code  claude plugin list|install…  deniedMcpServers      skillOverrides
//! Codex        its app server               mcp_servers.<name>    skills/config/write
//! Antigravity  agy plugin list|install…     agy mcp disable       -
//! OpenCode     its settings' plugins (npm)  disabled              permissions
//! ```

use crate::process::Asked;
use anyhow::{Context as _, Result, bail, ensure};
use loft_protocol::{AgentExtra, AgentPlugin, ServerFrom, ServerState};
use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long an agent's program may take to say what it has, or to change it.
pub const WAIT: Duration = Duration::from_secs(60);
/// A plugin is fetched from the web first.
pub const FETCHES: Duration = Duration::from_secs(180);
/// A sign-in waits for the person in their browser.
pub const SIGNS_IN: Duration = Duration::from_secs(600);

/// Where the person's own files for an agent are, whatever folder it works in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Places {
    /// Folders with skills in them. New ones go into the first.
    pub skills: Vec<PathBuf>,
    /// Folders of Markdown files, each a command.
    pub commands: Vec<PathBuf>,
    /// The same, each an agent that theirs can call. The name: of the file,
    /// where each is in a folder of its own.
    pub helpers: Vec<(PathBuf, Option<&'static str>)>,
    /// The text it reads at the start of every chat, there or not yet.
    pub instructions: PathBuf,
    /// Every program in it runs in its chats.
    pub own_plugins: Option<PathBuf>,
}

/// A skill in one of those folders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillAt {
    pub name: String,
    pub folder: PathBuf,
}

impl SkillAt {
    pub fn file(&self) -> PathBuf {
        self.folder.join("SKILL.md")
    }

    /// Its folder's name.
    pub fn folder_name(&self) -> String {
        let name = self.folder.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    }
}

/// What an agent's program and its settings say.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Setup {
    pub plugins: Vec<AgentPlugin>,
    /// The names of servers that are off.
    pub servers_off: BTreeSet<String>,
    /// The folders of skills that are off.
    pub skills_off: BTreeSet<PathBuf>,
    /// Apps of the person's account.
    pub apps: Vec<AgentExtra>,
}

/// How a server answered, or what its agent knows of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaidOf {
    pub name: String,
    pub is_remote: bool,
    /// `None`: a plugin's.
    pub from: Option<ServerFrom>,
    pub state: ServerState,
}

/// One of the things that are on or off.
#[derive(Debug, Clone, Copy)]
pub enum Thing<'a> {
    Plugin(&'a AgentPlugin),
    /// By its name.
    Server(&'a str),
    Skill(&'a SkillAt),
    /// By its id, and its name.
    App(&'a str, &'a str),
}

impl Thing<'_> {
    pub fn name(&self) -> &str {
        match self {
            Thing::Plugin(plugin) => name_of(plugin),
            Thing::Server(name) | Thing::App(_, name) => name,
            Thing::Skill(skill) => &skill.name,
        }
    }

    /// "turn GitHub off"
    pub fn turned(&self, is_on: bool) -> String {
        let way = if is_on { "on" } else { "off" };
        format!("turn {} {way}", self.name())
    }
}

/// What a plugin is called in what is said of it.
pub fn name_of(plugin: &AgentPlugin) -> &str {
    match plugin.title.is_empty() {
        true => &plugin.slug,
        false => &plugin.title,
    }
}

/// A plugin that an agent is to install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    /// As in [`AgentPlugin::id`].
    pub id: String,
    /// Its files, which the person was shown, for an agent that installs a
    /// folder.
    pub folder: Option<PathBuf>,
}

/// One agent's. Everything here blocks, and what an error says is for the
/// person: a sentence, with nothing of their settings in it.
pub trait Plugins: Send + Sync {
    fn places(&self) -> Places;
    /// `skills`: all there are in its places.
    fn setup(&self, skills: &[SkillAt]) -> Result<Setup>;
    /// Every plugin it has, those of a single project too.
    fn all_plugins(&self) -> Result<Vec<AgentPlugin>> {
        Ok(self.setup(&[])?.plugins)
    }
    /// Asks its servers how they are, which starts them. `None`: it has no
    /// way to say.
    fn ask_servers(&self) -> Result<Option<Vec<SaidOf>>> {
        Ok(None)
    }
    /// Whether it can leave one skill out.
    fn can_switch_skills(&self) -> bool {
        true
    }
    /// What a chat that goes without `skill` leaves out
    /// (`LeftOut::skills`).
    fn names_of(&self, skill: &SkillAt) -> Vec<String> {
        vec![skill.name.clone()]
    }
    fn turn(&self, thing: Thing, is_on: bool) -> Result<()>;
    fn install(&self, pick: &Pick) -> Result<()>;
    /// `to`: what its marketplace has now. It stays off if it was.
    fn update(&self, plugin: &AgentPlugin, to: &Pick) -> Result<()>;
    fn remove(&self, plugin: &AgentPlugin) -> Result<()>;
    /// "owner/name", or an address it takes.
    fn add_marketplace(&self, _source: &str) -> Result<()> {
        bail!("It has only its own marketplace.")
    }
    /// Every plugin Claude Code has: those that came, and how that ended. (Some may be here though it failed.)
    fn bring_over(&self) -> Result<(Vec<AgentPlugin>, Result<()>)> {
        bail!("It can’t bring plugins over.")
    }
    /// Lets the person sign in to a server in their browser, until that is
    /// done or `is_over`.
    fn sign_in(&self, server: &str, is_over: &dyn Fn() -> bool) -> Result<()>;
}

/// `id` as an argument of an agent's program: never read as an option.
pub fn checked(id: &str) -> Result<&str> {
    let is_odd = |c: char| c.is_whitespace() || c.is_control();
    ensure!(
        !id.is_empty() && !id.starts_with('-') && !id.contains(is_odd),
        "That name can’t be used."
    );
    Ok(id)
}

/// Whether version `have` comes before `than`: only where both have numbers
/// with dots between them.
pub fn is_older(have: &str, than: &str) -> bool {
    let numbers = |text: &str| -> Option<Vec<u64>> {
        let text = text.strip_prefix('v').unwrap_or(text);
        let end = text.find(['-', '+']).unwrap_or(text.len());
        let parts: Vec<_> = text[..end].split('.').collect();
        let parts = (parts.len() > 1).then_some(parts)?;
        parts.into_iter().map(|part| part.parse().ok()).collect()
    };
    // (A beta comes before what it is a beta of.)
    let is_beta = |text: &str| {
        text.split('+')
            .next()
            .is_some_and(|text| text.contains('-'))
    };
    let (Some(mut a), Some(mut b)) = (numbers(have), numbers(than)) else {
        return false;
    };
    let most = a.len().max(b.len());
    a.resize(most, 0);
    b.resize(most, 0);
    a < b || (a == b && is_beta(have) && !is_beta(than))
}

/// Nobody waits for it any more.
#[derive(Debug, thiserror::Error)]
#[error("It was stopped.")]
pub struct Stopped;

/// An agent's program, to be asked things by its arguments.
#[derive(Clone)]
pub struct Program {
    /// "Claude Code"
    pub agent: &'static str,
    pub binary: PathBuf,
    pub env: Arc<HashMap<String, String>>,
    /// What of that it isn't given.
    pub without: &'static [&'static str],
}

/// Of what a program says.
const MOST: u64 = 20 << 20;
const MOST_OF_ERRORS: u64 = 64 << 10;

impl Program {
    /// What it says with `args`. `what`: "list its plugins", for "Claude Code
    /// couldn’t list its plugins: …".
    pub fn says(&self, args: &[&str], what: &str, limit: Duration) -> Result<String> {
        self.says_until(args, what, limit, &|| false)
    }

    /// The same, until `is_over`.
    pub fn says_until(
        &self,
        args: &[&str],
        what: &str,
        limit: Duration,
        is_over: &dyn Fn() -> bool,
    ) -> Result<String> {
        let failed = |why: &str| {
            let end = if why.ends_with(['.', '!', '?']) {
                ""
            } else {
                "."
            };
            anyhow::anyhow!("{} couldn’t {what}: {why}{end}", self.agent)
        };
        let env = self.env.iter();
        let env = env.filter(|(name, _)| !self.without.contains(&name.as_str()));
        let mut cmd = std::process::Command::new(&self.binary);
        cmd.args(args)
            .current_dir(loft_config::ask_dir()?)
            .env_clear()
            .envs(env)
            // (No colours: it doesn't talk to a terminal.)
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let started = Asked::spawn(&mut cmd);
        let mut child = started.map_err(|err| failed(&format!("it didn’t start ({err})")))?;
        let said = kept(child.stdout.take().context("stdout")?, MOST);
        let errors = kept(child.stderr.take().context("stderr")?, MOST_OF_ERRORS);
        let until = Instant::now() + limit;
        let ended = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if is_over() {
                return Err(Stopped.into());
            }
            if Instant::now() >= until {
                return Err(failed("it took too long"));
            }
            std::thread::sleep(Duration::from_millis(30));
        };
        // (What it started may hold them open, and go on: the person's
        // browser, say.)
        let (said, errors) = (said.all(), errors.all());
        if limit == SIGNS_IN {
            child.leave();
        }
        if ended.success() {
            return Ok(said);
        }
        let of = if errors.trim().is_empty() {
            &said
        } else {
            &errors
        };
        let code = ended.code().unwrap_or(-1);
        let why = reason(of).unwrap_or_else(|| format!("it stopped with code {code}"));
        Err(failed(&why))
    }
}

/// The line of what a program said that says most: the first with an error
/// in front, else the first.
fn reason(said: &str) -> Option<String> {
    let lines = said
        .lines()
        .map(|line| crate::modes::line(&bare(line), 240));
    let lines: Vec<String> = lines.filter(|line| !line.is_empty()).collect();
    let is_error = |line: &&String| line.to_lowercase().starts_with("error");
    lines.iter().find(is_error).or(lines.first()).cloned()
}

/// Without a terminal's colours.
fn bare(line: &str) -> String {
    let mut parts = line.split("\u{1b}[");
    let first = parts.next().unwrap_or_default().to_owned();
    parts.fold(first, |all, part| {
        let end = part.find(|c: char| c.is_ascii_alphabetic());
        all + end.map_or(part, |end| &part[end + 1..])
    })
}

/// What is read of a stream on a thread of its own.
struct Kept {
    text: Arc<Mutex<Vec<u8>>>,
    is_done: std::sync::mpsc::Receiver<()>,
}

fn kept(mut from: impl Read + Send + 'static, most: u64) -> Kept {
    let text = Arc::new(Mutex::new(Vec::new()));
    let (done, is_done) = std::sync::mpsc::channel();
    let into = text.clone();
    std::thread::spawn(move || {
        let (mut left, mut part) = (most, [0; 8192]);
        while let Ok(some) = from.read(&mut part)
            && some > 0
        {
            // (The rest is read and let go of, so that it can end.)
            let some = some.min(usize::try_from(left).unwrap_or(usize::MAX));
            left -= some as u64;
            let mut into = into.lock().unwrap_or_else(PoisonError::into_inner);
            into.extend_from_slice(&part[..some]);
        }
        let _ = done.send(());
    });
    Kept { text, is_done }
}

impl Kept {
    fn all(&self) -> String {
        _ = self.is_done.recv_timeout(Duration::from_secs(1));
        let text = self.text.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&text).into_owned()
    }
}

/// The list in JSON that a program says after whatever else.
pub fn list_in(said: &str) -> Option<Vec<serde_json::Value>> {
    let at = said.find('[')?;
    // (It may say more after it.)
    let mut all = serde_json::Deserializer::from_str(&said[at..]).into_iter();
    all.next()?.ok()
}

/// `folder` as text, for [`AgentPlugin::folder`].
pub fn text_of(folder: &Path) -> String {
    folder.to_string_lossy().into_owned()
}

/// `name@marketplace` with what its agent says of it.
pub fn plugin(id: &str, version: Option<&str>, is_on: bool) -> AgentPlugin {
    // (One may begin with it: "@scope/name".)
    let at = id.char_indices().skip(1).filter(|(_, c)| *c == '@').last();
    let (slug, marketplace) = match at {
        Some((at, _)) => (&id[..at], Some(id[at + 1..].to_owned())),
        None => (id, None),
    };
    AgentPlugin {
        id: id.to_owned(),
        slug: slug.to_owned(),
        marketplace,
        version: version.filter(|text| !text.is_empty()).map(str::to_owned),
        is_on,
        ..AgentPlugin::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plugin_has_the_name_before_its_marketplace() {
        let both = |id: &str| {
            let plugin = plugin(id, Some(""), true);
            (plugin.slug, plugin.marketplace.unwrap_or_default())
        };
        let is = |slug: &str, market: &str| (slug.to_owned(), market.to_owned());
        assert_eq!(both("github@acme"), is("github", "acme"));
        assert_eq!(both("github"), is("github", ""));
        assert_eq!(both("@a/b"), is("@a/b", ""));
        assert_eq!(both("@a/b@1.2.0"), is("@a/b", "1.2.0"));
        for odd in ["", "-x", "a b", "a\nb"] {
            assert!(checked(odd).is_err(), "{odd:?}");
        }
        assert_eq!(checked("@a/b@1").unwrap(), "@a/b@1");
    }

    #[test]
    fn one_version_is_older_than_another_when_both_say_numbers() {
        for (have, than) in [
            ("1.2", "1.10"),
            ("v1.2.3", "1.2.4"),
            ("1.0", "1.0.1"),
            ("2.0.0-beta.1", "2.0.0"),
        ] {
            assert!(is_older(have, than), "{have} {than}");
            assert!(!is_older(than, have), "{than} {have}");
        }
        for (have, than) in [
            ("1.0", "1.0.0"),
            ("abc", "1.2"),
            ("1", "2"),
            ("1.x", "1.2"),
            ("1.2+a", "1.2+b"),
        ] {
            assert!(!is_older(have, than), "{have} {than}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn why_a_program_failed_is_said_in_a_sentence() {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("agent");
        let script = "#!/bin/sh\ncase $1 in\n\
            fine) echo 'note: [] is'; echo 'x';;\n\
            fails) echo busy >&2; printf '\\033[31mError: no \\033[0mroom\\n' >&2; exit 3;;\n\
            quiet) exit 3;;\nhangs) sleep 50;;\nesac\n";
        loft_config::write_program(&binary, script).unwrap();
        let env = HashMap::from([("PATH".to_owned(), "/usr/bin:/bin".to_owned())]);
        let program = Program {
            agent: "Agent",
            binary,
            env: env.into(),
            without: &[],
        };
        let says = |word: &str| {
            let said = program.says(&[word], "do it", Duration::from_secs(20));
            said.map_err(|err| err.to_string())
        };
        assert_eq!(says("fine").unwrap(), "note: [] is\nx\n");
        assert_eq!(
            says("fails").unwrap_err(),
            "Agent couldn’t do it: Error: no room."
        );
        let why = "Agent couldn’t do it: it stopped with code 3.";
        assert_eq!(says("quiet").unwrap_err(), why);
        let late = program.says(&["hangs"], "do it", Duration::from_millis(100));
        assert_eq!(
            late.unwrap_err().to_string(),
            "Agent couldn’t do it: it took too long."
        );
        assert_eq!(list_in("Here:\n[{\"a\": 1}]\nBye").unwrap().len(), 1);
        assert!(list_in("none").is_none());
    }
}
