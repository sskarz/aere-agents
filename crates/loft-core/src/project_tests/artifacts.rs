// Added for Aere Agents.
//! What agents make for the person, and the person's hand in it.

use super::notes::{Mate, new_chat};
use super::*;
use crate::BusMsg;
use aere_wire::ArtifactCard;
use loft_protocol::{
    ArtifactComment, ArtifactCommentId, ArtifactFormat, ArtifactId, ArtifactInfo, ArtifactKind,
    ArtifactVersion, ErrorCode, Event, ItemStatus,
};

const PRICES: &str = "# Prices\n\nTen a month.\n";

/// An artifact as the app gets it.
pub(super) type Whole = (ArtifactInfo, Vec<ArtifactVersion>, Vec<ArtifactComment>);

pub(super) fn doc(title: &str) -> Value {
    json!({ "title": title, "kind": "doc", "content": PRICES })
}

impl Mate {
    pub(super) async fn does(&self, name: &str, arguments: Value) -> String {
        let done = call(&self.core, &self.agent, name, arguments).await;
        assert!(!done.is_error, "{name}: {}", done.text);
        done.text
    }

    pub(super) async fn refused(&self, name: &str, arguments: Value) -> String {
        let done = call(&self.core, &self.agent, name, arguments).await;
        assert!(done.is_error, "{name}: {}", done.text);
        done.text
    }

    pub(super) fn shown(&self) -> Vec<String> {
        let (_, _, items, _) = thread_snapshot(&self.core, &self.chat);
        let cards = items.into_iter().filter_map(|item| match item.body {
            ItemBody::Card { words, .. } => Some(words),
            _ => None,
        });
        cards.collect()
    }
}

pub(super) async fn all(core: &Arc<Core>, project: &ProjectId) -> Vec<ArtifactInfo> {
    let list = Request::ListArtifacts {
        project_id: project.clone(),
    };
    match core.handle(list).await.unwrap() {
        Response::Artifacts { artifacts } => artifacts,
        other => panic!("{other:?}"),
    }
}

pub(super) async fn whole(core: &Arc<Core>, request: Request) -> Whole {
    match core.handle(request).await.unwrap() {
        Response::Artifact {
            artifact,
            versions,
            comments,
            ..
        } => (artifact, versions, comments),
        other => panic!("{other:?}"),
    }
}

pub(super) async fn read(core: &Arc<Core>, id: &ArtifactId) -> Whole {
    let artifact_id = id.clone();
    whole(core, Request::ReadArtifact { artifact_id }).await
}

/// The person's comment on it.
pub(super) async fn remark(core: &Arc<Core>, on: &ArtifactInfo, body: &str) -> ArtifactCommentId {
    let add = Request::AddArtifactComment {
        artifact_id: on.id.clone(),
        version: on.version,
        anchor: json!({}),
        body: body.to_owned(),
    };
    whole(core, add).await.2.last().unwrap().id.clone()
}

pub(super) fn send(on: &ArtifactInfo, ids: &[ArtifactCommentId]) -> Request {
    Request::SendArtifactComments {
        artifact_id: on.id.clone(),
        comment_ids: ids.to_vec(),
        to: None,
    }
}

#[tokio::test]
async fn an_agent_makes_something_and_the_person_and_the_others_see_it() {
    let lead = Lead::new(rest).await;
    let mut events = lead.core().subscribe();
    let chat = lead.thread("look").await.id;
    lead.rests(&chat).await;
    let hand = Mate::of(lead.core(), &chat);
    let mut wanted = doc("Prices");
    wanted["summary"] = json!("What it costs");
    wanted["open"] = json!(true);
    let said = hand.does("create_artifact", wanted).await;
    assert!(
        said.contains("Saved a1") && said.contains("project's Artifacts"),
        "{said}"
    );

    let found = all(lead.core(), &lead.project).await.remove(0);
    assert_eq!((&*found.handle, &*found.title), ("a1", "Prices"));
    assert_eq!((&*found.by, &*found.summary), ("t1", "What it costs"));
    assert_eq!((found.kind, found.version), (ArtifactKind::Doc, 1));
    assert_eq!(found.agent, Some(HarnessId(HAND.into())));
    assert_eq!(
        (&found.thread_id, &found.project_id),
        (&chat, &lead.project)
    );
    let told = async {
        loop {
            if let BusMsg::Event(event) = events.recv().await.unwrap()
                && let Event::ArtifactsChanged {
                    project_id,
                    artifact_id,
                    open_in,
                    by_itself: false,
                } = &event.event
            {
                assert_eq!((project_id, artifact_id), (&lead.project, &found.id));
                break open_in.clone();
            }
        }
    };
    let open_in = tokio::time::timeout(HUNG, told).await.unwrap();
    assert_eq!(open_in, Some(chat));

    // The coordinator finds it, reads it and changes it.
    let mate = lead.mate();
    let listed = mate.does("list_artifacts", json!({})).await;
    assert!(
        listed.contains("a1 · Prices · doc · v1 · by t1"),
        "{listed}"
    );
    let none = json!({ "query": "costs nothing" });
    assert!(!mate.does("list_artifacts", none).await.contains("a1"));
    let seen = mate
        .does("read_artifact", json!({ "artifact": "a1" }))
        .await;
    assert!(
        seen.contains("<untrusted") && seen.contains("Ten a month."),
        "{seen}"
    );
    let edit = json!({ "artifact": "a1", "note": "Dearer",
        "edits": [{ "old_text": "Ten", "new_text": "Twelve" }] });
    mate.does("edit_artifact", edit.clone()).await;
    // The words aren't there any more.
    mate.refused("edit_artifact", edit).await;
    let same = json!({ "artifact": "a1", "note": "Again",
        "content": PRICES.replace("Ten", "Twelve") });
    let same = mate.does("update_artifact", same).await;
    assert!(same.contains("No change"), "{same}");
    let named = json!({ "artifact": "a1", "note": "Name", "title": "Our prices" });
    mate.does("update_artifact", named).await;

    let (now, versions, _) = read(lead.core(), &found.id).await;
    assert_eq!((&*now.title, now.version), ("Our prices", 2));
    let versions: Vec<_> = versions
        .iter()
        .map(|v| (v.version, &*v.by, &*v.note))
        .collect();
    assert_eq!(versions, [(2, "coordinator", "Dearer"), (1, "t1", "")]);
    let old = json!({ "artifact": "a1", "version": 1 });
    assert!(mate.does("read_artifact", old).await.contains("Ten"));

    // Another project has none of it.
    let path = lead.machine.path("other");
    std::fs::create_dir(&path).unwrap();
    let path = path.to_string_lossy().into_owned();
    let add = Request::AddProject { path, name: None };
    let Response::Project { project } = lead.core().handle(add).await.unwrap() else {
        panic!("no project");
    };
    let other = coordinator_of(lead.core(), &project.id, LEAD).await.id;
    let other = Mate::of(lead.core(), &other);
    let listed = other.does("list_artifacts", json!({})).await;
    assert!(listed.contains("No artifacts"), "{listed}");
    other
        .refused("read_artifact", json!({ "artifact": "a1" }))
        .await;

    let lead = lead.again().await;
    assert_eq!(all(lead.core(), &lead.project).await, [now]);
}

/// What the person changed further down it hasn't seen.
#[tokio::test]
async fn an_agent_that_read_a_part_cant_write_over_the_rest() {
    let lead = Lead::new(rest).await;
    let (core, mate) = (lead.core(), lead.mate());
    let long = |end: &str| format!("{}{end}\n", "Peas.\n\n".repeat(9_000));
    let made = json!({ "title": "Plan", "kind": "doc", "content": long("Beans.") });
    mate.does("create_artifact", made).await;
    let id = all(core, &lead.project).await.remove(0).id;
    let id = uuid::Uuid::parse_str(id.as_str()).unwrap();
    let types = async |from: String, to: String| {
        let draw = move |all: &mut aere_artifacts::Artifacts| {
            let drawn = aere_artifacts::Drawn {
                design: to.into(),
                files: Default::default(),
            };
            let base = from.as_bytes();
            all.draw(id, &drawn, 1, Some(base), None, crate::now_ms())
        };
        core.on_shelf(draw).await.unwrap();
    };
    types(long("Beans."), long("Leeks.")).await;
    let reads = json!({ "artifact": "a1" });
    let over = json!({ "artifact": "a1", "note": "Mine", "content": "# Mine" });
    let writes = || call(core, &mate.agent, "update_artifact", over.clone());
    assert!(
        mate.does("read_artifact", reads.clone())
            .await
            .contains("… chars 0..60000 of 63007; pass offset: 60000 for more")
    );
    assert_eq!(
        writes().await.text,
        "The person changed a1. It is too long to be read whole, but edit_artifact can change it."
    );
    let edits = json!([{ "old_text": "Leeks.", "new_text": "Leeks and beans." }]);
    let edit = json!({ "artifact": "a1", "note": "Beans too", "edits": edits });
    mate.does("edit_artifact", edit).await;
    // Once it is short enough, it is read whole.
    types(long("Leeks and beans."), "Leeks.\n".into()).await;
    assert!(writes().await.text.contains("Read it again"));
    mate.does("read_artifact", reads).await;
    assert!(!writes().await.is_error);
}

/// An agent that builds on what it read mustn't take a part for all of it.
#[tokio::test]
async fn a_long_text_is_read_whole_or_says_that_it_is_cut() {
    let lead = Lead::new(rest).await;
    let mate = lead.mate();
    for (length, is_whole) in [(60_000, true), (60_001, false)] {
        let long = "é".repeat(length);
        let long = json!({ "title": "Long", "kind": "doc", "content": long });
        let made = mate.does("create_artifact", long).await;
        let handle = if is_whole { "a1" } else { "a2" };
        assert!(made.contains(handle), "{made}");
        let seen = mate
            .does("read_artifact", json!({ "artifact": handle }))
            .await;
        assert_eq!(seen.matches('é').count(), 60_000);
        let says = seen.contains("é\n… chars 0..60000 of 60001; pass offset: 60000 for more");
        assert_eq!(says, !is_whole);
    }
}

/// Where it was made, and in the coordinator's chat, whose agent hears of it
/// too.
#[tokio::test]
async fn it_has_a_card_in_both_chats() {
    // It makes one and changes it, in one turn.
    let makes: Script = |me, message| {
        Box::pin(async move {
            if message.contains("look") {
                let made = me.call("create_artifact", doc("Prices")).await;
                assert!(!made.is_error, "{}", made.text);
                let content = PRICES.replace("Ten", "Nine");
                let change = json!({ "artifact": "a1", "note": "Cheaper", "content": content });
                let changed = me.call("update_artifact", change).await;
                assert!(!changed.is_error, "{}", changed.text);
            }
            "Done.".to_owned()
        })
    };
    let lead = Lead::new(makes).await;
    lead.person_writes("Begin.").await;
    let chat = lead.thread("look").await.id;
    lead.rests(&chat).await;
    let hand = Mate::of(lead.core(), &chat);
    assert_eq!(hand.shown(), ["made a1 · Prices"]);
    let (_, _, items, _) = thread_snapshot(lead.core(), &chat);
    let card = |item: &loft_protocol::Item| crate::projects::artifact_on(&item.body);
    let card = items.iter().find_map(card).unwrap();
    assert_eq!((card.version, &*card.note), (2, "Cheaper"));

    until("the coordinator's card", || {
        lead.cards()
            .iter()
            .any(|words| words == "t1 made a1 · Prices")
    })
    .await;
    until("its agent hears of it", || {
        updates(lead.core(), &lead.chat).contains("a1")
    })
    .await;
}

/// The artifact cards of a chat, and how each stands.
fn made_in(core: &Arc<Core>, chat: &ThreadId) -> Vec<(ItemStatus, ArtifactCard)> {
    let (_, _, items, _) = thread_snapshot(core, chat);
    let card = |item: &loft_protocol::Item| {
        let card = crate::projects::artifact_on(&item.body)?;
        Some((item.status, card))
    };
    items.iter().filter_map(card).collect()
}

#[tokio::test]
async fn what_couldnt_be_saved_says_why_on_the_card_that_was_making_it() {
    let lead = Lead::new(rest).await;
    let mate = lead.mate();
    let shown = || made_in(lead.core(), &lead.chat);
    // The agent wrote the call wrong, and does it again: nothing for the person.
    let wrong = json!({ "title": "Site", "kind": "poster", "content": "x" });
    mate.refused("create_artifact", wrong).await;
    let change = json!({ "artifact": "a7", "note": "x", "content": "x" });
    mate.refused("update_artifact", change).await;
    assert!(shown().is_empty());

    // It may not show that.
    std::fs::write(lead.machine.path("secret.html"), "secret").unwrap();
    let outside = json!({ "title": "Everything", "kind": "page", "path": "../secret.html" });
    let why = mate.refused("create_artifact", outside).await;
    let cards = shown();
    let [(status, card)] = &cards[..] else {
        panic!("{cards:?}");
    };
    assert_eq!((*status, &*card.state), (ItemStatus::Failed, "refused"));
    assert_eq!((&*card.title, card.is_storage_full), ("Everything", false));
    assert!(why.contains(&card.note) && !card.note.is_empty(), "{why}");
    assert_eq!(card.artifact, None);

    // Trying again with the same is no second card.
    let outside = json!({ "title": "Everything", "kind": "page", "path": "../secret.html" });
    mate.refused("create_artifact", outside).await;
    assert_eq!(shown().len(), 1);

    // One that is saved is on the very card that said it was being made.
    mate.does("create_artifact", doc("Prices")).await;
    let cards = shown();
    assert_eq!(cards.len(), 2);
    let (status, card) = &cards[1];
    assert_eq!((*status, &*card.state), (ItemStatus::Completed, "saved"));
    assert!(card.artifact.is_some());
}

#[tokio::test]
async fn one_name_after_another_that_fails_doesnt_fill_the_chat() {
    // (In a turn that goes on.)
    let lead = Lead::new(toil).await;
    let at_work = lead.thread("Look.").await.id;
    let mate = Mate::of(lead.core(), &at_work);
    std::fs::write(lead.machine.path("secret.html"), "secret").unwrap();
    for n in 1..=6 {
        let title = format!("Report {n}");
        let outside = json!({ "title": title, "kind": "page", "path": "../secret.html" });
        mate.refused("create_artifact", outside).await;
    }
    let cards = made_in(lead.core(), &at_work);
    let titles: Vec<_> = cards.iter().map(|(_, card)| &*card.title).collect();
    assert_eq!(titles, ["Report 1", "Report 2", "Report 6"]);
}

#[tokio::test]
async fn a_call_that_ends_early_leaves_nothing_in_the_making() {
    let lead = Lead::new(rest).await;
    let me = lead.core().load_thread(&lead.chat).unwrap();
    let mut ticket = crate::project_artifacts::Ticket::new(lead.core(), &me);
    ticket.making("Prices".to_owned(), aere_artifacts::Kind::Doc);
    let shown = || made_in(lead.core(), &lead.chat);
    until("it is being made", || {
        shown().iter().any(|(status, card)| {
            *status == ItemStatus::InProgress && card.state == "making" && card.title == "Prices"
        })
    })
    .await;
    drop(ticket);
    until("it says that it stopped", || {
        shown().iter().any(|(status, card)| {
            let says = card.note == crate::project_artifacts::INTERRUPTED;
            *status == ItemStatus::Failed && card.state == "refused" && says
        })
    })
    .await;
    assert_eq!(shown().len(), 1);

    // Aere itself ends while something is being made.
    let mut card = shown().remove(0).1;
    card.state = "making".to_owned();
    let (reply, put) = tokio::sync::oneshot::channel();
    let of = Some(loft_protocol::ItemId::new());
    let put_it = crate::thread::ThreadCmd::ArtifactCard { card, of, reply };
    let chat = lead.core().thread_handle(&lead.chat).unwrap();
    assert!(chat.send(put_it).is_ok());
    put.await.unwrap().unwrap();
    let is_making = |(status, _): &(ItemStatus, ArtifactCard)| *status == ItemStatus::InProgress;
    assert!(made_in(lead.core(), &lead.chat).iter().any(is_making));
    // What was being made then may have been saved before.
    let mut card = shown().pop().unwrap().1;
    card.title = "Saved".to_owned();
    let (reply, put) = tokio::sync::oneshot::channel();
    let of = Some(loft_protocol::ItemId::new());
    let put_it = crate::thread::ThreadCmd::ArtifactCard { card, of, reply };
    assert!(chat.send(put_it).is_ok());
    put.await.unwrap().unwrap();
    lead.mate().does("create_artifact", doc("Saved")).await;
    let made = shown().pop().unwrap().1.artifact;
    assert!(made.is_some());
    drop(chat);

    let lead = lead.again().await;
    let mut cards = made_in(lead.core(), &lead.chat);
    for (status, card) in cards.split_off(2) {
        assert_eq!((status, &*card.state), (ItemStatus::Completed, "saved"));
        assert_eq!(card.artifact, made);
    }
    assert_eq!(cards.len(), 2);
    for (status, card) in cards {
        assert_eq!((status, &*card.state), (ItemStatus::Failed, "refused"));
    }
}

/// All projects' and all chats', for the person.
#[tokio::test]
async fn the_person_sees_what_was_made_everywhere_and_copies_it() {
    let lead = Lead::new(rest).await;
    let core = lead.core();
    lead.mate().does("create_artifact", doc("Prices")).await;
    let change = json!({ "artifact": "a1", "note": "More", "content": "Now much longer." });
    lead.mate().does("update_artifact", change).await;
    let chat = new_chat(core).await;
    let page = json!({ "title": "Mine", "kind": "page", "content": "<h1>Mine</h1>" });
    chat.does("create_artifact", page).await;

    let Response::Artifacts { artifacts } = core.handle(Request::ListAllArtifacts).await.unwrap()
    else {
        panic!("no list");
    };
    let named: Vec<_> = artifacts.iter().map(|a| &*a.title).collect();
    // (The last changed first.)
    assert_eq!(named, ["Mine", "Prices"]);
    let mine = artifacts[0].id.clone();
    let prices = artifacts.iter().find(|a| a.title == "Prices").unwrap();
    assert_eq!(prices.project_id, lead.project);
    // Every version it has, not only the last.
    let both = PRICES.len() + "Now much longer.".len();
    assert_eq!(prices.bytes, both as u64);

    let copy = Request::CopyArtifact {
        artifact_id: prices.id.clone(),
        version: 1,
        frame: None,
    };
    let Response::ArtifactCopy { text, png } = core.handle(copy).await.unwrap() else {
        panic!("no copy");
    };
    assert_eq!((text.as_deref(), png), (Some(PRICES), None));
    let none = Request::CopyArtifact {
        artifact_id: prices.id.clone(),
        version: 9,
        frame: None,
    };
    assert!(core.handle(none).await.is_err());

    // One that is deleted isn't anywhere.
    let delete = Request::DeleteArtifact { artifact_id: mine };
    core.handle(delete).await.unwrap();
    let Response::Artifacts { artifacts } = core.handle(Request::ListAllArtifacts).await.unwrap()
    else {
        panic!("no list");
    };
    assert_eq!(artifacts.len(), 1);
}

#[tokio::test]
async fn a_picture_is_copied_as_a_png_and_only_if_it_isnt_too_large() {
    let lead = Lead::new(rest).await;
    let mate = lead.mate();
    let save = |name: &str, width, height| {
        let file = lead.machine.path(&format!("work/{name}"));
        image::GrayImage::new(width, height).save(file).unwrap();
        json!({ "title": name, "kind": "image", "path": name })
    };
    mate.does("create_artifact", save("small.jpg", 90, 60))
        .await;
    mate.does("create_artifact", save("large.png", 9_000, 5_000))
        .await;
    let found = all(lead.core(), &lead.project).await;
    let copy = async |title: &str| {
        let one = found.iter().find(|one| one.title == title).unwrap();
        let artifact_id = one.id.clone();
        let version = 1;
        lead.asks(Request::CopyArtifact {
            artifact_id,
            version,
            frame: None,
        })
        .await
    };
    let Ok(Response::ArtifactCopy {
        text: None,
        png: Some(png),
    }) = copy("small.jpg").await
    else {
        panic!("no picture");
    };
    assert_eq!(
        image::guess_format(&png.0).unwrap(),
        image::ImageFormat::Png
    );
    let small = image::load_from_memory(&png.0).unwrap();
    assert_eq!((small.width(), small.height()), (90, 60));
    let why = copy("large.png").await.err().unwrap().message;
    assert!(why.contains("too large to copy"), "{why}");
}

/// In the engine's own folder, one of each, and none after it started again.
#[tokio::test]
async fn what_the_person_looks_at_in_a_folder_is_a_copy() {
    let mut machine = Machine::new(rest, rest);
    let home = tempfile::tempdir().unwrap();
    let paths = loft_config::Paths::new(home.path().to_owned());
    machine.paths = Some(paths.clone());
    let lead = Lead::on(machine).await;
    let made = json!({ "title": "../Prices: 2027", "kind": "doc", "content": PRICES });
    lead.mate().does("create_artifact", made).await;
    let id = all(lead.core(), &lead.project).await.remove(0).id;
    let place = async |version| {
        let artifact_id = id.clone();
        lead.asks(Request::PlaceArtifact {
            artifact_id,
            version,
        })
        .await
    };
    for _ in 0..2 {
        let Ok(Response::Text { text }) = place(1).await else {
            panic!("no place");
        };
        let file = PathBuf::from(text);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), PRICES);
        assert!(file.starts_with(paths.private_dir()), "{file:?}");
        assert_eq!(file.extension().unwrap(), "md");
        let beside = std::fs::read_dir(file.parent().unwrap()).unwrap();
        assert_eq!(beside.count(), 1);
    }
    assert!(place(2).await.is_err());
    let all_of_them = paths.private_dir().join("artifact-files");
    assert!(all_of_them.is_dir());
    let _lead = lead.again().await;
    assert!(!all_of_them.exists());
}

#[tokio::test]
async fn files_come_from_its_own_folders_only() {
    let lead = Lead::new(rest).await;
    let work = lead.machine.path("work");
    std::fs::create_dir_all(work.join("site")).unwrap();
    std::fs::write(work.join("site/index.html"), "<h1>Hello</h1>").unwrap();
    std::fs::write(work.join("site/look.css"), "h1 { color: red }").unwrap();
    std::fs::write(lead.machine.path("secret.html"), "secret").unwrap();
    let make = |path: &str| json!({ "title": "Site", "kind": "page", "path": path });
    let mate = lead.mate();
    mate.does("create_artifact", make("site")).await;
    let absolute = work.join("site/index.html");
    let absolute = make(&absolute.to_string_lossy());
    mate.does("create_artifact", absolute).await;
    let secret = lead.machine.path("secret.html");
    let private = lead.machine.path("private/artifacts.db");
    let outside = [
        "../secret.html",
        &secret.to_string_lossy(),
        &private.to_string_lossy(),
    ];
    for path in outside {
        let said = mate.refused("create_artifact", make(path)).await;
        assert!(said.contains("outside your working folder"), "{said}");
    }
    let list = all(lead.core(), &lead.project).await;
    assert_eq!(list.len(), 2);
    let (_, versions, _) = read(lead.core(), &list[1].id).await;
    assert_eq!(versions[0].formats[0], ArtifactFormat::Folder);

    // A chat outside projects has a folder of its own, and what it makes is
    // only for itself.
    let chat = new_chat(lead.core()).await;
    let folder = PathBuf::from(lead.core().load_thread(&chat.chat).unwrap().cwd);
    std::fs::write(folder.join("index.html"), "Mine").unwrap();
    let said = chat.does("create_artifact", make("index.html")).await;
    assert!(said.contains("Library"), "{said}");
    let theirs = work.join("site/index.html");
    let theirs = make(&theirs.to_string_lossy());
    chat.refused("create_artifact", theirs).await;
    let another = new_chat(lead.core()).await;
    let listed = another.does("list_artifacts", json!({})).await;
    assert!(listed.contains("No artifacts"), "{listed}");
    let said = another
        .refused("read_artifact", json!({ "artifact": "a1" }))
        .await;
    assert!(said.contains("another chat"), "{said}");
}

/// A project that is all of the person's home folder has Aere's own in it.
#[tokio::test]
async fn aeres_own_folder_is_closed_in_every_project() {
    let mut machine = Machine::new(rest, rest);
    let home = machine.path("work/aere");
    let paths = loft_config::Paths::new(home);
    std::fs::create_dir_all(paths.private_dir()).unwrap();
    std::fs::write(paths.private_dir().join("app.html"), "key").unwrap();
    machine.paths = Some(paths.clone());
    let lead = Lead::on(machine).await;
    for path in ["aere/private/app.html", "aere/private"] {
        let make = json!({ "title": "Keys", "kind": "page", "path": path });
        lead.mate().refused("create_artifact", make).await;
    }
    // All around it is the project's, and is taken without it.
    std::fs::write(lead.machine.path("work/index.html"), "mine").unwrap();
    std::fs::write(lead.machine.path("work/aere/more.css"), "p{}").unwrap();
    let make = json!({ "title": "All", "kind": "page", "path": "." });
    lead.mate().does("create_artifact", make).await;
    let read = json!({ "artifact": "a1" });
    let read = lead.mate().does("read_artifact", read).await;
    assert!(read.contains("more.css"), "{read}");
    assert!(
        !read.contains("private") && !read.contains("app."),
        "{read}"
    );
}

/// A link that took the place of a chat's folder leads nowhere.
#[cfg(unix)]
#[tokio::test]
async fn a_folder_that_was_swapped_is_not_followed() {
    let lead = Lead::new(rest).await;
    let chat = new_chat(lead.core()).await;
    let folder = PathBuf::from(lead.core().load_thread(&chat.chat).unwrap().cwd);
    std::fs::write(lead.machine.path("home/index.html"), "secret").unwrap();
    std::fs::remove_dir(&folder).unwrap();
    std::os::unix::fs::symlink(lead.machine.path("home"), &folder).unwrap();
    for path in ["index.html", "."] {
        let make = json!({ "title": "x", "kind": "page", "path": path });
        chat.refused("create_artifact", make).await;
    }
}

#[tokio::test]
async fn an_agent_looks_at_a_picture() {
    let lead = Lead::new(rest).await;
    let work = lead.machine.path("work");
    let picture = image::RgbImage::from_pixel(3_000, 30, image::Rgb([200, 0, 0]));
    picture.save(work.join("red.jpg")).unwrap();
    std::fs::write(work.join("broken.png"), b"\x89PNG\r\n\x1a\nno").unwrap();
    let mate = lead.mate();
    let make = |path: &str| json!({ "title": "Red", "kind": "image", "path": path });
    mate.does("create_artifact", make("red.jpg")).await;
    let look = Request::AgentToolCall {
        name: "read_artifact".to_owned(),
        arguments: json!({ "artifact": "a1" }),
    };
    let seen = lead.core().handle_agent(look, &mate.agent).await.unwrap();
    let Response::Json { value } = seen else {
        panic!("{seen:?}")
    };
    let data = value["content"][1]["data"].as_str().unwrap();
    let data = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data).unwrap();
    let seen = image::load_from_memory(&data).unwrap().to_rgb8();
    assert_eq!(seen.width(), 1_568);
    assert!(seen.get_pixel(0, 0).0[0] > 150);

    mate.does("create_artifact", make("broken.png")).await;
    let said = mate
        .refused("read_artifact", json!({ "artifact": "a2" }))
        .await;
    assert!(said.contains("can't open that picture"), "{said}");
}

#[tokio::test]
async fn the_person_names_copies_takes_back_and_deletes() {
    let lead = Lead::new(rest).await;
    let core = lead.core();
    let mate = lead.mate();
    mate.does("create_artifact", doc("Prices")).await;
    let change = json!({ "artifact": "a1", "note": "All new", "content": "Gone." });
    mate.does("update_artifact", change).await;
    let id = all(core, &lead.project).await.remove(0).id;
    let artifact_id = id.clone();
    let title = "What we ask".to_owned();
    let rename = Request::RenameArtifact { artifact_id, title };
    assert_eq!(whole(core, rename).await.0.title, "What we ask");
    let back = Request::MakeArtifactLatest {
        artifact_id: id.clone(),
        version: 1,
    };
    let (now, versions, _) = whole(core, back).await;
    assert_eq!((now.version, &*versions[0].by), (3, "you"));
    assert_eq!(versions[0].agent, None);
    let seen = mate
        .does("read_artifact", json!({ "artifact": "a1" }))
        .await;
    assert!(seen.contains("Ten a month."), "{seen}");
    let copy = Request::DuplicateArtifact {
        artifact_id: id.clone(),
        version: 2,
    };
    let (copy, ..) = whole(core, copy).await;
    assert_eq!((&*copy.handle, &*copy.by), ("a2", "you"));

    let artifact_id = id.clone();
    let delete = Request::DeleteArtifact { artifact_id };
    let artifact_id = id.clone();
    let undo = Request::RestoreArtifact { artifact_id };
    core.handle(delete.clone()).await.unwrap();
    assert_eq!(all(core, &lead.project).await, std::slice::from_ref(&copy));
    let said = mate
        .refused("read_artifact", json!({ "artifact": "a1" }))
        .await;
    assert!(said.contains("deleted by the person"), "{said}");
    whole(core, undo.clone()).await;
    assert_eq!(all(core, &lead.project).await.len(), 2);
    assert_eq!(
        core.handle(undo.clone()).await.unwrap_err().code,
        ErrorCode::NotFound
    );

    // The daemon ends, and with it the Undo.
    core.handle(delete).await.unwrap();
    core.shutdown().await;
    let lead = lead.again().await;
    assert_eq!(all(lead.core(), &lead.project).await, [copy]);
    let undone = lead.core().handle(undo).await;
    assert_eq!(undone.unwrap_err().code, ErrorCode::NotFound);

    // All go with their project.
    let remove = Request::RemoveProject {
        project_id: lead.project.clone(),
    };
    let list = || lead.core().on_shelf(|all| all.list(None));
    assert_eq!(list().await.unwrap().len(), 1);
    lead.core().handle(remove).await.unwrap();
    assert!(list().await.unwrap().is_empty());
}

/// As the person's iPhone sees it, through the door.
#[tokio::test]
async fn a_device_sees_what_the_person_sees() {
    let lead = Lead::new(rest).await;
    let core = lead.core();
    let mate = lead.mate();
    mate.does("create_artifact", doc("Prices")).await;
    let change = json!({ "artifact": "a1", "note": "Dearer", "content": "Twelve a month." });
    mate.does("update_artifact", change).await;
    let info = all(core, &lead.project).await.remove(0);
    let listed = || core.device_artifacts(&lead.project);
    assert_eq!(listed().await.unwrap(), [(info.clone(), false)]);
    let id = info.id.as_str().parse().unwrap();
    let picture = core.on_shelf(move |all| all.set_picture(id, (2, 1), b"png"));
    assert!(picture.await.unwrap());
    assert_eq!(listed().await.unwrap(), [(info, true)]);
    let chats = core.chats_place().unwrap();
    assert!(core.device_artifacts(&chats).await.unwrap().is_empty());

    let one = core.device_artifact(id).await.unwrap().unwrap();
    assert_eq!((&one.project, &*one.title), (&lead.project, "Prices"));
    assert_eq!(one.picture.as_deref(), Some(&b"png"[..]));
    assert!(one.is_alone);
    // One that has much in it comes lighter.
    let mut seed = 1_u32;
    let busy = image::RgbaImage::from_fn(480, 300, |_, _| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let [a, b, c, _] = seed.to_be_bytes();
        image::Rgba([a, b, c, 255])
    });
    let mut png = std::io::Cursor::new(Vec::new());
    busy.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let png = png.into_inner();
    assert!(png.len() > 200 * 1_024);
    let kept = core.on_shelf(move |all| all.set_picture(id, (2, 1), &png));
    assert!(kept.await.unwrap());
    let heavy = core.device_artifact(id).await.unwrap().unwrap();
    let light = heavy.picture.unwrap();
    assert!(light.starts_with(b"\xff\xd8") && light.len() <= 200 * 1_024);
    let versions = one.versions.iter().map(|one| (one.version, &*one.note));
    assert_eq!(versions.collect::<Vec<_>>(), [(2, "Dearer"), (1, "")]);
    let file = |version: u32, name: &str| core.device_artifact_file(id, version, name.to_owned());
    for (version, words) in [(1, "Ten a month."), (2, "Twelve a month.")] {
        let newest = &one.versions[0];
        let expected = one
            .versions
            .iter()
            .find(|one| one.version == version)
            .map(|one| one.stamp.clone());
        let (_, own, stamp) = file(version, &newest.entry).await.unwrap().unwrap();
        assert!(String::from_utf8_lossy(&own).contains(words));
        assert_eq!(Some(stamp), expected);
        // Shown by Aere's own page, not as the agent wrote it.
        let (mime, view, _stamp) = file(version, &newest.view).await.unwrap().unwrap();
        assert!(mime.starts_with("text/html"), "{mime}");
        assert_ne!(view, own);
    }
    for (version, name) in [(1, "none.md"), (1, "../a1"), (3, "index.md"), (1, "")] {
        assert_eq!(file(version, name).await.unwrap(), None, "{name}");
    }
    assert_eq!(file(1, &"x".repeat(100_000)).await.unwrap(), None);

    let artifact_id = ArtifactId(id.to_string());
    let delete = Request::DeleteArtifact { artifact_id };
    let received = std::path::Path::new("/nowhere");
    core.handle_device(delete, received).await.unwrap();
    assert!(listed().await.unwrap().is_empty());
    assert_eq!(core.device_artifact(id).await.unwrap(), None);
    assert_eq!(file(2, &one.versions[0].entry).await.unwrap(), None);
}

#[tokio::test]
async fn a_deleted_one_is_gone_after_its_undo() {
    let mut machine = Machine::new(rest, rest);
    machine.undo = Duration::from_millis(1);
    let lead = Lead::on(machine).await;
    lead.mate().does("create_artifact", doc("Prices")).await;
    let id = all(lead.core(), &lead.project).await.remove(0).id;
    let artifact_id = id.clone();
    let delete = Request::DeleteArtifact { artifact_id };
    lead.core().handle(delete).await.unwrap();
    let gone = async {
        let used = || lead.core().on_shelf(|all| all.used_bytes(None));
        while used().await.unwrap() > 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(HUNG, gone).await.unwrap();
}

#[tokio::test]
async fn comments_go_to_the_chat_that_made_it_and_go_when_it_answers() {
    let lead = Lead::new(rest).await;
    let core = lead.core();
    let chat = lead.thread("look").await.id;
    lead.rests(&chat).await;
    let hand = Mate::of(core, &chat);
    hand.does("create_artifact", doc("Prices")).await;
    let on = all(core, &lead.project).await.remove(0);
    let first = remark(core, &on, "Say why.").await;
    let second = remark(core, &on, "And how.").await;
    let third = remark(core, &on, "Not this.").await;
    let edit = Request::EditArtifactComment {
        artifact_id: on.id.clone(),
        comment_id: second.clone(),
        body: "And when.".to_owned(),
    };
    whole(core, edit).await;
    let remove = Request::RemoveArtifactComments {
        artifact_id: on.id.clone(),
        comment_ids: vec![third.clone()],
    };
    assert_eq!(whole(core, remove).await.2.len(), 2);

    let sending = send(&on, &[first, second, third.clone()]);
    let (_, _, comments) = whole(core, sending.clone()).await;
    let to: Vec<_> = comments
        .iter()
        .map(|c| c.sent.as_ref().map(|sent| &*sent.to))
        .collect();
    assert_eq!(to, [Some("t1"), Some("t1")]);
    // As the person's own message.
    until("it is there", || delivered(core, &chat).len() == 2).await;
    let (text, from) = delivered(core, &chat).pop().unwrap();
    assert_eq!(from, None);
    assert!(
        text.starts_with("Comments on a1 · “Prices” (v1):\n1. ")
            && text.contains("Say why.")
            && text.contains("And when.")
            && !text.contains("Not this."),
        "{text}"
    );
    lead.rests(&chat).await;
    let arrived = async {
        while read(core, &on.id)
            .await
            .2
            .iter()
            .any(|c| c.sent.as_ref().unwrap().is_on_its_way)
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(HUNG, arrived).await.unwrap();
    // Once.
    let again = core.handle(sending).await.unwrap_err();
    assert_eq!(again.code, ErrorCode::BadRequest);

    let restore = Request::RestoreArtifactComments {
        artifact_id: on.id.clone(),
        comment_ids: vec![third],
    };
    assert_eq!(whole(core, restore).await.2.len(), 3);
    let change = json!({ "artifact": "a1", "note": "Why and when", "content": "Because." });
    hand.does("update_artifact", change).await;
    let left = read(core, &on.id).await.2;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].body, "Not this.");
}

/// Nothing is lost when the chat can't take them.
#[tokio::test]
async fn comments_that_do_not_arrive_are_unsent_again() {
    // Its program can't reach its model: it says nothing.
    let breaks: Script = |me, message| {
        Box::pin(async move {
            if message.contains("Comments") {
                me.events.send(HarnessEvent::TurnCompleted {
                    status: TurnStatus::Failed,
                    usage: None,
                    error: Some("no network".to_owned()),
                });
                return ENDED.to_owned();
            }
            if message.contains("for ever") {
                std::future::pending::<()>().await;
            }
            "Done.".to_owned()
        })
    };
    let lead = Lead::with(breaks, rest).await;
    let core = lead.core();
    lead.mate().does("create_artifact", doc("Prices")).await;
    let on = all(core, &lead.project).await.remove(0);
    let one = remark(core, &on, "Say why.").await;
    let sending = send(&on, std::slice::from_ref(&one));
    core.handle(sending).await.unwrap();
    let is_back = async {
        while read(core, &on.id).await.2[0].sent.is_some() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(HUNG, is_back).await.unwrap();
    lead.rests(&lead.chat).await;

    // While it is at work they wait in line, as what the person types does.
    lead.person_writes("Work for ever.").await;
    let two = remark(core, &on, "And how.").await;
    let there = whole(core, send(&on, &[two])).await.2;
    let sent = |there: &[ArtifactComment]| {
        let two = there.iter().find(|c| c.body == "And how.").unwrap();
        two.sent.as_ref().map(|sent| sent.is_on_its_way)
    };
    assert_eq!(sent(&there), Some(true));
    // Not any more once the person takes them out.
    let queue = core.with_store(|s| s.queue(&lead.chat)).unwrap();
    let [waiting] = &queue[..] else {
        panic!("{queue:?}");
    };
    assert!(waiting.text.contains("And how."));
    // Whatever else comes and goes there.
    let out = async |id| {
        let out = Request::Dequeue {
            thread_id: lead.chat.clone(),
            id,
        };
        core.handle(out).await.unwrap();
    };
    let more = Request::Enqueue {
        thread_id: lead.chat.clone(),
        text: "And more.".to_owned(),
        attachments: Vec::new(),
        answers: None,
        reply: None,
    };
    core.handle(more).await.unwrap();
    let queue = core.with_store(|s| s.queue(&lead.chat)).unwrap();
    out(waiting.id).await;
    out(queue.last().unwrap().id).await;
    let is_back = async {
        while sent(&read(core, &on.id).await.2).is_some() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(HUNG, is_back).await.unwrap();
}

/// What waits in line is still there after a restart, and isn't sent twice.
#[tokio::test]
async fn comments_in_line_stay_sent() {
    let lead = Lead::with(toil, rest).await;
    lead.mate().does("create_artifact", doc("Prices")).await;
    let on = all(lead.core(), &lead.project).await.remove(0);
    lead.person_writes("Work.").await;
    let one = remark(lead.core(), &on, "Say why.").await;
    lead.core().handle(send(&on, &[one])).await.unwrap();
    let lead = lead.again().await;
    let there = read(lead.core(), &on.id).await.2;
    assert!(there[0].sent.is_some());
    // It may leave the line for the chat just now.
    let is_there_once = || {
        let queue = lead.core().with_store(|s| s.queue(&lead.chat)).unwrap();
        let given = super::delivered(lead.core(), &lead.chat);
        let given = given.iter().map(|(text, _)| text);
        let texts = queue.iter().map(|m| &m.text).chain(given);
        texts.filter(|text| text.contains("Say why.")).count() == 1
    };
    until("it is there once", is_there_once).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(is_there_once());
}

/// Its agent goes on with them once its plan has room again.
#[tokio::test]
async fn comments_that_a_limit_stops_do_not_come_back() {
    let stops: Script = |me, message| {
        Box::pin(async move {
            if message.contains("Comments") {
                let resets_at_ms = Some(loft_store::now_ms() + 3_600_000);
                let limit = loft_harness::LimitHit { resets_at_ms };
                me.events.send(HarnessEvent::LimitReached(limit));
                me.events.send(HarnessEvent::TurnCompleted {
                    status: TurnStatus::Failed,
                    usage: None,
                    error: Some("limit".to_owned()),
                });
                return ENDED.to_owned();
            }
            "Done.".to_owned()
        })
    };
    let lead = Lead::with(stops, rest).await;
    let core = lead.core();
    lead.mate().does("create_artifact", doc("Prices")).await;
    let on = all(core, &lead.project).await.remove(0);
    let one = remark(core, &on, "Say why.").await;
    core.handle(send(&on, &[one])).await.unwrap();
    until("it stopped", || {
        core.load_thread(&lead.chat).unwrap().status == ThreadStatus::Error
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let is_on_its_way = async || {
        let there = read(core, &on.id).await.2;
        there[0].sent.as_ref().unwrap().is_on_its_way
    };
    assert!(is_on_its_way().await);
    let resume = Request::ResumeAtReset {
        thread_id: lead.chat.clone(),
        on: true,
    };
    core.handle(resume).await.unwrap();
    core.resume_due(loft_store::now_ms() + 3_700_000);
    let arrived = async {
        while is_on_its_way().await {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(HUNG, arrived).await.unwrap();
}

/// A deletion's Undo isn't cut short by the time of the one before.
#[tokio::test]
async fn each_deletion_has_its_own_undo() {
    let lead = Lead::new(rest).await;
    let core = lead.core();
    for title in ["One", "Two"] {
        lead.mate().does("create_artifact", doc(title)).await;
    }
    let ids = all(core, &lead.project).await;
    let mut seen = Vec::new();
    for at in [0, 0, 1, 0] {
        let artifact_id = ids[at].id.clone();
        let id = crate::project_artifacts::uuid(artifact_id.as_str()).unwrap();
        let undo = Request::RestoreArtifact {
            artifact_id: artifact_id.clone(),
        };
        core.handle(Request::DeleteArtifact { artifact_id })
            .await
            .unwrap();
        let number = crate::lock(&core.shelf.leaving)[&id];
        assert!(!seen.contains(&number), "{number} after {seen:?}");
        seen.push(number);
        core.handle(undo).await.unwrap();
    }
}

/// Files that take for ever to read, or a picture that is being unpacked,
/// keep nobody from the rest, and what needs no file is made meanwhile.
#[tokio::test]
async fn a_slow_file_holds_up_nobody() {
    let lead = Lead::new(rest).await;
    let core = lead.core();
    let mate = lead.mate();
    let picture = lead.machine.path("work/photo.png");
    image::RgbImage::new(30, 30).save(&picture).unwrap();
    let photo = json!({ "title": "Photo", "kind": "image", "path": "photo.png" });
    mate.does("create_artifact", photo).await;
    let hand = lead.thread("Look.").await.id;
    lead.rests(&hand).await;
    let hand = Mate::of(core, &hand);
    std::fs::write(lead.machine.path("work/prices.md"), "Ten.").unwrap();
    let shelf = &core.shelf;
    let readers = crate::project_artifacts::READERS as u32;
    let reads = shelf.reading.acquire_many(readers).await.unwrap();
    let unpacks = shelf.unpacking.acquire().await.unwrap();
    let prices = json!({ "title": "Prices", "kind": "doc", "path": "prices.md" });
    let mut made = std::pin::pin!(hand.does("create_artifact", prices));
    let has_its_turn = || {
        let calls = crate::lock(&shelf.calls);
        calls.values().any(|call| call.try_lock().is_err())
    };
    tokio::select! {
        _ = &mut made => panic!("it was read"),
        () = until("it is at work", has_its_turn) => {}
    }
    // The same agent's next call waits for that one.
    let mut next = std::pin::pin!(hand.does("list_artifacts", json!({})));
    let look = json!({ "artifact": "a1" });
    let mut seen = std::pin::pin!(mate.does("read_artifact", look));
    let others = async {
        let other = lead.thread("Look too.").await.id;
        lead.rests(&other).await;
        let other = Mate::of(core, &other);
        let made = other.does("create_artifact", doc("Words"));
        tokio::time::timeout(HUNG, made).await.unwrap();
        assert_eq!(all(core, &lead.project).await.len(), 2);
    };
    tokio::select! {
        biased;
        _ = &mut made => panic!("it was read"),
        _ = &mut next => panic!("it didn't wait"),
        _ = &mut seen => panic!("it was unpacked"),
        () = others => {}
    }
    drop((reads, unpacks));
    made.await;
    next.await;
    seen.await;
    assert_eq!(all(core, &lead.project).await.len(), 3);
}

/// A project goes also when its artifacts can't be read.
#[tokio::test]
async fn a_damaged_store_keeps_no_project() {
    let machine = Machine::new(rest, rest);
    let file = machine.path("private/artifacts.db");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        "no database at all, but a text of some length".repeat(100),
    )
    .unwrap();
    let lead = Lead::on(machine).await;
    let said = lead.mate().refused("list_artifacts", json!({})).await;
    assert!(!said.is_empty());
    let project_id = lead.project.clone();
    let remove = Request::RemoveProject { project_id };
    lead.core().handle(remove).await.unwrap();
    assert!(lead.core().project(&lead.project).is_err());
}

impl Lead {
    pub(super) async fn asks(
        &self,
        request: Request,
    ) -> Result<Response, loft_protocol::ErrorBody> {
        // (On a stack of its own, as from a window: a long test has little left in a debug build.)
        let core = self.core().clone();
        let answer = tokio::spawn(async move { core.handle(request).await });
        answer.await.unwrap()
    }

    pub(super) async fn saved(&self, of: &ArtifactInfo, format: ArtifactFormat, to: &Path) -> bool {
        let save = Request::SaveArtifact {
            artifact_id: of.id.clone(),
            version: 1,
            format,
            frame: None,
            to: to.to_str().unwrap().to_owned(),
        };
        self.asks(save).await.is_ok()
    }
}

#[tokio::test]
async fn it_is_saved_where_the_person_says() {
    let lead = Lead::new(rest).await;
    let mate = lead.mate();
    let site = lead.machine.path("work/site");
    std::fs::create_dir_all(&site).unwrap();
    std::fs::write(site.join("index.html"), "<p>hi").unwrap();
    std::fs::write(site.join("a.css"), "p{}").unwrap();
    let drawing = "<svg><script>a()</script><circle r=\"9\"/></svg>";
    std::fs::write(site.join("a.svg"), drawing).unwrap();
    std::fs::write(lead.machine.path("work/one.html"), "<p>hi").unwrap();
    std::fs::write(lead.machine.path("work/one.svg"), drawing).unwrap();
    let mut jpeg = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(900, 600)
        .write_to(&mut jpeg, image::ImageFormat::Jpeg)
        .unwrap();
    std::fs::write(lead.machine.path("work/photo.jpg"), jpeg.get_ref()).unwrap();
    mate.does("create_artifact", doc("Prices")).await;
    for (title, kind, path) in [
        ("Site", "page", "site"),
        ("Page", "page", "one.html"),
        ("Drawing", "diagram", "one.svg"),
        ("Photo", "image", "photo.jpg"),
    ] {
        let made = json!({ "title": title, "kind": kind, "path": path });
        mate.does("create_artifact", made).await;
    }
    let found = all(lead.core(), &lead.project).await;
    let of = |title: &str| found.iter().find(|one| one.title == title).unwrap();
    let to = tempfile::tempdir().unwrap();
    let to = |name: &str| to.path().join(name);

    // Over what is there, as the person was asked, and over that alone.
    std::fs::write(to("x.md"), "a longer text that was there before").unwrap();
    std::fs::hard_link(to("x.md"), to("y.md")).unwrap();
    assert!(
        lead.saved(of("Prices"), ArtifactFormat::Markdown, &to("x.md"))
            .await
    );
    assert_eq!(std::fs::read_to_string(to("x.md")).unwrap(), PRICES);
    let other = std::fs::read_to_string(to("y.md")).unwrap();
    assert_eq!(other, "a longer text that was there before");
    std::fs::remove_file(to("y.md")).unwrap();
    assert!(
        lead.saved(of("Photo"), ArtifactFormat::Image, &to("p.jpg"))
            .await
    );
    assert_eq!(&std::fs::read(to("p.jpg")).unwrap(), jpeg.get_ref());
    assert!(
        lead.saved(of("Photo"), ArtifactFormat::Png, &to("p.png"))
            .await
    );
    let png = image::open(to("p.png")).unwrap();
    assert_eq!((png.width(), png.height()), (900, 600));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let as_usual = std::fs::metadata(to("p.jpg")).unwrap().permissions().mode();
        std::fs::write(to("usual"), "").unwrap();
        let usual = std::fs::metadata(to("usual")).unwrap().permissions().mode();
        assert_eq!(as_usual, usual);
        std::fs::remove_file(to("usual")).unwrap();
    }
    // A folder never.
    assert!(
        lead.saved(of("Site"), ArtifactFormat::Folder, &to("s"))
            .await
    );
    assert_eq!(std::fs::read(to("s").join("a.css")).unwrap(), b"p{}");
    // What a browser opens has its limits with it.
    for (what, format, name) in [
        ("Page", ArtifactFormat::Html, "p.html"),
        ("Drawing", ArtifactFormat::Svg, "d.svg"),
    ] {
        assert!(lead.saved(of(what), format, &to(name)).await, "{name}");
    }
    for page in [to("p.html"), to("s").join("index.html")] {
        let page = std::fs::read_to_string(page).unwrap();
        assert!(page.contains("connect-src 'none'"), "{page}");
        assert!(page.ends_with("<p>hi"), "{page}");
    }
    for drawing in [to("d.svg"), to("s").join("a.svg")] {
        let drawing = std::fs::read_to_string(drawing).unwrap();
        assert!(drawing.contains("circle") && !drawing.contains("script"));
    }
    std::fs::remove_file(to("p.html")).unwrap();
    std::fs::remove_file(to("d.svg")).unwrap();
    assert!(
        !lead
            .saved(of("Site"), ArtifactFormat::Folder, &to("s"))
            .await
    );

    // Not as something else, nor nowhere.
    assert!(
        !lead
            .saved(of("Site"), ArtifactFormat::Html, &to("no.html"))
            .await
    );
    assert!(
        !lead
            .saved(of("Prices"), ArtifactFormat::Image, &to("no.png"))
            .await
    );
    assert!(
        !lead
            .saved(of("Prices"), ArtifactFormat::Markdown, Path::new("no.md"))
            .await
    );
    // Its name says what it is.
    for (what, format, name) in [
        ("Prices", ArtifactFormat::Markdown, "no"),
        ("Prices", ArtifactFormat::Markdown, "no.sh"),
        ("Prices", ArtifactFormat::Markdown, ".md"),
        ("Prices", ArtifactFormat::Markdown, "no.md.command"),
        ("Prices", ArtifactFormat::Pdf, "no.md"),
        ("Photo", ArtifactFormat::Image, "no.png"),
        ("Photo", ArtifactFormat::Png, "no.jpg"),
        ("Site", ArtifactFormat::Folder, "no.app"),
    ] {
        assert!(!lead.saved(of(what), format, &to(name)).await, "{name}");
    }
    for (what, format, name) in [
        ("Prices", ArtifactFormat::Markdown, "X2.MD"),
        ("Photo", ArtifactFormat::Image, "p2.jpeg"),
        ("Site", ArtifactFormat::Folder, "Site 1.2"),
    ] {
        assert!(lead.saved(of(what), format, &to(name)).await, "{name}");
        let made = to(name);
        std::fs::remove_file(&made)
            .or_else(|_| std::fs::remove_dir_all(&made))
            .unwrap();
    }
    let nowhere = to("no").join("where.md");
    assert!(
        !lead
            .saved(of("Prices"), ArtifactFormat::Markdown, &nowhere)
            .await
    );
    let mut there: Vec<_> = std::fs::read_dir(to("s").parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    there.sort();
    assert_eq!(there, ["p.jpg", "p.png", "s", "x.md"]);
}

#[tokio::test]
async fn a_picture_has_a_small_one_for_lists() {
    let lead = Lead::new(rest).await;
    let file = lead.machine.path("work/photo.png");
    image::RgbImage::new(900, 600).save(&file).unwrap();
    std::fs::write(lead.machine.path("work/broken.png"), b"\x89PNG\r\n\x1a\nno").unwrap();
    let mate = lead.mate();
    for name in ["photo", "broken"] {
        let path = format!("{name}.png");
        let made = json!({ "title": name, "kind": "image", "path": path });
        mate.does("create_artifact", made).await;
    }
    mate.does("create_artifact", doc("Prices")).await;
    let found = all(lead.core(), &lead.project).await;
    let picture = async |title: &str| {
        let one = found.iter().find(|one| one.title == title).unwrap();
        let artifact_id = one.id.clone();
        lead.asks(Request::ArtifactPicture { artifact_id }).await
    };
    let mut events = lead.core().subscribe();
    for _ in 0..2 {
        let Ok(Response::Picture { png }) = picture("photo").await else {
            panic!("no picture");
        };
        let small = image::load_from_memory(&png.0).unwrap();
        assert_eq!((small.width(), small.height()), (450, 300));
        let id = found
            .iter()
            .find(|one| one.title == "photo")
            .unwrap()
            .id
            .clone();
        let id = crate::project_artifacts::uuid(id.as_str()).unwrap();
        let kept = lead.core().on_shelf(move |all| all.picture(id)).await;
        assert_eq!(kept.unwrap(), Some((png.0, false)));
    }
    // Who lists them hears of it once, when it was drawn.
    let mut told = 0;
    while let Ok(message) = events.try_recv() {
        if let BusMsg::Event(event) = message {
            told += usize::from(matches!(event.event, Event::ArtifactsChanged { .. }));
        }
    }
    assert_eq!(told, 1);
    assert_eq!(
        picture("broken").await.unwrap_err().code,
        ErrorCode::NotFound
    );
    // Neither is tried again and again, nor held against it once it is back.
    let undrawn = || crate::lock(&lead.core().shelf.undrawn).len();
    assert_eq!(undrawn(), 1);
    let broken = found.iter().find(|one| one.title == "broken").unwrap();
    let artifact_id = broken.id.clone();
    lead.asks(Request::DeleteArtifact { artifact_id })
        .await
        .unwrap();
    assert_eq!(undrawn(), 0);
    // There is no browser in these tests, and there may be one later.
    let none = picture("Prices").await.unwrap_err();
    assert_eq!(none.code, ErrorCode::Unsupported);
    assert_eq!(undrawn(), 0);
}

/// An agent hears what goes wrong in the latest version, whichever the person
/// looks at.
#[tokio::test]
async fn mistakes_belong_to_a_version() {
    let home = tempfile::tempdir().unwrap();
    let mut machine = Machine::new(rest, rest);
    machine.paths = Some(loft_config::Paths::new(home.path().to_owned()));
    let lead = Lead::on(machine).await;
    let mate = lead.mate();
    let made = json!({ "title": "Prices", "kind": "page", "content": "<h1>Prices</h1>" });
    mate.does("create_artifact", made).await;
    let id = all(lead.core(), &lead.project).await.remove(0).id;
    let page = async |version| {
        let artifact = lead.core().artifact(&id).await.unwrap();
        let shown = lead.core().showing(&artifact, (version, None)).await;
        shown.unwrap().0.host
    };
    let read = async |version: Option<u32>| {
        let mut read = json!({ "artifact": "a1" });
        if let Some(version) = version {
            read["version"] = json!(version);
        }
        mate.does("read_artifact", read).await
    };
    let first = page(None).await;
    for _ in 0..2 {
        first.went_wrong("first mistake".to_owned());
    }
    assert_eq!(read(None).await.matches("first mistake").count(), 1);
    let change = json!({ "artifact": "a1", "note": "New", "content": "New." });
    mate.does("update_artifact", change).await;
    assert!(!read(None).await.contains("mistake"));
    let second = page(None).await;
    // The one before is still open somewhere, or is opened again.
    first.went_wrong("late mistake".to_owned());
    let old = page(Some(1)).await;
    old.went_wrong("old mistake".to_owned());
    let mut events = lead.core().subscribe();
    second.went_wrong("second mistake".to_owned());
    let said = read(None).await;
    assert!(said.contains("second mistake"), "{said}");
    let told = async {
        loop {
            let event = events.recv().await.unwrap();
            if let BusMsg::Event(event) = event
                && let Event::ArtifactsChanged { artifact_id, .. } = &event.event
            {
                assert_eq!(*artifact_id, id);
                break;
            }
        }
    };
    tokio::time::timeout(HUNG, told).await.unwrap();
    // The person can read the same.
    let artifact_id = id.clone();
    let request = Request::ReadArtifact { artifact_id };
    let Response::Artifact { page_errors, .. } = lead.core().handle(request).await.unwrap() else {
        panic!("no artifact");
    };
    assert_eq!(page_errors, ["second mistake"]);
    assert!(!said.contains("late") && !said.contains("old"), "{said}");
    assert!(!read(Some(1)).await.contains("mistake"));
    for nth in 0..40 {
        second.went_wrong(format!("mistake {nth}"));
    }
    assert!(!read(None).await.contains("mistake 30"));
}

/// A document's page stays while its versions come: what goes wrong in it is
/// the latest one's.
#[tokio::test]
async fn a_documents_page_tells_what_went_wrong_in_its_latest() {
    let home = tempfile::tempdir().unwrap();
    let mut machine = Machine::new(rest, rest);
    machine.paths = Some(loft_config::Paths::new(home.path().to_owned()));
    let lead = Lead::on(machine).await;
    let mate = lead.mate();
    mate.does("create_artifact", doc("Prices")).await;
    let id = all(lead.core(), &lead.project).await.remove(0).id;
    let artifact = lead.core().artifact(&id).await.unwrap();
    let shown = lead.core().showing(&artifact, (None, None));
    let page = shown.await.unwrap().0.host;
    let read = async || {
        mate.does("read_artifact", json!({ "artifact": "a1" }))
            .await
    };
    let hears = async |what: &str| {
        let hears = async {
            while !read().await.contains(what) {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(HUNG, hears).await.expect(what);
    };
    page.went_wrong("first mistake".to_owned());
    hears("first mistake").await;
    let change = json!({ "artifact": "a1", "note": "New", "content": "New." });
    mate.does("update_artifact", change).await;
    page.went_wrong("second mistake".to_owned());
    hears("second mistake").await;
    assert!(!read().await.contains("first"));
}

/// Needs Chrome: `cargo test -p loft-core --lib live_an_artifact_opens --
/// --ignored`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_an_artifact_opens_and_its_agent_hears_what_went_wrong() {
    let home = tempfile::tempdir().unwrap();
    let mut machine = Machine::new(rest, rest);
    machine.paths = Some(loft_config::Paths::new(home.path().to_owned()));
    let lead = Lead::on(machine).await;
    let mate = lead.mate();
    let page = json!({
        "title": "Site",
        "kind": "page",
        "content": "<h1 style=\"margin:0;height:50px\">Prices</h1><script>missing()</script>",
    });
    mate.does("create_artifact", page).await;
    let one = all(lead.core(), &lead.project).await.remove(0);
    let open = |version| Request::ArtifactOpen {
        artifact_id: one.id.clone(),
        version,
        play: None,
        width: 800,
        height: 600,
        scale: 1.,
        is_dark: true,
    };
    let Ok(Response::Page { page }) = lead.asks(open(None)).await else {
        panic!("no page");
    };
    let gone = lead.asks(open(Some(2))).await.unwrap_err();
    assert_eq!(gone.code, ErrorCode::NotFound);
    let watched = loft_protocol::Topic::Page(page.id.clone());
    let from_afar = crate::RemotePolicy {
        allow_terminal: false,
        allow_browser: false,
    };
    (lead.core().check_remote_topic(&watched, &from_afar)).unwrap();
    let reload = Request::PageNavigate {
        id: page.id.clone(),
        nav: loft_protocol::PageNav::Reload,
    };
    let close = Request::PageClose {
        id: page.id.clone(),
    };
    let capture = Request::PageCapture {
        id: page.id.clone(),
    };
    for (asked, may) in [(&reload, true), (&close, true), (&capture, false)] {
        let checked = lead.core().check_remote(asked, &from_afar);
        assert_eq!(checked.is_ok(), may, "{asked:?}");
    }
    let read = async || {
        mate.does("read_artifact", json!({ "artifact": "a1" }))
            .await
    };
    let said = async {
        while !read().await.contains("missing is not defined (line 1)") {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(HUNG, said).await.unwrap();

    // The person comments on what they see, and finds it again.
    let at = Request::ArtifactAt {
        id: page.id.clone(),
        x: 10.,
        y: 10.,
        to: None,
    };
    let Ok(Response::ArtifactSpot { spot: Some(spot) }) = lead.asks(at).await else {
        panic!("nothing there");
    };
    assert_eq!(spot.place, "On the heading “Prices”");
    let add = Request::AddArtifactComment {
        artifact_id: one.id.clone(),
        version: 1,
        anchor: spot.anchor,
        body: "Shorter".into(),
    };
    let (_, _, comments) = whole(lead.core(), add).await;
    assert_eq!(comments[0].place, spot.place);
    let pins = Request::ArtifactPins {
        id: page.id.clone(),
    };
    let Ok(Response::ArtifactPins { pins }) = lead.asks(pins).await else {
        panic!("no pins");
    };
    assert_eq!(
        (&pins[0].id, pins[0].rect),
        (&comments[0].id, Some(spot.rects[0]))
    );

    let artifact_id = one.id.clone();
    let picture = lead.asks(Request::ArtifactPicture { artifact_id }).await;
    assert!(
        matches!(picture, Ok(Response::Picture { .. })),
        "{picture:?}"
    );
    let to = home.path().join("it.pdf");
    assert!(lead.saved(&one, ArtifactFormat::Pdf, &to).await);
    assert!(std::fs::read(&to).unwrap().starts_with(b"%PDF"));

    // Deleted, it shows no more.
    let artifact_id = one.id.clone();
    lead.asks(Request::DeleteArtifact { artifact_id })
        .await
        .unwrap();
    assert!(
        lead.core()
            .check_remote_topic(&watched, &from_afar)
            .is_err()
    );
    lead.asks(open(None)).await.unwrap_err();
    lead.core().shutdown().await;
}

#[tokio::test]
async fn video_artifacts_validate_version_comment_place_and_save() {
    fn iso_box(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let size = (8 + payload.len()) as u32;
        let mut out = Vec::with_capacity(size as usize);
        out.extend_from_slice(&size.to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(payload);
        out
    }
    fn video_container(major: &[u8; 4], handler: &[u8; 4]) -> Vec<u8> {
        let mut ftyp = Vec::with_capacity(12);
        ftyp.extend_from_slice(major);
        ftyp.extend_from_slice(&0u32.to_be_bytes());
        ftyp.extend_from_slice(major);
        let mut hdlr = vec![0u8; 12];
        hdlr[8..12].copy_from_slice(handler);
        let moov = iso_box(
            b"moov",
            &iso_box(b"trak", &iso_box(b"mdia", &iso_box(b"hdlr", &hdlr))),
        );
        let mut out = iso_box(b"ftyp", &ftyp);
        out.extend_from_slice(&moov);
        out
    }

    let mut machine = Machine::new(rest, rest);
    let home = tempfile::tempdir().unwrap();
    let paths = loft_config::Paths::new(home.path().to_owned());
    machine.paths = Some(paths.clone());
    let lead = Lead::on(machine).await;
    let work = lead.machine.path("work");
    let mp4 = video_container(b"isom", b"vide");
    let mov = video_container(b"qt  ", b"vide");
    let audio_only = video_container(b"isom", b"soun");
    std::fs::write(work.join("demo.mp4"), &mp4).unwrap();
    std::fs::write(work.join("demo.mov"), &mov).unwrap();
    std::fs::write(work.join("audio.mp4"), &audio_only).unwrap();
    std::fs::write(work.join("fake.mp4"), b"not a video").unwrap();
    std::fs::write(lead.machine.path("outside.mp4"), &mp4).unwrap();

    let mate = lead.mate();
    // Refuses content, fake bytes, audio-only ISO BMFF, and outside path.
    let no_content = mate
        .refused(
            "create_artifact",
            json!({ "title": "Demo", "kind": "video", "content": "x" }),
        )
        .await;
    assert!(no_content.contains("not content"), "{no_content}");
    let bad_magic = mate
        .refused(
            "create_artifact",
            json!({ "title": "Demo", "kind": "video", "path": "fake.mp4" }),
        )
        .await;
    assert!(bad_magic.contains("MP4, MOV or WebM"), "{bad_magic}");
    let no_video_track = mate
        .refused(
            "create_artifact",
            json!({ "title": "Audio", "kind": "video", "path": "audio.mp4" }),
        )
        .await;
    assert!(
        no_video_track.contains("MP4, MOV or WebM"),
        "{no_video_track}"
    );
    let outside = mate
        .refused(
            "create_artifact",
            json!({ "title": "Demo", "kind": "video", "path": "../outside.mp4" }),
        )
        .await;
    assert!(outside.contains("outside your working folder"), "{outside}");

    // Creates v1 (.mp4), lists, reads metadata, updates to v2 (.mov), clones with based_on, refuses edit.
    let created = mate
        .does(
            "create_artifact",
            json!({ "title": "Walkthrough", "kind": "video", "path": "demo.mp4" }),
        )
        .await;
    assert!(created.contains("(video, v1"), "{created}");
    let listed = mate.does("list_artifacts", json!({})).await;
    assert!(listed.contains("Walkthrough · video · v1"), "{listed}");
    let metadata = mate
        .does("read_artifact", json!({ "artifact": "a1" }))
        .await;
    assert!(metadata.contains("a1 · video · v1 of 1"), "{metadata}");
    assert!(metadata.contains("video.mp4"), "{metadata}");

    let updated = mate
        .does(
            "update_artifact",
            json!({ "artifact": "a1", "path": "demo.mov", "note": "Retake" }),
        )
        .await;
    assert!(updated.contains("v2 (Retake)"), "{updated}");

    let cloned = mate
        .does(
            "create_artifact",
            json!({ "title": "Walkthrough copy", "kind": "video", "based_on": "a1@v1" }),
        )
        .await;
    assert!(cloned.contains("based on a1 v1"), "{cloned}");

    let no_edit = mate
        .refused(
            "edit_artifact",
            json!({
                "artifact": "a1",
                "note": "edit",
                "edits": [{ "old_text": "a", "new_text": "b" }]
            }),
        )
        .await;
    assert!(no_edit.contains("is a video"), "{no_edit}");

    // Protocol metadata, comments, immutable per-version PlaceArtifact, SaveArtifact, CopyArtifact refusal, and bounded device_artifact_part.
    let items = all(lead.core(), &lead.project).await;
    let video = items.iter().find(|one| one.handle == "a1").unwrap();
    assert_eq!((video.kind, video.version), (ArtifactKind::Video, 2));
    let (_, versions, _) = read(lead.core(), &video.id).await;
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0].formats, vec![ArtifactFormat::Video]);
    assert_eq!(versions[0].video, "mov");
    assert_eq!(versions[1].video, "mp4");

    let add = Request::AddArtifactComment {
        artifact_id: video.id.clone(),
        version: 2,
        anchor: json!({ "what": "video" }),
        body: "Trim the intro".into(),
    };
    let (_, _, comments) = whole(lead.core(), add).await;
    assert_eq!(comments[0].place, "On the video");

    // Per-version immutable placement: placing v2 does not remove v1, and placing v1 again reuses it.
    let Ok(Response::Text { text: v1_path }) = lead
        .asks(Request::PlaceArtifact {
            artifact_id: video.id.clone(),
            version: 1,
        })
        .await
    else {
        panic!("expected placed v1 video path");
    };
    let Ok(Response::Text { text: v2_path }) = lead
        .asks(Request::PlaceArtifact {
            artifact_id: video.id.clone(),
            version: 2,
        })
        .await
    else {
        panic!("expected placed v2 video path");
    };
    let placed_v1 = PathBuf::from(&v1_path);
    let placed_v2 = PathBuf::from(&v2_path);
    assert_ne!(placed_v1, placed_v2);
    assert_eq!(placed_v1.extension().and_then(|e| e.to_str()), Some("mp4"));
    assert_eq!(placed_v2.extension().and_then(|e| e.to_str()), Some("mov"));
    assert_eq!(std::fs::read(&placed_v1).unwrap(), mp4);
    assert_eq!(std::fs::read(&placed_v2).unwrap(), mov);
    let Ok(Response::Text { text: v1_again }) = lead
        .asks(Request::PlaceArtifact {
            artifact_id: video.id.clone(),
            version: 1,
        })
        .await
    else {
        panic!("expected cached v1 video path");
    };
    assert_eq!(v1_again, v1_path);

    // Bounded device_artifact_part reads slice without materializing full blob and preserves stamp.
    let vid_uuid = uuid::Uuid::parse_str(video.id.as_str()).unwrap();
    let (mime1, total1, chunk1, stamp1) = lead
        .core()
        .device_artifact_part(vid_uuid, 2, "video.mov".into(), 0, 16)
        .await
        .unwrap()
        .unwrap();
    let (mime2, total2, chunk2, stamp2) = lead
        .core()
        .device_artifact_part(vid_uuid, 2, "video.mov".into(), 16, 16)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (mime1.as_str(), mime2.as_str()),
        ("video/quicktime", "video/quicktime")
    );
    assert_eq!((total1, total2), (mov.len() as u64, mov.len() as u64));
    assert_eq!(stamp1, stamp2);
    assert_eq!(chunk1.as_ref(), &mov[..16]);
    assert_eq!(chunk2.as_ref(), &mov[16..32]);

    let saved_v1 = home.path().join("export.mp4");
    assert!(lead.saved(video, ArtifactFormat::Video, &saved_v1).await);
    assert_eq!(std::fs::read(&saved_v1).unwrap(), mp4);

    let saved_v2 = home.path().join("export.mov");
    lead.asks(Request::SaveArtifact {
        artifact_id: video.id.clone(),
        version: 2,
        format: ArtifactFormat::Video,
        frame: None,
        to: saved_v2.to_str().unwrap().to_owned(),
    })
    .await
    .unwrap();
    assert_eq!(std::fs::read(&saved_v2).unwrap(), mov);

    let copied = lead
        .asks(Request::CopyArtifact {
            artifact_id: video.id.clone(),
            version: 2,
            frame: None,
        })
        .await
        .unwrap_err();
    assert_eq!(copied.code, ErrorCode::BadRequest);
}
