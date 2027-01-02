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
        Self {
            message_id: message_id.into(),
            speaker: clean(speaker, MAX_SPEAKER_CHARS, MAX_SPEAKER_BYTES),
            excerpt: clean_markdown(text, MAX_EXCERPT_CHARS, MAX_EXCERPT_BYTES),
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
/// as a single cleaned visible excerpt character is found. Used on every render
/// frame so the hover-only Reply button does not strip full messages on every paint.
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
    let mut buf = CleanedBuffer::presence();
    strip_markdown_into(text, &mut buf);
    !buf.out.is_empty()
}

fn is_collapsed_space(ch: char) -> bool {
    ch == '\u{2028}' || ch == '\u{2029}' || ch.is_whitespace()
}

/// Streaming cleaner that drops bidi/control characters, collapses whitespace,
/// and stops as soon as the cleaned output exceeds `max_chars` or `max_bytes`.
struct CleanedBuffer {
    out: String,
    max_chars: usize,
    max_bytes: usize,
    chars_count: usize,
    pending_space: bool,
    overflowed: bool,
    stop_on_first: bool,
}

impl CleanedBuffer {
    fn new(max_chars: usize, max_bytes: usize) -> Self {
        Self {
            out: String::with_capacity(max_bytes.min(384)),
            max_chars,
            max_bytes,
            chars_count: 0,
            pending_space: false,
            overflowed: max_chars == 0 || max_bytes == 0,
            stop_on_first: false,
        }
    }

    fn presence() -> Self {
        Self {
            out: String::with_capacity(4),
            max_chars: 1,
            max_bytes: 4,
            chars_count: 0,
            pending_space: false,
            overflowed: false,
            stop_on_first: true,
        }
    }

    fn is_full(&self) -> bool {
        self.overflowed
    }

    fn mark_break(&mut self) {
        if !self.out.is_empty() {
            self.pending_space = true;
        }
    }

    fn push_char(&mut self, ch: char) {
        if self.overflowed || is_dropped_control_or_bidi(ch) {
            return;
        }
        if is_collapsed_space(ch) {
            self.mark_break();
            return;
        }
        let add_space = usize::from(self.pending_space);
        let next_chars = self.chars_count.saturating_add(add_space + 1);
        let next_bytes = self.out.len().saturating_add(add_space + ch.len_utf8());
        if next_chars > self.max_chars || next_bytes > self.max_bytes {
            self.overflowed = true;
            return;
        }
        if self.pending_space {
            self.out.push(' ');
            self.chars_count += 1;
            self.pending_space = false;
        }
        self.out.push(ch);
        self.chars_count += 1;
        if self.stop_on_first {
            self.overflowed = true;
        }
    }

    fn push_str(&mut self, text: &str) {
        for ch in text.chars() {
            self.push_char(ch);
            if self.overflowed {
                break;
            }
        }
    }

    fn finish(self) -> String {
        if self.max_chars == 0 || self.max_bytes == 0 {
            return String::new();
        }
        if !self.overflowed {
            return self.out;
        }
        let ellipsis = '\u{2026}';
        let ellipsis_bytes = ellipsis.len_utf8();
        if self.max_chars <= 1 || self.max_bytes <= ellipsis_bytes {
            return prefix_fitting(&self.out, self.max_chars, self.max_bytes).to_owned();
        }
        let target_chars = self.max_chars - 1;
        let target_bytes = self.max_bytes - ellipsis_bytes;
        let fitted = prefix_fitting(&self.out, target_chars, target_bytes);
        let trimmed =
            if let Some((pos, _)) = fitted.char_indices().rfind(|&(_, c)| c.is_whitespace()) {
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
}

/// Drops bidi/format and C0/C1 control characters, collapses all whitespace and line breaks into
/// single spaces, and truncates safely on both character and UTF-8 byte boundaries.
pub(crate) fn clean(text: &str, max_chars: usize, max_bytes: usize) -> String {
    let mut buf = CleanedBuffer::new(max_chars, max_bytes);
    buf.push_str(text);
    buf.finish()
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
#[cfg(test)]
pub(crate) fn strip_markdown(input: &str) -> String {
    clean_markdown(input, usize::MAX, usize::MAX)
}

fn clean_markdown(input: &str, max_chars: usize, max_bytes: usize) -> String {
    let mut buf = CleanedBuffer::new(max_chars, max_bytes);
    strip_markdown_into(input, &mut buf);
    buf.finish()
}

/// Maximum lookahead within a line when pairing a backtick code span or
/// Markdown link/image, so an unmatched `` ` `` or `[` on a 100 KB unbroken
/// line never scans to EOF.
const MAX_INLINE_LOOKAHEAD_BYTES: usize = 512;

fn is_line_end(s: &str) -> bool {
    s.is_empty() || s.starts_with('\n') || s.starts_with("\r\n")
}

fn trim_line_start(s: &str) -> &str {
    let bytes = s.as_bytes();
    for (idx, ch) in s.char_indices() {
        if ch == '\n' || (ch == '\r' && bytes.get(idx + 1) == Some(&b'\n')) || !ch.is_whitespace() {
            return &s[idx..];
        }
    }
    ""
}

fn skip_line_ending(s: &str) -> &str {
    s.strip_prefix("\r\n")
        .or_else(|| s.strip_prefix('\n'))
        .unwrap_or(s)
}

fn skip_rest_of_line(s: &str) -> &str {
    match s.find('\n') {
        Some(nl) => &s[nl + 1..],
        None => "",
    }
}

/// Streams Markdown lines directly from `input` without calling `str::lines()`
/// (which scans to the next newline before yielding) and returns the maximum
/// byte offset inspected in `input` (including inline lookahead).
fn strip_markdown_into(input: &str, out: &mut CleanedBuffer) -> usize {
    let total = input.len();
    let mut rest = input;
    let mut max_scanned = 0usize;
    let mut in_fence = false;
    while !rest.is_empty() && !out.is_full() {
        rest = trim_line_start(rest);
        max_scanned = max_scanned.max(total - rest.len());
        if rest.is_empty() {
            break;
        }
        if let Some(after) = rest
            .strip_prefix("\r\n")
            .or_else(|| rest.strip_prefix('\n'))
        {
            rest = after;
            max_scanned = max_scanned.max(total - rest.len());
            continue;
        }
        if rest.starts_with("```") || rest.starts_with("~~~") {
            in_fence = !in_fence;
            rest = skip_rest_of_line(rest);
            max_scanned = max_scanned.max(total - rest.len());
            continue;
        }
        out.mark_break();
        if in_fence {
            let bytes = rest.as_bytes();
            let mut consumed = 0;
            for (idx, ch) in rest.char_indices() {
                if ch == '\n' || (ch == '\r' && bytes.get(idx + 1) == Some(&b'\n')) {
                    consumed = idx;
                    break;
                }
                out.push_char(ch);
                consumed = idx + ch.len_utf8();
                if out.is_full() {
                    break;
                }
            }
            rest = &rest[consumed..];
            max_scanned = max_scanned.max(total - rest.len());
            if !out.is_full() {
                rest = skip_line_ending(rest);
                max_scanned = max_scanned.max(total - rest.len());
            }
            continue;
        }
        // Strip leading blockquote markers, headings, and list bullets/numbers.
        // Preserve marker-only lines like `"- "` or `"## "` (which trimmed to
        // `"-"` / `"##"` previously) by requiring content after the marker.
        let mut s = rest;
        while let Some(after) = s.strip_prefix('>') {
            s = trim_line_start(after);
        }
        let hashes = s.bytes().take(7).take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) && s.as_bytes().get(hashes) == Some(&b' ') {
            let after = trim_line_start(&s[hashes + 1..]);
            if !is_line_end(after) {
                s = after;
            }
        }
        if let Some(after) = s
            .strip_prefix("- ")
            .or_else(|| s.strip_prefix("* "))
            .or_else(|| s.strip_prefix("+ "))
        {
            let after = trim_line_start(after);
            if !is_line_end(after) {
                s = after;
                for check in ["[x] ", "[X] ", "[ ] "] {
                    if let Some(after_check) = s.strip_prefix(check) {
                        let after_check_ws = trim_line_start(after_check);
                        if !is_line_end(after_check_ws) {
                            s = after_check;
                        }
                        break;
                    }
                }
            }
        } else {
            let digits = s.bytes().take(7).take_while(|b| b.is_ascii_digit()).count();
            if digits > 0
                && digits <= 6
                && matches!(s.as_bytes().get(digits), Some(b'.' | b')'))
                && s.as_bytes().get(digits + 1) == Some(&b' ')
            {
                let after = trim_line_start(&s[digits + 2..]);
                if !is_line_end(after) {
                    s = after;
                }
            }
        }
        let line_offset = total - s.len();
        let (consumed, line_scanned) = strip_inline_markdown_into(s, out);
        max_scanned = max_scanned.max(line_offset + line_scanned);
        rest = &s[consumed..];
        if !out.is_full() {
            rest = skip_line_ending(rest);
            max_scanned = max_scanned.max(total - rest.len());
        }
    }
    max_scanned
}

fn find_closing_backticks(s: &str, ticks: usize) -> (Option<usize>, usize) {
    let bytes = s.as_bytes();
    let limit = bytes.len().min(MAX_INLINE_LOOKAHEAD_BYTES);
    let mut j = 0;
    while j < limit {
        match bytes[j] {
            b'\n' => return (None, j + 1),
            b'\r' if bytes.get(j + 1) == Some(&b'\n') => return (None, j + 2),
            b'`' => {
                let run_len = bytes[j..limit].iter().take_while(|&&b| b == b'`').count();
                if run_len >= ticks {
                    return (Some(j + run_len - ticks), j + run_len);
                }
                j += run_len;
            }
            _ => j += 1,
        }
    }
    (None, j)
}

fn strip_inline_markdown_into(line: &str, out: &mut CleanedBuffer) -> (usize, usize) {
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut max_scanned = 0usize;
    while i < line.len() && !out.is_full() {
        if bytes[i] == b'\n' || (bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n')) {
            max_scanned = max_scanned.max(i);
            break;
        }
        let Some(ch) = line[i..].chars().next() else {
            break;
        };
        // Backtick code spans (any run length `k`): preserve interior literally.
        if ch == '`' {
            let tick_limit = bytes.len().min(i + MAX_INLINE_LOOKAHEAD_BYTES);
            let ticks = bytes[i..tick_limit]
                .iter()
                .take_while(|&&b| b == b'`')
                .count();
            let start = i + ticks;
            let (found, lookahead) = if ticks < MAX_INLINE_LOOKAHEAD_BYTES {
                find_closing_backticks(&line[start..], ticks)
            } else {
                (None, 0)
            };
            max_scanned = max_scanned.max(start + lookahead);
            if let Some(rel_end) = found {
                let end = start + rel_end;
                let inner = &line[start..end];
                let inner = if ticks >= 2
                    && inner.len() >= 2
                    && inner.starts_with(' ')
                    && inner.ends_with(' ')
                {
                    &inner[1..inner.len() - 1]
                } else {
                    inner
                };
                out.push_str(inner);
                i = end + ticks;
                continue;
            }
            // Unmatched backtick run: keep verbatim.
            for _ in 0..ticks {
                out.push_char('`');
                if out.is_full() {
                    break;
                }
            }
            i += ticks;
            max_scanned = max_scanned.max(i);
            continue;
        }
        // Images ![alt](url) -> alt, links [label](url) -> label.
        if ch == '!' && bytes.get(i + 1) == Some(&b'[') {
            let (found, scanned_end) = parse_md_link(line, i + 1);
            max_scanned = max_scanned.max(scanned_end);
            if let Some((label, next_i)) = found {
                out.push_str(label);
                i = next_i;
                continue;
            }
        } else if ch == '[' {
            let (found, scanned_end) = parse_md_link(line, i);
            max_scanned = max_scanned.max(scanned_end);
            if let Some((label, next_i)) = found {
                out.push_str(label);
                i = next_i;
                continue;
            }
        }
        // Emphasis markers outside code spans.
        if matches!(ch, '*' | '~') {
            i += 1;
            max_scanned = max_scanned.max(i);
            continue;
        }
        // Underscore emphasis only at word boundaries so identifiers like `foo_bar` stay intact.
        if ch == '_' {
            let prev_word = line[..i]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric);
            let next_word = line[i + 1..]
                .chars()
                .next()
                .is_some_and(char::is_alphanumeric);
            if prev_word && next_word {
                out.push_char(ch);
            }
            i += 1;
            max_scanned = max_scanned.max(i);
            continue;
        }
        out.push_char(ch);
        i += ch.len_utf8();
        max_scanned = max_scanned.max(i);
    }
    (i, max_scanned)
}

fn parse_md_link(line: &str, start: usize) -> (Option<(&str, usize)>, usize) {
    let bytes = line.as_bytes();
    let limit = bytes.len().min(start + 1 + MAX_INLINE_LOOKAHEAD_BYTES);
    let mut cb = start + 1;
    while cb < limit {
        match bytes[cb] {
            b'\n' => return (None, cb + 1),
            b'\r' if bytes.get(cb + 1) == Some(&b'\n') => return (None, cb + 2),
            b']' => break,
            _ => cb += 1,
        }
    }
    if cb >= limit || bytes.get(cb) != Some(&b']') || bytes.get(cb + 1) != Some(&b'(') {
        return (None, cb.min(bytes.len()));
    }
    let mut cp = cb + 2;
    while cp < limit {
        match bytes[cp] {
            b'\n' => return (None, cp + 1),
            b'\r' if bytes.get(cp + 1) == Some(&b'\n') => return (None, cp + 2),
            b')' => return (Some((&line[start + 1..cb], cp + 1)), cp + 1),
            _ => cp += 1,
        }
    }
    (None, cp.min(bytes.len()))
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

        // 200 invisible U+200E bidi marks before visible text must never trip the stopping cap.
        let bidi_fenced = format!("```\n{}\nHello\n```", "\u{200e}".repeat(200));
        let bidi_msg = make_item(
            "b1",
            json!({"kind": "assistant_message", "text": bidi_fenced}),
        );
        assert!(has_reply_content(&bidi_msg));
        assert_eq!(
            ReplyRef::from_item(&bidi_msg, "Codex").unwrap().excerpt,
            "Hello"
        );

        let bidi_plain = format!("{}\nHello", "\u{200e}".repeat(200));
        let bidi_plain_msg = make_item(
            "b2",
            json!({"kind": "assistant_message", "text": bidi_plain}),
        );
        assert!(has_reply_content(&bidi_plain_msg));
        assert_eq!(
            ReplyRef::from_item(&bidi_plain_msg, "Codex")
                .unwrap()
                .excerpt,
            "Hello"
        );

        // Giant single-line message stops early without scanning the 100 KB line.
        let huge_line = "word ".repeat(20_000);
        let mut presence = CleanedBuffer::presence();
        let presence_scanned = strip_markdown_into(&huge_line, &mut presence);
        assert_eq!(presence.out, "w");
        assert_eq!(presence_scanned, 1);

        let mut excerpt_buf = CleanedBuffer::new(MAX_EXCERPT_CHARS, MAX_EXCERPT_BYTES);
        let excerpt_scanned = strip_markdown_into(&huge_line, &mut excerpt_buf);
        assert!(excerpt_scanned < 512);

        // Unmatched opening backtick/bracket on a 100 KB line bounds lookahead cleanly.
        for (prefix, expected_first) in [("`", "`"), ("[", "["), ("![", "!")] {
            let malformed = format!("{prefix}{}", "a".repeat(100_000));
            let mut p = CleanedBuffer::presence();
            let scanned = strip_markdown_into(&malformed, &mut p);
            assert_eq!(p.out, expected_first);
            assert!(scanned <= MAX_INLINE_LOOKAHEAD_BYTES + prefix.len());

            let mut e = CleanedBuffer::new(MAX_EXCERPT_CHARS, MAX_EXCERPT_BYTES);
            let excerpt_scanned = strip_markdown_into(&malformed, &mut e);
            assert!(excerpt_scanned <= MAX_INLINE_LOOKAHEAD_BYTES + MAX_EXCERPT_BYTES + 16);
        }

        // Marker-only messages with trailing space stay literal (never hide Reply).
        for (raw, expected) in [
            ("- ", "-"),
            ("+ ", "+"),
            ("## ", "##"),
            ("1. ", "1."),
            ("- [ ] ", "[ ]"),
        ] {
            let marker_msg = make_item("m1", json!({"kind": "assistant_message", "text": raw}));
            assert!(has_reply_content(&marker_msg), "raw={raw:?}");
            assert_eq!(
                ReplyRef::from_item(&marker_msg, "Codex").unwrap().excerpt,
                expected
            );
        }

        let huge_msg = make_item(
            "h1",
            json!({"kind": "assistant_message", "text": huge_line}),
        );
        assert!(has_reply_content(&huge_msg));
        let huge_reply = ReplyRef::from_item(&huge_msg, "Codex").unwrap();
        assert!(huge_reply.excerpt.starts_with("word word"));
        assert!(huge_reply.excerpt.ends_with('\u{2026}'));
        assert!(huge_reply.excerpt.chars().count() <= MAX_EXCERPT_CHARS);
    }
}
