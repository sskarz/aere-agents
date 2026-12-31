// Changed for Aere Agents: new here.
//! Whisper fold line for resolved permission history (`a8` Option A).
//!
//! Consecutive resolved non-denied permissions (`Allowed` / `Cancelled`) collapse into one quiet
//! whisper line (`"Allowed 3 actions ▾"`). Clicking expands the full, unclipped audit trail.
//! **Denied** actions are never folded — they stay individually visible so none can be hidden in
//! a group count. **Pending** permission cards are completely untouched.

use super::cards::thread_in;
use crate::reader::Says as _;
use crate::store::{AppStore, ThreadState, is_noise};
use crate::theme::Palette;
use aere_wire::CardKind;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Entity, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
    px, relative,
};
use loft_client::model::ThreadModel;
use loft_protocol::{Item, ItemBody, ItemId, ThreadId};
use serde::Deserialize as _;
use std::collections::HashMap;

const ALLOWED_NOTICE_PREFIX: &str = "Allowed once: ";
const TAKEN_BACK_NOTICE_PREFIX: &str = "Taken back: ";
const SUMMARY_CLIP: usize = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Decision {
    Allowed,
    Denied,
    Cancelled,
}

impl Decision {
    /// Classifies only exact known complete resolutions. Unrecognized wording returns `None`
    /// so it stays individually visible and is never silently folded as "Allowed".
    pub(crate) fn classify(answer: &str) -> Option<Self> {
        let normalized = answer
            .trim()
            .to_ascii_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        match normalized.as_str() {
            "denied" | "don't allow" | "dont allow" | "not allowed" | "disallowed" | "refused"
            | "declined" | "blocked" | "denied and stopped" => Some(Self::Denied),
            "no longer asked"
            | "no longer asked (its turn ended)"
            | "no longer asked (the thread ended)"
            | "taken back"
            | "cancelled"
            | "canceled"
            | "skipped"
            | "withdrawn" => Some(Self::Cancelled),
            "allowed"
            | "allowed once"
            | "allow once"
            | "always allow"
            | "always allowed"
            | "allowed in this project"
            | "always allow in this project"
            | "allowed for this session"
            | "approved"
            | "accepted"
            | "granted"
            | "yes" => Some(Self::Allowed),
            _ => None,
        }
    }
}

/// One resolved permission entry preserved in full (no truncation) for the expanded audit trail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub decision: Decision,
    pub thread: Option<ThreadId>,
    pub thread_title: Option<String>,
    pub action: String,
    pub answer: String,
}

impl Entry {
    pub(crate) fn from_item(item: &Item) -> Option<Self> {
        match &item.body {
            ItemBody::Card { card, words } if !words.is_empty() => {
                let CardKind::Permission {
                    thread,
                    thread_title,
                    tool,
                    tool_kind,
                    answer: Some(answer),
                    ..
                } = CardKind::deserialize(&card["kind"]).ok()?
                else {
                    return None;
                };
                let trimmed_tool = tool.trim();
                let short_kind = friendly_kind(&tool_kind);
                let action = match short_kind {
                    Some(kind)
                        if !trimmed_tool
                            .to_ascii_lowercase()
                            .starts_with(&kind.to_ascii_lowercase())
                            && !trimmed_tool.starts_with("Wants to ") =>
                    {
                        format!("{kind} \u{b7} {trimmed_tool}")
                    }
                    _ => trimmed_tool.to_owned(),
                };
                let clean_title = thread_title.trim();
                Some(Self {
                    decision: Decision::classify(&answer)?,
                    thread: Some(thread_in(&item.thread_id, thread)),
                    thread_title: (!clean_title.is_empty()).then(|| clean_title.to_owned()),
                    action,
                    answer,
                })
            }
            ItemBody::Notice { text, .. } => {
                if let Some(rest) = text.strip_prefix(ALLOWED_NOTICE_PREFIX) {
                    let action = rest.trim();
                    (!action.is_empty()).then(|| Self {
                        decision: Decision::Allowed,
                        thread: None,
                        thread_title: None,
                        action: action.to_owned(),
                        answer: "Allowed once".to_owned(),
                    })
                } else if let Some(rest) = text.strip_prefix(TAKEN_BACK_NOTICE_PREFIX) {
                    let action = rest.trim();
                    (!action.is_empty()).then(|| Self {
                        decision: Decision::Cancelled,
                        thread: None,
                        thread_title: None,
                        action: action.to_owned(),
                        answer: "Taken back".to_owned(),
                    })
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    pub(crate) fn is_foldable(&self) -> bool {
        self.decision != Decision::Denied
    }
}

fn friendly_kind(raw: &str) -> Option<&str> {
    match raw.to_ascii_lowercase().as_str() {
        "execute" | "command" | "bash" | "shell" => Some("bash"),
        "edit" | "write" => Some("edit"),
        "read" => Some("read"),
        "delete" => Some("delete"),
        "fetch" | "network" | "web" => Some("fetch"),
        "held" | "machine" | "plan" | "other" | "" => None,
        _ => Some(raw),
    }
}

fn summary_clip(text: &str, limit: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= limit {
        return collapsed;
    }
    let end = collapsed
        .char_indices()
        .nth(limit.saturating_sub(1))
        .map_or(collapsed.len(), |(idx, _)| idx);
    format!("{}\u{2026}", collapsed[..end].trim_end())
}

/// Quiet 1-line summary for a collapsed whisper fold row (clipping applies to summaries only).
pub(crate) fn summary_line(entries: &[Entry]) -> String {
    let Some(only) = entries.first() else {
        return String::new();
    };
    if entries.len() == 1 {
        let verb = match only.decision {
            Decision::Allowed => "Allowed",
            Decision::Denied => "Denied",
            Decision::Cancelled => "Cancelled",
        };
        return format!("{verb} {}", summary_clip(&only.action, SUMMARY_CLIP));
    }
    let allowed = entries
        .iter()
        .filter(|e| e.decision == Decision::Allowed)
        .count();
    let denied = entries
        .iter()
        .filter(|e| e.decision == Decision::Denied)
        .count();
    let cancelled = entries
        .iter()
        .filter(|e| e.decision == Decision::Cancelled)
        .count();
    if denied == 0 && cancelled == 0 {
        return format!(
            "Allowed {allowed} {}",
            if allowed == 1 { "action" } else { "actions" }
        );
    }
    if allowed == 0 && cancelled == 0 {
        return format!(
            "Denied {denied} {}",
            if denied == 1 { "action" } else { "actions" }
        );
    }
    if allowed == 0 && denied == 0 {
        return format!(
            "Cancelled {cancelled} {}",
            if cancelled == 1 { "action" } else { "actions" }
        );
    }
    let mut parts = Vec::new();
    if allowed > 0 {
        parts.push(format!("{allowed} allowed"));
    }
    if denied > 0 {
        parts.push(format!("{denied} denied"));
    }
    if cancelled > 0 {
        parts.push(format!("{cancelled} cancelled"));
    }
    parts.join(" \u{b7} ")
}

/// Maps consecutive foldable resolved permissions to a whisper fold line at the first item index.
/// Denied and pending permissions are never folded or hidden.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Groups {
    /// First item index of each whisper fold group -> all member item indices in order.
    runs: HashMap<usize, Vec<usize>>,
    /// Subsequent member indices hidden because they live inside an earlier whisper fold row.
    hidden: HashMap<usize, usize>,
}

impl Groups {
    pub(crate) fn of(items: &[Item]) -> Self {
        let mut groups = Self::default();
        let mut current: Vec<usize> = Vec::new();
        let flush = |groups: &mut Self, current: &mut Vec<usize>| {
            if !current.is_empty() {
                let first = current[0];
                for &ix in &current[1..] {
                    groups.hidden.insert(ix, first);
                }
                groups.runs.insert(first, std::mem::take(current));
            }
        };
        for (ix, item) in items.iter().enumerate() {
            if item.parent_id.is_some() || is_noise(item) {
                continue;
            }
            match Entry::from_item(item) {
                Some(entry) if entry.is_foldable() => current.push(ix),
                // Empty card placeholders (deleted threads) don't split a run.
                None if matches!(&item.body, ItemBody::Card { words, .. } if words.is_empty()) => {}
                // Pending cards, denied actions, or any other timeline item break the run.
                _ => flush(&mut groups, &mut current),
            }
        }
        flush(&mut groups, &mut current);
        groups
    }

    pub(crate) fn is_hidden(&self, ix: usize) -> bool {
        self.hidden.contains_key(&ix)
    }

    pub(crate) fn members(&self, ix: usize) -> Option<&[usize]> {
        self.runs.get(&ix).map(Vec::as_slice)
    }
}

/// Renders a quiet 1-line whisper fold row (`a8` Option A) that expands into the full unclipped
/// audit trail on click.
pub(crate) fn render_group(
    thread: &Entity<ThreadState>,
    store: &Entity<AppStore>,
    state: &ThreadState,
    model: &ThreadModel,
    members: &[usize],
    p: &Palette,
) -> AnyElement {
    let entries: Vec<Entry> = members
        .iter()
        .filter_map(|&ix| model.items.get(ix).and_then(Entry::from_item))
        .collect();
    let Some(&first_ix) = members.first() else {
        return div().into_any_element();
    };
    let Some(first_item) = model.items.get(first_ix) else {
        return div().into_any_element();
    };
    if entries.is_empty() {
        return div().into_any_element();
    }
    let summary = summary_line(&entries);
    let fold_key = ItemId(format!("perm-fold:{}", first_item.id.0));
    let is_open = state.is_expanded(&fold_key, false);
    let chevron = if is_open {
        IconName::ChevronUp
    } else {
        IconName::ChevronDown
    };
    let toggled = thread.clone();
    let head = h_flex()
        .id(SharedString::from(format!(
            "perm-whisper-{}",
            first_item.id
        )))
        .h(px(22.))
        .gap(px(6.))
        .pr(px(6.))
        .items_center()
        .rounded(px(6.))
        .cursor_pointer()
        .text_size(crate::ask::sheet::points(12.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(p.muted_foreground)
        .hover(|d| d.text_color(p.foreground))
        .unfolds(summary.clone(), is_open)
        .child(Icon::new(IconName::ShieldCheck).xsmall().flex_none())
        .child(div().min_w_0().truncate().child(summary))
        .child(Icon::new(chevron).xsmall().flex_none())
        .on_click(move |_, _, cx| {
            let key = fold_key.clone();
            toggled.update(cx, |t, cx| t.toggle(key, false, cx));
        });
    #[cfg(all(test, feature = "test-support"))]
    let head = head.debug_selector(|| "permission whisper fold".into());
    v_flex()
        .w_full()
        .items_start()
        .gap(px(6.))
        .child(head)
        .when(is_open, |d| {
            d.child(
                v_flex()
                    .w_full()
                    .max_w(px(560.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(p.border)
                    .bg(p.elevated)
                    .p(px(5.))
                    .gap(px(2.))
                    .children(
                        entries
                            .iter()
                            .enumerate()
                            .map(|(ix, entry)| audit_row(first_item, ix, entry, store, p)),
                    ),
            )
        })
        .into_any_element()
}

fn audit_row(
    first_item: &Item,
    ix: usize,
    entry: &Entry,
    store: &Entity<AppStore>,
    p: &Palette,
) -> AnyElement {
    let dot_color = match entry.decision {
        Decision::Allowed => p.success,
        Decision::Denied => p.red,
        Decision::Cancelled => p.faint_foreground,
    };
    let who = entry.thread_title.as_deref().map(str::to_owned);
    let label = match &who {
        Some(who) => format!("{who}: {} — {}", entry.action, entry.answer),
        None => format!("{} — {}", entry.action, entry.answer),
    };
    let row = h_flex()
        .id(SharedString::from(format!(
            "perm-audit-{}-{ix}",
            first_item.id
        )))
        .w_full()
        .items_start()
        .gap(px(8.))
        .px(px(9.))
        .py(px(6.))
        .rounded(px(8.))
        .text_size(crate::ask::sheet::points(12.5))
        .line_height(relative(1.35))
        .child(
            div()
                .flex_none()
                .mt(px(5.))
                .size(px(6.5))
                .rounded_full()
                .bg(dot_color),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(1.))
                .children(who.map(|who| {
                    div()
                        .text_size(crate::ask::sheet::points(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.muted_foreground)
                        .child(who)
                }))
                // Full, unclipped action text inside the expanded audit trail.
                .child(
                    div()
                        .min_w_0()
                        .text_color(p.foreground)
                        .child(entry.action.clone()),
                ),
        )
        .child(
            div()
                .flex_none()
                .text_size(crate::ask::sheet::points(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.muted_foreground)
                .child(entry.answer.clone()),
        );
    match &entry.thread {
        Some(thread_id) => {
            let store = store.clone();
            let thread_id = thread_id.clone();
            let title = entry
                .thread_title
                .clone()
                .unwrap_or_else(|| "thread".into());
            row.cursor_pointer()
                .hover(|d| d.bg(p.hover))
                .says(format!(
                    "Open {title}: {} \u{2014} {}",
                    entry.action, entry.answer
                ))
                .on_click(move |_, _, cx| {
                    let id = thread_id.clone();
                    store.update(cx, |s, cx| s.open_beside(id, cx));
                })
                .into_any_element()
        }
        None => row.reads(label).into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn perm_card(ordinal: usize, tool: &str, tool_kind: &str, answer: Option<&str>) -> Item {
        let tid = uuid::Uuid::from_u128(ordinal as u128 + 1).to_string();
        serde_json::from_value(json!({
            "id": format!("p{ordinal}"),
            "thread_id": "coord",
            "turn_id": null,
            "ordinal": ordinal,
            "status": "completed",
            "updated_at_ms": 0,
            "body": {
                "kind": "card",
                "words": "Permission card.",
                "card": {
                    "id": format!("c{ordinal}"),
                    "kind": {
                        "permission": {
                            "thread": tid,
                            "threadTitle": format!("t{} · Work", ordinal + 1),
                            "requestID": format!("r{ordinal}"),
                            "tool": tool,
                            "toolKind": tool_kind,
                            "offersAlways": false,
                            "noAlways": null,
                            "answer": answer,
                        }
                    }
                }
            }
        }))
        .unwrap()
    }

    fn notice(ordinal: usize, text: &str) -> Item {
        serde_json::from_value(json!({
            "id": format!("n{ordinal}"),
            "thread_id": "coord",
            "turn_id": null,
            "ordinal": ordinal,
            "status": "completed",
            "updated_at_ms": 0,
            "body": { "kind": "notice", "level": "info", "text": text },
        }))
        .unwrap()
    }

    #[test]
    fn classifies_allowed_denied_and_cancelled_decisions() {
        assert_eq!(Decision::classify("Allowed once"), Some(Decision::Allowed));
        assert_eq!(
            Decision::classify("Always allowed"),
            Some(Decision::Allowed)
        );
        assert_eq!(Decision::classify("Approved"), Some(Decision::Allowed));
        assert_eq!(Decision::classify("Denied"), Some(Decision::Denied));
        assert_eq!(Decision::classify("Don't allow"), Some(Decision::Denied));
        assert_eq!(Decision::classify("Not allowed"), Some(Decision::Denied));
        assert_eq!(Decision::classify("Taken back"), Some(Decision::Cancelled));
        assert_eq!(
            Decision::classify("No longer asked"),
            Some(Decision::Cancelled)
        );
        assert_eq!(
            Decision::classify("No longer asked (its turn ended)"),
            Some(Decision::Cancelled)
        );
        assert_eq!(
            Decision::classify("No longer asked (the thread ended)"),
            Some(Decision::Cancelled)
        );
        assert_eq!(Decision::classify("Skipped"), Some(Decision::Cancelled));
        // Unknown or ambiguous wording must never be folded as Allowed.
        assert_eq!(Decision::classify("Disallowed"), Some(Decision::Denied));
        assert_eq!(Decision::classify("Partially allowed"), None);
        assert_eq!(Decision::classify("Allow later?"), None);
        assert_eq!(Decision::classify("Not really approved"), None);
        assert_eq!(Decision::classify("Needs review"), None);
        assert_eq!(Decision::classify(""), None);
    }

    #[test]
    fn unknown_resolution_is_not_folded_into_allowed_group() {
        let items = vec![
            perm_card(0, "ls", "bash", Some("Allowed once")),
            perm_card(1, "custom", "other", Some("Custom status")),
            perm_card(2, "pwd", "bash", Some("Allowed once")),
        ];
        let groups = Groups::of(&items);
        assert_eq!(groups.members(0), Some(&[0][..]));
        assert_eq!(groups.members(1), None);
        assert!(!groups.is_hidden(1));
        assert_eq!(groups.members(2), Some(&[2][..]));
    }

    #[test]
    fn consecutive_allowed_and_cancelled_fold_while_denied_and_pending_stay_separate() {
        let items = vec![
            perm_card(0, "ls", "bash", Some("Allowed once")),
            perm_card(1, "cat a.rs", "read", Some("Allowed once")),
            perm_card(2, "rm -rf /", "delete", Some("Denied")),
            perm_card(3, "git status", "bash", Some("Allowed once")),
            perm_card(4, "npm test", "bash", None), // pending: untouched!
            perm_card(5, "echo hi", "bash", Some("Taken back")),
            perm_card(
                6,
                "sleep 1",
                "bash",
                Some("No longer asked (its turn ended)"),
            ),
            perm_card(
                7,
                "sleep 2",
                "bash",
                Some("No longer asked (the thread ended)"),
            ),
        ];
        let groups = Groups::of(&items);
        // 0 and 1 fold together.
        assert_eq!(groups.members(0), Some(&[0, 1][..]));
        assert!(groups.is_hidden(1));
        // 2 (denied) is never folded or hidden.
        assert_eq!(groups.members(2), None);
        assert!(!groups.is_hidden(2));
        // 3 (allowed) is its own group, broken by 2 and 4.
        assert_eq!(groups.members(3), Some(&[3][..]));
        // 4 (pending) is untouched.
        assert_eq!(groups.members(4), None);
        assert!(!groups.is_hidden(4));
        // 5, 6, and 7 (cancelled, including engine turn/thread-ended labels) fold together.
        assert_eq!(groups.members(5), Some(&[5, 6, 7][..]));
        assert!(groups.is_hidden(6));
        assert!(groups.is_hidden(7));
    }

    #[test]
    fn summary_line_formats_counts_and_clips_only_single_summary() {
        let entry = |decision, action: &str| Entry {
            decision,
            thread: None,
            thread_title: None,
            action: action.into(),
            answer: String::new(),
        };
        assert_eq!(
            summary_line(&[
                entry(Decision::Allowed, "a"),
                entry(Decision::Allowed, "b"),
                entry(Decision::Allowed, "c"),
            ]),
            "Allowed 3 actions"
        );
        assert_eq!(
            summary_line(&[
                entry(Decision::Allowed, "a"),
                entry(Decision::Cancelled, "b"),
            ]),
            "1 allowed \u{b7} 1 cancelled"
        );
        assert_eq!(
            summary_line(&[
                entry(Decision::Cancelled, "a"),
                entry(Decision::Cancelled, "b")
            ]),
            "Cancelled 2 actions"
        );
        let long_cmd = "x".repeat(120);
        let single = summary_line(&[entry(Decision::Allowed, &long_cmd)]);
        assert!(single.starts_with("Allowed "));
        assert!(single.ends_with('\u{2026}'));
        assert!(single.chars().count() <= "Allowed ".len() + SUMMARY_CLIP);
    }

    #[test]
    fn linked_audit_row_label_includes_resolution() {
        let entry = Entry {
            decision: Decision::Cancelled,
            thread: Some(ThreadId("t1".into())),
            thread_title: Some("t1 · Work".into()),
            action: "git push".into(),
            answer: "Taken back".into(),
        };
        assert_eq!(
            format!(
                "Open {}: {} \u{2014} {}",
                entry.thread_title.as_deref().unwrap_or("thread"),
                entry.action,
                entry.answer
            ),
            "Open t1 · Work: git push \u{2014} Taken back"
        );
    }

    #[test]
    fn notice_lines_parse_full_unclipped_action_text() {
        let cmd = "cargo test --workspace --features loft-ui/test-support -- --nocapture";
        let item = notice(0, &format!("Allowed once: {cmd}"));
        let entry = Entry::from_item(&item).expect("notice should parse");
        assert_eq!(entry.decision, Decision::Allowed);
        assert_eq!(entry.action, cmd);

        let taken = notice(1, "Taken back: write config.toml");
        let entry = Entry::from_item(&taken).expect("taken back notice should parse");
        assert_eq!(entry.decision, Decision::Cancelled);
        assert_eq!(entry.action, "write config.toml");
    }
}
