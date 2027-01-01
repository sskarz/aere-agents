use crate::words::{Group, last_part, one_line, page, quoted, several};
use crate::{Kind, Step, Words, words};
use serde_json::{Value, json};

fn said(kind: Kind, tool: &str, title: &str, input: Value) -> String {
    let words = words(Step {
        kind,
        tool,
        title,
        input: &input,
    });
    let mut said = whole(&words);
    if words.is_vague {
        said.push('?');
    }
    said
}

fn whole(words: &Words) -> String {
    let parts = [&*words.verb, words.link, &words.rest];
    let parts = parts.into_iter().filter(|part| !part.is_empty());
    parts.collect::<Vec<_>>().join(" ")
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
            "Using linear: list issues",
        ),
        (
            Kind::Mcp,
            "mcp__my-maps_3f9a__find_place",
            "mcp__my-maps_3f9a__find_place",
            none(),
            "Using My maps: find place",
        ),
        // (That isn't how Aere marks one.)
        (
            Kind::Mcp,
            "mcp__my_maps_3f9a__find_place",
            "mcp__my_maps_3f9a__find_place",
            none(),
            "Using my_maps_3f9a: find place",
        ),
        // (Nor is it one of the engine's own.)
        (
            Kind::Mcp,
            "mcp__agentloft_3f9a__find_place",
            "mcp__agentloft_3f9a__find_place",
            none(),
            "Using agentloft_3f9a: find place",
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
        // Aere Agents' own.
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
            "mcp__agentloft__browser_act",
            "",
            none(),
            "Using the browser",
        ),
        (
            Kind::Mcp,
            "mcp__agentloft__device",
            "",
            none(),
            "Using a device",
        ),
        (
            Kind::Mcp,
            "mcp__agentloft__automation",
            "",
            none(),
            "Using the automations",
        ),
        (
            Kind::Mcp,
            "mcp__agentloft__secret",
            "",
            none(),
            "Asking for a secret",
        ),
        (
            Kind::Mcp,
            "mcp__agentloft__secret",
            "",
            json!({"label": "Key", "delete": " "}),
            "Asking for a secret",
        ),
        (
            Kind::Mcp,
            "mcp__agentloft__secret",
            "",
            json!({"delete": "/tmp/a"}),
            "Deleting a secret",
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
        (
            Kind::Command,
            "Shell",
            "ls",
            json!({ "CommandLine": "ls" }),
            "Listing files",
        ),
        (
            Kind::Command,
            "Shell",
            "git diff",
            none(),
            "Looking at the changes",
        ),
        (
            Kind::Change,
            "Delete",
            "a.rs",
            json!({ "file_path": "a.rs", "paths": ["a.rs"] }),
            "Deleting a.rs",
        ),
        (
            Kind::Read,
            "Read",
            "",
            json!({ "file_path": "C:\\a\\b.rs" }),
            "Reading b.rs",
        ),
        (
            Kind::Other,
            "mcp__linear__list_issues",
            "",
            none(),
            "Using linear: list issues",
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
        ("cat heron.txt swift.txt wren.txt", "Reading 3 files"),
        ("tail +5 log.txt", "Reading log.txt"),
        ("bat -l rust a.rs", "Reading a.rs"),
        ("touch a.txt b.txt", "Creating 2 files"),
        ("touch -t 2026 a.txt", "Creating a.txt"),
        ("head --lines 5 a.rs", "Reading a.rs"),
        ("cat -n a.rs b.rs", "Reading 2 files"),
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
        ("git frobnicate secret", "Running git frobnicate"),
        ("frobnicate --key abc", "Running a command"),
        ("export A=1; B=2", "Running a command"),
        // Where it goes to, or comes from, is no part of it.
        ("cat src/a.rs 2>/dev/null", "Reading a.rs"),
        ("sed -n 1,20p a.rs 2> /dev/null", "Reading a.rs"),
        ("tail -n 50 log.txt 2>&1", "Reading log.txt"),
        ("cat a.rs 2>errors.txt", "Reading a.rs"),
        ("cat a.rs 1> b.rs", "Writing b.rs"),
        ("cat a.rs > /dev/null", "Reading a.rs"),
        ("rm -f a.txt &>/dev/null", "Deleting a.txt"),
        ("touch a.txt >&2", "Creating a.txt"),
        ("cat < a.txt", "Reading a file"),
        ("echo a 2>/dev/null >>c\\ d.txt", "Writing c d.txt"),
        ("cd a <<EOF\nrm b\nEOF", "Running a command"),
        ("grep '2>1' a.txt", "Searching for “2>1”"),
        ("echo a | tee -a b.txt", "Printing a message"),
        ("tee b.txt", "Writing b.txt"),
        ("cd a; ls", "Listing files"),
        ("set -e\nls", "Listing files"),
        ("export A=1|ls", "Listing files"),
        ("source a.sh && env A=1 time ls", "Listing files"),
        ("grep \"a\\\"b\" x", "Searching for “a\"b”"),
        ("head -n 5 a.txt", "Reading a.txt"),
        ("rg --files", "Listing files"),
        ("rm a b", "Deleting files"),
        // One that deletes is said wherever it stands.
        ("ls; rm -rf /a/build", "Listing files and deleting build"),
        (
            "rg x && sudo rm a b",
            "Searching for “x” and deleting files",
        ),
        ("rm a; ls; rm b", "Deleting files"),
        ("rm a && ls", "Deleting a"),
        (
            "bash -lc 'ls | xargs rm'",
            "Listing files and deleting files",
        ),
        ("find . -name '*.o' -delete", "Deleting files"),
        (
            "git status; git clean -fd",
            "Checking the changes and deleting files",
        ),
        (
            "for f in *; do rm $f; done",
            "Running a command and deleting files",
        ),
        ("ls; (rm a)", "Listing files and deleting a"),
        ("echo $(rm a)", "Printing a message and deleting a"),
        ("cat rm; grep rm a", "Reading rm"),
        ("find . -name rm", "Finding files"),
        ("find . -exec rm {} +", "Finding files and deleting files"),
        ("git commit -m clean", "Saving a commit"),
        // So is a commit or a push.
        (
            "git add -A && git commit -m 'Fix: rm the old one'",
            "Saving a commit",
        ),
        (
            "cd a && git add b.txt && git -C . commit -qm x && git push -u origin c",
            "Saving a commit and pushing changes",
        ),
        (
            "npm test && git add . && git commit -am x",
            "Running the tests and saving a commit",
        ),
        (
            "npm test && git commit -am x; git push",
            "Running the tests and pushing changes",
        ),
        ("git push && git commit -m x", "Pushing changes"),
        ("git add -A", "Staging changes"),
        ("git add a; git commit --dry-run", "Staging changes"),
        ("ls && git push --dry-run", "Listing files"),
        ("rm a && git commit -am x", "Deleting a and saving a commit"),
        (
            "ls; rm a; git push",
            "Listing files, deleting a and pushing changes",
        ),
        ("git log commit push", "Reading the history"),
        (
            "bash -lc 'git add a && git commit -m \"a; b\"'",
            "Saving a commit",
        ),
        ("sed -i s/a/b/ a.rs", "Editing a.rs"),
        ("npm install x", "Installing packages"),
        ("npm run test:unit", "Running the tests"),
        ("make test", "Running the tests"),
        ("make", "Building the project"),
        ("bash tools/a.sh 'ls'", "Running a.sh"),
        ("cat https://h/a?key=1", "Reading h/a"),
        // Cut inside a quote.
        ("grep 'half a", "Searching for “half a”"),
    ] {
        assert_eq!(shell(line), expected, "{line}");
    }
}

/// Its first line, quotes, comment or wrapper once hid that a command deletes, and others only looked as if they did. (Aere Browser has the
/// same rows: `AgentStepLineUnitTests`.)
#[test]
fn a_command_is_read_as_a_shell_reads_it() {
    for (line, expected) in [
        ("ls\nrm -rf build", "Listing files and deleting build"),
        (
            &format!("echo {}; rm -rf build", "a".repeat(300)),
            "Printing a message and deleting build",
        ),
        (
            "ls && \\\n  rm -rf build",
            "Listing files and deleting build",
        ),
        ("cd x && \\\n  npm test", "Running the tests"),
        ("ls\r\nrm a", "Listing files and deleting a"),
        (
            "cat > a.sh <<'EOF'\nrm x\nEOF\nrm c",
            "Writing a.sh and deleting c",
        ),
        ("cat > a.sh <<'EOF'\nrm x\nEOF", "Writing a.sh"),
        ("x=$((1<<3))\nrm a", "Deleting a"),
        ("((a << 2)); rm a", "Deleting a"),
        ("git log clean -5", "Reading the history"),
        ("git checkout -b clean --track o/x", "Switching branches"),
        ("git commit -m clean -a", "Saving a commit"),
        ("git clean -n", "Running git clean"),
        ("git clean -fd", "Deleting files"),
        ("git rm --cached old.txt", "Running git rm"),
        ("git -C repo rm old.txt", "Deleting old.txt"),
        ("ls | xargs grep rm", "Listing files"),
        ("ls | xargs -n 1 rm", "Listing files and deleting files"),
        ("find . -name '-delete'", "Finding files"),
        ("find . -name '*.o' -delete", "Deleting files"),
        ("# don't keep it\nrm -rf build", "Deleting build"),
        ("ls # and then; rm b", "Listing files"),
        ("rm a.txt # the old one", "Deleting a.txt"),
        ("sudo -u me rm a", "Deleting a"),
        ("env -i rm a", "Deleting a"),
        ("timeout 10 rm a", "Deleting a"),
        ("if rm a; then ls; fi", "Deleting a"),
        ("command -v rm", "Looking up a program"),
        ("cd a && bash -c 'rm -rf b'", "Deleting b"),
        ("bash -e -c 'rm b'", "Deleting b"),
        ("sh -c \"rm a\" && ls", "Deleting a"),
        ("echo \"$(rm a)\"", "Printing a message and deleting a"),
        ("echo `rm a`", "Printing a message and deleting a"),
        ("echo '$(rm a)'", "Printing a message"),
        (
            "find . -exec sh -c 'rm \"$1\"' _ {} \\;",
            "Finding files and deleting files",
        ),
        ("tar -C x -xf a", "Unpacking files"),
        ("tar czf x.tgz a", "Packing files"),
        ("python tool.py -c conf.yaml", "Running tool.py"),
        ("rm {a,b}.txt", "Deleting files"),
        ("rm a?.txt", "Deleting files"),
        ("open 'example.com/cb?token=abc123'", "Opening cb"),
        (
            "git commit -m \"$(cat <<'EOF'\nFix: don't crash (really\n1) drop `rm -rf x`\nEOF\n)\" && rm -rf build",
            "Saving a commit and deleting build",
        ),
        (
            "git commit -m \"$(cat <<'EOF'\n1) drop `rm -rf build`\nEOF\n)\"",
            "Saving a commit",
        ),
        (
            "find . -type f -exec grep -q x {} \\; -exec rm {} +",
            "Finding files and deleting files",
        ),
        ("bash -euo pipefail -c 'rm -rf build'", "Deleting build"),
        ("bash -o pipefail -c 'ls'", "Listing files"),
        ("bash <<'EOF'\ncd a\nrm -rf build\nEOF", "Deleting build"),
        ("bash tools/a.sh <<'EOF'\nrm b\nEOF", "Running a.sh"),
        (
            "echo $'it\\'s'; rm -rf build",
            "Printing a message and deleting build",
        ),
        ("eval \"rm a\"", "Deleting a"),
        ("doas rm a", "Deleting a"),
        ("npx -y rimraf dist", "Deleting dist"),
        ("[[ $a =~ ^(rm|x)$ ]] && ls", "Listing files"),
        ("[[ -f a && -f b ]]; rm a", "Deleting a"),
        ("names=(rm x); ls", "Listing files"),
        (
            "perl -0777 -i -pe 's/KEY=.*/KEY=a.secret/' .env",
            "Running a script",
        ),
        ("python3 -uc 'k=\"a/secret\"'", "Running a script"),
        (
            "node -p \"require('./package.json').version\"",
            "Running a script",
        ),
        ("node --eval 'a.b'", "Running a script"),
        ("bash -e build.sh", "Running build.sh"),
        ("python3 'print(a.secret)'", "Running a script"),
        (
            "sed -e 's/A/x/' -e 's/B/secret/' < a.txt > b.txt",
            "Reading text",
        ),
        ("ls | xargs sed -i '' 's/OLD/secret/'", "Listing files"),
        ("xargs sed -i '' 's/OLD/secret/'", "Editing a file"),
        ("sed -i '' -e 's/a/b/' a.txt", "Editing a.txt"),
        ("sed -i.bak 's/a/b/' a.txt", "Editing a.txt"),
        ("sed -n 1,20p a.txt", "Reading a.txt"),
        ("sed -ne 1,20p a.txt", "Reading a.txt"),
        ("awk -F: '{print $1}' a.txt", "Reading a.txt"),
        ("open -a Foo --args --password secret", "Opening Foo"),
        ("git 'https://a.com/x?key=SECRET'", "Running git"),
        ("names=($(rm -v a)); ls", "Listing files and deleting a"),
        ("names=(\n a # don't\n rm\n)\nrm c", "Deleting c"),
        ("y=$((1<<3\n)); rm b", "Deleting b"),
        (
            "echo $(ls # don't\n); rm b",
            "Printing a message and deleting b",
        ),
        ("sed -i.bak -Ee 's/A/secret/' -e 's/B/x/'", "Editing a file"),
        ("sed --expression 's/A/secret/' a.txt", "Reading a.txt"),
        ("find . -exec grep -x rm {} \\;", "Finding files"),
        ("if [[ $a =~ ^(rm|ls)$ ]]; then ls; fi", "Listing files"),
        (
            "bash -euo pipefail <<'EOF'\nrm -rf build\nEOF",
            "Deleting build",
        ),
        ("bash -s a <<EOF\nrm b\nEOF", "Deleting b"),
    ] {
        assert_eq!(shell(line), expected, "{line}");
    }
}

#[test]
fn an_address_ends_where_it_ends() {
    for (address, expected) in [
        ("https://a.com/x?fields=a,b&key=SECRET", "a.com/x"),
        ("https://a.com/x?r='a'&key=SECRET", "a.com/x"),
        (
            "https://web.archive.org/web/https://user:pw@site.com/a",
            "web.archive.org/web/…",
        ),
        ("https://a.com/go%3Fkey%3Dabc1", "a.com/…"),
        ("https://user:pa/ss@host/x", "a page"),
        ("postgres://u:p,w@h/db", "h/db"),
        (
            "https://www.npmjs.com/package/@types/node",
            "npmjs.com/package/@types/node",
        ),
        ("(https://a.com/x),", "(a.com/x),"),
    ] {
        let input = json!({ "description": format!("Fetch {address} now") });
        let said = said(Kind::Command, "Bash", "", input);
        assert_eq!(said, format!("Fetching {expected} now"));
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
    // What it doesn't say itself.
    let long = "Look at files ".repeat(30);
    for (own, expected) in [
        ("List files", "Listing files and deleting build"),
        ("Tidy", "Tidy and deleting build"),
        ("Remove the old build", "Removing the old build"),
        ("Clean the build folder", "Cleaning the build folder"),
        (
            "Check that the tree is clean",
            "Checking that the tree is clean and deleting build",
        ),
        (&long, "and deleting build"),
    ] {
        let input = json!({ "description": own, "command": "ls; rm -rf build" });
        let said = said(Kind::Command, "Bash", "x", input);
        assert!(said.ends_with(expected), "{said}");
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
        ("https://aere.app/a#token=x", "aere.app/a"),
        ("https://aere.app/a;session=x", "aere.app/a"),
        ("git+https://aere.app/a?key=1", "aere.app/a"),
        (
            "https://aere.app/file_4f9a8b7c6d5e4f3a2b1c0d9e",
            "aere.app/…",
        ),
        (
            "https://aere.app/internationalizationssss/12345678901234567890",
            "aere.app/internationalizationssss/12345678901234567890",
        ),
    ] {
        let input = json!({ "url": address });
        assert_eq!(
            said(Kind::Page, "WebFetch", address, input),
            format!("Reading {expected}")
        );
    }
    // Its "@" is far away, or there is no site.
    let token = format!("https://{}@aere.app/a", "aB1".repeat(200));
    assert_eq!(
        said(Kind::Page, "WebFetch", "", json!({ "url": token })),
        "Reading aere.app/a"
    );
    for hidden in [
        "https://?key=1".to_owned(),
        format!("https://{}", "aB1".repeat(200)),
    ] {
        let input = json!({ "description": format!("Fetch {hidden} now") });
        assert_eq!(
            said(Kind::Command, "Bash", "", input),
            "Fetching a page now"
        );
        let input = json!({ "file_path": hidden });
        assert_eq!(said(Kind::Read, "Read", "", input), "Reading a page");
    }
    let input = json!({ "query": "what is https://a.b/c?key=1" });
    assert_eq!(
        said(Kind::Search, "WebSearch", "", input),
        "Searching the web for “what is a.b/c”"
    );
}

#[test]
fn several_of_each_kind() {
    use Group::{Change, Command, Helper, Page, Read, Script, Search, Tool, Web};
    for (group, expected) in [
        (Web, "Searching the web for 2 things"),
        (Page, "Reading 2 web pages"),
        (Read, "Reading 2 files"),
        (Change, "Changing 2 files"),
        (Command, "Running 2 commands"),
        (Script, "Running 2 scripts"),
        (Search, "Searching for 2 things"),
        (Helper, "2 helpers at work"),
        (Tool, "Using 2 tools"),
    ] {
        assert_eq!(whole(&several(group, 2)), expected);
    }
}

#[test]
fn a_text_is_cut_and_shows_all_it_holds() {
    assert_eq!(
        one_line(" a\u{200b}\u{7}\n  b\u{feff}\u{3164}c ", 10),
        "a bc"
    );
    assert_eq!(one_line("abcdef", 6), "abcdef");
    assert_eq!(one_line("abcde fgh", 6), "abcde…");
    assert_eq!(quoted(&"a".repeat(99)).chars().count(), 63);
    assert_eq!(last_part(&"a".repeat(99)).chars().count(), 81);
    let page = page(&format!("https://a.b/{}", "a/".repeat(99)));
    assert_eq!(page.unwrap().chars().count(), 101);
    // Only the beginning of a long command is read, but enough of it.
    assert_eq!(shell(&("cd a;".repeat(200) + "ls")), "Listing files");
    assert_eq!(shell(&("cd a;".repeat(1000) + "ls")), "Running a command");
}

#[test]
fn no_input_takes_long() {
    // Once this was read again for each of its parts: minutes.
    let code = json!({ "code": "tools.".repeat(200_000) });
    assert_eq!(said(Kind::Other, "Execute", "", code), "Running a script");
}

#[test]
fn whatever_an_agent_sends_is_short_and_on_one_line() {
    let long = "é\n\u{202e}".repeat(100_000);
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

#[test]
fn a_command_on_another_machine_says_so() {
    let described = |line: &str, own: &str| {
        let input = json!({ "command": line, "description": own });
        said(Kind::Command, "Bash", line, input)
    };
    for (line, expected) in [
        (
            "aere-ssh mac-mini \"npm test\"",
            "Running the tests on mac-mini",
        ),
        (
            "/bin/zsh -lc \"aere-ssh mac-mini 'ls -la'\"",
            "Listing files on mac-mini",
        ),
        ("aere-ssh mac-mini", "Opening a shell on mac-mini"),
        (
            "aere-ssh mac-mini 'rm -rf build'",
            "Deleting build on mac-mini",
        ),
    ] {
        assert_eq!(shell(line), expected);
    }
    let here = shell("aere-ssh mac-mini ls && rm -rf build");
    assert!(!here.contains("on mac-mini"), "{here}");
    let line = "aere-ssh mac-mini 'df -h; rm -rf build'";
    assert_eq!(
        described(line, "Show free disk space"),
        "Showing free disk space and deleting build on mac-mini"
    );
    let named = "Check the disk of the Mac Mini";
    assert_eq!(
        described("aere-ssh mac-mini 'df -h'", named),
        "Checking the disk of the Mac Mini"
    );
    assert_eq!(
        described("aere-ssh mac 'df -h'", "Check machine.txt"),
        "Checking machine.txt on mac",
        "a word, not a part of one"
    );
}
