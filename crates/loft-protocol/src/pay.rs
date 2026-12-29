// Changed for Aere Agents: new here.
//! What pays for a chat: a plan, an API key or a balance, and which models
//! come from whom. Only what an agent itself says, or what decides it for
//! sure; where neither does, there is nothing. Never any part of a key.

use serde::{Deserialize, Serialize};

use crate::ModelInfo;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PayKind {
    /// A subscription.
    Plan,
    /// An API key: whoever it belongs to pays for each reply.
    Key,
    /// An account that is charged for what is used.
    Balance,
    /// Costs nothing.
    Free,
    /// One that a newer engine knows.
    #[default]
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(from = "Told")]
pub struct Pay {
    pub kind: PayKind,
    /// "Go plan", "API key".
    pub name: String,
    /// Where a key comes from: "From your shell".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The name of the environment variable a key is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variable: Option<String>,
}

/// The longest name of a plan, in characters.
const MAX_NAME: usize = 24;
/// The longest word on where a key comes from.
const MAX_SOURCE: usize = 40;
/// The longest name of a variable.
const MAX_VARIABLE: usize = 64;

/// One from elsewhere, before its words are looked at.
#[derive(Deserialize)]
struct Told {
    kind: PayKind,
    #[serde(default)]
    name: String,
    source: Option<String>,
    variable: Option<String>,
}

impl From<Told> for Pay {
    fn from(told: Told) -> Self {
        let source = told.source.map(|source| one_line(&source, MAX_SOURCE));
        Self {
            source: source.filter(|source| !source.is_empty()),
            variable: told.variable.filter(|name| is_variable(name)),
            ..Self::new(told.kind, &told.name).unwrap_or_else(|| {
                let name = match told.kind {
                    PayKind::Plan => "Plan",
                    PayKind::Key => "API key",
                    PayKind::Balance => "Balance",
                    PayKind::Free => "Free",
                    PayKind::Other => "Other",
                };
                Self::of(told.kind, name)
            })
        }
    }
}

fn one_line(text: &str, max: usize) -> String {
    let plain = |c: char| c.is_alphanumeric() || " .-_+&/()".contains(c);
    let text: String = text.chars().filter(|c| plain(*c)).take(max).collect();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_variable(name: &str) -> bool {
    let is_plain = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    !name.is_empty() && name.len() <= MAX_VARIABLE && name.bytes().all(is_plain)
}

impl Pay {
    /// `name` may be an agent's own words: it is made one short line.
    /// `None` when nothing is left of it.
    pub fn new(kind: PayKind, name: &str) -> Option<Self> {
        let name = one_line(name, MAX_NAME);
        (!name.is_empty()).then_some(Self {
            kind,
            name,
            source: None,
            variable: None,
        })
    }

    fn of(kind: PayKind, name: &'static str) -> Self {
        Self {
            kind,
            name: name.to_owned(),
            source: None,
            variable: None,
        }
    }

    /// A plan by its bare name ("max", "Plus"): "Max plan".
    pub fn plan(name: &str) -> Option<Self> {
        let room = MAX_NAME - " plan".len();
        let mut name: String = Self::new(PayKind::Plan, name)?
            .name
            .chars()
            .take(room)
            .collect();
        if let Some(first) = name.chars().next().filter(|c| c.is_lowercase()) {
            name.replace_range(..first.len_utf8(), &first.to_uppercase().to_string());
        }
        Self::new(PayKind::Plan, &format!("{name} plan"))
    }

    /// A plan, by all of its name.
    pub fn named_plan(name: &'static str) -> Self {
        Self::of(PayKind::Plan, name)
    }

    pub fn api_key() -> Self {
        Self::of(PayKind::Key, "API key")
    }

    /// Something other than a key that is charged like one.
    pub fn token() -> Self {
        Self::of(PayKind::Key, "Token")
    }

    pub fn balance(name: &'static str) -> Self {
        Self::of(PayKind::Balance, name)
    }

    pub fn free() -> Self {
        Self::of(PayKind::Free, "Free")
    }

    /// A model on the person's own computer.
    pub fn local() -> Self {
        Self::of(PayKind::Free, "Local")
    }

    /// The environment variable `name` holds it.
    pub fn from_shell(mut self, name: &str) -> Self {
        self.source = Some("From your shell".to_owned());
        self.variable = is_variable(name).then(|| name.to_owned());
        self
    }

    /// `agent` keeps it, since the person signed in to it with a key.
    pub fn saved_in(mut self, agent: &str) -> Self {
        self.source = Some(format!("Saved in {agent}"));
        self
    }

    pub fn is_free(&self) -> bool {
        self.kind == PayKind::Free
    }

    /// What stands over models that come together: what pays for those of
    /// them that cost something. `None` where that differs, or isn't known
    /// of one.
    pub fn shared<'a>(pays: impl IntoIterator<Item = Option<&'a Pay>>) -> Option<&'a Pay> {
        let pays: Vec<&Pay> = pays.into_iter().collect::<Option<_>>()?;
        let mut charged = pays.iter().filter(|pay| !pay.is_free());
        let Some(first) = charged.next() else {
            return pays.first().copied();
        };
        charged.all(|pay| pay == first).then_some(*first)
    }

    /// All there is to say of it, for a tooltip: "API key", "From your
    /// shell (OPENAI_API_KEY)".
    pub fn lines(&self) -> Vec<String> {
        let source = self.source.as_ref().map(|source| match &self.variable {
            Some(variable) => format!("{source} ({variable})"),
            None => source.clone(),
        });
        std::iter::once(self.name.clone()).chain(source).collect()
    }
}

impl ModelInfo {
    /// Its name under a heading that already says whom it comes from.
    pub fn short_name(&self) -> &str {
        self.group
            .as_deref()
            .and_then(|group| self.display_name.strip_prefix(group))
            .and_then(|rest| rest.trim_start().strip_prefix('/'))
            .map(str::trim)
            .filter(|rest| !rest.is_empty())
            .unwrap_or(&self.display_name)
    }

    /// `models` with those together that come from the same one: first
    /// those that don't say (they would stand under another's heading),
    /// then each group where its first one stood.
    pub fn grouped<'a>(models: impl IntoIterator<Item = &'a Self>) -> Vec<&'a Self> {
        let mut places = std::collections::HashMap::new();
        let mut all: Vec<(usize, &Self)> = Vec::new();
        for model in models {
            let next = places.len() + 1;
            let place = match model.group.as_deref() {
                Some(group) => *places.entry(group).or_insert(next),
                None => 0,
            };
            all.push((place, model));
        }
        all.sort_by_key(|(place, _)| *place);
        all.into_iter().map(|(_, model)| model).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_heading_says_what_pays_for_all_under_it() {
        let go = Pay::named_plan("Go plan");
        let key = Pay::api_key().from_shell("ANTHROPIC_API_KEY");
        let free = Pay::free();
        let shared = |pays: &[Option<&Pay>]| Pay::shared(pays.iter().copied()).cloned();
        assert_eq!(shared(&[Some(&go), Some(&go)]), Some(go.clone()));
        // The free ones say so themselves.
        assert_eq!(shared(&[Some(&free), Some(&key)]), Some(key.clone()));
        assert_eq!(shared(&[Some(&free), Some(&free)]), Some(free));
        assert_eq!(shared(&[Some(&go), Some(&key)]), None);
        assert_eq!(shared(&[Some(&go), None]), None);
        assert_eq!(shared(&[]), None);
    }

    #[test]
    fn models_stand_under_who_they_come_from() {
        let model = |name: &str, group: Option<&str>| ModelInfo {
            id: name.to_owned(),
            display_name: name.to_owned(),
            group: group.map(str::to_owned),
            ..Default::default()
        };
        let all = [
            model("OpenCode Go / GLM", Some("OpenCode Go")),
            model("Anthropic/Opus", Some("Anthropic")),
            model("Plain", None),
            model("OpenCode Go / Kimi / K3", Some("OpenCode Go")),
            model("Own", Some("Mine")),
        ];
        let grouped = ModelInfo::grouped(&all);
        let names: Vec<&str> = grouped.iter().map(|m| m.short_name()).collect();
        assert_eq!(names, ["Plain", "GLM", "Kimi / K3", "Opus", "Own"]);
        // What is picked stays the same.
        assert_eq!(grouped[1].id, "OpenCode Go / GLM");
        assert_eq!(model("A/", Some("A")).short_name(), "A/");
    }

    #[test]
    fn an_agents_words_become_one_short_line() {
        assert_eq!(Pay::plan("max").unwrap().name, "Max plan");
        assert_eq!(Pay::plan("Édu").unwrap().name, "Édu plan");
        assert_eq!(
            Pay::plan("a\u{202e}b\nc\u{1b}[0m").unwrap().name,
            "Abc0m plan"
        );
        assert_eq!(Pay::plan(" \n"), None);
        let long = Pay::plan(&"long ".repeat(50)).unwrap().name;
        assert!(
            long.chars().count() <= MAX_NAME && long.ends_with(" plan"),
            "{long}"
        );
        // What isn't a variable's name isn't said.
        let odd = Pay::api_key().from_shell("sk-ant-1");
        assert_eq!(odd.variable, None);
        assert_eq!(odd.lines(), ["API key", "From your shell"]);
        let named = Pay::api_key().from_shell("OPENAI_API_KEY");
        assert_eq!(named.lines()[1], "From your shell (OPENAI_API_KEY)");
    }

    #[test]
    fn a_kind_from_a_newer_engine_is_still_read() {
        let pay: Pay = serde_json::from_str(r#"{"kind":"gift","name":"Gift"}"#).unwrap();
        assert_eq!((pay.kind, &*pay.name), (PayKind::Other, "Gift"));
        // What another computer says is held to the same.
        let far = r#"{"kind":"key","name":"\n","source":"a\u202eb","variable":"sk-1"}"#;
        let far: Pay = serde_json::from_str(far).unwrap();
        assert_eq!(far.lines(), ["API key", "ab"]);
        let long = format!(r#"{{"kind":"plan","name":"{}"}}"#, "a".repeat(999));
        let long: Pay = serde_json::from_str(&long).unwrap();
        assert_eq!(long.name.len(), MAX_NAME);
        let own = Pay::api_key().from_shell("A_KEY");
        let again = serde_json::to_string(&own).unwrap();
        assert_eq!(serde_json::from_str::<Pay>(&again).unwrap(), own);
        let old: ModelInfo = serde_json::from_str(r#"{"id":"a","display_name":"A"}"#).unwrap();
        assert_eq!((old.pay, old.group), (None, None));
    }
}
