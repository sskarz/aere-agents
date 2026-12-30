//! A command that another of the person's machines runs: `aere-ssh mac-mini "npm test"` (`crates/aere-ssh`).

const PROGRAM: &str = "aere-ssh";

/// The machine's name on a command line, and what runs there. `None`: another command, or one that does something here too.
pub(crate) fn place(line: &str) -> Option<(String, String)> {
    let line = inner(line)?;
    let (own, input) = own(&line)?;
    let mut rest = own.as_str();
    let program = word(&mut rest)?;
    let mut parts = program.rsplit('/');
    let is_it = match parts.next()? {
        PROGRAM => true,
        // (Today's Mac app has it so.)
        "ssh" => (parts.next()).is_some_and(|dir| dir.starts_with(".aere") || dir == PROGRAM),
        _ => false,
    };
    if !is_it {
        return None;
    }
    let mut name = word(&mut rest)?;
    while name.starts_with('-') {
        // The ones that take a word of their own.
        if name.len() == 2 && name.ends_with(|c| "bcDEeFIiJLlmOopQRSWw".contains(c)) {
            word(&mut rest)?;
        }
        name = word(&mut rest)?;
    }
    let name = name.rsplit('@').next()?;
    let is_name = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    if name.is_empty() || name.len() > 48 || !name.chars().all(is_name) {
        return None;
    }
    let mut asked = whole_quote(rest.trim()).unwrap_or(rest.trim());
    // A script it is handed.
    if let Some(input) = &input {
        let program = asked.split_whitespace().next().unwrap_or_default();
        let program = program.rsplit('/').next().unwrap_or_default();
        if ["", "sh", "bash", "zsh"].contains(&program) {
            asked = input;
        }
    }
    Some((name.to_owned(), asked.to_owned()))
}

/// The line, without the shell that an agent runs all in (`/bin/zsh -lc "…"`).
fn inner(line: &str) -> Option<String> {
    // (Of a longer one, nobody looks at the end.)
    if line.len() > crate::words::LOOKED_AT || !line.contains("ssh") {
        return None;
    }
    let line = line.trim();
    let mut rest = line;
    let shell = word(&mut rest)?;
    if ["sh", "bash", "zsh"].contains(&shell.rsplit('/').next()?) {
        let flags = word(&mut rest)?;
        if flags.starts_with('-') && flags.ends_with('c') {
            let rest = rest.trim();
            let quote = rest.chars().next()?;
            let text = rest.strip_prefix(quote)?.strip_suffix(quote)?;
            return match quote {
                '\'' => Some(text.replace("'\\''", "'").replace("'\"'\"'", "'")),
                '"' => Some(unescaped(text)),
                _ => None,
            };
        }
    }
    Some(line.to_owned())
}

/// What stands in double quotes, as the shell reads it.
fn unescaped(text: &str) -> String {
    let mut said = String::with_capacity(text.len());
    let mut letters = text.chars().peekable();
    while let Some(letter) = letters.next() {
        match letters.peek() {
            Some(next) if letter == '\\' && "\"\\$`".contains(*next) => {
                said.extend(letters.next());
            }
            _ => said.push(letter),
        }
    }
    said
}

/// `'a b'` without its quotes, if they are around all of it.
fn whole_quote(text: &str) -> Option<&str> {
    let quote = text.chars().next().filter(|c| ['"', '\''].contains(c))?;
    let inner = text.strip_prefix(quote)?.strip_suffix(quote)?;
    (!inner.contains(quote)).then_some(inner.trim())
}

fn word<'a>(rest: &mut &'a str) -> Option<&'a str> {
    let text = rest.trim_start();
    let first = text.chars().next()?;
    if ['"', '\''].contains(&first)
        && let Some((word, after)) = text[1..].split_once(first)
    {
        *rest = after;
        return Some(word);
    }
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    let word;
    (word, *rest) = text.split_at(end);
    Some(word)
}

/// What of a line goes to `ssh`, and the text it is handed (`<<'EOF'`). What this machine's shell does behind it may only show less of the
/// answer (`2>&1 | tail -20`). `None`: it does more, so the line isn't only about the other machine.
fn own(line: &str) -> Option<(String, Option<String>)> {
    let mut quote = None;
    let mut is_escaped = false;
    let mut end = line.len();
    for (at, next) in line.char_indices() {
        if is_escaped {
            is_escaped = false;
        } else if next == '\\' && quote != Some('\'') {
            is_escaped = true;
        } else if quote != Some('\'')
            && (next == '`' || next == '$' && line[at + 1..].starts_with('('))
        {
            return None;
        } else if quote.is_some() {
            if quote == Some(next) {
                quote = None;
            }
        } else if ['\'', '"'].contains(&next) {
            quote = Some(next);
        } else if "&|;<>\r\n".contains(next) {
            end = at;
            break;
        }
    }
    let (own, mut rest) = line.split_at(end);
    if let Some(text) = rest.strip_prefix("<<") {
        let (mark, text) = text.split_once('\n')?;
        // (Unquoted, this machine's shell would run what is in it.)
        let mark = whole_quote(mark.trim()).filter(|mark| !mark.is_empty())?;
        let text = text.trim_end_matches('\n');
        let input = text.strip_suffix(mark)?;
        let is_alone = input.is_empty() || input.ends_with('\n');
        let is_first = !input.lines().any(|line| line == mark);
        return (is_alone && is_first).then(|| {
            (
                own.to_owned(),
                Some(input.trim_end_matches('\n').to_owned()),
            )
        });
    }
    let mut own = own;
    if let Some(before) = own.strip_suffix(" 2") {
        let shown = [">&1", "> /dev/null", ">/dev/null"];
        if let Some(after) = shown.iter().find_map(|arrow| rest.strip_prefix(arrow)) {
            (own, rest) = (before, after.trim_start_matches(' '));
        }
    }
    let only_shows = |part: &str| {
        !part.contains(['&', ';', '<', '>', '`', '$', '\r', '\n'])
            && ["head", "tail", "grep", "wc", "cat", "cut"]
                .contains(&part.split_whitespace().next().unwrap_or_default())
    };
    let is_own = rest.is_empty()
        || (rest.strip_prefix('|')).is_some_and(|rest| rest.split('|').all(only_shows));
    is_own.then(|| (own.to_owned(), None))
}

#[cfg(test)]
mod tests {
    use super::place;

    #[test]
    fn a_line_says_where_it_runs() {
        for (line, name, command) in [
            (r#"aere-ssh mac-mini "npm test""#, "mac-mini", "npm test"),
            ("~/.aere/ssh mac-mini", "mac-mini", ""),
            (
                "/Users/ada/.aere-dev/ssh -tt -o LogLevel=ERROR ada@studio 'cd app && ls'",
                "studio",
                "cd app && ls",
            ),
            (
                "'/tmp/x y/bin/aere-ssh' mac-mini uname -a",
                "mac-mini",
                "uname -a",
            ),
            ("aere-ssh mac-mini 'a' 'b'", "mac-mini", "'a' 'b'"),
            (r#"aere-ssh m "npm test" 2>&1 | tail -20"#, "m", "npm test"),
            ("aere-ssh m 'ls' 2>/dev/null", "m", "ls"),
            (
                "aere-ssh m 'cd a && rm b; echo $(ls) > c'",
                "m",
                "cd a && rm b; echo $(ls) > c",
            ),
            (
                "aere-ssh m 'bash -s' <<'EOF'\nrm -rf build\nEOF",
                "m",
                "rm -rf build",
            ),
            (
                "aere-ssh m \"cat > a\" <<'EOF'\nhello\nEOF\n",
                "m",
                "cat > a",
            ),
            ("/bin/zsh -lc \"aere-ssh m 'ls -la'\"", "m", "ls -la"),
            (r#"bash -lc "aere-ssh m \"npm test\"""#, "m", "npm test"),
            (r"bash -c 'aere-ssh m '\''npm test'\'''", "m", "npm test"),
        ] {
            let expected = Some((name.to_owned(), command.to_owned()));
            assert_eq!(place(line), expected, "{line}");
        }
    }

    #[test]
    fn a_line_that_does_something_here_is_not_there() {
        for here in [
            "&& rm -rf build",
            "|| rm a",
            "; rm a",
            ";rm a",
            "\nrm a",
            "\r\nrm a",
            "| sh",
            "| tee a",
            "> a",
            "2>&1 > a",
            "2>a",
            "& rm a",
            "| tail -1 && rm a",
            "| tail $(rm a)",
            "\"$(rm a)\"",
            "\"`rm a`\"",
            "< a",
            "<<EOF\n$(rm a)\nEOF",
            "<<'EOF'\nls\nEOF\nrm a",
            "<<'EOF'\nls\nEOF\nrm a\nEOF",
        ] {
            assert_eq!(
                place(&format!("aere-ssh mac-mini ls {here}")),
                None,
                "{here}"
            );
        }
        for line in [
            "aere-ssh -o a;rm mac-mini ls",
            "ssh mac-mini ls",
            "cat ~/.aere/ssh",
            "aere-ssh",
            "aere-ssh -p",
            "aere-ssh Mac ls",
            "bash -lc \"aere-ssh m ls\" && rm a",
            "bash -lc aere-ssh",
            "",
        ] {
            assert_eq!(place(line), None, "{line}");
        }
        let long = format!("aere-ssh m '{}'; rm a", "a".repeat(5000));
        assert_eq!(place(&long), None, "what was cut off could do anything");
    }
}
