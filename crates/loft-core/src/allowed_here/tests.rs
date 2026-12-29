use super::*;
use serde_json::json;

#[test]
fn a_command_is_its_words_and_its_folder() {
    let ls = |folder: &str| {
        Some(Allowed::Command {
            command: "ls -l".into(),
            folder: folder.into(),
        })
    };
    let there = if cfg!(windows) { r"C:\there" } else { "/there" };
    for (input, what) in [
        (json!({ "command": "ls -l" }), ls("/here")),
        (
            json!({ "command": "ls -l", "description": "Look", "timeout": 9 }),
            ls("/here"),
        ),
        (json!({ "command": "ls -l", "cmd": "ls -l" }), ls("/here")),
        (json!({ "command": "ls -l", "cwd": there }), ls(there)),
        // It would hold in every thread's folder.
        (json!({ "command": "ls -l", "cwd": "src" }), None),
        (json!({ "command": "ls -l", "cwd": 1 }), None),
        (json!({ "command": "ls -l", "cmd": "rm" }), None),
        (json!({ "command": ["ls", "-l"] }), None),
        (
            json!({ "command": "ls -l", "run_in_background": true }),
            None,
        ),
        (
            json!({ "command": "ls -l", "dangerouslyDisableSandbox": true }),
            None,
        ),
        (
            json!({ "command": "ls -l", "additionalPermissions": {} }),
            None,
        ),
        (json!({ "description": "ls -l" }), None),
        (json!("ls -l"), None),
    ] {
        assert_eq!(command(&input, "/here"), what, "{input}");
    }
    let long = |n| Allowed::Command {
        command: "x".repeat(n),
        folder: there.into(),
    };
    assert!(is_valid(&long(MAX_COMMAND)));
    assert!(!is_valid(&long(MAX_COMMAND + 1)));
    assert!(!is_valid(&Allowed::Command {
        command: " \n".into(),
        folder: there.into()
    }));
}

#[test]
fn where_a_shell_is_after_a_command() {
    for stays in [
        "ls",
        "npm test -- --cd",
        "git -C src log -z",
        "echo $HOME; cat a.txt",
        "ls ./cd/x",
        "FOO=1 make",
        "for f in *; do echo $f; done",
        "",
    ] {
        assert_eq!(moves(stays, "/w/a b"), None, "{stays}");
    }
    for goes in [
        "cd src",
        "make && cd src && make",
        "(cd src; make)",
        "\"c\"d src",
        "c\\d src",
        "pushd src",
        "eval x",
        ". ./env.sh",
        "source env.sh",
        "X=cd; $X src",
        "$X src",
        "A=1 $X src",
        "true && . ./env",
        "if true; then $X src; fi",
        "`echo cd` src",
        "ls() { :; }",
        "cd '/w/a b/src'",
        "cd '/w/a b' || cd src",
        "cd '/w/a b' && cd src",
        "cd '/w/a b'x",
    ] {
        assert_eq!(moves(goes, "/w/a b"), Some(true), "{goes}");
    }
    for back in ["cd '/w/a b'", "cd \"/w/a b/\" && ls", "cd /w/a\\ b; ls"] {
        assert_eq!(moves(back, "/w/a b"), Some(false), "{back}");
    }
}

#[test]
fn every_path_of_a_request_is_found() {
    let of = |tool: &str, input| paths(&json!({ "tool": tool, "input": input }));
    let some = |all: &[&str]| Some(all.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>());
    for (tool, input, all) in [
        (
            "Edit",
            json!({ "file_path": "/a", "new_string": "/x" }),
            some(&["/a"]),
        ),
        (
            "Edit",
            json!({ "files": ["/a", "/b"] }),
            some(&["/a", "/b"]),
        ),
        (
            "Edit",
            json!({ "file_path": "/a", "locations": ["/b"] }),
            some(&["/a", "/b"]),
        ),
        (
            "Grep",
            json!({ "pattern": "../x", "path": "/a" }),
            some(&["/a"]),
        ),
        (
            "Glob",
            json!({ "pattern": "**/*.rs", "path": "/a" }),
            some(&["/a"]),
        ),
        ("Grep", json!({ "pattern": "x" }), some(&[])),
        // Somewhere that can't be told.
        ("Glob", json!({ "pattern": "../*", "path": "/a" }), None),
        ("Glob", json!({ "pattern": "{a,../b}", "path": "/a" }), None),
        ("Glob", json!({ "pattern": "/etc/*", "path": "/a" }), None),
        ("Glob", json!({ "pattern": "~/*", "path": "/a" }), None),
        (
            "Grep",
            json!({ "pattern": "x", "glob": "../*", "path": "/a" }),
            None,
        ),
        ("Edit", json!({ "file_path": 1 }), None),
        ("Edit", json!({ "files": ["/a", 1] }), None),
        ("Edit", json!({ "files": "/a" }), None),
        ("Edit", json!({ "file_path": "/a", "newPath": "/b" }), None),
        (
            "Edit",
            json!({ "file_path": "/a", "grantRoot": "/a" }),
            None,
        ),
        ("Edit", json!("/a"), None),
        // One that does more than change files, or says so somewhere deeper.
        ("Edit", json!({ "file_path": "/a", "command": "rm" }), None),
        (
            "Grep",
            json!({ "path": "/a", "SearchDirectory": "/b" }),
            None,
        ),
        (
            "Edit",
            json!({ "file_path": "/a", "operations": [{ "path": "/b" }] }),
            None,
        ),
        (
            "Edit",
            json!({ "file_path": "/a", "more": { "at": { "path": "/b" } } }),
            None,
        ),
        (
            "MultiEdit",
            json!({ "file_path": "/a", "edits": [{ "old_string": "a", "new_string": "/b" }] }),
            some(&["/a"]),
        ),
    ] {
        assert_eq!(of(tool, input.clone()), all, "{tool} {input}");
    }
    let held = json!({ "tool": "Read", "input": { "file_path": "/a" }, "blocked_path": "/b" });
    assert_eq!(paths(&held), some(&["/a", "/b"]));
}

#[test]
fn a_yes_covers_files_of_the_project_alone() {
    let dir = tempfile::tempdir().unwrap();
    let top = loft_config::canonicalize(dir.path()).unwrap();
    for folder in ["home/work/src", "home/worker", "home/work/.git"] {
        std::fs::create_dir_all(top.join(folder)).unwrap();
    }
    let work = top.join("home/work");
    let home = Some(top.join("home"));
    let of = |folder: &Path| roots(&[folder.to_str().unwrap()], home.clone());
    // Not the home folder, nor one that it is in.
    assert_eq!(of(&work), std::slice::from_ref(&work));
    for not in [top.join("home"), top.clone(), top.join("home/work/..")] {
        assert!(of(&not).is_empty(), "{}", not.display());
    }
    assert!(roots(&["", ".", "work"], home.clone()).is_empty());
    assert!(roots(&[work.to_str().unwrap()], None).is_empty());

    let is_covered = |path: &str, is_change| {
        let path = resolved(&work.join(path));
        path.is_some_and(|path| covers(&work, &path, is_change))
    };
    for path in ["src/a.rs", "src/new/b.rs", "readme.md", "src/claude.md.txt"] {
        assert!(is_covered(path, true), "{path}");
        assert!(is_covered(path, false), "{path}");
    }
    // Read, but not changed: they run by themselves or tell an agent how to
    // work.
    for path in [
        ".git/hooks/pre-commit",
        ".mcp.json",
        "src/.vscode/tasks.json",
        "CLAUDE.md",
        "src/AGENTS.md",
        "agents.override.md",
        "Opencode.json",
        // A disk that doesn't tell case apart takes it for AGENTS.md.
        "AGENT\u{17f}.md",
        "CLAUDE.md.",
    ] {
        assert!(!is_covered(path, true), "{path}");
        assert!(is_covered(path, false), "{path}");
    }
    for path in ["../worker/a", "src/../../worker/a", "../a"] {
        assert!(!is_covered(path, false), "{path}");
    }
    assert!(!covers(&work, &top.join("home/worker/a"), false));
}

#[cfg(unix)]
#[test]
fn a_link_leads_where_it_leads() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let top = loft_config::canonicalize(dir.path()).unwrap();
    let work = top.join("work");
    std::fs::create_dir_all(work.join("src")).unwrap();
    std::fs::create_dir(top.join("keys")).unwrap();
    symlink(top.join("keys"), work.join("out")).unwrap();
    symlink(top.join("not there"), work.join("later")).unwrap();
    symlink(work.join("src"), work.join("in")).unwrap();
    let is_covered = |path: &str| {
        let path = resolved(&work.join(path));
        path.is_some_and(|path| covers(&work, &path, false))
    };
    assert!(is_covered("in/a.rs"));
    // Out of the project, there already or once something is written.
    for path in ["out/key", "out", "later", "later/key"] {
        assert!(!is_covered(path), "{path}");
    }
}

#[test]
fn only_the_persons_own_words_count() {
    let forwarded = |note: Option<&str>| MessageFrom::Forwarded {
        note: note.map(str::to_owned),
    };
    assert_eq!(not_the_persons(None), Some(None));
    assert_eq!(not_the_persons(Some(&forwarded(None))), Some(None));
    // It says nothing about whose work the agent does.
    assert_eq!(not_the_persons(Some(&MessageFrom::Answer)), None);
    for (from, starts) in [
        (forwarded(Some("and more")), "Your message came with a note"),
        (MessageFrom::Coordinator, "Asked after a message from the c"),
        (
            MessageFrom::Thread { number: 2 },
            "Asked after a message that",
        ),
        (MessageFrom::Automation, "Asked after a message that"),
        (
            MessageFrom::Updates {
                folds_answer: false,
            },
            "Asked after a message that",
        ),
    ] {
        let why = not_the_persons(Some(&from)).flatten().unwrap();
        assert!(why.starts_with(starts), "{why}");
    }
}
