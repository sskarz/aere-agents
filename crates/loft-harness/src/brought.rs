// Added for Aere Agents.
//! What a project's own files have an agent do by itself.
//!
//! Agents read settings from the folder they work in: tool servers and hooks
//! to start, permissions to take as given. In a terminal an agent asks
//! whether the folder is trusted first. Started by us it doesn't, so the
//! core asks the person, with what the harness finds here.

use serde_json::Value;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// One thing a project's file sets up for an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Brought {
    /// The file it stands in, seen from the agent's folder.
    pub file: String,
    /// Its name in there; empty when it is all of the file.
    pub name: String,
    /// What it is, as the file has it; the start of it when it is long.
    pub what: String,
    /// All of it: an answer counts for as long as this stays the same.
    /// `None` when it can't be told whether it did.
    pub whole: Option<String>,
}

/// What a session does with the files of its project.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ProjectFiles {
    /// They bring nothing that runs or is allowed by itself.
    #[default]
    BringNothing,
    /// The person agreed to what they bring.
    Allowed,
    /// The agent starts without what they bring.
    LeftOut,
}

/// The largest file that is read, and how much of a folder is looked at.
const MOST_BYTES: u64 = 4 * 1024 * 1024;
const MOST_ENTRIES: usize = 20_000;
const MOST_DEEP: usize = 32;
const MOST_LINKS: usize = 40;
/// How much of one thing the person is shown.
const MOST_SHOWN: usize = 2000;

/// `cwd` and the folders above it: all of them, or up to the repository's.
pub fn folders_up(cwd: &Path, all: bool) -> Vec<PathBuf> {
    let up = || cwd.ancestors().map(Path::to_path_buf);
    if all {
        return up().collect();
    }
    match up().position(|dir| dir.join(".git").exists()) {
        Some(root) => up().take(root + 1).collect(),
        None => vec![cwd.to_path_buf()],
    }
}

/// `path` as the person knows it, from `cwd`.
fn shown(path: &Path, cwd: &Path) -> String {
    let text = |path: &Path| {
        let text = path.to_string_lossy();
        if cfg!(windows) {
            text.replace('\\', "/")
        } else {
            text.into_owned()
        }
    };
    for (up, dir) in cwd.ancestors().enumerate().take(4) {
        if let Ok(rest) = path.strip_prefix(dir) {
            return "../".repeat(up) + &text(rest);
        }
    }
    text(path)
}

/// Whether a link on the way to `path` leads somewhere else for each
/// program: an agent can find another file there than we do.
fn unclear(path: &Path) -> bool {
    // What is left to walk, the next one last, and whether a link said so.
    let mut left: Vec<(PathBuf, bool)> = Vec::new();
    let walk = |path: &Path, linked: bool, left: &mut Vec<(PathBuf, bool)>| {
        let parts = path.components().rev();
        left.extend(parts.map(|part| (PathBuf::from(part.as_os_str()), linked)));
    };
    walk(path, false, &mut left);
    let (mut at, mut links) = (PathBuf::new(), 0);
    while let Some((part, linked)) = left.pop() {
        match part.to_str() {
            Some(".") => continue,
            Some("..") => {
                at.pop();
                continue;
            }
            _ => at.push(part),
        }
        let own = at.starts_with("/proc") || at == Path::new("/dev/fd");
        if linked && own {
            return true;
        }
        match at.symlink_metadata() {
            Ok(found) if found.is_symlink() => {
                links += 1;
                match std::fs::read_link(&at) {
                    Ok(to) if links <= MOST_LINKS => {
                        at.pop();
                        walk(&to, true, &mut left);
                    }
                    _ => return false,
                }
            }
            Ok(_) => {}
            // A drive or a share of Windows by itself.
            Err(_) if at.file_name().is_none() => {}
            Err(_) => return false,
        }
    }
    false
}

/// Why a file isn't read as text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unread {
    why: String,
    /// What stands for all of it, when that is known.
    whole: Option<String>,
}

impl Unread {
    fn new(why: impl Into<String>) -> Self {
        let why = why.into();
        Self { why, whole: None }
    }
}

fn absent(err: &std::io::Error) -> bool {
    // The second: a file stands where its folder would.
    matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

const ELSEWHERE: &str = "a link that leads elsewhere for each program";

/// The text of a settings file, or why it can't be read; `None` when there
/// is none.
pub fn read(path: &Path) -> Option<Result<String, Unread>> {
    use std::io::Read as _;
    if unclear(path) {
        return Some(Err(Unread::new(ELSEWHERE)));
    }
    match path.metadata() {
        Ok(found) if found.is_dir() => return None,
        Ok(found) if !found.is_file() => return Some(Err(Unread::new("not a plain file"))),
        Ok(_) => {}
        Err(err) => return (!absent(&err)).then(|| Err(Unread::new(err.to_string()))),
    }
    let mut bytes = Vec::new();
    let read = std::fs::File::open(path)
        .and_then(|file| file.take(MOST_BYTES + 1).read_to_end(&mut bytes));
    Some(match read {
        Ok(_) if bytes.len() as u64 > MOST_BYTES => Err(Unread::new(format!(
            "larger than {} MB, not looked at",
            MOST_BYTES / 1024 / 1024
        ))),
        // An agent may know how to read it, we don't.
        Ok(_) if bytes.contains(&0) || std::str::from_utf8(&bytes).is_err() => Err(Unread {
            why: "not plain text".into(),
            whole: Some(bytes.into_iter().map(char::from).collect()),
        }),
        Ok(_) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Err(err) => Err(Unread::new(err.to_string())),
    })
}

/// The JSON of a settings file, with comments or without. `None` when there
/// is none, or it can't be made sense of.
pub fn parsed(path: &Path) -> Option<Value> {
    from_text(&read(path)?.ok()?)
}

const FILLED_IN: [&str; 2] = ["{env:", "{file:"];

/// As [`parsed`], of a file whose text the agent fills in first: `{env:A}`
/// and `{file:a}` stand for something else, wherever they are. That says the
/// same to all only within a text, so not in a file with comments.
pub fn parsed_when_filled_in(path: &Path) -> Option<Value> {
    let text = read(path)?.ok()?;
    let plain = |c: char| c.is_alphanumeric() || " _-./~\\:".contains(c);
    let clear = FILLED_IN.iter().all(|start| {
        let mut places = text.split(start).skip(1);
        places.all(|rest| {
            rest.split_once('}')
                .is_some_and(|(name, _)| name.chars().all(plain))
        })
    });
    if FILLED_IN.iter().any(|start| text.contains(start)) {
        return serde_json::from_str(&text).ok().filter(|_| clear);
    }
    from_text(&text)
}

fn from_text(text: &str) -> Option<Value> {
    let strict = serde_json::from_str(text).ok();
    strict.or_else(|| serde_json::from_str(&without_comments(text)?).ok())
}

/// Looks through a folder and those in it, whatever they are called: agents
/// pass none over for its name either.
struct Walk<'a> {
    /// All files when there are none of these.
    extensions: &'a [&'a str],
    files: Vec<PathBuf>,
    looked_at: usize,
    /// Why these may not be all.
    more: Option<&'static str>,
}

impl Walk<'_> {
    /// `within`: the folders `dir` was reached through. Links can lead back
    /// to them. Any other folder is looked into under each of its names: what
    /// a file in it is to an agent can go by that.
    fn folder(&mut self, dir: &Path, within: &mut Vec<PathBuf>) {
        let real = match dir.canonicalize() {
            Ok(real) if !within.contains(&real) => real,
            Ok(_) => return,
            Err(err) if absent(&err) => return,
            Err(_) => {
                self.more = Some("a folder that can't be read");
                return;
            }
        };
        let entries = std::fs::read_dir(dir).and_then(|entries| {
            let paths = entries.take(MOST_ENTRIES).map(|e| Ok(e?.path()));
            paths.collect::<std::io::Result<Vec<PathBuf>>>()
        });
        let Ok(mut entries) = entries else {
            self.more = Some("a folder that can't be read");
            return;
        };
        self.looked_at += entries.len();
        if self.looked_at >= MOST_ENTRIES || within.len() >= MOST_DEEP {
            self.more = Some("more files than are looked at");
            return;
        }
        entries.sort();
        within.push(real);
        for path in entries {
            let there = path.symlink_metadata();
            if there.is_err_and(|err| !absent(&err)) {
                self.more = Some("a file that can't be read");
            } else if path.is_symlink() && unclear(&path) {
                // Its name doesn't say what it will be.
                self.files.push(path);
            } else if path.is_dir() {
                self.folder(&path, within);
            } else if path.exists() && self.wants(&path) {
                self.files.push(path);
            }
        }
        within.pop();
    }

    fn wants(&self, path: &Path) -> bool {
        // The Mac's own, about how a folder is shown.
        if path.file_name().is_some_and(|name| name == ".DS_Store") {
            return false;
        }
        let ends = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let named = |e: &&str| e.eq_ignore_ascii_case(ends);
        self.extensions.is_empty() || self.extensions.iter().any(named)
    }
}

/// The files in `dir` with one of `extensions` (all of them when that is
/// empty), those of folders in it too, in order; and why these may not be
/// all.
fn files_in(dir: &Path, extensions: &[&str]) -> (Vec<PathBuf>, Option<&'static str>) {
    if unclear(dir) {
        return (Vec::new(), Some(ELSEWHERE));
    }
    let mut walk = Walk {
        extensions,
        files: Vec::new(),
        looked_at: 0,
        more: None,
    };
    walk.folder(dir, &mut Vec::new());
    (walk.files, walk.more)
}

/// Collects what is brought to an agent that works in `cwd`.
pub struct Finder<'a> {
    cwd: &'a Path,
    found: Vec<Brought>,
}

impl<'a> Finder<'a> {
    pub fn new(cwd: &'a Path) -> Self {
        Self {
            cwd,
            found: Vec::new(),
        }
    }

    pub fn found(self) -> Vec<Brought> {
        self.found
    }

    /// As [`Self::found`], for an agent that fills in `{file:a}`: what the
    /// other file says can change, so a yes to that is for once.
    pub fn found_when_filled_in(mut self) -> Vec<Brought> {
        for brought in &mut self.found {
            // `{fi{env:A}le:a}` is one, too.
            let from_a_file = |text: &String| {
                let mut parts = text.split("{env:");
                let first = parts.next().unwrap_or_default().to_owned();
                let rest =
                    |part: &str| part.split_once('}').map_or("", |(_, rest)| rest).to_owned();
                let without = first + &parts.map(rest).collect::<String>();
                text.contains("{file:") || without.contains("{file:")
            };
            brought.whole = brought.whole.take().filter(|text| !from_a_file(text));
        }
        self.found
    }

    fn add(&mut self, path: &Path, name: &str, whole: String) {
        let what = match whole.char_indices().nth(MOST_SHOWN) {
            Some((end, _)) => {
                let more = whole[end..].chars().count();
                format!("{}… ({more} more characters)", &whole[..end])
            }
            None => whole.clone(),
        };
        self.push(path, name, what, Some(whole));
    }

    fn push(&mut self, path: &Path, name: &str, what: String, whole: Option<String>) {
        self.found.push(Brought {
            file: shown(path, self.cwd),
            name: name.to_owned(),
            what,
            whole,
        });
    }

    /// All of a file, whatever it says.
    pub fn whole(&mut self, path: &Path) {
        match read(path) {
            Some(Ok(text)) if !text.trim().is_empty() => {
                self.add(path, "", text.trim().to_owned());
            }
            Some(Err(unread)) => self.push(path, "", unread.why, unread.whole),
            _ => {}
        }
    }

    /// Hands each file in `dir` with one of `extensions` to `look`.
    pub fn each(&mut self, dir: &Path, extensions: &[&str], look: impl Fn(&mut Self, &Path)) {
        let (files, more) = files_in(dir, extensions);
        for file in files {
            look(self, &file);
        }
        if let Some(why) = more {
            self.push(dir, "", why.into(), None);
        }
    }

    /// A program the agent loads: that it does says enough.
    pub fn program(&mut self, path: &Path) {
        if let Some(text) = read(path) {
            let whole = text.map_or_else(|unread| unread.whole, Some);
            self.push(path, "", "runs in the agent".into(), whole);
        }
    }

    /// The settings of a file, but not those in `plain`, which start and
    /// allow nothing; the ones in `lists` entry by entry. A file that can't
    /// be made sense of is brought whole: the agent may see more in it.
    pub fn settings(&mut self, path: &Path, plain: &[&str], lists: &[&str]) {
        match parsed(path) {
            Some(value) => self.value(path, &value, plain, lists),
            None => self.whole(path),
        }
    }

    /// As [`Self::settings`], of a file that was read already.
    pub fn value(&mut self, path: &Path, value: &Value, plain: &[&str], lists: &[&str]) {
        let Some(settings) = value.as_object() else {
            return self.whole(path);
        };
        for (key, value) in settings {
            let plain = key == "$schema" || plain.contains(&key.as_str());
            if plain || crate::says_nothing(value) {
                continue;
            }
            match value.as_object().filter(|_| lists.contains(&key.as_str())) {
                Some(entries) => {
                    for (name, entry) in entries {
                        self.add(path, name, entry_text(entry));
                    }
                }
                None => self.add(path, key, entry_text(value)),
            }
        }
    }

    /// A Markdown file whose front matter has one of `keys`, but not when all
    /// they do is say no or ask ([`MAY_REFUSE`]). Agents differ in what they
    /// read there, so it is passed over only when each line of it is plain.
    pub fn front_matter(&mut self, path: &Path, keys: &[&str]) {
        let text = match read(path) {
            Some(Ok(text)) => text.replace("\r\n", "\n"),
            Some(Err(_)) => return self.whole(path),
            None => return,
        };
        let odd = |c: char| c.is_whitespace() || c.is_control() || "\u{feff}\u{200b}".contains(c);
        let front = text.trim_start_matches(odd).strip_prefix("---");
        let Some(front) = front.filter(|front| !front.starts_with('-')) else {
            return;
        };
        let (opening, front) = front.split_once('\n').unwrap_or((front, ""));
        if !opening.trim_matches([' ', '\t']).is_empty() {
            // `---json`: what follows can be another language, which some
            // agents run.
            return self.add(path, "", text.trim().to_owned());
        }
        let lines = front.split('\n').take_while(|line| *line != "---");
        let lines: Vec<&str> = lines.collect();
        if !keys.is_empty() && !starts_nothing(&lines, keys) {
            self.add(path, "", lines.join("\n").trim().to_owned());
        }
    }
}

/// Keys of a front matter that can also say no.
const MAY_REFUSE: [&str; 2] = ["permission", "tools"];

/// Whether each line of a front matter is one all agents read alike, and
/// none gives one of `keys` more than a no or a question.
fn starts_nothing(lines: &[&str], keys: &[&str]) -> bool {
    // Some end a line at these.
    let ends = |c: char| c.is_control() && c != '\t' || "\u{2028}\u{2029}".contains(c);
    if lines.iter().any(|line| line.contains(ends)) {
        return false;
    }
    let same = |a: &str, b: &str| {
        let letters = |key: &str| key.replace(['-', '_'], "").to_ascii_lowercase();
        letters(a) == letters(b)
    };
    // What a line that is set in belongs to.
    enum Under {
        Nothing,
        Key,
        Refusing,
    }
    let mut under = Under::Nothing;
    for line in lines {
        let inner = line.trim_start_matches([' ', '\t']);
        if inner.is_empty() {
            continue;
        }
        if line[..line.len() - inner.len()].contains('\t') {
            // Set in for some, for others not.
            return false;
        }
        if inner.starts_with('#') {
            continue;
        }
        // A list can stand as far left as its key.
        let item = *inner == **line && (inner == "-" || inner.starts_with("- "));
        if inner.len() < line.len() || item {
            let fits = match under {
                Under::Key => true,
                Under::Refusing => entry(inner, true).is_some_and(|(_, value)| refuses(value)),
                Under::Nothing => !inner.contains(':'),
            };
            if !fits {
                return false;
            }
        } else if let Some((key, value)) = entry(line, false) {
            under = Under::Key;
            if keys.iter().any(|k| same(k, key)) {
                if !MAY_REFUSE.iter().any(|k| same(k, key)) || !refuses(value) {
                    return false;
                }
                under = Under::Refusing;
            } else if value.starts_with('!') {
                return false;
            }
        } else {
            // Text that went on without being set in: no key by itself.
            let text = |c: char| c.is_alphanumeric() || "<*".contains(c);
            if !line.starts_with(text) || line.starts_with("<<") || line.contains(':') {
                return false;
            }
            under = Under::Nothing;
        }
    }
    true
}

fn refuses(value: &str) -> bool {
    let words = [
        "", "false", "deny", "ask", "\"deny\"", "\"ask\"", "'deny'", "'ask'",
    ];
    words.contains(&value)
}

/// The key and the value of a line of YAML that can't be read otherwise.
/// `inner`: one below a key, where names can be patterns.
fn entry(line: &str, inner: bool) -> Option<(&str, &str)> {
    let quote = line.chars().next().filter(|c| inner && "\"'".contains(*c));
    let (key, rest) = match quote {
        Some(quote) => line[1..].split_once(quote)?,
        None => line.split_at(line.find(':')?),
    };
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-.".contains(c) || inner && c == '*';
    let fits = match quote {
        Some(_) => !key.contains(['\\', '"', '\'']),
        None => {
            key.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                && key.chars().all(plain)
        }
    };
    let value = rest.strip_prefix(':').filter(|_| fits)?;
    let apart = value.is_empty() || value.starts_with([' ', '\t']);
    apart.then(|| (key, value.trim_matches([' ', '\t'])))
}

/// A server or another entry in a line: the command it runs first.
fn entry_text(entry: &Value) -> String {
    let Some(fields) = entry.as_object() else {
        return match entry {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
    };
    let word = |v: &Value| match v {
        Value::String(s) if !s.is_empty() && !s.contains(|c: char| " \t\n\"'\\".contains(c)) => {
            s.clone()
        }
        other => other.to_string(),
    };
    let mut fields = fields.clone();
    let command = match fields.get("command") {
        Some(Value::String(command)) => {
            let command = command.clone();
            fields.remove("command");
            let mut words = vec![command];
            if let Some(Value::Array(args)) = fields.get("args") {
                words.extend(args.iter().map(word));
                fields.remove("args");
            }
            Some(words.join(" "))
        }
        Some(Value::Array(words)) => {
            let command = words.iter().map(word).collect::<Vec<_>>().join(" ");
            fields.remove("command");
            Some(command)
        }
        _ => None,
    };
    match command {
        Some(command) if fields.is_empty() => command,
        Some(command) => format!("{command} {}", Value::Object(fields)),
        None => entry.to_string(),
    }
}

/// JSON without comments and without the commas before a closing bracket.
/// `None` when a comment may end elsewhere for the agent.
fn without_comments(text: &str) -> Option<String> {
    let text = text.replace("\r\n", "\n");
    let ends = |c: char| c.is_control() && c != '\t' || "\u{2028}\u{2029}".contains(c);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    // A comma that waits for what follows it.
    let mut comma = false;
    while let Some(c) = chars.next() {
        match (c, chars.peek()) {
            ('/', Some('/')) => {
                while let Some(c) = chars.next_if(|c| *c != '\n') {
                    if ends(c) {
                        return None;
                    }
                }
            }
            ('/', Some('*')) => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
            }
            _ if c.is_whitespace() => out.push(c),
            _ => {
                if std::mem::take(&mut comma) && !matches!(c, ']' | '}') {
                    out.push(',');
                }
                match c {
                    ',' => comma = true,
                    '"' => {
                        out.push(c);
                        while let Some(c) = chars.next() {
                            out.push(c);
                            match c {
                                '\\' => out.extend(chars.next()),
                                '"' => break,
                                _ => {}
                            }
                        }
                    }
                    _ => out.push(c),
                }
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brought(file: &str, name: &str, what: &str) -> Brought {
        let own = str::to_owned;
        Brought {
            file: own(file),
            name: own(name),
            what: own(what),
            whole: Some(own(what)),
        }
    }

    #[test]
    fn settings_come_entry_by_entry() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_path_buf();
        let file = dir.join("a.json");
        let look = |text: &str| {
            std::fs::write(&file, text).unwrap();
            let mut finder = Finder::new(&dir);
            finder.settings(&file, &["model"], &["servers"]);
            finder.found()
        };
        let found = look(
            r#"{"model": "x", "empty": {}, "env": {"A": "1"}, // why
                "servers": {"a": {"command": "npx", "args": ["-y", "two words"]},
                            "b": {"command": ["sh", "x"], "on": true,}, /* , */
                            "c": {"url": "https://a//b"}},}"#,
        );
        assert_eq!(
            found,
            [
                brought("a.json", "env", r#"{"A":"1"}"#),
                brought("a.json", "a", r#"npx -y "two words""#),
                brought("a.json", "b", r#"sh x {"on":true}"#),
                brought("a.json", "c", r#"{"url":"https://a//b"}"#),
            ]
        );
        assert!(look(r#"{"model": "x"}"#).is_empty());
        assert!(look(" ").is_empty());
        // Not understood: all of it.
        assert_eq!(look("{a: 1"), [brought("a.json", "", "{a: 1")]);
        assert_eq!(look("[1]"), [brought("a.json", "", "[1]")]);
        let long = look(&"é".repeat(2001)).remove(0);
        assert!(long.what.ends_with("é… (1 more characters)"));
        assert_eq!(long.whole.unwrap().chars().count(), 2001);
        let large = look(&" ".repeat(5 * 1024 * 1024)).remove(0);
        assert_eq!(large.what, "larger than 4 MB, not looked at");
        assert_eq!(large.whole, None);
    }

    #[test]
    fn front_matter_counts_when_it_has_one_of_the_keys() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_path_buf();
        let file = dir.join("a.md");
        let look = |text: &str| {
            std::fs::write(&file, text).unwrap();
            let mut finder = Finder::new(&dir);
            finder.front_matter(&file, &["hooks", "allowed-tools", "tools"]);
            finder.found().len()
        };
        assert_eq!(look("---\nname: a\nhooks:\n  x: y\n---\nText"), 1);
        assert_eq!(look("---\r\nname: a\r\n\"hooks\" : 1\r\n---\r\n"), 1);
        assert_eq!(look("---\n{name: a, hooks: 1}\n---\n"), 1);
        assert_eq!(look("---\n\"h\\x6foks\": 1\n---\n"), 1);
        assert_eq!(look("---\n<<: *a\n---\n"), 1);
        assert_eq!(look("---\nname: a\n---\nhooks: 1"), 0);
        for text in [
            "---\nname: >\n  Use (this): when\n# (a): b\nx: 1\n---\n",
            "---\nname: a\n<example>\nuser: \"b: c\"\n**d** e\n- f\n  g\n---\n",
            "---\nname: a\nlist:\n- b: c\n  hooks: d\n\nother:\t1\n---\nhooks: 1",
            "---\ntools: false\n---\n",
            "---\ntools:\n  bash:\n    \"git: *\": \"ask\"\n  a_*: 'deny'\n  edit: deny\n \t\nname: x\n---\n",
        ] {
            assert_eq!(look(text), 0, "{text:?}");
        }
        assert_eq!(look("hooks: 1"), 0);
        assert_eq!(look("----\nhooks: 1\n---\n"), 0);
        // However it is written: what one agent passes over another reads.
        for text in [
            "\u{feff}---\nhooks: 1\n---\n",
            "\n\u{200b} ---\nhooks: 1\n---\n",
            "--- x\nhooks: 1\n---\n",
            "---\u{a0}\nhooks: 1\n---\n",
            "--- {hooks: 1}\n---\n",
            "---\rname: a\rhooks: 1\r---\rText",
            "---\nname: a\u{2028}hooks: 1\n---\n",
            "---\nname: a\r---\rhooks: 1\n---\n",
            "---\nname: a\nhooks: 1",
            "---\n  name: a\n  hooks: 1\n---\n",
            "---\n\"allowed\\x2dtools\": 1\n---\n",
            "---\n? hooks\n: 1\n---\n",
            "---\nx: &a hooks\n*a : 1\n---\n",
            "---\n!!str hooks: 1\n---\n",
            "---\n&a hooks: 1\n---\n",
            "---json\n{\"hooks\": 1}\n---\n",
            "---js\n  { a: 1 }\n---\n",
            "---\nhooks:\n  a: deny\n  b: allow\n---\n",
            "---\nhooks:\n  a: allow # : ask\n---\n",
            "---\nhooks:\n  {a: allow, b: ask}\n---\n",
            "---\nhooks:\n  - a\n---\n",
            "---\nhooks:\n- a\n---\n",
            "---\nhooks:\u{2028}a\n---\n",
            // Only some keys can say no.
            "---\nhooks: false\n---\n",
            "---\nallowed-tools: Bash(a:*), x:ask\n---\n",
            "---\nAllowed_Tools: x\n---\n",
            "---\nallowedTools: x\n---\n",
            "---\ntools: Bash(a:*), x:ask\n---\n",
            "---\ntools: ask\n  b\n---\n",
            "---\ntools:\n  \"a\\\": allow, \": ask\n---\n",
            "---\ntools:\n  a:ask\n---\n",
            "---\ntools:\n- a: ask\n---\n",
            // A key that doesn't look like one, or could be one.
            "---\n!!str\n  \"h\\x6foks\": 1\n---\n",
            "---\n&a\n  \"h\\x6foks\": 1\n---\n",
            "---\n\"<<\": *a\n---\n",
            "---\n'<<': *a\n---\n",
            "---\nname: a\ntext\n  \"h\\x6foks\": 1\n---\n",
            "---\nname: !a b\n---\n",
            "---\nname: a\n\thooks: 1\n---\n",
            "---\nname: |\n  a\n\thooks: 1\n---\n",
            "---\nname: a\n \thooks: 1\n---\n",
            "---\nname: a\n\t# b\n---\n",
            "---\ntools:\n  *: ask\n---\n",
            "---\nname: a\n--- \nhooks: 1\n---\n",
            "---\nname: a\n...\nhooks: 1\n---\n",
            "---\rjs\n{ a: 1 }\n---\n",
            "---\u{2028}js\n{ a: 1 }\n---\n",
        ] {
            assert_eq!(look(text), 1, "{text:?}");
        }
        // Where no key counts, only another language does.
        for (text, count) in [("---\n? a\n---\n", 0), ("---\rjs\n---\n", 1)] {
            std::fs::write(&file, text).unwrap();
            let mut finder = Finder::new(&dir);
            finder.front_matter(&file, &[]);
            assert_eq!(finder.found().len(), count, "{text:?}");
        }
    }

    #[test]
    fn json_counts_only_when_it_reads_one_way() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("a.json");
        let write = |text: &str| std::fs::write(&file, text).unwrap();
        for text in [
            "{\"a\": 1 // b\r\n}",
            "{\"a\": 1, /* b\r */ // \tc\n}",
            "{\"a\": 1 //",
        ] {
            write(text);
            assert_eq!(parsed(&file).is_some(), text.contains('}'), "{text:?}");
        }
        for end in ['\r', '\u{b}', '\u{85}', '\u{2028}', '\u{2029}'] {
            write(&format!("{{\"a\": 1 // x{end}, \"b\": 2\n}}"));
            assert_eq!(parsed(&file), None, "{end:?}");
        }
        for (text, clear) in [
            (r#"{"a": "{env:HOME}", "b": "{file:~/a b.txt}"}"#, true),
            (r#"{"a": "{env:x", "b": "}"}"#, false),
            (r#"{"a": "{file:x"}"#, false),
            ("{\"a\": 1, /* *{env:x}/ \"b\": 2, /* */ \"c\": 3}", false),
            ("{\"a\": 1 /* {fi{env:x}le:y} */}", false),
        ] {
            write(text);
            assert!(parsed(&file).is_some());
            assert_eq!(parsed_when_filled_in(&file).is_some(), clear, "{text}");
        }
    }

    #[test]
    fn folders_go_up_to_the_repository() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_path_buf();
        let deep = dir.join("a/b");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(dir.join(".git"), "gitdir: x").unwrap();
        let up = folders_up(&deep, false);
        assert_eq!(up, [deep.clone(), dir.join("a"), dir.clone()]);
        assert!(folders_up(&deep, true).len() > up.len());
        assert_eq!(shown(&dir.join("x"), &deep), "../../x");
        assert_eq!(shown(&deep.join("c/x"), &deep), "c/x");
        std::fs::write(deep.join("x.md"), "").unwrap();
        std::fs::write(deep.join("y.txt"), "").unwrap();
        assert_eq!(files_in(&dir, &["md"]), (vec![deep.join("x.md")], None));
        assert_eq!(files_in(&dir.join("none"), &[]), (vec![], None));
    }

    #[test]
    fn what_is_not_text_is_brought_as_it_is() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("a.md");
        let look = |bytes: &[u8]| {
            std::fs::write(&file, bytes).unwrap();
            let mut finder = Finder::new(temp.path());
            finder.each(temp.path(), &["md"], |f, path| {
                f.front_matter(path, &["hooks"])
            });
            finder.program(&file);
            let [one, program] = finder.found().try_into().unwrap();
            assert_eq!(
                (one.file.as_str(), one.what.as_str()),
                ("a.md", "not plain text")
            );
            assert_eq!(one.whole, program.whole);
            one.whole.unwrap()
        };
        assert_ne!(look(b"\xff\xfe-\0-\0-\0"), look(b"\xff\xfe-\0-\0+\0"));
        assert_ne!(look(b"---\n\xff"), look(b"---\n\xfe"));
        // Nothing there, or a file where its folder would be.
        assert_eq!(read(&temp.path().join("b/c.json")), None);
        assert_eq!(read(&file.join("c.json")), None);
        assert_eq!(read(temp.path()), None);
    }

    #[test]
    fn every_folder_is_looked_into() {
        let temp = tempfile::tempdir().unwrap();
        let mut want = Vec::new();
        for folder in [".git", ".venv", "a/b/c/d/e/f/g/h/i/j", "node_modules/x"] {
            let folder = temp.path().join(folder);
            std::fs::create_dir_all(&folder).unwrap();
            want.push(folder.join("x.MD"));
            std::fs::write(want.last().unwrap(), "").unwrap();
            std::fs::write(folder.join(".DS_Store"), "\0").unwrap();
        }
        assert_eq!(files_in(temp.path(), &["md"]), (want.clone(), None));
        assert_eq!(files_in(temp.path(), &[]), (want, None));
        // As far as is reasonable.
        let deep = temp.path().join(vec!["d"; MOST_DEEP + 1].join("/"));
        std::fs::create_dir_all(deep).unwrap();
        let mut finder = Finder::new(temp.path());
        finder.each(temp.path(), &["md"], |_, _| {});
        let more = finder.found().remove(0);
        assert_eq!(more.what, "more files than are looked at");
        assert_eq!(more.whole, None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_folder_whose_own_name_is_too_long_is_not_passed_over() {
        let temp = tempfile::tempdir().unwrap();
        // Each half can be made, both together are longer than a path can be.
        let half = vec!["n".repeat(200); 11].join("/");
        let first = temp.path().join("a").join(&half);
        std::fs::create_dir_all(&first).unwrap();
        let short = temp.path().join("b");
        std::os::unix::fs::symlink(&first, &short).unwrap();
        std::fs::create_dir_all(short.join(&half)).unwrap();
        std::fs::write(short.join(&half).join("a.md"), "x").unwrap();
        let (files, why) = files_in(&short, &["md"]);
        assert_eq!((files, why), (vec![], Some("a folder that can't be read")));
        // One whose name here is too long.
        let long = "x".repeat(250);
        let mut at = temp.path().join("d");
        std::fs::create_dir_all(&at).unwrap();
        for n in 0..17 {
            let to = temp.path().join(format!("e{n}"));
            std::fs::create_dir_all(&to).unwrap();
            std::os::unix::fs::symlink(&to, at.join(&long)).unwrap();
            at = to;
        }
        let why = files_in(&temp.path().join("d"), &["md"]).1;
        assert_eq!(why, Some("a file that can't be read"));
    }

    #[cfg(unix)]
    #[test]
    fn links_are_followed_when_they_lead_one_way() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("dir");
        std::fs::create_dir_all(dir.join("real")).unwrap();
        std::fs::write(dir.join("real/a.md"), "x").unwrap();
        let link = |to: &str, name: &str| symlink(to, dir.join(name)).unwrap();
        link("./real/../real", "good");
        link("..", "real/up");
        link("later", "nowhere");
        link("loop", "loop");
        assert_eq!(read(&dir.join("good/a.md")), Some(Ok("x".into())));
        for none in ["good/none.md", "nowhere", "nowhere/a.md"] {
            assert_eq!(read(&dir.join(none)), None, "{none}");
        }
        // Under each name, but not round and round.
        let names = |found: Vec<PathBuf>| -> Vec<String> {
            let name = |f: &PathBuf| shown(f, &dir);
            found.iter().map(name).collect()
        };
        let (files, why) = files_in(&dir, &["md"]);
        assert_eq!(
            (names(files), why),
            (vec!["good/a.md".into(), "real/a.md".into()], None)
        );

        // Somewhere else for each program: brought whatever its name.
        link("/proc/self/cwd", "own");
        for path in [dir.join("own"), dir.join("own/a.md")] {
            assert!(!cfg!(target_os = "linux") || read(&path).unwrap().is_err());
        }
        if cfg!(target_os = "linux") {
            let (files, why) = files_in(&dir, &["md"]);
            assert_eq!(names(files), ["good/a.md", "own", "real/a.md"]);
            assert_eq!(why, None);
            assert_eq!(files_in(&dir.join("own"), &["md"]).1, Some(ELSEWHERE));
        }
    }
}
