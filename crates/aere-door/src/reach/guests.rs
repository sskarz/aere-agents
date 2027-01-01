//! Agents of another machine using this computer's browser for their chats, one guest page per chat
//! (`loft-core/src/browser.rs`: `Core::guest_browser`).
//!
//! Nothing is allowed by default: each chat and each site is asked here, on a card the person at
//! this computer answers ([`loft_protocol::MachineAct::AnswerBrowser`]), and the answer lasts in memory
//! only until the chat ends or this engine stops. A local site of that machine (`localhost:3000`) is
//! opened through this computer's forwarded port of it (`reach/sites.rs`), and its page here is only
//! that port.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aere_wire::Request as WireRequest;
use loft_protocol::MachineBrowserAsk;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use super::sites::Sites;
use crate::door::Msg;
use crate::engine::{Engine, GuestBrowser, GuestChat};

/// One machine may have so many steps under way.
const MAX_STEPS: usize = 16;
/// One machine may have guest chats here at once.
const MAX_CHATS: usize = 8;
/// After a no, the person is not asked about that machine for this long, twice as long each time, an hour at most.
const QUIET: Duration = Duration::from_secs(60);
const QUIET_MOST: Duration = Duration::from_secs(3600);

#[derive(Default)]
struct State {
    /// By machine and chat: the origins the person allowed for it here.
    chats: HashMap<(String, String), HashSet<String>>,
    /// Steps of machines that are running or wait for their person: by machine and id, the chat.
    steps: HashMap<(String, String), String>,
    /// Cards that wait for the person, in order.
    asks: Vec<Ask>,
    /// Where a card was just denied: how many times, and until when the machine isn't asked.
    refused: HashMap<String, (u8, Instant)>,
}

struct Ask {
    order: u64,
    machine: String,
    id: String,
    chat: String,
    agent: String,
    /// The site as the other machine's agent knows it, for the card.
    origin: String,
    /// The site as it loads here (often the same; a local one is this computer's forwarded port).
    allowed: String,
    answer: oneshot::Sender<bool>,
}

pub(crate) struct Guests {
    engine: Arc<dyn Engine>,
    to: mpsc::Sender<Msg>,
    sites: Arc<Sites>,
    state: Mutex<State>,
    next_id: AtomicU64,
}

fn lock<T>(state: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    state.lock().unwrap_or_else(|error| error.into_inner())
}

/// Where a link points, as much as this needs: its scheme, host, port and how it is written.
struct Target {
    scheme: &'static str,
    host: String,
    port: u16,
    is_local: bool,
    /// Where the authority begins after `scheme://`, and where it ends.
    authority_at: usize,
    authority_end: usize,
}

fn parse_target(url: &str) -> Result<Target, String> {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    let (scheme, secure, rest_at) = if lower.starts_with("http://") {
        ("http", false, 7)
    } else if lower.starts_with("https://") {
        ("https", true, 8)
    } else {
        return Err(
            "Another machine's agent can open only http and https pages here, never a file."
                .to_owned(),
        );
    };
    let rest = &trimmed[rest_at..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return Err("That isn't an address with a site.".to_owned());
    }
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let (host, port) = if let Some(after) = host_port.strip_prefix('[') {
        let (host, tail) = after
            .split_once(']')
            .ok_or_else(|| "That isn't an address with a site.".to_owned())?;
        let port = match tail.strip_prefix(':') {
            Some(port) => port
                .parse()
                .map_err(|_| "That isn't an address with a site.".to_owned())?,
            None => {
                if secure {
                    443
                } else {
                    80
                }
            }
        };
        (host.to_ascii_lowercase(), port)
    } else {
        let (host, port) = match host_port.rsplit_once(':') {
            Some((host, port)) => {
                let port = port
                    .parse()
                    .map_err(|_| "That isn't an address with a site.".to_owned())?;
                (host, port)
            }
            None => (host_port, if secure { 443 } else { 80 }),
        };
        (host.to_ascii_lowercase(), port)
    };
    if host.is_empty() || host.contains('/') {
        return Err("That isn't an address with a site.".to_owned());
    }
    let is_local = matches!(host.as_str(), "localhost" | "127.0.0.1" | "0.0.0.0" | "::1");
    Ok(Target {
        scheme,
        host,
        port,
        is_local,
        authority_at: rest_at,
        authority_end,
    })
}

impl Target {
    fn origin(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        format!("{}://{host}:{}", self.scheme, self.port)
    }
}

impl Guests {
    pub(crate) fn new(
        engine: Arc<dyn Engine>,
        to: mpsc::Sender<Msg>,
        sites: Arc<Sites>,
    ) -> Arc<Self> {
        Arc::new(Self {
            engine,
            to,
            sites,
            state: Mutex::new(State::default()),
            next_id: AtomicU64::new(1),
        })
    }

    /// The card this machine has up now, if any (`Machine::browser_ask`).
    pub(crate) fn ask_for(&self, machine: &str) -> Option<MachineBrowserAsk> {
        let state = lock(&self.state);
        let ask = state
            .asks
            .iter()
            .filter(|ask| ask.machine.as_str() == machine)
            .min_by_key(|ask| ask.order)?;
        Some(MachineBrowserAsk {
            id: ask.id.clone(),
            chat: ask.chat.clone(),
            agent: ask.agent.clone(),
            origin: ask.origin.clone(),
        })
    }

    /// The person here answered a card.
    pub(crate) fn answer(&self, machine: &str, id: &str, allow: bool) -> bool {
        let mut state = lock(&self.state);
        let Some(at) = state
            .asks
            .iter()
            .position(|ask| ask.machine.as_str() == machine && ask.id == id)
        else {
            return false;
        };
        let ask = state.asks.remove(at);
        if allow {
            state.refused.remove(machine);
        } else {
            let count = state.refused.get(machine).map_or(0, |(count, _)| *count) + 1;
            let pause = QUIET
                .saturating_mul(1_u32 << u32::from(count.saturating_sub(1).min(6)))
                .min(QUIET_MOST);
            state
                .refused
                .insert(machine.to_owned(), (count, Instant::now() + pause));
        }
        drop(state);
        ask.answer.send(allow).ok();
        self.wake();
        true
    }

    fn wake(&self) {
        self.to.try_send(Msg::Guests).ok();
    }

    fn say(&self, machine: &str, request: WireRequest) {
        let (to, machine) = (self.to.clone(), machine.to_owned());
        tokio::spawn(async move {
            to.send(Msg::GuestRequest { machine, request }).await.ok();
        });
    }

    fn answer_error(&self, machine: &str, id: &str, message: &str) {
        let error = json!({ "message": message }).to_string();
        self.say(
            machine,
            WireRequest::Browsed {
                id: id.to_owned(),
                result: None,
                error: Some(error),
                may_read: false,
            },
        );
    }

    /// An agent of `machine` asked for a browser step in one of its chats.
    pub(crate) fn browse(
        self: &Arc<Self>,
        machine: &str,
        id: String,
        chat: String,
        agent: String,
        step: String,
    ) {
        if id.is_empty() || id.len() > 100 || step.len() > 128 * 1024 {
            return;
        }
        let key = (machine.to_owned(), id.clone());
        {
            let mut state = lock(&self.state);
            let its = state
                .steps
                .keys()
                .filter(|(it, _)| it.as_str() == machine)
                .count();
            if state.steps.contains_key(&key) || its >= MAX_STEPS {
                return;
            }
            let chats = state
                .chats
                .keys()
                .filter(|(it, _)| it.as_str() == machine)
                .count();
            let is_known = state
                .chats
                .contains_key(&(machine.to_owned(), chat.clone()));
            if !is_known && chats >= MAX_CHATS {
                drop(state);
                return self.answer_error(
                    machine,
                    &id,
                    "Too many chats use the browser here already. Leave out \"on\" to use your own.",
                );
            }
            state.steps.insert(key, chat.clone());
        }
        let this = self.clone();
        let (machine, chat, agent) = (machine.to_owned(), chat, agent);
        tokio::spawn(async move {
            this.perform(machine, id, chat, agent, step).await;
        });
    }

    async fn perform(
        self: Arc<Self>,
        machine: String,
        id: String,
        chat: String,
        agent: String,
        step: String,
    ) {
        let _done = StepDone {
            guests: self.clone(),
            machine: machine.clone(),
            id: id.clone(),
        };
        let mut value: Value = match serde_json::from_str(&step) {
            Ok(value) => value,
            Err(_) => {
                return self.answer_error(
                    &machine,
                    &id,
                    "That isn't a browser command this Aere knows. Ask the user to update Aere on both.",
                );
            }
        };
        let action = value
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let url = if matches!(action.as_str(), "navigate" | "tabs") {
            value.get("url").and_then(Value::as_str).map(str::to_owned)
        } else {
            None
        };
        let mut site: Option<(String, String)> = None;
        if let Some(url) = url {
            let Ok(parsed) = parse_target(&url) else {
                return self.answer_error(
                    &machine,
                    &id,
                    "Another machine's agent can open only http and https pages here, never a file.",
                );
            };
            let origin = parsed.origin();
            let allowed = if parsed.is_local {
                if parsed.port < 1024 || !aere_wire::may_open(i64::from(parsed.port)) {
                    return self.answer_error(
                        &machine,
                        &id,
                        "This computer opens pages of that machine only on ports from 1024 up.",
                    );
                }
                let local = match self.sites.ensure(&machine, parsed.port).await {
                    Ok(local) => local,
                    Err(why) => return self.answer_error(&machine, &id, &why),
                };
                let trimmed = url.trim();
                let rest = &trimmed[parsed.authority_at + parsed.authority_end..];
                let rewritten = format!("{}://127.0.0.1:{local}{rest}", parsed.scheme);
                if let Some(obj) = value.as_object_mut() {
                    obj.insert("url".to_owned(), Value::String(rewritten));
                }
                format!("{}://127.0.0.1:{local}", parsed.scheme)
            } else {
                origin.clone()
            };
            site = Some((origin, allowed));
        }
        if let Some((origin, allowed)) = &site {
            let already = lock(&self.state)
                .chats
                .get(&(machine.clone(), chat.clone()))
                .is_some_and(|set| set.contains(allowed));
            if !already {
                let is_quiet = lock(&self.state)
                    .refused
                    .get(&machine)
                    .is_some_and(|(_, until)| *until > Instant::now());
                if is_quiet {
                    return self.answer_error(
                        &machine,
                        &id,
                        "The user didn't allow it there just now. Don't ask again unless they want it.",
                    );
                }
                let order = self.next_id.fetch_add(1, Ordering::Relaxed);
                let (sender, receiver) = oneshot::channel();
                lock(&self.state).asks.push(Ask {
                    order,
                    machine: machine.clone(),
                    id: id.clone(),
                    chat: chat.clone(),
                    agent: agent.clone(),
                    origin: origin.clone(),
                    allowed: allowed.clone(),
                    answer: sender,
                });
                self.wake();
                self.say(
                    &machine,
                    WireRequest::BrowseWaits {
                        id: id.clone(),
                        waits: true,
                    },
                );
                let allow = receiver.await.unwrap_or(false);
                self.say(
                    &machine,
                    WireRequest::BrowseWaits {
                        id: id.clone(),
                        waits: false,
                    },
                );
                if !lock(&self.state)
                    .steps
                    .contains_key(&(machine.clone(), id.clone()))
                {
                    return;
                }
                if !allow {
                    return self.answer_error(
                        &machine,
                        &id,
                        "The user didn't allow it there. Leave out \"on\" to use your own browser session. Don't ask again unless the user wants it.",
                    );
                }
                lock(&self.state)
                    .chats
                    .entry((machine.clone(), chat.clone()))
                    .or_default()
                    .insert(allowed.clone());
            }
        }
        let allowed: Vec<String> = lock(&self.state)
            .chats
            .get(&(machine.clone(), chat.clone()))
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default();
        if action != "navigate" && action != "tabs" && allowed.is_empty() {
            return self.answer_error(
                &machine,
                &id,
                "This chat has no tab here yet. Navigate to a page first.",
            );
        }
        let result = self
            .engine
            .guest_browser(GuestBrowser {
                machine: machine.clone(),
                chat: chat.clone(),
                agent,
                step: value.to_string(),
                allowed,
            })
            .await;
        if !lock(&self.state)
            .steps
            .contains_key(&(machine.clone(), id.clone()))
        {
            return;
        }
        match result {
            Ok(result) => self.say(
                &machine,
                WireRequest::Browsed {
                    id: id.clone(),
                    result: Some(result),
                    error: None,
                    may_read: true,
                },
            ),
            Err(why) => self.answer_error(&machine, &id, &why),
        }
    }

    /// No longer anyone waits for that step.
    pub(crate) fn stop(&self, machine: &str, id: &str) {
        let ask = {
            let mut state = lock(&self.state);
            let at = state
                .asks
                .iter()
                .position(|ask| ask.machine.as_str() == machine && ask.id == id);
            let ask = at.map(|at| state.asks.remove(at));
            state.steps.remove(&(machine.to_owned(), id.to_owned()));
            ask
        };
        if let Some(ask) = ask {
            ask.answer.send(false).ok();
        }
        self.wake();
    }

    /// That chat ended there: its tabs and its answers go.
    pub(crate) fn chat_ended(self: &Arc<Self>, machine: &str, chat: &str) {
        let removed_asks: Vec<Ask>;
        {
            let mut state = lock(&self.state);
            state.chats.remove(&(machine.to_owned(), chat.to_owned()));
            let (removed, kept): (Vec<_>, Vec<_>) = state
                .asks
                .drain(..)
                .partition(|ask| ask.machine.as_str() == machine && ask.chat == chat);
            state.asks = kept;
            state.steps.retain(|(its, _), its_chat| {
                !(its.as_str() == machine && its_chat.as_str() == chat)
            });
            removed_asks = removed;
        }
        for ask in removed_asks {
            ask.answer.send(false).ok();
        }
        let engine = self.engine.clone();
        let (machine, chat) = (machine.to_owned(), chat.to_owned());
        tokio::spawn(async move {
            engine.guest_chat_ended(GuestChat { machine, chat }).await;
        });
        self.wake();
    }

    /// Connected again: its tabs stay for those chats that still have something open there.
    pub(crate) fn open_again(self: &Arc<Self>, machine: &str, chats: &[String]) {
        let gone: Vec<String> = lock(&self.state)
            .chats
            .keys()
            .filter(|(its, chat)| its.as_str() == machine && !chats.contains(chat))
            .map(|(_, chat)| chat.clone())
            .collect();
        for chat in gone {
            self.chat_ended(machine, &chat);
        }
    }

    /// The machine was removed, or its line is over for good.
    pub(crate) fn forget_machine(self: &Arc<Self>, machine: &str) {
        let chats: Vec<String> = lock(&self.state)
            .chats
            .keys()
            .filter(|(its, _)| its.as_str() == machine)
            .map(|(_, chat)| chat.clone())
            .collect();
        for chat in chats {
            self.chat_ended(machine, &chat);
        }
        lock(&self.state).refused.remove(machine);
    }
}

/// Removes the step when its task is over, however it ends.
struct StepDone {
    guests: Arc<Guests>,
    machine: String,
    id: String,
}

impl Drop for StepDone {
    fn drop(&mut self) {
        lock(&self.guests.state)
            .steps
            .remove(&(self.machine.clone(), self.id.clone()));
        self.guests.wake();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_is_known_by_its_site_and_never_a_local_file() {
        let http = parse_target("http://localhost:3000/a?b").unwrap();
        assert_eq!(http.origin(), "http://localhost:3000");
        assert!(http.is_local);
        assert_eq!(
            http.authority_at + http.authority_end,
            "http://localhost:3000".len()
        );
        let public = parse_target("https://Example.com/x").unwrap();
        assert_eq!(public.origin(), "https://example.com:443");
        assert!(!public.is_local);
        let v6 = parse_target("http://[::1]:5173/").unwrap();
        assert_eq!(v6.origin(), "http://[::1]:5173");
        assert!(v6.is_local);
        for other in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,hi",
            "http://",
            "not a url",
        ] {
            assert!(parse_target(other).is_err(), "{other}");
        }
    }
}
