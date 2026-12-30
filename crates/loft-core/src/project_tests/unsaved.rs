// Added for Aere Agents.
//! What the person typed while the store doesn't take it.

use super::artifacts::all;
use super::designs::{hears, until_async};
use super::*;
use crate::unsaved::Unsaved;
use crate::{BusMsg, lock};
use aere_artifacts::Drawn;
use loft_protocol::{CanvasSaid, PageInput};
use uuid::Uuid;

const PLAN: &str = "# Plan\n\nSow the peas.\n\nWater them.\n";

/// Whether the store takes anything new.
fn takes(lead: &Lead, is_on: bool) {
    let store = rusqlite::Connection::open(lead.machine.path("private/artifacts.db")).unwrap();
    store.busy_timeout(HUNG).unwrap();
    let words = match is_on {
        true => "DROP TRIGGER full_files; DROP TRIGGER full_versions",
        false => {
            "CREATE TRIGGER full_files BEFORE INSERT ON files BEGIN SELECT RAISE(ABORT, 'no'); END;
             CREATE TRIGGER full_versions BEFORE INSERT ON versions BEGIN SELECT RAISE(ABORT, 'no'); END;"
        }
    };
    store.execute_batch(words).unwrap();
}

async fn stored(core: &Arc<Core>, id: Uuid) -> String {
    let data = core.on_shelf(move |all| {
        let latest = all.shows(id)?.0;
        all.file(id, latest, "doc.md")
    });
    String::from_utf8(data.await.unwrap().unwrap()).unwrap()
}

/// A project with one document, by an agent.
async fn with_plan() -> (Lead, tempfile::TempDir, loft_protocol::ArtifactId, Uuid) {
    let home = tempfile::tempdir().unwrap();
    let mut machine = Machine::new(rest, rest);
    machine.paths = Some(loft_config::Paths::new(home.path().to_owned()));
    let lead = Lead::on(machine).await;
    let plan = json!({ "title": "Plan", "kind": "doc", "content": PLAN });
    lead.mate().does("create_artifact", plan).await;
    let one = all(lead.core(), &lead.project).await.remove(0).id;
    let id = Uuid::parse_str(one.as_str()).unwrap();
    (lead, home, one, id)
}

fn change(base: &str, text: &str) -> Unsaved {
    Unsaved {
        drawn: Drawn {
            design: text.into(),
            files: Default::default(),
        },
        steps: 1,
        base: Some(base.into()),
        shown: Some((1, 1)),
    }
}

#[tokio::test]
async fn what_couldnt_be_saved_is_saved_when_it_can_be() {
    let (lead, home, _, id) = with_plan().await;
    let core = lead.core();
    let file = home.path().join(format!("private/unsaved/{id}.json"));
    let typed = change(PLAN, &PLAN.replace("peas", "peas and beans"));

    // Its file keeps it, for this engine and the next.
    takes(&lead, false);
    core.puts_aside(id, vec![typed.clone()]).await;
    core.saves_aside().await;
    assert_eq!(stored(core, id).await, PLAN);
    assert!(lock(&core.shelf.aside).is_empty() && file.exists());
    assert_eq!(core.unsaved_of(id).await, std::slice::from_ref(&typed));

    // An agent changed something else before it could be: both count.
    takes(&lead, true);
    let water = json!({ "artifact": "a1", "note": "Evenings",
        "edits": [{ "old_text": "Water them.", "new_text": "Water them at night." }] });
    lead.mate().does("edit_artifact", water).await;
    core.saves_aside().await;
    let both = "# Plan\n\nSow the peas and beans.\n\nWater them at night.\n";
    assert_eq!(stored(core, id).await, both);
    assert!(!file.exists());

    // Where no file can be written either, it is kept while the engine runs.
    let folder = file.parent().unwrap();
    std::fs::remove_dir_all(folder).unwrap();
    std::fs::write(folder, "in the way").unwrap();
    let more = change(both, &both.replace("# Plan", "# My plan"));
    core.puts_aside(id, vec![more.clone()]).await;
    assert_eq!(core.unsaved_of(id).await, [more]);
    core.shutdown().await;
    assert!(stored(core, id).await.starts_with("# My plan\n"));
    assert!(lock(&core.shelf.aside).is_empty());

    std::fs::remove_file(folder).unwrap();

    // Nobody has it open, and it is saved as soon as it can be.
    let now = stored(core, id).await;
    let last = now.replace("# My plan", "# Our plan");
    takes(&lead, false);
    core.puts_aside(id, vec![change(&now, &last)]).await;
    core.tries_aside();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(stored(core, id).await, now);
    takes(&lead, true);
    until_async("it is saved", async || stored(core, id).await == last).await;
    until("nothing is aside", || !file.exists()).await;

    // What the store refuses for its size isn't tried for ever: the person gets it as a file.
    let large = vec![change(&last, &"peas ".repeat(1_000_000))];
    core.puts_aside(id, large.clone()).await;
    assert!(!core.saves_aside().await && file.exists());
    let folder = core.gives_up(id, &large).await.unwrap();
    let text = std::fs::read(folder.join("doc.md")).unwrap();
    assert_eq!(text, large[0].drawn.design);
    assert!(folder.starts_with(home.path().join("kept")) && !file.exists());

    // Two that weren't made one on the other are both there, and so is a page in a folder.
    let mut two = [change(&last, "One"), change(&last, "Two")];
    let page = ("screens/pay.html".to_owned(), Some(b"Pay".to_vec()));
    two[1].drawn.files = [page].into();
    let folder = core.gives_up(id, &two).await.unwrap();
    let read = |name: &str| std::fs::read_to_string(folder.join(name)).unwrap();
    assert_eq!(read("change 1/doc.md"), "One");
    assert_eq!(read("change 2/doc.md"), "Two");
    assert_eq!(read("change 2/screens/pay.html"), "Pay");
    // (Of what can't be written whole, no part stays.)
    two[1].drawn.files = [("doc.md/a.html".to_owned(), Some(Vec::new()))].into();
    let there = || std::fs::read_dir(home.path().join("kept")).unwrap().count();
    let before = there();
    assert_eq!(core.gives_up(id, &two).await, None);
    assert_eq!(there(), before);

    // One that can't be read, or is broken, goes where the person finds it, and they are told.
    std::fs::create_dir_all(&file).unwrap();
    assert_eq!(core.unsaved_of(id).await, []);
    assert!(!file.exists());
    std::fs::write(&file, "[{").unwrap();
    assert_eq!(core.unsaved_of(id).await, []);
    assert!(!file.exists());
    assert_eq!(there(), before + 2);

    // The disk was full for what came after: what the file has is in that already.
    let half = change(&last, &format!("{last}\nHalf\n"));
    core.puts_aside(id, vec![half]).await;
    let whole = change(&last, &format!("{last}\nHalf done\n"));
    lock(&core.shelf.aside).insert(id, vec![whole.clone()]);
    assert!(!core.saves_aside().await && !file.exists());
    assert_eq!(stored(core, id).await, format!("{last}\nHalf done\n"));
    let last = stored(core, id).await;

    // As long as the first can't be saved, the second isn't either: it would be the older one in the end.
    let first = change(&last, &last.replace("Our", "Her"));
    let second = change(&last, &last.replace("Our", "His"));
    takes(&lead, false);
    core.puts_aside(id, vec![first.clone(), second.clone()])
        .await;
    assert!(core.saves_aside().await);
    assert_eq!(core.unsaved_of(id).await, [first, second]);
    takes(&lead, true);
    assert!(!core.saves_aside().await);
    assert!(stored(core, id).await.starts_with("# His plan\n"));

    // It goes with its artifact, and doesn't come back; not while the person may have that back.
    core.puts_aside(id, vec![typed.clone()]).await;
    core.on_shelf(move |all| {
        all.hide(id);
        Ok(())
    })
    .await
    .unwrap();
    lock(&core.shelf.leaving).insert(id, 1);
    assert!(core.saves_aside().await && file.exists());
    core.settle_artifacts().await;
    assert!(!file.exists());
    core.puts_aside(id, vec![typed]).await;
    assert!(!file.exists() && lock(&core.shelf.aside).is_empty());
}

/// Needs Chrome: `cargo test -p loft-core --lib live_what_is_typed -- --ignored`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_what_is_typed_stays_while_it_cant_be_saved() {
    let (lead, home, artifact_id, id) = with_plan().await;
    let core = lead.core();
    let file = home.path().join(format!("private/unsaved/{id}.json"));
    let mut events = core.subscribe();
    let opens = async || {
        let open = Request::ArtifactOpen {
            artifact_id: artifact_id.clone(),
            version: None,
            play: None,
            width: 900,
            height: 700,
            scale: 1.,
            is_dark: false,
        };
        match lead.asks(open).await {
            Ok(Response::Page { page }) => page.id,
            other => panic!("{other:?}"),
        }
    };
    let run = async |page: &loft_protocol::PageId, script: &str| {
        let answer = core
            .pages
            .ask_canvas(page, script.to_owned(), Duration::from_secs(5));
        answer.await
    };
    let shows = async |page: &loft_protocol::PageId, words: &str| {
        let is = format!(
            "document.querySelector('main')?.isContentEditable && document.querySelector('main p')?.textContent === '{words}'"
        );
        until_async(words, async || run(page, &is).await == Some(true.into())).await;
    };
    let types = async |page: &loft_protocol::PageId, words: &str| {
        run(page, "document.querySelector('main').focus(); getSelection().selectAllChildren(document.querySelector('main p')); getSelection().collapseToEnd(); 0").await;
        let input = PageInput::Text {
            text: words.to_owned(),
        };
        let id = page.clone();
        lead.asks(Request::PageInput { id, input }).await.unwrap();
    };

    let page = opens().await;
    shows(&page, "Sow the peas.").await;
    takes(&lead, false);
    types(&page, " One.").await;
    let said = hears(&mut events, |said| {
        matches!(said, CanvasSaid::Problem { .. })
    });
    let CanvasSaid::Problem { text } = said.await else {
        panic!();
    };
    assert!(
        text.ends_with("Aere keeps what you changed and tries again."),
        "{text}"
    );
    until("it is kept", || file.exists()).await;

    // Its page is loaded anew: it is there again, and what is typed next is on top of it.
    run(&page, "window.isOld = true; location.reload(); 0").await;
    until_async("another page", async || {
        run(&page, "!window.isOld").await == Some(true.into())
    })
    .await;
    shows(&page, "Sow the peas. One.").await;
    types(&page, " Two.").await;
    shows(&page, "Sow the peas. One. Two.").await;

    // The same in the next page, once this one is closed.
    let close = Request::PageClose { id: page.clone() };
    lead.asks(close).await.unwrap();
    until("its page is over", || core.canvas_of(id).is_none()).await;
    assert_eq!(stored(core, id).await, PLAN);
    let page = opens().await;
    shows(&page, "Sow the peas. One. Two.").await;
    types(&page, " Three.").await;
    shows(&page, "Sow the peas. One. Two. Three.").await;
    run(&page, "aereCanvas.flush(); 0").await;

    // The store takes it by itself as soon as it can.
    takes(&lead, true);
    let all = PLAN.replace("peas.", "peas. One. Two. Three.");
    until_async("it is saved", async || stored(core, id).await == all).await;
    until("nothing is aside", || !file.exists()).await;
    types(&page, " Four.").await;
    core.settles_canvas(id).await;
    assert_eq!(
        stored(core, id).await,
        PLAN.replace("peas.", "peas. One. Two. Three. Four.")
    );

    // It is opened again while the page before still closes and can't save.
    takes(&lead, false);
    types(&page, " Five.").await;
    let close = Request::PageClose { id: page.clone() };
    let (closed, page) = tokio::join!(lead.asks(close), opens());
    closed.unwrap();
    // (It may have been the one that closed.)
    let page = match core.pages.artifact_shown(&page) {
        Ok(_) => page,
        Err(_) => opens().await,
    };
    let five = "Sow the peas. One. Two. Three. Four. Five.";
    shows(&page, five).await;
    types(&page, " Six.").await;
    shows(&page, &format!("{five} Six.")).await;
    takes(&lead, true);
    let all = PLAN.replace("Sow the peas.", &format!("{five} Six."));
    until_async("all is saved once", async || stored(core, id).await == all).await;

    // Much is pasted, and Aere is quit at once.
    let many = "\nand a line of the plan, with a few words".repeat(1_400);
    types(&page, &format!("{many}\nThe end.")).await;
    let at = std::time::Instant::now();
    core.settles_canvas(id).await;
    println!("SETTLED {:?}", at.elapsed());
    core.shutdown().await;
    let all = stored(core, id).await;
    assert!(all.contains("The end.\n"), "{} bytes", all.len());
}

/// Needs Chrome, too: whoever leaves it open gets no new pictures of it.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_a_document_at_rest_draws_nothing() {
    let (lead, _home, artifact_id, _) = with_plan().await;
    let core = lead.core();
    let open = Request::ArtifactOpen {
        artifact_id,
        version: None,
        play: None,
        width: 900,
        height: 700,
        scale: 2.,
        is_dark: false,
    };
    let Ok(Response::Page { page }) = lead.asks(open).await else {
        panic!();
    };
    let page = page.id;
    core.pages.watching(&page, true).await;
    let run = async |script: &str| {
        let answer = core
            .pages
            .ask_canvas(&page, script.to_owned(), Duration::from_secs(5));
        answer.await
    };
    until_async("it is there", async || {
        run("document.querySelector('main')?.isContentEditable && document.adoptedStyleSheets.length > 0").await == Some(true.into())
    })
    .await;
    let mut news = core.subscribe();
    let mut pictures = async || {
        while news.try_recv().is_ok() {}
        let mut count = 0;
        let counts = async {
            loop {
                if let Ok(BusMsg::PageFrame { .. }) = news.recv().await {
                    count += 1;
                }
            }
        };
        _ = tokio::time::timeout(Duration::from_secs(4), counts).await;
        count
    };
    // The person clicks into it: the caret blinks.
    run("document.querySelector('main').focus(); getSelection().collapse(document.querySelector('main p').firstChild, 3); 0").await;
    assert!(pictures().await > 4);
    // (It is on the page as before, and types where it stands.)
    tokio::time::sleep(Duration::from_secs(8)).await;
    assert_eq!(pictures().await, 0);
    assert_eq!(
        run("document.activeElement.localName").await,
        Some("main".into())
    );
    let input = PageInput::Text {
        text: "er".to_owned(),
    };
    let id = page.clone();
    lead.asks(Request::PageInput { id, input }).await.unwrap();
    assert!(pictures().await > 4);
    assert_eq!(
        run("document.querySelector('main p').textContent").await,
        Some("Sower the peas.".into())
    );
    core.shutdown().await;
}
