//! What Codex's own reviewer held back. In Auto, Codex checks by itself what
//! it wants to do outside its sandbox, and goes on without what the reviewer
//! refuses (`item/autoApprovalReview/completed`, status `denied`; codex-cli
//! 0.180.0). Allowed by the person, the same review goes back to it
//! (`thread/approveGuardianDeniedAction`, what `/approve` in its terminal
//! sends), and it may then try that very thing again. That starts no turn: a
//! message has to follow.

use crate::translate::{changes_text, removed_by, str_at, whole_command};
use loft_harness::HarnessEvent;
use loft_protocol::{MAX_HELD_CHARS, RequestKind};
use serde_json::{Map, Value, json};

/// The longest review that is kept for an answer, with what it is about.
pub(crate) const MAX_REVIEW: usize = 64 * 1024;

/// What the steps under way are about: a review only names them.
pub(crate) struct Step<'a> {
    pub changes: Option<&'a [Value]>,
    /// What an MCP tool would be sent, or the command that something would be
    /// typed into.
    pub sent: Option<&'a Value>,
}

/// Whether a finished review refused what it was about.
pub(crate) fn is_refusal(p: &Value) -> bool {
    p.pointer("/review/status").and_then(Value::as_str) == Some("denied")
}

/// The refused step for the person, `None` when it can't be shown whole.
/// `thread`: the conversation that is told when they allow it.
pub(crate) fn held(p: &Value, step: &Step, thread: &str) -> Option<HarnessEvent> {
    let action = p.get("action")?;
    let text = |key: &str| {
        let text = action.get(key).and_then(Value::as_str);
        text.filter(|text| !text.trim().is_empty())
    };
    let shell = |command: String| {
        let mut input = json!({ "command": command });
        if let Some(cwd) = text("cwd") {
            input["cwd"] = json!(cwd);
        }
        (format!("Shell: {command}"), "Shell".to_owned(), input)
    };
    let mut kind = RequestKind::ToolApproval;
    let mut diff = None;
    // What of the step Codex isn't told with the yes: its approval names
    // only the files, or the tool.
    let mut covers = None;
    let (title, tool, input) = match text("type")? {
        "command" => shell(text("command").map(|_| whole_command(action))?),
        "execve" => {
            let words = action.get("argv").and_then(Value::as_array)?;
            let words: Option<Vec<&str>> = words.iter().map(Value::as_str).collect();
            let (words, program) = (words?, text("program")?);
            let (called, rest) = words.split_first()?;
            let file = |path: &str| path.rsplit('/').next().map(str::to_owned);
            // Some programs do what the name they are called by says.
            let name: &[&str] = if file(called) == file(program) {
                &[]
            } else {
                &["exec", "-a", called]
            };
            let all = name.iter().chain([&program]).chain(rest).copied();
            shell(shlex::try_join(all).ok()?)
        }
        "writeStdin" => (
            "Type into a running command".to_owned(),
            "write_stdin".to_owned(),
            json!({ "text": text("stdin")?, "into": step.sent?.as_str()?, "cwd": text("cwd") }),
        ),
        "applyPatch" => {
            let changes = step.changes?;
            let files = action.get("files").and_then(Value::as_array)?;
            let files: Option<Vec<&str>> = files.iter().map(Value::as_str).collect();
            kind = RequestKind::FileChangeApproval;
            // Only what is shown: all the files, and all of what changes.
            let is_shown = |file: &&str| changes.iter().any(|c| str_at(c, "/path") == **file);
            let text = changes_text(changes);
            if text.is_cut || !files.as_ref()?.iter().all(is_shown) {
                return None;
            }
            diff = Some(text.text);
            covers = Some("any change to these files");
            let (title, mut input) = match files?.as_slice() {
                [] => return None,
                [one] => ((*one).to_owned(), json!({ "file_path": one })),
                all @ [first, rest @ ..] => (
                    format!("{first} +{} more", rest.len()),
                    json!({ "files": all }),
                ),
            };
            let removes = removed_by(changes);
            if !removes.is_empty() {
                input["removes"] = json!(removes);
            }
            (format!("Edit: {title}"), "Edit".to_owned(), input)
        }
        "networkAccess" => {
            let host = text("host")?;
            let port = action.get("port").and_then(Value::as_u64);
            let port = port.map(|port| format!(":{port}")).unwrap_or_default();
            let mut input = json!({ "host": format!("{host}{port}") });
            if let Some(protocol) = text("protocol") {
                input["protocol"] = json!(protocol);
            }
            (format!("Network: {host}{port}"), "Network".into(), input)
        }
        "mcpToolCall" => {
            let (server, name) = (text("server")?, text("toolName")?);
            covers = Some("this tool, whatever is sent to it");
            (
                format!("MCP: {} · {name}", text("connectorName").unwrap_or(server)),
                format!("mcp__{server}__{name}"),
                step.sent?.clone(),
            )
        }
        "requestPermissions" => {
            let wanted = action.get("permissions").filter(|v| v.is_object())?;
            (
                "More permissions".to_owned(),
                "request_permissions".to_owned(),
                wanted.clone(),
            )
        }
        _ => return None,
    };
    let shown = input.to_string().chars().count() + diff.as_ref().map_or(0, |d| d.chars().count());
    if shown > MAX_HELD_CHARS {
        return None;
    }
    let event = review(p, action)?;
    let mut detail = json!({ "tool": tool, "input": input });
    let why = str_at(p, "/review/rationale");
    if !why.trim().is_empty() {
        detail["decision_reason"] = json!(why);
    }
    if let Some(diff) = diff {
        detail["diff"] = json!(diff);
    }
    if let Some(covers) = covers {
        detail["covers"] = json!(covers);
    }
    // Refusals don't hold Codex up: many could come.
    if title.len() + detail.to_string().len() + event.to_string().len() > MAX_REVIEW {
        return None;
    }
    Some(HarnessEvent::HeldBack {
        kind,
        title,
        detail,
        approval: json!({ "threadId": thread, "event": event }),
    })
}

/// The review as `thread/approveGuardianDeniedAction` takes it: the same one
/// in Codex's older spelling (`turn_id`, `apply_patch`).
fn review(p: &Value, action: &Value) -> Option<Value> {
    let id = str_at(p, "/reviewId");
    if id.is_empty() {
        return None;
    }
    let mut event = json!({ "id": id, "status": "denied" });
    for (from, keys) in [
        (
            p,
            &[
                "turnId",
                "startedAtMs",
                "completedAtMs",
                "targetItemId",
                "decisionSource",
            ][..],
        ),
        (
            p.get("review")?,
            &["riskLevel", "userAuthorization", "rationale"][..],
        ),
    ] {
        for key in keys {
            if let Some(value) = from.get(key).filter(|v| !v.is_null()) {
                event[snake(key)] = value.clone();
            }
        }
    }
    let mut action = snake_keys(action);
    for key in ["type", "source", "protocol"] {
        if let Some(value) = action.get(key).and_then(Value::as_str).map(snake) {
            action[key] = json!(value);
        }
    }
    // Two it spells differently inside: a folder as an address, and files by
    // `entries` alone (it says them twice).
    if action["type"] == "write_stdin" {
        let folder = action.get("cwd").and_then(Value::as_str)?;
        action["cwd"] = json!(file_address(folder)?);
    }
    if let Some(files) = action
        .pointer_mut("/permissions/file_system")
        .and_then(Value::as_object_mut)
    {
        if files.get("entries").is_some_and(Value::is_array) {
            files.remove("read");
            files.remove("write");
        } else {
            files.remove("entries");
        }
    }
    event["action"] = action;
    Some(event)
}

/// `/my work` or `C:\\work` as Codex writes a `file:` address.
fn file_address(path: &str) -> Option<String> {
    let is_drive = path.as_bytes().get(1..3) == Some(b":\\");
    let path = match path {
        _ if is_drive => format!("/{}", path.replace('\\', "/")),
        path if path.starts_with('/') => path.to_owned(),
        _ => return None,
    };
    let mut address = "file://".to_owned();
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~/:".contains(&byte) {
            address.push(byte.into());
        } else {
            address.push_str(&format!("%{byte:02X}"));
        }
    }
    Some(address)
}

fn snake_keys(value: &Value) -> Value {
    match value {
        Value::Object(all) => {
            let all = all.iter().map(|(k, v)| (snake(k), snake_keys(v)));
            Value::Object(all.collect::<Map<_, _>>())
        }
        Value::Array(all) => all.iter().map(snake_keys).collect(),
        other => other.clone(),
    }
}

fn snake(word: &str) -> String {
    let mut out = String::with_capacity(word.len() + 4);
    for c in word.chars() {
        if c.is_ascii_uppercase() {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(action: Value) -> Value {
        json!({
            "threadId": "sub", "turnId": "t1", "reviewId": "r1", "targetItemId": "i1",
            "startedAtMs": 1, "completedAtMs": 2, "decisionSource": "agent",
            "review": { "status": "denied", "riskLevel": "high", "userAuthorization": "low",
                        "rationale": "It sends your work away." },
            "action": action,
        })
    }

    const NOTHING: Step = Step {
        changes: None,
        sent: None,
    };

    #[test]
    fn a_refused_command_is_shown_and_goes_back_in_the_older_spelling() {
        let p = refused(json!({ "type": "command", "source": "unifiedExec",
            "command": "/bin/zsh -lc 'git push'", "cwd": "/repo" }));
        assert!(is_refusal(&p));
        let Some(HarnessEvent::HeldBack {
            kind,
            title,
            detail,
            approval,
        }) = held(&p, &NOTHING, "main")
        else {
            panic!("not shown");
        };
        assert_eq!(kind, RequestKind::ToolApproval);
        assert_eq!(title, "Shell: git push");
        assert_eq!(
            detail,
            json!({ "tool": "Shell", "input": { "command": "git push", "cwd": "/repo" },
                    "decision_reason": "It sends your work away." })
        );
        // The conversation is told, not the helper that tried it.
        assert_eq!(
            approval,
            json!({ "threadId": "main", "event": {
                "id": "r1", "status": "denied", "turn_id": "t1", "target_item_id": "i1",
                "started_at_ms": 1, "completed_at_ms": 2, "decision_source": "agent",
                "risk_level": "high", "user_authorization": "low",
                "rationale": "It sends your work away.",
                "action": { "type": "command", "source": "unified_exec",
                            "command": "/bin/zsh -lc 'git push'", "cwd": "/repo" },
            }})
        );
    }

    #[test]
    fn each_kind_of_action_says_what_a_yes_allows() {
        let changes = [json!({ "path": "/etc/hosts", "kind": { "type": "update" }, "diff": "+x" })];
        let arguments = json!({ "to": "Ann" });
        let running = json!("python3");
        for (action, title, input) in [
            (
                json!({ "type": "execve", "source": "shell", "program": "/bin/rm",
                        "argv": ["rm", "a b"], "cwd": "/repo" }),
                "Shell: /bin/rm 'a b'",
                json!({ "command": "/bin/rm 'a b'", "cwd": "/repo" }),
            ),
            // One program does what each of its names says.
            (
                json!({ "type": "execve", "source": "shell", "program": "/bin/busybox",
                        "argv": ["rm", "-rf", "x"], "cwd": "/repo" }),
                "Shell: exec -a rm /bin/busybox -rf x",
                json!({ "command": "exec -a rm /bin/busybox -rf x", "cwd": "/repo" }),
            ),
            (
                json!({ "type": "writeStdin", "approvalId": "a", "processId": "1",
                        "stdin": "yes\n", "cwd": "/repo" }),
                "Type into a running command",
                json!({ "text": "yes\n", "into": "python3", "cwd": "/repo" }),
            ),
            (
                json!({ "type": "applyPatch", "cwd": "/repo", "files": ["/etc/hosts"] }),
                "Edit: /etc/hosts",
                json!({ "file_path": "/etc/hosts" }),
            ),
            (
                json!({ "type": "networkAccess", "target": "https://a.example:443",
                        "host": "a.example", "protocol": "https", "port": 443 }),
                "Network: a.example:443",
                json!({ "host": "a.example:443", "protocol": "https" }),
            ),
            (
                json!({ "type": "mcpToolCall", "server": "mail", "toolName": "send" }),
                "MCP: mail · send",
                arguments.clone(),
            ),
            (
                json!({ "type": "requestPermissions", "permissions": { "network": { "enabled": true } } }),
                "More permissions",
                json!({ "network": { "enabled": true } }),
            ),
        ] {
            let is_typed = action["type"] == "writeStdin";
            let p = refused(action);
            let step = Step {
                changes: Some(&changes),
                sent: Some(if is_typed { &running } else { &arguments }),
            };
            let Some(HarnessEvent::HeldBack {
                title: said,
                detail,
                ..
            }) = held(&p, &step, "main")
            else {
                panic!("not shown: {title}");
            };
            assert_eq!(said, title);
            assert_eq!(detail["input"], input, "{title}");
            // Codex's word for a yes to these names no more than that.
            let covers = detail.get("covers").and_then(Value::as_str);
            let expected = match title {
                "Edit: /etc/hosts" => Some("any change to these files"),
                "MCP: mail · send" => Some("this tool, whatever is sent to it"),
                _ => None,
            };
            assert_eq!(covers, expected, "{title}");
        }
    }

    /// Codex-cli 0.180.0 took each of these and says no to any other spelling.
    #[test]
    fn what_codex_spells_differently_goes_back_its_way() {
        let running = json!("python3");
        let step = Step {
            changes: None,
            sent: Some(&running),
        };
        let back = |action| {
            let Some(HarnessEvent::HeldBack { approval, .. }) =
                held(&refused(action), &step, "main")
            else {
                panic!("not shown");
            };
            approval["event"]["action"].clone()
        };
        let typed = |cwd| {
            back(
                json!({ "type": "writeStdin", "approvalId": "a", "processId": "1",
                         "stdin": "yes\n", "cwd": cwd }),
            )
        };
        assert_eq!(
            typed("/my work/é"),
            json!({ "type": "write_stdin", "approval_id": "a", "process_id": "1",
                    "stdin": "yes\n", "cwd": "file:///my%20work/%C3%A9" })
        );
        assert_eq!(typed(r"C:\work")["cwd"], "file:///C:/work");
        let entry = json!({ "path": { "type": "path", "path": "/data" }, "access": "write" });
        let more = |files| {
            let action = json!({ "type": "requestPermissions", "reason": null,
                                 "permissions": { "network": null, "fileSystem": files } });
            back(action)["permissions"]["file_system"].clone()
        };
        assert_eq!(
            more(json!({ "read": null, "write": ["/data"], "entries": [entry] })),
            json!({ "entries": [entry] })
        );
        assert_eq!(
            more(json!({ "read": ["/data"], "write": null })),
            json!({ "read": ["/data"], "write": null })
        );
        let network = back(json!({ "type": "networkAccess", "target": "a.example:1",
                                   "host": "a.example", "protocol": "socks5Tcp", "port": 1 }));
        assert_eq!(network["protocol"], "socks5_tcp");
    }

    #[test]
    fn what_cannot_be_shown_whole_is_not_offered() {
        for action in [
            json!({ "type": "command", "command": " " }),
            json!({ "type": "command", "command": "x".repeat(MAX_HELD_CHARS) }),
            json!({ "type": "execve", "program": "/bin/rm", "argv": ["rm", 1] }),
            json!({ "type": "execve", "program": "/bin/rm", "argv": [] }),
            json!({ "type": "execve", "program": "/bin/rm" }),
            json!({ "type": "writeStdin", "approvalId": "a", "processId": "1",
                    "stdin": "yes\n", "cwd": "/repo" }),
            json!({ "type": "applyPatch", "files": ["/etc/hosts"] }),
            json!({ "type": "mcpToolCall", "server": "mail", "toolName": "send" }),
            json!({ "type": "requestPermissions" }),
            json!({ "type": "somethingNew", "command": "ls" }),
        ] {
            assert!(
                held(&refused(action.clone()), &NOTHING, "main").is_none(),
                "{action}"
            );
        }
    }

    #[test]
    fn a_change_is_offered_only_with_all_of_it_shown() {
        let change = |path: &str, diff: &str| json!({ "path": path, "kind": { "type": "update" }, "diff": diff });
        let is_offered = |files: Value, changes: &[Value]| {
            let step = Step {
                changes: Some(changes),
                sent: None,
            };
            let action = json!({ "type": "applyPatch", "cwd": "/repo", "files": files });
            held(&refused(action), &step, "main").is_some()
        };
        let (a, b) = (change("/repo/a", "+x"), change("/repo/b", "+y"));
        let both = json!(["/repo/a", "/repo/b"]);
        assert!(is_offered(both.clone(), &[a.clone(), b]));
        assert!(!is_offered(both, std::slice::from_ref(&a)));
        assert!(!is_offered(json!([]), &[a]));
        // As a patch that is asked about says it.
        for (kind, removes) in [
            (json!({ "type": "update" }), Value::Null),
            (json!({ "type": "delete" }), json!(["/repo/a"])),
            (
                json!({ "type": "update", "move_path": "/repo/c" }),
                json!(["/repo/a"]),
            ),
        ] {
            let changes = [json!({ "path": "/repo/a", "kind": kind, "diff": "-x" })];
            let step = Step {
                changes: Some(&changes),
                sent: None,
            };
            let p = refused(json!({ "type": "applyPatch", "files": ["/repo/a"] }));
            let Some(HarnessEvent::HeldBack { detail, .. }) = held(&p, &step, "main") else {
                panic!("not shown: {kind}");
            };
            assert_eq!(detail["input"]["removes"], removes, "{kind}");
        }
        let long = change("/repo/a", &"+x\n".repeat(10_000));
        assert!(!is_offered(json!(["/repo/a"]), &[long]));
    }
}
