// Changed for Aere Agents.
//! The four choices in the message box: the agent, its model, what it may do without asking, and how hard it thinks. Each is a plain word
//! that opens its own small list; where the box is narrow the words get shorter, one after the other ([`plan`]).
//!
//! Keys in a list: ↑/↓ go through it, ⏎ picks, esc closes. A long list of models is searched by typing.

use crate::ink;
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::store::AppStore;
use crate::theme::{self, Palette};
use crate::workspace::Slide;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable as _,
    FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};
use loft_config::SettingValue;
use loft_protocol::{
    HarnessId, ModeInfo, ModelInfo, Pay, PermissionMode, Request, ThreadId, mode_of, picked_mode,
};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;
use web_time::Instant;

pub enum PickerEvent {
    Close,
}

/// Which of the four lists.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Menu {
    Agent,
    Model,
    Permissions,
    Thinking,
}

impl Menu {
    #[cfg(test)]
    pub(crate) const ALL: [Self; 4] = [Self::Agent, Self::Model, Self::Permissions, Self::Thinking];

    /// Of its word in the box, for the person's pointer and the tests.
    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Agent => "choice-agent",
            Self::Model => "choice-model",
            Self::Permissions => "choice-permissions",
            Self::Thinking => "choice-thinking",
        }
    }

    fn width(self) -> f32 {
        match self {
            Self::Agent => 280.,
            Self::Model | Self::Permissions => 320.,
            Self::Thinking => 200.,
        }
    }
}

/// As many models as are listed at once. The search goes through all there are. (OpenRouter alone has hundreds; only those in sight are
/// drawn.)
const MOST: usize = 5000;
/// How much of a name and of what is said of it is shown: they come from the agent.
const NAME: usize = 80;
const SAID: usize = 200;
/// A list this long can be searched.
const SEARCHED: usize = 12;
const HIGHEST: f32 = 380.;
/// A key that is held down comes again sooner than this. (Most systems wait half a second before the first time.)
const HELD: Duration = Duration::from_millis(550);

pub struct ModelPicker {
    store: Entity<AppStore>,
    thread_id: ThreadId,
    menu: Menu,
    focus: FocusHandle,
    search: Entity<InputState>,
    query: String,
    /// The list is long enough to be searched, as it was when it opened: the field never goes from under what is typed.
    is_searched: bool,
    /// ↑ or ↓ was pressed since it opened.
    has_stepped: bool,
    /// What the keys are on, once the person moved them; until then they are on the choice in use. (By what it does: the rows may change
    /// under it, and with them who is where.)
    highlighted: Option<Does>,
    /// What new chats of the agent may do, by the settings, as they were when the list opened.
    new_chats: Option<Option<PermissionMode>>,
    came: Slide,
    opened: Instant,
    /// The last ⏎ in the search field.
    enter: Option<Instant>,
    scroll: ScrollHandle,
    /// The list is still to be scrolled to the choice in use.
    opens_at: Rc<Cell<bool>>,
    /// The room the four words had when they were drawn last.
    pub(crate) room: Rc<Cell<Room>>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<PickerEvent> for ModelPicker {}

/// What the lists show, read from the store each time they are drawn.
struct Snapshot {
    harness: HarnessId,
    agent: String,
    started: bool,
    place: Place,
    is_remote: bool,
    current_model: Option<String>,
    current_effort: Option<String>,
    current_mode: Option<PermissionMode>,
    current_mode_id: Option<String>,
    modes: Vec<ModeInfo>,
    models: Vec<ModelInfo>,
    models_note: String,
    is_loading: bool,
    update: bool,
    agents: Vec<(String, String)>,
    last_agent: HarnessId,
    /// Those nobody is signed in to.
    signed_out: Vec<String>,
    /// What today's app doesn't have shows too (`theme::extras`).
    extras: bool,
    /// A project's thread with a model picked for it alone.
    own_model: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    Chat,
    Thread,
    Coordinator,
}

/// A line of a list.
enum Row {
    Heading(SharedString),
    /// A heading with what pays for all that is under it.
    Paid(SharedString, Pay),
    /// Whom the models under it come from, and what pays for them.
    Group(String, Option<Pay>),
    Note(SharedString),
    Pick(Pick),
}

struct Pick {
    title: SharedString,
    detail: Option<SharedString>,
    is_on: bool,
    is_enabled: bool,
    /// The agent whose logo stands before it.
    logo: Option<String>,
    warns: bool,
    /// What pays for it, where no heading says so.
    pay: Option<Pay>,
    /// New chats start in this mode.
    is_usual: bool,
    /// Its button that makes new chats start in it.
    makes_usual: Option<PermissionMode>,
    does: Does,
}

#[derive(Clone, Debug, PartialEq)]
enum Does {
    Agent(String),
    Model(String),
    /// The thread takes its project's model again, whatever it will be.
    ProjectsModel,
    /// Asks the agent for its models again.
    Refresh,
    Update,
    Mode(Option<PermissionMode>, Option<String>),
    Effort(Option<String>),
}

impl Pick {
    fn new(title: impl Into<SharedString>, is_on: bool, does: Does) -> Self {
        Self {
            title: title.into(),
            detail: None,
            is_on,
            is_enabled: true,
            logo: None,
            warns: false,
            pay: None,
            is_usual: false,
            makes_usual: None,
            does,
        }
    }
}

/// Which row the keys are on: the one they were moved to, else the choice in use. Of what was searched for (`is_found`) it is the first.
/// Where none is in use it is none: ⏎ mustn't pick what nobody pointed at, such as a freer mode.
fn at(rows: &[Row], highlighted: Option<&Does>, is_found: bool) -> Option<usize> {
    let line = |is_it: &dyn Fn(&Pick) -> bool| {
        rows.iter()
            .position(|row| matches!(row, Row::Pick(pick) if pick.is_enabled && is_it(pick)))
    };
    highlighted
        .and_then(|does| line(&|pick| pick.does == *does))
        .or_else(|| match is_found {
            true => line(&|pick| !matches!(pick.does, Does::Update | Does::Refresh)),
            false => line(&|pick| pick.is_on),
        })
}

impl Snapshot {
    /// The model in use, if the agent lists it.
    fn model(&self) -> Option<&ModelInfo> {
        let mut models = self.models.iter();
        models.find(|m| is_current(m, self.current_model.as_deref()))
    }

    /// What is picked here is written into the settings, which another computer and an agent of the person's own don't have here.
    fn is_kept(&self) -> bool {
        !self.is_remote && has_settings(&self.harness)
    }

    fn rows(&self, menu: Menu, query: &str, new_chats: Option<Option<PermissionMode>>) -> Vec<Row> {
        match menu {
            Menu::Agent => self.agent_rows(),
            Menu::Model => self.model_rows(query),
            Menu::Permissions => self.mode_rows(new_chats),
            Menu::Thinking => self.effort_rows(),
        }
    }

    fn agent_rows(&self) -> Vec<Row> {
        let heading = if self.started {
            "Switch agent"
        } else {
            "Pick an agent"
        };
        let mut rows = vec![Row::Heading(heading.into())];
        for (id, name) in &self.agents {
            let is_on = self.harness.as_str() == id;
            // One that isn't signed in is set up in Settings; it stays where it is the chat's own.
            if !is_on && self.signed_out.contains(id) {
                continue;
            }
            let detail = if self.started {
                crate::picks_up::maker(id)
                    .map(|maker| maker.replacen('y', "Y", usize::from(maker.starts_with('y'))))
            } else {
                Some(match self.signed_out.contains(id) {
                    true => "Not signed in".to_owned(),
                    false => agent_line(id, self.last_agent.as_str() == id).to_owned(),
                })
            };
            rows.push(Row::Pick(Pick {
                detail: detail.map(Into::into),
                logo: Some(id.clone()),
                ..Pick::new(name.clone(), is_on, Does::Agent(id.clone()))
            }));
        }
        let note = match self.started {
            true => "The one you pick reads this chat.",
            false => "Add more in Settings ▸ AI Agents.",
        };
        rows.push(Row::Note(note.into()));
        rows
    }

    fn model_rows(&self, query: &str) -> Vec<Row> {
        let found: Vec<ModelInfo> = (self.models.iter())
            .filter(|model| finds(model, query))
            .take(MOST)
            .cloned()
            .collect();
        let groups = crate::pay::Groups::of(&found);
        let mut rows = vec![match groups.all {
            Some(pay) => Row::Paid("Model".into(), pay.clone()),
            None => Row::Heading("Model".into()),
        }];
        if self.update && query.is_empty() {
            let update = format!("Update {}", self.agent);
            rows.push(Row::Pick(Pick::new(update, false, Does::Update)));
        }
        if self.models.is_empty() {
            rows.push(Row::Note(self.models_note.clone().into()));
            if !self.is_loading {
                rows.push(self.asks_again());
            }
            return rows;
        }
        if found.is_empty() {
            rows.push(Row::Note("No models match.".into()));
            return rows;
        }
        // Pinned versions (`claude-opus-5`) after the families' names.
        let mut are_pinned = false;
        let mut group = None;
        for (ix, model) in found.iter().enumerate() {
            if let Some(from) = &model.group
                && group != Some(from)
            {
                group = Some(from);
                let pay = groups.over(Some(from)).cloned();
                rows.push(Row::Group(from.clone(), pay));
            }
            if model.id.starts_with("claude-") && !are_pinned {
                are_pinned = true;
                rows.push(Row::Heading("Earlier versions".into()));
            }
            let is_on = is_current(model, self.current_model.as_deref());
            let description = model.description.as_deref();
            let description = description.filter(|d| !d.trim().is_empty());
            let description = description.map(|d| crate::command_text::line(d, SAID));
            rows.push(Row::Pick(Pick {
                detail: description
                    .or_else(|| {
                        model
                            .is_default
                            .then(|| "The agent's own default".to_owned())
                    })
                    .map(Into::into),
                pay: groups.own(ix).cloned(),
                ..Pick::new(
                    crate::command_text::line(model.short_name(), NAME),
                    is_on,
                    Does::Model(model.id.clone()),
                )
            }));
        }
        if query.is_empty() {
            let note = match self.place {
                Place::Chat if !self.is_kept() => None,
                Place::Chat => Some(format!(
                    "Your pick is kept for {}'s next chats.",
                    self.agent
                )),
                Place::Coordinator => Some(
                    "Your pick is kept for this project's coordinator (Project Settings ▸ Models)."
                        .into(),
                ),
                Place::Thread => Some(
                    "Only for this thread. The project's threads: Project Settings ▸ Models."
                        .into(),
                ),
            };
            rows.extend(note.map(|note| Row::Note(note.into())));
            if self.own_model {
                let again = "Same as the project’s threads";
                rows.push(Row::Pick(Pick::new(again, false, Does::ProjectsModel)));
            }
            if self.extras {
                rows.push(self.asks_again());
            }
        }
        rows
    }

    fn asks_again(&self) -> Row {
        let again = if self.is_loading {
            "Asking for its models…"
        } else {
            "Ask for its models again"
        };
        Row::Pick(Pick {
            is_enabled: !self.is_loading,
            ..Pick::new(again, false, Does::Refresh)
        })
    }

    fn mode_rows(&self, new_chats: Option<Option<PermissionMode>>) -> Vec<Row> {
        let picked = picked_mode(
            &self.modes,
            self.current_mode,
            self.current_mode_id.as_deref(),
        );
        let mut rows = vec![Row::Heading(format!("What {} may do", self.agent).into())];
        let new_chats = new_chats.filter(|_| self.place == Place::Chat);
        let usuals = new_chats.map(|set| crate::mode_menu::usuals(&self.modes, set));
        for mode in &self.modes {
            // How much one of an unknown reach allows is never guessed.
            let known = mode.level.filter(|_| !mode.at_least);
            let said = mode.description.clone().filter(|d| !d.trim().is_empty());
            let said = said.or_else(|| Some(mode_line(Some(known?)).to_owned()));
            // That it never asks is said in our own words, whatever it says of itself.
            let never_asks = mode.level == Some(PermissionMode::FullAccess);
            let said = match never_asks {
                true => Some(mode_line(mode.level).to_owned()),
                false => said,
            };
            let detail = match (said, known) {
                (Some(said), Some(_)) => said,
                (Some(said), None) => format!("{said} (how much it allows isn't known)"),
                (None, _) => "How much it allows isn't known".into(),
            };
            // (One whose reach isn't known can't be what new chats start in.)
            let level = known.filter(|level| {
                picked_mode(&self.modes, Some(*level), None).is_some_and(|it| it == mode)
            });
            let usual = usuals.iter().flatten();
            let usual = level.and_then(|level| usual.clone().find(|it| it.level == Some(level)));
            let is_on = picked == Some(mode);
            let is_usual = usual.is_some_and(|it| it.is_on);
            rows.push(Row::Pick(Pick {
                detail: Some(detail.into()),
                warns: never_asks,
                is_usual,
                makes_usual: usual.and(level).filter(|_| is_on && !is_usual),
                ..Pick::new(mode.shown_name(), is_on, Does::Mode(known, mode.id.clone()))
            }));
        }
        // Only a chat that is in it says so: what its new chats start in is in Settings.
        if self.current_mode.is_none() && picked.is_none() {
            let own = crate::workspace::mode_label(None);
            rows.push(Row::Pick(Pick {
                detail: Some(mode_line(None).into()),
                is_usual: new_chats == Some(None),
                ..Pick::new(own, true, Does::Mode(None, None))
            }));
        }
        rows
    }

    fn effort_rows(&self) -> Vec<Row> {
        let mut rows = vec![Row::Heading("Thinking".into())];
        let Some(model) = self.model().filter(|m| !m.efforts.is_empty()) else {
            rows.push(Row::Note("This model has no such choice.".into()));
            return rows;
        };
        let current = self.current_effort.as_deref();
        let own = model.default_effort.as_deref().map(effort_label);
        rows.push(Row::Pick(Pick {
            detail: own.map(|own| format!("{own}, with this model").into()),
            ..Pick::new("Default", current.is_none(), Does::Effort(None))
        }));
        rows.extend(model.efforts.iter().map(|effort| {
            Row::Pick(Pick::new(
                effort_label(effort).to_owned(),
                current == Some(effort),
                Does::Effort(Some(effort.clone())),
            ))
        }));
        rows
    }
}

/// One plain line under an agent a new chat can be with.
/// The first one to choose comes into sight with what stands over it.
fn first_with_its_heading(rows: &[Row], line: usize) -> usize {
    let is_first = !rows[..line.min(rows.len())]
        .iter()
        .any(|row| matches!(row, Row::Pick(_)));
    if is_first { 0 } else { line }
}

impl Row {
    /// How high it is, but for a note: that takes the lines it needs.
    fn high(&self, line: usize) -> Option<f32> {
        match self {
            Row::Heading(_) => Some(24.),
            Row::Paid(..) => Some(26.),
            Row::Group(..) => Some(crate::pay::heading_high(line > 1)),
            Row::Pick(pick) => Some(if pick.detail.is_some() { 40. } else { 28. }),
            Row::Note(_) => None,
        }
    }
}

/// Which lines a list scrolled down by `down` draws: those in sight and as many again over and under them.
fn drawn(rows: &[Row], down: f32) -> std::ops::Range<usize> {
    let mut top = 0.;
    let tops: Vec<f32> = (rows.iter().enumerate())
        .map(|(line, row)| {
            top += row.high(line).unwrap_or(26.);
            top
        })
        .collect();
    let first = tops.partition_point(|&bottom| bottom < down - HIGHEST);
    let last = tops.partition_point(|&bottom| bottom < down + 2. * HIGHEST);
    first..(last + 1).min(rows.len())
}

/// More lines than are in sight at once.
const NEAR: usize = 16;

/// What stands over the models of `line`: whom they come from, and what pays for them. Without that, itself.
fn heading_over(rows: &[Row], line: usize) -> usize {
    let over = rows[..line]
        .iter()
        .rposition(|row| matches!(row, Row::Heading(_) | Row::Paid(..) | Row::Group(..)));
    over.unwrap_or(line)
}

/// How far a list `room` high is scrolled when it opens: as little as shows the choice in use with its heading, from the `top` of
/// that to the `bottom` of the choice, or the choice alone (`high`) where both don't fit.
fn opening((top, bottom): (f32, f32), high: f32, room: f32) -> f32 {
    let top = if bottom - top <= room {
        top
    } else {
        bottom - high
    };
    (bottom - room).max(0.).min(top)
}

fn signed_out(store: &AppStore, agents: &[(String, String)]) -> Vec<String> {
    let ids = agents.iter().map(|(id, _)| HarnessId(id.clone()));
    ids.filter(|id| {
        let status = store.harness_status.get(id);
        status.is_some_and(|status| crate::agent_setup::needs_sign_in(status, id))
    })
    .map(|id| id.0)
    .collect()
}

fn agent_line(id: &str, is_last: bool) -> &'static str {
    match id {
        _ if is_last => "Last used · ready",
        HarnessId::CODEX => "Ready · your ChatGPT sign-in",
        HarnessId::ANTIGRAVITY => "Ready · your Google account",
        HarnessId::COPILOT => "Ready · your GitHub account",
        HarnessId::OPENCODE => "Your keys or a local model",
        _ => "Ready",
    }
}

/// What a mode means, where the agent doesn't say it itself.
pub(crate) fn mode_line(mode: Option<PermissionMode>) -> &'static str {
    match mode {
        None => "Whatever the agent's own settings say",
        Some(PermissionMode::ReadOnly) => "Plans and reads, changes nothing",
        Some(PermissionMode::AskAll) => "Asks before it changes or runs anything",
        Some(PermissionMode::AcceptEdits) => "Edits files on its own, asks before anything else",
        Some(PermissionMode::Auto) => "Works on its own, asks only when something is risky",
        Some(PermissionMode::FullAccess) => "Does everything on its own, never asks",
    }
}

/// The settings have a place for what is picked for it.
fn has_settings(agent: &HarnessId) -> bool {
    let id = agent.as_str();
    HarnessId::CLAUDE == id
        || HarnessId::CODEX == id
        || HarnessId::OPENCODE == id
        || HarnessId::ANTIGRAVITY == id
        || HarnessId::KIRO == id
        || HarnessId::COPILOT == id
}

/// As every heading, and what pays for all of them with where it comes from.
fn paid_heading(words: &str, pay: &Pay, agent: &str, p: &Palette) -> AnyElement {
    let tip = crate::pay::tip(agent, Some(pay));
    h_flex()
        .id("picker-pays")
        .h_full()
        .px(px(12.))
        .pt(px(4.))
        .gap(px(8.))
        .items_center()
        .text_color(p.muted_foreground)
        .child(
            div()
                .flex_none()
                .text_size(px(10.))
                .line_height(px(14.))
                .font_weight(FontWeight::BOLD)
                .child(words.to_uppercase()),
        )
        .child(crate::pay::tag("picker", pay, p))
        .children(
            pay.source
                .clone()
                .map(|source| div().min_w_0().truncate().text_size(px(10.5)).child(source)),
        )
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
        })
        .into_any_element()
}

impl ModelPicker {
    pub fn new(
        store: Entity<AppStore>,
        thread_id: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search models…"));
        let subs = vec![
            cx.subscribe_in(&search, window, |this, state, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.query = state.read(cx).value().trim().to_lowercase();
                    this.highlighted = None;
                    this.opens_at.set(false);
                    this.scroll.set_offset(gpui_kit::Point::default());
                    cx.notify();
                }
            }),
            cx.observe(&store, |_, _, cx| cx.notify()),
        ];
        Self {
            store,
            thread_id,
            menu: Menu::Model,
            focus: cx.focus_handle(),
            search,
            query: String::new(),
            is_searched: false,
            has_stepped: false,
            highlighted: None,
            new_chats: None,
            came: Slide::default(),
            opened: cx.background_executor().now(),
            enter: None,
            scroll: ScrollHandle::new(),
            opens_at: Rc::default(),
            room: Rc::default(),
            _subs: subs,
        }
    }

    pub fn thread_id(&self) -> &ThreadId {
        &self.thread_id
    }

    /// What has the keys while the list is open.
    pub fn list_focus(&self, cx: &App) -> FocusHandle {
        if self.is_searched {
            self.search.read(cx).focus_handle(cx)
        } else {
            self.focus.clone()
        }
    }

    /// `menu` opens: nothing typed yet, the choice in use under the keys, the agent's models asked for if they aren't known.
    pub(crate) fn opens(&mut self, menu: Menu, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = menu;
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        self.query.clear();
        self.came = Slide::default();
        (self.opened, self.enter) = (cx.background_executor().now(), None);
        self.came.update(false, window, cx);
        let snap = self.snapshot(cx);
        self.is_searched = menu == Menu::Model && snap.models.len() > SEARCHED;
        self.new_chats = (menu == Menu::Permissions && !snap.is_remote)
            .then(|| (self.store.read(cx).usual_modes.get(snap.harness.as_str())).copied())
            .flatten();
        self.highlighted = None;
        self.has_stepped = false;
        self.scroll.set_offset(gpui_kit::Point::default());
        self.opens_at.set(true);
        // What a press on its word gave the keys to may be the field of the list before.
        self.list_focus(cx).focus(window, cx);
        let harness = snap.harness.clone();
        self.store.update(cx, |s, cx| s.ensure_models(harness, cx));
        cx.notify();
    }

    fn snapshot(&self, cx: &App) -> Snapshot {
        let store = self.store.read(cx);
        let thread = store
            .threads
            .get(&self.thread_id)
            .and_then(|t| t.read(cx).model.as_ref())
            .map(|m| {
                let started = !m.turns.is_empty() || !m.items.is_empty();
                (m.thread.without_commands(), started)
            });
        let modes = thread
            .as_ref()
            .map(|(t, ..)| store.modes_of(t).to_vec())
            .unwrap_or_default();
        let (current_mode, current_mode_id) = match &thread {
            Some((t, ..)) => mode_of(t, &modes),
            None => (None, None),
        };
        let current_mode_id = current_mode_id.map(str::to_owned);
        let place = match &thread {
            Some((t, ..)) if t.is_coordinator() => Place::Coordinator,
            Some((t, ..)) if t.number().is_some() => Place::Thread,
            _ => Place::Chat,
        };
        let own_model =
            place == Place::Thread && thread.as_ref().is_some_and(|(t, ..)| t.own_model);
        let (harness, started, current_model, current_effort) = match thread {
            Some((t, started)) => (t.harness, started, t.model, t.effort),
            None => (HarnessId::claude(), false, None, None),
        };
        let mut all = store.models.get(&harness).cloned().unwrap_or_default();
        if let Some(pay) = store.chat_pay(&self.thread_id, &harness) {
            for model in &mut all {
                model.pay = pay.cloned();
            }
        }
        let hidden = store.hidden_models.get(harness.as_str());
        let models = ModelInfo::grouped(&all)
            .into_iter()
            // Hidden in Settings, unless it's the one in use.
            .filter(|m| {
                !hidden.is_some_and(|hidden| hidden.contains(&m.id))
                    || is_current(m, current_model.as_deref())
            })
            .cloned()
            .collect();
        let agents = store.available_harnesses_all();
        let agent = (agents.iter())
            .find(|(id, _)| id == harness.as_str())
            .map(|(_, name)| name.clone())
            .unwrap_or_else(|| crate::workspace::harness_name(&harness).into());
        Snapshot {
            current_mode_id,
            modes,
            agent,
            started,
            place,
            is_remote: store.remote().is_some(),
            current_model,
            current_effort,
            current_mode,
            models,
            models_note: store.models_note(&harness),
            is_loading: store.is_models_loading(&harness),
            update: store.agent_update(&harness).is_some(),
            signed_out: signed_out(store, &agents),
            extras: crate::theme::extras(cx),
            agents,
            last_agent: store.default_harness.clone(),
            own_model,
            harness,
        }
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let rows = self
            .snapshot(cx)
            .rows(self.menu, &self.query, self.new_chats);
        let picks: Vec<(usize, &Pick)> = (rows.iter().enumerate())
            .filter_map(|(line, row)| match row {
                Row::Pick(pick) if pick.is_enabled => Some((line, pick)),
                _ => None,
            })
            .collect();
        let now = at(&rows, self.highlighted.as_ref(), !self.query.is_empty());
        let now = now.and_then(|now| picks.iter().position(|(line, _)| *line == now));
        if picks.is_empty() {
            return;
        }
        let next = match now {
            Some(now) => (now as isize + delta).rem_euclid(picks.len() as isize) as usize,
            None => 0,
        };
        let (line, pick) = picks[next];
        self.highlighted = Some(pick.does.clone());
        self.has_stepped = true;
        self.opens_at.set(false);
        let line = first_with_its_heading(&rows, line);
        self.scroll.scroll_to_item(line);
        cx.notify();
    }

    /// ⏎: what the keys are on.
    fn confirm(&mut self, cx: &mut Context<Self>) {
        let snap = self.snapshot(cx);
        let rows = snap.rows(self.menu, &self.query, self.new_chats);
        let on = at(&rows, self.highlighted.as_ref(), !self.query.is_empty());
        if let Some(Row::Pick(pick)) = on.map(|line| &rows[line]) {
            self.pick(pick.does.clone(), cx);
        }
    }

    fn pick(&mut self, does: Does, cx: &mut Context<Self>) {
        let snap = self.snapshot(cx);
        let (id, agent) = (self.thread_id.clone(), snap.harness.clone());
        match does {
            // The list stays, for what comes.
            Does::Refresh => {
                return self.store.update(cx, |s, cx| s.refresh_models(agent, cx));
            }
            Does::Update => self.store.update(cx, |s, cx| s.update_harness(agent, cx)),
            Does::Agent(harness) => self.pick_agent(&harness, &snap, cx),
            Does::Model(model) => {
                if let Some(model) = snap.models.iter().find(|m| m.id == model) {
                    self.pick_model(model, &snap, cx);
                }
            }
            Does::ProjectsModel => {
                (self.store).update(cx, |s, cx| s.set_model(id, None, agent, cx))
            }
            Does::Mode(level, mode) => (self.store).update(cx, |s, cx| {
                s.set_permission_mode(id, level, mode, agent, cx)
            }),
            Does::Effort(effort) => {
                if snap.place == Place::Chat {
                    self.keep("default_effort", effort.clone(), &snap, cx);
                }
                self.store
                    .update(cx, |s, cx| s.set_effort(id, effort, agent, cx));
            }
        }
        cx.emit(PickerEvent::Close);
    }

    /// How hard it thinks stays, unless the new model has no such level.
    fn pick_model(&mut self, model: &ModelInfo, snap: &Snapshot, cx: &mut Context<Self>) {
        let id = self.thread_id.clone();
        let in_project = snap.place != Place::Chat;
        // (`None` in a project: what the project has for it.)
        let target = (in_project || !model.is_default).then(|| model.id.clone());
        let is_current = is_current(model, snap.current_model.as_deref());
        // The model it has because its project has it is now picked for it.
        let is_kept = in_project && !snap.own_model;
        let effort = snap.current_effort.clone();
        let effort = effort.filter(|e| model.efforts.contains(e));
        let effort_changed = effort != snap.current_effort;
        let agent = snap.harness.clone();
        if snap.place == Place::Chat && !is_current {
            self.keep("default_model", target.clone(), snap, cx);
            if effort_changed {
                self.keep("default_effort", None, snap, cx);
            }
        }
        self.store.update(cx, |s, cx| {
            if !is_current || is_kept {
                s.set_model(id.clone(), target, agent.clone(), cx);
            }
            if effort_changed {
                s.set_effort(id, effort, agent, cx);
            }
        });
    }

    /// The agent's next chats start with it too.
    fn keep(
        &self,
        what: &'static str,
        value: Option<String>,
        snap: &Snapshot,
        cx: &mut Context<Self>,
    ) {
        let value = value.map_or(SettingValue::Unset, SettingValue::Str);
        self.writes(what, value, snap, cx);
    }

    /// Whether it is in the settings now.
    fn writes(
        &self,
        what: &'static str,
        value: SettingValue,
        snap: &Snapshot,
        cx: &mut Context<Self>,
    ) -> bool {
        if !snap.is_kept() {
            return false;
        }
        let key = ["harness", snap.harness.as_str(), what];
        self.store.update(cx, |store, cx| {
            match crate::host::write_setting(store.paths(), &key, value) {
                Ok(()) => {
                    store.request(Request::ReloadConfig, cx, |_, _, _| {});
                    store.reload_agent_prefs(cx);
                    true
                }
                Err(err) => {
                    store.fail(format!("Couldn't save: {err:#}"), cx);
                    false
                }
            }
        })
    }

    fn pick_agent(&mut self, harness: &str, snap: &Snapshot, cx: &mut Context<Self>) {
        // (Back to the one that works, while another is to take over.)
        let now = self.store.read(cx).agent_to_be(&self.thread_id);
        if now.unwrap_or(&snap.harness).as_str() == harness {
            return;
        }
        let (t, h) = (self.thread_id.clone(), HarnessId(harness.into()));
        self.store.update(cx, |s, cx| {
            s.ensure_models(h.clone(), cx);
            s.set_thread_harness(t, h, cx);
        });
    }

    /// The agent's new chats start in the mode this chat is in, from now on. The list stays, and shows it.
    fn use_for_new(
        &self,
        level: PermissionMode,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let use_it = div()
            .id("use-for-new-chats")
            .debug_selector(|| "use-for-new-chats".into());
        use_it
            .says("Use for new chats")
            .flex_none()
            .px(px(7.))
            .py(px(2.))
            .rounded(px(6.))
            .border_1()
            .border_color(p.border)
            .text_size(px(10.5))
            .cursor_pointer()
            .hover(|d| d.bg(p.hover))
            .claims_press()
            .child("Use for new chats")
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                let snap = this.snapshot(cx);
                let value = crate::store::usual_mode_setting(Some(level));
                if this.writes("default_permission_mode", value, &snap, cx) {
                    this.new_chats = Some(Some(level));
                    cx.notify();
                }
            }))
    }

    /// `is_active`: the keys are on it.
    fn pick_row(
        &self,
        pick: Pick,
        is_active: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (title, detail) = (pick.title.clone(), pick.detail.clone());
        let words = detail.clone().filter(|detail| detail.chars().count() > 48);
        let does = pick.does.clone();
        // (By what it does: a press that began on another choice, which stood here before, does nothing.)
        let row = h_flex().id(SharedString::from(format!("pick {does:?}")));
        #[cfg(all(test, feature = "test-support"))]
        let row = row.debug_selector({
            let (title, is_on) = (title.clone(), pick.is_on);
            move || format!("{}{title}", if is_on { "✓ " } else { "" })
        });
        row.says_quietly(title.clone())
            .picked(pick.is_on)
            .has_mark(is_active, title.clone())
            .when_some(detail.clone(), |d, detail| d.aria_description(detail))
            .relative()
            .mx(px(4.))
            .h_full()
            .pl(px(26.))
            .pr(px(10.))
            .gap(px(8.))
            .items_center()
            .rounded(px(7.))
            .when(is_active, |d| d.bg(p.hover))
            .when(!pick.is_enabled, |d| d.opacity(0.45))
            // The red pen ticks the one in use.
            .when(pick.is_on, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(6.))
                        .top_0()
                        .h_full()
                        .flex()
                        .items_center()
                        .child(Icon::new(IconName::Check).size(px(13.)).text_color(p.red)),
                )
            })
            .children(
                pick.logo
                    .map(|agent| crate::brand::agent_logo(&agent, px(18.), p)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.5))
                            .line_height(px(17.))
                            .font_weight(if pick.is_on {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .when(pick.warns, |d| d.text_color(p.warning))
                            .child(title),
                    )
                    .children(detail.map(|detail| {
                        div()
                            .truncate()
                            .text_size(px(10.5))
                            .line_height(px(14.))
                            .text_color(p.muted_foreground)
                            .child(detail)
                    })),
            )
            .when(pick.is_usual, |d| {
                let tag = div().flex_none().text_size(px(10.5));
                d.child(tag.text_color(p.muted_foreground).child("New chats"))
            })
            .children(pick.makes_usual.map(|level| self.use_for_new(level, p, cx)))
            .children((pick.pay.as_ref()).map(|pay| {
                let place = match &does {
                    Does::Model(id) => id.as_str(),
                    _ => "pick",
                };
                crate::pay::tag(place, pay, p)
            }))
            .when_some(words, |d, words| {
                d.tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(words.clone()).build(window, cx)
                })
            })
            .when(pick.is_enabled, |d| {
                d.cursor_pointer()
                    .claims_press()
                    .when(!is_active, |d| {
                        let does = does.clone();
                        d.on_mouse_move(cx.listener(move |this, _, _, cx| {
                            this.highlighted = Some(does.clone());
                            this.opens_at.set(false);
                            cx.notify();
                        }))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.pick(does.clone(), cx)))
            })
            .into_any_element()
    }
}

impl Render for ModelPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::input::{Enter, Escape, MoveDown, MoveUp};
        let p = Palette::of(cx);
        let snap = self.snapshot(cx);
        let rows = snap.rows(self.menu, &self.query, self.new_chats);
        // Its models came while the list was open.
        if self.menu == Menu::Model && !self.is_searched && snap.models.len() > SEARCHED {
            self.is_searched = true;
            if self.focus.is_focused(window) {
                self.list_focus(cx).focus(window, cx);
            }
            self.opens_at.set(true);
        }
        let on = at(&rows, self.highlighted.as_ref(), !self.query.is_empty());
        let opens_at = on.filter(|_| self.opens_at.get());
        let opens_at = opens_at.map(|line| (line, heading_over(&rows, line)));
        let came = self.came.update(true, window, cx);
        let list = v_flex()
            .id("picks")
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll);
        #[cfg(all(test, feature = "test-support"))]
        let list = list.debug_selector(|| "picks".into());
        let mut list = list;
        // One child to a row: the list is scrolled to one by its number.
        // (Where the keys go next is drawn too: the list is scrolled there only once it is laid out.)
        let down = -f32::from(self.scroll.offset().y);
        let is_drawn = drawn(&rows, down);
        let is_near = |line: usize| on.is_some_and(|on| line.abs_diff(on) < NEAR);
        for (line, row) in rows.into_iter().enumerate() {
            let high = row.high(line).map(px);
            let place = div().flex_none().when_some(high, |d, high| d.h(high));
            if high.is_some() && !is_drawn.contains(&line) && !is_near(line) {
                list = list.child(place);
                continue;
            }
            list = list.child(
                place.child(match row {
                    Row::Heading(words) => div()
                        .h_full()
                        .px(px(12.))
                        .pt(px(7.))
                        .text_size(px(10.))
                        .line_height(px(14.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(p.muted_foreground)
                        .child(words.to_uppercase())
                        .into_any_element(),
                    Row::Paid(words, pay) => paid_heading(&words, &pay, &snap.agent, &p),
                    Row::Group(from, pay) => div()
                        .px(px(4.))
                        .child(crate::pay::group_heading(&from, pay.as_ref(), line > 1, &p))
                        .into_any_element(),
                    Row::Note(words) => div()
                        .px(px(12.))
                        .py(px(6.))
                        .text_size(px(10.5))
                        .line_height(px(14.))
                        .text_color(p.muted_foreground)
                        .child(words)
                        .into_any_element(),
                    Row::Pick(pick) => self.pick_row(pick, on == Some(line), &p, cx),
                }),
            );
        }
        v_flex()
            .relative()
            .top(px(4. * (1. - came)))
            .opacity(came)
            .w(theme::popover_width(window, self.menu.width()))
            .max_h(px(HIGHEST))
            .py(px(4.))
            .child(ink::sheet(p.foreground, &p))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e: &gpui_kit::KeyDownEvent, _, cx| {
                match e.keystroke.key.as_str() {
                    "up" => this.step(-1, cx),
                    "down" => this.step(1, cx),
                    // (A key held down is meant for what was there before.)
                    "enter" | "space" if !e.is_held && !this.is_searched => this.confirm(cx),
                    "escape" => cx.emit(PickerEvent::Close),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                cx.stop_propagation();
                this.step(-1, cx);
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                cx.stop_propagation();
                this.step(1, cx);
            }))
            .capture_action(cx.listener(|this, _: &Enter, _, cx| {
                cx.stop_propagation();
                // (A key held down since before is meant for what was there then.)
                let now = cx.background_executor().now();
                let since = this.enter.replace(now).unwrap_or(this.opened);
                let is_meant = this.has_stepped || !this.query.is_empty();
                if is_meant || now.saturating_duration_since(since) >= HELD {
                    this.confirm(cx);
                }
            }))
            .capture_action(cx.listener(|_, _: &Escape, _, cx| {
                cx.stop_propagation();
                cx.emit(PickerEvent::Close);
            }))
            .when(self.is_searched, |d| {
                d.child(
                    div().flex_none().px(px(8.)).pt(px(4.)).pb(px(2.)).child(
                        Input::new(&self.search)
                            .prefix(Icon::new(IconName::Search).small())
                            .small(),
                    ),
                )
            })
            .child(list)
            // (Once the list is laid out, which it is before this.)
            .children(opens_at.map(|(line, heading)| {
                let (scroll, opens_at) = (self.scroll.clone(), self.opens_at.clone());
                let shows = move |_, window: &mut Window, _: &mut App| {
                    let of = |line| scroll.bounds_for_item(line);
                    let (Some(row), Some(heading)) = (of(line), of(heading)) else {
                        return;
                    };
                    opens_at.set(false);
                    let list = scroll.bounds();
                    let lines = (heading.top() - list.top(), row.bottom() - list.top());
                    let lines = (f32::from(lines.0), f32::from(lines.1));
                    let high = f32::from(row.size.height);
                    let to = opening(lines, high, f32::from(list.size.height));
                    let now = scroll.offset();
                    if (f32::from(now.y) + to).abs() > 0.5 {
                        scroll.set_offset(gpui_kit::point(now.x, px(-to)));
                        window.on_next_frame(|window, _| window.refresh());
                    }
                };
                gpui_kit::canvas(shows, |_, _, _, _| {}).absolute().size_0()
            }))
            // It went elsewhere than where it was drawn for.
            .child({
                let scroll = self.scroll.clone();
                let follows = move |_, window: &mut Window, _: &mut App| {
                    if (f32::from(scroll.offset().y) + down).abs() > HIGHEST {
                        window.on_next_frame(|window, _| window.refresh());
                    }
                };
                gpui_kit::canvas(follows, |_, _, _, _| {})
                    .absolute()
                    .size_0()
            })
    }
}

// -- the four words in the box ----------------------------------------------------

/// The name without what stands behind it in brackets, and never longer than 28 letters.
pub(crate) fn short_name(name: &str) -> String {
    let name = name.split(" (").next().unwrap_or(name).trim();
    let mut short: String = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if short.chars().count() > 28 {
        short = short.chars().take(27).collect::<String>().trim_end().into();
        short.push('…');
    }
    short
}

/// "OpenCode / MiMo-V2.6-Flash" is "MiMo-V2.6-Flash" where there is little room.
fn without_maker(name: &str) -> String {
    short_name(name.rsplit(" / ").next().unwrap_or(name))
}

/// One of the four, in full and shorter.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Choice {
    pub menu: Menu,
    pub long: String,
    /// Empty: its logo is enough.
    pub short: String,
    /// The agent whose logo stands before it.
    pub logo: Option<String>,
    /// Under the pointer.
    pub tip: String,
    pub warns: bool,
    /// What pays for it.
    pub pay: Option<Pay>,
}

impl Choice {
    /// What a screen reader calls it: what it is about too, which a look at the row tells.
    pub(crate) fn said(&self) -> String {
        let of = match self.menu {
            Menu::Agent => "Agent: ",
            Menu::Model => "Model: ",
            Menu::Permissions => "Permissions: ",
            // (Its own words say it.)
            Menu::Thinking => "",
        };
        format!("{of}{}", self.long)
    }
}

/// The four words of `thread`, without the ones its agent has no choice for. `models`: as it lists them, if it did yet.
pub(crate) fn choices(
    thread: &loft_protocol::Thread,
    agent: &str,
    models: &[ModelInfo],
    modes: &[ModeInfo],
    pay: Option<&Pay>,
) -> Vec<Choice> {
    let word = |menu, long: String, short: String, tip: String| Choice {
        menu,
        long,
        short,
        logo: None,
        tip,
        warns: false,
        pay: None,
    };
    let id = thread.harness.as_str().to_owned();
    let mut all = vec![Choice {
        logo: Some(id),
        ..word(
            Menu::Agent,
            agent.to_owned(),
            String::new(),
            agent.to_owned(),
        )
    }];
    // By its name or by what that stands for, else the agent's own.
    let model = models
        .iter()
        .find(|m| is_current(m, thread.model.as_deref()));
    let name = match (model, &thread.model) {
        (Some(model), _) => crate::command_text::line(&model.display_name, NAME),
        (None, Some(id)) => crate::workspace::pretty_model(id),
        (None, None) => "Default model".into(),
    };
    // What pays says more than whom it comes from, which the tip and the list say.
    let long = match model.filter(|_| pay.is_some()) {
        Some(model) => short_name(&crate::command_text::line(model.short_name(), NAME)),
        None => short_name(&name),
    };
    let tip = crate::pay::tip(&name, pay).to_string();
    all.push(Choice {
        pay: pay.cloned(),
        ..word(Menu::Model, long, without_maker(&name), tip)
    });
    let (level, mode) = mode_of(thread, modes);
    if !modes.is_empty() || level.is_some() {
        let name = mode_name(modes, level, mode).to_string();
        // What the agent says it runs in counts, also where nobody picked it.
        let runs_in = match mode {
            Some(id) => modes.iter().find(|m| m.id.as_deref() == Some(id)),
            None => picked_mode(modes, level, None),
        };
        // (One the agent doesn't list, or not yet, too.)
        let is_unsure = thread.mode_unsure
            || match runs_in {
                Some(mode) => mode.at_least || mode.level.is_none(),
                None => mode.is_some(),
            };
        let runs_in = runs_in.and_then(|mode| mode.level);
        let never_asks = [level, runs_in].contains(&Some(PermissionMode::FullAccess));
        let long = match level {
            _ if never_asks => {
                crate::workspace::mode_label(Some(PermissionMode::FullAccess)).to_owned()
            }
            None => "Default".to_owned(),
            Some(_) => short_name(&name),
        };
        let short = match runs_in.or(level) {
            // One of which it isn't known how far it goes is called by its name alone.
            _ if name.chars().count() <= 11 || is_unsure => long.clone(),
            _ if never_asks => "Full".to_owned(),
            None => long.clone(),
            Some(PermissionMode::ReadOnly) => "Read".to_owned(),
            Some(PermissionMode::AskAll) => "Ask".to_owned(),
            Some(PermissionMode::AcceptEdits) => "Edit".to_owned(),
            Some(PermissionMode::Auto) => "Auto".to_owned(),
            Some(PermissionMode::FullAccess) => "Full".to_owned(),
        };
        all.push(Choice {
            warns: never_asks,
            ..word(Menu::Permissions, long, short, name)
        });
    }
    let has_levels = model.is_some_and(|m| !m.efforts.is_empty());
    if has_levels || thread.effort.is_some() {
        let label = short_name(thread.effort.as_deref().map_or("Default", effort_label));
        let long = format!("Think: {}", label.to_lowercase());
        let short = match label.as_str() {
            "Default" => "Think".to_owned(),
            "Medium" => "Med".to_owned(),
            _ => label,
        };
        all.push(word(Menu::Thinking, long.clone(), short, long));
    }
    all
}

/// How wide a choice's words are, in full and short.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Wide {
    pub menu: Menu,
    pub long: f32,
    pub short: f32,
    /// The tag with what pays for it, which is always whole.
    pub tag: f32,
}

pub(crate) const LOGO: f32 = 16.;
pub(crate) const CHEVRON: f32 = 8.;
/// What the four have to themselves.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Room {
    /// Beside the send button.
    pub last: f32,
    /// Over that, where they are two lines.
    pub first: f32,
}

impl Room {
    pub fn is_other(self, than: Self) -> bool {
        (self.last - than.last).abs() > 0.5 || (self.first - than.first).abs() > 0.5
    }
}

/// Between two of them.
pub(crate) const BETWEEN: f32 = 2.;
/// The model's name is cut down to this before a second line is begun.
const LEAST_MODEL: f32 = 64.;
/// Nothing else is cut narrower than this.
const LEAST: f32 = 40.;

/// Room beside its words, and between its parts.
pub(crate) fn spacing(is_tight: bool) -> (f32, f32) {
    if is_tight { (5., 4.) } else { (9., 6.) }
}

impl Wide {
    fn width(self, is_short: bool, is_tight: bool) -> f32 {
        let words = if is_short { self.short } else { self.long };
        let (side, gap) = spacing(is_tight);
        let logo = if self.menu == Menu::Agent { LOGO } else { 0. };
        let logo_gap = if logo > 0. && words > 0. { gap } else { 0. };
        2. * side + logo + logo_gap + words + gap + CHEVRON + self.whole(is_tight)
    }

    /// What of it can't be cut.
    fn whole(self, is_tight: bool) -> f32 {
        if self.tag > 0. {
            self.tag + spacing(is_tight).1
        } else {
            0.
        }
    }
}

/// How the four stand in the box.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Plan {
    /// These say it shorter.
    pub short: Vec<Menu>,
    pub is_tight: bool,
    /// One or two lines of them, each with its width.
    pub lines: Vec<Vec<(Menu, f32)>>,
}

/// They say less so that they stay on one line: first how hard it thinks ("High"), then the agent (its logo), then the model (without its
/// maker), then what it may do ("Ask"). Still too wide, they stand closer together, then the model's name alone is cut. When even that
/// isn't enough they take a second line, in short words, and never a third. (The send button is beside the last one only.)
pub(crate) fn plan(all: &[Wide], Room { last, first }: Room) -> Plan {
    let order = [Menu::Thinking, Menu::Agent, Menu::Model, Menu::Permissions];
    let total = |some: &[Wide], short: &[Menu], is_tight: bool| -> f32 {
        let gaps = some.len().saturating_sub(1) as f32 * BETWEEN;
        let widths = (some.iter()).map(|it| it.width(short.contains(&it.menu), is_tight));
        gaps + widths.sum::<f32>()
    };
    // With the model's name cut as far as it may be.
    let least = |some: &[Wide], is_tight: bool| -> f32 {
        let model = some.iter().find(|it| it.menu == Menu::Model);
        let spare = model.map_or(0., |it| {
            (it.width(true, is_tight) - it.whole(is_tight) - LEAST_MODEL).max(0.)
        });
        total(some, &order, is_tight) - spare
    };
    let line = |some: &[Wide], short: &[Menu], is_tight: bool, room: f32| -> Vec<(Menu, f32)> {
        let mut line: Vec<_> = (some.iter())
            .map(|it| {
                let width = it.width(short.contains(&it.menu), is_tight);
                (it.menu, width - it.whole(is_tight))
            })
            .collect();
        let mut over = total(some, short, is_tight) - room;
        if let Some((_, width)) = line.iter_mut().find(|(menu, _)| *menu == Menu::Model)
            && over > 0.
        {
            let cut = over.min((*width - LEAST_MODEL).max(0.));
            *width -= cut;
            over -= cut;
        }
        // Then the widest give way, one down to the next.
        while over > 0.5 {
            let mut widths: Vec<f32> = line.iter().map(|(_, width)| *width).collect();
            widths.sort_by(f32::total_cmp);
            let (widest, next) = match widths.as_slice() {
                [.., next, widest] => (*widest, *next),
                [widest] => (*widest, 0.),
                [] => break,
            };
            if widest <= LEAST {
                break;
            }
            let cut = over.min((widest - next.max(LEAST)).max(1.));
            if let Some((_, width)) = line.iter_mut().find(|(_, width)| *width == widest) {
                *width -= cut;
            }
            over -= cut;
        }
        for ((_, width), it) in line.iter_mut().zip(some) {
            *width += it.whole(is_tight);
        }
        line
    };
    if all.is_empty() {
        return Plan::default();
    }
    if all.len() == 1 || least(all, true) <= last {
        for n in 0..=order.len() {
            let short = &order[..n];
            if total(all, short, false) <= last {
                return Plan {
                    short: short.to_vec(),
                    is_tight: false,
                    lines: vec![line(all, short, false, last)],
                };
            }
        }
        return Plan {
            short: order.to_vec(),
            is_tight: true,
            lines: vec![line(all, &order, true, last)],
        };
    }
    // As many as fit on the first line, best with the model's name whole.
    let fits = |width: &dyn Fn(&[Wide]) -> f32| {
        (1..all.len()).rev().find(|&at| {
            let (over, under) = all.split_at(at);
            width(over) <= first && width(under) <= last
        })
    };
    let at = fits(&|some| total(some, &order, false))
        .or_else(|| fits(&|some| least(some, false)))
        .unwrap_or(2.min(all.len() - 1));
    let (over, under) = all.split_at(at);
    Plan {
        short: order.to_vec(),
        is_tight: false,
        lines: vec![
            line(over, &order, false, first),
            line(under, &order, false, last),
        ],
    }
}

/// What a thread's mode is called: by its agent, if that says so.
pub fn mode_name(
    modes: &[ModeInfo],
    level: Option<PermissionMode>,
    id: Option<&str>,
) -> SharedString {
    match (picked_mode(modes, level, id), id) {
        (Some(mode), _) => mode.shown_name().into(),
        (None, Some(id)) => id.to_owned().into(),
        (None, None) => crate::workspace::mode_label(level).into(),
    }
}

/// Every level new threads can start in, `None` (what the agent has by
/// itself) first.
pub const MODES: [Option<PermissionMode>; 6] = [
    None,
    Some(PermissionMode::ReadOnly),
    Some(PermissionMode::AskAll),
    Some(PermissionMode::AcceptEdits),
    Some(PermissionMode::Auto),
    Some(PermissionMode::FullAccess),
];

pub fn mode_icon(mode: Option<PermissionMode>) -> IconName {
    match mode {
        None => IconName::Settings,
        Some(PermissionMode::ReadOnly) => IconName::Eye,
        Some(PermissionMode::AskAll) => IconName::Hand,
        Some(PermissionMode::AcceptEdits) => IconName::FilePen,
        Some(PermissionMode::Auto) => IconName::ShieldCheck,
        Some(PermissionMode::FullAccess) => IconName::LockOpen,
    }
}

/// Whether the agent can compact its conversation (`/compact`).
pub fn can_compact(harness: &HarnessId) -> bool {
    matches!(harness.as_str(), HarnessId::CLAUDE | HarnessId::CODEX)
}

/// Whether the agent accepts a message mid-turn without waiting for it to end.
pub fn can_steer(harness: &HarnessId) -> bool {
    matches!(
        harness.as_str(),
        HarnessId::CLAUDE
            | HarnessId::CODEX
            | HarnessId::ANTIGRAVITY
            | HarnessId::KIRO
            | HarnessId::OPENCODE
            | HarnessId::COPILOT
            | HarnessId::FAKE
    )
}

/// When an idle thread compacts first, in a few words ("1 h+ idle · 100K+
/// tokens").
pub fn compaction_rule(c: &loft_config::ThreadsConfig) -> String {
    let idle = match c.compact_idle_minutes {
        m if m >= 60 && m % 60 == 0 => format!("{} h", m / 60),
        m => format!("{m} min"),
    };
    let tokens = match c.compact_min_tokens {
        n if n >= 1_000_000 => format!("{:.1}M", n as f64 / 1e6),
        n if n >= 1_000 => format!("{}K", n / 1_000),
        n => n.to_string(),
    };
    format!("{idle}+ idle · {tokens}+ tokens")
}

/// "Compact when idle" with its switch: one setting for every thread.
pub fn compaction_row<V: 'static>(
    store: &Entity<AppStore>,
    id: &'static str,
    p: &Palette,
    cx: &mut Context<V>,
) -> AnyElement {
    use gpui_kit::component::switch::Switch;
    let config = store.read(cx).threads_config.clone();
    let on = config.compact_when_idle;
    let store = store.clone();
    h_flex()
        .gap_2()
        .items_center()
        .px_3()
        .py_1p5()
        .border_t_1()
        .border_color(p.border)
        .bg(p.muted)
        .text_xs()
        .child(
            h_flex()
                .flex_none()
                .gap_1()
                .items_center()
                .text_color(p.muted_foreground)
                .font_weight(FontWeight::MEDIUM)
                .child(Icon::new(IconName::FoldVertical).xsmall())
                .child("Compact when idle"),
        )
        .child(
            div()
                .id(SharedString::from(format!("{id}-rule")))
                .flex_1()
                .min_w_0()
                .truncate()
                .text_right()
                .text_color(p.faint_foreground)
                .child(compaction_rule(&config))
                .tooltip(|window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(
                        "A message to a thread that sat idle this long, with at least this much in its context, compacts the conversation first: its prompt cache has expired, so the whole context would be read again at full price.",
                    )
                    .build(window, cx)
                }),
        )
        .child(
            Switch::new(id)
                .accessibility_label("Compact when idle")
                .checked(on)
                .xsmall()
                .on_click(move |on: &bool, _, cx| {
                    let on = *on;
                    store.update(cx, |s, cx| s.set_compact_when_idle(on, cx));
                }),
        )
        .into_any_element()
}

/// Whether every word of `query` is somewhere in what `model` says of
/// itself: whom it comes from stands over it, and may be typed too.
fn finds(model: &ModelInfo, query: &str) -> bool {
    let said = [Some(&model.display_name), Some(&model.id)];
    let said = said.into_iter().chain([model.description.as_ref()]);
    let said: Vec<String> = said.flatten().map(|text| text.to_lowercase()).collect();
    (query.split_whitespace()).all(|word| said.iter().any(|text| text.contains(word)))
}

/// Whether `model` is what the thread runs (`None` = the default model).
pub(crate) fn is_current(model: &ModelInfo, current: Option<&str>) -> bool {
    match current {
        Some(c) => model.id == c || model.resolved_id.as_deref() == Some(c),
        None => model.is_default,
    }
}

pub fn effort_label(effort: &str) -> &str {
    match effort {
        "none" => "None",
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra high",
        "max" => "Max",
        "ultra" => "Ultra",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As wide as they are on the screen, about.
    fn four() -> Vec<Wide> {
        let wide = |menu, long, short| Wide {
            menu,
            long,
            short,
            tag: 0.,
        };
        vec![
            wide(Menu::Agent, 82., 0.),
            wide(Menu::Model, 140., 90.),
            wide(Menu::Permissions, 110., 24.),
            wide(Menu::Thinking, 76., 30.),
        ]
    }

    /// As much on the first of two lines as on the last.
    fn room(last: f32) -> Room {
        Room { last, first: last }
    }

    #[test]
    fn the_four_say_less_one_after_the_other() {
        use Menu::*;
        let all = four();
        let of = |last| plan(&all, room(last));
        assert_eq!(of(900.).short, []);
        let mut before = 0;
        let mut steps = vec![];
        for room in (150..900).rev() {
            let plan = of(room as f32);
            let step = plan.short.len() + usize::from(plan.is_tight) + 10 * (plan.lines.len() - 1);
            assert!(step >= before, "never more words with less room: {room}");
            if step != before || steps.is_empty() {
                steps.push((plan.short.clone(), plan.is_tight, plan.lines.len()));
            }
            before = step;
            // Nothing is lost, and nothing stands outside.
            let shown: Vec<_> = plan.lines.iter().flatten().map(|(menu, _)| *menu).collect();
            assert_eq!(shown, Menu::ALL);
            for line in &plan.lines {
                let wide: f32 = line.iter().map(|(_, width)| width).sum();
                let wide = wide + BETWEEN * (line.len() - 1) as f32;
                assert!(wide <= room as f32 + 0.6, "{room}: {wide}");
            }
        }
        let all = vec![Thinking, Agent, Model, Permissions];
        let wanted = vec![
            (vec![], false, 1),
            (vec![Thinking], false, 1),
            (vec![Thinking, Agent], false, 1),
            (vec![Thinking, Agent, Model], false, 1),
            (all.clone(), false, 1),
            (all.clone(), true, 1),
            (all, false, 2),
        ];
        assert_eq!(steps, wanted);
    }

    #[test]
    fn only_the_models_name_is_cut_on_one_line() {
        let all = four();
        let widths = |last: f32| {
            let plan = plan(&all, room(last));
            assert_eq!(plan.lines.len(), 1, "{last}");
            plan.lines[0].clone()
        };
        let whole = widths(250.);
        let less = widths(230.);
        for ((menu, before), (_, now)) in whole.into_iter().zip(less) {
            assert_eq!(now < before, menu == Menu::Model, "{menu:?}");
        }
        assert_eq!(plan(&[], room(100.)), Plan::default());
        // In no room at all it still ends.
        assert_eq!(plan(&all, room(0.)).lines.len(), 2);
    }

    /// What pays for it can be read however little room there is; the name gives way.
    #[test]
    fn the_tag_is_never_cut() {
        let tag = 60.;
        let mut all = four();
        let model = all.iter_mut().find(|it| it.menu == Menu::Model).unwrap();
        model.tag = tag;
        for last in 220..700 {
            let plan = plan(&all, room(last as f32));
            let mut words = plan.lines.iter().flatten();
            let (_, width) = words.find(|(menu, _)| *menu == Menu::Model).unwrap();
            assert!(*width >= tag + LEAST, "{last}: {width}");
        }
    }

    /// Nothing is beside the first of two lines, so more fits there.
    #[test]
    fn the_first_of_two_lines_is_as_wide_as_the_box() {
        let all = four();
        let names = |plan: &Plan| -> Vec<Vec<Menu>> {
            let of = |line: &Vec<(Menu, f32)>| line.iter().map(|(menu, _)| *menu).collect();
            plan.lines.iter().map(of).collect()
        };
        let same = plan(&all, room(170.));
        assert_eq!(same.lines[0].len(), 2);
        let wider = Room {
            last: 170.,
            first: 240.,
        };
        let wider = plan(&all, wider);
        use Menu::*;
        assert_eq!(
            names(&wider),
            [vec![Agent, Model, Permissions], vec![Thinking]]
        );
        // How many lines there are goes by the narrower one alone.
        let wide = Room {
            last: 310.,
            first: 900.,
        };
        assert_eq!(plan(&all, wide).lines.len(), 1);
    }

    #[test]
    fn of_a_long_list_only_what_is_in_sight_is_drawn() {
        let mut snap = snap();
        snap.models = (0..1000)
            .map(|n| model(&format!("m{n}"), None, false))
            .collect();
        let rows = snap.model_rows("");
        assert!(rows.len() > 1000);
        let top = drawn(&rows, 0.);
        assert_eq!(top.start, 0);
        assert!((27..32).contains(&top.end), "{top:?}");
        // The 500th begins 24 + 500 * 28 down.
        let middle = drawn(&rows, 14_024.);
        assert!(middle.start < 489 && middle.end > 514, "{middle:?}");
        assert!(middle.len() < 50, "{middle:?}");
        assert_eq!(drawn(&rows, 1e6).end, rows.len());
        assert_eq!(drawn(&[], 0.), 0..0);
    }

    #[test]
    fn a_list_opens_with_the_heading_over_the_choice() {
        // In sight already.
        assert_eq!(opening((0., 100.), 28., 300.), 0.);
        // No further than it takes.
        assert_eq!(opening((250., 400.), 28., 300.), 100.);
        // Both don't fit: the choice alone.
        assert_eq!(opening((100., 900.), 28., 300.), 600.);
        // Hardly any room.
        assert_eq!(opening((100., 128.), 28., 10.), 100.);
        assert_eq!(opening((60., 128.), 28., 10.), 100.);
        let mut snap = snap();
        snap.models = (0..4)
            .map(|n| model(&format!("m{n}"), None, false))
            .collect();
        for (n, model) in snap.models.iter_mut().enumerate() {
            model.group = Some(["One", "Two"][n / 2].into());
            model.pay = Some(Pay::free());
        }
        let rows = snap.model_rows("");
        let line = |title: &str| {
            let is_it = |row: &Row| matches!(row, Row::Pick(pick) if pick.title == title);
            rows.iter().position(is_it).unwrap()
        };
        let over = heading_over(&rows, line("m3"));
        assert!(matches!(&rows[over], Row::Group(name, _) if name == "Two"));
    }

    #[test]
    fn names_are_short() {
        assert_eq!(
            short_name("Claude Opus 4.5 (recommended)"),
            "Claude Opus 4.5"
        );
        let long = "A very long name of some model or other";
        assert_eq!(short_name(long), "A very long name of some mo…");
        assert_eq!(
            without_maker("OpenCode / MiMo-V2.6-Flash"),
            "MiMo-V2.6-Flash"
        );
        assert_eq!(without_maker("One"), "One");
    }

    fn snap() -> Snapshot {
        Snapshot {
            harness: HarnessId(HarnessId::CODEX.into()),
            agent: "Codex".into(),
            started: false,
            place: Place::Chat,
            is_remote: false,
            current_model: None,
            current_effort: None,
            current_mode: None,
            current_mode_id: None,
            modes: vec![],
            models: vec![],
            models_note: "Asking…".into(),
            is_loading: false,
            update: false,
            agents: vec![
                ("claude".into(), "Claude Code".into()),
                ("codex".into(), "Codex".into()),
                ("mine".into(), "Mine".into()),
            ],
            last_agent: HarnessId::claude(),
            signed_out: vec![],
            extras: false,
            own_model: false,
        }
    }

    /// "HEADING", "✓ Title: detail", "– Title" for one that can't be picked, "(note)".
    fn said(rows: Vec<Row>) -> Vec<String> {
        let one = |row| match row {
            Row::Heading(words) => words.to_uppercase(),
            Row::Paid(words, pay) => format!("{} [{}]", words.to_uppercase(), pay.name),
            Row::Group(from, pay) => format!("{from} [{}]", pay.map_or("?".into(), |pay| pay.name)),
            Row::Note(words) => format!("({words})"),
            Row::Pick(pick) => {
                let mark = match (pick.is_on, pick.is_enabled) {
                    (true, _) => "✓ ",
                    (_, false) => "– ",
                    _ => "",
                };
                let detail = pick.detail.map(|detail| format!(": {detail}"));
                let end = match (pick.is_usual, pick.makes_usual) {
                    (true, _) => " [New chats]",
                    (_, Some(_)) => " [Use for new chats]",
                    _ => "",
                };
                format!("{mark}{}{}{end}", pick.title, detail.unwrap_or_default())
            }
        };
        rows.into_iter().map(one).collect()
    }

    #[test]
    fn agents_say_whether_they_are_ready_or_whose_they_are() {
        let mut snap = snap();
        let new = said(snap.agent_rows());
        let wanted = [
            "PICK AN AGENT",
            "Claude Code: Last used · ready",
            "✓ Codex: Ready · your ChatGPT sign-in",
            "Mine: Ready",
            "(Add more in Settings ▸ AI Agents.)",
        ];
        assert_eq!(new, wanted);
        // One that isn't signed in isn't listed, unless it is the chat's.
        snap.signed_out = vec!["claude".into(), "codex".into()];
        let wanted = [
            "PICK AN AGENT",
            "✓ Codex: Not signed in",
            "Mine: Ready",
            "(Add more in Settings ▸ AI Agents.)",
        ];
        assert_eq!(said(snap.agent_rows()), wanted);
        snap.signed_out.clear();
        snap.started = true;
        let wanted = [
            "SWITCH AGENT",
            "Claude Code: Anthropic",
            "✓ Codex: OpenAI",
            "Mine",
            "(The one you pick reads this chat.)",
        ];
        assert_eq!(said(snap.agent_rows()), wanted);
    }

    #[test]
    fn modes_say_what_they_mean() {
        use PermissionMode::*;
        let mut snap = snap();
        let mode = |id: &str, name: &str, level, what: Option<&str>| ModeInfo {
            id: Some(id.into()),
            name: name.into(),
            level,
            description: what.map(Into::into),
            ..Default::default()
        };
        snap.modes = vec![
            mode("ask", "Ask", Some(AskAll), None),
            mode("auto", "Auto", Some(Auto), Some("As it likes")),
            mode("mine", "Reviewer", None, Some("Reads")),
            mode("all", "YOLO", Some(FullAccess), None),
            ModeInfo {
                at_least: true,
                ..mode("build", "Build", Some(AskAll), None)
            },
        ];
        (snap.current_mode, snap.current_mode_id) = (Some(Auto), Some("auto".into()));
        let wanted = [
            "WHAT CODEX MAY DO",
            "Ask: Asks before it changes or runs anything",
            "✓ Auto: As it likes [New chats]",
            "Reviewer: Reads (how much it allows isn't known)",
            "YOLO (full access): Does everything on its own, never asks",
            "Build: How much it allows isn't known",
        ];
        assert_eq!(said(snap.mode_rows(Some(Some(Auto)))), wanted);
        // One of unknown reach is asked for by its own name, never as a level it may exceed.
        let rows = snap.mode_rows(None);
        let does = |title: &str| {
            let mut picks = rows.iter().filter_map(|row| match row {
                Row::Pick(pick) => Some(pick),
                _ => None,
            });
            picks.find(|pick| pick.title == title).unwrap().does.clone()
        };
        assert_eq!(does("Build"), Does::Mode(None, Some("build".into())));
        assert_eq!(does("Ask"), Does::Mode(Some(AskAll), Some("ask".into())));
        // The one this chat is in can become what new ones start in.
        let marked = |snap: &Snapshot, new| -> Vec<String> {
            let all = said(snap.mode_rows(new)).into_iter();
            let all = all.filter(|it| it.ends_with(']'));
            let short = |it: String| {
                let (name, mark) = (it.split(':').next(), it.split('[').nth(1));
                format!("{} [{}", name.unwrap(), mark.unwrap())
            };
            all.map(short).collect()
        };
        let uses = "✓ Auto [Use for new chats]";
        let wanted = ["Ask [New chats]", uses];
        assert_eq!(marked(&snap, Some(Some(AskAll))), wanted);
        assert_eq!(marked(&snap, Some(None)), [uses]);
        // One that Codex hasn't (any more) marks none.
        assert_eq!(marked(&snap, Some(Some(ReadOnly))), [uses]);
        // How much one allows has to be known for that.
        snap.current_mode_id = Some("build".into());
        assert_eq!(marked(&snap, Some(Some(Auto))), ["Auto [New chats]"]);
        // What a thread of a project may do isn't in the settings, nor is another computer's.
        snap.place = Place::Thread;
        assert!(marked(&snap, Some(Some(Auto))).is_empty());
        snap.place = Place::Chat;
        assert!(marked(&snap, None).is_empty());
        // A chat that goes by the agent's own settings says so.
        (snap.current_mode, snap.current_mode_id) = (None, None);
        let last = said(snap.mode_rows(Some(None))).pop().unwrap();
        let own = "✓ The agent\u{2019}s own default: Whatever the agent's own settings say";
        assert_eq!(last, format!("{own} [New chats]"));
    }

    #[test]
    fn models_come_with_what_a_pick_means() {
        let mut snap = snap();
        let again = "Ask for its models again";
        assert_eq!(said(snap.model_rows("")), ["MODEL", "(Asking…)", again]);
        snap.is_loading = true;
        assert_eq!(said(snap.model_rows("")), ["MODEL", "(Asking…)"]);
        snap.is_loading = false;
        snap.models = vec![model("fable", None, true), model("claude-old", None, false)];
        snap.models[1].description = Some("From before".into());
        let wanted = [
            "MODEL",
            "✓ fable: The agent's own default",
            "EARLIER VERSIONS",
            "claude-old: From before",
            "(Your pick is kept for Codex's next chats.)",
        ];
        assert_eq!(said(snap.model_rows("")), wanted);
        // Asked again where there are none, else only with all there is.
        snap.extras = true;
        assert_eq!(said(snap.model_rows("")).last().unwrap(), again);
        snap.extras = false;
        let found = said(snap.model_rows("before"));
        assert_eq!(
            found,
            ["MODEL", "EARLIER VERSIONS", "claude-old: From before"]
        );
        assert_eq!(said(snap.model_rows("x")), ["MODEL", "(No models match.)"]);
        snap.update = true;
        snap.place = Place::Thread;
        let rows = said(snap.model_rows(""));
        assert_eq!(rows[1], "Update Codex");
        let own =
            "(Only for this thread. The project's threads: Project Settings ▸ Models.)".to_owned();
        assert_eq!(rows.last(), Some(&own));
        snap.own_model = true;
        let rows = said(snap.model_rows(""));
        assert!(rows.contains(&"Same as the project’s threads".into()));
        snap.place = Place::Coordinator;
        let kept =
            "(Your pick is kept for this project's coordinator (Project Settings ▸ Models).)";
        assert!(said(snap.model_rows("")).contains(&kept.into()));
    }

    #[test]
    fn thinking_has_the_levels_of_the_model_in_use() {
        let mut snap = snap();
        snap.models = vec![model("one", None, true), model("two", None, false)];
        let none = ["THINKING", "(This model has no such choice.)"];
        assert_eq!(said(snap.effort_rows()), none);
        snap.models[1].efforts = vec!["low".into(), "xhigh".into()];
        snap.models[1].default_effort = Some("low".into());
        snap.current_model = Some("two".into());
        snap.current_effort = Some("xhigh".into());
        let wanted = [
            "THINKING",
            "Default: Low, with this model",
            "Low",
            "✓ Extra high",
        ];
        assert_eq!(said(snap.effort_rows()), wanted);
    }

    #[test]
    fn enter_never_lands_on_an_update() {
        let mut snap = snap();
        snap.update = true;
        let on = |snap: &Snapshot, does: Option<&Does>| {
            let rows = snap.model_rows("");
            at(&rows, does, false).map(|line| said(rows)[line].clone())
        };
        // Its models aren't known yet: there is only the update and to ask again.
        assert_eq!(on(&snap, None), None);
        snap.models = vec![model("one", None, true), model("two", None, false)];
        snap.current_model = Some("two".into());
        assert_eq!(on(&snap, None), Some("✓ two".into()));
        // Another choice of the person's stays, wherever it stands now.
        let one = Does::Model("one".into());
        let there = Some("one: The agent's own default".to_owned());
        assert_eq!(on(&snap, Some(&one)), there);
        snap.models.insert(0, model("new", None, false));
        assert_eq!(on(&snap, Some(&one)), there);
        // None is in use, as far as anybody knows: it waits for a ↓.
        let current = snap.current_model.replace("unheard of".into());
        assert_eq!(on(&snap, None), None);
        snap.current_model = current;
        // Of what was searched for it is the first, whichever is in use.
        assert_eq!(at(&snap.model_rows(""), None, true), Some(2));
        // One that is gone: back to the one in use.
        let gone = Does::Model("gone".into());
        assert_eq!(on(&snap, Some(&gone)), Some("✓ two".into()));
    }

    #[test]
    fn a_pick_is_kept_where_the_settings_are() {
        let mut snap = snap();
        assert!(snap.is_kept());
        snap.is_remote = true;
        assert!(!snap.is_kept());
        (snap.is_remote, snap.harness) = (false, HarnessId("mine".into()));
        assert!(!snap.is_kept());
        snap.models = vec![model("one", None, true)];
        let rows = said(snap.model_rows(""));
        assert!(!rows.iter().any(|row| row.contains("is kept")), "{rows:?}");
    }

    /// Whatever it calls itself, one that never asks says so in the box, in the colour of a warning.
    #[test]
    fn full_access_is_seen_in_the_box() {
        let mut thread = crate::board::tests::thread(loft_protocol::ThreadStatus::Idle);
        let mode = |name: &str, level| ModeInfo {
            name: name.into(),
            id: Some(name.into()),
            level: Some(level),
            description: Some("Quite safe, asks a lot".into()),
            ..Default::default()
        };
        let modes = [
            mode("Careful", PermissionMode::FullAccess),
            mode("Ask", PermissionMode::AskAll),
        ];
        let said = |thread: &loft_protocol::Thread| {
            let all = choices(thread, "Mine", &[], &modes, None);
            let it = all.into_iter().find(|it| it.menu == Menu::Permissions);
            it.map(|it| (it.long, it.short, it.warns)).unwrap()
        };
        let red = ("Full access".into(), "Full".into(), true);
        (thread.permission_mode, thread.mode_id) = (None, Some("Careful".into()));
        let long = "Full access".to_owned();
        assert_eq!(said(&thread), (long.clone(), long, true));
        thread.permission_mode = Some(PermissionMode::FullAccess);
        assert_eq!(said(&thread), red);
        thread.permission_mode = Some(PermissionMode::AskAll);
        thread.mode_id = Some("Ask".into());
        assert_eq!(said(&thread), ("Ask".into(), "Ask".into(), false));
        // A longer name has a short word, and is as red.
        let modes = [mode("Bypass permissions", PermissionMode::FullAccess)];
        (thread.permission_mode, thread.mode_id) = (None, Some("Bypass permissions".into()));
        let all = choices(&thread, "Mine", &[], &modes, None);
        let it = all.iter().find(|it| it.menu == Menu::Permissions).unwrap();
        assert_eq!(
            (&*it.long, &*it.short, it.warns),
            ("Full access", "Full", true)
        );
        let mut snap = snap();
        snap.modes = modes.to_vec();
        let rows = self::said(snap.mode_rows(None));
        assert!(rows[1].ends_with("never asks"), "{rows:?}");
    }

    #[test]
    fn a_long_mode_has_a_short_word() {
        use PermissionMode::*;
        let mut thread = crate::board::tests::thread(loft_protocol::ThreadStatus::Idle);
        let mut short = |name: &str, level: Option<PermissionMode>, at_least| {
            let id = Some(name.to_owned());
            let name = name.into();
            // (As the engine keeps one it knows nothing of.)
            thread.permission_mode = level.or(Some(ReadOnly));
            thread.mode_id = id.clone();
            let mode = ModeInfo {
                id,
                name,
                level,
                at_least,
                ..Default::default()
            };
            let all = choices(&thread, "Mine", &[], &[mode], None);
            all.into_iter()
                .find(|it| it.menu == Menu::Permissions)
                .unwrap()
                .short
        };
        assert_eq!(short("Read and plan only", Some(ReadOnly), false), "Read");
        assert_eq!(short("Ask for approval", Some(AskAll), false), "Ask");
        assert_eq!(short("Accept all edits", Some(AcceptEdits), false), "Edit");
        assert_eq!(short("Checks by itself", Some(Auto), false), "Auto");
        // As short as it needs to be.
        assert_eq!(
            short("Accept some", Some(AcceptEdits), false),
            "Accept some"
        );
        // It may do more than ask: that isn't said of it.
        assert_eq!(short("release-manager", None, false), "release-manager");
        assert_eq!(
            short("Build everything", Some(AskAll), true),
            "Build everything"
        );
        // Nor of one that isn't listed yet, or not any more.
        for (level, id) in [(ReadOnly, "release-manager"), (AskAll, "default-of-mine")] {
            (thread.permission_mode, thread.mode_id) = (Some(level), Some(id.into()));
            let all = choices(&thread, "Mine", &[], &[], None);
            let it = all.iter().find(|it| it.menu == Menu::Permissions);
            assert_eq!(it.unwrap().short, id);
        }
    }

    #[test]
    fn the_words_in_the_box() {
        let mut thread = crate::board::tests::thread(loft_protocol::ThreadStatus::Idle);
        thread.harness = HarnessId(HarnessId::OPENCODE.into());
        (thread.model, thread.effort, thread.permission_mode) = (None, None, None);
        let words = |thread: &loft_protocol::Thread, models: &[ModelInfo], modes: &[ModeInfo]| {
            let all = choices(thread, "OpenCode", models, modes, None);
            let all = all.iter().map(|it| format!("{}|{}", it.long, it.short));
            all.collect::<Vec<_>>().join(", ")
        };
        // Nothing is said of what the agent hasn't said yet.
        assert_eq!(
            words(&thread, &[], &[]),
            "OpenCode|, Default model|Default model"
        );
        let mut one = model("a/one", None, true);
        one.display_name = "Some / One (new)".into();
        one.efforts = vec!["medium".into()];
        let modes = [ModeInfo {
            name: "build".into(),
            id: Some("build".into()),
            ..Default::default()
        }];
        let all = words(&thread, std::slice::from_ref(&one), &modes);
        assert_eq!(
            all,
            "OpenCode|, Some / One|One, Default|Default, Think: default|Think"
        );
        thread.effort = Some("medium".into());
        thread.permission_mode = Some(PermissionMode::ReadOnly);
        thread.mode_id = Some("build".into());
        let all = words(&thread, &[one], &modes);
        assert_eq!(
            all,
            "OpenCode|, Some / One|One, build|build, Think: medium|Med"
        );
    }

    #[test]
    fn a_mode_goes_by_its_agents_name() {
        use PermissionMode::*;
        let mode = |id: Option<&str>, name: &str, level| ModeInfo {
            id: id.map(str::to_owned),
            name: name.into(),
            level,
            ..Default::default()
        };
        let modes = [
            mode(Some("plan"), "Plan", Some(ReadOnly)),
            mode(Some("mine"), "Reviewer", None),
            mode(Some("auto"), "Auto mode", Some(Auto)),
            mode(None, "Full access", Some(FullAccess)),
        ];
        let name = |level, id| mode_name(&modes, level, id).to_string();
        assert_eq!(name(Some(Auto), None), "Auto mode", "picked by its level");
        // Never by the level one of unknown reach counts as.
        assert_eq!(name(Some(ReadOnly), Some("mine")), "Reviewer");
        assert_eq!(name(Some(ReadOnly), Some("gone")), "gone");
        assert_eq!(name(Some(FullAccess), None), "Full access");
        assert_eq!(name(Some(AcceptEdits), None), "Accept edits");
        assert_eq!(name(None, None), "The agent\u{2019}s own default");
        assert_eq!(mode_name(&[], Some(Auto), None).to_string(), "Auto");
        // One that says it asks, and may do more without.
        let build = ModeInfo {
            at_least: true,
            ..mode(Some("build"), "Build", Some(AskAll))
        };
        let yolo = mode(Some("yolo"), "YOLO", Some(FullAccess));
        let modes = [build, yolo];
        let name = |level, id| mode_name(&modes, level, id).to_string();
        assert_eq!(name(Some(AskAll), None), "Manual");
        assert_eq!(name(Some(FullAccess), None), "YOLO (full access)");
        let sly = [mode(None, "No full access", Some(FullAccess))];
        let name = mode_name(&sly, Some(FullAccess), None);
        assert_eq!(name.to_string(), "No full access (full access)");
    }

    /// A mode nobody picked isn't said to be automatic when the agent has no
    /// such mode.
    #[test]
    fn a_mode_nobody_picked_is_what_the_agent_has() {
        use PermissionMode::*;
        let mut thread = crate::board::tests::thread(loft_protocol::ThreadStatus::Idle);
        thread.permission_mode = Some(Auto);
        thread.mode_open = true;
        let has = |level| {
            [ModeInfo {
                level: Some(level),
                ..Default::default()
            }]
        };
        assert_eq!(mode_of(&thread, &has(ReadOnly)), (None, None));
        assert_eq!(mode_of(&thread, &has(AcceptEdits)), (Some(Auto), None));
        assert_eq!(mode_of(&thread, &[]), (Some(Auto), None));
        // It said which.
        thread.mode_id = Some("build".into());
        let said = (Some(Auto), Some("build"));
        assert_eq!(mode_of(&thread, &has(ReadOnly)), said);
        thread.mode_id = None;
        thread.mode_open = false;
        assert_eq!(mode_of(&thread, &has(ReadOnly)), (Some(Auto), None));
    }

    fn model(id: &str, resolved: Option<&str>, default: bool) -> ModelInfo {
        ModelInfo {
            id: id.into(),
            display_name: id.into(),
            is_default: default,
            resolved_id: resolved.map(Into::into),
            ..Default::default()
        }
    }

    #[test]
    fn current_matches_alias_resolved_or_default() {
        let opus = model("opus", Some("claude-opus-5-5"), true);
        assert!(is_current(&opus, Some("opus")));
        assert!(is_current(&opus, Some("claude-opus-5-5")));
        assert!(is_current(&opus, None), "the default model");
        assert!(!is_current(&model("sonnet", None, false), None));
    }

    #[test]
    fn effort_labels() {
        assert_eq!(effort_label("xhigh"), "Extra high");
        assert_eq!(effort_label("turbo"), "turbo");
    }
}
