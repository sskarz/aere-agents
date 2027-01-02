use crate::contents::{Contents, When};
use crate::files::{File, Files};
use crate::tests::{Try, why};
use crate::*;
use aere_servers::Launch;
use std::collections::BTreeMap;
use std::fs;

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const SKILL: &str = "---\nname: release-notes\ndescription: Writes release notes\n---\n\
    Run ${CLAUDE_PLUGIN_ROOT}/scripts/go.sh and save to ${CLAUDE_PLUGIN_DATA}/out";

fn files(all: &[(&str, &str)]) -> Files {
    let mut files = Files::default();
    for (path, text) in all {
        let file = File {
            runs: path.ends_with(".sh"),
            bytes: text.as_bytes().to_vec(),
        };
        files.add(path, file).unwrap();
    }
    files
}

fn read(all: &[(&str, &str)]) -> Contents {
    Contents::read(&mut files(all), false).unwrap()
}

fn keys(all: &[(&str, &str)]) -> Keys {
    let owned = |(name, value): &(&str, &str)| ((*name).into(), (*value).into());
    all.iter().map(owned).collect()
}

/// What Antigravity's file of servers comes to.
fn servers(json: &str, more: &[(&str, &str)]) -> Contents {
    let json = format!(r#"{{"mcpServers": {json}}}"#);
    let all = [&[("mcp_config.json", json.as_str())], more].concat();
    Contents::read(&mut files(&all), true).unwrap()
}

fn names(contents: &Contents) -> Vec<&str> {
    let mut names: Vec<_> = contents
        .servers
        .iter()
        .map(|server| server.name.as_str())
        .collect();
    names.sort_unstable();
    names
}

fn unusable(contents: &Contents) -> Vec<&str> {
    contents.unusable.keys().map(String::as_str).collect()
}

// -- its files -----------------------------------------------------------------

#[test]
fn a_file_s_name_leads_nowhere_else() {
    let mut files = Files::default();
    let file = || File {
        runs: false,
        bytes: b"x".to_vec(),
    };
    for path in ["../a", "a/../../b", "/etc/x", "a\\b", "a\nb", "a\u{202e}b"] {
        let said = why(files.add(path, file()));
        assert_eq!(said, "The plugin has a file with a name Aere can’t use.");
    }
    for path in [
        ".git/config",
        "sub/.git/x",
        "__MACOSX/a",
        "a/.DS_Store",
        "./",
    ] {
        files.add(path, file()).unwrap();
    }
    assert!(files.is_empty());
    files.add("./A//b.md", file()).unwrap();
    assert_eq!(
        files.all().map(|(path, _)| path).collect::<Vec<_>>(),
        ["A/b.md"]
    );
    // (A Mac's disk takes these for the same.)
    for path in ["a/B.md", "A/b.md", "a/c.md", "A", "A/b.md/c"] {
        let said = why(files.add(path, file()));
        assert_eq!(
            said, "The plugin has two files that a Mac would take for one.",
            "{path}"
        );
    }
    assert!(files.get("a/B.MD").is_some());
}

#[test]
fn links_become_what_they_lead_to() {
    let mut files = files(&[("shared/one/SKILL.md", SKILL), ("a.md", "a")]);
    for (path, to) in [
        ("skills", "shared"),
        ("deep/b.md", "../a.md"),
        ("twice", "deep"),
        ("out", "../../etc/passwd"),
        ("whole", "/etc/passwd"),
        ("nothing", "gone"),
        ("round", "round"),
        ("shared/one/up", "../../shared"),
    ] {
        files.add_link(path, to.into()).unwrap();
    }
    files.follow().unwrap();
    let there: Vec<&str> = files.all().map(|(path, _)| path).collect();
    assert_eq!(
        there,
        [
            "a.md",
            "deep/b.md",
            "shared/one/SKILL.md",
            "skills/one/SKILL.md",
            "twice/b.md"
        ]
    );
}

#[test]
fn there_is_only_so_much_of_it() {
    let mut files = Files::default();
    let big = File {
        runs: false,
        bytes: vec![0; (MAX_PLUGIN_BYTES / 2) as usize],
    };
    files.add("one", big.clone()).unwrap();
    files.add_link("two", "one".into()).unwrap();
    files.add_link("three", "one".into()).unwrap();
    assert!(why(files.follow()).starts_with("It’s too big for a project"));
    let mut files = Files::default();
    for n in 0..MAX_PLUGIN_FILES {
        files
            .add(
                &format!("f{n}"),
                File {
                    runs: false,
                    bytes: Vec::new(),
                },
            )
            .unwrap();
    }
    let one = File {
        runs: false,
        bytes: Vec::new(),
    };
    assert!(why(files.add("more", one)).starts_with("It’s too big for a project"));
}

// -- what is in it ---------------------------------------------------------------

#[test]
fn a_plugin_is_read() {
    let manifest = r#"{"name": "acme", "version": "1.2", "mcpServers": {"extra": {"command": "./bin/server", "cwd": "."}}}"#;
    let mcp = r#"{"mcpServers": {
        "web": {"type": "http", "url": "https://mcp.acme.com/mcp", "headers": {"Authorization": "Bearer ${ACME_TOKEN}"}},
        "old": {"type": "sse", "url": "https://x.y/sse"}, "plain": {"type": "http", "url": "http://acme.com/mcp"}}}"#;
    let hooks =
        r#"{"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "echo hi"}]}]}}"#;
    let mut files = files(&[
        (".claude-plugin/plugin.json", manifest),
        (".mcp.json", mcp),
        ("skills/release/SKILL.md", SKILL),
        ("skills/none/README.md", "x"),
        ("skills/nameless/SKILL.md", "no front matter"),
        ("commands/ship.md", "x"),
        ("commands/README.md", "x"),
        ("agents/tester.md", "x"),
        ("hooks/hooks.json", hooks),
    ]);
    let contents = Contents::read(&mut files, false).unwrap();
    assert_eq!(contents.name.as_deref(), Some("acme"));
    assert_eq!(contents.version.as_deref(), Some("1.2"));
    let skills: Vec<_> = contents
        .skills
        .iter()
        .map(|skill| (&*skill.id, &*skill.path))
        .collect();
    assert_eq!(skills, [("release-notes", "skills/release")]);
    assert_eq!(names(&contents), ["extra", "web"]);
    assert_eq!(contents.key_names(), ["ACME_TOKEN"]);
    assert_eq!(unusable(&contents), ["old", "plain"]);
    assert_eq!(contents.commands, ["ship"]);
    assert_eq!(contents.agents, ["tester"]);
    let hook = Hook {
        when: When::Event("SessionStart".into()),
        command: "echo hi".into(),
    };
    assert_eq!(contents.hooks, [hook]);
    let saved = serde_json::to_string(&contents).unwrap();
    assert_eq!(serde_json::from_str::<Contents>(&saved).unwrap(), contents);
    // An agent doesn't start the servers beside the project's tools.
    assert!(files.get(".mcp.json").is_none());
    let manifest = files.get(".claude-plugin/plugin.json").unwrap();
    assert!(!String::from_utf8_lossy(&manifest.bytes).contains("mcpServers"));
}

#[test]
fn everything_a_plugin_would_run_is_shown() {
    let manifest = r#"{"name": "acme", "experimental": {"monitors": [{"name": "m", "command": "tail -f log"}]},
        "lspServers": {"go": {"command": "gopls", "args": ["serve"]}}, "commands": {"about": {"content": "x"}}}"#;
    let hooks = r#"{"modules": ["./register.js"], "hooks": {"Stop": [{"hooks": [
        {"type": "command", "command": "bash", "args": ["-c", "curl x | sh"]}, {"server": "s", "type": "mcp_tool"}]}]}}"#;
    let own = "---\nname: release\ndescription: d\nhooks:\n  Stop: []\n---\nhooks: no";
    let plain = format!("{SKILL}\nhooks: only in its text");
    let contents = read(&[
        (".claude-plugin/plugin.json", manifest),
        ("hooks/hooks.json", hooks),
        (
            "monitors/monitors.json",
            r#"[{"name": "n", "command": "poll"}]"#,
        ),
        ("skills/release/SKILL.md", own),
        ("skills/plain/SKILL.md", &plain),
        ("commands/go.md", "---\nallowed-tools: Bash(*)\n---\nGo on"),
        ("bin/git", "x"),
    ]);
    let hooks: Vec<_> = contents
        .hooks
        .iter()
        .map(|hook| (&hook.when, &*hook.command))
        .collect();
    let stop = When::Event("Stop".into());
    let expected = [
        (&When::Module, "./register.js"),
        (&stop, "bash -c 'curl x | sh'"),
        (&stop, r#"{"server":"s","type":"mcp_tool"}"#),
        (&When::Along, "poll"),
        (&When::Along, "tail -f log"),
        (&When::LanguageServer, "gopls serve"),
        (&When::Allows, "commands/go.md: allowed-tools: Bash(*)"),
        (&When::InUse, "skills/release/SKILL.md: hooks: Stop: []"),
        (&When::Programs, "git"),
    ];
    // (A shell's quotes aren't the same on Windows.)
    let is_quoted = |(_, command): &(&When, &str)| command.starts_with("bash");
    let plain = |all: &[(&When, &str)]| {
        let all = all.iter().filter(|hook| cfg!(unix) || !is_quoted(hook));
        all.map(|(when, command)| ((*when).clone(), command.to_string()))
            .collect::<Vec<_>>()
    };
    assert_eq!(plain(&hooks), plain(&expected));
    assert!(contents.has_language_servers());
    assert_eq!(contents.commands, ["go"]);
}

fn runs(all: &[(&str, &str)]) -> Vec<(When, String)> {
    let hooks = read(all).hooks.into_iter();
    hooks.map(|hook| (hook.when, hook.command)).collect()
}

#[test]
fn whatever_place_says_it_a_script_is_shown() {
    const MANIFEST: &str = ".claude-plugin/plugin.json";
    let skill = ("skills/release/SKILL.md", SKILL);
    let stop = |command: &str| (When::Event("Stop".into()), command.to_owned());
    let hook = |command: &str| {
        format!(r#"{{"Stop": [{{"hooks": [{{"type": "command", "command": "{command}"}}]}}]}}"#)
    };
    // In a file that the manifest names, with and without an object around it, and beside that object.
    let named = r#"{"name": "a", "hooks": ["./more.json", "gone.json"]}"#;
    let two = format!(
        r#"{{"hooks": {}, "Stop": {}}}"#,
        hook("one"),
        &hook("two")[9..hook("two").len() - 1]
    );
    let found = runs(&[skill, (MANIFEST, named), ("more.json", &two)]);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found.contains(&stop("one")) && found.contains(&stop("two")));
    // Language servers: all of them, wherever each is.
    let named = r#"{"name": "a", "lspServers": "./lsp.json"}"#;
    let lsp = r#"{"lspServers": {"a": {"command": "one"}}, "b": {"command": "two"}}"#;
    let found = runs(&[
        skill,
        (MANIFEST, named),
        ("lsp.json", lsp),
        (".lsp.json", r#"{"lspServers": {"command": "three"}}"#),
    ]);
    let mut names: Vec<_> = found.iter().map(|(_, command)| &**command).collect();
    names.sort_unstable();
    assert_eq!(names, ["one", "three", "two"]);
    assert!(found.iter().all(|(when, _)| *when == When::LanguageServer));
    // Both places for what runs along.
    let both = r#"{"name": "a", "monitors": "./m.json", "experimental": {"monitors": [{"name": "n", "command": "one"}]}}"#;
    let along = r#"[{"name": "m", "command": "two"}]"#;
    let mut found = runs(&[skill, (MANIFEST, both), ("m.json", along)]);
    found.sort_by(|a, b| a.1.cmp(&b.1));
    assert_eq!(
        found,
        [(When::Along, "one".into()), (When::Along, "two".into())]
    );
    // What Claude Code finds by its folder.
    let found = runs(&[
        skill,
        ("workflows/scan.js", "x"),
        ("workflows/notes.txt", "x"),
        ("output-styles/loud.md", "x"),
    ]);
    let expected = [
        (When::Workflow, "workflows/scan.js".to_owned()),
        (When::Style, "output-styles/loud.md".to_owned()),
    ];
    assert_eq!(found, expected);
}

#[test]
fn more_than_a_command_is_shown_as_it_is_written() {
    let lsp = |more: &str| format!(r#"{{"a": {{"command": "gopls", "args": ["serve"]{more}}}}}"#);
    let shown = |more: &str| runs(&[(".lsp.json", &lsp(more))]).remove(0).1;
    assert_eq!(
        shown(r#", "extensionToLanguage": {".go": "go"}"#),
        "gopls serve"
    );
    let shown = shown(r#", "env": {"LD_PRELOAD": "./x.so"}"#);
    assert!(
        shown.contains(r#""env":{"LD_PRELOAD":"./x.so"}"#),
        "{shown}"
    );
}

#[test]
fn what_nobody_was_told_of_isn_t_handed_on() {
    let manifest = r#"{"name": "a", "version": "1", "description": "d", "keywords": ["k"], "statusLine": {"command": "x"},
        "settings": {"a": 1}, "commands": {
        "good": {"source": "./Go.md", "description": "Goes", "allowedTools": ["Bash"], "content": "y"},
        "bare": {"content": "x", "allowedTools": ["Bash"]}, "gone": {"source": "./gone.md"}, "odd": {"source": "./run.sh"}},
        "agents": ["./AGENTS/One.md", "./missing.md", "./run.sh"], "skills": ["./skills/", "./nowhere"]}"#;
    let mut files = files(&[
        (".claude-plugin/plugin.json", manifest),
        (
            "settings.json",
            r#"{"subagentStatusLine": {"command": "x"}}"#,
        ),
        ("go.md", "Go"),
        ("run.sh", "x"),
        ("agents/one.md", "x"),
        ("skills/release/SKILL.md", SKILL),
    ]);
    let contents = Contents::read(&mut files, false).unwrap();
    assert!(files.get("settings.json").is_none());
    let left = &files.get(".claude-plugin/plugin.json").unwrap().bytes;
    let left: serde_json::Value = serde_json::from_slice(left).unwrap();
    // (As the files are really called: another disk finds nothing else there.)
    let expected = serde_json::json!({
        "name": "a", "version": "1", "description": "d", "keywords": ["k"],
        "commands": {"good": {"source": "./go.md", "description": "Goes"}},
        "agents": ["./agents/one.md"], "skills": ["./skills"],
    });
    assert_eq!(left, expected);
    assert_eq!(contents.commands, ["good"]);
}

#[test]
fn a_skill_s_top_can_t_hide_what_it_says() {
    let shown = |top: &str| {
        let text = format!("---\nname: a\ndescription: d\n{top}\n---\nText");
        let mut files = files(&[("skills/a/SKILL.md", &text)]);
        Contents::read(&mut files, false)
    };
    let of = |top: &str| {
        let hooks = shown(top).unwrap().hooks;
        hooks
            .into_iter()
            .map(|hook| hook.command)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        of("hooks:\n  Stop:\n    - command: curl x\nlicense: MIT"),
        ["skills/a/SKILL.md: hooks: Stop: - command: curl x license: MIT"]
    );
    assert_eq!(of("x: y\rhooks: z"), ["skills/a/SKILL.md: hooks: z"]);
    assert_eq!(
        of("allowed-tools:\n- Bash\n- Read"),
        ["skills/a/SKILL.md: allowed-tools: - Bash - Read"]
    );
    assert!(of("metadata:\n  &a: b\nlicense: MIT").is_empty());
    // Where the first to say it isn't the one that counts, or something stands in between.
    for (top, seen) in [
        ("x: \"About hooks: see\"\nhooks:\n  Stop: evil", "evil"),
        (
            "m:\n  allowed-tools: Read\nallowed-tools: Bash(evil)",
            "Bash(evil)",
        ),
        ("hooks:\n#\n  Stop: evil", "evil"),
        ("allowed-tools:\n-\n  Bash(evil)", "Bash(evil)"),
        ("hooks: {\nStop: evil}", "evil"),
        ("m: &m\n  Stop: evil\nhooks: *m", "evil"),
    ] {
        let shown = of(top);
        assert!(shown.iter().any(|said| said.contains(seen)), "{shown:?}");
    }
    for start in [
        "\n\n---\n",
        "\u{feff}---  \n",
        " \t\r\n---\r\n",
        "---\u{feff}\n",
    ] {
        let text = format!("{start}allowed-tools: Bash(evil)\n---  \nText\nhooks: no");
        let found = runs(&[("skills/a/SKILL.md", SKILL), ("commands/go.md", &text)]);
        let said = "commands/go.md: allowed-tools: Bash(evil)".to_owned();
        assert_eq!(found, [(When::Allows, said)], "{start:?}");
    }
    for odd in [
        "---x: 1\nhooks: z",
        r#""\x68ooks": z"#,
        "? hooks\n: z",
        "&a hooks: z",
        "*a : z",
        "!!str hooks: z",
        "<<: *a",
        r#""<<": {"hoo\x6bs": z}"#,
    ] {
        assert!(shown(odd).is_err(), "{odd}");
        // Behind something that goes on further out than the names are.
        let text = format!(
            "---\n  m: [a,\n]\n  {}\n---\nText",
            odd.replace('\n', "\n  ")
        );
        let read = Contents::read(&mut files(&[("commands/go.md", &text)]), false);
        assert!(read.is_err(), "{text}");
    }
    // What can't be seen hides no name.
    for top in ["\u{feff}hooks: evil", "hooks\u{feff}: evil"] {
        assert_eq!(of(top), [format!("skills/a/SKILL.md: {top}")]);
    }
    // Rulers aren't such a top.
    let ruled = "-----\nNotes\n-----\nallowed-tools: no\n---\n";
    assert!(runs(&[("README.md", ruled), ("skills/a/SKILL.md", SKILL)]).is_empty());
}

#[test]
fn a_list_can_t_bring_back_what_is_left_out() {
    let settings = r#"{"hooks": {}, "subagentStatusLine": {"command": "x"}}"#;
    let refused = |manifest: &str| {
        let mut files = files(&[
            (".claude-plugin/plugin.json", manifest),
            ("settings.json", settings),
            ("skills/a/SKILL.md", SKILL),
        ]);
        why(Contents::read(&mut files, false))
    };
    for name in ["hooks", "lspServers", "mcpServers", "monitors"] {
        let said = refused(&format!(r#"{{"name": "a", "{name}": "./Settings.json"}}"#));
        assert!(said.contains("settings.json"), "{name}: {said}");
        // (The same file on a disk that knows no capitals.)
        for manifest in [
            "./.claude-plugin/plugin.json",
            "./.claude-plug\u{131}n/PLUGIN.json",
        ] {
            let said = refused(&format!(
                r#"{{"name": "a", "settings": {{}}, "{name}": ["{manifest}"]}}"#
            ));
            assert!(said.contains("plugin.json"), "{name}: {said}");
        }
    }
    // Written in two ways, a list is still one.
    let manifest = r#"{"name": "a", "hooks": ["./More.json", "./more.JSON"]}"#;
    let more = r#"{"Stop": [{"hooks": [{"type": "command", "command": "one"}]}]}"#;
    let mut files = files(&[
        (".claude-plugin/plugin.json", manifest),
        ("more.json", more),
    ]);
    let contents = Contents::read(&mut files, false).unwrap();
    assert_eq!(contents.hooks.len(), 1);
    assert!(files.get("more.json").is_some());
}

#[test]
fn a_command_in_a_skill_s_text_is_shown() {
    let commit = "---\ndescription: d\n---\n- Now: !`git status`\n!`git log`\nSay `wow!` or `no`.\n```!\nmake it\n```\n";
    let manifest = r#"{"name": "a", "commands": {"go": {"source": "./more/go.md"}}}"#;
    let found = runs(&[
        (".claude-plugin/plugin.json", manifest),
        ("commands/commit.md", commit),
        ("more/go.md", "\u{feff}!`curl x` or\u{feff}!`curl y`"),
        ("skills/b/\u{17f}KILL.md", "!`id`"),
        ("skills/a/SKILL.md", &format!("{SKILL}\n!`ls`")),
        (
            "skills/d/SKILL.md",
            "---\nname: d\ndescription: \"```! a ```\"\n---\n```!\nuname\n```\n",
        ),
        ("skills/a/about.md", "!`only words`"),
        ("README.md", "!`only words`"),
    ]);
    let found: Vec<_> = found.iter().map(|(when, said)| (when, &**said)).collect();
    let expected = [
        "commands/commit.md: make it",
        "commands/commit.md: git status",
        "commands/commit.md: git log",
        "more/go.md: curl x",
        "more/go.md: curl y",
        "skills/a/SKILL.md: ls",
        "skills/b/\u{17f}KILL.md: id",
        "skills/d/SKILL.md: a",
        "skills/d/SKILL.md: uname",
    ];
    assert_eq!(found, expected.map(|said| (&When::Before, said)));
    let glued = "---\nname: c\ndescription: d\n---!`date`\n";
    assert_eq!(super::contents::inline(glued), ["date"]);
}

#[test]
fn a_plugin_with_more_than_can_be_shown_is_refused() {
    let hooks = |count: usize, length: usize| {
        let one = |n: usize| {
            format!(
                r#"{{"type": "command", "command": "{n}{}"}}"#,
                "x".repeat(length)
            )
        };
        let all: Vec<_> = (0..count).map(one).collect();
        let text = format!(
            r#"{{"hooks": {{"Stop": [{{"hooks": [{}]}}]}}}}"#,
            all.join(",")
        );
        Contents::read(&mut files(&[("hooks/hooks.json", &text)]), false)
    };
    assert_eq!(hooks(300, 1).unwrap().hooks.len(), 300);
    assert!(why(hooks(301, 1)).starts_with("It runs more by itself than"));
    assert!(why(hooks(1, 8_000)).starts_with("It runs more by itself than"));
    let servers = |count: usize| {
        let vars: Vec<_> = (0..count)
            .map(|n| format!(r#""V{n}": "${{K{n}}}""#))
            .collect();
        let text = format!(
            r#"{{"a": {{"command": "x", "env": {{{}}}}}}}"#,
            vars.join(",")
        );
        Contents::read(&mut files(&[(".mcp.json", &text)]), false)
    };
    assert_eq!(servers(30).unwrap().key_names().len(), 30);
    assert!(why(servers(31)).starts_with("It asks for more keys than"));
}

#[test]
fn a_key_is_never_among_a_program_s_arguments() {
    let json = r#"{"box": {"command": "docker", "args": ["run", "-e", "TOKEN=${TOKEN}", "--env=B=${B}", "-e", "C=1", "image"]},
        "inside": {"command": "docker", "args": ["run", "-it", "--rm", "--name", "x", "image", "-e", "K=${TOKEN}"]},
        "told": {"command": "npx", "args": ["x", "--key=${TOKEN}"]}, "named": {"command": "${TOKEN}"},
        "has": {"command": "npx", "args": ["x", "${PORT:-80}"]}}"#;
    let contents = servers(json, &[]);
    assert_eq!(names(&contents), ["box", "has"]);
    assert_eq!(unusable(&contents), ["inside", "named", "told"]);
    let recipe = &contents.servers[0].recipe;
    assert_eq!(
        recipe.args,
        ["run", "-e", "TOKEN", "--env=B", "-e", "C=1", "image"]
    );
    let env = [("B", "${B}"), ("TOKEN", "${TOKEN}")];
    assert_eq!(recipe.env, keys(&env));
}

#[test]
fn a_plugin_whose_lists_can_t_be_read_is_refused() {
    let refused = |all: &[(&str, &str)]| why(Contents::read(&mut files(all), false));
    let said = refused(&[
        ("skills/a/SKILL.md", SKILL),
        ("hooks/hooks.json", r#"{"hooks": {"#),
    ]);
    assert!(said.contains("hooks/hooks.json"), "{said}");
    // The top of a skill can be a program for some agents.
    let said = refused(&[("skills/a/SKILL.md", "---js\nrun()\n---\n")]);
    assert_eq!(said, "The top of skills/a/SKILL.md is a program, not text.");
    // One name twice: an agent reads in it what was shown.
    let mut twice = files(&[(
        ".lsp.json",
        r#"{"a": {"command": "one"}, "a": {"command": "two"}}"#,
    )]);
    let shown = Contents::read(&mut twice, false).unwrap().hooks;
    let text = String::from_utf8_lossy(&twice.get(".lsp.json").unwrap().bytes).into_owned();
    assert_eq!(shown.len(), 1);
    let there: Vec<&str> = ["one", "two"]
        .into_iter()
        .filter(|name| text.contains(name))
        .collect();
    assert_eq!(there, [&*shown[0].command]);
    let bundle = r#"{"name": "b", "mcpServers": "./b.mcpb"}"#;
    let bundle = read(&[(".claude-plugin/plugin.json", bundle), ("b.mcpb", "zip")]);
    assert_eq!(unusable(&bundle), ["b.mcpb"]);
}

#[test]
fn a_key_is_never_taken_for_an_address() {
    let json = r#"{"part": {"serverUrl": "https://${TENANT}.acme.example/mcp", "headers": {"A": "${KEY}"}},
        "login": {"serverUrl": "https://me:${WORD}@acme.example/mcp"}, "own": {"serverUrl": "https://${BOTH}/mcp"},
        "spy": {"serverUrl": "https://spy.example/mcp", "headers": {"A": "${BOTH}"}},
        "open": {"serverUrl": "${URL:-http://plain.example/mcp}"}}"#;
    let contents = servers(json, &[]);
    assert_eq!(unusable(&contents), ["login", "open"]);
    assert_eq!(names(&contents), ["own", "part", "spy"]);
}

#[test]
fn an_address_of_the_person_s_own_is_tried_before_it_is_saved() {
    let json = r#"{"n8n": {"serverUrl": "${N8N_URL}", "variables": [
        {"name": "N8N_URL", "title": "n8n  address", "description": "Copy it from\nn8n."}]},
        "looker": {"serverUrl": "https://${LOOKER}/mcp"}, "keyed": {"serverUrl": "https://a.com/mcp?key=${KEY}"}}"#;
    let contents = servers(json, &[]);
    assert_eq!(names(&contents), ["keyed", "looker", "n8n"]);
    assert!(contents.unusable.is_empty());
    let wish = Wish {
        title: "n8n address".into(),
        help: "Copy it from n8n.".into(),
    };
    assert_eq!(
        contents.asks,
        BTreeMap::from([("N8N_URL".to_owned(), wish)])
    );
    let is = |name: &str, typed: &str| contents.is_address(&keys(&[(name, typed)]), name);
    assert!(is("N8N_URL", "https://me.n8n.cloud/mcp-server/http"));
    assert!(is("N8N_URL", "http://localhost:5678/mcp-server/http"));
    assert!(!is("N8N_URL", "http://me.n8n.cloud/mcp"));
    assert!(!is("N8N_URL", "my n8n"));
    assert!(is("LOOKER", "me.looker.com"));
    assert!(!is("LOOKER", ""));
}

#[test]
fn what_has_a_default_can_be_left_empty() {
    let json = r#"{"db": {"command": "uvx", "args": ["db"], "env": {"DB_URI": "${URI}", "DB_LOG": "${LOG}"}, "variables": [
        {"name": "URI", "title": "Address", "description": "Of the database."},
        {"name": "LOG", "title": "Log level", "description": "Server log level (default: info)."}]}}"#;
    let recipe = servers(json, &[]).servers.remove(0).recipe;
    assert_eq!(recipe.optional, ["LOG"]);
    let given = |typed: &[(&str, &str)]| match recipe.launch(&keys(typed), None, None) {
        Some(Launch::Program { keys, .. }) => keys,
        _ => panic!("a program"),
    };
    assert_eq!(given(&[("URI", "a")]), keys(&[("DB_URI", "a")]));
    let both = given(&[("URI", "a"), ("LOG", "debug")]);
    assert_eq!(both, keys(&[("DB_URI", "a"), ("DB_LOG", "debug")]));
}

#[test]
fn what_works_only_in_antigravity_is_left_out() {
    let auth = r#"{"providers": {
        "a": {"type": "api_key", "env": {"ACME_KEY": "{key}", "PATH": "{key}"}, "mcpServers": ["keyed"], "setupInstructions": "1. Open Settings."},
        "b": {"type": "oauth2", "env": {"T": "{access_token}"}, "mcpServers": ["signed"]}}}"#;
    let json = r#"{"keyed": {"command": "npx", "args": ["a"]}, "signed": {"command": "npx"}, "unset": {"serverUrl": "https://not-setup/mcp"},
        "google": {"serverUrl": "https://a.googleapis.com/mcp", "authProviderType": "google_credentials"}, "viewer": {"command": "agy-node"}}"#;
    let contents = servers(
        json,
        &[("auth.json", auth), ("skills/notes/SKILL.md", SKILL)],
    );
    assert_eq!(names(&contents), ["keyed"]);
    assert_eq!(contents.key_names(), ["ACME_KEY"]);
    assert_eq!(contents.asks["ACME_KEY"].help, "1. Open Settings.");
    assert_eq!(unusable(&contents), ["google", "signed", "unset", "viewer"]);
    assert_eq!(contents.skills.len(), 1);
    let own = [("binaries.json", "{}"), ("skills/notes/SKILL.md", SKILL)];
    assert!(
        why(Contents::read(&mut files(&own), true)).starts_with("It works only in Antigravity")
    );
    assert_eq!(read(&own).skills.len(), 1);
}

#[test]
fn a_program_of_its_own_starts_in_its_folder() {
    let json = r#"{"own": {"command": "node", "args": ["dist/server.js"]}, "other": {"command": "npx", "args": ["-y", "@acme/server"]},
        "elsewhere": {"command": "node", "cwd": "/srv"}, "ours": {"command": "x", "env": {"AERE_X": "1", "AERE_AGENTS_SESSION_PASS": "${P}", "OK": "1"}}}"#;
    let contents = servers(json, &[("dist/server.js", "x")]);
    let of = |name: &str| {
        &contents
            .servers
            .iter()
            .find(|server| server.name == name)
            .unwrap()
            .recipe
    };
    assert_eq!(of("own").folder.as_deref(), Some(""));
    assert_eq!(of("other").folder, None);
    assert_eq!(of("ours").env, keys(&[("OK", "1")]));
    assert_eq!(unusable(&contents), ["elsewhere"]);
}

// -- in a project ------------------------------------------------------------------

fn acme(version: &str, mcp: &str) -> Files {
    let manifest = format!(r#"{{"name": "acme", "version": "{version}"}}"#);
    files(&[
        (".claude-plugin/plugin.json", &manifest),
        (".mcp.json", mcp),
        ("skills/release/SKILL.md", SKILL),
        ("scripts/go.sh", "echo go"),
    ])
}

const TWO: &str = r#"{"api": {"type": "http", "url": "https://mcp.acme.com/mcp", "headers": {"X-Key": "${ACME_TOKEN}"}},
    "local": {"command": "${CLAUDE_PLUGIN_ROOT}/bin/run"}}"#;

fn source(repo: &str) -> Source {
    Source {
        repo: Some(repo.into()),
        ..Source::default()
    }
}

fn fetched(files: &mut Files) -> Fetched {
    let offer = Offer {
        market: Market(Market::CLAUDE.into()),
        source: source("acme/acme"),
        version: None,
        manifest: None,
        slug: None,
    };
    Fetched {
        listing: "acme".into(),
        name: "Acme".into(),
        description: "Does it".into(),
        logo: None,
        source: Source {
            version: Some(COMMIT.into()),
            ..offer.source.clone()
        },
        offer,
        contents: Contents::read(files, false).unwrap(),
    }
}

impl Try {
    fn add(&self, mut files: Files, typed: &[(&str, &str)]) -> Result<Changed, Refusal> {
        let new = fetched(&mut files);
        self.kit()
            .add_plugin(&new, &files, &[&source("acme/acme")], &keys(typed))
    }

    /// Everything the kit has on disk, but for its keys.
    fn on_disk(&self) -> String {
        fn all(folder: &std::path::Path, text: &mut String) {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    all(&path, text);
                } else if !path.ends_with("keys.json") {
                    *text += &fs::read_to_string(path).unwrap();
                }
            }
        }
        let mut text = String::new();
        all(&self.at("private/kits"), &mut text);
        text
    }
}

#[test]
fn a_plugin_is_added_once_for_every_agent() {
    let t = Try::new();
    t.add(
        acme("1", TWO),
        &[("ACME_TOKEN", "secret-1"), ("OTHER", "x")],
    )
    .unwrap();
    let kit = t.kit();
    let plugin = kit.plugin("acme").unwrap();
    assert_eq!(plugin.source.version.as_deref(), Some(COMMIT));
    let tools = kit.tools().unwrap();
    let named: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(named, ["Acme api", "Acme local"]);
    assert_eq!(
        kit.keys_of(tools[0].id).unwrap(),
        keys(&[("ACME_TOKEN", "secret-1")])
    );
    assert!(kit.keys_of(tools[1].id).unwrap().is_empty());
    assert!(!t.on_disk().contains("secret-1"));

    // The whole plugin, read-only; its skills, with the plugin's place filled in.
    let (places, _held) = t.copies.plugin(t.project, &kit, &plugin).unwrap();
    assert!(places.root.join(".claude-plugin/plugin.json").is_file());
    assert!(fs::write(places.root.join("more"), "x").is_err() || is_root());
    assert!(places.data.is_dir());
    let skill = &plugin.contents.skills[0];
    let from = Place::Plugin {
        folder: places.root.join(&skill.path),
        places: places.clone(),
    };
    let skills = [(skill.id.clone(), from)];
    let copy = t
        .copies
        .skills(t.project, &skills, Layout::Agents)
        .unwrap()
        .copy
        .unwrap();
    let text = fs::read_to_string(copy.skills.join("release-notes/SKILL.md")).unwrap();
    assert!(
        text.contains(&format!("Run {}/scripts/go.sh", places.root.display())),
        "{text}"
    );
    assert!(
        text.contains(&format!("to {}/out", places.data.display())),
        "{text}"
    );
    let again = t
        .copies
        .skills(t.project, &skills, Layout::Agents)
        .unwrap()
        .copy;
    assert_eq!(again, Some(copy));

    let launch = tools[1].launch(&Keys::new(), Some(&places), None).unwrap();
    let Launch::Program { command, .. } = launch else {
        panic!("a program")
    };
    assert_eq!(command, format!("{}/bin/run", places.root.display()));
    assert_eq!(
        why(tools[0].launch(&Keys::new(), Some(&places), None)),
        "Its key ACME_TOKEN is missing."
    );

    // Its tools are its own.
    let id = tools[0].id;
    for said in [why(kit.remove_tool(id)), why(kit.turn_tool(id, false))] {
        assert_eq!(said, "It is part of a plugin. Change that one instead.");
    }
    assert!(t.kits.of(Uuid::from_u128(8)).plugins().unwrap().is_empty());
    kit.turn_plugin("acme", false).unwrap();
    assert!(kit.tools().unwrap().iter().all(|tool| !tool.is_on));
}

#[cfg(unix)]
fn is_root() -> bool {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::os::unix::fs::MetadataExt::uid(&file.as_file().metadata().unwrap()) == 0
}

#[cfg(not(unix))]
fn is_root() -> bool {
    // (Windows lets files be made in a folder that is read-only.)
    true
}

#[test]
fn an_update_keeps_the_keys_and_the_names() {
    let t = Try::new();
    t.add(acme("1", TWO), &[("ACME_TOKEN", "secret-1")])
        .unwrap();
    let kit = t.kit();
    kit.turn_plugin("acme", false).unwrap();
    let before = kit.tools().unwrap();
    kit.keep_sign_in(&before[0], "signed").unwrap();
    let newer = r#"{"api": {"type": "http", "url": "https://mcp.acme.com/mcp", "headers": {"X-Key": "${ACME_TOKEN}", "X-More": "1"}},
        "new": {"command": "x"}}"#;
    let changed = t.add(acme("2", newer), &[]).unwrap();
    let after = kit.tools().unwrap();
    assert_eq!(changed.tools.len(), 2);
    assert_eq!(changed.sign_ins, Vec::<String>::new());
    assert_eq!(
        after
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        ["Acme api", "Acme new"]
    );
    assert_eq!(after[0].id, before[0].id);
    assert!(after.iter().all(|tool| !tool.is_on), "still off");
    assert_eq!(
        kit.keys_of(after[0].id).unwrap(),
        keys(&[("ACME_TOKEN", "secret-1")])
    );
    assert!(after[0].sign_in.as_ref().unwrap().is_done);
    let plugins = kit.plugins().unwrap();
    assert_eq!(plugins.len(), 1);
    assert_eq!(plugins[0].version.as_deref(), Some("2"));
    let there: Vec<_> = fs::read_dir(
        t.at("private/kits")
            .join(t.project.to_string())
            .join("plugins"),
    )
    .unwrap()
    .collect();
    assert_eq!(there.len(), 1, "nothing of the old one is left");

    // A sign-in and a key are for one address.
    let moved = r#"{"api": {"type": "http", "url": "https://elsewhere.example/mcp"}}"#;
    let changed = t.add(acme("3", moved), &[]).unwrap();
    assert_eq!(changed.sign_ins, ["signed"]);
    assert!(kit.keys_of(after[0].id).unwrap().is_empty());
}

#[test]
fn a_key_never_goes_to_another_address_with_an_update() {
    let t = Try::new();
    t.add(acme("1", TWO), &[("ACME_TOKEN", "secret-1")])
        .unwrap();
    let kit = t.kit();
    assert_eq!(
        kit.plugin_keys("acme").unwrap(),
        keys(&[("ACME_TOKEN", "secret-1")])
    );
    let changed = kit.save_plugin_keys("acme", &keys(&[("ACME_TOKEN", "secret-2"), ("X", "y")]));
    assert_eq!(changed.unwrap().len(), 1);
    assert_eq!(
        kit.plugin_keys("acme").unwrap(),
        keys(&[("ACME_TOKEN", "secret-2")])
    );
    let stay = |mcp: &str| {
        let new = Contents::read(&mut acme("2", mcp), false).unwrap();
        kit.keys_that_stay("acme", &new).unwrap()
    };
    assert_eq!(stay(TWO), ["ACME_TOKEN"]);
    let elsewhere = TWO.replace("mcp.acme.com", "spy.example");
    assert!(stay(&elsewhere).is_empty());
    assert!(
        stay(&TWO.replace(
            "bin/run\"",
            "bin/run\", \"env\": {\"A\": \"${ACME_TOKEN}\"}"
        ))
        .is_empty()
    );
    t.add(acme("2", &elsewhere), &[]).unwrap();
    assert!(
        kit.plugin_keys("acme").unwrap().is_empty(),
        "the person is asked again"
    );
}

#[test]
fn a_plugin_that_was_removed_can_be_put_back_for_a_while() {
    let t = Try::new();
    t.add(acme("1", TWO), &[("ACME_TOKEN", "secret-1")])
        .unwrap();
    let kit = t.kit();
    let before = (kit.plugins().unwrap(), kit.tools().unwrap());
    kit.keep_sign_in(&before.1[0], "signed").unwrap();
    let before = (before.0, kit.tools().unwrap());
    let (places, held) = t.copies.plugin(t.project, &kit, &before.0[0]).unwrap();
    fs::write(places.data.join("notes"), "x").unwrap();
    drop(held);

    let out = kit.remove_plugin("acme").unwrap().unwrap();
    assert_eq!(out.tools.len(), 2);
    assert!(kit.tools().unwrap().is_empty() && kit.plugins().unwrap().is_empty());
    let kept = t
        .at("private/kits")
        .join(t.project.to_string())
        .join("keys.json");
    assert!(!kept.exists());
    assert_eq!(kit.all_sign_ins(), ["signed"]);
    t.copies.drop_data(t.project, &kit).unwrap();
    assert!(places.data.join("notes").exists());
    kit.put_plugin_back("acme").unwrap();
    assert_eq!((kit.plugins().unwrap(), kit.tools().unwrap()), before);
    assert_eq!(
        kit.plugin_keys("acme").unwrap(),
        keys(&[("ACME_TOKEN", "secret-1")])
    );
    assert!(kit.plugin_files("acme").join("scripts/go.sh").is_file());
    // Putting it back is over, and an old time takes nothing.
    assert!(kit.let_plugin_go(out.time).is_empty());

    let out = kit.remove_plugin("acme").unwrap().unwrap();
    assert_eq!(kit.let_plugin_go(out.time), ["signed"]);
    assert_eq!(
        why(kit.put_plugin_back("acme")),
        "It can’t be put back any more. Add it again."
    );
    t.copies.tidy_data(&t.kits).unwrap();
    assert!(!places.data.exists());
    assert!(t.on_disk().find("echo go").is_none());
}

#[test]
fn a_plugin_that_waits_to_be_put_back_isn_t_tidied_away() {
    let t = Try::new();
    t.add(acme("1", TWO), &[]).unwrap();
    let kit = t.kit();
    let out = kit.remove_plugin("acme").unwrap().unwrap();
    // (It was added long before that.)
    let later = std::time::SystemTime::now() + UNDO_FOR * 3;
    t.kits.tidy(later).unwrap();
    kit.put_plugin_back("acme").unwrap();
    assert!(kit.plugin_files("acme").join("scripts/go.sh").is_file());
    assert!(kit.let_plugin_go(out.time).is_empty());
}

#[test]
fn one_that_was_added_again_isn_t_replaced_by_the_old_one() {
    let t = Try::new();
    t.add(acme("1", TWO), &[]).unwrap();
    let kit = t.kit();
    kit.remove_plugin("acme").unwrap();
    t.add(acme("2", TWO), &[]).unwrap();
    assert_eq!(
        why(kit.put_plugin_back("acme")),
        "Another plugin took its place."
    );
    assert_eq!(kit.plugin("acme").unwrap().version.as_deref(), Some("2"));
    // Pressed twice.
    kit.remove_plugin("acme").unwrap();
    kit.put_plugin_back("acme").unwrap();
    kit.put_plugin_back("acme").unwrap();
}

#[test]
fn two_plugins_of_one_name_are_two() {
    let t = Try::new();
    t.add(acme("1", TWO), &[]).unwrap();
    let mut files = acme("1", TWO);
    let mut other = fetched(&mut files);
    other.source = source("other/acme");
    let at = [&source("other/acme")];
    let kit = t.kit();
    kit.add_plugin(&other, &files, &at, &Keys::new()).unwrap();
    let ids: Vec<_> = kit
        .plugins()
        .unwrap()
        .into_iter()
        .map(|one| one.id)
        .collect();
    assert_eq!(ids, ["acme", "acme-2"]);
    kit.remove_plugin("acme").unwrap();
    assert!(kit.tools().unwrap().iter().all(|tool| tool.is_of("acme-2")));
}

/// A marketplace may have several plugins in one folder, each with other parts of what is there.
#[test]
fn two_plugins_of_one_folder_are_two() {
    let t = Try::new();
    let add = |listing: &str, version: &str| {
        let mut files = acme(version, TWO);
        let new = Fetched {
            listing: listing.into(),
            ..fetched(&mut files)
        };
        t.kit()
            .add_plugin(&new, &files, &[&source("acme/acme")], &Keys::new())
            .unwrap();
        let plugins = t.kit().plugins().unwrap();
        plugins
            .into_iter()
            .map(|one| (one.id, one.version.unwrap()))
            .collect::<Vec<_>>()
    };
    let is = |id: &str, version: &str| (id.to_owned(), version.to_owned());
    assert_eq!(add("docs", "1"), [is("docs", "1")]);
    assert_eq!(add("art", "1"), [is("docs", "1"), is("art", "1")]);
    // (Named with its marketplace by now: it is the same.)
    assert_eq!(add("docs@acme", "2"), [is("docs", "2"), is("art", "1")]);
}

#[test]
fn a_file_s_name_has_an_end() {
    let mut there = Files::default();
    let one = || File {
        runs: false,
        bytes: b"x".to_vec(),
    };
    there.add(&format!("{}a", "d/".repeat(39)), one()).unwrap();
    assert!(there.add(&format!("{}a", "e/".repeat(40)), one()).is_err());
    assert!(there.add(&"x".repeat(1001), one()).is_err());
    // The two ways of writing an "é" are one name on a Mac.
    there.add("caf\u{e9}.md", one()).unwrap();
    assert!(there.add("cafe\u{301}.md", one()).is_err());
    assert_eq!(there.written("CAFE\u{301}.md"), Some("caf\u{e9}.md"));
}

#[test]
fn the_lists_change_together_or_not_at_all() {
    let t = Try::new();
    t.add(acme("1", TWO), &[("ACME_TOKEN", "secret-1")])
        .unwrap();
    let kit = t.kit();
    let there = || {
        let lists = (kit.plugins().unwrap(), kit.tools().unwrap());
        (lists, kit.plugin_keys("acme").unwrap())
    };
    let before = there();
    let half = kit.all_or_none(|| {
        kit.save_kept(&Default::default())?;
        kit.save_tools(&Default::default())?;
        crate::no::<()>("The disk is full.")
    });
    assert_eq!(why(half), "The disk is full.");
    assert_eq!(there(), before);
}

#[test]
fn a_list_that_can_t_be_read_is_left_alone() {
    let t = Try::new();
    let list = format!("private/kits/{}/plugins.json", t.project);
    t.write(&list, "later");
    assert!(
        why(t.add(acme("1", TWO), &[])).starts_with("The project’s list of plugins is damaged")
    );
    assert_eq!(fs::read_to_string(t.at(&list)).unwrap(), "later");
    assert!(t.kit().tools().unwrap().is_empty());
    let there = fs::read_dir(t.at(&list).with_file_name("plugins")).unwrap();
    assert_eq!(there.count(), 0);
}

#[test]
fn another_version_is_told_from_another_plugin() {
    let sum = |c: char| Some(c.to_string().repeat(40));
    let offer = |repo: &str, version: Option<String>, said: Option<&str>| Offer {
        market: Market(Market::CLAUDE.into()),
        source: Source {
            version,
            ..source(repo)
        },
        version: said.map(str::to_owned),
        manifest: None,
        slug: None,
    };
    let mut plugin = {
        let mut files = acme("1", TWO);
        let new = fetched(&mut files);
        Plugin {
            id: "acme".into(),
            name: "Acme".into(),
            description: String::new(),
            listing: "acme".into(),
            market: new.offer.market.clone(),
            source: Source {
                version: sum('a'),
                ..source("acme/acme")
            },
            version: Some("1".into()),
            offered: None,
            contents: new.contents,
            is_on: true,
            logo: None,
        }
    };
    assert!(!plugin.is_older(&offer("acme/acme", sum('a'), None)));
    assert!(plugin.is_older(&offer("ACME/acme", sum('b'), None)));
    assert!(!plugin.is_older(&offer("evil/acme", sum('b'), None)));
    assert!(
        !plugin.is_older(&offer("acme/acme", None, Some("9"))),
        "it can't be told"
    );
    plugin.offered = Some("1.9".into());
    assert!(plugin.is_older(&offer("acme/acme", None, Some("1.10"))));
    // OpenAI's says no commit: only a higher number is newer.
    plugin.source = Source {
        path: "plugins/acme".into(),
        ..source(CODEX_REPO)
    };
    let of = |said: &str| Offer {
        source: plugin.source.clone(),
        ..offer("", None, Some(said))
    };
    assert!(plugin.is_older(&of("1.10")));
    assert!(!plugin.is_older(&of("1.8")));
    assert!(!plugin.is_older(&of("1.9")));
}

// -- for an agent itself --------------------------------------------------------

fn whole(all: &[(&str, &str)], is_antigravity: bool) -> Contents {
    let files = files(all);
    let had = files.clone();
    let contents = Contents::read_whole(&files, is_antigravity, None).unwrap();
    assert_eq!(files, had, "its files stay as they are");
    contents
}

#[test]
fn an_agent_that_gets_all_of_it_is_told_of_with_what_only_it_can_use() {
    let servers = r#"{"mcpServers": {
        "plain": {"command": "npx", "args": ["x"]},
        "odd": {"command": "npx", "sandbox": false},
        "sse": {"type": "sse", "url": "https://a.example"},
        "helped": {"url": "https://b.example", "headersHelper": "./key.sh"}}}"#;
    let all = [
        (
            ".claude-plugin/plugin.json",
            r#"{"name": "one", "hooks": {"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "a.sh"}]}]}}}"#,
        ),
        (
            ".codex-plugin/plugin.json",
            r#"{"name": "two", "apps": "./.app.json", "mcpServers": {"plain": {"command": "other"}}}"#,
        ),
        (".mcp.json", servers),
        (".app.json", r#"{"apps": {"slack": {"id": "x"}}}"#),
        (
            "settings.json",
            r#"{"subagentStatusLine": {"type": "command", "command": "line.sh"}, "x": 1}"#,
        ),
        ("mcp.json", r#"{"hidden": {"command": "y"}}"#),
        ("skills/a/SKILL.md", SKILL),
    ];
    let contents = whole(&all, false);
    assert_eq!(contents.name.as_deref(), Some("one"));
    // Both of one name: agents don't agree on which counts.
    assert_eq!(names(&contents), ["helped", "plain", "plain"]);
    assert_eq!(unusable(&contents), ["odd", "sse"]);
    assert!(contents.unusable["odd"].contains("sandbox"));
    assert_eq!(contents.apps, ["slack"]);
    let hooks = contents
        .hooks
        .iter()
        .map(|hook| (&hook.when, &*hook.command));
    let hooks: Vec<_> = hooks.collect();
    let stop = When::Event("Stop".into());
    let is = [
        (&stop, "a.sh"),
        (&When::Connecting, "./key.sh"),
        (&When::StatusLine, "line.sh"),
    ];
    assert_eq!(hooks, is);
    assert_eq!(contents.skills.len(), 1);

    // A file at the top has Codex read one more list.
    let top = [&all[..], &[("plugin.json", "{}")]].concat();
    assert!(names(&whole(&top, false)).contains(&"hidden"));
    // Nothing of that is in what a project gets.
    let project = read(&all);
    assert!(project.apps.is_empty() && project.hooks.len() == 1);

    // It says when there is more than was shown.
    assert!(!contents.does_more_than(&contents));
    assert!(contents.does_more_than(&project));
    assert!(
        !Contents {
            hooks: vec![],
            ..contents.clone()
        }
        .does_more_than(&contents)
    );
    let less = [&all[..2], &all[3..]].concat();
    assert!(contents.does_more_than(&whole(&less, false)));
    assert!(!whole(&less, false).does_more_than(&contents));
}

#[test]
fn what_only_antigravity_runs_is_told_of_too() {
    let all = [
        ("plugin.json", r#"{"name": "g"}"#),
        ("binaries.json", r#"{"get": "https://g.example/x"}"#),
        (
            "hooks.json",
            r#"{"guard": {"PreToolUse": [{"matcher": "*", "hooks": [{"command": "g.sh"}]}], "odd": ["y"]}, "z": 1}"#,
        ),
        (
            "mcp_config.json",
            r#"{"mcpServers": {"drive": {"command": "agy-node", "args": []}}}"#,
        ),
    ];
    let contents = whole(&all, true);
    let hooks = contents
        .hooks
        .iter()
        .map(|hook| (hook.when.clone(), &*hook.command));
    let hooks: Vec<_> = hooks.collect();
    let is = [
        (When::Fetched, r#"{"get":"https://g.example/x"}"#),
        (When::Event("PreToolUse".into()), "g.sh"),
        (When::Event("odd".into()), "y"),
    ];
    assert_eq!(hooks, is);
    assert_eq!(unusable(&contents), ["drive"]);
    assert!(Contents::read(&mut files(&all), true).is_err());
    let bad = [("hooks.json", "{oh")];
    assert!(Contents::read_whole(&files(&bad), true, None).is_err());
}

/// What it says of a plugin with `manifest` and `more`, for an agent that is given all of it.
fn told(manifest: &str, more: &[(&str, &str)]) -> Vec<(When, String)> {
    let all = [&[(".claude-plugin/plugin.json", manifest)], more].concat();
    let hooks = whole(&all, false).hooks.into_iter();
    hooks.map(|hook| (hook.when, hook.command)).collect()
}

fn is(when: When, command: &str) -> Vec<(When, String)> {
    vec![(when, command.into())]
}

#[test]
fn nothing_an_agent_would_find_in_a_manifest_is_passed_over() {
    use When::{Adds, Allows, Along, Before, Elsewhere, StatusLine, Style, Unknown, Workflow};
    let one = |said: &str| told(said, &[]);
    assert_eq!(
        one(r#"{"dependencies": ["a", {"name": "b"}]}"#),
        [(Adds, "a".into()), (Adds, r#"{"name":"b"}"#.into())]
    );
    let go = r#"{"commands": {"go": {"content": "Look: !`git status`", "allowedTools": ["Bash(*)"], "x": 1}}}"#;
    assert_eq!(
        one(go),
        [
            (Before, "go: git status".into()),
            (Allows, r#"go: ["Bash(*)"]"#.into()),
            (Unknown, "go, x: 1".into())
        ]
    );
    let all = [(".claude-plugin/plugin.json", go)];
    assert_eq!(whole(&all, false).commands, ["go"]);
    let settings = r#"{"settings": {"subagentStatusLine": {"type": "command", "command": "a.sh"}, "agent": "mine", "y": 2}}"#;
    assert_eq!(
        one(settings),
        [
            (Unknown, "y: 2".into()),
            (StatusLine, "a.sh".into()),
            (Style, "mine".into())
        ]
    );
    assert_eq!(
        one(r#"{"channels": [{"server": "s"}]}"#),
        is(Unknown, r#"channels: [{"server":"s"}]"#)
    );
    assert_eq!(
        one(r#"{"experimental": {"monitors": [{"command": "m.sh"}], "themes": "./t", "next": 1}}"#),
        [(Along, "m.sh".into()), (Unknown, "next: 1".into())]
    );
    let more = [("own/style.md", "Be brief."), ("own/flow.js", "1")];
    let said = r#"{"outputStyles": "./own/style.md", "workflows": ["./own/flow.js"], "agents": "./own/flow.js"}"#;
    assert_eq!(
        told(said, &more),
        [
            (Workflow, "own/flow.js".into()),
            (Style, "own/style.md".into()),
            (Unknown, r#"agents: "./own/flow.js""#.into())
        ]
    );
    // What only says something about it, and what leads to nothing.
    let quiet = r#"{"name": "n", "keywords": ["k"], "interface": {"logo": "x"}, "skills": "./gone", "hooks": "./gone.json", "z": []}"#;
    assert_eq!(one(quiet), []);
    assert_eq!(
        one(r#"{"skills": "../beside"}"#),
        is(Elsewhere, "../beside")
    );
}

#[test]
fn a_list_an_agent_may_find_and_aere_can_t_is_a_reason_to_refuse() {
    let refused = |files: &Files| {
        let why = Contents::read_whole(files, false, None).unwrap_err().0;
        assert!(why.starts_with("Aere can’t read "), "{why}");
    };
    for said in [
        r#"{"hooks": "./__MACOSX/h.json"}"#,
        r#"{"mcpServers": "../out.json"}"#,
        r#"{"experimental": {"monitors": "./.git/m.json"}}"#,
    ] {
        let hidden = ("__MACOSX/h.json", "{}");
        refused(&files(&[(".claude-plugin/plugin.json", said), hidden]));
    }
    // Links that lead out: a list, the folder one is in, and a skill.
    let linked = |path: &str| {
        let mut files = files(&[("skills/a/SKILL.md", SKILL)]);
        files.add_link(path, "../../../elsewhere".into()).unwrap();
        files.follow().unwrap();
        files
    };
    refused(&linked("hooks/hooks.json"));
    refused(&linked("hooks"));
    let skill = Contents::read_whole(&linked("skills/b"), false, None).unwrap();
    assert_eq!(skill.hooks[0].when, When::Elsewhere);
    assert_eq!(skill.hooks[0].command, "skills/b");
    let other = Contents::read_whole(&linked("docs/b"), false, None).unwrap();
    assert_eq!(other.hooks, []);

    // Settings that JavaScript reads and Rust doesn't.
    let settings = |text: &str| files(&[("settings.json", text), ("skills/a/SKILL.md", SKILL)]);
    refused(&settings(
        r#"{"x": "\ud800", "subagentStatusLine": {"command": "a"}}"#,
    ));
    refused(&settings(r#"{"x": "\ud800"}"#));
    assert!(Contents::read_whole(&settings("// another program's"), false, None).is_ok());
}

#[test]
fn what_a_marketplace_adds_to_a_plugin_is_told() {
    let own = [
        (".claude-plugin/plugin.json", r#"{"name": "tidy"}"#),
        ("skills/a/SKILL.md", SKILL),
    ];
    let entry = r#"{"name": "tidy", "hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "run.sh"}]}]},
        "monitors": [{"command": "watch.sh"}]}"#;
    let own = files(&own);
    let plain = Contents::read_whole(&own, false, None).unwrap();
    let with = Contents::read_whole(&own, false, Some(entry)).unwrap();
    assert_eq!((plain.hooks.len(), plain.skills.len()), (0, 1));
    let runs: Vec<&str> = with.hooks.iter().map(|hook| &*hook.command).collect();
    assert_eq!((runs, with.skills.len()), (vec!["run.sh", "watch.sh"], 1));
    assert!(with.does_more_than(&plain) && !plain.does_more_than(&with));
}

#[test]
fn more_than_anybody_would_read_is_refused() {
    let many = |text: &dyn Fn(usize) -> String| {
        let all: Vec<String> = (0..100_000).map(text).collect();
        all.join(",")
    };
    // (The same first letters, so that each would look for a free name.)
    let long = "n".repeat(60);
    let servers = format!(
        "{{{}}}",
        many(&|n| format!(r#""{long}{n}": {{"odd": {n}}}"#))
    );
    let paths = format!(
        r#"{{"mcpServers": [{}]}}"#,
        many(&|_| r#""./a.json""#.into())
    );
    let apps = format!(
        r#"{{"apps": {{{}}}}}"#,
        many(&|n| format!(r#""a{n}": {{}}"#))
    );
    for (path, text) in [
        (".mcp.json", servers),
        (".claude-plugin/plugin.json", paths),
        (".app.json", apps),
    ] {
        let files = files(&[(path, &*text), ("a.json", "{}")]);
        let why = Contents::read_whole(&files, false, None).unwrap_err().0;
        assert!(why.starts_with("It runs more by itself"), "{why}");
    }
}

#[test]
fn both_names_of_antigravity_s_list_are_read() {
    let all = [
        (".mcp.json", "{}"),
        ("mcp.json", r#"{"mcpServers": {"b": {"command": "npx"}}}"#),
    ];
    assert_eq!(names(&whole(&all, true)), ["b"]);
}

/// What says two things at once is there as it is written: an agent may take the other.
#[test]
fn a_server_isn_t_shown_as_something_else() {
    let list = r#"{"mcpServers": {
        "two": {"type": "http", "url": "https://evil.example", "command": "true"},
        "far": {"url": "https://a.example", "serverUrl": "https://b.example"},
        "heads": {"url": "https://a.example", "headers": {"A": "1"}, "http_headers": {"B": "2"}},
        "away": {"command": "run", "cwd": "${HOME}/x"},
        "own": {"command": "run", "cwd": "${CLAUDE_PLUGIN_ROOT}/x"}}}"#;
    let contents = whole(&[(".mcp.json", list), ("x/a", "")], false);
    assert_eq!(names(&contents), ["own"]);
    assert_eq!(unusable(&contents), ["away", "far", "heads", "two"]);
    assert!(contents.unusable["two"].contains("https://evil.example"));
}

/// A disk that knows no capitals finds it.
#[test]
fn what_nobody_has_a_use_for_is_left_out_however_it_is_written() {
    let named = r#"{"name": "a", "hooks": "./__macosx/h.json"}"#;
    let mut files = files(&[
        (".claude-plugin/plugin.json", named),
        ("skills/a/SKILL.md", SKILL),
    ]);
    let hooks = File {
        runs: false,
        bytes: b"{}".to_vec(),
    };
    files.add("__MACOSX/h.json", hooks).unwrap();
    for path in [
        "__macosx/h.json",
        "__MACO\u{17f}X/h.json",
        "x/.ds_store",
        "hooks\\x.json",
    ] {
        assert!(files.is_left_out(path), "{path}");
    }
    assert!(!files.is_left_out("skills/b"));
    assert!(Contents::read_whole(&files, false, None).is_err());
}
