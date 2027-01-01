//! Names and words that other programs look for, and what is never printed.

use aere_wire::{
    AnsweredTopic, ArtifactCard, Card, CardKind, Chat, ChatState, Choice, Entry, Event, Greeting,
    Id, KitDrawing, KitGroup, MAX_ADDRESSES, OLDEST_VERSION, PLAN_KIND, PORTS, PlanStep,
    PluginChange, Presses, Projects, Question, Request, SENT_SCHEME, SKIP, START_ALL, SignIn,
    SignInAsk, SignInPage, SignInStep, Step, Thread, VERSION, files_only, read, start,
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

/// As `RemoteDesign.swift` writes what the person does on a design's canvas, a document or slides.
#[test]
fn phone_design_edits_and_comments_are_read_and_written() {
    let (id, press) = ("AB12CD34-0000-4000-8000-00000000000B", "p24");
    let part = || {
        json!({"name": "Button on Home", "frame": "f1", "frameName": "Home", "file": "home.html",
            "kind": "Button", "words": "Pay", "selector": "a.cta", "at": [0.5, 0.5], "on": [0.1, 0.2]})
    };
    let edits = [
        json!({"design": {"_0": {"change": {"_0": {"id": id, "design": "{}",
            "files": {"home.html": "<p>1</p>"}, "gone": ["old.html"], "steps": 2, "base": "{}", "on": "abc"}}}}}),
        json!({"design": {"_0": {"say": {"_0": "Make it red", "about": part()}}}}),
        json!({"design": {"_0": {"say": {"_0": "Another page"}}}}),
        json!({"design": {"_0": {"comment": {"_0": "Bigger", "_1": part()}}}}),
        json!({"design": {"_0": {"sendComment": {"_0": id}}}}),
        json!({"design": {"_0": {"resolveComment": {"_0": id}}}}),
        json!({"design": {"_0": {"build": {"frames": ["home.html"], "version": 1, "agent": "claude"}}}}),
    ];
    for edit in edits {
        let said =
            json!({"artifactEdit": {"id": press, "project": id, "artifact": id, "_3": edit}});
        let request: Request = serde_json::from_value(said.clone()).unwrap();
        assert_eq!(request.press(), Some(press));
        assert!(request.is_within_limits());
        assert_eq!(serde_json::to_value(&request).unwrap(), said);
    }

    // More than a phone may send is refused before it reaches the engine.
    let huge = "a".repeat(5 * 1024 * 1024 + 1);
    let said = json!({"artifactEdit": {"id": press, "project": id, "artifact": id,
        "_3": {"design": {"_0": {"change": {"_0": {"id": id, "design": huge, "files": {}, "gone": [], "steps": 1, "on": ""}}}}}}});
    let request: Request = serde_json::from_value(said).unwrap();
    assert!(!request.is_within_limits());
    let long_on = json!({"artifactEdit": {"id": press, "project": id, "artifact": id,
        "_3": {"design": {"_0": {"change": {"_0": {"id": id, "design": "{}", "files": {}, "gone": [], "steps": 1, "on": "x".repeat(129)}}}}}}});
    let request: Request = serde_json::from_value(long_on).unwrap();
    assert!(!request.is_within_limits());

    // What the phone reads back: stamps, comments and what a doc is.
    let comment = json!({"id": id, "number": 1, "state": "sent", "text": "Bigger", "frame": "f1",
        "selector": "a.cta", "at": [0.5, 0.5], "on": [0.1, 0.2]});
    let events = [
        json!({"artifact": {"id": press, "_1": {"state": "here", "stamp": "abc", "change": id,
            "comments": [comment], "isWorking": false, "isTypedIn": true, "versions": [
                {"version": 2, "by": "you", "note": "", "made": 1_798_300_800.5, "view": "home.html",
                    "file": "home.html", "stamp": "abc"}]}}}),
        json!({"projects": {"_0": {"projects": [], "changesDesigns": true}}}),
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

/// As Swift writes them where `setsUpProjects` and `signIns` are said (`RemoteWire.swift`, `RemoteProjectSetup.swift` and
/// `RemoteSignIn.swift` of aere-browser at d86ccc6).
#[test]
fn a_projects_setup_and_a_sign_in_are_read_and_written() {
    let id = "AB12CD34-0000-4000-8000-00000000000B";
    let path = "/home/sam/code/app";
    let project = |change| json!({"project": {"id": "p1", "_1": change}});
    let sign_in = |ask| json!({"signIn": {"id": "p1", "run": id, "_2": ask}});
    let requests = [
        project(json!({"unarchive": {"project": id}})),
        project(json!({"icon": {"project": id, "_1": "stamp:moon:moss"}})),
        project(json!({"newCoordinator": {"project": id, "chat": id}})),
        project(json!({"folder": {"project": id, "path": path, "_2": {"add": {}}}})),
        project(json!({"folder": {"project": id, "path": path, "_2": {"remove": {}}}})),
        project(json!({"folder": {"project": id, "path": path, "_2": {"ownCopy": {"_0": true}}}})),
        project(json!({"part": {"project": id, "part": "tool.a", "_2": {"turn": {"on": false}}}})),
        project(json!({"part": {"project": id, "part": "skill.a", "_2": {"remove": {}}}})),
        project(json!({"disallow": {"project": id, "rule": "edit"}})),
        sign_in(json!({"start": {"agent": "claude"}})),
        sign_in(json!({"pick": {"_0": "openai"}})),
        sign_in(json!({"code": {"_0": "ABCD-1234"}})),
        sign_in(json!({"stop": {}})),
    ];
    for said in requests {
        let request: Request = serde_json::from_value(said.clone()).unwrap();
        assert_eq!(request.press(), Some("p1"));
        assert!(request.is_within_limits());
        assert_eq!(serde_json::to_value(&request).unwrap(), said);
    }

    let settings = json!({"instructions": "", "most": 20_000, "models": [],
        "folders": [{"path": path, "name": "app", "line": "~/code", "ownCopy": true}, {"path": "/x", "name": "x", "line": "/", "isMissing": true}],
        "parts": [{"id": "tool.a", "kind": "tool", "name": "A", "line": "14 tools", "isOn": true, "isProblem": true}],
        "allowed": [{"id": "edit", "name": "Edit files"}]});
    let step = |step| json!({"signIn": {"_0": {"run": id, "agent": "claude", "step": step}}});
    let archived = json!({"id": id, "name": "Shed", "icon": "stamp:moon:moss", "folderLine": "", "needsYou": 0, "threads": []});
    let offers = json!([{"agent": "claude", "name": "Claude Code", "endsAt": 1_798_300_800.5}, {"agent": "codex", "name": "Codex"}]);
    let events = [
        json!({"projectSettings": {"id": "p1", "_1": settings}}),
        json!({"projectSetup": {"project": id, "_1": settings}}),
        json!({"projects": {"_0": {"projects": [], "setsUpProjects": true, "archived": [archived], "signIns": offers}}}),
        json!({"alerts": {"_0": {"isPossible": false, "way": 2}}}),
        step(json!({"starting": {}})),
        step(json!({"choose": {"_0": [{"id": "openai", "name": "OpenAI"}]}})),
        step(
            json!({"page": {"_0": {"address": "https://claude.ai/x", "code": "A", "takesCode": true, "said": "No."}}}),
        ),
        step(json!({"checking": {}})),
        step(json!({"done": {}})),
        step(json!({"otherAccount": {"was": "sa\u{2026}@example.com", "now": "b@example.com"}})),
        step(json!({"failed": {"_0": "It took too long."}})),
    ];
    for said in events {
        let event: Event = serde_json::from_value(said.clone()).unwrap();
        assert_eq!(serde_json::to_value(&event).unwrap(), said);
    }
}

/// As Swift writes them where `pluginAgents` and `agentItems` are said (`RemotePlugins.swift`, `RemoteWire.swift` and
/// `RemoteProjectSetup.swift` of aere-browser).
#[test]
fn what_the_agents_have_is_read_and_written() {
    let id = "AB12CD34-0000-4000-8000-00000000000B";
    let change = |change| json!({"changePlugin": {"id": "p1", "agent": "claude", "item": "a", "_3": change}});
    let presses = [
        change(json!({"turn": {"on": false}})),
        change(json!({"update": {"to": "2"}})),
        change(json!({"update": {"to": "2", "knows": "Runs a script"}})),
        change(json!({"remove": {}})),
        json!({"project": {"id": "p1", "_1": {"agentItem": {"project": id, "item": "plugin/a", "on": false}}}}),
    ];
    for said in presses {
        let request: Request = serde_json::from_value(said.clone()).unwrap();
        assert_eq!(request.press(), Some("p1"));
        assert!(request.is_within_limits());
        assert_eq!(serde_json::to_value(&request).unwrap(), said);
    }
    for said in [
        json!({"plugins": {"agent": "claude"}}),
        json!({"plugins": {}}),
    ] {
        let request: Request = serde_json::from_value(said.clone()).unwrap();
        assert_eq!(request.press(), None);
        assert_eq!(serde_json::to_value(&request).unwrap(), said);
    }

    let picture = json!({"key": "k", "drawing": "letter"});
    let item = json!({"id": "a", "group": "plugin", "name": "A", "line": "Maps", "picture": picture, "isOn": true, "isProblem": true,
        "isBusy": true, "newer": "2", "needsSignIn": true, "removal": {"isToTrash": true, "others": ["Codex"]}});
    let plain = json!({"id": "b", "group": "helper", "name": "B", "line": "", "picture": {"drawing": "helper"}});
    let of_agents = json!({"id": "plugin/a", "group": "plugin", "name": "A", "picture": picture, "agents": ["claude", "codex"],
        "without": ["codex"], "isOn": true});
    let settings = json!({"instructions": "", "most": 20_000, "models": [], "agentItems": [of_agents], "isReadingAgentItems": true,
        "parts": [{"id": "tool.a", "kind": "tool", "name": "A", "line": "14 tools", "isOn": true, "picture": {"drawing": "plug"}}]});
    let events = [
        json!({"plugins": {"_0": {"agent": "claude", "items": [item, plain]}}}),
        json!({"plugins": {"_0": {"agent": "claude", "isLoading": true, "problem": "No.", "items": []}}}),
        json!({"kitPicture": {"key": "k", "_1": "AAr/", "isWhole": false}}),
        json!({"projectSetup": {"project": id, "_1": settings}}),
        json!({"projects": {"_0": {"projects": [], "pluginAgents": [{"kind": "claude", "name": "Claude Code"}]}}}),
    ];
    for said in events {
        let event: Event = serde_json::from_value(said.clone()).unwrap();
        assert_eq!(serde_json::to_value(&event).unwrap(), said);
    }
    // What a newer Aere names and this one doesn't know.
    let groups: Vec<KitGroup> = serde_json::from_value(json!(["skill", "theme"])).unwrap();
    assert_eq!(groups, [KitGroup::Skill, KitGroup::Plugin]);
    let drawings: Vec<KitDrawing> = serde_json::from_value(json!(["plug", "hat"])).unwrap();
    assert_eq!(drawings, [KitDrawing::Plug, KitDrawing::Letter]);
}

#[test]
fn an_update_is_asked_about_in_the_words_a_phone_knows() {
    assert_eq!(
        PluginChange::asks("Runs a script\nAlso starts npx"),
        "The new version does more by itself.\nRuns a script\nAlso starts npx"
    );
    let update = |to: usize, knows: usize| Request::ChangePlugin {
        id: "p1".into(),
        agent: "claude".into(),
        item: "a".into(),
        change: PluginChange::Update {
            to: "2".repeat(to),
            knows: Some("a".repeat(knows)),
        },
    };
    assert!(update(200, 100_000).is_within_limits());
    assert!(!update(201, 1).is_within_limits());
    assert!(!update(1, 100_001).is_within_limits());
}

#[test]
fn a_sign_ins_code_is_short_and_never_printed() {
    let asks = |code: String| {
        let ask = SignInAsk::Code { code };
        let (id, run) = ("p1".to_owned(), Id::new());
        Request::SignIn { id, run, ask }
    };
    assert!(asks("a".repeat(4_096)).is_within_limits());
    assert!(!asks("a".repeat(4_097)).is_within_limits());
    assert!(!asks("a\nb".into()).is_within_limits());

    let secret = "MY-CODE";
    let page = SignInPage {
        address: format!("https://claude.ai/{secret}"),
        code: Some(secret.into()),
        takes_code: false,
        said: Some(secret.into()),
    };
    let sign_in = SignIn {
        run: Id::NO_PROJECT,
        agent: "claude".into(),
        step: SignInStep::Page { page },
    };
    let code = asks(secret.into());
    let Request::SignIn { ask, .. } = &code else {
        unreachable!()
    };
    assert_eq!(format!("{code:?} {ask:?}"), "signIn p1 code");
    assert_eq!(format!("{sign_in:?}"), "claude: page");
}

#[test]
fn a_phone_hears_of_the_archive_only_when_it_changed() {
    let project = |name: &str| {
        let project = json!({"id": Id::NO_PROJECT, "name": name, "folderLine": "", "needsYou": 0, "threads": []});
        serde_json::from_value(project).unwrap()
    };
    let with = |names: &[&str]| Projects {
        archived: Some(names.iter().map(|name| project(name)).collect()),
        ..Projects::default()
    };
    let had = with(&["A"]);
    for (now, before, is_said) in [
        (&["A"][..], None, true),
        (&["A"], Some(&had), false),
        (&["A", "B"], Some(&had), true),
        (&[], Some(&had), true),
    ] {
        let mut said = with(now);
        said.leave_out_archived(before);
        assert_eq!(said.archived.is_some(), is_said, "{now:?}");
    }
}
