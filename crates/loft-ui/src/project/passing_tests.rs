// Changed for Aere Agents: new here.
use super::*;
use aere_inbox::{AwayPart, Standing};
use serde_json::{Value, json};

fn item(ordinal: usize, body: Value) -> Item {
    serde_json::from_value(json!({
        "id": format!("i{ordinal}"), "thread_id": "chat", "turn_id": null, "ordinal": ordinal, "status": "completed", "body": body,
        "updated_at_ms": 0,
    }))
    .unwrap()
}

/// A line each: "report t3", "ended t3 Failed", "asked t3", "wrote 3", "news 3 4", "news+ 3" (its answer is folded), "says …", "steps".
fn chat(lines: &[&str]) -> Vec<Item> {
    let body = |line: &str| {
        let mut words = line.split(' ');
        let kind = words.next().unwrap();
        let rest: Vec<&str> = words.collect();
        let name = |label: &str| format!("{label} \u{b7} The bed of {label}");
        let card = |kind: Value| json!({"kind": "card", "card": {"id": "x", "kind": kind}, "words": "A card."});
        let said = |text: String, from: Value| json!({"kind": "user_message", "text": text, "attachments": [], "from": from});
        match kind {
            "started" => card(
                json!({"threadStarted": {"thread": rest[0], "label": rest[0], "title": "The bed"}}),
            ),
            "report" => {
                card(json!({"report": {"thread": rest[0], "from": name(rest[0]), "text": "Done."}}))
            }
            "ended" => card(
                json!({"ended": {"thread": rest[0], "from": name(rest[0]), "text": "Why", "how": rest[1]}}),
            ),
            "asked" => card(
                json!({"asked": {"thread": rest[0], "name": name(rest[0]), "text": "Which red?"}}),
            ),
            "gone" => json!({"kind": "card", "card": {}, "words": ""}),
            "wrote" => said(
                "Which red?".into(),
                json!({"who": "thread", "number": rest[0].parse::<u32>().unwrap()}),
            ),
            "news" | "news+" => {
                let lines = rest
                    .iter()
                    .map(|n| format!("- t{n} (Codex) finished. Outcome: \u{201c}Done\u{201d}\n"));
                said(
                    lines.collect(),
                    json!({"who": "updates", "folds_answer": kind == "news+"}),
                )
            }
            "person" => said("Go on".into(), Value::Null),
            "coordinator" => said("Your brief".into(), json!({"who": "coordinator"})),
            "forwarded" => said("Plant tulips".into(), json!({"who": "forwarded"})),
            "told" => card(json!({"reportedBack": {"at": 1.0}})),
            "steps" => {
                json!({"kind": "tool_call", "tool": "Bash", "tool_kind": "command", "title": "Looks", "input": {}, "output": "",
                "is_error": false})
            }
            _ => json!({"kind": "assistant_message", "text": line}),
        }
    };
    let items = lines.iter().enumerate();
    items.map(|(ix, line)| item(ix, body(line))).collect()
}

/// The lines with what each says something of, in their order.
fn lines(all: &Lines) -> Vec<(usize, Vec<usize>)> {
    let mut lines: Vec<_> = all
        .lines
        .iter()
        .map(|(at, ixs)| (*at, ixs.clone()))
        .collect();
    lines.sort();
    lines
}

#[test]
fn notes_that_say_the_same_share_a_line() {
    let of = |said: &[&str]| lines(&Lines::passed(&chat(said)));
    // What its agent does in between doesn't part them, what it says does.
    let said = ["started t1", "steps", "started t2", "gone", "started t3"];
    assert_eq!(of(&said), [(0, vec![0, 2, 4])]);
    let said = ["report t1", "Good.", "report t2"];
    assert_eq!(of(&said), [(0, vec![0]), (2, vec![2])]);
    let said = ["report t1", "person", "report t2"];
    assert_eq!(of(&said), [(0, vec![0]), (2, vec![2])]);
    // The later word of a thread counts.
    let said = ["report t1", "report t2", "report t1"];
    assert_eq!(of(&said), [(0, vec![2, 1])]);
    // How one ended is a kind of its own, and out is another way than in.
    let said = [
        "ended t1 Failed",
        "report t2",
        "ended t3 Failed",
        "ended t4 Stuck",
    ];
    assert_eq!(of(&said), [(0, vec![0, 2]), (1, vec![1]), (3, vec![3])]);
    let said = ["report t1", "started t2", "report t3"];
    assert_eq!(of(&said), [(0, vec![0]), (1, vec![1]), (2, vec![2])]);
}

#[test]
fn no_words_of_a_note_go_missing() {
    let of = |said: &[&str]| lines(&Lines::passed(&chat(said)));
    assert_eq!(of(&["wrote 1", "wrote 2"]), [(0, vec![0]), (1, vec![1])]);
    let said = ["asked t1", "asked t2", "asked t1"];
    assert_eq!(of(&said), [(0, vec![0, 1]), (2, vec![2])]);
}

#[test]
fn a_turn_about_news_says_whose_until_it_writes() {
    let turn = TurnId("now".into());
    let of = |said: &[&str]| {
        let mut items = chat(said);
        // What came before belongs to another turn.
        items[1..]
            .iter_mut()
            .for_each(|item| item.turn_id = Some(turn.clone()));
        items[0].turn_id = Some(TurnId("before".into()));
        reading(&items, &turn)
    };
    let says = |words: &str| Some(words.to_owned());
    assert_eq!(of(&["person", "news 2"]), says("Reading what t2 found"));
    let said = ["Hello.", "news 2 3", "steps"];
    assert_eq!(of(&said), says("Reading what t2 and t3 found"));
    assert_eq!(
        of(&["person", "news 2 3 4"]),
        says("Reading what 3 threads found")
    );
    // It wrote about it; an answer that is folded away doesn't show.
    assert_eq!(of(&["person", "news 2", "steps", "Good."]), None);
    assert_eq!(
        of(&["person", "news+ 2", "Good."]),
        says("Reading what t2 found")
    );
    // What comes in while it reads changes nothing, a turn about something else is none.
    let said = ["person", "news 2", "person"];
    assert_eq!(of(&said), says("Reading what t2 found"));
    assert_eq!(of(&["person", "news+ 2", "person", "Good."]), None);
    assert_eq!(of(&["news 2", "person", "news 3"]), None);
    assert_eq!(of(&["news 2", "steps"]), None);
}

#[test]
fn news_that_the_lines_above_tell_isnt_told_again() {
    let of = |said: &[&str]| {
        let all = Lines::passed(&chat(said));
        let mut hidden: Vec<_> = all.hidden.iter().map(|(at, by)| (*at, *by)).collect();
        hidden.sort();
        (hidden, all.folds.into_iter().collect::<Vec<_>>())
    };
    // (What is folded into it is at the line that says it.)
    let said = [
        "report t1",
        "ended t2 Failed",
        "news+ 2 1",
        "One more.",
        "report t3",
    ];
    assert_eq!(of(&said), (vec![(2, Some(0))], vec![(0, 2)]));
    assert_eq!(of(&["report t1", "news 1 2"]), (vec![], vec![]));
    assert_eq!(of(&["started t1", "news 1"]), (vec![], vec![]));
    assert_eq!(of(&["person", "news+ 1"]), (vec![], vec![(1, 1)]));
    // The next report is about the next turn.
    let said = ["report t1", "news 1", "report t2"];
    let all = Lines::passed(&chat(&said));
    assert_eq!(lines(&all), [(0, vec![0]), (2, vec![2])]);
}

#[test]
fn a_thread_shows_only_how_it_began_and_what_it_told() {
    let of = |said: &[&str], is_cut| {
        let all = Lines::in_a_thread(&chat(said), is_cut);
        let mut hidden: Vec<_> = all.hidden.keys().copied().collect();
        hidden.sort();
        (
            all.starts,
            hidden,
            lines(&all)
                .into_iter()
                .map(|(at, _)| at)
                .collect::<Vec<_>>(),
        )
    };
    let said = [
        "coordinator",
        "Good.",
        "coordinator",
        "wrote 2",
        "told",
        "report t1",
    ];
    assert_eq!(of(&said, false), (Some(0), vec![2, 3], vec![4]));
    // Nobody knows yet how it began.
    assert_eq!(of(&said, true), (None, vec![0, 2, 3], vec![4]));
    assert_eq!(
        of(&["forwarded", "coordinator"], false),
        (None, vec![1], vec![])
    );
    assert_eq!(
        of(&["person", "coordinator"], false),
        (None, vec![1], vec![])
    );
}

fn line(kind: Kind, how: &str, names: &[(&str, &str, &str)]) -> Line {
    let thread = |(label, title, words): &(&str, &str, &str)| Named {
        label: Some(label.to_string()).filter(|l| !l.is_empty()),
        title: title.to_string(),
        words: words.to_string(),
        opens: None,
    };
    let threads = names.iter().map(thread).collect();
    Line {
        kind,
        how: how.into(),
        threads,
        at: Some("2:31 PM".into()),
    }
}

#[test]
fn a_line_says_who_and_what() {
    let one = [("t3", "The bed", "Which\nred?")];
    let two = [("t3", "The bed", "A"), ("t4", "The pond", "B")];
    let of = |kind, how: &str, names: &[(&str, &str, &str)]| line(kind, how, names).says();
    assert_eq!(
        of(Kind::Started, "", &two),
        "Started t3 · The bed and t4 · The pond"
    );
    assert_eq!(of(Kind::Asked, "", &one), "Asked t3 · The bed: Which red?");
    assert_eq!(
        of(Kind::Asked, "", &[("", "Site", "Hm?")]),
        "Wrote to Site: Hm?"
    );
    assert_eq!(
        of(Kind::Forwarded, "", &one),
        "Forwarded your message to t3 · The bed"
    );
    assert_eq!(
        of(Kind::Reported, "", &two),
        "t3 · The bed and t4 · The pond reported back"
    );
    assert_eq!(of(Kind::Wrote, "", &one), "t3 · The bed: Which red?");
    assert_eq!(
        of(Kind::Ended, "Finished", &one),
        "t3 · The bed finished without a report"
    );
    assert_eq!(
        of(Kind::Ended, "Failed", &one),
        "t3 · The bed failed: Which red?"
    );
    assert_eq!(
        of(Kind::Ended, "Failed", &two),
        "t3 · The bed and t4 · The pond failed"
    );
    assert_eq!(
        of(Kind::Ended, "Stuck", &one),
        "t3 · The bed is stuck: Which red?"
    );
    assert_eq!(
        of(Kind::Ended, "Plan declined", &one),
        "t3 · The bed waits for you: you declined its plan"
    );
    assert_eq!(of(Kind::CaughtUp, "", &[]), "Caught up on its threads");
    assert_eq!(of(Kind::CaughtUp, "", &[("t3", "", "")]), "Caught up on t3");
    assert_eq!(
        of(Kind::Told, "", &[]),
        "Reported back to the coordinator · 2:31 PM"
    );
    // On the screen the pen's hook says which way it went.
    let around = line(Kind::Reported, "", &one).around();
    assert_eq!(around, ("", String::new()));
}

#[test]
fn an_agents_names_and_times_are_only_read() {
    assert_eq!(read_name("t3 · The · bed"), (Some(3), "The · bed"));
    assert_eq!(read_name("tulips · red"), (None, "tulips · red"));
    let news = "- t3 (Codex) finished.\n- tulips\n- t99999999999 x\n- t3 made a4\nt5 waits";
    assert_eq!(named_in(news), [3]);
    for at in [f64::NAN, -1., f64::INFINITY, 1e18] {
        assert_eq!(time_of(at), None);
    }
    // (In whatever time zone this runs.)
    let start = chrono::DateTime::from_timestamp(978_307_200, 0).unwrap();
    let start = start.with_timezone(&chrono::Local);
    assert_eq!(time_of(0.5), Some(start.format("%-I:%M %p").to_string()));
}

#[test]
fn as_many_are_named_as_fit() {
    let room = |room: usize| move |count: usize| count * 10 <= room;
    assert_eq!(most_that_fit(5, room(30)), 3);
    assert_eq!(most_that_fit(5, room(29)), 2);
    assert_eq!(most_that_fit(5, room(0)), 1);
    assert_eq!(most_that_fit(20, room(1_000)), MOST_NAMED);
    assert_eq!(most_that_fit(2, room(1_000)), 2);
}

#[test]
fn who_started_a_thread_is_said() {
    let role = |by| {
        let role = serde_json::json!({"kind": "thread", "number": 1, "started_by": by});
        serde_json::from_value(role).unwrap()
    };
    let says = |by| start_words(Some(&role(by)));
    assert_eq!(says("coordinator"), "Started by the coordinator");
    assert_eq!(says("plan"), "Started from the coordinator\u{2019}s plan");
}

#[test]
fn spaces_at_the_ends_stay() {
    assert_eq!(unbroken(" and "), "\u{a0}and\u{a0}");
    assert_eq!(unbroken(": a b"), ": a b");
    assert_eq!(unbroken(" failed: a a"), "\u{a0}failed: a a");
}

#[test]
fn words_of_the_away_line_open_their_thread() {
    let part = |n: u8, title: &str| AwayPart {
        thread: aere_wire::Id::from(uuid::Uuid::from_bytes([n; 16])),
        label: format!("t{n}"),
        title: title.into(),
        phrase: None,
        standing: Standing::Finished,
    };
    let away = AwayLine::new(
        vec![part(1, "One"), part(2, "T\nwo"), part(3, "Three")],
        "1 h".into(),
    );
    let (text, bold, links) = laid_out(&away, &ThreadId::new(), 2);
    assert_eq!(text, "Finished: One and T wo. +1 more");
    assert_eq!(&text[bold[0].clone()], "Finished:");
    let words = links
        .iter()
        .map(|(at, id)| (&text[at.clone()], id.is_some()));
    let words = words.collect::<Vec<_>>();
    assert_eq!(words, [("One", true), ("T wo", true), ("+1 more", false)]);
}

#[test]
fn folded_away_pill_counts_updates_and_attention_states() {
    let part = |n: u8, standing: Standing| AwayPart {
        thread: aere_wire::Id::from(uuid::Uuid::from_bytes([n; 16])),
        label: format!("t{n}"),
        title: format!("Task {n}"),
        phrase: None,
        standing,
    };
    let single = AwayLine::new(vec![part(1, Standing::Finished)], "12 min".into());
    assert_eq!(
        away_pill_label(&single),
        "1 update while away \u{b7} 12 min"
    );
    assert_eq!(away_needs_count(&single), 0);

    let mixed = AwayLine::new(
        vec![
            part(1, Standing::Waiting),
            part(2, Standing::Failed),
            part(3, Standing::Finished),
            part(4, Standing::Working),
        ],
        "2 h".into(),
    );
    assert_eq!(away_pill_label(&mixed), "4 updates while away \u{b7} 2 h");
    assert_eq!(away_needs_count(&mixed), 2);
    assert_eq!(away_standing_label(Standing::Waiting), "Waiting for you");
    assert_eq!(away_standing_label(Standing::Failed), "Problem");
    assert_eq!(away_standing_label(Standing::Finished), "Finished");
    assert_eq!(away_standing_label(Standing::Reported), "Reported");
    assert_eq!(away_standing_label(Standing::Paused), "Paused");
    assert_eq!(away_standing_label(Standing::Working), "Working");
}
