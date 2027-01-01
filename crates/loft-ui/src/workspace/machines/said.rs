// Changed for Aere Agents: new here.
//! How another machine is, in words: beside its name, over what is on it, and where a new project could go.

use chrono::{DateTime, Local};
use loft_protocol::{Machine, MachineState, MachineTrouble};

/// This computer, in a sentence.
pub(crate) const THIS: &str = if cfg!(target_os = "macos") {
    "Mac"
} else {
    "computer"
};

/// What a machine of this kind is called.
pub(crate) fn is_mac(kind: &str) -> bool {
    !matches!(kind, "linux" | "windows")
}

pub(super) fn noun(kind: &str) -> &'static str {
    if is_mac(kind) { "Mac" } else { "computer" }
}

/// "Mac" only where both are.
pub(super) fn both(kind: &str) -> &'static str {
    if is_mac(kind) { THIS } else { "computer" }
}

/// What the person can press about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Help {
    TryAgain,
    AskAgain,
    /// Settings, Your machines: it is connected there again.
    Connect,
    GetTailscale,
    /// Only where an app can be opened by its name.
    OpenTailscale,
    /// Tailscale SSH asked for a sign-in on a page.
    SignIn,
    /// Aere isn't on that machine yet.
    SetUp,
}

impl Help {
    pub fn title(self) -> &'static str {
        match self {
            Self::TryAgain => "Try Again",
            Self::AskAgain => "Ask Again",
            Self::Connect => "Connect\u{2026}",
            Self::GetTailscale => "Get Tailscale",
            Self::OpenTailscale => "Open Tailscale",
            Self::SignIn => "Sign In\u{2026}",
            Self::SetUp => "Set Up\u{2026}",
        }
    }
}

/// Why it isn't there.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Words {
    pub title: String,
    pub detail: String,
    /// `None`: nothing to press, it comes back by itself.
    pub help: Option<Help>,
}

fn time(at_ms: i64) -> Option<(DateTime<Local>, String)> {
    let at = DateTime::from_timestamp_millis(at_ms)?.with_timezone(&Local);
    Some((at, at.format("%-I:%M %p").to_string()))
}

fn is_today(at: DateTime<Local>, now_ms: i64) -> bool {
    time(now_ms).is_some_and(|(now, _)| now.date_naive() == at.date_naive())
}

/// "4:12 PM", and with its day when that isn't today.
fn when(at_ms: i64, now_ms: i64) -> Option<String> {
    let (at, clock) = time(at_ms)?;
    Some(match is_today(at, now_ms) {
        true => clock,
        false => format!("{} at {clock}", at.format("%b %-d, %Y")),
    })
}

fn last_seen(at_ms: i64, now_ms: i64) -> Option<String> {
    let (at, _) = time(at_ms)?;
    let when = when(at_ms, now_ms)?;
    Some(match is_today(at, now_ms) {
        true => format!("Last seen today at {when}. "),
        false => format!("Last seen {when}. "),
    })
}

pub(super) fn trouble(machine: &Machine, why: MachineTrouble, now_ms: i64) -> Words {
    let name = &machine.name;
    let there = noun(&machine.kind);
    let settings = "open Settings, Your machines on both.";
    let (title, detail, help) = match why {
        MachineTrouble::Asleep => {
            let seen = machine.last_seen_ms.and_then(|at| last_seen(at, now_ms));
            let apart = match machine.has_tailscale {
                true => "look whether Tailscale is on there.",
                false => "this Wi-Fi may keep devices apart: turn on Tailscale on both.",
            };
            (
                format!("{name} is asleep or off"),
                format!(
                    "{}Wake it, and it connects again by itself. If it is awake, {apart}",
                    seen.unwrap_or_default()
                ),
                Some(Help::TryAgain),
            )
        }
        MachineTrouble::Elsewhere => (
            format!("{name} is on another network"),
            format!("Or this {THIS} is. With Tailscale on both you can reach it from anywhere."),
            Some(Help::GetTailscale),
        ),
        MachineTrouble::TailscaleOff => (
            format!("Tailscale is off on this {THIS}"),
            format!("From here {name} can only be reached with it."),
            Some(match cfg!(target_os = "macos") {
                true => Help::OpenTailscale,
                false => Help::TryAgain,
            }),
        ),
        MachineTrouble::Offline => (
            format!("This {THIS} is offline"),
            format!("Aere connects to {name} again by itself when it is back online."),
            None,
        ),
        MachineTrouble::Lost => (
            format!("The connection to {name} dropped"),
            "Aere is connecting again.".into(),
            Some(Help::TryAgain),
        ),
        MachineTrouble::Closed => (
            format!("Aere isn\u{2019}t open on {name}"),
            format!("The {there} answers, Aere there doesn\u{2019}t. Open Aere on it."),
            Some(Help::TryAgain),
        ),
        MachineTrouble::NeedsUpdate => (
            format!("{name} needs a newer Aere"),
            "Update Aere there: Aere, Check for Updates.".into(),
            Some(Help::TryAgain),
        ),
        MachineTrouble::ThisNeedsUpdate => (
            format!("This {THIS} needs a newer Aere"),
            "Update Aere here.".into(),
            Some(Help::TryAgain),
        ),
        MachineTrouble::SharingOff => (
            format!("{name} doesn\u{2019}t open its projects to other devices"),
            format!("Connect them again: {settings}"),
            Some(Help::Connect),
        ),
        MachineTrouble::AgentsOff => (
            format!("Agents are off on {name}"),
            "Turn them on there: Settings, AI Agents.".into(),
            Some(Help::TryAgain),
        ),
        MachineTrouble::SaidNo => (
            format!("{name} said no"),
            "Someone pressed Don\u{2019}t Allow there. Nothing was shared.".into(),
            Some(Help::AskAgain),
        ),
        MachineTrouble::Unanswered => (
            "Nobody pressed Allow in time".into(),
            "The number was good for 5 minutes. Nothing was shared.".into(),
            Some(Help::AskAgain),
        ),
        MachineTrouble::NotLooking => (
            format!("{name} doesn\u{2019}t know this {THIS} any more"),
            format!("Connect again: {settings}"),
            Some(Help::Connect),
        ),
        MachineTrouble::Removed => (
            format!("{name} removed this {THIS}"),
            "Connect again if that was a mistake.".into(),
            Some(Help::Connect),
        ),
        MachineTrouble::Busy => (
            format!("{name} can\u{2019}t be asked right now"),
            "It is busy with another request, or it was asked too often. Try again in a few minutes."
                .into(),
            Some(Help::TryAgain),
        ),
        MachineTrouble::OtherMachine => (
            format!("Another {there} answers there"),
            format!("It answers where {name} did. Nothing was sent to it."),
            Some(Help::TryAgain),
        ),
        MachineTrouble::UnknownName => (
            format!("No {there} answers to that name"),
            format!("{name} may be off, or this {THIS} is on another network."),
            Some(Help::TryAgain),
        ),
        MachineTrouble::LoginOff => match is_mac(&machine.kind) {
            true => (
                format!("Remote Login is off on {name}"),
                "Turn it on there: System Settings, General, Sharing, Remote Login.".into(),
                Some(Help::TryAgain),
            ),
            false => (
                format!("{name} takes no SSH"),
                "Start its SSH server there.".into(),
                Some(Help::TryAgain),
            ),
        },
        MachineTrouble::KeyRefused => (
            format!("{name} doesn\u{2019}t let this {THIS} in"),
            format!("It doesn\u{2019}t accept this {THIS}\u{2019}s SSH key. You can connect it without SSH in Settings, Your Machines."),
            Some(Help::Connect),
        ),
        MachineTrouble::FirstTime => (
            "Connect once in a terminal first".into(),
            format!("SSH doesn\u{2019}t know {name} here any more. Run ssh once in a terminal and check its fingerprint."),
            Some(Help::TryAgain),
        ),
        MachineTrouble::KeyChanged => (
            format!("{name} isn\u{2019}t the {there} it was"),
            format!("It shows another SSH key: it was set up again, or another {there} answers in its place. If you know why, remove its old line from ~/.ssh/known_hosts."),
            Some(Help::TryAgain),
        ),
        MachineTrouble::Missing => (
            format!("Aere isn\u{2019}t on {name}"),
            "Put Aere there and open it, then try again.".into(),
            Some(Help::SetUp),
        ),
        MachineTrouble::TailscaleAuth => (
            format!("Sign in to Tailscale on {name}"),
            "It asked for a sign-in before SSH got in. Open its link, then try again.".into(),
            Some(Help::SignIn),
        ),
        MachineTrouble::Ssh => (
            format!("{name} couldn\u{2019}t be opened"),
            "Look whether ssh gets there in a terminal.".into(),
            Some(Help::TryAgain),
        ),
        MachineTrouble::Unsafe => (
            format!("{name} couldn\u{2019}t be connected safely"),
            "Nothing was shared. Try again on a network you trust.".into(),
            Some(Help::TryAgain),
        ),
    };
    Words {
        title,
        detail,
        help,
    }
}

/// Beside a machine's name, where there is room for a word or two.
fn short(why: MachineTrouble) -> &'static str {
    match why {
        MachineTrouble::Asleep => "asleep",
        MachineTrouble::Elsewhere => "other network",
        MachineTrouble::TailscaleOff => "Tailscale is off",
        MachineTrouble::Lost => "connecting again\u{2026}",
        MachineTrouble::Closed => "Aere is closed",
        MachineTrouble::NeedsUpdate => "needs a newer Aere",
        MachineTrouble::ThisNeedsUpdate => "update Aere here",
        MachineTrouble::AgentsOff => "agents are off",
        MachineTrouble::Offline => "you\u{2019}re offline",
        MachineTrouble::Removed
        | MachineTrouble::NotLooking
        | MachineTrouble::SharingOff
        | MachineTrouble::KeyRefused => "connect again",
        MachineTrouble::UnknownName => "not reachable",
        MachineTrouble::TailscaleAuth => "needs a sign-in",
        MachineTrouble::SaidNo
        | MachineTrouble::Unanswered
        | MachineTrouble::Busy
        | MachineTrouble::OtherMachine
        | MachineTrouble::LoginOff
        | MachineTrouble::FirstTime
        | MachineTrouble::KeyChanged
        | MachineTrouble::Missing
        | MachineTrouble::Ssh
        | MachineTrouble::Unsafe => "needs a look",
    }
}

/// It is connected: nothing.
pub(super) fn beside_name(machine: &Machine) -> String {
    match &machine.state {
        MachineState::On => String::new(),
        MachineState::Connecting { again: true } => "connecting again\u{2026}".into(),
        MachineState::Connecting { again: false } => "connecting\u{2026}".into(),
        // The number first: it is what the person compares, and a narrow row cuts the end off.
        MachineState::Waits { code } if machine.needs_folder => {
            format!("{code} \u{00B7} aere devices allow")
        }
        MachineState::Waits { code } => format!("{code} \u{00B7} press Allow there"),
        MachineState::Trouble { why } => short(*why).into(),
        MachineState::Off => "not connected".into(),
    }
}

/// What helps when what is wrong with it was pressed. `None`: nothing is wrong.
pub(super) fn help(machine: &Machine, now_ms: i64) -> Option<Help> {
    let MachineState::Trouble { why } = machine.state else {
        return None;
    };
    // Without a button it comes back by itself: trying now does no harm.
    Some(trouble(machine, why, now_ms).help.unwrap_or(Help::TryAgain))
}

/// Whether it is tried again without the person.
fn comes_back(why: MachineTrouble) -> bool {
    matches!(
        why,
        MachineTrouble::Asleep
            | MachineTrouble::Elsewhere
            | MachineTrouble::TailscaleOff
            | MachineTrouble::Offline
            | MachineTrouble::Lost
            | MachineTrouble::Closed
            | MachineTrouble::UnknownName
    )
}

/// The line over what is on it, while it can't be reached.
pub(super) fn banner(machine: &Machine, now_ms: i64) -> Option<(String, Option<Help>)> {
    let name = &machine.name;
    let since = (machine.stale_since_ms).and_then(|at| when(at, now_ms));
    let since = since.map(|at| format!(" This is how it looked at {at}."));
    Some(match &machine.state {
        MachineState::On => return None,
        MachineState::Waits { code } => (
            format!(
                "{name} asks its person to allow this {}. Both show {code}.",
                both(&machine.kind)
            ),
            None,
        ),
        MachineState::Connecting { again } => {
            let again = if *again { " again" } else { "" };
            let since = since.unwrap_or_default();
            (format!("Connecting to {name}{again}\u{2026}{since}"), None)
        }
        MachineState::Trouble { why } => {
            let words = trouble(machine, *why, now_ms);
            // Agents work inside Aere: none of them goes on where it isn't open.
            let may_still_work = comes_back(*why) && *why != MachineTrouble::Closed;
            let rest = match &since {
                Some(_) if may_still_work => "Its agents may still be working.",
                _ => &words.detail,
            };
            let since = since.unwrap_or_default();
            (format!("{}.{since} {rest}", words.title), words.help)
        }
        MachineState::Off => (
            format!("{name} isn\u{2019}t connected."),
            Some(Help::TryAgain),
        ),
    })
}

/// In the message box, and in the place of a chat that was never seen, while it isn't connected. The line above them has the reason; these
/// only don't promise that it comes back by itself when it doesn't.
pub(super) fn while_away(machine: &Machine) -> (String, String) {
    let name = &machine.name;
    match &machine.state {
        MachineState::Connecting { .. } | MachineState::Waits { .. } => (
            format!("You can write once {name} is connected"),
            format!("This chat shows here once {name} is connected."),
        ),
        MachineState::Trouble { why } if !comes_back(*why) => (
            format!("You can\u{2019}t write to {name} right now"),
            format!(
                "{}. This chat can\u{2019}t be shown.",
                trouble(machine, *why, 0).title
            ),
        ),
        _ => (
            format!("You can send again when {name} is back"),
            format!("{name} isn\u{2019}t reachable, so this chat can\u{2019}t be shown."),
        ),
    }
}

/// Under its name in Settings.
pub(crate) fn in_settings(machine: &Machine, now_ms: i64) -> String {
    match &machine.state {
        MachineState::On => {
            let connected = match machine.is_one_way {
                true => format!("Connected one way. It can\u{2019}t open this {THIS}."),
                false => "Connected.".to_owned(),
            };
            let has_none = machine.agents.as_ref().is_some_and(Vec::is_empty);
            if has_none && !machine.looks_for_agents {
                let name = &machine.name;
                return format!(
                    "{connected} No agent is signed in there yet: do that in Aere on {name}."
                );
            }
            let projects = match machine.projects.len() {
                0 => "No projects yet".to_owned(),
                1 => "1 project".into(),
                many => format!("{many} projects"),
            };
            let chats = (machine.projects.iter())
                .flat_map(|project| project.threads.iter().chain(&project.coordinator));
            let working = match chats.filter(|chat| chat.group == "working").count() {
                0 => String::new(),
                1 => ", 1 agent working".into(),
                many => format!(", {many} agents working"),
            };
            format!("{connected} {projects}{working}")
        }
        MachineState::Connecting { .. } => "Connecting\u{2026}".into(),
        MachineState::Waits { code } if machine.needs_folder => {
            format!("Run \u{201C}aere devices allow\u{201D} in a terminal there. It shows {code}.")
        }
        MachineState::Waits { code } => format!("Press Allow there. It shows {code}."),
        MachineState::Trouble { why } => {
            let words = trouble(machine, *why, now_ms);
            format!("{}. {}", words.title, words.detail)
        }
        MachineState::Off => "Not connected.".into(),
    }
}

/// A machine as a place for something new: how it is in two words, and why nothing can be started there.
pub(super) fn as_a_place(machine: &Machine, now_ms: i64) -> (String, Option<String>) {
    let name = &machine.name;
    let place = |note: &str, problem: String| (note.to_owned(), Some(problem));
    match &machine.state {
        MachineState::On => match &machine.agents {
            Some(agents) if !agents.is_empty() => ("Connected".into(), None),
            Some(_) if machine.looks_for_agents => place(
                "Looking for its agents",
                format!("{name} is still looking for its agents. This takes a moment."),
            ),
            Some(_) if machine.needs_folder => place(
                "No agent yet",
                format!("Aere found no agent on {name} yet. Install one there and sign in to it."),
            ),
            Some(_) => place(
                "No agent yet",
                format!(
                    "No agent is signed in on {name} yet. Open Settings, AI Agents in Aere there."
                ),
            ),
            None => place(
                "Needs a newer Aere",
                format!(
                    "Update Aere on {name} to start something there from here: Aere, Check for Updates."
                ),
            ),
        },
        MachineState::Connecting { .. } => {
            place("Connecting\u{2026}", format!("{name} is just connecting."))
        }
        MachineState::Waits { code } => place(
            "Waits for Allow",
            match machine.needs_folder {
                true => format!(
                    "Run \u{201C}aere devices allow\u{201D} in a terminal on {name}. It shows {code}."
                ),
                false => format!("Press Allow on {name} first. It shows {code}."),
            },
        ),
        MachineState::Trouble { why } => {
            let words = trouble(machine, *why, now_ms);
            let mut note = short(*why).to_owned();
            if let Some(first) = note.get_mut(..1) {
                first.make_ascii_uppercase();
            }
            (note, Some(format!("{}. {}", words.title, words.detail)))
        }
        MachineState::Off => place("Not connected", format!("{name} isn\u{2019}t connected.")),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use loft_protocol::{HarnessId, MachineAgent};

    pub(crate) fn machine(name: &str, state: MachineState) -> Machine {
        Machine {
            id: format!("key-of-{}", name.to_lowercase().replace(' ', "-")),
            name: name.into(),
            kind: "macMini".into(),
            state,
            is_one_way: false,
            stale_since_ms: None,
            last_seen_ms: None,
            has_tailscale: false,
            needs_folder: false,
            agents: Some(vec![MachineAgent {
                kind: HarnessId::claude(),
                name: "Claude Code".into(),
            }]),
            looks_for_agents: false,
            terminals: None,
            sign_in_url: None,
            browser_ask: None,
            projects: Vec::new(),
            chats: Vec::new(),
        }
    }

    const NOW: i64 = 1_798_545_600_000;

    #[test]
    fn a_machine_that_sleeps_says_when_it_was_there_last() {
        let why = MachineTrouble::Asleep;
        let mut mini = machine("Mac mini", MachineState::Trouble { why });
        assert_eq!(beside_name(&mini), "asleep");
        mini.last_seen_ms = Some(NOW);
        let words = trouble(&mini, why, NOW);
        assert_eq!(words.title, "Mac mini is asleep or off");
        assert!(words.detail.starts_with("Last seen today at "));
        assert!(words.detail.ends_with("turn on Tailscale on both."));
        mini.last_seen_ms = Some(NOW - 40 * 86_400_000);
        assert!(!trouble(&mini, why, NOW).detail.contains("today"));

        // What was there stays, and says how old it is.
        mini.stale_since_ms = Some(NOW);
        let (text, help) = banner(&mini, NOW).unwrap();
        assert!(text.starts_with("Mac mini is asleep or off. This is how it looked at "));
        assert!(text.ends_with(". Its agents may still be working."));
        assert_eq!(help, Some(Help::TryAgain));
    }

    #[test]
    fn nothing_is_said_of_one_that_is_there() {
        let mini = machine("Mac mini", MachineState::On);
        assert_eq!(beside_name(&mini), "");
        assert_eq!(banner(&mini, NOW), None);
        assert_eq!(help(&mini, NOW), None);
        assert_eq!(as_a_place(&mini, NOW), ("Connected".into(), None));
    }

    #[test]
    fn what_doesnt_come_back_by_itself_isnt_promised() {
        let gone = machine(
            "Mac mini",
            MachineState::Trouble {
                why: MachineTrouble::Removed,
            },
        );
        let (box_, page) = while_away(&gone);
        assert_eq!(box_, "You can\u{2019}t write to Mac mini right now");
        assert!(page.ends_with("This chat can\u{2019}t be shown."));
        assert_eq!(help(&gone, NOW), Some(Help::Connect));
        let (note, problem) = as_a_place(&gone, NOW);
        assert_eq!(note, "Connect again");
        assert!(problem.unwrap().contains("removed this"));
    }

    #[test]
    fn in_settings_it_says_what_is_there() {
        let mut mini = machine("Mac mini", MachineState::On);
        assert_eq!(in_settings(&mini, NOW), "Connected. No projects yet");
        let chat = |group: &str| {
            serde_json::json!({ "id": "c", "title": "Chat", "agent": "claude",
                "agent_name": "Claude Code", "group": group, "line": "" })
        };
        let project = serde_json::json!({ "id": "p", "name": "Site", "coordinator": chat("working"),
            "threads": [chat("working"), chat("idle")] });
        mini.projects = vec![serde_json::from_value(project).unwrap()];
        mini.is_one_way = true;
        assert_eq!(
            in_settings(&mini, NOW),
            format!(
                "Connected one way. It can\u{2019}t open this {THIS}. 1 project, 2 agents working"
            )
        );
        mini.agents = Some(Vec::new());
        assert!(in_settings(&mini, NOW).ends_with("do that in Aere on Mac mini."));
        mini.looks_for_agents = true;
        assert!(in_settings(&mini, NOW).ends_with("2 agents working"));
        let why = MachineTrouble::Closed;
        mini.state = MachineState::Trouble { why };
        assert!(in_settings(&mini, NOW).starts_with("Aere isn\u{2019}t open on Mac mini. The Mac"));
    }

    #[test]
    fn the_number_comes_first() {
        let asks = machine(
            "Mac mini",
            MachineState::Waits {
                code: "482 913".into(),
            },
        );
        assert_eq!(beside_name(&asks), "482 913 \u{00B7} press Allow there");
    }
}
