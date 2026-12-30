// Added for Aere Agents.
//! A key of the person's own that an agent takes once it runs: over its
//! standard input, right after `initialize` and before a chat is opened, or
//! it would open that with the account it is signed in with. It counts for
//! that process only, and the agent's own sign-in stays as it is.
//!
//! Antigravity 1.5.32 names the way itself: its `authMethods` have
//! `gemini-api-key`, "pass an API key in _meta.apiKey". `GEMINI_API_KEY` alone
//! does nothing there.

use loft_harness::SIGN_IN_KEY;
use loft_harness::hidden::holds_some_of;
use loft_protocol::{Pay, SecretString};
use serde_json::{Value, json};
use std::collections::HashMap;

/// Longer than this no agent says why it didn't take a key.
const LONGEST_WHY: usize = 200;

/// The key that `env` holds for the agent. It isn't started with it.
pub(crate) fn of(env: &HashMap<String, String>) -> Option<SecretString> {
    let key = env.get(SIGN_IN_KEY).filter(|key| !key.is_empty())?;
    Some(SecretString::new(key.clone()))
}

/// `env` as an agent is started with it.
pub(crate) fn left_out(env: &HashMap<String, String>) -> impl Iterator<Item = (&String, &String)> {
    env.iter().filter(|(name, _)| *name != SIGN_IN_KEY)
}

/// What hands `key` over, as the agent said in `init` that it takes one.
pub(crate) fn hands_over(init: &Value, key: &SecretString) -> Option<Value> {
    let ways = init["authMethods"].as_array()?;
    let way = ways
        .iter()
        .filter_map(|way| way["id"].as_str())
        .find(|id| {
            let id = id.to_lowercase();
            id.contains("api") && id.contains("key")
        })?;
    Some(json!({ "methodId": way, "_meta": { "apiKey": key.expose() } }))
}

pub(crate) fn takes_none(agent: &str) -> String {
    format!(
        "This version of {agent} can't use an API key. Update it in Settings ▸ AI Agents, or remove the key there."
    )
}

/// It didn't take `key`, and `said` why: never with the key in it.
pub(crate) fn refused(agent: &str, said: &str, key: &SecretString) -> String {
    let said = loft_harness::modes::line(said, LONGEST_WHY);
    match said.is_empty() || holds_some_of(&said, key) {
        true => format!("{agent} didn't take the API key."),
        false => format!("{agent} didn't take the API key: {said}"),
    }
}

/// What pays for a chat then.
pub(crate) fn pays() -> Pay {
    Pay::api_key().saved_in("Aere")
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "AIza-made-up-0123456789";

    #[test]
    fn a_key_goes_the_way_the_agent_names() {
        let key = SecretString::new(KEY);
        let init =
            json!({ "authMethods": [{ "id": "oauth-personal" }, { "id": "gemini-api-key" }] });
        let said = hands_over(&init, &key).unwrap();
        assert_eq!(said["methodId"], "gemini-api-key");
        assert_eq!(said["_meta"]["apiKey"], KEY);
        for none in [
            json!({}),
            json!({ "authMethods": [{ "id": "oauth-personal" }] }),
        ] {
            assert_eq!(hands_over(&none, &key), None);
        }
    }

    #[test]
    fn what_it_says_of_a_key_never_has_it() {
        let key = SecretString::new(KEY);
        let plain = "Antigravity didn't take the API key.";
        for said in ["", KEY, "no: AIza-made-up-01234…", "ends in 23456789"] {
            assert_eq!(refused("Antigravity", said, &key), plain, "{said}");
        }
        assert_eq!(
            refused("Antigravity", "It has expired.", &key),
            "Antigravity didn't take the API key: It has expired."
        );
    }

    #[test]
    fn the_agent_is_started_without_it() {
        let mut env = HashMap::from([("HOME".to_owned(), "/h".to_owned())]);
        assert!(of(&env).is_none());
        env.insert(SIGN_IN_KEY.into(), KEY.into());
        assert_eq!(of(&env).unwrap().expose(), KEY);
        assert_eq!(left_out(&env).count(), 1);
    }
}
