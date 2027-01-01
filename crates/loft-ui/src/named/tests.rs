use super::*;

fn said(text: &str) -> Vec<(&str, Said)> {
    let all = said_in(text).into_iter();
    all.map(|(range, said)| (&text[range], said)).collect()
}

#[test]
fn plain_words_name_threads_and_pull_requests() {
    use Said::*;
    for (text, all) in [
        ("t3 is done", vec![("t3", Thread(3))]),
        ("(t12), t4.", vec![("t12", Thread(12)), ("t4", Thread(4))]),
        ("see t3. It", vec![("t3", Thread(3))]),
        (
            "t3.micro at3 t3a t1234 #t3 a/t3 @t3 -t3 t3-a t3/b t3@x T3",
            vec![],
        ),
        ("PR 157", vec![("PR 157", Pull(157))]),
        (
            "PR #157 and PRs 1",
            vec![("PR #157", Pull(157)), ("PRs 1", Pull(1))],
        ),
        (
            "Pull request 7, PR7",
            vec![("Pull request 7", Pull(7)), ("PR7", Pull(7))],
        ),
        ("pr 7, XPR 7, PR  7, PR 12345678, PR 7a, #PR 7", vec![]),
        ("#157!", vec![("#157", Hash(157))]),
        ("&#157; a#1 /#1 ##1 #1-a #1/b #1a", vec![]),
        ("\u{e9}t3 t3\u{e9} \u{1f600}t3", vec![("t3", Thread(3))]),
        ("", vec![]),
    ] {
        assert_eq!(said(text), all, "{text}");
    }
}

#[test]
fn addresses_of_pull_requests_are_known() {
    for (address, label) in [
        ("https://github.com/acme/site/pull/157", Some("PR 157")),
        (
            "http://www.github.com/Acme/Site/pull/157/files#diff-1",
            Some("PR 157"),
        ),
        (
            "https://github.com/acme/site.git/pull/157?w=1",
            Some("PR 157"),
        ),
        (
            "https://github.com/other/a_b.c/pull/1",
            Some("other/a_b.c#1"),
        ),
        ("https://github.com/acme/site/issues/157", None),
        ("https://github.com/acme/site/pull/", None),
        ("https://github.com/acme/site/pull/12345678", None),
        ("https://github.com/acme/site/pull/1x", None),
        ("https://github.com/acme/../pull/1", None),
        ("https://github.com/-a/site/pull/1", None),
        ("https://github.com.evil.example/acme/site/pull/1", None),
        ("https://evil.example/github.com/acme/site/pull/1", None),
        ("github.com/acme/site/pull/1", None),
    ] {
        let pull = Pull::at(address);
        let is = pull.map(|pull| pull.label(Some("acme/site")));
        assert_eq!(is.as_deref(), label, "{address}");
    }
    for (address, number) in [
        ("thread:t3", Some(3)),
        ("aere-thread:T12", Some(12)),
        ("#t3", Some(3)),
        ("thread:/t3/", Some(3)),
        ("#top", None),
        ("thread:t", None),
        ("thread:t3a", None),
        ("thread:t1234", None),
        ("https://example.com/#t3", None),
        ("t3", None),
    ] {
        assert_eq!(thread_at(address), number, "{address}");
    }
}

/// With the threads 1 to 3, the pull requests 7 (there), 8 (not there) and any other unknown; `~` for a mark.
fn shown(text: &str, repo: Option<&str>) -> String {
    let made = linked(
        text,
        &Here {
            has_thread: &|number| number <= 3,
            repo,
            is_pull: &|pull| match pull.number {
                7 => Some(true),
                8 => Some(false),
                _ => None,
            },
            artifact: &|_| None,
        },
    );
    let mut out = String::new();
    let mut rest = made.text.as_str();
    while let Some((before, after)) = rest.split_once(&format!("[{NOTHING}]({MARK}")) {
        out.push_str(before);
        out.push('~');
        rest = after.split_once(')').unwrap().1;
    }
    out + rest
}

#[test]
fn artifact_handles_link_only_when_known_and_skip_code_and_urls() {
    let id = ArtifactId("11111111-1111-1111-1111-111111111111".into());
    let here = Here {
        has_thread: &|_| true,
        repo: None,
        is_pull: &|_| Some(true),
        artifact: &|handle| (handle == "a23").then(|| id.clone()),
    };
    let mark = format!("](artifact:a23:{})", id.0.as_str());
    for text in ["[Three ways](artifact:a23)", "#a23", "a23", "Check a23 now"] {
        let made = linked(text, &here);
        assert!(made.text.contains(mark.as_str()), "{text}: {}", made.text);
        if text == "[Three ways](artifact:a23)" {
            assert!(made.text.contains("[Three ways]"), "{}", made.text);
        }
    }
    let untouched = [
        "`a23`",
        "```\na23\n```\n\n    a23",
        "https://example.com/a23",
        "[a23](https://example.com/a23)",
        "a99 #a99 [gone](artifact:a99)",
        "a23.html beta23 a_23",
    ];
    for text in untouched {
        let made = linked(text, &here);
        assert_eq!(made.text, text, "{text}");
    }
    let made = linked("See a23 and #a23 and a99.", &here);
    assert_eq!(made.text.matches(mark.as_str()).count(), 2, "{}", made.text);
    assert!(made.text.contains("a99"));
}

#[test]
fn untrusted_artifact_mark_links_are_not_linked_or_opened() {
    use loft_protocol::ArtifactKind;
    let known = ArtifactId("11111111-1111-1111-1111-111111111111".into());
    let foreign = ArtifactId("22222222-2222-2222-2222-222222222222".into());
    let here = Here {
        has_thread: &|_| true,
        repo: None,
        is_pull: &|_| Some(true),
        artifact: &|handle| (handle == "a23").then(|| known.clone()),
    };
    let text = format!("[Click](artifact:a23:{})", foreign.0);
    let made = linked(&text, &here);
    assert_eq!(made.text, text, "a raw artifact mark link stays untouched");
    assert!(Name::at(&format!("artifact:a23:{}", foreign.0)).is_none());
    assert_eq!(
        Name::at_mark(&format!("artifact:a23:{}", foreign.0)),
        Some(Name::Artifact {
            id: foreign.clone(),
            handle: "a23".into(),
        })
    );
    let project = ProjectId("p".into());
    let list = vec![ArtifactInfo {
        id: known.clone(),
        project_id: project.clone(),
        thread_id: ThreadId("t".into()),
        handle: "a23".into(),
        title: "Three ways".into(),
        kind: ArtifactKind::Page,
        summary: String::new(),
        by: "coordinator".into(),
        agent: None,
        version: 1,
        created_at_ms: 0,
        updated_at_ms: 0,
        bytes: 0,
        saves: 1,
    }];
    let other = ProjectId("other".into());
    assert!(known_artifact(&list, &project, Some("a23"), Some(&foreign)).is_none());
    assert!(known_artifact(&list, &other, Some("a23"), Some(&known)).is_none());
    assert!(known_artifact(&list, &project, Some("a23"), Some(&known)).is_some());
}

#[test]
fn an_answer_gets_its_links() {
    let here = Some("acme/site");
    let pull = "https://github.com/acme/site/pull/7";
    let as_they_are = [
        "`t3` and `PR 7`",
        "```\nt3 PR 7\n```\n\n    t3",
        "[t3 and PR 7](https://example.com)",
        "![t3](t3.png)",
        "t4 \\#7 #9 #8 PR 8",
        "a**t3**b __PR 7__b",
        "<span title=\"t3\">",
        "$t3$",
        "[there](https://example.com/pull/7)",
        "nothing",
    ];
    for text in as_they_are {
        assert_eq!(shown(text, here), text, "{text}");
    }
    let links = [
        ("Done in t3.", "Done in ~[t3](thread:t3).".to_owned()),
        ("**t3**: #7", format!("**~[t3](thread:t3)**: ~[#7]({pull})")),
        ("- a\n- PR #7", format!("- a\n- ~[PR #7]({pull})")),
        (
            "> one t1\n> two t2",
            "> one ~[t1](thread:t1)\n> two ~[t2](thread:t2)".into(),
        ),
        (
            "| a |\n|---|\n| t3 |",
            "| a |\n|---|\n| ~[t3](thread:t3) |".into(),
        ),
        (
            "PR 9",
            "~[PR 9](https://github.com/acme/site/pull/9)".into(),
        ),
        (
            "[the **fix**](thread:t3)",
            "~[the **fix**](thread:t3)".into(),
        ),
        ("[the fix](thread:t9)", "the fix".into()),
        (&format!("See {pull}."), format!("See ~[PR 7]({pull}).")),
        (&format!("[it]({pull}#top)"), format!("~[it]({pull})")),
        (
            "https://github.com/o/a_b/pull/7",
            "~[o/a\\_b#7](https://github.com/o/a_b/pull/7)".into(),
        ),
        ("https://github.com/acme/site/pull/8", "PR 8".into()),
    ];
    for (text, new) in links {
        assert_eq!(shown(text, here), new, "{text}");
    }
    // Without a repository only what says which one it means.
    assert_eq!(shown("PR 7, #7, t1", None), "PR 7, #7, ~[t1](thread:t1)");
    assert_eq!(shown(pull, None), format!("~[acme/site#7]({pull})"));
}

/// What was made has the same words, wherever it is cut.
#[test]
fn an_answer_keeps_its_words() {
    let text = "# t1 \u{1f600}\n\n1. **PR 7** \u{2014} `t2`\n   - [x] #7 t3\n\n> *t2*\n> PR 9 \\* &amp; t1\n\n[a](thread:t1)<b>t2</b>\n\n| t1 | PR 7 |\n|--|--|\n| #9 | **t3** |\n";
    let plain = |text: &str| {
        let node = markdown::to_mdast(text, &markdown::ParseOptions::gfm()).unwrap();
        node.to_string().replace(NOTHING, "")
    };
    for (cut, _) in text.char_indices() {
        let text = &text[..cut];
        let made = linked(
            text,
            &Here {
                has_thread: &|_| true,
                repo: Some("acme/site"),
                is_pull: &|_| Some(true),
                artifact: &|_| None,
            },
        );
        assert_eq!(plain(&made.text), plain(text), "{text:?}");
    }
}

#[test]
fn a_paragraph_gets_so_many_links_and_no_more() {
    let text = "t1 ".repeat(MOST + 5) + "\n\nt1";
    let made = shown(&text, None);
    assert_eq!(made.matches('~').count(), MOST + 1);
}

#[test]
fn github_is_asked_when_it_may_say_something_new() {
    let pull = |number| Pull {
        repo: "Acme/site".into(),
        number,
    };
    let all = [pull(1), pull(2), pull(3)];
    let mut pulls = Pulls::default();
    let begin = Instant::now();
    let numbers = |asked: Vec<NamedPull>| asked.iter().map(|pull| pull.number).collect::<Vec<_>>();
    assert_eq!(numbers(pulls.still_unknown(&all, begin)), [1, 2, 3]);
    assert!(pulls.still_unknown(&all, begin).is_empty());
    let chat = ThreadId::from("chat".to_owned());
    assert!(pulls.wants_repo(&chat, begin));
    assert!(!pulls.wants_repo(&chat, begin));
    let seen = |number, state| SeenPull {
        repo: "acme/Site".into(),
        number,
        state,
        title: String::new(),
    };
    let said = vec![
        seen(1, Some(PullRequestState::Open)),
        seen(2, Some(PullRequestState::Merged)),
    ];
    let repo = Some("acme/site".to_owned());
    assert!(pulls.learn(&chat, repo.clone(), said.clone()));
    let revision = pulls.revision;
    assert!(!pulls.learn(&chat, repo, said));
    assert_eq!(pulls.revision, revision);
    assert!(!pulls.wants_repo(&chat, begin + ASK_AGAIN));
    // That another chat has none is asked again: `git` may have been slow.
    let other = ThreadId("other".into());
    assert!(pulls.wants_repo(&other, begin));
    pulls.learn(&other, None, Vec::new());
    assert!(!pulls.wants_repo(&other, begin + ASK_AGAIN - Duration::from_secs(1)));
    assert!(pulls.wants_repo(&other, begin + ASK_AGAIN));
    assert_eq!(numbers(pulls.still_unknown(&all, begin + OPEN_FOR)), [1]);
    assert_eq!(
        numbers(pulls.still_unknown(&all, begin + ASK_AGAIN)),
        [1, 3]
    );
}

/// Nothing an agent writes keeps the window waiting.
#[test]
fn what_takes_long_to_read_is_left_as_it_is() {
    assert!(may_name("> > see t3"));
    assert!(!may_name(&format!("t3 {}", "a ".repeat(20_000))));
    assert!(!may_name(&format!("t3\n{}x", "> ".repeat(100))));
    // Lines that don't stand in the answer as they are read: the first after too many is left alone.
    let lines = |odd: usize| format!("t3\n{}t3", "&amp;a b\n".repeat(odd));
    let links = |text: &str| {
        let here = Here {
            has_thread: &|_| true,
            repo: None,
            is_pull: &|_| None,
            artifact: &|_| None,
        };
        linked(text, &here).text.matches("](thread:").count()
    };
    assert_eq!(links(&lines(2)), links("t3") * 2);
    assert_eq!(links(&lines(MOST_MISSED + 1)), links("t3"));
    assert!(links("t3") > 0);
}

/// What the agent wrote decides, not what its pictures became, which is longer and has words of its own.
#[test]
fn an_answer_with_pictures_is_judged_as_it_was_written() {
    let here = Here {
        has_thread: &|_| true,
        repo: None,
        is_pull: &|_| None,
        artifact: &|_| None,
    };
    let picture = "![a](/a.png)\n\n".repeat(20);
    let long = format!("{picture}{}see t3", "word ".repeat(6_400));
    assert!(is_soon_read(&long) && !is_soon_read(&crate::media::set_apart(&long)));
    let made = in_answer(&long, &here).unwrap();
    assert!(made.text.contains("](thread:"));
    // One that its pictures aren't looked for in, because it takes long to read.
    for slow in ["[", "~a", "``\\", "<!"] {
        let slow = format!("t3 {}", slow.repeat(8_000));
        assert!(is_soon_read(&slow));
        assert!(in_answer(&slow, &here).is_none());
    }
}
