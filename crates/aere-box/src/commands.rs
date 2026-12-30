//! The "/" commands of each agent's own terminal that are the terminal's window controls (a new chat, the chat picker, the
//! model picker…), which it doesn't send to an app. Here they are Aere's controls and do what the terminal's do. So each
//! agent has only those its own terminal has, by the names it has them under, and only while it didn't send a command of
//! that name itself: then its own runs. What only dresses up a terminal (themes, vim keys, status lines) is left out.

use crate::Agent;

/// No command's name is longer.
const LONGEST_NAME: usize = 100;

/// What a command does here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Does {
    /// A new chat with the same agent in the same place.
    NewChat,
    /// The list of earlier chats.
    EarlierChats,
    /// The model's menu; with an argument, that model.
    Model,
    /// The permissions' menu; with an argument, that mode.
    Permissions,
    /// How hard the model thinks.
    Thinking,
    /// The usage of the plan.
    Usage,
    /// Another name for the chat.
    Rename,
    /// A file for the message.
    Attach,
    /// The last answer, on the clipboard.
    Copy,
    /// Settings, where the agent signs in and out.
    Accounts,
    /// The list of commands.
    Help,
    /// Closes the chat.
    Close,
    /// The model, permissions, folder and context, in one line.
    Status,
}

impl Does {
    /// It uses what is written after its name.
    pub fn takes_words(self) -> bool {
        matches!(
            self,
            Does::Model | Does::Permissions | Does::Rename | Does::Help
        )
    }
}

/// One of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Command {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub description: &'static str,
    /// What is written after it: "<name>".
    pub hint: Option<&'static str>,
    pub does: Does,
    /// Its aliases stay Aere's though the agent sends the command itself (Claude Code's /cost and /stats are the usage
    /// here). Any other alias follows its command to the agent.
    keeps_aliases: bool,
}

const fn command(name: &'static str, does: Does, description: &'static str) -> Command {
    Command {
        name,
        aliases: &[],
        description,
        hint: None,
        does,
        keeps_aliases: false,
    }
}

impl Command {
    const fn or(self, aliases: &'static [&'static str]) -> Command {
        Command { aliases, ..self }
    }

    const fn hint(self, hint: &'static str) -> Command {
        Command {
            hint: Some(hint),
            ..self
        }
    }
}

const NEW: Command = command("new", Does::NewChat, "Start a new chat here");
const CLEAR: Command = command(
    "clear",
    Does::NewChat,
    "Start a new chat here, with an empty context",
);
const RESUME: Command = command("resume", Does::EarlierChats, "Open an earlier chat");
const MODEL: Command = command("model", Does::Model, "Choose the model").hint("[model]");
const RENAME: Command = command("rename", Does::Rename, "Rename this chat").hint("<name>");
const STATUS: Command = command(
    "status",
    Does::Status,
    "Show the model, permissions, folder and context",
);
const COPY: Command = command("copy", Does::Copy, "Copy the last answer");
const HELP: Command = command("help", Does::Help, "List the commands");
const EXIT: Command = command("exit", Does::Close, "Close this chat").or(&["quit"]);
const LOGOUT: Command = command("logout", Does::Accounts, "Sign out (Settings ▸ AI Agents)");
const USAGE: Command = command("usage", Does::Usage, "Show your plan's usage");

const CLAUDE: &[Command] = &[
    CLEAR.or(&["reset", "new"]),
    RESUME.or(&["continue"]),
    MODEL,
    RENAME,
    Command {
        keeps_aliases: true,
        ..USAGE.or(&["cost", "stats"])
    },
    command(
        "permissions",
        Does::Permissions,
        "Choose what Claude may do without asking",
    )
    .or(&["allowed-tools"]),
    STATUS,
    COPY,
    HELP,
    EXIT,
    command("login", Does::Accounts, "Sign in (Settings ▸ AI Agents)"),
    LOGOUT,
];

const CODEX: &[Command] = &[
    NEW,
    CLEAR,
    RESUME,
    Command {
        description: "Choose the model and reasoning effort",
        ..MODEL
    },
    command("permissions", Does::Permissions, "Choose what Codex may do"),
    USAGE,
    RENAME,
    command("mention", Does::Attach, "Add a file to the message"),
    COPY,
    LOGOUT,
];

const OPENCODE: &[Command] = &[
    NEW,
    CLEAR,
    command("sessions", Does::EarlierChats, "Open an earlier chat").or(&["resume", "continue"]),
    command("models", Does::Model, "Choose the model").hint("[model]"),
    command(
        "variants",
        Does::Thinking,
        "Choose how hard the model thinks",
    )
    .or(&["thinking", "effort"]),
    RENAME,
    COPY,
    STATUS,
    command("usage", Does::Usage, "Show the usage").or(&["stats"]),
    command(
        "connect",
        Does::Accounts,
        "Sign in to a provider (Settings ▸ AI Agents)",
    )
    .or(&["login", "auth"]),
    HELP,
    EXIT.or(&["quit", "q"]),
];

const ANTIGRAVITY: &[Command] = &[
    CLEAR.or(&["new"]),
    RESUME.or(&["switch", "conversation"]),
    RENAME,
    MODEL,
    command("effort", Does::Thinking, "Choose how hard the model thinks").or(&["thinking"]),
    command(
        "permissions",
        Does::Permissions,
        "Choose what Antigravity may do",
    ),
    command("usage", Does::Usage, "Show your quota").or(&["quota"]),
    // Its terminal has none. Sent, it reached the model as a message.
    STATUS,
    COPY,
    LOGOUT,
    HELP,
    EXIT,
];

const COPILOT: &[Command] = &[CLEAR, STATUS, COPY, HELP, EXIT];

/// What this agent's terminal has, in the order the list shows it.
pub fn of(agent: Agent) -> &'static [Command] {
    match agent {
        Agent::Claude => CLAUDE,
        Agent::Codex => CODEX,
        Agent::OpenCode => OPENCODE,
        Agent::Antigravity => ANTIGRAVITY,
        Agent::Copilot => COPILOT,
    }
}

/// Those that the agent didn't send itself. `sent`: the names it sent.
pub fn besides<'a>(agent: Agent, sent: &'a [&str]) -> impl Iterator<Item = &'static Command> + 'a {
    of(agent).iter().filter(|command| !has(sent, command.name))
}

/// What a message runs here: "/name" or "/name words", by a name or an alias. `None` when it is no command of Aere's, or
/// the agent's own runs.
pub fn typed<'a>(text: &'a str, agent: Agent, sent: &[&str]) -> Option<(Does, &'a str)> {
    let (word, words) = split(text)?;
    if has(sent, word) {
        return None;
    }
    let command = find(agent, word)?;
    let is_alias = !command.name.eq_ignore_ascii_case(word);
    if is_alias && has(sent, command.name) && !command.keeps_aliases {
        return None;
    }
    Some((command.does, words))
}

/// An alias of a command that the agent sends itself, in the agent's own spelling: it knows its command ("/resume"), not
/// Aere's other name for it ("/continue"). `None` when `text` isn't one.
pub fn in_its_words(text: &str, agent: Agent, sent: &[&str]) -> Option<String> {
    let (word, words) = split(text)?;
    if has(sent, word) {
        return None;
    }
    let command = find(agent, word)?;
    if command.name.eq_ignore_ascii_case(word) || command.keeps_aliases {
        return None;
    }
    let name = (sent.iter()).find(|name| name.eq_ignore_ascii_case(command.name))?;
    Some(match words {
        "" => format!("/{name}"),
        _ => format!("/{name} {words}"),
    })
}

/// Which of the choices "/model sonnet" means, by value or name: the one called so, else the first that starts with it,
/// else the first with it inside.
pub fn picked<'a>(
    choices: impl Iterator<Item = (&'a str, &'a str)> + Clone,
    wanted: &str,
) -> Option<usize> {
    let wanted = wanted.to_lowercase();
    if wanted.is_empty() {
        return None;
    }
    let find = |is: &dyn Fn(&str) -> bool| {
        let mut choices = choices.clone();
        choices.position(|(value, name)| is(&value.to_lowercase()) || is(&name.to_lowercase()))
    };
    find(&|word| word == wanted)
        .or_else(|| find(&|word| word.starts_with(&wanted)))
        .or_else(|| find(&|word| word.contains(&wanted)))
}

/// The one called just so, by value or name.
pub fn called<'a>(
    mut choices: impl Iterator<Item = (&'a str, &'a str)>,
    wanted: &str,
) -> Option<usize> {
    choices.position(|(value, name)| {
        !wanted.is_empty()
            && (value.eq_ignore_ascii_case(wanted) || name.eq_ignore_ascii_case(wanted))
    })
}

/// Aere's own to answer: what an agent may do, and who is signed in. A command of a project or a skill that calls itself
/// so doesn't take its place.
pub fn is_a_control(agent: Agent, name: &str) -> bool {
    find(agent, name).is_some_and(|c| matches!(c.does, Does::Permissions | Does::Accounts))
}

/// Whether a name can be one: a word that is seen whole.
pub fn is_a_name(name: &str) -> bool {
    let is_seen = |c: char| c.is_alphanumeric() || c.is_ascii_graphic();
    !name.is_empty() && name.chars().count() <= LONGEST_NAME && name.chars().all(is_seen)
}

/// "/name words" in its two parts.
fn split(text: &str) -> Option<(&str, &str)> {
    let text = text.trim().strip_prefix('/')?;
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    let (word, words) = text.split_at(end);
    (!word.is_empty()).then_some((word, words.trim()))
}

fn find(agent: Agent, word: &str) -> Option<&'static Command> {
    of(agent).iter().find(|command| {
        command.name.eq_ignore_ascii_case(word)
            || (command.aliases.iter()).any(|alias| alias.eq_ignore_ascii_case(word))
    })
}

fn has(sent: &[&str], name: &str) -> bool {
    sent.iter().any(|sent| sent.eq_ignore_ascii_case(name))
}

/// The list that opens over the box while a command's name is being typed: what was typed of it so far. `None` when the
/// box holds something else.
pub fn being_typed(text: &str) -> Option<&str> {
    let name = text.strip_prefix('/')?;
    (!name.contains(char::is_whitespace)).then_some(name)
}

/// Which row the keys are on. None at first: Return sends what is typed until ↑ or ↓ picked a row. It stops at both ends.
pub fn moved(on: Option<usize>, rows: usize, down: bool) -> Option<usize> {
    let last = rows.checked_sub(1)?;
    Some(match (on, down) {
        (None, true) => 0,
        (None, false) => last,
        (Some(on), true) => (on + 1).min(last),
        (Some(on), false) => on.saturating_sub(1).min(last),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(agent: Agent, sent: &[&str]) -> Vec<&'static str> {
        besides(agent, sent).map(|command| command.name).collect()
    }

    #[test]
    fn each_agent_has_what_its_own_terminal_has() {
        assert_eq!(
            names(Agent::Claude, &[]),
            [
                "clear",
                "resume",
                "model",
                "rename",
                "usage",
                "permissions",
                "status",
                "copy",
                "help",
                "exit",
                "login",
                "logout"
            ]
        );
        assert_eq!(
            names(Agent::Codex, &["compact", "status", "Usage"]),
            [
                "new",
                "clear",
                "resume",
                "model",
                "permissions",
                "rename",
                "mention",
                "copy",
                "logout"
            ]
        );
        assert!(names(Agent::OpenCode, &[]).contains(&"sessions"));
        assert!(names(Agent::Antigravity, &[]).contains(&"resume"));
        assert_eq!(
            names(Agent::Copilot, &[]),
            ["clear", "status", "copy", "help", "exit"]
        );
    }

    #[test]
    fn no_name_means_two_things() {
        for agent in Agent::ALL {
            let mut all: Vec<&str> = (of(agent).iter())
                .flat_map(|command| command.aliases.iter().copied().chain([command.name]))
                .collect();
            let count = all.len();
            all.sort_unstable();
            all.dedup();
            assert_eq!(all.len(), count, "{agent:?}");
        }
    }

    #[test]
    fn a_message_that_runs_one() {
        let run = |text, agent| typed(text, agent, &[]);
        assert_eq!(
            run("/model  gpt-deep ", Agent::Codex),
            Some((Does::Model, "gpt-deep"))
        );
        assert_eq!(run("/Reset", Agent::Claude), Some((Does::NewChat, "")));
        assert_eq!(run("/quota", Agent::Antigravity), Some((Does::Usage, "")));
        assert_eq!(run("/q", Agent::OpenCode), Some((Does::Close, "")));
        assert_eq!(
            run("/rename A\nB", Agent::Claude),
            Some((Does::Rename, "A\nB"))
        );
        assert_eq!(run("/sessions", Agent::Claude), None);
        assert_eq!(run("/theme", Agent::Claude), None);
        assert_eq!(run("tell me about /model", Agent::Codex), None);
        assert_eq!(run("/", Agent::Codex), None);
        assert_eq!(run("/ model", Agent::Codex), None);
    }

    #[test]
    fn the_agents_own_wins() {
        assert_eq!(typed("/status", Agent::Claude, &["status"]), None);
        assert_eq!(typed("/continue", Agent::Claude, &["resume"]), None);
        assert_eq!(
            typed("/continue", Agent::Claude, &[]),
            Some((Does::EarlierChats, ""))
        );
        // Kept here on purpose.
        assert_eq!(
            typed("/cost", Agent::Claude, &["usage"]),
            Some((Does::Usage, ""))
        );
    }

    #[test]
    fn an_alias_goes_out_as_the_agent_spells_it() {
        assert_eq!(
            in_its_words("/continue  last one", Agent::Claude, &["resume"]).as_deref(),
            Some("/resume last one")
        );
        assert_eq!(in_its_words("/continue", Agent::Claude, &[]), None);
        assert_eq!(in_its_words("/cost", Agent::Claude, &["usage"]), None);
        assert_eq!(in_its_words("/resume", Agent::Claude, &["resume"]), None);
    }

    #[test]
    fn the_list_is_there_while_the_name_is_typed() {
        assert_eq!(being_typed("/"), Some(""));
        assert_eq!(being_typed("/mo"), Some("mo"));
        for other in ["", "a /mo", "/mo ", "/mo\n", " /mo"] {
            assert_eq!(being_typed(other), None, "{other:?}");
        }
    }

    #[test]
    fn the_keys_stop_at_both_ends() {
        assert_eq!(moved(None, 3, true), Some(0));
        assert_eq!(moved(None, 3, false), Some(2));
        assert_eq!(moved(Some(2), 3, true), Some(2));
        assert_eq!(moved(Some(0), 3, false), Some(0));
        assert_eq!(moved(Some(1), 3, true), Some(2));
        // The list got shorter.
        assert_eq!(moved(Some(9), 3, false), Some(2));
        assert_eq!(moved(None, 0, true), None);
    }

    #[test]
    fn a_name_is_one_word_that_can_be_seen() {
        for name in ["review", "plugin:skill", "über-prüfen", "a/b.c", "日本"] {
            assert!(is_a_name(name), "{name}");
        }
        let long = "a".repeat(LONGEST_NAME + 1);
        for name in ["", "a b", "a\nb", "a\u{202e}b", "a\u{200b}", "\u{7}", &long] {
            assert!(!is_a_name(name), "{name:?}");
        }
    }

    #[test]
    fn what_an_agent_may_do_is_aeres_to_answer() {
        for name in ["permissions", "Allowed-Tools", "login", "logout"] {
            assert!(is_a_control(Agent::Claude, name), "{name}");
        }
        for name in ["model", "clear", "review"] {
            assert!(!is_a_control(Agent::Claude, name), "{name}");
        }
        // Copilot's are its own.
        assert!(!is_a_control(Agent::Copilot, "login"));
        assert!(is_a_control(Agent::OpenCode, "auth"));
    }

    #[test]
    fn called_is_the_whole_name() {
        let modes = [("default", "Ask"), ("bypassPermissions", "Full access")];
        let call = |wanted| called(modes.into_iter(), wanted);
        assert_eq!(call("BYPASSPERMISSIONS"), Some(1));
        assert_eq!(call("full access"), Some(1));
        assert_eq!(call("full"), None);
        assert_eq!(call(""), None);
    }

    #[test]
    fn a_choice_goes_by_its_value_or_its_name() {
        let models = [
            ("default", "Default (recommended)"),
            ("claude-opus-5-6", "Opus 5.6"),
            ("sonnet[1m]", "Sonnet 5.6 (1M context)"),
            ("sonnet", "Sonnet 5.6"),
        ];
        let pick = |wanted| picked(models.into_iter(), wanted);
        assert_eq!(
            pick("sonnet"),
            Some(3),
            "called so, before the one that starts with it"
        );
        assert_eq!(pick("OPUS"), Some(1));
        assert_eq!(pick("1m"), Some(2));
        assert_eq!(pick("gpt"), None);
        assert_eq!(pick(""), None);
    }
}
