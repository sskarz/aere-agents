//! What each agent on this machine offers: models, modes, commands, and what is left of its plan.

use std::collections::BTreeMap;

use aere_wire::{
    AgentCommand, AgentCommands, Id, Limits, Meter, ONLY_ON_THE_HOST, OptionChoice, Options,
    PickOption, Usage, phone_may_pick,
};
use loft_protocol::{
    HarnessId, HarnessStatus, ModelInfo, PermissionMode, Request, SlashCommandInfo, Thread,
    ThreadId,
};
use serde_json::Value;

use crate::text::{agent_name, one_line};

pub(crate) const MODEL: &str = "model";
pub(crate) const MODE: &str = "mode";
pub(crate) const THINKING: &str = "thought_level";
/// What the agent uses when the person picked nothing.
const USUAL: &str = "default";

#[derive(Default)]
pub(crate) struct Agent {
    pub is_installed: bool,
    pub is_signed_out: bool,
    pub models: Vec<ModelInfo>,
    pub commands: Vec<SlashCommandInfo>,
    /// Plan name and allowances. `None`: it never said.
    pub limits: Option<(Option<String>, Vec<Limits>)>,
    /// It is being asked.
    pub is_coming: bool,
    pub limits_are_coming: bool,
}

impl Agent {
    pub fn take_status(&mut self, status: &HarnessStatus) {
        self.is_installed = status.installed;
        self.is_signed_out = status.auth.as_ref().is_some_and(|auth| !auth.signed_in);
    }

    /// `thread`: what stands picked in that chat. `None`: for the next new one. `usual`: the mode of one where nothing was picked.
    pub fn options(&self, thread: Option<&Thread>, usual: PermissionMode) -> Vec<PickOption> {
        let mut options = Vec::new();
        let picked = thread.and_then(|thread| thread.model.as_deref());
        let model = self.model(picked);
        if !self.models.is_empty() {
            let mut choices: Vec<_> = self
                .models
                .iter()
                .take(PickOption::MAX_CHOICES)
                .map(|model| OptionChoice {
                    line: model.description.as_deref().and_then(short),
                    ..choice(&model.id, &model.display_name)
                })
                .collect();
            let value = match (model, picked) {
                (Some(model), _) => model.id.clone(),
                (None, picked) => picked.unwrap_or(USUAL).to_owned(),
            };
            keep_current(&mut choices, &value);
            options.push(pick(MODEL, "Model", value, choices));
        }
        if let Some(model) = model.filter(|model| !model.efforts.is_empty()) {
            let mut choices: Vec<_> = model
                .efforts
                .iter()
                .map(|effort| choice(effort, &capital(effort)))
                .collect();
            let value = thread
                .and_then(|thread| thread.effort.clone())
                .or_else(|| model.default_effort.clone())
                .unwrap_or_else(|| USUAL.into());
            keep_current(&mut choices, &value);
            options.push(pick(THINKING, "Thinking", value, choices));
        }
        let modes = MODES.map(|(mode, name)| OptionChoice {
            only_there: never_asks(mode.unwrap_or(usual)).then_some(true),
            ..choice(&mode_word(mode), name)
        });
        let mode = mode_word(thread.and_then(|thread| thread.permission_mode));
        options.push(pick(MODE, "Permissions", mode, modes.to_vec()));
        options
    }

    fn model(&self, picked: Option<&str>) -> Option<&ModelInfo> {
        let Some(picked) = picked else {
            return self.models.iter().find(|model| model.is_default);
        };
        self.models
            .iter()
            .find(|model| model.id == picked || model.resolved_id.as_deref() == Some(picked))
    }

    /// Everything that is said about a chat's options, or a new chat's.
    pub fn wire_options(
        &self,
        kind: &HarnessId,
        thread: Option<(&Thread, Id)>,
        usual: PermissionMode,
    ) -> Options {
        Options {
            agent: kind.to_string(),
            chat: thread.map(|(_, id)| id),
            options: self.options(thread.map(|(thread, _)| thread), usual),
            is_coming: self.is_coming.then_some(true),
        }
    }

    pub fn wire_commands(&self, kind: &HarnessId, thread: Option<(&Thread, Id)>) -> AgentCommands {
        let of_chat = thread
            .map(|(thread, _)| &thread.command_info)
            .filter(|commands| !commands.is_empty());
        AgentCommands {
            agent: kind.to_string(),
            chat: thread.map(|(_, id)| id),
            commands: of_chat
                .unwrap_or(&self.commands)
                .iter()
                // What the desktop app does by itself says nothing to an agent.
                .filter(|command| !command.builtin && !command.name.is_empty())
                .take(AgentCommand::MAX)
                .map(|command| AgentCommand {
                    name: one_line(command.name.trim_start_matches('/'), 100),
                    line: one_line(&command.description, 160),
                    hint: Some(one_line(&command.argument_hint, 80))
                        .filter(|hint| !hint.is_empty()),
                    ..AgentCommand::default()
                })
                .collect(),
        }
    }

    /// `None`: nothing is known, and nobody is asking.
    pub fn wire_limits(&self, kind: &HarnessId) -> Option<Usage> {
        if self.limits.is_none() && !self.limits_are_coming && !self.is_signed_out {
            return None;
        }
        let (plan, limits) = self.limits.clone().unwrap_or_default();
        Some(Usage {
            agent: kind.to_string(),
            chat: None,
            full: None,
            plan,
            limits,
            is_coming: self.limits_are_coming.then_some(true),
            needs_sign_in: self.is_signed_out.then_some(true),
        })
    }
}

const MODES: [(Option<PermissionMode>, &str); 6] = [
    (None, "Default"),
    (Some(PermissionMode::ReadOnly), "Plan"),
    (Some(PermissionMode::AskAll), "Ask"),
    (Some(PermissionMode::AcceptEdits), "Accept edits"),
    (Some(PermissionMode::Auto), "Auto"),
    (Some(PermissionMode::FullAccess), "Full access"),
];

/// A phone doesn't get a chat into it.
pub(crate) fn never_asks(mode: PermissionMode) -> bool {
    mode == PermissionMode::FullAccess
}

pub(crate) fn mode_word(mode: Option<PermissionMode>) -> String {
    let word = mode.and_then(|mode| serde_json::to_value(mode).ok());
    match word {
        Some(Value::String(word)) => word,
        _ => USUAL.into(),
    }
}

fn choice(value: &str, name: &str) -> OptionChoice {
    OptionChoice {
        value: value.to_owned(),
        name: one_line(if name.is_empty() { value } else { name }, 100),
        line: None,
        group: None,
        only_there: None,
    }
}

fn pick(id: &str, name: &str, value: String, choices: Vec<OptionChoice>) -> PickOption {
    PickOption {
        id: id.into(),
        name: name.into(),
        kind: id.into(),
        value,
        choices,
    }
}

/// What it is on is never the one that isn't in the list.
fn keep_current(choices: &mut Vec<OptionChoice>, value: &str) {
    if !choices.iter().any(|choice| choice.value == value) {
        let name = if value == USUAL { "Default" } else { value };
        choices.insert(0, choice(value, name));
    }
}

fn capital(word: &str) -> String {
    let mut letters = word.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

fn short(text: &str) -> Option<String> {
    Some(one_line(text, 160)).filter(|text| !text.is_empty())
}

/// Why this can't be picked. A model that is gone only answers differently, but without the mode that the person picked an agent could do
/// more than they meant.
pub(crate) fn problem(
    picks: &BTreeMap<String, String>,
    offered: &[PickOption],
    agent: &HarnessId,
    is_phone: bool,
) -> Option<String> {
    for option in offered {
        let Some(value) = picks.get(&option.id) else {
            continue;
        };
        let is_offered = option.choices.iter().any(|choice| choice.value == *value);
        if !is_offered && option.kind == MODE {
            let name = agent_name(agent.as_str());
            return Some(format!(
                "{name} doesn\u{2019}t offer that mode any more. Pick again in a new chat."
            ));
        }
        if is_offered && is_phone && !phone_may_pick(value, option) {
            return Some(ONLY_ON_THE_HOST.into());
        }
    }
    None
}

/// `None`: nothing the engine could be told.
pub(crate) fn set(thread_id: &ThreadId, option: &str, value: &str) -> Option<Request> {
    let thread_id = thread_id.clone();
    let picked = (value != USUAL).then(|| value.to_owned());
    match option {
        MODEL => Some(Request::SetModel {
            thread_id,
            model: picked,
        }),
        THINKING => Some(Request::SetEffort {
            thread_id,
            effort: picked,
        }),
        MODE => {
            let mode = match picked {
                None => None,
                Some(word) => Some(serde_json::from_value(Value::String(word)).ok()?),
            };
            Some(Request::SetPermissionMode { thread_id, mode })
        }
        _ => None,
    }
}

/// An agent's own report about its plan, without the account it is for.
pub(crate) fn limits(kind: &HarnessId, info: &Value) -> (Option<String>, Vec<Limits>) {
    let list = |path: &str| info.pointer(path).and_then(Value::as_array);
    let mut plan = None;
    let mut all = Vec::new();
    let one = |id: &str, name: Option<String>, meters: Vec<Meter>| Limits {
        id: id.to_owned(),
        name,
        meters,
    };
    match kind.as_str() {
        HarnessId::CLAUDE => {
            plan = info.get("subscription_type").and_then(Value::as_str);
            let meters = list("/rate_limits/limits").into_iter().flatten();
            let meters = meters.enumerate().filter_map(|(n, limit)| {
                let used = limit.get("percent")?.as_f64()? / 100.0;
                let scope = limit.pointer("/scope/model/display_name");
                let mut name = match limit.get("group").and_then(Value::as_str) {
                    Some("session" | "five_hour") => "5-hour".to_owned(),
                    Some(group) => capital(&one_line(group, 40)),
                    None => "Limit".to_owned(),
                };
                if let Some(model) = scope.and_then(Value::as_str) {
                    name = format!("{name} \u{00B7} {}", one_line(model, 60));
                }
                let resets = limit.get("resets_at").and_then(Value::as_str);
                Some(meter(n.to_string(), name, used, resets.and_then(unix)))
            });
            all.push(one("plan", None, meters.collect()));
        }
        HarnessId::CODEX => {
            let meters = ["primary", "secondary"].iter().filter_map(|id| {
                let limit = info.pointer(&format!("/rateLimits/rateLimits/{id}"))?;
                let used = limit.get("usedPercent")?.as_f64()? / 100.0;
                let minutes = limit.get("windowDurationMins").and_then(Value::as_f64);
                let name = match minutes.map(|minutes| (minutes / 60.0).round() as i64) {
                    Some(168) => "Weekly".to_owned(),
                    Some(hours @ 1..) if hours % 24 == 0 => format!("{}-day", hours / 24),
                    Some(hours @ 1..) => format!("{hours}-hour"),
                    _ => "Limit".to_owned(),
                };
                let resets = limit.get("resetsAt").and_then(Value::as_f64);
                Some(meter((*id).to_owned(), name, used, resets))
            });
            all.push(one("plan", None, meters.collect()));
        }
        HarnessId::ANTIGRAVITY => {
            for (n, group) in list("/command/data/groups")
                .into_iter()
                .flatten()
                .enumerate()
            {
                let name = group.get("name").and_then(Value::as_str).and_then(short);
                let buckets = group.get("buckets").and_then(Value::as_array);
                let meters = buckets
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .filter_map(|(n, one)| {
                        if one.get("disabled").and_then(Value::as_bool) == Some(true) {
                            return None;
                        }
                        let left = one.get("remaining_fraction")?.as_f64()?;
                        let name = match one.get("window").and_then(Value::as_str) {
                            Some("5h") => "5-hour".to_owned(),
                            Some("weekly") => "Weekly".to_owned(),
                            _ => "Quota".to_owned(),
                        };
                        // One that nobody used yet says a time that moves along with the clock.
                        let resets = one.get("reset_time").and_then(Value::as_str);
                        let resets = resets.filter(|_| left < 1.0).and_then(unix);
                        Some(meter(n.to_string(), name, 1.0 - left, resets))
                    });
                all.push(one(&n.to_string(), name, meters.collect()));
            }
        }
        _ => {}
    }
    all.retain(|limits| !limits.meters.is_empty());
    let plan = plan.filter(|plan| !plan.contains('@')).and_then(short);
    (plan.map(|plan| capital(&plan)), all)
}

fn meter(id: String, name: String, used: f64, resets_at: Option<f64>) -> Meter {
    let used = used.clamp(0.0, 1.0);
    Meter {
        id,
        name,
        used: Some(used),
        text: None,
        // To the minute: some agents say another second each time.
        resets_at: resets_at.map(|at| (at / 60.0).round() * 60.0),
        is_reached: (used >= 1.0).then_some(true),
    }
}

fn unix(text: &str) -> Option<f64> {
    use time::format_description::well_known::Rfc3339;
    let at = time::OffsetDateTime::parse(text, &Rfc3339).ok()?;
    Some(at.unix_timestamp() as f64)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_plan_is_named_without_whose_it_is() {
        let claude = HarnessId(HarnessId::CLAUDE.into());
        let plan = |name: &str| limits(&claude, &json!({ "subscription_type": name })).0;
        assert_eq!(plan("max").as_deref(), Some("Max"));
        assert_eq!(plan("somebody@example.com's Organization"), None);
    }
}
