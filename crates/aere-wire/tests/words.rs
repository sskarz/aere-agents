//! Names and words that other programs look for, and what is never printed.

use aere_wire::{
    AnsweredTopic, ArtifactCard, Card, CardKind, Chat, ChatState, Choice, Entry, Event, Greeting,
    Id, MAX_ADDRESSES, OLDEST_VERSION, PLAN_KIND, PORTS, PlanStep, Presses, Projects, Question,
    Request, SENT_SCHEME, SKIP, START_ALL, Step, Thread, VERSION, files_only, read, start,
};
use serde_json::json;

fn card(kind: CardKind) -> Card {
    Card {
        id: Id::NO_PROJECT,
        kind,
    }
}

#[test]
fn what_is_said_on_the_line() {
    assert_eq!(
        (VERSION, OLDEST_VERSION, PORTS, MAX_ADDRESSES),
        (2, 1, 47_370..=47_373, 8)
    );
    assert_eq!(
        (START_ALL, start(0).as_str(), PLAN_KIND, SKIP, SENT_SCHEME),
        ("startAll", "start.0", "plan", "skip", "aere-file:")
    );
    assert_eq!((Step::NOW, Step::DONE), ("now", "done"));
    assert_eq!(Entry::THREAD_UPDATES, "Aere \u{B7} thread updates");
    assert_eq!(
        Entry::CARD_ANSWERS,
        "Aere \u{B7} answers on the question card"
    );
    assert_eq!(
        (files_only(1), files_only(2)),
        ("Take a look at this file.", "Take a look at these files.")
    );
    assert_eq!(
        "AB12CD34-0000-4000-8000-00000000000A"
            .parse::<Id>()
            .unwrap()
            .to_string(),
        "AB12CD34-0000-4000-8000-00000000000A"
    );
}

/// The Mac's own type wants every one of these keys (`AgentPaneCard` in aere-browser).
#[test]
fn the_mac_reads_a_plan_and_an_artifact() {
    let step = |title: &str, started: Option<&str>| PlanStep {
        agent: "claude".into(),
        title: title.into(),
        task: "do it".into(),
        started: started.map(Into::into),
    };
    let plan = card(CardKind::Plan {
        items: vec![step("A", Some("t3")), step("B", None)],
    });
    let items = json!([
        {"agent": "claude", "title": "A", "task": "do it", "started": "t3"},
        {"agent": "claude", "title": "B", "task": "do it"},
    ]);
    assert_eq!(
        serde_json::to_value(&plan).unwrap(),
        json!({"id": Id::NO_PROJECT, "kind": {"plan": {"items": items}}})
    );
    assert_eq!(plan.words(), "Plan: A, B");

    let made = |state: &str| {
        card(CardKind::Artifact {
            artifact: ArtifactCard {
                state: state.into(),
                artifact: None,
                handle: "a4".into(),
                title: "Page".into(),
                kind: None,
                version: 1,
                by: "t3".into(),
                note: "Too big.".into(),
                is_from_thread: true,
                is_storage_full: false,
            },
        })
    };
    let artifact = json!({"state": "saved", "handle": "a4", "title": "Page", "version": 1, "by": "t3", "note": "Too big.",
        "isFromThread": true, "isStorageFull": false});
    let saved = made("saved");
    assert_eq!(
        serde_json::to_value(&saved).unwrap()["kind"],
        json!({"artifact": {"_0": artifact}})
    );
    assert_eq!(
        ["making", "saved", "updated", "refused", "new"].map(|state| made(state).words()),
        [
            "Making Page",
            "Made Page",
            "Updated Page",
            "Couldn\u{2019}t save Page. Too big.",
            "Page"
        ]
    );
    for card in [plan, saved] {
        assert_eq!(Card::read(&card.entry(2)), Some(card));
    }
}

/// What an agent changed about its project, as `AgentPaneCard` in aere-browser says it.
#[test]
fn the_mac_reads_what_an_agent_changed() {
    let (project, record) = (Id::new(), Id::new());
    let made = |record: Option<Id>, state: &str| {
        card(CardKind::ProjectChange {
            project,
            record,
            words: "Parcels added to Shop".into(),
            state: state.into(),
        })
    };
    let done = made(Some(record), "done");
    let inside = json!({"project": project, "record": record, "words": "Parcels added to Shop", "state": "done"});
    assert_eq!(
        serde_json::to_value(&done).unwrap()["kind"],
        json!({ "projectChange": inside })
    );
    assert_eq!(done.words(), "Parcels added to Shop");
    let working = made(None, "working");
    let kind = serde_json::to_value(&working).unwrap()["kind"].take();
    assert_eq!(kind["projectChange"].get("record"), None);
    for card in [done, working] {
        assert_eq!(Card::read(&card.entry(2)), Some(card));
    }
}

#[test]
fn cards_of_older_apps_are_read() {
    for (kind, words) in [
        (
            json!({"threadStarted": {"thread": Id::NO_PROJECT, "label": "", "title": "x"}}),
            "Started a thread \u{B7} x",
        ),
        (
            json!({"plan": {"items": [{"title": "A", "task": "do"}]}}),
            "Plan: A",
        ),
        (
            json!({"answered": {"agent": "Codex", "answers": [{"topic": "Key", "words": [], "isSkipped": false}]}}),
            "Key: Answered (not shown)",
        ),
    ] {
        let mut entry = Entry::new(1, "card", "");
        entry.card = Some(json!({"id": Id::NO_PROJECT, "kind": kind}).to_string());
        assert_eq!(Card::read(&entry).unwrap().words(), words);
    }
}

#[test]
fn a_question_starts_as_one_of_one() {
    let choice = Choice {
        label: "a".into(),
        detail: None,
    };
    let (open, mut many) = (
        Question::new("?", vec![]),
        Question::new("?", vec![choice; 9]),
    );
    assert_eq!(
        (open.allows_other, many.allows_other, many.options.len()),
        (true, false, 8)
    );
    assert_eq!((many.position_index, many.position_count), (0, 1));
    assert!(!many.hides_answer());
    many.source = Some("a server".into());
    assert!(many.hides_answer());
}

#[test]
fn what_acts_is_a_press() {
    let quiet = [
        "watch",
        "unwatch",
        "seen",
        "folders",
        "projectSettings",
        "media",
        "artifact",
        "file",
        "usage",
        "notes",
        "note",
        "settings",
        "changeKey",
        "port",
        "offersBrowser",
        "browseWaits",
        "browsed",
        "mutual",
        "forgetMe",
        "askAgain",
        "ping",
    ];
    for text in include_str!("../../../recorded/requests.jsonl").lines() {
        let value: serde_json::Value = serde_json::from_str(text).unwrap();
        let (name, inside) = value.as_object().unwrap().iter().next().unwrap();
        let press = if quiet.contains(&name.as_str()) {
            None
        } else {
            inside["id"].as_str()
        };
        assert_eq!(
            read::<Request>(text.as_bytes()).unwrap().press(),
            press,
            "{text}"
        );
    }
}

/// As the app writes them since it lists what agents made. There is no recording of these: they follow `RemoteWire.swift`,
/// `RemoteArtifact.swift` and `RemoteNotes.swift` of aere-browser at 1b8eca89.
#[test]
fn lists_of_artifacts_and_notes_are_read_and_written() {
    let (id, press) = ("AB12CD34-0000-4000-8000-00000000000B", "p24");
    let edits = [
        json!({"rename": {"_0": "Prices"}}),
        json!({"delete": {}}),
        json!({"makeLatest": {"version": 2}}),
        json!({"duplicate": {"as": id}}),
    ];
    for edit in edits {
        let said =
            json!({"artifactEdit": {"id": press, "project": id, "artifact": id, "_3": edit}});
        let request: Request = serde_json::from_value(said.clone()).unwrap();
        assert_eq!(request.press(), Some(press));
        assert!(request.is_within_limits());
        assert_eq!(serde_json::to_value(&request).unwrap(), said);
    }
    let long = json!({"artifactEdit": {"id": "p".repeat(101), "project": id, "artifact": id, "_3": {"delete": {}}}});
    let long: Request = serde_json::from_value(long).unwrap();
    assert!(!long.has_short_id() && !long.is_within_limits());

    let events = [
        json!({"artifacts": {"project": id, "_1": [{"id": id, "number": 4, "title": "Prices", "kind": "page", "version": 2, "by": "t3",
            "chat": id, "changed": 1_798_300_800.25, "picture": 0}]}}),
        json!({"artifact": {"id": press, "_1": {"state": "here", "title": "Prices", "versions": [
            {"version": 2, "by": "you", "note": "", "made": 1_798_300_800.5, "view": ".aere-view.html", "file": "doc.md"}]}}}),
        json!({"notes": {"_0": {"isOn": true, "groups": [], "projects": [{"id": id, "notes": [
            {"file": "a.md", "name": "A", "line": "", "by": "Your rule", "isRule": true}]}]}}}),
        json!({"projects": {"_0": {"projects": [], "showsArtifacts": true, "listsArtifacts": true, "keepsNotes": true}}}),
    ];
    for said in events {
        let event: Event = serde_json::from_value(said.clone()).unwrap();
        assert_eq!(serde_json::to_value(&event).unwrap(), said);
    }
}

#[test]
fn presses_are_kept_for_five_hundred() {
    let mut presses = Presses::default();
    (0..501).for_each(|n| presses.note(&n.to_string(), None));
    assert_eq!(
        (presses.answer("0"), presses.answer("1")),
        (None, Some(None))
    );
    let mut one = Presses::keeping(0);
    one.note("a", None);
    assert_eq!(one.answer("a"), Some(None));
}

#[test]
fn a_phone_gets_all_chats_when_the_list_is_another() {
    let row = |title: &str| -> Thread {
        let id = Id::new();
        serde_json::from_value(json!({"id": id, "title": title, "agent": "a", "agentName": "A", "group": "idle", "line": ""}))
            .unwrap()
    };
    let (a, b, c) = (row("A"), row("B"), row("C"));
    let known = [a.clone(), b.clone()];
    for (now, whole) in [
        (vec![a.clone(), c.clone()], true),
        (vec![a.clone()], true),
        (vec![a.clone(), b.clone(), c], true),
        (vec![a, b], false),
    ] {
        let mut said = Projects {
            chats: Some(now.clone()),
            ..Projects::default()
        };
        said.leave_out_chats(Some(&known));
        assert_eq!(
            (said.chats.is_some(), said.changed_chats.is_some()),
            (whole, false)
        );
        assert_eq!(said.chats_after(Some(&known)), Some(now));
    }
}

#[test]
fn what_people_say_is_never_printed() {
    let secret = "MY-PASSWORD";
    let request = Request::Answer {
        id: "p1".into(),
        chat: Id::NO_PROJECT,
        request: "r".into(),
        option: None,
        words: Some(vec![secret.into()]),
    };
    assert_eq!(format!("{request:?}"), "answer p1");
    let proof = Greeting::Prove {
        signature: secret.into(),
        nonce: secret.into(),
    };
    assert_eq!(format!("{proof:?}"), "prove");

    let mut question = Question::new("Your key?", vec![]);
    question.is_secret = true;
    question.earlier_answer = Some(vec![secret.into()]);
    let card = card(CardKind::Question {
        thread: Id::NO_PROJECT,
        thread_title: "T".into(),
        request: "r".into(),
        question,
        answer: Some(secret.into()),
    });
    assert_eq!(card.words(), "T asks: Your key? \u{B7} Answered");
    let mut entry = card.entry(1);
    entry.text = secret.into();
    let chat = Chat {
        id: Id::NO_PROJECT,
        project: Id::NO_PROJECT,
        stream: String::new(),
        revision: 1,
        state: ChatState {
            title: secret.into(),
            waiting: vec![secret.into()],
            ..ChatState::default()
        },
        entries: vec![entry],
        is_cut: false,
        hidden: None,
        sizes: None,
    };
    let answered = CardKind::Answered {
        agent: "Codex".into(),
        answers: vec![AnsweredTopic {
            topic: "Key".into(),
            words: vec![secret.into()],
            is_skipped: false,
        }],
    };
    let step = Step {
        text: secret.into(),
        state: None,
    };
    for shown in [
        format!("{card:?} {:?}", card.kind),
        format!("{chat:?}"),
        format!("{answered:?} {step:?}"),
    ] {
        assert!(!shown.contains(secret), "{shown}");
    }
}

/// As Swift writes and reads it.
#[test]
fn what_a_chat_used_has_the_names_the_phone_reads() {
    let said = r#"{"agent":"codex","chat":"AB12CD34-0000-4000-8000-000000000001","limits":[],"reply":{"total":100,"cacheRead":60,"cacheWrite":1,"newInput":19,"answer":15,"thinking":5,"models":[{"name":"m","total":100}]},"whole":{"total":7,"input":3},"spent":"$0.06","atRates":"$0.07","days":[{"date":"2026-12-25","tokens":9}]}"#;
    let usage: aere_wire::Usage = read(said.as_bytes()).unwrap();
    let reply = usage.reply.as_ref().unwrap();
    assert_eq!((reply.cache_read, reply.input), (Some(60), None));
    assert_eq!(serde_json::to_string(&usage).unwrap(), said);
    // A machine from before this.
    let old: aere_wire::Usage = read(br#"{"agent":"codex","limits":[]}"#).unwrap();
    assert_eq!((old.reply, old.days), (None, None));
}
