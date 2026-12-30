// Changed for Aere Agents: new here.
//! What the person gives a project for its agents: words for every chat, tools, skills, and the folders they work in. [`Given`] is what the engine
//! has of it, for whoever shows it; [`GivenView`] is where the person changes it, a part on each page of the project's settings.

use super::folders::{self, Place};
use super::plugins::{self, Kit};
use super::shared;
use super::tools::{self, Act, At};
use super::{Asking, plugin_pictures, went_away};
use crate::agent_plugins;
use crate::agent_plugins::items::{self, Item, Items};
use crate::buttons::{self, Fits as _, Tip as _};
use crate::folder_picker::{FolderPicker, FolderPickerEvent};
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::settings::project_card::{block, nothing};
use crate::store::work_folders::FolderChange;
use crate::store::{AppStore, StoreEvent, request_in};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Enter, Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FontWeight, Global, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, Window, div, prelude::FluentBuilder as _, px,
};
use loft_protocol::project_kit::SignIn;
use loft_protocol::{
    ContextChange, ErrorBody, MAX_INSTRUCTIONS, ProjectContext, ProjectId, ProjectSkill, Request,
    Response, WorkFolder,
};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

const NAME_CHARACTERS: usize = 200;
const WORDS_CHARACTERS: usize = 1_000;
/// So long what was removed can be had back.
const UNDO: Duration = Duration::from_secs(8);
pub(crate) const HINT: &str = "What every chat here should know";
pub(crate) const LOCATE: &str = "Where is this folder now?";
const EXAMPLE: &str = "Like: Keep posts short and friendly. Show me a draft before you post.";

/// What the person does to what a project is given.
#[derive(Clone)]
pub(crate) enum Change {
    Context(ContextChange),
    Folder(FolderChange),
}

impl From<ContextChange> for Change {
    fn from(change: ContextChange) -> Self {
        Self::Context(change)
    }
}

impl From<FolderChange> for Change {
    fn from(change: FolderChange) -> Self {
        Self::Folder(change)
    }
}

pub(crate) struct Given {
    store: Entity<AppStore>,
    project: ProjectId,
    /// `None` until the engine said.
    pub context: Option<ProjectContext>,
    /// Its plugins and tools, as they are shown.
    pub kit: Vec<Rc<Kit>>,
    pub problem: Option<SharedString>,
    asking: Asking,
    /// So many changes were made here. What was asked before one is old.
    changes: u64,
    /// The plugins and tools that are being tried.
    pub checking: HashSet<String>,
    was_connected: bool,
    _subs: [Subscription; 2],
}

impl Given {
    pub fn new(store: Entity<AppStore>, project: ProjectId, cx: &mut Context<Self>) -> Self {
        let subs = [
            cx.subscribe(&store, |this, _, event, cx| {
                let is_it = match event {
                    StoreEvent::ProjectContextChanged { project_id } => *project_id == this.project,
                    // (A plugin may have a picture now, or another version.)
                    StoreEvent::MarketplacesChanged => {
                        let context = this.context.as_ref();
                        context.is_some_and(|context| !context.plugins.is_empty())
                    }
                    _ => false,
                };
                if is_it {
                    this.ask(cx);
                }
            }),
            // What changed while the engine was away wasn't told.
            cx.observe(&store, |this, store, cx| {
                let is_connected = store.read(cx).client().is_some();
                if is_connected && !this.was_connected {
                    this.ask(cx);
                }
                this.was_connected = is_connected;
            }),
        ];
        let mut this = Self {
            was_connected: store.read(cx).client().is_some(),
            store,
            project,
            context: None,
            kit: Vec::new(),
            problem: None,
            asking: Asking::default(),
            changes: 0,
            checking: HashSet::new(),
            _subs: subs,
        };
        this.ask(cx);
        this
    }

    fn ask(&mut self, cx: &mut Context<Self>) {
        if self.asking.begins() {
            let project_id = self.project.clone();
            let store = self.store.clone();
            let request = Request::ProjectContext { project_id };
            let changes = self.changes;
            request_in(&store, request, cx, move |this, answer, cx| {
                let is_old = this.changes != changes;
                if !is_old {
                    this.got(answer, cx);
                }
                if this.asking.ends() || is_old {
                    this.ask(cx);
                }
            });
        }
    }

    fn got(&mut self, answer: Result<Response, ErrorBody>, cx: &mut Context<Self>) {
        match answer {
            Ok(Response::ProjectContext { context }) => {
                let had = self.problem.take().is_some();
                if !had && self.context.as_ref() == Some(&context) {
                    return;
                }
                self.kit = plugins::all(&context);
                self.context = Some(context);
            }
            Ok(_) => return,
            // It asks again by itself when the engine is back.
            Err(err) if went_away(&self.store, &err, cx) => return,
            Err(err) => self.problem = Some(err.message.into()),
        }
        cx.notify();
    }

    pub fn skills(&self) -> &[ProjectSkill] {
        (self.context.as_ref()).map_or(&[], |context| &context.skills)
    }

    /// What is wrong: with asking for it, or with a part of it.
    pub fn said(&self) -> Option<String> {
        let of_it = self.context.iter().find_map(|has| has.problem.as_deref());
        self.problem.as_deref().or(of_it).map(said_on_a_line)
    }

    /// `then` hears what the engine says against it, if anything.
    pub fn change(
        &mut self,
        change: impl Into<Change>,
        cx: &mut Context<Self>,
        then: impl FnOnce(Option<SharedString>, &mut App) + 'static,
    ) {
        let change = match change.into() {
            Change::Context(change) => change,
            Change::Folder(change) => {
                let project = self.project.clone();
                self.store.update(cx, |store, cx| {
                    store.change_folder(project, change, cx, |_, problem, cx| {
                        // (It may want the store.)
                        cx.defer(move |cx| then(problem.map(Into::into), cx));
                    });
                });
                return;
            }
        };
        let request = Request::ChangeProjectContext {
            project_id: self.project.clone(),
            change,
        };
        let store = self.store.clone();
        request_in(&store, request, cx, |this, answer, cx| {
            this.changes += 1;
            let problem = answer.as_ref().err().map(|err| err.message.clone().into());
            match answer {
                Ok(_) => this.got(answer, cx),
                // What it was about may not be so any more.
                Err(_) => this.ask(cx),
            }
            then(problem, cx);
        });
    }

    /// What can be done with a plugin or a tool, but for what changes the project.
    pub fn act(&mut self, act: Act, kit: &Kit, window: &mut Window, cx: &mut Context<Self>) {
        let (store, project) = (&self.store, &self.project);
        match act {
            Act::Edit => kit.open(store, project, window, cx),
            Act::SignIn => {
                if let Some(tool) = kit.signs_in() {
                    tools::sign_in(store, project, &tool.id, &kit.look().name, cx);
                }
            }
            Act::StopSignIn => {
                if let Some(tool) = kit.signs_in() {
                    tools::stop_sign_in(store, project, &tool.id, cx);
                }
            }
            Act::Check if self.checking.insert(kit.id().to_owned()) => {
                let (this, id) = (cx.weak_entity(), kit.id().to_owned());
                let is_over = move |cx: &mut App| {
                    _ = this.update(cx, |this, cx| {
                        this.checking.remove(&id);
                        cx.notify();
                    });
                };
                match kit {
                    Kit::Plugin(plugin, its) => {
                        plugins::check(store, project, plugin, its, None, cx, is_over);
                    }
                    Kit::Tool(tool) => tools::check(store, project, tool, cx, is_over),
                }
                cx.notify();
            }
            Act::MoveBack => {
                if let Kit::Tool(tool) = kit {
                    shared::move_back(store, project, &tool.id, &tool.name, &tool.moved_from, cx);
                }
            }
            Act::Check | Act::SignOut | Act::Turn(_) | Act::Remove => {}
        }
    }
}

/// Where something that is said belongs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    Instructions,
    Tools,
    Skills,
    /// What the agents have in their own settings.
    Agents,
    Folders,
}

/// Instructions that weren't saved when what showed them went: those they were to go over, and what the person wrote.
#[derive(Default)]
struct Unsaved(HashMap<ProjectId, (String, String)>);

impl Global for Unsaved {}

struct Removed {
    part: Part,
    /// Its place in the list.
    at: usize,
    name: SharedString,
    /// What brings it back.
    back: Change,
    _over: Task<()>,
}

pub(crate) struct GivenView {
    store: Entity<AppStore>,
    project: ProjectId,
    given: Entity<Given>,
    /// What it shows now.
    part: Part,
    text: Entity<TextareaState>,
    /// The instructions the person was shown last, which theirs go over.
    shown: Option<String>,
    /// As the field has them: it may write a line's end its own way.
    filled: String,
    /// The field is to say what the engine has.
    fills: bool,
    is_saving: bool,
    /// They were changed somewhere else, and the person wrote here.
    is_other: bool,
    /// These words weren't saved, and the person was told.
    told: Option<String>,
    /// What isn't saved is to be gone with it.
    throws_away: bool,
    said: Option<(Part, SharedString)>,
    /// The instructions were saved just now.
    is_saved: bool,
    /// The one removed last, while it can be had back.
    removed: Option<Removed>,
    /// What the agents have in their own settings: once the page that shows it was opened.
    agents: Option<(Items, Subscription)>,
    _subs: [Subscription; 4],
}

impl GivenView {
    pub fn new(
        store: Entity<AppStore>,
        project: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let given = cx.new(|cx| Given::new(store.clone(), project.clone(), cx));
        let text = cx.new(|cx| TextareaState::new(window, cx).placeholder(EXAMPLE));
        let pictures = plugin_pictures::of(&store, cx);
        let subs = [
            cx.observe(&pictures, |_, _, cx| cx.notify()),
            cx.observe(&given, |this, _, cx| this.hears(cx)),
            cx.subscribe(&text, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.said = None;
                    // (Not where the engine's words were put in.)
                    this.is_saved &= !this.is_changed(cx);
                    this.hears(cx);
                }
            }),
            cx.on_release(|this, cx| this.leave(cx)),
        ];
        let mut this = Self {
            store,
            project,
            given,
            part: Part::Instructions,
            text,
            shown: None,
            filled: String::new(),
            fills: false,
            is_saving: false,
            is_other: false,
            told: None,
            throws_away: false,
            said: None,
            is_saved: false,
            removed: None,
            agents: None,
            _subs: subs,
        };
        let unsaved = cx.default_global::<Unsaved>().0.remove(&this.project);
        if let Some((shown, words)) = unsaved {
            this.shown = Some(shown);
            this.fills = true;
            this.fill(window, cx);
            this.text
                .update(cx, |text, cx| text.set_value(words, window, cx));
        }
        this
    }

    /// What isn't saved waits for the next view of this project.
    fn leave(&mut self, cx: &mut App) {
        let is_kept = self.is_changed(cx) && !self.throws_away;
        if let Some(shown) = self.shown.clone().filter(|_| is_kept) {
            let words = self.text.read(cx).value().to_string();
            let unsaved = &mut cx.default_global::<Unsaved>().0;
            unsaved.insert(self.project.clone(), (shown, words));
        }
    }

    pub fn show(&mut self, part: Part, cx: &mut Context<Self>) {
        self.part = part;
        if matches!(part, Part::Tools | Part::Skills) {
            self.looks_at_agents(cx);
        }
        cx.notify();
    }

    fn looks_at_agents(&mut self, cx: &mut Context<Self>) {
        let board = agent_plugins::of(&self.store, cx);
        items::look(&board, cx);
        if self.agents.is_none() {
            let sub = cx.observe(&board, |this, board, cx| {
                let new = items::of(board.read(cx));
                if let Some((items, _)) = this.agents.as_mut().filter(|(had, _)| *had != new) {
                    *items = new;
                    cx.notify();
                }
            });
            self.agents = Some((items::of(board.read(cx)), sub));
        }
    }

    /// There are words that aren't saved, and the person is told now. Not again for the same words.
    pub fn holds(&mut self, words: &'static str, cx: &mut Context<Self>) -> bool {
        let written = self.text.read(cx).value().to_string();
        if !self.is_changed(cx) || self.told.as_ref() == Some(&written) {
            return false;
        }
        self.told = Some(written);
        self.said = Some((Part::Instructions, words.into()));
        cx.notify();
        true
    }

    /// The person closes it knowing that they aren't saved.
    /// The keys go into the instructions.
    pub fn write(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.text.update(cx, |text, cx| text.focus(window, cx));
    }

    pub fn throws_away(&mut self) {
        self.throws_away = true;
    }

    /// There are words that aren't saved.
    fn is_changed(&self, cx: &App) -> bool {
        !self.fills && *self.text.read(cx).value() != *self.filled
    }

    pub fn given(&self) -> &Entity<Given> {
        &self.given
    }

    fn there(&self, cx: &App) -> Option<String> {
        let context = self.given.read(cx).context.as_ref()?;
        Some(context.instructions.clone())
    }

    fn hears(&mut self, cx: &mut Context<Self>) {
        let there = self.there(cx);
        // (What is being saved here isn't somebody else's.)
        if there.is_some() && self.shown != there && !self.is_saving {
            let is_mine = there.as_deref() == Some(&*self.text.read(cx).value());
            if self.is_changed(cx) && !is_mine {
                self.is_other = true;
            } else {
                self.shows(cx);
            }
        } else if self.shown == there {
            // (Changed back, it goes over what is there again.)
            self.is_other = false;
        }
        cx.notify();
    }

    fn shows(&mut self, cx: &App) {
        self.shown = self.there(cx);
        self.fills = true;
        self.is_other = false;
    }

    fn fill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.fills) {
            return;
        }
        let words = self.shown.clone().unwrap_or_default();
        self.text
            .update(cx, |text, cx| text.set_value(words, window, cx));
        self.filled = self.text.read(cx).value().to_string();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(over) = self.shown.clone().filter(|_| !self.is_saving) else {
            return;
        };
        (self.is_saving, self.is_saved) = (true, false);
        self.is_other = false;
        let text = self.text.read(cx).value().to_string();
        let sent = text.clone();
        let change = ContextChange::Instructions { text, over };
        self.change(Part::Instructions, change, cx, |this, is_done, cx| {
            this.is_saving = false;
            if is_done {
                // (More may have been written meanwhile, which isn't saved yet.)
                this.shown = Some(sent.clone());
                this.filled = sent;
                this.is_saved = !this.is_changed(cx);
                if this.is_saved {
                    crate::reader::notes(this.saved());
                }
            }
            // Somebody else may have saved others by now.
            this.hears(cx);
        });
    }

    fn saved(&self) -> &'static str {
        if self.filled.trim().is_empty() {
            return "Saved.";
        }
        SAVED
    }

    /// The person saw that they were changed. Theirs go over that, or go.
    fn settle(&mut self, keeps_mine: bool, cx: &mut Context<Self>) {
        self.said = None;
        if keeps_mine {
            self.shown = self.there(cx);
            self.save(cx);
        } else {
            self.shows(cx);
        }
        cx.notify();
    }

    fn change(
        &mut self,
        part: Part,
        change: impl Into<Change>,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, bool, &mut Context<Self>) + 'static,
    ) {
        self.said = None;
        let view = cx.weak_entity();
        self.given.update(cx, |given, cx| {
            given.change(change, cx, move |problem, cx| {
                // (Whoever looks at it is told once the engine's answer is taken in.)
                cx.defer(move |cx| {
                    _ = view.update(cx, |this, cx| {
                        let is_done = problem.is_none();
                        this.said = problem.map(|problem| (part, problem));
                        then(this, is_done, cx);
                        cx.notify();
                    });
                });
            });
        });
        cx.notify();
    }

    fn remove(
        &mut self,
        change: impl Into<Change>,
        back: impl Into<Change>,
        (part, at, name): (Part, usize, SharedString),
        cx: &mut Context<Self>,
    ) {
        let back = back.into();
        self.change(part, change, cx, move |this, is_done, cx| {
            if is_done {
                this.is_removed(part, at, name, back, cx);
            }
        });
    }

    /// It can be had back for a while from now.
    fn is_removed(
        &mut self,
        part: Part,
        at: usize,
        name: SharedString,
        back: Change,
        cx: &mut Context<Self>,
    ) {
        let over = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UNDO).await;
            _ = this.update(cx, |this, cx| {
                this.removed = None;
                cx.notify();
            });
        });
        self.removed = Some(Removed {
            part,
            at,
            name,
            back,
            _over: over,
        });
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        let Some(Removed {
            part,
            at,
            name,
            back,
            _over,
        }) = self.removed.take()
        else {
            return;
        };
        self.change(part, back.clone(), cx, move |this, is_done, cx| {
            // The engine may be away for a moment.
            if !is_done && this.removed.is_none() {
                this.is_removed(part, at, name, back, cx);
            }
        });
    }

    fn act(
        &mut self,
        act: Act,
        (ix, kit): (usize, &Kit),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match (kit.change(act), act) {
            (Some(change), Act::Remove) => {
                let name = kit.look().name.into();
                self.remove(change, kit.back(), (Part::Tools, ix, name), cx);
            }
            (Some(change), _) => self.change(Part::Tools, change, cx, |_, _, _| {}),
            (None, act) => {
                (self.given.clone()).update(cx, |given, cx| given.act(act, kit, window, cx));
            }
        }
    }

    pub fn add_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.weak_entity();
        pick_folder(&self.store, None, window, cx, move |path, cx| {
            let change = FolderChange::Add { path };
            _ = view.update(cx, |this, cx| {
                this.change(Part::Folders, change, cx, |_, _, _| {})
            });
        });
    }
}

const SAVED: &str = "Saved. New chats in this project start with these words.";
/// Over the folders when a skill is added.
pub(crate) const PICK_SKILL: &str = "Pick a skill\u{2019}s folder (the one with SKILL.md in it). Aere copies it, for this project\u{2019}s chats only.";

/// The person picks a folder on the computer the engine is on. Another computer's can't be browsed from here: they type its path.
pub(crate) fn pick_folder(
    store: &Entity<AppStore>,
    asks: Option<&'static str>,
    window: &mut Window,
    cx: &mut App,
    then: impl FnOnce(String, &mut App) + 'static,
) {
    let mut then = Some(then);
    let mut picks = move |path: String, window: &mut Window, cx: &mut App| {
        window.close_dialog(cx);
        if let Some(then) = then.take().filter(|_| !path.is_empty()) {
            then(path, cx);
        }
    };
    if store.read(cx).is_elsewhere() {
        let host = store.read(cx).remote().unwrap_or("this computer");
        let hint = format!("The path of a folder on {host}");
        let path = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        let sub = window.subscribe(&path, cx, move |path, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let path = path.read(cx).value().trim().to_owned();
                picks(path, window, cx);
            }
        });
        let shown = Rc::new((path.clone(), sub));
        window.open_dialog(cx, move |dialog, window, _| {
            dialog
                .centered()
                .w(crate::theme::dialog_width(window, 460.))
                .title(crate::reader::title(asks.unwrap_or("Add Folder")))
                // (The field hears Return, and closes this alone.)
                .on_ok(|_, _, _| false)
                .child(Input::new(&shown.0))
        });
        path.update(cx, |path, cx| path.focus(window, cx));
        return;
    }
    let picker = cx.new(|cx| FolderPicker::for_a_project(store.clone(), asks, window, cx));
    let sub = window.subscribe(&picker, cx, move |_, event, window, cx| {
        let path = match event {
            FolderPickerEvent::Pick(path) => path.to_string_lossy().into_owned(),
            FolderPickerEvent::Close => String::new(),
        };
        picks(path, window, cx);
    });
    let focus = picker.read(cx).focus_handle(cx);
    // It is heard as long as the dialog is there.
    let shown = Rc::new((picker, sub));
    window.open_dialog(cx, move |dialog, window, _| {
        dialog
            .centered()
            .w(crate::theme::dialog_width(window, 620.))
            .p_0()
            .close_button(false)
            .on_ok(|_, _, _| false)
            .child(shown.0.clone())
    });
    focus.focus(window, cx);
}

impl GivenView {
    /// "From your agents", with a switch for each.
    fn agents_own(
        &self,
        context: &ProjectContext,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (items, _) = self.agents.as_ref()?;
        let view = cx.weak_entity();
        let turns = move |item: &Item, is_on: bool, _: &mut Window, cx: &mut App| {
            let parts = item.parts(None);
            _ = view.update(cx, |this, cx| {
                let change = ContextChange::TurnAgents { parts, is_on };
                this.change(Part::Agents, change, cx, |_, _, _| {});
            });
        };
        let off = (&context.agents_off, &context.agents_still[..]);
        let is_away = self.is_away(cx);
        let them = items::from_agents(&self.store, items, off, is_away, turns, p, cx);
        let both = v_flex().w_full().gap(px(8.));
        let both = both.children(self.said_of(Part::Agents, p)).child(them);
        Some(both.into_any_element())
    }

    /// What is said of a part of it.
    fn said_of(&self, part: Part, p: &Palette) -> Option<AnyElement> {
        let (_, said) = self.said.as_ref().filter(|(of, _)| *of == part)?;
        let said = div()
            .debug_selector(|| "why not".into())
            .text_size(px(12.5))
            .text_color(p.danger)
            .child(said.clone());
        Some(said.into_any_element())
    }

    fn instructions(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let is_changed = self.is_changed(cx);
        let named = |name: &'static str, button: Button| {
            let button = button.debug_selector(move || name.into());
            button.cursor_pointer().small()
        };
        let save = (is_changed && !self.is_other).then(|| {
            named(
                "save instructions",
                buttons::main("save-instructions").on_row(),
            )
            .label("Save")
            .disabled(self.is_saving)
            .on_click(cx.listener(|this, _, _, cx| this.save(cx)))
        });
        let other = self.is_other.then(|| {
            h_flex()
                .gap_2()
                .items_center()
                .text_size(px(12.5))
                .child(
                    div()
                        .flex_1()
                        .text_color(p.danger)
                        .child("They were changed meanwhile"),
                )
                .child(
                    named(
                        "keep my instructions",
                        buttons::soft("keep-instructions").on_row(),
                    )
                    .label("Save Mine")
                    .on_click(cx.listener(|this, _, _, cx| this.settle(true, cx))),
                )
                .child(
                    named(
                        "take their instructions",
                        buttons::soft("take-instructions").on_row(),
                    )
                    .label("Show the New Ones")
                    .on_click(cx.listener(|this, _, _, cx| this.settle(false, cx))),
                )
        });
        let count = self.text.read(cx).value().chars().count();
        let count = div()
            .flex_1()
            .pl(px(2.))
            .text_size(px(12.))
            .text_color(match count > MAX_INSTRUCTIONS {
                true => p.danger,
                false => p.muted_foreground,
            })
            .child(format!(
                "{} of {}",
                grouped(count),
                grouped(MAX_INSTRUCTIONS)
            ));
        let text = div()
            .debug_selector(|| "instructions text".into())
            // (Return alone is a new line, and the field makes one of any.)
            .capture_action(cx.listener(|this, enter: &Enter, _, cx| {
                if enter.secondary {
                    cx.stop_propagation();
                    if this.is_changed(cx) && !this.is_other && !this.is_saving {
                        this.save(cx);
                    }
                }
            }));
        let body = v_flex()
            .px(px(12.))
            .pt(px(12.))
            .pb(px(8.))
            .gap(px(6.))
            .child(
                crate::reader::lets_tab_go(text).child(
                    Textarea::new(&self.text)
                        .aria_label("Instructions")
                        .h(px(176.))
                        .disabled(self.is_away(cx)),
                ),
            )
            .children(self.said_of(Part::Instructions, p))
            .children(self.is_saved.then(|| {
                let said = div().text_size(px(12.5)).text_color(p.muted_foreground);
                let words = self.saved();
                said.child(div().child(words).when(words == SAVED, |it| {
                    it.debug_selector(|| "new chats start with these".into())
                }))
                .debug_selector(|| "instructions are saved".into())
            }))
            .children(other)
            .child(
                h_flex()
                    .h(px(30.))
                    .items_center()
                    .child(count)
                    .children(save),
            );
        block("Instructions", vec![body.into_any_element()], p)
    }

    /// Tools and skills, or folders, on a sheet of their own.
    fn list<const N: usize>(
        &self,
        title: &'static str,
        parts: [(Part, Vec<AnyElement>); N],
        none: &'static str,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (mut said, mut rows) = (Vec::new(), Vec::new());
        for (part, of_it) in parts {
            said.extend(self.said_of(part, p));
            rows.extend(self.rows(part, of_it, p, cx));
        }
        if rows.is_empty() {
            rows.push(nothing(none, p));
        }
        v_flex()
            .w_full()
            .gap(px(8.))
            .children(said)
            .child(block(title, rows, p))
            .into_any_element()
    }

    /// The rows of a list, with the one that was removed last where it was.
    fn rows(
        &self,
        part: Part,
        mut rows: Vec<AnyElement>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if let Some(Removed { at, name, .. }) = self.removed.as_ref().filter(|r| r.part == part) {
            let undo = buttons::bare("undo-removal").low();
            #[cfg(all(test, feature = "test-support"))]
            let undo = undo.debug_selector(|| "undo removal".into());
            let at = rows.len().min(*at);
            let row = line()
                .text_sm()
                .text_color(p.muted_foreground)
                .child(div().min_w_0().truncate().child(format!("Removed {name}")))
                .child(
                    undo.label("Undo")
                        .on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
                );
            rows.insert(at, row.into_any_element());
        }
        rows
    }

    /// A plugin, or a tool of the person's own.
    fn kit(&self, ix: usize, kit: &Rc<Kit>, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let look = kit.look();
        let is_checking = self.given.read(cx).checking.contains(kit.id());
        let picture = kit.picture((&self.store, &self.project), 32., p, cx);
        let at = At::of(&self.project, self.store.read(cx));
        let line_of_it = match is_checking {
            true => "Checking…".into(),
            false => look.line,
        };
        let is_bad = look.is_bad && !is_checking;
        let acts = |act: Act| {
            let kit = kit.clone();
            cx.listener(move |this, _: &gpui_kit::ClickEvent, window, cx| {
                this.act(act, (ix, &kit), window, cx);
            })
        };
        let button = |id: &'static str, words: &'static str, act: Act| {
            buttons::soft((id, ix))
                .on_row()
                .label(words)
                .on_click(acts(act))
        };
        // (Its page answers to the computer the engine is on.)
        let sign_in = match look.sign_in {
            SignIn::Waiting => Some(button("stop-sign-in", "Cancel", Act::StopSignIn)),
            state if state.is_wanted() && !at.is_elsewhere => {
                Some(button("sign-in", "Sign In", Act::SignIn))
            }
            _ => None,
        };
        let switched = kit.clone();
        let switch = Switch::new(("tool", ix))
            .accessibility_label(format!("{}, on", look.name))
            .cursor_pointer()
            .small()
            .checked(kit.is_on())
            .on_click(cx.listener(move |this, is_on: &bool, window, cx| {
                this.act(Act::Turn(*is_on), (ix, &switched), window, cx);
            }));
        let switch = div().child(switch);
        let more = buttons::glyph(("tool-options", ix));
        #[cfg(all(test, feature = "test-support"))]
        let (switch, more, sign_in) = {
            let words = |what: &str| format!("{what} {}", look.name);
            let (turn, options, signs) = (words("turn"), words("options"), words("sign in"));
            (
                switch.debug_selector(move || turn),
                more.debug_selector(move || options),
                sign_in.map(|button| button.debug_selector(move || signs)),
            )
        };
        let (view, of) = (cx.weak_entity(), kit.clone());
        let more = more
            .icon(IconName::ChevronDown)
            .xsmall()
            .tip("Options")
            .accessibility_label(format!("{}, its menu", look.name))
            .dropdown_menu(move |menu, _, _| {
                let (view, kit) = (view.clone(), of.clone());
                of.menu(menu, at, move |act, window, cx| {
                    _ = view.update(cx, |this, cx| this.act(act, (ix, &kit), window, cx));
                })
            });
        line()
            .child(picture)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(called(look.name))
                    .child(
                        div()
                            .text_sm()
                            .text_color(if is_bad { p.danger } else { p.muted_foreground })
                            .child(line_of_it),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_sm()
                            .text_color(p.muted_foreground)
                            .child(look.detail),
                    ),
            )
            .when(!at.is_away, |d| d.children(sign_in).child(switch))
            .child(more)
            .into_any_element()
    }

    fn skill(
        &self,
        ix: usize,
        skill: &ProjectSkill,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name: SharedString =
            crate::command_text::words_on_a_line(&skill.name, NAME_CHARACTERS).into();
        let under = match &skill.problem {
            Some(problem) => (div().text_color(p.danger)).child(
                crate::command_text::words_on_a_line(problem, WORDS_CHARACTERS),
            ),
            None => div().text_color(p.muted_foreground).truncate().child(
                crate::command_text::words_on_a_line(&skill.description, WORDS_CHARACTERS),
            ),
        };
        let whose = div()
            .text_xs()
            .text_color(p.muted_foreground)
            .child(whose(skill))
            .debug_selector(|| format!("whose {name}: {}", self::whose(skill)));
        let at = At::of(&self.project, self.store.read(cx));
        let turns = skill.id.clone();
        let switch = Switch::new(("skill", ix))
            .accessibility_label(format!("{name}, on"))
            .cursor_pointer()
            .small()
            .checked(skill.is_on)
            .on_click(cx.listener(move |this, is_on: &bool, _, cx| {
                let change = ContextChange::TurnSkill {
                    id: turns.clone(),
                    is_on: *is_on,
                };
                this.change(Part::Skills, change, cx, |_, _, _| {});
            }));
        let switch = div().child(switch);
        let more = buttons::glyph(("skill-options", ix));
        #[cfg(all(test, feature = "test-support"))]
        let (switch, more) = {
            let (turn, options) = (format!("turn {name}"), format!("options {name}"));
            (
                switch.debug_selector(move || turn),
                more.debug_selector(move || options),
            )
        };
        let (view, of, said) = (cx.weak_entity(), skill.clone(), name.clone());
        let its_menu = format!("{name}, its menu");
        line()
            .child(drawing(IconName::BookOpen, 32., p))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(called(name))
                    .child(under.text_sm())
                    .child(whose),
            )
            .when(!at.is_away, |d| d.child(switch))
            .child(
                more.icon(IconName::ChevronDown)
                    .xsmall()
                    .tip("Options")
                    .accessibility_label(its_menu)
                    .dropdown_menu(move |menu, _, _| {
                        let (view, said) = (view.clone(), said.clone());
                        skill_menu(menu, &of, at, move |change, back, cx| {
                            _ = view.update(cx, |this, cx| match back {
                                Some(back) => {
                                    this.remove(change, back, (Part::Skills, ix, said.clone()), cx);
                                }
                                None => this.change(Part::Skills, change, cx, |_, _, _| {}),
                            });
                        })
                    }),
            )
            .into_any_element()
    }

    /// The project was put away: what it has can be read.
    fn is_away(&self, cx: &App) -> bool {
        let project = self.store.read(cx).project(&self.project);
        project.is_some_and(|project| project.is_archived)
    }

    fn act_on_folder(
        &mut self,
        act: folders::Act,
        (ix, folder): (usize, &WorkFolder),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = folder.path.clone();
        match act {
            folders::Act::Show => cx.reveal_path(&PathBuf::from(path)),
            folders::Act::Locate => {
                let view = cx.weak_entity();
                pick_folder(&self.store, Some(LOCATE), window, cx, move |now, cx| {
                    let change = FolderChange::Locate { path, now };
                    _ = view.update(cx, |this, cx| {
                        this.change(Part::Folders, change, cx, |_, _, _| {});
                    });
                });
            }
            folders::Act::Copies(own_copy) => {
                let change = FolderChange::Copies { path, own_copy };
                self.change(Part::Folders, change, cx, |_, _, _| {});
            }
            folders::Act::Remove => {
                let back = FolderChange::PutBack {
                    folder: folder.clone(),
                    at: ix,
                };
                let name = folder_name(&path).into();
                let change = FolderChange::Remove { path };
                self.remove(change, back, (Part::Folders, ix, name), cx);
            }
        }
    }

    fn folder(
        &self,
        ix: usize,
        folder: &WorkFolder,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let folder = &self.store.read(cx).as_found(folder);
        let name: SharedString = folder_name(&folder.path).into();
        let place = Place::of(&folder.path, self.store.read(cx));
        let path = crate::command_text::words_on_a_line(&folder.path, WORDS_CHARACTERS);
        let path: SharedString = path.into();
        let (view, of) = (cx.weak_entity(), folder.clone());
        let acts: folders::Acts = Rc::new(move |act, window, cx| {
            _ = view.update(cx, |this, cx| {
                this.act_on_folder(act, (ix, &of), window, cx);
            });
        });
        let named = |what: &str, button: Button| {
            #[cfg(all(test, feature = "test-support"))]
            let button = {
                let words = format!("{what} {name}");
                button.debug_selector(move || words)
            };
            #[cfg(not(all(test, feature = "test-support")))]
            let _ = what;
            button.cursor_pointer()
        };
        let small = |words: SharedString| {
            let words = div().truncate().child(words);
            words
                .text_ellipsis_middle()
                .text_size(px(13.))
                .line_height(px(18.))
                .text_color(p.muted_foreground)
        };
        let mode = (folder.is_git && !place.is_missing).then(|| {
            let (of, acts) = (folder.clone(), acts.clone());
            named("work in", buttons::pop_up(("folder-copies", ix)))
                .label(folders::copies(folder.own_copy))
                .dropdown_menu(move |menu, _, _| folders::copies_menu(menu, &of, &acts))
        });
        let locate = place.is_missing.then(|| {
            let acts = acts.clone();
            let words = div()
                .id(("locate-folder", ix))
                .flex_none()
                .text_size(px(11.5))
                .line_height(px(18.))
                .text_color(p.warning)
                .cursor_pointer()
                .hover(|d| d.underline())
                .says(format!("Locate {name}"))
                .child("Locate…")
                .claims_press()
                .on_click(move |_, window, cx| {
                    // (The row does the same.)
                    cx.stop_propagation();
                    acts(folders::Act::Locate, window, cx);
                });
            #[cfg(all(test, feature = "test-support"))]
            let words = {
                let name = name.clone();
                words.debug_selector(move || format!("locate {name}"))
            };
            words
        });
        let under = match place.is_missing {
            true => Some(small(folders::MISSING.into()).text_color(p.warning)),
            false if mode.is_none() => Some(small(folders::SHARED.into())),
            false => None,
        };
        let under = under.map(|words| {
            let words = words.flex_1().min_w_0();
            h_flex().gap(px(6.)).child(words).children(locate)
        });
        let (of, on) = (folder.clone(), acts.clone());
        let options = named("options", buttons::glyph(("folder-options", ix)))
            .icon(IconName::ChevronDown)
            .xsmall()
            .tip("Folder options")
            .dropdown_menu(move |menu, _, _| folders::menu(menu, &of, place, &on));
        let opens = place.opens();
        let (of, on) = (folder.clone(), acts.clone());
        let full = path.clone();
        let row = line().id(("project-folder", ix));
        #[cfg(all(test, feature = "test-support"))]
        let row = {
            let words = format!("work folder {name}");
            row.debug_selector(move || words)
        };
        let icon = Icon::new(IconName::Folder).size(px(18.)).flex_none();
        row.child(icon.when(place.is_missing, |icon| icon.text_color(p.warning)))
            .child(
                // (Over the whole row it would cover the menu at its end.)
                v_flex()
                    .id("words")
                    .flex_1()
                    .min_w_0()
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(full.clone()).build(window, cx)
                    })
                    .child(
                        div()
                            .truncate()
                            .text_ellipsis_middle()
                            .text_size(px(15.))
                            .line_height(px(21.))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .child(name.clone()),
                    )
                    .child(small(parent_of(&folder.path).into()))
                    .children(under),
            )
            .children(mode)
            .child(options)
            .when_some(opens, |d, act| {
                d.cursor_pointer()
                    .says(name.clone())
                    .rounded(px(8.))
                    .hover(|d| d.bg(p.hover))
                    .on_click(move |_, window, cx| acts(act, window, cx))
            })
            .context_menu(move |menu, _, _| folders::menu(menu, &of, place, &on))
            .into_any_element()
    }
}

/// The folder it is in.
fn parent_of(path: &str) -> String {
    let path = path.trim_end_matches(['/', '\\']);
    let parent = path.strip_suffix(last_part(path)).unwrap_or(path);
    let parent = match parent.trim_end_matches(['/', '\\']) {
        "" => "/",
        parent => parent,
    };
    let parent = crate::workspace::tilde_path_str(parent);
    crate::command_text::words_on_a_line(&parent, WORDS_CHARACTERS)
}

/// The text of a skill, in the program the person has for such files.
pub(crate) fn open_skill(skill: &ProjectSkill, cx: &mut App) {
    cx.open_with_system(&PathBuf::from(&skill.path).join("SKILL.md"));
}

/// The menu of a skill, in a list or on its picture. `changes`: with what brings it back, when it takes the skill out.
pub(crate) fn skill_menu(
    menu: PopupMenu,
    skill: &ProjectSkill,
    at: At,
    changes: impl Fn(ContextChange, Option<ContextChange>, &mut App) + 'static,
) -> PopupMenu {
    let changes = Rc::new(changes);
    let id = || skill.id.clone();
    let item = |words: &'static str, icon, change: ContextChange, back: Option<ContextChange>| {
        let changes = changes.clone();
        let item = PopupMenuItem::new(words).icon(icon);
        item.on_click(move |_, _, cx| changes(change.clone(), back.clone(), cx))
    };
    let menu = match at.is_elsewhere {
        true => menu,
        false => {
            let (opens, path) = (skill.clone(), PathBuf::from(&skill.path));
            let open = PopupMenuItem::new("Open").icon(IconName::FileText);
            let show =
                PopupMenuItem::new(crate::workspace::projects::SHOW_IN).icon(IconName::FolderOpen);
            menu.item(open.on_click(move |_, _, cx| open_skill(&opens, cx)))
                .item(show.on_click(move |_, _, cx| cx.reveal_path(&path)))
        }
    };
    let turn = ContextChange::TurnSkill {
        id: id(),
        is_on: !skill.is_on,
    };
    let words = if skill.is_on { "Turn Off" } else { "Turn On" };
    let (gone, back) = (
        ContextChange::RemoveSkill { id: id() },
        ContextChange::RestoreSkill { id: id() },
    );
    let menu = match at.is_away {
        true => menu,
        false => menu.item(item(words, IconName::Power, turn, None)),
    };
    menu.separator().item(item(
        "Remove from Project",
        IconName::Trash,
        gone,
        Some(back),
    ))
}

/// Who loads the skill.
pub(crate) fn whose(skill: &ProjectSkill) -> String {
    // Adding it here doesn't take it out of an agent's own skills, and then it isn't this project's only.
    let names = skill.also_in.iter().map(crate::workspace::harness_name);
    let names: Vec<_> = names.map(str::to_owned).collect();
    match (&names[..], skill.is_on) {
        ([], true) => "This project only".into(),
        ([], false) => "Off \u{b7} chats don\u{2019}t load it".into(),
        (names, is_on) => {
            let off = if is_on { "" } else { "Off \u{b7} " };
            let has = if names.len() == 1 { "has" } else { "have" };
            let names = crate::workspace::deleting::words::all_of(names);
            format!("{off}{names} {has} it in every chat anyway")
        }
    }
}

fn said_on_a_line(problem: &str) -> String {
    crate::command_text::words_on_a_line(problem, WORDS_CHARACTERS)
}

/// What something in a list is called.
pub(crate) fn called(name: impl IntoElement) -> gpui_kit::Div {
    div().truncate().font_weight(FontWeight::MEDIUM).child(name)
}

pub(crate) fn line() -> gpui_kit::Div {
    h_flex()
        .py(px(10.))
        .px(px(13.))
        .gap(px(10.))
        .items_center()
        .claims_press()
}

/// "4,000"
fn grouped(count: usize) -> String {
    let digits = count.to_string();
    let from_the_end = |ix: usize| digits.len() - ix;
    let digits = digits.char_indices().flat_map(|(ix, digit)| {
        let comma = ix > 0 && from_the_end(ix).is_multiple_of(3);
        comma.then_some(',').into_iter().chain([digit])
    });
    digits.collect()
}

/// What stands for something that has no picture of its own: a tool, a skill.
pub(crate) fn drawing(icon: IconName, side: f32, p: &Palette) -> gpui_kit::Div {
    let icon = Icon::new(icon).size(px(side * 0.5));
    tile(side, p)
        .border_color(gpui_kit::transparent_black())
        .bg(p.muted)
        .text_color(p.foreground)
        .child(icon)
}

/// What a picture is on. White on a dark window too: many are black.
pub(crate) fn tile(side: f32, p: &Palette) -> gpui_kit::Div {
    div()
        .flex_none()
        .size(px(side))
        .rounded(px(side * 0.24))
        .border_1()
        .border_color(p.border)
        .bg(gpui_kit::white())
        .text_color(gpui_kit::black())
        .flex()
        .items_center()
        .justify_center()
}

/// The last part of a path, whichever system it is from.
pub(crate) fn last_part(path: &str) -> &str {
    let last = path
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next();
    last.filter(|last| !last.is_empty()).unwrap_or(path)
}

pub(crate) fn folder_name(path: &str) -> String {
    crate::command_text::words_on_a_line(last_part(path), NAME_CHARACTERS)
}

impl Render for GivenView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        self.fill(window, cx);
        let place = v_flex().key_context(super::KEY_CONTEXT);
        let given = self.given.read(cx);
        let (context, kit) = (given.context.clone(), given.kit.clone());
        let place = place.gap(px(12.)).children(given.said().map(|said| {
            let said = div().text_size(px(12.5)).text_color(p.danger).child(said);
            said.debug_selector(|| "what is wrong with it".into())
        }));
        if self.part == Part::Folders {
            let project = self.store.read(cx).project(&self.project);
            let folders = project.map_or_else(Vec::new, |project| project.folders.clone());
            let folders = folders.iter().enumerate();
            let folders = folders.map(|(ix, folder)| self.folder(ix, folder, &p, cx));
            let folders = [(Part::Folders, folders.collect())];
            return place.child(self.list("", folders, "No folders yet.", &p, cx));
        }
        let Some(context) = context else {
            return place;
        };
        place.child(match self.part {
            Part::Instructions => self.instructions(&p, cx),
            Part::Tools | Part::Skills | Part::Agents | Part::Folders => {
                let tools = kit.iter().enumerate();
                let tools = tools.map(|(ix, kit)| self.kit(ix, kit, &p, cx));
                let tools = tools.collect();
                let skills = context.skills.iter().enumerate();
                let skills = skills.map(|(ix, skill)| self.skill(ix, skill, &p, cx));
                let skills = skills.collect();
                let rows = [(Part::Tools, tools), (Part::Skills, skills)];
                let none = "No tools or skills yet.";
                let own = self.list("Only in this project", rows, none, &p, cx);
                let agents = self.agents_own(&context, &p, cx);
                let both = v_flex().gap(px(18.)).child(own);
                both.children(agents).into_any_element()
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn big_numbers_are_grouped() {
        for (count, words) in [
            (0, "0"),
            (999, "999"),
            (4_000, "4,000"),
            (1_234_567, "1,234,567"),
        ] {
            assert_eq!(grouped(count), words);
        }
    }

    #[test]
    fn a_folder_is_called_by_its_last_part() {
        for (path, name) in [
            ("/home/me/garden", "garden"),
            ("/home/me/garden/", "garden"),
            (r"C:\work\garden", "garden"),
            ("/", "/"),
        ] {
            assert_eq!(folder_name(path), name);
        }
    }
}
