// Changed for Aere Agents: new here.
use super::*;
use chrono::TimeZone as _;
use serde_json::{Value, json};

fn thread(id: &str, more: Value) -> Thread {
    let mut thread = json!({
        "id": id, "project_id": "p", "title": id, "harness": "fake", "model": null, "cwd": "/", "status": "idle",
        "created_at_ms": 0, "updated_at_ms": 0, "started_at_ms": 1,
        "role": {"kind": "thread", "number": 1, "started_by": "coordinator"},
    });
    for (key, value) in more.as_object().unwrap() {
        thread[key] = value.clone();
    }
    serde_json::from_value(thread).unwrap()
}

fn done() -> Value {
    json!({"role": {"kind": "thread", "number": 1, "started_by": "person", "resolved": true}})
}

fn pull_request(number: u64, state: &str) -> Value {
    json!({"pull_request": {
        "number": number, "url": format!("https://github.com/sskarz/aere-agents/pull/{number}"), "title": "", "state": state,
    }})
}

fn word(wants: Option<&str>, said: Option<&str>) -> Word {
    Word {
        wants: wants.map(str::to_owned),
        said: said.map(str::to_owned),
    }
}

fn id(name: &str) -> ThreadId {
    ThreadId(name.into())
}

/// What the list is made from, in a test.
#[derive(Default)]
struct Project {
    threads: Vec<Thread>,
    unread: HashSet<ThreadId>,
    words: HashMap<ThreadId, Word>,
    made: HashMap<ThreadId, usize>,
    alerts: HashMap<ThreadId, Vec<crate::workspace::thread_safety::Alert>>,
    look: Look,
}

impl Project {
    fn of(threads: Vec<Thread>) -> Self {
        Self {
            threads,
            ..Self::default()
        }
    }

    fn read(&self) -> Read<'_> {
        Read::new(
            self.threads.iter(),
            &self.unread,
            &self.words,
            &self.made,
            &self.alerts,
            &self.look,
        )
    }

    fn rows(&self) -> Vec<Row> {
        self.read().rows(&mut Index::new())
    }

    fn list(&self) -> Vec<String> {
        said(&self.rows())
    }

    fn held(&self, before: &[Row]) -> Vec<Row> {
        self.read().held(before)
    }
}

fn said(rows: &[Row]) -> Vec<String> {
    let words = rows.iter().map(|row| match row {
        Row::Shelf => "shelf".into(),
        Row::Heading {
            group,
            count,
            is_folded,
        } => format!(
            "# {} · {count}{}",
            group.name(),
            if *is_folded { " ›" } else { "" }
        ),
        Row::Matches(count) => format!("{count} found"),
        Row::Thread(line) => format!("{}: {}", line.id, line.status),
        Row::More { hidden, .. } => format!("{hidden} more"),
        Row::Gone => "gone".into(),
        Row::Empty => "empty".into(),
        Row::NoMatch(query) => format!("no {query}"),
        Row::NoFiltered => "none left".into(),
    });
    words.collect()
}

fn line(rows: &[Row], at: usize) -> &Line {
    match &rows[at] {
        Row::Thread(line) => line,
        other => panic!("a thread, not {other:?}"),
    }
}

#[test]
fn what_needs_the_person_comes_first_and_resolved_waits_folded() {
    let mut project = Project::of(vec![
        thread("idle", json!({})),
        thread("old", json!({"status": "running", "updated_at_ms": 1})),
        thread("new", json!({"status": "running", "updated_at_ms": 2})),
        thread("asks", json!({"status": "waiting_approval"})),
        thread("broke", json!({"status": "error", "updated_at_ms": 3})),
        thread("seen", json!({"updated_at_ms": 4})),
        thread("resolved", done()),
        thread("away", json!({"status": "archived"})),
        thread("chat", json!({"role": {"kind": "coordinator"}})),
        thread("blank", json!({"started_at_ms": null})),
    ]);
    project.unread.insert(id("seen"));
    project
        .words
        .insert(id("asks"), word(Some("Which one?"), None));
    let folded = [
        "# Needs you · 2",
        "broke: Stopped with an error",
        "asks: Needs you · Which one?",
        "# Ready for review · 1",
        "seen: Asleep · a message wakes it",
        "# Working · 2",
        "new: Working…",
        "old: Working…",
        "# Idle · 1",
        "idle: Asleep · a message wakes it",
        "# Resolved · 2 ›",
    ];
    assert_eq!(project.list(), folded);
    project.look.folded.remove(&Group::Resolved);
    let open = project.list();
    assert_eq!(open[..10], folded[..10]);
    assert_eq!(
        open[10..],
        ["# Resolved · 2", "away: Resolved", "resolved: Resolved"]
    );
    project.look.folded.insert(Group::NeedsYou);
    assert_eq!(
        project.list()[..2],
        ["# Needs you · 2 ›", "# Ready for review · 1"]
    );
}

#[test]
fn resolved_opens_by_itself_where_it_is_all_there_is_or_a_filter_looks_through_it() {
    let mut project = Project::of(vec![thread("a", done())]);
    assert_eq!(project.list(), ["# Resolved · 1", "a: Resolved"]);
    // Not when the person folded it.
    project.look.chose_resolved = true;
    assert_eq!(project.list(), ["# Resolved · 1 ›"]);
    project.look.chose_resolved = false;
    project.threads.push(thread("b", json!({})));
    assert_eq!(project.list()[2], "# Resolved · 1 ›");
    project.look.filter = Filter::Agent("fake".into());
    assert_eq!(project.list()[2..], ["# Resolved · 1", "a: Resolved"]);
}

#[test]
fn six_threads_of_a_long_quiet_group_come_before_show_more() {
    let many = |count: usize, more: Value| {
        let all = (0..count).map(|n| thread(&format!("t{n:02}"), more.clone()));
        Project::of(all.collect())
    };
    // "Show more" never stands for one.
    assert_eq!(many(7, json!({})).list().len(), 8);
    let mut idle = many(9, json!({}));
    let list = idle.list();
    assert_eq!(list.len(), 8);
    assert_eq!((&*list[0], &*list[7]), ("# Idle · 9", "3 more"));
    idle.look.whole.insert(Group::Idle);
    assert_eq!(idle.list().len(), 10);
    // What a filter found is listed whole, and so is what works or needs the person.
    idle.look.whole.clear();
    idle.look.filter = Filter::Agent("fake".into());
    assert_eq!(idle.list().len(), 10);
    assert_eq!(many(9, json!({"status": "running"})).list().len(), 10);
    assert_eq!(
        many(9, json!({"status": "waiting_approval"})).list().len(),
        10
    );
}

#[test]
fn a_thread_that_goes_on_by_itself_needs_nobody() {
    let of = |more| Group::of(&thread("a", more), false, None);
    assert_eq!(of(json!({"status": "error", "limit": {}})), Group::NeedsYou);
    let goes_on = json!({"status": "error", "limit": {"resume": true}});
    assert_eq!(of(goes_on), Group::Working);
    assert_eq!(of(json!({"waiting_on": ["tests"]})), Group::Working);
}

#[test]
fn a_thread_that_asks_needs_the_person_whatever_else_it_does() {
    let mut asks = done();
    asks["status"] = json!("waiting_approval");
    assert_eq!(Group::of(&thread("a", asks), true, None), Group::NeedsYou);
    let open = word(Some("Has a question"), None);
    for more in [json!({"status": "running"}), done(), json!({})] {
        let group = Group::of(&thread("a", more), false, Some(&open));
        assert_eq!(group, Group::NeedsYou);
    }
    let works = thread("a", json!({"status": "running"}));
    assert_eq!(
        Group::of(&works, false, Some(&Word::default())),
        Group::Working
    );
}

#[test]
fn an_open_pull_request_waits_for_a_look_and_a_merged_one_doesnt() {
    let of = |state| Group::of(&thread("a", pull_request(1, state)), false, None);
    assert_eq!(of("open"), Group::Review);
    assert_eq!(of("draft"), Group::Review);
    assert_eq!(of("merged"), Group::Idle);
    assert_eq!(of("closed"), Group::Idle);
}

#[test]
fn a_row_says_the_first_of_what_there_is() {
    let of = |more: Value, word: Option<&Word>| {
        let thread = thread("a", more);
        status(&thread, Group::of(&thread, false, word), word)
    };
    let report = word(
        None,
        Some("\n## **Done**: see [README](file:///x) and `x`\nMore"),
    );
    let doing = json!({"text": "Runs the\u{202e} tests", "since_ms": 1});
    let works = |more: Value| {
        let mut thread = json!({"status": "running"});
        for (key, value) in more.as_object().unwrap() {
            thread[key] = value.clone();
        }
        thread
    };
    assert_eq!(
        of(works(json!({"doing": doing})), Some(&report)),
        "Runs the\\u{202e} tests"
    );
    // A running thread with no live step never shows a prior report.
    assert_eq!(of(works(json!({})), Some(&report)), "Working…");
    assert_eq!(of(works(json!({})), None), "Working…");
    assert_eq!(
        of(json!({"waiting_on": ["one\ntwo"]}), None),
        "Waiting for one two"
    );
    // What it said while it worked is old once it asks or rests.
    assert_eq!(
        of(json!({"status": "waiting_approval", "doing": doing}), None),
        "Needs you"
    );
    assert_eq!(
        of(json!({"doing": doing}), Some(&report)),
        "Done: see README and x"
    );
    assert_eq!(of(json!({}), None), "Asleep · a message wakes it");
    let handed = json!({"status": "waiting_approval", "handover": "Sign in\nplease"});
    assert_eq!(
        of(handed, None),
        "Needs you in the browser · Sign in please"
    );
    let mut merged = done();
    merged["pull_request"] = pull_request(158, "merged")["pull_request"].clone();
    assert_eq!(of(merged, Some(&report)), "Resolved · PR #158 merged");
    let draft = json!({"started_at_ms": null, "draft": "Do it", "title": "New thread"});
    assert_eq!(of(draft, None), "Draft");
}

#[test]
fn an_agents_markdown_becomes_plain_words_on_one_line() {
    let plain = |text: &str| plain_line(text).unwrap_or_default();
    assert_eq!(plain("- made ![a](b) and [c](d)"), "made a and c");
    assert_eq!(plain("> quoted"), "quoted");
    assert_eq!(plain("#110 is open"), "#110 is open");
    assert_eq!(plain("-5 degrees [x] (y)"), "-5 degrees [x] (y)");
    assert_eq!(plain("[a [b](c)"), "[a b");
    assert_eq!(plain("[a](b"), "[a](b");
    assert_eq!(plain_line(" \n** **\n"), None);
    assert_eq!(plain("A\u{202e}"), "A\\u{202e}");
    // As long as anybody likes.
    assert!(plain(&"é [".repeat(100_000)).chars().count() <= STATUS_CHARACTERS + 1);
}

#[test]
fn pull_requests_are_found_in_what_a_thread_says() {
    let found = |text: &str| {
        let pulls = named_pulls(text);
        let pulls = pulls.into_iter().map(|pull| (pull.number, pull.url));
        pulls.collect::<Vec<_>>()
    };
    let url = "https://github.com/sskarz/aere-agents/pull/27";
    assert_eq!(
        found(&format!("PR #110 ({url}/files#x), see [{url}]({url})")),
        [(27, Some(url.into())), (110, None)]
    );
    assert_eq!(
        found("PRs #1, #2: PR 3 and PR#4"),
        [(1, None), (2, None), (3, None)]
    );
    for none in [
        "issue 12",
        "#abc",
        "#12ab",
        "#1234567",
        "#0",
        "https://github.com/a/b/issues/3",
        "https://github.com.evil/a/b/pull/3",
        "https://github.com/a/../pull/3",
        "https://github.com/a/b/pull/",
        "http://github.com/a/b/pull/3",
        "x#5",
        "PR",
    ] {
        assert_eq!(found(none), [], "{none}");
    }
}

#[test]
fn its_own_pull_request_comes_first_and_says_where_the_others_are() {
    let mut project = Project::of(vec![thread("a", pull_request(9, "open"))]);
    let report = word(None, Some("After PR #9, PR #8, #7 and #6."));
    project.words.insert(id("a"), report);
    let rows = project.rows();
    let pulls = &line(&rows, 1).pulls;
    let shown: Vec<_> = pulls
        .iter()
        .map(|p| (p.number, p.url.as_deref().unwrap(), p.state))
        .collect();
    let base = "https://github.com/sskarz/aere-agents/pull/";
    assert_eq!(
        shown,
        [
            (9, &*format!("{base}9"), Some(PullRequestState::Open)),
            (8, &*format!("{base}8"), None),
            (7, &*format!("{base}7"), None),
        ]
    );
}

fn searched() -> Project {
    let branch = json!({"workspace": {"kind": "worktree", "path": "/w", "branch": "claude/warm-tea", "base": "main"}});
    let mut second = branch;
    second["role"] = json!({"kind": "thread", "number": 12, "started_by": "person"});
    second["updated_at_ms"] = json!(5);
    second["title"] = json!("Fix Éxport");
    let mut project = Project::of(vec![
        thread("a", json!({"title": "Paint the fence", "harness": "codex"})),
        thread("b", second),
        thread("c", {
            let mut resolved = done();
            resolved["title"] = json!("Export notes");
            resolved["updated_at_ms"] = json!(9);
            resolved
        }),
    ]);
    let report = word(None, Some("First line\nLater: the garden gate, PR #110"));
    project.words.insert(id("a"), report);
    project
}

#[test]
fn a_search_looks_through_everything_a_thread_says_of_itself() {
    let mut project = searched();
    let mut found = |query: &str| {
        project.look.query = Query::new(query);
        let rows = project.rows();
        let ids = rows.iter().filter_map(|row| match row {
            Row::Thread(line) => Some(line.id.0.clone()),
            _ => None,
        });
        (said(&rows[..1])[0].clone(), ids.collect::<Vec<_>>())
    };
    let one = |id: &str| ("1 found".to_owned(), vec![id.to_owned()]);
    // The newest change first, whatever its group.
    assert_eq!(
        found("export"),
        ("2 found".into(), vec!["c".into(), "b".into()])
    );
    assert_eq!(found("codex"), one("a"));
    assert_eq!(found("GATE fence"), one("a"));
    assert_eq!(found("#110"), one("a"));
    assert_eq!(found("warm-tea"), one("b"));
    assert_eq!(found("t12"), one("b"));
    assert_eq!(found("zebra"), ("no zebra".into(), vec![]));
}

#[test]
fn a_search_finds_what_a_thread_was_told_and_says_when_only_artifacts_match() {
    let mut project = searched();
    project.look.query = Query::new("zebra");
    project.look.has_shelf = true;
    assert_eq!(project.list(), ["shelf"]);
    project.look.told.insert(id("a"));
    // One of another project isn't listed.
    project.look.told.insert(id("elsewhere"));
    assert_eq!(project.list()[..2], ["shelf", "1 found"]);
}

#[test]
fn a_thread_shows_its_number_only_while_that_is_looked_for() {
    let project = searched();
    let rows = project.rows();
    let title = |query| line(&rows, 1).shown_title(&Query::new(query));
    assert_eq!(title("fence"), line(&rows, 1).title);
    let number = line(&rows, 1).number.clone().unwrap();
    assert!(title(&format!("{number} x")).starts_with(&format!("{number} · ")));
}

#[test]
fn the_index_follows_what_the_threads_say() {
    let mut project = searched();
    let mut index = Index::new();
    project.look.query = Query::new("gate");
    assert_eq!(project.read().rows(&mut index).len(), 2);
    project.words.clear();
    assert_eq!(said(&project.read().rows(&mut index)), ["no gate"]);
    project.threads.pop();
    project.read().rows(&mut index);
    assert_eq!(index.len(), 2);
}

#[test]
fn a_filter_leaves_what_fits_it_under_its_headings() {
    let mut project = searched();
    project.made.insert(id("a"), 2);
    project.unread.insert(id("b"));
    let mut left = |filter| {
        project.look.filter = filter;
        project.list()
    };
    assert_eq!(left(Filter::Unread)[0], "# Ready for review · 1");
    assert_eq!(left(Filter::Unread).len(), 2);
    assert_eq!(left(Filter::Artifact)[1..], ["a: First line"]);
    assert_eq!(left(Filter::PullRequest)[1..], ["a: First line"]);
    assert_eq!(left(Filter::Agent("codex".into())).len(), 2);
    assert_eq!(left(Filter::Agent("kiro".into())), ["none left"]);
}

#[test]
fn a_project_without_threads_says_so() {
    let mut project = Project::default();
    assert_eq!(project.list(), ["empty"]);
    project.look.has_shelf = true;
    assert_eq!(project.list(), ["shelf", "empty"]);
}

#[test]
fn nothing_moves_under_the_pointer() {
    let mut project = Project::of(vec![
        thread("a", json!({"updated_at_ms": 2})),
        thread("b", json!({"updated_at_ms": 1})),
        thread("z", done()),
    ]);
    let before = project.rows();
    let idle = "Asleep · a message wakes it";
    assert_eq!(
        said(&before),
        [
            "# Idle · 2",
            &format!("a: {idle}"),
            &format!("b: {idle}"),
            "# Resolved · 1 ›"
        ]
    );
    // One is resolved, and a new one comes.
    project.threads[0] = thread("a", done());
    project
        .threads
        .push(thread("n", json!({"status": "running"})));
    let held = project.held(&before);
    assert_eq!(
        said(&held),
        [
            "# Idle · 1",
            "a: Resolved",
            &format!("b: {idle}"),
            "# Resolved · 2 ›",
            "# Working · 1",
            "n: Working…"
        ]
    );
    assert_eq!(line(&held, 1).group, Group::Resolved);
    // One is deleted: its place stays empty, and the folded ones are no news.
    project.threads.remove(0);
    let held = project.held(&held);
    assert_eq!(said(&held)[1], "gone");
    assert_eq!(held.len(), 6);
    // At the end nothing has to keep its place.
    project.threads.pop();
    let held = project.held(&held);
    assert_eq!(said(&held).last().unwrap(), "# Resolved · 1 ›");
}

#[test]
fn what_hangs_under_a_row_stays_while_the_pointer_is_there() {
    let mut project = Project::of(vec![thread("a", pull_request(1, "open"))]);
    let before = project.rows();
    project.made.insert(id("a"), 1);
    project.threads[0] = thread("a", pull_request(1, "merged"));
    project.words.insert(id("a"), word(None, Some("PR #2 too")));
    let held = project.held(&before);
    let now = line(&held, 1);
    assert_eq!((now.artifacts, now.pulls.len()), (0, 1));
    // As many: how they stand is told.
    project.words.clear();
    let held = project.held(&before);
    let state = line(&held, 1).pulls[0].state;
    assert_eq!(state, Some(PullRequestState::Merged));
}

#[test]
fn a_name_is_what_it_is_and_stays_on_its_line() {
    let titled = |title: &str| {
        let project = Project::of(vec![thread("a", json!({ "title": title }))]);
        line(&project.rows(), 1).title.clone()
    };
    assert_eq!(titled("✔️ Check"), "✔️ Check");
    assert_eq!(titled("A\u{202e}\nb"), "A\\u{202e} b");
}

#[test]
fn a_time_is_as_short_as_it_can_be() {
    let now = chrono::Local
        .with_ymd_and_hms(2026, 12, 29, 12, 0, 0)
        .unwrap();
    let then = |back: chrono::Duration| ago((now - back).timestamp_millis(), now);
    use chrono::Duration;
    assert_eq!(then(Duration::seconds(59)), "now");
    // A clock that runs ahead.
    assert_eq!(then(Duration::seconds(-90)), "now");
    assert_eq!(then(Duration::seconds(60)), "1m");
    assert_eq!(then(Duration::minutes(5)), "5m");
    assert_eq!(then(Duration::minutes(60)), "1h");
    assert_eq!(then(Duration::hours(23)), "23h");
    assert_eq!(then(Duration::hours(24)), "Mon");
    assert_eq!(then(Duration::days(2)), "Sun");
    // From six days on a weekday could be taken for the coming one.
    assert_eq!(then(Duration::days(6)), "23 Dec");
    assert_eq!(then(Duration::days(10)), "19 Dec");
    assert_eq!(then(Duration::days(400)), "Nov 2025");
    assert_eq!(ago(i64::MIN, now), "");
}

/// Whichever chat its coordinator has by now, or if it was never told anything.
#[test]
fn a_thread_at_rest_keeps_its_last_words() {
    let glance = |glance: Value| thread("one", json!({ "glance": glance }));
    let says = |project: Project| line(&project.rows(), 1).status.clone();
    let said = json!({"said": "\n**Done.** See [the bed](file:///bed.rs).\nMore"});
    assert_eq!(says(Project::of(vec![glance(said)])), "Done. See the bed.");
    let both = json!({"said": "Anything else?", "reported": "The tulips are planted (PR #7)."});
    let mut project = Project::of(vec![glance(both)]);
    assert_eq!(
        line(&project.rows(), 1).pulls[0].number,
        7,
        "what it names hangs under it"
    );
    project.words.insert(id("one"), word(None, None));
    assert_eq!(says(project), "The tulips are planted (PR #7).");
    // The card says all of it.
    let mut project = Project::of(vec![glance(json!({"reported": "The tul"}))]);
    project
        .words
        .insert(id("one"), word(None, Some("The tulips are planted.")));
    assert_eq!(says(project), "The tulips are planted.");
    let nothing = Project::of(vec![thread("one", json!({}))]);
    assert_eq!(says(nothing), "Asleep · a message wakes it");
}

#[test]
fn a_resolved_thread_says_who_did_it() {
    let says = |more: Value| {
        let mut all = done();
        for (key, value) in more.as_object().unwrap() {
            all[key] = value.clone();
        }
        line(&Project::of(vec![thread("one", all)]).rows(), 1)
            .status
            .clone()
    };
    assert_eq!(says(json!({})), "Resolved");
    let by = |who: &str| json!({"glance": {"resolved_by": who}});
    assert_eq!(says(by("itself")), "Resolved · Marked done");
    assert_eq!(says(by("coordinator")), "Resolved · By the coordinator");
    let mut merged = pull_request(7, "merged");
    merged["glance"] = by("itself")["glance"].clone();
    assert_eq!(says(merged), "Resolved · PR #7 merged");
}

#[test]
fn the_time_of_one_at_work_counts_from_its_turn() {
    let row = |status: &str| {
        let more = json!({"status": status, "updated_at_ms": 9, "glance": {"turn_began_ms": 5}});
        let line = line(&Project::of(vec![thread("one", more)]).rows(), 1).clone();
        (line.since_ms, line.changed_at_ms)
    };
    assert_eq!(row("running"), (5, 9));
    assert_eq!(row("waiting_approval"), (5, 9));
    // It failed just now, however long it had worked.
    assert_eq!(row("error"), (9, 9));
    assert_eq!(row("idle"), (9, 9));
}
