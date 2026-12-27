//! A command as it is shown to the person before they allow it: all of it,
//! with what can't be seen spelled out, so that what they read is what runs.

/// The longest run of blanks shown as it is. A longer one could push the
/// rest of the command out of sight.
const MOST_BLANKS: usize = 16;

/// `command` with invisible and direction-changing characters written as
/// `\u{202e}`, and long runs of blanks as how many there are.
pub(crate) fn shown(command: &str) -> String {
    let mut out = String::with_capacity(command.len());
    let mut rest = command;
    while let Some(first) = rest.chars().next() {
        let blanks = &rest[..rest.len() - rest.trim_start_matches(blank).len()];
        if blanks.is_empty() {
            if hidden(first) {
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
    let shown = shown(&text.replace('\n', " "));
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
fn hidden(c: char) -> bool {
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
