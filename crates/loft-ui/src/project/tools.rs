// Changed for Aere Agents: new here.
//! A project's own tools (MCP servers): how each is shown, what can be done with one, and the card that adds or changes one. The card tries the
//! tool before it is added, as an agent would start it, and says what it found. A key is typed into a field that shows dots, goes to the
//! engine, and never comes back: changing a tool offers to replace it, not to read it.
//!
//! What a tool is called, and what is said about it, can be anybody's words: shown as text, on its line.

use super::when_done;
use crate::store::{AppStore, StoreEvent, request_in};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use loft_protocol::{
    ContextChange, ErrorBody, ErrorCode, ProjectId, ProjectTool, Request, Response, SecretString,
    ToolDraft, ToolFound, ToolKey,
};
use std::rc::Rc;

const NAME_CHARACTERS: usize = 100;
const WORDS_CHARACTERS: usize = 1_000;
/// As many as the engine takes.
const MAX_KEYS: usize = 6;
/// So many of the names of what a tool has are told.
const MAX_NAMES: usize = 40;

/// How it stands with the person's sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SignIn {
    /// It never asked for one.
    None,
    Wanted,
    /// They are signed in, and it needs them to do it again.
    WantsMore,
    /// Its page is open.
    Waiting,
    Done,
}

impl SignIn {
    pub fn of(tool: &ProjectTool) -> Self {
        let is = &tool.sign_in;
        match (is.is_waiting, is.is_wanted && tool.is_on, is.is_done) {
            (true, ..) => Self::Waiting,
            (_, true, true) => Self::WantsMore,
            (_, true, false) => Self::Wanted,
            (_, _, true) => Self::Done,
            _ => Self::None,
        }
    }

    pub fn is_wanted(self) -> bool {
        matches!(self, Self::Wanted | Self::WantsMore)
    }
}

/// How a tool is shown.
#[derive(Debug, PartialEq)]
pub(crate) struct Look {
    pub name: String,
    /// "14 tools · this project only", "Couldn’t start: …".
    pub line: String,
    /// "Runs npx · 1 key", "example.com · signed in".
    pub detail: String,
    /// It doesn't work, or wants the person.
    pub is_bad: bool,
    pub sign_in: SignIn,
}

/// "2 tools"
pub(crate) fn count_of(count: usize) -> String {
    format!("{count} {}", if count == 1 { "tool" } else { "tools" })
}

pub(crate) fn on_a_line(words: &str) -> String {
    crate::command_text::words_on_a_line(words, WORDS_CHARACTERS)
}

pub(crate) fn called(name: &str) -> String {
    crate::command_text::words_on_a_line(name, NAME_CHARACTERS)
}

/// What a command starts, without the folders it is in.
fn program(command: &str) -> &str {
    let command = command.trim();
    let first = match command.chars().next() {
        Some(quote @ ('"' | '\'')) => command[1..].split(quote).next(),
        _ => command.split_whitespace().next(),
    };
    super::given::last_part(first.unwrap_or_default())
}

impl Look {
    pub fn of(tool: &ProjectTool) -> Self {
        let sign_in = SignIn::of(tool);
        let line = match (sign_in, &tool.problem, tool.tool_count) {
            _ if !tool.is_on => "Off · chats don’t load it".into(),
            // (Whose page it is isn't the tool's word: that is the browser's address.)
            (SignIn::Waiting, ..) => match &tool.sign_in.at {
                Some(at) => format!("Waiting for you to sign in at {}…", called(at)),
                None => "Opening its page…".into(),
            },
            (SignIn::WantsMore, ..) if tool.sign_in.wants_more => {
                "Sign in again to allow what it needs".into()
            }
            (SignIn::WantsMore, ..) => "Sign in again to use it".into(),
            (SignIn::Wanted, None, Some(_)) => "Sign in to use all of it".into(),
            (SignIn::Wanted, ..) => "Sign in to use it".into(),
            (_, Some(problem), _) => format!("Couldn’t start: {}", on_a_line(problem)),
            (_, None, Some(count)) => format!("{} · this project only", count_of(count as usize)),
            (_, None, None) => "This project only".into(),
        };
        let place = match tool.is_web {
            true => url::Url::parse(tool.target.trim())
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned))
                .unwrap_or_else(|| "A web address".into()),
            false => format!("Runs {}", called(program(&tool.target))),
        };
        let keys = match tool.key_names.len() {
            0 => String::new(),
            1 => " · 1 key".into(),
            count => format!(" · {count} keys"),
        };
        let signed = match tool.sign_in.is_done {
            true => " · signed in",
            false => "",
        };
        let fails = tool.is_on && tool.problem.is_some() && sign_in != SignIn::Waiting;
        Self {
            name: called(&tool.name),
            line,
            detail: format!("{place}{keys}{signed}"),
            is_bad: fails || sign_in.is_wanted(),
            sign_in,
        }
    }
}

/// What stands for a tool, which has no picture.
pub(crate) fn plug(side: f32, p: &Palette) -> gpui_kit::Div {
    super::given::drawing(IconName::Plug, side, p)
}

// -- what can be done with one ------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Act {
    Edit,
    Check,
    SignIn,
    /// Its page was closed, or the person thinks better of it.
    StopSignIn,
    SignOut,
    Turn(bool),
    /// Into the agents' settings it came from.
    MoveBack,
    Remove,
}

/// Where a menu of something the project has comes up.
#[derive(Clone, Copy)]
pub(crate) struct At {
    pub is_elsewhere: bool,
    /// Its project was put away: what it has can be seen and taken out, not changed.
    pub is_away: bool,
}

impl At {
    pub fn of(project: &ProjectId, store: &AppStore) -> Self {
        let project = store.project(project);
        Self {
            is_elsewhere: store.is_elsewhere(),
            is_away: project.is_some_and(|project| project.is_archived),
        }
    }
}

/// Items of a menu that do something with it.
pub(crate) fn items(
    acts: impl Fn(Act, &mut Window, &mut App) + 'static,
) -> impl Fn(&'static str, IconName, Act) -> PopupMenuItem {
    let acts = Rc::new(acts);
    move |words, icon, act| {
        let acts = acts.clone();
        let item = PopupMenuItem::new(words).icon(icon);
        item.on_click(move |_, window, cx| acts(act, window, cx))
    }
}

/// What can be done about a sign-in. (The page answers to the computer the engine is on.)
pub(crate) fn sign_in_items(
    menu: PopupMenu,
    is: SignIn,
    is_elsewhere: bool,
    item: &impl Fn(&'static str, IconName, Act) -> PopupMenuItem,
) -> PopupMenu {
    match is {
        SignIn::Wanted if !is_elsewhere => menu.item(item("Sign In…", IconName::User, Act::SignIn)),
        SignIn::WantsMore | SignIn::Done if !is_elsewhere => {
            menu.item(item("Sign In Again…", IconName::User, Act::SignIn))
        }
        SignIn::Waiting => menu.item(item("Cancel Sign-In", IconName::X, Act::StopSignIn)),
        _ => menu,
    }
}

/// The menu of a tool, in a list or on its picture.
pub(crate) fn menu(
    menu: PopupMenu,
    tool: &ProjectTool,
    at: At,
    acts: impl Fn(Act, &mut Window, &mut App) + 'static,
) -> PopupMenu {
    let acts = Rc::new(acts);
    let back = acts.clone();
    let item = items(move |act, window, cx| acts(act, window, cx));
    let remove = item("Remove from Project", IconName::Trash, Act::Remove);
    if at.is_away {
        return menu.item(remove);
    }
    let back = (!tool.moved_from.is_empty()).then(|| {
        let from = tool.moved_from.iter().map(crate::workspace::harness_name);
        let from = super::shared::listed(&from.map(str::to_owned).collect::<Vec<_>>());
        let item = PopupMenuItem::new(format!("Move Back to {from}")).icon(IconName::Undo2);
        item.on_click(move |_, window, cx| back(Act::MoveBack, window, cx))
    });
    let menu = menu
        .item(item("Edit…", IconName::Pencil, Act::Edit))
        .item(item("Check Again", IconName::RefreshCw, Act::Check).disabled(!tool.is_on));
    let menu = sign_in_items(menu, SignIn::of(tool), at.is_elsewhere, &item);
    let menu = match tool.sign_in.is_done {
        true => menu.item(item("Sign Out", IconName::LogOut, Act::SignOut)),
        false => menu,
    };
    let words = if tool.is_on { "Turn Off" } else { "Turn On" };
    let menu = menu.item(item(words, IconName::Power, Act::Turn(!tool.is_on)));
    let menu = match back {
        Some(back) => menu.item(back),
        None => menu,
    };
    menu.separator().item(remove)
}

pub(crate) fn says(message: String, cx: &mut Context<AppStore>) {
    cx.emit(StoreEvent::Notify {
        message,
        error: false,
    });
}

/// A check of a tool whose own line isn't on the screen.
pub(crate) fn says_checking(store: &Entity<AppStore>, name: &str, cx: &mut App) {
    let message = format!("Checking {}…", called(name));
    store.update(cx, |_, cx| says(message, cx));
}

/// Says what trying it came to, to the person who asked. `after`: what else was done.
fn tell(
    store: &mut AppStore,
    name: &str,
    answer: Result<Response, ErrorBody>,
    after: Option<&str>,
    cx: &mut Context<AppStore>,
) {
    // (The person did that, or a newer one says it.)
    if matches!(&answer, Err(err) if err.code == ErrorCode::Stopped) {
        return;
    }
    let (message, is_bad) = came_to(name, answer, after);
    match is_bad {
        true => store.fail(message, cx),
        false => says(message, cx),
    }
}

fn came_to(name: &str, answer: Result<Response, ErrorBody>, after: Option<&str>) -> (String, bool) {
    let done = |words: String| match after {
        Some(after) => (format!("{after} {name}. {words}"), false),
        None => (format!("{name} works: {words}"), false),
    };
    match answer {
        Ok(Response::ToolFound { found }) => match found.problem {
            _ if found.wants_sign_in => (format!("{name} wants you to sign in."), false),
            Some(why) => (format!("{name} couldn’t start: {}", on_a_line(&why)), true),
            None => done(format!("{}.", count_of(found.tools.len()))),
        },
        Ok(_) => (format!("{name} couldn’t be checked."), true),
        Err(err) => (format!("{name}: {}", on_a_line(&err.message)), true),
    }
}

/// Starts it as an agent would. `then`: it is done.
pub(crate) fn check(
    store: &Entity<AppStore>,
    project: &ProjectId,
    tool: &ProjectTool,
    cx: &mut App,
    then: impl FnOnce(&mut App) + 'static,
) {
    let name = called(&tool.name);
    let request = Request::CheckProjectTool {
        project_id: project.clone(),
        tool_id: tool.id.clone(),
    };
    store.update(cx, |store, cx| {
        store.request_result(request, cx, move |store, answer, cx| {
            tell(store, &name, answer, None, cx);
            cx.defer(then);
        });
    });
}

/// Opens the service's page in the person's browser, and hears what comes of it. The engine waits for it, whatever is on the screen here.
pub(crate) fn sign_in(
    store: &Entity<AppStore>,
    project: &ProjectId,
    tool: &str,
    name: &str,
    cx: &mut App,
) {
    let name = called(name);
    let (project_id, tool_id) = (project.clone(), tool.to_owned());
    let start = Request::StartToolSignIn {
        project_id: project_id.clone(),
        tool_id: tool_id.clone(),
    };
    store.update(cx, |store, cx| {
        store.request_result(start, cx, move |store, answer, cx| {
            let url = match answer {
                Ok(Response::ToolSignInPage { url }) => url,
                answer => {
                    tell(store, &name, answer, None, cx);
                    return;
                }
            };
            // (No other account of this computer is to see it.)
            if crate::file_links::opens_outside(&url) {
                crate::settings::web::open_secret_link(cx, &url);
            }
            let finish = Request::FinishToolSignIn {
                project_id,
                tool_id,
            };
            store.request_result(finish, cx, move |store, answer, cx| {
                tell(store, &name, answer, Some("Signed in to"), cx);
            });
        });
    });
}

pub(crate) fn stop_sign_in(
    store: &Entity<AppStore>,
    project: &ProjectId,
    tool: &str,
    cx: &mut App,
) {
    let stop = Request::StopToolSignIn {
        project_id: project.clone(),
        tool_id: tool.to_owned(),
    };
    store.update(cx, |store, cx| store.request(stop, cx, |_, _, _| {}));
}

// -- the card -----------------------------------------------------------------

/// One key: its name, and its value in dots.
struct KeyLine {
    id: usize,
    name: Entity<InputState>,
    value: Entity<InputState>,
    /// Its value is kept: it stays while nothing is typed and the name is the same.
    saved: Option<String>,
    _subs: [Subscription; 2],
}

impl KeyLine {
    fn key(&self, cx: &App) -> ToolKey {
        let name = self.name.read(cx).value().trim().to_owned();
        let value = self.value.read(cx).value();
        let stays = value.is_empty() && self.saved.as_deref() == Some(&*name);
        ToolKey {
            value: (!stays).then(|| SecretString::new(value.trim())),
            name,
        }
    }
}

#[derive(Debug, Default, PartialEq)]
enum Status {
    #[default]
    Idle,
    Checking,
    Works(Vec<String>),
    Failed(String),
    /// It is there, and wants the person to sign in: that comes when it is in the project.
    SignIn(String),
    /// Something in the card is wrong or missing.
    Problem(String),
}

/// "Add a tool" / "Edit tool".
pub(crate) struct ToolCard {
    store: Entity<AppStore>,
    project: ProjectId,
    /// A new one's is made here, and stays through its checks.
    id: String,
    is_new: bool,
    name: Entity<InputState>,
    target: Entity<InputState>,
    keys: Vec<KeyLine>,
    next_key: usize,
    status: Status,
    /// What the last check looked at: the same again needs no second one.
    checked: Option<ToolDraft>,
    is_saving: bool,
    is_open: bool,
    _subs: [Subscription; 2],
}

impl ToolCard {
    fn new(
        store: Entity<AppStore>,
        project: ProjectId,
        tool: Option<&ProjectTool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let words = |hint: &'static str,
                     words: Option<&String>,
                     window: &mut Window,
                     cx: &mut Context<Self>| {
            let words = words.cloned().unwrap_or_default();
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(hint)
                    .default_value(words)
            })
        };
        let name = words("Name, like Discord", tool.map(|t| &t.name), window, cx);
        let target = words(
            "Command or web address",
            tool.map(|t| &t.target),
            window,
            cx,
        );
        let subs = [
            cx.subscribe(&name, Self::typed),
            cx.subscribe(&target, Self::typed),
        ];
        cx.on_release(|this, cx| this.stop(cx)).detach();
        let mut this = Self {
            store,
            project,
            id: tool.map_or_else(|| uuid::Uuid::new_v4().to_string(), |tool| tool.id.clone()),
            is_new: tool.is_none(),
            name,
            target,
            keys: Vec::new(),
            next_key: 0,
            status: Status::Idle,
            checked: None,
            is_saving: false,
            is_open: true,
            _subs: subs,
        };
        for name in tool.iter().flat_map(|tool| &tool.key_names) {
            this.add_key(Some(name.clone()), window, cx);
        }
        this
    }

    fn typed(&mut self, _: Entity<InputState>, event: &InputEvent, cx: &mut Context<Self>) {
        match event {
            InputEvent::Change => self.edited(cx),
            InputEvent::PressEnter { .. } => self.save(cx),
            _ => {}
        }
    }

    fn add_key(&mut self, saved: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.keys.len() >= MAX_KEYS {
            return;
        }
        let hint = match &saved {
            Some(_) => "Saved. Paste to replace it",
            None => "Paste the key",
        };
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Key name")
                .default_value(saved.clone().unwrap_or_default())
        });
        let value = cx.new(|cx| InputState::new(window, cx).placeholder(hint).masked(true));
        let subs = [
            cx.subscribe(&name, Self::typed),
            cx.subscribe(&value, Self::typed),
        ];
        self.keys.push(KeyLine {
            id: self.next_key,
            name,
            value,
            saved,
            _subs: subs,
        });
        self.next_key += 1;
    }

    fn draft(&self, cx: &App) -> ToolDraft {
        let words = |input: &Entity<InputState>| input.read(cx).value().trim().to_owned();
        ToolDraft {
            id: self.id.clone(),
            name: words(&self.name),
            target: words(&self.target),
            keys: self.keys.iter().map(|line| line.key(cx)).collect(),
        }
    }

    /// The last check was of this very tool. (Another name for it needs no second try.)
    fn is_checked(&self, draft: &ToolDraft) -> bool {
        (self.checked.as_ref())
            .is_some_and(|done| done.target == draft.target && done.keys == draft.keys)
    }

    fn is_busy(&self) -> bool {
        self.is_saving || self.status == Status::Checking
    }

    /// What a check said no longer counts.
    fn edited(&mut self, cx: &mut Context<Self>) {
        match self.status {
            Status::Idle | Status::Checking => {}
            Status::Problem(_) => self.status = Status::Idle,
            _ if self.is_checked(&self.draft(cx)) => {}
            _ => self.status = Status::Idle,
        }
        cx.notify();
    }

    fn check(&mut self, then_saves: bool, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        let draft = self.draft(cx);
        self.checked = None;
        self.status = Status::Checking;
        cx.notify();
        let request = Request::CheckToolDraft {
            project_id: self.project.clone(),
            draft: draft.clone(),
        };
        request_in(&self.store.clone(), request, cx, move |this, answer, cx| {
            this.status = match answer {
                Ok(Response::ToolFound { found }) => {
                    this.checked = Some(draft);
                    this.found(found)
                }
                Ok(_) => Status::Idle,
                Err(err) if err.code == ErrorCode::Stopped => Status::Idle,
                // (Something in the card is wrong, or the engine is away.)
                Err(err) => Status::Problem(on_a_line(&err.message)),
            };
            if then_saves && matches!(this.status, Status::Works(_)) {
                this.save(cx);
            }
            cx.notify();
        });
    }

    fn found(&self, found: ToolFound) -> Status {
        match found.problem {
            Some(why) if found.wants_sign_in => Status::SignIn(on_a_line(&why)),
            Some(why) => Status::Failed(on_a_line(&why)),
            None => Status::Works(found.tools),
        }
    }

    /// A tool that wasn't checked as it stands is checked first, and one that doesn't work needs a second press.
    fn save(&mut self, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        let draft = self.draft(cx);
        if !self.is_checked(&draft) || matches!(self.status, Status::Idle | Status::Problem(_)) {
            self.check(true, cx);
            return;
        }
        self.is_saving = true;
        cx.notify();
        let request = Request::ChangeProjectContext {
            project_id: self.project.clone(),
            change: ContextChange::SaveTool { draft },
        };
        request_in(&self.store.clone(), request, cx, |this, answer, cx| {
            this.is_saving = false;
            match answer {
                Ok(_) => this.saved(cx),
                Err(err) => {
                    this.checked = None;
                    this.status = Status::Problem(on_a_line(&err.message));
                }
            }
            cx.notify();
        });
    }

    fn closes(&mut self, cx: &mut Context<Self>) {
        self.is_open = false;
        cx.notify();
    }

    fn saved(&mut self, cx: &mut Context<Self>) {
        self.closes(cx);
        let signs_in = matches!(self.status, Status::SignIn(_));
        if signs_in && !self.store.read(cx).is_elsewhere() {
            let name = self.name.read(cx).value().trim().to_owned();
            let (store, project, id) = (self.store.clone(), self.project.clone(), self.id.clone());
            cx.defer(move |cx| sign_in(&store, &project, &id, &name, cx));
            return;
        }
        self.store.update(cx, |_, cx| {
            let words = "New chats use this now. Open chats do when their agent next starts.";
            says(words.into(), cx);
        });
    }

    /// The card goes: what is being tried is stopped.
    fn stop(&mut self, cx: &mut App) {
        if self.status == Status::Checking {
            let request = Request::StopToolCheck {
                project_id: self.project.clone(),
                tool_id: self.id.clone(),
            };
            (self.store).update(cx, |store, cx| {
                store.request_result(request, cx, |_, _, _| {})
            });
        }
    }
}

/// Opens the card that adds a tool, or changes `tool`.
pub(crate) fn open_card(
    store: &Entity<AppStore>,
    project: &ProjectId,
    tool: Option<&ProjectTool>,
    window: &mut Window,
    cx: &mut App,
) {
    let title = match tool {
        Some(_) => "Edit tool",
        None => "Add a tool",
    };
    let card = cx.new(|cx| ToolCard::new(store.clone(), project.clone(), tool, window, cx));
    let name = card.read(cx).name.clone();
    // It is heard as long as the dialog is there.
    let sub = when_done(&card, |card| card.is_open, |_, _, _| {}, window, cx);
    let left = card.clone();
    let shown = Rc::new((card, sub));
    window.open_dialog(cx, move |dialog, window, _| {
        let left = left.clone();
        dialog
            .centered()
            .w(crate::theme::dialog_width(window, 480.))
            .title(title)
            // (A press beside it would throw away what was typed.)
            .overlay_closable(false)
            .child(shown.0.clone())
            // (↩ is the card's own.)
            .on_ok(|_, _, _| false)
            .on_cancel(move |_, _, cx| {
                left.update(cx, |card, cx| card.closes(cx));
                false
            })
    });
    name.update(cx, |name, cx| name.focus(window, cx));
}

impl Render for ToolCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let is_busy = self.is_busy();
        let named = |name: &'static str, button: Button| {
            #[cfg(all(test, feature = "test-support"))]
            let button = button.debug_selector(move || name.into());
            #[cfg(not(all(test, feature = "test-support")))]
            let _ = name;
            button.cursor_pointer()
        };
        let quiet =
            |words: &'static str| (div().text_sm().text_color(p.muted_foreground)).child(words);
        let is_elsewhere = self.store.read(cx).is_elsewhere();
        let keys: Vec<_> = (self.keys.iter())
            .map(|line| {
                let id = line.id;
                h_flex()
                    .gap(px(6.))
                    .items_center()
                    .child(
                        div()
                            .w(gpui_kit::relative(0.4))
                            .flex_none()
                            .child(Input::new(&line.name).disabled(is_busy)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&line.value).disabled(is_busy)),
                    )
                    .child(
                        Button::new(("remove-key", id))
                            .cursor_pointer()
                            .icon(IconName::X)
                            .ghost()
                            .xsmall()
                            .disabled(is_busy)
                            .tooltip("Remove this key")
                            .debug_selector(|| "remove key".into())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.keys.retain(|line| line.id != id);
                                // (It took the keys away with it.)
                                this.name.update(cx, |name, cx| name.focus(window, cx));
                                this.edited(cx);
                            })),
                    )
            })
            .collect();
        let kept = match is_elsewhere {
            true => "Kept on the computer it runs on.",
            false => "Kept on this computer.",
        };
        let has_keys = !self.keys.is_empty();
        let add_key = named("add key", Button::new("add-key"))
            .label("+ Add a key")
            .ghost()
            .small()
            .disabled(is_busy)
            .on_click(cx.listener(|this, _, window, cx| {
                this.add_key(None, window, cx);
                if let Some(line) = this.keys.last() {
                    (line.name.clone()).update(cx, |name, cx| name.focus(window, cx));
                }
                this.edited(cx);
            }));
        let names: Option<SharedString> = match &self.status {
            Status::Works(tools) if !tools.is_empty() => {
                let names: Vec<_> = tools
                    .iter()
                    .take(MAX_NAMES)
                    .map(|name| called(name))
                    .collect();
                Some(names.join(", ").into())
            }
            _ => None,
        };
        let (said, is_bad) = match &self.status {
            Status::Idle => (None, false),
            Status::Checking => {
                let words = "Checking… The first time can take a minute, while it downloads.";
                (Some(words.to_owned()), false)
            }
            Status::Works(found) => (
                Some(format!("It works: {} found.", count_of(found.len()))),
                false,
            ),
            Status::SignIn(why) if is_elsewhere => (Some(why.clone()), false),
            Status::SignIn(why) => (
                Some(format!("{why} Its page opens in your browser.")),
                false,
            ),
            Status::Failed(why) | Status::Problem(why) => (Some(why.clone()), true),
        };
        let said = said.map(|said| {
            let line = div().id("tool-status").text_sm();
            #[cfg(all(test, feature = "test-support"))]
            let line = line.debug_selector(|| "tool status".into());
            line.text_color(if is_bad { p.danger } else { p.muted_foreground })
                .child(said)
                .when_some(names, |d, names| {
                    d.tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(names.clone()).build(window, cx)
                    })
                })
        });
        let signs_in = matches!(self.status, Status::SignIn(_)) && !is_elsewhere;
        let save = match (&self.status, self.is_new) {
            _ if signs_in && self.is_new => "Add and Sign In",
            _ if signs_in => "Save and Sign In",
            (Status::Failed(_), true) => "Add Anyway",
            (Status::Failed(_), false) => "Save Anyway",
            (_, true) => "Add to Project",
            (_, false) => "Save",
        };
        let check = match self.checked {
            Some(_) => "Check Again",
            None => "Check",
        };
        v_flex()
            .key_context(super::KEY_CONTEXT)
            .gap(px(8.))
            .child(Input::new(&self.name).disabled(is_busy))
            .child(Input::new(&self.target).disabled(is_busy))
            .child(quiet("Like npx -y some-mcp-server"))
            .children(keys)
            .when(self.keys.len() < MAX_KEYS, |d| {
                d.child(h_flex().child(add_key))
            })
            .when(has_keys, |d| d.child(quiet(kept)))
            .children(said)
            .child(
                h_flex()
                    .pt(px(8.))
                    .gap(px(8.))
                    .child(
                        named("check tool", Button::new("check-tool"))
                            .label(check)
                            .disabled(is_busy)
                            .on_click(cx.listener(|this, _, _, cx| this.check(false, cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        named("cancel tool", Button::new("cancel-tool"))
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| this.closes(cx))),
                    )
                    .child(
                        named("save tool", Button::new("save-tool"))
                            .primary()
                            .label(save)
                            .disabled(is_busy)
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loft_protocol::ToolSignIn;

    fn tool(target: &str) -> ProjectTool {
        ProjectTool {
            id: "t".into(),
            name: "Discord".into(),
            target: target.into(),
            is_web: target.starts_with("https:"),
            plugin: None,
            key_names: Vec::new(),
            is_on: true,
            tool_count: None,
            problem: None,
            sign_in: ToolSignIn::default(),
            moved_from: Vec::new(),
        }
    }

    #[test]
    fn a_tool_says_what_it_runs_and_how_it_is() {
        for (target, detail) in [
            ("npx -y some-server", "Runs npx"),
            ("/usr/local/bin/python3 server.py", "Runs python3"),
            ("\"/My Tools/run it\" now", "Runs run it"),
            ("https://example.com/mcp?key=1", "example.com"),
        ] {
            assert_eq!(Look::of(&tool(target)).detail, detail);
        }
        let mut tool = tool("npx x");
        let line = |tool: &ProjectTool| {
            let look = Look::of(tool);
            (look.line, look.is_bad)
        };
        assert_eq!(line(&tool), ("This project only".into(), false));
        tool.tool_count = Some(1);
        tool.key_names = vec!["KEY".into()];
        assert_eq!(line(&tool), ("1 tool · this project only".into(), false));
        assert_eq!(Look::of(&tool).detail, "Runs npx · 1 key");
        tool.problem = Some("It stopped\nright away.".into());
        let (said, is_bad) = line(&tool);
        assert!(said.starts_with("Couldn’t start: It stopped") && !said.contains('\n'));
        assert!(is_bad);
        tool.is_on = false;
        assert_eq!(line(&tool), ("Off · chats don’t load it".into(), false));
    }

    #[test]
    fn a_sign_in_comes_before_what_failed() {
        let mut tool = tool("https://example.com/mcp");
        tool.problem = Some("It wants a sign-in.".into());
        let mut says = |sign_in: ToolSignIn, line: &str, is_bad: bool| {
            tool.sign_in = sign_in;
            let look = Look::of(&tool);
            assert_eq!((&*look.line, look.is_bad), (line, is_bad));
        };
        let wanted = ToolSignIn {
            is_wanted: true,
            ..ToolSignIn::default()
        };
        says(wanted.clone(), "Sign in to use it", true);
        let again = ToolSignIn {
            is_done: true,
            ..wanted
        };
        says(again.clone(), "Sign in again to use it", true);
        let more = ToolSignIn {
            wants_more: true,
            ..again
        };
        says(more.clone(), "Sign in again to allow what it needs", true);
        let waits = ToolSignIn {
            is_waiting: true,
            ..more
        };
        says(waits.clone(), "Opening its page…", false);
        let at = Some("accounts.example.com".into());
        let open = ToolSignIn { at, ..waits };
        let line = "Waiting for you to sign in at accounts.example.com…";
        says(open, line, false);
    }
}
