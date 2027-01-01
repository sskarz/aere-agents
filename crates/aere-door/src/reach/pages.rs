//! What this machine's app sees of the machines that it opens, and what the person does there from here.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Instant;

use aere_secure::{Allowed, Now};
use aere_wire::{Ending, GrantAsk, Id, OwnKey, ProjectChange, Refusal, Request, Route};
use loft_protocol::{Machine, MachineAct, MachineFolders, MachineState, MachineTrouble};
use tokio::sync::{Notify, oneshot};
use uuid::Uuid;

use super::link::{Act, NOT_THERE, State, Trouble};
use super::mirror::{Mirror, Told};
use super::others::{Do, Others, Place};
use super::said::Said;
use crate::ssh::No;
use crate::tailscale::{is_tailscale, is_tailscale_text};
use crate::text::one_line;

/// Folders that are asked for at once.
const MAX_LOOKS: usize = 64;
const MAX_NAME: usize = 80;
const MAX_FOLDER: usize = 4_096;
// (A picture is at most 128 points wide.)
const MAX_ICON: usize = 96 * 1024;
const NOT_THAT: &str = "That can\u{2019}t be done there.";

/// What came of it, or why it wasn't done.
#[derive(Debug, PartialEq, Eq)]
pub enum Came {
    Done,
    /// Folders where some were asked for ([`MachineAct::Folders`]).
    Folders(MachineFolders),
    /// A site of that machine, at a port on this computer ([`MachineAct::OpenSite`]).
    Page {
        url: String,
        label: String,
    },
}

/// Somebody looks at a chat there.
struct Reader {
    machine: String,
    chat: Id,
    mirror: Mirror,
    /// Its link counts it. (Not one too many.)
    is_watched: bool,
    /// There is something new.
    wake: Arc<Notify>,
}

/// Who looks, and who waits for an answer.
#[derive(Default)]
pub(crate) struct Pages {
    readers: HashMap<u64, Reader>,
    presses: HashMap<String, oneshot::Sender<Result<Came, String>>>,
    looks: HashMap<String, oneshot::Sender<Result<Came, String>>>,
}

impl Pages {
    /// What a link says for whoever looks at that machine.
    pub(super) fn hear(&mut self, machine: &str, act: Act) {
        match act {
            Act::Chat(chat) => {
                let all = self.readers.values();
                let its = all.filter(|one| one.machine == machine && one.chat == chat);
                its.for_each(|one| one.wake.notify_one());
            }
            Act::Done { press, problem } => {
                if let Some(done) = self.presses.remove(&press) {
                    // In that machine's words.
                    let problem = problem.map(|problem| one_line(&problem, 400));
                    done.send(problem.map_or(Ok(Came::Done), Err)).ok();
                }
            }
            Act::Folders { id, folders } => {
                if let Some(done) = self.looks.remove(&id) {
                    let lost = "The connection dropped. Aere is connecting again.";
                    done.send(folders.map(Came::Folders).ok_or_else(|| lost.to_owned()))
                        .ok();
                }
            }
            _ => {}
        }
    }
}

impl Others {
    // Chats

    pub fn read(
        &mut self,
        reader: u64,
        (machine, name): (String, &str),
        chat: Id,
        wake: Arc<Notify>,
        now: Instant,
    ) {
        let mut is_watched = false;
        self.one(&machine, |link| is_watched = link.watch(chat, now));
        // It may be here already: another window shows it.
        wake.notify_one();
        let mirror = Mirror::new(&machine, self.name_of(&machine).unwrap_or(name), chat);
        let new = Reader {
            machine,
            chat,
            mirror,
            wake,
            is_watched,
        };
        self.pages.readers.insert(reader, new);
    }

    /// What is new for this one since it was asked for the last time.
    pub fn tell(&mut self, reader: u64, unix_ms: i64) -> Vec<Told> {
        let Some(one) = self.pages.readers.get_mut(&reader) else {
            return Vec::new();
        };
        let known = self.known.get(&one.machine);
        match known.and_then(|known| known.link.chat(one.chat)) {
            Some(chat) => one.mirror.tell(chat.ok(), unix_ms),
            None => Vec::new(),
        }
    }

    #[cfg(test)]
    pub fn watched(&self, machine: &str) -> usize {
        self.known.get(machine).map_or(0, |one| one.link.watched())
    }

    pub fn leave(&mut self, reader: u64) {
        if let Some(one) = self.pages.readers.remove(&reader)
            && one.is_watched
        {
            self.one(&one.machine, |link| link.unwatch(one.chat));
        }
    }

    /// What somebody looks at there, on a new link: each of them will leave it by itself.
    pub(super) fn show_again(&mut self, id: &str, now: Now) {
        let mut readers = std::mem::take(&mut self.pages.readers);
        for one in readers.values_mut().filter(|one| one.machine == id) {
            one.is_watched = false;
            self.one(id, |link| {
                one.is_watched = link.watch(one.chat, now.steady);
            });
        }
        self.pages.readers = readers;
    }

    // What the person does

    pub fn act(
        &mut self,
        machine: &str,
        act: MachineAct,
        done: oneshot::Sender<Result<Came, String>>,
        now: Instant,
    ) {
        self.steady = Some(now);
        let Some(place) = self.places.iter_mut().find(|place| place.id == machine) else {
            done.send(Err(
                "That machine isn\u{2019}t in your list any more.".to_owned()
            ))
            .ok();
            return;
        };
        match act {
            MachineAct::TryAgain => {
                self.try_again(machine, now);
                done.send(Ok(Came::Done)).ok();
            }
            MachineAct::Rename { name } => {
                let name = aere_secure::clean_name(&one_line(&name, MAX_NAME));
                place.name = Some(name).filter(|name| !name.is_empty());
                self.out.extend([Do::Save, Do::Changed]);
                done.send(Ok(Came::Done)).ok();
            }
            MachineAct::CloseTerminal { terminal } => {
                let is_closed =
                    (terminal.parse()).is_ok_and(|terminal| self.close_terminal(machine, terminal));
                self.out.push(Do::Changed);
                let came = if is_closed {
                    Ok(Came::Done)
                } else {
                    Err(NOT_THERE.to_owned())
                };
                done.send(came).ok();
            }
            act => {
                let is_on = self.known.get(machine).is_some_and(|one| one.link.is_on());
                if !is_on {
                    done.send(Err(NOT_THERE.to_owned())).ok();
                    return;
                }
                let request = request(act).filter(Request::is_within_limits);
                match request {
                    None => {
                        done.send(Err(NOT_THAT.to_owned())).ok();
                    }
                    Some(Request::Folders { id, path }) => {
                        // Whoever asked may have stopped waiting.
                        self.pages.looks.retain(|_, done| !done.is_closed());
                        if self.pages.looks.len() >= MAX_LOOKS {
                            done.send(Err(NOT_THAT.to_owned())).ok();
                            return;
                        }
                        self.pages.looks.insert(id.clone(), done);
                        self.one(machine, |link| link.folders(id, path, now));
                    }
                    Some(request) => {
                        match request.press() {
                            Some(press) => {
                                self.pages.presses.insert(press.to_owned(), done);
                            }
                            // Nothing comes back.
                            None => {
                                done.send(Ok(Came::Done)).ok();
                            }
                        }
                        self.one(machine, |link| link.press(request, now));
                    }
                }
            }
        }
    }

    // What the person sees

    /// Those that this machine opens. `own`: where it is itself, and `here` what it is called.
    pub fn machines(&self, devices: &[Allowed], own: &[IpAddr], here: &str) -> Vec<Machine> {
        let machine = |place: &Place| {
            // `None`: it can't come in here.
            let device = devices.iter().find(|device| device.id == place.id);
            let name = match (device, &place.over_ssh) {
                (Some(device), _) => &device.name,
                (None, Some(it)) => &it.name,
                (None, None) => return None,
            };
            let one = self.known.get(&place.id);
            let link = one.map(|one| &one.link);
            let said = link.and_then(|link| link.said());
            let was_on = one.and_then(|one| one.on_until);
            let is_on = link.is_some_and(|link| link.is_on());
            let state = match link.map(|link| link.state()) {
                None | Some(State::Off) => MachineState::Off,
                Some(State::Reaching) => MachineState::Connecting {
                    again: said.is_some(),
                },
                Some(State::Waits { code }) => MachineState::Waits {
                    code: one_line(code, 20),
                },
                // Until it says what is on it, nobody knows more of it than before.
                Some(State::On) if said.is_none() => MachineState::Connecting { again: false },
                Some(State::On) => MachineState::On,
                Some(State::Trouble(why)) => MachineState::Trouble {
                    why: trouble(why, place.route.as_ref(), own),
                },
            };
            let nothing = Said::default();
            let known = said.unwrap_or(&nothing);
            let last_seen = device.map_or(0, |device| device.last_seen);
            let seen = was_on.unwrap_or(0).max(last_seen);
            let sign_in_url = link.and_then(|link| {
                if let State::Trouble(Trouble::Ssh(crate::ssh::No::TailscaleAuth(Some(url)))) =
                    link.state()
                {
                    Some(url.clone())
                } else {
                    None
                }
            });
            let browser_ask = self
                .guests
                .as_ref()
                .and_then(|guests| guests.ask_for(&place.id));
            Some(Machine {
                id: place.id.clone(),
                name: place.name.clone().unwrap_or_else(|| name.clone()),
                kind: place.kind.clone(),
                state,
                is_one_way: device.is_none(),
                stale_since_ms: was_on.filter(|_| !is_on).map(|at| at * 1_000),
                last_seen_ms: (!is_on && seen > 0).then(|| seen * 1_000),
                has_tailscale: has_tailscale(place) && own.iter().any(|it| is_tailscale(*it)),
                needs_folder: known.needs_folder,
                agents: known.agents.clone(),
                looks_for_agents: known.looks_for_agents,
                projects: match said {
                    Some(said) => said.projects.clone(),
                    None => place.projects.iter().map(|known| known.project()).collect(),
                },
                chats: known.chats.clone(),
                terminals: self.terminals_of(&place.id),
                sign_in_url,
                browser_ask,
            })
        };
        // In the order in which they were allowed, then those that can't come in.
        let at = |place: &Place| devices.iter().position(|device| device.id == place.id);
        let mut places: Vec<_> = self.places.iter().collect();
        places.sort_by_key(|place| at(place).unwrap_or(devices.len()));
        let mut all: Vec<_> = places.into_iter().filter_map(machine).collect();
        // Each says itself what it is called. Two that say the same, or one that says it is this one, are told apart by their keys.
        let named: Vec<_> = (all.iter())
            .map(|one| (one.id.clone(), one.name.to_lowercase()))
            .collect();
        for one in &mut all {
            let name = one.name.to_lowercase();
            let is_others = |(id, other): &(String, String)| *id != one.id && *other == name;
            if self.name_of(&one.id).is_none()
                && (name == here.to_lowercase() || named.iter().any(is_others))
            {
                let key = one.id.chars().filter(char::is_ascii_alphanumeric).take(4);
                one.name = format!("{} \u{00B7} {}", one.name, key.collect::<String>());
            }
        }
        all
    }

    /// What the person calls it here.
    pub fn name_of(&self, id: &str) -> Option<&str> {
        self.places
            .iter()
            .find(|place| place.id == id)?
            .name
            .as_deref()
    }
}

fn has_tailscale(place: &Place) -> bool {
    let mut addresses = place.route.iter().flat_map(|route| &route.addresses);
    addresses.any(|address| is_tailscale_text(address))
}

fn trouble(why: &Trouble, there: Option<&Route>, own: &[IpAddr]) -> MachineTrouble {
    match why {
        Trouble::Unreachable => where_it_is(there, own),
        Trouble::Closed => MachineTrouble::Closed,
        Trouble::Lost => MachineTrouble::Lost,
        Trouble::OtherMachine => MachineTrouble::OtherMachine,
        Trouble::NobodyHere => MachineTrouble::Unanswered,
        // (Only while it is added.)
        Trouble::ThisOne | Trouble::NotSharing => MachineTrouble::OtherMachine,
        Trouble::Ssh(why) => match why {
            No::UnknownName => MachineTrouble::UnknownName,
            No::LoginOff => MachineTrouble::LoginOff,
            No::KeyRefused => MachineTrouble::KeyRefused,
            No::FirstTime => MachineTrouble::FirstTime,
            No::KeyChanged => MachineTrouble::KeyChanged,
            No::Missing => MachineTrouble::Missing,
            No::TailscaleAuth(_) => MachineTrouble::TailscaleAuth,
            No::Other(_) => MachineTrouble::Ssh,
        },
        Trouble::Refused(why) => match why {
            Refusal::Denied => MachineTrouble::SaidNo,
            Refusal::Unanswered => MachineTrouble::Unanswered,
            Refusal::TryLater => MachineTrouble::Busy,
            Refusal::SharingOff => MachineTrouble::SharingOff,
            Refusal::HostIsOlder => MachineTrouble::NeedsUpdate,
            Refusal::DeviceIsOlder => MachineTrouble::ThisNeedsUpdate,
            Refusal::NotOpen => MachineTrouble::Closed,
            Refusal::NotLooking => MachineTrouble::NotLooking,
            Refusal::NotForAgents | Refusal::WrongProof => MachineTrouble::Unsafe,
        },
        Trouble::Ended(why) => match why {
            Ending::SharingOff => MachineTrouble::SharingOff,
            Ending::Removed => MachineTrouble::Removed,
            Ending::AgentsOff => MachineTrouble::AgentsOff,
            Ending::Quitting => MachineTrouble::Closed,
        },
    }
}

/// Why it doesn't answer, as far as this one can tell from where the two are: so that the person hears "it is asleep" or "you are on another
/// network", not both.
fn where_it_is(there: Option<&Route>, own: &[IpAddr]) -> MachineTrouble {
    if own.is_empty() {
        return MachineTrouble::Offline;
    }
    // What is in one home shares it.
    let network = |address: IpAddr| match address {
        IpAddr::V4(it) if !is_tailscale(address) => {
            Some([it.octets()[0], it.octets()[1], it.octets()[2]])
        }
        _ => None,
    };
    let addresses = there
        .map(|route| route.addresses.as_slice())
        .unwrap_or_default();
    let near = |text: &String| text.parse().ok().and_then(network);
    let theirs: Vec<_> = addresses.iter().filter_map(near).collect();
    let ours: Vec<_> = own.iter().copied().filter_map(network).collect();
    // Without an address of one of the two nothing can be said against it.
    if theirs.is_empty() || ours.is_empty() || theirs.iter().any(|it| ours.contains(it)) {
        return MachineTrouble::Asleep;
    }
    if !addresses.iter().any(|address| is_tailscale_text(address)) {
        return MachineTrouble::Elsewhere;
    }
    match own.iter().any(|address| is_tailscale(*address)) {
        true => MachineTrouble::Asleep,
        false => MachineTrouble::TailscaleOff,
    }
}

/// `None`: nothing that machine could do.
fn request(act: MachineAct) -> Option<Request> {
    let id = Uuid::new_v4().to_string();
    let short = |text: String, most: usize| (text.len() <= most).then_some(text);
    let change = |change| Request::Project {
        id: id.clone(),
        change,
    };
    Some(match act {
        MachineAct::TryAgain
        | MachineAct::Rename { .. }
        | MachineAct::CloseTerminal { .. }
        | MachineAct::OpenSite { .. }
        | MachineAct::AnswerBrowser { .. } => {
            return None;
        }
        MachineAct::AskTerminal => Request::AskGrant {
            id,
            ask: GrantAsk::Terminal,
        },
        MachineAct::LookForAgents => change(ProjectChange::LookForAgents {}),
        MachineAct::AddProject {
            folder,
            name,
            agent,
            icon,
            id,
        } => change(ProjectChange::Add {
            folder: short(folder, MAX_FOLDER)?,
            name: Some(short(name, 4 * MAX_NAME)?),
            agent: agent.map(|agent| agent.to_string()),
            icon: icon.filter(|icon| icon.len() <= MAX_ICON),
            id: Some(id.parse().ok()?),
        }),
        MachineAct::RenameProject { project, name } => change(ProjectChange::Rename {
            project: project.parse().ok()?,
            name: short(name, 4 * MAX_NAME)?,
        }),
        MachineAct::RemoveProject { project } => change(ProjectChange::Remove {
            project: project.parse().ok()?,
        }),
        MachineAct::MakeFolder { path } => change(ProjectChange::MakeFolder {
            path: short(path, MAX_FOLDER)?,
        }),
        MachineAct::Folders { path } => Request::Folders {
            id,
            path: match path {
                Some(path) => Some(short(path, MAX_FOLDER)?),
                None => None,
            },
        },
        MachineAct::NewChat {
            chat,
            folder,
            agent,
            text,
        } => Request::NewChat {
            id,
            chat: chat.parse().ok()?,
            folder: match folder {
                Some(folder) => Some(short(folder, MAX_FOLDER)?),
                None => None,
            },
            agent: agent.map(|agent| agent.to_string()),
            text,
            setup: None,
            files: None,
            project: None,
        },
        MachineAct::Send {
            project,
            chat,
            text,
        } => Request::Send {
            id,
            project: match project {
                Some(project) => project.parse().ok()?,
                None => Id::NO_PROJECT,
            },
            chat: match chat {
                Some(chat) => Some(chat.parse().ok()?),
                None => None,
            },
            text,
            files: None,
            next: None,
        },
        MachineAct::Stop { chat } => Request::Stop {
            id,
            chat: chat.parse().ok()?,
        },
        MachineAct::StopWork { chat, machine } => Request::StopWork {
            id,
            chat: chat.parse().ok()?,
            machine: machine.parse().ok()?,
        },
        MachineAct::Seen { chat } => Request::Seen {
            chat: chat.parse().ok()?,
        },
        MachineAct::Answer {
            chat,
            request,
            option,
            words,
        } => Request::Answer {
            id,
            chat: chat.parse().ok()?,
            request,
            option,
            words,
        },
        MachineAct::Approve {
            chat,
            request,
            keys,
        } => Request::Approve {
            id,
            chat: chat.parse().ok()?,
            request,
            keys: (keys.into_iter())
                .map(|(name, key)| (name, OwnKey::new(key.expose())))
                .collect(),
        },
        MachineAct::Move {
            chat,
            request,
            back,
        } => Request::Move {
            id,
            chat: chat.parse().ok()?,
            request,
            back,
        },
        MachineAct::Card {
            chat,
            card,
            action,
            words,
        } => Request::Card {
            id,
            chat: chat.parse().ok()?,
            card: card.parse().ok()?,
            action,
            words,
        },
    })
}
