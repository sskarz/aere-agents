// Added for Aere Agents.
//! Designs: what an agent draws, and the person changes.

use super::artifacts::{all, doc, read, send, whole};
use super::notes::Mate;
use super::*;
use crate::BusMsg;
use loft_protocol::{
    ArtifactFormat, ArtifactId, ArtifactInfo, CanvasAsk, CanvasMode, CanvasSaid, ErrorCode, Event,
    PageAction, PageButton, PageId, PageInput, PageMouse,
};

const LOGIN: &str = "<!doctype html><html><head><meta name=\"viewport\" content=\"width=400\">\
    </head><body style=\"margin:0\"><h1 id=\"t\" style=\"margin:0;padding:20px\">Hello</h1>\
    <a href=\"pay.html\">Pay</a></body></html>";
const PAY: &str = "<!doctype html><html><head><meta name=\"viewport\" content=\"width=300\">\
    </head><body><p>Pay now</p><img src=\"gone.png\"></body></html>";

fn design(title: &str) -> Value {
    json!({ "title": title, "kind": "design", "content": LOGIN })
}

/// A design with two frames.
async fn drawn(core: &Arc<Core>, mate: &Mate, project: &ProjectId) -> ArtifactInfo {
    mate.does("create_artifact", design("Shop")).await;
    let pay = json!({ "artifact": "a1", "note": "Paying", "file": "pay.html", "content": PAY });
    mate.does("update_artifact", pay).await;
    all(core, project).await.remove(0)
}

/// Where the person's comment on the first frame of a design stands.
fn at(file: &str) -> Value {
    json!({ "design": {
        "name": "Title on Shop", "frame": "f1", "frameName": "Shop", "file": file, "kind": "Title",
        "words": "Hello", "selector": "h1", "at": [0.5, 0.5], "on": [0.1, 0.1],
    } })
}

async fn remark(core: &Arc<Core>, on: &ArtifactInfo, body: &str) -> loft_protocol::ArtifactComment {
    let add = Request::AddArtifactComment {
        artifact_id: on.id.clone(),
        version: on.version,
        anchor: at("page.html"),
        body: body.to_owned(),
    };
    whole(core, add).await.2.pop().unwrap()
}

/// What stands at a comment.
fn place(core: &Arc<Core>, id: &ArtifactId) -> impl Future<Output = Vec<aere_artifacts::Comment>> {
    let (core, id) = (core.clone(), id.clone());
    async move {
        let id = uuid::Uuid::parse_str(id.as_str()).unwrap();
        core.on_shelf(move |all| all.comments(id)).await.unwrap()
    }
}

/// (As `testAFrameListedBeforeItsPageIsAsWideAsThePageSays` in aere-browser.)
#[tokio::test]
async fn an_agent_hears_of_a_listed_frame_whose_page_gives_no_width() {
    let lead = Lead::new(rest).await;
    let mate = lead.mate();
    mate.does("create_artifact", design("Shop")).await;
    let listed =
        r#""frames": [{"file":"pay.html"},{"file":"done.html"},{"file":"wide.html","width":1280},"#;
    let edits = json!([{ "old_text": "\"frames\": [", "new_text": listed }]);
    let edit = json!({ "artifact": "a1", "note": "n", "file": "design.json", "edits": edits });
    mate.does("edit_artifact", edit).await;
    for (file, page, says) in [
        ("pay.html", PAY, false),
        ("done.html", "<p>Done</p>", true),
        ("wide.html", "<p>Wide</p>", false),
    ] {
        let page = json!({ "artifact": "a1", "note": "n", "file": file, "content": page });
        let answer = mate.does("update_artifact", page).await;
        assert_eq!(
            answer.contains("gives a width: done.html."),
            says,
            "{answer}"
        );
        assert_eq!(answer.contains("gives a width"), says, "{answer}");
    }
    // A page that isn't listed, beside frames that all wait: nobody gave that one a width either.
    mate.does("create_artifact", design("Two")).await;
    let page = json!({ "artifact": "a2", "file": "design.json" });
    let stored = mate.does("read_artifact", page).await;
    let from = stored.find("    {\"id\"").unwrap();
    let old = stored[from..].lines().next().unwrap();
    let edits = json!([{ "old_text": old, "new_text": "{\"file\":\"pay.html\"}" }]);
    let edit = json!({ "artifact": "a2", "note": "n", "file": "design.json", "edits": edits });
    mate.does("edit_artifact", edit).await;
    let page =
        json!({ "artifact": "a2", "note": "n", "file": "new.html", "content": "<p>New</p>" });
    let answer = mate.does("update_artifact", page).await;
    assert!(answer.contains("gives a width: new.html."), "{answer}");
}

#[tokio::test]
async fn a_new_design_opens_by_itself_and_a_turn_is_one_version() {
    let lead = Lead::new(rest).await;
    let mut events = lead.core().subscribe();
    let mate = lead.mate();
    let one = drawn(lead.core(), &mate, &lead.project).await;
    assert_eq!(
        (one.kind, one.saves),
        (loft_protocol::ArtifactKind::Design, 1)
    );
    let mut opens = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let BusMsg::Event(event) = event
            && let Event::ArtifactsChanged {
                open_in, by_itself, ..
            } = &event.event
        {
            opens.push((open_in.clone(), *by_itself));
        }
    }
    assert_eq!(opens, [(Some(lead.chat.clone()), true), (None, false)]);
    let frames = Request::DesignFrames {
        artifact_id: one.id.clone(),
        version: one.version,
    };
    let Ok(Response::DesignFrames { frames }) = lead.asks(frames).await else {
        panic!("no frames");
    };
    let widths: Vec<_> = frames
        .iter()
        .map(|frame| (&*frame.file, frame.width))
        .collect();
    assert_eq!(widths.len(), 2);
    assert!(widths.contains(&("pay.html", 300)), "{widths:?}");
}

/// Each is a message of its own, and has its answer beside it.
#[tokio::test]
async fn a_comment_on_a_design_gets_an_answer() {
    let hand: Script = |_, message| {
        Box::pin(async move {
            match message {
                it if it.contains("Comment 1 ") => "It is **red** now.\n\nAnd more.".to_owned(),
                it if it.contains("Comment 2 ") => String::new(),
                _ => "Done.".to_owned(),
            }
        })
    };
    let lead = Lead::with(hand, rest).await;
    let core = lead.core();
    let on = drawn(core, &lead.mate(), &lead.project).await;
    let first = remark(core, &on, "Red").await;
    core.handle(send(&on, std::slice::from_ref(&first.id)))
        .await
        .unwrap();
    let answered = async {
        loop {
            let there = place(core, &on.id).await.remove(0);
            if let Some(answer) = there.anchor.design().unwrap().answer.clone() {
                break answer;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let answer = tokio::time::timeout(HUNG, answered).await.unwrap();
    assert_eq!(answer, "It is red now.");
    let said = delivered(core, &lead.chat).pop().unwrap().0;
    assert_eq!(
        said,
        "Comment 1 on a1: Red\n\nWhat I picked in a1: “title” with the words “Hello”, “h1”, in “page.html” (the frame “Shop”)"
    );
    // It stays until the person resolves it, and one without an answer can go again.
    lead.rests(&lead.chat).await;
    let second = remark(core, &on, "Blue").await;
    core.handle(send(&on, std::slice::from_ref(&second.id)))
        .await
        .unwrap();
    let came_back = async {
        loop {
            let there = place(core, &on.id).await;
            let two = there.iter().find(|one| one.body == "Blue").unwrap();
            if let Some(problem) = two.anchor.design().unwrap().problem.clone() {
                break problem;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let problem = tokio::time::timeout(HUNG, came_back).await.unwrap();
    assert!(
        problem.ends_with("stopped before it answered."),
        "{problem}"
    );
    assert_eq!(read(core, &on.id).await.2.len(), 2);
}

/// A design or document changed from a phone is the same change as on this Mac: merged with what is there.
#[tokio::test]
async fn a_phone_changes_a_design_and_a_document() {
    let lead = Lead::new(rest).await;
    let core = lead.core();
    let mate = lead.mate();
    let on = drawn(core, &mate, &lead.project).await;
    let id = uuid::Uuid::parse_str(on.id.as_str()).unwrap();
    let version = on.version;
    let design_file = {
        let core = core.clone();
        core.on_shelf(move |all| all.file(id, version, "design.json"))
            .await
            .unwrap()
            .unwrap()
    };
    let old = String::from_utf8(design_file).unwrap();
    let mut parsed: Value = serde_json::from_str(&old).unwrap();
    parsed["frames"][0]["x"] = json!(512);
    let new_design = parsed.to_string();
    let device = core.device_artifact(id).await.unwrap().unwrap();
    let change_id = uuid::Uuid::from_u128(42);
    let received = std::path::Path::new("/nowhere");
    let request = Request::DrawArtifact {
        artifact_id: on.id.clone(),
        change_id: loft_protocol::ArtifactChangeId(change_id.to_string()),
        design: new_design.clone(),
        files: BTreeMap::new(),
        gone: Vec::new(),
        steps: 1,
        base: Some(old.clone()),
        on: device.stamp.clone(),
    };
    core.handle_device(request, received).await.unwrap();
    let after = core.device_artifact(id).await.unwrap().unwrap();
    assert_eq!(after.change.map(uuid::Uuid::from), Some(change_id));
    assert_ne!(after.stamp, device.stamp);
    assert!(after.versions.len() > device.versions.len());
    let latest = after.versions[0].version;
    let design_file = {
        let core = core.clone();
        core.on_shelf(move |all| all.file(id, latest, "design.json"))
            .await
            .unwrap()
            .unwrap()
    };
    let parsed: Value = serde_json::from_slice(&design_file).unwrap();
    assert_eq!(parsed["frames"][0]["x"], 512);

    // The same change asked twice is saved once.
    let request = Request::DrawArtifact {
        artifact_id: on.id.clone(),
        change_id: loft_protocol::ArtifactChangeId(change_id.to_string()),
        design: new_design,
        files: BTreeMap::new(),
        gone: Vec::new(),
        steps: 1,
        base: Some(old.clone()),
        on: device.stamp,
    };
    core.handle_device(request, received).await.unwrap();
    assert_eq!(
        core.device_artifact(id)
            .await
            .unwrap()
            .unwrap()
            .versions
            .len(),
        after.versions.len()
    );

    // A page that isn't one is left out; a change on an old version isn't the newest alone.
    let mut files = BTreeMap::new();
    files.insert("../evil.html".to_owned(), "<p>evil</p>".to_owned());
    files.insert("page.html".to_owned(), "<p>Blue</p>".to_owned());
    let request = Request::DrawArtifact {
        artifact_id: on.id.clone(),
        change_id: loft_protocol::ArtifactChangeId(uuid::Uuid::from_u128(43).to_string()),
        design: old.clone(),
        files,
        gone: Vec::new(),
        steps: 1,
        base: Some(old.clone()),
        on: "stale".into(),
    };
    core.handle_device(request, received).await.unwrap();
    let stale = core.device_artifact(id).await.unwrap().unwrap();
    assert_eq!(stale.change, None);
    let latest = stale.versions[0].version;
    let files = {
        let core = core.clone();
        core.on_shelf(move |all| all.files(id, latest))
            .await
            .unwrap()
    };
    let names: Vec<_> = files.iter().map(|(name, _)| name.as_str()).collect();
    assert!(names.contains(&"page.html"));
    assert!(!names.contains(&"../evil.html"));

    // A document typed in from a phone is joined with what an agent did meanwhile.
    mate.does("create_artifact", doc("Plan")).await;
    let on = all(core, &lead.project)
        .await
        .into_iter()
        .find(|one| one.title == "Plan")
        .unwrap();
    let id = uuid::Uuid::parse_str(on.id.as_str()).unwrap();
    let handle = on.handle.clone();
    let first = core.device_artifact(id).await.unwrap().unwrap();
    let base = "# Prices\n\nTen a month.\n";
    let request = Request::DrawArtifact {
        artifact_id: on.id.clone(),
        change_id: loft_protocol::ArtifactChangeId(uuid::Uuid::from_u128(44).to_string()),
        design: "# Prices\n\nTwelve a month.\n".into(),
        files: BTreeMap::new(),
        gone: Vec::new(),
        steps: 1,
        base: Some(base.into()),
        on: first.stamp.clone(),
    };
    core.handle_device(request, received).await.unwrap();
    let second = core.device_artifact(id).await.unwrap().unwrap();
    assert_eq!(
        second.change.map(uuid::Uuid::from),
        Some(uuid::Uuid::from_u128(44))
    );
    mate.does("read_artifact", json!({ "artifact": handle.clone() }))
        .await;
    mate.does(
        "edit_artifact",
        json!({ "artifact": handle, "note": "Thirteen", "edits": [
            { "old_text": "Twelve", "new_text": "Thirteen" }
        ] }),
    )
    .await;
    let request = Request::DrawArtifact {
        artifact_id: on.id.clone(),
        change_id: loft_protocol::ArtifactChangeId(uuid::Uuid::from_u128(45).to_string()),
        design: "# Prices\n\nTwelve a month.\n\nMore\n".into(),
        files: BTreeMap::new(),
        gone: Vec::new(),
        steps: 1,
        base: Some("# Prices\n\nTwelve a month.\n".into()),
        on: second.stamp,
    };
    core.handle_device(request, received).await.unwrap();
    let now = core.device_artifact(id).await.unwrap().unwrap();
    assert_eq!(now.change, None);
    let text = {
        let core = core.clone();
        let version = now.versions[0].version;
        core.on_shelf(move |all| all.file(id, version, "doc.md"))
            .await
            .unwrap()
            .unwrap()
    };
    let text = String::from_utf8(text).unwrap();
    assert!(text.contains("Thirteen") && text.contains("More"), "{text}");
}

/// Comments from a phone go on the newest design version only, and a wrong place or kind isn't taken.
#[tokio::test]
async fn a_phone_comments_on_the_newest_design_only() {
    let lead = Lead::new(rest).await;
    let core = lead.core();
    let mate = lead.mate();
    let on = drawn(core, &mate, &lead.project).await;
    let received = std::path::Path::new("/nowhere");
    let anchor = json!({ "design": {
        "name": "Title on Shop", "frame": "f1", "frameName": "Shop", "file": "page.html",
        "kind": "Title", "words": "Hello", "selector": "h1", "at": [0.5, 0.5], "on": [0.1, 0.1],
    } });
    let add = Request::AddArtifactComment {
        artifact_id: on.id.clone(),
        version: on.version,
        anchor: anchor.clone(),
        body: "Red".into(),
    };
    core.handle_device(add, received).await.unwrap();
    let old = Request::AddArtifactComment {
        artifact_id: on.id.clone(),
        version: on.version - 1,
        anchor: anchor.clone(),
        body: "Old".into(),
    };
    assert_eq!(
        core.handle_device(old, received).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    let bad = Request::AddArtifactComment {
        artifact_id: on.id.clone(),
        version: on.version,
        anchor: json!({ "design": { "name": "x" } }),
        body: "Bad".into(),
    };
    assert_eq!(
        core.handle_device(bad, received).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    // Direct device calls are held to the same rules, whatever anchor they send.
    for (version, anchor) in [
        (on.version - 1, json!({})),
        (on.version, json!({})),
        (on.version - 1, anchor.clone()),
    ] {
        let request = Request::AddArtifactComment {
            artifact_id: on.id.clone(),
            version,
            anchor,
            body: "Bad".into(),
        };
        assert_eq!(
            core.handle_device(request, received)
                .await
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        );
    }
    let local = Request::AddArtifactComment {
        artifact_id: on.id.clone(),
        version: on.version,
        anchor: json!({}),
        body: "Note".into(),
    };
    let local_id = whole(core, local).await.2.last().unwrap().id.clone();
    for request in [
        Request::RemoveArtifactComments {
            artifact_id: on.id.clone(),
            comment_ids: vec![local_id.clone()],
        },
        Request::SendArtifactComments {
            artifact_id: on.id.clone(),
            comment_ids: vec![local_id.clone()],
            to: None,
        },
    ] {
        assert_eq!(
            core.handle_device(request, received)
                .await
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        );
    }
    mate.does("create_artifact", doc("Prices")).await;
    let doc_on = all(core, &lead.project)
        .await
        .into_iter()
        .find(|one| one.title == "Prices")
        .unwrap();
    for request in [
        Request::AddArtifactComment {
            artifact_id: doc_on.id.clone(),
            version: doc_on.version,
            anchor: json!({}),
            body: "Bad".into(),
        },
        Request::RemoveArtifactComments {
            artifact_id: doc_on.id.clone(),
            comment_ids: vec![local_id.clone()],
        },
        Request::SendArtifactComments {
            artifact_id: doc_on.id.clone(),
            comment_ids: vec![local_id],
            to: None,
        },
    ] {
        assert_eq!(
            core.handle_device(request, received)
                .await
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        );
    }
    let shown = core
        .device_artifact(uuid::Uuid::parse_str(on.id.as_str()).unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(shown.comments.len(), 1);
    assert_eq!(shown.comments[0].state, "open");
}

#[tokio::test]
async fn a_device_asks_only_about_editable_artifacts_and_briefly() {
    let lead = Lead::new(rest).await;
    let core = lead.core();
    let mate = lead.mate();
    let on = drawn(core, &mate, &lead.project).await;
    let received = std::path::Path::new("/nowhere");
    let long = Request::AskAboutArtifact {
        artifact_id: on.id.clone(),
        text: "x".repeat(100_001),
        part: None,
        to: None,
    };
    assert_eq!(
        core.handle_device(long, received).await.unwrap_err().code,
        ErrorCode::BadRequest
    );
    mate.does(
        "create_artifact",
        json!({ "title": "Plain", "kind": "page", "content": "<p>Hi</p>" }),
    )
    .await;
    let plain = all(core, &lead.project)
        .await
        .into_iter()
        .find(|one| one.title == "Plain")
        .unwrap();
    let ask = Request::AskAboutArtifact {
        artifact_id: plain.id,
        text: "Hello".into(),
        part: None,
        to: None,
    };
    assert_eq!(
        core.handle_device(ask, received).await.unwrap_err().code,
        ErrorCode::Conflict
    );
}

/// What became of the comment that says `body`: its answer, or why it goes
/// again.
async fn comes_of(core: &Arc<Core>, on: &ArtifactInfo, body: &str) -> Result<String, String> {
    let comes = async {
        loop {
            let there = place(core, &on.id).await;
            let one = there.iter().find(|one| one.body == body).unwrap();
            let place = one.anchor.design().unwrap();
            if let Some(answer) = place.answer.clone() {
                break Ok(answer);
            }
            if let Some(problem) = place.problem.clone() {
                break Err(problem);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(HUNG, comes).await.unwrap()
}

#[tokio::test]
async fn a_comment_in_line_gets_its_own_answer() {
    let hand: Script = |me, message| {
        Box::pin(async move {
            match message {
                it if it.contains("for a while") => {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    "That was long.".to_owned()
                }
                it if it.contains(": Red") => "It is red.".to_owned(),
                it if it.contains(": Breaks") => {
                    me.events.send(HarnessEvent::TurnCompleted {
                        status: TurnStatus::Failed,
                        usage: None,
                        error: Some("no network".to_owned()),
                    });
                    ENDED.to_owned()
                }
                it if it.contains(": Never") => std::future::pending().await,
                _ => "Done.".to_owned(),
            }
        })
    };
    let lead = Lead::with(hand, rest).await;
    let core = lead.core();
    let on = drawn(core, &lead.mate(), &lead.project).await;
    let sends = async |body: &str| {
        let one = remark(core, &on, body).await;
        core.handle(send(&on, &[one.id])).await.unwrap();
    };
    lead.person_writes("Work for a while.").await;
    sends("Red").await;
    assert_eq!(comes_of(core, &on, "Red").await.unwrap(), "It is red.");
    lead.rests(&lead.chat).await;
    // One whose turn failed, or whose chat is gone, can go again.
    sends("Breaks").await;
    comes_of(core, &on, "Breaks").await.unwrap_err();
    sends("Never").await;
    let is_at_it = || {
        let given = delivered(core, &lead.chat);
        given.iter().any(|(text, _)| text.contains(": Never"))
    };
    until("it is at it", is_at_it).await;
    // Nor does it wait for ever after a restart.
    let lead = lead.again().await;
    let problem = comes_of(lead.core(), &on, "Never").await.unwrap_err();
    assert!(!problem.is_empty());
    let first = place(lead.core(), &on.id).await.remove(0);
    let place = first.anchor.design().unwrap();
    assert_eq!(place.answer.as_deref(), Some("It is red."));
}

/// The person can throw every frame away.
#[tokio::test]
async fn a_design_without_frames_says_so() {
    let lead = Lead::new(rest).await;
    let core = lead.core();
    let on = drawn(core, &lead.mate(), &lead.project).await;
    let id = uuid::Uuid::parse_str(on.id.as_str()).unwrap();
    let emptied = move |all: &mut aere_artifacts::Artifacts| {
        let drawn = aere_artifacts::Drawn {
            design: r#"{"frames":[]}"#.into(),
            files: Default::default(),
        };
        let base = all.file(id, 2, "design.json")?.unwrap();
        all.draw(id, &drawn, 1, Some(&base), None, crate::now_ms())
    };
    core.on_shelf(emptied).await.unwrap();
    let version = all(core, &lead.project).await[0].version;
    let home = tempfile::tempdir().unwrap();
    for (format, name) in [
        (ArtifactFormat::Pdf, "it.pdf"),
        (ArtifactFormat::Png, "it.png"),
    ] {
        let save = Request::SaveArtifact {
            artifact_id: on.id.clone(),
            version,
            format,
            frame: None,
            to: home.path().join(name).to_str().unwrap().to_owned(),
        };
        let none = lead.asks(save).await.unwrap_err();
        assert_eq!(none.message, "The design has no frames yet.");
    }
}

#[tokio::test]
async fn a_design_is_asked_about_and_followed() {
    let lead = Lead::new(rest).await;
    let core = lead.core();
    let on = drawn(core, &lead.mate(), &lead.project).await;
    let ask = |text: &str| Request::AskAboutArtifact {
        artifact_id: on.id.clone(),
        text: text.to_owned(),
        part: None,
        to: None,
    };
    lead.asks(ask(" ")).await.unwrap_err();
    lead.asks(ask("Add dials to a1.")).await.unwrap();
    let is_said = || {
        delivered(core, &lead.chat)
            .iter()
            .any(|(text, _)| text == "Add dials to a1.")
    };
    until("it is said", is_said).await;
}

/// Waits for what the canvas says to whoever used it last.
pub(super) async fn hears(
    events: &mut tokio::sync::broadcast::Receiver<BusMsg>,
    is_it: impl Fn(&CanvasSaid) -> bool,
) -> CanvasSaid {
    let found = async {
        loop {
            if let BusMsg::PageAction {
                action: PageAction::Canvas { said },
                ..
            } = events.recv().await.unwrap()
                && is_it(&said)
            {
                break said;
            }
        }
    };
    tokio::time::timeout(HUNG, found).await.unwrap()
}

/// Needs Chrome: `cargo test -p loft-core --lib live_the_canvas -- --ignored`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_the_canvas_saves_and_follows() {
    let home = tempfile::tempdir().unwrap();
    let mut machine = Machine::new(rest, rest);
    machine.paths = Some(loft_config::Paths::new(home.path().to_owned()));
    let lead = Lead::on(machine).await;
    let core = lead.core();
    let mate = lead.mate();
    let one = drawn(core, &mate, &lead.project).await;
    let id = uuid::Uuid::parse_str(one.id.as_str()).unwrap();
    let mut events = core.subscribe();
    let open = |play: Option<&str>| Request::ArtifactOpen {
        artifact_id: one.id.clone(),
        version: None,
        play: play.map(str::to_owned),
        width: 1_000,
        height: 700,
        scale: 1.,
        is_dark: false,
    };
    let opened = async |play| match lead.asks(open(play)).await {
        Ok(Response::Page { page }) => page.id,
        other => panic!("{other:?}"),
    };
    let page: PageId = opened(None).await;
    let ask = |ask| Request::ArtifactCanvas {
        id: page.clone(),
        ask,
    };
    let run = async |script: &str| {
        core.pages
            .ask_canvas(&page, script.to_owned(), Duration::from_secs(5))
            .await
    };
    let is = async |script: &str| {
        for _ in 0..600 {
            if run(script).await == Some(true.into()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("never: {script} {:?}", run("JSON.stringify([canvas.canEdit, canvas.design, [...canvas.pages.values()].map((part) => part.state)])").await);
    };
    is("window.aereCanvas && canvas.canEdit && canvas.design.frames.length === 2 && [...canvas.pages.values()].every((part) => part.state === '')").await;
    // A live design opens in Interact (sandboxed live iframes); editing a page by hand switches to Edit mode.
    is("canvas.mode === 'interact' && canvas.root.dataset.mode === 'interact'").await;
    lead.asks(ask(CanvasAsk::Mode {
        mode: CanvasMode::Edit,
    }))
    .await
    .unwrap();
    is("canvas.mode === 'edit' && [...canvas.pages.values()].every((part) => part.page.doc)").await;
    let file = async |name: &str| {
        let name = name.to_owned();
        let data = core.on_shelf(move |all| {
            let latest = all.shows(id)?.0;
            all.file(id, latest, &name)
        });
        String::from_utf8(data.await.unwrap().unwrap_or_default()).unwrap()
    };
    let names = file("design.json").await;
    let first = one_file(&names);

    // The person changes something: that is a version of theirs, and all of one sitting is one.
    let write = |find: &str, words: &str| {
        format!(
            "(() => {{ for (const frame of canvas.design.frames) {{ \
             const el = [...canvas.pageOf(frame).doc.querySelectorAll('{find}')][0]; if (!el) continue; \
             canvas.change([frame], () => {{ el.textContent = '{words}'; }}); return true; }} }})()"
        )
    };
    let canvas = core.canvas_of(id).expect("it is open");
    assert_eq!(run(&write("h1", "Welcome")).await, Some(true.into()));
    canvas.settles().await;
    assert!(file(&first).await.contains(">Welcome</h1>"));
    let (now, versions, _) = read(core, &one.id).await;
    assert_eq!(
        (now.version, versions.len()),
        (one.version + 1, one.version as usize + 1)
    );
    assert_eq!((&*versions[0].by, &*versions[0].note), ("you", "1 change"));

    // What the agent does meanwhile shows in the same page, and what the person does then is on top of it.
    let pay = json!({ "artifact": "a1", "file": "pay.html" });
    mate.does("read_artifact", pay).await;
    let change = json!({ "artifact": "a1", "note": "Later", "file": "pay.html",
        "edits": [{ "old_text": "Pay now", "new_text": "Pay later" }] });
    mate.does("edit_artifact", change).await;
    is("canvas.files['pay.html'].includes('Pay later')").await;
    assert_eq!(run(&write("h1", "Hi")).await, Some(true.into()));
    canvas.settles().await;
    assert!(file(&first).await.contains(">Hi</h1>"));
    assert!(file("pay.html").await.contains("Pay later"));

    // Words that are being typed: another version waits, and once the person's keys go elsewhere they are kept, and it comes.
    let types = |words: &str| {
        format!(
            "(() => {{ for (const frame of canvas.design.frames) {{ \
             const el = canvas.pageOf(frame).doc.querySelector('h1'); if (!el) continue; \
             canvas.setPick({{ kind: 'thing', frame, el }}); canvas.type(true); const area = canvas.typing.area; \
             area.value = '{words}'; area.dispatchEvent(new Event('input')); return !!canvas.typing; }} }})()"
        )
    };
    let edit = |old: &str, new: &str| {
        json!({ "artifact": "a1", "note": "Words", "file": "pay.html",
            "edits": [{ "old_text": old, "new_text": new }] })
    };
    assert_eq!(run(&types("Half")).await, Some(true.into()));
    let before = read(core, &one.id).await.0.version;
    let version = edit("Pay later", "Pay today");
    mate.does("edit_artifact", version).await;
    assert!(read(core, &one.id).await.0.version > before);
    let rest_ask = Request::ArtifactCanvas {
        id: page.clone(),
        ask: CanvasAsk::Rest,
    };
    lead.asks(rest_ask).await.unwrap();
    is("!canvas.typing && canvas.files['pay.html'].includes('Pay today')").await;
    canvas.settles().await;
    assert!(file(&first).await.contains(">Half</h1>"));
    assert!(file("pay.html").await.contains("Pay today"));
    // Nobody looks at it any more: the same.
    assert_eq!(run(&types("Whole")).await, Some(true.into()));
    canvas.left();
    canvas.settles().await;
    assert!(file(&first).await.contains(">Whole</h1>"));

    // Picked, asked, commented: whoever used it last hears of it.
    let pick = "(() => { const frame = canvas.design.frames.find((one) => one.file === 'pay.html'); \
        canvas.setPick({ kind: 'frame', frame }); return true; })()";
    run(pick).await;
    let picked = hears(&mut events, |said| {
        matches!(said, CanvasSaid::Picked { part: Some(part) }
            if part.file.as_deref() == Some("pay.html"))
    })
    .await;
    let CanvasSaid::Picked { part: Some(part) } = picked else {
        panic!("{picked:?}");
    };
    assert_eq!(part.file.as_deref(), Some("pay.html"));
    assert!(
        part.line.starts_with("What I picked in a1: the frame “"),
        "{}",
        part.line
    );
    // And whoever comes later can ask.
    let Ok(Response::CanvasSaid { said }) = lead.asks(ask(CanvasAsk::Say)).await else {
        panic!("it says nothing");
    };
    let has = |it: &CanvasSaid| said.contains(it);
    assert!(
        has(&CanvasSaid::Picked { part: Some(part) })
            && has(&CanvasSaid::Tool { is_comment: false }),
        "{said:?}"
    );
    lead.asks(ask(CanvasAsk::Play)).await.unwrap();
    let play = hears(&mut events, |said| matches!(said, CanvasSaid::Play { .. })).await;
    assert_eq!(
        play,
        CanvasSaid::Play {
            file: "pay.html".into(),
            width: 300
        }
    );
    let mut comment = at("pay.html")["design"].clone();
    comment["text"] = json!("Bigger");
    run(&format!(
        "aereCanvasHost(JSON.stringify({{ comment: {comment} }}))"
    ))
    .await;
    let said = hears(&mut events, |said| {
        matches!(said, CanvasSaid::Comment { .. })
    })
    .await;
    let CanvasSaid::Comment { anchor, text } = said else {
        panic!("{said:?}");
    };
    assert_eq!(text, "Bigger");
    let version = read(core, &one.id).await.0.version;
    let add = Request::AddArtifactComment {
        artifact_id: one.id.clone(),
        version,
        anchor,
        body: text,
    };
    whole(core, add).await;
    is("canvas.comments.length === 1 && canvas.comments[0].number === 1 && canvas.openComment === canvas.comments[0].id").await;

    // Played, it is the page itself, and leads from one frame to the next.
    let played = opened(Some(&first)).await;
    assert_ne!(played, page);
    let shown = core.pages.artifact_shown(&played).unwrap();
    assert!(!shown.is_canvas());
    assert_eq!(opened(None).await, page, "the canvas stays where it is");

    // An agent sees how it looks, and what is wrong.
    let looks = call(
        core,
        &mate.agent,
        "read_artifact",
        json!({ "artifact": "a1", "file": "pay.html", "picture": true }),
    )
    .await;
    assert!(!looks.is_error, "{}", looks.text);
    assert!(
        looks.text.contains("pay.html as it looks.") && looks.text.contains("gone.png"),
        "{}",
        looks.text
    );
    let looks = call(
        core,
        &mate.agent,
        "read_artifact",
        json!({ "artifact": "a1", "picture": true }),
    )
    .await;
    assert!(looks.text.contains("2 frames: "), "{}", looks.text);

    // And the person has it as files.
    let save = async |format, to: &Path| {
        let latest = read(core, &one.id).await.0.version;
        let save = Request::SaveArtifact {
            artifact_id: one.id.clone(),
            version: latest,
            format,
            frame: Some("pay.html".into()),
            to: to.to_str().unwrap().to_owned(),
        };
        lead.asks(save).await.unwrap();
    };
    let to = |name: &str| home.path().join(name);
    save(ArtifactFormat::Pdf, &to("it.pdf")).await;
    let pdf = std::fs::read(to("it.pdf")).unwrap();
    let count = |what: &[u8]| pdf.windows(what.len()).filter(|here| *here == what).count();
    assert_eq!((count(b"/Count 2"), count(b"/Count 1")), (1, 2));
    save(ArtifactFormat::Png, &to("it.png")).await;
    let size = image::image_dimensions(to("it.png")).unwrap();
    assert_eq!(size.0, 600);
    save(ArtifactFormat::Frames, &to("frames")).await;
    assert_eq!(std::fs::read_dir(to("frames")).unwrap().count(), 2);
    save(ArtifactFormat::Zip, &to("it.zip")).await;
    assert!(std::fs::read(to("it.zip")).unwrap().starts_with(b"PK"));
    save(ArtifactFormat::Folder, &to("pages")).await;
    assert!(to("pages/pay.html").exists() && !to("pages/design.json").exists());
    if let Some(kept) = std::env::var_os("AERE_KEEP") {
        std::fs::copy(to("it.pdf"), PathBuf::from(kept)).unwrap();
    }

    let artifact_id = one.id.clone();
    let picture = lead.asks(Request::ArtifactPicture { artifact_id }).await;
    assert!(
        matches!(picture, Ok(Response::Picture { .. })),
        "{picture:?}"
    );
    let close = Request::PageClose { id: page.clone() };
    lead.asks(close).await.unwrap();
    until("its canvas is over", || core.canvas_of(id).is_none()).await;
    core.shutdown().await;
}

const PLAN: &str = "# Plan\n\nSow the peas.\n\nWater them, see [the shed](https://example.com/shed).\n\n\
    ```mermaid\ngraph TD\n  A[Sow] --> B[Eat]\n```\n";

/// Needs Chrome: `cargo test -p loft-core --lib live_a_document -- --ignored`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_a_document_is_typed_in() {
    let home = tempfile::tempdir().unwrap();
    let mut machine = Machine::new(rest, rest);
    machine.paths = Some(loft_config::Paths::new(home.path().to_owned()));
    let lead = Lead::on(machine).await;
    let core = lead.core();
    let mate = lead.mate();
    let plan = json!({ "title": "Plan", "kind": "doc", "content": PLAN });
    mate.does("create_artifact", plan).await;
    let one = all(core, &lead.project).await.remove(0);
    let id = uuid::Uuid::parse_str(one.id.as_str()).unwrap();
    let mut events = core.subscribe();
    let open = Request::ArtifactOpen {
        artifact_id: one.id.clone(),
        version: None,
        play: None,
        width: 900,
        height: 700,
        scale: 1.,
        is_dark: false,
    };
    let page = match lead.asks(open.clone()).await {
        Ok(Response::Page { page }) => page.id,
        other => panic!("{other:?}"),
    };
    let run = async |script: &str| {
        core.pages
            .ask_canvas(&page, script.to_owned(), Duration::from_secs(5))
            .await
    };
    let is = async |script: &str| {
        for _ in 0..600 {
            if run(script).await == Some(true.into()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let main = run("document.querySelector('main').outerHTML").await;
        panic!("never: {script} {main:?}");
    };
    let inputs = async |input: PageInput| {
        let id = page.clone();
        lead.asks(Request::PageInput { id, input }).await.unwrap();
    };
    let text = async || {
        core.canvas_of(id).expect("it is open").settles().await;
        let data = core.on_shelf(move |all| {
            let latest = all.shows(id)?.0;
            all.file(id, latest, "doc.md")
        });
        String::from_utf8(data.await.unwrap().unwrap()).unwrap()
    };
    // It is typed in, and only Aere's own scripts run: the drawing is there too.
    is("document.querySelector('main').isContentEditable && !!document.querySelector('figure svg')").await;
    // (Its own policy keeps out any other.)
    run("window.bad = 0; const s = document.createElement('script'); s.textContent = 'bad = 1'; document.body.append(s); \
         document.body.insertAdjacentHTML('beforeend', '<img src=x onerror=\"bad = 2\">'); 0").await;

    // The person clicks behind some words and types.
    let spot = "(() => { const span = document.createRange(); const words = document.querySelector('main p').firstChild; \
        span.setStart(words, words.length - 1); span.setEnd(words, words.length); const at = span.getBoundingClientRect(); \
        return [at.right + 40, at.top + at.height / 2]; })()";
    let spot = run(spot).await.unwrap();
    let (x, y) = (
        spot[0].as_f64().unwrap() as f32,
        spot[1].as_f64().unwrap() as f32,
    );
    for action in [PageMouse::Down, PageMouse::Up] {
        inputs(PageInput::Mouse {
            action,
            x,
            y,
            button: PageButton::Left,
            click_count: 1,
            modifiers: 0,
        })
        .await;
    }
    let types = async |words: &str| {
        inputs(PageInput::Text {
            text: words.to_owned(),
        })
        .await;
    };
    types(" Today.").await;
    is("document.querySelector('main p').textContent === 'Sow the peas. Today.'").await;
    run("aereCanvas.flush(); 0").await;
    let typed = PLAN.replace("the peas.", "the peas. Today.");
    until_async("it is saved", async || text().await == typed).await;
    let (now, versions, _) = read(core, &one.id).await;
    assert_eq!((now.version, &*versions[0].by), (2, "you"));

    // Lines that are pasted are paragraphs of their own.
    types(" Two\n\nThree").await;
    is("document.querySelectorAll('main > p').length === 3").await;
    run("aereCanvas.flush(); 0").await;
    let typed = typed.replace("Today.\n", "Today. Two\n\nThree\n");
    until_async("they are saved", async || text().await == typed).await;
    assert_eq!(read(core, &one.id).await.0.version, 2, "one sitting is one");

    // An agent that hasn't read that doesn't write over it, and what it does to a piece shows in the same page.
    let over = json!({ "artifact": "a1", "note": "Mine", "content": "# Mine" });
    let refused = call(core, &mate.agent, "update_artifact", over).await;
    assert!(refused.is_error, "{}", refused.text);
    assert_eq!(
        refused.text,
        "The person changed a1. Read it again with read_artifact."
    );
    run("window.stays = document.querySelector('figure'); 0").await;
    let change = json!({ "artifact": "a1", "note": "Beans",
        "edits": [{ "old_text": "Water them", "new_text": "Water the beans" }] });
    mate.does("edit_artifact", change).await;
    is(
        "document.querySelector('main').textContent.includes('Water the beans') \
        && document.querySelector('figure') === window.stays",
    )
    .await;
    assert_eq!(run("bad").await, Some(0.into()));

    // A click into a link's words only goes there, and one with ⌘ opens it. (Only the second is told.)
    let spot = "(() => { const at = document.querySelector('main a').getBoundingClientRect(); return [at.left + at.width / 2, at.top + at.height / 2]; })()";
    let spot = run(spot).await.unwrap();
    let (x, y) = (
        spot[0].as_f64().unwrap() as f32,
        spot[1].as_f64().unwrap() as f32,
    );
    let mut links = core.subscribe();
    for modifiers in [0, 4] {
        for action in [PageMouse::Down, PageMouse::Up] {
            inputs(PageInput::Mouse {
                action,
                x,
                y,
                button: PageButton::Left,
                click_count: 1,
                modifiers,
            })
            .await;
        }
        is("document.querySelector('main').isContentEditable").await;
    }
    let mut opened = 0;
    let quiet = async {
        loop {
            if let Ok(BusMsg::PageAction {
                action: PageAction::Open { .. },
                ..
            }) = links.recv().await
            {
                opened += 1;
            }
        }
    };
    _ = tokio::time::timeout(Duration::from_secs(1), quiet).await;
    assert_eq!(opened, 1);

    // More than its page can take at once isn't pasted, and the person hears it.
    types(&"line\n".repeat(5_000)).await;
    hears(&mut events, |said| {
        matches!(said, CanvasSaid::Problem { .. })
    })
    .await;

    // Words that are picked go along with a message, until they aren't any more.
    run("getSelection().selectAllChildren(document.querySelector('main p')); 0").await;
    let picked = hears(&mut events, |said| {
        matches!(said, CanvasSaid::Picked { part: Some(_) })
    })
    .await;
    let CanvasSaid::Picked { part: Some(part) } = picked else {
        panic!("{picked:?}");
    };
    assert_eq!(
        part.line,
        "What I picked in a1: the words “Sow the peas. Today. Two” in “doc.md”"
    );
    let ask = |ask| Request::ArtifactCanvas {
        id: page.clone(),
        ask,
    };
    lead.asks(ask(CanvasAsk::DropPick)).await.unwrap();
    hears(&mut events, |said| {
        *said == CanvasSaid::Picked { part: None }
    })
    .await;
    // A canvas's tools do nothing to it.
    lead.asks(ask(CanvasAsk::Zoom { by: 1 })).await.unwrap();

    // Whoever opens it again has the same page, and an earlier version is only looked at.
    let same = lead.asks(open.clone()).await;
    assert!(matches!(same, Ok(Response::Page { page: it }) if it.id == page));
    let mut earlier = open;
    if let Request::ArtifactOpen { version, .. } = &mut earlier {
        *version = Some(1);
    }
    let Ok(Response::Page { page: earlier }) = lead.asks(earlier).await else {
        panic!();
    };
    assert_ne!(earlier.id, page);
    // (That one is over once nobody looks: only the document as it is now says anything.)
    until_async("it is there, and nobody types in it", async || {
        let is = "document.querySelector('main')?.isContentEditable".to_owned();
        let is = core
            .pages
            .ask_canvas(&earlier.id, is, Duration::from_secs(5));
        is.await == Some(false.into())
    })
    .await;

    // What stands there when it is closed is kept.
    run("document.querySelector('main').focus(); getSelection().selectAllChildren(document.querySelector('main p')); getSelection().collapseToEnd(); 0").await;
    types(" Now").await;
    is("document.querySelector('main p').textContent.endsWith(' Now')").await;
    let close = Request::PageClose { id: page.clone() };
    lead.asks(close).await.unwrap();
    until("its page is over", || core.canvas_of(id).is_none()).await;
    let data = core.on_shelf(move |all| {
        let latest = all.shows(id)?.0;
        all.file(id, latest, "doc.md")
    });
    let last = String::from_utf8(data.await.unwrap().unwrap()).unwrap();
    assert!(
        last.contains("Today. Two Now\n") && last.contains("the beans"),
        "{last}"
    );
    core.shutdown().await;
}

/// Asks again until it is so.
pub(super) async fn until_async(what: &str, is_it: impl AsyncFn() -> bool) {
    for _ in 0..600 {
        if is_it().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("never: {what}");
}

/// The page of the frame that stands first.
fn one_file(design: &str) -> String {
    let design = aere_artifacts::Design::read(design.as_bytes());
    design.frames[0].file.clone()
}

/// Needs Chrome, too: slides on the canvas, shown one at a time, and as
/// PowerPoint. `AERE_PPTX=<file>` keeps that file.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_slides_are_shown_and_saved_as_powerpoint() {
    let home = tempfile::tempdir().unwrap();
    let mut machine = Machine::new(rest, rest);
    machine.paths = Some(loft_config::Paths::new(home.path().to_owned()));
    let lead = Lead::on(machine).await;
    let core = lead.core();
    let mate = lead.mate();
    let slide = |words: &str| {
        format!(
            "<!doctype html><html><body style=\"margin:0;background:#fff\">\
             <div style=\"position:absolute;right:0;bottom:0;width:400px;height:300px;background:#c00\"></div>\
             <h1 style=\"position:absolute;left:80px;top:60px;margin:0;font:700 64px Arial\">{words}</h1>\
             <a href=\"two.html\" style=\"position:absolute;left:80px;top:400px;font:32px Arial\">Prices</a>\
             </body></html>"
        )
    };
    let talk = json!({ "title": "Talk", "kind": "slides", "content": slide("Winter plan") });
    mate.does("create_artifact", talk).await;
    // (Its script takes away what the words are read from.)
    let odd = "Thanks<script>addEventListener('load', () => document.body.replaceWith('Thanks'))</script>";
    for (name, words) in [
        ("two.html", "What it costs"),
        ("three.html", "Thanks"),
        ("odd.html", odd),
    ] {
        let next =
            json!({ "artifact": "a1", "note": "More", "file": name, "content": slide(words) });
        mate.does("update_artifact", next).await;
    }
    let one = all(core, &lead.project).await.remove(0);
    assert_eq!(one.kind, loft_protocol::ArtifactKind::Slides);
    let frames = Request::DesignFrames {
        artifact_id: one.id.clone(),
        version: one.version,
    };
    let Ok(Response::DesignFrames { frames }) = lead.asks(frames).await else {
        panic!("no slides");
    };
    let sizes: Vec<_> = frames.iter().map(|frame| frame.width).collect();
    assert_eq!(sizes, [1280; 4]);

    // The canvas: it stands on one, says which to show, and goes to the one the person ended at.
    let mut events = core.subscribe();
    let opened = async |version: Option<u32>, play: Option<&str>| {
        let open = Request::ArtifactOpen {
            artifact_id: one.id.clone(),
            version,
            play: play.map(str::to_owned),
            width: 1280,
            height: 720,
            scale: 1.,
            is_dark: false,
        };
        match lead.asks(open).await {
            Ok(Response::Page { page }) => page.id,
            other => panic!("{other:?}"),
        }
    };
    let canvas = opened(None, None).await;
    let is = async |script: &str| {
        let is = async {
            loop {
                let wait = Duration::from_secs(5);
                let said = core.pages.ask_canvas(&canvas, script.to_owned(), wait);
                if said.await == Some(true.into()) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        tokio::time::timeout(HUNG, is).await.expect(script);
    };
    is("window.aereCanvas && canvas.canEdit && canvas.isSlides() && canvas.slideAt()?.file === canvas.design.frames[0].file").await;
    let asks = async |ask| {
        let id = canvas.clone();
        lead.asks(Request::ArtifactCanvas { id, ask })
            .await
            .unwrap()
    };
    let file = "two.html".to_owned();
    asks(CanvasAsk::Slide { file }).await;
    is("canvas.slideAt()?.file === 'two.html'").await;
    asks(CanvasAsk::Play).await;
    let play = hears(&mut events, |said| matches!(said, CanvasSaid::Play { .. })).await;
    let (file, width) = ("two.html".into(), 1280);
    assert_eq!(play, CanvasSaid::Play { file, width });

    // A version from before is at a slide, too, and is changed by nothing.
    let earlier = opened(Some(one.version - 1), None).await;
    let asks_it = async |ask| {
        let id = earlier.clone();
        lead.asks(Request::ArtifactCanvas { id, ask }).await
    };
    let file = "two.html".to_owned();
    let goes = CanvasAsk::Slide { file: file.clone() };
    let there = async {
        loop {
            asks_it(goes.clone()).await.unwrap();
            let Ok(Response::CanvasSaid { said }) = asks_it(CanvasAsk::Play).await else {
                panic!("it doesn't say");
            };
            if matches!(&said[..], [CanvasSaid::Play { file: at, .. }] if *at == file) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(HUNG, there).await.unwrap();
    assert!(asks_it(CanvasAsk::Tool { is_comment: true }).await.is_err());

    // Shown to a room, each is a page of its own, and a press on nothing isn't the slide's.
    let first = &frames[0].file;
    let shown = opened(Some(one.version), Some(first)).await;
    let again = opened(Some(one.version), Some(first)).await;
    assert_ne!(shown, again, "what moves in it begins anew");
    for ((x, y), is_its) in [
        ((100., 415.), true),
        ((900., 100.), false),
        ((90., 90.), false),
    ] {
        let id = shown.clone();
        let asked = Request::ArtifactTakesPress { id, x, y };
        let is_it = async {
            loop {
                match lead.asks(asked.clone()).await {
                    Ok(Response::TakesPress { is_it }) if is_it == is_its => break,
                    _ => tokio::time::sleep(Duration::from_millis(50)).await,
                }
            }
        };
        let is_it = tokio::time::timeout(HUNG, is_it).await;
        is_it.unwrap_or_else(|_| panic!("{x}, {y}"));
    }

    let kept = std::env::var_os("AERE_PPTX").map(PathBuf::from);
    let to = kept.unwrap_or_else(|| home.path().join("talk.pptx"));
    let save = Request::SaveArtifact {
        artifact_id: one.id.clone(),
        version: one.version,
        format: ArtifactFormat::PowerPoint,
        frame: None,
        to: to.to_str().unwrap().to_owned(),
    };
    lead.asks(save).await.unwrap();
    let mut file = zip::ZipArchive::new(std::fs::File::open(&to).unwrap()).unwrap();
    for (n, words) in [(1, "Winter"), (2, "costs"), (3, "Thanks")] {
        let mut said = String::new();
        let mut slide = file.by_name(&format!("ppt/slides/slide{n}.xml")).unwrap();
        std::io::Read::read_to_string(&mut slide, &mut said).unwrap();
        assert!(said.contains(words) && said.contains("Prices"), "{said}");
    }
    let mut said = String::new();
    let mut slide = file.by_name("ppt/slides/slide4.xml").unwrap();
    std::io::Read::read_to_string(&mut slide, &mut said).unwrap();
    assert!(!said.contains("Thanks") && said.contains("rId"), "{said}");
}
