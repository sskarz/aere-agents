// Changed for Aere Agents.
//! What search finds in Settings: every setting by the name its row shows, every shortcut, every agent, and the pages themselves.

use super::Section;
use super::machines::KEEP_AWAKE;

/// A setting that search and the command bar can find.
pub struct Findable {
    /// What its row, or the heading over what it is about, says.
    pub label: &'static str,
    /// Extra words it answers to.
    pub keywords: &'static str,
    pub section: Section,
}

macro_rules! findable {
    ($($section:ident: $($label:literal ($keywords:literal))*;)*) => {
        &[$($(Findable {
            label: $label,
            keywords: $keywords,
            section: Section::$section,
        }),*),*]
    };
}

const FINDABLE: &[Findable] = findable! {
    General:
        "Show all tools" ("extras files changes terminal browser device branches worktree pull request pins fork undo microphone hide simple");
    Appearance:
        "Look" ("light dark system mode night theme")
        "Text size" ("font bigger smaller zoom")
        "Reduce motion" ("animation motion calm transitions");
    Shortcuts:
        "Shortcuts" ("keyboard hotkeys keybindings keymap rebind change");
    Agents:
        "Your agents" ("installed set up sign in log in account update kiro github copilot binary model effort environment")
        "Your own keys" ("api key service provider")
        "New chats start in" ("permission mode auto plan full access ask")
        "Project defaults" ("coordinator threads default model effort thinking automatic")
        "Remember across chats" ("memory notes")
        "Answer your other projects" ("messages between projects ask first")
        "Running now" ("active turns agents working")
        "Activity log" ("approvals actions audit history")
        "Connect automatically" ("connect auto probe installed models");
    Plugins:
        "Plugins & Skills" ("claude code codex antigravity opencode tools mcp servers connectors commands helper agents instructions marketplace");
    Machines:
        "Your Machines" ("iphone phone mobile other computer mac pair connect share ssh remote server let your devices in allow network")
        "Stay reachable" ("keep agents working background closed quit menu bar")
        "Start at login" ("login startup launch autostart log in start");
    Threads:
        "Generate titles" ("names rename auto summary title agent model instructions prompt language")
        "Suggest the next message" ("suggestion prompt guess composer")
        "When an agent runs low" ("usage limit plan switch another")
        "Carry on when the limit resets" ("usage limit plan resume continue")
        "Delete archived threads" ("archive clean up days old");
    Projects:
        "New projects go in" ("folder directory location base where clone add")
        "Add project starts in" ("folder directory location base where open")
        "Your projects" ("rename pin remove delete");
    Worktrees:
        "New chats" ("worktree threads local ask copy")
        "Branch prefix" ("git branch name")
        "Location" ("worktrees folder directory where")
        "Per-project setup" ("setup script copy config.toml")
        "Clean up merged worktrees" ("delete remove tidy")
        "Delete the branch too" ("clean up git")
        "Delete the remote branch" ("clean up git github")
        "Archive the thread after cleaning up" ("clean up")
        "Left over" ("remove old worktrees branches");
    Voice:
        "Show the microphone" ("dictation dictate mic speech transcribe transcription whisper parakeet model language cleanup tidy")
        "Recording" ("push to talk hold toggle")
        "Dictation key" ("shortcut push to talk hold modifier")
        "Words to spell right" ("dictation names vocabulary")
        "Unload the model" ("speech memory");
    Browser:
        "Search engine" ("google duckduckgo bing brave kagi ecosia startpage address bar default")
        "Home page" ("new tab start address")
        "Human-like input" ("bot captcha typing mouse agents");
    Themes:
        "Themes" ("colours colors palette create generate design edit")
        "Accent" ("colour color highlight buttons links")
        "Contrast" ("borders secondary text soft high")
        "Density" ("spacing compact comfortable")
        "Conversation width" ("column narrow wide")
        "Code text size" ("font monospace terminal diff")
        "Interface font" ("family typeface")
        "Monospace font" ("family typeface code terminal");
    Usage:
        "Plan limits" ("tokens cost money quota left");
    About:
        "Version" ("aere agents update")
        "Report a Problem" ("report bug issue help feedback github")
        "Settings file" ("config.toml edit")
        "Data" ("folder threads events logs storage");
};

/// The rows that only the desktop app has.
const DESKTOP: &[Findable] = findable! {
    About:
        "Updates" ("check update version installer automatically")
        "Automatic Update Checks" ("updates automatically feed switch");
    Browser:
        "Browser app" ("chrome chromium edge brave executable path keep updated install");
    Web:
        "Use Aere in a browser" ("web aere agents client pairing link sign in")
        "Network access" ("phone other devices wifi lan")
        "Terminals" ("shell in the browser")
        "Browser" ("pages in the browser web access")
        "Address" ("listen bind host")
        "Port" ("listen")
        "Certificate" ("https tls pem")
        "Private key" ("https tls pem")
        "Other names" ("proxy host names")
        "Allow without a certificate" ("http insecure vpn");
};

/// The one setting whose name depends on this computer (`KEEP_AWAKE`).
static KEEP_AWAKE_FINDABLE: Findable = Findable {
    label: KEEP_AWAKE,
    keywords: "sleep idle prevent power sharing remote devices let in",
    section: Section::Machines,
};

/// Every setting that this build has.
pub fn findable() -> impl Iterator<Item = &'static Findable> {
    let desktop = (!crate::host::IS_WEB).then_some(DESKTOP);
    let here = Section::all();
    (FINDABLE.iter())
        .chain(desktop.into_iter().flatten())
        .chain(std::iter::once(&KEEP_AWAKE_FINDABLE))
        .filter(move |it| here.contains(&it.section))
}

/// One line of the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Hit {
    pub(super) label: &'static str,
    pub(super) section: Section,
}

/// What has all the words, in any order: first where they are in its own name.
/// `is_shown`: whether a shortcut has a row now.
pub(super) fn hits(asked: &str, is_shown: impl Fn(&crate::keymap::Shortcut) -> bool) -> Vec<Hit> {
    let words: Vec<String> = asked.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let pages = (Section::all().into_iter()).map(|section| (section.label(), section, ""));
    let settings = findable().map(|it| (it.label, it.section, it.keywords));
    let agents = super::agents::AGENTS.map(|(_, name)| {
        (
            name,
            Section::Agents,
            "agent program binary launch arguments environment model reasoning effort permissions",
        )
    });
    let keys = (crate::keymap::SHORTCUTS.iter())
        .filter(|it| is_shown(it))
        .map(|it| (it.label, Section::Shortcuts, it.group))
        .chain(
            (crate::keymap::FIXED.iter())
                .map(|(group, label, _)| (*label, Section::Shortcuts, *group)),
        );
    let (mut named, mut others) = (Vec::new(), Vec::new());
    for (label, section, more) in pages.chain(settings).chain(agents).chain(keys) {
        let has = |text: &str| {
            let text = text.to_lowercase();
            words.iter().all(|word| text.contains(word))
        };
        let hit = Hit { label, section };
        if named.contains(&hit) || others.contains(&hit) {
            continue;
        }
        if has(label) {
            named.push(hit);
        } else if has(&format!("{label} {} {more}", section.label())) {
            others.push(hit);
        }
    }
    named.append(&mut others);
    named
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(asked: &str) -> Vec<&'static str> {
        hits(asked, |_| true).iter().map(|it| it.label).collect()
    }

    #[test]
    fn all_the_words_count_in_any_order_and_names_come_first() {
        assert_eq!(labels("  "), Vec::<&str>::new());
        assert_eq!(labels("SIZE text")[0], "Text size");
        assert_eq!(labels("size text"), labels("text size"));
        let dark = labels("dark");
        assert!(dark.contains(&"Look"), "by another word for it: {dark:?}");
        let agents = hits("agents", |_| true);
        assert_eq!(agents[0].label, "AI Agents", "the page itself");
        let own = |hit: &Hit| hit.label.to_lowercase().contains("agents");
        let first_other = agents.iter().position(|hit| !own(hit)).unwrap();
        assert!(!agents[first_other..].iter().any(own), "{agents:?}");
        assert_eq!(labels("text dark zebra"), Vec::<&str>::new());
    }

    #[test]
    fn shortcuts_agents_and_pages_are_found() {
        assert!(hits("close chat", |_| true).contains(&Hit {
            label: "Close chat",
            section: Section::Shortcuts
        }));
        assert!(hits("codex", |_| true).contains(&Hit {
            label: "Codex",
            section: Section::Agents
        }));
        assert_eq!(hits("usage", |_| true)[0].section, Section::Usage);
    }

    #[test]
    fn keep_awake_is_found_in_machines() {
        assert!(hits("awake", |_| true).contains(&Hit {
            label: KEEP_AWAKE,
            section: Section::Machines,
        }));
        assert!(hits("sleep", |_| true).contains(&Hit {
            label: KEEP_AWAKE,
            section: Section::Machines,
        }));
    }

    #[test]
    fn desktop_only_update_rows_are_not_advertised_to_a_browser() {
        let shared: Vec<&str> = FINDABLE.iter().map(|it| it.label).collect();
        let desktop: Vec<&str> = DESKTOP.iter().map(|it| it.label).collect();
        for label in ["Updates", "Automatic Update Checks"] {
            assert!(desktop.contains(&label), "{label}");
            assert!(!shared.contains(&label), "{label}");
        }
        for label in ["Version", "Report a Problem"] {
            assert!(shared.contains(&label), "{label}");
        }
        assert!(shared.contains(&"Start at login"));
        assert!(hits("start at login", |_| true).contains(&Hit {
            label: "Start at login",
            section: Section::Machines,
        }));
    }

    #[test]
    fn nothing_is_there_twice() {
        let mut seen = std::collections::HashSet::new();
        for it in findable() {
            assert!(seen.insert((it.label, it.section.label())), "{}", it.label);
        }
    }
}
