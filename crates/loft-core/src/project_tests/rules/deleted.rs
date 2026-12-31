// Added for Aere Agents.
//! A project whose coordinator chat or threads were deleted, and what of it
//! an Undo brings back.

use super::*;
use loft_protocol::project_kit::SetupChange;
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

    /// As a window does it: it asks again if something began meanwhile.
    pub(super) async fn doom(&self, what: Doomed) -> Deletion {
        let mut told = Loses::default();
        let tries = async {
            loop {
                match self.try_to_delete(what.clone(), told).await {
                    Response::Deletion { deletion } => break deletion,
                    Response::Takes { takes } => told = takes.loses,
                    other => panic!("{other:?}"),
                }
            }
        };
        tokio::time::timeout(HUNG, tries).await.expect("it goes")
    }

    pub(super) fn its_chat(&self) -> Doomed {
        Doomed::Coordinator {
            project_id: self.project.clone(),
        }
    }

    pub(super) async fn undo(&self, deletion: &Deletion) -> Result<(), ErrorCode> {
        let undo = Request::UndoDelete {
            id: deletion.id.clone(),
        };
        let undone = self.core().handle(undo).await;
        undone.map(|_| ()).map_err(|err| err.code)
    }

    /// The one that is in the list.
    pub(super) fn coordinator(&self) -> ThreadId {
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

    pub(super) async fn gone(&self) {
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
    // (A while later: that its thread ended.)
    until("it heard of its thread", || {
        let told = lead.told(&lead.chat);
        told.iter().any(|(text, _)| text.contains("t1"))
    })
    .await;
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
    let other = lead.thread("Look.").await.id;
    lead.rests(&other).await;
    let before = lead.thread("do: run ls").await.id;
    until("its card is there", || {
        lead.cards_in(&lead.chat) > 1 && lead.cards().iter().any(|w| w.contains("ls"))
    })
    .await;
    let first = lead.doom(lead.its_chat()).await;
    let new = lead.coordinator();
    let asks_for = |id: &ThreadId, what: &str| {
        let items = lead.core().with_store(|s| s.items(id)).unwrap();
        let is_it = |i: &loft_protocol::Item| matches!(&i.body, ItemBody::Card { words, .. } if words.contains(what));
        items.iter().filter(|i| is_it(i)).count()
    };
    let asks = |id: &ThreadId| asks_for(id, "ls");
    assert_eq!(asks(&new), 0);
    // One that comes meanwhile waits too.
    lead.person(&other, "do: run pwd").await;
    lead.asked(&other).await;
    until("it waits", || lead.core().holds_a_step(&lead.project)).await;
    assert_eq!(asks_for(&new, "pwd"), 0);
    lead.undo(&first).await.unwrap();
    assert_eq!(asks(&lead.chat), 1);
    until("it is in the old one", || asks_for(&lead.chat, "pwd") == 1).await;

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
    until("it waits", || lead.core().holds_a_step(&lead.project)).await;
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

/// What it asked goes with it, and keeps no news from the one that stays.
#[tokio::test]
async fn a_coordinator_that_asked_leaves_the_project_hearing() {
    for (asks, comes_back) in [
        ("do: run ls", false),
        ("do: run ls", true),
        ("do: helper asks", false),
        ("do: helper asks", true),
    ] {
        let lead = Lead::with(obey, obey).await;
        let thread = lead.thread("Look.").await;
        lead.rests(&thread.id).await;
        lead.person_writes(asks).await;
        lead.asked(&lead.chat).await;
        let deletion = lead.doom(lead.its_chat()).await;
        let mut stays = lead.coordinator();
        if comes_back {
            lead.undo(&deletion).await.unwrap();
            stays = lead.chat.clone();
        }
        lead.person(&stays, "Go on.").await;
        lead.rests(&stays).await;
        lead.person(&thread.id, "do: report The roof is on.").await;
        until("it hears of its thread", || {
            updates(lead.core(), &stays).contains("The roof is on.")
        })
        .await;
    }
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

/// Whoever writes in the new chat while the old one comes back is told so,
/// and nothing goes with the new one.
#[tokio::test]
async fn nobody_writes_in_a_chat_that_goes_as_the_old_one_comes_back() {
    let lead = Lead::new(rest).await;
    lead.person_writes("Begin.").await;
    lead.rests(&lead.chat).await;
    let deletion = lead.doom(lead.its_chat()).await;
    let new = lead.coordinator();
    let hold = lead.core().projects.opening(&lead.project).await;
    let undo = Request::UndoDelete {
        id: deletion.id.clone(),
    };
    let core = lead.core().clone();
    let undone = tokio::spawn(async move { core.handle(undo).await });
    until("it comes back", || lead.core().is_coming_back()).await;
    let send = Request::SendMessage {
        thread_id: new.clone(),
        text: "Anew.".into(),
        attachments: vec![],
    };
    let late = lead.core().handle(send).await.unwrap_err();
    assert_eq!(late.code, ErrorCode::NotFound);
    drop(hold);
    undone.await.unwrap().unwrap();
    assert_eq!(lead.coordinator(), lead.chat);
    assert!(!lead.is_there(&new));
}

/// The one that was deleted is as it was, and the new one, which nobody
/// wrote in, isn't left beside it.
#[tokio::test]
async fn a_daemon_that_is_killed_has_the_old_chat_again() {
    let lead = Lead::new(obey).await;
    lead.person_writes("Begin.").await;
    lead.rests(&lead.chat).await;
    let old = lead.chat.clone();
    lead.doom(lead.its_chat()).await;
    let new = lead.coordinator();
    let typed = Request::SetDraft {
        thread_id: new.clone(),
        text: "And water them.".into(),
    };
    lead.core().handle(typed).await.unwrap();
    let lead = lead.again().await;
    assert_eq!((&lead.chat, lead.coordinator()), (&old, old.clone()));
    assert!(!lead.is_there(&new));
    // Nor is what somebody had begun to type there lost.
    let draft = lead.core().load_thread(&old).unwrap().draft;
    assert_eq!(draft.as_deref(), Some("And water them."));
    lead.person_writes("Go on.").await;
    until("it goes on", || lead.heard("Go on.")).await;
    assert!(!lead.thread("Look.").await.id.as_str().is_empty());
}

#[tokio::test]
async fn a_daemon_that_stops_leaves_the_new_chat() {
    let mut machine = Machine::new(obey, obey);
    let home = loft_config::Paths::new(machine.path("home"));
    home.ensure_dirs().unwrap();
    machine.paths = Some(home);
    let lead = Lead::on(machine).await;
    lead.person_writes("Begin.").await;
    let thread = lead.thread("Look.").await;
    lead.rests(&thread.id).await;
    let old = lead.chat.clone();
    lead.doom(lead.its_chat()).await;
    let new = lead.coordinator();
    lead.core().shutdown().await;
    let lead = lead.again().await;
    // Also before the old one is gone for good.
    assert_eq!((&lead.chat, lead.coordinator()), (&new, new.clone()));
    assert!(!lead.is_there(&old));
    lead.core().spawn_deletions().await.unwrap();
    let stored = lead.core().with_store(|s| s.thread_even_aside(&old));
    assert!(stored.unwrap().is_none());
    assert_eq!(lead.coordinator(), new);
    lead.person(&thread.id, "do: report The roof is on.").await;
    // (In line, if the news has begun a turn already.)
    let ask = Request::Enqueue {
        thread_id: new.clone(),
        text: "How is it?".into(),
        attachments: vec![],
        answers: None,
        reply: None,
    };
    lead.core().handle(ask).await.unwrap();
    until("the new one hears it", || {
        let told = lead.told(&new);
        told.iter()
            .any(|(text, _)| text.contains("The roof is on."))
    })
    .await;
}

/// The person's phone has no Undo: the old chat is gone at once.
#[tokio::test]
async fn a_phone_has_the_coordinator_start_over() {
    let lead = Lead::new(obey).await;
    let over = async |chat: &ThreadId| {
        let change = SetupChange::NewCoordinator(chat.clone());
        let core = lead.core();
        let done = core.change_device_setup(&lead.project, change);
        let done = tokio::time::timeout(HUNG, done).await;
        done.expect("it ends").unwrap();
    };
    over(&lead.chat).await;
    assert_eq!(lead.coordinator(), lead.chat, "nothing was said in it");
    lead.person_writes("Begin.").await;
    let thread = lead.thread("Look.").await.id;

    over(&lead.chat).await;
    let new = lead.coordinator();
    assert_ne!(new, lead.chat);
    assert!(!lead.core().load_thread(&new).unwrap().is_started());
    lead.gone().await;
    assert!(!lead.is_there(&lead.chat) && lead.is_there(&thread));
    // Asked for once more after a line that broke, the new one stays.
    over(&lead.chat).await;
    assert_eq!(lead.coordinator(), new);
}
