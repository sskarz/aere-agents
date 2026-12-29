// Changed for Aere Agents: new here.
//! The "/" list over the message box, and what its commands do here. First what the agent itself has, then the commands of
//! its terminal that are the terminal's own controls (`aere_box::commands`): those are Aere's here and never reach it.

use super::WorkspaceView;
use crate::completion::{Completion, Kind, bare_commands, match_commands};
use aere_box::Agent;
use aere_box::commands::{self, Does};
use gpui_kit::component::input::TextareaState;
use gpui_kit::{ClipboardItem, Context, Entity, Window};
use loft_protocol::{
    HarnessId, ItemBody, PermissionMode, PromptScope, SlashCommandInfo, Thread, ThreadId,
};

/// An agent may list thousands.
const MOST: usize = 500;

/// Of what a command says about itself.
const MOST_WORDS: usize = 300;

/// Those that agentloft's Codex list has for commands the app does itself.
const APPS_OWN: [&str; 3] = ["model", "diff", "new"];

/// What a message in the box turned out to be.
pub(super) enum Typed {
    /// A command that is done: nothing goes to the agent.
    Done,
    /// It goes to the agent, in these words.
    Message(String),
}

impl WorkspaceView {
    /// The commands the agent in this chat sent, or sent in another chat of its.
    pub(super) fn listed_commands(
        &self,
        thread_id: &ThreadId,
        cx: &gpui_kit::App,
    ) -> Vec<SlashCommandInfo> {
        let store = self.store.read(cx);
        let Some(thread) = store.workspace.thread(thread_id) else {
            return Vec::new();
        };
        let of = |t: &Thread| match t.command_info.is_empty() {
            true => bare_commands(&t.slash_commands),
            false => t.command_info.clone(),
        };
        let asked = (store.commands).get(&(thread.harness.as_str().to_owned(), thread.cwd.clone()));
        let is_codex = thread.harness.as_str() == HarnessId::CODEX;
        let mut listed = Some(of(thread))
            .filter(|l| !l.is_empty())
            .or_else(|| asked.cloned().flatten().filter(|l| !l.is_empty()))
            .or_else(|| {
                let mut others = store.workspace.threads.iter();
                let same = |t: &&Thread| {
                    t.harness == thread.harness
                        && !(t.command_info.is_empty() && t.slash_commands.is_empty())
                };
                others.find(same).map(of)
            })
            // Known before Codex answers.
            .or_else(|| is_codex.then(loft_protocol::codex_builtin_commands))
            .unwrap_or_default();
        if is_codex {
            listed.retain(|c| !APPS_OWN.contains(&&*c.name));
        }
        // A project's and a skill's commands are in there too: what they say is only words.
        let agent = Agent::of(thread.harness.as_str());
        let is_a_control = |c: &SlashCommandInfo| {
            !c.builtin && agent.is_some_and(|agent| commands::is_a_control(agent, &c.name))
        };
        listed.retain(|c| commands::is_a_name(&c.name) && !is_a_control(c));
        for c in &mut listed {
            c.description = crate::command_text::line(&c.description, MOST_WORDS);
            c.argument_hint = crate::command_text::line(&c.argument_hint, MOST_WORDS);
        }
        listed
    }

    /// The list for what was typed after the "/", or none. `before`: the list that is open.
    pub(super) fn command_list(
        &mut self,
        thread_id: &ThreadId,
        token: std::ops::Range<usize>,
        query: &str,
        before: Option<Completion>,
        cx: &mut Context<Self>,
    ) -> Option<Completion> {
        let listed = self.listed_commands(thread_id, cx);
        let store = self.store.read(cx);
        let thread = store.workspace.thread(thread_id)?;
        let name = super::harness_name(&thread.harness);
        let ours: Vec<SlashCommandInfo> = match Agent::of(thread.harness.as_str()) {
            Some(agent) => {
                let sent: Vec<&str> = listed.iter().map(|c| &*c.name).collect();
                let ours = commands::besides(agent, &sent).map(|c| SlashCommandInfo {
                    name: c.name.to_owned(),
                    description: c.description.to_owned(),
                    argument_hint: c.hint.unwrap_or_default().to_owned(),
                    builtin: true,
                    insert: String::new(),
                });
                ours.collect()
            }
            None => loft_protocol::app_builtin_commands(),
        };
        // The project's prompts, which came with its files, and the person's own.
        let project = Some(thread.project_id.clone());
        let (theirs, saved) = match store.prompts.get(&project) {
            Some(all) => {
                let of = |scope| {
                    let some = all.iter().filter(|p| p.scope == scope);
                    some.map(saved_prompt).collect()
                };
                (of(PromptScope::Project), of(PromptScope::User))
            }
            None => {
                self.store.update(cx, |s, cx| s.ensure_prompts(project, cx));
                (Vec::new(), Vec::new())
            }
        };
        let (mut info, mut headings) = (Vec::new(), Vec::new());
        let parts = [
            (format!("{name} commands"), listed),
            ("In Aere".to_owned(), ours),
            ("Saved prompts".to_owned(), saved),
            ("Project prompts".to_owned(), theirs),
        ];
        for (heading, commands) in parts {
            let is_new =
                |c: &SlashCommandInfo| !info.iter().any(|i: &SlashCommandInfo| i.name == c.name);
            let mut found = match_commands(&commands, query);
            found.retain(is_new);
            found.truncate(MOST - info.len());
            if !found.is_empty() {
                headings.push((info.len(), heading));
                info.extend(found);
            }
        }
        if info.is_empty() {
            return None;
        }
        let items: Vec<String> = info.iter().map(|c| c.name.clone()).collect();
        // A list that stays keeps its row while that still matches.
        let before = before.filter(|c| c.kind == Kind::Slash);
        let was_on = (before.as_ref()).and_then(|c| c.items.get(c.selected?).cloned());
        let list = Completion {
            thread_id: thread_id.clone(),
            kind: Kind::Slash,
            token,
            selected: was_on.and_then(|name| items.iter().position(|item| *item == name)),
            items,
            info,
            threads: Vec::new(),
            headings,
            scroll: before.map(|c| c.scroll).unwrap_or_default(),
        };
        list.scroll_to_selected();
        Some(list)
    }

    /// Does what a typed command of the agent's terminal does, where that is Aere's own control here.
    pub(super) fn run_typed(
        &mut self,
        thread_id: &ThreadId,
        composer: &Entity<TextareaState>,
        typed: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Typed {
        let store = self.store.read(cx);
        let agent = store
            .workspace
            .thread(thread_id)
            .and_then(|t| Agent::of(t.harness.as_str()));
        if !typed.starts_with('/') {
            return Typed::Message(typed);
        }
        let listed = self.listed_commands(thread_id, cx);
        let sent: Vec<&str> = listed.iter().map(|c| &*c.name).collect();
        let is_a_command = match agent {
            Some(agent) => {
                commands::typed(&typed, agent, &sent).is_some()
                    || commands::in_its_words(&typed, agent, &sent).is_some()
            }
            None => (loft_protocol::app_builtin_commands().iter()).any(|c| c.name == typed[1..]),
        };
        if !is_a_command
            && !sent.contains(&&typed[1..])
            && let Some(prompt) = self.prompt_called(thread_id, &typed[1..], cx)
        {
            // As when it is picked in the list: it is there to be read, and sent with the next Return.
            self.fill_box(thread_id, composer, &prompt, window, cx);
            cx.notify();
            return Typed::Done;
        }
        let Some(agent) = agent else {
            return Typed::Message(typed);
        };
        let Some((does, words)) = commands::typed(&typed, agent, &sent) else {
            if typed == "/mcp" && !sent.contains(&"mcp") {
                self.fill_box(thread_id, composer, "", window, cx);
                self.open_context_inspector(window, cx);
                return Typed::Done;
            }
            let words = commands::in_its_words(&typed, agent, &sent);
            return Typed::Message(words.unwrap_or(typed));
        };
        let name = typed[1..]
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_owned();
        let words = words.to_owned();
        // Words that the command has no use for stay.
        let stays = if does.takes_words() || does == Does::NewChat {
            ""
        } else {
            &words
        };
        self.fill_box(thread_id, composer, stays, window, cx);
        self.completion = None;
        self.forget_note(thread_id);
        self.run_command(thread_id, composer, does, &name, &words, window, cx);
        cx.notify();
        Typed::Done
    }

    #[allow(clippy::too_many_arguments)]
    fn run_command(
        &mut self,
        id: &ThreadId,
        composer: &Entity<TextareaState>,
        does: Does,
        name: &str,
        words: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.store.read(cx).workspace.thread(id).cloned() else {
            return;
        };
        let in_project = thread.role.is_some();
        let agent = super::harness_name(&thread.harness);
        match does {
            Does::NewChat if in_project => {
                self.fill_box(id, composer, words, window, cx);
                self.note(
                    id,
                    "A project's new chat is a thread: press + New thread.",
                    false,
                    cx,
                );
            }
            Does::NewChat => {
                let words = words.to_owned();
                self.store
                    .update(cx, |s, cx| s.new_chat_like(id, words, cx));
            }
            Does::EarlierChats if in_project => {
                self.note(
                    id,
                    "This project's chats are in its Threads list.",
                    false,
                    cx,
                );
            }
            Does::EarlierChats => self.open_earlier_chats(window, cx),
            Does::Model => self.pick_model_by_name(&thread, words, window, cx),
            Does::Permissions => self.pick_mode_by_name(&thread, words, window, cx),
            Does::Thinking => {
                let has_levels = self
                    .model_now(&thread, cx)
                    .is_none_or(|m| !m.efforts.is_empty());
                if has_levels {
                    self.open_choices(id, window, cx);
                } else {
                    let said = format!("{agent} has no other settings for this model.");
                    self.note(id, said, false, cx);
                }
            }
            Does::Usage => self.show_usage(&thread, cx),
            Does::Rename if words.is_empty() => {
                self.fill_box(id, composer, &format!("/{name} "), window, cx);
                self.note(id, format!("Type the new name after /{name}."), false, cx);
            }
            Does::Rename => {
                let title = words.to_owned();
                self.store
                    .update(cx, |s, cx| s.rename_thread(id.clone(), title, cx));
                let shown = crate::command_text::line(words, 80);
                self.note(id, format!("Renamed to {shown}."), false, cx);
            }
            Does::Attach => self.pick_files(id.clone(), false, cx),
            Does::Copy => match self.last_answer(id, cx) {
                Some(answer) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(answer));
                    self.note(id, "Copied the last answer.", false, cx);
                }
                None => self.note(id, "There's no answer to copy yet.", false, cx),
            },
            Does::Accounts => {
                let agents = Some(crate::settings::Section::Agents);
                crate::settings::open(self.store.clone(), agents, cx);
            }
            Does::Help => {
                // "/help review": the list, by what was asked about.
                let asked = words.split_whitespace().next().unwrap_or_default();
                let asked = format!("/{}", asked.trim_start_matches('/'));
                self.fill_box(id, composer, &asked, window, cx);
                self.refresh_completion(id, composer, cx);
            }
            Does::Close if thread.is_coordinator() => {
                let said =
                    "The coordinator stays with its project. Close the project's page instead.";
                self.note(id, said, false, cx);
            }
            Does::Close => self.store.update(cx, |s, cx| match s.panes().len() {
                0 | 1 => s.new_chat(None, cx),
                _ => s.close_pane(id, cx),
            }),
            Does::Status => {
                let said = self.status_line(&thread, cx);
                self.note(id, said, false, cx);
            }
        }
    }

    /// The text of the saved prompt with this name.
    fn prompt_called(
        &self,
        thread_id: &ThreadId,
        name: &str,
        cx: &gpui_kit::App,
    ) -> Option<String> {
        let store = self.store.read(cx);
        let project = store.workspace.thread(thread_id)?.project_id.clone();
        let mut all = store.prompts.get(&Some(project))?.iter();
        all.find(|p| p.id == name).map(|p| p.body.clone())
    }

    /// The menu with the models, their thinking and the permissions.
    fn open_choices(&mut self, id: &ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let picker = self.model_picker_for(id, window, cx);
        picker.update(cx, |p, cx| p.reset(window, cx));
        self.picker_open = true;
        cx.notify();
    }

    fn model_now(&self, thread: &Thread, cx: &gpui_kit::App) -> Option<loft_protocol::ModelInfo> {
        let models = self.store.read(cx).models.get(&thread.harness)?;
        let is_it = |m: &&loft_protocol::ModelInfo| match &thread.model {
            Some(id) => m.id == *id || m.resolved_id.as_ref() == Some(id),
            None => m.is_default,
        };
        models.iter().find(is_it).cloned()
    }

    /// "/model sonnet"; without words, or with some that fit none, the menu.
    fn pick_model_by_name(
        &mut self,
        thread: &Thread,
        wanted: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = &thread.id;
        let models = (self.store.read(cx).models.get(&thread.harness))
            .cloned()
            .unwrap_or_default();
        if wanted.is_empty() || models.is_empty() {
            return self.open_choices(id, window, cx);
        }
        let names = models.iter().map(|m| (&*m.id, &*m.display_name));
        let Some(picked) = commands::picked(names, wanted).map(|ix| &models[ix]) else {
            let wanted = crate::command_text::line(wanted, 60);
            self.note(id, format!("No model called “{wanted}”."), true, cx);
            return self.open_choices(id, window, cx);
        };
        let name = crate::command_text::line(&picked.display_name, 60);
        if self
            .model_now(thread, cx)
            .is_some_and(|now| now.id == picked.id)
        {
            return self.note(id, format!("Already {name}."), false, cx);
        }
        let model = (!picked.is_default).then(|| picked.id.clone());
        // A level of thinking it doesn't have falls back to its own.
        let drops_effort = (thread.effort.as_ref()).is_some_and(|e| !picked.efforts.contains(e));
        let agent = thread.harness.clone();
        self.store.update(cx, |s, cx| {
            s.set_model(id.clone(), model, agent.clone(), cx);
            if drops_effort {
                s.set_effort(id.clone(), None, agent, cx);
            }
        });
        self.note(id, format!("Switched to {name}."), false, cx);
    }

    fn pick_mode_by_name(
        &mut self,
        thread: &Thread,
        wanted: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = &thread.id;
        let store = self.store.read(cx);
        let modes = store.modes_of(thread).to_vec();
        if modes.is_empty() {
            let agent = super::harness_name(&thread.harness);
            let said = format!("{agent} doesn't offer a permission mode choice here.");
            return self.note(id, said, false, cx);
        }
        if wanted.is_empty() {
            return self.open_choices(id, window, cx);
        }
        let shown: Vec<String> = modes.iter().map(|m| m.shown_name()).collect();
        let ids = modes.iter().map(|m| m.id.as_deref().unwrap_or_default());
        let names = ids.zip(shown.iter().map(String::as_str));
        let is_called = commands::called(names.clone(), wanted).is_some();
        let Some(picked) = commands::picked(names, wanted).map(|ix| &modes[ix]) else {
            let wanted = crate::command_text::line(wanted, 60);
            self.note(
                id,
                format!("No permission mode called “{wanted}”."),
                true,
                cx,
            );
            return self.open_choices(id, window, cx);
        };
        let name = crate::command_text::line(&picked.shown_name(), 60);
        let (level, mode) = loft_protocol::mode_of(thread, &modes);
        // What allows the agent more is the person's to say in full, and everything is only allowed in the menu: words in
        // the box can come from elsewhere (a prompt of the project's, something copied).
        let allows_more = picked.level.is_none() || picked.level > level;
        let is_everything = picked.level == Some(PermissionMode::FullAccess);
        if allows_more && (is_everything || !is_called) {
            return self.open_choices(id, window, cx);
        }
        let now = crate::model_picker::mode_name(&modes, level, mode);
        if *now == *name {
            return self.note(id, format!("Already {name}."), false, cx);
        }
        let (level, mode, agent) = (picked.level, picked.id.clone(), thread.harness.clone());
        self.store.update(cx, |s, cx| {
            s.set_permission_mode(id.clone(), level, mode, agent, cx);
        });
        self.note(id, format!("Switched to {name}."), false, cx);
    }

    /// The usage of the plan and the chat, as a press on its sign shows it.
    fn show_usage(&mut self, thread: &Thread, cx: &mut Context<Self>) {
        use loft_protocol::AgentInfoKind;
        if crate::usage_card::glance(self.store.read(cx), &thread.id, cx).is_some() {
            let (card, id) = (self.usage_card.clone(), &thread.id);
            card.update(cx, |card, cx| card.opens(id, &thread.harness, cx));
            self.usage_open = true;
            return cx.notify();
        }
        // Nothing was used in this chat yet: no sign to press.
        let kind = match thread.harness.as_str() {
            HarnessId::CLAUDE | HarnessId::ANTIGRAVITY => AgentInfoKind::Usage,
            HarnessId::CODEX => AgentInfoKind::Status,
            _ => return self.note(&thread.id, "Nothing used yet.", false, cx),
        };
        let store = self.store.read(cx);
        if let Some(state) = store.threads.get(&thread.id).cloned() {
            let client = store.client();
            state.update(cx, |t, cx| t.add_card(kind, client, cx));
        }
    }

    fn last_answer(&self, id: &ThreadId, cx: &gpui_kit::App) -> Option<String> {
        let model = self
            .store
            .read(cx)
            .threads
            .get(id)?
            .read(cx)
            .model
            .as_ref()?;
        let mut answers = model.items.iter().rev().filter(|i| i.parent_id.is_none());
        answers.find_map(|item| match &item.body {
            ItemBody::AssistantMessage { text } if !text.trim().is_empty() => Some(text.clone()),
            _ => None,
        })
    }

    /// "Claude Code · Model: Opus 5.6 · Permissions: Auto · Folder: ~/shop · Context: 12% (24,000 of 200,000 tokens)".
    fn status_line(&self, thread: &Thread, cx: &gpui_kit::App) -> String {
        let store = self.store.read(cx);
        let mut parts = vec![super::harness_name(&thread.harness).to_owned()];
        if let Some(model) = self.model_now(thread, cx) {
            let name = crate::command_text::line(&model.display_name, 60);
            parts.push(format!("Model: {name}"));
        } else if let Some(model) = &thread.model {
            parts.push(format!("Model: {}", crate::command_text::line(model, 60)));
        }
        let modes = store.modes_of(thread);
        let (level, mode) = loft_protocol::mode_of(thread, modes);
        if level.is_some() || mode.is_some() {
            let name = crate::model_picker::mode_name(modes, level, mode);
            parts.push(format!("Permissions: {name}"));
        }
        let is_plain = (store.workspace.projects.iter())
            .any(|p| p.id == thread.project_id && store.is_chats(p));
        if !is_plain {
            parts.push(format!("Folder: {}", super::tilde_path_str(&thread.cwd)));
        }
        let used = (store.threads.get(&thread.id))
            .and_then(|t| crate::usage_card::context_of(t.read(cx).model.as_ref()?));
        if let Some((used, size)) =
            used.and_then(|c| Some((c.tokens, c.window.filter(|w| *w > 0)?)))
        {
            let percent = (used as f64 / size as f64 * 100.).round();
            let (used, size) = (grouped(used), grouped(size));
            parts.push(format!("Context: {percent}% ({used} of {size} tokens)"));
        }
        parts.join(" · ")
    }

    /// (Piece 29 has the list of earlier chats. Until it is joined: the search over all chats.)
    fn open_earlier_chats(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_search(window, cx);
    }
}

fn saved_prompt(p: &loft_protocol::PromptTemplate) -> SlashCommandInfo {
    let about = p.description.trim();
    SlashCommandInfo {
        name: p.id.clone(),
        description: match about.is_empty() {
            true => p.name.clone(),
            false => format!("{} · {about}", p.name),
        },
        argument_hint: String::new(),
        builtin: false,
        insert: p.body.clone(),
    }
}

/// 12,345.
fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (ix, digit) in digits.chars().enumerate() {
        if ix > 0 && (digits.len() - ix).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn numbers_have_commas() {
        let all = [0, 999, 1_000, 24_000, 1_234_567].map(super::grouped);
        assert_eq!(all, ["0", "999", "1,000", "24,000", "1,234,567"]);
    }
}
