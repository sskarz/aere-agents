// Added for Aere Agents.
//! What agents make for the person, and the person's hand in it.

use super::notes::{Mate, new_chat};
use super::*;
use crate::BusMsg;
use loft_protocol::{
    ArtifactComment, ArtifactCommentId, ArtifactFormat, ArtifactId, ArtifactInfo, ArtifactKind,
    ArtifactVersion, ErrorCode, Event,
};

const PRICES: &str = "# Prices\n\nTen a month.\n";

/// An artifact as the app gets it.
type Whole = (ArtifactInfo, Vec<ArtifactVersion>, Vec<ArtifactComment>);

fn doc(title: &str) -> Value {
    json!({ "title": title, "kind": "doc", "content": PRICES })
}

impl Mate {
    async fn does(&self, name: &str, arguments: Value) -> String {
        let done = call(&self.core, &self.agent, name, arguments).await;
        assert!(!done.is_error, "{name}: {}", done.text);
        done.text
    }

    async fn refused(&self, name: &str, arguments: Value) -> String {
        let done = call(&self.core, &self.agent, name, arguments).await;
        assert!(done.is_error, "{name}: {}", done.text);
        done.text
    }

    fn shown(&self) -> Vec<String> {
        let (_, _, items, _) = thread_snapshot(&self.core, &self.chat);
        let cards = items.into_iter().filter_map(|item| match item.body {
            ItemBody::Card { words, .. } => Some(words),
            _ => None,
        });
        cards.collect()
    }
}

async fn all(core: &Arc<Core>, project: &ProjectId) -> Vec<ArtifactInfo> {
    let list = Request::ListArtifacts {
        project_id: project.clone(),
    };
    match core.handle(list).await.unwrap() {
        Response::Artifacts { artifacts } => artifacts,
        other => panic!("{other:?}"),
    }
}

async fn whole(core: &Arc<Core>, request: Request) -> Whole {
    match core.handle(request).await.unwrap() {
        Response::Artifact {
            artifact,
            versions,
            comments,
        } => (artifact, versions, comments),
        other => panic!("{other:?}"),
    }
}

async fn read(core: &Arc<Core>, id: &ArtifactId) -> Whole {
    let artifact_id = id.clone();
    whole(core, Request::ReadArtifact { artifact_id }).await
}

/// The person's comment on it.
async fn remark(core: &Arc<Core>, on: &ArtifactInfo, body: &str) -> ArtifactCommentId {
    let add = Request::AddArtifactComment {
        artifact_id: on.id.clone(),
        version: on.version,
        anchor: json!({}),
        body: body.to_owned(),
    };
    whole(core, add).await.2.last().unwrap().id.clone()
}

fn send(on: &ArtifactInfo, ids: &[ArtifactCommentId]) -> Request {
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
    let home = machine.path("work/.aere");
    let paths = loft_config::Paths::new(home);
    std::fs::create_dir_all(paths.private_dir()).unwrap();
    std::fs::write(paths.private_dir().join("app.html"), "key").unwrap();
    machine.paths = Some(paths.clone());
    let lead = Lead::on(machine).await;
    for path in [".aere/private/app.html", ".aere/private", "."] {
        let make = json!({ "title": "Keys", "kind": "page", "path": path });
        lead.mate().refused("create_artifact", make).await;
    }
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
    let picture = core.on_shelf(move |all| all.set_picture(id, 2, b"png"));
    assert!(picture.await.unwrap());
    assert_eq!(listed().await.unwrap(), [(info, true)]);
    let chats = core.chats_place().unwrap();
    assert!(core.device_artifacts(&chats).await.unwrap().is_empty());

    let one = core.device_artifact(id).await.unwrap().unwrap();
    assert_eq!((&one.project, &*one.title), (&lead.project, "Prices"));
    assert_eq!(one.picture.as_deref(), Some(&b"png"[..]));
    assert!(one.is_alone);
    let versions = one.versions.iter().map(|one| (one.version, &*one.note));
    assert_eq!(versions.collect::<Vec<_>>(), [(2, "Dearer"), (1, "")]);
    let file = |version: u32, name: &str| core.device_artifact_file(id, version, name.to_owned());
    for (version, words) in [(1, "Ten a month."), (2, "Twelve a month.")] {
        let newest = &one.versions[0];
        let (_, own) = file(version, &newest.entry).await.unwrap().unwrap();
        assert!(String::from_utf8_lossy(&own).contains(words));
        // Shown by Aere's own page, not as the agent wrote it.
        let (mime, view) = file(version, &newest.view).await.unwrap().unwrap();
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

    lead.person_writes("Work for ever.").await;
    let two = remark(core, &on, "And how.").await;
    let refused = core.handle(send(&on, &[two])).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    let there = read(core, &on.id).await.2;
    let two = there.iter().find(|c| c.body == "And how.").unwrap();
    assert_eq!(two.sent, None);
}
