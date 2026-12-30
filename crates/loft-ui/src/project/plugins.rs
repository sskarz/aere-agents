// Changed for Aere Agents: new here.
//! What a project has to work with besides the agents' own: plugins from the marketplace, and tools the person added themselves (`tools.rs`).
//! Both are shown alike, in the Context tab and in the project's settings, and much the same can be done with each: that is [`Kit`]. A
//! plugin's tools are only shown as the plugin's.

use super::tools::{self, Act, At, Look, SignIn, called, count_of, on_a_line, says};
use super::{plugin_card, plugin_pictures};
use crate::store::AppStore;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::{App, Div, Entity, Window};
use loft_protocol::{
    ContextChange, ErrorCode, PluginAt, ProjectContext, ProjectId, ProjectPlugin, ProjectTool,
    Request, Response,
};
use std::rc::Rc;

/// One thing of the project's own.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Kit {
    /// With the tools that came with it.
    Plugin(ProjectPlugin, Vec<ProjectTool>),
    Tool(ProjectTool),
}

/// All of them, the plugins first.
pub(crate) fn all(context: &ProjectContext) -> Vec<Rc<Kit>> {
    let plugins = context.plugins.iter().map(|plugin| {
        let is_its = |tool: &&ProjectTool| tool.plugin.as_ref() == Some(&plugin.id);
        let its = context.tools.iter().filter(is_its).cloned();
        Kit::Plugin(plugin.clone(), its.collect())
    });
    let is_its =
        |tool: &ProjectTool, plugin: &ProjectPlugin| tool.plugin.as_ref() == Some(&plugin.id);
    let own = context.tools.iter().filter(|tool| {
        // (One whose plugin nobody knows is still there to be seen.)
        !context.plugins.iter().any(|plugin| is_its(tool, plugin))
    });
    let own = own.cloned().map(Kit::Tool);
    plugins.chain(own).map(Rc::new).collect()
}

impl Kit {
    pub fn id(&self) -> &str {
        match self {
            Self::Plugin(plugin, _) => &plugin.id,
            Self::Tool(tool) => &tool.id,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Plugin(plugin, _) => &plugin.name,
            Self::Tool(tool) => &tool.name,
        }
    }

    pub fn is_on(&self) -> bool {
        match self {
            Self::Plugin(plugin, _) => plugin.is_on,
            Self::Tool(tool) => tool.is_on,
        }
    }

    pub fn look(&self) -> Look {
        match self {
            Self::Plugin(plugin, tools) => look(plugin, tools),
            Self::Tool(tool) => Look::of(tool),
        }
    }

    pub fn picture(
        &self,
        of: (&Entity<AppStore>, &ProjectId),
        side: f32,
        p: &Palette,
        cx: &mut App,
    ) -> Div {
        match self {
            Self::Plugin(plugin, _) => {
                let logo = plugin.logo.as_deref();
                plugin_pictures::picture((of.0, Some(of.1)), &plugin.name, logo, side, p, cx)
            }
            Self::Tool(_) => tools::plug(side, p),
        }
    }

    /// `act` as a change of the project. `None`: it changes nothing in it by itself.
    pub fn change(&self, act: Act) -> Option<ContextChange> {
        let id = self.id().to_owned();
        Some(match (self, act) {
            (Self::Plugin(..), Act::Turn(is_on)) => ContextChange::TurnPlugin { id, is_on },
            (Self::Plugin(..), Act::Remove) => ContextChange::RemovePlugin { id },
            (Self::Plugin(_, tools), Act::SignOut) => {
                let signed_in = tools.iter().find(|tool| tool.sign_in.is_done)?;
                let id = signed_in.id.clone();
                ContextChange::SignOutOfTool { id }
            }
            (Self::Tool(_), Act::Turn(is_on)) => ContextChange::TurnTool { id, is_on },
            (Self::Tool(_), Act::Remove) => ContextChange::RemoveTool { id },
            (Self::Tool(_), Act::SignOut) => ContextChange::SignOutOfTool { id },
            _ => return None,
        })
    }

    /// What brings it back after `Act::Remove`.
    pub fn back(&self) -> ContextChange {
        let id = self.id().to_owned();
        match self {
            Self::Plugin(..) => ContextChange::RestorePlugin { id },
            Self::Tool(_) => ContextChange::RestoreTool { id },
        }
    }

    /// The tool a sign-in is about: the first that wants one, else the first that has one.
    pub fn signs_in(&self) -> Option<&ProjectTool> {
        match self {
            Self::Tool(tool) => Some(tool),
            Self::Plugin(_, tools) => signs_in(tools),
        }
    }

    /// Opens what is known of it, where it is changed.
    pub fn open(
        &self,
        store: &Entity<AppStore>,
        project: &ProjectId,
        window: &mut Window,
        cx: &mut App,
    ) {
        match self {
            Self::Plugin(plugin, _) => {
                let first = plugin_card::First {
                    name: plugin.name.clone(),
                    description: plugin.description.clone(),
                    logo: plugin.logo.clone(),
                    is_added: true,
                    has_update: plugin.has_update,
                };
                let id = plugin.id.clone();
                let at = PluginAt::Project { id };
                plugin_card::open(store, project, at, first, None, window, cx);
            }
            Self::Tool(tool) => tools::open_card(store, project, Some(tool), window, cx),
        }
    }

    /// Its menu, in a list or on its picture.
    pub fn menu(
        &self,
        menu: PopupMenu,
        at: At,
        acts: impl Fn(Act, &mut Window, &mut App) + 'static,
    ) -> PopupMenu {
        let (plugin, its) = match self {
            Self::Plugin(plugin, its) => (plugin, its),
            Self::Tool(tool) => return tools::menu(menu, tool, at, acts),
        };
        let item = tools::items(acts);
        let remove = item("Remove from Project", IconName::Trash, Act::Remove);
        if at.is_away {
            return menu.item(remove);
        }
        let menu = menu.item(item("Details…", IconName::Info, Act::Edit));
        let menu = match plugin.has_update {
            // (The same card: it fetches the new version, and says what is in it.)
            true => menu.item(item("Update…", IconName::Download, Act::Edit)),
            false => menu,
        };
        let menu = match its.is_empty() {
            true => menu,
            false => {
                let check = item("Check Again", IconName::RefreshCw, Act::Check);
                menu.item(check.disabled(!plugin.is_on))
            }
        };
        let menu = tools::sign_in_items(menu, sign_in(its), at.is_elsewhere, &item);
        let menu = match its.iter().any(|tool| tool.sign_in.is_done) {
            true => menu.item(item("Sign Out", IconName::LogOut, Act::SignOut)),
            false => menu,
        };
        let words = if plugin.is_on { "Turn Off" } else { "Turn On" };
        menu.item(item(words, IconName::Power, Act::Turn(!plugin.is_on)))
            .separator()
            .item(remove)
    }
}

fn signs_in(tools: &[ProjectTool]) -> Option<&ProjectTool> {
    let with = |is: fn(SignIn) -> bool| tools.iter().find(|tool| is(SignIn::of(tool)));
    with(|is| is == SignIn::Waiting)
        .or_else(|| with(SignIn::is_wanted))
        .or_else(|| with(|is| is == SignIn::Done))
}

/// How a plugin stands with it, by its tools.
fn sign_in(tools: &[ProjectTool]) -> SignIn {
    signs_in(tools).map_or(SignIn::None, SignIn::of)
}

fn look(plugin: &ProjectPlugin, tools: &[ProjectTool]) -> Look {
    let sign_in = sign_in(tools);
    let failed = tools.iter().find_map(|tool| tool.problem.as_deref());
    let (line, is_bad) = match (sign_in, failed) {
        _ if !plugin.is_on => ("Off · chats don’t load it".into(), false),
        (SignIn::Waiting, _) => {
            let waits = signs_in(tools).map(Look::of);
            (waits.map(|look| look.line).unwrap_or_default(), false)
        }
        (is, _) if is.is_wanted() => match tools.len() {
            1 => ("Sign in to use it".into(), true),
            _ => ("Sign in to use all of it".into(), true),
        },
        (_, Some(why)) => (
            format!("Its tools couldn’t start: {}", on_a_line(why)),
            true,
        ),
        _ => (brings(plugin, tools), false),
    };
    let signed = match tools.iter().any(|tool| tool.sign_in.is_done) {
        true => " · signed in",
        false => "",
    };
    Look {
        name: called(&plugin.name),
        line,
        detail: format!("From {} · this project only{signed}", called(&plugin.from)),
        is_bad,
        sign_in,
    }
}

/// "2 tools and 4 skills · update available"
fn brings(plugin: &ProjectPlugin, tools: &[ProjectTool]) -> String {
    let counts: Option<Vec<u32>> = tools.iter().map(|tool| tool.tool_count).collect();
    let counts = counts.filter(|counts| !counts.is_empty());
    let brings = on_a_line(&plugin.brings);
    let line = match (counts, brings.strip_prefix("Tools")) {
        (Some(counts), Some(rest)) => {
            let count: u64 = counts.into_iter().map(u64::from).sum();
            format!("{}{rest}", count_of(count as usize))
        }
        _ => brings,
    };
    match plugin.has_update {
        true => format!("{line} · update available"),
        false => line,
    }
}

// -- trying its tools ---------------------------------------------------------

/// Starts each of a plugin's tools as an agent would, and says how it went. `after`: what was done to it just before, like "Added". `then`: it
/// is done.
pub(crate) fn check(
    store: &Entity<AppStore>,
    project: &ProjectId,
    plugin: &ProjectPlugin,
    tools: &[ProjectTool],
    after: Option<&'static str>,
    cx: &mut App,
    then: impl FnOnce(&mut App) + 'static,
) {
    let name = called(&plugin.name);
    let did = after.map_or(String::new(), |after| format!("{after} {name}."));
    // (Nothing of one that is off is started.)
    if !plugin.is_on || tools.is_empty() {
        let still = if plugin.is_on {
            ""
        } else {
            " It is still off."
        };
        store.update(cx, |_, cx| says(format!("{did}{still}"), cx));
        cx.defer(then);
        return;
    }
    let whose = match after {
        Some(_) => format!("{did} Checking its tools…"),
        None => format!("Checking {name}’s tools…"),
    };
    let checks = Checks {
        project: project.clone(),
        name,
        did,
        left: tools.iter().rev().map(|tool| tool.id.clone()).collect(),
        count: 0,
        wants_sign_in: false,
        problem: None,
        then: Box::new(then),
    };
    store.update(cx, |store, cx| {
        says(whose, cx);
        checks.goes_on(store, cx);
    });
}

struct Checks {
    project: ProjectId,
    name: String,
    /// "Added Notion."
    did: String,
    left: Vec<String>,
    count: usize,
    wants_sign_in: bool,
    problem: Option<String>,
    then: Box<dyn FnOnce(&mut App)>,
}

impl Checks {
    fn goes_on(mut self, store: &mut AppStore, cx: &mut gpui_kit::Context<AppStore>) {
        let Some(tool_id) = self.left.pop() else {
            self.tells(store, cx);
            return;
        };
        let request = Request::CheckProjectTool {
            project_id: self.project.clone(),
            tool_id,
        };
        store.request_result(request, cx, move |store, answer, cx| {
            match answer {
                Ok(Response::ToolFound { found }) if found.wants_sign_in => {
                    self.wants_sign_in = true;
                }
                Ok(Response::ToolFound { found }) => {
                    self.count += found.tools.len();
                    self.problem = self.problem.or(found.problem);
                }
                // (It was updated or removed meanwhile, or a newer check says it.)
                Err(err) if err.code == ErrorCode::Stopped => {
                    cx.defer(self.then);
                    return;
                }
                Err(err) => self.problem = self.problem.or(Some(err.message)),
                Ok(_) => {}
            }
            self.goes_on(store, cx);
        });
    }

    fn tells(self, store: &mut AppStore, cx: &mut gpui_kit::Context<AppStore>) {
        let name = &self.name;
        if let Some(why) = &self.problem {
            let why = on_a_line(why);
            store.fail(format!("{name}’s tools couldn’t start: {why}"), cx);
        } else if self.wants_sign_in {
            let words = format!("{} {name} wants you to sign in.", self.did);
            says(words.trim_start().to_owned(), cx);
        } else {
            let mut threads = store.workspace.threads.iter();
            let has_chats = threads.any(|thread| thread.project_id == self.project);
            let when = match !self.did.is_empty() && has_chats {
                true => " Open chats have it when their agent next starts.",
                false => "",
            };
            says(format!("{name} works: {}.{when}", count_of(self.count)), cx);
        }
        cx.defer(self.then);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loft_protocol::ToolSignIn;

    fn plugin() -> ProjectPlugin {
        ProjectPlugin {
            id: "p".into(),
            name: "Notion".into(),
            description: String::new(),
            logo: None,
            from: "Claude Code".into(),
            is_on: true,
            brings: "Tools and 4 skills".into(),
            has_update: false,
        }
    }

    fn its(count: Option<u32>) -> ProjectTool {
        ProjectTool {
            id: "t".into(),
            name: "notion".into(),
            target: "https://mcp.example.com".into(),
            is_web: true,
            plugin: Some("p".into()),
            key_names: Vec::new(),
            is_on: true,
            tool_count: count,
            problem: None,
            sign_in: ToolSignIn::default(),
            moved_from: Vec::new(),
        }
    }

    #[test]
    fn a_plugin_s_tools_are_shown_as_the_plugin_s() {
        let own = ProjectTool {
            plugin: None,
            ..its(None)
        };
        let lost = ProjectTool {
            plugin: Some("gone".into()),
            ..its(None)
        };
        let context = ProjectContext {
            plugins: vec![plugin()],
            tools: vec![own.clone(), its(Some(2)), lost.clone()],
            ..ProjectContext::default()
        };
        let all: Vec<Kit> = all(&context).iter().map(|kit| (**kit).clone()).collect();
        let plugin = Kit::Plugin(plugin(), vec![its(Some(2))]);
        assert_eq!(all, [plugin, Kit::Tool(own), Kit::Tool(lost)]);
    }

    #[test]
    fn a_plugin_says_what_it_brings_and_how_it_is() {
        let says = |plugin: &ProjectPlugin, tools: &[ProjectTool]| {
            let look = look(plugin, tools);
            (look.line, look.is_bad)
        };
        let ok = |line: &str| (line.to_owned(), false);
        let bad = |line: &str| (line.to_owned(), true);
        let mut plugin = plugin();
        let look = look(&plugin, &[its(None)]);
        assert_eq!(look.detail, "From Claude Code · this project only");
        assert_eq!(look.line, "Tools and 4 skills");
        let two = [its(Some(1)), its(Some(2))];
        assert_eq!(says(&plugin, &two), ok("3 tools and 4 skills"));
        assert_eq!(says(&plugin, &two[..1]), ok("1 tool and 4 skills"));
        plugin.has_update = true;
        let line = "1 tool and 4 skills · update available";
        assert_eq!(says(&plugin, &two[..1]), ok(line));

        let mut failed = its(None);
        failed.problem = Some("It stopped\nright away.".into());
        let (line, is_bad) = says(&plugin, std::slice::from_ref(&failed));
        assert!(line.starts_with("Its tools couldn’t start: It stopped") && is_bad);
        assert!(!line.contains('\n'));
        let mut wants = its(None);
        wants.sign_in.is_wanted = true;
        assert_eq!(
            says(&plugin, std::slice::from_ref(&wants)),
            bad("Sign in to use it")
        );
        let more = [failed, wants];
        assert_eq!(says(&plugin, &more), bad("Sign in to use all of it"));
        plugin.is_on = false;
        assert_eq!(says(&plugin, &more), ok("Off · chats don’t load it"));
    }

    /// Of several tools, the one that needs the person is what a press is about.
    #[test]
    fn a_sign_in_is_about_the_tool_that_wants_it() {
        let mut done = its(Some(1));
        done.sign_in.is_done = true;
        let mut wants = its(None);
        wants.id = "wants".into();
        wants.sign_in.is_wanted = true;
        let kit = Kit::Plugin(plugin(), vec![its(None), done, wants]);
        assert_eq!(kit.signs_in().unwrap().id, "wants");
        assert_eq!(kit.look().sign_in, SignIn::Wanted);
        let detail = "From Claude Code · this project only · signed in";
        assert_eq!(kit.look().detail, detail);
        let plain = Kit::Plugin(plugin(), vec![its(None)]);
        assert!(plain.signs_in().is_none() && plain.change(Act::SignOut).is_none());
    }
}
