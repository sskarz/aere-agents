// Changed for Aere Agents.
//! Settings window (⌘,): appearance, agents, worktrees, about. Every change
//! goes straight into `config.toml` (comments and formatting kept) and is
//! applied live: appearance in the app, harness/worktree settings in the
//! daemon (`Request::ReloadConfig`).

use crate::agent_plugins::page::PluginsView;
use crate::buttons;
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::store::AppStore;
use crate::theme::{self, Palette};
use crate::title_bar::MovesWindow as _;
use crate::workspace::{
    Back, CloseInnermost, CloseWindow, FindInThread, LearnAere, ReportABug, ShowTips,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, Focusable as _,
    FontWeight, Global, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render,
    SharedString, Size, StatefulInteractiveElement as _, Styled as _, Subscription,
    TitlebarOptions, Window, WindowBounds, WindowOptions, div, point, prelude::FluentBuilder as _,
    px, size,
};
use loft_config::{Config, SettingValue};
use loft_protocol::{Request, Response, UpdateCheck};

pub(crate) mod agent_keys;
pub(crate) mod agent_row;
pub(crate) mod agents;
mod agents_more;
mod appearance;
mod browser;
mod find;
mod general;
mod header;
mod look;
pub(crate) mod machines;
pub(crate) use machines::allow::AllowView;
mod more;
pub(crate) mod project_card;
mod project_memory;
mod project_models;
mod projects;
mod shortcuts;
mod sidebar;
mod ssh;
mod threads;
mod usage;
mod voice;
pub(crate) mod web;
mod worktrees;

pub use find::findable;
use look::Found;

/// What the window showed and how large it was when it was open last.
struct LastTime(Section, Size<Pixels>);
impl Global for LastTime {}

struct SettingsWindow(AnyWindowHandle, gpui_kit::WeakEntity<SettingsView>);
impl Global for SettingsWindow {}

/// Settings drawn inside the main window: where there is only one window
/// (Aere Agents in a browser tab).
struct SettingsOverlay(Entity<SettingsView>);
impl Global for SettingsOverlay {}

thread_local! {
    /// `AERE_AGENTS_DEV_TAB=settings:<section>@end`: the page opens scrolled
    /// to its end (for screenshots of what is below the fold), for this
    /// many more frames while what it lists comes in.
    static DEV_SCROLL_END: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// The settings page scrolls to its end as it opens (a dev hook).
pub fn dev_scroll_to_end() {
    DEV_SCROLL_END.set(300);
}

/// Whether the window is open, at `section`.
pub(crate) fn shows(section: Section, cx: &mut App) -> bool {
    let window = cx.try_global::<SettingsWindow>();
    let Some((handle, view)) = window.map(|w| (w.0, w.1.clone())) else {
        return false;
    };
    let is_there = view
        .upgrade()
        .is_some_and(|view| view.read(cx).section == section);
    is_there && handle.update(cx, |_, _, _| ()).is_ok()
}

/// Open the settings window (optionally at a section), or bring the open
/// one to the front.
pub fn open(store: Entity<AppStore>, section: Option<Section>, cx: &mut App) {
    // Settings are this computer's, even from a window on another one.
    let store = if store.read(cx).remote().is_some() {
        crate::windows::local_store(cx).unwrap_or(store)
    } else {
        store
    };
    if crate::host::IS_WEB {
        open_in_window(store, section, cx);
        return;
    }
    if let Some(SettingsWindow(handle, view)) = cx
        .try_global::<SettingsWindow>()
        .map(|w| SettingsWindow(w.0, w.1.clone()))
        && handle
            .update(cx, |_, window, cx| {
                window.activate_window();
                // (What was looked for is over.)
                let _ = view.update(cx, |v, cx| {
                    v.clears_search(window, cx);
                    if let Some(section) = section {
                        v.goes(section, window, cx);
                    }
                    // (A question over the window keeps the keys.)
                    if !window.has_active_dialog(cx) {
                        v.focuses_section(window, cx);
                    }
                });
            })
            .is_ok()
    {
        return;
    }
    let last = cx.try_global::<LastTime>().map(|last| (last.0, last.1));
    let before = last.map(|(section, _)| section);
    let section = section.or(before.filter(|it| !it.begins_something()));
    // (No larger than the screen has room for.)
    let room = cx.primary_display().map(|it| it.bounds().size);
    let fits = |wide: f32, high: f32| {
        let room = room.unwrap_or(size(px(wide), px(high)));
        size(px(wide).min(room.width), px(high).min(room.height))
    };
    let first = last.map_or(fits(900., 700.), |(_, size)| size);
    let bounds = Bounds::centered(None, first, cx);
    let opened = gpui_kit::open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(fits(900., 640.)),
            titlebar: Some(TitlebarOptions {
                title: Some("Settings".into()),
                appears_transparent: true,
                traffic_light_position: Some(crate::window_buttons::system_ones()),
            }),
            app_owns_titlebar_drag: crate::title_bar::OWNS_DRAG,
            ..Default::default()
        },
        cx,
        move |window, cx| {
            cx.new(|cx| {
                let mut view = SettingsView::new(store.clone(), window, cx);
                if let Some(section) = section {
                    view.section = section;
                }
                view.focuses_section(window, cx);
                let this = cx.weak_entity();
                window.on_window_should_close(cx, move |window, cx| {
                    this.update(cx, |this, cx| this.may_go(window, cx))
                        .unwrap_or(true)
                });
                view
            })
        },
    );
    match opened {
        Ok((handle, view)) => cx.set_global(SettingsWindow(handle, view.downgrade())),
        Err(err) => tracing::error!("open settings: {err:#}"),
    }
}

/// Settings over the main window's content (see [`overlay`]).
fn open_in_window(store: Entity<AppStore>, section: Option<Section>, cx: &mut App) {
    if let Some(view) = cx.try_global::<SettingsOverlay>().map(|o| o.0.clone()) {
        if let Some(section) = section {
            in_open(cx, move |v, window, cx| v.goes(section, window, cx));
        } else {
            view.update(cx, |v, cx| {
                v.mobile_nav_open = true;
                cx.notify();
            });
        }
        return;
    }
    let Some(handle) = cx.active_window().or_else(|| cx.windows().first().copied()) else {
        return;
    };
    // Deferred: this is usually called from inside that window's own event
    // handling, where it can't be borrowed again.
    cx.defer(move |cx| {
        let _ = handle.update(cx, |_, window, cx| {
            let view = cx.new(|cx| {
                let mut view = SettingsView::new(store.clone(), window, cx);
                if let Some(section) = section {
                    view.section = section;
                    view.mobile_nav_open = false;
                } else {
                    view.mobile_nav_open = true;
                }
                view
            });
            window.focus(&view.read(cx).focus.clone(), cx);
            cx.set_global(SettingsWindow(handle, view.downgrade()));
            cx.set_global(SettingsOverlay(view));
            window.refresh();
        });
    });
}

/// Close in-window settings.
pub fn close(cx: &mut App) {
    if cx.try_global::<SettingsOverlay>().is_some() {
        cx.remove_global::<SettingsOverlay>();
        cx.refresh_windows();
    }
}

/// In-window settings, for the main window's root view to draw over
/// everything else (`None` when closed, and always on the desktop, where
/// settings have a window of their own).
pub fn overlay(cx: &App) -> Option<AnyElement> {
    let view = cx.try_global::<SettingsOverlay>()?.0.clone();
    Some(
        div()
            .absolute()
            .inset_0()
            .occlude()
            .child(view)
            .into_any_element(),
    )
}

/// Whether settings are drawn over the main window.
pub(crate) fn covers_the_window(cx: &App) -> bool {
    cx.has_global::<SettingsOverlay>()
}

/// Re-read `config.toml` into an open settings window (changed elsewhere).
pub fn refresh(cx: &mut App) {
    if let Some(view) = cx.try_global::<SettingsWindow>().map(|w| w.1.clone()) {
        let _ = view.update(cx, |v, cx| {
            let paths = v.store.read(cx).paths().clone();
            if let Ok(c) = crate::host::load_config(&paths) {
                v.config = c;
                v.studio.themes = crate::themes::all(&paths.home);
            }
            cx.notify();
        });
    }
}

/// Whether Aere may quit as far as the open settings go: [`SettingsView::may_go`]. If not, they come to the front.
pub(crate) fn may_quit(cx: &mut App) -> bool {
    let window = cx.try_global::<SettingsWindow>();
    let Some((handle, view)) = window.map(|w| (w.0, w.1.clone())) else {
        return true;
    };
    let may = handle.update(cx, |_, window, cx| {
        let may = view.update(cx, |view, cx| view.may_go(window, cx));
        let may = may.unwrap_or(true);
        if !may {
            window.activate_window();
        }
        may
    });
    may.unwrap_or(true)
}

/// One project's settings, over the window that is in front.
pub fn open_project(store: Entity<AppStore>, project: loft_protocol::ProjectId, cx: &mut App) {
    project_card::open(store, project, project_card::Page::General, cx);
}

/// The same, at the folders its agents work in.
pub(crate) fn open_project_folders(
    store: Entity<AppStore>,
    project: loft_protocol::ProjectId,
    cx: &mut App,
) {
    project_card::open(store, project, project_card::Page::Folders, cx);
}

/// What is asked of the settings that were just told to open. In a browser
/// they are made a moment later.
fn in_open(
    cx: &mut App,
    asks: impl FnOnce(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + 'static,
) {
    cx.defer(move |cx| {
        if let Some((handle, view)) = cx
            .try_global::<SettingsWindow>()
            .map(|w| (w.0, w.1.clone()))
        {
            let _ = handle.update(cx, |_, window, cx| {
                view.update(cx, |v, cx| {
                    v.mobile_nav_open = false;
                    asks(v, window, cx);
                    cx.notify();
                })
            });
        }
    });
}

/// Open the settings window on one agent's page.
pub fn open_agent(store: Entity<AppStore>, harness: &str, cx: &mut App) {
    open(store, Some(Section::Agents), cx);
    let Some(agent) = agents::AGENTS.iter().find(|(id, _)| *id == harness) else {
        return;
    };
    in_open(cx, |v, window, cx| {
        v.goes_to((Section::Agents, Some(agent.0)), window, cx)
    });
}

/// The settings that are open.
#[cfg(test)]
pub(crate) fn shown(cx: &App) -> Option<Entity<SettingsView>> {
    cx.try_global::<SettingsWindow>()?.1.upgrade()
}

/// Open the settings window at a setting, as search does.
pub(crate) fn open_at(store: Entity<AppStore>, it: &'static find::Findable, cx: &mut App) {
    open(store, Some(it.section), cx);
    in_open(cx, |v, window, cx| v.goes_to_findable(it, window, cx));
}

/// Open the settings window on what `agent` has for all of its chats.
/// `agent`: whose, if not of the one that was looked at last.
pub(crate) fn open_plugins(
    store: Entity<AppStore>,
    agent: Option<&loft_protocol::HarnessId>,
    cx: &mut App,
) {
    if let Some(agent) = agent.cloned() {
        crate::agent_plugins::of(&store, cx).update(cx, |board, _| board.agent = agent);
    }
    open(store, Some(Section::Plugins), cx);
    // (Another page of it may be open.)
    in_open(cx, |v, _, _| {
        v.plugins = None;
        v.scroll.set_offset(point(px(0.), px(0.)));
    });
}

/// The agents the settings window has a page for: (harness id, name).
pub fn agents() -> &'static [(&'static str, &'static str)] {
    &agents::AGENTS
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    General,
    Appearance,
    Agents,
    /// What each agent has for all of its chats.
    Plugins,
    /// How chats are named, and what becomes of them.
    Threads,
    /// Dictation: speech models, cleanup.
    Voice,
    Projects,
    Worktrees,
    /// The browser panel: search engine, home page, which browser.
    Browser,
    /// Themes, accent, widths and fonts.
    Themes,
    Shortcuts,
    /// Tokens and cost across threads, and the agents' plan limits.
    Usage,
    /// Aere Agents in a browser (desktop only: a browser session may not
    /// manage its own access).
    Web,
    /// The person's iPhone and their other computers (desktop only).
    Machines,
    About,
    /// Where the pages are that today's app doesn't have.
    More,
}

impl Section {
    pub fn parse(s: &str) -> Option<Self> {
        Self::all()
            .into_iter()
            .find(|sec| sec.label().eq_ignore_ascii_case(s) || sec.slug() == s)
    }

    /// As they follow each other in the sidebar, then on "More".
    const ALL: [Section; 16] = [
        Section::About,
        Section::General,
        Section::Appearance,
        Section::Shortcuts,
        Section::Agents,
        Section::Plugins,
        Section::Machines,
        Section::More,
        Section::Threads,
        Section::Projects,
        Section::Worktrees,
        Section::Voice,
        Section::Browser,
        Section::Usage,
        Section::Themes,
        Section::Web,
    ];

    /// The sections this build has.
    pub(crate) fn all() -> Vec<Section> {
        Self::ALL
            .into_iter()
            .filter(|section| {
                !(crate::host::IS_WEB && matches!(section, Section::Web | Section::Machines))
            })
            .collect()
    }

    /// It starts agents' programs, looks at the network or lets machines ask. So it opens only for somebody who chose it.
    fn begins_something(self) -> bool {
        match self {
            Section::Agents
            | Section::Plugins
            | Section::Machines
            | Section::Usage
            | Section::Web => true,
            Section::General
            | Section::Appearance
            | Section::Shortcuts
            | Section::More
            | Section::Threads
            | Section::Projects
            | Section::Worktrees
            | Section::Voice
            | Section::Browser
            | Section::Themes
            | Section::About => false,
        }
    }

    /// The page it is opened from, if it isn't in the sidebar itself.
    fn parent(self) -> Option<Section> {
        match self {
            Section::Threads
            | Section::Projects
            | Section::Worktrees
            | Section::Voice
            | Section::Browser
            | Section::Usage
            | Section::Themes
            | Section::Web => Some(Section::More),
            _ => None,
        }
    }

    /// One word, for links and the dev hook (`settings:web`).
    fn slug(self) -> &'static str {
        match self {
            Section::General => "general",
            Section::Appearance => "appearance",
            Section::Agents => "agents",
            Section::Plugins => "plugins",
            Section::Threads => "threads",
            Section::Voice => "voice",
            Section::Projects => "projects",
            Section::Worktrees => "worktrees",
            Section::Browser => "browser",
            Section::Themes => "themes",
            Section::Shortcuts => "shortcuts",
            Section::Usage => "usage",
            Section::Web => "web",
            Section::Machines => "machines",
            Section::About => "about",
            Section::More => "more",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Section::General => "General",
            Section::Appearance => "Appearance",
            Section::Agents => "AI Agents",
            Section::Plugins => "Plugins & Skills",
            Section::Threads => "Chats",
            Section::Voice => "Voice",
            Section::Projects => "Projects",
            Section::Worktrees => "Worktrees",
            Section::Browser => "Browser",
            Section::Themes => "Themes & Fonts",
            Section::Shortcuts => "Shortcuts",
            Section::Usage => "Usage",
            Section::Web => "Web Access",
            Section::Machines => "Your Machines",
            Section::About => "About & Updates",
            Section::More => "More",
        }
    }

    /// In the command bar.
    pub fn icon(self) -> IconName {
        match self {
            Section::General => IconName::Settings,
            Section::Appearance | Section::Themes => IconName::Sun,
            Section::Agents => IconName::Bot,
            Section::Plugins => IconName::Plug,
            Section::Threads => IconName::MessageSquare,
            Section::Voice => IconName::Mic,
            Section::Projects => IconName::FolderOpen,
            Section::Worktrees => IconName::GitBranch,
            Section::Browser => IconName::Globe,
            Section::Shortcuts => IconName::Keyboard,
            Section::Usage => IconName::ChartPie,
            Section::Web => IconName::GlobeLock,
            Section::Machines => IconName::MonitorSmartphone,
            Section::About => IconName::Sparkles,
            Section::More => IconName::Ellipsis,
        }
    }

    /// Its drawing in Settings, as today's app has it.
    fn drawing(self) -> &'static str {
        match self {
            // (About has the app's own mark.)
            Section::General | Section::About => "settings/gear.svg",
            Section::Appearance => "settings/window.svg",
            Section::Shortcuts => "settings/keyboard.svg",
            Section::Agents => "settings/terminal.svg",
            Section::Plugins => "settings/puzzle.svg",
            Section::Machines => "settings/machines.svg",
            Section::More => "settings/more.svg",
            Section::Threads => "settings/note.svg",
            Section::Projects => "settings/folder.svg",
            Section::Worktrees => "settings/code.svg",
            Section::Voice => "settings/microphone.svg",
            Section::Browser => "settings/globe.svg",
            Section::Usage => "settings/chart.svg",
            Section::Themes => "settings/brush.svg",
            Section::Web => "settings/lock.svg",
        }
    }
}

/// The drawings of the pages, for the app's own pictures (`assets.rs`).
pub(crate) fn drawing(path: &str) -> Option<&'static [u8]> {
    Some(match path {
        "settings/brush.svg" => include_bytes!("../assets/settings/brush.svg"),
        "settings/chart.svg" => include_bytes!("../assets/settings/chart.svg"),
        "settings/code.svg" => include_bytes!("../assets/settings/code.svg"),
        "settings/folder.svg" => include_bytes!("../assets/settings/folder.svg"),
        "settings/gear.svg" => include_bytes!("../assets/settings/gear.svg"),
        "settings/globe.svg" => include_bytes!("../assets/settings/globe.svg"),
        "settings/keyboard.svg" => include_bytes!("../assets/settings/keyboard.svg"),
        "settings/lock.svg" => include_bytes!("../assets/settings/lock.svg"),
        "settings/machines.svg" => include_bytes!("../assets/settings/machines.svg"),
        "settings/magnifier.svg" => include_bytes!("../assets/settings/magnifier.svg"),
        "settings/microphone.svg" => include_bytes!("../assets/settings/microphone.svg"),
        "settings/more.svg" => include_bytes!("../assets/settings/more.svg"),
        "settings/note.svg" => include_bytes!("../assets/settings/note.svg"),
        "settings/puzzle.svg" => include_bytes!("../assets/settings/puzzle.svg"),
        "settings/terminal.svg" => include_bytes!("../assets/settings/terminal.svg"),
        "settings/window.svg" => include_bytes!("../assets/settings/window.svg"),
        _ => return None,
    })
}

/// Text fields, saved on Enter or blur.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Field {
    UiFont,
    MonoFont,
    BranchPrefix,
    ProjectsDir,
    NewProjectsDir,
    WebBind,
    WebPort,
    WebCert,
    WebKey,
    WebHosts,
    /// A search address of the user's own (`browser.search`).
    BrowserSearch,
    BrowserHome,
    BrowserApp,
    TitleModel,
    TitleInstructions,
    /// Custom days before archived threads are deleted.
    ArchiveDays,
    /// Terms dictation should spell right, comma-separated.
    VoiceWords,
    /// Added to the transcript cleanup's instructions.
    VoiceInstructions,
}

impl Field {
    fn key(self) -> &'static [&'static str] {
        match self {
            Field::UiFont => &["ui", "font_family"],
            Field::MonoFont => &["ui", "mono_font_family"],
            Field::BranchPrefix => &["worktrees", "branch_prefix"],
            Field::ProjectsDir => &["projects", "base_dir"],
            Field::NewProjectsDir => &["projects", "new_dir"],
            Field::WebBind => &["web", "bind"],
            Field::WebPort => &["web", "port"],
            Field::WebCert => &["web", "tls_cert"],
            Field::WebKey => &["web", "tls_key"],
            Field::WebHosts => &["web", "allowed_hosts"],
            Field::BrowserSearch => &["browser", "search"],
            Field::BrowserHome => &["browser", "home"],
            Field::BrowserApp => &["browser", "executable"],
            Field::TitleModel => &["titles", "model"],
            Field::TitleInstructions => &["titles", "instructions"],
            Field::ArchiveDays => &["threads", "delete_archived_after_days"],
            Field::VoiceWords => &["voice", "words"],
            Field::VoiceInstructions => &["voice", "cleanup_instructions"],
        }
    }

    fn current(self, c: &Config) -> String {
        match self {
            Field::UiFont => c.ui.font_family.clone().unwrap_or_default(),
            Field::MonoFont => c.ui.mono_font_family.clone().unwrap_or_default(),
            Field::BranchPrefix => c.worktrees.branch_prefix.clone(),
            Field::ProjectsDir => c.projects.base_dir.clone().unwrap_or_default(),
            Field::NewProjectsDir => c.projects.new_dir.clone().unwrap_or_default(),
            Field::WebBind => c.web.bind.clone(),
            Field::WebPort => c.web.port.to_string(),
            Field::WebCert => c.web.tls_cert.clone().unwrap_or_default(),
            Field::WebKey => c.web.tls_key.clone().unwrap_or_default(),
            Field::WebHosts => c.web.allowed_hosts.join(", "),
            // Only an address of one's own is typed; an engine picked by
            // name leaves the field empty.
            Field::BrowserSearch => match c.browser.search_engine() {
                Some(_) => String::new(),
                None => c.browser.search.clone().unwrap_or_default(),
            },
            Field::BrowserHome => c.browser.home.clone().unwrap_or_default(),
            Field::BrowserApp => c.browser.executable.clone().unwrap_or_default(),
            Field::TitleModel => c.titles.model.clone(),
            Field::TitleInstructions => c.titles.instructions.clone(),
            Field::VoiceWords => c.voice.words.join(", "),
            Field::VoiceInstructions => c.voice.cleanup_instructions.clone(),
            Field::ArchiveDays => c.threads.delete_archived_after_days.to_string(),
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Field::UiFont => "System font",
            Field::MonoFont => "Theme monospace font",
            Field::BranchPrefix => "aere",
            Field::ProjectsDir => "~/",
            Field::NewProjectsDir => "~/.aere-agents/projects",
            Field::WebBind => "127.0.0.1",
            Field::WebPort => "4780",
            Field::WebCert => "None",
            Field::WebKey => "None",
            Field::WebHosts => "None",
            Field::BrowserSearch => "https://example.com/search?q=%s",
            Field::BrowserHome => "A blank tab",
            Field::BrowserApp => "Chrome, Chromium, Edge or Brave",
            Field::TitleModel => "Automatic",
            Field::TitleInstructions => "None",
            Field::ArchiveDays => "Days",
            Field::VoiceWords => "Aere, GPUI, Tokio",
            Field::VoiceInstructions => "None",
        }
    }

    /// What the field holds when nothing was set (shown as its placeholder
    /// rather than typed in).
    fn default_text(self) -> &'static str {
        match self {
            Field::WebBind => "127.0.0.1",
            Field::WebPort => "4780",
            Field::TitleModel => "auto",
            Field::ArchiveDays => "0",
            _ => "",
        }
    }

    /// Empty input → back to the default.
    fn value(self, text: &str) -> SettingValue {
        let text = text.trim();
        match (self, text.is_empty()) {
            (
                Field::UiFont | Field::MonoFont | Field::ProjectsDir | Field::NewProjectsDir,
                true,
            ) => SettingValue::Unset,
            (Field::BranchPrefix, true) => SettingValue::Str("aere".into()),
            (Field::WebBind | Field::WebPort | Field::WebCert | Field::WebKey, true) => {
                SettingValue::Unset
            }
            (Field::BrowserSearch | Field::BrowserHome | Field::BrowserApp, true) => {
                SettingValue::Unset
            }
            (Field::TitleModel | Field::TitleInstructions | Field::VoiceInstructions, true) => {
                SettingValue::Unset
            }
            (Field::VoiceWords, _) => {
                let words: Vec<String> = text
                    .split(',')
                    .map(str::trim)
                    .filter(|w| !w.is_empty())
                    .map(str::to_owned)
                    .collect();
                if words.is_empty() {
                    SettingValue::Unset
                } else {
                    SettingValue::List(words)
                }
            }
            // Empty or 0: never. Not a number: checked in `save_field`.
            (Field::ArchiveDays, _) => match text.parse::<u32>() {
                Ok(days) if days > 0 => SettingValue::Int(i64::from(days)),
                _ => SettingValue::Unset,
            },
            // Not a port: checked in `save_field`.
            (Field::WebPort, false) => match text.parse::<u16>() {
                Ok(port) => SettingValue::Int(i64::from(port)),
                Err(_) => SettingValue::Unset,
            },
            (Field::WebHosts, _) => {
                let names: Vec<String> = text
                    .split([',', ' '])
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
                    .collect();
                if names.is_empty() {
                    SettingValue::Unset
                } else {
                    SettingValue::List(names)
                }
            }
            _ => SettingValue::Str(text.to_owned()),
        }
    }

    /// Settings the daemon reads (it reloads on change).
    fn is_daemon(self) -> bool {
        !matches!(
            self,
            Field::UiFont
                | Field::MonoFont
                | Field::ProjectsDir
                | Field::NewProjectsDir
                | Field::BrowserSearch
                | Field::BrowserHome
        )
    }
}

#[derive(Default)]
struct UpdateState {
    status_asked: bool,
    automatic_asked: bool,
    checking: bool,
    generation: u64,
    result: Option<UpdateCheck>,
}

impl UpdateState {
    fn note(&self) -> Option<String> {
        if self.checking {
            return Some("Checking\u{2026}".into());
        }
        match self.result.as_ref()? {
            UpdateCheck::NotChecked => None,
            UpdateCheck::UpToDate { as_of, .. } => {
                Some(format!("You\u{2019}re up to date as of {as_of}."))
            }
            UpdateCheck::Available { version, as_of } => Some(format!(
                "Version {version} is available (feed dated {as_of})."
            )),
            UpdateCheck::Unavailable { message } => Some(message.clone()),
        }
    }

    /// A new manual or automatic check starts; earlier answers are ignored.
    fn begins_check(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.checking = true;
        self.result = None;
        self.generation
    }

    fn accepts_status(&self, generation: u64) -> bool {
        self.generation == generation && !self.checking
    }

    fn accepts_check(&self, generation: u64) -> bool {
        self.generation == generation
    }
}

pub struct SettingsView {
    focus: gpui_kit::FocusHandle,
    store: Entity<AppStore>,
    pub(crate) section: Section,
    /// On narrow viewports (phones), whether the section menu is shown
    /// instead of the selected section's content.
    mobile_nav_open: bool,
    /// Updated on every render from the window viewport width.
    pub(super) narrow: bool,
    config: Config,
    inputs: Vec<(Field, Entity<InputState>)>,
    error: Option<String>,
    /// Check for Updates and what it last said.
    updates: UpdateState,
    /// The error that says why something typed isn't taken. It goes once something is.
    refusal: Option<String>,
    /// What was typed and not taken as the window was to close. The person was told, and the second time it closes.
    told: Option<String>,
    side: sidebar::Side,
    /// The pages that Back leads to, the last one first to go.
    behind: Vec<Place>,
    /// What search went to.
    found: Option<Found>,
    studio: appearance::Studio,
    agents: agents::AgentsPage,
    shortcuts: shortcuts::ShortcutsPage,
    web: web::WebPage,
    machines: Option<Entity<machines::MachinesView>>,
    /// While somebody looks at it, and what hears that it changed.
    plugins: Option<(Entity<PluginsView>, Subscription)>,
    ssh: ssh::SshPage,
    browser: browser::BrowserPage,
    usage: usage::UsagePage,
    voice: voice::VoicePage,
    /// "Custom" is picked for deleting archived threads (its days field
    /// shows even while the value is a preset or never).
    archive_custom: bool,
    /// The worktree leftovers were asked for (once per opening).
    leftovers_asked: bool,
    /// The page's scroll position.
    scroll: gpui_kit::ScrollHandle,
    _subs: Vec<Subscription>,
}

const ACCENTS: [(&str, Option<&str>); 8] = [
    ("Default", None),
    ("Violet", Some("#7c5cff")),
    ("Blue", Some("#3b82f6")),
    ("Teal", Some("#14b8a6")),
    ("Green", Some("#22c55e")),
    ("Amber", Some("#f59e0b")),
    ("Red", Some("#ef4444")),
    ("Pink", Some("#ec4899")),
];

impl SettingsView {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let paths = store.read(cx).paths().clone();
        let (config, error) = match crate::host::load_config(&paths) {
            Ok(c) => (c, None),
            Err(e) => (Config::default(), Some(format!("{e:#}"))),
        };
        let mut inputs = Vec::new();
        let mut subs = Vec::new();
        for field in [
            Field::UiFont,
            Field::MonoFont,
            Field::BranchPrefix,
            Field::ProjectsDir,
            Field::NewProjectsDir,
            Field::WebBind,
            Field::WebPort,
            Field::WebCert,
            Field::WebKey,
            Field::WebHosts,
            Field::BrowserSearch,
            Field::BrowserHome,
            Field::BrowserApp,
            Field::TitleModel,
            Field::TitleInstructions,
            Field::ArchiveDays,
            Field::VoiceWords,
            Field::VoiceInstructions,
        ] {
            let current = field.current(&config);
            let input = cx.new(|cx| {
                let mut s = InputState::new(window, cx).placeholder(field.placeholder());
                // Defaults read better as the placeholder.
                if current != "auto" && current != field.default_text() {
                    s.set_value(current, window, cx);
                }
                s
            });
            subs.push(
                cx.subscribe_in(&input, window, move |this, state, event, _, cx| {
                    if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                        let text = state.read(cx).value().to_string();
                        this.save_field(field, &text, cx);
                    }
                }),
            );
            inputs.push((field, input));
        }
        let studio = appearance::Studio::new(&paths.home);
        // While a shortcut waits for its keys it takes them from every window.
        subs.push(cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.stops_recording(cx);
            }
        }));
        // Whatever had the keys and is gone leaves them here: the shortcuts go on.
        subs.push(cx.on_focus_lost(window, |this, window, cx| {
            if !window.has_active_dialog(cx) {
                this.focus.clone().focus(window, cx);
            }
        }));
        Self {
            focus: cx.focus_handle(),
            store,
            section: Section::General,
            mobile_nav_open: false,
            narrow: theme::is_narrow(window),
            config,
            inputs,
            error,
            updates: UpdateState::default(),
            refusal: None,
            told: None,
            side: sidebar::Side::new(window, cx),
            behind: Vec::new(),
            found: None,
            studio,
            agents: agents::AgentsPage::new(),
            shortcuts: shortcuts::ShortcutsPage::default(),
            web: web::WebPage::default(),
            machines: None,
            plugins: None,
            ssh: Default::default(),
            browser: browser::BrowserPage::default(),
            usage: usage::UsagePage::default(),
            voice: voice::VoicePage::default(),
            archive_custom: false,
            leftovers_asked: false,
            scroll: gpui_kit::ScrollHandle::new(),
            _subs: subs,
        }
    }

    pub(crate) fn input(&self, field: Field) -> Entity<InputState> {
        self.inputs
            .iter()
            .find(|(f, _)| *f == field)
            .map(|(_, i)| i.clone())
            .expect("all fields have inputs")
    }

    /// Why something typed isn't taken.
    fn refuses(&mut self, why: String, cx: &mut Context<Self>) {
        self.refusal = Some(why.clone());
        self.error = Some(why);
        cx.notify();
    }

    fn takes(&mut self, cx: &mut Context<Self>) {
        if let Some(why) = self.refusal.take()
            && self.error.as_ref() == Some(&why)
        {
            self.error = None;
            cx.notify();
        }
    }

    /// Whether it is kept now.
    fn save_field(&mut self, field: Field, text: &str, cx: &mut Context<Self>) -> bool {
        // A search address has to have a place for the words; one that
        // doesn't is said so, not saved.
        if field == Field::BrowserSearch
            && !text.trim().is_empty()
            && loft_config::custom_search_template(text).is_none()
        {
            let why = "A search address starts with https:// and has %s where the words go, like https://example.com/search?q=%s";
            self.refuses(why.into(), cx);
            return false;
        }
        if field == Field::ArchiveDays
            && !text.trim().is_empty()
            && !text.trim().parse::<u32>().is_ok_and(|days| days <= 3650)
        {
            let why = "Days is a whole number from 0 to 3650, like 14.";
            self.refuses(why.into(), cx);
            return false;
        }
        if field == Field::WebPort
            && !text.trim().is_empty()
            && !text.trim().parse::<u16>().is_ok_and(|port| port > 0)
        {
            let why = "A port is a whole number from 1 to 65535, like 4780.";
            self.refuses(why.into(), cx);
            return false;
        }
        self.takes(cx);
        let value = field.value(text);
        let unchanged = match &value {
            SettingValue::Str(s) => *s == field.current(&self.config),
            SettingValue::Int(n) => n.to_string() == field.current(&self.config),
            SettingValue::Unset => {
                let current = field.current(&self.config);
                current.is_empty() || current == field.default_text()
            }
            _ => false,
        };
        unchanged || self.write(field.key(), value, field.is_daemon(), cx)
    }

    /// Write one setting, reload, and apply it. Whether it is written.
    fn write(
        &mut self,
        key: &[&str],
        value: SettingValue,
        daemon: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let paths = self.store.read(cx).paths().clone();
        if let Err(err) = crate::host::write_setting(&paths, key, value) {
            self.error = Some(format!("Couldn't save: {err:#}"));
            cx.notify();
            return false;
        }
        match crate::host::load_config(&paths) {
            Ok(c) => {
                self.config = c;
                self.error = None;
                self.store.update(cx, |s, cx| s.reload_agent_prefs(cx));
            }
            Err(err) => self.error = Some(format!("{err:#}")),
        }
        theme::reload_written(cx);
        if daemon {
            self.reloads(cx);
        }
        cx.notify();
        true
    }

    /// The daemon reads the settings again. The store asks: these may be closed before the answer.
    fn reloads(&mut self, cx: &mut Context<Self>) {
        let here = cx.entity().downgrade();
        let then = move |store: &mut AppStore,
                         result: Result<_, loft_protocol::ErrorBody>,
                         cx: &mut Context<AppStore>| {
            let error = match result {
                // A new binary path: re-check what's installed.
                Ok(_) => {
                    store.probe_harnesses(cx);
                    None
                }
                // (Without a daemon there is nobody to read them.)
                Err(err) => store.client().map(|_| err.message),
            };
            cx.defer(move |cx| {
                let _ = here.update(cx, |this, cx| {
                    if error.is_some() {
                        this.error = error;
                    }
                    // The daemon has applied `[web]` by now.
                    if this.section == Section::Web {
                        this.refresh_web(cx);
                    }
                    if this.section == Section::Browser {
                        // Another one may be named now.
                        this.browser.asked = false;
                    }
                    cx.notify();
                });
            });
        };
        self.store.update(cx, |store, cx| {
            store.request_result(Request::ReloadConfig, cx, then);
        });
    }

    fn set_str(&mut self, key: &[&str], value: &str, daemon: bool, cx: &mut Context<Self>) {
        self.write(key, SettingValue::Str(value.to_owned()), daemon, cx);
    }

    // -- sections -----------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn stepper(
        &self,
        key: &'static str,
        value: f32,
        min: f32,
        max: f32,
        step: f32,
        unit: &str,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let button = |id: &'static str, icon: IconName, delta: f32, enabled: bool| {
            div()
                .id(SharedString::from(format!("{key}-{id}")))
                .size(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .when(enabled, |d| {
                    d.cursor_pointer()
                        .hover(|d| d.bg(p.hover))
                        .says(match delta > 0. {
                            true => "More",
                            false => "Less",
                        })
                        .aria_description(format!("{value} {unit}"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let next = ((value + delta) / step).round() * step;
                            let next = next.clamp(min, max) as f64;
                            this.write(&["ui", key], SettingValue::Float(next), false, cx);
                        }))
                })
                .when(!enabled, |d| d.opacity(0.35))
                .child(Icon::new(icon).xsmall())
        };
        let shown = if value.fract() == 0. {
            format!("{value:.0} {unit}")
        } else {
            format!("{value:.1} {unit}")
        };
        h_flex()
            .gap_1()
            .items_center()
            .p(px(2.))
            .rounded(px(8.))
            .border_1()
            .border_color(p.border)
            .child(button("dec", IconName::Minus, -step, value > min))
            .child(div().min_w(px(64.)).text_center().text_sm().child(shown))
            .child(button("inc", IconName::Plus, step, value < max))
            .into_any_element()
    }

    fn worktrees(&mut self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let mode = segmented(
            "wt-mode",
            &[("ask", "Ask"), ("local", "Local"), ("worktree", "Worktree")],
            &self.config.worktrees.mode,
            p,
            cx.listener(|this, value: &&str, _, cx| {
                this.set_str(&["worktrees", "mode"], value, true, cx)
            }),
        );
        let dir = self.store.read(cx).paths().worktrees_dir();
        let page = self
            .boxes(p)
            .child(self.setting_row("New chats", "", mode, p))
            .child(self.setting_row(
                "Branch prefix",
                "",
                self.text_field(Field::BranchPrefix),
                p,
            ))
            .child(self.setting_row("Location", "", self.path_link("wt-dir", dir, p, cx), p))
            .child(self.setting_row(
                "Per-project setup",
                "Commit .aere-agents/config.toml to a repo: [worktree] setup = \"npm ci\" runs before the agent starts; copy = [\".env*\"] lists untracked files to bring along.",
                div()
                    .text_size(px(12.))
                    .font_family(p.mono.clone())
                    .text_color(p.muted_foreground)
                    .child(".aere-agents/config.toml")
                    .into_any_element(),
                p,
            ));
        let page = self.worktree_cleanup(page, p, cx);
        self.worktree_leftovers(page, p, cx).into_any_element()
    }

    fn about(&mut self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let paths = self.store.read(cx).paths().clone();
        let version = div()
            .text_size(px(13.))
            .text_color(p.muted_foreground)
            .child(selectable(crate::brand::VERSION));
        let brand = h_flex()
            .w_full()
            .gap_3()
            .items_center()
            .pb(px(4.))
            .child(crate::brand::app_icon(px(52.)))
            .child(
                v_flex()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child(crate::brand::NAME),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(p.muted_foreground)
                            .child(format!("Version {}", crate::brand::VERSION)),
                    ),
            )
            .into_any_element();
        let mut page = self.boxes(p).under(brand).child(self.toggle_row(
            "Version",
            "",
            version.into_any_element(),
            p,
        ));
        if !crate::host::IS_WEB {
            self.asks_update_status(cx);
            let check = buttons::flat("about-check-updates", cx)
                .label("Check for Updates\u{2026}")
                .disabled(self.updates.checking)
                .debug_selector(|| "about-check-updates".into())
                .on_click(cx.listener(|this, _, _, cx| this.checks_updates(cx)));
            let note = self.updates.note();
            let updates = h_flex()
                .gap_2()
                .flex_wrap()
                .items_center()
                .child(check)
                .when_some(note, |d, note| {
                    let heard = note.clone();
                    d.child(
                        div()
                            .id("about-updates-note")
                            .reads(heard)
                            .text_xs()
                            .text_color(p.muted_foreground)
                            .child(note),
                    )
                })
                .into_any_element();
            let auto = Switch::new("about-auto-update-checks")
                .accessibility_label("Automatic Update Checks")
                .cursor_pointer()
                .checked(self.config.updates.check_automatically)
                .on_click(cx.listener(|this, on: &bool, _, cx| {
                    this.write(
                        &["updates", "check_automatically"],
                        SettingValue::Bool(*on),
                        true,
                        cx,
                    );
                }));
            let auto = div()
                .child(auto)
                .debug_selector(|| "about-auto-update-checks".into());
            page = page
                .child(self.setting_row("Updates", "", updates, p))
                .child(self.toggle_row("Automatic Update Checks", "", auto.into_any_element(), p));
        }
        let report = buttons::flat("about-report-problem", cx)
            .label("Report a Problem\u{2026}")
            .debug_selector(|| "about-report-problem".into())
            .on_click(cx.listener(|_, _, window, cx| {
                crate::help::open(crate::help::Topic::ReportBug, window, cx)
            }));
        let file = self.path_link("cfg", paths.config_file(), p, cx);
        let home = self.path_link("home", paths.home.clone(), p, cx);
        page.part("")
            .child(self.setting_row("Report a Problem", "", report.into_any_element(), p))
            .child(self.setting_row("Settings file", "", file, p))
            .child(self.setting_row("Data", "", home, p))
            .into_any_element()
    }

    /// Only one status request per page view; no network.
    fn asks_update_status(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.updates.status_asked, true) {
            return;
        }
        let generation = self.updates.generation;
        let here = cx.weak_entity();
        self.store.update(cx, |store, cx| {
            store.request_result(Request::UpdateStatus, cx, move |_, result, cx| {
                let Ok(Response::UpdateCheck { check }) = result else {
                    return;
                };
                cx.defer(move |cx| {
                    // (A Settings window that closed meanwhile has nothing to show.)
                    let _ = here.update(cx, |this, cx| {
                        if !this.updates.accepts_status(generation) {
                            return;
                        }
                        this.updates.result = Some(check.clone());
                        if check == UpdateCheck::NotChecked
                            && this.config.updates.check_automatically
                            && !this.updates.automatic_asked
                        {
                            this.updates.automatic_asked = true;
                            this.sends_update_request(
                                Request::CheckForUpdates { automatic: true },
                                cx,
                            );
                        }
                        cx.notify();
                    });
                });
            });
        });
    }

    fn checks_updates(&mut self, cx: &mut Context<Self>) {
        if self.updates.checking {
            return;
        }
        self.updates.automatic_asked = true;
        self.sends_update_request(Request::CheckForUpdates { automatic: false }, cx);
    }

    fn sends_update_request(&mut self, body: Request, cx: &mut Context<Self>) {
        let generation = self.updates.begins_check();
        let here = cx.weak_entity();
        self.store.update(cx, |store, cx| {
            store.request_result(body, cx, move |_, result, cx| {
                let check = match result {
                    Ok(Response::UpdateCheck { check }) => check,
                    Ok(_) => UpdateCheck::Unavailable {
                        message: "Couldn't check for updates.".into(),
                    },
                    Err(_) => UpdateCheck::Unavailable {
                        message: "Couldn't reach the update feed.".into(),
                    },
                };
                cx.defer(move |cx| {
                    // (A Settings window that closed meanwhile has nothing to show.)
                    let _ = here.update(cx, |this, cx| {
                        if !this.updates.accepts_check(generation) {
                            return;
                        }
                        this.updates.checking = false;
                        this.updates.result = Some(check);
                        cx.notify();
                    });
                });
            });
        });
        cx.notify();
    }

    pub(super) fn text_field(&self, field: Field) -> AnyElement {
        let state = self.input(field);
        if self.narrow {
            div()
                .w_full()
                .child(Input::new(&state).small())
                .into_any_element()
        } else {
            text_input(&state)
        }
    }

    pub(super) fn path_link(
        &self,
        id: &'static str,
        path: std::path::PathBuf,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shown = crate::workspace::tilde_path(&path);
        h_flex()
            .id(id)
            .gap_1p5()
            .items_center()
            .map(|d| {
                if self.narrow {
                    d.max_w_full()
                } else {
                    d.max_w(px(320.))
                }
            })
            .px_2()
            .py_1()
            .rounded(px(6.))
            .text_sm()
            .text_color(p.muted_foreground)
            .cursor_pointer()
            .hover(|d| d.bg(p.hover).text_color(p.foreground))
            .says_quietly(format!("Show {shown}"))
            .child(div().min_w_0().truncate().child(shown))
            .child(Icon::new(IconName::FolderOpen).xsmall().flex_none())
            .on_click(cx.listener(move |_, _, _, cx| {
                if path.is_file() {
                    cx.open_with_system(&path);
                } else {
                    cx.reveal_path(&path);
                }
            }))
            .into_any_element()
    }

    fn plugins_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let page = match &self.plugins {
            Some((page, _)) => page.clone(),
            None => {
                let store = self.store.clone();
                let page = cx.new(|cx| PluginsView::new(&store, window, cx));
                let mut turned = 0;
                let sub = cx.observe(&page, move |this, page, cx| {
                    // Another page begins at its top.
                    let now = page.read(cx).turned;
                    if std::mem::replace(&mut turned, now) != now {
                        this.scroll.set_offset(point(px(0.), px(0.)));
                    }
                    cx.notify();
                });
                self.plugins = Some((page.clone(), sub));
                page
            }
        };
        let whole = f32::from(window.viewport_size().width);
        let width = match self.narrow {
            true => whole - 2. * NARROW_INSET,
            false => (whole - sidebar::WIDTH).min(PAGE_MAX) - 2. * INSET,
        };
        let narrow = self.narrow;
        page.update(cx, |page, cx| page.body((width, narrow), window, cx))
    }

    /// Whether the plugins page shows a page within it, with a Back of its own.
    fn inner_page(&self, cx: &mut Context<Self>) -> Option<Entity<PluginsView>> {
        let page = self.plugins.as_ref().map(|(page, _)| page.clone());
        page.filter(|page| self.section == Section::Plugins && page.read(cx).is_within())
    }

    /// Back, the page's title, and what stands beside it.
    fn head(&mut self, p: &Palette, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let page = self.plugins.as_ref().map(|(page, _)| page.clone());
        let page = page.filter(|_| self.section == Section::Plugins);
        let head = (page.as_ref()).map(|page| page.update(cx, |page, cx| page.head(p, cx)));
        let (title, controls) = match head {
            Some(head) => (head.title, head.controls),
            None => (None, Vec::new()),
        };
        let leads_back = self.narrow || self.leads_back(cx);
        let back = div()
            .id("settings-page-back")
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .flex_none()
            .size(px(28.))
            .ml(px(-7.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(7.))
            .claims_press()
            .child(Icon::new(IconName::ChevronLeft).size(px(19.)))
            .when(!leads_back, |d| d.opacity(0.3))
            .when(leads_back, |d| {
                d.debug_selector(|| "settings page back".into())
                    .tab_index(0)
                    .focus_visible(|d| d.border_color(p.foreground))
                    .cursor_pointer()
                    .hover(|d| d.bg(p.hover))
                    .says_quietly("Back")
                    .on_click(cx.listener(|this, _, window, cx| this.goes_back(window, cx)))
            });
        let agent = (self.agents.open).filter(|_| self.section == Section::Agents);
        let agent = agent.and_then(|id| agents::AGENTS.iter().find(|(agent, _)| *agent == id));
        let title: SharedString = match (title, agent) {
            (Some(title), _) => title.into(),
            (None, Some((_, name))) => (*name).into(),
            (None, None) => self.section.label().into(),
        };
        let title = (div().id("page").heads(title.clone(), 1))
            .flex_1()
            .min_w_0()
            .child(crate::ink::title(22.).truncate().child(selectable(title)));
        let controls = (!controls.is_empty()).then(|| {
            // (Windows' own buttons are in the corner of a window that isn't much wider than the page.)
            let beside = (f32::from(window.viewport_size().width) - sidebar::WIDTH - PAGE_MAX) / 2.;
            let takes = match crate::title_bar::controls(window, p) {
                Some(_) if !self.narrow => (CONTROLS - INSET - beside).max(0.),
                _ => 0.,
            };
            h_flex()
                .flex_none()
                .gap_2()
                .mr(px(takes))
                .items_center()
                .children(controls)
        });
        let parts = [
            Some(back.into_any_element()),
            Some(title.into_any_element()),
            controls.map(IntoElement::into_any_element),
        ];
        parts.into_iter().flatten().collect()
    }

    // -- from page to page --------------------------------------------------

    pub(crate) fn place(&self) -> Place {
        let agent = self.agents.open.filter(|_| self.section == Section::Agents);
        (self.section, agent)
    }

    /// Another page, which Back leaves again.
    pub(crate) fn goes(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        self.goes_to((section, None), window, cx);
    }

    pub(crate) fn goes_to(&mut self, to: Place, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.place();
        if now != to {
            self.behind.push(now);
        }
        self.comes_to(to, window, cx);
    }

    fn comes_to(&mut self, (section, agent): Place, window: &mut Window, cx: &mut Context<Self>) {
        // (A press on what leads here leaves the keys in the field, and that goes with its page. What isn't taken is said, and gone.)
        _ = self.saves_typed(window, cx);
        self.section = section;
        self.agents.open = agent;
        self.found = None;
        self.stops_recording(cx);
        self.side.rests = None;
        self.browser.asked = false;
        self.mobile_nav_open = false;
        self.scroll.set_offset(point(px(0.), px(0.)));
        if let Some(id) = agent {
            let id = loft_protocol::HarnessId(id.into());
            self.store.update(cx, |s, cx| s.ensure_models(id, cx));
        }
        // The arrows go on from the page that is shown.
        if self.side.is_on_a_page(window) {
            self.focuses_section(window, cx);
        }
        cx.notify();
    }

    /// The page that this one belongs to.
    fn above(&self) -> Option<Place> {
        match self.place() {
            (section, Some(_)) => Some((section, None)),
            (section, None) => section.parent().map(|parent| (parent, None)),
        }
    }

    fn leads_back(&self, cx: &mut Context<Self>) -> bool {
        !self.behind.is_empty() || self.above().is_some() || self.inner_page(cx).is_some()
    }

    fn goes_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(page) = self.inner_page(cx) {
            page.update(cx, |page, cx| page.goes_back(cx));
        } else if self.narrow {
            // (There the list of the pages is a page itself.)
            match self.above() {
                Some(above) => self.comes_to(above, window, cx),
                None => {
                    _ = self.saves_typed(window, cx);
                    self.mobile_nav_open = true;
                }
            }
            self.behind.clear();
        } else if let Some(to) = self.behind.pop().or_else(|| self.above()) {
            self.comes_to(to, window, cx);
        }
        cx.notify();
    }

    /// What is typed is saved once its field is left, and the window doesn't wait for that. `Err`: what isn't taken.
    fn saves_typed(&mut self, window: &Window, cx: &mut Context<Self>) -> Result<(), String> {
        let typed = (self.inputs.iter())
            .find(|(_, input)| input.focus_handle(cx).is_focused(window))
            .map(|(field, input)| (*field, input.read(cx).value().to_string()));
        if let Some((field, text)) = typed {
            return match self.save_field(field, &text, cx) {
                true => Ok(()),
                false => Err(text),
            };
        }
        self.saves_agent_typed(window, cx)?;
        self.saves_theme_typed(window, cx)
    }

    /// Whether they may close: what is typed is kept, or the person was told why it isn't.
    pub(crate) fn may_go(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !project_card::may_go(window, cx) {
            return false;
        }
        let refused = self.saves_typed(window, cx).err();
        let was_told = self.told == refused;
        self.told = refused;
        if self.told.is_some() && !was_told {
            return false;
        }
        if self.holds_note(cx) {
            self.section = Section::Agents;
            self.agents.open = None;
            cx.notify();
            return false;
        }
        true
    }

    /// No key is waited for any more, for a shortcut or for dictation: the next one is typed as ever.
    fn stops_recording(&mut self, cx: &mut Context<Self>) {
        self.shortcuts.stops();
        self.stop_picking_key(cx);
    }

    fn closes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.may_go(window, cx) {
            return;
        }
        if crate::host::IS_WEB {
            cx.defer(close);
        } else {
            window.remove_window();
        }
    }

    fn render_section_body(
        &mut self,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.section != Section::Machines {
            // New ones may ask only while somebody looks at that page.
            self.machines = None;
        }
        if self.section != Section::Plugins {
            // (What was fetched for a plugin's page goes with it.)
            self.plugins = None;
        }
        if self.section != Section::Agents {
            // What was typed there, a key maybe, goes with it.
            self.leaves_agents();
        }
        match self.section {
            Section::General => self.general(p, cx),
            Section::Appearance => self.appearance(p, cx),
            Section::Themes => self.themes_page(p, cx),
            Section::Agents => self.agents_page(p, window, cx),
            Section::Plugins => self.plugins_page(window, cx),
            Section::Threads => self.threads_page(p, cx),
            Section::Voice => self.voice_page(p, cx),
            Section::Projects => self.projects_page(p, window, cx),
            Section::Worktrees => self.worktrees(p, cx),
            Section::Browser => self.browser_page(p, cx),
            Section::Shortcuts => self.shortcuts_page(p, cx),
            Section::Usage => self.usage_page(p, window, cx),
            Section::Web => self.web_page(p, cx),
            Section::Machines => self.machines_page(p, window, cx),
            Section::About => self.about(p, cx),
            Section::More => self.more_page(p, cx),
        }
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let narrow = theme::is_narrow(window);
        crate::reader::sees(window);
        self.narrow = narrow;
        if !crate::host::IS_WEB {
            cx.set_global(LastTime(self.section, window.viewport_size()));
        }
        // Laid out once first, so the end is known; then again until the
        // page has settled (lists fill in as answers come).
        let frames = DEV_SCROLL_END.get();
        if frames > 0 {
            DEV_SCROLL_END.set(frames - 1);
            if self.scroll.max_offset().y > px(0.) {
                self.scroll.scroll_to_bottom();
            }
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        // In a window of its own the title bar closes it; drawn inside the
        // main window (the browser) it brings its own way out.
        let is_over = crate::host::IS_WEB;
        let shows_list = !narrow || self.mobile_nav_open;
        let list = shows_list.then(|| self.sidebar(narrow, &p, window, cx));
        let page = (!narrow || !self.mobile_nav_open).then(|| self.page(&p, window, cx));
        let told = crate::reader::is_on(window).then(|| {
            let error = self.error.clone().unwrap_or_default();
            crate::reader::tells("settings error", error, true)
        });
        h_flex()
            .size_full()
            .relative()
            .children(told)
            .children(crate::reader::noted(window))
            .child(crate::title_bar::mover())
            .bg(look::grounds(&p).1)
            .text_color(p.foreground)
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &CloseInnermost, window, cx| this.closes(window, cx)))
            .on_action(cx.listener(|this, _: &CloseWindow, window, cx| this.closes(window, cx)))
            .on_action(
                cx.listener(|this, _: &FindInThread, window, cx| this.focuses_search(window, cx)),
            )
            .on_action(cx.listener(|this, _: &Back, window, cx| this.goes_back(window, cx)))
            .on_action(cx.listener(|_, _: &ReportABug, window, cx| {
                crate::help::open(crate::help::Topic::ReportBug, window, cx)
            }))
            .on_action(cx.listener(|_, _: &ShowTips, window, cx| {
                crate::help::open(crate::help::Topic::Tips, window, cx)
            }))
            .on_action(cx.listener(|_, _: &LearnAere, window, cx| {
                crate::help::open(crate::help::Topic::Learn, window, cx)
            }))
            .when(is_over, |d| {
                d.on_key_down(
                    cx.listener(|this, event: &gpui_kit::KeyDownEvent, window, cx| {
                        if event.keystroke.key != "escape" {
                            return;
                        }
                        if this.narrow && !this.mobile_nav_open {
                            this.mobile_nav_open = true;
                            cx.notify();
                        } else {
                            this.closes(window, cx);
                        }
                    }),
                )
            })
            .children(list)
            .children(page)
            .when(crate::window_buttons::DRAWN, |d| {
                let window_controls = h_flex()
                    .absolute()
                    .left(px(16.))
                    .top(px(15.))
                    .child(crate::window_buttons::buttons(&p, window));
                d.child(
                    gpui_kit::deferred(window_controls).with_priority(crate::window_buttons::OVER),
                )
            })
    }
}

impl SettingsView {
    /// What is beside the list: a column of a width that reads well, in the middle of whatever room there is (a browser window can be very wide).
    fn page(&mut self, p: &Palette, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let body = self.render_section_body(p, window, cx);
        let mut head = self.head(p, window, cx);
        let picture = header::page_header(self.section, p, cx);
        if head.len() > 1 {
            head.insert(1, picture);
        } else {
            head.push(picture);
        }
        let inset = if self.narrow { NARROW_INSET } else { INSET };
        let column = || div().w_full().max_w(px(PAGE_MAX)).px(px(inset));
        let clear_controllers = self.narrow && crate::window_buttons::DRAWN;
        // On a phone there is no list beside it with the way out.
        let close = (self.narrow && crate::host::IS_WEB).then(|| {
            buttons::close("settings-close")
                .icon(IconName::X)
                .on_click(cx.listener(|this, _, window, cx| this.closes(window, cx)))
        });
        let error = self.error.clone().map(|err| {
            column().pb(px(8.)).child(
                div()
                    .px_3()
                    .py_2()
                    .rounded(px(8.))
                    .text_size(px(13.))
                    .bg(p.danger_soft)
                    .text_color(p.danger)
                    .child(err),
            )
        });
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .items_center()
            .child(
                // The title bar: the page's title over its column,
                // and (on Windows) the window's buttons in the corner.
                h_flex()
                    .id("settings-titlebar")
                    .w_full()
                    .h(px(54.))
                    .flex_none()
                    .justify_center()
                    .relative()
                    .on_click(crate::workspace::titlebar_double_click)
                    .moves_window()
                    .child(
                        column()
                            .h_full()
                            .flex()
                            .gap(px(10.))
                            .items_center()
                            .when(clear_controllers, |d| d.pl(px(76.)))
                            .children(head)
                            .children(close),
                    )
                    .children(crate::title_bar::controls(window, p).map(|controls| {
                        div().absolute().top_0().right_0().h_full().child(controls)
                    })),
            )
            .children(error)
            .child(
                v_flex()
                    .id("settings-scroll")
                    .track_scroll(&self.scroll)
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .items_center()
                    .overflow_y_scroll()
                    .child(column().flex_none().pb(px(22.)).child(body)),
            )
            .into_any_element()
    }
}

/// A page, and the agent whose own page it is.
type Place = (Section, Option<&'static str>);

/// Some of the window's shortcuts are Settings' too (`keymap.rs`).
pub(crate) const KEY_CONTEXT: &str = "Settings";
/// How wide a settings page gets, its side padding included.
const PAGE_MAX: f32 = 800.;
/// Beside a page.
const INSET: f32 = 22.;
const NARROW_INSET: f32 = 16.;
/// Windows' own buttons, in the corner.
const CONTROLS: f32 = 146.;

// -- building blocks --------------------------------------------------------

/// Text that can be selected and copied, like any page's: plain text in a
/// `div` takes no part in the window's selection. Its id comes from the
/// text, so the same words keep their state from frame to frame.
pub(crate) fn selectable(text: impl Into<SharedString>) -> gpui_kit::base::SelectableText {
    use std::hash::{Hash as _, Hasher as _};
    let text: SharedString = text.into();
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hash);
    gpui_kit::base::SelectableText::new(("selectable", hash.finish() as usize), text)
}

pub(super) fn text_input(state: &Entity<InputState>) -> AnyElement {
    div()
        .w(px(260.))
        .child(Input::new(state).small())
        .into_any_element()
}

fn segmented(
    id: &'static str,
    options: &[(&'static str, &'static str)],
    current: &str,
    p: &Palette,
    on_select: impl Fn(&&'static str, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let on_select = std::rc::Rc::new(on_select);
    let mut row = h_flex()
        .flex_wrap()
        .p(px(2.))
        .gap(px(2.))
        .rounded(px(8.))
        .bg(p.muted);
    for (value, label) in options {
        let active = current == *value;
        let on_select = on_select.clone();
        let value = *value;
        row = row.child(
            div()
                .id(SharedString::from(format!("{id}-{value}")))
                .px_3()
                .py_1()
                .rounded(px(6.))
                .text_sm()
                .cursor_pointer()
                .when(active, |d| {
                    d.bg(p.background)
                        .text_color(p.foreground)
                        .font_weight(FontWeight::MEDIUM)
                        .shadow_sm()
                })
                .when(!active, |d| {
                    d.text_color(p.muted_foreground)
                        .hover(|d| d.text_color(p.foreground))
                })
                .says(*label)
                .picked(active)
                .child(*label)
                .on_click(move |_, window, cx| {
                    if !active {
                        on_select(&value, window, cx);
                    }
                }),
        );
    }
    row.into_any_element()
}

#[cfg(test)]
mod update_state_tests {
    use super::*;

    #[test]
    fn a_late_status_answer_is_ignored_once_a_check_begins() {
        let mut state = UpdateState::default();
        let status_generation = state.generation;
        assert!(state.accepts_status(status_generation));
        state.automatic_asked = true;
        let check_generation = state.begins_check();
        assert_ne!(check_generation, status_generation);
        assert!(!state.accepts_status(status_generation));
        assert!(state.accepts_check(check_generation));
        state.checking = false;
        state.result = Some(UpdateCheck::UpToDate {
            version: "0.0.1".into(),
            as_of: "2027-01-01".into(),
        });
        assert!(!state.accepts_status(status_generation));
        assert!(state.accepts_check(check_generation));
    }

    #[test]
    fn notes_show_the_current_state() {
        let mut state = UpdateState::default();
        assert_eq!(state.note(), None);
        state.result = Some(UpdateCheck::NotChecked);
        assert_eq!(state.note(), None);
        state.result = Some(UpdateCheck::UpToDate {
            version: "0.0.1".into(),
            as_of: "2027-01-01".into(),
        });
        assert_eq!(
            state.note().as_deref(),
            Some("You\u{2019}re up to date as of 2027-01-01.")
        );
        state.result = Some(UpdateCheck::Available {
            version: "0.0.2".into(),
            as_of: "2027-01-01".into(),
        });
        assert_eq!(
            state.note().as_deref(),
            Some("Version 0.0.2 is available (feed dated 2027-01-01).")
        );
        state.result = Some(UpdateCheck::Unavailable {
            message: "Couldn't reach the update feed.".into(),
        });
        assert_eq!(
            state.note().as_deref(),
            Some("Couldn't reach the update feed.")
        );
        state.begins_check();
        assert_eq!(state.note().as_deref(), Some("Checking\u{2026}"));
    }
}
