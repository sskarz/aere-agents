// Added for Aere Agents.
//! What an agent's helpers say and do, told in the conversation they help in.
//!
//! OpenCode (checked with 2.6.7 and 2.7.0) runs each helper in a session of
//! its own, in the background, and marks what comes from there with that
//! session (`MARK`). Unless it is asked otherwise it says so between the
//! parts of the main answer, and only until that is over. Asked to (`ASKS`)
//! it uses notifications of their own (`SAYS`), which also tell when a helper
//! begins and ends, however long after the answer.

use super::by_itself::Stop;
use super::{OpenStream, Out, ToolState, Translator, one_line, str_at, tool_body, tool_output};
use loft_harness::{HarnessEvent, ToolResult};
use loft_protocol::{HarnessId, ItemBody, ItemStatus, ToolKind};
use serde_json::{Value, json};

/// What a client offers, and the agent too, for `SAYS`.
const ASKS: &str = "opencode/child-session-updates";
pub(super) const SAYS: &str = "opencode/session/child_update";
const MARK: &str = "opencode/child-session";

/// What a call gives back whose work goes on (as the windows know it).
pub(super) const RECEIPT: &str = "Async agent launched";

/// A helper, by its session.
#[derive(Debug, Default)]
pub(super) struct Helper {
    /// The call that gave it its work.
    pub(super) step: Option<String>,
    pub(super) name: String,
    /// The session it works for: the agent's own, or another helper's.
    pub(super) parent: Option<String>,
    /// The agent said that it works. (One that waits for its own helper
    /// doesn't, until that ends.)
    pub(super) is_running: bool,
    /// It has to end (`by_itself`).
    pub(super) stop: Option<Stop>,
    /// The agent said something of it by `SAYS`, so its end will be told
    /// too. Of one from before it was last started it says nothing more.
    pub(super) is_told: bool,
    /// It is at work, and its end will be told: its step is open.
    pub(super) is_open: bool,
    /// A call that gives it more to do has begun and not ended.
    pub(super) gets_more: bool,
    /// How it ended before the call that gave it its work did.
    ended: Option<(ItemStatus, Option<String>)>,
    /// What it is saying now.
    pub(super) stream: Option<OpenStream>,
}

impl Helper {
    /// Whether the call `step` gave it its work.
    pub(super) fn is(&self, step: &str) -> bool {
        self.step.as_deref() == Some(step)
    }

    pub(super) fn works(&self) -> bool {
        self.is_open || self.is_running
    }
}

/// The session of the helper that `u` comes from; `None`: the agent itself.
pub(super) fn of(u: &Value) -> Option<String> {
    let mark = u.get("_meta")?.get(MARK)?;
    Some(str_at(mark, "id"))
}

/// The step's own title. OpenCode puts the helper's name before it, or in the
/// place of one it doesn't have. That name is what a model made up, and says
/// nothing of the step.
pub(super) fn title(u: &Value) -> Option<&str> {
    let title = u.get("title")?.as_str()?;
    let name = u.get("_meta").and_then(|meta| meta.get(MARK)?.get("title"));
    let own = match name.and_then(Value::as_str) {
        Some(name) if !name.is_empty() => match title.strip_prefix(name) {
            Some("") => "",
            Some(rest) => rest.strip_prefix(": ").unwrap_or(title),
            None => title,
        },
        _ => title,
    };
    (!own.is_empty()).then_some(own)
}

/// The session of the helper that this call left at work.
pub(super) fn begun_by(tool: &ToolState) -> Option<&str> {
    let is_helper = matches!(
        tool_body(tool, "", None),
        ItemBody::ToolCall {
            tool_kind: ToolKind::Subagent,
            ..
        }
    );
    let made = tool.raw_output.get("metadata")?;
    let at_work = made.get("status").and_then(Value::as_str) == Some("running");
    let session = made.get("sessionID")?.as_str()?;
    (is_helper && at_work && !session.is_empty()).then_some(session)
}

/// What a helper with this name is called where it is waited for.
pub(super) fn label(name: &str) -> String {
    match name {
        "" => "subagent".to_owned(),
        name => one_line(name, 120),
    }
}

impl Translator {
    /// Ask for its helpers' own notifications.
    pub(super) fn ask_of_helpers(&self, initialize: &mut Value) {
        if self.id == HarnessId::OPENCODE {
            initialize["clientCapabilities"]["_meta"] = json!({ ASKS: true });
        }
    }

    pub(super) fn hear_of_helpers(&mut self, capabilities: &Value) {
        let says = capabilities.get("_meta").and_then(|meta| meta.get(ASKS));
        self.tells_of_helpers =
            self.id == HarnessId::OPENCODE && says.and_then(Value::as_bool) == Some(true);
    }

    /// The call that gave this helper its work, once that is known.
    pub(super) fn step_of(&self, helper: &str) -> Option<String> {
        self.helpers.get(helper)?.step.clone()
    }

    /// Whether this helper is; empty: any of them.
    pub(super) fn is_at_work(&self, helper: &str) -> bool {
        match helper {
            "" => self.helpers.values().any(Helper::works),
            one => self.helpers.get(one).is_some_and(Helper::works),
        }
    }

    /// The helpers whose end is waited for.
    pub(super) fn helpers_at_work(&self) -> impl Iterator<Item = String> {
        let open = self.helpers.values().filter(|helper| helper.is_open);
        open.map(|helper| label(&helper.name))
    }

    /// This call begins: it may give a helper more to do.
    pub(super) fn may_go_on(&mut self, tool: &ToolState) {
        let session = tool.raw_input.get("sessionID").and_then(Value::as_str);
        if let Some(helper) = session.and_then(|session| self.helpers.get_mut(session)) {
            helper.ended = None;
            helper.gets_more = true;
        }
    }

    /// The call that was to give a helper more to do has failed.
    pub(super) fn gets_no_more(&mut self, tool: &ToolState) {
        let session = tool.raw_input.get("sessionID").and_then(Value::as_str);
        if let Some(helper) = session.and_then(|session| self.helpers.get_mut(session)) {
            helper.gets_more = false;
        }
    }

    /// The call `id` gave the helper `session` its work. Where its end will
    /// be told, that step stays open until then.
    pub(super) fn helper_begins(&mut self, id: &str, tool: &ToolState, session: &str) -> Vec<Out> {
        let helper = self.helpers.entry(session.to_owned()).or_default();
        let told = self.tells_of_helpers && helper.is_told;
        helper.gets_more = false;
        helper.name = str_at(&tool.raw_input, "description");
        let before = helper.step.replace(id.to_owned());
        let was_open = std::mem::replace(&mut helper.is_open, told);
        let ended = helper.ended.take();
        let mut out = Vec::new();
        // More to do while it was at work: that goes on under the newer one.
        if let Some(before) = before.filter(|_| was_open) {
            out.push(completed(before, ItemStatus::Completed, None));
        }
        out.push(Out::Event(HarnessEvent::ToolOutput {
            native_id: id.to_owned(),
            result: ToolResult {
                output: tool_output(tool, &self.cwd),
                ..ToolResult::default()
            },
        }));
        match ended {
            _ if !told => out.push(completed(id.to_owned(), ItemStatus::Completed, None)),
            Some((status, why)) => out.extend(self.helper_ends(session, status, why)),
            None => out.extend(self.sync_background_tasks()),
        }
        out
    }

    /// `SAYS`: what a helper does, as the agent itself would say it, or how
    /// it is.
    pub(super) fn on_helper(&mut self, p: &Value) -> Vec<Out> {
        let session = str_at(p, "childSessionId");
        if self.closing {
            return self.close_latecomer(session, p);
        }
        if self.replaying
            || session.is_empty()
            || self.session_id.as_deref() != p.get("rootSessionId").and_then(Value::as_str)
        {
            return vec![];
        }
        if let Some(update) = p.get("update") {
            // (One without the mark would pass for the agent's own.)
            return match of(update).as_deref() == Some(&*session) {
                true => self
                    .on_session_update(&json!({ "sessionId": self.session_id, "update": update })),
                false => vec![],
            };
        }
        let helper = self.helpers.entry(session.clone()).or_default();
        helper.is_told = true;
        if let Some(parent) = p.get("parentSessionId").and_then(Value::as_str) {
            helper.parent = Some(parent.to_owned());
        }
        match (p.get("status").and_then(Value::as_str), helper.stop) {
            (Some("created" | "running"), stop) => {
                helper.is_running = true;
                // Woken by the end of its own helper, maybe after it was asked.
                helper.stop = stop.map(|_| Stop::Waits);
            }
            (Some("completed" | "interrupted" | "failed"), stop) => {
                helper.is_running = false;
                helper.stop = stop.filter(|stop| *stop == Stop::Waits);
            }
            _ => {}
        }
        if self.helpers.get(&session).is_some_and(|h| h.is_running) {
            self.stop_newcomer(&session);
        }
        let mut out = self.helper_is(&session, p);
        out.extend(self.go_on_stopping());
        out
    }

    fn helper_is(&mut self, session: &str, p: &Value) -> Vec<Out> {
        let helper = self.helpers.entry(session.to_owned()).or_default();
        let status = match p.get("status").and_then(Value::as_str) {
            Some("running") => {
                helper.ended = None;
                let is_known = helper.is_open || helper.gets_more;
                let Some(step) = helper.step.clone().filter(|_| !is_known) else {
                    return vec![];
                };
                // Its own helper woke it, say.
                helper.is_open = true;
                let mut out = vec![Out::Event(HarnessEvent::ItemReopened { native_id: step })];
                out.extend(self.sync_background_tasks());
                return out;
            }
            Some("completed") => ItemStatus::Completed,
            Some("interrupted") => ItemStatus::Declined,
            Some("failed") => ItemStatus::Failed,
            _ => return vec![],
        };
        let why = p.pointer("/error/message").and_then(Value::as_str);
        self.helper_ends(session, status, why.map(str::to_owned))
    }

    pub(super) fn helper_ends(
        &mut self,
        session: &str,
        status: ItemStatus,
        why: Option<String>,
    ) -> Vec<Out> {
        let mut out = self.close_stream_of(Some(session));
        let its = |tool: &ToolState| tool.helper.as_deref() == Some(session);
        for id in std::mem::take(&mut self.tool_order) {
            let Some(tool) = self.tools.remove(&id) else {
                continue;
            };
            if !its(&tool) {
                self.tools.insert(id.clone(), tool);
                self.tool_order.push(id);
                continue;
            }
            if tool.done {
                continue; // it has said its last
            }
            self.retire(&id);
            if tool.started {
                let how = match (tool.refused, status) {
                    (true, _) => ItemStatus::Declined,
                    (_, ItemStatus::Completed) => ItemStatus::Completed,
                    _ => ItemStatus::Failed,
                };
                out.push(completed(id, how, None));
            }
        }
        let helper = self.helpers.entry(session.to_owned()).or_default();
        let was_open = helper.is_open;
        match helper.step.clone() {
            // What it ends is the work of that call, whose own end comes yet.
            Some(step) if helper.is_open && helper.gets_more => {
                helper.is_open = false;
                helper.ended = Some((status, why));
                out.push(completed(step, ItemStatus::Completed, None));
            }
            Some(step) if helper.is_open => {
                helper.is_open = false;
                out.push(completed(step, status, why));
            }
            _ => helper.ended = Some((status, why)),
        }
        // Nobody would hear the answers to what it asked.
        let is_over = self.active_prompt.is_none() && !self.autonomous_turn;
        let nobody = is_over && !self.is_at_work("");
        out.extend(self.cancel_those(|open| match open.helper.as_deref() {
            Some("") => nobody,
            helper => helper == Some(session),
        }));
        if was_open {
            self.goes_on_after(session);
        }
        out.extend(self.sync_background_tasks());
        out
    }
}

fn completed(native_id: String, status: ItemStatus, why: Option<String>) -> Out {
    Out::Event(HarnessEvent::ItemCompleted {
        native_id,
        body: None,
        tool_result: why.map(|output| ToolResult {
            output,
            is_error: true,
            images: Vec::new(),
        }),
        status,
    })
}

#[cfg(test)]
pub(super) mod tests;
