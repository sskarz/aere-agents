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

/// Strips inline Markdown syntax (`**bold**`, `__bold__`, `*italic*`, `_emph_`,
/// `~~strike~~`, `` `code` ``, `[label](url)`, `![alt](url)`) while preserving
/// shell globs (`ls *foo*`), command substitutions (``echo `date` ``,
/// ``ver=`cmd` ``), math (`2 ** 3`, `2 * 3`), paths (`a/**/x`), snake_case
/// (`foo_bar_baz`), literal marks inside code spans, and lone unmatched backticks.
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

/// Strips inline Markdown on prose lines while preserving original line breaks
/// and leaving fenced code block interiors verbatim.
pub(crate) fn strip_markdown_multiline(text: &str) -> String {
    let mut fence: Option<(char, usize)> = None;
    let mut lines = Vec::new();
    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if let Some((ch, len)) = fence {
            if fence_close(trimmed, ch, len) {
                fence = None;
            } else {
                lines.push(raw_line.to_owned());
            }
            continue;
        }
        if let Some(opened) = fence_open(trimmed) {
            fence = Some(opened);
            continue;
        }
        lines.push(strip_inline_markdown(raw_line));
    }
    lines.join("\n")
}

/// Formats untrusted Markdown prose into a clean single-line plain summary,
/// stripping prose block prefixes (`# `, `> `, `- `, `* `, `1. `, `- [x] `)
/// and inline Markdown marks while keeping fenced code interiors, shell globs,
/// and diff lines (`+    run()`, `-    old()`) verbatim.
pub(crate) fn plain_summary(text: &str, max_chars: usize) -> String {
    let limit = max_chars.saturating_mul(4).max(64);
    let mut out = String::new();
    let mut chars_left = limit;
    let mut fence: Option<(char, usize)> = None;
    let in_diff = looks_like_diff(text);
    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if let Some((ch, len)) = fence {
            if fence_close(trimmed, ch, len) {
                fence = None;
                continue;
            }
            if trimmed.is_empty() {
                continue;
            }
            let literal = raw_line.trim_end();
            if !push_bounded(&mut out, literal, &mut chars_left) {
                break;
            }
            continue;
        }
        if let Some(opened) = fence_open(trimmed) {
            fence = Some(opened);
            continue;
        }
        if trimmed.is_empty() || is_rule_or_empty_marks(trimmed) {
            continue;
        }
        if in_diff && is_diff_line(raw_line) {
            if !push_bounded(&mut out, raw_line.trim_end(), &mut chars_left) {
                break;
            }
            continue;
        }
        let body = strip_block_prefix(trimmed);
        if body.is_empty() || is_rule_or_empty_marks(body) {
            continue;
        }
        let slice: String = body.chars().take(chars_left).collect();
        let cleaned = strip_inline_markdown(&slice);
        let cleaned = cleaned.trim();
        if cleaned.is_empty() {
            continue;
        }
        if !push_bounded(&mut out, cleaned, &mut chars_left) {
            break;
        }
    }
    if out.is_empty() {
        return String::new();
    }
    crate::command_text::words_on_a_line(&out, max_chars)
}

fn push_bounded(out: &mut String, piece: &str, chars_left: &mut usize) -> bool {
    if *chars_left == 0 {
        return false;
    }
    let slice: String = piece.chars().take(*chars_left).collect();
    let taken = slice.chars().count();
    if taken == 0 {
        return true;
    }
    if !out.is_empty() {
        out.push(' ');
    }
    out.push_str(&slice);
    *chars_left = chars_left.saturating_sub(taken + 1);
    *chars_left > 0
}

/// Opening Markdown code fence (` ``` ` or `~~~`, 3+ chars at start of trimmed line).
fn fence_open(trimmed: &str) -> Option<(char, usize)> {
    let ch = trimmed.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == ch).count();
    if count < 3 {
        return None;
    }
    if ch == '`' && trimmed[count..].contains('`') {
        return None;
    }
    Some((ch, count))
}

/// Closing Markdown code fence matching `(fence_ch, fence_len)`.
fn fence_close(trimmed: &str, fence_ch: char, fence_len: usize) -> bool {
    let count = trimmed.chars().take_while(|&c| c == fence_ch).count();
    count >= fence_len && trimmed[count..].trim().is_empty()
}

/// Leading heading, quote, task, bullet, or ordered-list marker on a trimmed
/// Markdown prose line. Preserves shell redirects (`> out.log`), `+` diff lines,
/// indented `-    ...` lines, and code deletions (`- old()`).
fn strip_block_prefix(line: &str) -> &str {
    let mut s = line;
    loop {
        let next = if let Some(rest) = strip_heading_prefix(s) {
            rest
        } else if let Some(quoted) = strip_quote_prefix(s) {
            quoted
        } else if let Some(entry) = strip_bullet_prefix(s) {
            entry
                .strip_prefix("[ ]")
                .or_else(|| entry.strip_prefix("[x]"))
                .or_else(|| entry.strip_prefix("[X]"))
                .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
                .map_or(entry, str::trim_start)
        } else if let Some(entry) = strip_ordered_list_prefix(s) {
            entry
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

/// Strips `> ` only for prose blockquotes, leaving shell redirects such as
/// `> out.log`, `> /dev/null`, or `>> out.log` verbatim.
fn strip_quote_prefix(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("> ")?.trim_start();
    if looks_like_redirect_target(rest) {
        return None;
    }
    Some(rest)
}

fn looks_like_redirect_target(rest: &str) -> bool {
    let Some(token) = rest.split_whitespace().next() else {
        return false;
    };
    if rest.len() != token.len() {
        return false;
    }
    if token.starts_with(['/', '~', '$', '&']) || token.contains(['/', '\\']) {
        return true;
    }
    token.match_indices('.').any(|(i, _)| {
        i > 0
            && token[i + 1..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric())
    })
}

/// Strips `- ` or `* ` only for prose bullets, leaving indented diff deletions
/// (`-    old()`), code deletions (`- old()`, `- let x = 1;`), and `+` additions untouched.
fn strip_bullet_prefix(line: &str) -> Option<&str> {
    let after = line.strip_prefix(['-', '*'])?;
    let rest = after.strip_prefix(' ')?;
    if rest.is_empty() || rest.starts_with(char::is_whitespace) {
        return None;
    }
    if line.starts_with('-') && looks_like_code_line(rest) {
        return None;
    }
    Some(rest)
}

fn looks_like_code_line(rest: &str) -> bool {
    if rest.ends_with([';', '{', '}']) {
        return true;
    }
    if !rest.contains(char::is_whitespace)
        && ((rest.contains('(') && rest.contains(')'))
            || rest.contains("::")
            || rest.contains("->")
            || rest.contains('='))
    {
        return true;
    }
    false
}

/// True when `text` contains unified diff headers/hunks or adjacent `-`/`+` lines.
fn looks_like_diff(text: &str) -> bool {
    let mut prev_sign: Option<char> = None;
    for raw_line in text.lines() {
        if raw_line.starts_with("@@ ")
            || raw_line.starts_with("+++ ")
            || raw_line.starts_with("--- ")
        {
            return true;
        }
        let sign = match raw_line.chars().next() {
            Some(c @ ('+' | '-')) if raw_line.len() > 1 => Some(c),
            _ => None,
        };
        if let (Some(a), Some(b)) = (prev_sign, sign)
            && a != b
        {
            return true;
        }
        prev_sign = sign;
    }
    false
}

fn is_diff_line(raw_line: &str) -> bool {
    raw_line.starts_with(['+', '-']) || raw_line.starts_with("@@ ")
}

/// Strips CommonMark ordered list markers (`1. `, `12) `) followed by a single space.
fn strip_ordered_list_prefix(line: &str) -> Option<&str> {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=9).contains(&digits) {
        return None;
    }
    let after = line[digits..].strip_prefix(['.', ')'])?;
    let rest = after.strip_prefix(' ')?;
    (!rest.is_empty() && !rest.starts_with(char::is_whitespace)).then_some(rest)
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

/// Replaces `[label](url)` and `![alt](url)` with `label`/`alt` outside backtick spans,
/// handling balanced parentheses in link destinations such as `https://example.com/a(b)`.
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
                    let end = find_link_end(after)?;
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

/// Finds the matching `)` closing a Markdown link destination, respecting balanced `(...)` and `\)`.
fn find_link_end(after: &str) -> Option<usize> {
    let mut depth = 1usize;
    let mut escaped = false;
    for (idx, ch) in after.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(idx);
                }
            }
            '\n' => return None,
            _ => {}
        }
    }
    None
}

/// Splits text into `(is_code, slice)` pairs; preserves lone unmatched backticks
/// and shell command substitutions such as ``echo `date` `` and ``ver=`git rev-parse HEAD` ``.
fn split_code_spans(text: &str) -> Vec<(bool, String)> {
    let mut out: Vec<(bool, String)> = Vec::new();
    let mut rest = text;
    let mut plain = String::new();
    while let Some(at) = rest.find('`') {
        let before_tick = &rest[..at];
        let mut prefix = String::with_capacity(plain.len() + before_tick.len());
        prefix.push_str(&plain);
        prefix.push_str(before_tick);
        let after_open = &rest[at + 1..];
        let keep_backticks = prefix.ends_with('=') || preceded_by_shell_cmd(&prefix);
        if let Some(close) = after_open.find('`') {
            plain.push_str(before_tick);
            if !plain.is_empty() {
                out.push((false, std::mem::take(&mut plain)));
            }
            let inner = &after_open[..close];
            let content = if keep_backticks {
                format!("`{inner}`")
            } else {
                inner.to_owned()
            };
            out.push((true, content));
            rest = &after_open[close + 1..];
            continue;
        }
        plain.push_str(before_tick);
        plain.push('`');
        rest = after_open;
    }
    plain.push_str(rest);
    if !plain.is_empty() {
        out.push((false, plain));
    }
    out
}

/// True when `prefix` ends inside a shell command clause (e.g. `ls `, `rm -rf `,
/// `echo `, `printf "%s" `, `find . -name `) so shell globs and command
/// substitutions stay literal instead of being treated as Markdown.
fn preceded_by_shell_cmd(prefix: &str) -> bool {
    let clause = prefix
        .rsplit([';', '|', '\n'])
        .next()
        .unwrap_or(prefix)
        .rsplit("&&")
        .next()
        .unwrap_or(prefix);
    let trimmed = clause.trim_end().trim_end_matches('"');
    let words: Vec<&str> = trimmed.split_whitespace().collect();
    if words.is_empty() {
        return false;
    }
    if is_shell_command_token(words[0]) {
        return true;
    }
    for word in words.iter().rev() {
        let bare = word.trim_matches('"');
        if bare.starts_with('-') || bare.starts_with('%') || word.starts_with('"') {
            continue;
        }
        return is_shell_command_token(bare);
    }
    false
}

fn is_shell_command_token(word: &str) -> bool {
    matches!(
        word,
        "echo"
            | "printf"
            | "export"
            | "local"
            | "set"
            | "eval"
            | "exec"
            | "cat"
            | "ls"
            | "rm"
            | "cp"
            | "mv"
            | "mkdir"
            | "cd"
            | "pwd"
            | "git"
            | "cargo"
            | "npm"
            | "pnpm"
            | "yarn"
            | "sh"
            | "bash"
            | "zsh"
            | "kill"
            | "grep"
            | "rg"
            | "find"
            | "xargs"
            | "curl"
            | "ssh"
            | "chmod"
            | "chown"
            | "tar"
            | "sed"
            | "awk"
            | "head"
            | "tail"
            | "tee"
            | "touch"
            | "ln"
            | "env"
            | "sudo"
            | "test"
            | "["
    )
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
        let is_shell_glob = (delim == "*" || delim == "_")
            && preceded_by_shell_cmd(&prefix_before(pieces, idx, pos));
        let opens = !is_shell_glob
            && is_beside_mark(before)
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

fn prefix_before(pieces: &[(bool, String)], idx: usize, pos: usize) -> String {
    let mut out = String::new();
    for piece in &pieces[..idx] {
        out.push_str(&piece.1);
    }
    out.push_str(&pieces[idx].1[..pos]);
    out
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
            ("ls *foo* and rm -rf *tmp*", "ls *foo* and rm -rf *tmp*"),
            (
                "Should we run ls *foo* or echo `date`?",
                "Should we run ls *foo* or echo `date`?",
            ),
            ("echo `date`", "echo `date`"),
            ("printf \"%s\" `whoami`", "printf \"%s\" `whoami`"),
            ("2 * 3 * 4 and foo_bar_baz", "2 * 3 * 4 and foo_bar_baz"),
            (
                "_private_var and *.rs and *.toml",
                "_private_var and *.rs and *.toml",
            ),
            (
                "ver=`git rev-parse HEAD` and **done** `ok`",
                "ver=`git rev-parse HEAD` and done ok",
            ),
            (
                "**Mac Beta 62 (`v1.0.0-beta.62`, build `2313`)** live",
                "Mac Beta 62 (v1.0.0-beta.62, build 2313) live",
            ),
            (
                "See [`rust-app.md`](https://example.com) and ![icon](a.png)",
                "See rust-app.md and icon",
            ),
            (
                "Read [API docs](https://example.com/a(b)) and [wiki](https://en.wikipedia.org/wiki/Rust_(lang))",
                "Read API docs and wiki",
            ),
            ("", ""),
        ] {
            assert_eq!(strip_inline_markdown(input), expected, "input: {input}");
        }
    }

    #[test]
    fn plain_summary_cleans_blocks_links_and_bounds_untrusted_text() {
        let note = "\n---\n# Open work\n1. Check the **notes** at [docs](https://example.com/a(b))\n- **Mac Beta 62 (`v1.0.0-beta.62`)** on **TestFlight**\n- [x] Shipped [PR #54](https://github.com/sskarz/aere-agents/pull/54)\n> Next: *check* `rust-app.md`\n";
        assert_eq!(
            plain_summary(note, 240),
            "Open work Check the notes at docs Mac Beta 62 (v1.0.0-beta.62) on TestFlight Shipped PR #54 Next: check rust-app.md"
        );
        assert_eq!(plain_summary(" \n** **\n---\n", 100), "");
        assert_eq!(plain_summary("#110 is open", 100), "#110 is open");
        assert_eq!(
            plain_summary("-5 degrees [x] (y)", 100),
            "-5 degrees [x] (y)"
        );
        assert_eq!(plain_summary("3.14 is pi", 100), "3.14 is pi");
        assert_eq!(plain_summary("2027-01-01", 100), "2027-01-01");
        assert_eq!(plain_summary("A\u{202e}B", 100), "A\\u{202e}B");
        assert!(plain_summary(&"é [".repeat(100_000), 80).chars().count() <= 81);
    }

    #[test]
    fn plain_summary_and_multiline_preserve_raw_and_fenced_commands_paths_and_diffs() {
        // Raw shell globs, command substitutions, paths, redirects, and diff lines stay verbatim.
        assert_eq!(plain_summary("ls *foo*", 100), "ls *foo*");
        assert_eq!(plain_summary("echo `date`", 100), "echo `date`");
        assert_eq!(plain_summary("> out.log", 100), "> out.log");
        assert_eq!(plain_summary("> /dev/null", 100), "> /dev/null");
        assert_eq!(plain_summary(">out.log", 100), ">out.log");
        assert_eq!(plain_summary("- old()", 100), "- old()");
        assert_eq!(plain_summary("- old()\n+ new()", 100), "- old() + new()");
        assert_eq!(plain_summary("+    run()", 100), "+    run()");
        assert_eq!(plain_summary("-    old()", 100), "-    old()");
        assert_eq!(
            plain_summary(
                "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n- old()\n+    run()",
                200
            ),
            "--- a/src/lib.rs +++ b/src/lib.rs @@ -1 +1 @@ - old() +    run()"
        );

        // Fenced code blocks strip fence lines and keep interior commands/diffs verbatim.
        let fenced = "Run this:\n```sh\n# comment\nls *foo*\necho `date`\n```\n~~~diff\n- old()\n+    run()\n~~~";
        assert_eq!(
            plain_summary(fenced, 200),
            "Run this: # comment ls *foo* echo `date` - old() +    run()"
        );

        let multiline = "Check **these** *carefully*:\n```sh\nls *foo*\necho `date`\n+    run()\n```\nDone with `ok`.";
        assert_eq!(
            strip_markdown_multiline(multiline),
            "Check these carefully:\nls *foo*\necho `date`\n+    run()\nDone with ok."
        );
    }
}
