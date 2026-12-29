// Changed for Aere Agents: new here.
//! What pays for Claude Code's replies, as it says in its answer to
//! `initialize`. It names where a key or a token comes from, never the key.

use std::collections::HashMap;

use loft_protocol::{Pay, PayKind};
use serde_json::Value;

const KEY: &str = "ANTHROPIC_API_KEY";
const TOKEN: &str = "ANTHROPIC_AUTH_TOKEN";

/// Which of the variables that decide it Claude Code is started with. One
/// that isn't, and that Claude names, stands in a settings file.
#[derive(Debug, Default, Clone, Copy)]
pub struct Given {
    key: bool,
    token: bool,
}

impl Given {
    pub fn of(env: &HashMap<String, String>) -> Self {
        let has = |name: &str| env.get(name).is_some_and(|value| !value.is_empty());
        Self {
            key: has(KEY),
            token: has(TOKEN),
        }
    }
}

/// The outer `None`: this version doesn't say who pays. The inner one: it
/// does, and nobody is known to (nobody is signed in).
pub fn read(answer: &Value, given: Given) -> Option<Option<Pay>> {
    let account = answer
        .pointer("/response/response/account")
        .filter(|account| account.is_object())?;
    let said = |name: &str| {
        let value = account.get(name).and_then(Value::as_str);
        value
            .map(str::trim)
            .filter(|v| !v.is_empty() && *v != "none")
    };
    // Amazon's, Google's or a company's own: they come before all others.
    if let Some(provider) = said("apiProvider").filter(|p| *p != "firstParty") {
        return Some(match provider {
            "bedrock" => Some(Pay::balance("AWS Bedrock")),
            "vertex" => Some(Pay::balance("Google Vertex AI")),
            "foundry" => Some(Pay::balance("Azure AI Foundry")),
            "anthropicAws" => Some(Pay::balance("Anthropic on AWS")),
            "anthropicGoogleCloud" => Some(Pay::balance("Anthropic on Google")),
            "gateway" => Some(Pay::balance("Gateway")),
            other => Pay::new(PayKind::Balance, other),
        });
    }
    let token = said("tokenSource");
    // It is used before any key and before a plan.
    if token == Some(TOKEN) {
        let pay = Pay::token();
        return Some(Some(if given.token {
            pay.from_shell(TOKEN)
        } else {
            pay
        }));
    }
    // (`oauth`: what older versions said of a sign-in.)
    if let Some(key) = said("apiKeySource").filter(|key| *key != "oauth") {
        let pay = Pay::api_key();
        return Some(Some(match key {
            KEY if given.key => pay.from_shell(KEY),
            "/login managed key" => pay.saved_in("Claude Code"),
            _ => pay,
        }));
    }
    // "Claude Max", or "max".
    let plan = said("subscriptionType").map(|plan| plan.strip_prefix("Claude ").unwrap_or(plan));
    let is_signed_in = token
        .is_some_and(|token| token == "claude.ai" || token.starts_with("CLAUDE_CODE_OAUTH_TOKEN"));
    Some(match plan {
        // What it says of an account without one.
        Some(plan) if plan.eq_ignore_ascii_case("api") => None,
        Some(plan) if !plan.eq_ignore_ascii_case("subscription") => Pay::plan(plan),
        Some(_) => Some(Pay::named_plan("Subscription")),
        None => is_signed_in.then(|| Pay::named_plan("Subscription")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(account: Value, set: &[&str]) -> Option<Option<Pay>> {
        let env = set.iter().map(|name| ((*name).into(), "made-up".into()));
        let given = Given::of(&env.collect());
        super::read(
            &json!({"response": {"response": {"account": account}}}),
            given,
        )
    }

    /// As Claude Code 2.1.358 answers, each with a made-up account.
    #[test]
    fn plans_keys_and_tokens() {
        let key = json!({"tokenSource": "none", "apiKeySource": KEY, "apiProvider": "firstParty"});
        assert_eq!(
            read(key.clone(), &[KEY]),
            Some(Some(Pay::api_key().from_shell(KEY)))
        );
        // It stands in a settings file.
        assert_eq!(read(key, &[]), Some(Some(Pay::api_key())));
        for (from, pay) in [
            ("apiKeyHelper", Pay::api_key()),
            ("/login managed key", Pay::api_key().saved_in("Claude Code")),
        ] {
            let said = json!({"apiKeySource": from, "subscriptionType": "max"});
            assert_eq!(read(said, &[KEY]), Some(Some(pay)));
        }
        let token = json!({"tokenSource": TOKEN, "apiProvider": "firstParty"});
        assert_eq!(
            read(token, &[TOKEN]),
            Some(Some(Pay::token().from_shell(TOKEN)))
        );

        let plan = |said: &str| {
            let account = json!({"subscriptionType": said, "tokenSource": "claude.ai",
                "apiKeySource": "none", "email": "a@example.com"});
            read(account, &[]).unwrap().map(|pay| pay.name)
        };
        assert_eq!(plan("Claude Max").as_deref(), Some("Max plan"));
        assert_eq!(plan("pro").as_deref(), Some("Pro plan"));
        assert_eq!(plan("Claude subscription").as_deref(), Some("Subscription"));
        assert_eq!(plan("Claude API"), None);
        // A plan's token says no more.
        let token = json!({"tokenSource": "CLAUDE_CODE_OAUTH_TOKEN", "apiProvider": "firstParty"});
        assert_eq!(read(token, &[]).unwrap().unwrap().name, "Subscription");

        let cloud = json!({"apiProvider": "bedrock", "apiKeySource": KEY});
        assert_eq!(read(cloud, &[KEY]).unwrap().unwrap().name, "AWS Bedrock");
    }

    #[test]
    fn nobody_signed_in_and_one_that_does_not_say() {
        let nobody = json!({"tokenSource": "none", "apiProvider": "firstParty"});
        assert_eq!(read(nobody, &[KEY]), Some(None));
        assert_eq!(read(Value::Null, &[KEY]), None);
        let new = json!({"tokenSource": "something new"});
        assert_eq!(read(new, &[]), Some(None));
    }
}
