//! A tool that is a program, over its input and output.

use crate::without::{self, Peek, Without};
use crate::{Heard, Hooks, MAX_MESSAGE, Problem, launch, words};
use loft_harness::process::{Asked, SIGTERM, signal_group};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{BufRead as _, BufReader, Read, Write as _};
use std::path::PathBuf;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

/// For a program whose input was closed, and again after it was asked to end.
const GRACE: Duration = Duration::from_secs(1);
/// Of what a program writes beside its messages, the end is kept, to say why it stopped.
const KEPT: usize = 16 * 1024;

pub struct Start<'a> {
    pub command: &'a str,
    pub args: &'a [String],
    /// With the tool's keys.
    pub vars: BTreeMap<String, String>,
    pub path: Option<&'a str>,
    pub folder: Option<PathBuf>,
    /// What mustn't show in what it says.
    pub secrets: Vec<String>,
}

pub struct Program(Arc<Running>);

struct Running {
    name: String,
    secrets: Vec<String>,
    hooks: Hooks,
    stdin: Mutex<Option<ChildStdin>>,
    child: Mutex<Option<Asked>>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// The agent's `initialize`, until it is answered.
    hello: Option<(Value, Vec<u8>)>,
    is_open: bool,
    /// We ended it: nothing is wrong with it.
    is_ended: bool,
    /// It stopped before it answered: from then on the agent has a server without tools, that says this.
    failed: Option<String>,
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Program {
    /// `Err`: it can't be started. (The person was told.)
    pub fn start(
        name: &str,
        start: Start,
        env: &HashMap<String, String>,
        hooks: Hooks,
    ) -> Result<Self, Without> {
        let no = |why: String, hooks: Hooks| {
            (hooks.told)(Problem {
                why: why.clone(),
                sign_in: None,
                is_open: false,
            });
            let why = format!("{name} couldn’t start: {why}");
            Err(Without::new(name, &why, hooks.heard))
        };
        let Some(program) = launch::program(start.command, start.path) else {
            return no(launch::missing(start.command), hooks);
        };
        let mut command = Command::new(program);
        command
            .args(start.args)
            .env_clear()
            .envs(env)
            .envs(start.path.map(|path| ("PATH", path)))
            .envs(&start.vars)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Never a folder of the project's: a program that looks around where it starts (`npx` reads the folder's package.json and .npmrc)
        // must not pick up what the project's files or its agents put there.
        let there = [start.folder, std::env::home_dir()].into_iter().flatten();
        if let Some(folder) = there.into_iter().find(|folder| folder.is_dir()) {
            command.current_dir(folder);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = match Asked::spawn(&mut command) {
            Ok(child) => child,
            Err(err) => {
                let why = match err.kind() {
                    std::io::ErrorKind::PermissionDenied => "it may not be run".to_owned(),
                    _ => words::sentence(&err.to_string(), &[]),
                };
                let what = launch::missing(start.command);
                let what = what
                    .strip_prefix("There is no program called ")
                    .and_then(|what| what.strip_suffix(" on this computer."))
                    .unwrap_or(start.command);
                return no(format!("{what} can’t be run: {why}."), hooks);
            }
        };
        let (stdin, stdout, stderr) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let running = Arc::new(Running {
            name: name.to_owned(),
            secrets: start.secrets,
            hooks,
            stdin: Mutex::new(stdin),
            child: Mutex::new(Some(child)),
            state: Mutex::default(),
        });
        let (said, last) = mpsc::channel();
        let hears_errors = move || {
            let _ = said.send(stderr.map(end_of).unwrap_or_default());
        };
        let hears = {
            let running = running.clone();
            move || {
                if let Some(stdout) = stdout {
                    running.pass_on(stdout);
                }
                // (Before its last words are waited for: what it started may hold them open.)
                running.stop();
                let last = last.recv_timeout(Duration::from_secs(2));
                running.is_over(&last.unwrap_or_default());
            }
        };
        let named = |what: &str| thread::Builder::new().name(what.into());
        let threads = [
            named("tool-errors").spawn(hears_errors),
            named("tool").spawn(hears),
        ];
        if threads.iter().any(Result::is_err) {
            running.stop();
            running.is_over("");
        }
        Ok(Self(running))
    }

    pub fn say(&self, line: &[u8]) {
        let running = &*self.0;
        {
            let mut state = lock(&running.state);
            if let Some(why) = &state.failed {
                let answer = without::answer(line, &running.name, why);
                drop(state);
                if let Some(answer) = answer {
                    (running.hooks.heard)(Heard::Line(answer));
                }
                return;
            }
            if !state.is_open
                && let Some(peek) = Peek::at(line)
                && peek.method.as_deref() == Some("initialize")
                && let Some(id) = peek.id()
            {
                state.hello = Some((id, line.to_owned()));
            }
        }
        // (One that doesn't listen any more is about to be over, or is ended.)
        if let Some(stdin) = &mut *lock(&running.stdin) {
            let mut whole = Vec::with_capacity(line.len() + 1);
            whole.extend_from_slice(line);
            whole.push(b'\n');
            let _ = stdin.write_all(&whole).and_then(|()| stdin.flush());
        }
    }

    pub fn end(&self) {
        self.0.end();
    }

    pub fn ender(&self) -> impl Fn() + Send + Sync + 'static {
        let running = Arc::downgrade(&self.0);
        move || {
            if let Some(running) = running.upgrade() {
                running.end();
            }
        }
    }
}

fn ends_within(child: &mut Asked, time: Duration) -> bool {
    let end = Instant::now() + time;
    loop {
        match child.try_wait() {
            Ok(None) if Instant::now() < end => thread::sleep(Duration::from_millis(20)),
            Ok(None) => return false,
            _ => return true,
        }
    }
}

/// The last of what a program writes beside its messages.
fn end_of(mut from: impl Read) -> String {
    let mut kept = VecDeque::with_capacity(KEPT);
    let mut chunk = [0; 4096];
    while let Ok(read @ 1..) = from.read(&mut chunk) {
        kept.extend(&chunk[..read]);
        kept.drain(..kept.len().saturating_sub(KEPT));
    }
    String::from_utf8_lossy(kept.make_contiguous()).into_owned()
}

impl Running {
    fn end(&self) {
        lock(&self.state).is_ended = true;
        // (Held by a `say` that waits: that one comes back once the program is gone.)
        if let Ok(mut stdin) = self.stdin.try_lock() {
            stdin.take();
        }
        let Some(mut child) = lock(&self.child).take() else {
            return;
        };
        if !ends_within(&mut child, GRACE) {
            signal_group(child.id(), SIGTERM);
            ends_within(&mut child, GRACE);
        }
        // Dropped, what is left of it ends.
    }

    fn pass_on(&self, stdout: impl Read) {
        let mut stdout = BufReader::new(stdout);
        let mut line = Vec::new();
        loop {
            line.clear();
            let most = MAX_MESSAGE as u64 + 1;
            let read = (&mut stdout).take(most).read_until(b'\n', &mut line);
            if !read.is_ok_and(|read| read > 0) || line.len() > MAX_MESSAGE {
                return;
            }
            while line.last().is_some_and(|end| matches!(end, b'\n' | b'\r')) {
                line.pop();
            }
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            // (Some say hello to whoever starts them, in words, which no agent can read.)
            let peek = Peek::at(&line);
            if peek.is_none()
                && line
                    .first()
                    .is_none_or(|first| !matches!(first, b'[' | b'{'))
            {
                continue;
            }
            {
                let mut state = lock(&self.state);
                let hello = state.hello.as_ref();
                if hello.is_some_and(|(id, _)| peek.is_some_and(|peek| peek.answers(id))) {
                    state.hello = None;
                    state.is_open = true;
                }
            }
            if !(self.hooks.heard)(Heard::Line(line.clone())) {
                return;
            }
            // (One long answer isn't kept for the short ones after it.)
            line.shrink_to(64 * 1024);
        }
    }

    fn stop(&self) {
        let child = lock(&self.child).take();
        drop(child);
    }

    fn is_over(&self, last: &str) {
        let last = words::last_words(last).map(|last| words::sentence(last, &self.secrets));
        let why = match last {
            Some(last) if !last.is_empty() => format!("It stopped right after it started: {last}"),
            _ => "It stopped right after it started.".to_owned(),
        };
        let hello = {
            let mut state = lock(&self.state);
            if state.is_open || state.is_ended {
                drop(state);
                (self.hooks.heard)(Heard::Over);
                return;
            }
            let said = format!("{} couldn’t start: {why}", self.name);
            let hello = state.hello.take();
            let answer = hello.and_then(|(_, hello)| without::answer(&hello, &self.name, &said));
            state.failed = Some(said);
            answer
        };
        (self.hooks.told)(Problem {
            why,
            sign_in: None,
            is_open: false,
        });
        if let Some(answer) = hello {
            (self.hooks.heard)(Heard::Line(answer));
        }
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        lock(&self.0.state).is_ended = true;
        self.0.stop();
    }
}
