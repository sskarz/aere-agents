// Changed for Aere Agents: new here.
//! Reply-to-message quote bar (`a6` Option A) and sent-reply ink tether (`a9` Option A).
//!
//! When the person replies to a specific message, the composer docks a clearable quote bar above
//! the input. Sending attaches typed provenance (`MessageFrom::Reply { target, speaker, excerpt }`)
//! persisted with the message, and prepends a structured plain-text header strictly in the prompt
//! body:
//!
//! ```text
//! Replying to <speaker>:
//! > <excerpt>
//!
//! <user message>
//! ```
//!
//! No CLI flags, system prompts, or harness settings are touched. Display, screen-reader text,
//! and tether rendering are gated strictly on `MessageFrom::Reply` provenance: an ordinary message
//! that happens to start with literal `"Replying to Bob:\n> hi\n\nbody"` is never stripped or
//! turned into a tether. [`resolve_target`] matches strictly by persisted `target` item id, so
//! replying to the first of two identical messages always jumps to the first, and trimmed/deleted
//! targets gracefully render in a muted dashed non-interactive state.

use crate::ink;
use crate::reader::Says as _;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::{
    AnyElement, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, div, px, relative,
};
use loft_protocol::{Item, ItemBody, ItemId, MessageFrom, ReplyMeta};

pub(crate) const MAX_SPEAKER_CHARS: usize = 60;
pub(crate) const MAX_SPEAKER_BYTES: usize = 120;
pub(crate) const MAX_EXCERPT_CHARS: usize = 160;
pub(crate) const MAX_EXCERPT_BYTES: usize = 320;
const HEADER_PREFIX: &str = "Replying to ";

/// A provenanced reference from a user message (or draft reply) to an earlier message in the same chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyRef {
    /// Exact persisted target item id.
    pub message_id: String,
    /// Short single-line speaker label ("You", "Claude Code", "Codex", etc.).
    pub speaker: String,
    /// Clean Markdown-stripped single-line plain excerpt.
    pub excerpt: String,
}

impl ReplyRef {
    pub(crate) fn new(message_id: impl Into<String>, speaker: &str, text: &str) -> Self {
        // Bound Markdown stripping to a small prefix past the excerpt cap so
        // replying to a long message never scans or allocates the whole body.
        let plain = strip_markdown_bounded(text, MAX_EXCERPT_CHARS, MAX_EXCERPT_BYTES);
        Self {
            message_id: message_id.into(),
            speaker: clean(speaker, MAX_SPEAKER_CHARS, MAX_SPEAKER_BYTES),
            excerpt: clean(&plain, MAX_EXCERPT_CHARS, MAX_EXCERPT_BYTES),
        }
    }

    pub(crate) fn to_meta(&self) -> ReplyMeta {
        ReplyMeta {
            target: ItemId(self.message_id.clone()),
            speaker: clean(&self.speaker, MAX_SPEAKER_CHARS, MAX_SPEAKER_BYTES),
            excerpt: clean(&self.excerpt, MAX_EXCERPT_CHARS, MAX_EXCERPT_BYTES),
        }
    }

    /// Reads typed reply provenance strictly from `MessageFrom::Reply`.
    /// Returns `None` for ordinary user messages (`from: None`) regardless of text content.
    pub(crate) fn from_message_from(from: Option<&MessageFrom>) -> Option<Self> {
        let MessageFrom::Reply {
            target,
            speaker,
            excerpt,
        } = from?
        else {
            return None;
        };
        let speaker = clean(speaker, MAX_SPEAKER_CHARS, MAX_SPEAKER_BYTES);
        let excerpt = clean(excerpt, MAX_EXCERPT_CHARS, MAX_EXCERPT_BYTES);
        if target.0.is_empty() || speaker.is_empty() || excerpt.is_empty() {
            return None;
        }
        Some(Self {
            message_id: target.0.clone(),
            speaker,
            excerpt,
        })
    }

    pub(crate) fn from_item(item: &Item, agent_name: &str) -> Option<Self> {
        let (speaker, text) = match &item.body {
            ItemBody::AssistantMessage { text } => (agent_name, text.as_str()),
            ItemBody::UserMessage { text, from, .. } => {
                let body = match Self::from_message_from(from.as_ref()) {
                    Some(reply) => strip_prompt_prefix(text, &reply),
                    None => text.as_str(),
                };
                ("You", body)
            }
            _ => return None,
        };
        let reply = Self::new(item.id.0.clone(), speaker, text);
        (!reply.excerpt.is_empty()).then_some(reply)
    }
}

/// Fast check for whether `item` has non-empty replyable text, stopping as soon
/// as a single visible excerpt character is found. Used on every render frame
/// so the hover-only Reply button does not strip full messages on every paint.
pub(crate) fn has_reply_content(item: &Item) -> bool {
    let text = match &item.body {
        ItemBody::AssistantMessage { text } => text.as_str(),
        ItemBody::UserMessage { text, from, .. } => {
            match ReplyRef::from_message_from(from.as_ref()) {
                Some(reply) => strip_prompt_prefix(text, &reply),
                None => text.as_str(),
            }
        }
        _ => return false,
    };
    if text.trim().is_empty() {
        return false;
    }
    let sample = strip_markdown_bounded(text, 1, 4);
    sample
        .chars()
        .any(|ch| !is_dropped_control_or_bidi(ch) && !is_collapsed_space(ch))
}

fn is_collapsed_space(ch: char) -> bool {
    ch == '\u{2028}' || ch == '\u{2029}' || ch.is_whitespace()
}

/// Drops bidi/format and C0/C1 control characters, collapses all whitespace and line breaks into
/// single spaces, and truncates safely on both character and UTF-8 byte boundaries.
pub(crate) fn clean(text: &str, max_chars: usize, max_bytes: usize) -> String {
    if max_chars == 0 || max_bytes == 0 {
        return String::new();
    }
    // Single streaming pass: collapse whitespace and stop once we know whether
    // the output overflows `max_chars` or `max_bytes`.
    let mut collapsed = String::with_capacity(text.len().min(max_bytes + 4));
    let mut chars_count = 0usize;
    let mut pending_space = false;
    let mut overflowed = false;
    for ch in text.chars() {
        if is_dropped_control_or_bidi(ch) {
            continue;
        }
        if is_collapsed_space(ch) {
            if !collapsed.is_empty() {
                pending_space = true;
            }
            continue;
        }
        let add_space = usize::from(pending_space);
        let next_chars = chars_count + add_space + 1;
        let next_bytes = collapsed.len() + add_space + ch.len_utf8();
        if next_chars > max_chars || next_bytes > max_bytes {
            overflowed = true;
            break;
        }
        if pending_space {
            collapsed.push(' ');
            chars_count += 1;
            pending_space = false;
        }
        collapsed.push(ch);
        chars_count += 1;
    }
    if !overflowed {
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

/// Converts common Markdown syntax into clean plain text suitable for a 1-line quote excerpt,
/// preserving literal contents inside backtick code spans and fenced blocks.
pub(crate) fn strip_markdown(input: &str) -> String {
    strip_markdown_inner(input, usize::MAX, usize::MAX)
}

/// Bounded variant of [`strip_markdown`] that stops once enough visible content
/// has been collected to satisfy `clean(..., max_chars, max_bytes)`.
fn strip_markdown_bounded(input: &str, max_chars: usize, max_bytes: usize) -> String {
    strip_markdown_inner(
        input,
        max_chars.saturating_add(32),
        max_bytes.saturating_add(128),
    )
}

fn strip_markdown_inner(input: &str, char_limit: usize, byte_limit: usize) -> String {
    let mut out = String::with_capacity(input.len().min(byte_limit.min(1024)));
    let mut visible_chars = 0usize;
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
            visible_chars += line
                .chars()
                .filter(|&c| !is_dropped_control_or_bidi(c) && !is_collapsed_space(c))
                .count();
            if visible_chars >= char_limit || out.len() >= byte_limit {
                break;
            }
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
            visible_chars += stripped
                .chars()
                .filter(|&c| !is_dropped_control_or_bidi(c) && !is_collapsed_space(c))
                .count();
            out.push_str(&stripped);
            if visible_chars >= char_limit || out.len() >= byte_limit {
                break;
            }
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
        // Backtick code spans (any run length `k`): preserve interior literally.
        if ch == '`' {
            let mut ticks = 0;
            while chars.get(i + ticks) == Some(&'`') {
                ticks += 1;
            }
            let start = i + ticks;
            let mut found = None;
            let mut j = start;
            while j + ticks <= chars.len() {
                if chars[j..j + ticks].iter().all(|&c| c == '`')
                    && chars.get(j + ticks) != Some(&'`')
                {
                    found = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(end) = found {
                let inner: String = chars[start..end].iter().collect();
                let inner = if ticks >= 2
                    && inner.len() >= 2
                    && inner.starts_with(' ')
                    && inner.ends_with(' ')
                {
                    &inner[1..inner.len() - 1]
                } else {
                    inner.as_str()
                };
                out.push_str(inner);
                i = end + ticks;
                continue;
            }
            // Unmatched backtick run: keep verbatim.
            for _ in 0..ticks {
                out.push('`');
            }
            i += ticks;
            continue;
        }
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
        // Emphasis markers outside code spans.
        if matches!(ch, '*' | '~') {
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

/// Strips the exact leading `Replying to <speaker>:\r?\n> <excerpt>` header for a message
/// carrying verified `MessageFrom::Reply` provenance. Handles both LF and CRLF delimiters.
/// Leaves `text` untouched if the prefix does not match `reply`.
pub(crate) fn strip_prompt_prefix<'a>(text: &'a str, reply: &ReplyRef) -> &'a str {
    let Some(after_prefix) = text.strip_prefix(HEADER_PREFIX) else {
        return text;
    };
    let Some((first_line, rest)) = split_line_ending(after_prefix) else {
        return text;
    };
    let Some(raw_speaker) = first_line.strip_suffix(':') else {
        return text;
    };
    if clean(raw_speaker, MAX_SPEAKER_CHARS, MAX_SPEAKER_BYTES) != reply.speaker {
        return text;
    }
    let Some(after_quote) = rest.strip_prefix("> ") else {
        return text;
    };
    let (raw_excerpt, body) = match split_line_ending(after_quote) {
        Some((quote, after_first_eol)) => {
            if let Some(after_blank) = after_first_eol
                .strip_prefix("\r\n")
                .or_else(|| after_first_eol.strip_prefix('\n'))
            {
                (quote, after_blank)
            } else {
                return text;
            }
        }
        None => (after_quote, ""),
    };
    if clean(raw_excerpt, MAX_EXCERPT_CHARS, MAX_EXCERPT_BYTES) != reply.excerpt {
        return text;
    }
    body
}

/// Splits `s` at the first `\r\n` or `\n` delimiter.
fn split_line_ending(s: &str) -> Option<(&str, &str)> {
    let idx = s.find('\n')?;
    let line = s[..idx].strip_suffix('\r').unwrap_or(&s[..idx]);
    Some((line, &s[idx + 1..]))
}

/// Resolves a provenanced [`ReplyRef`] strictly by its persisted `message_id` among items
/// preceding `before_id`. Never falls back to excerpt matching, so duplicate messages remain
/// unambiguously distinct. Returns `None` if the target was trimmed or deleted.
pub(crate) fn resolve_target(
    items: &[Item],
    before_id: &ItemId,
    reply: &ReplyRef,
) -> Option<ItemId> {
    if reply.message_id.is_empty() {
        return None;
    }
    let limit = items
        .iter()
        .position(|item| &item.id == before_id)
        .unwrap_or(items.len());
    items[..limit]
        .iter()
        .find(|it| it.id.0 == reply.message_id)
        .map(|it| it.id.clone())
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
    fn strip_markdown_preserves_literal_code_spans() {
        assert_eq!(
            strip_markdown("Check `a*b` and **c*d**"),
            "Check a*b and cd"
        );
        assert_eq!(
            strip_markdown("Use ``foo *bar* _baz_`` literally"),
            "Use foo *bar* _baz_ literally"
        );
        assert_eq!(
            strip_markdown("Syntax `[a](b)` stays"),
            "Syntax [a](b) stays"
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
    fn ordinary_literal_reply_text_without_provenance_is_untouched() {
        let literal = "Replying to Bob:\n> hi\n\nbody";
        assert!(ReplyRef::from_message_from(None).is_none());
        let item = make_item("u1", json!({"kind": "user_message", "text": literal}));
        let reply_ref = ReplyRef::from_item(&item, "Codex").unwrap();
        assert_eq!(reply_ref.excerpt, "Replying to Bob: hi body");
    }

    #[test]
    fn strip_prompt_prefix_handles_lf_and_crlf_and_requires_match() {
        let reply = ReplyRef::new("m1", "Antigravity", "Here's **where** everything stands.");
        let lf = format_prompt(&reply, "Yes, go ahead!");
        assert_eq!(strip_prompt_prefix(&lf, &reply), "Yes, go ahead!");

        let crlf =
            "Replying to Antigravity:\r\n> Here's where everything stands.\r\n\r\nYes, CRLF!";
        assert_eq!(strip_prompt_prefix(crlf, &reply), "Yes, CRLF!");

        let header_only = "Replying to Antigravity:\r\n> Here's where everything stands.";
        assert_eq!(strip_prompt_prefix(header_only, &reply), "");

        // Mismatched speaker or excerpt leaves the text intact.
        let other = "Replying to Bob:\n> hi\n\nbody";
        assert_eq!(strip_prompt_prefix(other, &reply), other);
    }

    #[test]
    fn resolve_target_matches_exact_id_only_even_with_duplicate_excerpts() {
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
        // Replying to the first of two identical messages jumps to a1, not a2.
        let first = ReplyRef::new("a1", "Codex", "Same line");
        assert_eq!(
            resolve_target(&items, &ItemId("u3".into()), &first),
            Some(ItemId("a1".into()))
        );
        // Deleted/trimmed target yields None even when another item has identical text.
        let missing = ReplyRef::new("a0", "Codex", "Same line");
        assert_eq!(resolve_target(&items, &ItemId("u3".into()), &missing), None);
        // Future item is never targeted.
        let future = ReplyRef::new("a4", "Codex", "Same line");
        assert_eq!(resolve_target(&items, &ItemId("u3".into()), &future), None);
        // Provenance round-trips through MessageFrom::Reply.
        let from = MessageFrom::Reply {
            target: ItemId("a1".into()),
            speaker: first.speaker.clone(),
            excerpt: first.excerpt.clone(),
        };
        let restored = ReplyRef::from_message_from(Some(&from)).unwrap();
        assert_eq!(restored, first);
    }

    #[test]
    fn has_reply_content_matches_from_item_without_scanning_whole_message() {
        let empty = make_item(
            "e1",
            json!({"kind": "assistant_message", "text": "   \n***\n"}),
        );
        assert!(!has_reply_content(&empty));
        assert!(ReplyRef::from_item(&empty, "Codex").is_none());

        let long = format!("**Hello** world\n\n{}", "paragraph ".repeat(2_000));
        let msg = make_item("a1", json!({"kind": "assistant_message", "text": long}));
        assert!(has_reply_content(&msg));
        let reply = ReplyRef::from_item(&msg, "Codex").unwrap();
        assert!(reply.excerpt.starts_with("Hello world"));
        assert!(reply.excerpt.chars().count() <= MAX_EXCERPT_CHARS);
        assert!(reply.excerpt.len() <= MAX_EXCERPT_BYTES);
    }
}
