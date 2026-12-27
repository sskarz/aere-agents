// Changed for Aere Agents.
//! The modes agents list: what they are called and how much each allows.
//!
//! Which modes there are always comes from the agent. All that is known here
//! is how much the ones with a usual name let it do, for the limits on what
//! an agent may give to others. One that isn't known counts as the least.

use loft_protocol::{ModeInfo, PermissionMode};

/// Nobody offers more than this; an agent that does is cut short.
const MAX_MODES: usize = 64;
const MAX_ID: usize = 256;
const MAX_NAME: usize = 80;
const MAX_DESCRIPTION: usize = 400;

/// A mode's id as it is compared: letters and digits, of the last part when
/// it is an address (Copilot's `https://…/session-modes#plan`).
pub fn plain(id: &str) -> String {
    id.rsplit('#')
        .next()
        .unwrap_or(id)
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// How much a mode with a usual name lets an agent do.
pub fn level(id: &str) -> Option<PermissionMode> {
    Some(match plain(id).as_str() {
        "plan" | "readonly" => PermissionMode::ReadOnly,
        "default" | "manual" | "ask" | "normal" | "agent" | "code" => PermissionMode::AskAll,
        "acceptedits" | "autoedit" => PermissionMode::AcceptEdits,
        "auto" => PermissionMode::Auto,
        "yolo" | "bypasspermissions" | "fullaccess" => PermissionMode::FullAccess,
        _ => return None,
    })
}

/// A name for a mode its agent gives only an id: `acceptEdits` is "Accept
/// edits", `:read-only` is "Read only".
pub fn name(id: &str) -> String {
    let mut out = String::new();
    let mut after_lower = false;
    for c in id.trim_matches(|c: char| !c.is_alphanumeric()).chars() {
        if matches!(c, '-' | '_' | ' ') {
            out.push(' ');
        } else if out.is_empty() {
            out.extend(c.to_uppercase());
        } else {
            if c.is_uppercase() && after_lower {
                out.push(' ');
            }
            out.extend(c.to_lowercase());
        }
        after_lower = c.is_lowercase();
    }
    if out.is_empty() { id.to_owned() } else { out }
}

/// Whether an agent's id for a mode can be kept and shown.
pub fn fits(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_ID && !id.chars().any(unseen)
}

/// A list from an agent, fit to keep and show: no empty, endless or repeated
/// entries, and not too many.
pub fn tidy(modes: impl IntoIterator<Item = ModeInfo>) -> Vec<ModeInfo> {
    let mut out: Vec<ModeInfo> = Vec::new();
    for mut mode in modes {
        if out.len() == MAX_MODES {
            break;
        }
        // An id has to go back as it came, so a long one is left out.
        let fits = mode.id.as_deref().is_none_or(fits);
        let is_there = |m: &ModeInfo| match &mode.id {
            Some(_) => m.id == mode.id,
            None => m.id.is_none() && m.level == mode.level,
        };
        if !fits || out.iter().any(is_there) {
            continue;
        }
        mode.name = line(&mode.name, MAX_NAME);
        if mode.name.is_empty() {
            mode.name = line(&name(mode.id.as_deref().unwrap_or_default()), MAX_NAME);
        }
        mode.description = mode
            .description
            .map(|d| line(&d, MAX_DESCRIPTION))
            .filter(|d| !d.is_empty());
        out.push(mode);
    }
    out
}

/// Which mode a thread is to be in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Picked {
    pub level: Option<PermissionMode>,
    /// The agent's own id for it, if it was picked by that.
    pub id: Option<String>,
    /// Nobody picked one: the agent's own Auto, else what it has by itself.
    pub open: bool,
    /// The agent may do more in it than `level` says.
    pub unsure: bool,
}

impl Picked {
    /// Whether the same was picked. How sure its level is is no part of that.
    pub fn same_as(&self, other: &Picked) -> bool {
        (self.level, &self.id, self.open) == (other.level, &other.id, other.open)
    }

    /// The agent's mode `mode`, picked by its id: as the least there is if
    /// nobody knows it.
    pub fn by_id(mode: &ModeInfo) -> Picked {
        Picked {
            level: Some(mode.level.unwrap_or(PermissionMode::ReadOnly)),
            id: mode.id.clone(),
            open: false,
            unsure: mode.level.is_none() || mode.at_least,
        }
    }

    /// What it comes to in the agent's mode `mode`, which stands in for it
    /// (`None`: the agent names none).
    pub fn stands_for(&self, mode: Option<&ModeInfo>) -> Picked {
        let most = match self.level {
            _ if self.open => PermissionMode::Auto,
            level => level.unwrap_or(PermissionMode::AskAll),
        };
        let exact = |m: &&ModeInfo| m.level == Some(most) && !m.at_least;
        match mode {
            Some(mode) if self.id.is_none() && exact(&mode) => Picked {
                level: Some(most),
                ..self.clone()
            },
            Some(mode) => {
                let is = Picked::by_id(mode);
                Picked {
                    level: is.level.min(Some(most)),
                    open: self.open,
                    unsure: is.unsure || is.level > Some(most),
                    ..is
                }
            }
            None => Picked {
                open: self.open,
                ..Default::default()
            },
        }
    }
}

fn of_level(modes: &[ModeInfo], tries: &[PermissionMode]) -> Option<usize> {
    let is = |m: &ModeInfo, l| m.level == Some(l) && !m.at_least;
    tries
        .iter()
        .find_map(|l| modes.iter().position(|m| is(m, *l)))
}

/// The mode of `modes` for a `level` that was picked by itself. Never one
/// that allows more than it, or of which that isn't known.
pub fn fitting(modes: &[ModeInfo], level: PermissionMode) -> Option<&ModeInfo> {
    use PermissionMode::*;
    let tries: &[PermissionMode] = match level {
        ReadOnly => &[ReadOnly],
        AskAll => &[AskAll],
        AcceptEdits => &[AcceptEdits, AskAll],
        Auto => &[Auto, AcceptEdits, AskAll],
        FullAccess => &[FullAccess, Auto, AcceptEdits, AskAll],
    };
    Some(&modes[of_level(modes, tries)?])
}

/// The mode of `modes` when nobody picked one: the agent's Auto, or the one
/// for accepted edits. `None`: what it has by itself.
pub fn unpicked(modes: &[ModeInfo]) -> Option<&ModeInfo> {
    let tries = [PermissionMode::Auto, PermissionMode::AcceptEdits];
    Some(&modes[of_level(modes, &tries)?])
}

/// Whether the mode `is` surely allows no more than `wanted`.
pub fn no_more_than(is: &ModeInfo, wanted: &ModeInfo) -> bool {
    match (is.level, wanted.level) {
        (Some(a), Some(b)) => a <= b && !is.at_least,
        _ => false,
    }
}

/// What a level is called where the agent has no mode, and so no name, for
/// it.
pub fn level_name(level: PermissionMode) -> &'static str {
    match level {
        PermissionMode::ReadOnly => "Read-only",
        PermissionMode::AskAll => "Ask before acting",
        PermissionMode::AcceptEdits => "Auto-accept edits",
        PermissionMode::Auto => "Auto",
        PermissionMode::FullAccess => "Full access",
    }
}

fn unseen(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{feff}'
            | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
            | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}

/// `text` of an agent as one plain line of at most `max` characters, without
/// what can't be seen or turns the text around it.
pub fn line(text: &str, max: usize) -> String {
    let words: Vec<String> = text
        .split_whitespace()
        .map(|word| word.chars().filter(|c| !unseen(*c)).collect::<String>())
        .filter(|word| !word.is_empty())
        .collect();
    words.join(" ").chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use PermissionMode::*;

    fn mode(id: &str) -> ModeInfo {
        ModeInfo {
            id: Some(id.into()),
            level: level(id),
            ..Default::default()
        }
    }

    #[test]
    fn names_for_ids() {
        for (id, want) in [
            ("acceptEdits", "Accept edits"),
            ("bypassPermissions", "Bypass permissions"),
            ("auto", "Auto"),
            ("dontAsk", "Dont ask"),
            (":read-only", "Read only"),
            (":danger-full-access", "Danger full access"),
            ("my_own mode", "My own mode"),
            ("YOLO", "Yolo"),
            ("::", "::"),
        ] {
            assert_eq!(name(id), want);
        }
    }

    #[test]
    fn only_usual_names_have_a_level() {
        let at = "https://agentclientprotocol.com/protocol/session-modes#";
        assert_eq!(level(&format!("{at}plan")), Some(ReadOnly));
        assert_eq!(level(&format!("{at}agent")), Some(AskAll));
        assert_eq!(level("accept-edits"), Some(AcceptEdits));
        assert_eq!(level("bypassPermissions"), Some(FullAccess));
        for id in ["", "autopilot", "dontAsk", "automatic", "plan-and-run", "é"] {
            assert_eq!(level(id), None, "{id}");
        }
    }

    #[test]
    fn a_list_is_cut_to_what_can_be_shown() {
        let mut long = mode("long");
        long.name = "n".repeat(5000);
        long.description = Some("d ".repeat(5000));
        let mut spaced = mode("spaced");
        spaced.name = " two\n lines ".into();
        spaced.description = Some(" \n ".into());
        let list = tidy([
            mode(""),
            mode(&"i".repeat(300)),
            long,
            spaced,
            mode("long"),
            mode("acceptEdits"),
        ]);
        let ids: Vec<_> = list.iter().map(|m| m.id.as_deref().unwrap()).collect();
        assert_eq!(ids, ["long", "spaced", "acceptEdits"]);
        assert_eq!(list[0].name.len(), 80);
        assert!(list[0].description.as_ref().unwrap().len() <= 400);
        assert_eq!(list[1].name, "two lines");
        assert_eq!(list[1].description, None);
        assert_eq!(list[2].name, "Accept edits");
        assert_eq!(tidy((0..500).map(|n| mode(&n.to_string()))).len(), 64);
    }

    /// A name can't pass for another by what isn't seen in it.
    #[test]
    fn only_what_can_be_seen_is_kept_of_a_name() {
        assert_eq!(
            line("Plan\u{202e}\u{200b} \u{7}\n mode\u{feff}", 80),
            "Plan mode"
        );
        assert_eq!(line("Größe 計画 ✓", 8), "Größe 計画");
        let mut hidden = mode("hidden");
        hidden.name = "\u{200b}\u{2066}".into();
        let list = tidy([mode("pl\u{200b}an"), hidden]);
        assert_eq!(list.len(), 1, "{list:?}");
        assert_eq!(list[0].name, "Hidden", "by its id");
    }

    fn picked(level: Option<PermissionMode>, id: Option<&str>, open: bool) -> Picked {
        Picked {
            level,
            id: id.map(str::to_owned),
            open,
            unsure: false,
        }
    }

    #[test]
    fn a_mode_that_stands_in_never_counts_as_more_than_was_picked() {
        let at_least = |id: &str| ModeInfo {
            at_least: true,
            ..mode(id)
        };
        for (pick, is, unsure, now) in [
            // The very level: still picked by it.
            (
                picked(Some(Auto), None, false),
                Some(mode("auto")),
                false,
                picked(Some(Auto), None, false),
            ),
            (
                picked(None, None, true),
                Some(mode("auto")),
                false,
                picked(Some(Auto), None, true),
            ),
            (
                picked(Some(Auto), None, false),
                Some(mode("default")),
                false,
                picked(Some(AskAll), Some("default"), false),
            ),
            // One that may do more than it says goes by its name.
            (
                picked(Some(AskAll), None, false),
                Some(at_least("default")),
                true,
                picked(Some(AskAll), Some("default"), false),
            ),
            (
                picked(Some(AskAll), None, false),
                Some(mode("yolo")),
                true,
                picked(Some(AskAll), Some("yolo"), false),
            ),
            (
                picked(None, None, true),
                Some(mode("yolo")),
                true,
                picked(Some(Auto), Some("yolo"), true),
            ),
            // Of one nobody knows the least is said.
            (
                picked(Some(Auto), None, true),
                Some(mode("mine")),
                true,
                picked(Some(ReadOnly), Some("mine"), true),
            ),
            (
                picked(Some(Auto), None, true),
                None,
                false,
                picked(None, None, true),
            ),
        ] {
            let now = Picked { unsure, ..now };
            assert_eq!(pick.stands_for(is.as_ref()), now, "{pick:?} {is:?}");
        }
    }

    #[test]
    fn with_none_picked_only_a_known_automatic_mode_is_used() {
        let at_least = |id: &str| ModeInfo {
            at_least: true,
            ..mode(id)
        };
        for (modes, id) in [
            (
                vec![mode("default"), mode("acceptEdits")],
                Some("acceptEdits"),
            ),
            (vec![mode("acceptEdits"), mode("auto")], Some("auto")),
            (vec![mode("default"), mode("yolo"), mode("mine")], None),
            (vec![at_least("auto")], None),
            (vec![], None),
        ] {
            assert_eq!(unpicked(&modes).and_then(|m| m.id.as_deref()), id);
        }
        let only = [at_least("default")];
        assert!(fitting(&only, AskAll).is_none());
        assert!(fitting(&only, FullAccess).is_none());
        let [build] = only;
        assert!(!no_more_than(&build, &mode("default")));
        assert!(no_more_than(&mode("plan"), &build));
        assert!(!no_more_than(&mode("mine"), &mode("yolo")));
    }

    #[test]
    fn a_level_never_becomes_a_freer_mode() {
        let all: Vec<ModeInfo> = ["mine", "yolo", "auto", "acceptEdits", "default", "plan"]
            .map(mode)
            .into();
        let of = |modes: &[ModeInfo], l| fitting(modes, l).and_then(|m| m.id.clone());
        for (l, id) in [
            (ReadOnly, "plan"),
            (AskAll, "default"),
            (AcceptEdits, "acceptEdits"),
            (Auto, "auto"),
            (FullAccess, "yolo"),
        ] {
            assert_eq!(of(&all, l).as_deref(), Some(id));
        }
        // Every choice of modes an agent could have.
        for some in 0..1u32 << all.len() {
            let modes: Vec<ModeInfo> = (0..all.len())
                .filter(|i| some & (1 << i) != 0)
                .map(|i| all[i].clone())
                .collect();
            for l in [ReadOnly, AskAll, AcceptEdits, Auto, FullAccess] {
                if let Some(found) = fitting(&modes, l) {
                    assert!(found.level.is_some_and(|f| f <= l), "{l:?} in {modes:?}");
                }
            }
        }
    }
}
