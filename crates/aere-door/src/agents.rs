// Changed for Aere Agents.
//! What each agent on this machine offers: models, modes, commands, and what is left of its plan.

use std::collections::BTreeMap;

use aere_wire::{
    AgentCommand, AgentCommands, DayTokens, Id, Limits, Meter, ModelPay, ModelTokens,
    ONLY_ON_THE_HOST, OptionChoice, Options, PickOption, Tokens, Usage, phone_may_pick,
};
use loft_protocol::{
    AccountState, ChatUse, HarnessId, HarnessStatus, ModeInfo, ModelInfo, Pay, PayKind,
    PermissionMode, Request, SlashCommandInfo, Thread, ThreadId, automatic_mode, dollars, mode_of,
    picked_mode,
};
use serde_json::Value;

use crate::engine::{Usual, UsualChange};
use crate::text::{agent_name, one_line};

pub(crate) const MODEL: &str = "model";
pub(crate) const MODE: &str = "mode";
pub(crate) const THINKING: &str = "thought_level";
/// What the agent uses when the person picked nothing.
pub(crate) const USUAL: &str = "default";
/// Before what isn't the agent's own word for a mode: agents have modes called "default" and "auto" too.
const OURS: &str = "aere.";
/// What the agent has by itself, by the person's settings for it.
pub(crate) const OWN: &str = "aere.own";
const MAX_MODELS: usize = 20;
const MAX_DAYS: usize = 31;

#[derive(Default)]
pub(crate) struct Agent {
    pub is_installed: bool,
    pub is_signed_out: bool,
    /// Of one that keeps its own key, while a phone has the settings open.
    pub sign_in: Option<AccountState>,
    pub models: Vec<ModelInfo>,
    /// Chats that something else pays for than those models say.
    pub pays: BTreeMap<ThreadId, Option<Pay>>,
    /// Which question for its models was answered last: a late answer is
    /// older than what is known.
    pub answered: u64,
    /// Those it was last heard to offer. A chat may have others.
    pub modes: Vec<ModeInfo>,
    pub commands: Vec<SlashCommandInfo>,
    /// Plan name and allowances. `None`: it never said.
    pub limits: Option<(Option<String>, Vec<Limits>)>,
    /// What its account used on the last days.
    pub days: Vec<DayTokens>,
    /// It is being asked.
    pub is_coming: bool,
    pub limits_are_coming: bool,
    /// It would say its limits of an account that nobody is signed in to.
    pub needs_account: bool,
}

impl Agent {
    pub fn take_status(&mut self, status: &HarnessStatus) {
        self.is_installed = status.installed;
        self.is_signed_out = status.auth.as_ref().is_some_and(|auth| !auth.signed_in);
    }

    /// `thread`: what stands picked in that chat. `None`: for the next new one. `usual`: what new ones begin with ([`crate::Engine`]).
    pub fn options(
        &self,
        kind: &HarnessId,
        thread: Option<&Thread>,
        usual: &Usual,
    ) -> Vec<PickOption> {
        let mut options = self.model_and_thinking(thread, usual);
        options.push(self.mode(kind, thread, usual.mode));
        options
    }

    fn model_and_thinking(&self, thread: Option<&Thread>, usual: &Usual) -> Vec<PickOption> {
        let mut options = Vec::new();
        let picked = match thread {
            Some(thread) => thread.model.as_deref(),
            None => usual.model.as_deref(),
        };
        let model = self.model(picked);
        if !self.models.is_empty() {
            let mut choices = models(&self.models);
            let value = match (model, picked) {
                (Some(model), _) => model.id.clone(),
                (None, picked) => picked.unwrap_or(USUAL).to_owned(),
            };
            keep_current(&mut choices, &value);
            if let Some(pay) = thread.and_then(|thread| self.pays.get(&thread.id)) {
                for choice in &mut choices {
                    choice.pay = pay.as_ref().and_then(model_pay);
                }
            }
            options.push(pick(MODEL, "Model", value, choices));
        }
        if let Some(model) = model.filter(|model| !model.efforts.is_empty()) {
            let mut choices: Vec<_> = model
                .efforts
                .iter()
                .map(|effort| choice(effort, &capital(effort)))
                .collect();
            // (What is usual may be for another model.)
            let is_its = |effort: &String| model.efforts.contains(effort);
            let picked = match thread {
                Some(thread) => thread.effort.clone(),
                None => usual.effort.clone().filter(is_its),
            };
            let value = picked
                .or_else(|| model.default_effort.clone())
                .unwrap_or_else(|| USUAL.into());
            keep_current(&mut choices, &value);
            options.push(pick(THINKING, "Thinking", value, choices));
        }
        options
    }

    /// The same for the settings: how new chats begin, and whether the mode is left to the agent. Of its modes those that a setting can
    /// say, which is how much one allows.
    pub fn usual_options(&self, kind: &HarnessId, usual: &Usual) -> (Vec<PickOption>, bool) {
        let mut options = self.model_and_thinking(None, usual);
        let mut mode = self.mode(kind, None, usual.mode);
        if let Some(usual) = mode.usual.take() {
            mode.value = usual;
        }
        let is_left = mode.value == OWN;
        mode.choices.retain(|choice| {
            choice.value != OWN
                && (choice.value == mode.value || self.level(&choice.value).is_some())
        });
        if !mode.choices.is_empty() {
            options.push(mode);
        }
        (options, is_left)
    }

    /// How much the mode that `value` stands for allows, if the setting that says so leads back to it.
    fn level(&self, value: &str) -> Option<PermissionMode> {
        let modes = &self.modes;
        let mode = modes.iter().find(|mode| mode_value(mode) == value)?;
        let level = mode.level.filter(|_| !mode.at_least);
        let back = picked_mode(modes, level, None);
        level.filter(|_| back.is_some_and(|back| std::ptr::eq(back, mode)))
    }

    /// `value`: one of the choices there. `None`: that can't be a setting.
    pub fn usual_change(&self, option: &str, value: &str) -> Option<UsualChange> {
        Some(match option {
            MODEL => {
                // The agent's own default stays that when it is another one some day.
                let is_default = self.model(Some(value)).is_some_and(|it| it.is_default);
                let picked = (value != USUAL && !is_default).then(|| value.to_owned());
                UsualChange::Model(picked)
            }
            THINKING => UsualChange::Effort((value != USUAL).then(|| value.to_owned())),
            MODE => {
                // What it is on, where the agent has no mode for that.
                let named = || serde_json::from_value(value.strip_prefix(OURS)?.into()).ok();
                UsualChange::Mode(Some(self.level(value).or_else(named)?))
            }
            _ => return None,
        })
    }

    /// Whether `model` has no such amount of thinking. (One that isn't known may.)
    pub fn lacks_effort(&self, model: Option<&str>, effort: &str) -> bool {
        let model = self.model(model);
        model.is_some_and(|model| !model.efforts.iter().any(|one| one == effort))
    }

    /// What the agent has by itself, and the modes it says it has. A phone gets a chat into those that are known to ask, of an agent
    /// that was seen to, and into what new chats begin with.
    fn mode(
        &self,
        kind: &HarnessId,
        thread: Option<&Thread>,
        usual: Option<PermissionMode>,
    ) -> PickOption {
        let of_chat = thread
            .and_then(|thread| thread.harness_sessions.get(thread.harness.as_str()))
            .map(|session| &session.modes)
            .filter(|modes| !modes.is_empty());
        let modes = of_chat.unwrap_or(&self.modes);
        let is_automatic = usual == Some(PermissionMode::Auto);
        // An agent that has no automatic mode stays as it is.
        let begins_as_it_is = usual.is_none()
            || is_automatic
                && automatic_mode(modes).is_none()
                && !(modes.is_empty() && thread.is_some());
        let (level, id) = match thread {
            Some(thread) => mode_of(thread, modes),
            None if begins_as_it_is => (None, None),
            None => {
                let automatic = automatic_mode(modes).filter(|_| is_automatic);
                let level = automatic.map_or(usual, |mode| mode.level);
                (level, automatic.and_then(|mode| mode.id.as_deref()))
            }
        };
        let picked = picked_mode(modes, level, id);
        let value = match (picked, level, id) {
            (Some(mode), ..) => mode_value(mode),
            (None, Some(_), Some(id)) => id.to_owned(),
            (None, Some(level), None) => level_value(level),
            (None, None, _) => OWN.into(),
        };
        let mut choices = vec![OptionChoice {
            only_there: (!begins_as_it_is).then_some(true),
            ..choice(OWN, "Default")
        }];
        choices.extend(
            modes
                .iter()
                // One that says it is another.
                .filter(|mode| !mode.id.as_deref().is_some_and(|id| id.starts_with(OURS)))
                .take(PickOption::MAX_CHOICES)
                .map(|mode| mode_choice(kind, mode)),
        );
        // What it is on is never the one that isn't in the list.
        let mut keep = |value: &str, level: Option<PermissionMode>| {
            if choices.iter().any(|choice| choice.value == value) {
                return;
            }
            let asks = kind.is_seen_to_ask()
                && level.is_some_and(|level| level < PermissionMode::FullAccess);
            let name = level.map(level_name).unwrap_or(value);
            choices.push(OptionChoice {
                only_there: (!asks).then_some(true),
                ..choice(value, name)
            });
        };
        keep(&value, level.filter(|_| id.is_none()));
        if thread.is_some() || usual != Some(PermissionMode::FullAccess) {
            return pick(MODE, "Permissions", value, choices);
        }
        // One that a phone begins asks first, unless its person picks the usual one.
        let asks = Some(PermissionMode::AskAll);
        let first = picked_mode(modes, asks, None);
        let first = first.map_or_else(|| level_value(PermissionMode::AskAll), mode_value);
        keep(&first, asks);
        PickOption {
            usual: Some(value),
            ..pick(MODE, "Permissions", first, choices)
        }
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
        usual: &Usual,
    ) -> Options {
        Options {
            agent: kind.to_string(),
            chat: thread.map(|(_, id)| id),
            options: self.options(kind, thread.map(|(thread, _)| thread), usual),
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
            plan,
            limits,
            is_coming: self.limits_are_coming.then_some(true),
            needs_sign_in: (self.is_signed_out || self.needs_account).then_some(true),
            ..Usage::default()
        })
    }

    /// How `full` a chat is and what it `used`, as far as its agent said it.
    pub fn wire_use(
        &self,
        kind: &HarnessId,
        chat: Id,
        full: Option<f64>,
        used: ChatUse<'_>,
    ) -> Usage {
        let price = used.cost_usd.map(dollars);
        let (at_rates, spent) = match used.at_rates {
            true => (price, None),
            false => (None, price),
        };
        Usage {
            agent: kind.to_string(),
            chat: Some(chat),
            // In hundredths: it needn't be said again for each word.
            full: full.map(|full| (full * 100.0).round() / 100.0),
            reply: used.reply.map(tokens),
            whole: used.whole.map(tokens),
            spent,
            at_rates,
            days: (!self.days.is_empty()).then(|| self.days.clone()),
            ..Usage::default()
        }
    }
}

/// A phone reads no greater number.
fn count(tokens: u64) -> i64 {
    i64::try_from(tokens).unwrap_or(i64::MAX)
}

fn tokens(said: &loft_protocol::Tokens) -> Tokens {
    let models = said
        .models
        .iter()
        .take(MAX_MODELS)
        .map(|model| ModelTokens {
            name: one_line(&model.name, 100),
            total: count(model.total),
        });
    Tokens {
        total: count(said.total),
        cache_read: said.cache_read.map(count),
        cache_write: said.cache_write.map(count),
        new_input: said.new_input.map(count),
        input: said.input.map(count),
        answer: said.answer.map(count),
        thinking: said.thinking.map(count),
        models: (!said.models.is_empty()).then(|| models.collect()),
    }
}

/// What the account used on its last days, from the same report as [`limits`].
pub(crate) fn days(info: &Value) -> Vec<DayTokens> {
    let days = loft_protocol::DayTokens::in_report(info).into_iter();
    let days = days.take(MAX_DAYS).map(|day| DayTokens {
        date: one_line(&day.date, 10),
        tokens: count(day.tokens),
    });
    days.collect()
}

/// One that nobody knows may never ask: a phone doesn't get a chat into it.
fn is_sure_to_ask(mode: &ModeInfo) -> bool {
    let level = mode.level.filter(|_| !mode.at_least);
    level.is_some_and(|level| level < PermissionMode::FullAccess)
}

/// In the groups the agent has them in.
pub(crate) fn models(models: &[ModelInfo]) -> Vec<OptionChoice> {
    ModelInfo::grouped(models)
        .into_iter()
        .take(PickOption::MAX_CHOICES)
        .map(|model| OptionChoice {
            line: model.description.as_deref().and_then(short),
            group: model.group.as_deref().map(|group| one_line(group, 100)),
            pay: model.pay.as_ref().and_then(model_pay),
            ..choice(&model.id, model.short_name())
        })
        .collect()
}

fn mode_choice(kind: &HarnessId, mode: &ModeInfo) -> OptionChoice {
    OptionChoice {
        line: mode.description.as_deref().and_then(short),
        only_there: (!(kind.is_seen_to_ask() && is_sure_to_ask(mode))).then_some(true),
        ..choice(&mode_value(mode), &mode.shown_name())
    }
}

fn mode_value(mode: &ModeInfo) -> String {
    match (&mode.id, mode.level) {
        (Some(id), _) => id.clone(),
        (None, Some(level)) => level_value(level),
        (None, None) => OWN.into(),
    }
}

/// Of a mode that was picked by how much it allows.
pub(crate) fn level_value(level: PermissionMode) -> String {
    let word = match serde_json::to_value(level) {
        Ok(Value::String(word)) => word,
        _ => String::new(),
    };
    format!("{OURS}{word}")
}

/// Where the agent has no mode, and so no name, for it.
fn level_name(level: PermissionMode) -> &'static str {
    match level {
        PermissionMode::ReadOnly => "Plan",
        PermissionMode::AskAll => "Manual",
        PermissionMode::AcceptEdits => "Accept edits",
        PermissionMode::Auto => "Auto",
        PermissionMode::FullAccess => "Full access",
    }
}

pub(crate) fn choice(value: &str, name: &str) -> OptionChoice {
    OptionChoice {
        value: value.to_owned(),
        name: one_line(if name.is_empty() { value } else { name }, 100),
        line: None,
        group: None,
        only_there: None,
        pay: None,
    }
}

/// `None`: a kind this version has no word for.
fn model_pay(pay: &Pay) -> Option<ModelPay> {
    let kind = match pay.kind {
        PayKind::Plan => "plan",
        PayKind::Key => "key",
        PayKind::Balance => "balance",
        PayKind::Free => "free",
        PayKind::Other => return None,
    };
    Some(ModelPay {
        kind: kind.into(),
        name: one_line(&pay.name, 100),
        source: pay.source.as_deref().map(|source| one_line(source, 100)),
    })
}

fn pick(id: &str, name: &str, value: String, choices: Vec<OptionChoice>) -> PickOption {
    PickOption {
        id: id.into(),
        name: name.into(),
        kind: id.into(),
        value,
        choices,
        usual: None,
        is_boolean: None,
        line: None,
    }
}

/// What it is on is never the one that isn't in the list.
pub(crate) fn keep_current(choices: &mut Vec<OptionChoice>, value: &str) {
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

/// Who picks: a phone's person has to have been warned of what never asks ([`aere_wire::ChatSetup::is_sure`]).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Picker {
    pub is_phone: bool,
    pub is_sure: bool,
}

impl Picker {
    pub fn may(self, value: &str, option: &PickOption) -> bool {
        !self.is_phone || phone_may_pick(value, option, self.is_sure)
    }
}

/// Why this can't be picked. A model that is gone only answers differently, but without the mode that the person picked an agent could do
/// more than they meant.
pub(crate) fn problem(
    picks: &BTreeMap<String, String>,
    offered: &[PickOption],
    agent: &HarnessId,
    picker: Picker,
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
        if is_offered && !picker.may(value, option) {
            return Some(ONLY_ON_THE_HOST.into());
        }
    }
    None
}

/// `None`: nothing the engine could be told.
pub(crate) fn set(thread: &Thread, option: &str, value: &str) -> Option<Request> {
    let thread_id = thread.id.clone();
    let picked = (value != USUAL).then(|| value.to_owned());
    match option {
        MODEL => Some(Request::SetModel {
            thread_id,
            model: picked,
            agent: Some(thread.harness.clone()),
        }),
        THINKING => Some(Request::SetEffort {
            thread_id,
            effort: picked,
            agent: Some(thread.harness.clone()),
        }),
        MODE => {
            let (mode, id) = match value.strip_prefix(OURS) {
                _ if value == OWN => (None, None),
                Some(level) => (Some(serde_json::from_value(level.into()).ok()?), None),
                // How much it allows is what the agent's list says there.
                None => (None, Some(value.to_owned())),
            };
            Some(Request::SetPermissionMode {
                thread_id,
                mode,
                id,
                // The one whose modes were looked at.
                agent: Some(thread.harness.clone()),
            })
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
        HarnessId::OPENCODE => {
            let go = aere_limits::opencode::go_plan(info).into_iter();
            let meters = go.flat_map(|plan| plan.windows).map(|window| {
                #[allow(clippy::cast_precision_loss)]
                let resets = window.resets_at_ms.map(|at| at as f64 / 1000.0);
                let name = window.name.to_owned();
                let mut meter = meter(window.id.to_owned(), name, window.used / 100.0, resets);
                meter.is_reached = window.is_reached.then_some(true);
                meter
            });
            let name = Some("Go plan".to_owned());
            all.push(one(aere_limits::opencode::GO, name, meters.collect()));
        }
        _ => {}
    }
    all.retain(|limits| !limits.meters.is_empty());
    let plan = plan.filter(|plan| !plan.contains('@')).and_then(short);
    (plan.map(|plan| capital(&plan)), all)
}

/// OpenCode says how much of its Go plan is used only of its own account.
pub(crate) fn needs_account(info: &Value) -> bool {
    aere_limits::opencode::go_plan(info).is_some_and(|plan| plan.needs_account)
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

    #[test]
    fn opencode_says_its_go_plan_or_that_nobody_is_signed_in() {
        let opencode = HarnessId(HarnessId::OPENCODE.into());
        let go = json!({ "go": {
            "rolling": { "percent": 87.5, "limited": true, "resetsAt": 1_798_588_633_000_i64 },
            "weekly": { "percent": 12, "limited": false, "resetsAt": 1_798_865_833_000_i64 },
        } });
        let with = |data: &Value| {
            let info = aere_limits::opencode::report(data, true);
            let agent = Agent {
                limits: Some(limits(&opencode, &info)),
                needs_account: needs_account(&info),
                ..Agent::default()
            };
            serde_json::to_value(agent.wire_limits(&opencode)).expect("usage")
        };
        let meter = |id: &str, name: &str, used: f64, at: f64| json!({ "id": id, "name": name, "used": used, "resetsAt": at });
        let mut short = meter("rolling", "5-hour", 0.875, 1_798_588_620.0);
        short["isReached"] = json!(true);
        let week = meter("weekly", "Weekly", 0.12, 1_798_865_820.0);
        let limits = json!([{ "id": "opencode-go", "name": "Go plan", "meters": [short, week] }]);
        assert_eq!(with(&go), json!({ "agent": "opencode", "limits": limits }));
        let nobody = json!({ "agent": "opencode", "limits": [], "needsSignIn": true });
        assert_eq!(with(&Value::Null), nobody);
        // An account without the plan.
        assert_eq!(
            with(&json!({})),
            json!({ "agent": "opencode", "limits": [] })
        );
    }

    /// Every mode is one the agent said it has, by its own name, and the one a chat is in is always there.
    #[test]
    fn modes_are_the_agents_own() {
        use PermissionMode::*;
        let mode = |id: &str, level, at_least| ModeInfo {
            id: Some(id.into()),
            name: id.to_uppercase(),
            level,
            at_least,
            ..ModeInfo::default()
        };
        let claude = vec![
            mode("default", Some(AskAll), false),
            mode("auto", Some(Auto), false),
            mode("aere.own", Some(AskAll), false),
        ];
        let opencode = vec![
            mode("build", Some(AskAll), true),
            mode("plan", Some(ReadOnly), false),
        ];
        let mut thread = crate::tests::fake::thread("t", "p");
        let shown_of = |kind: &str, modes: &[ModeInfo], thread: Option<&Thread>, usual| {
            let agent = Agent {
                modes: modes.to_vec(),
                ..Agent::default()
            };
            let mode = agent
                .options(
                    &HarnessId(kind.into()),
                    thread,
                    &Usual {
                        mode: usual,
                        ..Usual::default()
                    },
                )
                .pop()
                .expect("the modes");
            let choices = mode.choices.iter().map(|choice| {
                let only = if choice.only_there.is_some() { "!" } else { "" };
                format!("{only}{}={}", choice.value, choice.name)
            });
            (mode.value, choices.collect::<Vec<_>>().join(" "))
        };
        let shown = |modes: &[ModeInfo], thread: Option<&Thread>, usual| {
            shown_of(HarnessId::CLAUDE, modes, thread, usual)
        };
        let is = |value: &str, choices: &str| (value.to_owned(), choices.to_owned());
        let all = "default=DEFAULT auto=AUTO";
        for (modes, usual, want) in [
            (
                &claude,
                Some(Auto),
                is("auto", &format!("!aere.own=Default {all}")),
            ),
            (
                &claude,
                None,
                is("aere.own", &format!("aere.own=Default {all}")),
            ),
            (
                &claude,
                Some(ReadOnly),
                is(
                    "aere.read-only",
                    &format!("!aere.own=Default {all} aere.read-only=Plan"),
                ),
            ),
            (
                &claude,
                Some(FullAccess),
                is(
                    // Its usual one, but a phone's begins in one that asks.
                    "default",
                    &format!("!aere.own=Default {all} !aere.full-access=Full access"),
                ),
            ),
            // It has no automatic one.
            (
                &opencode,
                Some(Auto),
                is("aere.own", "aere.own=Default !build=BUILD plan=PLAN"),
            ),
            (&Vec::new(), Some(Auto), is("aere.own", "aere.own=Default")),
        ] {
            assert_eq!(shown(modes, None, usual), want);
        }
        // The same names, but nobody has seen whether these ask.
        for kind in [HarnessId::ANTIGRAVITY, HarnessId::COPILOT] {
            let none = "!default=DEFAULT !auto=AUTO";
            assert_eq!(
                shown_of(kind, &claude, None, Some(ReadOnly)),
                is(
                    "aere.read-only",
                    &format!("!aere.own=Default {none} !aere.read-only=Plan")
                )
            );
            assert_eq!(
                shown_of(kind, &claude, None, None),
                is("aere.own", &format!("aere.own=Default {none}"))
            );
        }
        // Its list isn't known: going back to what the person's settings for it say may be more than new chats begin with.
        thread.permission_mode = Some(ReadOnly);
        let of = |thread: &Thread, modes: &[ModeInfo]| shown(modes, Some(thread), Some(Auto));
        assert_eq!(
            of(&thread, &[]),
            is("aere.read-only", "!aere.own=Default aere.read-only=Plan")
        );
        // One that is gone from the list.
        thread.mode_id = Some("old".into());
        let old = format!("!aere.own=Default {all} !old=old");
        assert_eq!(of(&thread, &claude), is("old", &old));
        // A conversation has its own.
        let own = thread.harness_sessions.entry("claude".into()).or_default();
        own.modes = opencode;
        thread.mode_id = Some("build".into());
        let build = "aere.own=Default !build=BUILD plan=PLAN";
        assert_eq!(of(&thread, &claude), is("build", build));
    }
}
