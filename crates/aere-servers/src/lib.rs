//! A project's own MCP servers ("tools"): what the person gave one project's agents beside what each agent has of its own.
//!
//! An agent is given a small program of ours for each of them, which joins its input and output to the engine and knows nothing else. The
//! engine has the tool itself: it starts the program or talks to the web address, with the tool's keys, and passes on what is said on either
//! side, a line at a time ([`Server`]). So no agent is ever handed a key: what it was given, and may write into its logs and history, is our
//! program's name and the tool's number.
//!
//! A tool never stops a chat. One that can't start, or that the web address won't have, is to the agent a server with no tools that says
//! why ([`Without`]), and the person hears of it ([`Hooks::told`]).
//!
//! Nothing here is async: a tool has threads of its own, few and mostly asleep.
//!
//! - [`address`]: where a tool may be.
//! - [`launch`]: what is to be started or reached.
//! - `program`, `web`, `without`: the three kinds of [`Server`].
//! - [`recipe`]: how one that came in a plugin is started.
//! - [`check`]: trying one, as an agent would.
//! - [`sign_in`]: the person's sign-in to one at a web address.
//! - [`words`]: a command line's words, and what a tool says in a sentence for the person, without its keys.

pub mod address;
pub mod check;
mod events;
pub mod launch;
mod program;
pub mod recipe;
#[cfg(test)]
mod recipe_tests;
pub mod sign_in;
#[cfg(test)]
mod sign_in_tests;
#[cfg(test)]
mod tests;
mod web;
mod without;
pub mod words;

pub use launch::Launch;
pub use recipe::Recipe;
pub use web::{Ask, Renew, Renewal, Wanted};

use bytes::Bytes;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

/// A longer message ends the tool: nobody means to send an agent more.
pub const MAX_MESSAGE: usize = 32 * 1024 * 1024;

/// Something the person has to know about a tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// In a sentence, without a key.
    pub why: String,
    /// Signing in would solve it.
    pub sign_in: Option<Wanted>,
    /// It was open: this is about one of its calls.
    pub is_open: bool,
}

/// What a tool has to say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Heard {
    /// One JSON message, without a line's end.
    Line(Vec<u8>),
    /// It is over. Nothing comes after it.
    Over,
}

/// Stops what takes a while, from any thread.
#[derive(Default)]
pub struct Stop {
    is_stopped: AtomicBool,
    wakes: Mutex<Vec<Box<dyn Fn() + Send>>>,
}

impl Stop {
    pub fn stop(&self) {
        let mut wakes = self.wakes.lock().unwrap_or_else(PoisonError::into_inner);
        self.is_stopped.store(true, Ordering::Relaxed);
        wakes.drain(..).for_each(|wake| wake());
    }

    pub fn is_stopped(&self) -> bool {
        self.is_stopped.load(Ordering::Relaxed)
    }

    /// `wake` is called once it is stopped: whoever waits looks then. It may not wait itself.
    pub fn wakes(&self, wake: impl Fn() + Send + 'static) {
        let mut wakes = self.wakes.lock().unwrap_or_else(PoisonError::into_inner);
        if self.is_stopped() {
            drop(wakes);
            wake();
        } else {
            wakes.push(Box::new(wake));
        }
    }
}

/// How a [`Server`] reaches whoever opened it. All of it may be called from any thread.
pub struct Hooks {
    /// Never twice at once. It may wait: then the tool does too. `false`: nobody listens any more.
    pub heard: Box<dyn Fn(Heard) -> bool + Send + Sync>,
    pub told: Box<dyn Fn(Problem) + Send + Sync>,
    /// The person's sign-in to a web address that may have one.
    pub renew: Option<Renew>,
}

/// One of a project's tools, open for one agent. Dropped, it ends, with everything it started.
pub enum Server {
    Program(program::Program),
    Web(web::Web),
    Without(without::Without),
}

impl Server {
    /// `name`: what the person calls it. `env`: what a program starts in, the tool's keys and `PATH` aside.
    pub fn open(name: &str, launch: Launch, env: &HashMap<String, String>, hooks: Hooks) -> Self {
        let secrets = launch.secrets();
        match launch {
            Launch::Program {
                command,
                args,
                keys,
                vars,
                path,
                folder,
                secrets: _,
            } => {
                let start = program::Start {
                    command: &command,
                    args: &args,
                    vars: vars.into_iter().chain(keys).collect(),
                    path: path.as_deref(),
                    folder,
                    secrets,
                };
                program::Program::start(name, start, env, hooks)
                    .map_or_else(Self::Without, Self::Program)
            }
            Launch::Web { url, headers, .. } => Self::Web(web::Web::new(url, headers, hooks)),
        }
    }

    /// One that can't be started at all: `why` is a sentence for the agent.
    pub fn without(name: &str, why: &str, hooks: Hooks) -> Self {
        Self::Without(without::Without::new(name, why, hooks.heard))
    }

    /// One line of the agent's. Comes back once the next may be said, which can take a while.
    pub fn say(&self, line: impl Into<Bytes>) {
        let line = line.into();
        match self {
            Self::Program(program) => program.say(&line),
            Self::Web(web) => web.say(line),
            Self::Without(without) => without.say(&line),
        }
    }

    /// Ends it from elsewhere, for as long as it is there: the person took the tool away.
    pub fn ender(&self) -> Option<Box<dyn Fn() + Send + Sync>> {
        match self {
            Self::Program(program) => Some(Box::new(program.ender())),
            Self::Web(web) => Some(Box::new(web.ender())),
            Self::Without(_) => None,
        }
    }

    /// The agent is gone. A program gets a moment to end by itself. May be called while [`Self::say`] waits, which then comes back.
    pub fn end(&self) {
        match self {
            Self::Program(program) => program.end(),
            Self::Web(web) => web.end(),
            Self::Without(_) => {}
        }
    }
}
