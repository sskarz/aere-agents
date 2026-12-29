// Changed for Aere Agents.
//! A command as it is shown to the person before they allow it: all of it,
//! with what can't be seen spelled out, so that what they read is what runs.

/// The longest run of blanks shown as it is. A longer one could push the
/// rest of the command out of sight.
const MOST_BLANKS: usize = 16;

/// `command` with invisible and direction-changing characters written as
/// `\u{202e}`, and long runs of blanks as how many there are.
pub(crate) fn shown(command: &str) -> String {
    spelled_out(command, |c, _| is_hidden(c))
}

/// What somebody wrote to be read, not run: like [`shown`], but emoji stay
/// what they are.
pub(crate) fn words(text: &str) -> String {
    spelled_out(text, |c, before| is_hidden(c) && !of_an_emoji(c, before))
}

fn spelled_out(text: &str, hides: impl Fn(char, Option<char>) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let blanks = &rest[..rest.len() - rest.trim_start_matches(blank).len()];
        if blanks.is_empty() {
            if hides(first, text[..text.len() - rest.len()].chars().next_back()) {
                out.extend(first.escape_unicode());
            } else {
                out.push(first);
            }
            rest = &rest[first.len_utf8()..];
            continue;
        }
        let count = blanks.chars().count();
        if count > MOST_BLANKS {
            let lines = blanks.matches('\n').count();
            out.push_str(&match lines {
                0 => format!(" [{count} blanks] "),
                _ => format!("\n[{count} blanks, {lines} line breaks]\n"),
            });
        } else {
            out.push_str(blanks);
        }
        rest = &rest[blanks.len()..];
    }
    out
}

/// `text` on one line, `most` characters of it at the most.
pub(crate) fn line(text: &str, most: usize) -> String {
    on_a_line(shown(&text.replace('\n', " ")), most)
}

/// [`words`] on one line, `most` characters of them at the most.
pub(crate) fn words_on_a_line(text: &str, most: usize) -> String {
    on_a_line(words(&text.replace('\n', " ")), most)
}

fn on_a_line(shown: String, most: usize) -> String {
    let mut line: String = shown.chars().take(most).collect();
    if line.len() < shown.len() {
        line.push('…');
    }
    line
}

fn blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n')
}

/// Characters that draw as nothing, as a blank that isn't a space, or that
/// change the order the others are drawn in.
pub(crate) fn is_hidden(c: char) -> bool {
    (c.is_control() || c.is_whitespace())
        || matches!(c,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}'
            | '\u{17b4}' | '\u{17b5}' | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}'
            | '\u{fff0}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
}

/// Whether `c` only says how the emoji before it is drawn, or joins the next
/// one to it.
pub(crate) fn of_an_emoji(c: char, before: Option<char>) -> bool {
    let is_picture = |c: char| {
        matches!(
            c,
            '#' | '*' | '0'..='9' | '\u{a9}' | '\u{ae}' | '\u{203c}' | '\u{2049}'
        ) || matches!(c, '\u{2100}'..='\u{27ff}' | '\u{2900}'..='\u{2bff}' | '\u{3030}'..='\u{303d}')
            || matches!(c, '\u{3297}' | '\u{3299}' | '\u{1f000}'..='\u{1faff}')
    };
    match (c, before) {
        ('\u{fe0e}' | '\u{fe0f}', Some(before)) => is_picture(before),
        // After a red heart comes its color, then what joins it to the next.
        ('\u{200d}', Some(before)) => {
            before == '\u{fe0f}' || before >= '\u{2600}' && is_picture(before)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ordinary_command_is_shown_as_it_is() {
        for command in [
            "cargo test --workspace",
            "npm run dev && echo \"done ✓\"",
            "for f in *; do\n\techo $f\ndone",
            "echo größe 日本語",
            "",
        ] {
            assert_eq!(shown(command), command);
        }
    }

    #[test]
    fn what_cannot_be_seen_is_spelled_out() {
        assert_eq!(shown("a\u{202e}b"), "a\\u{202e}b");
        assert_eq!(shown("a\u{200b}b\u{e0041}"), "a\\u{200b}b\\u{e0041}");
        assert_eq!(shown("a\rb\u{1b}[2K"), "a\\u{d}b\\u{1b}[2K");
        assert_eq!(shown("a\u{a0}b\u{2028}c"), "a\\u{a0}b\\u{2028}c");
    }

    #[test]
    fn emoji_are_words_but_nothing_hides_behind_them() {
        for text in ["Which one? ✔️ or ❤️‍🔥 or 👩‍💻", "1️⃣ first", "größe 日本語"]
        {
            assert_eq!(words(text), text);
        }
        assert_eq!(shown("✔\u{fe0f}"), "✔\\u{fe0f}");
        assert_eq!(words("a\u{fe0f}b\u{200d}c"), "a\\u{fe0f}b\\u{200d}c");
        assert_eq!(words("✔\u{fe0f}\u{fe0f}"), "✔\u{fe0f}\\u{fe0f}");
        assert_eq!(words("a\u{202e}b"), "a\\u{202e}b");
        assert_eq!(words_on_a_line("✔️\nb", 60), "✔️ b");
        let far = format!("Yes?{}No", "\n".repeat(400));
        assert_eq!(words(&far), "Yes?\n[400 blanks, 400 line breaks]\nNo");
    }

    #[test]
    fn a_name_stays_on_its_line() {
        assert_eq!(line("Dev", 60), "Dev");
        assert_eq!(line("Dev\n\u{202e}x", 60), "Dev \\u{202e}x");
        assert_eq!(line(&"é".repeat(80), 60), format!("{}…", "é".repeat(60)));
        assert_eq!(line(&"\n".repeat(200), 60), " [200 blanks] ");
    }

    #[test]
    fn blanks_cannot_push_the_rest_out_of_sight() {
        let command = format!("npm test{};rest", " ".repeat(400));
        assert_eq!(shown(&command), "npm test [400 blanks] ;rest");
        let command = format!("npm test{}rest", "\n".repeat(400));
        assert_eq!(
            shown(&command),
            "npm test\n[400 blanks, 400 line breaks]\nrest"
        );
        let few = format!("a{}b", " ".repeat(MOST_BLANKS));
        assert_eq!(shown(&few), few);
    }
}
