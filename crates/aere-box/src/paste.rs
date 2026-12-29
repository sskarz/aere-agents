//! A long pasted text folds into a chip beside the box, as in Claude Code: the box stays short, and the words go with the
//! message all the same.

/// Longer than this folds.
pub const FOLDS_OVER_CHARACTERS: usize = 800;
/// So does a text of more lines than this.
pub const FOLDS_OVER_LINES: usize = 10;

/// The lines in `text`. Line breaks before the first word and after the last one don't count.
pub fn lines(text: &str) -> usize {
    let words = text.trim_matches(['\n', '\r']);
    if words.is_empty() {
        0
    } else {
        words.matches('\n').count() + 1
    }
}

/// Whether `text`, pasted into a box that holds `current`, folds. Blanks don't, and neither does a "/" command pasted into
/// an empty box: folded it would be a plain message.
pub fn folds(text: &str, current: &str) -> bool {
    let lines = lines(text);
    let is_long = lines > FOLDS_OVER_LINES
        // Bytes first: cheap.
        || text.len() > FOLDS_OVER_CHARACTERS
            && text.chars().nth(FOLDS_OVER_CHARACTERS).is_some();
    let is_command = lines == 1 && text.starts_with('/') && current.trim().is_empty();
    is_long && !text.trim().is_empty() && !is_command
}

/// "Pasted text", and "Pasted text 2" for the second one that waits: `nth` counts from 1.
pub fn title(nth: usize) -> String {
    match nth {
        0 | 1 => "Pasted text".to_owned(),
        _ => format!("Pasted text {nth}"),
    }
}

/// "42 lines · 1 KB".
pub fn detail(text: &str) -> String {
    let lines = match lines(text) {
        1 => "1 line".to_owned(),
        lines => format!("{lines} lines"),
    };
    format!("{lines} · {}", size(text.len() as u64))
}

/// The first lines, for the chip's tooltip.
pub fn preview(text: &str) -> String {
    const LINES: usize = 8;
    const CHARACTERS: usize = 120;
    let text = text.trim_matches(['\n', '\r']);
    let mut out: Vec<String> = Vec::new();
    for line in text.lines().take(LINES) {
        let mut cut: String = line.chars().take(CHARACTERS).collect();
        if cut.len() < line.len() {
            cut.push('…');
        }
        out.push(cut);
    }
    if lines(text) > LINES {
        out.push("…".to_owned());
    }
    out.join("\n")
}

/// The message with what was pasted beside it: the typed words first, then every paste in a paragraph of its own.
pub fn joined<'a>(typed: &str, pasted: impl IntoIterator<Item = &'a str>) -> String {
    let pasted = pasted
        .into_iter()
        .map(|text| text.trim_matches(['\n', '\r']));
    std::iter::once(typed)
        .chain(pasted)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// A file's size as the Mac writes it: "812 bytes", "240 KB", "1.4 MB".
pub fn size(bytes: u64) -> String {
    match bytes {
        1 => "1 byte".to_owned(),
        0..1_000 => format!("{bytes} bytes"),
        1_000..999_500 => format!("{} KB", (bytes + 500) / 1_000),
        _ => {
            let tenths = (bytes + 50_000) / 100_000;
            match tenths % 10 {
                0 => format!("{} MB", tenths / 10),
                rest => format!("{}.{rest} MB", tenths / 10),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn many(count: usize) -> String {
        (1..=count)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn only_long_text_folds() {
        assert!(!folds("a short note", ""));
        assert!(!folds(&many(FOLDS_OVER_LINES), ""), "ten lines stay text");
        assert!(folds(&many(FOLDS_OVER_LINES + 1), ""));
        assert!(folds(&"x".repeat(FOLDS_OVER_CHARACTERS + 1), ""));
        assert!(!folds(&"x".repeat(FOLDS_OVER_CHARACTERS), ""));
        let command = format!("/review {}", "x".repeat(900));
        assert!(!folds(&command, " "), "it stays a command");
        assert!(folds(&command, "look at this: "));
        assert!(!folds(&" ".repeat(900), ""));
        assert!(!folds(&"\n".repeat(900), ""));
        assert!(!folds(&"é".repeat(500), ""), "short, whatever its bytes");
    }

    #[test]
    fn line_breaks_around_a_text_are_no_lines() {
        assert_eq!(lines(""), 0);
        assert_eq!(lines("one"), 1);
        assert_eq!(lines("one\ntwo\n"), 2);
        assert_eq!(lines("one\r\ntwo\r\nthree"), 3);
        assert_eq!(lines("\n\none\n\nthree\n\n"), 3);
        assert_eq!(lines("  \n"), 1);
    }

    #[test]
    fn a_chip_says_what_it_holds() {
        assert_eq!(title(1), "Pasted text");
        assert_eq!(title(2), "Pasted text 2");
        assert_eq!(detail("one"), "1 line · 3 bytes");
        assert_eq!(detail(&"x".repeat(1_400)), "1 line · 1 KB");
        assert_eq!(preview("\na\nb\n"), "a\nb");
        let long = preview(&many(9));
        assert!(long.ends_with("line 8\n…"), "{long}");
        assert_eq!(preview(&"é".repeat(121)), format!("{}…", "é".repeat(120)));
    }

    #[test]
    fn pasted_words_come_after_the_typed_ones() {
        let all = joined("help", ["\nFAIL\n", "", "two\nlines"]);
        assert_eq!(all, "help\n\nFAIL\n\ntwo\nlines");
        assert_eq!(joined("", ["only this\n"]), "only this");
    }

    #[test]
    fn sizes() {
        assert_eq!(size(0), "0 bytes");
        assert_eq!(size(1), "1 byte");
        assert_eq!(size(999), "999 bytes");
        assert_eq!(size(240_499), "240 KB");
        assert_eq!(size(999_600), "1 MB");
        assert_eq!(size(1_449_000), "1.4 MB");
        assert_eq!(size(50_000_000), "50 MB");
    }
}
