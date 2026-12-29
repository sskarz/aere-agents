// Changed for Aere Agents: new here.
//! What the person gives a project for its agents: words for every chat, skills, and folders beside its own. [`Given`] is what the engine has of it,
//! for whoever shows it; [`GivenView`] is where the person changes it, a part on each page of the project's settings.

use super::plugins::{self, Kit};
use super::tools::{self, Act};
use super::{Asking, plugin_pictures, went_away};
use crate::folder_picker::{FolderPicker, FolderPickerEvent};
use crate::press::ClaimsPress as _;
use crate::settings::project_card::{block, nothing};
use crate::store::{AppStore, StoreEvent, request_in};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Enter, Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FontWeight, Global, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription, Task, Window,
    div, prelude::FluentBuilder as _, px,
};
use loft_protocol::{
    ContextChange, ErrorBody, MAX_INSTRUCTIONS, ProjectContext, ProjectFolder, ProjectId,
    ProjectSkill, Request, Response,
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
const EXAMPLE: &str = "Like: Keep posts short and friendly. Show me a draft before you post.";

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

    /// What is wrong: with asking for it, or with a part of it.
    pub fn said(&self) -> Option<String> {
        let of_it = self.context.iter().find_map(|has| has.problem.as_deref());
        self.problem.as_deref().or(of_it).map(said_on_a_line)
    }

    /// `then` hears what the engine says against it, if anything.
    pub fn change(
        &mut self,
        change: ContextChange,
        cx: &mut Context<Self>,
        then: impl FnOnce(Option<SharedString>, &mut App) + 'static,
    ) {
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
    back: ContextChange,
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
        change: ContextChange,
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
        change: ContextChange,
        back: ContextChange,
        (part, at, name): (Part, usize, SharedString),
        cx: &mut Context<Self>,
    ) {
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
        back: ContextChange,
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
        pick_folder(&self.store, window, cx, move |path, cx| {
            let change = ContextChange::AddFolder { path };
            _ = view.update(cx, |this, cx| {
                this.change(Part::Folders, change, cx, |_, _, _| {})
            });
        });
    }
}

/// The person picks a folder on the computer the engine is on. Another computer's can't be browsed from here: they type its path.
pub(crate) fn pick_folder(
    store: &Entity<AppStore>,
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
                .title("Add Folder")
                .child(Input::new(&shown.0))
        });
        path.update(cx, |path, cx| path.focus(window, cx));
        return;
    }
    let picker = cx.new(|cx| FolderPicker::for_a_project(store.clone(), window, cx));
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
            .child(text.child(Textarea::new(&self.text).h(px(176.))))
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

    /// A plugin, or a tool of the person's own.
    fn kit(&self, ix: usize, kit: &Rc<Kit>, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let look = kit.look();
        let is_checking = self.given.read(cx).checking.contains(kit.id());
        let picture = kit.picture((&self.store, &self.project), 32., p, cx);
        let is_elsewhere = self.store.read(cx).is_elsewhere();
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
        let switched = kit.clone();
        let switch = Switch::new(("tool", ix))
            .cursor_pointer()
            .small()
            .checked(kit.is_on())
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
        let (view, of) = (cx.weak_entity(), kit.clone());
        let more = more
            .cursor_pointer()
            .icon(IconName::ChevronDown)
            .ghost()
            .xsmall()
            .tooltip("Options")
            .dropdown_menu(move |menu, _, _| {
                let (view, kit) = (view.clone(), of.clone());
                of.menu(menu, is_elsewhere, move |act, window, cx| {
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
            .children(sign_in)
            .child(switch)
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
        let is_elsewhere = self.store.read(cx).is_elsewhere();
        let turns = skill.id.clone();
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
        let more = Button::new(("skill-options", ix));
        #[cfg(all(test, feature = "test-support"))]
        let (switch, more) = {
            let (turn, options) = (format!("turn {name}"), format!("options {name}"));
            (
                switch.debug_selector(move || turn),
                more.debug_selector(move || options),
            )
        };
        let (view, of, said) = (cx.weak_entity(), skill.clone(), name.clone());
        line()
            .child(drawing(IconName::BookOpen, 32., p))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(called(name))
                    .child(under.text_sm()),
            )
            .child(switch)
            .child(
                more.cursor_pointer()
                    .icon(IconName::ChevronDown)
                    .ghost()
                    .xsmall()
                    .tooltip("Options")
                    .dropdown_menu(move |menu, _, _| {
                        let (view, said) = (view.clone(), said.clone());
                        skill_menu(menu, &of, is_elsewhere, move |change, back, cx| {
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

    fn folder(
        &self,
        ix: usize,
        folder: &ProjectFolder,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name: SharedString = folder_name(&folder.path).into();
        let place = crate::workspace::tilde_path_str(&folder.path);
        let place = crate::command_text::words_on_a_line(&place, WORDS_CHARACTERS);
        let more = Button::new(("folder-options", ix));
        #[cfg(all(test, feature = "test-support"))]
        let more = {
            let name = name.clone();
            more.debug_selector(move || format!("options {name}"))
        };
        let (view, path, said) = (cx.weak_entity(), folder.path.clone(), name.clone());
        let is_here = folder.is_there && !self.store.read(cx).is_elsewhere();
        line()
            .child(Icon::new(IconName::Folder).size(px(18.)).flex_none())
            .child(
                v_flex().flex_1().min_w_0().child(called(name)).child(
                    div()
                        .truncate()
                        .text_sm()
                        .text_color(p.muted_foreground)
                        .child(place),
                ),
            )
            .when(!folder.is_there, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_sm()
                        .text_color(p.danger)
                        .child("Not there"),
                )
            })
            .child(
                more.cursor_pointer()
                    .icon(IconName::ChevronDown)
                    .ghost()
                    .xsmall()
                    .tooltip("Options")
                    .dropdown_menu(move |menu, _, _| {
                        let (view, path, said) = (view.clone(), path.clone(), said.clone());
                        let shown = PathBuf::from(&path);
                        let show = PopupMenuItem::new(crate::workspace::projects::SHOW_IN)
                            .icon(IconName::FolderOpen)
                            .on_click(move |_, _, cx| cx.reveal_path(&shown));
                        let remove = PopupMenuItem::new("Remove from Project")
                            .icon(IconName::Trash)
                            .on_click(move |_, _, cx| {
                                let change = ContextChange::RemoveFolder { path: path.clone() };
                                let back = ContextChange::RestoreFolder { path: path.clone() };
                                let place = (Part::Folders, ix, said.clone());
                                _ = view.update(cx, |this, cx| {
                                    this.remove(change, back, place, cx);
                                });
                            });
                        match is_here {
                            true => menu.item(show).separator().item(remove),
                            false => menu.item(remove),
                        }
                    }),
            )
            .into_any_element()
    }
}

/// The text of a skill, in the program the person has for such files.
pub(crate) fn open_skill(skill: &ProjectSkill, cx: &mut App) {
    cx.open_with_system(&PathBuf::from(&skill.path).join("SKILL.md"));
}

/// The menu of a skill, in a list or on its picture. `changes`: with what brings it back, when it takes the skill out.
pub(crate) fn skill_menu(
    menu: PopupMenu,
    skill: &ProjectSkill,
    is_elsewhere: bool,
    changes: impl Fn(ContextChange, Option<ContextChange>, &mut App) + 'static,
) -> PopupMenu {
    let changes = Rc::new(changes);
    let id = || skill.id.clone();
    let item = |words: &'static str, icon, change: ContextChange, back: Option<ContextChange>| {
        let changes = changes.clone();
        let item = PopupMenuItem::new(words).icon(icon);
        item.on_click(move |_, _, cx| changes(change.clone(), back.clone(), cx))
    };
    let menu = match is_elsewhere {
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
    menu.item(item(words, IconName::Power, turn, None))
        .separator()
        .item(item(
            "Remove from Project",
            IconName::Trash,
            gone,
            Some(back),
        ))
}

fn said_on_a_line(problem: &str) -> String {
    crate::command_text::words_on_a_line(problem, WORDS_CHARACTERS)
}

/// What something in a list is called.
fn called(name: impl IntoElement) -> gpui_kit::Div {
    div().truncate().font_weight(FontWeight::MEDIUM).child(name)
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
        let Some(context) = context else {
            return place;
        };
        place.child(match self.part {
            Part::Instructions => self.instructions(&p, cx),
            Part::Tools | Part::Skills => {
                let tools = kit.iter().enumerate();
                let tools = tools.map(|(ix, kit)| self.kit(ix, kit, &p, cx));
                let tools = tools.collect();
                let skills = context.skills.iter().enumerate();
                let skills = skills.map(|(ix, skill)| self.skill(ix, skill, &p, cx));
                let skills = skills.collect();
                let rows = [(Part::Tools, tools), (Part::Skills, skills)];
                let none = "No tools or skills yet.";
                self.list("Only in this project", rows, none, &p, cx)
            }
            Part::Folders => {
                let folders = context.folders.iter().enumerate();
                let folders = folders.map(|(ix, folder)| self.folder(ix, folder, &p, cx));
                let folders = [(Part::Folders, folders.collect())];
                self.list("", folders, "No folders yet.", &p, cx)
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
