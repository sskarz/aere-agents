// Changed for Aere Agents: new here.
//! What the person gives a project for its agents: words for every chat, tools, skills, and the folders they work in. [`Given`] is what the engine
//! has of it, for whoever shows it; [`GivenView`] is where the person changes it, a part on each page of the project's settings.

use super::folders::{self, Place};
use super::tools::{self, Act};
use super::{Asking, went_away};
use crate::folder_picker::{FolderPicker, FolderPickerEvent};
use crate::press::ClaimsPress as _;
use crate::settings::project_card::{block, nothing};
use crate::store::work_folders::FolderChange;
use crate::store::{AppStore, StoreEvent, request_in};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Enter, Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, Global, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, Window, div, prelude::FluentBuilder as _, px,
};
use loft_protocol::{
    ContextChange, ErrorBody, MAX_INSTRUCTIONS, ProjectContext, ProjectId, ProjectSkill,
    ProjectTool, Request, Response, WorkFolder,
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
    pub problem: Option<SharedString>,
    asking: Asking,
    /// So many changes were made here. What was asked before one is old.
    changes: u64,
    /// The tools that are being tried.
    pub checking: HashSet<String>,
    was_connected: bool,
    _subs: [Subscription; 2],
}

impl Given {
    pub fn new(store: Entity<AppStore>, project: ProjectId, cx: &mut Context<Self>) -> Self {
        let subs = [
            cx.subscribe(&store, |this, _, event, cx| {
                if let StoreEvent::ProjectContextChanged { project_id } = event
                    && *project_id == this.project
                {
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
                self.context = Some(context);
            }
            Ok(_) => return,
            // It asks again by itself when the engine is back.
            Err(err) if went_away(&self.store, &err, cx) => return,
            Err(err) => self.problem = Some(err.message.into()),
        }
        cx.notify();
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

    /// What can be done with a tool, but for what changes the project.
    pub fn act(
        &mut self,
        act: Act,
        tool: &ProjectTool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (store, project) = (&self.store, &self.project);
        match act {
            Act::Edit => tools::open_card(store, project, Some(tool), window, cx),
            Act::SignIn => tools::sign_in(store, project, &tool.id, &tool.name, cx),
            Act::StopSignIn => tools::stop_sign_in(store, project, &tool.id, cx),
            Act::Check if self.checking.insert(tool.id.clone()) => {
                let (this, id) = (cx.weak_entity(), tool.id.clone());
                tools::check(store, project, tool, cx, move |cx| {
                    _ = this.update(cx, |this, cx| {
                        this.checking.remove(&id);
                        cx.notify();
                    });
                });
                cx.notify();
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
    /// The one removed last, while it can be had back.
    removed: Option<Removed>,
    _subs: [Subscription; 3],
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
        let subs = [
            cx.observe(&given, |this, _, cx| this.hears(cx)),
            cx.subscribe(&text, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.said = None;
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
            removed: None,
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
        cx.notify();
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
        self.is_saving = true;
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
            }
            // Somebody else may have saved others by now.
            this.hears(cx);
        });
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
        (ix, tool): (usize, &ProjectTool),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = tool.id.clone();
        match act {
            Act::Turn(is_on) => {
                let change = ContextChange::TurnTool { id, is_on };
                self.change(Part::Tools, change, cx, |_, _, _| {});
            }
            Act::SignOut => {
                let change = ContextChange::SignOutOfTool { id };
                self.change(Part::Tools, change, cx, |_, _, _| {});
            }
            Act::Remove => {
                let change = ContextChange::RemoveTool { id: id.clone() };
                let back = ContextChange::RestoreTool { id };
                let name = tools::Look::of(tool).name.into();
                self.remove(change, back, (Part::Tools, ix, name), cx);
            }
            act => (self.given.clone()).update(cx, |given, cx| given.act(act, tool, window, cx)),
        }
    }

    pub fn add(&mut self, part: Part, window: &mut Window, cx: &mut Context<Self>) {
        if part == Part::Tools {
            tools::open_card(&self.store, &self.project, None, window, cx);
            return;
        }
        let view = cx.weak_entity();
        pick_folder(&self.store, None, window, cx, move |path, cx| {
            let change = match part {
                Part::Skills => Change::from(ContextChange::AddSkill { path }),
                _ => FolderChange::Add { path }.into(),
            };
            _ = view.update(cx, |this, cx| this.change(part, change, cx, |_, _, _| {}));
        });
    }
}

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
                .title(asks.unwrap_or("Add Folder"))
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
            named("save instructions", Button::new("save-instructions"))
                .label("Save")
                .primary()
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
                    named("keep my instructions", Button::new("keep-instructions"))
                        .outline()
                        .label("Save Mine")
                        .on_click(cx.listener(|this, _, _, cx| this.settle(true, cx))),
                )
                .child(
                    named("take their instructions", Button::new("take-instructions"))
                        .outline()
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
                text.child(
                    Textarea::new(&self.text)
                        .h(px(176.))
                        .disabled(self.is_away(cx)),
                ),
            )
            .children(self.said_of(Part::Instructions, p))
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
            let undo = Button::new("undo-removal");
            #[cfg(all(test, feature = "test-support"))]
            let undo = undo.debug_selector(|| "undo removal".into());
            let at = rows.len().min(*at);
            let row = line()
                .text_sm()
                .text_color(p.muted_foreground)
                .child(div().min_w_0().truncate().child(format!("Removed {name}")))
                .child(
                    undo.cursor_pointer()
                        .label("Undo")
                        .ghost()
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
                );
            rows.insert(at, row.into_any_element());
        }
        rows
    }

    fn tool(
        &self,
        ix: usize,
        tool: &ProjectTool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let look = tools::Look::of(tool);
        let is_checking = self.given.read(cx).checking.contains(&tool.id);
        let is_elsewhere = self.store.read(cx).is_elsewhere();
        let line_of_it = match is_checking {
            true => "Checking…".into(),
            false => look.line,
        };
        let is_bad = look.is_bad && !is_checking;
        let acts = |act: Act| {
            let tool = tool.clone();
            cx.listener(move |this, _: &gpui_kit::ClickEvent, window, cx| {
                this.act(act, (ix, &tool), window, cx);
            })
        };
        let button = |id: &'static str, words: &'static str, act: Act| {
            Button::new((id, ix))
                .cursor_pointer()
                .small()
                .label(words)
                .on_click(acts(act))
        };
        // (Its page answers to the computer the engine is on.)
        let sign_in = match look.sign_in {
            tools::SignIn::Waiting => Some(button("stop-sign-in", "Cancel", Act::StopSignIn)),
            state if state.is_wanted() && !is_elsewhere => {
                Some(button("sign-in", "Sign In", Act::SignIn))
            }
            _ => None,
        };
        let switched = tool.clone();
        let switch = Switch::new(("tool", ix))
            .cursor_pointer()
            .small()
            .checked(tool.is_on)
            .on_click(cx.listener(move |this, is_on: &bool, window, cx| {
                this.act(Act::Turn(*is_on), (ix, &switched), window, cx);
            }));
        let switch = div().child(switch);
        let more = Button::new(("tool-options", ix));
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
        let (view, of) = (cx.weak_entity(), tool.clone());
        let more = more
            .cursor_pointer()
            .icon(IconName::Ellipsis)
            .ghost()
            .xsmall()
            .tooltip("Options")
            .dropdown_menu(move |menu, _, _| {
                let (view, tool) = (view.clone(), of.clone());
                tools::menu(menu, &of, (is_elsewhere, false), move |act, window, cx| {
                    _ = view.update(cx, |this, cx| this.act(act, (ix, &tool), window, cx));
                })
            });
        line()
            .child(tools::plug(32., p))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(look.name))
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
            .when(!self.is_away(cx), |d| {
                d.children(sign_in).child(more).child(switch)
            })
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
        let (id, turns) = (skill.id.clone(), skill.id.clone());
        let path = PathBuf::from(&skill.path);
        let is_here = !self.store.read(cx).is_elsewhere();
        let switch = Switch::new(("skill", ix))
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
        let remove = Button::new(("remove-skill", ix));
        #[cfg(all(test, feature = "test-support"))]
        let (switch, remove) = {
            let (turn, gone) = (format!("turn {name}"), format!("remove {name}"));
            (
                switch.debug_selector(move || turn),
                remove.debug_selector(move || gone),
            )
        };
        let said = name.clone();
        line()
            .child(letter(&name, 32., p))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(name))
                    .child(under.text_sm()),
            )
            .when(is_here, |d| {
                d.child(
                    Button::new(("show-skill", ix))
                        .cursor_pointer()
                        .icon(IconName::FolderOpen)
                        .ghost()
                        .xsmall()
                        .tooltip("Show its files")
                        .on_click(move |_, _, cx| cx.reveal_path(&path)),
                )
            })
            .when(!self.is_away(cx), |d| {
                d.child(
                    remove
                        .cursor_pointer()
                        .icon(IconName::Trash)
                        .ghost()
                        .xsmall()
                        .tooltip("Remove")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let change = ContextChange::RemoveSkill { id: id.clone() };
                            let back = ContextChange::RestoreSkill { id: id.clone() };
                            this.remove(change, back, (Part::Skills, ix, said.clone()), cx);
                        })),
                )
                .child(switch)
            })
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
            named("work in", Button::new(("folder-copies", ix)))
                .small()
                .outline()
                .label(folders::copies(folder.own_copy))
                .dropdown_caret(true)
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
        let options = named("options", Button::new(("folder-options", ix)))
            .icon(IconName::ChevronDown)
            .ghost()
            .xsmall()
            .tooltip("Folder options")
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

fn said_on_a_line(problem: &str) -> String {
    crate::command_text::words_on_a_line(problem, WORDS_CHARACTERS)
}

fn line() -> gpui_kit::Div {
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

/// What stands for something that has no picture. White on a dark window too, as the pictures' tiles are.
pub(crate) fn letter(name: &str, side: f32, p: &Palette) -> gpui_kit::Div {
    let first = name.chars().find(|c| c.is_alphanumeric());
    let first: String = first
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_default();
    tile(side, p).child(crate::ink::title(side * 0.44).child(first))
}

/// What such a picture is on.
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
        let context = given.context.clone();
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
            Part::Tools | Part::Skills | Part::Folders => {
                let tools = context.tools.iter().enumerate();
                let tools = tools.map(|(ix, tool)| self.tool(ix, tool, &p, cx));
                let tools = tools.collect();
                let skills = context.skills.iter().enumerate();
                let skills = skills.map(|(ix, skill)| self.skill(ix, skill, &p, cx));
                let skills = skills.collect();
                let rows = [(Part::Tools, tools), (Part::Skills, skills)];
                let none = "No tools or skills yet.";
                self.list("Only in this project", rows, none, &p, cx)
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
