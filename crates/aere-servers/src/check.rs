//! Trying a tool: long enough to list what it can do, as an agent would.

use crate::without::Peek;
use crate::{Heard, Hooks, Launch, Problem, Renew, Renewal, Server, Stop, Wanted, words};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// A first `npx` or `uvx` start downloads the tool.
pub const TIME: Duration = Duration::from_secs(90);
/// Of its list.
const MAX_PAGES: i32 = 20;
const MAX_TOOLS: usize = 1000;
/// Of what waits, either way: a tool that says more waits itself, and one that asks more is none.
const MAX_WAITING: usize = 32;
/// Of the number a tool gives a question.
const MAX_ID: usize = 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Checked {
    /// The names of the tools it has.
    pub tools: Vec<String>,
    /// Why it couldn't start or answer, in a sentence without a key.
    pub problem: Option<String>,
    /// Signing in would solve it.
    pub sign_in: Option<Wanted>,
}

impl Checked {
    pub fn problem(why: impl Into<String>) -> Self {
        Self {
            problem: Some(why.into()),
            ..Self::default()
        }
    }
}

struct Asking<'a> {
    hears: Receiver<Said>,
    secrets: Arc<Mutex<Vec<String>>>,
    time: Duration,
    end: Instant,
    stop: &'a Stop,
}

enum Said {
    Line(Vec<u8>),
    Told(Problem),
    Over,
    /// Somebody stopped it.
    Look,
}

/// Starts it, asks what it can do, and ends it again. `stop`: set from another thread, it ends at once.
pub fn check(
    name: &str,
    launch: Launch,
    env: &HashMap<String, String>,
    renew: Option<Renew>,
    time: Duration,
    stop: &Stop,
) -> Checked {
    if let Some(problem) = launch.problem() {
        return Checked::problem(problem);
    }
    let secrets = Arc::new(Mutex::new(launch.secrets()));
    // (One that is renewed meanwhile is a secret too.)
    let renew = renew.map(|renew| {
        let secrets = secrets.clone();
        let ask = move |what| {
            let renewal = (renew.ask)(what);
            if let Renewal::Headers(headers) = &renewal {
                let mut secrets = secrets.lock().unwrap_or_else(PoisonError::into_inner);
                secrets.extend(headers.values().cloned());
            }
            renewal
        };
        Renew {
            is_signed_in: renew.is_signed_in,
            ask: Box::new(ask),
        }
    });
    let (says, hears) = sync_channel(MAX_WAITING);
    let (tells, looks) = (says.clone(), says.clone());
    // (With no room for it there is something to be heard, and then it is seen too.)
    stop.wakes(move || drop(looks.try_send(Said::Look)));
    let hooks = Hooks {
        heard: Box::new(move |heard| {
            let said = match heard {
                Heard::Line(line) => Said::Line(line),
                Heard::Over => Said::Over,
            };
            says.send(said).is_ok()
        }),
        told: Box::new(move |problem| {
            let _ = tells.send(Said::Told(problem));
        }),
        renew,
    };
    let server = &Server::open(name, launch, env, hooks);
    let asking = Asking {
        hears,
        secrets,
        time,
        end: Instant::now() + time,
        stop,
    };
    // What waits in `say` comes back when the tool ends, so that is done from here, whatever that one is at.
    let checked = std::thread::scope(|scope| {
        let (sends, lines) = sync_channel::<Vec<u8>>(MAX_WAITING);
        scope.spawn(move || {
            for line in lines {
                server.say(line);
            }
        });
        let checked = asking.ask(&|line| sends.try_send(line).is_ok());
        // (Nobody hears it any more: what it still says waits for nothing.)
        drop((sends, asking));
        server.end();
        checked
    });
    match checked {
        Ok(tools) if tools.is_empty() => Checked::problem("It started, but it has no tools."),
        Ok(tools) => Checked {
            tools,
            ..Checked::default()
        },
        Err(problem) => problem,
    }
}

#[derive(Deserialize)]
struct Tools {
    #[serde(default)]
    tools: Vec<Tool>,
    #[serde(rename = "nextCursor", default)]
    next: Option<String>,
}

#[derive(Deserialize)]
struct Tool {
    name: String,
}

impl Asking<'_> {
    fn ask(&self, say: &dyn Fn(Vec<u8>) -> bool) -> Result<Vec<String>, Checked> {
        let hello = json!({
            "protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": { "name": "Aere", "version": "1" },
        });
        self.request(say, 1, "initialize", hello)?;
        say(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#.to_vec());
        let (mut names, mut next) = (Vec::new(), None::<String>);
        for page in 0..MAX_PAGES {
            let params = next.take().map_or(json!({}), |at| json!({ "cursor": at }));
            let page = self.request(say, page + 2, "tools/list", params)?;
            let Ok(page) = serde_json::from_str::<Tools>(&page) else {
                return Err(Checked::problem("Its list of tools can’t be read."));
            };
            names.extend(page.tools.into_iter().map(|tool| tool.name));
            next = page.next.filter(|at| !at.is_empty());
            if next.is_none() || names.len() >= MAX_TOOLS {
                break;
            }
        }
        names.truncate(MAX_TOOLS);
        Ok(names)
    }

    /// The result, as it came.
    fn request(
        &self,
        say: &dyn Fn(Vec<u8>) -> bool,
        id: i32,
        method: &str,
        params: Value,
    ) -> Result<String, Checked> {
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        say(message.to_string().into_bytes());
        let id = Value::from(id);
        loop {
            let line = match self.next()? {
                Said::Line(line) => line,
                Said::Told(problem) => {
                    return Err(Checked {
                        problem: Some(problem.why),
                        sign_in: problem.sign_in,
                        ..Checked::default()
                    });
                }
                Said::Look => continue,
                Said::Over => {
                    return Err(Checked::problem(
                        "It stopped before it said what it can do.",
                    ));
                }
            };
            let Some(peek) = Peek::at(&line) else {
                continue;
            };
            if let (Some(method), Some(asked)) = (&peek.method, peek.id()) {
                // A server may ask its client things: a check has nothing to offer but an answer.
                let answer = if method == "ping" {
                    json!({ "jsonrpc": "2.0", "id": asked, "result": {} })
                } else {
                    let error = json!({ "code": -32601, "message": "Not available while Aere checks the tool." });
                    json!({ "jsonrpc": "2.0", "id": asked, "error": error })
                };
                let is_short = asked.to_string().len() <= MAX_ID;
                if !is_short || !say(answer.to_string().into_bytes()) {
                    return Err(Checked::problem("It asks more than Aere can answer."));
                }
                continue;
            }
            if !peek.answers(&id) {
                continue;
            }
            if let Some(result) = peek.result {
                return Ok(result.get().to_owned());
            }
            #[derive(Deserialize)]
            struct Error {
                message: String,
            }
            let error = peek.error.map(|error| error.get()).unwrap_or_default();
            let said = serde_json::from_str::<Error>(error).map(|error| error.message);
            let secrets = self.secrets.lock().unwrap_or_else(PoisonError::into_inner);
            let said = words::sentence(&said.unwrap_or_default(), &secrets);
            drop(secrets);
            // (A web address that wants a sign-in for one of its calls is told of right after its answer.)
            if let Ok(Said::Told(problem)) = self.hears.recv_timeout(Duration::from_millis(50)) {
                return Err(Checked {
                    problem: Some(problem.why),
                    sign_in: problem.sign_in,
                    ..Checked::default()
                });
            }
            return Err(Checked::problem(if said.is_empty() {
                "It answered with an error.".to_owned()
            } else {
                said
            }));
        }
    }

    fn next(&self) -> Result<Said, Checked> {
        loop {
            if self.stop.is_stopped() {
                return Err(Checked::problem("It was stopped."));
            }
            let left = self.end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                let seconds = self.time.as_secs().max(1);
                let s = if seconds == 1 { "" } else { "s" };
                return Err(Checked::problem(format!(
                    "It didn’t answer within {seconds} second{s}."
                )));
            }
            match self.hears.recv_timeout(left) {
                Ok(said) => return Ok(said),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(Said::Over),
            }
        }
    }
}
