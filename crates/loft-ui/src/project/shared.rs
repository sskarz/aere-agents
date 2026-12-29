// Changed for Aere Agents: new here.
//! The tools (MCP servers) that the person's agents have in their own settings, for every chat, as a project shows them: "From your agents" in
//! its settings, with a switch for each, and "Add a tool", where one of them moves into the project. What is moved can go back, from its
//! notice or from its menu.
//!
//! The agents' settings are read when one of the two is opened, never before. What is in them stays with the engine: here is only what a tool is
//! called and who has it.

use super::tools::{self, called, on_a_line, says};
use super::{Asking, given, went_away, when_done};
use crate::settings::agent_row::HERE;
use crate::settings::project_card::{block, nothing};
use crate::store::{AppStore, StoreEvent, request_in};
use crate::theme::Palette;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::{Notification, NotificationType};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use loft_protocol::{
    AgentsTool, AgentsTools, ErrorBody, ErrorCode, HarnessId, ProjectId, Request, Response,
};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Duration;
use web_time::Instant;

/// So long a tool that was moved can be moved back from its notice.
const UNDO: Duration = Duration::from_secs(8);
/// So long "Move Here" takes no press: it can come where one was meant for what was there before.
const NO_YES_YET: Duration = Duration::from_millis(700);
/// About five of them. More scroll.
const LIST_HEIGHT: f32 = 250.;
const LOOKING: &str = "Looking at what your agents have…";

/// "Codex and Antigravity"
pub(super) fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

pub(super) fn names<'a>(
    agents: impl IntoIterator<Item = &'a HarnessId>,
    store: &AppStore,
) -> String {
    let names = agents.into_iter().map(|id| called(&store.harness_name(id)));
    listed(&names.collect::<Vec<_>>())
}

/// What is off in the project, by the agent.
type Off = BTreeMap<String, BTreeSet<String>>;
/// How many of its chats have one of those still: by the agent, then the tool.
type Still = BTreeMap<String, BTreeMap<String, u32>>;

/// How one stands in a project.
struct Stands<'a> {
    /// They load it in every chat, whatever the project says.
    stay: Vec<&'a HarnessId>,
    /// The project's chats with them go without it.
    without: Vec<&'a HarnessId>,
    /// So many of these have it still, until they are done.
    still: u32,
    is_on: bool,
}

impl<'a> Stands<'a> {
    fn of(tool: &'a AgentsTool, off: &Off, still: &Still) -> Self {
        let (stay, can): (Vec<_>, Vec<_>) =
            (tool.agents.iter()).partition(|id| tool.always.contains(id));
        let is_off = |id: &&HarnessId| {
            let names = off.get(id.as_str());
            names.is_some_and(|names| names.contains(&tool.name))
        };
        let without: Vec<_> = can.iter().copied().filter(is_off).collect();
        let still = without.iter().filter_map(|id| {
            let names = still.get(id.as_str())?;
            names.get(&tool.name)
        });
        Self {
            still: still.sum(),
            is_on: can.is_empty() || without.len() < can.len(),
            stay,
            without,
        }
    }

    fn can_turn(&self, tool: &AgentsTool) -> bool {
        self.stay.len() < tool.agents.len()
    }

    fn line(&self, tool: &AgentsTool, name: impl Fn(&[&HarnessId]) -> String) -> String {
        let agents = name(&tool.agents.iter().collect::<Vec<_>>());
        let once = match self.still {
            0 => String::new(),
            1 => " once 1 chat is done".into(),
            n => format!(" once {n} chats are done"),
        };
        let comma = if once.is_empty() { "" } else { "," };
        match self.is_on {
            _ if !self.can_turn(tool) => format!("{agents} · can’t be turned off for one project"),
            true if self.without.is_empty() => agents,
            true => format!(
                "{agents} · Off here for {} only{comma}{once}",
                name(&self.without)
            ),
            false if self.stay.is_empty() => format!("{agents} · Off in this project{once}"),
            false => {
                let stay = name(&self.stay);
                format!("Off in this project{once}, but {stay} can’t leave it out")
            }
        }
    }
}

/// What the agents have, for whoever shows it.
pub(super) struct AgentsHave {
    store: Entity<AppStore>,
    project: ProjectId,
    /// `None` until the engine said.
    pub found: Option<AgentsTools>,
    problem: Option<String>,
    asking: Asking,
    was_connected: bool,
    _sub: Subscription,
}

impl AgentsHave {
    /// It looks at once.
    pub fn new(store: Entity<AppStore>, project: ProjectId, cx: &mut Context<Self>) -> Self {
        // What was asked when the engine went is asked again.
        let sub = cx.observe(&store, |this, store, cx| {
            let is_connected = store.read(cx).client().is_some();
            if is_connected && !this.was_connected {
                this.look(cx);
            }
            this.was_connected = is_connected;
        });
        let mut this = Self {
            was_connected: store.read(cx).client().is_some(),
            store,
            project,
            found: None,
            problem: None,
            asking: Asking::default(),
            _sub: sub,
        };
        this.look(cx);
        this
    }

    pub fn look(&mut self, cx: &mut Context<Self>) {
        if !self.asking.begins() {
            return;
        }
        let project_id = self.project.clone();
        let request = Request::AgentsTools { project_id };
        request_in(&self.store.clone(), request, cx, |this, answer, cx| {
            match answer {
                Ok(Response::AgentsTools { found }) => {
                    (this.found, this.problem) = (Some(found), None);
                }
                Ok(_) => {}
                Err(err) if went_away(&this.store, &err, cx) => {}
                Err(err) => this.problem = Some(on_a_line(&err.message)),
            }
            if this.asking.ends() {
                this.look(cx);
            }
            cx.notify();
        });
    }

    /// What is said under them. `some`: when there are any.
    fn note(&self, some: &'static str, cx: &App) -> String {
        if let Some(problem) = &self.problem {
            return problem.clone();
        }
        let Some(found) = &self.found else {
            return LOOKING.into();
        };
        let of_them = match found.tools.is_empty() {
            true => "None.",
            false => some,
        };
        let unread = match names(&found.unread, self.store.read(cx)) {
            names if names.is_empty() => String::new(),
            names => format!("Aere couldn’t read {names}’s settings."),
        };
        let said = [of_them, &unread]
            .into_iter()
            .filter(|said| !said.is_empty());
        said.collect::<Vec<_>>().join(" ")
    }
}

/// "From your agents". `turns`: the person wants the project's chats to have one, or not.
pub(super) fn from_agents(
    have: &AgentsHave,
    (off, still): (&Off, &Still),
    is_away: bool,
    turns: impl Fn(&AgentsTool, bool, &mut Window, &mut App) + 'static,
    p: &Palette,
    cx: &App,
) -> AnyElement {
    let turns = Rc::new(turns);
    let store = have.store.read(cx);
    let found = have.found.iter();
    let tools = found.flat_map(|found| found.tools.iter());
    let rows = tools.enumerate().map(|(ix, tool)| {
        let stands = Stands::of(tool, off, still);
        let line = stands.line(tool, |agents| names(agents.iter().copied(), store));
        let name = called(&tool.name);
        let (turns, of, is_on) = (turns.clone(), tool.clone(), stands.is_on);
        let switch = (stands.can_turn(tool) && !is_away).then(|| {
            let switch = Switch::new(("agents-tool", ix))
                .cursor_pointer()
                .small()
                .checked(is_on)
                .on_click(move |is_on: &bool, window, cx| turns(&of, *is_on, window, cx));
            let switch = div().child(switch);
            #[cfg(all(test, feature = "test-support"))]
            let switch = {
                let name = name.clone();
                switch.debug_selector(move || format!("turn {name}"))
            };
            switch
        });
        let words = v_flex()
            .flex_1()
            .min_w_0()
            .child(given::called(name))
            .child(div().text_sm().text_color(p.muted_foreground).child(line));
        given::line()
            .child(tools::plug(32., p).when(!is_on, |d| d.opacity(0.4)))
            .child(words)
            .children(switch)
            .into_any_element()
    });
    let mut rows: Vec<_> = rows.collect();
    let note = have.note("", cx);
    if !note.is_empty() {
        rows.push(nothing(note, p));
    }
    block("From your agents", rows, p)
}

// -- moving -------------------------------------------------------------------

/// Into the settings it came from. The engine goes on with it, whatever is on the screen here.
pub(super) fn move_back(
    store: &Entity<AppStore>,
    project: &ProjectId,
    tool_id: &str,
    name: &str,
    agents: &[HarnessId],
    cx: &mut App,
) {
    let name = called(name);
    let request = Request::MoveToolBack {
        project_id: project.clone(),
        tool_id: tool_id.to_owned(),
    };
    store.update(cx, |store, cx| {
        let agents = names(agents, store);
        says(format!("Moving {name} back to {agents}…"), cx);
        store.request_result(request, cx, move |store, answer, cx| match answer {
            Ok(_) => says(format!("{name} is back in {agents}, for every chat."), cx),
            // (How it went isn't known. The lists say it once the engine is there.)
            Err(err) if crate::panel::page::lost_connection(&err) => {}
            Err(err) if err.code == ErrorCode::NotFound => {
                store.fail(format!("{name} isn’t in the project any more."), cx);
            }
            Err(err) => {
                let why = on_a_line(&err.message);
                store.fail(format!("{name} stays here. {why}"), cx);
            }
        });
    });
}

/// A tool that was moved into a project, for its notice.
#[derive(Clone, Debug)]
pub struct Moved {
    project: ProjectId,
    tool_id: String,
    name: String,
    agents: Vec<HarnessId>,
}

/// "Moved GitHub here. …", with Undo for a while.
pub(crate) fn says_moved(
    store: &Entity<AppStore>,
    moved: &Moved,
    window: &mut Window,
    cx: &mut App,
) {
    let said = format!(
        "Moved {} here. Your other chats stop loading it.",
        called(&moved.name)
    );
    let (store, of) = (store.clone(), moved.clone());
    let undo = move |cx: &mut App| {
        move_back(&store, &of.project, &of.tool_id, &of.name, &of.agents, cx);
    };
    says_with_undo(said, moved.tool_id.clone(), "undo move", undo, window, cx);
}

/// A notice of `what`, with Undo for a while.
pub(super) fn says_with_undo(
    said: String,
    what: String,
    selector: &'static str,
    undo: impl Fn(&mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    struct UndoToast;
    let key = SharedString::from(what);
    let undo = Rc::new(undo);
    // (The second press of a double-click comes while the notice goes.)
    let is_undone = Rc::new(std::cell::Cell::new(false));
    let note = Notification::new()
        .id1::<UndoToast>(key.clone())
        .message(said)
        .with_type(NotificationType::Success)
        .action(move |_, _, cx| {
            let (undo, note) = (undo.clone(), cx.entity().downgrade());
            let is_undone = is_undone.clone();
            Button::new("undo")
                .debug_selector(move || selector.into())
                .small()
                .ghost()
                .label("Undo")
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    if is_undone.replace(true) {
                        return;
                    }
                    // (Before the notice of the way back comes.)
                    _ = note.update(cx, |note, cx| note.dismiss(window, cx));
                    undo(cx);
                })
        });
    window.push_notification(note, cx);
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(UNDO).await;
        _ = handle.update(cx, |_, window, cx| {
            window.remove_notification1::<UndoToast>(key, cx);
        });
    })
    .detach();
}

/// "Add a tool": one that an agent already has, or a new one.
pub(crate) struct AddToolCard {
    store: Entity<AppStore>,
    project: ProjectId,
    have: Entity<AgentsHave>,
    /// They can be read since then.
    since: Option<Instant>,
    moving: Option<AgentsTool>,
    /// The one that wasn't moved, and why.
    problem: Option<(AgentsTool, String)>,
    is_open: bool,
    /// The person wants a new one: its card comes after this.
    sets_up: bool,
    _sub: Subscription,
}

impl AddToolCard {
    fn new(store: Entity<AppStore>, project: ProjectId, cx: &mut Context<Self>) -> Self {
        let have = cx.new(|cx| AgentsHave::new(store.clone(), project.clone(), cx));
        // (A press was meant for the row that stood there before.)
        let mut stood = None;
        let sub = cx.observe(&have, move |this, have, cx| {
            let tools = have.read(cx).found.as_ref().map(|found| &found.tools);
            if tools != stood.as_ref() {
                stood = tools.cloned();
                this.since = Some(cx.background_executor().now());
            }
            cx.notify();
        });
        Self {
            store,
            project,
            have,
            since: None,
            moving: None,
            problem: None,
            is_open: true,
            sets_up: false,
            _sub: sub,
        }
    }

    fn moves(&mut self, tool: &AgentsTool, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let stood = self.since.map(|since| now.duration_since(since));
        if self.moving.is_some() || stood.is_none_or(|stood| stood < NO_YES_YET) {
            return;
        }
        self.moving = Some(tool.clone());
        self.problem = None;
        cx.notify();
        let request = Request::MoveToolHere {
            project_id: self.project.clone(),
            name: tool.name.clone(),
            agents: tool.agents.clone(),
            seen: tool.seen.clone(),
        };
        let (card, project, tool) = (cx.weak_entity(), self.project.clone(), tool.clone());
        // (The person may close the card meanwhile: the move goes on, and it is said in the window how it went.)
        self.store.clone().update(cx, |store, cx| {
            store.request_result(request, cx, move |store, answer, cx| {
                let (tool_id, left) = match answer {
                    Ok(Response::ToolMoved { tool_id, left }) => (tool_id, left),
                    Ok(_) => return,
                    Err(err) => {
                        let is_lost = crate::panel::page::lost_connection(&err);
                        let is_said = card.update(cx, |card, cx| {
                            card.wasnt_moved((!is_lost).then_some(&err), cx);
                            card.is_open
                        });
                        // (The engine goes on with it: how it went, the lists say once it is back.)
                        if !is_lost && !is_said.unwrap_or(false) {
                            let (name, why) = (called(&tool.name), on_a_line(&err.message));
                            store.fail(format!("{name} wasn’t moved. {why}"), cx);
                        }
                        return;
                    }
                };
                _ = card.update(cx, |card, cx| card.closes(cx));
                if let Some(why) = left.first() {
                    let (name, why) = (called(&tool.name), on_a_line(why));
                    let said = format!("Moved {name} here, but one agent kept it. {why}");
                    store.fail(said, cx);
                    return;
                }
                cx.emit(StoreEvent::ToolMoved(Moved {
                    project,
                    tool_id,
                    name: tool.name,
                    agents: tool.agents,
                }));
            });
        });
    }

    fn closes(&mut self, cx: &mut Context<Self>) {
        self.is_open = false;
        cx.notify();
    }

    fn wasnt_moved(&mut self, err: Option<&ErrorBody>, cx: &mut Context<Self>) {
        let moving = self.moving.take();
        let why = err.map(|err| on_a_line(&err.message));
        self.problem = moving.zip(why);
        cx.notify();
        // They may have others by now. (Not in here: the store is being changed.)
        let have = self.have.clone();
        cx.defer(move |cx| have.update(cx, |have, cx| have.look(cx)));
    }

    fn sets_up(&mut self, cx: &mut Context<Self>) {
        self.sets_up = self.is_open;
        self.closes(cx);
    }

    fn row(&self, ix: usize, tool: &AgentsTool, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let name = called(&tool.name);
        let agents = names(&tool.agents, self.store.read(cx));
        let small = |words: String| div().text_size(px(12.)).child(words);
        let problem = self.problem.as_ref().filter(|(of, _)| of == tool);
        let why = match (&tool.obstacle, problem) {
            (Some(why), _) => {
                let words = small(format!("It can’t move: {}", on_a_line(why)));
                Some(words.text_color(p.muted_foreground))
            }
            (None, Some((_, why))) => {
                let named = format!("why {name}");
                let words = small(why.clone()).text_color(p.danger);
                Some(words.debug_selector(move || named))
            }
            (None, None) => None,
        };
        let is_moving = self.moving.as_ref() == Some(tool);
        let moves = tool.obstacle.is_none().then(|| {
            let (of, named) = (tool.clone(), name.clone());
            Button::new(("move-tool", ix))
                .debug_selector(move || format!("move {named}"))
                .cursor_pointer()
                .small()
                .label(if is_moving {
                    "Checking…"
                } else {
                    "Move Here"
                })
                .disabled(self.moving.is_some())
                .on_click(
                    cx.listener(move |this, event: &gpui_kit::ClickEvent, _, cx| {
                        // (The second press of a double-click was meant for the first.)
                        if event.click_count() < 2 {
                            this.moves(&of, cx);
                        }
                    }),
                )
        });
        h_flex()
            .w_full()
            .flex_none()
            .py(px(6.))
            .gap(px(10.))
            .items_start()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(given::called(name).text_size(px(13.)))
                    .child(
                        small(format!("In every {agents} chat now")).text_color(p.muted_foreground),
                    )
                    .children(why),
            )
            .children(moves)
            .into_any_element()
    }
}

/// "Your Own Tool…"
pub(crate) fn open_add_card(
    store: &Entity<AppStore>,
    project: &ProjectId,
    window: &mut Window,
    cx: &mut App,
) {
    let card = cx.new(|cx| AddToolCard::new(store.clone(), project.clone(), cx));
    let of = (store.clone(), project.clone());
    let then = move |card: &Entity<AddToolCard>, window: &mut Window, cx: &mut App| {
        if card.read(cx).sets_up {
            tools::open_card(&of.0, &of.1, None, window, cx);
        }
    };
    // It is heard as long as the dialog is there.
    let sub = when_done(&card, |card| card.is_open, then, window, cx);
    let shown = Rc::new((card, sub));
    window.open_dialog(cx, move |dialog, window, _| {
        let left = shown.0.clone();
        dialog
            .centered()
            .w(crate::theme::dialog_width(window, 480.))
            .title("Add a tool")
            .child(shown.0.clone())
            // (Return says nothing here.)
            .on_ok(|_, _, _| false)
            .on_cancel(move |_, _, cx| {
                left.update(cx, |card, cx| card.closes(cx));
                false
            })
    });
}

impl Render for AddToolCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let store = self.store.read(cx);
        let project = store
            .project(&self.project)
            .map(|project| project.name.clone());
        let whose = match store.is_elsewhere() {
            true => "Already on your computer".to_owned(),
            false => format!("Already on {HERE}"),
        };
        let quiet = |words: String| {
            let words = div().text_size(px(12.5)).child(words);
            words.text_color(p.muted_foreground)
        };
        let heading = |words: String| {
            let words = div().text_size(px(13.)).child(words);
            words.font_weight(FontWeight::BOLD)
        };
        let tools = self
            .have
            .read(cx)
            .found
            .as_ref()
            .map(|found| found.tools.clone());
        let tools = tools.unwrap_or_default();
        let rows = tools.iter().enumerate();
        let rows: Vec<_> = rows.map(|(ix, tool)| self.row(ix, tool, &p, cx)).collect();
        // (By now it isn't among them, or stands there with other agents.)
        let gone = (self.problem.as_ref()).filter(|(of, _)| !tools.contains(of));
        let gone = gone.map(|(of, why)| {
            let words = format!("{} wasn’t moved. {why}", called(&of.name));
            quiet(words).text_color(p.danger)
        });
        let note = (self.have.read(cx)).note("Your other chats stop having what you move.", cx);
        let is_moving = self.moving.is_some();
        let most = (window.viewport_size().height - px(340.)).clamp(px(110.), px(LIST_HEIGHT));
        v_flex()
            .debug_selector(|| "add a tool".into())
            .key_context(super::KEY_CONTEXT)
            .gap(px(8.))
            .children(project.map(|project| {
                let project = called(&project);
                quiet(format!("Only chats in {project} will have it."))
            }))
            .child(heading(whose).pt(px(8.)))
            .when(!rows.is_empty(), |d| {
                let list = v_flex().id("agents-tools").max_h(most).overflow_y_scroll();
                d.child(list.children(rows))
            })
            .children(gone)
            .child(quiet(note).debug_selector(|| "agents note".into()))
            .child(heading("Something new".into()).pt(px(10.)))
            .child(
                h_flex().child(
                    Button::new("set-up-tool")
                        .debug_selector(|| "set up a tool".into())
                        .cursor_pointer()
                        .primary()
                        .label("Set Up a Tool…")
                        .disabled(is_moving)
                        .on_click(cx.listener(|this, _, _, cx| this.sets_up(cx))),
                ),
            )
            .child(
                h_flex().pt(px(4.)).justify_end().child(
                    Button::new("cancel-add")
                        .debug_selector(|| "cancel add".into())
                        .cursor_pointer()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| this.closes(cx))),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_told_as_one_says_them() {
        let of =
            |names: &[&str]| listed(&names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>());
        assert_eq!(of(&["Codex"]), "Codex");
        assert_eq!(of(&["Codex", "Antigravity"]), "Codex and Antigravity");
        assert_eq!(of(&["A", "B", "C"]), "A, B and C");
    }

    #[test]
    fn a_tool_of_the_agents_says_where_it_is_off() {
        let id = |id: &str| HarnessId(id.to_owned());
        let says = |agents: &[&str], off: &[&str], still: &[(&str, u32)]| {
            let tool = AgentsTool {
                name: "GitHub".into(),
                agents: agents.iter().map(|agent| id(agent)).collect(),
                always: vec![id("z")],
                seen: String::new(),
                obstacle: None,
            };
            // (Of another tool nothing is said.)
            let of = |agent: &&str| ((*agent).to_owned(), ["GitHub".to_owned()].into());
            let mut off: Off = off.iter().map(of).collect();
            let has = |(agent, chats): &(&str, u32)| {
                let names = [("GitHub".to_owned(), *chats), ("Other".to_owned(), 7)];
                ((*agent).to_owned(), names.into())
            };
            let still: Still = still.iter().map(has).collect();
            off.entry("a".into()).or_default().insert("Other".into());
            let stands = Stands::of(&tool, &off, &still);
            let name =
                |ids: &[&HarnessId]| listed(&ids.iter().map(|id| id.0.clone()).collect::<Vec<_>>());
            (
                stands.line(&tool, name),
                stands.is_on,
                stands.can_turn(&tool),
            )
        };
        for (agents, off, line, is_on, can_turn) in [
            (&["a", "b"][..], &[][..], "a and b", true, true),
            (
                &["a", "b"],
                &["b"],
                "a and b · Off here for b only",
                true,
                true,
            ),
            (
                &["a", "b"],
                &["a", "b"],
                "a and b · Off in this project",
                false,
                true,
            ),
            (
                &["a", "z"],
                &["a"],
                "Off in this project, but z can’t leave it out",
                false,
                true,
            ),
            (&["a", "z"], &[], "a and z", true, true),
            (
                &["z"],
                &["z"],
                "z · can’t be turned off for one project",
                true,
                false,
            ),
        ] {
            assert_eq!(says(agents, off, &[]), (line.to_owned(), is_on, can_turn));
        }
        for (agents, off, still, line) in [
            (
                &["a", "b"][..],
                &["a", "b"][..],
                &[("a", 1)][..],
                "a and b · Off in this project once 1 chat is done",
            ),
            (
                &["a", "b"],
                &["a", "b"],
                &[("a", 1), ("b", 2)],
                "a and b · Off in this project once 3 chats are done",
            ),
            (
                &["a", "b"],
                &["b"],
                &[("a", 1), ("b", 1)],
                "a and b · Off here for b only, once 1 chat is done",
            ),
            (
                &["a", "z"],
                &["a"],
                &[("a", 1)],
                "Off in this project once 1 chat is done, but z can’t leave it out",
            ),
        ] {
            assert_eq!(says(agents, off, still).0, line);
        }
    }
}
