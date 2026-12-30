// Added for Aere Agents.
//! A repository's own filters, from its settings to the files of a chat's copy.
#![cfg(unix)]

use super::*;
use loft_protocol::PermissionMode;

/// A repository whose `a.txt` a filter of its own writes in capitals.
fn filtered(place: &Place, name: &str) -> String {
    let site = repo(place, name);
    let at = Path::new(&site);
    std::fs::write(at.join(".gitattributes"), "a.txt filter=its\n").unwrap();
    git(at, &["add", "."]);
    git(at, &["commit", "-qm", "attributes"]);
    let mark = place.path("filter-ran");
    let smudge = format!("touch '{mark}'; tr a-z A-Z");
    git(at, &["config", "filter.its.smudge", &smudge]);
    git(at, &["config", "filter.its.clean", "tr A-Z a-z"]);
    site
}

fn has_run(place: &Place) -> bool {
    std::fs::remove_file(place.path("filter-ran")).is_ok()
}

/// What the agent finds in the copy of the only folder that was added.
fn text(place: &Place, chat: &ThreadId) -> String {
    let copy = place.now(chat).added[0].copy.clone().unwrap();
    std::fs::read_to_string(Path::new(&copy.path).join("a.txt")).unwrap()
}

async fn mode(place: &Place, chat: &ThreadId, mode: PermissionMode) {
    let set = Request::SetPermissionMode {
        thread_id: chat.clone(),
        mode: Some(mode),
        id: None,
        agent: None,
    };
    place.core.handle(set).await.unwrap();
}

#[tokio::test]
async fn a_repositorys_own_filter_is_asked_about_once() {
    let mut place = Place::new(ALL).await;
    let site = filtered(&place, "site");
    let asked = ["site/.git/config · filter its"];

    // A no holds in that chat, which goes on without.
    let chat = place.plain_chat().await;
    place.change(&chat, add(&site)).await.unwrap();
    place.send(&chat).await;
    let card = place.card(&chat).await;
    assert_eq!(card.title, "Git settings: site/.git/config");
    let shown = card.detail["project_files"][0][1].as_str().unwrap();
    assert!(shown.contains("smudge = touch"), "{shown}");
    assert_eq!(place.answers(&chat, DecisionKind::Deny).await, asked);
    let (_, ends) = place.started().await;
    place.leaves(&chat, ends).await;
    let (_, ends) = place.begins(&chat).await;
    assert_eq!(text(&place, &chat), "one\n");
    assert!(!has_run(&place));
    place.leaves(&chat, ends).await;

    // A yes brings the files in order before the agent sees them.
    let other = place.plain_chat().await;
    place.change(&other, add(&site)).await.unwrap();
    place.send(&other).await;
    assert_eq!(place.answers(&other, DecisionKind::AllowOnce).await, asked);
    let (_, _ends) = place.started().await;
    assert_eq!(text(&place, &other), "ONE\n");
    assert!(has_run(&place));
    assert_eq!(place.core.allowed_under("git").len(), 1);

    // And it holds elsewhere.
    let third = place.thread().await;
    place.change(&third, add(&site)).await.unwrap();
    let (_, _ends) = place.begins(&third).await;
    assert_eq!(text(&place, &third), "ONE\n");

    // Until it says something else.
    git(Path::new(&site), &["config", "filter.its.clean", "cat"]);
    let last = place.plain_chat().await;
    place.change(&last, add(&site)).await.unwrap();
    place.send(&last).await;
    assert_eq!(place.answers(&last, DecisionKind::Deny).await, asked);
}

#[tokio::test]
async fn full_access_isnt_asked_about_a_filter() {
    let mut place = Place::new(ALL).await;
    let site = filtered(&place, "site");
    let chat = place.plain_chat().await;
    mode(&place, &chat, PermissionMode::FullAccess).await;
    place.change(&chat, add(&site)).await.unwrap();
    let (_, ends) = place.begins(&chat).await;
    assert_eq!(text(&place, &chat), "ONE\n");
    place.leaves(&chat, ends).await;

    // It is no yes for others, nor for later.
    assert!(!loft_git::programs(Path::new(&site)).unwrap()[0].may_run());
    assert!(place.core.allowed_under("git").is_empty());
    mode(&place, &chat, PermissionMode::AskAll).await;
    place.send(&chat).await;
    assert_eq!(place.answers(&chat, DecisionKind::Deny).await.len(), 1);
}

/// The turn in which the person says yes can be undone, these files too.
#[tokio::test]
async fn undo_brings_back_a_file_whose_filter_was_just_allowed() {
    let mut place = Place::new(ALL).await;
    let site = filtered(&place, "site");
    let make = Request::CreateChat {
        harness: HarnessId(HarnessId::FAKE.into()),
        folder: Some(site),
        own_copy: true,
    };
    let Response::Thread { thread } = place.core.handle(make).await.unwrap() else {
        panic!("no chat");
    };
    let chat = thread.id;
    place.send(&chat).await;
    place.answers(&chat, DecisionKind::AllowOnce).await;
    let (_, ends) = place.started().await;
    let file = Path::new(&place.now(&chat).cwd).join("a.txt");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "ONE\n");
    std::fs::write(&file, "CHANGED\n").unwrap();
    place.leaves(&chat, ends).await;
    let turns = place.core.with_store(|s| s.turns(&chat)).unwrap();
    let undo = Request::RevertTurn {
        thread_id: chat.clone(),
        turn_id: turns[0].id.clone(),
    };
    place.core.handle(undo).await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "ONE\n");
}

/// How a repository signs in is its own too: without it, nothing new comes.
#[tokio::test]
async fn how_a_repository_connects_is_asked_about_once() {
    let mut place = Place::new(ALL).await;
    let origin = repo(&place, "origin");
    let site = repo(&place, "site");
    let at = Path::new(&site);
    let refs = "+refs/heads/*:refs/remotes/origin/*";
    git(at, &["fetch", "-q", &origin, refs]);
    std::fs::write(Path::new(&origin).join("a.txt"), "two\n").unwrap();
    git(Path::new(&origin), &["commit", "-qam", "newer"]);
    let ssh = place.dir.path().join("ssh.sh");
    let script =
        format!("#!/bin/sh\n[ \"$1\" != -G ] || exit 1\nexec git-upload-pack '{origin}'\n");
    std::fs::write(&ssh, script).unwrap();
    is_a_program(&ssh);
    for (key, value) in [
        ("remote.origin.url", "ssh://nobody@localhost/x"),
        ("remote.origin.fetch", refs),
        ("core.sshCommand", ssh.to_str().unwrap()),
    ] {
        git(at, &["config", key, value]);
    }
    let old = |place: &Place, chat: &ThreadId| {
        let items = place.core.with_store(|s| s.items(chat)).unwrap();
        let is_said = |item: &loft_protocol::Item| {
            matches!(&item.body, loft_protocol::ItemBody::Notice { text, .. }
                if text.contains("Couldn't get the newest origin/main"))
        };
        items.iter().any(is_said)
    };

    // The engine fetches nothing for a chat in the folder itself.
    let here = place.plain_chat().await;
    place.change(&here, add(&site)).await.unwrap();
    place.change(&here, copies(&site, false)).await.unwrap();
    let (_, _ends) = place.begins(&here).await;

    // The first copy starts from what is here, and says so.
    let chat = place.plain_chat().await;
    place.change(&chat, add(&site)).await.unwrap();
    place.send(&chat).await;
    let card = place.card(&chat).await;
    let shown = card.detail["project_files"][0][1].as_str().unwrap();
    assert!(shown.starts_with("core.sshcommand = "), "{shown}");
    let asked = place.answers(&chat, DecisionKind::AllowOnce).await;
    assert_eq!(asked, ["site/.git/config · connection"]);
    let (_, _ends) = place.started().await;
    assert_eq!(text(&place, &chat), "one\n");
    assert!(old(&place, &chat));

    let other = place.plain_chat().await;
    place.change(&other, add(&site)).await.unwrap();
    let (_, _ends) = place.begins(&other).await;
    assert_eq!(text(&place, &other), "two\n");
    assert!(!old(&place, &other));
}
