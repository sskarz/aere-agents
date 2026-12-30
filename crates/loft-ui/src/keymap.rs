// Changed for Aere Agents.
//! Every shortcut the app has, its default, and the user's own choice
//! (`[ui.keys]` in config.toml: `new_thread = "cmd-shift-t"`, or `""` to
//! turn one off). Applied at startup and again whenever the file changes.

use crate::workspace::{
    AddProject, ApproveOnce, AskAgent, Back, CloseInnermost, CloseWindow, FindInThread,
    FocusSearch, Interrupt, NewChat, NewTab, NewThread, NewWindow, OpenBoard, OpenBtw,
    OpenContextInspector, OpenInbox, OpenIssues, OpenPalette, OpenPromptLibrary, OpenSettings,
    Quit, ReopenChat, SearchProject, ShowBrowser, ShowChanges, ShowFiles, SteerMessage,
    ToggleFullScreen, TogglePanel, ToggleProjectPanel, ToggleSidebar, ToggleTerminal, ToggleTheme,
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

impl Shortcut {
    /// The keys this shortcut has until the user changes them. In a
    /// browser, the few the browser keeps for itself (new tab, new window,
    /// its own settings, quit) get keys of their own or none.
    pub fn default_keys(&self) -> &'static str {
        self.default_in(crate::host::IS_WEB)
    }

    fn default_in(&self, a_browser: bool) -> &'static str {
        if !a_browser {
            return match self.id {
                "full_screen" if !crate::host::is_mac() => "f11",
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
            // (The browser has a key of its own for it.)
            "full_screen" => "",
            // One window per tab, and the browser closes it.
            "new_window" | "close_window" | "quit" => "",
            _ => self.default,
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
        "Add project",
        "General",
        "secondary-o",
        WORKSPACE,
        AddProject
    ),
    shortcut!(
        "command_center",
        "Command center",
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

/// The keys bound to a shortcut now (`None`: turned off).
pub fn keys_for(id: &str, cx: &App) -> Option<String> {
    let shortcut = SHORTCUTS.iter().find(|s| s.id == id)?;
    let keys = overrides(cx)
        .get(id)
        .cloned()
        .unwrap_or_else(|| shortcut.default_keys().to_owned());
    let keys = normalize(&keys);
    (!keys.is_empty()).then_some(keys)
}

/// Whether the user changed this one.
pub fn is_custom(id: &str, cx: &App) -> bool {
    overrides(cx).contains_key(id)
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
            // The key is last; `-` itself can be the key (`cmd--`).
            let (mods, key) = match stroke.strip_suffix("--") {
                Some(rest) => (rest, "-"),
                None => match stroke.rsplit_once('-') {
                    Some((mods, key)) => (mods, key),
                    None => ("", stroke),
                },
            };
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

/// Shortcuts that would share keys with this one where both apply.
pub fn clashes(id: &str, keys: &str, cx: &App) -> Vec<&'static str> {
    let Some(me) = SHORTCUTS.iter().find(|s| s.id == id) else {
        return vec![];
    };
    let keys = normalize(keys);
    SHORTCUTS
        .iter()
        .filter(|s| s.id != id && keys_for(s.id, cx).as_deref() == Some(keys.as_str()))
        .filter(|s| !may_share(me, s))
        .map(|s| s.label)
        .collect()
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
    let overrides = overrides(cx);
    let mut ours = Vec::new();
    for s in SHORTCUTS {
        let keys = overrides.get(s.id).map_or(s.default_keys(), String::as_str);
        let keys = normalize(keys);
        if keys.is_empty() {
            continue;
        }
        let context = s
            .context
            .and_then(|c| KeyBindingContextPredicate::parse(c).ok())
            .map(Rc::new);
        match KeyBinding::load(&keys, (s.action)(), context.clone(), false, None, cx) {
            Ok(binding) => ours.push(binding),
            Err(err) => tracing::warn!(shortcut = s.id, keys, "invalid shortcut: {err}"),
        }
        // On a Mac, Ctrl+F finds too, unless changed (a terminal keeps it:
        // its own binding is nearer the focus).
        if s.id == "find"
            && crate::host::is_mac()
            && !overrides.contains_key(s.id)
            && let Ok(binding) = KeyBinding::load("ctrl-f", (s.action)(), context, false, None, cx)
        {
            ours.push(binding);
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
        let parts = |keys: &str| {
            let mut parts: Vec<String> = keys.split('-').map(str::to_owned).collect();
            parts.sort_unstable();
            parts
        };
        for (keys, action) in systems {
            let is_taken = SHORTCUTS.iter().any(|s| {
                overrides
                    .get(s.id)
                    .is_some_and(|k| parts(&normalize(k)) == parts(keys))
            });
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
    cx.set_menus(crate::workspace::app_menus());
}

/// A key that types something (a letter, a digit, space), pressed without
/// ⌘, ⌃, ⌥ or Fn: as an app-wide shortcut it would fire while typing.
pub fn types_text(k: &gpui_kit::Keystroke) -> bool {
    let m = k.modifiers;
    !(m.platform || m.control || m.alt || m.function)
        && (k.key.chars().count() == 1 || k.key == "space")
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

    #[test]
    fn a_letter_alone_types_text() {
        fn key(s: &'static str) -> gpui_kit::Keystroke {
            gpui_kit::Keystroke::parse(s).unwrap()
        }
        assert!(types_text(&key("e")));
        assert!(types_text(&key("shift-e")));
        assert!(types_text(&key("space")));
        assert!(!types_text(&key("cmd-e")));
        assert!(!types_text(&key("alt-e")));
        assert!(!types_text(&key("ctrl-shift-d")));
        assert!(!types_text(&key("f5")));
        assert!(!types_text(&key("escape")));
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
        assert_eq!(normalize(side.default_keys()), keys);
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
            let keys = s.default_in(false);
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

    /// ⌘ and Ctrl alike, in the app and in a browser tab.
    #[test]
    fn no_keys_are_given_twice() {
        // The same keys, in whatever order they are written.
        let sorted = |keys: &str, secondary: &str| {
            let mut parts: Vec<_> = keys.split('-').collect();
            for part in &mut parts {
                if *part == "secondary" {
                    *part = secondary;
                }
            }
            parts.sort_unstable();
            parts.join("-")
        };
        for (a_browser, secondary) in [
            (false, "cmd"),
            (false, "ctrl"),
            (true, "cmd"),
            (true, "ctrl"),
        ] {
            let keys = |s: &Shortcut| sorted(s.default_in(a_browser), secondary);
            for (at, a) in SHORTCUTS.iter().enumerate() {
                for b in &SHORTCUTS[at + 1..] {
                    let is_twice = !keys(a).is_empty() && keys(a) == keys(b);
                    assert!(
                        !is_twice || may_share(a, b),
                        "{} and {}: {}",
                        a.id,
                        b.id,
                        keys(a)
                    );
                }
            }
        }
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
