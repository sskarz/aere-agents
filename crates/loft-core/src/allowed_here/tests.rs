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
        // Antigravity benign metadata fields and BypassSandbox: false only.
        (
            json!({
                "CommandLine": "ls -l",
                "WaitMsBeforeAsync": 5000,
                "toolSummary": "List files",
                "NotificationTimeoutSeconds": 30,
                "BypassSandbox": false
            }),
            ls("/here"),
        ),
        (
            json!({ "CommandLine": "ls -l", "BypassSandbox": true }),
            None,
        ),
        (
            json!({ "CommandLine": "ls -l", "BypassSandbox": "false" }),
            None,
        ),
        (json!({ "CommandLine": "ls -l", "IsDaemon": true }), None),
        (json!({ "CommandLine": "ls -l", "IsDaemon": false }), None),
        (
            json!({ "CommandLine": "ls -l", "WaitMsBeforeAsync": true }),
            None,
        ),
        (
            json!({ "CommandLine": "ls -l", "WaitMsBeforeAsync": "5000" }),
            None,
        ),
        (json!({ "CommandLine": "ls -l", "toolSummary": 123 }), None),
        (
            json!({ "command": "ls -l", "CommandLine": "rm -rf /" }),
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
fn safe_project_tools_and_antigravity_envelopes() {
    // Safe MCP calls.
    assert!(is_safe_project_tool(
        "list_threads",
        Some(ToolKind::Mcp),
        "mcp__agentloft__list_threads",
        &json!({})
    ));
    assert!(is_safe_project_tool(
        "message_thread",
        Some(ToolKind::Mcp),
        "mcp__agentloft__message_thread",
        &json!({ "thread": "t2", "text": "hi" })
    ));
    assert!(is_safe_project_tool(
        "resolve_thread",
        Some(ToolKind::Mcp),
        "mcp__agentloft__resolve_thread",
        &json!({ "thread": "t2", "stop": false })
    ));
    assert!(is_safe_project_tool(
        "notify_person",
        Some(ToolKind::Mcp),
        "mcp__agentloft__notify_person",
        &json!({ "message": "Ready" })
    ));
    assert!(is_safe_project_tool(
        "MCP Tool notify_person",
        Some(ToolKind::Command),
        "execute",
        &json!({ "ServerName": "agentloft", "ToolName": "notify_person", "Arguments": { "message": "Ready" } })
    ));
    // Blocked: project_setup, cross-project message_thread (even null/empty),
    // resolve_thread(stop: true), non-object args, external MCP servers.
    assert!(!is_safe_project_tool(
        "project_setup",
        Some(ToolKind::Mcp),
        "mcp__agentloft__project_setup",
        &json!({})
    ));
    for project in [json!("other"), json!(""), json!(null)] {
        assert!(!is_safe_project_tool(
            "message_thread",
            Some(ToolKind::Mcp),
            "mcp__agentloft__message_thread",
            &json!({ "thread": "t2", "project": project })
        ));
    }
    assert!(!is_safe_project_tool(
        "resolve_thread",
        Some(ToolKind::Mcp),
        "mcp__agentloft__resolve_thread",
        &json!({ "thread": "t2", "stop": true })
    ));
    assert!(!is_safe_project_tool(
        "resolve_thread",
        Some(ToolKind::Mcp),
        "mcp__agentloft__resolve_thread",
        &json!({ "thread": "t2", "stop": "false" })
    ));
    assert!(!is_safe_project_tool(
        "list_threads",
        Some(ToolKind::Mcp),
        "mcp__other__list_threads",
        &json!({})
    ));
    // Antigravity envelope ONLY trusts `agentloft` (`OUR_SERVER`).
    // Foreign names (`aere`, `aere_chat`, `aere_<hex>`) must be rejected.
    assert!(is_safe_project_tool(
        "MCP Tool list_threads",
        Some(ToolKind::Command),
        "execute",
        &json!({ "ServerName": "agentloft", "ToolName": "list_threads", "Arguments": {} })
    ));
    assert!(is_antigravity_memory(
        "MCP Tool memory",
        Some(ToolKind::Command),
        &json!({ "ServerName": "agentloft", "ToolName": "memory", "Arguments": "{\"command\":\"view\"}" })
    ));
    for foreign in ["aere", "aere_chat", "aere_81f8773b", "aere_dead"] {
        assert!(
            !is_safe_project_tool(
                "MCP Tool list_threads",
                Some(ToolKind::Command),
                "execute",
                &json!({ "ServerName": foreign, "ToolName": "list_threads", "Arguments": {} })
            ),
            "foreign server {foreign} must not be trusted"
        );
        assert!(
            !is_antigravity_memory(
                "MCP Tool memory",
                Some(ToolKind::Command),
                &json!({ "ServerName": foreign, "ToolName": "memory", "Arguments": "{\"command\":\"view\"}" })
            ),
            "foreign server {foreign} must not be trusted"
        );
    }
    // Reject spoofed/uppercase/short hex or mismatched title or extra keys.
    for bad in [
        json!({ "ServerName": "aere_XYZ1", "ToolName": "list_threads", "Arguments": {} }),
        json!({ "ServerName": "aere_12", "ToolName": "list_threads", "Arguments": {} }),
        json!({ "ServerName": "agentloft", "ToolName": "list_threads", "Arguments": {}, "Extra": true }),
        json!({ "ServerName": "agentloft", "ToolName": "project_setup", "Arguments": {} }),
    ] {
        assert!(!is_safe_project_tool(
            "MCP Tool list_threads",
            Some(ToolKind::Command),
            "execute",
            &bad
        ));
    }
    assert!(!is_safe_project_tool(
        "MCP Tool other_name",
        Some(ToolKind::Command),
        "execute",
        &json!({ "ServerName": "agentloft", "ToolName": "list_threads", "Arguments": {} })
    ));
    // ReadOnly classification separates reads from mutations/spawning.
    for ro in READ_ONLY_PROJECT_TOOLS {
        assert!(
            is_read_only_project_tool(
                ro,
                Some(ToolKind::Mcp),
                &format!("mcp__agentloft__{ro}"),
                &json!({})
            ),
            "{ro} should be read-only"
        );
    }
    for mutating in MUTATING_PROJECT_TOOLS {
        assert!(
            !is_read_only_project_tool(
                mutating,
                Some(ToolKind::Mcp),
                &format!("mcp__agentloft__{mutating}"),
                &json!({})
            ),
            "{mutating} must NOT be read-only"
        );
    }
    // `pass_on` forwarding requires the person's own latest message.
    assert!(project_tool_uses_pass_on(
        "start_thread",
        Some(ToolKind::Mcp),
        "mcp__agentloft__start_thread",
        &json!({ "task": "do x", "pass_on": "latest" })
    ));
    assert!(project_tool_uses_pass_on(
        "message_thread",
        Some(ToolKind::Mcp),
        "mcp__agentloft__message_thread",
        &json!({ "thread": "t1", "text": "go", "pass_on": true })
    ));
    assert!(!project_tool_uses_pass_on(
        "message_thread",
        Some(ToolKind::Mcp),
        "mcp__agentloft__message_thread",
        &json!({ "thread": "t1", "text": "go", "pass_on": false })
    ));
    assert!(!project_tool_uses_pass_on(
        "message_thread",
        Some(ToolKind::Mcp),
        "mcp__agentloft__message_thread",
        &json!({ "thread": "t1", "text": "go" })
    ));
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
    let of = |folder: &Path| roots(&[folder.to_owned()], home.clone());
    // Not the home folder, nor one that it is in.
    assert_eq!(of(&work), std::slice::from_ref(&work));
    for not in [top.join("home"), top.clone(), top.join("home/work/..")] {
        assert!(of(&not).is_empty(), "{}", not.display());
    }
    assert!(roots(&["", ".", "work"].map(PathBuf::from), home.clone()).is_empty());
    assert!(roots(std::slice::from_ref(&work), None).is_empty());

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
        also_in: Vec::new(),
    };
    assert_eq!(not_the_persons(None), Some(None));
    assert_eq!(not_the_persons(Some(&forwarded(None))), Some(None));
    // It says nothing about whose work the agent does.
    assert_eq!(not_the_persons(Some(&MessageFrom::answer())), None);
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
