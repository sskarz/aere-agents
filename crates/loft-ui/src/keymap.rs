// Changed for Aere Agents.
//! Every shortcut the app has, its default, and the user's own choice
//! (`[ui.keys]` in config.toml: `new_thread = "cmd-shift-t"`, or `""` to
//! turn one off). Applied at startup and again whenever the file changes.

use crate::workspace::{
    ApproveOnce, AskAgent, Back, ChatActualSize, ChatZoomIn, ChatZoomOut, CloseInnermost,
    CloseWindow, FindInThread, FocusSearch, GoToSidebar, Interrupt, NewChat, NewProject, NewTab,
    NewThread, NewWindow, OpenBoard, OpenBtw, OpenContextInspector, OpenInbox, OpenIssues,
    OpenPalette, OpenPromptLibrary, OpenSettings, Quit, ReopenChat, SearchProject, ShowBrowser,
    ShowChanges, ShowFiles, SteerMessage, ToggleFullScreen, TogglePanel, ToggleProjectPanel,
    ToggleSidebar, ToggleTerminal, ToggleTheme,
};
use gpui_kit::{Action, App, KeyBinding, KeyBindingContextPredicate};
use std::collections::BTreeMap;
use std::rc::Rc;

pub struct Shortcut {
    /// Its key in `[ui.keys]`.
    pub id: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    /// `secondary` is ⌘ on macOS, Ctrl elsewhere.
    pub default: &'static str,
    context: Option<&'static str>,
    action: fn() -> Box<dyn Action>,
}

/// Aere Agents' own tools: with "Show all tools" off they have no keys and aren't listed.
const EXTRAS: &[&str] = &[
    "new_pane",
    "inbox",
    "github_issues",
    "prompt_library",
    "board",
    "btw",
    "context_inspector",
    "toggle_terminal",
    "show_files",
    "show_changes",
    "show_browser",
    "toggle_theme",
];

/// What decides which keys there are.
#[derive(Clone, Copy)]
struct Place {
    in_browser: bool,
    extras: bool,
}

impl Place {
    fn now(cx: &App) -> Self {
        Self {
            in_browser: crate::host::IS_WEB,
            extras: crate::theme::extras(cx),
        }
    }
}

impl Shortcut {
    /// Whether it is there now.
    pub fn is_shown(&self, cx: &App) -> bool {
        self.is_in(Place::now(cx))
    }

    fn is_in(&self, place: Place) -> bool {
        place.extras || !EXTRAS.contains(&self.id)
    }

    /// The keys this shortcut has until the user changes them. In a
    /// browser, the few the browser keeps for itself (new tab, new window,
    /// its own settings, quit) get keys of their own or none.
    pub fn default_keys(&self, cx: &App) -> &'static str {
        self.default_in(Place::now(cx))
    }

    fn default_in(&self, place: Place) -> &'static str {
        // A second chat beside the first is Aere Agents': without it its keys are the command bar's, as in today's app.
        let is_bar = self.id == "command_center" && !place.extras;
        if !place.in_browser {
            return match self.id {
                "full_screen" if !crate::host::is_mac() => "f11",
                "go_to_sidebar" if !crate::host::is_mac() => "ctrl-alt-s",
                _ if is_bar => "secondary-t",
                _ => self.default,
            };
        }
        match self.id {
            "new_chat" => "ctrl-alt-n",
            "new_thread" => "ctrl-alt-shift-n",
            "new_pane" => "ctrl-alt-t",
            "close" => "ctrl-alt-w",
            "reopen_chat" => "ctrl-alt-shift-t",
            "settings" => "ctrl-alt-,",
            "go_to_sidebar" => "ctrl-alt-s",
            // (The browser has keys of its own for them.)
            "full_screen" | "zoom_in" | "zoom_out" | "zoom_reset" => "",
            // One window per tab, and the browser closes it.
            "new_window" | "close_window" | "quit" => "",
            _ if is_bar => "ctrl-alt-t",
            _ => self.default,
        }
    }

    /// Others that do the same as long as it has its default keys and nothing else was given them. They aren't shown.
    fn more_in(&self, place: Place) -> &'static [&'static str] {
        match self.id {
            "command_center" if !place.extras => &["secondary-k"],
            // (A terminal keeps Ctrl+F: its own binding is nearer the focus.)
            "find" if crate::host::is_mac() => &["ctrl-f"],
            _ if place.in_browser => &[],
            // (Every way a keyboard says them, the number pad's too.)
            "zoom_in" => &["secondary-+", "secondary-shift-=", "secondary-add"],
            "zoom_out" => &["secondary-shift--", "secondary-_", "secondary-subtract"],
            _ => &[],
        }
    }
}

const WORKSPACE: Option<&str> = Some("Workspace");
/// The settings window has them too.
const WINDOW: Option<&str> = Some("Workspace || Settings");
const COMPOSER: Option<&str> = Some("Composer > Input");
const BROWSER: Option<&str> = Some(crate::panel::page::KEY_CONTEXT);

macro_rules! shortcut {
    ($id:literal, $label:literal, $group:literal, $keys:literal, $ctx:expr, $action:expr) => {
        Shortcut {
            id: $id,
            label: $label,
            group: $group,
            default: $keys,
            context: $ctx,
            action: || Box::new($action),
        }
    };
}

pub const SHORTCUTS: &[Shortcut] = &[
    shortcut!(
        "new_chat",
        "New chat",
        "General",
        "secondary-n",
        WORKSPACE,
        NewChat
    ),
    shortcut!(
        "new_thread",
        "New thread in this project",
        "General",
        "alt-secondary-n",
        WORKSPACE,
        NewThread
    ),
    shortcut!(
        "close",
        "Close chat",
        "General",
        "secondary-w",
        WINDOW,
        CloseInnermost
    ),
    shortcut!(
        "reopen_chat",
        "Reopen closed chat",
        "General",
        "secondary-shift-t",
        WORKSPACE,
        ReopenChat
    ),
    shortcut!(
        "ask_agent",
        "Ask an agent",
        "General",
        "secondary-shift-a",
        WORKSPACE,
        AskAgent
    ),
    shortcut!(
        "new_pane",
        "New pane",
        "General",
        "secondary-t",
        None,
        NewTab
    ),
    shortcut!(
        "new_window",
        "New window",
        "General",
        "secondary-shift-n",
        None,
        NewWindow
    ),
    shortcut!(
        "close_window",
        "Close window",
        "General",
        "secondary-shift-w",
        WINDOW,
        CloseWindow
    ),
    shortcut!(
        "add_project",
        "New project",
        "General",
        "secondary-o",
        WORKSPACE,
        NewProject
    ),
    shortcut!(
        "command_center",
        "Command bar",
        "General",
        "secondary-k",
        WORKSPACE,
        OpenPalette
    ),
    shortcut!(
        "inbox",
        "Needs-attention inbox",
        "General",
        "secondary-shift-i",
        WORKSPACE,
        OpenInbox
    ),
    shortcut!(
        "github_issues",
        "Start thread from GitHub issue",
        "General",
        "alt-secondary-g",
        WORKSPACE,
        OpenIssues
    ),
    shortcut!(
        "prompt_library",
        "Prompt library",
        "General",
        "secondary-shift-p",
        WORKSPACE,
        OpenPromptLibrary
    ),
    shortcut!(
        "board",
        "Kanban thread board",
        "General",
        "alt-secondary-b",
        WORKSPACE,
        OpenBoard
    ),
    shortcut!(
        "btw",
        "Quick side-chat (/btw)",
        "Conversation",
        "secondary-shift-/",
        WORKSPACE,
        OpenBtw
    ),
    shortcut!(
        "context_inspector",
        "Rules, skills & MCP inspector",
        "General",
        "secondary-shift-m",
        WORKSPACE,
        OpenContextInspector
    ),
    shortcut!(
        "search",
        "Search chats",
        "General",
        "secondary-shift-f",
        WORKSPACE,
        FocusSearch
    ),
    shortcut!(
        "settings",
        "Settings",
        "General",
        "secondary-,",
        None,
        OpenSettings
    ),
    shortcut!(
        "full_screen",
        "Full screen",
        "General",
        "ctrl-cmd-f",
        None,
        ToggleFullScreen
    ),
    shortcut!("quit", "Quit", "General", "secondary-q", None, Quit),
    shortcut!(
        "find",
        "Find in conversation",
        "Conversation",
        "secondary-f",
        WINDOW,
        FindInThread
    ),
    shortcut!(
        "steer",
        "Send now (steer the running turn)",
        "Conversation",
        "secondary-enter",
        COMPOSER,
        SteerMessage
    ),
    shortcut!(
        "quote",
        "Quote the selection in your message",
        "Conversation",
        "secondary-'",
        WORKSPACE,
        crate::workspace::QuoteSelection
    ),
    shortcut!(
        "dictate",
        "Dictate",
        "Conversation",
        "secondary-shift-d",
        WORKSPACE,
        crate::workspace::Dictate
    ),
    shortcut!(
        "stop",
        "Stop the turn",
        "Conversation",
        "secondary-.",
        WORKSPACE,
        Interrupt
    ),
    shortcut!(
        "approve",
        // (No key says yes or no to an agent that asks for permission.)
        "Send the answers",
        "Conversation",
        "secondary-enter",
        WORKSPACE,
        ApproveOnce
    ),
    shortcut!(
        "toggle_sidebar",
        "Toggle sidebar",
        "View",
        "secondary-s",
        WORKSPACE,
        ToggleSidebar
    ),
    shortcut!(
        "go_to_sidebar",
        "Go to sidebar",
        "View",
        "ctrl-cmd-s",
        WORKSPACE,
        GoToSidebar
    ),
    shortcut!(
        "zoom_in",
        "Zoom in",
        "View",
        "secondary-=",
        WORKSPACE,
        ChatZoomIn
    ),
    shortcut!(
        "zoom_out",
        "Zoom out",
        "View",
        "secondary--",
        WORKSPACE,
        ChatZoomOut
    ),
    shortcut!(
        "zoom_reset",
        "Actual size",
        "View",
        "secondary-0",
        WORKSPACE,
        ChatActualSize
    ),
    shortcut!(
        "toggle_panel",
        "Toggle side panel",
        "View",
        "secondary-j",
        WORKSPACE,
        TogglePanel
    ),
    shortcut!(
        "back",
        "Back to the project",
        "Project",
        "secondary-[",
        WINDOW,
        Back
    ),
    shortcut!(
        "project_panel",
        "Project panel",
        "Project",
        "alt-secondary-p",
        WORKSPACE,
        ToggleProjectPanel
    ),
    shortcut!(
        "search_threads",
        "Search threads",
        "Project",
        "alt-secondary-f",
        WORKSPACE,
        SearchProject
    ),
    shortcut!(
        "toggle_terminal",
        "Toggle terminal",
        "View",
        "ctrl-`",
        WORKSPACE,
        ToggleTerminal
    ),
    shortcut!(
        "show_files",
        "Show files",
        "View",
        "secondary-shift-e",
        WORKSPACE,
        ShowFiles
    ),
    shortcut!(
        "show_changes",
        "Show changes",
        "View",
        "secondary-shift-g",
        WORKSPACE,
        ShowChanges
    ),
    shortcut!(
        "show_browser",
        "Show browser",
        "View",
        "secondary-shift-b",
        WORKSPACE,
        ShowBrowser
    ),
    shortcut!(
        "toggle_theme",
        "Light / dark",
        "View",
        "secondary-shift-l",
        WORKSPACE,
        ToggleTheme
    ),
    shortcut!(
        "browser_address",
        "Address bar",
        "Browser",
        "secondary-l",
        BROWSER,
        crate::panel::page::FocusAddressBar
    ),
    shortcut!(
        "browser_reload",
        "Reload",
        "Browser",
        "secondary-r",
        BROWSER,
        crate::panel::page::ReloadPage
    ),
    shortcut!(
        "browser_back",
        "Back",
        "Browser",
        "secondary-[",
        BROWSER,
        crate::panel::page::GoBack
    ),
    shortcut!(
        "browser_forward",
        "Forward",
        "Browser",
        "secondary-]",
        BROWSER,
        crate::panel::page::GoForward
    ),
    shortcut!(
        "browser_stop",
        "Stop loading",
        "Browser",
        "secondary-.",
        BROWSER,
        crate::panel::page::StopLoading
    ),
];

/// Keys the composer handles itself (shown, not changeable).
pub const FIXED: &[(&str, &str, &str)] = &[
    ("Conversation", "Send", "enter"),
    ("Conversation", "New line", "shift-enter"),
];

/// The groups, in the order they're shown.
pub const GROUPS: &[&str] = &["General", "Conversation", "Project", "View", "Browser"];

fn overrides(cx: &App) -> BTreeMap<String, String> {
    crate::theme::key_overrides(cx)
}

/// The keys bound to a shortcut now (`None`: it has none). What the person gave to one is no other's default meanwhile, so no keys are ever bound twice.
pub fn keys_for(id: &str, cx: &App) -> Option<String> {
    let shortcut = SHORTCUTS.iter().find(|s| s.id == id)?;
    keys_in(shortcut, &overrides(cx), Place::now(cx))
}

fn keys_in(
    shortcut: &Shortcut,
    overrides: &BTreeMap<String, String>,
    place: Place,
) -> Option<String> {
    if !shortcut.is_in(place) {
        return None;
    }
    let others = given(overrides, place);
    let is_free = |keys: &str, others: &[(&Shortcut, &str)]| {
        let mut others = others.iter();
        !others.any(|(other, its)| !may_share(shortcut, other) && are_same(keys, its))
    };
    let keys = match others.iter().position(|(other, _)| other.id == shortcut.id) {
        // (Two in the file with the same keys: the first has them.)
        Some(at) => Some(others[at].1).filter(|keys| is_free(keys, &others[..at])),
        None if is_chosen(shortcut, overrides, place) => None,
        None => Some(shortcut.default_in(place)).filter(|keys| is_free(keys, &others)),
    };
    keys.map(normalize).filter(|keys| !keys.is_empty())
}

/// Whether these keys work for it at all. An earlier version kept ⌫ where the person meant to remove a shortcut, and then it was bound.
fn can_have(shortcut: &Shortcut, keys: &str, place: Place) -> bool {
    are_same(keys, shortcut.default_in(place)) || !(needs_more(keys) || reserved(keys).is_some())
}

/// Whether what the file says of it counts: keys that work, or none.
fn is_chosen(shortcut: &Shortcut, overrides: &BTreeMap<String, String>, place: Place) -> bool {
    let its = overrides.get(shortcut.id);
    its.is_some_and(|keys| keys.trim().is_empty() || can_have(shortcut, keys, place))
}

/// Every shortcut that is there and that the person gave keys, with them.
fn given(overrides: &BTreeMap<String, String>, place: Place) -> Vec<(&'static Shortcut, &str)> {
    if overrides.is_empty() {
        return Vec::new();
    }
    let shown = SHORTCUTS.iter().filter(|s| s.is_in(place));
    let keys = |s: &'static Shortcut| Some((s, overrides.get(s.id)?.as_str()));
    shown
        .filter_map(keys)
        .filter(|(_, keys)| !keys.trim().is_empty())
        .filter(|(s, keys)| can_have(s, keys, place))
        .collect()
}

/// The keys that work besides those that are shown.
fn more_keys(
    shortcut: &'static Shortcut,
    overrides: &BTreeMap<String, String>,
    place: Place,
) -> Vec<&'static str> {
    if !shortcut.is_in(place) || is_chosen(shortcut, overrides, place) {
        return Vec::new();
    }
    let given = given(overrides, place);
    let is_free = |keys: &&str| {
        let mut given = given.iter();
        !given.any(|(other, its)| !may_share(shortcut, other) && are_same(keys, its))
    };
    let more = shortcut.more_in(place).iter().copied();
    more.filter(is_free).collect()
}

/// What is held, and the key. (`-` itself can be the key: `cmd--`.)
fn held_and_key(stroke: &str) -> (&str, &str) {
    match stroke.strip_suffix("--") {
        Some(held) => (held, "-"),
        None if stroke == "-" => ("", "-"),
        None => stroke.rsplit_once('-').unwrap_or(("", stroke)),
    }
}

/// The parts of one key press, in whatever order they were written: the key itself last.
fn parts(stroke: &str) -> Vec<String> {
    let (held, key) = held_and_key(stroke);
    let held = held.split('-').filter(|part| !part.is_empty());
    let mut parts: Vec<String> = held.map(str::to_owned).collect();
    parts.sort_unstable();
    parts.push(key.to_owned());
    parts
}

fn are_same(a: &str, b: &str) -> bool {
    let all = |keys: &str| -> Vec<_> { normalize(keys).split_whitespace().map(parts).collect() };
    all(a) == all(b)
}

/// Whether the user changed this one.
pub fn is_custom(id: &str, cx: &App) -> bool {
    let shortcut = SHORTCUTS.iter().find(|s| s.id == id);
    shortcut.is_some_and(|s| is_chosen(s, &overrides(cx), Place::now(cx)))
}

/// A shortcut as the hint text next to its button (`⌘N`), or "".
pub fn hint(id: &str, cx: &App) -> String {
    keys_for(id, cx).map(|k| display(&k)).unwrap_or_default()
}

/// `secondary` spelled out for this OS.
pub fn normalize(keys: &str) -> String {
    let secondary = if crate::host::is_mac() { "cmd" } else { "ctrl" };
    keys.split_whitespace()
        .map(|stroke| {
            stroke
                .split('-')
                .map(|part| if part == "secondary" { secondary } else { part })
                .collect::<Vec<_>>()
                .join("-")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `cmd-shift-n` → `⇧⌘N` on macOS, `Ctrl+Shift+N` elsewhere.
pub fn display(keys: &str) -> String {
    let mac = crate::host::is_mac();
    normalize(keys)
        .split_whitespace()
        .map(|stroke| {
            let (mods, key) = held_and_key(stroke);
            let mods: Vec<&str> = mods.split('-').filter(|m| !m.is_empty()).collect();
            let has = |m: &str| mods.contains(&m);
            let key = key_name(key, mac);
            if mac {
                let mut s = String::new();
                for (m, sym) in [
                    ("ctrl", "⌃"),
                    ("alt", "⌥"),
                    ("shift", "⇧"),
                    ("cmd", "⌘"),
                    ("fn", "fn "),
                ] {
                    if has(m) {
                        s.push_str(sym);
                    }
                }
                s + &key
            } else {
                let mut parts: Vec<String> = Vec::new();
                for (m, name) in [
                    ("ctrl", "Ctrl"),
                    ("alt", "Alt"),
                    ("shift", "Shift"),
                    ("cmd", "Win"),
                    ("win", "Win"),
                    ("super", "Super"),
                ] {
                    if has(m) {
                        parts.push(name.into());
                    }
                }
                parts.push(key);
                parts.join("+")
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn key_name(key: &str, mac: bool) -> String {
    let named = match key {
        "enter" => Some(if mac { "↩" } else { "Enter" }),
        "backspace" => Some(if mac { "⌫" } else { "Backspace" }),
        "delete" => Some(if mac { "⌦" } else { "Delete" }),
        "escape" => Some("Esc"),
        "tab" => Some(if mac { "⇥" } else { "Tab" }),
        "space" => Some("Space"),
        "up" => Some("↑"),
        "down" => Some("↓"),
        "left" => Some("←"),
        "right" => Some("→"),
        "pageup" => Some("PgUp"),
        "pagedown" => Some("PgDn"),
        "home" => Some("Home"),
        "end" => Some("End"),
        _ => None,
    };
    match named {
        Some(n) => n.to_owned(),
        None => key.to_uppercase(),
    }
}

/// Whether these two may have the same keys.
fn may_share(a: &Shortcut, b: &Shortcut) -> bool {
    // ⌘↩ steers while typing and approves elsewhere: that's on purpose.
    matches!((a.id, b.id), ("steer", "approve") | ("approve", "steer"))
        // The browser has its own keys while it has focus.
        || (a.context == BROWSER) != (b.context == BROWSER)
}

/// Why keys can't be given to a shortcut just like that.
#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    /// They would fire while the person types.
    TypesText,
    /// The system, or every text field, has them for this.
    Reserved(&'static str),
    /// This other one has them.
    Taken(&'static str),
}

/// Whether `keys` (as pressed: [`from_keystroke`]) can be given to this shortcut.
pub fn problem(id: &str, keys: &str, cx: &App) -> Option<Problem> {
    problem_in(id, keys, &overrides(cx), Place::now(cx))
}

fn problem_in(
    id: &str,
    keys: &str,
    overrides: &BTreeMap<String, String>,
    place: Place,
) -> Option<Problem> {
    let me = SHORTCUTS.iter().find(|s| s.id == id)?;
    let is_mine = are_same(keys, me.default_in(place));
    if !is_mine && needs_more(keys) {
        return Some(Problem::TypesText);
    }
    if let Some(what) = reserved(keys).filter(|_| !is_mine) {
        return Some(Problem::Reserved(what));
    }
    let has_it = |s: &&'static Shortcut| {
        let shown = keys_in(s, overrides, place);
        shown.is_some_and(|its| are_same(&its, keys))
            || (more_keys(s, overrides, place).iter()).any(|its| are_same(its, keys))
    };
    let others = SHORTCUTS.iter().filter(|s| s.id != id && !may_share(me, s));
    others.clone().find(has_it).map(|s| Problem::Taken(s.id))
}

/// "⌘K is already Command bar."
pub fn is_already(keys: &str, other: &str) -> String {
    let other = SHORTCUTS.iter().find(|s| s.id == other);
    let other = other.map_or("", |s| s.label);
    format!("{} is already {other}.", display(keys))
}

impl Problem {
    /// What the person is told, as in today's app.
    pub fn message(&self, id: &str, keys: &str, cx: &App) -> String {
        let label = |id: &str| {
            let shortcut = SHORTCUTS.iter().find(|s| s.id == id);
            shortcut.map_or("", |s| s.label)
        };
        let shown = display(keys);
        match self {
            Self::TypesText if crate::host::is_mac() => {
                format!("{shown} types text. Shortcuts need ⌘ or ⌃.")
            }
            Self::TypesText => format!("{shown} types text. Shortcuts need Ctrl or Alt."),
            Self::Reserved(what) if crate::host::is_mac() => {
                format!("{shown} is reserved by macOS ({what}).")
            }
            Self::Reserved(what) => format!("{shown} is reserved ({what})."),
            Self::Taken(other) => {
                let theirs = match swapped(id, other, keys, cx) {
                    // It has others that stay.
                    None => {
                        let its = keys_for(other, cx).unwrap_or_default();
                        format!("keep {}", display(&its))
                    }
                    Some(its) if its.is_empty() => "have no shortcut".into(),
                    Some(its) => format!("take {}", display(&its)),
                };
                let is_already = is_already(keys, other);
                let (me, other) = (label(id), label(other));
                format!(
                    "{is_already} Swap them? {me} would take {shown} and {other} would {theirs}."
                )
            }
        }
    }
}

/// What `other` gets when `id` takes `keys` from it: what `id` had, or nothing. `None`: nothing changes for it, as those weren't its main ones.
pub fn swapped(id: &str, other: &str, keys: &str, cx: &App) -> Option<String> {
    let its = keys_for(other, cx)?;
    are_same(&its, keys).then(|| keys_for(id, cx).unwrap_or_default())
}

/// The shortcuts that were given what is `id`'s by default: they give it back when it is reset.
pub fn holds_default_of(id: &str, cx: &App) -> Vec<&'static str> {
    let place = Place::now(cx);
    let Some(me) = SHORTCUTS.iter().find(|s| s.id == id) else {
        return Vec::new();
    };
    let overrides = overrides(cx);
    let given = given(&overrides, place).into_iter();
    given
        .filter(|(s, its)| s.id != id && !may_share(me, s) && are_same(its, me.default_in(place)))
        .map(|(s, _)| s.id)
        .collect()
}

/// Every key the person chose, as in the file.
pub fn chosen(cx: &App) -> BTreeMap<String, String> {
    overrides(cx)
}

/// A key without what tells it from typing: app-wide it would fire in every text field. F keys are for this.
fn needs_more(keys: &str) -> bool {
    let keys = normalize(keys);
    let stroke = parts(&keys);
    let (key, held) = stroke.split_last().expect("a press has a key");
    let has = |what: &str| held.iter().any(|it| it == what);
    let is_f = key
        .strip_prefix('f')
        .is_some_and(|n| n.parse::<u8>().is_ok());
    // (On a Mac ⌥ writes other letters.)
    let is_enough = has("cmd") || has("ctrl") || (has("alt") && !crate::host::is_mac());
    !is_f && !is_enough
}

/// What macOS, the app's menu or every text field has these keys for: they can't be given to anything else.
fn reserved(keys: &str) -> Option<&'static str> {
    const MAC: &[(&str, &str)] = &[
        ("cmd-q", "Quit"),
        ("cmd-h", "Hide"),
        ("cmd-alt-h", "Hide Others"),
        ("cmd-m", "Minimise"),
        ("cmd-,", "Settings"),
        ("cmd-tab", "App Switcher"),
        ("cmd-shift-tab", "App Switcher"),
        ("cmd-`", "Cycle Windows"),
        ("cmd-shift-`", "Cycle Windows"),
        ("cmd-~", "Cycle Windows"),
        ("cmd-space", "Spotlight"),
        ("cmd-alt-space", "Finder Search"),
        ("ctrl-space", "Input Sources"),
        ("ctrl-cmd-space", "Emoji & Symbols"),
        ("cmd-c", "Copy"),
        ("cmd-v", "Paste"),
        ("cmd-x", "Cut"),
        ("cmd-a", "Select All"),
        ("cmd-z", "Undo"),
        ("cmd-shift-z", "Redo"),
        ("cmd-alt-shift-v", "Paste and Match Style"),
        ("cmd-alt-escape", "Force Quit"),
        ("cmd-alt-shift-escape", "Force Quit"),
        ("ctrl-cmd-q", "Lock Screen"),
        ("ctrl-cmd-f", "Full Screen"),
        ("cmd-alt-d", "Dock"),
        ("cmd-shift-3", "Screenshot"),
        ("cmd-shift-4", "Screenshot"),
        ("cmd-shift-5", "Screenshot"),
        ("cmd-shift-6", "Screenshot"),
        ("ctrl-cmd-shift-3", "Screenshot"),
        ("ctrl-cmd-shift-4", "Screenshot"),
        // (With ⇧ a key may go by what it writes then.)
        ("cmd-#", "Screenshot"),
        ("cmd-$", "Screenshot"),
        ("cmd-%", "Screenshot"),
        ("cmd-^", "Screenshot"),
        ("ctrl-cmd-#", "Screenshot"),
        ("ctrl-cmd-$", "Screenshot"),
        ("cmd-shift-/", "Help"),
        ("cmd-?", "Help"),
        ("ctrl-up", "Mission Control"),
        ("ctrl-down", "App Windows"),
        ("ctrl-left", "Move Between Spaces"),
        ("ctrl-right", "Move Between Spaces"),
        ("cmd-alt-q", "Quit and Keep Windows"),
        ("cmd-shift-q", "Log Out"),
        ("cmd-alt-shift-q", "Log Out"),
        ("cmd-f5", "VoiceOver"),
        ("cmd-alt-f5", "Accessibility Shortcuts"),
        ("ctrl-f1", "Keyboard Navigation"),
        ("ctrl-f2", "Keyboard Navigation"),
        ("ctrl-f3", "Keyboard Navigation"),
        ("ctrl-f4", "Keyboard Navigation"),
        ("ctrl-f5", "Keyboard Navigation"),
        ("ctrl-f6", "Keyboard Navigation"),
        ("ctrl-f7", "Keyboard Navigation"),
        ("ctrl-f8", "Keyboard Navigation"),
        ("cmd-left", "Text Editing"),
        ("cmd-right", "Text Editing"),
        ("cmd-up", "Text Editing"),
        ("cmd-down", "Text Editing"),
        ("cmd-shift-left", "Text Editing"),
        ("cmd-shift-right", "Text Editing"),
        ("cmd-shift-up", "Text Editing"),
        ("cmd-shift-down", "Text Editing"),
        ("cmd-backspace", "Text Editing"),
    ];
    const OTHERS: &[(&str, &str)] = &[
        ("ctrl-c", "Copy"),
        ("ctrl-v", "Paste"),
        ("ctrl-x", "Cut"),
        ("ctrl-a", "Select All"),
        ("ctrl-z", "Undo"),
        ("ctrl-shift-z", "Redo"),
        ("ctrl-y", "Redo"),
        ("alt-f4", "Close Window"),
        ("alt-tab", "App Switcher"),
        ("alt-shift-tab", "App Switcher"),
        ("ctrl-alt-delete", "System"),
        ("ctrl-left", "Text Editing"),
        ("ctrl-right", "Text Editing"),
        ("ctrl-shift-left", "Text Editing"),
        ("ctrl-shift-right", "Text Editing"),
        ("ctrl-backspace", "Text Editing"),
        ("ctrl-delete", "Text Editing"),
        ("ctrl-home", "Text Editing"),
        ("ctrl-end", "Text Editing"),
    ];
    let all = if crate::host::is_mac() { MAC } else { OTHERS };
    let mut all = all.iter();
    all.find(|(its, _)| are_same(its, keys))
        .map(|(_, what)| *what)
}

/// Bind every shortcut to its current keys, replacing what was bound
/// before (other bindings — text fields, the terminal — stay as they are).
pub fn apply(cx: &mut App) {
    let mut names: Vec<&'static str> = SHORTCUTS.iter().map(|s| (s.action)().name()).collect();
    names.push(loft_terminal::AddSelectionToMessage.name());
    let systems = crate::workspace::system_keys();
    names.extend(systems.iter().map(|(_, action)| action.name()));
    let kept: Vec<KeyBinding> = cx
        .key_bindings()
        .borrow()
        .bindings()
        .filter(|b| !names.contains(&b.action().name()))
        .cloned()
        .collect();
    let (overrides, place) = (overrides(cx), Place::now(cx));
    let mut ours = Vec::new();
    for s in SHORTCUTS {
        let Some(keys) = keys_in(s, &overrides, place) else {
            continue;
        };
        let context = s
            .context
            .and_then(|c| KeyBindingContextPredicate::parse(c).ok())
            .map(Rc::new);
        match KeyBinding::load(&keys, (s.action)(), context.clone(), false, None, cx) {
            Ok(binding) => ours.push(binding),
            Err(err) => tracing::warn!(shortcut = s.id, keys, "invalid shortcut: {err}"),
        }
        for keys in more_keys(s, &overrides, place) {
            let keys = normalize(keys);
            let context = context.clone();
            if let Ok(binding) = KeyBinding::load(&keys, (s.action)(), context, false, None, cx) {
                ours.push(binding);
            }
        }
        // In a terminal the Quote keys add its selection to the message
        // (a code block): the terminal's own action, on the same keys.
        if s.id == "quote" {
            let terminal = KeyBindingContextPredicate::parse(loft_terminal::KEY_CONTEXT)
                .ok()
                .map(Rc::new);
            let action = Box::new(loft_terminal::AddSelectionToMessage);
            if let Ok(binding) = KeyBinding::load(&keys, action, terminal, false, None, cx) {
                ours.push(binding);
            }
        }
    }
    // What the system has in every app, unless the person gave the keys to something else.
    if crate::host::is_mac() && !crate::host::IS_WEB {
        for (keys, action) in systems {
            let mut given = given(&overrides, place).into_iter();
            let is_taken = given.any(|(_, its)| are_same(its, keys));
            if !is_taken && let Ok(binding) = KeyBinding::load(keys, action, None, false, None, cx)
            {
                ours.push(binding);
            }
        }
    }
    cx.clear_key_bindings();
    cx.bind_keys(kept);
    cx.bind_keys(ours);
    // The menu bar shows the new keys too.
    cx.set_menus(crate::workspace::app_menus(place.extras));
}

/// A pressed key as config text (`cmd-shift-k`), or `None` for a lone
/// modifier.
pub fn from_keystroke(k: &gpui_kit::Keystroke, cx: &App) -> Option<String> {
    if matches!(
        k.key.as_str(),
        "shift" | "control" | "alt" | "platform" | "function" | "cmd" | "ctrl" | "fn" | ""
    ) {
        return None;
    }
    Some(k.unparse(cx.platform_info().os))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ⌫ that an earlier version kept as a shortcut, and what the system has: they are as if nobody had chosen them.
    #[test]
    fn keys_that_cant_work_are_not_bound() {
        let shortcut = |id: &str| SHORTCUTS.iter().find(|s| s.id == id).unwrap();
        let new_chat = shortcut("new_chat");
        let here = place(false, false);
        let usual = keys_in(new_chat, &BTreeMap::new(), here);
        for keys in ["backspace", "shift-e", "secondary-c"] {
            let kept = BTreeMap::from([("new_chat".to_owned(), keys.to_owned())]);
            assert_eq!(keys_in(new_chat, &kept, here), usual, "{keys}");
            assert!(!is_chosen(new_chat, &kept, here), "{keys}");
        }
        // Another one's default that is refused stays free, and none is none.
        let none = BTreeMap::from([("new_chat".to_owned(), String::new())]);
        assert_eq!(keys_in(new_chat, &none, here), None);
        assert!(is_chosen(new_chat, &none, here));
    }

    #[test]
    fn shows_keys_the_platform_way() {
        if cfg!(target_os = "macos") {
            assert_eq!(display("secondary-shift-n"), "⇧⌘N");
            assert_eq!(display("cmd-enter"), "⌘↩");
            assert_eq!(display("ctrl-`"), "⌃`");
            assert_eq!(display("cmd--"), "⌘-");
            assert_eq!(display("cmd-k cmd-s"), "⌘K ⌘S");
        } else {
            assert_eq!(display("secondary-shift-n"), "Ctrl+Shift+N");
            assert_eq!(display("secondary-enter"), "Ctrl+Enter");
        }
    }

    /// ⌘S shows and hides the left side, but saves where a file is changed.
    #[test]
    fn a_file_keeps_its_own_save() {
        use gpui_kit::{Action as _, KeyContext, Keymap, Keystroke, NoAction};
        let side = SHORTCUTS.iter().find(|s| s.id == "toggle_sidebar").unwrap();
        let keys = if crate::host::is_mac() {
            "cmd-s"
        } else {
            "ctrl-s"
        };
        assert_eq!(normalize(side.default_in(place(false, false))), keys);
        let of_app = KeyBinding::new(keys, crate::workspace::ToggleSidebar, Some("Workspace"));
        let mut keymap = Keymap::new(vec![of_app]);
        keymap.add_bindings(crate::panel::viewer::key_bindings());
        let press = [Keystroke::parse(keys).unwrap()];
        let first = |contexts: &[&str]| {
            let contexts: Vec<_> = (contexts.iter())
                .map(|c| KeyContext::parse(c).unwrap())
                .collect();
            let (found, _) = keymap.bindings_for_input(&press, &contexts);
            found.first().map(|b| b.action().name())
        };
        let shows = Some(crate::workspace::ToggleSidebar.name());
        assert_eq!(first(&["Workspace", "Input"]), shows);
        let in_a_file = first(&["Workspace", "FileEditor", "Input"]);
        assert!(
            in_a_file.is_none() || in_a_file == Some(NoAction.name()),
            "{in_a_file:?}"
        );
    }

    /// Whatever the app has a key for with Ctrl, a shell that wants it gets it.
    #[test]
    fn a_shell_keeps_its_keys() {
        for s in SHORTCUTS {
            let keys = s.default_in(place(false, true));
            let Some(key) = keys.strip_prefix("secondary-") else {
                continue;
            };
            let is_shells =
                key.len() == 1 && key.chars().all(|c| c.is_ascii_lowercase() || c == '[');
            if is_shells {
                let keys = format!("ctrl-{key}");
                assert!(loft_terminal::keeps(&keys), "{}: {keys}", s.id);
            }
        }
    }

    fn place(in_browser: bool, extras: bool) -> Place {
        Place { in_browser, extras }
    }

    /// With and without Aere Agents' tools, in the app and in a browser tab, whatever `secondary` is there.
    #[test]
    fn no_keys_are_given_twice() {
        for (in_browser, extras) in [(false, false), (false, true), (true, false), (true, true)] {
            let place = place(in_browser, extras);
            for secondary in ["cmd", "ctrl"] {
                let shown = SHORTCUTS.iter().filter(|s| s.is_in(place));
                let all: Vec<_> = shown
                    .flat_map(|s| {
                        let more = s.more_in(place).iter().copied();
                        more.chain([s.default_in(place)])
                            .filter(|keys| !keys.is_empty())
                            .map(move |keys| (s, parts(&keys.replace("secondary", secondary))))
                    })
                    .collect();
                for (at, (a, keys)) in all.iter().enumerate() {
                    for (b, others) in &all[at + 1..] {
                        let is_twice = a.id != b.id && keys == others;
                        assert!(!is_twice || may_share(a, b), "{} {}: {keys:?}", a.id, b.id);
                    }
                }
            }
        }
    }

    fn chose(all: &[(&str, &str)]) -> BTreeMap<String, String> {
        let all = all.iter();
        all.map(|(id, keys)| ((*id).to_owned(), (*keys).to_owned()))
            .collect()
    }

    fn keys_of(id: &str, chosen: &[(&str, &str)], extras: bool) -> Option<String> {
        let shortcut = SHORTCUTS.iter().find(|s| s.id == id).unwrap();
        keys_in(shortcut, &chose(chosen), place(false, extras))
    }

    fn more_of(id: &str, chosen: &[(&str, &str)]) -> Vec<&'static str> {
        let shortcut = SHORTCUTS.iter().find(|s| s.id == id).unwrap();
        more_keys(shortcut, &chose(chosen), place(false, false))
    }

    /// ⌘T is the command bar's as in today's app, until a second chat can stand beside the first.
    #[test]
    fn the_command_bar_has_the_keys_of_a_new_tab() {
        let is = |id, extras, keys: Option<&str>| {
            assert_eq!(keys_of(id, &[], extras), keys.map(normalize), "{id}");
        };
        is("command_center", false, Some("secondary-t"));
        is("new_pane", false, None);
        is("command_center", true, Some("secondary-k"));
        is("new_pane", true, Some("secondary-t"));
        assert_eq!(more_of("command_center", &[]), ["secondary-k"]);
        // It keeps none of them once it was given others.
        let chosen = [("command_center", "secondary-u")];
        assert!(more_of("command_center", &chosen).is_empty());
    }

    #[test]
    fn what_was_given_to_one_is_no_others_default() {
        let chosen = [("search", "secondary-n")];
        assert_eq!(keys_of("new_chat", &chosen, false), None);
        assert_eq!(
            keys_of("search", &chosen, false),
            Some(normalize("secondary-n"))
        );
        // (In another order.)
        let chosen = [("search", "shift-secondary-t"), ("close", "")];
        assert_eq!(keys_of("reopen_chat", &chosen, false), None);
        assert_eq!(keys_of("close", &chosen, false), None);
        // Two in the file with the same: one has them.
        let chosen = [("search", "secondary-u"), ("new_chat", "secondary-u")];
        assert!(keys_of("new_chat", &chosen, false).is_some());
        assert_eq!(keys_of("search", &chosen, false), None);
        // The keys of a tool that isn't there are free.
        let chosen = [("board", "secondary-n")];
        assert!(keys_of("new_chat", &chosen, false).is_some());
        assert_eq!(keys_of("new_chat", &chosen, true), None);
        assert_eq!(
            more_of("zoom_in", &[("search", "secondary-+")]),
            ["secondary-shift-=", "secondary-add"]
        );
    }

    #[test]
    fn some_keys_cant_be_given_away() {
        let says = |id, keys: &str| problem_in(id, keys, &chose(&[]), place(false, false));
        for keys in [
            "backspace",
            "tab",
            "enter",
            "up",
            "e",
            "shift-e",
            "space",
            "-",
        ] {
            assert_eq!(says("search", keys), Some(Problem::TypesText), "{keys}");
        }
        assert_eq!(says("search", "f5"), None);
        assert_eq!(says("search", &normalize("secondary-u")), None);
        let copy = normalize("secondary-c");
        assert_eq!(says("search", &copy), Some(Problem::Reserved("Copy")));
        let taken = normalize("shift-secondary-t");
        assert_eq!(says("search", &taken), Some(Problem::Taken("reopen_chat")));
        let bar = Some(Problem::Taken("command_center"));
        assert_eq!(says("search", &normalize("secondary-t")), bar);
        assert_eq!(says("search", &normalize("secondary-k")), bar);
        // Its own are always its.
        for s in SHORTCUTS {
            let place = place(false, true);
            let keys = normalize(s.default_in(place));
            let is_free = problem_in(s.id, &keys, &chose(&[]), place);
            assert_eq!(is_free, None, "{}", s.id);
        }
    }

    #[test]
    fn every_way_to_write_keys_is_the_same() {
        assert!(are_same("cmd-shift-n", "shift-cmd-n"));
        assert!(are_same("cmd--", "cmd--"));
        assert!(are_same("cmd-shift--", "shift-cmd--"));
        assert!(!are_same("cmd--", "cmd-="));
        assert!(!are_same("cmd-n", "ctrl-n"));
    }

    /// ⌘H, ⌥⌘H and ⌘M are the system's.
    #[test]
    fn no_shortcut_takes_the_systems_keys() {
        for s in SHORTCUTS {
            let keys = s.default.replace("secondary", "cmd");
            let systems = crate::workspace::system_keys();
            let is_the_systems = systems.iter().any(|(its, _)| *its == keys);
            assert!(!is_the_systems, "{}", s.id);
        }
    }

    #[test]
    fn the_keys_of_todays_app() {
        let keys = |id: &str| SHORTCUTS.iter().find(|s| s.id == id).unwrap().default;
        for (id, expected) in [
            ("new_chat", "secondary-n"),
            ("close", "secondary-w"),
            ("close_window", "secondary-shift-w"),
            ("reopen_chat", "secondary-shift-t"),
            ("back", "secondary-["),
            ("project_panel", "alt-secondary-p"),
            ("search_threads", "alt-secondary-f"),
            ("toggle_sidebar", "secondary-s"),
            ("find", "secondary-f"),
            ("settings", "secondary-,"),
            ("full_screen", "ctrl-cmd-f"),
            ("go_to_sidebar", "ctrl-cmd-s"),
            ("zoom_in", "secondary-="),
            ("zoom_out", "secondary--"),
            ("zoom_reset", "secondary-0"),
            ("stop", "secondary-."),
        ] {
            assert_eq!(keys(id), expected, "{id}");
        }
    }

    #[test]
    fn ids_are_unique() {
        let mut ids: Vec<_> = SHORTCUTS.iter().map(|s| s.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), SHORTCUTS.len());
        assert!(SHORTCUTS.iter().all(|s| GROUPS.contains(&s.group)));
    }
}
