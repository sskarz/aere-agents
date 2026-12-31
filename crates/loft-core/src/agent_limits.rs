// Changed for Aere Agents.
//! What an agent may do with what it may ask for (`agent_role`), given its
//! thread's permission mode.
//!
//! The daemon's own tools (its MCP server) can run without a question in
//! every permission mode (Claude Code and Codex are told so, the others once
//! the person picked "Always allow"), so they must never give an agent more
//! than its thread's permission mode already does.
//! Otherwise an agent in a read-only or asking thread (say, one a web page
//! talked into it) could start a full-access thread and run anything without
//! the person seeing a prompt.
//!
//! - A thread or automation an agent starts, or a thread it writes to, runs
//!   with no more than the caller's mode.
//! - Other threads are read only within the caller's project, plus threads
//!   it spawned or was started from, plus threads the person named in a
//!   message of theirs in it (the composer's `@`, `loft_protocol::thread_ref`).
//!   This holds in every mode: full access is about the caller's own work.
//! - Whatever deletes, or lasts beyond the turn (automations), is asked about
//!   in the thread first ([`Core::ask_agent`]). Full access isn't asked.

use crate::{Core, CoreResult};
use loft_protocol::{
    Automation, DecisionKind, ErrorBody, ErrorCode, HarnessId, ItemBody, PermissionMode, Thread,
    ThreadId, Writer, unseen,
};
use std::collections::HashSet;
use std::sync::Arc;

/// How much a mode lets an agent do without asking, in order.
pub(crate) fn rank(mode: PermissionMode) -> u8 {
    match mode {
        PermissionMode::ReadOnly => 0,
        PermissionMode::AskAll => 1,
        PermissionMode::AcceptEdits => 2,
        PermissionMode::Auto => 3,
        PermissionMode::FullAccess => 4,
    }
}

/// What a thread's mode counts as. One left to the agent itself (`None`)
/// counts as asking, whatever the agent's own settings say.
pub(crate) fn thread_level(mode: Option<PermissionMode>) -> PermissionMode {
    mode.unwrap_or(PermissionMode::AskAll)
}

/// How much a thread's agent may do at most: everything, in a mode of its own
/// nobody knows, or as it works by itself. Also where it is left to the agent
/// which one that is, and it hasn't said yet.
pub(crate) fn thread_reach(thread: &Thread) -> PermissionMode {
    let is_unsaid = thread.mode_open && thread.native_session_id.is_none();
    thread
        .permission_mode
        .filter(|_| !thread.mode_unsure && !is_unsaid)
        .unwrap_or(PermissionMode::FullAccess)
}

/// Thread `me`'s agent as the one that writes a message.
pub(crate) fn writer(me: &Thread) -> Writer {
    Writer {
        agent: me.harness.clone(),
        mode: me.permission_mode,
        mode_id: me.mode_id.clone(),
    }
}

/// Whether thread `to`'s agent may do more than the one that writes to it.
/// Two of the same agent in the same mode may do the same.
pub(crate) fn has_more(to: &Thread, by: &Writer) -> bool {
    writer(to) != *by && rank(thread_reach(to)) > rank(thread_level(by.mode))
}

/// The one of `writers` that may do the least: what several wrote goes as one
/// message only where each of them may write.
pub(crate) fn lowest<'a>(writers: impl Iterator<Item = &'a Writer>) -> Option<Writer> {
    writers
        .min_by_key(|by| rank(thread_level(by.mode)))
        .cloned()
}

pub(crate) fn label(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::ReadOnly => "read-only",
        PermissionMode::AskAll => "ask-all",
        PermissionMode::AcceptEdits => "accept-edits",
        PermissionMode::Auto => "auto",
        PermissionMode::FullAccess => "full-access",
    }
}

pub(crate) fn refused(message: String) -> ErrorBody {
    ErrorBody::new(ErrorCode::Forbidden, message)
}

impl Core {
    /// The person's model, mode and effort for `harness` when it goes on with
    /// a thread. The one place for it: they are the agent's, whichever thread
    /// it is. Only a model picked for that agent in the thread's project
    /// comes before.
    pub(crate) fn defaults_for(
        &self,
        thread: &Thread,
        harness: &HarnessId,
    ) -> (Option<String>, Option<PermissionMode>, Option<String>) {
        let (model, mode, effort) = crate::thread_defaults(&self.config(), harness);
        let projects = self.projects_model(thread, harness);
        let effective_model = projects.unwrap_or(model);
        let effective_effort = if let Some(seat) = crate::project_models::seat(thread) {
            self.project(&thread.project_id).ok().and_then(|project| {
                self.effort_in(&project.defaults, seat, harness, effective_model.as_deref())
            })
        } else {
            effort
        };
        (effective_model, mode, effective_effort)
    }

    /// The mode `harness` runs with when `mode` is unset: the user's
    /// default for it, else asking.
    pub(crate) fn mode_or_default(
        &self,
        harness: &HarnessId,
        mode: Option<PermissionMode>,
    ) -> PermissionMode {
        thread_level(mode.or_else(|| self.default_mode(harness)))
    }

    /// The user's own setting for what a new thread of `harness` begins with.
    /// `None`: as the agent is by itself.
    pub fn default_mode(&self, harness: &HarnessId) -> Option<PermissionMode> {
        crate::thread_defaults(&self.config(), harness).1
    }

    /// The mode thread `id`'s agent runs with.
    pub(crate) fn caller_mode(&self, id: &ThreadId) -> CoreResult<(Thread, PermissionMode)> {
        let thread = self
            .with_store(|s| s.thread(id))?
            .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "thread not found"))?;
        let mode = thread_level(thread.permission_mode);
        Ok((thread, mode))
    }

    /// Refuse a thread (or automation run) with mode `wanted` started by
    /// thread `from`'s agent, if `wanted` is more than the caller has.
    pub(crate) fn check_agent_grants(
        &self,
        from: &ThreadId,
        wanted: PermissionMode,
        what: &str,
    ) -> CoreResult<()> {
        let (_, have) = self.caller_mode(from)?;
        if rank(wanted) > rank(have) {
            return Err(refused(format!(
                "this thread is {}, so {what} can't be {}: an agent can't give more \
                 permissions than it has. Ask the user to start it, or to change this \
                 thread's permissions.",
                label(have),
                label(wanted)
            )));
        }
        Ok(())
    }

    /// Refuse what thread `from`'s agent would have `other` do if that may do
    /// more than it.
    pub(crate) fn check_agent_reaches(
        &self,
        from: &ThreadId,
        other: &Thread,
        what: &str,
    ) -> CoreResult<()> {
        let (caller, _) = self.caller_mode(from)?;
        if !has_more(other, &writer(&caller)) {
            return Ok(());
        }
        self.check_agent_grants(from, thread_reach(other), what)
    }

    /// Which other threads thread `from`'s agent may read.
    pub(crate) fn agent_reads(&self, from: &ThreadId) -> CoreResult<Readable> {
        let mut readable = self.reads_unnamed(from)?;
        readable.named = self.named_in(from)?;
        Ok(readable)
    }

    /// The same, but for those the person named.
    fn reads_unnamed(&self, from: &ThreadId) -> CoreResult<Readable> {
        let (caller, _) = self.caller_mode(from)?;
        let project = self.with_store(|s| s.project(&caller.project_id))?;
        Ok(Readable {
            in_project: project.is_some_and(|p| !self.is_chats(&p)),
            caller,
            named: HashSet::new(),
        })
    }

    /// The threads the person named in thread `id`. Only their own messages
    /// count: an agent's text naming a thread grants nothing, nor does what
    /// one agent sends another (`thread_ref::without_ids`).
    fn named_in(&self, id: &ThreadId) -> CoreResult<HashSet<ThreadId>> {
        Ok(self
            .with_store(|s| s.items(id))?
            .iter()
            .filter_map(|i| match &i.body {
                ItemBody::UserMessage {
                    text, from: None, ..
                } => Some(text),
                _ => None,
            })
            .flat_map(|t| loft_protocol::thread_ref::ids(t))
            .collect())
    }

    /// Refuse thread `target` to thread `from`'s agent if it may not read it.
    pub(crate) fn check_agent_reads(&self, from: &ThreadId, target: &ThreadId) -> CoreResult<()> {
        if let Some(target) = self.with_store(|s| s.thread(target))?
            // The whole conversation is read only if nothing else allows it:
            // agents ask this every second while they wait for a thread.
            && (self.reads_unnamed(from)?.allows(&target)
                || self.named_in(from)?.contains(&target.id))
        {
            return Ok(());
        }
        // Not said apart from a thread that doesn't exist.
        Err(ErrorBody::new(
            ErrorCode::NotFound,
            "thread not found among those this thread may read: threads in its own \
             project, ones it started or was started from, and ones the user mentioned \
             to it with @",
        ))
    }

    /// Ask the person in thread `from` whether its agent may do `title`
    /// (something that deletes or lasts beyond the turn). Full access isn't
    /// asked. Resolves once they answer; an error if they declined, or the
    /// turn ended first.
    pub(crate) async fn ask_agent(
        self: &Arc<Self>,
        from: &ThreadId,
        title: String,
        reason: String,
    ) -> CoreResult<()> {
        let (_, have) = self.caller_mode(from)?;
        if have == PermissionMode::FullAccess {
            return Ok(());
        }
        let options = vec![DecisionKind::AllowOnce, DecisionKind::Deny];
        match self
            .ask_agent_for(from, title.clone(), reason, None, options, |_| ())
            .await?
        {
            Some(DecisionKind::AllowOnce | DecisionKind::AllowSession) => Ok(()),
            _ => Err(refused(format!(
                "The user declined: {title}. Don't try another way to do it; ask them what they want instead."
            ))),
        }
    }

    /// Put the card of [`Core::ask_agent`] up, whatever the thread's mode,
    /// with these `options`; `covers`: what a yes that lasts is for. What the
    /// person chose; `None` if the turn
    /// ended before they did. `note` hears the choice first, while the
    /// thread waits: what it writes down is there before the turn can end.
    pub(crate) async fn ask_agent_for(
        self: &Arc<Self>,
        from: &ThreadId,
        title: String,
        reason: String,
        covers: Option<String>,
        options: Vec<DecisionKind>,
        note: impl FnOnce(DecisionKind) + Send + 'static,
    ) -> CoreResult<Option<DecisionKind>> {
        let detail = serde_json::json!({ "decision_reason": reason, "covers": covers });
        self.ask_agent_with(from, title, detail, options, note)
            .await
    }

    /// [`Core::ask_agent_for`], with the card's whole `detail`.
    pub(crate) async fn ask_agent_with(
        self: &Arc<Self>,
        from: &ThreadId,
        title: String,
        detail: serde_json::Value,
        options: Vec<DecisionKind>,
        note: impl FnOnce(DecisionKind) + Send + 'static,
    ) -> CoreResult<Option<DecisionKind>> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.thread_handle(from)?
            .send(crate::thread::ThreadCmd::AskAgent {
                title,
                detail,
                options,
                decided: Box::new(move |decision| {
                    note(decision);
                    let _ = tx.send(decision);
                }),
            })
            .map_err(|_| crate::internal("thread actor stopped"))?;
        Ok(rx.await.ok())
    }
}

/// `text` cut to at most `max` characters, marked if it was.
pub(crate) fn shorten(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

/// `text` on one line of at most `max` characters, for a name or a title.
pub(crate) fn one_line(text: &str, max: usize) -> String {
    let line = text
        .split(|c: char| c.is_whitespace() || c.is_control() || unseen(c))
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    shorten(&line, max)
}

/// A name on a card, in quotes that it can't close itself.
pub(crate) fn quoted(name: &str, max: usize) -> String {
    let name = one_line(name, max).replace(
        [
            '"', '“', '”', '„', '‟', '«', '»', '❝', '❞', '〝', '〞', '〟', '＂',
        ],
        "'",
    );
    format!("“{name}”")
}

/// What a thread's agent may read besides its own thread.
pub(crate) struct Readable {
    caller: Thread,
    /// Whether the caller works in a project. Chats without one are kept in
    /// the built-in "Chats", but have nothing to do with each other.
    in_project: bool,
    /// Threads the person named in its messages.
    named: HashSet<ThreadId>,
}

impl Readable {
    pub(crate) fn caller(&self) -> &Thread {
        &self.caller
    }

    /// Its project's automations, and the ones it made itself.
    pub(crate) fn allows_automation(&self, a: &Automation) -> bool {
        (self.in_project && a.spec.project_id == self.caller.project_id)
            || a.created_by.as_ref() == Some(&self.caller.id)
    }

    pub(crate) fn allows(&self, t: &Thread) -> bool {
        let parent_of = |child: &Thread, parent: &Thread| {
            child
                .parent
                .as_ref()
                .is_some_and(|p| p.thread_id == parent.id)
        };
        t.id == self.caller.id
            || (self.in_project && t.project_id == self.caller.project_id)
            || parent_of(t, &self.caller)
            || parent_of(&self.caller, t)
            || self.named.contains(&t.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_stays_in_its_quotes() {
        assert_eq!(quoted("Pixel 8", 80), "“Pixel 8”");
        assert_eq!(quoted("a”\n(b) “c \"d", 80), "“a' (b) 'c 'd”");
        assert_eq!(quoted("a❞ and 〝b", 80), "“a' and 'b”");
    }

    #[test]
    fn modes_are_ordered_by_what_they_allow() {
        use PermissionMode::*;
        let order = [ReadOnly, AskAll, AcceptEdits, Auto, FullAccess];
        for pair in order.windows(2) {
            assert!(rank(pair[0]) < rank(pair[1]));
        }
    }
}
