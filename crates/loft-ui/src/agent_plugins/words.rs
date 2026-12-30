// Changed for Aere Agents: new here.
//! How a thing that an agent has is shown: its name, a line about it, its picture, and what can be done with it.

use crate::project::given::drawing;
use crate::project::plugin_pictures;
use crate::store::AppStore;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::{App, Div, Entity};
use loft_protocol::project_kit::{called, on_a_line};
use loft_protocol::{
    AgentBusy, AgentExtra, AgentHas, AgentItem, AgentPlugin, AgentServer, AgentSkill, ExtraKind,
    HarnessId, ServerFrom, ServerState,
};

/// One of an agent's things.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum One<'a> {
    Plugin(&'a AgentPlugin),
    Server(&'a AgentServer),
    Skill(&'a AgentSkill),
    Extra(&'a AgentExtra),
}

/// "Plugins": from a marketplace, the person's own servers, and what the agent's account brings.
pub(super) fn plugins(has: &AgentHas) -> Vec<One<'_>> {
    let servers = has.servers.iter().map(One::Server);
    let plugins = has.plugins.iter().map(One::Plugin).chain(servers);
    plugins.chain(extras(has, ExtraKind::App)).collect()
}

pub(super) fn skills(has: &AgentHas) -> Vec<One<'_>> {
    let skills = has.skills.iter().map(One::Skill);
    skills.chain(extras(has, ExtraKind::Command)).collect()
}

pub(super) fn extras(has: &AgentHas, kind: ExtraKind) -> impl Iterator<Item = One<'_>> {
    let extras = has.extras.iter().filter(move |extra| extra.kind == kind);
    extras.map(One::Extra)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Picture {
    /// Its marketplace's, or its first letter.
    Logo(Option<String>),
    Icon(IconName),
}

impl Picture {
    pub fn draw(
        &self,
        store: &Entity<AppStore>,
        name: &str,
        side: f32,
        p: &Palette,
        cx: &mut App,
    ) -> Div {
        match self {
            Self::Logo(logo) => {
                plugin_pictures::picture((store, None), name, logo.as_deref(), side, p, cx)
            }
            Self::Icon(icon) => drawing(*icon, side, p),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Act {
    Update,
    SignIn,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Look {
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
pub(super) fn first_sentence(text: &str) -> String {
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
            picture: Picture::Icon(IconName::Plug),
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
                look.picture = Picture::Icon(IconName::BookOpen);
                look.others = skill.shared_with.clone();
            }
            Self::Extra(extra) => {
                look.name = called(&extra.name);
                look.line = first_sentence(&extra.line);
                match extra.kind {
                    ExtraKind::App => look.line = "From ChatGPT".into(),
                    ExtraKind::Command => look.picture = Picture::Icon(IconName::Terminal),
                    ExtraKind::Helper => look.picture = Picture::Icon(IconName::Bot),
                    ExtraKind::Instructions => {
                        look.picture = Picture::Icon(IconName::FileText);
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
