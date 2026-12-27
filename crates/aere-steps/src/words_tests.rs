use crate::{Kind, Step, words};
use serde_json::{Value, json};

fn said(kind: Kind, tool: &str, title: &str, input: Value) -> String {
    let words = words(Step {
        kind,
        tool,
        title,
        input: &input,
    });
    let parts = [&*words.verb, words.link, &words.rest];
    let mut said: String = (parts.into_iter().filter(|part| !part.is_empty()))
        .collect::<Vec<_>>()
        .join(" ");
    if words.is_vague {
        said.push('?');
    }
    said
}

fn shell(line: &str) -> String {
    said(Kind::Command, "Shell", line, json!({ "command": line }))
}

#[test]
fn a_step_of_every_kind_and_agent() {
    let none = || json!({});
    for (kind, tool, title, input, expected) in [
        // Claude Code.
        (
            Kind::Command,
            "Bash",
            "git status",
            json!({ "command": "git status", "description": "Show working tree status" }),
            "Showing working tree status",
        ),
        (
            Kind::Read,
            "Read",
            "/a/b/File.swift",
            json!({ "file_path": "/a/b/File.swift" }),
            "Reading File.swift",
        ),
        (
            Kind::Read,
            "LS",
            "/a/b",
            json!({ "path": "/a/b" }),
            "Listing files",
        ),
        (
            Kind::Change,
            "Write",
            "/a/notes.md",
            json!({ "file_path": "/a/notes.md" }),
            "Writing notes.md",
        ),
        (
            Kind::Change,
            "Edit",
            "/a/notes.md",
            json!({ "file_path": "/a/notes.md" }),
            "Editing notes.md",
        ),
        (
            Kind::Search,
            "Grep",
            "TODO",
            json!({ "pattern": "TODO" }),
            "Searching for “TODO”",
        ),
        (
            Kind::Search,
            "WebSearch",
            "ink trails",
            json!({ "query": "ink trails" }),
            "Searching the web for “ink trails”",
        ),
        (
            Kind::Page,
            "WebFetch",
            "https://learn.chatgpt.com/docs",
            json!({ "url": "https://learn.chatgpt.com/docs" }),
            "Reading learn.chatgpt.com/docs",
        ),
        (
            Kind::Helper,
            "Task",
            "Check the tests",
            json!({ "description": "Check the tests" }),
            "A helper is checking the tests",
        ),
        (
            Kind::Helper,
            "Task",
            "Second opinion",
            none(),
            "A helper: Second opinion",
        ),
        (
            Kind::Todo,
            "TodoWrite",
            "TodoWrite",
            none(),
            "Updating its to-do list",
        ),
        (
            Kind::Mcp,
            "mcp__linear__list_issues",
            "mcp__linear__list_issues",
            none(),
            "Using list issues",
        ),
        // Codex.
        (
            Kind::Change,
            "Edit",
            "src/a.rs +2 more",
            json!({ "file_path": "src/a.rs", "paths": ["src/a.rs", "b", "c"] }),
            "Editing 3 files",
        ),
        (
            Kind::Read,
            "ViewImage",
            "/tmp/shot.png",
            json!({ "file_path": "/tmp/shot.png" }),
            "Reading shot.png",
        ),
        (
            Kind::Search,
            "WebSearch",
            "",
            json!({ "query": "" }),
            "Searching the web?",
        ),
        (
            Kind::Other,
            "Wait for agents",
            "one, two",
            none(),
            "Waiting for agents",
        ),
        // OpenCode and Antigravity.
        (
            Kind::Other,
            "Websearch",
            "Websearch",
            json!({ "query": "ink trails" }),
            "Searching the web for “ink trails”",
        ),
        (
            Kind::Other,
            "Webfetch",
            "Webfetch",
            json!({ "url": "https://aere.app/a" }),
            "Reading aere.app/a",
        ),
        (
            Kind::Other,
            "Execute",
            "Execute",
            none(),
            "Running a script?",
        ),
        (
            Kind::Other,
            "Execute",
            "Execute",
            json!({ "code": "return await tools.linear.list_issues({})" }),
            "Using linear: list issues",
        ),
        (
            Kind::Other,
            "Execute",
            "Execute",
            json!({ "code": "tools.a.b(); tools.a.c()" }),
            "Running a script",
        ),
        (
            Kind::Other,
            "Execute",
            "Execute",
            json!({ "code": "mytools.a.b(1 + 1)" }),
            "Running a script",
        ),
        (
            Kind::Other,
            "Generate image",
            "a cat",
            none(),
            "Generating image",
        ),
        (Kind::Other, "Frobnicate", "x", none(), "Using Frobnicate"),
        // Agentloft's own.
        (
            Kind::Mcp,
            "mcp__agentloft__browser_click",
            "",
            none(),
            "Using the browser",
        ),
        (
            Kind::Mcp,
            "mcp__agentloft__device_tap",
            "",
            none(),
            "Using a device",
        ),
        (
            Kind::Mcp,
            "mcp__agentloft__wait_for_threads",
            "",
            none(),
            "Waiting for threads",
        ),
        (
            Kind::Mcp,
            "mcp__agentloft__spawn_thread",
            "",
            none(),
            "Starting thread",
        ),
        // Nothing to go by.
        (
            Kind::Command,
            "Shell",
            "Shell",
            none(),
            "Running a command?",
        ),
        (Kind::Read, "Read", "Read", none(), "Reading a file?"),
        (Kind::Change, "Edit", "", none(), "Editing files?"),
        (Kind::Search, "Search", "", none(), "Searching files?"),
        (Kind::Page, "WebFetch", "", none(), "Reading a web page?"),
        (Kind::Other, "Other", "", none(), "Using a tool?"),
        (Kind::Mcp, "", "", none(), "Using a tool?"),
        (Kind::Helper, "Agent", "", none(), "A helper is at work"),
        (
            Kind::Command,
            "Shell",
            "",
            json!([1, 2]),
            "Running a command?",
        ),
    ] {
        assert_eq!(said(kind, tool, title, input), expected, "{tool}: {title}");
    }
}

#[test]
fn a_command_is_said_in_plain_words() {
    for (line, expected) in [
        ("ls -la ~/Desktop", "Listing files"),
        (
            "cd /a/b && FOO=1 sudo git -C /a status",
            "Checking the changes",
        ),
        (
            "/bin/zsh -lc 'rg -t swift \"let x\" src | head -n 20'",
            "Searching for “let x”",
        ),
        ("bash -c \"cargo test -p a\"", "Running the tests"),
        ("cat > 'my notes.md' << 'EOF'", "Writing my notes.md"),
        ("cat src/main.rs", "Reading main.rs"),
        ("rm -rf /a/build", "Deleting build"),
        (
            "curl -H 'Authorization: Bearer abc' https://api.aere.app/v1?key=1",
            "Downloading from api.aere.app",
        ),
        ("python3 tools/run.py --all", "Running run.py"),
        ("python3 -c 'print(1.5)'", "Running a script"),
        ("sed -n 1,20p src/a.rs", "Reading a.rs"),
        ("sed s/token=abc/x/", "Reading text"),
        ("tar -xzf a.tar.gz", "Unpacking files"),
        ("git frobnicate secret", "Using git"),
        ("frobnicate --key abc", "Running a command"),
        ("export A=1; B=2", "Running a command"),
        // Cut inside a quote.
        ("grep 'half a", "Searching for “half a”"),
    ] {
        assert_eq!(shell(line), expected, "{line}");
    }
}

#[test]
fn an_agents_own_sentence_goes_on() {
    for (own, expected) in [
        (
            "List files, show the name and fetch it",
            "Listing files, showing the name and fetching it",
        ),
        (
            "Check disk usage and open ports",
            "Checking disk usage and open ports",
        ),
        ("Fetches the page", "Fetching the page"),
        ("Copies it", "Copying it"),
        ("type check", "Type check"),
        (
            "Fetch https://a.b/c?token=abc, then read it",
            "Fetching a.b/c, then reading it",
        ),
    ] {
        let input = json!({ "description": own, "command": "x" });
        assert_eq!(said(Kind::Command, "Bash", "x", input), expected);
    }
}

#[test]
fn no_key_in_an_address() {
    for (address, expected) in [
        ("https://www.aere.app/", "aere.app"),
        (
            "https://me:secret@aere.app:8080/a/b?key=1#x",
            "aere.app/a/b",
        ),
        (
            "https://aere.app/s/4f9a8b7c6d5e4f3a2b1c0d9e/x",
            "aere.app/s/…",
        ),
        ("https://aere.app?key=1", "aere.app"),
    ] {
        let input = json!({ "url": address });
        assert_eq!(
            said(Kind::Page, "WebFetch", address, input),
            format!("Reading {expected}")
        );
    }
    let input = json!({ "query": "what is https://a.b/c?key=1" });
    assert_eq!(
        said(Kind::Search, "WebSearch", "", input),
        "Searching the web for “what is a.b/c”"
    );
}

#[test]
fn whatever_an_agent_sends_is_short_and_on_one_line() {
    let long = "é\n\u{202e}".repeat(3_000_000);
    let input = |key: &str| json!({ key: long });
    for (kind, key) in [
        (Kind::Command, "command"),
        (Kind::Command, "description"),
        (Kind::Read, "file_path"),
        (Kind::Search, "pattern"),
        (Kind::Page, "url"),
        (Kind::Helper, "description"),
        (Kind::Other, "code"),
    ] {
        for tool in [long.as_str(), "Execute"] {
            let said = said(kind, tool, &long, input(key));
            assert!(said.chars().count() < 200, "{kind:?}");
            assert!(!said.contains(['\n', '\u{202e}']), "{kind:?}");
        }
    }
}
