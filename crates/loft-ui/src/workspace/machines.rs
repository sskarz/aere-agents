// Changed for Aere Agents: new here.
//! The person's other machines in this window: what is on them, and which part of it is open. The engine keeps the lines to them; this keeps
//! what it says of them, and asks it to do things there.
//!
//! - `said.rs`: how a machine is, in words.
//! - `picture.rs`: what it looks like.
//! - `rows.rs`: its heading and what stands under it on the window's left side.
//! - `page.rs`: a project or a chat of its.
//! - `transcript.rs`: what was said in a chat there, and the box to write in.
//! - `ask.rs`: a question from there.
//! - `make.rs`: where a new project goes, and which folder there.
//! - `terminals.rs`: its terminals, on a page and under a chat.
//! - `dialogs.rs`: to rename or remove something there.
//!
//! Everything from another machine is that machine's word. Its ids are looked up among what came from it and go back to it; none is ever
//! taken for a thread, a project or a file of this computer.

mod ask;
mod browser_ask;
mod dialogs;
pub(super) use dialogs::new_chat;
pub(crate) use dialogs::{ask_to_remove, options};
mod make;
mod page;
mod picture;
pub(crate) use picture::picture;
mod rows;
mod said;
mod terminals;
pub(crate) use said::{THIS, in_settings, is_mac};
mod transcript;

pub(crate) use make::{Elsewhere, PickedThere, where_tiles};
pub(super) use page::ThereView;
pub(crate) use transcript::artifact_there;

use crate::project::cards::{Asks, Wants};
use crate::store::{AppStore, ThreadState};
use gpui_kit::{App, AppContext as _, Context, Entity, Global, SharedString};
use loft_client::ClientEvent;
use loft_protocol::{
    CardPress, ErrorBody, ItemBody, Machine, MachineAct, MachineBrowserAsk, MachineChat,
    MachineChatState, MachineProject, ProjectId, Request, RequestId, Response, Snapshot, ThreadId,
    Topic,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// This computer, where the others are named by their keys.
const HERE: &str = "this";
/// So many chats are kept for a quick way back, those on the screen among them.
const KEPT: usize = 4;

/// What of another machine is open in this window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    pub machine: String,
    pub what: What,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum What {
    /// Its own chat, with one of its threads beside it.
    Project { id: String, thread: Option<String> },
    /// Outside projects.
    Chat { id: String },
    /// All its terminals.
    Terminals,
}

/// A chat there, as it is followed.
struct Followed {
    /// `None`: it isn't on the screen, and this is how it was.
    sub: Option<u64>,
    /// `None`: nothing has come yet.
    state: Option<MachineChatState>,
    /// The question in it.
    ask: Option<Rc<ask::Asked>>,
    thread: Entity<ThreadState>,
}

#[derive(Default)]
pub(crate) struct OtherMachines {
    sub: Option<u64>,
    all: Vec<Machine>,
    /// What this computer is called, and what it is.
    here: SharedString,
    here_kind: String,
    chats: HashMap<ThreadId, Followed>,
    /// The chats above, last on the screen first.
    recent: Vec<ThreadId>,
    /// Chats that begin with their first message, which isn't sent yet.
    unsent: HashSet<ThreadId>,
    open: Option<Place>,
    /// What this window showed of this computer before.
    before: Option<crate::store::Shown>,
    /// To be opened as soon as the machine lists it: it was just made there.
    wanted: Option<Place>,
    screens: terminals::Screens,
    /// Sites of another machine opened here, by the origin they have on this computer: the machine
    /// they are of, and what the address field calls them ("localhost:3000 on Mac mini").
    pages: HashMap<String, (String, String)>,
}

impl OtherMachines {
    pub fn open(&self) -> Option<&Place> {
        self.open.as_ref()
    }

    pub fn all(&self) -> &[Machine] {
        &self.all
    }

    pub fn get(&self, machine: &str) -> Option<&Machine> {
        self.all.iter().find(|m| m.id == machine)
    }

    fn state(&self, chat: &ThreadId) -> Option<&MachineChatState> {
        self.chats.get(chat)?.state.as_ref()
    }

    fn ask(&self, chat: &ThreadId) -> Option<&Rc<ask::Asked>> {
        self.chats.get(chat)?.ask.as_ref()
    }

    fn thread(&self, chat: &ThreadId) -> Option<&Entity<ThreadState>> {
        Some(&self.chats.get(chat)?.thread)
    }
}

/// The keys of the sidebar are on its row: Return. (A chat there keeps the name it has.)
pub(super) fn renames(
    store: &Entity<AppStore>,
    at: &Place,
    window: &mut gpui_kit::Window,
    cx: &mut App,
) {
    if let Some((machine, project)) = to_change(store, at, cx) {
        dialogs::rename_project(store.clone(), &machine, project, window, cx);
    }
}

/// ⌫ there. It asks first.
pub(super) fn removes(
    store: &Entity<AppStore>,
    at: &Place,
    window: &mut gpui_kit::Window,
    cx: &mut App,
) {
    if let Some((machine, project)) = to_change(store, at, cx) {
        dialogs::remove_project(
            store.clone(),
            machine.id.clone(),
            &machine.name,
            &project,
            window,
            cx,
        );
    }
}

/// As the menu of its row offers it.
fn to_change(store: &Entity<AppStore>, at: &Place, cx: &App) -> Option<(Machine, MachineProject)> {
    let What::Project { id, .. } = &at.what else {
        return None;
    };
    let machine = store.read(cx).other_machines.get(&at.machine)?;
    let can = machine.is_on() && machine.agents.is_some();
    can.then(|| Some((machine.clone(), project(machine, id)?.clone())))?
}

pub(super) fn project<'a>(machine: &'a Machine, id: &str) -> Option<&'a MachineProject> {
    machine.projects.iter().find(|p| p.id == id)
}

/// Where a chat stands on its machine.
enum Stands<'a> {
    Alone,
    Coordinates(&'a MachineProject),
    In(&'a MachineProject),
}

fn find<'a>(machine: &'a Machine, chat: &str) -> Option<(&'a MachineChat, Stands<'a>)> {
    if let Some(found) = machine.chats.iter().find(|c| c.id == chat) {
        return Some((found, Stands::Alone));
    }
    machine.projects.iter().find_map(|project| {
        if let Some(own) = project.coordinator.as_ref().filter(|c| c.id == chat) {
            return Some((own, Stands::Coordinates(project)));
        }
        let thread = project.threads.iter().find(|c| c.id == chat)?;
        Some((thread, Stands::In(project)))
    })
}

impl AppStore {
    pub(crate) fn follow_other_machines(&mut self, cx: &mut Context<Self>) {
        // (They are this computer's: not for a browser, nor for a window on another one.)
        if self.is_elsewhere() {
            return;
        }
        let Some(client) = self.client() else { return };
        self.look_at_terminals_again(cx);
        self.other_machines.sub = Some(client.subscribe(Topic::Machines));
        for (id, chat) in &mut self.other_machines.chats {
            if chat.sub.take().is_some() {
                chat.sub = Some(client.subscribe(Topic::Thread(id.clone())));
            }
        }
    }

    /// Takes what is about other machines. Anything else comes back.
    pub(crate) fn on_other_machines(
        &mut self,
        event: ClientEvent,
        cx: &mut Context<Self>,
    ) -> Option<ClientEvent> {
        let event = match event {
            ClientEvent::TerminalThere { sub_id, told } => {
                self.terminal_told(sub_id, told, cx);
                return None;
            }
            other => other,
        };
        let sub = match &event {
            ClientEvent::Snapshot { sub_id, .. }
            | ClientEvent::Event { sub_id, .. }
            | ClientEvent::Delta { sub_id, .. } => *sub_id,
            _ => return Some(event),
        };
        let there = &mut self.other_machines;
        if there.sub == Some(sub) {
            if let ClientEvent::Snapshot {
                snapshot:
                    Snapshot::Machines {
                        machines,
                        here,
                        here_kind,
                    },
                ..
            } = event
            {
                there.all = machines;
                there.here = here.into();
                there.here_kind = here_kind;
                self.machines_changed(cx);
            }
            return None;
        }
        let Some(chat) = there.chats.values_mut().find(|chat| chat.sub == Some(sub)) else {
            return Some(event);
        };
        match event {
            ClientEvent::Snapshot {
                snapshot: Snapshot::MachineChat { state, .. },
                ..
            } => {
                chat.ask = ask::read(chat.thread.read(cx).id(), &state).map(Rc::new);
                chat.state = Some(state);
                cx.notify();
            }
            ClientEvent::Snapshot { snapshot, .. } => {
                let thread = chat.thread.clone();
                thread.update(cx, |t, cx| t.apply_snapshot(snapshot, cx));
            }
            ClientEvent::Event { event, .. } => {
                let thread = chat.thread.clone();
                thread.update(cx, |t, cx| t.apply_event(&event, cx));
            }
            ClientEvent::Delta { delta, .. } => {
                let thread = chat.thread.clone();
                thread.update(cx, |t, cx| t.apply_delta(&delta, cx));
            }
            _ => {}
        }
        None
    }

    fn machines_changed(&mut self, cx: &mut Context<Self>) {
        let ids: HashSet<String> = self
            .other_machines
            .all
            .iter()
            .map(|m| m.id.clone())
            .collect();
        self.other_machines
            .pages
            .retain(|_, (machine, _)| ids.contains(machine.as_str()));
        let there = &mut self.other_machines;
        // One that was taken off the list takes its page with it.
        if let Some(open) = &there.open
            && there.get(&open.machine).is_none()
        {
            self.leave_place(cx);
        }
        let there = &mut self.other_machines;
        let OtherMachines { all, unsent, .. } = there;
        unsent.retain(|id| {
            let machine = id.is_there().map(|(machine, _)| machine);
            all.iter().any(|m| Some(m.id.as_str()) == machine)
        });
        self.follow_what_is_open(cx);
        self.open_wanted(cx);
        cx.notify();
    }

    fn open_wanted(&mut self, cx: &mut Context<Self>) {
        let is_there = self.other_machines.wanted.as_ref().is_some_and(|place| {
            let What::Project { id, .. } = &place.what else {
                return false;
            };
            let machine = self.other_machines.get(&place.machine);
            machine.is_some_and(|machine| project(machine, id).is_some())
        });
        if is_there && let Some(place) = self.other_machines.wanted.take() {
            self.open_place(place, cx);
        }
    }

    /// Opens a project that was just made there, as soon as it is listed.
    fn open_when_there(
        &mut self,
        place: Place,
        within: std::time::Duration,
        cx: &mut Context<Self>,
    ) {
        self.other_machines.wanted = Some(place.clone());
        self.open_wanted(cx);
        cx.spawn(async move |store, cx| {
            cx.background_executor().timer(within).await;
            _ = store.update(cx, |s, _| {
                s.other_machines.wanted.take_if(|wanted| *wanted == place);
            });
        })
        .detach();
    }

    /// The chats on the screen.
    fn chats_open(&self) -> Vec<ThreadId> {
        let there = &self.other_machines;
        let Some(open) = &there.open else {
            return vec![];
        };
        let at = |chat: &str| ThreadId::there(&open.machine, chat);
        match &open.what {
            What::Chat { id } => {
                let id = at(id);
                (!there.unsent.contains(&id))
                    .then_some(id)
                    .into_iter()
                    .collect()
            }
            What::Project { id, thread } => {
                let project = there.get(&open.machine).and_then(|m| project(m, id));
                let own = project.and_then(|p| p.coordinator.as_ref());
                let own = own.map(|c| at(&c.id));
                own.into_iter().chain(thread.as_deref().map(at)).collect()
            }
            What::Terminals => vec![],
        }
    }

    /// Only what is on the screen is asked for.
    fn follow_what_is_open(&mut self, cx: &mut Context<Self>) {
        let open = self.chats_open();
        let client = self.client();
        for id in &open {
            if !self.other_machines.chats.contains_key(id) {
                let store = cx.weak_entity();
                let thread = cx.new(|cx| ThreadState::of_another_machine(id.clone(), store, cx));
                let followed = Followed {
                    sub: None,
                    state: None,
                    ask: None,
                    thread,
                };
                self.other_machines.chats.insert(id.clone(), followed);
            }
        }
        let there = &mut self.other_machines;
        there.recent.retain(|id| !open.contains(id));
        there.recent.splice(0..0, open.iter().cloned());
        for id in there.recent.split_off(KEPT.min(there.recent.len())) {
            if let (Some(client), Some(chat)) = (&client, there.chats.remove(&id))
                && let Some(sub) = chat.sub
            {
                client.unsubscribe(sub);
            }
        }
        // Of what isn't on the screen, or can't be reached, nobody hears how it goes on: it stands still.
        for (id, chat) in &there.chats {
            let machine = id.is_there().and_then(|(machine, _)| there.get(machine));
            let stands = !open.contains(id) || !machine.is_some_and(Machine::is_on);
            (chat.thread).update(cx, |thread, cx| thread.stands_still(stands, cx));
        }
        let Some(client) = client else { return };
        for (id, chat) in &mut self.other_machines.chats {
            match (open.contains(id), chat.sub) {
                (true, None) => chat.sub = Some(client.subscribe(Topic::Thread(id.clone()))),
                (false, Some(sub)) => {
                    client.unsubscribe(sub);
                    chat.sub = None;
                }
                _ => {}
            }
        }
    }

    /// What of another machine this window shows now.
    pub(crate) fn place_shown(&self) -> Option<&Place> {
        let is_covered = self.has_page();
        self.other_machines.open().filter(|_| !is_covered)
    }

    pub(crate) fn open_place(&mut self, place: Place, cx: &mut Context<Self>) {
        // What was on its way to be opened here isn't any more.
        self.selection_revision = self.selection_revision.wrapping_add(1);
        self.leave_page();
        if self.other_machines.open.is_none() {
            self.other_machines.before = Some(self.leave_selected());
        }
        self.unfold_machine(&place.machine.clone(), cx);
        self.other_machines.open = Some(place);
        self.other_machines.wanted = None;
        self.follow_what_is_open(cx);
        for chat in self.chats_open() {
            self.see_there(&chat, cx);
        }
        cx.notify();
    }

    /// What was here before comes back, whether or not something else is opened in its place.
    pub(crate) fn leave_place(&mut self, cx: &mut Context<Self>) {
        self.other_machines.wanted = None;
        if self.other_machines.open.take().is_some() {
            if let Some(before) = self.other_machines.before.take() {
                self.come_back(before, cx);
            }
            self.follow_what_is_open(cx);
            cx.notify();
        }
    }

    /// Opens a chat there wherever it stands. `from`: a link to it was pressed, not its row.
    pub(crate) fn open_there(&mut self, chat: &ThreadId, cx: &mut Context<Self>) {
        let Some((key, id)) = chat.is_there() else {
            return;
        };
        let Some(machine) = self.other_machines.get(key) else {
            return self.fail("That machine isn\u{2019}t in your list any more.", cx);
        };
        let open = match &self.other_machines.open {
            Some(Place {
                machine,
                what: What::Project { id, .. },
            }) if machine == key => Some(id.as_str()),
            _ => None,
        };
        let what = match find(machine, id) {
            Some((_, Stands::Alone)) => What::Chat { id: id.into() },
            // It is beside what was pressed.
            Some((_, Stands::Coordinates(project))) if open == Some(&project.id) => return,
            Some((_, Stands::Coordinates(project))) if open.is_some() => {
                let words = format!(
                    "That went to \u{201C}{}\u{201D}. Open that project to read it.",
                    project.name
                );
                return self.fail(words, cx);
            }
            Some((_, Stands::Coordinates(project))) => What::Project {
                id: project.id.clone(),
                thread: None,
            },
            Some((_, Stands::In(project))) => What::Project {
                id: project.id.clone(),
                thread: Some(id.into()),
            },
            None => {
                let words = format!("That thread isn\u{2019}t on {} any more.", machine.name);
                return self.fail(words, cx);
            }
        };
        let place = Place {
            machine: key.into(),
            what,
        };
        self.open_place(place, cx);
    }

    /// An empty chat there, which begins with its first message.
    fn new_chat_there(&mut self, machine: &str, cx: &mut Context<Self>) {
        let chat = uuid::Uuid::new_v4().to_string().to_uppercase();
        (self.other_machines.unsent).insert(ThreadId::there(machine, &chat));
        let place = Place {
            machine: machine.into(),
            what: What::Chat { id: chat },
        };
        self.open_place(place, cx);
    }

    /// Its first message is there.
    fn began_there(&mut self, chat: &ThreadId, cx: &mut Context<Self>) {
        self.other_machines.unsent.remove(chat);
        self.follow_what_is_open(cx);
        cx.notify();
    }

    /// The agents of a machine that is asked for them for the first time.
    fn look_for_agents(&mut self, machine: &str, cx: &mut Context<Self>) {
        let found = self.other_machines.get(machine);
        let is_unasked = found.is_some_and(|m| {
            m.is_on() && !m.looks_for_agents && m.agents.as_ref().is_some_and(Vec::is_empty)
        });
        if is_unasked {
            self.act_there(machine, MachineAct::LookForAgents, cx, |_, _, _| {});
        }
    }

    /// A chat there, by its id here.
    pub(crate) fn known_there(&self, chat: &ThreadId) -> Option<&MachineChat> {
        let (machine, chat) = chat.is_there()?;
        let machine = self.other_machines.get(machine)?;
        find(machine, chat).map(|(chat, _)| chat)
    }

    /// The name of the machine a chat is on.
    pub(crate) fn machine_of(&self, chat: &ThreadId) -> Option<&str> {
        let (machine, _) = chat.is_there()?;
        Some(self.other_machines.get(machine)?.name.as_str())
    }

    /// What the address field says for a page of another machine opened here.
    pub(crate) fn page_label(&self, url: &str) -> Option<String> {
        self.other_machines
            .pages
            .get(origin_of(url))
            .map(|(_, label)| label.clone())
    }

    /// A `localhost:3000` link in a chat of another machine: let that machine forward it, and
    /// open the port on this computer where it is
    /// ([`MachineAct::OpenSite`]; `Response::Json` says where).
    pub(crate) fn open_site_there(
        &mut self,
        machine: &str,
        port: u16,
        secure: bool,
        cx: &mut Context<Self>,
    ) {
        let machine = machine.to_owned();
        let id = machine.clone();
        let act = MachineAct::OpenSite { port, secure };
        self.request_result(
            Request::Machine { machine, act },
            cx,
            move |s, result, cx| match result {
                Ok(Response::Json { value }) => {
                    let url = value.get("url").and_then(|v| v.as_str());
                    let label = value.get("label").and_then(|v| v.as_str());
                    if let (Some(url), Some(label)) = (url, label) {
                        let url = url.to_owned();
                        s.other_machines
                            .pages
                            .insert(origin_of(&url).to_owned(), (id.clone(), label.to_owned()));
                        cx.emit(crate::store::StoreEvent::Browse { url });
                    }
                }
                Ok(_) => {}
                Err(why) => s.fail(why.message, cx),
            },
        );
    }

    /// The person looked at it.
    fn see_there(&mut self, chat: &ThreadId, cx: &mut Context<Self>) {
        let Some((key, id)) = chat.is_there() else {
            return;
        };
        let there = &self.other_machines;
        let is_on = there.get(key).is_some_and(Machine::is_on);
        let is_unseen = there.state(chat).is_some_and(|s| s.is_unseen)
            || self.known_there(chat).is_some_and(|c| c.is_unseen);
        if !is_on || !is_unseen {
            return;
        }
        // It says so again if this one isn't heard. Not with every key until then.
        if let Some(state) =
            (self.other_machines.chats.get_mut(chat)).and_then(|c| c.state.as_mut())
        {
            state.is_unseen = false;
        }
        let (machine, act) = (key.to_owned(), MachineAct::Seen { chat: id.into() });
        self.act_there(&machine, act, cx, |_, _, _| {});
    }

    /// Does something on that machine. What goes wrong is told in the person's words.
    pub(crate) fn act_there(
        &mut self,
        machine: &str,
        act: MachineAct,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Result<Response, String>, &mut Context<Self>) + 'static,
    ) {
        let machine = machine.to_owned();
        self.request_result(Request::Machine { machine, act }, cx, |s, result, cx| {
            then(s, result.map_err(|err: ErrorBody| err.message), cx)
        });
    }

    /// As [`Self::act_there`], where only a failure needs a word.
    pub(crate) fn do_there(&mut self, machine: &str, act: MachineAct, cx: &mut Context<Self>) {
        self.act_there(machine, act, cx, |s, result, cx| {
            if let Err(why) = result {
                s.fail(why, cx);
            }
        });
    }

    /// The person answers a chat there: on its card in the project's own chat, or in the chat itself.
    pub(crate) fn press_there(
        &mut self,
        project: &ProjectId,
        thread: &ThreadId,
        request: &RequestId,
        press: CardPress,
        cx: &mut Context<Self>,
        not_taken: impl FnOnce(&mut Context<Self>) + 'static,
    ) {
        let act = self.answer_there(project, thread, request, press, cx);
        let (Some((machine, _)), Some(act)) = (thread.is_there(), act) else {
            self.fail("This question isn\u{2019}t there any more.", cx);
            return not_taken(cx);
        };
        self.act_there(machine, act, cx, |s, result, cx| {
            if let Err(why) = result {
                s.fail(why, cx);
                not_taken(cx);
            }
        });
    }

    /// The person starts what is on a plan's card in a coordinator's chat there: one `step`, or all.
    pub(crate) fn start_planned_there(
        &mut self,
        chat: &ThreadId,
        card: &serde_json::Value,
        step: Option<usize>,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Context<Self>) + 'static,
    ) {
        let (Some((machine, chat)), Some(card)) = (chat.is_there(), card["id"].as_str()) else {
            return then(cx);
        };
        let act = MachineAct::Card {
            chat: chat.into(),
            card: card.into(),
            action: Some(step.map_or(aere_wire::START_ALL.into(), |step| format!("start.{step}"))),
            words: None,
        };
        self.act_there(machine, act, cx, |s, result, cx| {
            if let Err(why) = result {
                s.fail(why, cx);
            }
            then(cx);
        });
    }

    fn answer_there(
        &self,
        project: &ProjectId,
        thread: &ThreadId,
        request: &RequestId,
        press: CardPress,
        cx: &App,
    ) -> Option<MachineAct> {
        let there = &self.other_machines;
        // The machine knows both by ids of its own, which are looked up in what came from it.
        if let Some(ask) = there.ask(thread)
            && ask.name == *request
        {
            let ask = &ask.ask;
            let options = ask.question.as_ref().map(|q| &*q.options);
            let (option, words) = in_its_words(press, options.unwrap_or_default());
            return Some(MachineAct::Answer {
                chat: thread.is_there()?.1.into(),
                request: ask.id.clone(),
                option,
                words,
            });
        }
        there.chats.iter().find_map(|(chat, followed)| {
            let model = followed.thread.read(cx).model.as_ref()?;
            if model.thread.project_id != *project || !model.thread.is_coordinator() {
                return None;
            }
            // (The last one counts: a question may have been asked twice.)
            let (item, asks) = (model.items.iter().rev())
                .find_map(|item| Some((item, Asks::of(item).filter(|a| a.request == *request)?)))?;
            let ItemBody::Card { card, .. } = &item.body else {
                return None;
            };
            let options = match &asks.wants {
                Wants::Question(question) => &*question.options,
                Wants::Permission { .. } => &[],
            };
            let (action, words) = in_its_words(press.clone(), options);
            Some(MachineAct::Card {
                chat: chat.is_there()?.1.into(),
                card: card["id"].as_str()?.into(),
                action,
                words,
            })
        })
    }

    /// A chat by its id, here or on another machine.
    pub(crate) fn known(&self, chat: &ThreadId) -> Option<Known> {
        if chat.is_there().is_some() {
            let chat = self.known_there(chat)?;
            return Some(Known {
                title: chat.title.clone(),
                label: chat.label.clone(),
                harness: chat.agent.0.clone(),
                cwd: None,
            });
        }
        let thread = self.workspace.thread(chat)?;
        Some(Known {
            title: thread.title.clone(),
            label: thread.number().map(|number| format!("t{number}")),
            harness: thread.harness.0.clone(),
            cwd: Some(thread.cwd.clone()),
        })
    }

    /// The thread with this number in the project whose own chat is `chat`.
    pub(crate) fn numbered_there(&self, chat: &ThreadId, number: u32) -> Option<ThreadId> {
        let (key, chat) = chat.is_there()?;
        let Some((_, Stands::Coordinates(project) | Stands::In(project))) =
            find(self.other_machines.get(key)?, chat)
        else {
            return None;
        };
        let label = format!("t{number}");
        let thread = (project.threads.iter()).find(|c| c.label.as_ref() == Some(&label))?;
        Some(ThreadId::there(key, &thread.id))
    }
}

/// What is shown of a chat where another one names it.
pub(crate) struct Known {
    pub title: String,
    /// "t3".
    pub label: Option<String>,
    pub harness: String,
    /// `None`: not a folder here.
    pub cwd: Option<String>,
}

/// The folder of every chat on another machine: none.
pub(crate) const CWD_THERE: &str = "there:";

/// The scheme and authority of a URL, without a trailing path: `http://localhost:43000`.
fn origin_of(url: &str) -> &str {
    let start = url.find("://").map_or(0, |at| at + 3);
    match url[start..].find(['/', '?', '#']) {
        Some(at) => &url[..start + at],
        None => url,
    }
}

/// The port, and whether it is encrypted, of a `localhost:3000` / `127.0.0.1:3000` link written in a
/// chat of another machine. `None`: any other address, which opens as it is.
pub(crate) fn local_site(url: &str) -> Option<(u16, bool)> {
    let lower = url.trim().to_ascii_lowercase();
    let (secure, rest) = match lower.strip_prefix("https://") {
        Some(rest) => (true, rest),
        None => (false, lower.strip_prefix("http://")?),
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    let port = if let Some(rest) = authority.strip_prefix('[') {
        let (host, tail) = rest.split_once(']')?;
        if !matches!(host, "::1" | "0:0:0:0:0:0:0:1") {
            return None;
        }
        tail.strip_prefix(':')?
    } else {
        let (host, port) = authority.rsplit_once(':')?;
        let host = host.rsplit('@').next().unwrap_or(host);
        if !matches!(host, "localhost" | "127.0.0.1" | "0.0.0.0") {
            return None;
        }
        port
    };
    let port: u16 = port.parse().ok()?;
    (port >= 1024 && !(43_000..=43_999).contains(&port)).then_some((port, secure))
}

#[cfg(test)]
mod local_site_tests {
    use super::*;

    #[test]
    fn a_local_site_is_told_from_any_other_link() {
        assert_eq!(
            local_site("http://localhost:3000/a?b#c"),
            Some((3000, false))
        );
        assert_eq!(local_site("https://127.0.0.1:8443"), Some((8443, true)));
        assert_eq!(local_site("http://[::1]:5173/"), Some((5173, false)));
        for other in [
            "http://localhost",
            "http://localhost:80",
            "http://localhost:43000/",
            "http://example.com:3000/",
            "https://localhost.evil.test:3000/",
            "file:///tmp/x",
            "mailto:a@b",
        ] {
            assert_eq!(local_site(other), None, "{other}");
        }
    }

    #[test]
    fn a_page_keeps_the_name_of_its_machines_site() {
        let mut pages = HashMap::new();
        pages.insert(
            "http://localhost:43000".to_owned(),
            "localhost:3000 on Mac mini".to_owned(),
        );
        assert_eq!(
            pages
                .get(origin_of("http://localhost:43000/some/path"))
                .map(String::as_str),
            Some("localhost:3000 on Mac mini")
        );
    }
}

/// A request of a chat there, as it is told from every other here.
pub(crate) fn request_there(chat: &ThreadId, id: &str) -> RequestId {
    RequestId(format!("{chat}:{id}"))
}

/// What was pressed, as the other machine reads it: the button's name, or words. Several choices go as the words on them.
fn in_its_words(
    press: CardPress,
    options: &[aere_wire::Choice],
) -> (Option<String>, Option<Vec<String>>) {
    let button = |name: &str| (Some(name.to_owned()), None);
    match press {
        CardPress::AllowOnce => button("allowOnce"),
        // (No card of another machine offers it; it would say no.)
        CardPress::AllowHere => button("allowAlways"),
        CardPress::Deny => button("deny"),
        CardPress::Skip => button("skip"),
        CardPress::Choices { picked } => match *picked {
            [one] => button(&format!("choice.{one}")),
            _ => {
                let labels = picked.iter().filter_map(|at| options.get(*at));
                (None, Some(labels.map(|o| o.label.clone()).collect()))
            }
        },
        CardPress::Words { text } => (None, Some(vec![text])),
    }
}

/// The machines whose rows are folded away, in every window of the same home alike.
#[derive(Default)]
pub(crate) struct Folded(HashMap<PathBuf, HashSet<String>>);

impl Global for Folded {}

#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(default)]
struct Kept {
    folded: Vec<String>,
}

impl AppStore {
    fn is_folded(&self, machine: &str, cx: &App) -> bool {
        cx.try_global::<Folded>()
            .and_then(|f| f.0.get(&self.paths().home))
            .is_some_and(|f| f.contains(machine))
    }

    /// A row of this computer's is opened: it can be seen.
    pub(crate) fn unfold_here(&self, cx: &mut App) {
        if !self.other_machines.all.is_empty() {
            self.unfold_machine(HERE, cx);
        }
    }

    fn unfold_machine(&self, machine: &str, cx: &mut App) {
        if self.is_folded(machine, cx) {
            self.fold_machine(machine, false, cx);
        }
    }

    fn fold_machine(&self, machine: &str, fold: bool, cx: &mut App) {
        load_folds(&self.paths().home, cx);
        let all = &self.other_machines.all;
        let global = cx.global_mut::<Folded>();
        let Some(folded) = global.0.get_mut(&self.paths().home) else {
            return;
        };
        if fold {
            folded.insert(machine.to_owned());
        } else {
            folded.remove(machine);
        }
        // (Those that aren't in the list any more aren't kept for ever.)
        folded.retain(|id| id == HERE || all.iter().any(|m| m.id == *id));
        let mut kept = Kept {
            folded: folded.iter().cloned().collect(),
        };
        kept.folded.sort();
        if let Ok(json) = serde_json::to_vec_pretty(&kept) {
            _ = crate::host::write(&folds_file(&self.paths().home), &json);
        }
    }
}

fn folds_file(home: &Path) -> PathBuf {
    home.join("ui-machines.json")
}

/// From the disk, once.
fn load_folds(home: &Path, cx: &mut App) {
    if (cx.try_global::<Folded>()).is_some_and(|f| f.0.contains_key(home)) {
        return;
    }
    let kept = crate::host::read(&folds_file(home)).ok();
    let kept = kept.and_then(|bytes| serde_json::from_slice::<Kept>(&bytes).ok());
    let folded = kept.unwrap_or_default().folded.into_iter().collect();
    cx.default_global::<Folded>()
        .0
        .insert(home.to_owned(), folded);
}

/// What a window keeps of the other machines.
#[derive(Default)]
pub(super) struct InWindow {
    side: rows::Side,
    page: Option<Entity<ThereView>>,
}

/// "Field Notes, on Mac mini".
pub(super) fn title(store: &AppStore) -> Option<String> {
    let place = store.place_shown()?;
    let machine = store.other_machines.get(&place.machine)?;
    let name = match &place.what {
        What::Project { id, .. } => project(machine, id).map(|p| p.name.clone()),
        What::Chat { id } => find(machine, id).map(|(chat, _)| chat.title.clone()),
        What::Terminals => return Some(machine.name.clone()),
    };
    let name = name.filter(|name| !name.is_empty());
    Some(match name {
        Some(name) => format!("{name}, on {}", machine.name),
        None => format!("On {}", machine.name),
    })
}

impl super::WorkspaceView {
    /// All terminals of a machine, on their page. One is opened if there is none.
    fn open_terminals_there(
        &mut self,
        machine: &str,
        window: &mut super::Window,
        cx: &mut Context<Self>,
    ) {
        let place = Place {
            machine: machine.into(),
            what: What::Terminals,
        };
        self.ends_picking();
        self.store.update(cx, |s, cx| s.open_place(place, cx));
        if let Some(page) = self.place_page(window, cx) {
            page.update(cx, |page, cx| page.brings_terminal(cx));
        }
        self.uncover(cx);
    }

    /// ⌘W in a terminal there closes that one. `false`: the keys are somewhere else.
    pub(super) fn closes_terminal_there(
        &mut self,
        window: &mut super::Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.store.read(cx).place_shown().is_some()
            && (self.there.page.clone())
                .is_some_and(|page| page.update(cx, |page, cx| page.closes_terminal(window, cx)))
    }

    /// The page of what is open on another machine.
    pub(super) fn place_page(
        &mut self,
        window: &mut super::Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ThereView>> {
        self.store.read(cx).place_shown()?;
        let store = self.store.clone();
        let page = &mut self.there.page;
        let page = page.get_or_insert_with(|| cx.new(|cx| ThereView::new(store, window, cx)));
        Some(page.clone())
    }

    /// The strip over it. `room`: as wide as the page is.
    pub(super) fn place_header(
        &mut self,
        page: &Entity<ThereView>,
        room: f32,
        p: &super::Palette,
        window: &mut super::Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        use super::*;
        let narrow = theme::is_narrow(window);
        // Room for the traffic lights, growing as the sidebar slides shut.
        let lights = match narrow {
            true => 0.,
            false => (TRAFFIC_LIGHTS_INSET - 16.) * (1. - self.sidebar_amount),
        };
        let left = match (narrow, self.sidebar_open) {
            (true, _) => 10.,
            (false, true) => 20.,
            (false, false) => 14.,
        };
        let corner = self.corner_width(cx);
        let inside = page.update(cx, |page, cx| {
            page.width = room;
            page.header(corner, p, window, cx)
        });
        h_flex()
            .id("titlebar")
            .on_click(titlebar_double_click)
            .moves_window()
            .h(px(HEADER_HEIGHT))
            .flex_shrink_0()
            .pl(px(left + lights))
            .gap(px(10.))
            .items_center()
            .when(!self.sidebar_open, |d| {
                d.child(icon_button(
                    "show-sidebar",
                    "Show the sidebar",
                    IconName::PanelLeft,
                    p,
                    cx.listener(|this, _, _, cx| {
                        this.sidebar_open = true;
                        cx.notify();
                    }),
                ))
            })
            .child(inside)
            .into_any_element()
    }

    /// Esc and ⌘[ on such a page. Whether there was anything to go back from.
    pub(super) fn back_in_place(&mut self, cx: &mut Context<Self>) -> bool {
        let page = self.there.page.clone();
        page.is_some_and(|page| page.update(cx, |page, cx| page.back(cx)))
    }

    /// ⌘W: the innermost thing, then the page itself.
    pub(super) fn close_place(&mut self, cx: &mut Context<Self>) {
        if !self.back_in_place(cx) {
            self.store.update(cx, |s, cx| {
                s.leave_place(cx);
                if s.selected.is_none() {
                    s.new_chat(None, cx);
                }
            });
        }
    }
}

#[cfg(all(test, feature = "test-support"))]
mod stand_in {
    use super::*;

    /// The numbers the engine would send under: for the machines, and from here on for each chat.
    const MACHINES: u64 = 900;

    impl AppStore {
        pub(crate) fn hears_of_machines(&mut self, machines: Vec<Machine>, cx: &mut Context<Self>) {
            self.other_machines.sub = Some(MACHINES);
            let snapshot = Snapshot::Machines {
                machines,
                here: "MacBook Pro".into(),
                here_kind: "macBookPro".into(),
            };
            let sub_id = MACHINES;
            let event = ClientEvent::Snapshot { sub_id, snapshot };
            assert!(self.on_other_machines(event, cx).is_none());
        }

        /// Whether the chat is on the screen, and so heard of.
        pub(crate) fn hears_there(
            &mut self,
            chat: &ThreadId,
            snapshot: Snapshot,
            cx: &mut Context<Self>,
        ) -> bool {
            if !self.chats_open().contains(chat) {
                return false;
            }
            let at = self.other_machines.chats.keys().position(|id| id == chat);
            let sub_id = MACHINES + 1 + at.unwrap() as u64;
            self.other_machines.chats.get_mut(chat).unwrap().sub = Some(sub_id);
            let event = ClientEvent::Snapshot { sub_id, snapshot };
            assert!(self.on_other_machines(event, cx).is_none());
            true
        }

        pub(crate) fn begins_there(&mut self, machine: &str, cx: &mut Context<Self>) {
            self.new_chat_there(machine, cx);
        }

        /// Whether something in it counts its seconds.
        pub(crate) fn counts_there(&self, chat: &ThreadId, cx: &App) -> bool {
            let chat = self.other_machines.thread(chat);
            chat.is_some_and(|thread| thread.read(cx).ticker.is_some())
        }

        pub(crate) fn kept_there(&self) -> usize {
            self.other_machines.chats.len()
        }
    }
}
