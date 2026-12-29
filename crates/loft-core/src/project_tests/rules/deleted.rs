// Added for Aere Agents.
//! A project whose coordinator chat or threads were deleted, and what of it
//! an Undo brings back.

use super::*;
use loft_protocol::{Deletion, Doomed, Loses};

impl Lead {
    async fn try_to_delete(&self, what: Doomed, told: Loses) -> Response {
        let delete = Request::Delete {
            what,
            told,
            keep_copies: true,
        };
        self.core().handle(delete).await.unwrap()
    }

    async fn doom(&self, what: Doomed) -> Deletion {
        let look = Request::LookAtDelete { what: what.clone() };
        let Response::Takes { takes } = self.core().handle(look).await.unwrap() else {
            panic!("nothing said")
        };
        match self.try_to_delete(what, takes.loses).await {
            Response::Deletion { deletion } => deletion,
            other => panic!("{other:?}"),
        }
    }

    fn its_chat(&self) -> Doomed {
        Doomed::Coordinator {
            project_id: self.project.clone(),
        }
    }

    async fn undo(&self, deletion: &Deletion) -> Result<(), ErrorCode> {
        let undo = Request::UndoDelete {
            id: deletion.id.clone(),
        };
        let undone = self.core().handle(undo).await;
        undone.map(|_| ()).map_err(|err| err.code)
    }

    /// The one that is in the list.
    fn coordinator(&self) -> ThreadId {
        self.core().coordinator_of(&self.project).expect("one")
    }

    fn is_there(&self, chat: &ThreadId) -> bool {
        self.core().load_thread(chat).is_ok()
    }

    fn cards_in(&self, chat: &ThreadId) -> usize {
        let items = self.core().with_store(|s| s.items(chat)).unwrap();
        let cards = items
            .iter()
            .filter(|i| matches!(i.body, ItemBody::Card { .. }));
        cards.count()
    }

    async fn gone(&self) {
        let done = self.core().finish_deletions(&self.project, None);
        tokio::time::timeout(HUNG, done).await.expect("it ends");
    }

    fn heard(&self, what: &str) -> bool {
        self.log(|log| log.heard.iter().any(|m| m.contains(what)))
    }
}

/// A new chat is there at once, the threads stay, and Undo swaps them back.
#[tokio::test]
async fn a_new_coordinator_chat_and_back() {
    let lead = Lead::new(obey).await;
    // Nothing was said in it: there is nothing to delete.
    let look = Request::LookAtDelete {
        what: lead.its_chat(),
    };
    assert!(lead.core().handle(look).await.is_err());
    lead.person_writes("Begin.").await;
    let thread = lead.thread("Look.").await.id;
    lead.rests(&thread).await;
    lead.rests(&lead.chat).await;
    let was = lead.told(&lead.chat);

    let deletion = lead.doom(lead.its_chat()).await;
    let new = lead.coordinator();
    assert_ne!(new, lead.chat);
    assert!(!lead.is_there(&lead.chat) && lead.is_there(&thread));
    assert!(!lead.core().load_thread(&new).unwrap().is_started());
    // Opening the project doesn't make another.
    let open = lead.daemon.open(&lead.machine.path("work")).await.unwrap();
    assert_eq!(open.1, new);

    lead.undo(&deletion).await.unwrap();
    assert_eq!(lead.coordinator(), lead.chat);
    assert!(!lead.is_there(&new));
    assert_eq!(lead.told(&lead.chat), was);
    // It works as before.
    lead.person_writes("Go on.").await;
    lead.rests(&lead.chat).await;
    assert!(lead.heard("Go on."));
    assert!(!lead.thread("Look.").await.id.as_str().is_empty());
}

/// Both can't be the project's chat.
#[tokio::test]
async fn the_first_message_in_the_new_chat_ends_the_undo() {
    let lead = Lead::new(rest).await;
    lead.person_writes("Begin.").await;
    lead.rests(&lead.chat).await;
    let deletion = lead.doom(lead.its_chat()).await;
    let new = lead.coordinator();
    lead.person(&new, "Anew.").await;
    assert_eq!(lead.undo(&deletion).await, Err(ErrorCode::NotFound));
    lead.gone().await;
    assert_eq!(lead.coordinator(), new);
    let old = lead.core().with_store(|s| s.thread_even_aside(&lead.chat));
    assert!(old.unwrap().is_none());
    lead.rests(&new).await;
    assert!(lead.heard("Anew."));
}

/// What a thread asks waits for the chat that is there in the end, and is
/// answered once.
#[tokio::test]
async fn a_question_that_waits_stands_in_the_new_chat() {
    let lead = Lead::new(obey).await;
    lead.person_writes("Begin.").await;
    lead.rests(&lead.chat).await;
    let before = lead.thread("do: run ls").await.id;
    until("its card is there", || {
        lead.cards_in(&lead.chat) > 1 && lead.cards().iter().any(|w| w.contains("ls"))
    })
    .await;
    let first = lead.doom(lead.its_chat()).await;
    let new = lead.coordinator();
    // One that comes meanwhile waits.
    lead.log(|log| log.holds = false);
    let asks = |id: &ThreadId| {
        let items = lead.core().with_store(|s| s.items(id)).unwrap();
        let is_it = |i: &loft_protocol::Item| matches!(&i.body, ItemBody::Card { words, .. } if words.contains("ls"));
        items.iter().filter(|i| is_it(i)).count()
    };
    assert_eq!(asks(&new), 0);
    lead.undo(&first).await.unwrap();
    assert_eq!(asks(&lead.chat), 1);

    lead.doom(lead.its_chat()).await;
    let new = lead.coordinator();
    lead.gone().await;
    until("it stands in the new one", || asks(&new) == 1).await;
    assert!(lead.press(&before, CardPress::AllowOnce).await);
    lead.rests(&before).await;
    assert!(!lead.press(&before, CardPress::AllowOnce).await);
}

/// Nothing a thread says while it isn't sure which chat stays is lost.
#[tokio::test]
async fn news_waits_for_the_chat_that_stays() {
    let lead = Lead::new(obey).await;
    lead.person_writes("Begin.").await;
    let thread = lead.thread("Look.").await;
    lead.rests(&thread.id).await;
    lead.rests(&lead.chat).await;
    let deletion = lead.doom(lead.its_chat()).await;
    lead.person(&thread.id, "do: report The roof is on.").await;
    lead.rests(&thread.id).await;
    let knows = |chat: &ThreadId, what: &str| {
        let told = lead.told(chat);
        told.iter().any(|(text, _)| text.contains(what))
    };
    // (It would be there by now.)
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!knows(&lead.coordinator(), "The roof is on."));
    lead.undo(&deletion).await.unwrap();
    until("the old one hears it", || {
        knows(&lead.chat, "The roof is on.")
    })
    .await;

    lead.doom(lead.its_chat()).await;
    let new = lead.coordinator();
    lead.person(&thread.id, "do: report The walls stand.").await;
    lead.rests(&thread.id).await;
    lead.person(&new, "How is it?").await;
    until("the new one hears it", || knows(&new, "The walls stand.")).await;
}

#[tokio::test]
async fn a_coordinator_at_work_is_asked_about_and_stops() {
    let lead = Lead::with(obey, obey).await;
    lead.log(|log| log.holds = true);
    lead.person_writes("do: wait").await;
    until("it works", || lead.heard("do: wait")).await;
    let unasked = lead.try_to_delete(lead.its_chat(), Loses::default());
    let Response::Takes { takes } = unasked.await else {
        panic!("it was at work")
    };
    assert!(takes.loses.asks());
    let deletion = lead.doom(lead.its_chat()).await;
    lead.undo(&deletion).await.unwrap();
    assert!(lead.is_free(&lead.chat));
    lead.log(|log| log.holds = false);
}

/// Its cards go with it, its news comes back with it, and its number is
/// nobody else's.
#[tokio::test]
async fn a_deleted_thread_comes_back_to_its_coordinator() {
    let lead = Lead::new(obey).await;
    lead.person_writes("Begin.").await;
    let thread = lead.thread("do: report The roof is on.").await;
    lead.rests(&thread.id).await;
    let what = Doomed::Thread {
        thread_id: thread.id.clone(),
    };
    let deletion = lead.doom(what.clone()).await;
    let list = lead.call("list_threads", json!({})).await.text;
    assert!(!list.contains("t1"), "{list}");
    assert!(lead.message(&thread, "Still there?").await.is_error);
    let other = lead.thread("Look.").await;
    assert_eq!(other.number(), Some(2));
    lead.undo(&deletion).await.unwrap();
    let list = lead.call("list_threads", json!({})).await.text;
    assert!(list.contains("t1"), "{list}");
    let went = lead.message(&thread, "Go on with it.").await;
    assert!(!went.is_error, "{}", went.text);
    until("it hears", || lead.heard("Go on with it.")).await;

    lead.doom(what).await;
    lead.gone().await;
    assert!(!lead.is_there(&thread.id));
    // Not even now.
    assert_eq!(lead.thread("Look.").await.number(), Some(3));
}

/// The whole project, with all of them.
#[tokio::test]
async fn a_deleted_project_comes_back_and_works() {
    let lead = Lead::new(obey).await;
    lead.person_writes("Begin.").await;
    let thread = lead.thread("do: run ls").await;
    lead.asked(&thread.id).await;
    lead.rests(&lead.chat).await;
    let what = Doomed::Project {
        project_id: lead.project.clone(),
    };
    let deletion = lead.doom(what).await;
    assert!(lead.core().project(&lead.project).is_err());
    assert!(!lead.is_there(&lead.chat) && !lead.is_there(&thread.id));
    lead.undo(&deletion).await.unwrap();
    assert_eq!(lead.coordinator(), lead.chat);
    // Its agent stopped with what it asked.
    assert!(!lead.is_open(&thread.id));
    assert!(lead.is_free(&thread.id));
    lead.person_writes("Go on.").await;
    until("it goes on", || lead.heard("Go on.")).await;
    let went = lead.message(&thread, "And you.").await;
    assert!(!went.is_error, "{}", went.text);
    until("so does its thread", || lead.heard("And you.")).await;
}
