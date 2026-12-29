//! Words for the person, made of what agents, files and other machines say.

use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

/// It draws nothing, breaks the line unseen, or turns around what stands beside it.
pub(crate) fn is_hidden(character: char) -> bool {
    use GeneralCategory as Is;
    aere_secure::is_blank(character)
        || matches!(
            character.general_category(),
            Is::Control
                | Is::Format
                | Is::LineSeparator
                | Is::ParagraphSeparator
                | Is::PrivateUse
                | Is::Unassigned
        ) && character != '\u{200D}'
}

/// All of it, with a mark wherever something hidden stands: for what a person says yes to.
pub(crate) fn visible(text: &str) -> String {
    let seen = |character: char| match character {
        '\n' | '\t' => character,
        hidden if is_hidden(hidden) => '\u{FFFD}',
        other => other,
    };
    text.replace("\r\n", "\n").chars().map(seen).collect()
}

/// One line of at most `limit` characters, with nothing in it that hides or turns text around.
pub(crate) fn one_line(text: &str, limit: usize) -> String {
    let mut line = String::new();
    let mut count = 0;
    let mut gap = false;
    for character in text.chars() {
        if character.is_whitespace() {
            gap = count > 0;
            continue;
        }
        if is_hidden(character) {
            continue;
        }
        if count + usize::from(gap) >= limit {
            line.push('\u{2026}');
            break;
        }
        if std::mem::take(&mut gap) {
            line.push(' ');
            count += 1;
        }
        line.push(character);
        count += 1;
    }
    line
}

pub(crate) fn agent_name(kind: &str) -> String {
    match kind {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "opencode" => "OpenCode",
        "antigravity" => "Antigravity",
        "kiro" => "Kiro",
        other => return one_line(other, 40),
    }
    .to_owned()
}

/// "1 step", "3 steps".
pub(crate) fn counted(count: usize, one: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {one}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_one_line_and_hides_nothing() {
        assert_eq!(one_line("  a\n\tb\u{202E}c \u{0} d ", 100), "a bc d");
        assert_eq!(one_line("a\u{2028}b\u{3164}c\u{2800}", 100), "a bc");
        assert_eq!(one_line("one two three", 7), "one two\u{2026}");
        assert_eq!(one_line("one two", 7), "one two");
        assert_eq!(one_line("one two  \n", 7), "one two");
        assert_eq!(one_line("", 7), "");
    }

    #[test]
    fn what_hides_is_seen_where_it_matters() {
        assert_eq!(visible("rm a\r\n\tb"), "rm a\n\tb");
        assert_eq!(
            visible("a\rb\u{202E}c\u{200B}\u{1b}[8m"),
            "a\u{FFFD}b\u{FFFD}c\u{FFFD}\u{FFFD}[8m"
        );
        assert_eq!(
            visible("a\u{2028}b\u{3164}c\u{2800}"),
            "a\u{FFFD}b\u{FFFD}c\u{FFFD}"
        );
        let family = "\u{1F468}\u{200D}\u{1F469} \u{2764}\u{FE0F} \u{e9}";
        assert_eq!(visible(family), family);
    }
}
