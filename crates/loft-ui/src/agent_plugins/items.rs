// Changed for Aere Agents: new here.
//! What a project's chats have from the person's agents: the plugins, servers, apps and skills that are on in Settings ▸ Plugins & Skills, each
//! once with the agents that have it. The project's Context tab and its settings show them under "From your agents", and there the person turns
//! one off for this project's chats. The agents' own settings stay as they are.
//!
//! Commands, helper agents and instructions aren't here: they are the person's own words, and only Settings lists them.

use super::words::{self, One, Picture};
use super::{AGENTS, Board};
use crate::project::given::called;
use crate::project::shared::names;
use crate::settings::project_card::{block, nothing};
use crate::store::AppStore;
use crate::theme::Palette;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Div, Entity, InteractiveElement as _, IntoElement as _, ParentElement as _,
    Styled as _, Window, div, prelude::FluentBuilder as _, px,
};
use loft_protocol::{AgentPhase, AgentRead, HarnessId, LeftOut, LeftOutBy};
use std::rc::Rc;

/// What a project's chats go without, and what each of them has of that still, as its agent isn't done.
pub(crate) type Off<'a> = (&'a LeftOutBy, &'a [(HarnessId, LeftOut)]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Group {
    /// Servers and apps are among them.
    Plugin,
    Skill,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Owner {
    pub agent: HarnessId,
    /// What this agent is told to leave out. `None`: it can't, for one project.
    pub part: Option<LeftOut>,
}

/// Something that one or more agents have for every chat.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Item {
    pub group: Group,
    pub name: String,
    picture: Picture,
    /// The agents that have it, in the order of their pages.
    pub owners: Vec<Owner>,
}

impl Item {
    /// What it is told by: another one of its group has another name.
    pub fn is(&self, other: &Self) -> bool {
        self.group == other.group && self.name.to_lowercase() == other.name.to_lowercase()
    }

    pub fn picture(&self, store: &Entity<AppStore>, side: f32, p: &Palette, cx: &mut App) -> Div {
        self.picture.draw(store, &self.name, side, p, cx)
    }

    fn agents(&self) -> impl Iterator<Item = &HarnessId> {
        self.owners.iter().map(|owner| &owner.agent)
    }

    pub fn can_turn(&self) -> bool {
        self.owners.iter().any(|owner| owner.part.is_some())
    }

    /// The agents whose chats here go without it.
    fn without<'a>(&'a self, off: &'a LeftOutBy) -> impl Iterator<Item = &'a Owner> {
        self.owners.iter().filter(|owner| !owner.is_on(off))
    }

    /// Off when every agent that can leave it out does.
    pub fn is_on(&self, off: &LeftOutBy) -> bool {
        let able = self.owners.iter().filter(|owner| owner.part.is_some());
        let able = able.count();
        able == 0 || self.without(off).count() < able
    }

    /// Nobody's chats here have it.
    pub fn is_gone(&self, off: &LeftOutBy) -> bool {
        self.without(off).count() == self.owners.len()
    }

    /// What is turned with it: for one agent, or for every one that can.
    pub fn parts(&self, agent: Option<&HarnessId>) -> LeftOutBy {
        let meant = |owner: &&Owner| agent.is_none_or(|agent| owner.agent == *agent);
        let owners = self.owners.iter().filter(meant);
        let parts = owners.filter_map(|owner| Some((owner.agent.clone(), owner.part.clone()?)));
        parts.collect()
    }

    /// "Claude Code and Codex", and for whom it is off here.
    pub fn line(&self, (off, still): Off, name: impl Fn(&[&HarnessId]) -> String) -> String {
        let agents = name(&self.agents().collect::<Vec<_>>());
        let without: Vec<_> = self.without(off).collect();
        let has_it = |(agent, has): &&(HarnessId, LeftOut)| {
            let of = without.iter().find(|owner| owner.agent == *agent);
            of.and_then(|owner| owner.part.as_ref())
                .is_some_and(|part| has.meets(part))
        };
        let once = match still.iter().filter(has_it).count() {
            0 => String::new(),
            1 => " once 1 chat is done".into(),
            n => format!(" once {n} chats are done"),
        };
        let comma = if once.is_empty() { "" } else { "," };
        let stay: Vec<_> = (self.owners.iter())
            .filter(|owner| owner.part.is_none())
            .map(|owner| &owner.agent)
            .collect();
        match self.is_on(off) {
            _ if !self.can_turn() => format!("{agents} · can’t be turned off for one project"),
            true if without.is_empty() => agents,
            true => {
                let without: Vec<_> = without.iter().map(|owner| &owner.agent).collect();
                let without = name(&without);
                format!("{agents} · Off here for {without} only{comma}{once}")
            }
            false if stay.is_empty() => format!("{agents} · Off in this project{once}"),
            false => {
                let stay = name(&stay);
                format!("Off in this project{once}, but {stay} can’t leave it out")
            }
        }
    }
}

#[cfg(test)]
impl Item {
    /// One that nobody has.
    pub fn called(name: &str, group: Group) -> Self {
        Self {
            group,
            name: name.into(),
            picture: Picture::Logo(None),
            owners: Vec::new(),
        }
    }
}

impl Owner {
    /// Whether the project's chats with this agent have it.
    pub fn is_on(&self, off: &LeftOutBy) -> bool {
        let part = self.part.as_ref();
        !part.is_some_and(|part| (off.get(&self.agent)).is_some_and(|off| off.contains(part)))
    }
}

/// What the agents bring, as far as it is known.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Items {
    pub all: Vec<Item>,
    /// One of them is still read for the first time.
    pub is_loading: bool,
    /// Those that couldn't be read.
    pub unread: Vec<HarnessId>,
}

impl Items {
    pub fn of(board: &Board) -> Self {
        let mut items = Self::default();
        let agents = AGENTS.map(|id| HarnessId(id.into()));
        for agent in &agents {
            match board.phase(agent) {
                AgentPhase::Idle | AgentPhase::Loading => items.is_loading = true,
                AgentPhase::Failed { .. } => items.unread.push(agent.clone()),
                AgentPhase::Ready | AgentPhase::Missing | AgentPhase::Off => {}
            }
        }
        for group in [Group::Plugin, Group::Skill] {
            let from = items.all.len();
            for agent in &agents {
                let has = board.has(agent);
                let Some(has) = has.filter(|has| has.phase == AgentPhase::Ready) else {
                    continue;
                };
                let of_it = match group {
                    Group::Plugin => words::plugins(has),
                    Group::Skill => has.skills.iter().map(One::Skill).collect(),
                };
                // (One that is off in Settings doesn't come along.)
                for one in of_it.into_iter().filter(|one| one.is_on() != Some(false)) {
                    let look = one.look(has);
                    let new = Item {
                        group,
                        name: look.name,
                        picture: look.picture,
                        owners: vec![Owner {
                            agent: agent.clone(),
                            part: has.part(&one.item()).cloned(),
                        }],
                    };
                    match items.all[from..].iter_mut().find(|item| item.is(&new)) {
                        Some(there) => there.takes(new),
                        None => items.all.push(new),
                    }
                }
            }
        }
        items
    }

    /// What is said under them.
    pub fn note(&self, store: &AppStore) -> String {
        let of_them = match (self.all.is_empty(), self.is_loading) {
            (false, _) => "",
            (true, true) => "Looking at what your agents have…",
            (true, false) => "Nothing yet.",
        };
        let unread = match names(&self.unread, store) {
            names if names.is_empty() => String::new(),
            names => format!("Aere couldn’t read what {names} has."),
        };
        let said = [of_them, &unread].into_iter().filter(|it| !it.is_empty());
        said.collect::<Vec<_>>().join(" ")
    }
}

impl Item {
    /// The same of another agent, or of the same: that may have a plugin and a server of one name, which go together.
    fn takes(&mut self, other: Self) {
        let has_logo = |picture: &Picture| matches!(picture, Picture::Logo(Some(_)));
        if has_logo(&other.picture) && !has_logo(&self.picture) {
            self.picture = other.picture;
        }
        for new in other.owners {
            let mut owners = self.owners.iter_mut();
            match owners.find(|owner| owner.agent == new.agent) {
                Some(there) => {
                    there.part = there.part.take().zip(new.part).map(|(mut one, two)| {
                        one.add(&two);
                        one
                    });
                }
                None => self.owners.push(new),
            }
        }
    }
}

/// The person looks at a project: what the agents have is read, if that is a while ago.
pub(crate) fn look(board: &Entity<Board>, cx: &mut App) {
    let board = board.downgrade();
    // (This may come from the store's own news.)
    cx.defer(move |cx| {
        _ = board.update(cx, |board, cx| {
            for agent in AGENTS {
                board.look(&HarnessId(agent.into()), AgentRead::Lately, cx);
            }
        });
    });
}

/// "From your agents" in a project's settings, with one switch for all the agents that have a thing. `turns`: the person wants the project's
/// chats to have it, or not.
pub(crate) fn from_agents(
    store: &Entity<AppStore>,
    items: &Items,
    off: Off,
    is_away: bool,
    turns: impl Fn(&Item, bool, &mut Window, &mut App) + 'static,
    p: &Palette,
    cx: &mut App,
) -> AnyElement {
    let turns = Rc::new(turns);
    let mut rows = Vec::new();
    for (ix, item) in items.all.iter().enumerate() {
        let (is_on, is_gone) = (item.is_on(off.0), item.is_gone(off.0));
        let line = {
            let store = store.read(cx);
            item.line(off, |agents| names(agents.iter().copied(), store))
        };
        let (turns, of) = (turns.clone(), item.clone());
        let switch = (item.can_turn() && !is_away).then(|| {
            let named = format!("turn {}", item.name);
            let switch = Switch::new(("agents-item", ix))
                .accessibility_label(format!("{}, on", item.name))
                .cursor_pointer()
                .small()
                .checked(is_on)
                .on_click(move |is_on: &bool, window, cx| turns(&of, *is_on, window, cx));
            div().debug_selector(move || named).child(switch)
        });
        let picture = item.picture(store, 36., p, cx);
        let line = div().truncate().text_size(px(13.)).child(line);
        let words = v_flex()
            .flex_1()
            .min_w_0()
            .child(called(item.name.clone()))
            .child(line.text_color(p.muted_foreground));
        rows.push(
            h_flex()
                .w_full()
                .h(px(56.))
                .px(px(14.))
                .gap(px(12.))
                .items_center()
                .child(picture.when(is_gone, |d| d.opacity(0.4)))
                .child(words)
                .children(switch)
                .into_any_element(),
        );
    }
    let note = items.note(store.read(cx));
    if !note.is_empty() {
        rows.push(nothing(note, p));
    }
    block("From your agents", rows, p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::shared::listed;

    fn id(id: &str) -> HarnessId {
        HarnessId(id.into())
    }

    fn item(name: &str, owners: &[(&str, bool)]) -> Item {
        let owners = owners.iter().map(|(agent, can)| Owner {
            agent: id(agent),
            part: can.then(|| LeftOut::of_servers([name])),
        });
        Item {
            group: Group::Plugin,
            name: name.into(),
            picture: Picture::Logo(None),
            owners: owners.collect(),
        }
    }

    #[test]
    fn one_says_where_it_is_off() {
        let says = |owners: &[(&str, bool)], off: &[&str], still: &[&str]| {
            let item = item("GitHub", owners);
            let part = || LeftOut::of_servers(["GitHub", "Other"]);
            let off: LeftOutBy = off.iter().map(|agent| (id(agent), part())).collect();
            let mut still: Vec<_> = still.iter().map(|agent| (id(agent), part())).collect();
            // (Of another thing nothing is said.)
            still.push((id("a"), LeftOut::of_servers(["Third"])));
            let name =
                |ids: &[&HarnessId]| listed(&ids.iter().map(|id| id.0.clone()).collect::<Vec<_>>());
            (item.line((&off, &still), name), item.is_on(&off))
        };
        let (both, one_stays) = (
            &[("a", true), ("b", true)][..],
            &[("a", true), ("z", false)][..],
        );
        for (owners, off, still, line, is_on) in [
            (both, &[][..], &[][..], "a and b", true),
            (both, &["b"], &[], "a and b · Off here for b only", true),
            (
                both,
                &["b"],
                &["b"],
                "a and b · Off here for b only, once 1 chat is done",
                true,
            ),
            (
                both,
                &["a", "b"],
                &[],
                "a and b · Off in this project",
                false,
            ),
            (
                both,
                &["a", "b"],
                &["a", "a", "b"],
                "a and b · Off in this project once 3 chats are done",
                false,
            ),
            (
                one_stays,
                &["a"],
                &[],
                "Off in this project, but z can’t leave it out",
                false,
            ),
            (
                one_stays,
                &["a"],
                &["a"],
                "Off in this project once 1 chat is done, but z can’t leave it out",
                false,
            ),
            (one_stays, &[], &[], "a and z", true),
            (
                &[("z", false)],
                &[],
                &[],
                "z · can’t be turned off for one project",
                true,
            ),
        ] {
            assert_eq!(
                says(owners, off, still),
                (line.to_owned(), is_on),
                "{off:?}"
            );
        }
    }

    #[test]
    fn one_agent_s_two_of_a_name_go_together() {
        let mut one = item("GitHub", &[("a", true)]);
        let mut two = item("github", &[("a", true), ("b", true)]);
        two.picture = Picture::Logo(Some("there".into()));
        assert!(one.is(&two));
        one.takes(two);
        assert_eq!(one.picture, Picture::Logo(Some("there".into())));
        let all = one.parts(None);
        assert_eq!(all[&id("a")], LeftOut::of_servers(["GitHub", "github"]));
        assert_eq!(
            one.parts(Some(&id("b"))).into_keys().collect::<Vec<_>>(),
            [id("b")]
        );
        // One of the two that stays has the other stay.
        one.takes(item("GitHub", &[("a", false)]));
        assert_eq!(one.parts(None).into_keys().collect::<Vec<_>>(), [id("b")]);
    }
}
