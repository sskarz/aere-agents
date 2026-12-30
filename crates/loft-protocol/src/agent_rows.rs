// Changed for Aere Agents: new here.
//! How a thing that an agent has is shown, in a window and on the person's iPhone alike: its name, a line about it, its picture, and what can
//! be done with it. And what a project's chats have from the person's agents: the plugins, servers, apps and skills that are on in Settings ▸
//! Plugins & Skills, each once with the agents that have it.

use crate::project_kit::{called, on_a_line};
use crate::{
    AgentBusy, AgentExtra, AgentHas, AgentItem, AgentPhase, AgentPlugin, AgentServer, AgentSkill,
    ExtraKind, HarnessId, LeftOut, LeftOutBy, ServerFrom, ServerState,
};

/// The agents whose plugins and skills Aere shows, in that order.
pub const AGENTS: [&str; 4] = [
    HarnessId::CLAUDE,
    HarnessId::CODEX,
    HarnessId::ANTIGRAVITY,
    HarnessId::OPENCODE,
];

/// One of an agent's things.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum One<'a> {
    Plugin(&'a AgentPlugin),
    Server(&'a AgentServer),
    Skill(&'a AgentSkill),
    Extra(&'a AgentExtra),
}

/// "Plugins": from a marketplace, the person's own servers, and what the agent's account brings.
pub fn plugins(has: &AgentHas) -> Vec<One<'_>> {
    let servers = has.servers.iter().map(One::Server);
    let plugins = has.plugins.iter().map(One::Plugin).chain(servers);
    plugins.chain(extras(has, ExtraKind::App)).collect()
}

pub fn skills(has: &AgentHas) -> Vec<One<'_>> {
    let skills = has.skills.iter().map(One::Skill);
    skills.chain(extras(has, ExtraKind::Command)).collect()
}

pub fn extras(has: &AgentHas, kind: ExtraKind) -> impl Iterator<Item = One<'_>> {
    let extras = has.extras.iter().filter(move |extra| extra.kind == kind);
    extras.map(One::Extra)
}

/// Every one that is listed.
pub fn all(has: &AgentHas) -> impl Iterator<Item = One<'_>> {
    let lists = plugins(has).into_iter().chain(skills(has));
    let lists = lists.chain(extras(has, ExtraKind::Helper));
    lists.chain(extras(has, ExtraKind::Instructions))
}

/// What stands before its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Picture {
    /// Its marketplace's, or its first letter.
    Logo(Option<String>),
    Plug,
    Skill,
    Command,
    Helper,
    Instructions,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Update,
    SignIn,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub name: String,
    pub line: String,
    pub is_bad: bool,
    pub picture: Picture,
    /// `None`: it has no switch.
    pub is_on: Option<bool>,
    /// The other agents that read the same folder.
    pub others: Vec<HarnessId>,
    pub act: Option<Act>,
    pub is_busy: bool,
    /// A press opens it.
    pub opens: bool,
}

/// A skill's description tells its agent when to use it, over many lines: the first sentence tells the person what it is.
pub fn first_sentence(text: &str) -> String {
    let line = on_a_line(&text.split_whitespace().collect::<Vec<_>>().join(" "));
    match line.split_once(". ") {
        Some((first, _)) => first.to_owned(),
        None if line.ends_with('.') && !line.ends_with("..") => line[..line.len() - 1].to_owned(),
        None => line,
    }
}

impl<'a> One<'a> {
    /// What the engine calls it.
    pub fn item(self) -> AgentItem {
        match self {
            Self::Plugin(plugin) => AgentItem::Plugin {
                id: plugin.id.clone(),
            },
            Self::Server(server) => AgentItem::Server {
                name: server.name.clone(),
            },
            Self::Skill(skill) => AgentItem::Skill {
                folder: skill.folder.clone(),
            },
            Self::Extra(extra) if extra.kind == ExtraKind::App => AgentItem::App {
                id: extra.key.clone(),
            },
            Self::Extra(extra) => AgentItem::File {
                path: extra.file.clone().unwrap_or_default(),
            },
        }
    }

    pub fn is_on(self) -> Option<bool> {
        match self {
            Self::Plugin(plugin) => Some(plugin.is_on),
            Self::Server(server) => Some(server.is_on),
            Self::Skill(skill) => skill.is_on,
            Self::Extra(extra) => extra.is_on,
        }
    }

    /// A skill's folder, or the file of a command, a helper agent or the instructions.
    pub fn files(self) -> Option<&'a str> {
        match self {
            Self::Skill(skill) => Some(&skill.folder),
            Self::Extra(extra) => extra.file.as_deref(),
            Self::Plugin(_) | Self::Server(_) => None,
        }
    }

    pub fn is_instructions(self) -> bool {
        matches!(self, Self::Extra(extra) if extra.kind == ExtraKind::Instructions)
    }

    pub fn can_remove(self) -> bool {
        match self {
            Self::Plugin(_) | Self::Skill(_) => true,
            Self::Server(server) => server.is_own,
            Self::Extra(_) => self.files().is_some() && !self.is_instructions(),
        }
    }

    /// Whether only one project can have it instead.
    pub fn can_move(self) -> bool {
        match self {
            Self::Plugin(plugin) => plugin.can_move,
            Self::Server(server) => server.is_own,
            Self::Skill(_) => true,
            Self::Extra(_) => false,
        }
    }

    /// Where the person connects and disconnects what is in the agent's account, and not on this computer.
    pub fn account(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Server(server) if server.from == ServerFrom::Account => {
                Some(("claude.ai", "https://claude.ai/customize/connectors"))
            }
            Self::Extra(extra) if extra.kind == ExtraKind::App => {
                Some(("ChatGPT", "https://chatgpt.com/apps"))
            }
            _ => None,
        }
    }

    pub fn look(self, has: &AgentHas) -> Look {
        let item = self.item();
        let is_busy = has.busy.iter().any(|busy| match busy {
            AgentBusy::Updating { item: of } | AgentBusy::Removing { item: of } => *of == item,
            AgentBusy::Adding { .. } => false,
        });
        let mut look = Look {
            name: String::new(),
            line: String::new(),
            is_bad: false,
            picture: Picture::Plug,
            is_on: self.is_on(),
            others: Vec::new(),
            act: None,
            is_busy,
            opens: false,
        };
        let is_on = look.is_on != Some(false);
        let mut wants_sign_in = false;
        match self {
            Self::Plugin(plugin) => {
                look.name = called(match plugin.title.is_empty() {
                    true => &plugin.slug,
                    false => &plugin.title,
                });
                look.line = first_sentence(&plugin.summary);
                look.picture = Picture::Logo(plugin.logo.clone());
                look.opens = true;
                look.act = plugin.update.is_some().then_some(Act::Update);
                wants_sign_in = plugin.needs_sign_in;
            }
            Self::Server(server) => {
                look.name = called(match server.title.is_empty() {
                    true => &server.name,
                    false => &server.title,
                });
                look.line = match server.from {
                    ServerFrom::Account => "From your Claude account".into(),
                    ServerFrom::Settings => "Added by you".into(),
                };
                if server.logo.is_some() {
                    look.picture = Picture::Logo(server.logo.clone());
                }
                match &server.state {
                    ServerState::Failed { why } if is_on => {
                        look.is_bad = true;
                        look.line = match why.is_empty() {
                            true => "Couldn’t connect".into(),
                            false => format!("Couldn’t connect: {}", on_a_line(why)),
                        };
                    }
                    ServerState::NeedsSignIn => wants_sign_in = true,
                    _ => {}
                }
            }
            Self::Skill(skill) => {
                look.name = called(&skill.name);
                look.line = first_sentence(&skill.summary);
                look.picture = Picture::Skill;
                look.others = skill.shared_with.clone();
            }
            Self::Extra(extra) => {
                look.name = called(&extra.name);
                look.line = first_sentence(&extra.line);
                match extra.kind {
                    ExtraKind::App => look.line = "From ChatGPT".into(),
                    ExtraKind::Command => look.picture = Picture::Command,
                    ExtraKind::Helper => look.picture = Picture::Helper,
                    ExtraKind::Instructions => {
                        look.picture = Picture::Instructions;
                        look.opens = true;
                    }
                }
            }
        }
        if wants_sign_in && is_on {
            look.act = Some(Act::SignIn);
            look.is_busy |= has.signing_in.contains(&item);
        }
        look
    }
}

/// All that a phone changes of what an agent has. Nothing new comes in but a newer version of a plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowChange {
    Turn(bool),
    /// `knows`: what the person was told that this version does by itself.
    Update {
        to: String,
        knows: Option<String>,
    },
    Remove,
}

/// What a project's chats go without, and what each of them has of that still, as its agent isn't done.
pub type Off<'a> = (&'a LeftOutBy, &'a [(HarnessId, LeftOut)]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    /// Servers and apps are among them.
    Plugin,
    Skill,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owner {
    pub agent: HarnessId,
    /// What this agent is told to leave out. `None`: it can't, for one project.
    pub part: Option<LeftOut>,
}

/// Something that one or more agents have for every chat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub group: Group,
    pub name: String,
    pub picture: Picture,
    /// The agents that have it, in the order of their pages.
    pub owners: Vec<Owner>,
}

impl Item {
    /// What it is told by: another one of its group has another name.
    pub fn is(&self, other: &Self) -> bool {
        self.group == other.group && self.name.to_lowercase() == other.name.to_lowercase()
    }

    pub fn agents(&self) -> impl Iterator<Item = &HarnessId> {
        self.owners.iter().map(|owner| &owner.agent)
    }

    pub fn can_turn(&self) -> bool {
        self.owners.iter().any(|owner| owner.part.is_some())
    }

    /// The agents whose chats here go without it.
    pub fn without<'a>(&'a self, off: &'a LeftOutBy) -> impl Iterator<Item = &'a Owner> {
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

impl Owner {
    /// Whether the project's chats with this agent have it.
    pub fn is_on(&self, off: &LeftOutBy) -> bool {
        let part = self.part.as_ref();
        !part.is_some_and(|part| (off.get(&self.agent)).is_some_and(|off| off.contains(part)))
    }
}

/// What the agents bring, as far as it is known.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Items {
    pub all: Vec<Item>,
    /// One of them is still read for the first time.
    pub is_loading: bool,
    /// Those that couldn't be read.
    pub unread: Vec<HarnessId>,
}

impl Items {
    /// `has`: what is known of an agent.
    pub fn of<'a>(has: impl Fn(&HarnessId) -> Option<&'a AgentHas>) -> Self {
        let mut items = Self::default();
        let agents = AGENTS.map(|id| HarnessId(id.into()));
        for agent in &agents {
            match has(agent).map_or(&AgentPhase::Idle, |has| &has.phase) {
                AgentPhase::Idle | AgentPhase::Loading => items.is_loading = true,
                AgentPhase::Failed { .. } => items.unread.push(agent.clone()),
                AgentPhase::Ready | AgentPhase::Missing | AgentPhase::Off => {}
            }
        }
        for group in [Group::Plugin, Group::Skill] {
            let from = items.all.len();
            for agent in &agents {
                let Some(has) = has(agent).filter(|has| has.phase == AgentPhase::Ready) else {
                    continue;
                };
                let of_it = match group {
                    Group::Plugin => plugins(has),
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

#[cfg(test)]
mod tests {
    use super::*;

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
            let name = |ids: &[&HarnessId]| {
                ids.iter()
                    .map(|id| &*id.0)
                    .collect::<Vec<_>>()
                    .join(" and ")
            };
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
