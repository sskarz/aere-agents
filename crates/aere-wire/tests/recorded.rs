//! Lines that today's Swift code wrote (`tools/record-lines`), read and written again here.

use std::fmt::Debug;
use std::path::Path;

use aere_wire::{
    Alert, Card, CardKind, Chat, ChatChange, DirectWord, Entry, Event, Greeting, Numbered, Request,
    clipped, line, read,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `count`: how many there are, so that none gets lost unnoticed.
fn recorded(name: &str, count: usize) -> Vec<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../recorded")
        .join(name);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let lines: Vec<_> = text.lines().map(str::to_owned).collect();
    assert_eq!(lines.len(), count, "{name}");
    lines
}

/// The same line whatever the order of its keys, and with 640 and 640.0 the same: both sides read them as the same number.
fn plain(value: Value) -> Value {
    match value {
        Value::Number(number) => Value::from(number.as_f64().unwrap()),
        Value::Array(all) => all.into_iter().map(plain).collect(),
        Value::Object(all) => all
            .into_iter()
            .map(|(key, value)| (key, plain(value)))
            .collect(),
        other => other,
    }
}

fn json(text: &str) -> Value {
    plain(serde_json::from_str(text).unwrap())
}

/// Every line is read, says the same when it is written, and nothing in it was passed over.
fn both_ways<T: DeserializeOwned + Serialize + Debug>(name: &str, count: usize) -> Vec<T> {
    let read_all = recorded(name, count).into_iter().map(|text| {
        let value: T = read(text.as_bytes()).unwrap_or_else(|| panic!("{name}: not read: {text}"));
        assert_eq!(
            json(std::str::from_utf8(&line(&value)).unwrap()),
            json(&text),
            "{name}"
        );
        value
    });
    read_all.collect()
}

/// The names of an enum's cases as they stand on the lines.
fn cases(lines: impl IntoIterator<Item = Value>) -> std::collections::BTreeSet<String> {
    lines
        .into_iter()
        .map(|line| line.as_object().unwrap().keys().next().unwrap().clone())
        .collect()
}

#[test]
fn requests() {
    let requests = both_ways::<Request>("requests.jsonl", 101);
    assert_eq!(
        cases(
            requests
                .iter()
                .map(|one| serde_json::to_value(one).unwrap())
        )
        .len(),
        37
    );
}

#[test]
fn events() {
    let events = both_ways::<Numbered>("events.jsonl", 64);
    assert_eq!(
        cases(
            events
                .iter()
                .map(|one| serde_json::to_value(&one.event).unwrap())
        )
        .len(),
        27
    );
}

#[test]
fn greetings_and_the_direct_line() {
    assert_eq!(
        cases(
            both_ways::<Greeting>("greetings.jsonl", 16)
                .iter()
                .map(|one| serde_json::to_value(one).unwrap())
        )
        .len(),
        6
    );
    assert_eq!(
        cases(
            both_ways::<DirectWord>("direct.jsonl", 8)
                .iter()
                .map(|one| serde_json::to_value(one).unwrap())
        )
        .len(),
        5
    );
}

#[test]
fn alerts() {
    both_ways::<Alert>("alerts.jsonl", 2);
}

#[test]
fn cards_and_their_words() {
    #[derive(Deserialize)]
    struct Recorded {
        card: String,
        words: String,
    }
    for text in recorded("cards.jsonl", 11) {
        let recorded: Recorded = serde_json::from_str(&text).unwrap();
        let mut entry = Entry::new(1, "card", "");
        entry.card = Some(recorded.card.clone());
        let card = Card::read(&entry).unwrap_or_else(|| panic!("not read: {}", recorded.card));
        assert_eq!(json(&card.json()), json(&recorded.card));
        // The Swift code trusts whoever makes the card to have hidden the answer to a secret question. Here it is hidden for sure.
        let hides =
            matches!(&card.kind, CardKind::Question { question, .. } if question.hides_answer());
        let words = if hides {
            recorded.words.replace(" \u{B7} x", " \u{B7} Answered")
        } else {
            recorded.words
        };
        assert_eq!(card.words(), words);
        let entry = card.entry(2);
        assert_eq!(
            (entry.id, entry.kind.as_str(), &entry.text),
            (2, "card", &words)
        );
        assert_eq!(Card::read(&entry), Some(card));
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
    for text in recorded("changes.jsonl", 17) {
        let one: Recorded = serde_json::from_str(&text).unwrap();
        let change = one.before.change(&one.after);
        assert_eq!(change, one.change, "{}", one.name);
        assert_eq!(one.before.ending(one.end), one.end_before, "{}", one.name);
        let Some(change) = change else { continue };

        let mut whole = one.before.clone();
        assert!(whole.apply(&change), "{}", one.name);
        assert_eq!(
            whole,
            Chat {
                revision: one.before.revision + 1,
                ..one.after
            },
            "{}",
            one.name
        );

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
    for text in recorded("fits.jsonl", 7) {
        let one: Fit = serde_json::from_str(&text).unwrap();
        assert!(
            one.before.fitted_to(one.max_bytes) == one.after,
            "{}",
            one.name
        );
    }

    #[derive(Deserialize)]
    struct Clip {
        text: String,
        limit: usize,
        clipped: String,
    }
    for text in recorded("clips.jsonl", 8) {
        let one: Clip = serde_json::from_str(&text).unwrap();
        assert_eq!(clipped(&one.text, one.limit), one.clipped);
    }
}

#[test]
fn what_a_newer_aere_says_is_passed_over() {
    assert_eq!(read::<Request>(br#"{"dance":{"id":"p1"}}"#), None);
    assert_eq!(
        read::<Numbered>(br#"{"n":4,"event":{"dance":{}}}"#),
        Some(Numbered { n: 4, event: None })
    );
    assert_eq!(
        read::<Numbered>(br#"{"n":4,"event":{"ended":{"_0":"asleep"}}}"#),
        Some(Numbered { n: 4, event: None })
    );
    assert_eq!(read::<Numbered>(br#"{"event":{"pong":{}}}"#), None);
    assert_eq!(
        read::<Numbered>(br#"{"n":4,"more":1,"event":{"pong":{"more":1}}}"#)
            .unwrap()
            .event,
        Some(Event::Pong {})
    );
    assert_eq!(
        read::<Request>(br#"{"port":{"stream":1,"_1":{"shut":{"problem":"tired"}}}}"#),
        read::<Request>(br#"{"port":{"stream":1,"_1":{"shut":{"problem":"lost"}}}}"#)
    );
}
