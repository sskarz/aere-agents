// Changed for Aere Agents: new here.
//! What the person gave a project, as agents that speak ACP take it.
//! OpenCode reads it from its inline settings; Antigravity and whoever says
//! it works in more than one folder are told as the conversation opens.
//! Checked with OpenCode 1.19.6 and 2.6.7.

use loft_harness::Given;
use loft_harness::brought::from_text;
use serde_json::{Map, Value, json};
use std::path::Path;

/// Settings as JSON, which OpenCode adds to those of its files.
pub const OPENCODE_CONFIG: &str = "OPENCODE_CONFIG_CONTENT";

/// Whether OpenCode can be let into `folder`: in its rules some of these
/// stand for any letters, so it would be let into others too, and what comes
/// after the others it fills in.
pub fn is_plain(folder: &Path) -> bool {
    let folder = folder.to_string_lossy();
    !["*", "?", "{env:", "{file:"]
        .iter()
        .any(|odd| folder.contains(odd))
}

/// The project's words and skills, and `rules` about folders (added to those
/// they are given), beside what `theirs` (the variable as the person has it)
/// says. `None`: it isn't JSON, or says something else there than expected,
/// so it stays as it is.
///
/// Written as version 1 has it, which version 2 takes too. But where theirs
/// is as version 2 has it, so is ours.
pub fn opencode_config(
    given: &Given,
    rules: impl FnOnce(&str) -> String,
    theirs: Option<&str>,
) -> Option<String> {
    let theirs = theirs.map(str::trim).filter(|t| !t.is_empty());
    let mut config: Map<String, Value> = match theirs {
        Some(theirs) => match from_text(theirs)? {
            Value::Object(theirs) => theirs,
            _ => return None,
        },
        None => Map::new(),
    };
    let add = |to: &mut Map<String, Value>, key: &str, path: &Path| {
        let list = to.entry(key).or_insert_with(|| json!([]));
        list.as_array_mut()?.push(json!(path));
        Some(())
    };
    if let Some(file) = given.instructions.as_ref().and_then(|i| i.file.as_ref()) {
        add(&mut config, "instructions", file)?;
    }
    if let Some(skills) = &given.skills {
        match config.entry("skills").or_insert_with(|| json!({})) {
            // As version 2 writes it.
            Value::Array(list) => list.push(json!(skills.folder)),
            Value::Object(skill_settings) => add(skill_settings, "paths", &skills.folder)?,
            _ => return None,
        }
    }
    if !given.without.is_empty() {
        let mcp = config.entry("mcp").or_insert_with(|| json!({}));
        let is_new = crate::own::has_new_form(mcp);
        let mcp = match is_new {
            true => &mut mcp["servers"],
            false => mcp,
        };
        // A whole entry in the place of theirs: that it is off alone counts
        // for nothing (2.6.1).
        let off = match is_new {
            true => json!({ "type": "local", "command": ["true"], "disabled": true }),
            false => json!({ "type": "local", "command": ["true"], "enabled": false }),
        };
        let mcp = mcp.as_object_mut()?;
        mcp.extend(given.without.iter().map(|name| (name.clone(), off.clone())));
    }
    if let Some(list) = config.get_mut("permissions") {
        let rules: Map<String, Value> = serde_json::from_str(&rules("")).ok()?;
        let list = list.as_array_mut()?;
        // The last one that fits counts: theirs over what we allow, and what
        // we close over all.
        let mut opens = Vec::new();
        for (action, rules) in &rules {
            for (resource, effect) in rules.as_object().into_iter().flatten() {
                let to = if effect == "allow" {
                    &mut opens
                } else {
                    &mut *list
                };
                to.push(json!({ "action": action, "resource": resource, "effect": effect }));
            }
        }
        list.splice(0..0, opens);
    } else {
        let theirs = config.get("permission").map(Value::to_string);
        let rules = serde_json::from_str(&rules(&theirs.unwrap_or_default())).ok()?;
        config.insert("permission".into(), rules);
    }
    Some(Value::Object(config).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use loft_harness::given::{Instructions, Skills};

    fn added(theirs: Option<&str>) -> Option<Value> {
        let given = Given {
            has_new_folders: false,
            plugins: Vec::new(),
            without: vec!["one".into()],
            instructions: Some(Instructions {
                text: "Use tabs.".into(),
                file: Some("/x/i.md".into()),
            }),
            folders: vec![],
            skills: Some(Skills {
                root: "/x/s".into(),
                folder: "/x/s/.agents/skills".into(),
            }),
        };
        let rules = |theirs: &str| match theirs {
            "" => r#"{"open*":{"/b":"allow"},"read*":{"/a":"deny"}}"#.to_owned(),
            theirs => format!(r#"{{"was":{theirs},"read*":{{"/a":"deny"}}}}"#),
        };
        let config = opencode_config(&given, rules, theirs)?;
        Some(serde_json::from_str(&config).unwrap())
    }

    #[test]
    fn opencode_gets_it_beside_what_the_person_has() {
        let rule = json!({ "/a": "deny" });
        let off = json!({ "type": "local", "command": ["true"], "enabled": false });
        let ours = json!({ "instructions": ["/x/i.md"], "mcp": { "one": off },
            "skills": { "paths": ["/x/s/.agents/skills"] },
            "permission": { "open*": { "/b": "allow" }, "read*": rule } });
        assert_eq!(added(None), Some(ours.clone()));
        assert_eq!(added(Some(" ")), Some(ours));
        let theirs = r#"{ "model": "m", "instructions": ["a.md"], "skills": { "urls": ["u"], "paths": ["p"] } }"#;
        assert_eq!(
            added(Some(theirs)),
            Some(json!({ "model": "m", "instructions": ["a.md", "/x/i.md"],
                "skills": { "urls": ["u"], "paths": ["p", "/x/s/.agents/skills"] },
                "mcp": { "one": off },
                "permission": { "open*": { "/b": "allow" }, "read*": rule } }))
        );
        assert_eq!(
            added(Some(r#"{ "permission": "ask" }"#)).unwrap()["permission"],
            json!({ "was": "ask", "read*": rule })
        );
        assert_eq!(
            added(Some(r#"{ "permissions": [1] }"#)).unwrap()["permissions"],
            json!([
                { "action": "open*", "resource": "/b", "effect": "allow" },
                1,
                { "action": "read*", "resource": "/a", "effect": "deny" },
            ])
        );
        // A server that is off, in the place of theirs and as theirs are written.
        let theirs = r#"{ "mcp": { "one": { "type": "remote", "url": "u" }, "two": 2 } }"#;
        assert_eq!(
            added(Some(theirs)).unwrap()["mcp"],
            json!({ "one": off, "two": 2 })
        );
        let theirs = r#"{ "mcp": { "timeout": 1, "servers": { "two": 2 } } }"#;
        let off = json!({ "type": "local", "command": ["true"], "disabled": true });
        assert_eq!(
            added(Some(theirs)).unwrap()["mcp"],
            json!({ "timeout": 1, "servers": { "two": 2, "one": off } })
        );
        // As OpenCode reads it, comments too.
        let theirs = "{ // mine\n \"model\": \"m\", }";
        assert_eq!(added(Some(theirs)).unwrap()["model"], "m");
        assert_eq!(
            added(Some(r#"{ "skills": ["p"] }"#)).unwrap()["skills"],
            json!(["p", "/x/s/.agents/skills"])
        );
        // Theirs stays whole when it can't be added to.
        for theirs in [
            "{ \"model\" }",
            "[]",
            r#"{ "instructions": "a.md" }"#,
            r#"{ "skills": true }"#,
            r#"{ "mcp": 1 }"#,
            r#"{ "permissions": "ask" }"#,
            r#"{ "skills": { "paths": "p" } }"#,
        ] {
            assert_eq!(added(Some(theirs)), None, "{theirs}");
        }
    }
}
