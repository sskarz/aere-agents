//! Writing to an agent while it works, the way its own terminal does it. Each has its own keys and rules:
//!
//! - **Claude Code**: Return queues. The message reaches Claude at its next step (once a tool call runs), in the same turn;
//!   when the turn ends first it is the next message. ⌃Return sends what is queued now: the turn stops and they go next. So
//!   does Esc. ↑ on the first line takes every queued message back into the box.
//! - **Codex**: Return steers, Tab queues for after the turn. Esc stops the turn, and what was queued comes back into the
//!   box, not sent. ⌥↑ takes the last one back.
//! - **OpenCode**: Return steers, ⌃X then Return queues, ⌃U takes the last one back.
//! - **Antigravity**: its own setting says whether Return waits for the turn's end (the default) or goes in at once
//!   ([`antigravity_sends_immediately`]); ⌥M does the other. ↑ takes them back.
//! - **Copilot**: Return steers, ⌃Return or ⌃Q queues. Esc twice stops.

use crate::Agent;

/// Messages of the person's that wait in one chat at most.
pub const MOST_QUEUED: usize = 20;

/// When a message written during a turn reaches the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// Into the turn that runs: the agent reads it at its next step.
    IntoTurn,
    /// After it, as the next message.
    AfterTurn,
}

impl Delivery {
    fn other(self) -> Delivery {
        match self {
            Delivery::IntoTurn => Delivery::AfterTurn,
            Delivery::AfterTurn => Delivery::IntoTurn,
        }
    }
}

/// A key the box reacts to while the agent works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Return,
    ControlReturn,
    Tab,
    /// ⌃X, then Return.
    LeaderReturn,
    ControlQ,
    OptionM,
    UpOnFirstLine,
    OptionUp,
    ControlU,
}

impl Key {
    /// As the box's hint writes it.
    pub fn symbol(self) -> &'static str {
        match self {
            Key::Return => "return",
            Key::ControlReturn => "⌃return",
            Key::Tab => "tab",
            Key::LeaderReturn => "⌃X return",
            Key::ControlQ => "⌃Q",
            Key::OptionM => "⌥M",
            Key::UpOnFirstLine => "↑",
            Key::OptionUp => "⌥↑",
            Key::ControlU => "⌃U",
        }
    }
}

/// One agent's rules for writing while it works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    /// What Return does while the agent works.
    pub return_delivers: Delivery,
    /// The keys that deliver the other way.
    pub other_way: &'static [Key],
    /// Sends everything queued now: the turn stops and they go next.
    pub send_now: Option<Key>,
    pub take_back: Key,
    /// Taking back takes every queued message, or only the last.
    pub takes_all_back: bool,
    /// After a stop the queued messages go at once, or come back into the box unsent.
    pub goes_after_stop: bool,
    /// Esc stops on the second press within half a second.
    pub stops_on_second_escape: bool,
    /// Messages still queued when a turn ends go as one, or one a turn.
    pub goes_together: bool,
    /// A message for the turn waits with the engine until a tool call runs, and can be taken back until then.
    pub waits_for_a_step: bool,
    /// What a queued message is called: for this turn, and for after it.
    pub into_turn: &'static str,
    pub after_turn: &'static str,
}

impl Style {
    /// `sends_immediately`: what [`antigravity_sends_immediately`] says. The others don't care.
    pub fn of(agent: Agent, sends_immediately: bool) -> Style {
        // OpenCode's, and what most of them do.
        let steers = Style {
            return_delivers: Delivery::IntoTurn,
            other_way: &[Key::LeaderReturn],
            send_now: None,
            take_back: Key::ControlU,
            takes_all_back: false,
            goes_after_stop: true,
            stops_on_second_escape: false,
            goes_together: false,
            waits_for_a_step: false,
            into_turn: "Steering",
            after_turn: "Queued",
        };
        match agent {
            Agent::OpenCode => steers,
            Agent::Claude => Style {
                other_way: &[],
                send_now: Some(Key::ControlReturn),
                take_back: Key::UpOnFirstLine,
                takes_all_back: true,
                goes_together: true,
                waits_for_a_step: true,
                into_turn: "Queued",
                ..steers
            },
            Agent::Codex => Style {
                other_way: &[Key::Tab],
                take_back: Key::OptionUp,
                goes_after_stop: false,
                ..steers
            },
            Agent::Antigravity => Style {
                return_delivers: if sends_immediately {
                    Delivery::IntoTurn
                } else {
                    Delivery::AfterTurn
                },
                other_way: &[Key::OptionM],
                take_back: Key::UpOnFirstLine,
                takes_all_back: true,
                goes_together: true,
                into_turn: "Sending now",
                ..steers
            },
            Agent::Copilot => Style {
                other_way: &[Key::ControlReturn, Key::ControlQ],
                take_back: Key::UpOnFirstLine,
                takes_all_back: true,
                stops_on_second_escape: true,
                ..steers
            },
        }
    }

    /// How `key` sends while the agent works; `None` when it doesn't.
    pub fn delivery(&self, key: Key) -> Option<Delivery> {
        if key == Key::Return {
            Some(self.return_delivers)
        } else {
            self.other_way
                .contains(&key)
                .then(|| self.return_delivers.other())
        }
    }

    /// Return goes into the turn at once.
    pub fn steers(&self) -> bool {
        self.return_delivers == Delivery::IntoTurn && !self.waits_for_a_step
    }

    /// The keys beyond Return: "tab queues", "⌃return queues · esc esc stops".
    pub fn hint(&self) -> String {
        let mut keys = Vec::new();
        if let Some(other) = self.other_way.first() {
            let does = match self.return_delivers {
                Delivery::IntoTurn => "queues",
                Delivery::AfterTurn => "sends now",
            };
            keys.push(format!("{} {does}", other.symbol()));
        }
        if let Some(key) = self.send_now {
            keys.push(format!("{} sends now", key.symbol()));
        }
        if self.stops_on_second_escape {
            keys.push("esc esc stops".to_owned());
        }
        keys.join(" · ")
    }

    /// What the empty box says while the agent called `name` works.
    pub fn placeholder(&self, name: &str) -> String {
        let does = if self.steers() {
            format!("Steer {name}…")
        } else {
            format!("Queue for {name}…")
        };
        match self.hint() {
            hint if hint.is_empty() => does,
            hint => format!("{does} {hint}"),
        }
    }
}

/// Whether Antigravity's own settings file (`~/.gemini/antigravity-cli/settings.json`, only ever read) has it take what is
/// written while it works at once. It waits for the turn's end by default.
pub fn antigravity_sends_immediately(settings: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(settings)
        .ok()
        .and_then(|settings| {
            let way = settings.get("queuedMessages")?.as_str()?;
            Some(way.eq_ignore_ascii_case("send-immediately"))
        })
        .unwrap_or(false)
}

/// What the box holds once queued messages are taken back: one a line, before what is typed there.
pub fn taken_back<'a>(taken: impl IntoIterator<Item = &'a str>, typed: &'a str) -> String {
    let typed = (!typed.trim().is_empty()).then_some(typed);
    taken
        .into_iter()
        .chain(typed)
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use Delivery::{AfterTurn, IntoTurn};

    #[test]
    fn claude_code() {
        let it = Style::of(Agent::Claude, false);
        assert_eq!(it.delivery(Key::Return), Some(IntoTurn));
        assert!(it.waits_for_a_step && it.goes_after_stop && it.goes_together);
        assert_eq!(it.send_now, Some(Key::ControlReturn));
        assert_eq!(it.delivery(Key::ControlReturn), None);
        assert_eq!(
            (it.take_back, it.takes_all_back),
            (Key::UpOnFirstLine, true)
        );
        assert_eq!(
            it.placeholder("Claude Code"),
            "Queue for Claude Code… ⌃return sends now"
        );
    }

    #[test]
    fn codex() {
        let it = Style::of(Agent::Codex, false);
        assert_eq!(it.delivery(Key::Return), Some(IntoTurn));
        assert_eq!(it.delivery(Key::Tab), Some(AfterTurn));
        assert_eq!((it.take_back, it.takes_all_back), (Key::OptionUp, false));
        assert!(!it.goes_after_stop && !it.goes_together && !it.waits_for_a_step);
        assert_eq!(it.placeholder("Codex"), "Steer Codex… tab queues");
    }

    #[test]
    fn opencode() {
        let it = Style::of(Agent::OpenCode, false);
        assert_eq!(it.delivery(Key::Return), Some(IntoTurn));
        assert_eq!(it.delivery(Key::LeaderReturn), Some(AfterTurn));
        assert_eq!(it.delivery(Key::Tab), None);
        assert_eq!((it.take_back, it.takes_all_back), (Key::ControlU, false));
        assert_eq!(
            it.placeholder("OpenCode"),
            "Steer OpenCode… ⌃X return queues"
        );
    }

    #[test]
    fn antigravity_goes_by_its_own_setting() {
        let waits = Style::of(Agent::Antigravity, false);
        assert_eq!(waits.delivery(Key::Return), Some(AfterTurn));
        assert_eq!(waits.delivery(Key::OptionM), Some(IntoTurn));
        assert!(waits.goes_together && waits.takes_all_back);
        assert_eq!(
            waits.placeholder("Antigravity"),
            "Queue for Antigravity… ⌥M sends now"
        );
        let at_once = Style::of(Agent::Antigravity, true);
        assert_eq!(at_once.delivery(Key::Return), Some(IntoTurn));
        assert_eq!(at_once.delivery(Key::OptionM), Some(AfterTurn));
        assert_eq!(
            at_once.placeholder("Antigravity"),
            "Steer Antigravity… ⌥M queues"
        );

        let is = antigravity_sends_immediately;
        assert!(is(r#"{"theme":"x","queuedMessages":"Send-Immediately"}"#));
        for other in [
            r#"{"queuedMessages":"queue"}"#,
            r#"{"queuedMessages":true}"#,
            "{}",
            "[]",
            "not json",
            "",
        ] {
            assert!(!is(other), "{other:?}");
        }
    }

    #[test]
    fn copilot() {
        let it = Style::of(Agent::Copilot, false);
        assert_eq!(it.delivery(Key::Return), Some(IntoTurn));
        assert_eq!(it.delivery(Key::ControlReturn), Some(AfterTurn));
        assert_eq!(it.delivery(Key::ControlQ), Some(AfterTurn));
        assert!(it.stops_on_second_escape && it.goes_after_stop);
        assert_eq!(
            it.placeholder("Copilot"),
            "Steer Copilot… ⌃return queues · esc esc stops"
        );
    }

    #[test]
    fn taken_back_messages_come_before_what_is_typed() {
        assert_eq!(taken_back(["one", "two"], "three"), "one\ntwo\nthree");
        assert_eq!(taken_back(["one"], " \n"), "one");
    }

    #[test]
    fn agents_are_known_by_the_engines_names() {
        for agent in Agent::ALL {
            assert_eq!(Agent::of(agent.id()), Some(agent));
        }
        assert_eq!(Agent::of("kiro"), None);
    }
}
