// Changed for Aere Agents: new here.
use super::*;

fn w(words: &str) -> Part {
    Part::Words(words.into())
}

#[test]
fn a_text_is_told_a_paragraph_at_a_time_without_its_marks() {
    let text = "# Done\n\nIt *works* with `ls -l` now, see [the page](https://example.com/a).\n\n\
        - one\n- [x] two\n- [ ] three\n\n3. four\n4. five\n\n```sh\nls\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n---\n\n> said";
    let link = Part::Link("the page".into(), "https://example.com/a".into());
    let expected = [
        Part::Heading(1, "Done".into()),
        w("It works with ls -l now, see the page."),
        link,
        w("\u{2022} one"),
        w("Done: two"),
        w("To do: three"),
        w("3. four"),
        w("4. five"),
        w("Code: ls"),
        w("a, b"),
        w("1, 2"),
        w("said"),
    ];
    assert_eq!(parts(text), expected);
}

#[test]
fn a_link_without_words_is_called_by_its_address() {
    let link = |name: &str, url: &str| Part::Link(name.into(), url.into());
    assert_eq!(
        parts("[](https://example.com)"),
        [link("https://example.com", "https://example.com")]
    );
}

#[test]
fn what_an_agent_writes_is_told_up_to_a_bound() {
    let many = "a\n\n".repeat(MOST_PARTS * 3);
    // (And a last one that says so: what is left out may be what matters.)
    let is_cut = |text: &str| {
        let parts = parts(text);
        assert_eq!(parts.len(), MOST_PARTS + 1);
        assert_eq!(parts[MOST_PARTS], w(NOT_ALL));
    };
    is_cut(&many);
    assert_eq!(parts(&"a\n\n".repeat(MOST_PARTS)).len(), MOST_PARTS);
    let points = "- a\n".repeat(MOST_PARTS * 3);
    is_cut(&points);
    let links = "[a](b) ".repeat(MOST_PARTS * 3);
    is_cut(&links);
    let Some(Part::Words(long)) = parts(&"b".repeat(MOST_LETTERS * 2)).pop() else {
        panic!("no words")
    };
    assert!(long.ends_with(NOT_ALL) && long.chars().count() < MOST_LETTERS + 50);
    // All together too.
    let much = parts(&format!("{}\n\n", "c".repeat(9_000)).repeat(100));
    assert!(much.len() < 15 && much.last() == Some(&w(NOT_ALL)));
    // A deep one is told as it is written, and ends.
    let deep = ">".repeat(5_000);
    assert_eq!(parts(&deep), [w(&deep)]);
    parts(&"[".repeat(5_000));
    parts(&"- ".repeat(5_000));
}

#[test]
fn a_control_is_called_what_stands_beside_the_pointer_without_its_keys() {
    assert_eq!(called("Stop (esc)"), "Stop");
    assert_eq!(called("Copy"), "Copy");
}

fn chat(turns: serde_json::Value, items: serde_json::Value) -> loft_client::model::ThreadModel {
    let thread = serde_json::json!({
        "id": "chat", "project_id": "p", "title": "Chat", "harness": "codex", "model": null,
        "interaction_mode": "ask", "cwd": "/", "status": "idle", "created_at_ms": 0, "updated_at_ms": 0,
    });
    let of = |value: &serde_json::Value| serde_json::from_value(value.clone()).unwrap();
    loft_client::model::ThreadModel::from_snapshot(loft_protocol::Snapshot::Thread {
        seq: 1,
        thread: serde_json::from_value(thread).unwrap(),
        turns: turns.as_array().unwrap().iter().map(of).collect(),
        items: (items.as_array().unwrap().iter())
            .map(|item| serde_json::from_value(item.clone()).unwrap())
            .collect(),
        requests: vec![],
        queue: vec![],
        older: false,
        outline: vec![],
    })
    .unwrap()
}

/// A chat with one turn in this state, and what the agent said in it.
fn after(status: &str, said: &str) -> loft_client::model::ThreadModel {
    let turn = serde_json::json!([{
        "id": "t", "thread_id": "chat", "ordinal": 0, "status": status, "started_at_ms": 1_000, "ended_at_ms": null,
    }]);
    let item = |n: usize, body: serde_json::Value| {
        serde_json::json!({
            "id": format!("i{n}"), "thread_id": "chat", "turn_id": "t", "ordinal": n, "status": "completed", "body": body,
            "updated_at_ms": 0,
        })
    };
    let ask = serde_json::json!({"kind": "user_message", "text": "Do it"});
    let answer = serde_json::json!({"kind": "assistant_message", "text": said});
    chat(turn, serde_json::json!([item(0, ask), item(1, answer)]))
}

#[test]
fn an_answer_is_said_once_the_agent_is_done_and_not_while_it_writes() {
    let mut news = News::default();
    // What stood there before isn't news.
    assert_eq!(news.of(&after("completed", "Old")), "");
    assert_eq!(news.of(&after("running", "It")), "");
    assert_eq!(news.of(&after("running", "It works")), "");
    let done = after(
        "completed",
        "It **works**.\n\nSee [it](https://example.com).",
    );
    assert_eq!(news.of(&done), "Codex: It works.\nSee it.");
    // (The same words again: a reader says only what changed.)
    assert_eq!(news.of(&done), "Codex: It works.\nSee it.");
    // The next one with the same words is said too: they were gone in between.
    assert_eq!(news.of(&after("running", "")), "");
    assert_eq!(news.of(&after("interrupted", "It")), "Codex stopped");
    assert_eq!(news.of(&after("running", "")), "");
    assert_eq!(news.of(&after("failed", "It")), "Codex failed");
    assert_eq!(news.of(&after("running", "")), "");
    assert_eq!(news.of(&after("completed", "")), "Codex is done");
}

#[test]
fn of_a_long_answer_the_beginning_is_said() {
    let mut news = News::default();
    news.of(&after("running", ""));
    let said = news.of(&after("completed", &"a".repeat(SAID * 2)));
    assert_eq!(said.chars().count(), "Codex: ".len() + SAID + 1);
    assert!(said.ends_with('\u{2026}'));
}

#[test]
fn another_chat_is_said_when_it_comes_to_need_the_person() {
    let id = |title: &str| loft_protocol::ThreadId(title.to_owned());
    let waits = |titles: &[&str]| -> Vec<_> {
        let all = titles.iter().map(|title| (id(title), (*title).to_owned()));
        all.collect()
    };
    let needs = |title: &str| format!("Another chat needs you: {title}");
    let mut news = News::default();
    let (open, old, fix) = (id("Open"), id("Old"), id("Fix"));
    let mut says = |titles: &[&str], open| news.elsewhere(waits(titles), Some(open)).to_string();
    assert_eq!(says(&["Old"], &open), "");
    assert_eq!(says(&["Old", "Fix"], &open), needs("Fix"));
    assert_eq!(says(&["Old", "Fix"], &open), needs("Fix"));
    let more = ["Old", "Fix", "A", "B"];
    assert_eq!(says(&more, &open), "2 other chats need you");
    assert_eq!(says(&[], &open), "");
    assert_eq!(says(&["Fix"], &open), needs("Fix"));
    // Answered and asking again while another one waits: that is new.
    assert_eq!(says(&["Fix", "Old"], &open), needs("Old"));
    assert_eq!(says(&["Fix"], &open), "");
    assert_eq!(says(&["Fix", "Old"], &open), needs("Old"));
    // Somebody looks at it, and goes back: they know.
    assert_eq!(says(&["Fix", "Old"], &old), "");
    assert_eq!(says(&["Fix", "Old"], &open), "");
    // The open one asks for itself.
    assert_eq!(says(&["Fix", "Old", "Open"], &open), "");
    assert_eq!(says(&["Fix", "Old", "Open"], &fix), "");
}

/// A title is somebody's words: ours come first, and it can't go on for ever.
#[test]
fn a_chats_title_cant_pass_for_more_than_a_title() {
    let mut news = News::default();
    news.elsewhere(vec![], None);
    let title = format!("a\n{}", "b".repeat(5_000));
    let said = news.elsewhere(vec![(loft_protocol::ThreadId("a".into()), title)], None);
    assert!(said.starts_with("Another chat needs you: a") && !said.contains('\n'));
    assert!(said.chars().count() < 100, "{said}");
}

/// What waited in the queue begins in the same moment: the answer before it is said all the same.
#[test]
fn an_answer_is_said_also_when_the_next_turn_has_begun() {
    let mut news = News::default();
    news.of(&after("running", "It"));
    let mut both = after("completed", "It works");
    let mut next = after("running", "").turns.remove(0);
    next.id = loft_protocol::TurnId("next".into());
    both.turns.push(next);
    assert_eq!(news.of(&both), "Codex: It works");
    assert_eq!(news.of(&both), "");
}

#[test]
fn a_notice_is_told_once_by_one_window() {
    let [main, settings] = [1, 2].map(gpui_kit::WindowId::from);
    let mut noted = Noted {
        words: "Copied".into(),
        by: None,
    };
    assert_eq!(noted.is_told(settings, false), "");
    assert_eq!(noted.is_told(main, true), "Copied");
    assert_eq!(noted.is_told(main, true), "Copied");
    assert_eq!(noted.is_told(settings, true), "");
    // Another app is in front, and then ours again.
    assert_eq!(noted.is_told(main, false), "");
    assert_eq!(noted.is_told(main, true), "");
}

/// Every chain of calls that starts with a bare element and takes a click also says what it is. It reads the source, since GPUI keeps no list
/// of what listens: something drawn by hand without a name is nowhere in the tree a reader gets, so no walk through that finds it.
#[test]
fn what_is_drawn_by_hand_and_takes_a_click_has_a_name() {
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = vec![];
    let mut chains = 0;
    for (name, text) in source_files(&source) {
        for (line, is_named) in clicked(&text) {
            chains += 1;
            if !is_named {
                found.push(format!("{name}:{line}"));
            }
        }
    }
    assert!(chains > 150, "it reads the source: {chains}");
    found.sort();
    assert!(
        found.is_empty(),
        "can be pressed and has no name for a screen reader (`Says` in reader.rs):\n{}",
        found.join("\n")
    );
}

/// Every file of the window's own code but its tests, by its name.
fn source_files(source: &std::path::Path) -> Vec<(String, String)> {
    let (mut paths, mut files) = (vec![source.to_owned()], vec![]);
    while let Some(path) = paths.pop() {
        if path.is_dir() {
            let inside = std::fs::read_dir(&path).unwrap();
            paths.extend(inside.map(|entry| entry.unwrap().path()));
            continue;
        }
        let name = path.strip_prefix(source).unwrap().display().to_string();
        if name.ends_with(".rs") && !name.ends_with("tests.rs") {
            files.push((name, std::fs::read_to_string(&path).unwrap()));
        }
    }
    files
}

/// A switch, and a button that is only a picture, say nothing by themselves.
#[test]
fn switches_and_picture_buttons_have_a_name() {
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let (mut seen, mut found) = (0, vec![]);
    for (name, text) in source_files(&source) {
        for (line, is_named) in pictures(&text) {
            seen += 1;
            if !is_named && name != "buttons.rs" {
                found.push(format!("{name}:{line}"));
            }
        }
    }
    assert!(seen > 60, "it reads the source: {seen}");
    found.sort();
    assert!(
        found.is_empty(),
        "has no name for a screen reader (`accessibility_label`, `label` or `tip`):\n{}",
        found.join("\n")
    );
}

/// The lines that make a switch or a picture button, and whether what follows in the same statement names it. One that is kept (`let`) is named by what
/// is done with it further down.
fn pictures(text: &str) -> Vec<(usize, bool)> {
    let lines: Vec<&str> = text.lines().collect();
    let indent = |line: &str| line.len() - line.trim_start().len();
    let makes = |line: &&str| {
        let made = ["Switch::new(", "buttons::glyph(", "buttons::glyph_on_row("];
        !line.trim_start().starts_with("//") && made.iter().any(|it| line.contains(it))
    };
    let found = lines.iter().enumerate().filter(|(_, line)| makes(line));
    let named = found.map(|(at, line)| {
        let depth = indent(line);
        let follows = lines[at + 1..].iter().take_while(|l| {
            let start = l.trim_start();
            let goes_on = start.starts_with('.') || start.starts_with(')');
            // (After `.child(glyph(…))` a line like it is the next child.)
            let is_same = indent(l) == depth && !line.trim_start().starts_with('.');
            indent(l) > depth || goes_on && is_same
        });
        let kept = line.trim_start().strip_prefix("let ").and_then(|it| {
            let name = it.trim_start_matches("mut ").split([' ', ':']).next()?;
            Some(name.to_owned())
        });
        let mut all: String = std::iter::once(line).chain(follows).copied().collect();
        if let Some(kept) = kept {
            let later = lines[at + 1..].iter().take(90).copied();
            let later: String = later.collect();
            if later.contains(&kept) {
                all.push_str(&later);
            }
        }
        let names = [".label(", ".tip(", "accessibility_label("];
        (at + 1, names.iter().any(|it| all.contains(it)))
    });
    named.collect()
}

#[test]
fn it_sees_a_switch_without_a_name() {
    let text = "row\n    .child(\n        Switch::new(\"a\")\n            .checked(true),\n    )\n    \
        .child(buttons::glyph(\"b\").tip(\"B\"))\n    .child(buttons::glyph(\"c\").icon(X));";
    assert_eq!(pictures(text), [(3, false), (6, true), (7, false)]);
}

/// The lines with an `.on_click(` on an element drawn by hand, and whether it has a name.
fn clicked(text: &str) -> Vec<(usize, bool)> {
    let lines: Vec<&str> = text.lines().collect();
    let indent = |line: &str| line.len() - line.trim_start().len();
    // The calls of the chain this line is in, without what stands inside of them, and what they are called on.
    let chain = |at: usize| {
        let depth = indent(lines[at]);
        let mut from = at;
        while from > 0 && (lines[from].trim().is_empty() || indent(lines[from]) >= depth) {
            from -= 1;
        }
        let rest = lines[at..].iter();
        let to = at
            + rest
                .take_while(|l| l.trim().is_empty() || indent(l) >= depth)
                .count();
        // (What a `.map` or `.when` of the chain does with it stands further in.)
        let mut is_same = false;
        let calls = lines[from..to].iter().enumerate().filter(|(n, l)| {
            if indent(l) == depth || *n == 0 {
                let l = l.trim();
                is_same = l.starts_with(".map(") || l.starts_with(".when(");
                return true;
            }
            is_same
        });
        let calls: Vec<&str> = calls.map(|(_, l)| l.trim()).collect();
        (from, calls.join(" "))
    };
    let is_bare = |line: &str| {
        let start = line.trim();
        let start = start.split_once("= ").map_or(start, |(_, made)| made);
        ["div()", "h_flex()", "v_flex()"]
            .iter()
            .any(|e| start.starts_with(e))
    };
    let says = |calls: &str| {
        let names = [
            ".says(",
            ".says_quietly(",
            ".unfolds(",
            ".heads(",
            ".holds(",
            ".role(",
        ];
        names.iter().any(|name| calls.contains(name))
    };
    let mut found = vec![];
    for (at, line) in lines.iter().enumerate() {
        let Some(does) = line.trim().strip_prefix(".on_click(") else {
            continue;
        };
        // It only keeps a press from what lies under it, or is the window's own bar.
        if does.contains("titlebar_double_click") || does.ends_with("cx.stop_propagation())") {
            continue;
        }
        let (from, mut calls) = chain(at);
        let mut start = lines[from];
        // `name.p(..)…` goes on with what `let name = div()…` began, however often.
        let mut above = from;
        while !is_bare(start) {
            let word = start
                .trim()
                .split_once("= ")
                .map_or(start.trim(), |(_, made)| made);
            let word: String = (word.chars())
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let made = format!("let {word} = ");
            let Some(before) = (0..above)
                .rev()
                .take(60)
                .find(|n| lines[*n].contains(&made))
            else {
                break;
            };
            if word.is_empty() {
                break;
            }
            calls.push_str(lines[before]);
            if lines
                .get(before + 1)
                .is_some_and(|l| l.trim().starts_with('.'))
            {
                calls.push_str(&chain(before + 1).1);
            }
            (above, start) = (before, lines[before]);
        }
        if is_bare(start) {
            found.push((at + 1, says(&calls)));
        }
    }
    found
}

#[test]
fn the_reader_of_the_source_finds_what_has_no_name() {
    let text = "
        let row = div().id(\"row\");
        #[cfg(test)]
        let row = row.debug_selector(|| \"row\".into());
        row.px_2()
            .on_click(|_, _, _| {});
        div()
            .id(\"b\")
            .child(
                div()
                    .says(\"inside\")
                    .on_click(|_, _, _| {}),
            )
            .on_click(|_, _, _| {});
        div()
            .says(\"c\")
            .on_click(|_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, _| {
                goes();
            });
        buttons::bare(\"d\")
            .on_click(|_, _, _| {});
    ";
    let found = clicked(text);
    assert_eq!(found, [(6, false), (12, true), (14, false), (18, true)]);
}
