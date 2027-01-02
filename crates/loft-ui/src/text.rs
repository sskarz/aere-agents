// Changed for Aere Agents.
//! Every Markdown view starts here. The text can be an agent's, a
//! repository's or another computer's, so by itself a view shows no picture
//! and opens only web and mail links. One that knows better says so with
//! `image_source` and `on_link_click`.
//!
//! `clippy.toml` keeps the rest of the app from making one directly.

use crate::theme::Palette;
use gpui_kit::component::text::{TextView, TextViewState};
use gpui_kit::{ElementId, Entity, SharedString};

#[allow(
    clippy::disallowed_methods,
    reason = "`careful` follows; allowed in a browser"
)]
pub fn markdown(id: impl Into<ElementId>, text: impl Into<SharedString>) -> TextView {
    careful(TextView::markdown(id, text))
}

#[allow(
    clippy::disallowed_methods,
    reason = "`careful` follows; allowed in a browser"
)]
pub fn view(state: &Entity<TextViewState>) -> TextView {
    careful(TextView::new(state))
}

/// A careful Markdown view with the theme's code-block styling.
pub(crate) fn rendered(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    p: &Palette,
) -> TextView {
    crate::items::code_blocks(markdown(id, text), p)
}

fn careful(view: TextView) -> TextView {
    view.image_source(|_| crate::host::blank_image())
        .on_link_click(|url, _, _, cx| crate::file_links::open_outside(url, cx))
}

/// Strips inline Markdown syntax (`**bold**`, `__bold__`, `*italic*`, `_italic_`,
/// `~~strike~~`, `` `code` ``, `[label](url)`, `![alt](url)`) while preserving
/// math (`2 ** 3`, `2 * 3`), globs (`a/**/x`), snake_case (`foo_bar_baz`),
/// literal marks inside code spans, and lone unmatched backticks.
pub(crate) fn strip_inline_markdown(text: &str) -> String {
    let linked = strip_links_outside_code(text);
    let mut pieces = split_code_spans(&linked);
    for (delim, check_after) in [
        ("**", false),
        ("__", true),
        ("~~", false),
        ("*", true),
        ("_", true),
    ] {
        strip_paired_delim(&mut pieces, delim, check_after);
    }
    let mut out = String::with_capacity(linked.len());
    for (_, part) in pieces {
        out.push_str(&part);
    }
    out
}

/// Formats untrusted Markdown prose into a clean single-line plain summary,
/// stripping block prefixes (`# `, `> `, `- `, `- [x] `) and inline Markdown
/// marks, escaping hidden/bidi characters, and bounding length to `max_chars`.
pub(crate) fn plain_summary(text: &str, max_chars: usize) -> String {
    let limit = max_chars.saturating_mul(4).max(64);
    let mut collected = String::new();
    let mut chars_left = limit;
    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || is_rule_or_empty_marks(trimmed) {
            continue;
        }
        let body = strip_block_prefix(trimmed);
        if body.is_empty() || is_rule_or_empty_marks(body) {
            continue;
        }
        let slice: String = body.chars().take(chars_left).collect();
        let taken = slice.chars().count();
        if !collected.is_empty() {
            collected.push(' ');
        }
        collected.push_str(&slice);
        chars_left = chars_left.saturating_sub(taken + 1);
        if chars_left == 0 {
            break;
        }
    }
    let stripped = strip_inline_markdown(&collected);
    let trimmed = stripped.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    crate::command_text::words_on_a_line(trimmed, max_chars)
}

/// Leading heading, quote, task, or bullet marker on a trimmed Markdown line.
fn strip_block_prefix(line: &str) -> &str {
    let mut s = line;
    loop {
        let next = if let Some(rest) = strip_heading_prefix(s) {
            rest
        } else if let Some(quoted) = s.strip_prefix('>') {
            quoted.trim_start()
        } else if let Some(entry) = s
            .strip_prefix(['-', '*', '+'])
            .filter(|rest| rest.starts_with(char::is_whitespace))
        {
            let entry = entry.trim_start();
            entry
                .strip_prefix("[ ]")
                .or_else(|| entry.strip_prefix("[x]"))
                .or_else(|| entry.strip_prefix("[X]"))
                .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
                .map_or(entry, str::trim_start)
        } else {
            break;
        };
        if next.len() == s.len() {
            break;
        }
        s = next;
    }
    s
}

fn strip_heading_prefix(line: &str) -> Option<&str> {
    let after = line.trim_start_matches('#');
    let hashes = line.len() - after.len();
    ((1..=6).contains(&hashes) && after.starts_with(char::is_whitespace))
        .then(|| after.trim_start())
}

/// Horizontal rules (`---`, `***`) or empty emphasis (`** **`) carry no summary text.
fn is_rule_or_empty_marks(line: &str) -> bool {
    let mut saw_mark = false;
    for c in line.chars() {
        if c.is_whitespace() {
            continue;
        }
        if matches!(c, '*' | '-' | '_' | '=' | '~' | '#') {
            saw_mark = true;
        } else {
            return false;
        }
    }
    saw_mark
}

/// Replaces `[label](url)` and `![alt](url)` with `label`/`alt` outside backtick spans.
fn strip_links_outside_code(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut in_code = false;
    while !rest.is_empty() {
        if in_code {
            match rest.find('`') {
                Some(at) => {
                    out.push_str(&rest[..=at]);
                    rest = &rest[at + 1..];
                    in_code = false;
                }
                None => {
                    out.push_str(rest);
                    break;
                }
            }
            continue;
        }
        let next_tick = rest.find('`');
        let next_bracket = rest.find('[');
        match (next_tick, next_bracket) {
            (Some(t), Some(b)) if t < b => {
                out.push_str(&rest[..=t]);
                rest = &rest[t + 1..];
                in_code = rest.contains('`');
            }
            (Some(t), None) => {
                out.push_str(&rest[..=t]);
                rest = &rest[t + 1..];
                in_code = rest.contains('`');
            }
            (_, Some(open)) => {
                let (before, from) = rest.split_at(open);
                let link = from[1..].find(['[', ']']).and_then(|close| {
                    let close = close + 1;
                    let after = from[close..].strip_prefix("](")?;
                    let end = after.find(')')?;
                    Some((&from[1..close], &after[end + 1..]))
                });
                match link {
                    Some((words, after)) => {
                        out.push_str(before.strip_suffix('!').unwrap_or(before));
                        out.push_str(words);
                        rest = after;
                    }
                    None => {
                        out.push_str(before);
                        out.push('[');
                        rest = &from[1..];
                    }
                }
            }
            (None, None) => {
                out.push_str(rest);
                break;
            }
        }
    }
    out
}

/// Splits text into `(is_code, slice)` pairs; a lone unmatched backtick stays in plain text.
fn split_code_spans(text: &str) -> Vec<(bool, String)> {
    let mut parts: Vec<&str> = text.split('`').collect();
    let alone = parts.len().is_multiple_of(2).then(|| parts.pop()).flatten();
    let mut out = Vec::with_capacity(parts.len() + 1);
    for (at, part) in parts.into_iter().enumerate() {
        out.push((at % 2 == 1, part.to_owned()));
    }
    if let Some(last) = alone {
        out.push((false, format!("`{last}")));
    }
    out
}

fn is_beside_mark(c: Option<char>) -> bool {
    c.is_none_or(|c| !c.is_alphanumeric() && !"/*\\.".contains(c))
}

fn is_word_char(c: Option<char>) -> bool {
    c.is_some_and(|c| !c.is_whitespace() && !"/*\\".contains(c))
}

/// Strips paired `delim` markers across non-code pieces, allowing code spans
/// inside bold/italic (e.g. `**Mac Beta (`v1.0`)**`) while never touching
/// literal markers inside code spans (e.g. `` `**x**` ``).
fn strip_paired_delim(pieces: &mut [(bool, String)], delim: &str, check_after: bool) {
    let dlen = delim.len();
    let mut idx = 0;
    let mut offset = 0;
    while idx < pieces.len() {
        if pieces[idx].0 {
            idx += 1;
            offset = 0;
            continue;
        }
        let Some(rel) = pieces[idx].1[offset..].find(delim) else {
            idx += 1;
            offset = 0;
            continue;
        };
        let pos = offset + rel;
        let before = char_before(pieces, idx, pos);
        let after_open = char_after(pieces, idx, pos + dlen);
        let opens = is_beside_mark(before)
            && is_word_char(after_open)
            // Don't treat the start of a longer run (e.g. `**` when scanning `*`) as a single mark.
            && !pieces[idx].1[pos + dlen..].starts_with(delim);
        if !opens {
            offset = pos + dlen;
            continue;
        }
        if let Some((end_idx, end_pos)) =
            find_closing_delim(pieces, idx, pos + dlen, delim, check_after)
        {
            if end_idx == idx {
                pieces[idx].1.replace_range(end_pos..end_pos + dlen, "");
                pieces[idx].1.replace_range(pos..pos + dlen, "");
                offset = end_pos - dlen;
            } else {
                pieces[end_idx].1.replace_range(end_pos..end_pos + dlen, "");
                pieces[idx].1.replace_range(pos..pos + dlen, "");
                idx = end_idx;
                offset = end_pos;
            }
        } else {
            offset = pos + dlen;
        }
    }
}

fn find_closing_delim(
    pieces: &[(bool, String)],
    start_idx: usize,
    start_pos: usize,
    delim: &str,
    check_after: bool,
) -> Option<(usize, usize)> {
    let dlen = delim.len();
    let mut idx = start_idx;
    let mut offset = start_pos;
    while idx < pieces.len() {
        if pieces[idx].0 {
            idx += 1;
            offset = 0;
            continue;
        }
        let mut search = offset;
        while let Some(rel) = pieces[idx].1[search..].find(delim) {
            let pos = search + rel;
            let before_close = char_before(pieces, idx, pos);
            let after_close = char_after(pieces, idx, pos + dlen);
            let valid_close = is_word_char(before_close)
                && (!check_after || is_beside_mark(after_close))
                && !pieces[idx].1[pos + dlen..].starts_with(delim);
            if valid_close {
                return Some((idx, pos));
            }
            search = pos + dlen;
        }
        idx += 1;
        offset = 0;
    }
    None
}

fn char_before(pieces: &[(bool, String)], idx: usize, pos: usize) -> Option<char> {
    if let Some(ch) = pieces[idx].1[..pos].chars().next_back() {
        return Some(ch);
    }
    for prev in (0..idx).rev() {
        if let Some(ch) = pieces[prev].1.chars().next_back() {
            return Some(ch);
        }
    }
    None
}

fn char_after(pieces: &[(bool, String)], idx: usize, pos: usize) -> Option<char> {
    if let Some(ch) = pieces[idx].1[pos..].chars().next() {
        return Some(ch);
    }
    for next in (idx + 1)..pieces.len() {
        if let Some(ch) = pieces[next].1.chars().next() {
            return Some(ch);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_markdown_strips_marks_and_preserves_code_math_and_paths() {
        for (input, expected) in [
            ("Use `serde` or **miniserde**?", "Use serde or miniserde?"),
            ("2 ** 3 and a ` alone", "2 ** 3 and a ` alone"),
            ("**Delete** it?", "Delete it?"),
            ("Delete build/`**`/x `**`?", "Delete build/**/x **?"),
            ("Delete a/**/x and b/**/y?", "Delete a/**/x and b/**/y?"),
            ("2 ** 3 ** 4", "2 ** 3 ** 4"),
            ("(**both** `**x**`)", "(both **x**)"),
            (
                "Use *italic*, _emph_, __bold__, ~~old~~",
                "Use italic, emph, bold, old",
            ),
            ("2 * 3 * 4 and foo_bar_baz", "2 * 3 * 4 and foo_bar_baz"),
            (
                "_private_var and *.rs and *.toml",
                "_private_var and *.rs and *.toml",
            ),
            (
                "**Mac Beta 62 (`v1.0.0-beta.62`, build `2313`)** live",
                "Mac Beta 62 (v1.0.0-beta.62, build 2313) live",
            ),
            (
                "See [`rust-app.md`](https://example.com) and ![icon](a.png)",
                "See rust-app.md and icon",
            ),
            ("", ""),
        ] {
            assert_eq!(strip_inline_markdown(input), expected, "input: {input}");
        }
    }

    #[test]
    fn plain_summary_cleans_blocks_links_and_bounds_untrusted_text() {
        let note = "\n---\n# Open work\n- **Mac Beta 62 (`v1.0.0-beta.62`)** on **TestFlight**\n- [x] Shipped [PR #54](https://github.com/sskarz/aere-agents/pull/54)\n> Next: *check* `rust-app.md`\n";
        assert_eq!(
            plain_summary(note, 200),
            "Open work Mac Beta 62 (v1.0.0-beta.62) on TestFlight Shipped PR #54 Next: check rust-app.md"
        );
        assert_eq!(plain_summary(" \n** **\n---\n", 100), "");
        assert_eq!(plain_summary("#110 is open", 100), "#110 is open");
        assert_eq!(
            plain_summary("-5 degrees [x] (y)", 100),
            "-5 degrees [x] (y)"
        );
        assert_eq!(plain_summary("A\u{202e}B", 100), "A\\u{202e}B");
        assert!(plain_summary(&"é [".repeat(100_000), 80).chars().count() <= 81);
    }
}
