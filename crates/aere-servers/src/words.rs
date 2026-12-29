//! A command line's words, and what a tool says, for the person.

/// The words of `line` as a shell would split them (quotes and backslashes; nothing is expanded), but for a `~` at the start of one, which
/// is `home`. `None`: there is no command in it.
pub fn split(line: &str, home: Option<&std::path::Path>) -> Option<Vec<String>> {
    let words = shell_words(line, cfg!(windows)).into_iter().map(|word| {
        let Some(home) = home.map(|home| home.to_string_lossy()) else {
            return word;
        };
        match word.strip_prefix('~') {
            Some("") => home.into_owned(),
            Some(rest) if rest.starts_with(['/', '\\']) => format!("{home}{rest}"),
            _ => word,
        }
    });
    let words: Vec<String> = words.collect();
    words
        .first()
        .is_some_and(|command| !command.is_empty())
        .then_some(words)
}

/// `is_windows`: a backslash stands between folders there.
pub(crate) fn shell_words(line: &str, is_windows: bool) -> Vec<String> {
    let mut words = Vec::new();
    // `None`: between two words.
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut chars = line.chars().peekable();
    while let Some(char) = chars.next() {
        match (char, quote) {
            ('\\', None | Some('"')) if !is_windows => {
                let word = word.get_or_insert_default();
                let Some(next) = chars.next() else { break };
                // In double quotes a backslash only escapes these: "\d+" stays \d+.
                if quote.is_some() && !"$`\"\\".contains(next) {
                    word.push('\\');
                }
                word.push(next);
            }
            // (Windows: only a quote is escaped.)
            ('\\', _) if is_windows && quote != Some('\'') && chars.peek() == Some(&'"') => {
                word.get_or_insert_default().extend(chars.next());
            }
            (_, Some(open)) if char == open => quote = None,
            ('\'' | '"', None) => {
                quote = Some(char);
                word.get_or_insert_default();
            }
            (_, None) if char.is_whitespace() => words.extend(word.take()),
            _ => word.get_or_insert_default().push(char),
        }
    }
    words.extend(word);
    words
}

/// `word` as [`split`] reads it back.
pub fn quoted(word: &str) -> String {
    let is_plain =
        |c: char| c.is_alphanumeric() || "-_./:=@%+,~".contains(c) || cfg!(windows) && c == '\\';
    if !word.is_empty() && word.chars().all(is_plain) {
        return word.into();
    }
    if cfg!(windows) {
        return format!("\"{}\"", word.replace('"', "\\\""));
    }
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// Whether a character shows nothing, or turns around what others show.
pub fn is_unseen(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{fe00}'..='\u{fe0f}' | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}'
            | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}'
            | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
}

/// What can be seen of `text`: a space for a line's end and the like, nothing for the rest.
pub(crate) fn seen(text: &str) -> impl Iterator<Item = char> {
    let spaced = text.chars().map(|c| if c.is_control() { ' ' } else { c });
    spaced.filter(|c| !is_unseen(*c))
}

/// Letters of a sentence for the person.
const LONGEST: usize = 200;

/// `text` on one line, short, with nothing in it that can't be seen, and without any of `secrets`: some tools repeat the key they were given.
pub fn sentence(text: &str, secrets: &[String]) -> String {
    let text = without_secrets(text, secrets);
    let seen: String = seen(&text).collect();
    let mut line = seen.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((end, _)) = line.char_indices().nth(LONGEST) {
        line.truncate(end);
        line.push('…');
    }
    line
}

/// Every whole one goes, then its parts: the key of "Bearer …" alone, too.
pub(crate) fn without_secrets(text: &str, secrets: &[String]) -> String {
    let mut parts: Vec<&str> = secrets
        .iter()
        .flat_map(|secret| std::iter::once(secret.as_str()).chain(secret.split_whitespace()))
        .filter(|part| part.chars().count() >= 6)
        .collect();
    // (A key that begins as another would leave that one's end.)
    parts.sort_by_key(|part| std::cmp::Reverse(part.len()));
    let mut text = text.to_owned();
    for part in parts {
        text = text.replace(part, "•••");
    }
    text
}

/// The line of a program's last words that says most: the last that names an error, else the last.
pub(crate) fn last_words(text: &str) -> Option<&str> {
    const TELLING: [&str; 7] = [
        "error",
        "invalid",
        "missing",
        "required",
        "denied",
        "unauthorized",
        "not found",
    ];
    let mut lines = text.lines().map(str::trim).filter(|line| {
        !line.starts_with("at ")
            && !line.starts_with("npm notice")
            && line.contains(char::is_alphabetic)
    });
    let tells = |line: &&str| {
        let line = line.to_lowercase();
        TELLING.iter().any(|word| line.contains(word))
    };
    lines.clone().rfind(tells).or_else(|| lines.next_back())
}
