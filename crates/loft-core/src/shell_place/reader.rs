// Added for Aere Agents.
//! Reads one command line, as zsh and bash both read it, to tell that nothing
//! in it moves the shell or gives a word another meaning. It knows the
//! everyday part of their language, and stops at anything else: that counts
//! as moving.

struct Unclear;

type Read<T = ()> = Result<T, Unclear>;

fn sure(is_clear: bool) -> Read {
    if is_clear { Ok(()) } else { Err(Unclear) }
}

/// In a word: something is filled in here.
const FILLED: char = '\u{1}';
/// After it, if that can be many words.
const MANY: char = '\u{2}';
/// Filled in, and always a number.
const NUMBER: char = '\u{3}';

struct Word {
    text: String,
    /// Letters as they stand, nothing quoted or filled in.
    is_plain: bool,
    /// One word whatever is filled in: that stands in quotes.
    is_solid: bool,
    /// `NAME=…`: the name.
    sets: Option<String>,
}

impl Word {
    fn is(&self, text: &str) -> bool {
        self.is_plain && self.text == text
    }

    /// Of digits alone, as they stand.
    fn is_number(&self) -> bool {
        self.is_plain && self.text.chars().all(is_digit)
    }
}

/// A text (`<<EOF`) that starts with the next line.
struct Text {
    mark: Vec<char>,
    is_quoted: bool,
}

struct Reader {
    all: Vec<char>,
    reads_notes: bool,
    at: usize,
    /// In how many shells of their own (`( … )`, `$( … )`): those take no
    /// other along.
    depth: usize,
    texts: Vec<Text>,
}

/// Whether the shell stays where it is in `command`. `reads_notes`: it reads
/// notes and quotes inside `$( … )` as such.
pub(super) fn stays(command: &str, reads_notes: bool) -> bool {
    if command
        .chars()
        .any(|c| c.is_ascii_control() && c != '\t' && c != '\n')
    {
        return false;
    }
    let mut reader = Reader {
        all: command.chars().collect(),
        reads_notes,
        at: 0,
        depth: 0,
        texts: Vec::new(),
    };
    reader.list().is_ok() && reader.texts.is_empty()
}

// MARK: Names

const GOERS: [&str; 4] = ["cd", "chdir", "pushd", "popd"];
/// What the shells do themselves, except what is harmless, and names that many
/// people have for something that goes somewhere.
#[rustfmt::skip]
const MOVERS: &[&str] = &[
    ".", "source", "eval", "alias", "unalias", "builtin", "function", "trap", "setopt", "unsetopt",
    "shopt", "enable", "disable", "emulate", "exec", "autoload", "typeset", "declare", "local",
    "readonly", "private", "integer", "float", "functions", "unfunction", "hash", "unhash",
    "rehash", "zmodload", "zle", "zstyle", "zparseopts", "zregexparse", "zformat", "zcompile",
    "sched", "vared", "bind", "bindkey", "compadd", "compcall", "compctl", "compgen", "complete",
    "compopt", "compset", "caller", "coproc", "noglob", "nocorrect", "fc", "r", "history",
    "getln", "getopts", "let", "mapfile", "readarray", "dirs", "case", "esac", "select",
    "foreach", "end", "repeat", "always", "in", "log", "ttyctl", "limit", "unlimit", "suspend",
    "logout", "bye", "z", "zi", "j", "take", "zoxide", "autojump", "aliases",
];
const PREFIXES: [&str; 9] = [
    "do", "then", "else", "elif", "if", "while", "until", "time", "!",
];
#[rustfmt::skip]
const SETTINGS: [&str; 20] = [
    "-e", "-u", "-x", "-o", "-ex", "-eu", "-eux", "-euo", "-exo", "-eo", "-euxo", "-uo",
    "+e", "+u", "+x", "+o", "pipefail", "errexit", "nounset", "xtrace",
];

/// A setting that is a number: what it is given is worked out.
fn is_number_setting(name: &str) -> bool {
    #[rustfmt::skip]
    const NUMBERS: [&str; 25] = [
        "COLUMNS", "LINES", "SECONDS", "EPOCHSECONDS", "RANDOM", "SRANDOM", "LINENO", "SHLVL",
        "HISTSIZE", "SAVEHIST", "HISTCMD", "OPTIND", "TMOUT", "KEYTIMEOUT", "MAILCHECK",
        "LISTMAX", "TTYIDLE", "ERRNO", "UID", "EUID", "GID", "EGID", "FUNCNEST",
        "TRY_BLOCK_ERROR", "TRY_BLOCK_INTERRUPT",
    ];
    NUMBERS.contains(&name)
}

/// A setting that changes how a shell reads or what it runs.
fn is_special(name: &str) -> bool {
    const INSIDE: [&str; 11] = [
        "alias",
        "function",
        "prompt",
        "nullcmd",
        "histchars",
        "command",
        "options",
        "opts",
        "posix",
        "dis_",
        "hack",
    ];
    let name = name.to_lowercase();
    INSIDE.iter().any(|part| name.contains(part))
        || ["fpath", "module_path"].contains(&&*name)
        || name.starts_with("ps")
        || name.starts_with("bash")
}

fn is_letter(c: char) -> bool {
    c == '_' || c.is_ascii_alphabetic()
}

fn is_digit(c: char) -> bool {
    c.is_ascii_digit()
}

fn is_in_name(c: char) -> bool {
    is_letter(c) || is_digit(c)
}

fn is_name(text: &[char]) -> bool {
    text.first().is_some_and(|first| is_letter(*first)) && text.iter().all(|c| is_in_name(*c))
}

fn is_name_text(text: &str) -> bool {
    text.starts_with(is_letter) && text.chars().all(is_in_name)
}

/// A number, with nothing in it to work out.
fn is_worked_out(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    !digits.is_empty() && digits.chars().all(|c| is_digit(c) || c == NUMBER)
}

/// Whether `word`, a `NAME=…`, sets something that changes nothing of what
/// matters here.
fn is_harmless(word: &Word, name: &str) -> bool {
    let is_number = || {
        let value = word.text.split_once('=').map(|(_, value)| value);
        value.is_some_and(|value| value.is_empty() || is_worked_out(value))
    };
    !is_special(name) && (!is_number_setting(name) || is_number())
}

impl Reader {
    // MARK: Commands

    fn next(&self) -> Option<char> {
        self.all.get(self.at).copied()
    }

    fn after(&self) -> Option<char> {
        self.all.get(self.at + 1).copied()
    }

    fn is_next(&self, any: &str) -> bool {
        self.next().is_some_and(|c| any.contains(c))
    }

    /// Spaces, and lines that go on after a backslash that stands alone.
    fn skip_spaces(&mut self) {
        while let Some(c) = self.next() {
            let is_alone = || self.at == 0 || " \t\n;&|".contains(self.all[self.at - 1]);
            if c == ' ' || c == '\t' {
                self.at += 1;
            } else if c == '\\' && self.after() == Some('\n') && is_alone() {
                self.at += 2;
            } else {
                return;
            }
        }
    }

    /// Commands up to the end, or to the ")" of a shell of its own.
    fn list(&mut self) -> Read {
        loop {
            self.skip_spaces();
            let Some(c) = self.next() else {
                return sure(self.depth == 0);
            };
            match c {
                ')' => {
                    sure(self.depth > 0 && self.texts.is_empty())?;
                    self.at += 1;
                    return Ok(());
                }
                '\n' => {
                    self.at += 1;
                    self.skip_texts()?;
                }
                '#' => self.skip_note()?,
                ';' | '|' => self.at += 1,
                '&' if self.after() != Some('>') => self.at += 1,
                _ => self.command()?,
            }
        }
    }

    fn skip_note(&mut self) -> Read {
        sure(self.depth == 0 || self.reads_notes)?;
        while self.next().is_some_and(|c| c != '\n') {
            self.at += 1;
        }
        Ok(())
    }

    fn is_at_end(&self) -> bool {
        self.next()
            .is_none_or(|c| ");|\n".contains(c) || c == '&' && self.after() != Some('>'))
    }

    /// `( … )` or `$( … )`, after its "(".
    fn inner(&mut self) -> Read {
        sure(self.depth < 30 && self.next() != Some('\\'))?;
        self.depth += 1;
        self.list()?;
        self.depth -= 1;
        Ok(())
    }

    fn command(&mut self) -> Read {
        let mut name: Option<String> = None;
        let mut words: Vec<Word> = Vec::new();
        let (mut is_closed, mut is_test, mut is_after_command) = (false, false, false);
        if self.next() == Some('(') {
            self.at += 1;
            sure(self.next() != Some('('))?;
            self.inner()?;
            sure(self.is_at_end() || self.is_next(" \t<>&"))?;
            is_closed = true;
        }
        loop {
            self.skip_spaces();
            if self.is_at_end() {
                break;
            }
            if self.next() == Some('#') {
                sure(!is_test)?;
                self.skip_note()?;
                continue;
            }
            if self.next() == Some('<') && self.after() == Some('(') {
                sure(name.is_some() && !is_test && !is_closed && self.texts.is_empty())?;
                self.at += 2;
                self.inner()?;
                sure(self.is_at_end() || self.is_next(" \t"))?;
                words.push(Word {
                    text: FILLED.into(),
                    is_plain: false,
                    is_solid: true,
                    sets: None,
                });
                continue;
            }
            if self.is_next("<>&") {
                sure(!is_test)?;
                self.redirect()?;
                continue;
            }
            let word = self.word()?;
            // `2>file`.
            if word.is_number() && self.is_next("<>") && self.after() != Some('(') {
                sure(!is_test)?;
                self.redirect()?;
                continue;
            }
            // (`{name}>file` puts a number there.)
            sure(!(self.is_next("<>") && is_place(&word.text)))?;
            // (`1&>file` is read in two ways.)
            sure(!(word.is_number() && self.next() == Some('&')))?;
            sure(!(is_closed || word.is("{") || word.is("}")))?;
            if name.is_some() {
                if is_test && word.is("]]") {
                    (is_test, is_closed) = (false, true);
                }
                words.push(word);
                continue;
            }
            if let Some(set) = &word.sets {
                sure(is_harmless(&word, set))?;
                continue;
            }
            if word.is_plain && PREFIXES.contains(&&*word.text) {
                continue;
            }
            if word.is("command") {
                is_after_command = true;
                continue;
            }
            if is_after_command && (word.is("-v") || word.is("-V")) {
                name = Some("which".into());
                continue;
            }
            self.check_name(&word)?;
            is_test = word.text == "[[";
            is_closed = word.text == "done" || word.text == "fi";
            name = Some(word.text);
        }
        sure(!is_test)?;
        name.map_or(Ok(()), |name| check_words(&words, &name, is_after_command))
    }

    /// The word that a command starts with. A path is a program, which can't
    /// move the shell.
    fn check_name(&self, word: &Word) -> Read {
        let name = &*word.text;
        let is_path = name.contains('/');
        sure(word.is_solid && !name.starts_with('-') && !name.contains(MANY))?;
        if is_path {
            return Ok(());
        }
        sure(word.is_plain && !name.contains('~'))?;
        // (Also a person's own "..." or "mkcd".)
        let goes = self.depth == 0 && (GOERS.contains(&name) || name.contains("cd"));
        sure(!(MOVERS.contains(&name) || name.chars().all(|c| c == '.') || goes))?;
        sure(!name.contains('=') || name == "=")
    }

    /// Where a command's words come from or go: `> file`, `2>&1`, `<<EOF`.
    fn redirect(&mut self) -> Read {
        if self.next() == Some('&') {
            self.at += 1;
        }
        let sign = self.next().filter(|sign| "<>".contains(*sign));
        let sign = sign.ok_or(Unclear)?;
        self.at += 1;
        let (mut is_text, mut is_copy) = (false, false);
        match self.next() {
            Some('<') if sign == '<' => {
                self.at += 1;
                if self.next() == Some('<') {
                    self.at += 1;
                } else {
                    is_text = true;
                }
            }
            Some(more) if "&>".contains(more) || sign == '>' && more == '|' => {
                is_copy = more == '&';
                self.at += 1;
            }
            _ => {}
        }
        sure(!self.is_next("\\("))?;
        self.skip_spaces();
        let word = self.word()?;
        // (zsh's `>!`.)
        sure(!word.is("!"))?;
        // (Right behind `>&-` bash reads on.)
        if is_copy {
            sure(word.is("-") || word.is_number())?;
            sure(self.is_at_end() || self.is_next(" \t"))?;
        }
        if is_text {
            sure(!word.text.is_empty() && word.text.chars().all(is_in_name))?;
            self.texts.push(Text {
                mark: word.text.chars().collect(),
                is_quoted: !word.is_plain,
            });
        }
        Ok(())
    }

    /// The texts that were announced in the line before.
    fn skip_texts(&mut self) -> Read {
        for text in std::mem::take(&mut self.texts) {
            loop {
                sure(self.at < self.all.len())?;
                let rest = &self.all[self.at..];
                let length = rest.iter().position(|c| *c == '\n').unwrap_or(rest.len());
                let line = &rest[..length];
                self.at = (self.at + length + 1).min(self.all.len());
                if line == text.mark {
                    // (The line's own end still counts, for a note that
                    // follows.)
                    break;
                }
                if self.depth > 0 {
                    let after = line.strip_prefix(&*text.mark);
                    sure(after.is_none_or(|after| after.first() != Some(&')')))?;
                    sure(self.reads_notes || !line.iter().any(|c| "'\"()`\\".contains(*c)))?;
                }
                if !text.is_quoted {
                    check_filled(line)?;
                }
            }
        }
        Ok(())
    }

    // MARK: Words

    fn word(&mut self) -> Read<Word> {
        let mut word = Word {
            text: String::new(),
            is_plain: true,
            is_solid: true,
            sets: None,
        };
        let begins = self.at;
        while let Some(c) = self.next() {
            match c {
                ' ' | '\t' | '\n' | ';' | '&' | '|' | ')' | '<' | '>' => break,
                '\'' => {
                    word.is_plain = false;
                    self.at += 1;
                    while let Some(inside) = self.next().filter(|c| *c != '\'') {
                        self.check_line(inside)?;
                        word.text.push(inside);
                        self.at += 1;
                    }
                    sure(self.next().is_some())?;
                    self.at += 1;
                }
                '"' => {
                    word.is_plain = false;
                    self.at += 1;
                    self.quoted(&mut word.text)?;
                }
                '$' => {
                    (word.is_plain, word.is_solid) = (false, false);
                    self.at += 1;
                    self.filled(&mut word.text, false)?;
                }
                '\\' => {
                    let escaped = self.after().filter(|c| *c != '\n').ok_or(Unclear)?;
                    (word.is_plain, word.is_solid) = (false, false);
                    word.text.push(escaped);
                    self.at += 2;
                }
                '=' => {
                    if word.is_plain && word.sets.is_none() {
                        let name = word.text.strip_suffix('+').unwrap_or(&word.text);
                        word.sets = is_name_text(name).then(|| name.to_owned());
                    }
                    word.text.push(c);
                    self.at += 1;
                }
                '*' | '?' | '[' | ']' | '{' | '}' | '^' | '%' | '#' | '!' => {
                    // ("!" only alone: zsh has signs with it.)
                    if c == '!' {
                        let is_alone = self.after().is_some_and(|c| " \t".contains(c));
                        sure(self.at == begins && is_alone)?;
                    } else if !"[]".contains(c) {
                        word.is_solid = false;
                    }
                    word.text.push(c);
                    self.at += 1;
                }
                _ => {
                    sure(is_in_name(c) || "./:@,+-~".contains(c))?;
                    word.text.push(c);
                    self.at += 1;
                }
            }
        }
        sure(self.at > begins)?;
        // (Brackets in a name are a pattern, unless they are the whole of it.)
        if word.is_plain
            && word.text.contains(['[', ']'])
            && !["[", "[[", "]", "]]"].contains(&&*word.text)
        {
            word.is_solid = false;
        }
        Ok(word)
    }

    /// A line can't end in quotes while a text waits for the next one.
    fn check_line(&self, c: char) -> Read {
        sure(c != '\n' || self.texts.is_empty())
    }

    /// Up to the end of `"…"`.
    fn quoted(&mut self, text: &mut String) -> Read {
        while let Some(c) = self.next() {
            self.at += 1;
            match c {
                '"' => return Ok(()),
                '`' => return Err(Unclear),
                '\\' => {
                    let escaped = self.next().ok_or(Unclear)?;
                    self.check_line(escaped)?;
                    if !"$`\"\\\n".contains(escaped) {
                        text.push('\\');
                    }
                    text.push(escaped);
                    self.at += 1;
                }
                '$' => self.filled(text, true)?,
                _ => {
                    self.check_line(c)?;
                    text.push(c);
                }
            }
        }
        Err(Unclear)
    }

    /// What the shell fills in after a "$": a name, or what another command
    /// says.
    fn filled(&mut self, text: &mut String, is_quoted: bool) -> Read {
        let Some(c) = self.next() else {
            text.push('$');
            return Ok(());
        };
        let begins = self.at;
        if c == '(' {
            self.at += 1;
            sure(self.texts.is_empty())?;
            if self.next() == Some('(') {
                self.at += 1;
                while self
                    .next()
                    .is_some_and(|c| is_digit(c) || " +-*/%".contains(c))
                {
                    self.at += 1;
                }
                sure(self.next() == Some(')') && self.after() == Some(')'))?;
                self.at += 2;
            } else {
                self.inner()?;
            }
        } else if c == '{' {
            self.at += 1;
            while let Some(c) = self.next().filter(|c| *c != '}') {
                sure(is_in_name(c) || "[]@*:-./".contains(c))?;
                self.at += 1;
            }
            sure(self.next().is_some() && is_known(&self.all[begins + 1..self.at]))?;
            self.at += 1;
        } else if is_letter(c) {
            while self.next().is_some_and(is_in_name) {
                self.at += 1;
            }
            sure(self.next() != Some('\\'))?;
        } else if is_digit(c) || "?#@*!$-".contains(c) {
            self.at += 1;
            let goes_on = |c: char| is_in_name(c) || "{$#?@*!\\".contains(c);
            sure(!self.next().is_some_and(goes_on))?;
            // Always a number.
            if "?#$".contains(c) && self.next() != Some('[') {
                text.push(NUMBER);
                return Ok(());
            }
        } else {
            // Only the sign.
            let ends = if is_quoted { " /.,|)%'\"\n" } else { " \t\n" };
            sure(ends.contains(c))?;
            text.push('$');
            return Ok(());
        }
        sure(self.next() != Some('['))?;
        text.push(FILLED);
        // Many words, also in quotes.
        if self.all[begins..self.at].contains(&'@') {
            text.push(MANY);
        }
        Ok(())
    }
}

/// What the shell does itself, but only with some words after it does it
/// change how it goes on.
fn check_words(words: &[Word], name: &str, is_after_command: bool) -> Read {
    let is_setting = |c: char| is_in_name(c) || c == '-' || c == '.';
    sure(match name {
        "for" => match words {
            [one, of, ..] => {
                one.is_plain
                    && is_name_text(&one.text)
                    && !is_special(&one.text)
                    && !is_number_setting(&one.text)
                    && of.is("in")
            }
            _ => false,
        },
        "[" | "[[" | "test" => return check_test(words, name),
        // (zsh works out what these are given. After `exit` nothing follows.)
        "return" | "shift" | "break" | "continue" => {
            words.iter().all(|word| is_worked_out(&word.text))
        }
        "printf" if check_printf(words).is_err() => false,
        "printf" | "print" | "wait" => words.first().is_none_or(|word| {
            // (`{-v,x}` and `?v` are more than they look.)
            !word.text.starts_with(['-', FILLED])
                && (word.is_solid || !word.text.contains(['*', '?', '[', '{', '^']))
        }),
        "export" => {
            !is_after_command
                && words.iter().all(|word| match &word.sets {
                    Some(set) => is_harmless(word, set),
                    None => word.is_plain && is_name_text(&word.text) && !is_special(&word.text),
                })
        }
        "read" | "unset" => words.iter().all(|word| {
            word.is_plain
                && !is_special(&word.text)
                && !is_number_setting(&word.text)
                && word.text.chars().all(is_setting)
        }),
        "set" => {
            !words.is_empty()
                && words
                    .iter()
                    .all(|word| word.is_plain && SETTINGS.contains(&&*word.text))
        }
        "jobs" => words.is_empty(),
        _ => true,
    })
}

/// The words of `[ … ]`, `[[ … ]]` and `test …`: numbers and names have to
/// stand there as they are.
fn check_test(words: &[Word], name: &str) -> Read {
    let is_new = name == "[[";
    let end = match name {
        "[" => "]",
        "[[" => "]]",
        _ => "",
    };
    let words = match words {
        [rest @ .., last] if last.is(end) => rest,
        _ => words,
    };
    let is_number = |at: usize| {
        let word = words.get(at);
        word.is_some_and(|word| is_worked_out(&word.text))
    };
    for (at, word) in words.iter().enumerate() {
        let next = words.get(at + 1);
        sure(match &*word.text {
            // (`[` wants the number itself.)
            "-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge" if is_new => {
                at > 0 && is_number(at - 1) && is_number(at + 1)
            }
            "-t" => next.is_none() || is_number(at + 1),
            "-v" | "-R" => next.is_none_or(|word| word.is_plain && is_name_text(&word.text)),
            _ => true,
        })?;
    }
    if is_new {
        return Ok(());
    }
    // Here a word that is filled in can be a sign itself, or many words.
    let is_one = |word: &Word| is_worked_out(&word.text) || word.is_solid;
    sure(words.iter().all(is_one))?;
    if !words.iter().any(|word| word.text.contains([FILLED, MANY])) {
        return Ok(());
    }
    sure(!words.iter().any(|word| word.text.contains(MANY)))?;
    let words = match words {
        [not, rest @ ..] if not.is("!") => rest,
        _ => words,
    };
    let is_sign =
        |word: &Word, signs: &str| word.is_plain && signs.split(' ').any(|sign| sign == word.text);
    sure(match words {
        [_] => true,
        [sign, _] => is_sign(sign, "-n -z -e -f -d -s -r -w -x -L -h -S -p"),
        [_, sign, _] => is_sign(sign, "= == != -eq -ne -lt -le -gt -ge -nt -ot -ef"),
        _ => false,
    })
}

/// `{name}` or `{name[…]}`, for the number of a file.
fn is_place(text: &str) -> bool {
    let inside = text.strip_prefix('{').and_then(|t| t.strip_suffix('}'));
    inside.is_some_and(|name| name.contains('[') || is_name_text(name))
}

/// What `printf` is given for a number is worked out in zsh.
fn check_printf(words: &[Word]) -> Read {
    let Some((format, rest)) = words.split_first() else {
        return Ok(());
    };
    if rest.iter().all(|word| is_worked_out(&word.text)) {
        return Ok(());
    }
    let format = format.text.replace("%%", "");
    // What it wants has to stand there as it is.
    let is_plain = ![FILLED, MANY].iter().any(|c| format.contains(*c))
        && !format.contains("\\u")
        && !format.contains("\\U");
    let wants_number = format.split('%').skip(1).any(|part| {
        let is_size = |c| is_digit(c) || c == NUMBER || "-+ #.'$lhjztLq".contains(c);
        let part = part.trim_start_matches(is_size);
        part.starts_with(|c| "diouxXeEfFgGaAn*\\".contains(c))
    });
    sure(is_plain && !wants_number)
}

/// A line of a text in which the shell fills in names: only those.
fn check_filled(line: &[char]) -> Read {
    let mut at = 0;
    while at < line.len() {
        let rest = &line[at + 1..];
        match line[at] {
            '`' => return Err(Unclear),
            '\\' => {
                sure(!rest.is_empty())?;
                at += 1;
            }
            '$' => match rest.first() {
                Some('(' | '[') => return Err(Unclear),
                Some('{') => {
                    let end = rest.iter().position(|c| *c == '}').ok_or(Unclear)?;
                    sure(is_name(&rest[1..end]) && rest.get(end + 1) != Some(&'['))?;
                    at += end + 1;
                }
                Some(c) if is_letter(*c) => {
                    let after = rest.iter().find(|c| !is_in_name(**c));
                    sure(after != Some(&'['))?;
                }
                _ => {}
            },
            _ => {}
        }
        at += 1;
    }
    Ok(())
}

/// `NAME`, `NAME[0]`, `NAME[@]`, `NAME:-other`, `NAME-other`.
fn is_known(inside: &[char]) -> bool {
    let end = inside.iter().position(|c| !is_in_name(*c));
    let (name, mut rest) = inside.split_at(end.unwrap_or(inside.len()));
    if !is_name(name) {
        return false;
    }
    if let Some(after) = rest.strip_prefix(&['[']) {
        let Some(end) = after.iter().position(|c| *c == ']') else {
            return false;
        };
        let place = &after[..end];
        let is_one = !place.is_empty() && place.iter().all(|c| is_digit(*c));
        if !is_one && place != ['@'] && place != ['*'] {
            return false;
        }
        rest = &after[end + 1..];
    }
    if rest.is_empty() {
        return true;
    }
    let rest = rest.strip_prefix(&[':']).unwrap_or(rest);
    rest.first() == Some(&'-') && !rest.iter().any(|c| "[]*@:".contains(*c))
}
