use super::*;

#[test]
fn the_repository_of_a_remote_is_found() {
    for (address, repo) in [
        ("https://github.com/acme/site.git\n", Some("acme/site")),
        ("https://me:secret@GitHub.com/acme/site", Some("acme/site")),
        ("git@github.com:acme/site.git", Some("acme/site")),
        ("ssh://git@github.com/acme/site.js", Some("acme/site.js")),
        ("https://github.com/acme/site/tree", None),
        ("https://github.com/acme", None),
        ("https://github.com.evil.example/acme/site", None),
        ("https://evil.example/github.com/acme/site", None),
        ("https://github.com/acme/..", None),
        ("https://github.com/acme/a?b", None),
        ("file:///github.com/acme/site", None),
        ("/srv/github.com/acme", None),
        ("github.com", None),
        ("", None),
        ("git@github.com:\u{e9}/.git", None),
    ] {
        assert_eq!(repo_of_remote(address).as_deref(), repo, "{address}");
    }
}

#[test]
fn only_names_of_repositories_go_into_an_address() {
    for repo in ["a/b", "Acme-1/site.js_2"] {
        assert!(is_repo(repo), "{repo}");
    }
    for repo in [
        "", "a", "a/", "/b", "a/b/c", "../b", "a/..", "a/.", "-a/b", "a/b?c", "a/b#", "a b/c",
        "a/%2e",
    ] {
        assert!(!is_repo(repo), "{repo}");
    }
    assert!(!is_repo(&format!("a/{}", "b".repeat(101))));
}

#[test]
fn an_answer_holds_as_long_as_it_may() {
    let begin = Instant::now();
    let pull = |state| What::Pull(state, String::new());
    for (what, time) in [
        (pull(PullRequestState::Open), Some(OPEN_FOR)),
        (pull(PullRequestState::Draft), Some(OPEN_FOR)),
        (pull(PullRequestState::Merged), None),
        (pull(PullRequestState::Closed), None),
        (What::Missing, Some(MISSING_FOR)),
        (What::NoAnswer, Some(FAILED_FOR)),
    ] {
        let known = Known { at: begin, what };
        let time = time.unwrap_or(Duration::from_secs(1_000_000));
        assert!(known.holds(begin + time - Duration::from_secs(1)));
        let is_forever = time.as_secs() == 1_000_000;
        assert_eq!(known.holds(begin + time), is_forever);
    }
}

#[test]
fn github_is_asked_so_often_and_no_more() {
    let mut state = State::default();
    let begin = Instant::now();
    for _ in 0..MOST_ASKED {
        assert!(state.may_ask(begin));
    }
    let just_before = begin + ASKED_IN - Duration::from_secs(1);
    assert!(!state.may_ask(just_before));
    assert!(state.may_ask(begin + ASKED_IN));
    state.without_gh_until = Some(begin + ASKED_IN * 3);
    assert!(!state.may_ask(begin + ASKED_IN * 2));
    assert!(state.may_ask(begin + ASKED_IN * 3));
}

#[test]
fn the_oldest_are_forgotten_and_no_answer_takes_nothing_back() {
    let mut state = State::default();
    let begin = Instant::now();
    let after = |n: u32| begin + Duration::from_secs(n.into());
    let most = MOST_KNOWN as u32;
    for n in 0..=most {
        let what = What::Pull(PullRequestState::Open, format!("No. {n}"));
        state.learn(("a/b".into(), n), after(n), what);
    }
    assert_eq!(state.known.len(), MOST_KNOWN);
    assert!(state.seen("a/b", 0).is_none());
    state.learn(("a/b".into(), 1), after(most + 1), What::NoAnswer);
    let seen = state.seen("A/b", 1).expect("known");
    assert_eq!((seen.repo.as_str(), seen.title.as_str()), ("A/b", "No. 1"));
    state.learn(("a/b".into(), 0), after(most + 2), What::NoAnswer);
    assert!(state.seen("a/b", 0).is_none());
}

/// With stand-ins for `git` and `gh`: each answers what its folder holds, and writes down that it was asked.
#[cfg(unix)]
mod asked {
    use super::*;
    use crate::CoreOptions;
    use loft_harness::fake::FakeHarness;
    use loft_protocol::{HarnessId, Request};
    use loft_store::Store;

    struct Desk {
        core: Arc<Core>,
        dir: tempfile::TempDir,
        chat: ThreadId,
    }

    impl Desk {
        async fn new(remote: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let here = dir.path().display().to_string();
            let bin = dir.path().join("bin");
            let folder = dir.path().join("work");
            for made in [&bin, &folder] {
                std::fs::create_dir_all(made).unwrap();
            }
            std::fs::write(dir.path().join("remote"), remote).unwrap();
            let git = format!(
                "#!/bin/sh\n[ \"$3\" = remote ] || exit 1\n[ -f \"$2/remote\" ] && exec /bin/cat \"$2/remote\"\n\
                 exec /bin/cat '{here}/remote'\n"
            );
            // `api --hostname github.com repos/acme/site/pulls/7`: the answer is in the file `7`, and how it ends in `7.code`.
            let gh = format!(
                "#!/bin/sh\necho \"$4\" >> '{here}/asked'\nn=${{4##*/}}\n[ -f '{here}/'$n ] && /bin/cat '{here}/'$n\n\
                 [ -f '{here}/'$n.code ] && exit $(/bin/cat '{here}/'$n.code)\nexit 0\n"
            );
            loft_config::write_program(&bin.join("git"), git).unwrap();
            loft_config::write_program(&bin.join("gh"), gh).unwrap();
            let env = HashMap::from([("PATH".to_owned(), bin.display().to_string())]);
            let core = Core::new(
                Store::open(&dir.path().join("db.sqlite")).unwrap(),
                vec![Arc::new(FakeHarness)],
                CoreOptions {
                    env: Arc::new(env),
                    ..Default::default()
                },
            );
            let add = Request::AddProject {
                path: folder.display().to_string(),
                name: None,
            };
            let Ok(Response::Project { project }) = core.handle(add).await else {
                panic!("no project");
            };
            let create = Request::CreateThread {
                project_id: project.id,
                harness: HarnessId(HarnessId::FAKE.into()),
                title: None,
            };
            let Ok(Response::Thread { thread }) = core.handle(create).await else {
                panic!("no chat");
            };
            Self {
                core,
                dir,
                chat: thread.id,
            }
        }

        fn says(&self, number: u32, answer: &str, code: i32) {
            let file = |name: String| self.dir.path().join(name);
            std::fs::write(file(number.to_string()), answer).unwrap();
            std::fs::write(file(format!("{number}.code")), code.to_string()).unwrap();
        }

        async fn looks_up(&self, pulls: &[(Option<&str>, u32)]) -> (Option<String>, Vec<SeenPull>) {
            let named = pulls.iter().map(|(repo, number)| NamedPull {
                repo: repo.map(str::to_owned),
                number: *number,
            });
            let look = Request::LookUpPulls {
                thread_id: self.chat.clone(),
                pulls: named.collect(),
            };
            match self.core.handle(look).await {
                Ok(Response::Pulls { repo, pulls }) => (repo, pulls),
                other => panic!("{other:?}"),
            }
        }

        fn asked(&self) -> Vec<String> {
            let asked = std::fs::read_to_string(self.dir.path().join("asked"));
            let mut asked: Vec<_> = asked
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect();
            asked.sort();
            asked
        }
    }

    const OPEN: &str = r#"{"state":"open","draft":false,"merged":false,"title":"Fix it"}"#;

    #[tokio::test]
    async fn they_are_what_github_says() {
        let desk = Desk::new("git@github.com:acme/site.git").await;
        desk.says(1, OPEN, 0);
        desk.says(
            2,
            r#"{"state":"open","draft":true,"merged":false,"title":"D"}"#,
            0,
        );
        desk.says(
            3,
            r#"{"state":"closed","draft":false,"merged":true,"title":"M"}"#,
            0,
        );
        desk.says(
            4,
            r#"{"state":"closed","draft":true,"merged":false,"title":null}"#,
            0,
        );
        desk.says(5, r#"{"message":"Not Found","status":"404"}"#, 1);
        desk.says(6, r#"{"message":"Server Error"}"#, 1);
        desk.says(7, "what?", 0);
        let (repo, seen) = desk
            .looks_up(&[
                (None, 1),
                (Some("Acme/Site"), 1),
                (None, 2),
                (None, 3),
                (None, 4),
                (None, 5),
                (None, 6),
                (None, 7),
                (Some("a/../../user"), 8),
                (Some("other/one"), 1),
            ])
            .await;
        assert_eq!(repo.as_deref(), Some("acme/site"));
        let seen: Vec<_> = seen
            .iter()
            .map(|pull| {
                (
                    pull.repo.as_str(),
                    pull.number,
                    pull.state,
                    pull.title.as_str(),
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                ("acme/site", 1, Some(PullRequestState::Open), "Fix it"),
                ("acme/site", 2, Some(PullRequestState::Draft), "D"),
                ("acme/site", 3, Some(PullRequestState::Merged), "M"),
                ("acme/site", 4, Some(PullRequestState::Closed), ""),
                ("acme/site", 5, None, ""),
                ("other/one", 1, Some(PullRequestState::Open), "Fix it"),
            ]
        );
        let once = desk.asked();
        assert_eq!(once.len(), 8, "{once:?}");
        assert!(once.contains(&"repos/acme/site/pulls/1".to_owned()));
        // What is known, or gave no answer just now, isn't asked about again.
        desk.looks_up(&[(None, 1), (None, 3), (None, 5), (None, 6)])
            .await;
        assert_eq!(desk.asked(), once);
    }

    #[tokio::test]
    async fn two_who_ask_at_once_ask_once() {
        let desk = Desk::new("https://github.com/acme/site").await;
        desk.says(1, OPEN, 0);
        let (one, other) = tokio::join!(desk.looks_up(&[(None, 1)]), desk.looks_up(&[(None, 1)]));
        assert_eq!((one.1.len(), other.1.len()), (1, 1));
        assert_eq!(desk.asked().len(), 1);
    }

    #[tokio::test]
    async fn without_a_sign_in_or_a_repository_nothing_is_asked() {
        let desk = Desk::new("https://github.com/acme/site").await;
        desk.says(1, "", 4);
        desk.says(2, OPEN, 0);
        assert_eq!(desk.looks_up(&[(None, 1)]).await.1, []);
        assert_eq!(desk.looks_up(&[(None, 2)]).await.1, []);
        assert_eq!(desk.asked().len(), 1);

        let desk = Desk::new("https://example.com/acme/site").await;
        desk.says(1, OPEN, 0);
        assert_eq!(desk.looks_up(&[(None, 1)]).await, (None, vec![]));
        assert!(desk.asked().is_empty());
    }

    /// A browser elsewhere has the person's `gh` say no more than the chat is about.
    #[tokio::test]
    async fn from_afar_only_what_the_chat_names_is_asked() {
        let desk = Desk::new("https://github.com/acme/site").await;
        desk.says(1, OPEN, 0);
        desk.says(12, OPEN, 0);
        let answer = "See https://github.com/Other/one/pull/12, please.".to_owned();
        let item = loft_protocol::Item {
            id: loft_protocol::ItemId::new(),
            thread_id: desk.chat.clone(),
            turn_id: None,
            ordinal: 0,
            status: loft_protocol::ItemStatus::Completed,
            body: ItemBody::AssistantMessage { text: answer },
            parent_id: None,
            updated_at_ms: 0,
            started_at_ms: None,
        };
        let said = loft_protocol::Event::ItemUpserted { item };
        desk.core.commit(vec![said]).unwrap();
        let pull = |repo: Option<&str>, number| NamedPull {
            repo: repo.map(str::to_owned),
            number,
        };
        let look = Request::LookUpPulls {
            thread_id: desk.chat.clone(),
            pulls: vec![
                pull(None, 1),
                pull(Some("ACME/site"), 12),
                pull(Some("other/one"), 12),
                pull(Some("other/one"), 1),
                pull(Some("secret/one"), 12),
            ],
        };
        let policy = crate::RemotePolicy::default();
        desk.core.handle_remote(look, &policy).await.unwrap();
        assert_eq!(
            desk.asked(),
            [
                "repos/ACME/site/pulls/12",
                "repos/acme/site/pulls/1",
                "repos/other/one/pulls/12",
            ]
        );
    }

    /// "PR 1" could be either's.
    #[tokio::test]
    async fn folders_of_two_repositories_have_none() {
        let desk = Desk::new("https://github.com/acme/site").await;
        let mut thread = desk.core.load_thread(&desk.chat).unwrap();
        assert_eq!(
            desk.core.on_github(&thread).await.as_deref(),
            Some("acme/site")
        );
        let other = desk.dir.path().join("other");
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join("remote"), "https://github.com/acme/other").unwrap();
        thread.cwd = other.display().to_string();
        assert_eq!(desk.core.on_github(&thread).await, None);
    }
}
