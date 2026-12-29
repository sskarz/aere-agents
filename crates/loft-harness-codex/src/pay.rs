// Changed for Aere Agents: new here.
//! What pays for Codex's replies, as it says to `account/read`. Only its own
//! sign-in counts: a key in the environment is left alone.

use loft_protocol::Pay;
use serde_json::Value;

/// The provider whose account `account/read` is about.
const OWN: &str = "openai";

/// `provider`: where the models of a session come from, if it said so.
/// `None`: it isn't known who pays.
pub fn read(answer: &Value, provider: Option<&str>) -> Option<Pay> {
    // With another provider's models the account isn't used.
    if provider.is_some_and(|provider| provider != OWN)
        || answer["requiresOpenaiAuth"] == Value::Bool(false)
    {
        return None;
    }
    let account = &answer["account"];
    match account["type"].as_str()? {
        "chatgpt" => Some(
            account["planType"]
                .as_str()
                .and_then(plan)
                .unwrap_or_else(|| Pay::named_plan("ChatGPT plan")),
        ),
        "apiKey" => Some(Pay::api_key().saved_in("Codex")),
        "amazonBedrock" => Some(Pay::balance("AWS Bedrock")),
        "gcp" => Some(Pay::balance("Google Vertex AI")),
        _ => None,
    }
}

/// "plus", "edu_plus". Not those that are more of a code than a name
/// ("self_serve_business_usage_based", "ent26").
fn plan(said: &str) -> Option<Pay> {
    let words: Vec<&str> = said.split('_').collect();
    let is_name = |word: &&str| {
        (2..=10).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_lowercase())
    };
    if said == "unknown" || words.len() > 2 || !words.iter().all(is_name) {
        return None;
    }
    let words = words.iter().map(|w| w[..1].to_uppercase() + &w[1..]);
    Pay::plan(&words.collect::<Vec<_>>().join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// As Codex 0.180.0's own schema has them.
    #[test]
    fn plans_keys_and_neither() {
        let name = |plan: &str| {
            let account = json!({"account": {"type": "chatgpt", "planType": plan,
                "email": "a@example.com"}, "requiresOpenaiAuth": true});
            read(&account, None).unwrap().name
        };
        assert_eq!(name("plus"), "Plus plan");
        assert_eq!(name("edu_plus"), "Edu Plus plan");
        assert_eq!(name("self_serve_business_usage_based"), "ChatGPT plan");
        assert_eq!(name("ent26"), "ChatGPT plan");
        assert_eq!(name("unknown"), "ChatGPT plan");
        assert_eq!(name(""), "ChatGPT plan");
        let key = json!({"account": {"type": "apiKey"}, "requiresOpenaiAuth": true});
        let saved = Pay::api_key().saved_in("Codex");
        assert_eq!(read(&key, Some("openai")), Some(saved));
        let nobody = json!({"account": null, "requiresOpenaiAuth": true});
        assert_eq!(read(&nobody, None), None);
    }

    #[test]
    fn another_providers_models_are_not_on_the_account() {
        let key = json!({"account": {"type": "apiKey"}, "requiresOpenaiAuth": true});
        assert_eq!(read(&key, Some("ollama")), None);
        let other = json!({"account": {"type": "apiKey"}, "requiresOpenaiAuth": false});
        assert_eq!(read(&other, None), None);
    }
}
