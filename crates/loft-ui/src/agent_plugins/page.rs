// Changed for Aere Agents: new here.
//! Settings ▸ Plugins & Skills: what each agent has for all of its chats. The agents stand across the top, and under them what the one that is
//! picked has: Plugins, Skills, Helper agents, Instructions. "+" is for something of the person's own; "Marketplace" is the agent's own
//! (`market.rs`), and a plugin has a page (`plugin.rs`).
//!
//! A plugin, a server that the person connected and an app of the agent's account are one list: all of them give the agent something to work
//! with, and the line under each name says what, or where it is from.

use super::words;
use super::{AGENTS, Board, market, plugin, say, says_why};
use crate::buttons::{self, Fits as _, Tip as _};
use crate::press::ClaimsPress as _;
use crate::project::given::pick_folder;
use crate::project::plugin_pictures;
use crate::project::shared::{names, says_with_undo};
use crate::settings::agent_row::HERE;
use crate::settings::project_card::{asks, block, button, question, row};
use crate::store::{AppStore, StoreEvent};
use crate::theme::Palette;
use crate::workspace::SHOW_IN;
use crate::{ink, settings};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    Anchor, AnyElement, App, AppContext as _, ClickEvent, Context, Div, Entity, FocusHandle,
    FontWeight, InteractiveElement as _, IntoElement, KeyDownEvent, KeyboardButton,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    Window, div, prelude::FluentBuilder as _, px,
};
use loft_protocol::agent_rows::{Act, Look, One, extras, plugins, skills};
use loft_protocol::project_kit::{called, on_a_line};
use loft_protocol::{
    AgentBrings, AgentChange, AgentHas, AgentItem, AgentPhase, AgentPluginAt, AgentRead, ExtraKind,
    HarnessId, ProjectId, ServerState,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;
use web_time::Instant;

const ROW: f32 = 54.;
const PICTURE: f32 = 34.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    /// What the agent has.
    Own,
    Market,
    /// One plugin.
    Plugin,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Adds {
    /// Called a plugin: that is what it is to the person.
    Server,
    Marketplace,
}

/// A field or two under each other, and what is wrong with them.
struct Form {
    adds: Adds,
    fields: Vec<Entity<InputState>>,
    is_busy: bool,
    problem: Option<String>,
    /// Of all that is in it.
    keys: FocusHandle,
    _subs: Vec<Subscription>,
}

/// "Remove … from …?"
struct Removing {
    item: AgentItem,
    since: Instant,
    /// The row beside it, which has the keys once it is gone.
    beside: Option<AgentItem>,
}

/// Claude Code's plugins, on their way to Antigravity.
enum Bring {
    /// The engine looks at what they do, or has them come.
    Busy,
    /// These do something by themselves: may they come?
    Asks(Vec<AgentBrings>, Instant),
}

pub(crate) struct PluginsView {
    pub(super) store: Entity<AppStore>,
    pub(super) board: Entity<Board>,
    pub(super) place: Place,
    /// Where Back leads from a plugin's page.
    behind: Place,
    /// Each page begins at its top.
    pub(crate) turned: u64,
    form: Option<Form>,
    asks: Option<Removing>,
    bring: Option<Bring>,
    /// When ⌫ last came, until it is let go.
    pressed_at: Option<Instant>,
    /// The question about a row has the keys, and that about Claude Code's plugins.
    asking: FocusHandle,
    bringing: FocusHandle,
    plus: FocusHandle,
    rows: HashMap<AgentItem, FocusHandle>,
    /// The rows as they stand there, those of a kind together.
    order: Vec<Vec<AgentItem>>,
    tabs: [FocusHandle; AGENTS.len()],
    pub(super) shelf: market::Shelf,
    pub(super) looked: Option<plugin::Looked>,
    was_connected: bool,
    names: Vec<String>,
    _subs: [Subscription; 4],
}

/// What stands over the page, in the window's own title bar.
pub(crate) struct Head {
    /// Of a page within this one, which Back leaves.
    pub title: Option<String>,
    pub controls: Vec<AnyElement>,
}

fn names_in(store: &AppStore) -> Vec<String> {
    let names = AGENTS.map(|id| store.harness_name(&HarnessId(id.into())));
    names.into_iter().map(|name| name.to_string()).collect()
}

/// Its place among the agents.
fn number(agent: &HarnessId) -> usize {
    let at = AGENTS.iter().position(|id| *id == agent.as_str());
    at.unwrap_or_default()
}

pub(super) fn has_marketplace(agent: &HarnessId) -> bool {
    agent.as_str() != HarnessId::OPENCODE
}

/// Which row it is, for what gpui and the tests call it.
fn key(item: &AgentItem) -> SharedString {
    let (kind, name) = match item {
        AgentItem::Plugin { id } => ("plugin", id),
        AgentItem::Server { name } => ("server", name),
        AgentItem::Skill { folder } => ("skill", folder),
        AgentItem::App { id } => ("app", id),
        AgentItem::File { path } => ("file", path),
    };
    format!("{kind} {name}").into()
}

/// What a row's menu needs to know of it.
struct Facts {
    item: AgentItem,
    name: String,
    /// Its folder or its file is on this computer, and can be shown.
    files: Option<PathBuf>,
    account: Option<(&'static str, &'static str)>,
    signs_in_again: bool,
    is_instructions: bool,
    can_move: bool,
    can_remove: bool,
    /// The other agents that read the same folder.
    others: Vec<HarnessId>,
}

impl Facts {
    fn of(one: One, look: &Look, is_elsewhere: bool) -> Self {
        let signs_in_again = match one {
            One::Server(server) => server.is_remote && server.state == ServerState::Connected,
            _ => false,
        };
        Self {
            item: one.item(),
            name: look.name.clone(),
            files: one.files().filter(|_| !is_elsewhere).map(PathBuf::from),
            account: one.account(),
            signs_in_again: signs_in_again && look.act.is_none() && !is_elsewhere,
            is_instructions: one.is_instructions(),
            can_move: one.can_move(),
            can_remove: one.can_remove(),
            others: look.others.clone(),
        }
    }

    /// What has a file of its own goes to the trash. The rest is only written in the agent's settings, and is asked about.
    fn goes_to_trash(&self) -> bool {
        matches!(self.item, AgentItem::Skill { .. } | AgentItem::File { .. })
    }
}

/// The person writes in it. It is made if there is none yet.
fn edit(file: &Path) -> std::io::Result<()> {
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let made = std::fs::File::options()
        .write(true)
        .create_new(true)
        .open(file);
    match made {
        Err(err) if err.kind() != std::io::ErrorKind::AlreadyExists => Err(err),
        _ => Ok(()),
    }
}

impl PluginsView {
    pub fn new(store: &Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let board = super::of(store, cx);
        let pictures = plugin_pictures::of(store, cx);
        let subs = [
            cx.observe(&board, |_, _, cx| cx.notify()),
            cx.observe(&pictures, |_, _, cx| cx.notify()),
            cx.subscribe(store, |this, _, event, cx| match event {
                StoreEvent::AgentHasChanged { agent } => {
                    this.looks_again(cx);
                    if *agent == this.agent(cx) {
                        this.asks_market(cx);
                    }
                }
                StoreEvent::MarketplacesChanged => {
                    this.looks_again(cx);
                    this.asks_market(cx);
                }
                _ => {}
            }),
            // What changed while the engine was away wasn't told.
            cx.observe(store, |this, store, cx| {
                let is_connected = store.read(cx).client().is_some();
                if is_connected && !this.was_connected {
                    this.looks_again(cx);
                    this.asks_market(cx);
                }
                let names = names_in(store.read(cx));
                if this.was_connected != is_connected || this.names != names {
                    (this.was_connected, this.names) = (is_connected, names);
                    cx.notify();
                }
            }),
        ];
        // What was fetched for a plugin's page goes with the settings, too.
        cx.on_release(|this, cx| this.leaves_plugin_unseen(cx))
            .detach();
        let this = Self {
            store: store.clone(),
            board,
            place: Place::Own,
            behind: Place::Own,
            turned: 0,
            form: None,
            asks: None,
            bring: None,
            pressed_at: None,
            asking: cx.focus_handle(),
            bringing: cx.focus_handle(),
            plus: cx.focus_handle().tab_stop(true),
            rows: HashMap::new(),
            order: Vec::new(),
            tabs: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            shelf: market::Shelf::new(window, cx),
            looked: None,
            was_connected: store.read(cx).client().is_some(),
            names: names_in(store.read(cx)),
            _subs: subs,
        };
        // What the person did in a terminal meanwhile shows too.
        this.reads(AgentRead::Again, cx);
        this
    }

    pub(super) fn agent(&self, cx: &App) -> HarnessId {
        self.board.read(cx).agent.clone()
    }

    pub(super) fn name_of(&self, agent: &HarnessId, cx: &App) -> String {
        called(&self.store.read(cx).harness_name(agent))
    }

    fn reads(&self, read: AgentRead, cx: &mut Context<Self>) {
        self.board.update(cx, |board, cx| {
            let agent = board.agent.clone();
            board.look(&agent, read, cx);
        });
    }

    /// What was asked or typed on the page that is left.
    fn drops(&mut self) {
        (self.form, self.asks) = (None, None);
        self.bring.take_if(|bring| matches!(bring, Bring::Asks(..)));
        self.shelf.forgets_return();
    }

    pub(super) fn goes_to(&mut self, place: Place, cx: &mut Context<Self>) {
        if place == Place::Plugin {
            self.behind = self.place;
        } else if self.place == Place::Plugin {
            self.leaves_plugin(cx);
        }
        self.place = place;
        self.turned += 1;
        self.drops();
        if place == Place::Market {
            self.shelf.opens();
            self.reads(AgentRead::Once, cx);
            self.asks_market(cx);
        }
        if place == Place::Own {
            self.reads(AgentRead::Again, cx);
        }
        cx.notify();
    }

    /// The person picked the page at the side, where they are already: they come to its beginning.
    pub(crate) fn starts_over(&mut self, cx: &mut Context<Self>) {
        if self.place != Place::Own {
            self.goes_to(Place::Own, cx);
        }
    }

    /// A page of its own is over the agent's.
    pub(crate) fn is_within(&self) -> bool {
        self.place != Place::Own
    }

    pub(crate) fn goes_back(&mut self, cx: &mut Context<Self>) {
        let to = match self.place {
            Place::Plugin => self.behind,
            _ => Place::Own,
        };
        self.goes_to(to, cx);
    }

    fn pick(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.tabs[at].clone().focus(window, cx);
        let agent = HarnessId(AGENTS[at].into());
        if agent == self.agent(cx) {
            return;
        }
        self.drops();
        self.rows.clear();
        self.shelf.starts_over();
        self.board.update(cx, |board, cx| {
            board.agent = agent;
            cx.notify();
        });
        match self.place {
            Place::Market => {
                self.shelf.opens();
                self.reads(AgentRead::Once, cx);
                self.asks_market(cx);
            }
            _ => self.reads(AgentRead::Again, cx),
        }
        cx.notify();
    }

    fn change(&mut self, change: AgentChange, window: &Window, cx: &mut Context<Self>) {
        let (agent, window) = (self.agent(cx), window.window_handle());
        self.board.update(cx, |board, cx| {
            board.change(&agent, change, cx, says_why(window));
        });
    }

    fn signs_in(&mut self, item: AgentItem, window: &Window, cx: &mut Context<Self>) {
        let (agent, window) = (self.agent(cx), window.window_handle());
        self.board.update(cx, |board, cx| {
            board.sign_in(&agent, item, cx, says_why(window));
        });
    }

    fn acts(&mut self, act: Act, item: &AgentItem, window: &mut Window, cx: &mut Context<Self>) {
        match (act, item) {
            (Act::SignIn, item) => self.signs_in(item.clone(), window, cx),
            // (What it brings isn't said on its page either.)
            (Act::Update, AgentItem::Plugin { id }) if !has_marketplace(&self.agent(cx)) => {
                self.change(AgentChange::Update { id: id.clone() }, window, cx);
            }
            // (A newer version may run other things by itself: its page says what.)
            (Act::Update, item) => self.opens(item, None, window, cx),
        }
    }

    /// Its page, its text, or where its files are.
    fn opens(
        &mut self,
        item: &AgentItem,
        files: Option<&Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let AgentItem::Plugin { id } = item {
            let agent = self.agent(cx);
            let board = self.board.read(cx);
            let plugins = board.has(&agent).map(|has| &has.plugins[..]);
            let plugin = plugins.and_then(|all| all.iter().find(|plugin| plugin.id == *id));
            let Some(plugin) = plugin else { return };
            let first = plugin::First {
                name: match plugin.title.is_empty() {
                    true => plugin.slug.clone(),
                    false => plugin.title.clone(),
                },
                logo: plugin.logo.clone(),
                about: plugin.summary.clone(),
            };
            let id = id.clone();
            self.opens_plugin(AgentPluginAt::Own { agent, id }, first, cx);
            return;
        }
        let Some(files) = files else { return };
        let is_instructions = {
            let agent = self.agent(cx);
            let has = self.board.read(cx).has(&agent);
            let mut texts = has
                .into_iter()
                .flat_map(|has| extras(has, ExtraKind::Instructions));
            texts.any(|one| one.item() == *item)
        };
        if !is_instructions {
            cx.reveal_path(files);
            return;
        }
        match edit(files) {
            Ok(()) => cx.open_with_system(files),
            Err(err) => {
                let name = crate::project::given::folder_name(&files.to_string_lossy());
                let said = format!("Aere couldn’t make {name}: {err}");
                say(window.window_handle(), said, true, cx);
            }
        }
    }

    /// ⌫ that is held down counts once: it never empties a list. (X11 doesn't say that it is held. Its letting go may go elsewhere: after a
    /// second it is another one.)
    fn is_held(&mut self, event: &KeyDownEvent, cx: &App) -> bool {
        const LONGEST: Duration = Duration::from_secs(1);
        let now = cx.background_executor().now();
        let before = self.pressed_at.replace(now);
        event.is_held || before.is_some_and(|before| now.duration_since(before) < LONGEST)
    }

    fn removes(&mut self, facts: &Facts, window: &mut Window, cx: &mut Context<Self>) {
        let beside = self.beside(&facts.item);
        if !facts.goes_to_trash() {
            self.asks = Some(Removing {
                item: facts.item.clone(),
                since: cx.background_executor().now(),
                beside,
            });
            self.asking.focus(window, cx);
            cx.notify();
            return;
        }
        self.focuses_row(beside.as_ref(), window, cx);
        let (agent, window) = (self.agent(cx), window.window_handle());
        let mut said = format!("Moved {} to the Trash.", facts.name);
        if !facts.others.is_empty() {
            let others = names(&facts.others, self.store.read(cx));
            said = format!("{said} It is gone from {others} too.");
        }
        let change = AgentChange::Remove {
            item: facts.item.clone(),
        };
        let (board, of) = (self.board.downgrade(), agent.clone());
        self.board.update(cx, |all, cx| {
            all.change(&agent, change, cx, move |done, cx| {
                let trashed = match done {
                    Err(why) => return say(window, why, true, cx),
                    Ok(done) => done.trashed,
                };
                // (Not every system can give it back.)
                let Some(trashed) = trashed else {
                    return say(window, said, false, cx);
                };
                let back = trashed.clone();
                let undo = move |cx: &mut App| {
                    let trashed = back.clone();
                    _ = board.update(cx, |board, cx| {
                        let change = AgentChange::PutBack { trashed };
                        board.change(&of, change, cx, move |done, cx| {
                            if done.is_err() {
                                let why = "It couldn’t be put back: look for it in the Trash.";
                                say(window, why.into(), true, cx);
                            }
                        });
                    });
                };
                _ = window.update(cx, |_, window, cx| {
                    says_with_undo(said, trashed, "undo trash", undo, window, cx);
                });
            });
        });
    }

    fn moves(
        &mut self,
        facts: &Facts,
        (project_id, project): (ProjectId, String),
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let (agent, window) = (self.agent(cx), window.window_handle());
        let name = facts.name.clone();
        let change = AgentChange::MoveTo {
            item: facts.item.clone(),
            project_id,
        };
        self.board.update(cx, |board, cx| {
            board.change(&agent, change, cx, move |done, cx| match done {
                Err(why) => say(window, why, true, cx),
                Ok(done) => {
                    let left = done.said.map(|left| format!(" {}", on_a_line(&left)));
                    let left = left.unwrap_or_default();
                    let said = format!("{name} is only in {} now.{left}", called(&project));
                    say(window, said, false, cx);
                }
            });
        });
    }

    // -- adding -------------------------------------------------------------

    fn opens_form(&mut self, adds: Adds, window: &mut Window, cx: &mut Context<Self>) {
        let hints: &[&str] = match adds {
            Adds::Server => &["Name", "Web address, or the command it runs"],
            Adds::Marketplace => &["A repository on GitHub, like owner/name"],
        };
        let fields = hints
            .iter()
            .map(|hint| cx.new(|cx| InputState::new(window, cx).placeholder(*hint)));
        let fields: Vec<_> = fields.collect();
        let subs = fields.iter().map(|field| {
            cx.subscribe_in(field, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.sends_form(window, cx),
                InputEvent::Change => {
                    if let Some(form) = &mut this.form {
                        form.problem = None;
                    }
                    cx.notify();
                }
                _ => {}
            })
        });
        let subs = subs.collect();
        fields[0].update(cx, |field, cx| field.focus(window, cx));
        self.form = Some(Form {
            adds,
            fields,
            is_busy: false,
            problem: None,
            keys: cx.focus_handle(),
            _subs: subs,
        });
        self.turned += 1;
        cx.notify();
    }

    /// It waits, says what went wrong, or goes.
    fn sends_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut().filter(|form| !form.is_busy) else {
            return;
        };
        let mut typed = form.fields.iter();
        let mut next = || {
            let field = typed.next().map(|field| field.read(cx).value());
            field.unwrap_or_default().trim().to_owned()
        };
        let change = match form.adds {
            Adds::Server => AgentChange::AddServer {
                name: next(),
                target: next(),
            },
            Adds::Marketplace => AgentChange::AddMarketplace { repo: next() },
        };
        let of = form.fields[0].entity_id();
        (form.is_busy, form.problem) = (true, None);
        cx.notify();
        let (agent, window) = (self.agent(cx), window.window_handle());
        let view = cx.weak_entity();
        self.board.update(cx, |board, cx| {
            board.change(&agent, change, cx, move |done, cx| {
                let (why, said) = match done {
                    Err(why) => (Some(why), None),
                    Ok(done) => (None, done.said),
                };
                if why.is_none() {
                    say(window, said.unwrap_or_default(), false, cx);
                    // (The keys were in it: they go back to where it was opened.)
                    _ = window.update(cx, |_, window, cx| {
                        _ = view.update(cx, |this, cx| {
                            let form = this.form.as_ref();
                            let form = form.filter(|form| form.fields[0].entity_id() == of);
                            if form.is_some_and(|form| form.keys.contains_focused(window, cx)) {
                                this.plus.clone().focus(window, cx);
                            }
                        });
                    });
                }
                let is_there = view.update(cx, |this, cx| {
                    let form = this.form.as_mut();
                    let form = form.filter(|form| form.fields[0].entity_id() == of);
                    let Some(form) = form else { return false };
                    match &why {
                        Some(why) => {
                            let problem = Some(why.clone()).filter(|why| !why.is_empty());
                            (form.is_busy, form.problem) = (false, problem);
                        }
                        None => this.form = None,
                    }
                    cx.notify();
                    true
                });
                // (It was left meanwhile.)
                if let (Some(why), false) = (why, is_there.unwrap_or(false)) {
                    say(window, why, true, cx);
                }
            });
        });
    }

    fn picks_skill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (view, handle) = (cx.weak_entity(), window.window_handle());
        let asks = Some("Pick a skill’s folder (the one with SKILL.md in it).");
        pick_folder(&self.store.clone(), asks, window, cx, move |path, cx| {
            _ = view.update(cx, |this, cx| {
                let agent = this.agent(cx);
                this.board.update(cx, |board, cx| {
                    let change = AgentChange::AddSkill { path };
                    board.change(&agent, change, cx, says_why(handle));
                });
            });
        });
    }

    /// Their pages were never open here: what they run by themselves is said first.
    fn brings_over(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.bring.is_none() {
            self.brings(Vec::new(), window, cx);
        }
    }

    /// `knows`: what the person said yes to. Something else by then is asked about again.
    fn brings(&mut self, knows: Vec<AgentBrings>, window: &Window, cx: &mut Context<Self>) {
        self.bring = Some(Bring::Busy);
        cx.notify();
        say(
            window.window_handle(),
            "Looking inside Claude Code’s plugins…".into(),
            false,
            cx,
        );
        let (view, window) = (cx.weak_entity(), window.window_handle());
        let has_said_yes = !knows.is_empty();
        let agent = HarnessId(HarnessId::ANTIGRAVITY.into());
        self.board.update(cx, |board, cx| {
            board.change(
                &agent,
                AgentChange::BringOver { knows },
                cx,
                move |done, cx| {
                    let asks = done
                        .as_ref()
                        .map(|done| done.asks.clone())
                        .unwrap_or_default();
                    let has_asked = !asks.is_empty();
                    let is_shown = window.update(cx, |_, window, cx| {
                        let shown = view.update(cx, |this, cx| this.brought(asks, window, cx));
                        shown.unwrap_or(false)
                    });
                    let said = match done {
                        Err(why) => return say(window, why, true, cx),
                        Ok(_) if has_asked && (is_shown.unwrap_or(false) || !has_said_yes) => {
                            return;
                        }
                        Ok(_) if has_asked => {
                            "Claude Code’s plugins changed. Bring them over again.".into()
                        }
                        Ok(done) => match done.count.unwrap_or_default() {
                            0 => "Claude Code has nothing new for Antigravity.".into(),
                            1 => "Brought over 1 plugin.".into(),
                            count => format!("Brought over {count} plugins."),
                        },
                    };
                    say(window, said, false, cx);
                },
            );
        });
    }

    /// Whether the person sees what is asked. (Another agent's page may be open by now: a question about this one would come out of nowhere.)
    fn brought(
        &mut self,
        asks: Vec<AgentBrings>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.bring = None;
        cx.notify();
        let is_here = self.place == Place::Own && self.agent(cx).as_str() == HarnessId::ANTIGRAVITY;
        if asks.is_empty() || !is_here {
            return false;
        }
        self.bring = Some(Bring::Asks(asks, cx.background_executor().now()));
        // (Not while the person types, or answers another one.)
        if self.form.is_none() && self.asks.is_none() {
            self.bringing.focus(window, cx);
            self.turned += 1;
        }
        true
    }

    /// "Bring them over?", with a line for each that does something by itself.
    fn bring_question(&self, p: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Bring::Asks(asked, since)) = &self.bring else {
            return None;
        };
        let lines = asked.iter().map(|one| {
            let runs = one
                .runs
                .as_deref()
                .unwrap_or("Aere can’t tell what it runs");
            div().child(format!("{}: {}.", called(&one.name), on_a_line(runs)))
        });
        // (However many there are, the answers stay in sight.)
        let lines = v_flex()
            .id("what they run")
            .debug_selector(|| "what they run".into())
            .max_h(px(240.))
            .overflow_y_scroll()
            .gap(px(3.))
            .text_size(px(12.))
            .text_color(p.muted_foreground)
            .children(lines);
        let words = v_flex()
            .gap(px(6.))
            .text_size(px(13.))
            .child("Bring Claude Code’s plugins over to Antigravity?")
            .child(lines);
        let no = cx.listener(|this, _: &ClickEvent, window, cx| this.brings_none(window, cx));
        let knows = asked.clone();
        let yes = cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.plus.clone().focus(window, cx);
            this.brings(knows.clone(), window, cx);
        });
        let button = buttons::main("yes").label("Bring Over");
        let asks = asks(words.into_any_element(), *since, button, no, yes);
        let asks = Self::asked(asks, &self.bringing, Self::brings_none, cx)
            .debug_selector(|| "bring over".into());
        Some(block("", vec![asks.into_any_element()], p))
    }

    /// A question has the keys while it stands there: Esc says no.
    fn asked(
        question: AnyElement,
        keys: &FocusHandle,
        no: fn(&mut Self, &mut Window, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .w_full()
            .track_focus(keys)
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    no(this, window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(question)
    }

    fn brings_none(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.bring = None;
        self.plus.clone().focus(window, cx);
        cx.notify();
    }

    /// It stays: the keys go back to its row.
    fn removes_none(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let asked = self.asks.take();
        self.focuses_row(asked.as_ref().map(|asked| &asked.item), window, cx);
        cx.notify();
    }

    fn closes_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.form = None;
        self.plus.clone().focus(window, cx);
        cx.notify();
    }

    fn shows_own_folder(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (agent, window) = (self.agent(cx), window.window_handle());
        self.board.update(cx, |board, cx| {
            board.change(
                &agent,
                AgentChange::OwnFolder,
                cx,
                move |done, cx| match done {
                    Err(why) => say(window, why, true, cx),
                    Ok(done) => {
                        if let Some(folder) = done.folder {
                            cx.open_with_system(Path::new(&folder));
                        }
                    }
                },
            );
        });
    }

    fn plus_menu(&self, menu: PopupMenu, view: &gpui_kit::WeakEntity<Self>, cx: &App) -> PopupMenu {
        type Does = fn(&mut PluginsView, &mut Window, &mut Context<PluginsView>);
        let item = |words: &'static str, does: Does| {
            let view = view.clone();
            PopupMenuItem::new(words).on_click(move |_, window, cx| {
                _ = view.update(cx, |this, cx| does(this, window, cx));
            })
        };
        let agent = self.agent(cx);
        let is_elsewhere = self.store.read(cx).is_elsewhere();
        let last = match agent.as_str() {
            HarnessId::CLAUDE | HarnessId::CODEX => {
                Some(item("Another Marketplace…", |this, window, cx| {
                    this.opens_form(Adds::Marketplace, window, cx)
                }))
            }
            HarnessId::ANTIGRAVITY => {
                Some(item("Bring Over from Claude Code", |this, window, cx| {
                    this.brings_over(window, cx)
                }))
            }
            HarnessId::OPENCODE if !is_elsewhere => {
                Some(item("Plugin Folder…", |this, window, cx| {
                    this.shows_own_folder(window, cx)
                }))
            }
            _ => None,
        };
        let menu = menu
            .item(item("Your Own Plugin…", |this, window, cx| {
                this.opens_form(Adds::Server, window, cx);
            }))
            .item(item("Your Own Skill…", |this, window, cx| {
                this.picks_skill(window, cx);
            }));
        match last {
            Some(last) => menu.separator().item(last),
            None => menu,
        }
    }

    // -- how it looks -------------------------------------------------------

    pub(crate) fn head(&self, p: &Palette, cx: &mut Context<Self>) -> Head {
        let agent = self.agent(cx);
        let market = match has_marketplace(&agent) {
            true => "Marketplace",
            false => "Add a Plugin",
        };
        match self.place {
            Place::Plugin => Head {
                title: self.looked.as_ref().map(plugin::Looked::name),
                controls: Vec::new(),
            },
            Place::Market => Head {
                title: Some(market.into()),
                controls: match has_marketplace(&agent) {
                    true => vec![self.search_field()],
                    false => Vec::new(),
                },
            },
            Place::Own => {
                let is_ready = self.board.read(cx).phase(&agent) == AgentPhase::Ready;
                let view = cx.weak_entity();
                let plus = buttons::glyph_on_row("add-own")
                    .debug_selector(|| "add your own".into())
                    .track_focus(&self.plus)
                    .icon(IconName::Plus)
                    .tip("Add your own")
                    .disabled(!is_ready)
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                        let Some(this) = view.upgrade() else {
                            return menu;
                        };
                        this.read(cx).plus_menu(menu, &view, cx)
                    });
                let open = buttons::main("open-marketplace")
                    .on_row()
                    .debug_selector(|| "open marketplace".into())
                    .label(market)
                    .disabled(!is_ready)
                    .on_click(cx.listener(|this, _, _, cx| this.goes_to(Place::Market, cx)));
                _ = p;
                Head {
                    title: None,
                    controls: vec![plus.into_any_element(), open.into_any_element()],
                }
            }
        }
    }

    /// The agents, beside each other, with the one that is picked underlined.
    pub(super) fn agents(&self, narrow: bool, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let picked = number(&self.agent(cx));
        let tabs = AGENTS.iter().enumerate().map(|(at, id)| {
            let is_picked = at == picked;
            let name = self.name_of(&HarnessId((*id).into()), cx);
            h_flex()
                .id(*id)
                .debug_selector(move || format!("agent tab {id}"))
                .track_focus(&self.tabs[at])
                .h(px(38.))
                .when(!narrow, |d| d.flex_1())
                .when(narrow, |d| d.flex_none().px(px(10.)))
                .min_w_0()
                .justify_center()
                .items_center()
                .gap(px(7.))
                .rounded(px(10.))
                .cursor_pointer()
                .claims_press()
                .when(is_picked, |d| d.bg(p.selected))
                .when(!is_picked, |d| d.hover(|d| d.bg(p.hover)))
                .border_1()
                .border_color(gpui_kit::transparent_black())
                .focus_visible(|d| d.border_color(p.foreground))
                .child(crate::brand::agent_logo(id, px(17.), p))
                .child(
                    div()
                        .relative()
                        .min_w_0()
                        .text_size(px(13.))
                        .font_weight(match is_picked {
                            true => FontWeight::BOLD,
                            false => FontWeight::SEMIBOLD,
                        })
                        .child(div().truncate().child(name.clone()))
                        .when(is_picked, |d| d.child(ink::underline(p))),
                )
                .role(gpui_kit::Role::Tab)
                .aria_label(name.clone())
                .aria_selected(is_picked)
                .on_click(cx.listener(move |this, _, window, cx| this.pick(at, window, cx)))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    let to = match event.keystroke.key.as_str() {
                        "left" => at.checked_sub(1),
                        "right" => Some(at + 1).filter(|to| *to < AGENTS.len()),
                        _ => return,
                    };
                    if let Some(to) = to {
                        this.pick(to, window, cx);
                    }
                    cx.stop_propagation();
                }))
        });
        h_flex()
            .id("agent-tabs")
            .w_full()
            .gap(px(6.))
            .when(narrow, |d| d.overflow_x_scroll())
            .children(tabs)
            .into_any_element()
    }

    fn notice(
        &self,
        agent: &HarnessId,
        has: Option<&AgentHas>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let name = self.name_of(agent, cx);
        let to_agents = |words: &'static str, cx: &mut Context<Self>| {
            let of = agent.clone();
            let button = button("to agents", words, cx);
            button.on_click(cx.listener(move |this, _, _, cx| {
                let (store, of) = (this.store.clone(), of.clone());
                // (The settings are being drawn or pressed right now.)
                cx.defer(move |cx| settings::open_agent(store, of.as_str(), cx));
            }))
        };
        let (words, control) = match self.board.read(cx).phase(agent) {
            AgentPhase::Off => (format!("{name} is off."), Some(to_agents("Turn On…", cx))),
            AgentPhase::Idle | AgentPhase::Loading => (format!("Asking {name}…"), None),
            AgentPhase::Missing => (
                format!("{name} isn’t on {HERE}."),
                Some(to_agents("Set It Up…", cx)),
            ),
            AgentPhase::Failed { why } => {
                let again = button("ask agent again", "Try Again", cx)
                    .on_click(cx.listener(|this, _, _, cx| this.reads(AgentRead::Again, cx)));
                (on_a_line(&why), Some(again))
            }
            AgentPhase::Ready => {
                let is_empty = has.is_none_or(|has| {
                    plugins(has).is_empty()
                        && skills(has).is_empty()
                        && extras(has, ExtraKind::Helper).next().is_none()
                });
                if !is_empty {
                    return None;
                }
                (format!("{name} has no plugins or skills yet."), None)
            }
        };
        let control = control.map_or_else(|| div().into_any_element(), Button::into_any_element);
        let notice = div()
            .debug_selector(|| "agent notice".into())
            .child(row(words, "", control, p));
        Some(block("", vec![notice.into_any_element()], p))
    }

    fn form(&self, form: &Form, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let fields = form.fields.iter().enumerate();
        let fields = fields.map(|(at, field)| {
            div()
                .debug_selector(move || format!("form field {at}"))
                .child(Input::new(field).disabled(form.is_busy))
        });
        let problem = form.problem.as_ref().map(|why| {
            div()
                .debug_selector(|| "form problem".into())
                .text_size(px(12.))
                .text_color(p.warning)
                .child(why.clone())
        });
        let form = v_flex()
            .w_full()
            .track_focus(&form.keys)
            .p(px(13.))
            .gap(px(8.))
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                this.closes_form(window, cx);
                cx.stop_propagation();
            }))
            .children(fields)
            .children(problem)
            .child(
                h_flex()
                    .gap(px(buttons::GAP))
                    .justify_end()
                    .child(
                        buttons::soft("cancel-form")
                            .on_row()
                            .debug_selector(|| "cancel form".into())
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.closes_form(window, cx);
                            })),
                    )
                    .child(
                        buttons::main("send-form")
                            .on_row()
                            .debug_selector(|| "send form".into())
                            .label("Add")
                            .disabled(form.is_busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.sends_form(window, cx);
                            })),
                    ),
            );
        form.into_any_element()
    }

    /// `offset` further down (or up, with a minus).
    fn focuses(&self, item: &AgentItem, offset: isize, window: &mut Window, cx: &mut App) {
        let all: Vec<_> = self.order.iter().flatten().collect();
        let at = all.iter().position(|of| *of == item);
        let to = at.and_then(|at| at.checked_add_signed(offset));
        let to = to.and_then(|to| self.rows.get(*all.get(to)?));
        if let Some(to) = to {
            to.focus(window, cx);
        }
    }

    /// The next one of its kind, or the one before it.
    fn beside(&self, item: &AgentItem) -> Option<AgentItem> {
        let kind = self.order.iter().find(|kind| kind.contains(item))?;
        let at = kind.iter().position(|of| of == item)?;
        let before = at.checked_sub(1).and_then(|at| kind.get(at));
        kind.get(at + 1).or(before).cloned()
    }

    /// A row that had the keys went, whoever took it: they go on beside it. `before`: the rows as they were.
    fn follows_keys(&mut self, before: &[Vec<AgentItem>], window: &Window, cx: &mut Context<Self>) {
        let asked = self.asks.as_ref().map(|asked| &asked.item);
        let is_there = |item: &AgentItem| self.order.iter().any(|kind| kind.contains(item));
        let had = before.iter().find_map(|kind| {
            let is_it = |item: &AgentItem| {
                self.rows
                    .get(item)
                    .is_some_and(|row| row.contains_focused(window, cx))
            };
            Some((kind, kind.iter().position(is_it)?))
        });
        let Some((kind, at)) =
            had.filter(|(kind, at)| !is_there(&kind[*at]) && asked != Some(&kind[*at]))
        else {
            return;
        };
        let mut beside = kind[at..].iter().chain(kind[..at].iter().rev());
        let to = beside
            .find(|item| is_there(item))
            .and_then(|item| self.rows.get(item));
        let to = to.unwrap_or(&self.plus).clone();
        // (The page is being drawn right now.)
        cx.defer_in(window, move |_, window, cx| to.focus(window, cx));
    }

    fn focuses_row(&self, item: Option<&AgentItem>, window: &mut Window, cx: &mut App) {
        let row = item.and_then(|item| self.rows.get(item));
        row.unwrap_or(&self.plus).clone().focus(window, cx);
    }

    fn row(&mut self, one: One, has: &AgentHas, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let (item, look) = (one.item(), one.look(has));
        if let Some(asked) = self.asks.as_ref().filter(|asked| asked.item == item) {
            let words = format!(
                "Remove {} from {}?",
                look.name,
                self.name_of(&has.agent, cx)
            );
            let no = cx.listener(|this, _: &ClickEvent, window, cx| this.removes_none(window, cx));
            let of = item.clone();
            let yes = cx.listener(move |this, _: &ClickEvent, window, cx| {
                let beside = this.asks.take().and_then(|asked| asked.beside);
                this.focuses_row(beside.as_ref(), window, cx);
                this.change(AgentChange::Remove { item: of.clone() }, window, cx);
                cx.notify();
            });
            let question = question(words, asked.since, "Remove", no, yes, p);
            return Self::asked(question, &self.asking, Self::removes_none, cx).into_any_element();
        }
        if let Some(kind) = self.order.last_mut() {
            kind.push(item.clone());
        }
        let focus = self.rows.entry(item.clone());
        let focus = focus
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone();
        let is_off = look.is_on == Some(false);
        let is_elsewhere = self.store.read(cx).is_elsewhere();
        let facts = Rc::new(Facts::of(one, &look, is_elsewhere));
        let named = key(&item);
        let store = self.store.clone();
        let picture = words::draw(&look.picture, &store, &look.name, PICTURE, p, cx);
        let logos = look.others.iter();
        let logos = logos.map(|agent| crate::brand::agent_logo(agent.as_str(), px(15.), p));
        // (Its page would open on the computer the engine is on.)
        let act = look.act.filter(|act| *act != Act::SignIn || !is_elsewhere);
        let act = act.map(|act| {
            let words = match act {
                Act::Update if look.is_busy => "Updating…",
                Act::Update => "Update",
                Act::SignIn => "Sign In",
            };
            let of = item.clone();
            let name = look.name.clone();
            let button = match act {
                Act::SignIn => buttons::main("act").on_row(),
                Act::Update => buttons::flat("act", cx),
            };
            button
                .debug_selector(move || format!("act on {name}"))
                .label(words)
                .disabled(look.is_busy)
                .on_click(cx.listener(move |this, _, window, cx| this.acts(act, &of, window, cx)))
        });
        let switch = look.is_on.map(|is_on| {
            let (of, name) = (item.clone(), look.name.clone());
            let switch = Switch::new("on")
                .accessibility_label(format!("{name}, on"))
                .cursor_pointer()
                .small()
                .checked(is_on)
                .on_click(cx.listener(move |this, is_on: &bool, window, cx| {
                    let (item, is_on) = (of.clone(), *is_on);
                    this.change(AgentChange::Turn { item, is_on }, window, cx);
                }));
            div()
                .debug_selector(move || format!("turn {name}"))
                .child(switch)
        });
        let menu = {
            let (view, facts) = (cx.weak_entity(), facts.clone());
            move |menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>| {
                menu_of(menu, &facts, &view, window, cx)
            }
        };
        let more = (!facts.is_instructions).then(|| {
            let name = look.name.clone();
            let said = format!("{name}, its menu");
            buttons::glyph_on_row("options")
                .debug_selector(move || format!("options {name}"))
                .icon(IconName::Ellipsis)
                .tip("Options")
                .accessibility_label(said)
                .dropdown_menu_with_anchor(Anchor::TopRight, menu.clone())
        });
        let line = look.line.clone();
        let words = v_flex()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .truncate()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(is_off, |d| d.text_color(p.muted_foreground))
                    .child(look.name.clone()),
            )
            .when(!line.is_empty(), |d| {
                let color = match look.is_bad {
                    true => p.warning,
                    false => p.muted_foreground,
                };
                let words = div().truncate().text_size(px(12.)).text_color(color);
                d.child(words.child(line.clone()))
            });
        let words = div()
            .id("words")
            .flex_1()
            .min_w_0()
            .child(words)
            .when(!line.is_empty(), |d| {
                d.tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(line.clone()).build(window, cx)
                })
            });
        // (The instructions' file is on the computer the engine is on.)
        let opens =
            look.opens && (matches!(item, AgentItem::Plugin { .. }) || facts.files.is_some());
        let can_turn = look.is_on;
        let (of, pressed, keys) = (facts.clone(), facts.clone(), focus.clone());
        h_flex()
            .id(named.clone())
            .debug_selector(move || format!("row {named}"))
            .track_focus(&focus)
            .h(px(ROW))
            .px(px(13.))
            .gap(px(11.))
            .items_center()
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .rounded(px(12.))
            .focus_visible(|d| d.border_color(p.foreground))
            .role(gpui_kit::Role::Button)
            .aria_label(match look.line.is_empty() {
                true => look.name.clone(),
                false => format!("{}, {}", look.name, look.line),
            })
            .claims_press()
            .when(opens, |d| d.cursor_pointer().hover(|d| d.bg(p.hover)))
            .child(picture.when(is_off, |d| d.opacity(0.4)))
            .child(words)
            .child(
                // (What is pressed in here doesn't open the row.)
                h_flex()
                    .id("controls")
                    .flex_none()
                    .gap(px(12.))
                    .items_center()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .children(logos)
                    .children(act)
                    .children(switch)
                    .children(more),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                // One press opens what has a page; for its files it takes two, or Return.
                let does = match event {
                    ClickEvent::Keyboard(key) if key.button == KeyboardButton::Space => {
                        if let Some(is_on) = can_turn {
                            let item = pressed.item.clone();
                            let is_on = !is_on;
                            this.change(AgentChange::Turn { item, is_on }, window, cx);
                        }
                        false
                    }
                    ClickEvent::Keyboard(_) => true,
                    _ => event.click_count() == if opens { 1 } else { 2 },
                };
                if does {
                    this.opens(&pressed.item, pressed.files.as_deref(), window, cx);
                }
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                // (Not those that its switch or its button got.)
                if event.keystroke.modifiers.modified() || !keys.is_focused(window) {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "up" => this.focuses(&of.item, -1, window, cx),
                    "down" => this.focuses(&of.item, 1, window, cx),
                    "backspace" | "delete" if this.is_held(event, cx) => {}
                    "backspace" | "delete" if of.can_remove => this.removes(&of, window, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .context_menu(menu)
            .into_any_element()
    }

    fn own(
        &mut self,
        narrow: bool,
        p: &Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let agent = self.agent(cx);
        let has = self.board.read(cx).has(&agent).cloned();
        let notice = self.notice(&agent, has.as_ref(), p, cx);
        let form = self.form.as_ref().map(|form| {
            let title = match form.adds {
                Adds::Server => "Your own plugin",
                Adds::Marketplace => "Another marketplace",
            };
            let form = self.form(form, p, cx);
            block(title, vec![form], p)
        });
        let bring = self.bring_question(p, cx);
        let before = std::mem::take(&mut self.order);
        let has = has.filter(|has| has.phase == AgentPhase::Ready);
        let parts = has.iter().flat_map(|has| {
            [
                ("Plugins", plugins(has)),
                ("Skills", skills(has)),
                ("Helper agents", extras(has, ExtraKind::Helper).collect()),
                ("", extras(has, ExtraKind::Instructions).collect()),
            ]
            .map(|(title, all)| (title, all, has))
        });
        let mut groups = Vec::new();
        for (title, all, has) in parts {
            if all.is_empty() {
                continue;
            }
            self.order.push(Vec::new());
            let rows = all.into_iter().map(|one| self.row(one, has, p, cx));
            let rows = rows.collect();
            groups.push(block(title, rows, p));
        }
        self.follows_keys(&before, window, cx);
        v_flex()
            .on_key_up(cx.listener(|this, _, _, _| this.pressed_at = None))
            .w_full()
            .gap(px(18.))
            .child(self.agents(narrow, p, cx))
            .children(bring)
            .children(form)
            .children(notice)
            .children(groups)
            .into_any_element()
    }

    /// `width`: what there is for it.
    pub(crate) fn body(
        &mut self,
        (width, narrow): (f32, bool),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = Palette::of(cx);
        match self.place {
            Place::Own => self.own(narrow, &p, window, cx),
            Place::Market => self.market((width, narrow), &p, window, cx),
            Place::Plugin => self.plugin(&p, cx),
        }
    }
}

/// What can be done with a row, on its button and with the other mouse button.
fn menu_of(
    mut menu: PopupMenu,
    facts: &Rc<Facts>,
    view: &gpui_kit::WeakEntity<PluginsView>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let item =
        |words: &str,
         does: fn(&mut PluginsView, &Facts, &mut Window, &mut Context<PluginsView>)| {
            let (view, facts) = (view.clone(), facts.clone());
            PopupMenuItem::new(SharedString::from(words.to_owned())).on_click(
                move |_, window, cx| {
                    _ = view.update(cx, |this, cx| does(this, &facts, window, cx));
                },
            )
        };
    if matches!(facts.item, AgentItem::Plugin { .. }) {
        menu = menu.item(item("Details…", |this, facts, window, cx| {
            this.opens(&facts.item, None, window, cx);
        }));
    }
    if facts.is_instructions && facts.files.is_some() {
        menu = menu.item(item("Open", |this, facts, window, cx| {
            this.opens(&facts.item, facts.files.as_deref(), window, cx);
        }));
    }
    if matches!(facts.item, AgentItem::Plugin { .. }) || facts.is_instructions {
        menu = menu.separator();
    }
    if matches!(facts.item, AgentItem::Server { .. }) {
        menu = menu.item(item("Check Again", |this, _, _, cx| {
            this.reads(AgentRead::Again, cx);
        }));
    }
    if let Some((name, address)) = facts.account {
        let opens = PopupMenuItem::new(SharedString::from(format!("Open {name}…")));
        menu = menu.item(opens.on_click(move |_, _, cx| {
            crate::file_links::open_outside(address, cx);
        }));
    }
    if facts.signs_in_again {
        menu = menu.item(item("Sign In Again…", |this, facts, window, cx| {
            this.signs_in(facts.item.clone(), window, cx);
        }));
    }
    if facts.files.is_some() {
        menu = menu.item(item(SHOW_IN, |_, facts, _, cx| {
            if let Some(files) = &facts.files {
                cx.reveal_path(files);
            }
        }));
    }
    let projects = view.upgrade().filter(|_| facts.can_move).map(|view| {
        let store = view.read(cx).store.read(cx);
        let open = store.workspace.projects.iter();
        let open = open.filter(|project| !project.is_archived && !store.is_chats(project));
        let open = open.map(|project| (project.id.clone(), project.name.clone()));
        open.collect::<Vec<_>>()
    });
    if let Some(projects) = projects.filter(|projects| !projects.is_empty()) {
        let (view, facts) = (view.clone(), facts.clone());
        menu = menu.submenu("Only in a Project", window, cx, move |mut sub, _, _| {
            for project in &projects {
                let (view, facts, project) = (view.clone(), facts.clone(), project.clone());
                let one = PopupMenuItem::new(SharedString::from(called(&project.1)));
                sub = sub.item(one.on_click(move |_, window, cx| {
                    _ = view.update(cx, |this, cx| {
                        this.moves(&facts, project.clone(), window, cx);
                    });
                }));
            }
            sub.scrollable(projects.len() > 12)
        });
    }
    if facts.can_remove {
        let words = match facts.goes_to_trash() {
            true => "Move to Trash",
            false => "Remove…",
        };
        menu = menu
            .separator()
            .item(item(words, |this, facts, window, cx| {
                this.removes(facts, window, cx);
            }));
    }
    menu
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_instructions_are_made_only_where_there_are_none() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("new/AGENTS.md");
        edit(&file).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"");
        std::fs::write(&file, "Be kind.").unwrap();
        edit(&file).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"Be kind.");
    }
}
