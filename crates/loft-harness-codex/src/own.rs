// Changed for Aere Agents: new here.
//! The MCP servers in the person's own settings for Codex (`config.toml`),
//! read and changed through its app server: it keeps the rest of the file as
//! it is, changes only what it was asked about, and no key is on a command
//! line. Checked with 0.180.0.

use crate::{Call, Limit, with_app_server};
use anyhow::{Context as _, Result, bail, ensure};
use loft_harness::own::{OwnServer, Words};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(20);

const WORDS: Words = Words {
    agent: "Codex",
    url: "url",
    environment: "env",
    headers: "http_headers",
    program: None,
    web: None,
    is_one_list: false,
};

/// The person's own settings, without those of an administrator or a folder,
/// and which version of them it is.
fn settings(call: &mut Call) -> Result<(Value, Value)> {
    let read = json!({ "includeLayers": true, "excludeOrigins": true });
    let mut said = call("config/read", read)??;
    let layers = said["layers"].as_array_mut().context("no settings")?;
    let is_theirs =
        |layer: &&mut Value| layer["name"]["type"] == "user" && layer["name"]["profile"].is_null();
    // (One without the file has none.)
    let layer = layers.iter_mut().find(is_theirs);
    Ok(layer.map_or((Value::Null, Value::Null), |layer| {
        (layer["config"].take(), layer["version"].take())
    }))
}

pub fn servers(binary: &Path, env: &HashMap<String, String>) -> Result<Vec<OwnServer>> {
    with_app_server(binary, env, Limit::All(WAIT), |call| {
        let (settings, _) = settings(call)?;
        Ok(WORDS.servers(&settings["mcp_servers"]))
    })
}

/// Puts `server` there, or takes that very one out.
pub fn change(
    binary: &Path,
    env: &HashMap<String, String>,
    server: &OwnServer,
    is_added: bool,
) -> Result<()> {
    let name = &server.name;
    let odd = |c: char| c == '"' || c == '\\' || c.is_control();
    ensure!(
        !name.is_empty() && !name.contains(odd),
        "Codex can’t have a server of that name."
    );
    with_app_server(binary, env, Limit::All(WAIT), |call| {
        let (settings, version) = settings(call)?;
        let there = settings["mcp_servers"].get(name);
        let is_it = || {
            let all = WORDS.servers(&settings["mcp_servers"]);
            all.contains(server)
        };
        match (is_added, there) {
            (true, Some(_)) => bail!("Codex already has another {name}."),
            (false, None) => return Ok(()),
            (false, Some(_)) if !is_it() => bail!("Codex has another {name} by now."),
            _ => {}
        }
        // (Refused if they changed since they were read.)
        let edit = json!({
            "keyPath": format!("mcp_servers.\"{name}\""),
            "mergeStrategy": "replace",
            "value": is_added.then(|| WORDS.entry(server)),
        });
        call(
            "config/batchWrite",
            json!({ "edits": [edit], "expectedVersion": version }),
        )??;
        Ok(())
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A stand-in for its app server, whose settings are a file: `has.json`
    /// is a layer, and what it is told to write goes into `told`.
    fn codex(dir: &Path, layer: &Value) -> std::path::PathBuf {
        std::fs::write(dir.join("has.json"), layer.to_string()).unwrap();
        let dir = dir.display();
        let script = format!(
            r#"#!/bin/sh
[ "$*" = app-server ] || exit 1
while read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"config/read"'*) echo "{{\"id\":$id,\"result\":{{\"config\":{{}},\"layers\":[{{\"name\":{{\"type\":\"system\"}},\"config\":{{\"mcp_servers\":{{\"admins\":{{\"command\":\"x\"}}}}}}}},$(cat '{dir}/has.json')]}}}}";;
    *'"config/batchWrite"'*) printf '%s\n' "$line" >> '{dir}/told'; echo "{{\"id\":$id,\"result\":{{}}}}";;
    *'"id"'*) echo "{{\"id\":$id,\"result\":{{}}}}";;
  esac
done
"#
        );
        let binary = std::path::PathBuf::from(format!("{dir}/codex"));
        loft_config::write_program(&binary, &script).unwrap();
        binary
    }

    fn env() -> HashMap<String, String> {
        HashMap::from([("PATH".to_owned(), "/usr/bin:/bin".to_owned())])
    }

    fn told(dir: &Path) -> Value {
        let told = std::fs::read_to_string(dir.join("told")).unwrap();
        std::fs::remove_file(dir.join("told")).unwrap();
        serde_json::from_str(&told).unwrap()
    }

    #[test]
    fn the_persons_own_are_read_and_changed_through_codex_itself() {
        let dir = tempfile::tempdir().unwrap();
        let one = json!({"command": "npx", "args": ["x"], "env": {"TOKEN": "sk-1"}});
        let web = json!({"url": "https://a.example", "bearer_token_env_var": "T"});
        let layer = json!({"name": {"type": "user", "profile": null}, "version": "v7",
            "config": {"mcp_servers": {"one": one, "web": web}}});
        let binary = codex(dir.path(), &layer);
        let all = servers(&binary, &env()).unwrap();
        let names: Vec<_> = all.iter().map(|one| &*one.name).collect();
        assert_eq!(names, ["one", "web"], "none of the administrator's");
        assert_eq!(all[0].obstacle, None);
        assert!(all[1].obstacle.as_ref().unwrap().contains("bearer_token"));

        change(&binary, &env(), &all[0], false).unwrap();
        let params = told(dir.path())["params"].take();
        assert_eq!(params["expectedVersion"], "v7");
        let edit =
            json!({"keyPath": "mcp_servers.\"one\"", "mergeStrategy": "replace", "value": null});
        assert_eq!(params["edits"], json!([edit]));

        // Never over one that is there, nor what isn't there.
        let named = |name: &str| OwnServer {
            name: name.into(),
            ..all[0].clone()
        };
        assert!(change(&binary, &env(), &all[0], true).is_err());
        change(&binary, &env(), &named("gone"), false).unwrap();
        // Another one took its name since it was read.
        assert!(change(&binary, &env(), &named("web"), false).is_err());
        assert!(change(&binary, &env(), &named("a\"b"), false).is_err());
        assert!(!dir.path().join("told").exists());

        change(&binary, &env(), &named("two.b"), true).unwrap();
        let edit = told(dir.path())["params"]["edits"][0].take();
        assert_eq!(edit["keyPath"], "mcp_servers.\"two.b\"");
        assert_eq!(edit["value"], one);
    }

    #[test]
    fn settings_that_cant_be_read_are_no_empty_ones() {
        let dir = tempfile::tempdir().unwrap();
        let binary = codex(dir.path(), &json!({}));
        assert!(servers(&binary, &env()).unwrap().is_empty());
        loft_config::write_program(&binary, "#!/bin/sh\nexit 1\n").unwrap();
        assert!(servers(&binary, &env()).is_err());
    }
}
