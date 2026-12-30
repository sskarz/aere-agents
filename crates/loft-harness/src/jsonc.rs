// Changed for Aere Agents: new here.
//! An agent's settings file, in which the person may write themselves: one
//! thing in it is changed, and all else stays as it is, their comments and
//! blanks too.

use crate::own::settings_file;
use anyhow::{Context as _, Result, anyhow, ensure};
use jsonc_parser::common::Ranged as _;
use jsonc_parser::cst::{CstArray, CstInputValue, CstObject, CstRootNode};
use jsonc_parser::{CollectOptions, ParseOptions, ast, parse_to_ast};
use serde_json::{Map, Value};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

pub const DAMAGED: &str = "its settings are damaged";
pub const CHANGED: &str = "Its settings changed just now. Try again.";
const ODD: &str = "It can’t be put in its settings.";

/// A file as it was read, and what it is to say.
pub struct Settings {
    file: PathBuf,
    /// `None`: there is no such file yet.
    was: Option<String>,
    root: CstRootNode,
    now: Value,
}

impl Settings {
    /// `None`: there is no such file. An error never has any of its text.
    pub fn read(file: &Path) -> Result<Option<Self>> {
        let Some(was) = settings_file(file)? else {
            return Ok(None);
        };
        let (root, now) = parsed(&was)?;
        Ok(Some(Self {
            file: file.to_owned(),
            was: Some(was),
            root,
            now,
        }))
    }

    pub fn read_or_new(file: &Path) -> Result<Self> {
        if let Some(settings) = Self::read(file)? {
            return Ok(settings);
        }
        let (root, now) = parsed("{}\n")?;
        Ok(Self {
            file: file.to_owned(),
            was: None,
            root,
            now,
        })
    }

    pub fn file(&self) -> &Path {
        &self.file
    }

    pub fn value(&self) -> &Value {
        &self.now
    }

    /// The object at `path`, which is made where there is none.
    fn object(&mut self, path: &[&str]) -> Result<(CstObject, &mut Map<String, Value>)> {
        let mut object = self.root.object_value().context(DAMAGED)?;
        let mut place = &mut self.now;
        for key in path {
            let within = place.as_object_mut().context(DAMAGED)?;
            place = within
                .entry(*key)
                .or_insert_with(|| Value::Object(Map::new()));
            ensure!(place.is_object(), odd(key));
            object = object.object_value_or_set(key);
        }
        Ok((object, place.as_object_mut().context(DAMAGED)?))
    }

    fn at(&self, path: &[&str]) -> Option<&Value> {
        let mut place = &self.now;
        for key in path {
            place = place.as_object()?.get(*key)?;
        }
        Some(place)
    }

    pub fn has(&self, path: &[&str]) -> bool {
        self.at(path).is_some()
    }

    /// Puts `value` at `path`, over what is there.
    pub fn set(&mut self, path: &[&str], value: Value) -> Result<()> {
        let (name, places) = path.split_last().context("no name")?;
        let (object, now) = self.object(places)?;
        match object.get(name) {
            Some(there) => there.set_value(input(&value)),
            None => drop(object.append(name, input(&value))),
        }
        now.insert((*name).to_owned(), value);
        Ok(())
    }

    /// Whether there was something at `path`.
    pub fn remove(&mut self, path: &[&str]) -> Result<bool> {
        if self.at(path).is_none() {
            return Ok(false);
        }
        let (name, places) = path.split_last().context("no name")?;
        self.object(places)?.1.remove(*name);
        self.cut(places, |place| match place {
            ast::Value::Object(object) => {
                let all = &object.properties;
                let at = all.iter().position(|one| one.name.as_str() == *name)?;
                Some((all.iter().map(|one| of(one.range())).collect(), at))
            }
            _ => None,
        })?;
        Ok(true)
    }

    fn list(&mut self, path: &[&str]) -> Result<(CstArray, &mut Vec<Value>)> {
        let (name, places) = path.split_last().context("no name")?;
        let (object, now) = self.object(places)?;
        let list = now
            .entry(*name)
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .with_context(|| odd(name))?;
        Ok((object.array_value_or_set(name), list))
    }

    /// Puts `value` at the end of the list at `path`.
    pub fn push(&mut self, path: &[&str], value: Value) -> Result<()> {
        let (list, now) = self.list(path)?;
        list.append(input(&value));
        now.push(value);
        Ok(())
    }

    /// Takes out what of the list at `path` is `it`, which it gives back.
    pub fn take(&mut self, path: &[&str], it: impl Fn(&Value) -> bool) -> Result<Vec<Value>> {
        let there = self.at(path).and_then(Value::as_array);
        if !there.is_some_and(|list| list.iter().any(&it)) {
            return Ok(Vec::new());
        }
        let mut taken = Vec::new();
        while let Some(at) = self.list(path)?.1.iter().position(&it) {
            self.cut(path, |place| match place {
                ast::Value::Array(list) => Some((
                    list.elements.iter().map(|one| of(one.range())).collect(),
                    at,
                )),
                _ => None,
            })?;
            taken.push(self.list(path)?.1.remove(at));
        }
        Ok(taken)
    }

    /// Takes one thing out of the text of what is at `path`. `which`: where all that is in there are, and which of them it is.
    fn cut(
        &mut self,
        path: &[&str],
        which: impl Fn(&ast::Value) -> Option<(Vec<Range<usize>>, usize)>,
    ) -> Result<()> {
        let text = self.root.to_string();
        let read = parse_to_ast(&text, &CollectOptions::default(), &options());
        let read = read.map_err(|_| anyhow!(ODD))?;
        let mut place = read.value.as_ref().context(ODD)?;
        for key in path {
            let ast::Value::Object(object) = place else {
                return Err(anyhow!(ODD));
            };
            place = &object.get(key).context(ODD)?.value;
        }
        let (all, at) = which(place).context(ODD)?;
        self.root = parsed(&without(&text, &all, at))?.0;
        Ok(())
    }

    /// Its new text, if that says what it is to say.
    fn text(&self) -> Result<String> {
        let mut text = self.root.to_string();
        if self
            .was
            .as_ref()
            .is_some_and(|was| was.starts_with('\u{feff}'))
        {
            text.insert(0, '\u{feff}');
        }
        ensure!(parsed(&text)?.1 == self.now, ODD);
        Ok(text)
    }

    /// Writes it whole or not at all, if it still says what was read. One
    /// that is a link stays one. Whether anything changed.
    pub fn save(self) -> Result<bool> {
        let text = self.text()?;
        if self.was.as_ref() == Some(&text) {
            return Ok(false);
        }
        let file = &loft_config::canonicalize(&self.file).unwrap_or(self.file);
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        // (Nothing else of ours writes between that look and the new text.)
        static SAVING: Mutex<()> = Mutex::new(());
        let _alone = SAVING.lock().unwrap_or_else(PoisonError::into_inner);
        ensure!(settings_file(file)? == self.was, CHANGED);
        loft_config::replace_keeping_mode(file, text.as_bytes())?;
        // (What moves back is about to go where it was.)
        loft_config::settle(file);
        Ok(true)
    }
}

/// A file's settings, with comments and commas as OpenCode takes them. An
/// error never has any of the text.
pub fn parsed(text: &str) -> Result<(CstRootNode, Value)> {
    let text = text.trim_start_matches('\u{feff}');
    let text = if text.trim().is_empty() { "{}" } else { text };
    let root = CstRootNode::parse(text, &options()).map_err(|_| anyhow!(DAMAGED))?;
    let value = root.to_serde_value().filter(Value::is_object);
    Ok((root, value.context(DAMAGED)?))
}

fn options() -> ParseOptions {
    ParseOptions {
        allow_comments: true,
        allow_loose_object_property_names: false,
        allow_trailing_commas: true,
        allow_missing_commas: false,
        allow_single_quoted_strings: false,
        allow_hexadecimal_numbers: false,
        allow_unary_plus_numbers: false,
        ..ParseOptions::default()
    }
}

/// `key` is there, and says something else than it does in such a file.
fn odd(key: &str) -> String {
    format!("“{key}” in the settings isn’t what Aere expects, so nothing was changed.")
}

fn of(range: jsonc_parser::common::Range) -> Range<usize> {
    range.start..range.end
}

/// Where the next comma after `from` is, if nothing but blanks and comments is before it.
fn comma_after(text: &str, from: usize) -> Option<usize> {
    let mut at = from;
    loop {
        let rest = &text[at..];
        let next = rest.find(|c: char| !c.is_whitespace())?;
        let (rest, start) = (&rest[next..], at + next);
        at = start
            + match rest {
                _ if rest.starts_with(',') => return Some(start),
                _ if rest.starts_with("//") => rest.find('\n')?,
                _ if rest.starts_with("/*") => rest.find("*/")? + 2,
                _ => return None,
            };
    }
}

/// `text` without the one at `at` of `all`, the things in one list or object, and without the comma that was between it and another. A comment
/// beside it stays: it may be the person's note about anything.
fn without(text: &str, all: &[Range<usize>], at: usize) -> String {
    let it = all[at].clone();
    let before = at.checked_sub(1).map(|before| all[before].end);
    let own = comma_after(text, it.end);
    // (The last one has none; then the comma before it would be left over.)
    let between = before.filter(|_| own.is_none());
    let between = between.and_then(|before| comma_after(text, before));
    let mut cuts = Vec::from_iter(between.map(|comma| comma..comma + 1));
    cuts.push(it.clone());
    cuts.extend(own.map(|comma| comma..comma + 1));
    let line = text[..it.start].rfind('\n').map_or(0, |end| end + 1);
    let end = cuts.last().map_or(it.end, |cut| cut.end);
    let end = text[end..]
        .find('\n')
        .map_or(text.len(), |more| end + more + 1);
    let has_more = |range: Range<usize>| {
        let kept = range.clone().zip(text[range].bytes());
        let mut kept = kept.filter(|(at, _)| !cuts.iter().any(|cut| cut.contains(at)));
        kept.any(|(_, byte)| !byte.is_ascii_whitespace())
    };
    // Its lines go with it when nothing else is on them.
    if line > 0 && !has_more(line..end) {
        cuts.push(line..end);
    } else {
        // (One blank is enough between what was before it and what was after it.)
        let after = cuts.last().map_or(it.end, |cut| cut.end);
        let blanks = |text: &str| text.len() - text.trim_start_matches([' ', '\t']).len();
        let is_blank = text[..it.start].ends_with([' ', '\t', '\n', '[', '{']);
        if is_blank {
            let next = after + blanks(&text[after..]);
            cuts.push(after..next);
            // (A comment can be between it and its comma.)
            cuts.push(it.end..it.end + blanks(&text[it.end..]));
            // (None before the end, where there was none.)
            let had = text[..it.start].trim_end_matches([' ', '\t']);
            if next == after && text[after..].starts_with([']', '}']) && had.ends_with(',') {
                cuts.push(had.len()..it.start);
            }
        }
    }
    let kept = text.char_indices();
    let kept = kept.filter(|(at, _)| !cuts.iter().any(|cut| cut.contains(at)));
    kept.map(|(_, c)| c).collect()
}

fn input(value: &Value) -> CstInputValue {
    match value {
        Value::Null => CstInputValue::Null,
        Value::Bool(is) => CstInputValue::Bool(*is),
        Value::Number(number) => CstInputValue::Number(number.to_string()),
        Value::String(text) => CstInputValue::String(text.clone()),
        Value::Array(list) => CstInputValue::Array(list.iter().map(input).collect()),
        Value::Object(object) => {
            let object = object.iter();
            let object = object.map(|(key, value)| (key.clone(), input(value)));
            CstInputValue::Object(object.collect())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_is_taken_out_leaves_the_words_beside_it() {
        let out = |text: &str, name: &str| {
            let (root, now) = parsed(text).unwrap();
            let file = PathBuf::new();
            let was = None;
            let mut own = Settings {
                file,
                was,
                root,
                now,
            };
            if own.has(&["o"]) {
                assert!(own.remove(&["o", name]).unwrap());
            } else {
                assert_eq!(own.take(&["l"], |one| one == name).unwrap().len(), 1);
            }
            own.text().unwrap()
        };
        for (text, name, left) in [
            (r#"{"l": ["a", "b"]}"#, "a", r#"{"l": ["b"]}"#),
            (r#"{"l": ["a", "b"]}"#, "b", r#"{"l": ["a"]}"#),
            (r#"{"l":["a","b","c"]}"#, "b", r#"{"l":["a","c"]}"#),
            (r#"{"l": ["a"]}"#, "a", r#"{"l": []}"#),
            (
                "{\"l\": [\n  \"a\", // pinned\n  \"b\"\n]}",
                "a",
                "{\"l\": [\n  // pinned\n  \"b\"\n]}",
            ),
            (
                "{\"l\": [\n  \"a\", // \"x\",\n  \"b\" // y\n]}",
                "b",
                "{\"l\": [\n  \"a\" // \"x\",\n  // y\n]}",
            ),
            (
                "{\"l\": [\n  \"a\",\n  \"b\"\n]}",
                "b",
                "{\"l\": [\n  \"a\"\n]}",
            ),
            (
                "{\"l\": [\r\n  \"a\",\r\n  \"b\",\r\n]}",
                "b",
                "{\"l\": [\r\n  \"a\",\r\n]}",
            ),
            (
                "{\"l\": [\n  /* one */ \"a\",\n  \"b\"]}",
                "a",
                "{\"l\": [\n  /* one */ \n  \"b\"]}",
            ),
            (
                "{\"o\": {\n  \"a\": {\n    \"x\": 1\n  },\n  // z\n  \"b\": 2\n}}",
                "a",
                "{\"o\": {\n  // z\n  \"b\": 2\n}}",
            ),
            (
                "{\"o\": {\n  \"a\": 1 /* , */ , // é\n  \"b\": 2\n}}",
                "a",
                "{\"o\": {\n  /* , */ // é\n  \"b\": 2\n}}",
            ),
        ] {
            assert_eq!(out(text, name), left, "{text}");
        }
        assert_eq!(
            out(r#"{"l": ["a", "b", "c"], "k": 1}"#, "c"),
            r#"{"l": ["a", "b"], "k": 1}"#
        );
    }

    const MINE: &str = r#"{
  // Mine, don't touch.
  "rules": [
    "one", // the first
    { "name": "two" },
    "three"
  ],
  "off": { "a": 1, /* and */ "b": 2 },
}
"#;

    #[test]
    fn one_thing_changes_and_the_rest_stays_as_it_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("own.json");
        std::fs::write(&file, MINE).unwrap();
        let read = || Settings::read(&file).unwrap().unwrap();
        let says = || std::fs::read_to_string(&file).unwrap();
        assert!(!read().save().unwrap(), "nothing changed");
        assert_eq!(says(), MINE);

        let mut own = read();
        let gone = own.take(&["rules"], |rule| rule["name"] == "two").unwrap();
        assert_eq!(gone, [json!({"name": "two"})]);
        own.push(&["rules"], json!({"name": "four"})).unwrap();
        own.set(&["off", "a"], json!("x")).unwrap();
        own.set(&["new", "deep"], json!(true)).unwrap();
        assert!(own.remove(&["off", "b"]).unwrap());
        assert!(!own.remove(&["off", "b"]).unwrap());
        assert!(own.save().unwrap());
        let now = json!({"rules": ["one", "three", {"name": "four"}], "off": {"a": "x"},
            "new": {"deep": true}});
        assert_eq!(read().value(), &now);
        for kept in ["// Mine, don't touch.", "// the first"] {
            assert!(says().contains(kept), "{}", says());
        }
        // A list that isn't one stays.
        assert!(read().push(&["off"], json!(1)).is_err());
        assert!(read().set(&["rules", "x"], json!(1)).is_err());
    }

    #[test]
    fn what_is_saved_side_by_side_is_all_there() {
        let dir = tempfile::tempdir().unwrap();
        let file = &dir.path().join("own.json");
        std::fs::write(file, "{}").unwrap();
        const EACH: u64 = 8;
        std::thread::scope(|all| {
            for of in 0..8 {
                all.spawn(move || {
                    for n in 0..EACH {
                        loop {
                            let mut own = Settings::read_or_new(file).unwrap();
                            own.push(&["all"], json!(of * EACH + n)).unwrap();
                            match own.save() {
                                Ok(_) => break,
                                Err(why) => assert_eq!(why.to_string(), CHANGED),
                            }
                        }
                    }
                });
            }
        });
        let own = Settings::read(file).unwrap().unwrap();
        assert_eq!(own.value()["all"].as_array().unwrap().len(), 64);
    }

    #[test]
    fn a_file_that_changed_meanwhile_is_never_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("deep/own.json");
        let mut own = Settings::read_or_new(&file).unwrap();
        own.set(&["a"], json!(1)).unwrap();
        let mut other = Settings::read_or_new(&file).unwrap();
        other.set(&["b"], json!(1)).unwrap();
        own.save().unwrap();
        assert_eq!(other.save().unwrap_err().to_string(), CHANGED);
        assert_eq!(
            parsed(&std::fs::read_to_string(&file).unwrap()).unwrap().1,
            json!({"a": 1})
        );
        std::fs::write(&file, "{ \"key\": \"sk-1\"").unwrap();
        let why = format!("{:?}", Settings::read(&file).err().unwrap());
        assert!(why.contains(DAMAGED) && !why.contains("sk-1"));
    }
}
