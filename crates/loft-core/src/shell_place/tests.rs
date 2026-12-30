// Added for Aere Agents.
//! The rows are the Mac app's (`ProjectShellPlaceUnitTests.swift`), then ours.

use super::*;
use loft_protocol::ThreadId;
use serde_json::json;

const FOLDER: &str = "/p/my-app";

fn shell(reads_notes: bool) -> Shell {
    Shell {
        folder: FOLDER.into(),
        reads_notes,
    }
}

#[rustfmt::skip]
const STAY: &[&str] = &[
    "npm test",
    "git status && npm run build",
    "cd /p/my-app",
    "cd /p/my-app/",
    "cd /p/my-app && npm test",
    r#"cd "/p/my-app" && npm test 2>&1 | tail -5"#,
    "cd '/p/my-app' && ls",
    "FOO=1 npm test > out.txt 2>&1",
    "echo hi 2> err",
    r#"git commit -m "enable the source function()""#,
    r#"curl -d '{"a":1,"b":[2]}' http://x"#,
    "[ -f a ] && echo b",
    "rm *.{a,b}",
    "echo $HOME",
    "git -C sub status",
    "for a in *.txt; do wc $a; done",
    "ls ../x",
    "./cd-tool",
    "git commit -m \"$(cat <<'EOF'\nFix it, don't move\n- the source\n\nEOF\n)\"",
    "# don't rebuild\nnpm test\n# it's ready",
    "npm test # source it",
    "make \\\n  all",
    "if [[ -f a ]]; then npm test; fi",
    "npm test >&2 | tee x",
    "grep -v '^$' a",
    "rg 'x$' | head",
    "ls functions.md",
    "npm run enable",
    "git commit -m \"$(cat <<'EOF'\nMove the source function, cd too\nEOF\n)\" && git push",
    r#"V="$(cat v)" npm test"#,
    "echo ${X:-a} | wc -l",
    "(cd sub && npm test)",
    r#"for f in $(find . -name '*.ts'); do wc -l "$f"; done"#,
    r#"docker run -v "$(pwd)":/w node ls ."#,
    "diff <(sort a) <(sort b)",
    "cat > a.py <<'EOF'\nimport os\nprint(os.getcwd(), 'it''s')\nEOF",
    "git add . && git commit -m \"$(cat <<EOF\nFix it\nEOF\n)\"",
    r#""$HOME/bin/tool" --x"#,
    r#"set -euo pipefail; echo "${PIPESTATUS[0]}""#,
    "command -v node && node -v",
    "echo $((1 + 2))",
];

#[rustfmt::skip]
const MAY_LEAVE: &[&str] = &[
    "cd sub",
    "cd sub && npm test",
    "cd ..",
    "cd",
    "cd /p/my-app/sub",
    r#"cd "/p/my-app && rm""#,
    "cd /p/my-app; cd x",
    "cd /p/my-app && cd sub && ls",
    "ls; pushd /tmp",
    "popd",
    "ls\ncd sub",
    "ls\r\ncd sub",
    r"c\d sub",
    r#"c"d" sub"#,
    "c\\\nd sub",
    r#"eval "cd sub""#,
    "$X /tmp",
    "c$@d /tmp",
    "A='b c' $X /tmp",
    "`echo cd` /tmp",
    r#""$X" /tmp"#,
    r"$'\x63d' /tmp",
    ". ./env.sh",
    "source env.sh",
    "alias npm='x'",
    "npm() { x; }",
    "function npm { x; }",
    "trap 'x' EXIT",
    "ls && z sub",
    "...",
    "if true; then $X; fi",
    "command -p $X",
    "> out $X",
    "2>/dev/null $X",
    "c{d,} /tmp",
    "{ cd x; }",
    "# don't rebuild\nsource ./env.sh\n# it's ready",
    "echo # x\\\n. ./env.sh",
    "echo # x\\\ncd sub",
    ">&2 . ./env.sh",
    ">|out $GO",
    "if [[ -f a ]] { . ./env.sh }",
    "repeat 1 $GO",
    "V=`git describe --tags` . ./e",
    "A=${X:-a b} . ./e",
    "A=$[1 + 2] $GO",
    "A='a b' . ./e <<< x",
    "echo $(date)#; . ./e",
    "[[ x =~ (#) ]]; . ./e",
    "echo ${X:- #}; . ./e",
    "echo x\u{a0}#; . ./e",
    "mapfile -C x a",
    r#"V="$(cat v | tr -d '"')"; source ./e; W="$(cat v | tr -d '"')"; echo ok"#,
    r#"x="$(echo '"')"; . ./e #'"#,
    r#""source" e"#,
    r#"s""ource e"#,
    r#">"" $GO"#,
    "git commit -m \"$(cat <<'EOF'\na\nEOF\n)\"; cd sub",
    "\"$(cat <<'EOF'\na\nEOF\n. ./e\nEOF\n)\"",
    "cat <<E\n'\nE\nc$@d /tmp '",
    r#"x "$(echo '"')"; cd /tmp #'"#,
    "source</dev/null ./e",
    "if>x . ./e; then :; fi",
    ">a> b . ./e",
    "2>&-. ./e",
    ">! x . ./e",
    "1&>x . ./e",
    "(echo a)# don't\nsource e\n# it's",
    "(( 1 # 2 )); . ./e",
    "[[ a == @( # ) ]]; . ./e",
    "echo '\"$(cat <<'E'\n'; . ./e; echo '\nE\n)\"'",
    "for x do . ./e; done",
    "cat <\\\n<E\n'\nE\n. ./e #'",
    "a=c b=d; >\u{a0} $a$b sub",
    "jobs -x . ./e",
    "printf -v 'BASH_ALIASES[go]' '. ./e'\ngo",
    "print ${galiases[ls]::=foo}",
    "typeset -fu e; e",
    "B=(1)x . ./e",
    "echo *(e:'. ./e':)",
    "NULLCMD=cd; >x",
    "command cd sub",
    r#"echo "$(ls""#,
    "ls )",
    "$HOME/bin/tool",
    r#""command" cd sub"#,
    "'command' eval x",
    r#"read -ra a <<< "cd sub"; "${a[@]}/""#,
    r#""$@/""#,
    r#"printf "$@""#,
    "printf {-v,BASH_ALIASES[go]} '. ./e'\ngo",
    "printf ?v a b",
    "read NULLCM{D,x} <<< chdir; > x",
    "read -A al?ases <<< 'go chdir'",
    r#"'export' A="${a[@]}""#,
    "export {A,B}=1",
    "caf\u{e9}",
];

#[rustfmt::skip]
const NAME_THEIR_FOLDER: &[&str] = &[
    "cd /p/my-app/sub && npm test",
    "cd /x && a && b | c 2>&1",
    r#"cd "/x y" && ls"#,
];

#[rustfmt::skip]
const NAME_NONE: &[&str] = &[
    "npm test",
    "cd sub && ls",
    "cd /x",
    "cd /x; a",
    "cd /x && a; b",
    "cd /x && a || b",
    "cd /x && a\nb",
    "cd /x && a\r\nb",
    "cd /x && a & b",
    "cd /x && cd y && a",
    r#"cd "$X" && a"#,
    "cd /x* && a",
    "cd ~/x && a",
    r"cd /x && echo \>&rm",
    "cd /x && true ||\u{345}/run",
    "cd /x && source</dev/null ./e && pwd",
];

/// Ours: what a shell works out when it wants a number.
#[rustfmt::skip]
const STAY_TOO: &[&str] = &[
    "echo $((1 + 2 * 3))",
    "[[ $? -eq 0 ]]",
    "[[ $# -gt 1 ]] || exit 1",
    "[[ -n $X ]]",
    "[[ $X == a* ]]",
    "[[ 1 -lt 2 ]]",
    r#"[ "$X" -gt 0 ] && echo b"#,
    r#"[ -n "$X" ]"#,
    r#"[ ! -f "$X" ] && ls"#,
    r#"[ "$X" = y ]"#,
    r#"test "$X""#,
    "[ $? -eq 0 ]",
    "[ -f a -a -f b ]",
    "[ -t 1 ]",
    "[ -v HOME ]",
    "make; exit $?",
    "COLUMNS=200 ls",
    "printf '%s\\n' \"a\"",
    "printf '%d%%' 5",
    "for i in 1 2; do continue 1; done",
    "npm test; rc=$?; exit $rc",
    "lines=$(wc -l < f)",
    "read -r uid gid",
    r#"printf "100%% done: %s\n" "$X""#,
    r#"printf '%s\t%-20s %c\n' "$X" b c"#,
    r#"printf "  $X ""#,
    "echo {a,b}>f",
];
#[rustfmt::skip]
const MAY_LEAVE_TOO: &[&str] = &[
    "echo $((X))",
    "echo $((1 + X))",
    "[[ X -eq 0 ]]",
    "[[ $X -eq 0 ]]",
    r#"[[ 0 -lt "$X" ]]"#,
    "[[ -t X ]]",
    "[[ -v $X ]]",
    r#"[[ -v "a[0]" ]]"#,
    r#"test -v "$X""#,
    "test -v 'a[0]'",
    r#"[ "$X" "$Y" ]"#,
    r#"[ "$X" "$Y" "$Z" ]"#,
    r#"[ "$@" ]"#,
    "[ $X = y ]",
    "[ $X ]",
    r#"[ -f a -a "$X" "$Y" ]"#,
    "[ -t X ]",
    "return X",
    "shift $X",
    "RANDOM=X",
    "OPTIND=$X ls",
    "export SECONDS=X",
    "read SECONDS",
    "for RANDOM in X; do ls; done",
    "printf '%d' X",
    r#"printf '%s %5.2f' a "$X""#,
    r#"printf "%${Q}d" "$X""#,
    r#"printf "%$?d" "$X""#,
    r#"printf '%5%%d' X"#,
    r#"printf '%1$d' X"#,
    r"printf '%\144' X",
    r#"printf "%\144" X"#,
    r"printf '\u0025d' X",
    "echo {a[X]}>f",
    "echo {a[$X]}>&2",
    "echo {a[X]}<<<x",
    "echo {fd}<f",
    "FUNCNEST=X",
    "TRY_BLOCK_ERROR=X",
    "FPATH=/x ls",
    "fpath=/x",
    "export FPATH=/x",
    "cat <<$?\nls\n0\ncd x",
];

#[test]
fn numbers_with_nothing_to_work_out() {
    for reads_notes in [true, false] {
        for command in STAY_TOO {
            assert!(!shell(reads_notes).leaves(command), "{command}");
        }
        for command in MAY_LEAVE_TOO {
            assert!(shell(reads_notes).leaves(command), "{command}");
        }
    }
}

#[test]
fn commands_that_stay_in_the_folder() {
    for command in STAY {
        assert!(!shell(true).leaves(command), "{command}");
    }
}

#[test]
fn commands_that_may_leave_it() {
    for reads_notes in [true, false] {
        for command in MAY_LEAVE {
            assert!(shell(reads_notes).leaves(command), "{command}");
        }
    }
}

/// Rows of ours: folders that aren't quite the thread's, and the limits.
#[test]
fn what_else_leaves_the_folder() {
    let shell = shell(true);
    for command in [
        // Another folder that reads much like ours.
        "cd '/p/my-app ' && ls",
        "cd \"/p/my-app'\" && ls",
        "cd /p/my-app'' && ls",
        "cd /p/my\\-app && ls",
        "cd /p/my-app// && ls",
        "cd /p/my-app &&& ls",
        "cd /p/my-app & ls",
        "cd /p/my-app || ls",
        "cd\n/p/my-app",
        "cd /P/my-app",
        "ls \u{7f}",
        "((((((((((((((((((((((((((((((((ls))))))))))))))))))))))))))))))))",
    ] {
        assert!(shell.leaves(command), "{command}");
    }
    let long = |n: usize| format!("echo {}", "a".repeat(n - 5));
    assert!(!shell.leaves(&long(MAX_READ)));
    assert!(shell.leaves(&long(MAX_READ + 1)));
    let root = Shell {
        folder: "/".into(),
        reads_notes: true,
    };
    assert!(!root.leaves("cd / && ls") && root.leaves("cd /p && ls"));
    let slash = Shell {
        folder: "/p/my-app/".into(),
        reads_notes: true,
    };
    assert!(!slash.leaves("cd /p/my-app && ls"));
}

/// The bash that comes with macOS reads quotes in such a message another way.
#[test]
fn a_message_only_where_it_is_read_alike() {
    let message = "git commit -m \"$(cat <<'EOF'\nDon't move\nEOF\n)\"";
    let note = "echo $(true;# )\nls\n)";
    for command in [message, note] {
        assert!(!shell(true).leaves(command), "{command}");
        assert!(shell(false).leaves(command), "{command}");
    }
    assert!(!shell(false).leaves(&message.replace("Don't", "Never")));
}

#[test]
fn whose_shell_it_is_says_how_it_reads() {
    let reads = |env: &[(&str, &str)]| {
        let env = env.iter().map(|(k, v)| ((*k).into(), (*v).into()));
        Shell::new(FOLDER, &env.collect()).reads_notes
    };
    assert!(reads(&[("SHELL", "/bin/zsh")]));
    assert!(!reads(&[("SHELL", "/bin/bash")]) && !reads(&[]));
    assert!(!reads(&[
        ("SHELL", "/bin/zsh"),
        ("CLAUDE_CODE_SHELL", "/bin/bash")
    ]));
    assert!(reads(&[("SHELL", "/bin/zsh"), ("CLAUDE_CODE_SHELL", "")]));
}

#[test]
fn commands_that_name_their_folder() {
    let shell = shell(true);
    for command in NAME_THEIR_FOLDER {
        assert!(shell.names_its_folder(command), "{command}");
    }
    for command in NAME_NONE {
        assert!(!shell.names_its_folder(command), "{command}");
    }
}

fn step(id: &str, tool: &str, tool_kind: ToolKind, input: Value, status: ItemStatus) -> Item {
    Item {
        id: ItemId::from(id.to_owned()),
        thread_id: ThreadId::new(),
        turn_id: None,
        ordinal: 0,
        status,
        body: ItemBody::ToolCall {
            tool: tool.into(),
            tool_kind,
            title: tool.into(),
            input,
            output: None,
            is_error: false,
            images: Vec::new(),
        },
        updated_at_ms: 0,
        parent_id: None,
        started_at_ms: None,
    }
}

fn runs(id: &str, command: &str, status: ItemStatus) -> Item {
    let input = json!({ "command": command });
    step(id, "Bash", ToolKind::Command, input, status)
}

fn after(steps: &[Item]) -> ShellPlace {
    let mut place = ShellPlace::new(shell(true), false);
    steps.iter().for_each(|step| place.note(step));
    place
}

const ENDS: [ItemStatus; 3] = [
    ItemStatus::Completed,
    ItemStatus::Failed,
    ItemStatus::Declined,
];

#[test]
fn a_step_counts_until_it_is_read() {
    use ItemStatus::{Completed, InProgress};
    let id = |id: &str| ItemId::from(id.to_owned());
    let may = |place: &ShellPlace, asked: &str| place.may_have_left(Some(&id(asked)));
    let unsaid = step("1", "Bash", ToolKind::Command, json!({}), InProgress);
    let mut place = after(&[unsaid]);
    assert!(may(&place, "2"), "it doesn't say yet what it runs");
    assert!(!may(&place, "1"), "the one that is asked about");
    assert!(place.may_have_left(None));
    place.note(&runs("1", "ls", InProgress));
    assert!(!may(&place, "2"));
    place.note(&runs("1", "ls", Completed));
    assert!(!place.has_left());
    place.note(&runs("2", "cd x", InProgress));
    assert!(may(&place, "3") && !place.has_left());
    place.note(&runs("2", "cd x", Completed));
    place.note(&runs("3", "cd /p/my-app", Completed));
    assert!(may(&place, "2"), "for the rest of the chat");

    // Its end no longer says what it was.
    let place = after(&[
        runs("1", "cd x", InProgress),
        step("1", "", ToolKind::Other, json!({}), Completed),
    ]);
    assert!(place.has_left());
    let many: Vec<_> = (0..=MAX_OPEN)
        .map(|n| runs(&n.to_string(), "cd x", InProgress))
        .collect();
    assert!(!after(&many[1..]).has_left() && after(&many).has_left());
}

#[test]
fn it_has_left_however_the_step_ended() {
    for end in ENDS {
        assert!(after(&[runs("1", "cd x && ls", end)]).has_left());
        // Going back there changes nothing, and may not have happened.
        let back = [
            runs("1", "cd x", ItemStatus::Completed),
            runs("2", "cd /p/my-app && ls", end),
        ];
        assert!(after(&back).has_left(), "{end:?}");
        assert!(!after(&back[1..]).has_left(), "{end:?}");
    }
}

#[test]
fn what_was_before_counts_too() {
    let ls = runs("1", "ls", ItemStatus::Completed);
    let mut place = after(&[]);
    assert!(place.wants_the_chat());
    place.note_old(Some(&ls));
    place.knows_the_chat();
    assert!(!place.has_left() && !place.wants_the_chat());
    // From another folder the same steps are others.
    place.look_from(shell(true));
    assert!(!place.wants_the_chat());
    place.look_from(shell(false));
    assert!(place.wants_the_chat());
    place.note_old(None);
    assert!(place.has_left(), "one that can't be read");
    assert!(!place.wants_the_chat(), "it is known already");
    assert!(ShellPlace::new(shell(true), true).may_have_left(None));
}

#[test]
fn other_steps_that_leave_the_folder() {
    let leaves = |tool: &str, kind, input| {
        after(&[step("1", tool, kind, input, ItemStatus::Completed)]).has_left()
    };
    for (tool, kind, input) in [
        ("EnterWorktree", ToolKind::Other, json!({})),
        ("ExitWorktree", ToolKind::Other, json!({ "action": "keep" })),
        ("Workflow", ToolKind::Other, json!({})),
        ("PowerShell", ToolKind::Other, json!({ "command": "ls" })),
        ("Run", ToolKind::Other, json!({ "command": "cd x" })),
        ("Run", ToolKind::Other, json!({ "cmd": ["cd", "x"] })),
        ("Run", ToolKind::Other, json!({ "CommandLine": "cd x" })),
        ("Run", ToolKind::Other, json!({ "command_line": "cd x" })),
        (
            "Run",
            ToolKind::Other,
            json!({ "command_line": "ls", "cmd": "cd x" }),
        ),
        (
            "Agent",
            ToolKind::Subagent,
            json!({ "prompt": "x", "isolation": "worktree" }),
        ),
        (
            "Agent",
            ToolKind::Subagent,
            json!({ "prompt": "x", "cwd": "/x" }),
        ),
        (
            "Agent",
            ToolKind::Subagent,
            json!({ "prompt": "x", "subagent_type": "mine" }),
        ),
        ("Agent", ToolKind::Subagent, json!({})),
        ("Agent", ToolKind::Subagent, json!("x")),
        ("Bash", ToolKind::Command, json!({})),
        ("Bash", ToolKind::Command, json!("ls")),
        ("Bash", ToolKind::Command, json!({ "command": 1 })),
        ("Bash", ToolKind::Command, json!({ "command": ["ls", 1] })),
        (
            "Bash",
            ToolKind::Command,
            json!({ "command": "ls", "cmd": "cd x" }),
        ),
        (
            "Shell",
            ToolKind::Command,
            json!({ "command": "Look", COMMAND_IS_TITLE: true }),
        ),
    ] {
        assert!(leaves(tool, kind, input.clone()), "{tool} {input}");
    }
    for (tool, kind, input) in [
        ("Agent", ToolKind::Subagent, json!({ "prompt": "x" })),
        (
            "Task",
            ToolKind::Subagent,
            json!({ "prompt": "x", "subagent_type": "Explore" }),
        ),
        ("BashOutput", ToolKind::Command, json!({ "bash_id": "1" })),
        ("KillShell", ToolKind::Command, json!({ "shell_id": "1" })),
        (
            "Shell",
            ToolKind::Command,
            json!({ "command": ["ls", "-l"] }),
        ),
        (
            "Shell",
            ToolKind::Command,
            json!({ "command": "ls", "cmd": "ls" }),
        ),
        ("Run", ToolKind::Other, json!({ "command": "ls" })),
        (
            "worktree.swift",
            ToolKind::FileRead,
            json!({ "file_path": "worktree.swift" }),
        ),
        (
            "ToolSearch",
            ToolKind::Search,
            json!({ "query": "worktree" }),
        ),
        ("Skill", ToolKind::Other, json!({ "skill": "x" })),
    ] {
        assert!(!leaves(tool, kind, input.clone()), "{tool} {input}");
    }
}

/// Whatever it is given, the reader comes to an end, and what follows a text
/// that stays is read too.
#[test]
fn any_text_is_read_to_its_end() {
    const PARTS: [&str; 40] = [
        "ls", "cd", "x", " ", " ", "\n", ";", "&", "&&", "|", "||", "(", ")", "$(", "${", "}", "$",
        "\"", "'", "`", "\\", "<", ">", "<<EOF", "<<'E'", "EOF", "E", "\n", "#", "=", "[[", "]]",
        "*", "!", "1", "@", "é", "$((", "))", "-",
    ];
    let mut seed = 7_u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize
    };
    for _ in 0..40_000 {
        let text: String = (0..next() % 14)
            .map(|_| PARTS[next() % PARTS.len()])
            .collect();
        for reads_notes in [true, false] {
            if reader::stays(&text, reads_notes) {
                // One more command that goes is seen from wherever it stands.
                let more = format!("{text}\ncd x");
                assert!(!reader::stays(&more, reads_notes), "{more}");
            }
        }
    }
}
