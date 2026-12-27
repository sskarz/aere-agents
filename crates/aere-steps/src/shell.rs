//! A shell line in plain words: what its main command does ("Listing files", from `cd src && ls -la`), never the line itself.

use crate::words::{Group, Words, beginning, last_part, one_line, page, quoted, say};

/// One command of a line, without the quotes.
#[derive(Debug, Default)]
struct Command {
    words: Vec<String>,
    /// The file that what it prints goes to.
    writes: Option<String>,
}

/// What its first command does. One that deletes is said wherever it stands: "Listing files and deleting build".
pub(crate) fn words(line: &str) -> Words {
    let commands = programs(line);
    let Some((program, args, writes)) = commands.first() else {
        return say("Running", "a command", Group::Command);
    };
    let first = command_words(program, args, writes.as_deref());
    match deleted(&commands) {
        Some(what) if deletes(program, args) => say("Deleting", what, Group::Command),
        Some(what) => first.and_deleting(&what),
        None => first,
    }
}

/// What a line deletes, if it does.
pub(crate) fn deletion(line: &str) -> Option<String> {
    deleted(&programs(line))
}

type Program = (String, Vec<String>, Option<String>);

fn deleted(commands: &[Program]) -> Option<String> {
    let mut all = commands
        .iter()
        .filter(|(program, args, _)| deletes(program, args));
    let (program, args, _) = all.next()?;
    let mut names = args.iter().filter(|arg| !arg.starts_with('-'));
    match (names.next(), names.next(), all.next()) {
        // (A name that the shell fills in says nothing.)
        (Some(name), None, None)
            if DELETE.contains(&program.as_str()) && !name.contains(['$', '*']) =>
        {
            Some(one_line(&last_part(name), 40))
        }
        _ => Some("files".to_owned()),
    }
}

const DELETE: [&str; 5] = ["rm", "rmdir", "trash", "unlink", "shred"];

fn deletes(program: &str, args: &[String]) -> bool {
    let has = |word: &str| args.iter().any(|arg| arg == word);
    match program {
        "xargs" => DELETE.iter().any(|word| has(word)),
        // (Not a name it looks for, or a commit's words.)
        "find" | "fd" => {
            let runs = ["-exec", "-execdir", "-ok", "-x", "-X"];
            has("-delete")
                || (args.windows(2))
                    .any(|two| runs.contains(&two[0].as_str()) && DELETE.contains(&two[1].as_str()))
        }
        "git" => (args.windows(2)).any(|two| two[0] == "clean" && two[1].starts_with('-')),
        _ => DELETE.contains(&program),
    }
}

/// The programs a line runs, each with its words and the file it writes, without what only prepares them (`cd …`, `env`).
fn programs(line: &str) -> Vec<Program> {
    let mut commands = split(beginning(line.trim()));
    // What a shell was given to run: `/bin/zsh -lc 'ls -la'`.
    if let [only] = commands.as_slice()
        && let [shell, flag, inner, ..] = only.words.as_slice()
        && ["sh", "bash", "zsh"].contains(&last_part(shell).as_str())
        && flag.starts_with('-')
        && flag.contains('c')
    {
        commands = split(inner);
    }
    let is_before = |word: &String| {
        [
            "env", "sudo", "time", "nohup", "do", "then", "else", "{", "!",
        ]
        .contains(&word.as_str())
            || word.contains('=') && !word.starts_with('-')
    };
    (commands.into_iter())
        .filter_map(|command| {
            let mut words = command.words.into_iter().skip_while(is_before);
            let program = last_part(&words.next()?);
            Some((program, words.collect(), command.writes))
        })
        .filter(|(program, ..)| !["cd", "export", "source", "set"].contains(&program.as_str()))
        .collect()
}

/// The commands of a line. One that was cut may end inside a quote. What follows a line with "<<" is text, not commands.
fn split(line: &str) -> Vec<Command> {
    let mut commands = vec![Command::default()];
    let mut word: Option<String> = None;
    let mut quote = None;
    // The next word is where something goes to (`true`) or comes from.
    let mut goes: Option<bool> = None;
    let mut has_text = false;
    let mut letters = line.chars().peekable();
    loop {
        let c = letters.next();
        let is_arrow = quote.is_none()
            && (matches!(c, Some('<' | '>')) || c == Some('&') && letters.peek() == Some(&'>'));
        let is_end = quote.is_none() && c.is_some_and(|c| c.is_whitespace() || ";&|()".contains(c));
        let (Some(c), false) = (c, is_arrow || is_end) else {
            let command = commands.last_mut().expect("there is always one");
            // (The 2 of "2>" belongs to the arrow.)
            let is_number =
                |word: &String| !word.is_empty() && word.chars().all(|c| c.is_ascii_digit());
            let mut is_output = true;
            match (word.take(), goes) {
                (None, _) => {}
                (Some(file), Some(to)) => {
                    goes = None;
                    if to && !file.starts_with("/dev/") {
                        command.writes = Some(file);
                    }
                }
                (Some(word), None) if is_arrow && is_number(&word) => is_output = word == "1",
                (Some(word), None) => command.words.push(word),
            }
            let Some(c) = c else { break };
            if is_arrow {
                let mut arrow = c.to_string();
                while let Some(more) = letters.next_if(|c| "<>&|-".contains(*c)) {
                    arrow.push(more);
                }
                has_text |= arrow.starts_with("<<") && !arrow.starts_with("<<<");
                goes = Some(is_output && arrow.contains('>') && !arrow.ends_with('&'));
            } else if ";&|()\n".contains(c) {
                if c == '\n' && has_text {
                    break;
                }
                goes = None;
                commands.push(Command::default());
            }
            continue;
        };
        let word = word.get_or_insert_default();
        match (c, quote) {
            ('\'' | '"', Some(open)) if c == open => quote = None,
            ('\'' | '"', None) => quote = Some(c),
            ('\\', None) => word.extend(letters.next()),
            ('\\', Some('"')) => {
                word.push(letters.next_if(|c| "\"\\$`".contains(*c)).unwrap_or(c));
            }
            _ => word.push(c),
        }
    }
    commands.retain(|command| !command.words.is_empty());
    commands
}

fn command_words(program: &str, args: &[String], writes: Option<&str>) -> Words {
    let say = |verb, rest: &str| say(verb, rest, Group::Command);
    // Flags whose next word is theirs: `git -C dir`, `rg -t swift`, `head -n 20`.
    let valued: &[&str] = match program {
        "git" => &["-C", "-c"],
        "rg" | "grep" | "egrep" | "fgrep" | "ag" | "ack" => {
            &["-t", "-T", "-g", "--type", "--glob", "-m", "-A", "-B", "-C"]
        }
        "head" | "tail" => &["-n", "-c"],
        _ => &[],
    };
    let mut plain = Vec::new();
    let mut words = args.iter().map(String::as_str);
    while let Some(word) = words.next() {
        if valued.contains(&word) {
            words.next();
        } else if !word.starts_with('-') {
            plain.push(word);
        }
    }
    let has = |word: &str| args.iter().any(|arg| arg == word);
    let sub = plain.first().copied().unwrap_or_default();
    let named = |other: &str| {
        plain
            .last()
            .map_or(other.to_owned(), |path| last_part(path))
    };
    let written = match program {
        // `cat > notes.md << 'EOF'`, `echo hi >> log.txt`.
        "cat" | "echo" | "printf" => writes,
        "tee" => plain.first().copied(),
        _ => None,
    };
    if let Some(path) = written {
        return say("Writing", &last_part(path));
    }
    match program {
        "ls" | "tree" | "eza" | "exa" => say("Listing", "files"),
        "cat" | "head" | "tail" | "less" | "more" | "bat" | "nl" => {
            say("Reading", &named("a file"))
        }
        "rg" if has("--files") => say("Listing", "files"),
        "grep" | "rg" | "ag" | "ack" | "egrep" | "fgrep" if !sub.is_empty() => {
            say("Searching", &quoted(sub)).link("for")
        }
        "grep" | "rg" | "ag" | "ack" | "egrep" | "fgrep" => say("Searching", "files"),
        "find" | "fd" | "mdfind" | "locate" => say("Finding", "files"),
        "mkdir" => say("Making", "a folder"),
        "cp" | "rsync" | "ditto" => say("Copying", "files"),
        "mv" => say("Moving", "files"),
        "touch" => say("Creating", &named("a file")),
        "curl" | "wget" | "http" | "xh" => {
            let site = plain.iter().find_map(|word| page(word));
            let site = site.and_then(|page| Some(page.split('/').next()?.to_owned()));
            match site {
                Some(site) => say("Downloading", &format!("from {site}")),
                None => say("Downloading", "from the web"),
            }
        }
        "git" => match sub {
            "status" => say("Checking", "the changes"),
            "diff" => say("Looking", "at the changes"),
            "log" | "show" | "blame" => say("Reading", "the history"),
            "commit" => say("Saving", "a commit"),
            "push" => say("Pushing", "changes"),
            "pull" | "fetch" => say("Getting", "the latest changes"),
            "clone" => say("Downloading", "a project"),
            "checkout" | "switch" => say("Switching", "branches"),
            "add" => say("Staging", "changes"),
            _ => say("Using", "git"),
        },
        "gh" => say("Using", "GitHub"),
        "npm" | "pnpm" | "yarn" | "bun" | "pip" | "pip3" | "brew" | "cargo" | "swift" | "go"
        | "gem" | "uv" | "poetry" => {
            if ["install", "i", "add", "ci", "sync"].contains(&sub) {
                say("Installing", "packages")
            } else if has("test") || args.iter().any(|arg| arg.starts_with("test:")) {
                say("Running", "the tests")
            } else if has("build") {
                say("Building", "the project")
            } else if ["run", "start", "dev"].contains(&sub) {
                say("Running", "the project")
            } else {
                say("Running", program)
            }
        }
        "xcodebuild" | "make" | "cmake" | "gradle" | "ninja" | "tsc" | "swiftc" | "clang"
        | "gcc" => {
            if has("test") {
                say("Running", "the tests")
            } else {
                say("Building", "the project")
            }
        }
        "pytest" | "jest" | "vitest" | "rspec" => say("Running", "the tests"),
        "python" | "python3" | "node" | "ruby" | "perl" | "bash" | "sh" | "zsh" | "deno"
        | "osascript" => {
            // (With `-c` the word is the code itself.)
            let is_code = ["-c", "-e", "-lc"].iter().any(|flag| has(flag));
            if !is_code && sub.contains(['.', '/']) {
                say("Running", &last_part(sub))
            } else {
                say("Running", "a script")
            }
        }
        "echo" | "printf" => say("Printing", "a message"),
        "pwd" => say("Checking", "the current folder"),
        "whoami" | "id" => say("Checking", "the user name"),
        "hostname" | "scutil" | "uname" | "sw_vers" | "system_profiler" => {
            say("Checking", "this computer")
        }
        "df" => say("Checking", "free disk space"),
        "du" => say("Checking", "folder sizes"),
        "ps" | "top" | "pgrep" | "lsof" => say("Checking", "running programs"),
        "kill" | "pkill" | "killall" => say("Stopping", "a program"),
        "which" | "type" | "whereis" | "command" => say("Looking", "up a program"),
        "date" | "cal" => say("Checking", "the date"),
        "open" => say("Opening", &named("a file")),
        "sleep" => say("Waiting", "a moment"),
        "diff" | "cmp" => say("Comparing", "files"),
        "wc" => say("Counting", "lines"),
        "chmod" | "chown" => say("Changing", "file permissions"),
        "zip" | "gzip" => say("Packing", "files"),
        "unzip" | "gunzip" => say("Unpacking", "files"),
        "tar" if args.first().is_some_and(|flags| flags.contains('x')) => say("Unpacking", "files"),
        "tar" => say("Packing", "files"),
        "jq" => say("Reading", "JSON"),
        "sed" | "awk" if has("-i") => say("Editing", &named("a file")),
        // (Its last word is the file only when there are two: the first is what it does.)
        "sed" | "awk" if plain.len() > 1 => say("Reading", &named("a file")),
        "sed" | "awk" => say("Reading", "text"),
        _ => say("Running", "a command"),
    }
}
