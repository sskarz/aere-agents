// Added for Aere Agents.
//! Nobody counts how many threads a coordinator starts. What waits, waits for
//! the computer.

use super::*;
use crate::TurnRules;
use crate::thread::{Outgoing, Room, ThreadCmd, WAITS_FOR_MEMORY};
use loft_protocol::{ErrorCode, Event, RequestStatus, Turn, Writer};
use std::sync::atomic::{AtomicBool, Ordering};

/// Works while the test holds it, then says that it is done.
fn labour(me: &Working, _: String) -> Doing<'_> {
    Box::pin(async move {
        while crate::lock(&me.log).holds {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        let thread = me.core.load_thread(me.pass.thread()).unwrap();
        let text = format!("{} is done.", thread.title);
        let told = me
            .call("report", json!({ "text": text, "done": true }))
            .await;
        assert!(!told.is_error, "{}", told.text);
        "Done.".to_owned()
    })
}

/// Works while the test holds it, and is there for more.
pub(super) fn stays(me: &Working, _: String) -> Doing<'_> {
    Box::pin(async move {
        while crate::lock(&me.log).holds {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        "Done.".to_owned()
    })
}

/// A computer whose memory is short when the test says so.
pub(super) fn with_memory(hand: Script) -> (Machine, Arc<AtomicBool>) {
    let is_short = Arc::new(AtomicBool::new(false));
    let mut machine = Machine::new(rest, hand);
    let memory = is_short.clone();
    machine.turns = TurnRules {
        is_short_of_memory: Arc::new(move || memory.load(Ordering::SeqCst)),
        look_again: Duration::from_millis(10),
        ..Default::default()
    };
    (machine, is_short)
}

impl Lead {
    pub(super) fn holds(&self, holds: bool) {
        crate::lock(&self.machine.log).holds = holds;
    }

    /// How many messages agents got so far.
    fn hears(&self) -> usize {
        crate::lock(&self.machine.log).heard.len()
    }

    fn last_turn(&self, chat: &ThreadId) -> Option<Turn> {
        let core = &self.daemon.core;
        core.with_store(|s| s.last_turn(chat)).unwrap()
    }

    /// What Aere says in a chat about waiting, and whether it still does.
    fn notices(&self, chat: &ThreadId) -> Vec<(String, bool)> {
        let items = self.daemon.core.with_store(|s| s.items(chat)).unwrap();
        let notices = items.into_iter().filter_map(|item| match item.body {
            ItemBody::Notice { text, .. } => Some((text, item.status == ItemStatus::InProgress)),
            _ => None,
        });
        notices.collect()
    }

    fn in_line(&self) -> Vec<ThreadId> {
        let threads = self.threads().into_iter().map(|thread| thread.id);
        threads
            .filter(|id| self.daemon.core.turns.is_held(id))
            .collect()
    }
}

/// Many threads, asked for in one moment: each has its number, and the
/// coordinator hears of every one that is done.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn forty_threads_work_at_once_and_each_is_heard_of() {
    const MANY: usize = 41;
    let lead = Arc::new(Lead::new(labour).await);
    lead.person_writes("Do all of it.").await;
    until("the coordinator rests", || {
        is_free(&lead.daemon.core, &lead.chat)
    })
    .await;
    lead.holds(true);
    let before = lead.hears();
    let mut starts = tokio::task::JoinSet::new();
    for nth in 1..=MANY {
        let lead = lead.clone();
        starts.spawn(async move { lead.start(&format!("Part {nth}.")).await });
    }
    for started in starts.join_all().await {
        assert!(!started.is_error, "{}", started.text);
        assert!(
            !started.text.contains("short on memory"),
            "{}",
            started.text
        );
    }
    let numbers: Vec<_> = lead.threads().iter().filter_map(Thread::number).collect();
    assert_eq!(numbers, Vec::from_iter(1..=MANY as u32));
    until("all of them work", || lead.hears() == before + MANY).await;
    let list = lead.call("list_threads", json!({})).await.text;
    assert!(list.starts_with("41 threads:"), "{list}");
    assert_eq!(list.matches(" · Working · ").count(), MANY, "{list}");

    lead.holds(false);
    until("every one is heard of", || {
        let told = updates(&lead.daemon.core, &lead.chat);
        (1..=MANY).all(|nth| told.contains(&format!("Part {nth}. is done.")))
    })
    .await;
    // There is room for more.
    assert!(!lead.start("One more").await.is_error);
}

/// While memory is short one works, and the others follow in their order. The
/// coordinator and the person are told what they wait for.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn while_memory_is_short_one_works_at_a_time() {
    let (machine, is_short) = with_memory(labour);
    let lead = Lead::on(machine).await;
    lead.holds(true);
    is_short.store(true, Ordering::SeqCst);
    assert!(!lead.start("Part 1.").await.text.contains("short on memory"));
    until("the first one works", || lead.hears() == 1).await;
    for nth in 2..=4 {
        let started = lead.start(&format!("Part {nth}.")).await;
        assert!(!started.is_error, "{}", started.text);
        assert!(started.text.contains("short on memory"), "{}", started.text);
    }
    let threads = lead.threads();
    let ids: Vec<_> = threads.iter().map(|thread| thread.id.clone()).collect();
    assert_eq!(lead.in_line(), ids[1..]);
    // It is said once, in the chat and in the list.
    assert_eq!(lead.notices(&ids[1]), [(WAITS_FOR_MEMORY.to_owned(), true)]);
    assert!(lead.notices(&ids[0]).is_empty());
    let doing = threads[1].doing.as_ref().unwrap();
    assert_eq!(doing.text, WAITS_FOR_MEMORY);
    let list = lead.call("list_threads", json!({})).await.text;
    let says = format!(" · {WAITS_FOR_MEMORY} · ");
    assert_eq!(list.matches(&says).count(), 3, "{list}");
    // No program was started for them.
    assert_eq!(crate::lock(&lead.machine.log).ran_on.len(), 1);

    lead.holds(false);
    until("all are done", || {
        ids.iter().all(|id| is_free(&lead.daemon.core, id))
    })
    .await;
    let mut before = None;
    for id in &ids {
        let turn = lead.last_turn(id).unwrap();
        assert_eq!(turn.status, TurnStatus::Completed);
        let reported = lead.daemon.core.with_store(|s| s.items(id)).unwrap();
        let reported = reported
            .iter()
            .find(|item| matches!(item.body, ItemBody::ToolCall { .. }))
            .and_then(|item| item.started_at_ms);
        assert!(before <= reported, "in their order");
        before = reported;
    }
    assert_eq!(
        lead.notices(&ids[1]),
        [("Waited for memory to free up".to_owned(), false)]
    );
    assert!(lead.threads().iter().all(|thread| thread.doing.is_none()));
}

/// Nobody has to say that memory is free again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn once_memory_is_free_all_go() {
    let (machine, is_short) = with_memory(labour);
    let lead = Lead::on(machine).await;
    lead.holds(true);
    is_short.store(true, Ordering::SeqCst);
    for nth in 1..=8 {
        assert!(!lead.start(&format!("Part {nth}.")).await.is_error);
    }
    until("the first one works", || lead.hears() == 1).await;
    assert_eq!(lead.in_line().len(), 7);
    is_short.store(false, Ordering::SeqCst);
    until("all of them work", || lead.hears() == 8).await;
    lead.holds(false);
}

/// Stop takes a turn out of the line: its agent never hears of it, and nobody
/// waits for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_turn_that_waits_can_be_stopped() {
    let (machine, is_short) = with_memory(labour);
    let lead = Lead::on(machine).await;
    lead.holds(true);
    is_short.store(true, Ordering::SeqCst);
    for nth in 1..=3 {
        assert!(!lead.start(&format!("Part {nth}.")).await.is_error);
    }
    until("the first one works", || lead.hears() == 1).await;
    let [_, second, third] = &lead.threads()[..] else {
        panic!("three threads");
    };
    let stop = Request::Interrupt {
        thread_id: second.id.clone(),
    };
    lead.daemon.core.handle(stop).await.unwrap();
    let stopped = lead.last_turn(&second.id).unwrap();
    assert_eq!(stopped.status, TurnStatus::Interrupted);
    assert_eq!(lead.in_line(), std::slice::from_ref(&third.id));
    assert!(lead.notices(&second.id).iter().all(|(_, waits)| !waits));
    let doing = lead.daemon.core.load_thread(&second.id).unwrap().doing;
    assert!(doing.is_none());
    lead.holds(false);
    until("the third one is done", || {
        is_free(&lead.daemon.core, &third.id)
    })
    .await;
    assert_eq!(lead.hears(), 2);
}

/// One that asks the person something is not at work meanwhile.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_that_waits_for_the_person_holds_nobody_up() {
    fn asks_or_works(me: &Working, message: String) -> Doing<'_> {
        let title = me.core.load_thread(me.pass.thread()).unwrap().title;
        if title != "Asks" {
            return labour(me, message);
        }
        Box::pin(async move {
            me.events.send(HarnessEvent::RequestOpened {
                native_id: "may".to_owned(),
                kind: loft_protocol::RequestKind::ToolApproval,
                title: "May it?".to_owned(),
                detail: json!({ "tool": "Shell", "input": { "command": "ls" } }),
                options: vec![DecisionKind::AllowOnce, DecisionKind::Deny],
                related_item: None,
            });
            while !crate::lock(&me.log).decided.contains_key("may") {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            "Done.".to_owned()
        })
    }
    let (machine, is_short) = with_memory(asks_or_works);
    let lead = Lead::on(machine).await;
    is_short.store(true, Ordering::SeqCst);
    assert!(!lead.start("Asks").await.is_error);
    assert!(!lead.start("Works").await.is_error);
    let [asks, works] = &lead.threads()[..] else {
        panic!("two threads");
    };
    until("the other one is done", || {
        is_free(&lead.daemon.core, &works.id)
    })
    .await;
    let asks = lead.daemon.core.load_thread(&asks.id).unwrap();
    assert_eq!(asks.status, ThreadStatus::WaitingApproval);
}

/// While memory is short and somebody waits for it, agents that have nothing
/// to do end, but not one that only just finished. They come back with the
/// next message.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn agents_with_nothing_to_do_make_room() {
    for just_free in [Duration::ZERO, 10 * HUNG] {
        let (mut machine, is_short) = with_memory(stays);
        machine.turns.just_free = just_free;
        let lead = Lead::on(machine).await;
        for nth in 1..=2 {
            assert!(!lead.start(&format!("Part {nth}.")).await.is_error);
        }
        let threads = lead.threads();
        until("both are done", || {
            threads.iter().all(|t| is_free(&lead.daemon.core, &t.id))
        })
        .await;
        let programs = || crate::lock(&lead.machine.log).ran_on.len();
        let ended = || crate::lock(&lead.machine.log).ended;
        assert_eq!((programs(), ended()), (2, 0));
        lead.holds(true);
        is_short.store(true, Ordering::SeqCst);
        for nth in 3..=4 {
            assert!(!lead.start(&format!("Part {nth}.")).await.is_error);
        }
        if just_free.is_zero() {
            until("both have ended", || ended() == 2).await;
        } else {
            // It was looked several times.
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!(ended(), 0);
        }
        until("the third one works", || programs() == 3).await;
        lead.holds(false);
        is_short.store(false, Ordering::SeqCst);
        let went_on = lead.message(&threads[0], "Again.").await;
        assert!(!went_on.is_error, "{}", went_on.text);
        until("it is done again", || lead.turns(&threads[0].id).len() == 2).await;
        until("and rests", || is_free(&lead.daemon.core, &threads[0].id)).await;
        // The last part's, and one more for the first thread if it had none.
        let most = if just_free.is_zero() { 5 } else { 4 };
        until("all have theirs", || programs() >= most).await;
        assert_eq!(programs(), most);
    }
}

/// Works while the test holds it. Then something that it left running does
/// what the thread is called, as soon as the next message to it waits.
fn leaves(me: &Working, message: String) -> Doing<'_> {
    let what = me.core.load_thread(me.pass.thread()).unwrap().title;
    if !message.contains("Again") && what != "Works" {
        let me = me.clone();
        tokio::spawn(async move {
            let is_held = || me.core.turns.is_held(me.pass.thread());
            until("the next message waits", is_held).await;
            if what != "Ends" {
                me.events.send(HarnessEvent::TurnStarted);
            }
            me.events.send(HarnessEvent::Notice {
                level: loft_protocol::NoticeLevel::Info,
                text: "By itself.".to_owned(),
            });
            match what.as_str() {
                "Ends" => me.events.send(HarnessEvent::Exited {
                    code: Some(9),
                    stderr_tail: String::new(),
                }),
                "Wakes" => me.ends(TurnStatus::Completed),
                _ => {
                    until("it is its turn", || !is_held()).await;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    crate::lock(&me.log).heard.push("It was over.".to_owned());
                    me.ends(TurnStatus::Completed);
                }
            }
        });
    }
    stays(me, message)
}

/// What an agent does by itself while its next message waits isn't that
/// message's turn, and its message gets there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_waits_for_memory_is_never_lost() {
    for what in ["Ends", "Wakes", "Wakes for long"] {
        let (mut machine, is_short) = with_memory(leaves);
        machine.turns.just_free = 10 * HUNG;
        let lead = Lead::on(machine).await;
        assert!(!lead.start(what).await.is_error);
        let thread = lead.threads().remove(0);
        until("it is done", || is_free(&lead.daemon.core, &thread.id)).await;
        lead.holds(true);
        is_short.store(true, Ordering::SeqCst);
        assert!(!lead.start("Works").await.is_error);
        let sent = lead.message(&thread, "Again.").await;
        assert!(!sent.is_error, "{}", sent.text);
        let has_said = |text| {
            let said = lead.notices(&thread.id);
            said.iter().any(|(said, _)| said == text)
        };
        until("it did something by itself", || has_said("By itself.")).await;
        assert_eq!(lead.turns(&thread.id).len(), 2, "{what}");
        lead.holds(false);
        until("it is done", || is_free(&lead.daemon.core, &thread.id)).await;
        let turns = lead.turns(&thread.id);
        let ends: Vec<_> = turns.iter().map(|turn| turn.status).collect();
        assert_eq!(ends, [TurnStatus::Completed; 2], "{what}");
        assert!(has_said("Waited for memory to free up"), "{what}");
        let heard = crate::lock(&lead.machine.log).heard.clone();
        let last = heard.last().unwrap();
        assert!(last.contains("Again."), "{what}: {heard:?}");
        assert_eq!(heard.iter().filter(|m| m.contains("Again.")).count(), 1);
        assert_eq!(
            heard.contains(&"It was over.".to_owned()),
            what == "Wakes for long"
        );
    }
}

/// Nothing begins in a project that was put away while it waited: it is in
/// line again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_waits_in_a_project_that_is_put_away_doesnt_begin() {
    let (machine, is_short) = with_memory(stays);
    let lead = Lead::on(machine).await;
    lead.holds(true);
    is_short.store(true, Ordering::SeqCst);
    for nth in 1..=2 {
        assert!(!lead.start(&format!("Part {nth}.")).await.is_error);
    }
    until("the first one works", || lead.hears() == 1).await;
    let put_away = Request::ArchiveProject {
        project_id: lead.project.clone(),
        archived: true,
    };
    lead.daemon.core.handle(put_away).await.unwrap();
    lead.holds(false);
    let second = lead.threads().remove(1);
    until("it is in line", || lead.waiting(&second.id).len() == 1).await;
    until("both rest", || {
        let threads = lead.threads();
        threads.iter().all(|t| is_free(&lead.daemon.core, &t.id))
    })
    .await;
    let turn = lead.last_turn(&second.id).unwrap();
    assert_eq!(turn.status, TurnStatus::Interrupted);
    assert_eq!(lead.hears(), 1);
    // Nobody stopped it: it goes on with the project.
    let core = &lead.daemon.core;
    assert!(!core.is_stopped(&second.id));
    let back = Request::ArchiveProject {
        project_id: lead.project.clone(),
        archived: false,
    };
    core.handle(back).await.unwrap();
    until("it is done", || {
        let last = lead.last_turn(&second.id).unwrap();
        last.status == TurnStatus::Completed
    })
    .await;
    assert_eq!(lead.turns(&second.id).len(), 2);
    assert!(lead.waiting(&second.id).is_empty());
}

/// What an agent asks by itself while its next message waits is over with it:
/// a yes on that card is none to whatever asks next by the same name.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_question_from_before_the_message_that_waits_is_closed() {
    fn asks(me: &Working, title: &str) {
        me.events.send(HarnessEvent::RequestOpened {
            native_id: "0".to_owned(),
            kind: loft_protocol::RequestKind::ToolApproval,
            title: title.to_owned(),
            detail: json!({ "tool": "Shell", "input": { "command": title } }),
            options: vec![DecisionKind::AllowOnce, DecisionKind::Deny],
            related_item: None,
        });
    }
    fn hand(me: &Working, message: String) -> Doing<'_> {
        let title = me.core.load_thread(me.pass.thread()).unwrap().title;
        if title == "Works" {
            return stays(me, message);
        }
        if message.contains("Again") {
            return Box::pin(async {
                asks(me, "second");
                while !crate::lock(&me.log).decided.contains_key("0") {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
                "Done.".to_owned()
            });
        }
        let me = me.clone();
        tokio::spawn(async move {
            let is_held = || me.core.turns.is_held(me.pass.thread());
            until("the next message waits", is_held).await;
            me.events.send(HarnessEvent::TurnStarted);
            asks(&me, "first");
            let requests = || thread_snapshot(&me.core, me.pass.thread()).3;
            until("it is asked", || requests().len() == 1).await;
            if title == "Ends" {
                me.events.send(HarnessEvent::Exited {
                    code: Some(9),
                    stderr_tail: String::new(),
                });
            } else {
                me.ends(TurnStatus::Completed);
            }
        });
        Box::pin(async { "Done.".to_owned() })
    }
    for how in ["Ends", "Goes on"] {
        let (mut machine, is_short) = with_memory(hand);
        machine.turns.just_free = 10 * HUNG;
        let lead = Lead::on(machine).await;
        let core = &lead.daemon.core;
        assert!(!lead.start(how).await.is_error);
        let thread = lead.threads().remove(0);
        until("it is done", || is_free(core, &thread.id)).await;
        lead.holds(true);
        is_short.store(true, Ordering::SeqCst);
        assert!(!lead.start("Works").await.is_error);
        assert!(!lead.message(&thread, "Again.").await.is_error);
        let requests = || thread_snapshot(core, &thread.id).3;
        let is_open = |nth: usize| {
            let asked = requests();
            asked
                .get(nth)
                .is_some_and(|r| r.status == RequestStatus::Open)
        };
        until("it was asked and is over", || {
            !requests().is_empty() && !is_open(0)
        })
        .await;
        let status = core.load_thread(&thread.id).unwrap().status;
        assert_eq!(status, ThreadStatus::Running, "{how}");
        lead.holds(false);
        until("it asks again", || is_open(1)).await;
        let answer = |nth: usize| Request::RespondRequest {
            thread_id: thread.id.clone(),
            request_id: requests()[nth].id.clone(),
            decision: DecisionKind::AllowOnce,
            reply: None,
        };
        assert!(core.handle(answer(0)).await.is_err(), "{how}");
        assert!(is_open(1), "{how}");
        core.handle(answer(1)).await.unwrap();
        until("it is done", || is_free(core, &thread.id)).await;
    }
}

/// Stop ends what the agent does by itself too, and the turn is over once
/// that is.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stop_reaches_an_agent_that_works_by_itself_while_its_message_waits() {
    fn hand(me: &Working, message: String) -> Doing<'_> {
        let title = me.core.load_thread(me.pass.thread()).unwrap().title;
        if title == "Wakes" && !message.contains("Now") {
            let me = me.clone();
            tokio::spawn(async move {
                let is_held = || me.core.turns.is_held(me.pass.thread());
                until("the next message waits", is_held).await;
                me.events.send(HarnessEvent::TurnStarted);
                me.events.send(HarnessEvent::Notice {
                    level: loft_protocol::NoticeLevel::Info,
                    text: "By itself.".to_owned(),
                });
                until("it is told to stop", || crate::lock(&me.log).stops > 0).await;
                tokio::time::sleep(Duration::from_millis(20)).await;
                me.ends(TurnStatus::Interrupted);
            });
            return Box::pin(async { "Done.".to_owned() });
        }
        stays(me, message)
    }
    let (mut machine, is_short) = with_memory(hand);
    machine.turns.just_free = 10 * HUNG;
    let lead = Lead::on(machine).await;
    let core = &lead.daemon.core;
    assert!(!lead.start("Wakes").await.is_error);
    let thread = lead.threads().remove(0);
    until("it is done", || is_free(core, &thread.id)).await;
    lead.holds(true);
    is_short.store(true, Ordering::SeqCst);
    assert!(!lead.start("Works").await.is_error);
    assert!(!lead.message(&thread, "Again.").await.is_error);
    until("it goes on by itself", || {
        let said = lead.notices(&thread.id);
        said.iter().any(|(said, _)| said == "By itself.")
    })
    .await;
    let stop = Request::Interrupt {
        thread_id: thread.id.clone(),
    };
    core.handle(stop).await.unwrap();
    // (It hasn't ended yet.)
    assert_eq!(
        lead.last_turn(&thread.id).unwrap().status,
        TurnStatus::Running
    );
    until("it is stopped", || is_free(core, &thread.id)).await;
    assert_eq!(crate::lock(&lead.machine.log).stops, 1);
    lead.holds(false);
    lead.person(&thread.id, "Now.").await;
    until("it is done", || is_free(core, &thread.id)).await;
    let ends: Vec<_> = lead.turns(&thread.id).iter().map(|t| t.status).collect();
    let (done, stopped) = (TurnStatus::Completed, TurnStatus::Interrupted);
    assert_eq!(ends, [done, stopped, done]);
    let heard = crate::lock(&lead.machine.log).heard.clone();
    assert!(!heard.iter().any(|m| m.contains("Again.")), "{heard:?}");
}

/// A turn that an agent begins by itself is at work like the others.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_turn_that_begins_by_itself_has_a_place() {
    fn wakes(me: &Working, message: String) -> Doing<'_> {
        if me.core.load_thread(me.pass.thread()).unwrap().title == "Wakes" {
            let me = me.clone();
            tokio::spawn(async move {
                let thread = me.pass.thread().clone();
                until("its first turn is over", || is_free(&me.core, &thread)).await;
                me.events.send(HarnessEvent::TurnStarted);
                while crate::lock(&me.log).holds {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
                me.ends(TurnStatus::Completed);
            });
            return Box::pin(async { "Done.".to_owned() });
        }
        labour(me, message)
    }
    let (machine, is_short) = with_memory(wakes);
    let lead = Lead::on(machine).await;
    lead.holds(true);
    is_short.store(true, Ordering::SeqCst);
    assert!(!lead.start("Wakes").await.is_error);
    let first = lead.threads().remove(0).id;
    until("it goes on by itself", || lead.turns(&first).len() == 2).await;
    let second = lead.start("Works").await;
    assert!(second.text.contains("short on memory"), "{}", second.text);
    lead.holds(false);
    let second = lead.threads().remove(1).id;
    until("the other one is done", || {
        is_free(&lead.daemon.core, &second)
    })
    .await;
}

/// Threads whose program has to load wait for the few that load now, unless
/// the person writes to them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn who_waits_for_programs_that_load() {
    let (mut machine, _) = with_memory(stays);
    machine.turns.pace = 100 * HUNG;
    let lead = Lead::on(machine).await;
    assert!(!lead.start("There").await.is_error);
    let there = lead.threads().remove(0);
    let core = &lead.daemon.core;
    let is_done =
        |chat: &ThreadId, turns: usize| lead.turns(chat).len() == turns && is_free(core, chat);
    until("it is done", || is_done(&there.id, 1)).await;
    // Four that take for ever.
    let (tell, _told) = tokio::sync::mpsc::unbounded_channel();
    let tell = tell.downgrade();
    let _load: Vec<_> = (0..4)
        .map(|_| core.place_for_turn(&ThreadId::new(), true, &tell))
        .collect();
    // Its program is there.
    assert!(!lead.message(&there, "Go on.").await.is_error);
    until("it is done", || is_done(&there.id, 2)).await;
    // The person's own turn, in a thread that has none any more.
    core.stop_thread_actor(&there.id).await.unwrap();
    lead.person(&there.id, "And you?").await;
    until("it is done", || is_done(&there.id, 3)).await;
    // Nobody waits for these, until the person writes there.
    for (nth, writes) in [(1, "in line"), (2, "into it")] {
        let started = lead.start("Waits").await;
        assert!(!started.is_error, "{}", started.text);
        assert!(
            !started.text.contains("short on memory"),
            "{}",
            started.text
        );
        let waits = lead.threads().remove(nth).id;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(lead.last_turn(&waits).unwrap().status, TurnStatus::Running);
        assert!(lead.notices(&waits).is_empty(), "it goes in a moment");
        let (thread_id, text) = (waits.clone(), "Now.".to_owned());
        let write = if writes == "in line" {
            Request::Enqueue {
                thread_id,
                text,
                attachments: vec![],
                answers: None,
                reply: None,
            }
        } else {
            Request::Steer {
                thread_id,
                text,
                attachments: vec![],
                reply: None,
            }
        };
        core.handle(write).await.unwrap();
        until("it goes", || {
            is_free(core, &waits) && lead.waiting(&waits).is_empty()
        })
        .await;
    }
}

/// Once the threads went on for long without the person, the coordinator's
/// chat says so, once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_chat_says_that_notes_wait_for_the_person() {
    let lead = Lead::new(stays).await;
    lead.person_writes("Begin.").await;
    assert!(!lead.start("Part 1.").await.is_error);
    let thread = lead.threads().remove(0);
    let core = &lead.daemon.core;
    let mut nth = 0;
    while lead.notices(&lead.chat).is_empty() {
        nth += 1;
        assert!(nth < 100, "it goes on for ever");
        until("both rest", || {
            is_free(core, &thread.id) && is_free(core, &lead.chat)
        })
        .await;
        // (Three a minute.)
        tokio::time::sleep(Duration::from_secs(21) / SPEED).await;
        lead.message(&thread, &format!("Go on {nth}.")).await;
        tokio::time::sleep(Duration::from_secs(10) / SPEED).await;
    }
    let says = [(aere_inbox::THEY_WAIT.to_owned(), false)];
    assert_eq!(lead.notices(&lead.chat), says);
}

/// Threads that the coordinator starts by itself don't write to it for ever,
/// however many it starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn threads_started_for_threads_come_to_an_end() {
    let lead = Lead::new(rest).await;
    lead.person_writes("Begin.").await;
    let core = &lead.daemon.core;
    let mut went = 0;
    for nth in 1..=26 {
        assert!(!lead.start(&format!("Part {nth}.")).await.is_error);
        let thread = lead.threads().pop().unwrap();
        let (_key, agent) = crate::tests::agent_of(core, &thread.id);
        for what in ["this", "that"] {
            let ask = json!({ "question": format!("What about {what}?") });
            let asked = call(core, &agent, "ask_coordinator", ask).await;
            went += usize::from(!asked.is_error);
            until("the coordinator has it", || {
                is_free(core, &lead.chat) && lead.waiting(&lead.chat).is_empty()
            })
            .await;
        }
    }
    // Twice for the first one, which was for the person, and 40 for the rest.
    assert_eq!(went, 42);
}

/// Each of many threads has its own five places in the coordinator's line.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_that_writes_a_lot_keeps_nobody_from_the_coordinator() {
    let machine = Machine::new(stays, rest);
    let lead = Lead::on(machine).await;
    for nth in 1..=8 {
        assert!(!lead.start(&format!("Part {nth}.")).await.is_error);
    }
    let threads = lead.threads();
    until("they rest", || {
        threads.iter().all(|t| is_free(&lead.daemon.core, &t.id))
    })
    .await;
    lead.holds(true);
    lead.person_writes("Wait for me.").await;
    for thread in &threads {
        let (_key, agent) = crate::tests::agent_of(&lead.daemon.core, &thread.id);
        let ask = json!({ "question": format!("What about {}?", thread.title) });
        let asked = call(&lead.daemon.core, &agent, "ask_coordinator", ask).await;
        assert!(!asked.is_error, "{}", asked.text);
    }
    let core = &lead.daemon.core;
    let line = core.with_store(|s| s.queue(&lead.chat)).unwrap();
    assert_eq!(line.len(), 8);
    lead.holds(false);
}

impl Lead {
    async fn puts_away(&self, archived: bool) {
        let project_id = self.project.clone();
        let put = Request::ArchiveProject {
            project_id,
            archived,
        };
        self.daemon.core.handle(put).await.unwrap();
    }
}

/// Nobody writes again what a coordinator hadn't read when it was stopped: it
/// waits for the person's next message, and comes after that.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_a_stopped_coordinator_didnt_read_is_in_line_again() {
    fn hand(me: &Working, message: String) -> Doing<'_> {
        let title = me.core.load_thread(me.pass.thread()).unwrap().title;
        if title == "Works" {
            return stays(me, message);
        }
        Box::pin(async move {
            while !crate::lock(&me.log).decided.contains_key("done") {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            let report = json!({ "text": "Half of it.", "done": true });
            let told = me.call("report", report).await;
            assert!(!told.is_error, "{}", told.text);
            "Done.".to_owned()
        })
    }
    let (machine, is_short) = with_memory(hand);
    let lead = Lead::on(machine).await;
    let core = &lead.daemon.core;
    lead.person_writes("Begin.").await;
    until("the coordinator rests", || is_free(core, &lead.chat)).await;
    lead.holds(true);
    assert!(!lead.start("Reports").await.is_error);
    assert!(!lead.start("Works").await.is_error);
    until("both work", || lead.hears() == 3).await;
    is_short.store(true, Ordering::SeqCst);
    let go = ("done".to_owned(), DecisionKind::AllowOnce);
    crate::lock(&lead.machine.log).decided.extend([go]);
    until("its news wait", || core.turns.is_held(&lead.chat)).await;
    lead.stops(&lead.chat).await;
    let stopped = lead.last_turn(&lead.chat).unwrap();
    assert_eq!(stopped.status, TurnStatus::Interrupted);
    let waiting = lead.waiting(&lead.chat);
    assert!(
        waiting.len() == 1 && waiting[0].contains("Half of it."),
        "{waiting:?}"
    );
    let heard = |text: &str| {
        let heard = crate::lock(&lead.machine.log).heard.clone();
        let at = heard.iter().position(|heard| heard.contains(text));
        at.map(|at| (at, heard.iter().filter(|m| m.contains(text)).count()))
    };
    lead.holds(false);
    let works = lead.threads().remove(1);
    until("the other thread is done", || is_free(core, &works.id)).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(heard("Half of it."), None);
    lead.person_writes("Go on.").await;
    until("it has all", || {
        heard("Half of it.").is_some() && lead.waiting(&lead.chat).is_empty()
    })
    .await;
    let ((asked, _), (told, times)) = (heard("Go on.").unwrap(), heard("Half of it.").unwrap());
    assert!(asked < told);
    assert_eq!(times, 1);
}

impl Lead {
    /// Thread `thread` asks the coordinator something.
    async fn has_question(&self, thread: &Thread, question: &str) {
        let (_key, agent) = crate::tests::agent_of(&self.daemon.core, &thread.id);
        let ask = json!({ "question": question });
        let asked = call(&self.daemon.core, &agent, "ask_coordinator", ask).await;
        assert!(!asked.is_error, "{}", asked.text);
    }

    /// How often agents got a message that has `text` in it.
    fn times_heard(&self, text: &str) -> usize {
        let log = crate::lock(&self.machine.log);
        log.heard.iter().filter(|m| m.contains(text)).count()
    }
}

/// Says that its chat is long, and makes it shorter once the test lets it.
fn shortens(me: &Working, message: String) -> Doing<'_> {
    Box::pin(async move {
        while message == "/compact" && crate::lock(&me.log).holds {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        me.events
            .send(HarnessEvent::ContextUsed(loft_protocol::ContextUse {
                tokens: 1000,
                window: None,
            }));
        "Done.".to_owned()
    })
}

/// The same where the person says no to the project's files, or stops it while
/// the chat is made shorter first.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_a_coordinator_didnt_get_is_kept_wherever_it_was_on_its_way() {
    for how in ["files", "setup", "shorter"] {
        let (mut script, is_made_shorter) = (rest as Script, how == "shorter");
        if is_made_shorter {
            script = shortens;
        }
        let mut machine = Machine::new(script, rest);
        machine.makes_shorter = is_made_shorter;
        let lead = Lead::on(machine).await;
        let core = &lead.daemon.core;
        lead.person_writes("Begin.").await;
        assert!(!lead.start("Look.").await.is_error);
        let thread = lead.threads().remove(0);
        until("it heard of the thread", || {
            lead.times_heard("finished its turn") == 1 && is_free(core, &lead.chat)
        })
        .await;
        if !is_made_shorter {
            if how == "files" {
                let hook = loft_harness::Brought {
                    file: "a.json".into(),
                    name: "hook".into(),
                    what: "serve".into(),
                    whole: Some("serve".into()),
                    is_cut: false,
                };
                crate::lock(&lead.machine.log).brings.push(hook);
                core.rest_all(&HarnessId(LEAD.into())).await;
            } else {
                // Its folder counts as a worktree that isn't set up yet.
                core.stop_thread_actor(&lead.chat).await.unwrap();
                let mut chat = core.load_thread(&lead.chat).unwrap();
                chat.workspace = loft_protocol::ThreadWorkspace::Worktree {
                    path: chat.cwd.clone(),
                    branch: "work".into(),
                    base: "main".into(),
                };
                core.save_thread(&chat).unwrap();
                let store = crate::lock(&core.store);
                store.set_setup(&lead.chat, Some("exit 0")).unwrap();
            }
            lead.has_question(&thread, "Oak or pine?").await;
            let asked = || {
                let requests = thread_snapshot(core, &lead.chat).3;
                let mut open = requests.into_iter();
                open.find(|r| r.status == RequestStatus::Open)
            };
            until("the person is asked", || asked().is_some()).await;
            let asked = asked().unwrap();
            assert_eq!(asked.title.contains("setup"), how == "setup", "{asked:?}");
            let respond = Request::RespondRequest {
                thread_id: lead.chat.clone(),
                request_id: asked.id,
                decision: DecisionKind::DenyAndStop,
                reply: None,
            };
            core.handle(respond).await.unwrap();
            until("it is stopped", || is_free(core, &lead.chat)).await;
            crate::lock(&lead.machine.log).brings.clear();
        } else {
            lead.holds(true);
            let before = lead.times_heard("/compact");
            lead.has_question(&thread, "Oak or pine?").await;
            until("it is made shorter", || {
                lead.times_heard("/compact") > before
            })
            .await;
            lead.stops(&lead.chat).await;
        }
        let last = lead.last_turn(&lead.chat).unwrap();
        assert_eq!(last.status, TurnStatus::Interrupted, "{how}");
        assert_eq!(lead.waiting(&lead.chat), ["Oak or pine?"], "{how}");
        assert_eq!(lead.times_heard("Oak or pine?"), 0, "{how}");
    }
}

/// What is written into a turn that the person has stopped, whose message still
/// waits for the chat to be made shorter, isn't lost with it: it goes next.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_written_during_a_stop_goes_next() {
    let mut machine = Machine::new(shortens, rest);
    machine.makes_shorter = true;
    let lead = Lead::on(machine).await;
    let core = &lead.daemon.core;
    lead.person_writes("Begin.").await;
    until("it rests", || is_free(core, &lead.chat)).await;
    lead.holds(true);
    lead.person_writes("One.").await;
    until("it is made shorter", || lead.times_heard("/compact") == 1).await;
    let thread_id = || lead.chat.clone();
    let writes = |text: &str| Request::Steer {
        thread_id: thread_id(),
        text: text.to_owned(),
        attachments: vec![],
        reply: None,
    };
    // Before the Stop it goes with the message it was written to.
    core.handle(writes("Two.")).await.unwrap();
    assert!(lead.waiting(&lead.chat).is_empty());
    crate::lock(&lead.machine.log).is_slow_to_stop = true;
    let stop = Request::Interrupt {
        thread_id: thread_id(),
    };
    core.handle(stop).await.unwrap();
    core.handle(writes("Three.")).await.unwrap();
    assert_eq!(lead.waiting(&lead.chat), ["Three."]);
    let id = core.with_store(|s| s.queue(&lead.chat)).unwrap()[0].id;
    let now = Request::SendQueued {
        thread_id: thread_id(),
        id,
    };
    assert_eq!(
        core.handle(now).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    assert!(!is_free(core, &lead.chat));
    // It is the next turn's, as what the person writes during any Stop.
    lead.holds(false);
    crate::lock(&lead.machine.log).is_slow_to_stop = false;
    until("it goes next", || lead.times_heard("Three.") == 1).await;
    until("it rests", || is_free(core, &lead.chat)).await;
    let turns = core.with_store(|s| s.turns(&lead.chat)).unwrap();
    let ends: Vec<_> = turns.iter().map(|t| t.status).collect();
    let done = TurnStatus::Completed;
    assert_eq!(ends, [done, TurnStatus::Interrupted, done]);
    assert_eq!(lead.times_heard("One.") + lead.times_heard("Two."), 0);
    assert_eq!(lead.times_heard("Three."), 1);
    assert!(lead.waiting(&lead.chat).is_empty());
}

/// The engine ends right after a Stop, before the agent has: nobody goes on
/// with what was stopped, nor is any of it given twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stop_outlives_the_engine() {
    /// Whatever it is told, it does something by itself then, for ever.
    fn goes_on(me: &Working, message: String) -> Doing<'_> {
        let title = me.core.load_thread(me.pass.thread()).unwrap().title;
        if title == "Works" || message.contains("Go on.") {
            return stays(me, message);
        }
        let me = me.clone();
        tokio::spawn(async move {
            let is_held = || me.core.turns.is_held(me.pass.thread());
            until("the next message waits", is_held).await;
            me.events.send(HarnessEvent::TurnStarted);
            me.events.send(HarnessEvent::ItemStarted {
                native_id: "own".to_owned(),
                parent: None,
                body: ItemBody::AssistantMessage {
                    text: "By itself.".to_owned(),
                },
            });
            me.events.send(HarnessEvent::ItemCompleted {
                native_id: "own".to_owned(),
                body: None,
                tool_result: None,
                status: ItemStatus::Completed,
            });
        });
        Box::pin(async { "Done.".to_owned() })
    }
    let (mut machine, is_short) = with_memory(goes_on);
    machine.scripts[0].1 = goes_on;
    machine.turns.just_free = 10 * HUNG;
    let lead = Lead::on(machine).await;
    let core = &lead.daemon.core;
    lead.person_writes("Begin.").await;
    assert!(!lead.start("Look.").await.is_error);
    let thread = lead.threads().remove(0);
    until("it heard of the thread", || {
        lead.times_heard("finished its turn") == 1 && is_free(core, &lead.chat)
    })
    .await;
    lead.holds(true);
    is_short.store(true, Ordering::SeqCst);
    assert!(!lead.start("Works").await.is_error);
    lead.has_question(&thread, "Oak or pine?").await;
    assert!(!lead.message(&thread, "Again.").await.is_error);
    for chat in [&lead.chat, &thread.id] {
        until("it does something by itself", || {
            let items = core.with_store(|s| s.items(chat)).unwrap();
            items.iter().any(
                |i| matches!(&i.body, ItemBody::AssistantMessage { text } if text == "By itself."),
            )
        })
        .await;
        let thread_id = chat.clone();
        core.handle(Request::Interrupt { thread_id }).await.unwrap();
        assert!(!is_free(core, chat));
        assert!(lead.waiting(chat).is_empty());
    }
    is_short.store(false, Ordering::SeqCst);
    lead.holds(false);
    let (chat, thread) = (lead.chat.clone(), thread.id);
    let lead = lead.again().await;
    let core = &lead.daemon.core;
    until("all rest", || {
        lead.threads().iter().all(|t| is_free(core, &t.id)) && is_free(core, &chat)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    for chat in [&chat, &thread] {
        let last = lead.last_turn(chat).unwrap();
        assert_eq!((last.status, last.error), (TurnStatus::Interrupted, None));
    }
    assert_eq!(lead.waiting(&thread), [""; 0]);
    assert_eq!(lead.waiting(&chat), ["Oak or pine?"]);
    assert_eq!(
        (lead.times_heard("Oak or pine?"), lead.times_heard("Again.")),
        (0, 0)
    );
    lead.person_writes("Go on.").await;
    until("it has all", || {
        lead.times_heard("Oak or pine?") == 1 && lead.waiting(&chat).is_empty()
    })
    .await;
    // Nor is the coordinator told that the thread was cut off.
    tokio::time::sleep(Duration::from_millis(100)).await;
    until("it is done", || is_free(core, &chat)).await;
    assert_eq!(lead.times_heard("Oak or pine?"), 1);
    assert_eq!(lead.times_heard("Aere restarted while"), 0);
}

/// "Send now" lets an agent's message go to a chat that may do more, once: a
/// message that was stopped before it was read waits for the person again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_was_sent_now_and_stopped_needs_the_person_again() {
    fn hand(me: &Working, message: String) -> Doing<'_> {
        if message.contains("Begin.") || message.contains("Go on.") {
            return stays(me, message);
        }
        toil(me, message)
    }
    let from = |name: &str, mode: PermissionMode| Outgoing {
        from: Some(MessageFrom::OtherProject {
            name: name.to_owned(),
            thread: None,
            answers: false,
            may_answer: false,
        }),
        most: Some(Writer {
            agent: HarnessId(LEAD.into()),
            mode: Some(mode),
            mode_id: None,
        }),
        ..Outgoing::typed(format!("From {name}."), Vec::new())
    };
    for how in [
        "one",
        "now",
        "ends",
        "joins, ends",
        "joins",
        "put away",
        "put away, ends",
        "joins, put away",
    ] {
        let is = |what: &str| how.contains(what);
        let mut machine = Machine::new(hand, hand);
        machine.turns.just_free = 10 * HUNG;
        let is_short = Arc::new(AtomicBool::new(false));
        let memory = is_short.clone();
        machine.turns.is_short_of_memory = Arc::new(move || memory.load(Ordering::SeqCst));
        machine.turns.look_again = Duration::from_millis(10);
        let lead = Lead::on(machine).await;
        let core = &lead.daemon.core;
        lead.mode(&lead.chat, PermissionMode::ReadOnly).await;
        lead.holds(true);
        lead.person_writes("Begin.").await;
        let deliver = async |message| {
            let deliver = |reply| ThreadCmd::Deliver {
                message,
                room: Room::Queue(aere_tools::limits::QUEUED),
                step: None,
                reply,
            };
            core.thread_call(&lead.chat, deliver).await.unwrap();
        };
        let reads = from("Site", PermissionMode::ReadOnly);
        deliver(reads.clone()).await;
        lead.mode(&lead.chat, PermissionMode::FullAccess).await;
        // While one works, the next waits for memory.
        assert!(!lead.start("Works").await.is_error);
        lead.holds(false);
        until("it rests", || is_free(core, &lead.chat)).await;
        let line = || core.with_store(|s| s.queue(&lead.chat)).unwrap();
        until("it waits for the person", || {
            line().first().is_some_and(|m| m.is_held)
        })
        .await;
        is_short.store(true, Ordering::SeqCst);
        let (thread_id, id) = (lead.chat.clone(), line()[0].id);
        let does_all = from("Shop", PermissionMode::FullAccess);
        if is("joins") {
            // Its turn is that of another agent, which may do more.
            deliver(does_all.clone()).await;
            until("that waits for memory", || core.turns.is_held(&lead.chat)).await;
        }
        core.handle(if is("now") {
            let first = Some(id);
            Request::SendQueueNow { thread_id, first }
        } else {
            Request::SendQueued { thread_id, id }
        })
        .await
        .unwrap();
        until("it waits for memory", || core.turns.is_held(&lead.chat)).await;
        assert!(line().is_empty(), "{how}");
        if is("put away") {
            lead.puts_away(true).await;
        } else if is("ends") {
            // As when Aere ends before the agent, which is at something, has.
            let mut stopped = core.load_thread(&lead.chat).unwrap();
            stopped.stopped_at_ms = Some(loft_store::now_ms());
            let stopped = Event::ThreadUpdated { thread: stopped };
            core.commit(vec![stopped]).unwrap();
        } else {
            lead.stops(&lead.chat).await;
        }
        let lead = if is("ends") { lead.again().await } else { lead };
        let core = &lead.daemon.core;
        is_short.store(false, Ordering::SeqCst);
        until("it is in line", || !lead.waiting(&lead.chat).is_empty()).await;
        let line = core.with_store(|s| s.queue(&lead.chat)).unwrap();
        let limits: Vec<_> = line.iter().map(|m| (m.most.clone(), m.is_held)).collect();
        let mut expected = vec![(reads.most, true)];
        if is("joins") && !is("put away") {
            expected.insert(0, (does_all.most, false));
        }
        assert_eq!(limits, expected, "{how}");
        if is("put away") {
            lead.puts_away(false).await;
        } else {
            lead.person_writes("Go on.").await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        if !is("joins") {
            until("it rests", || is_free(core, &lead.chat)).await;
        }
        assert_eq!(lead.times_heard("From Site."), 0, "{how}");
        let waits = lead.waiting(&lead.chat);
        assert!(waits.last().unwrap().contains("From Site."), "{how}");
    }
}

/// What changed of the agent while a message waits counts for that message.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_that_waits_goes_to_the_agent_as_it_is_by_then() {
    for what in ["effort", "key"] {
        let (mut machine, is_short) = with_memory(stays);
        if what == "effort" {
            let model = ModelInfo {
                id: "opus".into(),
                display_name: "Opus".into(),
                is_default: true,
                efforts: vec!["high".into()],
                ..ModelInfo::default()
            };
            let mut log = crate::lock(&machine.log);
            log.offers.insert(LEAD, vec![model.clone()]);
            log.offers.insert(HAND, vec![model]);
        }
        machine.turns.just_free = 10 * HUNG;
        let lead = Lead::on(machine).await;
        let core = &lead.daemon.core;
        assert!(!lead.start("Look.").await.is_error);
        let thread = lead.threads().remove(0);
        until("it is done", || is_free(core, &thread.id)).await;
        lead.holds(true);
        is_short.store(true, Ordering::SeqCst);
        assert!(!lead.start("Works").await.is_error);
        assert!(!lead.message(&thread, "Again.").await.is_error);
        until("it waits", || core.turns.is_held(&thread.id)).await;
        if what == "effort" {
            let set = Request::SetEffort {
                thread_id: thread.id.clone(),
                effort: Some("high".to_owned()),
                agent: None,
            };
            core.handle(set).await.unwrap();
        } else {
            core.rest_all(&thread.harness).await;
        }
        let programs = || crate::lock(&lead.machine.log).efforts.clone();
        assert_eq!(programs().len(), 2, "{what}");
        lead.holds(false);
        until("it is done", || is_free(core, &thread.id)).await;
        let programs = programs();
        assert_eq!(programs.len(), 3, "{what}");
        let effort = (what == "effort").then(|| "high".to_owned());
        assert_eq!(programs[2], effort);
        let heard = crate::lock(&lead.machine.log).heard.clone();
        assert_eq!(heard.iter().filter(|m| m.contains("Again.")).count(), 1);
        let last = lead.last_turn(&thread.id).unwrap();
        assert_eq!(last.status, TurnStatus::Completed);
    }
}

/// "Send now" is the person's word: the turn ahead of what they send waits for
/// no other thread's program.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_the_person_sends_now_waits_for_no_program() {
    let (mut machine, _) = with_memory(stays);
    machine.turns.pace = 100 * HUNG;
    let lead = Lead::on(machine).await;
    let core = &lead.daemon.core;
    let (tell, _told) = tokio::sync::mpsc::unbounded_channel();
    let tell = tell.downgrade();
    let _load: Vec<_> = (0..4)
        .map(|_| core.place_for_turn(&ThreadId::new(), true, &tell))
        .collect();
    for (nth, how) in ["all of it", "one"].into_iter().enumerate() {
        assert!(!lead.start("Waits").await.is_error);
        let thread = lead.threads().remove(nth);
        assert!(!lead.message(&thread, "And this.").await.is_error);
        until("it is in line", || lead.waiting(&thread.id).len() == 1).await;
        let queue = core.with_store(|s| s.queue(&thread.id)).unwrap();
        let (thread_id, id) = (thread.id.clone(), queue[0].id);
        let send = if how == "one" {
            Request::SendQueued { thread_id, id }
        } else {
            let first = Some(id);
            Request::SendQueueNow { thread_id, first }
        };
        assert!(!is_free(core, &thread.id));
        core.handle(send).await.unwrap();
        until("it goes", || {
            is_free(core, &thread.id) && lead.waiting(&thread.id).is_empty()
        })
        .await;
    }
}

/// Stopped just as what the agent did by itself ends, however that ends: the
/// message is not called done, and nothing goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stop_counts_when_the_agent_is_done_at_that_moment() {
    fn hand(me: &Working, message: String) -> Doing<'_> {
        let title = me.core.load_thread(me.pass.thread()).unwrap().title;
        if title == "Works" {
            return stays(me, message);
        }
        let me = me.clone();
        tokio::spawn(async move {
            let is_held = || me.core.turns.is_held(me.pass.thread());
            until("the next message waits", is_held).await;
            me.events.send(HarnessEvent::TurnStarted);
            me.events.send(HarnessEvent::Notice {
                level: loft_protocol::NoticeLevel::Info,
                text: "By itself.".to_owned(),
            });
            until("it is stopped", || crate::lock(&me.log).stops > 0).await;
            match title.as_str() {
                "Ends" => me.events.send(HarnessEvent::Exited {
                    code: Some(9),
                    stderr_tail: String::new(),
                }),
                "Fails" => me.ends(TurnStatus::Failed),
                _ => me.ends(TurnStatus::Completed),
            }
        });
        Box::pin(async { "Done.".to_owned() })
    }
    for how in ["Is done", "Fails", "Ends"] {
        let (mut machine, is_short) = with_memory(hand);
        machine.turns.just_free = 10 * HUNG;
        let lead = Lead::on(machine).await;
        let core = &lead.daemon.core;
        assert!(!lead.start(how).await.is_error);
        let thread = lead.threads().remove(0);
        until("it is done", || is_free(core, &thread.id)).await;
        lead.holds(true);
        is_short.store(true, Ordering::SeqCst);
        assert!(!lead.start("Works").await.is_error);
        assert!(!lead.message(&thread, "Again.").await.is_error);
        until("it goes on by itself", || {
            let said = lead.notices(&thread.id);
            said.iter().any(|(said, _)| said == "By itself.")
        })
        .await;
        assert!(!lead.message(&thread, "And again.").await.is_error);
        until("it is in line", || lead.waiting(&thread.id).len() == 1).await;
        lead.stops(&thread.id).await;
        until("it is stopped", || is_free(core, &thread.id)).await;
        let last = lead.last_turn(&thread.id).unwrap();
        assert_eq!(last.status, TurnStatus::Interrupted, "{how}");
        lead.holds(false);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(lead.waiting(&thread.id), ["And again."], "{how}");
        assert_eq!(lead.turns(&thread.id).len(), 2, "{how}");
        let status = core.load_thread(&thread.id).unwrap().status;
        assert_eq!(status, ThreadStatus::Idle, "{how}");
    }
}

/// The engine ends while a message waits: it is given again, also when its
/// agent did something by itself meanwhile, and also when the project is put
/// away and comes back only after that.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_waits_outlives_the_engine() {
    fn hand(me: &Working, message: String) -> Doing<'_> {
        let title = me.core.load_thread(me.pass.thread()).unwrap().title;
        if title == "Works" || message.contains("Again") {
            return stays(me, message);
        }
        let me = me.clone();
        tokio::spawn(async move {
            let is_held = || me.core.turns.is_held(me.pass.thread());
            until("the next message waits", is_held).await;
            me.events.send(HarnessEvent::TurnStarted);
            me.events.send(HarnessEvent::ItemStarted {
                native_id: "own".to_owned(),
                parent: None,
                body: ItemBody::ToolCall {
                    tool: "Bash".to_owned(),
                    tool_kind: ToolKind::Command,
                    title: "make".to_owned(),
                    input: json!({ "command": "make" }),
                    output: None,
                    is_error: false,
                    images: vec![],
                },
            });
        });
        Box::pin(async { "Done.".to_owned() })
    }
    for is_put_away in [false, true] {
        let (mut machine, is_short) = with_memory(hand);
        machine.turns.just_free = 10 * HUNG;
        let lead = Lead::on(machine).await;
        assert!(!lead.start("Look.").await.is_error);
        let thread = lead.threads().remove(0);
        until("it is done", || is_free(&lead.daemon.core, &thread.id)).await;
        lead.holds(true);
        is_short.store(true, Ordering::SeqCst);
        assert!(!lead.start("Works").await.is_error);
        assert!(!lead.message(&thread, "Again.").await.is_error);
        until("it does something by itself", || {
            let items = lead.daemon.core.with_store(|s| s.items(&thread.id));
            (items.unwrap().iter()).any(|i| matches!(i.body, ItemBody::ToolCall { .. }))
        })
        .await;
        if is_put_away {
            lead.puts_away(true).await;
        }
        is_short.store(false, Ordering::SeqCst);
        lead.holds(false);
        let lead = lead.again().await;
        let core = &lead.daemon.core;
        let heard = || {
            let heard = crate::lock(&lead.machine.log).heard.clone();
            heard.iter().filter(|m| m.contains("Again.")).count()
        };
        if is_put_away {
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert_eq!((heard(), lead.waiting(&thread.id).len()), (0, 1));
            lead.puts_away(false).await;
        }
        until("it has it", || heard() == 1 && is_free(core, &thread.id)).await;
        let last = lead.last_turn(&thread.id).unwrap();
        assert_eq!(last.status, TurnStatus::Completed);
    }
}

/// A folder that git hangs in holds up neither its thread nor the others.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_that_git_hangs_in_holds_nobody_up() {
    let mut machine = Machine::new(rest, rest);
    machine.git_wait = Duration::from_secs(2);
    let lead = Lead::on(machine).await;
    let work = lead.machine.path("folders");
    let mut folders = Vec::new();
    for nth in 0..=crate::project_tools::LOOKS_AT_ONCE {
        let folder = work.join(nth.to_string());
        std::fs::create_dir_all(folder.join("new")).unwrap();
        crate::tests::git(&folder, &["init", "-b", "main"]);
        std::fs::write(folder.join("a.txt"), "a").unwrap();
        if nth < crate::project_tools::LOOKS_AT_ONCE {
            let pipe = folder.join("new/.gitignore");
            let pipe = std::process::Command::new("mkfifo").arg(pipe).status();
            assert!(pipe.unwrap().success());
        }
        folders.push(folder);
    }
    let healthy = folders.last().unwrap().clone();
    let began = std::time::Instant::now();
    let found = lead.daemon.core.uncommitted(folders).await;
    assert_eq!(found.into_keys().collect::<Vec<_>>(), [healthy]);
    assert!(began.elapsed() < Duration::from_secs(8));
}
