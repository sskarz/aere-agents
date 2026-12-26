//! Lines that today's Swift code wrote (`tools/record-lines`), read and written again here.

use std::fmt::Debug;
use std::path::Path;

use aere_wire::{Alert, Card, Chat, ChatChange, DirectWord, Entry, Event, Greeting, Numbered, Request, clipped, line, read};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

fn recorded(name: &str) -> Vec<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../recorded").join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let lines: Vec<_> = text.lines().map(str::to_owned).collect();
    assert!(!lines.is_empty());
    lines
}

/// The same line whatever the order of its keys, and with 640 and 640.0 the same: both sides read them as the same number.
fn plain(value: Value) -> Value {
    match value {
        Value::Number(number) => Value::from(number.as_f64().unwrap()),
        Value::Array(all) => all.into_iter().map(plain).collect(),
        Value::Object(all) => all.into_iter().map(|(key, value)| (key, plain(value))).collect(),
        other => other,
    }
}

fn json(text: &str) -> Value {
    plain(serde_json::from_str(text).unwrap())
}

/// Every line is read, says the same when it is written, and nothing in it was passed over.
fn both_ways<T: DeserializeOwned + Serialize + Debug>(name: &str) -> Vec<T> {
    let read_all = recorded(name).into_iter().map(|text| {
        let value: T = read(text.as_bytes()).unwrap_or_else(|| panic!("{name}: not read: {text}"));
        assert_eq!(json(std::str::from_utf8(&line(&value)).unwrap()), json(&text), "{name}");
        value
    });
    read_all.collect()
}

/// The names of an enum's cases as they stand on the lines.
fn cases(lines: impl IntoIterator<Item = Value>) -> std::collections::BTreeSet<String> {
    lines.into_iter().map(|line| line.as_object().unwrap().keys().next().unwrap().clone()).collect()
}

#[test]
fn requests() {
    let requests = both_ways::<Request>("requests.jsonl");
    assert_eq!(cases(requests.iter().map(|one| serde_json::to_value(one).unwrap())).len(), 33);
}

#[test]
fn events() {
    let events = both_ways::<Numbered>("events.jsonl");
    // `both_ways` can't see this one: an event that isn't known is left out without an error.
    assert!(events.iter().all(|one| one.event.is_some()));
    assert_eq!(cases(events.iter().map(|one| serde_json::to_value(&one.event).unwrap())).len(), 25);
}

#[test]
fn greetings_and_the_direct_line() {
    assert_eq!(cases(both_ways::<Greeting>("greetings.jsonl").iter().map(|one| serde_json::to_value(one).unwrap())).len(), 6);
    assert_eq!(cases(both_ways::<DirectWord>("direct.jsonl").iter().map(|one| serde_json::to_value(one).unwrap())).len(), 5);
}

#[test]
fn alerts() {
    both_ways::<Alert>("alerts.jsonl");
}

#[test]
fn cards_and_their_words() {
    #[derive(Deserialize)]
    struct Recorded {
        card: String,
        words: String,
    }
    for text in recorded("cards.jsonl") {
        let recorded: Recorded = serde_json::from_str(&text).unwrap();
        let mut entry = Entry::new(1, "card", "");
        entry.card = Some(recorded.card.clone());
        let card = Card::read(&entry).unwrap_or_else(|| panic!("not read: {}", recorded.card));
        assert_eq!(json(&card.json()), json(&recorded.card));
        assert_eq!(card.words(), recorded.words);
        assert_eq!(Card::read(&card.entry(2)), Some(card));
    }
}

#[test]
fn changes() {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Recorded {
        name: String,
        before: Chat,
        after: Chat,
        change: Option<ChatChange>,
        end: i64,
        end_before: Chat,
        end_after: Chat,
    }
    for text in recorded("changes.jsonl") {
        let one: Recorded = serde_json::from_str(&text).unwrap();
        let change = one.before.change(&one.after);
        assert_eq!(change, one.change, "{}", one.name);
        assert_eq!(one.before.ending(one.end), one.end_before, "{}", one.name);
        let Some(change) = change else { continue };

        let mut whole = one.before.clone();
        assert!(whole.apply(&change), "{}", one.name);
        assert_eq!(whole, Chat { revision: one.before.revision + 1, ..one.after }, "{}", one.name);

        let mut end = one.end_before;
        assert!(end.apply(&change), "{}", one.name);
        assert_eq!(end, one.end_after, "{}", one.name);
    }
}

#[test]
fn what_is_cut() {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Fit {
        name: String,
        max_bytes: usize,
        before: Chat,
        after: Chat,
    }
    for text in recorded("fits.jsonl") {
        let one: Fit = serde_json::from_str(&text).unwrap();
        assert!(one.before.fitted_to(one.max_bytes) == one.after, "{}", one.name);
    }

    #[derive(Deserialize)]
    struct Clip {
        text: String,
        limit: usize,
        clipped: String,
    }
    for text in recorded("clips.jsonl") {
        let one: Clip = serde_json::from_str(&text).unwrap();
        assert_eq!(clipped(&one.text, one.limit), one.clipped);
    }
}

#[test]
fn what_a_newer_aere_says_is_passed_over() {
    assert_eq!(read::<Request>(br#"{"dance":{"id":"p1"}}"#), None);
    assert_eq!(read::<Numbered>(br#"{"n":4,"event":{"dance":{}}}"#), Some(Numbered { n: 4, event: None }));
    assert_eq!(read::<Numbered>(br#"{"n":4,"event":{"ended":{"_0":"asleep"}}}"#), Some(Numbered { n: 4, event: None }));
    assert_eq!(read::<Numbered>(br#"{"event":{"pong":{}}}"#), None);
    assert_eq!(read::<Numbered>(br#"{"n":4,"more":1,"event":{"pong":{"more":1}}}"#).unwrap().event, Some(Event::Pong {}));
    assert_eq!(
        read::<Request>(br#"{"port":{"stream":1,"_1":{"shut":{"problem":"tired"}}}}"#),
        read::<Request>(br#"{"port":{"stream":1,"_1":{"shut":{"problem":"lost"}}}}"#)
    );
}
