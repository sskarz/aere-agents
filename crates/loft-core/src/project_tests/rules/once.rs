// Added for Aere Agents.
//! The person hears once, when the work is done: what the engine writes down for that, and what stays of it when it ends in between.
//! The rules themselves are the inbox's (`aere-inbox`, `tests/inbox/once.rs`).

use super::*;
use loft_protocol::{Folding, Item};

/// Ten minutes in six seconds: no thread here works that long, however busy the computer is.
const SLOWER: u32 = SPEED / 10;

/// Its third turn ends with `last`.
fn ends_with<'a>(me: &'a Working, last: &'static str) -> Doing<'a> {
    Box::pin(async move {
        let nth = me.mind(|m| {
            m.tries += 1;
            m.tries
        });
        if nth == 3 { last } else { "Done." }.to_owned()
    })
}

fn breaks(me: &Working, _: String) -> Doing<'_> {
    ends_with(me, FAILS)
}

fn is_silent(me: &Working, _: String) -> Doing<'_> {
    ends_with(me, "")
}

/// Looks at its list when it is told of a thread, and waits before it answers as long as it is told to.
fn looks(me: &Working, message: String) -> Doing<'_> {
    Box::pin(async move {
        if message.contains("Oak is best.") {
            me.call("list_threads", json!({})).await;
            while crate::lock(&me.log).holds {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        }
        "Done.".to_owned()
    })
}

impl Lead {
    async fn slower(lead: Script) -> Self {
        let mut machine = Machine::new(lead, obey);
        machine.speed = SLOWER;
        let lead = Self::on(machine).await;
        lead.person_writes("Begin.").await;
        lead.rests(&lead.chat).await;
        lead
    }

    /// One of its threads is done, another works. The coordinator said what it makes of that, and it is folded.
    async fn with_a_folded_answer() -> (Self, ThreadId) {
        Self::folded_by(obey).await
    }

    /// The turn that would have told that all of them are done failed.
    async fn that_failed_to_tell() -> Self {
        let (lead, _) = Self::folded_by(breaks).await;
        lead.log(|log| log.holds = false);
        let is_failed = || lead.newest_turn().status == TurnStatus::Failed;
        until("it fails", is_failed).await;
        assert_eq!(lead.marks(), [true, false]);
        lead
    }

    fn newest_turn(&self) -> loft_protocol::Turn {
        self.turns(&self.chat).pop().unwrap()
    }

    async fn folded_by(lead: Script) -> (Self, ThreadId) {
        let lead = Self::slower(lead).await;
        lead.log(|log| log.holds = true);
        let waits = lead.thread("do: wait").await.id;
        lead.thread("do: report Oak is best.").await;
        lead.told_of("Oak is best.").await;
        assert_eq!(
            (lead.marks(), lead.folded_and_shown()),
            (vec![true], (1, 1))
        );
        (lead, waits)
    }

    /// Without a word from the thread.
    async fn archives(&self, thread_id: ThreadId) {
        let force = true;
        let archive = Request::ArchiveThread { thread_id, force };
        self.core().handle(archive).await.unwrap();
    }

    /// Long enough for news to get to the coordinator.
    async fn a_minute(&self) {
        tokio::time::sleep(Duration::from_secs(60) / SLOWER).await;
    }

    fn items(&self) -> Vec<Item> {
        self.core().with_store(|s| s.items(&self.chat)).unwrap()
    }

    /// Of each message of Aere's own, whether the answer to it is folded.
    fn marks(&self) -> Vec<bool> {
        let of = |item: Item| match item.body {
            ItemBody::UserMessage {
                from: Some(MessageFrom::Updates { folds_answer }),
                ..
            } => Some(folds_answer),
            _ => None,
        };
        self.items().into_iter().filter_map(of).collect()
    }

    /// How many of the coordinator's answers are folded, and how many show.
    fn folded_and_shown(&self) -> (usize, usize) {
        let mut folding = Folding::default();
        let items = self.items();
        let answers = items.iter().filter_map(|item| {
            let is_folded = folding.takes(item);
            matches!(item.body, ItemBody::AssistantMessage { .. }).then_some(is_folded)
        });
        let (folded, shown): (Vec<bool>, Vec<bool>) = answers.partition(|is| *is);
        (folded.len(), shown.len())
    }

    async fn told_of(&self, text: &str) {
        until("it is told", || {
            updates(self.core(), &self.chat).contains(text)
        })
        .await;
        self.rests(&self.chat).await;
    }
}

/// What the coordinator writes while another thread works is folded, and what it writes when all are done isn't.
#[tokio::test]
async fn only_the_answer_to_the_last_of_them_shows() {
    let (lead, _) = Lead::with_a_folded_answer().await;
    let lead = lead.again().await;
    assert_eq!(lead.marks(), [true], "it is kept");
    lead.log(|log| log.holds = false);
    until("it is told of the other", || lead.marks().len() == 2).await;
    lead.rests(&lead.chat).await;
    let shows = (lead.marks(), lead.folded_and_shown());
    assert_eq!(shows, (vec![true, false], (1, 2)));
}

/// It was at work on news that is folded when the engine ended: what it goes on with is folded too.
#[tokio::test]
async fn a_folded_answer_that_was_cut_off_stays_folded() {
    let lead = Lead::slower(looks).await;
    lead.log(|log| log.holds = true);
    lead.thread("do: wait").await;
    lead.thread("do: report Oak is best.").await;
    let looked = |item: &Item| matches!(&item.body, ItemBody::ToolCall { .. });
    until("it looks", || lead.items().iter().any(looked)).await;
    let lead = lead.again().await;
    let is_cut_off = |item: &Item| matches!(&item.body, ItemBody::UserMessage { text, .. } if text == crate::projects::CUT_OFF);
    until("it goes on", || lead.items().iter().any(is_cut_off)).await;
    assert_eq!(lead.marks(), [true, true]);
    lead.log(|log| log.holds = false);
}

/// The last thread goes with nothing to say: what the coordinator wrote last stands in the chat, and it isn't asked again.
#[tokio::test]
async fn nothing_more_to_say_unfolds_what_was_said_last() {
    let (lead, waits) = Lead::with_a_folded_answer().await;
    let turns = lead.turns(&lead.chat).len();
    lead.archives(waits).await;
    until("it shows", || lead.marks() == [false]).await;
    assert_eq!(lead.folded_and_shown(), (0, 2));
    let lead = lead.again().await;
    lead.a_minute().await;
    assert_eq!(lead.folded_and_shown(), (0, 2));
    assert_eq!(lead.turns(&lead.chat).len(), turns);
}

/// It said nothing to the news after that. That is no reason to fold what it says next.
#[tokio::test]
async fn what_unfolds_leaves_nothing_folded_after_it() {
    let (lead, waits) = Lead::folded_by(is_silent).await;
    lead.thread("do: report Pine is cheaper.").await;
    lead.told_of("Pine is cheaper.").await;
    assert_eq!(lead.marks(), [true, true]);
    lead.archives(waits).await;
    until("it shows", || lead.marks() == [false, false]).await;
    assert!(!Folding::after(&lead.items()));
}

/// What it says when the person has it try again is what it would have said: it isn't told a second time.
#[tokio::test]
async fn a_turn_that_is_tried_again_says_it_once() {
    let lead = Lead::that_failed_to_tell().await;
    let retry = Request::RetryTurn {
        thread_id: lead.chat.clone(),
        turn_id: lead.newest_turn().id,
    };
    lead.core().handle(retry).await.unwrap();
    lead.rests(&lead.chat).await;
    assert_eq!(lead.newest_turn().status, TurnStatus::Completed);
    lead.a_minute().await;
    assert_eq!(lead.marks(), [true, false, false]);
}

/// The chat that comes back is owed what it was, and the empty one that stood there meanwhile takes nothing of it along.
#[tokio::test]
async fn a_chat_that_was_deleted_and_came_back_still_shows_it() {
    let (lead, waits) = Lead::with_a_folded_answer().await;
    let deletion = lead.doom(lead.its_chat()).await;
    lead.undo(&deletion).await.unwrap();
    assert_eq!(lead.coordinator(), lead.chat);
    lead.archives(waits).await;
    until("it shows", || lead.marks() == [false]).await;
}

/// A new chat owes nobody what the one before was asked.
#[tokio::test]
async fn a_new_chat_isnt_asked_for_what_the_old_one_owed() {
    let lead = Lead::that_failed_to_tell().await;
    lead.doom(lead.its_chat()).await;
    lead.gone().await;
    let new = lead.coordinator();
    assert_ne!(new, lead.chat);
    lead.a_minute().await;
    assert_eq!(lead.turns(&new).len(), 0);
    // It is told of the next as any chat is.
    let thread = newest_thread(lead.core(), &lead.project).id;
    lead.person(&thread, "do: report Pine is cheaper.").await;
    let hears = || updates(lead.core(), &new).contains("Pine is cheaper.");
    until("it is told", hears).await;
}

/// A thread that can't go on isn't done, whatever else its report says. The person sees it at once, and is called when they are away.
#[tokio::test]
async fn a_stuck_thread_is_told_of_and_isnt_done() {
    let lead = Lead::new(rest).await;
    lead.person_writes("Begin.").await;
    let thread = lead.thread("Look.").await.id;
    lead.rests(&thread).await;
    let mut news = lead.core().subscribe();
    let (_key, agent) = crate::tests::agent_of(lead.core(), &thread);
    let report = json!({ "text": "I need a key.", "done": true, "stuck": true });
    let reported = call(lead.core(), &agent, "report", report).await;
    assert!(!reported.is_error, "{}", reported.text);
    let called = tokio::time::timeout(HUNG, async {
        loop {
            if let crate::BusMsg::Event(event) = news.recv().await.unwrap()
                && let Event::NoticeShown {
                    thread_id, body, ..
                } = &event.event
                && body.contains("I need a key.")
            {
                return thread_id.clone();
            }
        }
    });
    assert_eq!(called.await.expect("a notice").as_ref(), Some(&thread));
    let is_stuck = |words: &String| words.ends_with("is stuck: I need a key.");
    let cards = lead.cards();
    assert_eq!(cards.iter().filter(|c| is_stuck(c)).count(), 1, "{cards:?}");
    assert!(!lead.core().load_thread(&thread).unwrap().is_resolved());
    lead.told_of("I need a key.").await;
}
