//! A shell line in plain words: what its first command does ("Listing files", from `cd src && ls -la`), and what it deletes. Never the line itself.

use crate::words::{Group, Words, beginning, last_part, one_line, page, quoted, say};

/// How deep a command is looked for in another one: `bash -c '…'`, `$(…)`, `find -exec …`.
const DEPTH: usize = 3;

/// What its first command does. One that deletes is said wherever it stands: "Listing files and deleting build".
pub(crate) fn words(line: &str) -> Words {
    let programs = programs(line);
    let Some(first) = programs.first() else {
        return say("Running", "a command", Group::Command);
    };
    let deletes = first.deletes().is_some();
    let first = command_words(&first.name, &first.args, first.writes.as_deref());
    match deleted(&programs) {
        Some(what) if deletes => say("Deleting", what, Group::Command),
        Some(what) => first.and_deleting(&what),
        None => first,
    }
}

/// What a line deletes, if it does.
pub(crate) fn deletion(line: &str) -> Option<String> {
    deleted(&programs(line))
}

fn deleted(programs: &[Program]) -> Option<String> {
    let mut all = programs.iter().filter_map(Program::deletes);
    match (all.next()?.as_slice(), all.next()) {
        // (A name that the shell fills in says nothing.)
        ([name], None) if !name.contains(['$', '*', '?', '[', '{']) => {
            Some(one_line(&last_part(name), 40))
        }
        _ => Some("files".to_owned()),
    }
}

// The programs of a line.

/// A program that a line runs, wherever in it.
struct Program {
    name: String,
    args: Vec<String>,
    /// The file that what it prints goes to.
    writes: Option<String>,
}

const DELETE: [&str; 5] = ["rm", "rmdir", "trash", "unlink", "shred"];

impl Program {
    /// The names it deletes: none when only the program knows them.
    fn deletes(&self) -> Option<Vec<&str>> {
        match self.name.as_str() {
            "find" | "fd" => {
                let is_name =
                    |at: usize| at > 0 && ["-name", "-iname"].contains(&&*self.args[at - 1]);
                let mut args = self.args.iter().enumerate();
                args.any(|(at, arg)| arg == "-delete" && !is_name(at))
                    .then(Vec::new)
            }
            "git" => {
                let args = without_flags(&self.args, &["-C", "-c", "--git-dir", "--work-tree"]);
                let (sub, args) = args.split_first()?;
                // (Those that only say what they would delete.)
                let is_trial = args.iter().any(|arg| {
                    ["--dry-run", "--cached"].contains(&arg.as_str())
                        || arg.starts_with('-') && !arg.starts_with("--") && arg.contains('n')
                });
                match sub.as_str() {
                    "clean" if !is_trial => Some(Vec::new()),
                    "rm" if !is_trial => Some(names(args)),
                    _ => None,
                }
            }
            name => DELETE.contains(&name).then(|| names(&self.args)),
        }
    }
}

fn names(args: &[String]) -> Vec<&str> {
    let args = args.iter().map(String::as_str);
    args.filter(|arg| !arg.starts_with('-')).collect()
}

fn programs(line: &str) -> Vec<Program> {
    let line = beginning(line.trim());
    // (Some send it as code: `ls -la`.)
    let bare = line
        .strip_prefix('`')
        .and_then(|line| line.strip_suffix('`'));
    let line = bare.filter(|line| !line.contains('`')).unwrap_or(line);
    in_line(line, DEPTH)
}

fn in_line(line: &str, depth: usize) -> Vec<Program> {
    let commands = split(line, depth).into_iter();
    commands
        .flat_map(|command| in_command(&command.words, command.writes, depth))
        .collect()
}

/// The program of a command and those it runs itself. None of what only prepares others: `cd …`, `[ -f a ]`.
fn in_command(words: &[String], writes: Option<String>, depth: usize) -> Vec<Program> {
    let Some((name, args)) = without_prefixes(words).split_first() else {
        return Vec::new();
    };
    let name = last_part(name);
    let deeper = depth.saturating_sub(1);
    let mut inner = Vec::new();
    match name.as_str() {
        "cd" | "pushd" | "popd" | "export" | "source" | "." | "set" | "[" | "[[" | "test"
        | "true" | ":" => return inner,
        "sh" | "bash" | "zsh" if depth > 0 => {
            if let Some(code) = code(args) {
                return in_line(code, deeper);
            }
        }
        "find" | "fd" if depth > 0 => {
            let runs = [
                "-exec",
                "-execdir",
                "-ok",
                "-okdir",
                "-x",
                "-X",
                "--exec",
                "--exec-batch",
            ];
            let mut parts = args.splitn(2, |arg| runs.contains(&arg.as_str())).skip(1);
            let command = parts.next().unwrap_or_default();
            let command = command.split(|arg| arg == ";" || arg == "+").next();
            inner = in_command(command.unwrap_or_default(), None, deeper);
        }
        _ => {}
    }
    let args = args.to_vec();
    inner.insert(0, Program { name, args, writes });
    inner
}

/// The code that a shell is given to run: `-lc 'ls -la'`.
fn code(args: &[String]) -> Option<&str> {
    let is_flag = |arg: &&String| arg.starts_with(['-', '+']);
    let has_code =
        (args.iter().take_while(is_flag)).any(|flag| !flag.starts_with("--") && flag.contains('c'));
    let args = without_flags(args, &["-o", "+o", "-O"]);
    args.first().filter(|_| has_code).map(String::as_str)
}

/// `words` from the program on: without `sudo -u me`, `A=1`, `then`.
fn without_prefixes(mut words: &[String]) -> &[String] {
    while let Some((first, rest)) = words.split_first() {
        if first.contains('=') && !first.starts_with('-') {
            words = rest;
            continue;
        }
        let first = last_part(first);
        // Flags whose next word is theirs.
        let valued: &[&str] = match first.as_str() {
            "do" | "then" | "else" | "elif" | "if" | "while" | "until" | "{" | "!" | "time"
            | "nohup" | "exec" => &[],
            "command"
                if !rest
                    .first()
                    .is_some_and(|arg| ["-v", "-V"].contains(&arg.as_str())) =>
            {
                &[]
            }
            "sudo" => &["-u", "-g", "-h", "-p", "-C", "-T", "-U", "-D", "-R"],
            "env" => &["-u", "-C", "-S"],
            "nice" => &["-n"],
            "timeout" => &["-s", "-k"],
            "xargs" => &["-n", "-P", "-I", "-L", "-s", "-d", "-E", "-a"],
            _ => break,
        };
        words = without_flags(rest, valued);
        if first == "timeout" {
            words = words.split_first().map_or(words, |(_, rest)| rest);
        }
    }
    words
}

/// `args` from the first one on that is no flag, nor the value of one of `valued`.
fn without_flags<'a>(mut args: &'a [String], valued: &[&str]) -> &'a [String] {
    while let Some((flag, rest)) = args.split_first() {
        if !flag.starts_with(['-', '+']) {
            break;
        }
        let has_value = valued.contains(&flag.as_str()) && !rest.is_empty();
        args = if has_value { &rest[1..] } else { rest };
        if flag == "--" {
            break;
        }
    }
    args
}

// The commands of a line.

/// One command of a line, without the quotes.
#[derive(Debug, Default)]
struct Command {
    words: Vec<String>,
    writes: Option<String>,
}

/// The word after an arrow is no word of the command.
enum Arrow {
    Writes,
    Other,
    /// `<<`: what ends the text that follows the line.
    Text,
}

#[derive(Default)]
struct Split {
    commands: Vec<Command>,
    word: Option<String>,
    arrow: Option<Arrow>,
    /// The ends of the texts that follow this line.
    texts: Vec<String>,
}

impl Split {
    fn push(&mut self, c: char) {
        self.word.get_or_insert_default().push(c);
    }

    fn end_word(&mut self) {
        let Some(word) = self.word.take() else { return };
        if self.commands.is_empty() {
            self.commands.push(Command::default());
        }
        let command = self.commands.last_mut().expect("there is one");
        match self.arrow.take() {
            None => command.words.push(word),
            Some(Arrow::Writes) if !word.starts_with("/dev/") => command.writes = Some(word),
            Some(Arrow::Writes | Arrow::Other) => {}
            Some(Arrow::Text) => self.texts.push(word),
        }
    }

    fn end_command(&mut self) {
        self.end_word();
        self.arrow = None;
        self.commands.push(Command::default());
    }
}

/// The commands of a line, then those in its `$(…)`. One that was cut may end inside a quote.
fn split(line: &str, depth: usize) -> Vec<Command> {
    let letters: Vec<char> = line.replace("\r\n", "\n").chars().collect();
    let mut split = Split::default();
    let mut inner: Vec<String> = Vec::new();
    let mut quote = None;
    let mut at = 0;
    while let Some(&c) = letters.get(at) {
        let start = at;
        at += 1;
        let next = letters.get(at).copied();
        if quote == Some('\'') {
            match c {
                '\'' => quote = None,
                _ => split.push(c),
            }
            continue;
        }
        let is_quoted = quote.is_some();
        match c {
            '\\' => match next {
                // (The line goes on in the next one.)
                Some('\n') => at += 1,
                Some(next) if !is_quoted || "\"\\$`".contains(next) => {
                    split.push(next);
                    at += 1;
                }
                _ => split.push(c),
            },
            '"' | '\'' if !is_quoted || c == '"' => {
                quote = (!is_quoted).then_some(c);
                split.word.get_or_insert_default();
            }
            '$' if next == Some('(') => {
                let close = closing(&letters, at).unwrap_or(letters.len());
                if letters.get(at + 1) != Some(&'(') {
                    inner.push(letters[at + 1..close].iter().collect());
                }
                split.push('$');
                at = letters.len().min(close + 1);
            }
            '`' => {
                let close = letters[at..].iter().position(|c| *c == '`');
                let close = close.map_or(letters.len(), |length| at + length);
                inner.push(letters[at..close].iter().collect());
                split.push('$');
                at = letters.len().min(close + 1);
            }
            _ if is_quoted => split.push(c),
            '#' if split.word.is_none() => at = line_end(&letters, at),
            // A sum: `((a << 2))`.
            '(' if next == Some('(')
                && let Some(close) = closing(&letters, start)
                && letters[close - 1] == ')' =>
            {
                at = close + 1;
            }
            '<' | '>' | '&' if c != '&' || next == Some('>') => {
                // (The 2 of "2>" belongs to the arrow: that is no output.)
                let is_number = |word: &mut String| {
                    !word.is_empty() && word.chars().all(|c| c.is_ascii_digit())
                };
                let number = split.word.take_if(is_number);
                split.end_word();
                let length = letters[at..]
                    .iter()
                    .take_while(|c| "<>&|-".contains(**c))
                    .count();
                at += length;
                let arrow: String = letters[start..at].iter().collect();
                split.arrow = Some(if arrow.starts_with("<<") && !arrow.starts_with("<<<") {
                    Arrow::Text
                } else if arrow.contains('>')
                    && !arrow.ends_with('&')
                    && number.is_none_or(|number| number == "1")
                {
                    Arrow::Writes
                } else {
                    Arrow::Other
                });
            }
            '\n' => {
                split.end_command();
                for end in std::mem::take(&mut split.texts) {
                    while at < letters.len() {
                        let line = at..line_end(&letters, at);
                        at = letters.len().min(line.end + 1);
                        if letters[line].iter().collect::<String>().trim() == end {
                            break;
                        }
                    }
                }
            }
            ';' | '&' | '|' | '(' | ')' => split.end_command(),
            _ if c.is_whitespace() => split.end_word(),
            _ => split.push(c),
        }
    }
    split.end_word();
    let mut commands = split.commands;
    if depth > 0 {
        commands.extend((inner.iter()).flat_map(|line| self::split(line, depth - 1)));
    }
    commands.retain(|command| !command.words.is_empty());
    commands
}

/// Where the line at `at` ends.
fn line_end(letters: &[char], at: usize) -> usize {
    let length = letters[at..].iter().position(|c| *c == '\n');
    length.map_or(letters.len(), |length| at + length)
}

/// The bracket that closes the one at `open`.
fn closing(letters: &[char], open: usize) -> Option<usize> {
    let (mut depth, mut quote, mut is_escaped) = (0, None, false);
    for (at, &c) in letters.iter().enumerate().skip(open) {
        if std::mem::take(&mut is_escaped) {
            continue;
        }
        match (c, quote) {
            ('\\', None | Some('"')) => is_escaped = true,
            (_, Some(open)) => quote = quote.filter(|_| c != open),
            ('"' | '\'', None) => quote = Some(c),
            ('(', None) => depth += 1,
            (')', None) if depth == 1 => return Some(at),
            (')', None) => depth -= 1,
            _ => {}
        }
    }
    None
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
            "" => say("Running", "git"),
            _ => say("Running", &format!("git {}", one_line(sub, 30))),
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
            let is_flag = |arg: &&String| arg.starts_with('-');
            let is_code = (args.iter().take_while(is_flag))
                .any(|flag| ["-c", "-e", "-lc"].contains(&flag.as_str()));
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
        "tar" if unpacks(args) => say("Unpacking", "files"),
        "tar" => say("Packing", "files"),
        "jq" => say("Reading", "JSON"),
        "sed" | "awk" if has("-i") => say("Editing", &named("a file")),
        // (Its last word is the file only when there are two: the first is what it does.)
        "sed" | "awk" if plain.len() > 1 => say("Reading", &named("a file")),
        "sed" | "awk" => say("Reading", "text"),
        _ => say("Running", "a command"),
    }
}

/// `tar xf a.tar`, `tar -C b -xf a.tar`.
fn unpacks(args: &[String]) -> bool {
    let is_short = |arg: &String| arg.starts_with('-') && !arg.starts_with("--");
    let is_bare = |arg: &String| arg.chars().all(|c| c.is_ascii_alphabetic());
    args.first()
        .is_some_and(|arg| is_bare(arg) && arg.contains('x'))
        || args
            .iter()
            .any(|arg| is_short(arg) && arg.contains('x') || arg == "--extract")
}
