// Changed for Aere Agents: new here.
//! Signing in to an agent out of sight, and out: its own command for that,
//! whose page and code the app shows instead of a terminal.
//!
//! The agent opens the page, waits for the person and keeps what it is given;
//! none of that passes through here. Of what it prints only the address of
//! the page and the code to type there are read, and nothing is logged.
//!
//! The browser may be a program that the agent started: it stays when the
//! agent ends, however that comes.

use loft_protocol::{HarnessId, SecretString, SignInWay};
use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::mpsc;

/// More than this none of them prints.
const MOST: usize = 64 * 1024;
/// An address with everything they put in it has about 600 characters.
const LONGEST_PAGE: usize = 4096;
/// Of what the person reads when it failed.
const LONGEST_LINE: usize = 200;

/// How long an agent that is stopped gets to end what it started for itself.
#[cfg(unix)]
const ENDS_WITHIN: Duration = Duration::from_secs(2);
/// How long what it said last is waited for, once it has ended: what it left
/// running may hold the line open.
const LAST_WORDS: Duration = Duration::from_millis(500);

/// How an agent is signed in to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Way {
    args: &'static [&'static str],
    /// It takes the code that its page shows where it can't send it.
    pub takes_code: bool,
}

impl Way {
    /// `None`: not by a command. OpenCode has several (`opencode_accounts.rs`),
    /// Kiro couldn't be tried.
    pub fn of(agent: &HarnessId, from_elsewhere: bool) -> Option<Self> {
        let (args, takes_code): (&[&str], _) = match (agent.as_str(), from_elsewhere) {
            (HarnessId::CLAUDE, _) => (&["auth", "login"], true),
            (HarnessId::CODEX, false) => (&["login"], false),
            // Else its page answers to the computer the browser is on.
            (HarnessId::CODEX, true) => (&["login", "--device-auth"], false),
            (HarnessId::COPILOT, false) => (&["login"], false),
            (HarnessId::COPILOT, true) => (&["login", "--device-code"], false),
            (HarnessId::ANTIGRAVITY, false) => (&["login"], false),
            (HarnessId::ANTIGRAVITY, true) => (&["login", "--no-browser"], true),
            _ => return None,
        };
        Some(Self { args, takes_code })
    }

    /// Where the person has to say first who is paid: what each is called, and
    /// how it is signed in to that one. Empty: there is only [`Way::of`].
    pub fn to_pick(agent: &HarnessId) -> Vec<(SignInWay, Self)> {
        // (What `claude auth login --help` offers.)
        let ways: &[(&str, &str, &[&str])] = match agent.as_str() {
            HarnessId::CLAUDE => &[
                ("claudeai", "Claude subscription", &["auth", "login"]),
                (
                    "console",
                    "Anthropic Console · API usage billing",
                    &["auth", "login", "--console"],
                ),
            ],
            _ => &[],
        };
        let one = |(ix, (id, label, args)): (usize, &(&str, &str, &'static [&'static str]))| {
            let named = SignInWay {
                id: (*id).into(),
                label: (*label).into(),
                is_done: false,
                is_first: ix == 0,
            };
            let takes_code = true;
            (named, Self { args, takes_code })
        };
        ways.iter().enumerate().map(one).collect()
    }

    /// The one to sign out. `None`: it has no command for that.
    pub fn out(agent: &HarnessId) -> Option<Self> {
        let args: &[&str] = match agent.as_str() {
            HarnessId::CLAUDE => &["auth", "logout"],
            HarnessId::CODEX | HarnessId::ANTIGRAVITY | HarnessId::KIRO => &["logout"],
            _ => return None,
        };
        Some(Self {
            args,
            takes_code: false,
        })
    }
}

/// Run it until it ends, or until `over` does, whose answer counts then.
/// `said` hears the page, and the code to type there; `replied` what it says
/// to a code that it was given and doesn't take.
pub(crate) async fn run(
    program: &Path,
    way: &Way,
    env: &HashMap<String, String>,
    mut codes: mpsc::Receiver<SecretString>,
    said: impl Fn(Option<String>, Option<String>),
    replied: impl Fn(String),
    over: impl Future<Output = Result<(), String>>,
) -> Result<(), String> {
    let mut command = tokio::process::Command::new(program);
    loft_harness::process::configure_group(&mut command);
    crate::in_no_project(command.as_std_mut(), env);
    let mut child = command
        .args(way.args)
        .env_clear()
        .envs(env)
        .env("NO_COLOR", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("It couldn't be started: {err}."))?;
    let mut stdin = child.stdin.take();
    let (mut out, mut err) = (child.stdout.take(), child.stderr.take());
    let mut heard = Heard::default();
    let mut shown = (None, None);
    // What it said before it had the code that it hasn't answered yet.
    let mut gave = None;
    let mut over = std::pin::pin!(over);
    loop {
        tokio::select! {
            more = some_of(&mut out) => heard.add(&more),
            more = some_of(&mut err) => heard.add(&more),
            Some(code) = codes.recv() => {
                if let Some(stdin) = &mut stdin {
                    let line = SecretString::new(format!("{}\n", code.expose()));
                    // As in a terminal, where what comes next has a line of its own.
                    heard.add(b"\n");
                    gave = Some(heard.0.len());
                    // One that ended says why below.
                    let gives = async {
                        let _ = stdin.write_all(line.expose().as_bytes()).await;
                        let _ = stdin.flush().await;
                    };
                    tokio::select! {
                        () = gives => {}
                        why = &mut over => {
                            end(&mut child).await;
                            return why;
                        }
                    }
                }
            }
            why = &mut over => {
                end(&mut child).await;
                return why;
            }
            ended = child.wait() => {
                let rest = async {
                    while out.is_some() || err.is_some() {
                        tokio::select! {
                            more = some_of(&mut out) => heard.add(&more),
                            more = some_of(&mut err) => heard.add(&more),
                        }
                    }
                };
                let _ = tokio::time::timeout(LAST_WORDS, rest).await;
                return match ended {
                    Ok(status) if status.success() => Ok(()),
                    Ok(_) => Err(last_line(&heard.plain())),
                    Err(err) => Err(err.to_string()),
                };
            }
        }
        let now = heard.page_and_code();
        if now != shown {
            shown = now.clone();
            said(now.0, now.1);
        }
        if let Some(reply) = gave.and_then(|at| heard.reply(at)) {
            gave = None;
            replied(reply);
        }
    }
}

/// Sign out of an agent that takes that only while it is talked to (ACP).
pub(crate) async fn out_while_talking(
    program: &Path,
    args: &[&str],
    env: &HashMap<String, String>,
) -> Result<(), String> {
    use loft_harness::process::{Group, Lines, configure_group};
    let mut command = tokio::process::Command::new(program);
    configure_group(&mut command);
    crate::in_no_project(command.as_std_mut(), env);
    let mut child = command
        .args(args)
        .env_clear()
        .envs(env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("It couldn't be started: {err}."))?;
    // It ends with this.
    let _group = child.id().map(Group::of);
    let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
    let (Some(mut stdin), Some(stdout)) = (stdin, stdout) else {
        return Err("It couldn't be started.".into());
    };
    let mut lines = Lines::new(stdout, MOST);
    let asks = [
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": 1, "clientCapabilities": {}}}),
        serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "logout", "params": {}}),
    ];
    let silent = || "It didn't answer.".to_owned();
    for ask in asks {
        let line = format!("{ask}\n");
        stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|_| silent())?;
        loop {
            let line = match lines.next_line().await {
                Ok(Some(line)) => line,
                Err(err) if err.kind() == std::io::ErrorKind::InvalidData => continue,
                Ok(None) | Err(_) => return Err(silent()),
            };
            let said: serde_json::Value = serde_json::from_str(&line).unwrap_or_default();
            if said["id"] != ask["id"] || said.get("method").is_some() {
                continue;
            }
            if let Some(why) = said.get("error") {
                return Err(last_line(why["message"].as_str().unwrap_or_default()));
            }
            break;
        }
    }
    Ok(())
}

/// End the agent. One that is started by a script of its own is told by that.
async fn end(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        loft_harness::process::ask_to_end(pid);
        if (tokio::time::timeout(ENDS_WITHIN, child.wait()).await).is_ok() {
            return;
        }
    }
    // (On Windows a script of its own can't tell it: all that it started ends.)
    #[cfg(windows)]
    if let Some(pid) = child.id() {
        use loft_harness::process::{SIGKILL, signal_group};
        let _ = tokio::task::spawn_blocking(move || signal_group(pid, SIGKILL)).await;
    }
    let _ = child.kill().await;
}

/// What comes next. At its end `from` is taken.
async fn some_of(from: &mut Option<impl AsyncRead + Unpin>) -> Vec<u8> {
    let Some(stream) = from else {
        return std::future::pending().await;
    };
    let mut some = vec![0; 4096];
    let read = stream.read(&mut some).await.unwrap_or(0);
    if read == 0 {
        *from = None;
    }
    some.truncate(read);
    some
}

/// What it printed so far.
#[derive(Default)]
struct Heard(Vec<u8>);

impl Heard {
    fn add(&mut self, more: &[u8]) {
        let room = MOST.saturating_sub(self.0.len());
        self.0.extend(&more[..more.len().min(room)]);
    }

    fn plain(&self) -> String {
        plain(&String::from_utf8_lossy(&self.0))
    }

    fn page_and_code(&self) -> (Option<String>, Option<String>) {
        let text = self.plain();
        (page(&text), code(&text))
    }

    /// The first whole line after `at` that isn't its question for a code, nor
    /// that it took it.
    fn reply(&self, at: usize) -> Option<String> {
        let text = plain(&String::from_utf8_lossy(self.0.get(at..)?));
        let (whole, _) = text.rsplit_once('\n')?;
        let mut lines = whole.lines().map(str::trim);
        let line = lines.find(|line| {
            let low = line.to_lowercase();
            let asks = line.ends_with(['>', ':']) || low.contains("paste code");
            let took = low.contains("success") || low.contains("logged in as");
            line.contains(char::is_alphabetic) && !line.contains("://") && !asks && !took
        })?;
        Some(line.chars().take(LONGEST_LINE).collect())
    }
}

/// The first encrypted address in it, once it is there whole: after it comes
/// something else.
fn page(text: &str) -> Option<String> {
    let start = text.find("https://")?;
    let rest = &text[start..];
    let end = rest.find(|c: char| c.is_whitespace() || c.is_control())?;
    let page = rest[..end].trim_end_matches(['.', ',', ')']);
    (page.len() <= LONGEST_PAGE).then(|| page.to_owned())
}

/// The first code of the kind that is typed into such a page, `ABCD-12345`,
/// in a word of its own.
pub(crate) fn code(text: &str) -> Option<String> {
    let is_part = |part: &str| {
        (4..=5).contains(&part.len())
            && part
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    };
    let (whole, _) = text.rsplit_once(char::is_whitespace)?;
    whole
        .split_whitespace()
        .map(|word| word.trim_matches(|c: char| !c.is_ascii_alphanumeric()))
        .find(|word| {
            word.split_once('-')
                .is_some_and(|(a, b)| is_part(a) && is_part(b))
        })
        .map(str::to_owned)
}

/// The last line of it that says something, for the person. Without
/// addresses: what is in them may let somebody in.
pub(crate) fn last_line(text: &str) -> String {
    let text = plain(text);
    let line = text
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| line.contains(char::is_alphabetic) && !line.contains("://"));
    line.unwrap_or_default()
        .chars()
        .take(LONGEST_LINE)
        .collect()
}

/// `text` without what only a terminal understands: colours (`ESC [ … m`)
/// and links (`ESC ] … BEL`).
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, chars.peek()) {
            ('\u{1b}', Some('[')) => {
                chars.next();
                // Its last character is the first of these.
                chars.find(|c| ('@'..='~').contains(c));
            }
            ('\u{1b}', Some(']')) => {
                while let Some(c) = chars.next() {
                    if c == '\u{7}' {
                        break;
                    }
                    if c == '\u{1b}' {
                        chars.next_if_eq(&'\\');
                        break;
                    }
                }
            }
            ('\u{1b}', _) => {}
            ('\r', _) => out.push('\n'),
            (c, _) if c.is_control() && c != '\n' => {}
            (c, _) => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What each of them printed on 27 December 2026.
    #[test]
    fn the_page_and_the_code_are_found_in_what_agents_print() {
        let claude = "Opening browser to sign in…\nIf the browser didn't open, visit:\n\
                      https://claude.ai/oauth/authorize?code=true&state=x_-1\n\
                      Paste code here if prompted > ";
        let codex = "Starting local login server on http://localhost:1455.\nIf your browser did \
                     not open, navigate to this URL to authenticate:\n\n\
                     https://auth.openai.com/oauth/authorize?a=b%3A1\n\nOn a remote or headless \
                     machine? Use `codex login --device-auth` instead.\n";
        let device = "Follow these steps:\n\n1. Open this link\n   \
                      \u{1b}[94mhttps://auth.openai.com/codex/device\u{1b}[0m\n\n2. Enter this \
                      one-time code \u{1b}[90m(expires in 15 minutes)\u{1b}[0m\n   \
                      \u{1b}[94mAB12-CD34E\u{1b}[0m\n";
        let copilot = "To authenticate, visit https://github.com/login/device and enter code \
                       1A2B-3C4D.\nWaiting for authorization...\n";
        for (said, page_is, code_is) in [
            (
                claude,
                "https://claude.ai/oauth/authorize?code=true&state=x_-1",
                None,
            ),
            (
                codex,
                "https://auth.openai.com/oauth/authorize?a=b%3A1",
                None,
            ),
            (
                device,
                "https://auth.openai.com/codex/device",
                Some("AB12-CD34E"),
            ),
            (
                copilot,
                "https://github.com/login/device",
                Some("1A2B-3C4D"),
            ),
        ] {
            let mut heard = Heard::default();
            heard.add(said.as_bytes());
            let (page, code) = heard.page_and_code();
            assert_eq!(page.as_deref(), Some(page_is));
            assert_eq!(code.as_deref(), code_is, "{said}");
        }
    }

    #[test]
    fn what_it_says_to_a_code_is_told_from_its_question_for_one() {
        let mut heard = Heard::default();
        heard.add(b"Paste code here if prompted > \n");
        let at = heard.0.len();
        assert_eq!(heard.reply(at), None);
        heard.add(b"\x1b[31mInvalid code.\x1b[0m Copy all");
        assert_eq!(heard.reply(at), None, "half of it");
        heard.add(b" of it\nPaste code here if prompted > ");
        assert_eq!(
            heard.reply(at).as_deref(),
            Some("Invalid code. Copy all of it")
        );
        let at = heard.0.len();
        heard.add(b"\nLogin successful.\nLogged in as somebody\n");
        assert_eq!(heard.reply(at), None);
    }

    /// It comes in pieces, and half an address leads nowhere.
    #[test]
    fn half_a_page_or_code_is_not_shown() {
        let mut heard = Heard::default();
        heard.add(b"visit https://github.com/log");
        assert_eq!(heard.page_and_code(), (None, None));
        heard.add(b"in/device and enter 1A2B-3C4");
        let page = Some("https://github.com/login/device".to_owned());
        assert_eq!(heard.page_and_code(), (page.clone(), None));
        heard.add(b"D now");
        assert_eq!(heard.page_and_code(), (page, Some("1A2B-3C4D".into())));
    }

    #[test]
    fn only_so_much_is_kept() {
        let mut heard = Heard::default();
        heard.add(&vec![b'a'; MOST - 1]);
        heard.add(b" https://late.example \n");
        assert_eq!(heard.0.len(), MOST);
        assert_eq!(page(&heard.plain()), None);
        let long = format!("https://{} ", "a".repeat(LONGEST_PAGE));
        assert_eq!(page(&long), None);
    }

    #[test]
    fn a_link_for_terminals_is_read_as_its_text() {
        let link = "\u{1b}]8;;https://a.example/1\u{7}https://b.example/2\u{1b}]8;;\u{1b}\\ x";
        assert_eq!(page(&plain(link)).as_deref(), Some("https://b.example/2"));
    }

    #[test]
    fn why_it_failed_is_one_line_without_an_address() {
        let said =
            "one\nLogin failed: no \u{1b}[31mnetwork\u{1b}[0m\nhttps://a.example?state=1\n\n--\n";
        assert_eq!(last_line(said), "Login failed: no network");
        assert_eq!(last_line(""), "");
        assert_eq!(last_line(&"é".repeat(900)).chars().count(), LONGEST_LINE);
    }
}
