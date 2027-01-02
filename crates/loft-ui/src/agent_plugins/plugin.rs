// Changed for Aere Agents: new here.
//! The page of one plugin in Settings ▸ Plugins & Skills: a switch for each agent that can have it, what is in it, and what it runs by itself.
//! It can be added only once that is on the page: what is asked for is just what was shown (`AgentUse::seen`).

use super::page::{Place, PluginsView};
use super::{Picture, says_why, words};
use crate::buttons::{self, Fits as _};
use crate::project::shared::{listed, names};
use crate::project::went_away;
use crate::settings::project_card::{block, button};
use crate::store::request_in;
use crate::theme::Palette;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Context, Div, FontWeight, Hsla, InteractiveElement as _, IntoElement as _,
    ParentElement as _, SharedString, Styled as _, Window, div, prelude::FluentBuilder as _, px,
};
use loft_protocol::project_kit::{called, on_a_line};
use loft_protocol::{
    AgentChange, AgentInside, AgentItem, AgentPhase, AgentPluginAt, AgentPluginHas,
    AgentPluginPage, AgentUse, ErrorCode, HarnessId, Request, Response,
};
use std::collections::HashSet;

/// What was known of it where it was pressed.
pub(super) struct First {
    pub name: String,
    pub logo: Option<String>,
    pub about: String,
}

/// The one whose page is open.
pub(super) struct Looked {
    /// The app's own number for it.
    look: String,
    at: AgentPluginAt,
    first: First,
    page: Option<AgentPluginPage>,
    problem: Option<String>,
    /// Those whose scripts are unfolded, by the first agent that has them.
    unfolded: HashSet<HarnessId>,
    is_out: bool,
    is_old: bool,
}

impl Looked {
    pub fn name(&self) -> String {
        let page = self.page.as_ref().map(|page| &page.name);
        called(
            page.filter(|name| !name.is_empty())
                .unwrap_or(&self.first.name),
        )
    }
}

/// How it stands with one agent.
#[derive(Debug, PartialEq, Eq)]
enum Use {
    Has,
    Add,
    Adding,
    /// Its files, or its newer version's, are being looked at.
    Looking,
    Update,
    Updating,
    /// Why it can't be had.
    Blocked(String),
    /// It isn't for this agent.
    Not,
    /// It isn't known yet.
    Waiting,
}

impl Use {
    fn of(of: &AgentUse) -> Self {
        match &of.phase {
            AgentPhase::Ready => {}
            AgentPhase::Failed { why } => return Self::Blocked(on_a_line(why)),
            AgentPhase::Idle | AgentPhase::Loading => return Self::Waiting,
            AgentPhase::Missing | AgentPhase::Off => return Self::Not,
        }
        let has = of.plugin.is_some();
        if has && !of.has_update {
            return Self::Has;
        }
        if !has && !of.is_offered {
            return Self::Not;
        }
        if of.is_busy {
            return if has { Self::Updating } else { Self::Adding };
        }
        // (npm's say nothing of what is in them: they always run their own code.)
        if has && of.agent.as_str() == HarnessId::OPENCODE {
            return Self::Update;
        }
        match &of.inside {
            Some(AgentInside::Ready) if has => Self::Update,
            Some(AgentInside::Ready) => Self::Add,
            Some(AgentInside::Failed { why }) => Self::Blocked(on_a_line(why)),
            _ => Self::Looking,
        }
    }
}

/// "When a chat starts"
fn begins_large(words: &str) -> String {
    let mut letters = words.chars();
    let first = letters.next().map(char::to_uppercase);
    first.into_iter().flatten().chain(letters).collect()
}

fn line(label: impl Into<SharedString>, color: Hsla, notes: Vec<Div>) -> Div {
    let label = div()
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
        .child(label.into());
    v_flex()
        .flex_1()
        .min_w_0()
        .child(label)
        .children(notes.into_iter().map(|note| note.text_size(px(12.))))
}

fn row() -> Div {
    h_flex()
        .w_full()
        .min_h(px(42.))
        .px(px(13.))
        .py(px(8.))
        .gap(px(12.))
        .items_center()
}

impl PluginsView {
    pub(super) fn opens_plugin(&mut self, at: AgentPluginAt, first: First, cx: &mut Context<Self>) {
        self.goes_to(Place::Plugin, cx);
        self.looked = Some(Looked {
            look: uuid::Uuid::new_v4().to_string(),
            at,
            first,
            page: None,
            problem: None,
            unfolded: HashSet::new(),
            is_out: false,
            is_old: false,
        });
        self.asks_plugin(true, cx);
    }

    /// Nobody is there to hear that it is closed.
    pub(super) fn leaves_plugin_unseen(&mut self, cx: &mut App) {
        if let Some(looked) = self.looked.take() {
            let request = Request::CloseAgentPlugin { look: looked.look };
            self.board.update(cx, |_, cx| {
                request_in(&self.store, request, cx, |_, _, _| {});
            });
        }
    }

    /// What was fetched for it goes.
    pub(super) fn leaves_plugin(&mut self, cx: &mut Context<Self>) {
        if let Some(looked) = self.looked.take() {
            let request = Request::CloseAgentPlugin { look: looked.look };
            request_in(&self.store.clone(), request, cx, |_, _, _| {});
        }
    }

    pub(super) fn looks_again(&mut self, cx: &mut Context<Self>) {
        self.asks_plugin(false, cx);
    }

    fn asks_plugin(&mut self, opens: bool, cx: &mut Context<Self>) {
        let Some(looked) = &mut self.looked else {
            return;
        };
        if looked.is_out {
            looked.is_old = true;
            return;
        }
        looked.is_out = true;
        let look = looked.look.clone();
        let request = match opens {
            true => Request::OpenAgentPlugin {
                look: look.clone(),
                at: looked.at.clone(),
            },
            false => Request::AgentPluginPage { look: look.clone() },
        };
        request_in(&self.store.clone(), request, cx, move |this, answer, cx| {
            let store = this.store.clone();
            let looked = this.looked.as_mut().filter(|looked| looked.look == look);
            let Some(looked) = looked else {
                // (It was left before the engine had opened it.)
                if opens {
                    let request = Request::CloseAgentPlugin { look };
                    request_in(&store, request, cx, |_, _, _| {});
                }
                return;
            };
            looked.is_out = false;
            let mut again = std::mem::take(&mut looked.is_old).then_some(false);
            match answer {
                Ok(Response::AgentPluginPage { page }) => {
                    (looked.page, looked.problem) = (Some(*page), None);
                }
                Ok(_) => {}
                Err(err) if went_away(&store, &err, cx) => {}
                // (Another engine: it knows nothing of this page.)
                Err(err) if !opens && err.code == ErrorCode::NotFound => again = Some(true),
                Err(err) => looked.problem = Some(on_a_line(&err.message)),
            }
            if let Some(opens) = again {
                this.asks_plugin(opens, cx);
            }
            cx.notify();
        });
    }

    fn does(
        &mut self,
        agent: &HarnessId,
        change: AgentChange,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let window = window.window_handle();
        self.board.update(cx, |board, cx| {
            board.change(agent, change, cx, says_why(window));
        });
    }

    // -- how it looks -------------------------------------------------------

    fn use_row(&self, of: &AgentUse, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let (agent, state) = (&of.agent, Use::of(of));
        let name = self.name_of(agent, cx);
        let switch = of.plugin.as_ref().map(|id| {
            let (of_it, id, selector) = (agent.clone(), id.clone(), format!("use {name}"));
            let switch = Switch::new(SharedString::from(format!("use-{agent}")))
                .accessibility_label(format!("On for {name}"))
                .cursor_pointer()
                .small()
                .checked(of.is_on)
                .on_click(cx.listener(move |this, is_on: &bool, window, cx| {
                    let item = AgentItem::Plugin { id: id.clone() };
                    let change = AgentChange::Turn {
                        item,
                        is_on: *is_on,
                    };
                    this.does(&of_it, change, window, cx);
                }));
            div().debug_selector(move || selector).child(switch)
        });
        let change = match (&of.plugin, agent.as_str()) {
            (Some(id), HarnessId::OPENCODE) => Some(AgentChange::Update { id: id.clone() }),
            _ => self.looked.as_ref().map(|looked| AgentChange::AddLooked {
                look: looked.look.clone(),
                seen: of.seen,
            }),
        };
        let does = |words: &'static str, is_enabled: bool| {
            let (of, change, selector) = (agent.clone(), change.clone(), format!("add to {name}"));
            let id = SharedString::from(format!("add-{agent}"));
            let does = match is_enabled {
                true => buttons::main(id).on_row(),
                false => buttons::flat(id, cx).disabled(true),
            };
            let does = does.debug_selector(move || selector).label(words);
            does.on_click(
                cx.listener(move |this, e: &gpui_kit::ClickEvent, window, cx| {
                    // (The second press of a double-click was meant for the first.)
                    if let Some(change) = change.clone().filter(|_| e.click_count() < 2) {
                        this.does(&of, change, window, cx);
                    }
                }),
            )
            .into_any_element()
        };
        let (mut notes, mut control) = (Vec::new(), None);
        match &state {
            Use::Has | Use::Waiting => {}
            Use::Add => control = Some(does("Add", true)),
            Use::Adding => control = Some(does("Adding…", false)),
            Use::Looking => control = Some(does("Looking inside…", false)),
            Use::Update => control = Some(does("Update", true)),
            Use::Updating => control = Some(does("Updating…", false)),
            Use::Blocked(why) => notes.push(div().text_color(p.warning).child(why.clone())),
            Use::Not => {
                let words = div().text_size(px(12.)).text_color(p.muted_foreground);
                control = Some(words.child(format!("Not for {name}")).into_any_element());
            }
        }
        let selector = format!("agent {name}");
        row()
            .debug_selector(move || selector)
            .child(crate::brand::agent_logo(agent.as_str(), px(20.), p))
            .child(line(name, p.foreground, notes))
            .children(control)
            .children(switch)
            .into_any_element()
    }

    /// What it brings, where its tools are, the keys it needs, and what it runs by itself. Agents may take it from different places: then each
    /// one's is there, with the agent's name.
    fn insides(
        &self,
        has: &AgentPluginHas,
        is_one_of_many: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let whose = names(&has.agents, self.store.read(cx));
        let notes = |said: String| -> Vec<Div> {
            let whose = is_one_of_many.then(|| format!("For {whose}"));
            let notes = whose.into_iter().chain([said]);
            let notes = notes.filter(|note| !note.is_empty());
            let quiet = |note: String| div().text_color(p.muted_foreground).child(note);
            notes.map(quiet).collect()
        };
        let plain = |words: String, said: String| {
            row()
                .child(line(words, p.foreground, notes(said)))
                .into_any_element()
        };
        let brings = match on_a_line(&has.brings) {
            brings if brings.is_empty() => "Tools".to_owned(),
            brings => brings,
        };
        // (Its programs, as they are started, are what there is to see of one without scripts.)
        let is_quiet = has.times.is_none() && has.others.is_none() && !has.runs.is_empty();
        let places = on_a_line(&has.places);
        let mut rows = Vec::new();
        if !is_quiet {
            rows.push(plain(brings.clone(), places.clone()));
        }
        // (What only the agent itself can start is there as it is written, too: below its scripts, if it has any.)
        let others = has.others.as_ref().filter(|_| has.times.is_some());
        let more = others.into_iter().chain(&has.apps);
        rows.extend(more.map(|words| plain(on_a_line(words), String::new())));
        if !has.needs.is_empty() {
            let needs: Vec<_> = has.needs.iter().map(|need| called(need)).collect();
            rows.push(plain(format!("Needs {}", listed(&needs)), String::new()));
        }
        let runs = match (&has.times, &has.others) {
            (Some(times), _) => {
                let times = notes(begins_large(&on_a_line(times)));
                Some(("Runs a script by itself".to_owned(), p.warning, times))
            }
            (None, Some(others)) => Some((on_a_line(others), p.foreground, Vec::new())),
            (None, None) if is_quiet => Some((brings, p.foreground, notes(places))),
            (None, None) => None,
        };
        if let (Some((words, color, times)), Some(first)) = (runs, has.agents.first()) {
            let looked = self.looked.as_ref();
            let is_open = looked.is_some_and(|looked| looked.unfolded.contains(first));
            let of = first.clone();
            let see = button(
                "see what it runs",
                if is_open { "Hide" } else { "See It" },
                cx,
            );
            let see = see.on_click(cx.listener(move |this, _, _, cx| {
                if let Some(looked) = &mut this.looked
                    && !looked.unfolded.remove(&of)
                {
                    looked.unfolded.insert(of.clone());
                }
                cx.notify();
            }));
            let words = line(words, color, times);
            let runs = is_open.then(|| {
                // (As it is run: what can't be seen is spelled out.)
                let runs = has.runs.iter().map(|run| {
                    let run = SharedString::from(crate::command_text::shown(run));
                    div().child(crate::settings::selectable(run))
                });
                v_flex()
                    .debug_selector(|| "what it runs".into())
                    .px(px(13.))
                    .pb(px(10.))
                    .gap(px(3.))
                    .text_size(px(11.))
                    .font_family(p.mono.clone())
                    .text_color(p.muted_foreground)
                    .children(runs)
            });
            rows.push(
                v_flex()
                    .w_full()
                    .child(row().child(words).child(see))
                    .children(runs)
                    .into_any_element(),
            );
        }
        rows
    }

    pub(super) fn plugin(&mut self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let Some(looked) = &self.looked else {
            return div().into_any_element();
        };
        let page = looked.page.clone().unwrap_or_else(|| AgentPluginPage {
            description: looked.first.about.clone(),
            logo: looked.first.logo.clone(),
            ..AgentPluginPage::default()
        });
        let (name, problem) = (looked.name(), looked.problem.clone());
        let picture = Picture::Logo(page.logo.clone());
        let picture = words::draw(&picture, &self.store.clone(), &name, 60., p, cx);
        let link = page.page.clone();
        let link = link.filter(|link| crate::file_links::opens_outside(link));
        let link = link.map(|link| {
            let link = buttons::bare("open-its-page")
                .low()
                .debug_selector(|| "open its page".into())
                .label("Open its page")
                .on_click(move |_, _, cx| crate::file_links::open_outside(&link, cx));
            // (Its words begin where the others do.)
            h_flex().ml(px(-9.)).child(link)
        });
        let quiet = |words: String| {
            let words = div().child(words);
            words.text_size(px(12.)).text_color(p.muted_foreground)
        };
        let (about, from) = (
            crate::command_text::words(&page.description),
            on_a_line(&page.from),
        );
        let head = h_flex()
            .w_full()
            .items_start()
            .gap(px(16.))
            .child(picture)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .min_h(px(60.))
                    .justify_center()
                    .when(!about.is_empty(), |d| {
                        let said = crate::reader::words(
                            "agent-plugin-about-said",
                            None,
                            &about,
                            std::sync::Arc::new(|url, _, cx| {
                                crate::file_links::open_outside(url, cx)
                            }),
                        );
                        d.child(
                            div()
                                .relative()
                                .min_w_0()
                                .text_size(px(13.))
                                .children(said)
                                .child(
                                    crate::text::rendered("agent-plugin-about-md", about, p)
                                        .selectable(true),
                                ),
                        )
                    })
                    .when(!from.is_empty(), |d| d.child(quiet(from)))
                    .children(link),
            );
        let uses = page.uses.iter().map(|of| self.use_row(of, p, cx));
        let uses: Vec<_> = uses.collect();
        let is_one_of_many = page.inside.len() > 1;
        let mut insides = Vec::new();
        for has in &page.inside {
            insides.extend(self.insides(has, is_one_of_many, p, cx));
        }
        // (npm says nothing of what is in one.)
        let is_npm = |of: &AgentUse| {
            let is_its = of.agent.as_str() == HarnessId::OPENCODE && of.plugin.is_some();
            is_its && of.inside.is_none()
        };
        if page.uses.iter().any(is_npm) {
            let words = "Runs its own code in every OpenCode chat";
            insides.push(
                row()
                    .child(line(words, p.warning, Vec::new()))
                    .into_any_element(),
            );
        }
        let problem = problem.map(|why| {
            div()
                .debug_selector(|| "plugin problem".into())
                .text_size(px(12.5))
                .text_color(p.danger)
                .child(why)
        });
        v_flex()
            .debug_selector(|| "agent plugin page".into())
            .w_full()
            .gap(px(18.))
            .child(head)
            .children(problem)
            .when(!uses.is_empty(), |d| {
                d.child(block("Use it in every chat of", uses, p))
            })
            .when(!insides.is_empty(), |d| {
                d.child(block("What’s in it", insides, p))
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(phase: AgentPhase) -> AgentUse {
        AgentUse {
            agent: HarnessId(HarnessId::CLAUDE.into()),
            phase,
            plugin: None,
            is_on: false,
            has_update: false,
            is_offered: true,
            is_busy: false,
            inside: None,
            seen: 0,
        }
    }

    #[test]
    fn it_can_be_added_only_once_its_files_were_looked_at() {
        let mut of = asked(AgentPhase::Ready);
        assert_eq!(Use::of(&of), Use::Looking);
        of.inside = Some(AgentInside::Loading);
        assert_eq!(Use::of(&of), Use::Looking);
        of.inside = Some(AgentInside::Ready);
        assert_eq!(Use::of(&of), Use::Add);
        of.is_busy = true;
        assert_eq!(Use::of(&of), Use::Adding);
        (of.is_busy, of.plugin) = (false, Some("maps@shop".into()));
        assert_eq!(Use::of(&of), Use::Has);
        of.has_update = true;
        assert_eq!(Use::of(&of), Use::Update);
        of.inside = Some(AgentInside::Loading);
        assert_eq!(Use::of(&of), Use::Looking);
        let why = "It is too large.".to_owned();
        of.inside = Some(AgentInside::Failed { why: why.clone() });
        assert_eq!(Use::of(&of), Use::Blocked(why));
    }

    #[test]
    fn what_isnt_known_yet_isnt_said_to_be_missing() {
        assert_eq!(Use::of(&asked(AgentPhase::Loading)), Use::Waiting);
        let mut of = asked(AgentPhase::Ready);
        of.is_offered = false;
        assert_eq!(Use::of(&of), Use::Not);
        assert_eq!(begins_large("when a chat starts"), "When a chat starts");
        assert_eq!(begins_large(""), "");
    }
}
