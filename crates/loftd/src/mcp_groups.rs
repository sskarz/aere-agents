// Added for Aere Agents.
//! One tool for many actions. A chat carries the list of its tools in every
//! request, so what each action takes isn't in it: `help` tells it, and so
//! does the answer to a call that doesn't fit.
//!
//! An action is called in the end as the tool it stands for (`click` of
//! `browser_act` is `browser_click`), so everything a call is checked for
//! holds here as it does there.

use crate::mcp::{text_result, tool};
use serde_json::{Map, Value, json};

struct Group {
    name: &'static str,
    /// Its description.
    says: &'static str,
    /// The tools behind its actions, with everything there is to say.
    tools: fn() -> Vec<Value>,
    /// What an action is called.
    action: fn(&str) -> Option<&str>,
    /// `tab` stands beside `args`.
    has_tabs: bool,
}

const GROUPS: [Group; 3] = [
    Group {
        name: "browser_act",
        says: "Run one action in this chat's browser: navigate, snapshot, click, fill, type, paste, press, select, hover, drag, scroll, upload, wait_for, dialog, back, forward, eval, screenshot, screenshot_diff, network, console, recording, emulate, webmcp, tabs, handoff, demonstrate, status. snapshot outlines the page, each element with its [ref=N] for the others. help lists what they take; help {\"about\": \"click\"} says all about one.",
        tools: crate::mcp::browser_actions,
        action: |tool| tool.strip_prefix("browser_"),
        has_tabs: true,
    },
    Group {
        name: "device",
        says: "Use this computer's iOS simulators and Android emulators, and phones plugged into it: list, boot, screenshot, tap, swipe, pinch, gesture, type, press, app, fold, settings, set, permission, push, shutdown. Points are pixels of the device's latest screenshot. help lists what they take.",
        tools: crate::mcp_devices::actions,
        action: |tool| tool.strip_prefix("device_"),
        has_tabs: false,
    },
    Group {
        name: "automation",
        says: "Prompts that Aere runs on a schedule, each run in a new chat: list, create, update, delete, run. help lists what they take.",
        tools: crate::mcp_automations::actions,
        action: |tool| {
            let name = tool.strip_suffix("_automation");
            name.or_else(|| tool.strip_suffix("_automations"))
        },
        has_tabs: false,
    },
];

pub(crate) fn tools() -> impl Iterator<Item = Value> {
    GROUPS.iter().map(|group| {
        let mut takes = json!({
            "action": { "type": "string" },
            "args": { "type": "object", "description": "What the action takes, by name.", "additionalProperties": true },
        });
        if group.has_tabs {
            takes["tab"] = json!({ "type": "string", "description": "Default: the tab used last." });
        }
        tool(group.name, group.says, takes, &["action"])
    })
}

/// Longest name of an action that is said back.
const MOST_SAID: usize = 40;

/// The call that `args` of the tool `name` stand for: the tool behind the
/// action, and its arguments. `Err` is what to answer instead: help, or what
/// is wrong. `None` when `name` isn't a tool with actions.
pub(crate) fn read(name: &str, args: &Value) -> Option<Result<(String, Value), Value>> {
    let group = GROUPS.iter().find(|group| group.name == name)?;
    Some(group.read(args))
}

impl Group {
    fn read(&self, args: &Value) -> Result<(String, Value), Value> {
        let wrong = |why: &str| text_result(why, true);
        let action = args.get("action").and_then(Value::as_str);
        let action = action.unwrap_or("help").trim();
        let mut given = match args.get("args") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(given)) => given.clone(),
            // Some agents write an object they have no fields for as text.
            Some(Value::String(text)) if text.trim().is_empty() => Map::new(),
            Some(Value::String(text)) => match serde_json::from_str(text) {
                Ok(Value::Object(given)) => given,
                _ => return Err(wrong("`args` has to be an object. Nothing was done.")),
            },
            Some(_) => return Err(wrong("`args` has to be an object. Nothing was done.")),
        };
        // Beside `args` instead of in it.
        for (key, value) in args.as_object().into_iter().flatten() {
            if key != "action" && key != "args" && !given.contains_key(key) {
                given.insert(key.clone(), value.clone());
            }
        }
        given.retain(|_, value| !value.is_null());

        let tools = (self.tools)();
        let find = |action: &str| {
            tools.iter().find(|tool| {
                let name = tool["name"].as_str().unwrap_or_default();
                (self.action)(name) == Some(action)
            })
        };
        if action == "help" {
            let about = given.get("about").and_then(Value::as_str).map(str::trim);
            return Err(match about.filter(|about| !about.is_empty()) {
                None => text_result(self.lists(&tools), false),
                Some(about) => match find(about) {
                    Some(tool) => text_result(self.details(tool), false),
                    None => wrong(&self.unknown(about, &tools)),
                },
            });
        }
        let Some(tool) = find(action) else {
            return Err(wrong(&self.unknown(action, &tools)));
        };
        let takes = &tool["inputSchema"]["properties"];
        if self.has_tabs && takes.get("tab").is_none() {
            given.remove("tab");
        }
        let missing = required(tool).find(|key| !given.contains_key(*key));
        let unknown = given.keys().find(|key| takes.get(key).is_none());
        let why = match (missing, unknown) {
            (Some(key), _) => format!("{action} needs `{key}`."),
            (None, Some(key)) => format!("{action} takes no `{}`.", short(key)),
            (None, None) => {
                let name = tool["name"].as_str().unwrap_or_default().to_owned();
                return Ok((name, Value::Object(given)));
            }
        };
        Err(wrong(&format!(
            "{why} Nothing was done.\n\n{}",
            self.details(tool)
        )))
    }

    fn name_of<'a>(&self, tool: &'a Value) -> &'a str {
        let name = tool["name"].as_str().unwrap_or_default();
        (self.action)(name).unwrap_or(name)
    }

    /// Every action with the names of what it takes.
    fn lists(&self, tools: &[Value]) -> String {
        let mut text = String::from("`?`: may be left out.");
        for tool in tools {
            let needed: Vec<&str> = required(tool).collect();
            let takes = tool["inputSchema"]["properties"].as_object();
            let takes: Vec<String> = (takes.into_iter().flatten())
                .filter(|(key, _)| !(self.has_tabs && *key == "tab"))
                .map(|(key, _)| match needed.contains(&key.as_str()) {
                    true => key.clone(),
                    false => format!("{key}?"),
                })
                .collect();
            text.push_str(&format!(
                "\n{} {{{}}}",
                self.name_of(tool),
                takes.join(", ")
            ));
        }
        text.push_str("\nhelp {about?}: all there is to say about one of them");
        text
    }

    fn details(&self, tool: &Value) -> String {
        let schema = &tool["inputSchema"];
        let needed: Vec<&str> = required(tool).collect();
        format!(
            "{}: {}\n\nargs: {}\nrequired: {}",
            self.name_of(tool),
            tool["description"].as_str().unwrap_or_default(),
            schema["properties"],
            if needed.is_empty() {
                "none".to_owned()
            } else {
                needed.join(", ")
            },
        )
    }

    fn unknown(&self, action: &str, tools: &[Value]) -> String {
        let names: Vec<&str> = tools.iter().map(|tool| self.name_of(tool)).collect();
        format!(
            "{} has no action `{}`. Nothing was done. Its actions: {}, help.",
            self.name,
            short(action),
            names.join(", ")
        )
    }
}

fn required(tool: &Value) -> impl Iterator<Item = &str> {
    let keys = tool["inputSchema"]["required"].as_array();
    keys.into_iter().flatten().filter_map(Value::as_str)
}

fn short(text: &str) -> String {
    let shown = text.chars().filter(|c| !c.is_control());
    shown.take(MOST_SAID).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, args: Value) -> (String, Value) {
        read(name, &args).unwrap().unwrap()
    }

    fn said(name: &str, args: Value) -> (String, bool) {
        let said = read(name, &args).unwrap().unwrap_err();
        let text = said["content"][0]["text"].as_str().unwrap().to_owned();
        (text, said["isError"] == true)
    }

    #[test]
    fn an_action_is_the_tool_it_stands_for() {
        for (name, args, tool, takes) in [
            (
                "browser_act",
                json!({"action": "click", "args": {"ref": 3}}),
                "browser_click",
                json!({"ref": 3}),
            ),
            (
                "browser_act",
                json!({"action": "snapshot"}),
                "browser_snapshot",
                json!({}),
            ),
            (
                "browser_act",
                json!({"action": "back", "args": {}, "tab": "docs"}),
                "browser_back",
                json!({"tab": "docs"}),
            ),
            (
                "browser_act",
                json!({"action": "network", "args": {"action": "start"}}),
                "browser_network",
                json!({"action": "start"}),
            ),
            (
                "browser_act",
                json!({"action": "execute", "args": {"script": "1"}}),
                "browser_execute",
                json!({"script": "1"}),
            ),
            (
                "device",
                json!({"action": "list"}),
                "device_list",
                json!({}),
            ),
            (
                "device",
                json!({"action": "tap", "args": {"id": "ios:A", "x": 1, "y": 2}}),
                "device_tap",
                json!({"id": "ios:A", "x": 1, "y": 2}),
            ),
            (
                "automation",
                json!({"action": "list"}),
                "list_automations",
                json!({}),
            ),
            (
                "automation",
                json!({"action": "run", "args": {"automation": "Daily"}}),
                "run_automation",
                json!({"automation": "Daily"}),
            ),
        ] {
            assert_eq!(call(name, args), (tool.to_owned(), takes), "{tool}");
        }
        for other in ["browser_click", "list_threads", "secret", "browser"] {
            assert!(
                read(other, &json!({"action": "click"})).is_none(),
                "{other}"
            );
        }
    }

    #[test]
    fn a_tab_is_let_be_where_there_is_none_to_name() {
        let args = json!({"action": "status", "tab": "docs"});
        assert_eq!(
            call("browser_act", args),
            ("browser_status".to_owned(), json!({}))
        );
        let (text, _) = said("device", json!({"action": "list", "tab": "docs"}));
        assert!(text.starts_with("list takes no `tab`."), "{text}");
    }

    #[test]
    fn what_agents_make_of_args_is_understood() {
        let takes = json!({"id": "a", "x": 1, "y": 2});
        for args in [
            json!({"action": "tap", "args": takes}),
            json!({"action": " tap ", "args": takes.to_string()}),
            json!({"action": "tap", "id": "a", "x": 1, "y": 2}),
            json!({"action": "tap", "args": {"id": "a", "x": 1, "y": 2, "hold_ms": null}, "id": "b"}),
        ] {
            assert_eq!(call("device", args.clone()).1, takes, "{args}");
        }
        assert_eq!(
            call("device", json!({"action": "list", "args": ""})).1,
            json!({})
        );
        for args in [json!([1]), json!("tap"), json!("[1]"), json!(7)] {
            let (text, wrong) = said("device", json!({"action": "list", "args": args}));
            assert!(wrong && text.contains("has to be an object"), "{text}");
        }
    }

    #[test]
    fn a_call_that_does_not_fit_is_told_what_does() {
        let (text, wrong) = said(
            "device",
            json!({"action": "tap", "args": {"id": "a", "x": 1}}),
        );
        assert!(
            wrong && text.starts_with("tap needs `y`. Nothing was done."),
            "{text}"
        );
        assert!(text.contains("hold_ms"), "{text}");
        // An empty value isn't one.
        let (text, _) = said(
            "browser_act",
            json!({"action": "navigate", "args": {"url": null}}),
        );
        assert!(text.starts_with("navigate needs `url`."), "{text}");
        let (text, wrong) = said(
            "browser_act",
            json!({"action": "click", "args": {"element": "Save"}}),
        );
        assert!(
            wrong && text.starts_with("click takes no `element`."),
            "{text}"
        );
        assert!(text.contains("selector"), "{text}");
        let long = "x\u{1b}".repeat(500);
        for action in ["jump", "browser_click", "", &long] {
            let (text, wrong) = said("browser_act", json!({"action": action}));
            assert!(wrong && text.contains("has no action"), "{text}");
            assert!(text.contains("click") && text.len() < 600, "{text}");
            assert!(!text.contains('\u{1b}'));
        }
    }

    #[test]
    fn help_is_there_for_each_action_the_tool_names() {
        for group in &GROUPS {
            let (all, wrong) = said(group.name, json!({"action": "help"}));
            assert!(!wrong);
            assert_eq!(said(group.name, json!({})).0, all);
            for tool in (group.tools)() {
                let action = group.name_of(&tool);
                assert_ne!(action, "help");
                assert!(all.contains(&format!("\n{action} {{")), "{action}: {all}");
                // (`execute` has a tool of its own.)
                let is_named = (group
                    .says
                    .split(|c: char| !c.is_ascii_lowercase() && c != '_'))
                .any(|word| word == action);
                assert!(is_named || action == "execute", "{action}");
                let about = json!({"action": "help", "args": {"about": action}});
                let (text, wrong) = said(group.name, about);
                assert!(!wrong && text.starts_with(&format!("{action}: ")), "{text}");
                assert!(
                    text.contains(tool["description"].as_str().unwrap()),
                    "{action}"
                );
            }
        }
        let (all, _) = said("browser_act", json!({"action": "help"}));
        assert!(all.contains("\nnavigate {url}\n"), "{all}");
        assert!(all.contains("\nsnapshot {within?}\n"), "{all}");
        assert!(all.len() < 2_500, "{}", all.len());
        let (text, wrong) = said("device", json!({"action": "help", "about": "jump"}));
        assert!(wrong && text.contains("no action `jump`"), "{text}");
    }
}
