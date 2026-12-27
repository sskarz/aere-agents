//! A shell line in plain words: what its main command does ("Listing files", from `cd src && ls -la`), never the line itself.

use crate::words::{Group, Words, last_part, page, quoted, say};

/// So much of a line is looked at, in bytes.
const LOOKED_AT: usize = 4096;

pub(crate) fn words(line: &str) -> Words {
    let mut line = line.trim();
    if line.len() > LOOKED_AT {
        line = &line[..line.floor_char_boundary(LOOKED_AT)];
    }
    let mut commands = split(line);
    // What a shell was given to run: `/bin/zsh -lc 'ls -la'`.
    if let [only] = commands.as_slice()
        && let [shell, flag, inner, ..] = only.as_slice()
        && ["sh", "bash", "zsh"].contains(&last_part(shell).as_str())
        && flag.starts_with('-')
        && flag.contains('c')
    {
        commands = split(inner);
    }
    for command in &commands {
        let mut words = command.as_slice();
        while let Some((first, rest)) = words.split_first() {
            let is_before = ["env", "sudo", "time", "nohup"].contains(&first.as_str())
                || first.contains('=') && !first.starts_with('-');
            if !is_before {
                break;
            }
            words = rest;
        }
        let Some((first, args)) = words.split_first() else {
            continue;
        };
        let program = last_part(first);
        if !["cd", "export", "source", "set"].contains(&program.as_str()) {
            return command_words(&program, args);
        }
    }
    say("Running", "a command", Group::Command)
}

/// The commands of a line and their words, without the quotes. A line that was cut may end inside a quote.
fn split(line: &str) -> Vec<Vec<String>> {
    let mut commands = vec![Vec::new()];
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut letters = line.chars().peekable();
    while let Some(c) = letters.next() {
        let ends = quote.is_none() && (c.is_whitespace() || ";&|".contains(c));
        if ends {
            let command = commands.last_mut().expect("there is always one");
            command.extend(word.take());
            if ";&|\n".contains(c) {
                commands.push(Vec::new());
            }
            continue;
        }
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
    let command = commands.last_mut().expect("there is always one");
    command.extend(word);
    commands.retain(|command| !command.is_empty());
    commands
}

fn command_words(program: &str, args: &[String]) -> Words {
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
        "cat" | "echo" | "printf" => (args.iter().position(|arg| arg == ">" || arg == ">>"))
            .and_then(|at| args.get(at + 1))
            .map(String::as_str),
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
        "rm" | "rmdir" | "trash" if plain.len() == 1 => say("Deleting", &named("files")),
        "rm" | "rmdir" | "trash" => say("Deleting", "files"),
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
