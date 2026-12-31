// Changed for Aere Agents: new here.
//! Reply-to-message quote bar (`a6` Option A) and sent-reply ink tether (`a9` Option A).
//!
//! When the person replies to a specific message, the composer docks a clearable quote bar above
//! the input. Sending prepends a structured plain-text header strictly in the prompt body:
//!
//! ```text
//! Replying to <speaker>:
//! > <excerpt>
//!
//! <user message>
//! ```
//!
//! No CLI flags, system prompts, or harness settings are touched. When rendered back (including
//! after reloads or reopens), [`parse_prompt`] strips the raw header from the visible bubble body
//! and [`resolve_target`] links the ink tether back to the referenced message (falling back to
//! deterministic speaker + excerpt matching when ids are absent or remapped). When the target was
//! trimmed or deleted, the tether renders in a muted dashed non-interactive state.

use crate::ink;
use crate::reader::Says as _;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::{
    AnyElement, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, div, px, relative,
};
use loft_protocol::{Item, ItemBody, ItemId};

pub(crate) const MAX_SPEAKER_CHARS: usize = 60;
pub(crate) const MAX_SPEAKER_BYTES: usize = 120;
pub(crate) const MAX_EXCERPT_CHARS: usize = 160;
pub(crate) const MAX_EXCERPT_BYTES: usize = 320;
const HEADER_PREFIX: &str = "Replying to ";

/// A reference from a user message (or draft reply) to an earlier message in the same chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyRef {
    /// Original item id when known in-session; empty after reload/reopen until remapped.
    pub message_id: String,
    /// Short single-line speaker label ("You", "Claude Code", "Codex", etc.).
    pub speaker: String,
    /// Clean Markdown-stripped single-line plain excerpt.
    pub excerpt: String,
}

impl ReplyRef {
    pub(crate) fn new(message_id: impl Into<String>, speaker: &str, text: &str) -> Self {
        let plain = strip_markdown(text);
        Self {
            message_id: message_id.into(),
            speaker: clean(speaker, MAX_SPEAKER_CHARS, MAX_SPEAKER_BYTES),
            excerpt: clean(&plain, MAX_EXCERPT_CHARS, MAX_EXCERPT_BYTES),
        }
    }

    pub(crate) fn from_item(item: &Item, agent_name: &str) -> Option<Self> {
        let (speaker, text) = match &item.body {
            ItemBody::AssistantMessage { text } => (agent_name, text.as_str()),
            ItemBody::UserMessage { text, .. } => ("You", parse_prompt(text).1),
            _ => return None,
        };
        let reply = Self::new(item.id.0.clone(), speaker, text);
        (!reply.excerpt.is_empty()).then_some(reply)
    }
}

/// Drops bidi/format and C0/C1 control characters, collapses all whitespace and line breaks into
/// single spaces, and truncates safely on both character and UTF-8 byte boundaries.
pub(crate) fn clean(text: &str, max_chars: usize, max_bytes: usize) -> String {
    if max_chars == 0 || max_bytes == 0 {
        return String::new();
    }
    let mut normalized = String::with_capacity(text.len().min(max_bytes + 16));
    for ch in text.chars() {
        if is_dropped_control_or_bidi(ch) {
            continue;
        }
        if ch == '\u{2028}' || ch == '\u{2029}' || ch.is_whitespace() {
            normalized.push(' ');
        } else {
            normalized.push(ch);
        }
    }
    let collapsed = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars && collapsed.len() <= max_bytes {
        return collapsed;
    }
    let ellipsis = '\u{2026}';
    let ellipsis_bytes = ellipsis.len_utf8();
    if max_chars <= 1 || max_bytes <= ellipsis_bytes {
        return prefix_fitting(&collapsed, max_chars, max_bytes).to_owned();
    }
    let target_chars = max_chars - 1;
    let target_bytes = max_bytes - ellipsis_bytes;
    let fitted = prefix_fitting(&collapsed, target_chars, target_bytes);
    let trimmed = if let Some((pos, _)) = fitted.char_indices().rfind(|&(_, c)| c.is_whitespace()) {
        let at_word = fitted[..pos].trim_end();
        if at_word.chars().count() >= (target_chars / 2).max(1)
            || at_word.len() >= (target_bytes / 2).max(1)
        {
            at_word
        } else {
            fitted.trim_end()
        }
    } else {
        fitted.trim_end()
    };
    format!("{trimmed}{ellipsis}")
}

fn is_dropped_control_or_bidi(ch: char) -> bool {
    let v = ch as u32;
    (0x202A..=0x202E).contains(&v)
        || (0x2066..=0x2069).contains(&v)
        || matches!(v, 0x200E | 0x200F | 0x061C | 0xFEFF)
        || (v < 0x20 && !matches!(v, 0x09 | 0x0A | 0x0D))
        || (0x7F..=0x9F).contains(&v)
}

fn prefix_fitting(text: &str, max_chars: usize, max_bytes: usize) -> &str {
    let mut end = 0;
    for (chars, (idx, ch)) in text.char_indices().enumerate() {
        let next = idx + ch.len_utf8();
        if chars >= max_chars || next > max_bytes {
            break;
        }
        end = next;
    }
    &text[..end]
}

/// Converts common Markdown syntax into clean plain text suitable for a 1-line quote excerpt.
pub(crate) fn strip_markdown(input: &str) -> String {
    let mut out = String::with_capacity(input.len().min(1024));
    let mut in_fence = false;
    for raw_line in input.lines() {
        let line = raw_line.trim();
        if line.starts_with("```") || line.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if line.is_empty() {
            continue;
        }
        if in_fence {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(line);
            continue;
        }
        // Strip leading blockquote markers, headings, and list bullets/numbers.
        let mut s = line;
        while let Some(rest) = s.strip_prefix('>') {
            s = rest.trim_start();
        }
        let hashes = s.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) && s.as_bytes().get(hashes) == Some(&b' ') {
            s = s[hashes + 1..].trim_start();
        }
        if let Some(rest) = s
            .strip_prefix("- ")
            .or_else(|| s.strip_prefix("* "))
            .or_else(|| s.strip_prefix("+ "))
        {
            s = rest.trim_start();
            for check in ["[x] ", "[X] ", "[ ] "] {
                if let Some(after) = s.strip_prefix(check) {
                    s = after;
                    break;
                }
            }
        } else {
            let digits = s.bytes().take_while(|b| b.is_ascii_digit()).count();
            if digits > 0
                && digits <= 6
                && matches!(s.as_bytes().get(digits), Some(b'.' | b')'))
                && s.as_bytes().get(digits + 1) == Some(&b' ')
            {
                s = s[digits + 2..].trim_start();
            }
        }
        let stripped = strip_inline_markdown(s);
        if !stripped.is_empty() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&stripped);
        }
    }
    out
}

fn strip_inline_markdown(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        // Images ![alt](url) -> alt, links [label](url) -> label.
        if ch == '!'
            && chars.get(i + 1) == Some(&'[')
            && let Some((label, next_i)) = parse_md_link(&chars, i + 1)
        {
            out.push_str(&label);
            i = next_i;
            continue;
        } else if ch == '['
            && let Some((label, next_i)) = parse_md_link(&chars, i)
        {
            out.push_str(&label);
            i = next_i;
            continue;
        }
        // Inline code ticks and emphasis markers.
        if matches!(ch, '`' | '*' | '~') {
            i += 1;
            continue;
        }
        // Underscore emphasis only at word boundaries so identifiers like `foo_bar` stay intact.
        if ch == '_' {
            let prev_word = i > 0 && chars[i - 1].is_alphanumeric();
            let next_word = chars.get(i + 1).is_some_and(|c| c.is_alphanumeric());
            if prev_word && next_word {
                out.push(ch);
            }
            i += 1;
            continue;
        }
        out.push(ch);
        i += 1;
    }
    out
}

fn parse_md_link(chars: &[char], start: usize) -> Option<(String, usize)> {
    let mut close_bracket = None;
    for (j, &c) in chars.iter().enumerate().skip(start + 1) {
        if c == ']' {
            close_bracket = Some(j);
            break;
        }
    }
    let cb = close_bracket?;
    if chars.get(cb + 1) != Some(&'(') {
        return None;
    }
    let mut close_paren = None;
    for (j, &c) in chars.iter().enumerate().skip(cb + 2) {
        if c == ')' {
            close_paren = Some(j);
            break;
        }
    }
    let cp = close_paren?;
    let label: String = chars[start + 1..cb].iter().collect();
    Some((label, cp + 1))
}

/// Formats the structured prompt prefix sent strictly in the user message text.
pub(crate) fn format_prompt(reply: &ReplyRef, user_text: &str) -> String {
    let speaker = clean(&reply.speaker, MAX_SPEAKER_CHARS, MAX_SPEAKER_BYTES);
    let excerpt = clean(&reply.excerpt, MAX_EXCERPT_CHARS, MAX_EXCERPT_BYTES);
    if speaker.is_empty() || excerpt.is_empty() {
        return user_text.to_owned();
    }
    if user_text.is_empty() {
        format!("{HEADER_PREFIX}{speaker}:\n> {excerpt}")
    } else {
        format!("{HEADER_PREFIX}{speaker}:\n> {excerpt}\n\n{user_text}")
    }
}

/// Strips a leading `Replying to <speaker>:\n> <excerpt>\n\n` header from a user message, returning
/// the parsed [`ReplyRef`] (with empty `message_id`, resolved against the transcript by
/// [`resolve_target`]) and the clean visible message body.
pub(crate) fn parse_prompt(text: &str) -> (Option<ReplyRef>, &str) {
    let Some(after_prefix) = text.strip_prefix(HEADER_PREFIX) else {
        return (None, text);
    };
    let Some((first_line, rest)) = after_prefix.split_once('\n') else {
        return (None, text);
    };
    let Some(raw_speaker) = first_line.strip_suffix(':') else {
        return (None, text);
    };
    let speaker = clean(raw_speaker, MAX_SPEAKER_CHARS, MAX_SPEAKER_BYTES);
    if speaker.is_empty() || raw_speaker.chars().count() > MAX_SPEAKER_CHARS {
        return (None, text);
    }
    let Some(after_quote) = rest.strip_prefix("> ") else {
        return (None, text);
    };
    let (raw_excerpt, body) = match after_quote.split_once("\n\n") {
        Some((quote, body)) if !quote.contains('\n') => (quote, body),
        None if !after_quote.contains('\n') => (after_quote, ""),
        _ => return (None, text),
    };
    let excerpt = clean(raw_excerpt, MAX_EXCERPT_CHARS, MAX_EXCERPT_BYTES);
    if excerpt.is_empty() {
        return (None, text);
    }
    let reply = ReplyRef {
        message_id: String::new(),
        speaker,
        excerpt,
    };
    (Some(reply), body)
}

/// Resolves a [`ReplyRef`] to its target message id within `items` before `before_id`.
///
/// Prefers an exact `message_id` match when present. Across reloads/reopens (where `message_id`
/// is empty or remapped), deterministically matches the nearest preceding message whose speaker
/// and cleaned plain excerpt match. Returns `None` if the target was trimmed or deleted.
pub(crate) fn resolve_target(
    items: &[Item],
    before_id: &ItemId,
    reply: &ReplyRef,
    agent_name: &str,
) -> Option<ItemId> {
    let limit = items
        .iter()
        .position(|item| &item.id == before_id)
        .unwrap_or(items.len());
    let preceding = &items[..limit];

    if !reply.message_id.is_empty()
        && let Some(found) = preceding.iter().find(|it| it.id.0 == reply.message_id)
    {
        return Some(found.id.clone());
    }

    let want_excerpt = reply.excerpt.trim_end_matches('\u{2026}').trim();
    if want_excerpt.is_empty() {
        return None;
    }
    let was_clipped = reply.excerpt.ends_with('\u{2026}');

    // Pass 1: exact speaker + full plain excerpt match (nearest preceding).
    let mut prefix_match: Option<ItemId> = None;
    for item in preceding.iter().rev() {
        let Some(candidate) = ReplyRef::from_item(item, agent_name) else {
            continue;
        };
        if !candidate.speaker.eq_ignore_ascii_case(&reply.speaker) {
            continue;
        }
        if candidate.excerpt == reply.excerpt {
            return Some(item.id.clone());
        }
        if prefix_match.is_none()
            && was_clipped
            && candidate
                .excerpt
                .trim_end_matches('\u{2026}')
                .starts_with(want_excerpt)
        {
            prefix_match = Some(item.id.clone());
        }
    }
    prefix_match
}

/// Docked composer quote bar (`a6` Option A) rendered above the text input when replying.
pub(crate) fn composer_bar(
    reply: &ReplyRef,
    p: &Palette,
    on_cancel: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    let speaker = reply.speaker.clone();
    let excerpt = format!("“{}”", reply.excerpt);
    let summary = format!("Replying to {speaker}: {excerpt}");
    let bar = h_flex()
        .id("composer-reply-bar")
        .w_full()
        .items_center()
        .gap_1p5()
        .px_2p5()
        .py(px(6.))
        .rounded(px(10.))
        .bg(p.muted)
        .border_l_2()
        .border_color(p.red)
        .text_xs()
        .reads(summary)
        .child(
            Icon::new(IconName::Undo2)
                .xsmall()
                .flex_none()
                .text_color(p.red),
        )
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.muted_foreground)
                .child(format!("Replying to {speaker}")),
        )
        .child(
            div()
                .flex_none()
                .text_color(p.faint_foreground)
                .child("\u{b7}"),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(p.muted_foreground)
                .child(excerpt),
        )
        .child(
            div()
                .id("composer-reply-cancel")
                .flex_none()
                .cursor_pointer()
                .p(px(2.))
                .rounded(px(5.))
                .text_color(p.muted_foreground)
                .hover(|d| d.bg(p.hover).text_color(p.foreground))
                .says("Cancel reply")
                .child(Icon::new(IconName::X).xsmall())
                .on_click(on_cancel),
        );
    #[cfg(all(test, feature = "test-support"))]
    let bar = bar.debug_selector(|| "reply quote bar".into());
    bar.into_any_element()
}

/// Delicate curved ink tether (`a9` Option A) anchored above a sent user bubble.
///
/// When `target` is `Some`, clicking jumps to and briefly highlights the target message.
/// When `target` is `None` (trimmed or deleted), the tether stays readable in a muted dashed
/// non-interactive state.
pub(crate) fn ink_tether(
    item_id: &ItemId,
    reply: &ReplyRef,
    target: Option<ItemId>,
    p: &Palette,
    on_jump: impl Fn(ItemId, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    let is_live = target.is_some();
    let label = format!("{} · {}", reply.speaker, reply.excerpt);
    let piece = if is_live {
        &aere_ink::TETHER
    } else {
        &aere_ink::TETHER_TRIMMED
    };
    let line_color = if is_live {
        p.muted_foreground.opacity(0.65)
    } else {
        p.faint_foreground.opacity(0.65)
    };
    let text_color = if is_live {
        p.muted_foreground
    } else {
        p.faint_foreground
    };
    let row = h_flex()
        .id(SharedString::from(format!("reply-tether-{}", item_id)))
        .max_w(relative(0.82))
        .items_end()
        .justify_end()
        .gap(px(3.))
        .pr(px(16.))
        .mb(px(-5.))
        .text_xs()
        .text_color(text_color)
        .child(
            h_flex()
                .min_w_0()
                .items_center()
                .gap_1()
                .pb(px(9.))
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(reply.speaker.clone()),
                )
                .child(div().min_w_0().truncate().child(reply.excerpt.clone())),
        )
        .child(div().flex_none().child(ink::mark(piece, line_color)));
    #[cfg(all(test, feature = "test-support"))]
    let row = row.debug_selector(move || {
        if is_live {
            "reply ink tether".into()
        } else {
            "reply ink tether trimmed".into()
        }
    });
    match target {
        Some(target_id) => row
            .cursor_pointer()
            .hover(|d| d.text_color(p.red))
            .says(format!("Jump to message from {label}"))
            .on_click(move |_, window, cx| on_jump(target_id.clone(), window, cx))
            .into_any_element(),
        None => row
            .reads(format!("Original message unavailable: {label}"))
            .into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn make_item(id: &str, body: serde_json::Value) -> Item {
        serde_json::from_value(json!({
            "id": id,
            "thread_id": "t",
            "turn_id": null,
            "ordinal": 0,
            "status": "completed",
            "updated_at_ms": 0,
            "body": body,
        }))
        .unwrap()
    }

    #[test]
    fn strip_markdown_removes_syntax_but_keeps_identifiers() {
        let md = "## Summary\n\n- [x] Fixed `foo_bar` in [PR 42](https://example.com/42)\n- **Bold** and *italic*\n\n```rust\nlet x = 1;\n```";
        assert_eq!(
            strip_markdown(md),
            "Summary Fixed foo_bar in PR 42 Bold and italic let x = 1;"
        );
    }

    #[test]
    fn clean_strips_bidi_and_control_and_truncates_safely() {
        let dirty = "Hello\u{202e}\u{0007}\n\tworld   \u{200f}here";
        assert_eq!(clean(dirty, 80, 160), "Hello world here");

        let long = "alpha beta gamma delta epsilon zeta";
        let clipped = clean(long, 18, 40);
        assert!(clipped.ends_with('\u{2026}'));
        assert!(clipped.chars().count() <= 18);

        let emoji = "🙂🙂🙂🙂🙂🙂";
        let byte_clipped = clean(emoji, 20, 12);
        assert!(byte_clipped.len() <= 12);
        assert!(byte_clipped.ends_with('\u{2026}'));
    }

    #[test]
    fn format_and_parse_round_trip_and_strip_raw_prefix() {
        let reply = ReplyRef::new("m1", "Antigravity", "Here's **where** everything stands.");
        let sent = format_prompt(&reply, "Yes, go ahead!");
        assert_eq!(
            sent,
            "Replying to Antigravity:\n> Here's where everything stands.\n\nYes, go ahead!"
        );
        let (parsed, body) = parse_prompt(&sent);
        let parsed = parsed.expect("header should parse");
        assert_eq!(parsed.speaker, "Antigravity");
        assert_eq!(parsed.excerpt, "Here's where everything stands.");
        assert_eq!(body, "Yes, go ahead!");
    }

    #[test]
    fn parse_prompt_rejects_malformed_or_ordinary_messages() {
        for text in [
            "Normal message",
            "Replying to someone without colon\n> hi\n\nbody",
            "Replying to :\n> hi\n\nbody",
            "Replying to Bob:\nnot a quote\n\nbody",
            "Replying to Bob:\n> \n\nbody",
            "Replying to Bob:\n> line1\nline2\n\nbody",
            &format!(
                "Replying to {}:\n> hi\n\nbody",
                "A".repeat(MAX_SPEAKER_CHARS + 5)
            ),
        ] {
            let (parsed, body) = parse_prompt(text);
            assert!(parsed.is_none(), "should reject: {text:?}");
            assert_eq!(body, text);
        }
    }

    #[test]
    fn resolve_target_prefers_exact_id_and_remaps_after_reload() {
        let items = vec![
            make_item(
                "i1",
                json!({"kind": "assistant_message", "text": "First **answer** here."}),
            ),
            make_item(
                "i2",
                json!({"kind": "user_message", "text": "Follow up question"}),
            ),
            make_item(
                "i3",
                json!({"kind": "assistant_message", "text": "Second answer with details."}),
            ),
            make_item(
                "i4",
                json!({"kind": "user_message", "text": "Replying to Codex:\n> First answer here.\n\nThanks"}),
            ),
        ];
        // Reloaded reply has empty message_id: remaps deterministically to i1.
        let (reloaded, _) = parse_prompt(match &items[3].body {
            ItemBody::UserMessage { text, .. } => text,
            _ => unreachable!(),
        });
        let reloaded = reloaded.unwrap();
        assert_eq!(
            resolve_target(&items, &ItemId("i4".into()), &reloaded, "Codex"),
            Some(ItemId("i1".into()))
        );
        // Exact id match wins.
        let exact = ReplyRef::new("i3", "Codex", "Different text");
        assert_eq!(
            resolve_target(&items, &ItemId("i4".into()), &exact, "Codex"),
            Some(ItemId("i3".into()))
        );
        // Trimmed/deleted target gracefully yields None.
        let missing = ReplyRef::new("", "Codex", "Deleted message from earlier");
        assert_eq!(
            resolve_target(&items, &ItemId("i4".into()), &missing, "Codex"),
            None
        );
    }

    #[test]
    fn resolve_target_picks_nearest_preceding_and_ignores_future_items() {
        let items = vec![
            make_item(
                "a1",
                json!({"kind": "assistant_message", "text": "Same line"}),
            ),
            make_item(
                "a2",
                json!({"kind": "assistant_message", "text": "Same line"}),
            ),
            make_item("u3", json!({"kind": "user_message", "text": "reply"})),
            make_item(
                "a4",
                json!({"kind": "assistant_message", "text": "Same line"}),
            ),
        ];
        let r = ReplyRef::new("", "Codex", "Same line");
        assert_eq!(
            resolve_target(&items, &ItemId("u3".into()), &r, "Codex"),
            Some(ItemId("a2".into()))
        );
    }
}
