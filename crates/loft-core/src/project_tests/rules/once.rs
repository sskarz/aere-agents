// Added for Aere Agents.
//! The person hears once, when the work is done: what the engine writes down for that, and what stays of it when it ends in between.
//! The rules themselves are the inbox's (`aere-inbox`, `tests/inbox/once.rs`).

use super::*;
use loft_protocol::{Folding, Item};

/// Looks at its list when it is told of a thread, and waits before it answers as long as it is told to.
fn looks(me: &Working, message: String) -> Doing<'_> {
    Box::pin(async move {
        if message.contains("Thread update") {
            me.call("list_threads", json!({})).await;
            while crate::lock(&me.log).holds {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        }
        "Done.".to_owned()
    })
}

impl Lead {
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
    fn answers(&self) -> (usize, usize) {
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
    let lead = Lead::new(obey).await;
    lead.person_writes("Begin.").await;
    lead.rests(&lead.chat).await;
    lead.log(|log| log.holds = true);
    lead.thread("do: wait").await;
    lead.thread("do: report Oak is best.").await;
    lead.told_of("Oak is best.").await;
    assert_eq!((lead.marks(), lead.answers()), (vec![true], (1, 1)));

    let lead = lead.again().await;
    assert_eq!(lead.marks(), [true], "it is kept");
    lead.log(|log| log.holds = false);
    until("it is told of the other", || lead.marks().len() == 2).await;
    lead.rests(&lead.chat).await;
    assert_eq!((lead.marks(), lead.answers()), (vec![true, false], (1, 2)));
}

/// It was at work on news that is folded when the engine ended: what it goes on with is folded too.
#[tokio::test]
async fn a_folded_answer_that_was_cut_off_stays_folded() {
    let lead = Lead::with(looks, obey).await;
    lead.person_writes("Begin.").await;
    lead.rests(&lead.chat).await;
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
    let lead = Lead::new(obey).await;
    lead.person_writes("Begin.").await;
    lead.rests(&lead.chat).await;
    lead.log(|log| log.holds = true);
    let waits = lead.thread("do: wait").await.id;
    lead.thread("do: report Oak is best.").await;
    lead.told_of("Oak is best.").await;
    assert_eq!(lead.answers(), (1, 1));
    let turns = lead.turns(&lead.chat).len();
    let archive = Request::ArchiveThread {
        thread_id: waits,
        force: true,
    };
    lead.core().handle(archive).await.unwrap();
    until("it shows", || lead.marks() == [false]).await;
    assert_eq!(lead.answers(), (0, 2));
    let lead = lead.again().await;
    tokio::time::sleep(Duration::from_secs(60) / SPEED).await;
    assert_eq!(lead.answers(), (0, 2));
    assert_eq!(lead.turns(&lead.chat).len(), turns);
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
