//! A shell line in plain words: what its first command does ("Listing files", from `cd src && ls -la`), and what it deletes, commits or pushes. Never the line itself.

use crate::words::{Group, Words, beginning, last_part, one_line, page, quoted, say};

/// How deep a command is looked for in another one: `bash -c '…'`, `$(…)`, `find -exec …`.
const DEPTH: usize = 3;

/// What its first command does. One that deletes is said wherever it stands: "Listing files and deleting build".
/// So is a commit or a push: `git add -A && git commit` is a commit.
pub(crate) fn words(line: &str) -> Words {
    let programs = programs(line);
    let Some(mut first) = programs.first() else {
        return say("Running", "a command", Group::Command);
    };
    // (What is only staged for it goes without saying.)
    let commit = programs
        .iter()
        .find(|one| one.saves() == Some(Saves::Commits));
    if let Some(commit) = commit.filter(|_| first.git().is_some_and(|(sub, _)| sub == "add")) {
        first = commit;
    }
    let mut also = Vec::new();
    let words = match deleted(&programs) {
        Some(what) if first.deletes().is_some() => say("Deleting", what, Group::Command),
        what => {
            also.extend(what.map(|what| format!("deleting {what}")));
            command_words(&first.name, &first.args, first.writes.as_deref())
        }
    };
    // (A push says that there is a commit.)
    let most = programs.iter().filter_map(Program::saves).max();
    if most > first.saves() {
        also.extend(most.map(|most| most.words().to_owned()));
    }
    words.and(&also)
}

/// What a line does with git that is never left unsaid.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Saves {
    Commits,
    Pushes,
}

impl Saves {
    fn words(self) -> &'static str {
        match self {
            Self::Commits => "saving a commit",
            Self::Pushes => "pushing changes",
        }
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

const DELETE: [&str; 6] = ["rm", "rmdir", "trash", "unlink", "shred", "rimraf"];

const SHELLS: [&str; 3] = ["sh", "bash", "zsh"];

impl Program {
    /// A shell that reads what it runs.
    fn is_bare_shell(&self) -> bool {
        let (flags, rest) = shell_flags(&self.args);
        SHELLS.contains(&self.name.as_str()) && (rest.is_empty() || flags.contains('s'))
    }

    /// What git is to do, and the words after that.
    fn git(&self) -> Option<(&str, &[String])> {
        if self.name != "git" {
            return None;
        }
        let args = without_flags(&self.args, &["-C", "-c", "--git-dir", "--work-tree"]);
        args.split_first().map(|(sub, args)| (sub.as_str(), args))
    }

    fn saves(&self) -> Option<Saves> {
        // (Those that only say what they would do.)
        match self.git()? {
            (_, args) if args.iter().any(|arg| arg == "--dry-run") => None,
            ("commit", _) => Some(Saves::Commits),
            ("push", _) => Some(Saves::Pushes),
            _ => None,
        }
    }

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
                let (sub, args) = self.git()?;
                // (Those that only say what they would delete.)
                let is_trial = args.iter().any(|arg| {
                    ["--dry-run", "--cached"].contains(&arg.as_str())
                        || arg.starts_with('-') && !arg.starts_with("--") && arg.contains('n')
                });
                match sub {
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
        .flat_map(|command| {
            let all = in_command(&command.words, command.writes, depth);
            match command.text {
                // (What a shell is given to read is code, too: `bash <<EOF`.)
                Some(text) if depth > 0 && all.first().is_some_and(Program::is_bare_shell) => {
                    in_line(&text, depth - 1)
                }
                _ => all,
            }
        })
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
        shell if depth > 0 && SHELLS.contains(&shell) => {
            if let Some(code) = code(args) {
                return in_line(code, deeper);
            }
        }
        "eval" if depth > 0 => return in_line(&args.join(" "), deeper),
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
            let mut rest = args;
            while let Some(at) = rest.iter().position(|arg| runs.contains(&arg.as_str())) {
                let is_end = |arg: &String| arg == ";" || arg == "+";
                let command = &rest[at + 1..];
                let end = command.iter().position(is_end).unwrap_or(command.len());
                inner.extend(in_command(&command[..end], None, deeper));
                rest = &command[end..];
            }
        }
        _ => {}
    }
    let args = args.to_vec();
    inner.insert(0, Program { name, args, writes });
    inner
}

/// The code that a shell is given to run: `-lc 'ls -la'`, `-euo pipefail -c ls`.
fn code(args: &[String]) -> Option<&str> {
    let (flags, rest) = shell_flags(args);
    let code = rest.first().filter(|_| flags.contains('c'));
    code.map(String::as_str)
}

/// The letters of a shell's flags, and what follows those.
fn shell_flags(mut args: &[String]) -> (String, &[String]) {
    let mut flags = String::new();
    while let Some((flag, rest)) = args.split_first() {
        if !flag.starts_with(['-', '+']) {
            break;
        }
        args = rest;
        if flag.starts_with("--") {
            continue;
        }
        flags.push_str(&flag[1..]);
        if flag.ends_with(['o', 'O']) {
            args = args.get(1..).unwrap_or_default();
        }
    }
    (flags, args)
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
            "doas" => &["-u", "-C"],
            "npx" | "bunx" => &["-p", "--package"],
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
    /// What follows its line: `<<EOF`.
    text: Option<String>,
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
    /// Within a list, `names=(rm ls)`: its words are no command.
    is_in_list: bool,
    /// The texts that follow this line: whose they are, and what ends them.
    texts: Vec<(usize, String)>,
}

impl Split {
    fn push(&mut self, c: char) {
        self.word.get_or_insert_default().push(c);
    }

    fn end_word(&mut self) {
        let Some(word) = self.word.take().filter(|_| !self.is_in_list) else {
            return;
        };
        if self.commands.is_empty() {
            self.commands.push(Command::default());
        }
        let last = self.commands.len() - 1;
        let command = &mut self.commands[last];
        match self.arrow.take() {
            None => command.words.push(word),
            Some(Arrow::Writes) if !word.starts_with("/dev/") => command.writes = Some(word),
            Some(Arrow::Writes | Arrow::Other) => {}
            Some(Arrow::Text) => self.texts.push((last, word)),
        }
    }

    /// `[[ $a =~ ^(rm|ls)$ ]]`: until its end, brackets and arrows are words.
    fn is_in_test(&self) -> bool {
        let words = self.commands.last().map(|command| &command.words[..]);
        words.is_some_and(|words| {
            let first = words
                .iter()
                .find(|word| !["if", "elif", "while", "until", "!"].contains(&word.as_str()));
            first.is_some_and(|word| word == "[[")
                && words.last().is_some_and(|word| word != "]]")
                && self.word.as_ref().is_none_or(|word| word != "]]")
        })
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
            // `$'it\'s'`
            '$' if next == Some('\'') && !is_quoted => {
                let close = closing_quote(&letters, at + 1);
                split.word.get_or_insert_default();
                let mut text = letters[at + 1..close].iter();
                while let Some(&c) = text.next() {
                    let c = if c == '\\' { text.next() } else { Some(&c) };
                    split.push(*c.unwrap_or(&'\\'));
                }
                at = letters.len().min(close + 1);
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
            '(' | ')' | '<' | '>' | '&' | '|' if split.is_in_test() => split.push(c),
            ')' if split.is_in_list => {
                split.word = None;
                split.is_in_list = false;
            }
            '(' | '<' | '>' | '&' | '|' | ';' | '\n' if split.is_in_list => split.end_word(),
            '(' if split.word.as_ref().is_some_and(|word| word.ends_with('=')) => {
                split.end_word();
                split.is_in_list = true;
            }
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
                for (whose, end) in std::mem::take(&mut split.texts) {
                    let from = at;
                    at = after_text(&letters, at, &end);
                    split.commands[whose].text = Some(letters[from..at].iter().collect());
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

/// Where the line after `end` begins, or the text does.
fn after_text(letters: &[char], mut at: usize, end: &str) -> usize {
    while at < letters.len() {
        let line = at..line_end(letters, at);
        at = letters.len().min(line.end + 1);
        if letters[line].iter().collect::<String>().trim() == end {
            break;
        }
    }
    at
}

/// The end of the text in `$'…'` that begins at `at`.
fn closing_quote(letters: &[char], mut at: usize) -> usize {
    while let Some(c) = letters.get(at).filter(|c| **c != '\'') {
        at += if *c == '\\' { 2 } else { 1 };
    }
    at.min(letters.len())
}

fn is_before_word(c: char) -> bool {
    c.is_whitespace() || ";&|()".contains(c)
}

/// The bracket that closes the one at `open`.
fn closing(letters: &[char], open: usize) -> Option<usize> {
    let (mut depth, mut quote) = (0, None);
    // The ends of the texts that follow this line: a message of a commit in `$(cat <<'EOF' …)` has quotes and brackets of its own.
    let mut texts = Vec::new();
    let is_sum = letters.get(open + 1) == Some(&'(');
    let mut at = open;
    while let Some(&c) = letters.get(at) {
        let next = letters.get(at + 1);
        at += 1;
        match (c, quote) {
            ('\\', None | Some('"')) => at += 1,
            (_, Some(open)) => quote = quote.filter(|_| c != open),
            ('$', None) if next == Some(&'\'') => at = closing_quote(letters, at + 1) + 1,
            ('"' | '\'', None) => quote = Some(c),
            ('(', None) => depth += 1,
            (')', None) if depth == 1 => return Some(at - 1),
            (')', None) => depth -= 1,
            ('#', None) if at > 1 && is_before_word(letters[at - 2]) => at = line_end(letters, at),
            ('<', None) if next == Some(&'<') && !is_sum => {
                let arrow = letters[at..].iter().take_while(|c| **c == '<').count();
                at += arrow;
                if arrow == 1 {
                    let rest = letters[at..].iter().skip_while(|c| "- \t".contains(**c));
                    let word = rest.take_while(|c| !c.is_whitespace() && !";&|<>()".contains(**c));
                    texts.push(word.filter(|c| !"'\"\\".contains(**c)).collect::<String>());
                }
            }
            ('\n', None) => {
                for end in std::mem::take(&mut texts) {
                    at = after_text(letters, at, &end);
                }
            }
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
        "awk" => &["-f", "-v", "-F", "-i"],
        _ => &[],
    };
    let mut plain = Vec::new();
    let mut words = args.iter().map(String::as_str);
    while let Some(word) = words.next() {
        if valued.contains(&word) || program == "sed" && takes_script(word) {
            words.next();
        } else if !word.starts_with('-') && !word.is_empty() {
            plain.push(word);
        }
    }
    let has = |word: &str| args.iter().any(|arg| arg == word);
    let sub = plain.first().copied().unwrap_or_default();
    // (With an option some may be its value, not a file: `touch -t 2026 a.txt`. `cat` has none of those.)
    let are_files = program == "cat" || !args.iter().any(|arg| arg.starts_with(['-', '+']));
    let named = |other: &str| match plain[..] {
        [] => other.to_owned(),
        [_, _, ..] if are_files => format!("{} files", plain.len()),
        [.., path] => last_part(path),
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
            _ if !sub.is_empty() && sub.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') => {
                say("Running", &format!("git {}", one_line(sub, 30)))
            }
            _ => say("Running", "git"),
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
            let is_code = (args.iter())
                .take_while(|arg| arg.starts_with('-'))
                .any(|flag| takes_code(program, flag));
            let is_file = |c: char| c.is_alphanumeric() || "._-/~+@\\:".contains(c);
            if !is_code && sub.contains(['.', '/']) && sub.chars().all(is_file) {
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
        "open" => {
            // (What follows is for the app.)
            let own = args.iter().take_while(|arg| *arg != "--args");
            let path = own.filter(|arg| !arg.starts_with('-')).last();
            say(
                "Opening",
                &path.map_or("a file".to_owned(), |p| last_part(p)),
            )
        }
        "sleep" => say("Waiting", "a moment"),
        "diff" | "cmp" => say("Comparing", "files"),
        "wc" => say("Counting", "lines"),
        "chmod" | "chown" => say("Changing", "file permissions"),
        "zip" | "gzip" => say("Packing", "files"),
        "unzip" | "gunzip" => say("Unpacking", "files"),
        "tar" if unpacks(args) => say("Unpacking", "files"),
        "tar" => say("Packing", "files"),
        "jq" => say("Reading", "JSON"),
        "sed" | "awk" => {
            // What it does isn't said, it can be anything: its first word, if no flag has it.
            let has_own =
                (args.iter()).any(|arg| arg == "-f" || program == "sed" && takes_script(arg));
            let files = if has_own {
                &plain[..]
            } else {
                plain.get(1..).unwrap_or_default()
            };
            let file = files.last().map(|path| last_part(path));
            match args
                .iter()
                .any(|arg| program == "sed" && arg.starts_with("-i"))
                || has("-i")
            {
                true => say("Editing", &file.unwrap_or_else(|| "a file".to_owned())),
                false => say("Reading", &file.unwrap_or_else(|| "text".to_owned())),
            }
        }
        _ => say("Running", "a command"),
    }
}

/// Whether the word after this flag of sed's is what it does, or a file with that: `-e`, `-Ee`.
fn takes_script(flag: &str) -> bool {
    match flag.strip_prefix("--") {
        Some(name) => ["expression", "file"].contains(&name),
        None => flag.starts_with('-') && !flag.starts_with("-i.") && flag.ends_with(['e', 'f']),
    }
}

/// Whether the word after this flag is code: `-c`, `-uc`, `--eval`.
fn takes_code(program: &str, flag: &str) -> bool {
    let ends: &[char] = match program {
        "node" => &['e', 'p'],
        "perl" => &['e', 'E'],
        "ruby" | "osascript" => &['e'],
        _ => &['c'],
    };
    match flag.strip_prefix("--") {
        Some(name) => ["eval", "print", "command"].contains(&name),
        None => flag.ends_with(ends),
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
