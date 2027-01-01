//! Agents of another machine using this computer's browser for their chats, one guest page per chat
//! (`loft-core/src/browser.rs`: `Core::guest_browser`).
//!
//! Nothing is allowed by default: each chat and each site is asked here, on a card the person at
//! this computer answers ([`loft_protocol::MachineAct::AnswerBrowser`]), and the answer lasts in memory
//! only until the chat ends or this engine stops. A local site of that machine (`localhost:3000`) is
//! opened through this computer's forwarded port of it (`reach/sites.rs`), and its page here is only
//! that port.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aere_wire::Request as WireRequest;
use loft_protocol::MachineBrowserAsk;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use url::{Host, Url};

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

/// Where a link points, as much as this needs: its normalized origin and whether it means this
/// computer itself.
struct Target {
    /// `scheme://host:port`, normalized as `url::Url` reads it.
    origin: String,
    /// The address, to rewrite a local one to this computer's forwarded port.
    url: Url,
    port: u16,
    is_local: bool,
}

fn is_local_v4(ip: Ipv4Addr) -> bool {
    ip.is_loopback() || ip.is_unspecified()
}

fn is_local_addr(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_local_v4(ip),
        IpAddr::V6(ip) => {
            ip.is_loopback()
                || ip.is_unspecified()
                || ip.to_ipv4_mapped().is_some_and(is_local_v4)
                || ip.to_ipv4().is_some_and(is_local_v4)
        }
    }
}

/// The site at `url`, or why another machine's agent may not open it here. Only http and https;
/// every spelling of this computer's own loopback (including `localhost.`, `*.localhost`, decimal,
/// octal and hex IPv4, and IPv6 mapped forms) is marked local, so it is forwarded through the other
/// machine's site port instead of ever reaching this computer's own loopback.
fn parse_target(url: &str) -> Result<Target, String> {
    let parsed =
        Url::parse(url.trim()).map_err(|_| "That isn't an address with a site.".to_owned())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(
            "Another machine's agent can open only http and https pages here, never a file."
                .to_owned(),
        );
    }
    let host = parsed
        .host()
        .ok_or_else(|| "That isn't an address with a site.".to_owned())?;
    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| "That isn't an address with a site.".to_owned())?;
    let is_local = match host {
        Host::Domain(domain) => {
            let name = domain.trim_end_matches('.').to_ascii_lowercase();
            name == "localhost" || name.ends_with(".localhost")
        }
        Host::Ipv4(ip) => is_local_v4(ip),
        Host::Ipv6(ip) => is_local_addr(IpAddr::V6(ip)),
    };
    let host_text = match host {
        Host::Domain(domain) => domain.trim_end_matches('.').to_ascii_lowercase(),
        Host::Ipv4(ip) => ip.to_string(),
        Host::Ipv6(ip) => format!("[{ip}]"),
    };
    Ok(Target {
        origin: format!("{}://{host_text}:{port}", parsed.scheme()),
        url: parsed,
        port,
        is_local,
    })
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

    async fn say(&self, machine: &str, request: WireRequest) {
        self.to
            .send(Msg::GuestRequest {
                machine: machine.to_owned(),
                request,
            })
            .await
            .ok();
    }

    async fn answer_error(&self, machine: &str, id: &str, message: &str) {
        let error = json!({ "message": message }).to_string();
        self.say(
            machine,
            WireRequest::Browsed {
                id: id.to_owned(),
                result: None,
                error: Some(error),
                may_read: false,
            },
        )
        .await;
    }

    /// Answer a step that can't be taken at all, before anyone waits for it.
    fn reject(&self, machine: &str, id: &str, message: &'static str) {
        let (to, machine, id) = (self.to.clone(), machine.to_owned(), id.to_owned());
        let error = json!({ "message": message }).to_string();
        tokio::spawn(async move {
            to.send(Msg::GuestRequest {
                machine,
                request: WireRequest::Browsed {
                    id,
                    result: None,
                    error: Some(error),
                    may_read: false,
                },
            })
            .await
            .ok();
        });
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
        if id.is_empty() {
            return;
        }
        if id.chars().count() > 100 || step.len() > 128 * 1024 {
            self.reject(machine, &id, "That browser step is too long for one call.");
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
            if state.steps.contains_key(&key) {
                drop(state);
                self.reject(machine, &id, "That browser step is already going here.");
                return;
            }
            if its >= MAX_STEPS {
                drop(state);
                self.reject(
                    machine,
                    &id,
                    "Too much is going on in the browser here. Wait for the other calls, then try again.",
                );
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
                self.reject(
                    machine,
                    &id,
                    "Too many chats use the browser here already. Leave out \"on\" to use your own.",
                );
                return;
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
                ).await;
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
                ).await;
            };
            let allowed = if parsed.is_local {
                if parsed.port < 1024 || !crate::host::may_open_port(parsed.port) {
                    return self
                        .answer_error(
                            &machine,
                            &id,
                            "This computer opens pages of that machine only on ports from 1024 up.",
                        )
                        .await;
                }
                let local = match self.sites.ensure(&machine, parsed.port).await {
                    Ok(local) => local,
                    Err(why) => return self.answer_error(&machine, &id, &why).await,
                };
                let mut target = parsed.url.clone();
                if target.set_host(Some("127.0.0.1")).is_err()
                    || target.set_port(Some(local)).is_err()
                {
                    return self
                        .answer_error(&machine, &id, "That local address couldn't be opened here.")
                        .await;
                }
                if let Some(obj) = value.as_object_mut() {
                    obj.insert("url".to_owned(), Value::String(target.to_string()));
                }
                format!("{}://127.0.0.1:{local}", parsed.url.scheme())
            } else {
                parsed.origin.clone()
            };
            site = Some((parsed.origin, allowed));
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
                    ).await;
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
                )
                .await;
                let allow = receiver.await.unwrap_or(false);
                self.say(
                    &machine,
                    WireRequest::BrowseWaits {
                        id: id.clone(),
                        waits: false,
                    },
                )
                .await;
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
                    ).await;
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
            return self
                .answer_error(
                    &machine,
                    &id,
                    "This chat has no tab here yet. Navigate to a page first.",
                )
                .await;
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
            Ok(result) => {
                self.say(
                    &machine,
                    WireRequest::Browsed {
                        id: id.clone(),
                        result: Some(result),
                        error: None,
                        may_read: true,
                    },
                )
                .await
            }
            Err(why) => self.answer_error(&machine, &id, &why).await,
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
        assert_eq!(http.origin, "http://localhost:3000");
        assert!(http.is_local);
        assert_eq!(http.port, 3000);
        let public = parse_target("https://Example.com/x").unwrap();
        assert_eq!(public.origin, "https://example.com:443");
        assert!(!public.is_local);
        let v6 = parse_target("http://[::1]:5173/").unwrap();
        assert_eq!(v6.origin, "http://[::1]:5173");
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

    #[test]
    fn every_spelling_of_this_computers_loopback_is_local() {
        for url in [
            "http://localhost:3000/",
            "http://localhost.:3000/",
            "http://app.localhost:3000/",
            "http://127.0.0.1:3000/",
            "http://127.0.0.2:3000/",
            "http://127.1:3000/",
            "http://0177.0.0.1:3000/",
            "http://2130706433:3000/",
            "http://0x7f000001:3000/",
            "http://0.0.0.0:3000/",
            "http://[::1]:3000/",
            "http://[0:0:0:0:0:0:0:1]:3000/",
            "http://[::ffff:127.0.0.1]:3000/",
            "http://[::]:3000/",
        ] {
            let target = parse_target(url).unwrap_or_else(|why| panic!("{url}: {why}"));
            assert!(target.is_local, "{url}");
            assert_eq!(target.port, 3000, "{url}");
        }
    }

    #[test]
    fn a_backslash_cannot_hide_another_host() {
        for url in ["http://evil.com\\@localhost:3000/", "http://evil.com:3000/"] {
            let target = parse_target(url).unwrap_or_else(|why| panic!("{url}: {why}"));
            assert!(!target.is_local, "{url}");
            assert!(
                !target.origin.contains("localhost"),
                "{url}: {}",
                target.origin
            );
        }
    }
}
