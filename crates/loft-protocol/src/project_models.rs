// Changed for Aere Agents: new here.
//! Which model a project's coordinator and its threads run on: the one the
//! person picked for them, else the agent's biggest one for the coordinator
//! and a smaller one for the threads. That is worked out from the list the
//! agent itself gives, so a newer model is used once the agent lists it, and
//! nothing here names a version.

use crate::{HarnessId, ModelInfo, ProjectDefaults};

/// Whose model it is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seat {
    Coordinator,
    Threads,
}

impl ProjectDefaults {
    /// What the person picked for `agent` there. `None`: Automatic.
    pub fn picked(&self, seat: Seat, agent: &HarnessId) -> Option<&str> {
        let picked = match seat {
            Seat::Coordinator => self.coordinator.get(agent.as_str()),
            Seat::Threads if self.agent.as_ref() == Some(agent) => self.model.as_ref(),
            Seat::Threads => self.earlier.get(agent.as_str()),
        };
        picked.map(String::as_str)
    }

    /// The person picks `model` (`None`: Automatic). For threads the agent
    /// goes with it: new ones run on both. Automatic with the coordinator's
    /// own agent has them follow the coordinator again.
    pub fn pick(
        &mut self,
        seat: Seat,
        agent: &HarnessId,
        model: Option<String>,
        coordinators: Option<&HarnessId>,
    ) {
        if seat == Seat::Coordinator {
            match model {
                Some(model) => self.coordinator.insert(agent.0.clone(), model),
                None => self.coordinator.remove(agent.as_str()),
            };
            return;
        }
        // What was picked for another agent counts when a thread is asked
        // for with that one.
        if let (Some(before), Some(model)) = (self.agent.take(), self.model.take()) {
            self.earlier.insert(before.0, model);
        }
        self.earlier.remove(agent.as_str());
        self.effort = None;
        if model.is_some() || coordinators != Some(agent) {
            self.agent = Some(agent.clone());
            self.model = model;
        }
    }

    /// The model there, of those the agent `offers` (none: it hasn't said).
    /// `None`: the project has no say, and the chat runs on what any other
    /// with this agent does.
    pub fn model_for(&self, seat: Seat, agent: &HarnessId, offers: &[ModelInfo]) -> Option<String> {
        let picked = self.picked(seat, agent);
        picked
            .filter(|id| offers.is_empty() || offered(offers, id).is_some())
            .map(str::to_owned)
            .or_else(|| automatic(seat, agent, offers).map(|m| m.id.clone()))
    }
}

/// The model of `offers` that `id` stands for.
pub fn offered<'a>(offers: &'a [ModelInfo], id: &str) -> Option<&'a ModelInfo> {
    let is_it = |m: &&ModelInfo| m.id == id || m.resolved_id.as_deref() == Some(id);
    offers.iter().find(is_it)
}

/// Whether the agent lists the models of one maker in order, so that the
/// bigger ones can be told from the smaller. The others list those of many,
/// each billed in its own way.
pub fn has_automatic(agent: &HarnessId) -> bool {
    matches!(
        agent.as_str(),
        HarnessId::CLAUDE | HarnessId::CODEX | HarnessId::ANTIGRAVITY
    )
}

/// What Automatic is there now.
pub fn automatic<'a>(
    seat: Seat,
    agent: &HarnessId,
    offers: &'a [ModelInfo],
) -> Option<&'a ModelInfo> {
    let (coordinator, thread) = has_automatic(agent).then(|| pair(offers))??;
    Some(match seat {
        Seat::Coordinator => coordinator,
        Seat::Threads => thread,
    })
}

/// Never picked by itself (the owner's rule). A person can pick them.
const NEVER: [&str; 2] = ["astra", "fable"];

/// Words in a model's name that say it is one of its maker's smaller ones:
/// families, never versions. For an agent that says nothing else about its
/// models (Antigravity).
const SMALL_NAMES: [&str; 11] = [
    "sonnet", "haiku", "terra", "luna", "helium", "hydrogen", "flash", "mini", "nano", "lite",
    "small",
];

/// Words in a model's line that say the same.
const SMALL_WORDS: [&str; 6] = [
    "efficient",
    "simpler",
    "easier",
    "lighter",
    "affordable",
    "quick answers",
];

/// What stands for something else than one model.
const NOT_MODELS: [&str; 4] = ["default", "auto", "automatic", "orchestrator"];

struct Family<'a> {
    name: String,
    version: Vec<u64>,
    newest: &'a ModelInfo,
    is_small: bool,
}

/// The coordinator's model and the threads'.
fn pair(offers: &[ModelInfo]) -> Option<(&ModelInfo, &ModelInfo)> {
    let mut families: Vec<Family> = Vec::new();
    for one in offers.iter().filter_map(family) {
        match families.iter_mut().find(|f| f.name == one.name) {
            // It keeps its place in the list.
            Some(known) if is_older(&known.version, &one.version) => *known = one,
            Some(_) => {}
            None => families.push(one),
        }
    }
    families.retain(|f| !f.name.split(' ').any(|word| NEVER.contains(&word)));
    let first = families.iter().position(|f| !f.is_small).unwrap_or(0);
    let coordinator = families.get(first)?;
    let small = |(at, f): &(usize, &Family)| *at != first && f.is_small;
    let thread = families.iter().enumerate().find(small).map(|(_, f)| f);
    let thread = thread
        .or_else(|| families.get(first + 1))
        .unwrap_or(coordinator);
    Some((coordinator.newest, thread.newest))
}

fn family(model: &ModelInfo) -> Option<Family<'_>> {
    let line = model.description.as_deref().unwrap_or_default();
    let line = line.to_lowercase();
    if line.starts_with("legacy") || line.starts_with("previous generation") {
        return None;
    }
    let name = without_notes(&model.display_name).to_lowercase();
    let words = name.split(|c: char| !c.is_alphanumeric() && c != '.');
    let words: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
    if words.is_empty() || words.iter().any(|word| NOT_MODELS.contains(word)) {
        return None;
    }
    let is_version = |word: &&str| {
        word.contains(char::is_numeric) && word.chars().all(|c| c.is_numeric() || c == '.')
    };
    let version = words.iter().copied().find(is_version).unwrap_or_default();
    let version = version.split('.').filter_map(|n| n.parse().ok()).collect();
    let name: Vec<&str> = words.into_iter().filter(|word| !is_version(word)).collect();
    let is_small = name.iter().any(|word| SMALL_NAMES.contains(word))
        || SMALL_WORDS.iter().any(|words| line.contains(words));
    Some(Family {
        name: name.join(" "),
        version,
        newest: model,
        is_small,
    })
}

/// "Gemini 4 Neon" of "Gemini 4 Neon (High)": what stands in brackets is a
/// note on the model.
pub fn without_notes(name: &str) -> String {
    let mut out = String::new();
    let mut rest = name;
    while let Some(open) = rest.find('(') {
        let Some(close) = rest[open..].find(')') else {
            break;
        };
        out.push_str(rest[..open].trim_end());
        rest = &rest[open + close + 1..];
    }
    out.push_str(rest);
    let out = out.trim();
    if out.is_empty() { name } else { out }.to_owned()
}

/// 6 < 6.1 < 6.10
fn is_older(a: &[u64], b: &[u64]) -> bool {
    let part = |of: &[u64], at| of.get(at).copied().unwrap_or(0);
    let differs = (0..a.len().max(b.len())).find(|at| part(a, *at) != part(b, *at));
    differs.is_some_and(|at| part(a, at) < part(b, at))
}

#[cfg(test)]
mod tests {
    use super::*;

    type Row = (&'static str, &'static str, &'static str);

    /// As the real agents list them (2026-12-22).
    const CLAUDE: [Row; 5] = [
        ("default", "Default (recommended)", "Opus 5.6"),
        (
            "opus",
            "Opus 5.6",
            "Opus 5.6 · For complex work and everyday tasks · $4/$20 per Mtok",
        ),
        (
            "fable",
            "Fable 5.2",
            "Fable 5.2 · For your toughest challenges · $8/$40 per Mtok",
        ),
        (
            "sonnet",
            "Sonnet 5.6",
            "Sonnet 5.6 · Most efficient for simpler tasks · $2/$10 per Mtok",
        ),
        (
            "haiku",
            "Haiku 5.5",
            "Haiku 5.5 · Fastest for quick answers",
        ),
    ];
    const CODEX: [Row; 8] = [
        (
            "gpt-6.3-astra",
            "GPT-6.3-Astra",
            "Our most capable and intuitive model.",
        ),
        (
            "gpt-6.2-sol",
            "GPT-6.2-Sol",
            "Fast, go-to model for coding and everyday work.",
        ),
        (
            "gpt-6.2-astra",
            "GPT-6.2-Astra",
            "Previous generation model for complex coding and professional work.",
        ),
        (
            "gpt-6.1-terra",
            "GPT-6.1 Terra",
            "Efficient model that excels at visual understanding and computer use.",
        ),
        (
            "gpt-6.1-sol",
            "GPT-6.1-Sol",
            "Previous generation model for coding and everyday work.",
        ),
        (
            "gpt-6-sol",
            "GPT-6-Sol",
            "Legacy model for coding and everyday work.",
        ),
        (
            "gpt-6-luna",
            "GPT-6-Luna",
            "Fast and affordable model for easier tasks.",
        ),
        ("gpt-5.5", "GPT-5.5", "Legacy coding model."),
    ];
    const ANTIGRAVITY: [Row; 7] = [
        ("gemini-4-neon", "Gemini 4 Neon", ""),
        ("gemini-4-carbon", "Gemini 4 Carbon", ""),
        ("gemini-4-helium", "Gemini 4 Helium", ""),
        ("gemini-4-hydrogen", "Gemini 4 Hydrogen", ""),
        ("gemini-4-argon", "Gemini 4 Argon", ""),
        ("gemini-3.8-flash", "Gemini 3.8 Flash", ""),
        ("gemini-3.1-pro", "Gemini 3.1 Pro", ""),
    ];

    fn list(rows: &[Row]) -> Vec<ModelInfo> {
        let model = |(id, name, line): &Row| ModelInfo {
            id: (*id).to_owned(),
            display_name: (*name).to_owned(),
            description: (!line.is_empty()).then(|| (*line).to_owned()),
            ..ModelInfo::default()
        };
        rows.iter().map(model).collect()
    }

    fn picks(rows: &[Row]) -> Option<(String, String)> {
        let list = list(rows);
        pair(&list).map(|(a, b)| (a.id.clone(), b.id.clone()))
    }

    fn both(a: &str, b: &str) -> Option<(String, String)> {
        Some((a.to_owned(), b.to_owned()))
    }

    #[test]
    fn the_biggest_coordinates_and_a_smaller_one_runs_threads() {
        assert_eq!(picks(&CLAUDE), both("opus", "sonnet"));
        assert_eq!(picks(&CODEX), both("gpt-6.2-sol", "gpt-6.1-terra"));
        assert_eq!(
            picks(&ANTIGRAVITY),
            both("gemini-4-neon", "gemini-4-helium")
        );
        // With an API key it doesn't list Helium.
        let mut with_a_key = ANTIGRAVITY.to_vec();
        with_a_key.remove(2);
        assert_eq!(
            picks(&with_a_key),
            both("gemini-4-neon", "gemini-4-hydrogen")
        );
    }

    #[test]
    fn newer_models_are_used_once_they_are_listed() {
        let with = |first: &[Row], then: &[Row]| picks(&[first, then].concat()).unwrap();
        let newer = [("gpt-6.10-sol", "GPT-6.10-Sol", "Go-to model for coding.")];
        assert_eq!(with(&newer, &CODEX).0, "gpt-6.10-sol", "newer than 6.2");
        assert_eq!(with(&CODEX, &newer).0, "gpt-6.10-sol", "wherever it stands");
        let terra = [("gpt-7-terra", "GPT-7 Terra", "Efficient model.")];
        assert_eq!(with(&CODEX, &terra).1, "gpt-7-terra");
        // Families nobody has heard of.
        let new = [
            ("nova-1", "Nova 1", "Our most capable model."),
            ("spark-1", "Spark 1", "A lighter model for simpler tasks."),
        ];
        assert_eq!(Some(with(&new, &CODEX)), both("nova-1", "spark-1"));
        // Nothing says which is small: the next one down.
        let plain = [
            ("a-1", "Alpha 1", ""),
            ("b-1", "Beta 1", ""),
            ("c-1", "Gamma 1", ""),
        ];
        assert_eq!(picks(&plain), both("a-1", "b-1"));
    }

    #[test]
    fn some_are_never_picked_and_some_are_no_models() {
        let never = [
            ("gpt-6.3-astra", "GPT-6.3-Astra", ""),
            ("fable", "Fable 5.2", ""),
        ];
        assert_eq!(picks(&never), None);
        assert_eq!(picks(&[]), None);
        assert_eq!(picks(&CLAUDE[..1]), None);
        // One is left: it does both.
        assert_eq!(
            picks(&[CODEX[0], CODEX[6]]),
            both("gpt-6-luna", "gpt-6-luna")
        );
        let notes = [
            ("orchestrator", "Orchestrator (Neon + Helium)", ""),
            ("auto", "Auto", ""),
            ("neon-high", "Gemini 4 Neon (High)", ""),
            ("neon-low", "Gemini 4 Neon (Low)", ""),
            ("helium-high", "Gemini 4 Helium (High)", ""),
        ];
        assert_eq!(picks(&notes), both("neon-high", "helium-high"));
        for (name, short) in [
            ("Opus 5.6 (recommended)", "Opus 5.6"),
            ("(New) Nova (x) 2", "Nova 2"),
            ("Odd (one", "Odd (one"),
            ("(all)", "(all)"),
        ] {
            assert_eq!(without_notes(name), short);
        }
    }

    #[test]
    fn a_pick_for_threads_is_the_agent_and_its_model() {
        let [claude, codex] = [HarnessId::CLAUDE, HarnessId::CODEX].map(|id| HarnessId(id.into()));
        let (opus, sol) = (Some("opus".to_owned()), Some("gpt-6.2-sol".to_owned()));
        let mut d = ProjectDefaults::default();
        d.pick(Seat::Threads, &codex, sol, Some(&claude));
        assert_eq!(d.agent.as_ref(), Some(&codex));
        assert_eq!(d.picked(Seat::Threads, &codex), Some("gpt-6.2-sol"));
        assert_eq!(d.picked(Seat::Coordinator, &codex), None);
        // Another agent's: the one before still counts when it is asked for.
        d.pick(Seat::Threads, &claude, opus.clone(), Some(&claude));
        assert_eq!(d.agent.as_ref(), Some(&claude));
        assert_eq!(d.picked(Seat::Threads, &claude), Some("opus"));
        assert_eq!(d.picked(Seat::Threads, &codex), Some("gpt-6.2-sol"));
        // Automatic of another agent is a pick of that agent.
        d.pick(Seat::Threads, &codex, None, Some(&claude));
        assert_eq!(d.agent.as_ref(), Some(&codex));
        assert_eq!(d.picked(Seat::Threads, &codex), None);
        assert_eq!(d.picked(Seat::Threads, &claude), Some("opus"));
        // With the coordinator's it is as it was at first.
        d.pick(Seat::Threads, &claude, None, Some(&claude));
        assert!(d.is_empty(), "{d:?}");
        d.pick(Seat::Coordinator, &claude, opus, Some(&claude));
        assert_eq!(d.picked(Seat::Coordinator, &claude), Some("opus"));
        assert_eq!((&d.agent, d.picked(Seat::Threads, &claude)), (&None, None));
        d.pick(Seat::Coordinator, &claude, None, None);
        assert!(d.is_empty(), "{d:?}");
    }

    #[test]
    fn a_pick_holds_as_long_as_the_agent_offers_it() {
        let claude = HarnessId(HarnessId::CLAUDE.into());
        let offers = list(&CLAUDE);
        let mut d = ProjectDefaults::default();
        let model = |d: &ProjectDefaults, offers: &[ModelInfo]| {
            [Seat::Coordinator, Seat::Threads].map(|seat| d.model_for(seat, &claude, offers))
        };
        let some = |id: &str| Some(id.to_owned());
        assert_eq!(model(&d, &offers), [some("opus"), some("sonnet")]);
        assert_eq!(model(&d, &[]), [None, None]);
        d.pick(Seat::Coordinator, &claude, some("fable"), None);
        d.pick(Seat::Threads, &claude, some("gone"), None);
        assert_eq!(model(&d, &offers), [some("fable"), some("sonnet")]);
        // It hasn't said yet what it has.
        assert_eq!(model(&d, &[]), [some("fable"), some("gone")]);
        // Models of many makers: only what was picked.
        let opencode = HarnessId(HarnessId::OPENCODE.into());
        assert_eq!(d.model_for(Seat::Threads, &opencode, &offers), None);
        d.pick(Seat::Threads, &opencode, some("haiku"), None);
        assert_eq!(
            d.model_for(Seat::Threads, &opencode, &offers),
            some("haiku")
        );
    }
}
