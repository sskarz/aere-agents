use super::*;
use chrono::NaiveDateTime;
use serde_json::json;

/// 2026-12-27, noon in Greenwich.
const NOW: i64 = 1_798_372_800_000;
const HOUR: i64 = 3_600_000;

fn left(limits: &[Limit], model: Option<&str>) -> f64 {
    fullest(limits, model, NOW).expect("a limit").left()
}

fn agent(id: &str, left: Option<f64>) -> Agent {
    Agent {
        id: id.into(),
        left,
    }
}

#[test]
fn claude_code_counts_a_models_own_week_only_for_that_model() {
    let limits = read(
        &json!({"subscription_type": "max", "rate_limits": {"limits": [
            {"kind": "session", "group": "session", "percent": 30, "resets_at": "2026-12-27T15:00:00Z"},
            {"kind": "weekly_all", "group": "weekly", "percent": 60.5, "resets_at": "2026-12-30T00:00:00+00:00"},
            {"kind": "weekly_scoped", "group": "weekly", "percent": 98, "resets_at": "2026-12-30T00:00:00Z",
             "scope": {"model": {"display_name": "Fable"}}},
        ]}}),
    );
    assert_eq!(limits.len(), 3);
    assert_eq!(left(&limits, Some("claude-opus-5-6")), 39.5);
    assert_eq!(left(&limits, Some("claude-fable-5-2")), 2.0);
    // Which model it will be isn't known: the worst case.
    assert_eq!(left(&limits, None), 2.0);
    let week = fullest(&limits, Some("claude-opus-5-6"), NOW).unwrap();
    assert_eq!(week.resets_at_ms, Some(NOW + 60 * HOUR));
    assert!(!week.is_low());
    assert!(fullest(&limits, Some("fable"), NOW).unwrap().is_low());
}

#[test]
fn codex_has_two_windows_and_the_fuller_one_counts() {
    let report = |short: f64, week: f64| {
        json!({"account": null, "rateLimits": {"rateLimits": {
            "primary": {"usedPercent": short, "windowDurationMins": 300, "resetsAt": (NOW + HOUR) / 1000},
            "secondary": {"usedPercent": week, "windowDurationMins": 10080, "resetsAt": (NOW + 50 * HOUR) / 1000},
        }}})
    };
    let first = fullest(&read(&report(96.0, 40.0)), Some("gpt-6.2-sol"), NOW).unwrap();
    assert_eq!((first.used, first.resets_at_ms), (96.0, Some(NOW + HOUR)));
    assert!(first.is_low());
    let second = fullest(&read(&report(10.0, 40.0)), None, NOW).unwrap();
    assert_eq!(
        (second.used, second.resets_at_ms),
        (40.0, Some(NOW + 50 * HOUR))
    );
    // Both full: it is out until the later one.
    let both = fullest(&read(&report(100.0, 100.0)), None, NOW).unwrap();
    assert_eq!(both.resets_at_ms, Some(NOW + 50 * HOUR));
}

#[test]
fn a_window_that_has_reset_since_is_empty_again() {
    let limits = read(&json!({"rateLimits": {"rateLimits": {
        "primary": {"usedPercent": 99, "resetsAt": NOW / 1000},
        "secondary": {"usedPercent": 20},
    }}}));
    assert_eq!(left(&limits, None), 80.0);
    let before = fullest(&limits, None, NOW - 1).unwrap();
    assert_eq!(before.used, 99.0);
}

/// The report `agy` 1.5.14 printed, cut to what is read.
fn antigravity(gemini: f64, others: f64, argon: f64) -> Vec<Limit> {
    read(&json!({"command": {"name": "usage", "data": {"groups": [
        {"name": "Gemini Models",
         "description": "Models within this group: Gemini 4 Neon, Gemini 4 Hydrogen, Orchestrator (Neon), Gemini 3.8 Flash",
         "buckets": [
            {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": gemini, "reset_time": "2026-12-29T19:40:27Z"},
            {"id": "gemini-old", "window": "5h", "disabled": true, "remaining_fraction": 0.0},
         ]},
        {"name": "Claude and GPT models",
         "description": "Models within this group: Claude Opus 5.5, Claude Sonnet 5.5, GPT-OSS 120B",
         "buckets": [{"id": "3p-5h", "window": "5h", "remaining_fraction": others}]},
        {"name": "Gemini 4 Argon", "description": "For paid Pro plans, Argon quota is separate.",
         "buckets": [{"id": "gemini-argon-wtu-weekly", "window": "weekly", "remaining_fraction": argon}]},
    ]}}}))
}

#[test]
fn antigravity_counts_the_group_the_model_is_in() {
    let limits = antigravity(0.75, 0.5, 0.0);
    assert_eq!(limits.len(), 3, "one is turned off");
    for (model, expected) in [
        ("gemini-4-neon", 75.0),
        ("Orchestrator (Neon)", 75.0),
        // Not in the list, but of the family.
        ("gemini-5-krypton", 75.0),
        ("claude-opus-5-5-thinking", 50.0),
        ("gpt-oss-120b-medium", 50.0),
        // Its own group is closer than "Gemini".
        ("gemini-4-argon", 0.0),
    ] {
        assert_eq!(left(&limits, Some(model)), expected, "{model}");
    }
    // A model it doesn't name, or none: the fullest of all.
    assert_eq!(left(&limits, Some("something-else")), 0.0);
    assert_eq!(left(&limits, None), 0.0);
}

/// `agy` 1.6.0's answer over ACP.
const ANSWER: &str = "### Session\n- Context: 0 / 1048576 tokens (0%)\n- Total tokens: 0\n\n### Quota\n- **Gemini Models**\n  \
    - Weekly Limit Remaining: 74% (resets 2026-12-21 13:01 PST)\n  - Five Hour Limit Remaining: 96% (resets 2026-12-18 15:24 PST)\n\
    - **Claude and GPT models**\n  - Weekly Limit Remaining: 100%\n  - Five Hour Limit Remaining: 0%";

#[test]
fn antigravitys_answer_in_words_becomes_the_same_report() {
    let pst = |t: NaiveDateTime| Some(t.and_utc().timestamp_millis() + 8 * HOUR);
    let report = antigravity_from_text(ANSWER, pst).expect("its quota");
    let bucket = |path: &str| {
        report
            .pointer(&format!("/command/data/groups/{path}"))
            .cloned()
    };
    assert_eq!(bucket("0/name"), Some(json!("Gemini Models")));
    assert_eq!(bucket("0/buckets/0/window"), Some(json!("weekly")));
    assert_eq!(bucket("0/buckets/1/window"), Some(json!("5h")));
    assert_eq!(
        bucket("0/buckets/0/reset_time"),
        Some(json!("2026-12-21T21:01:00+00:00"))
    );
    assert_eq!(bucket("1/buckets/0/reset_time"), None);
    let limits = read(&report);
    assert_eq!(limits.len(), 4, "the session's lines are no limits");
    let then = 1_797_800_000_000;
    let gemini = fullest(&limits, Some("gemini-4-neon"), then).unwrap();
    assert!((gemini.left() - 74.0).abs() < 0.001);
    assert!(
        fullest(&limits, Some("claude-opus-5-5"), then)
            .unwrap()
            .is_low()
    );
}

#[test]
fn an_answer_in_another_form_says_nothing() {
    let none = |_| None;
    for text in [
        "",
        "### Session\n- Context: 0 / 1048576 tokens (0%)",
        "### Quota\n- **Gemini**\n  - Weekly: lots",
        "### Quota\n  - Weekly Limit Remaining: 5%",
        "### Quota\n- **Gemini**\n  - Weekly: NaN%",
        "- **Gemini**\n  - Weekly Limit Remaining: 5%",
    ] {
        assert_eq!(antigravity_from_text(text, none), None, "{text:?}");
    }
    let long = format!("{ANSWER}\n{}", "x".repeat(64 * 1024));
    assert_eq!(antigravity_from_text(&long, none), None);
    // A time that can't be told leaves the limit without one.
    let odd = "### Quota\n- **Gemini**\n  - Weekly Limit Remaining: 5% (resets soon)";
    let limits = read(&antigravity_from_text(odd, none).expect("one limit"));
    assert_eq!(limits[0].resets_at_ms, None);
    assert!(limits[0].is_low());
}

#[test]
fn an_agent_that_says_nothing_or_nonsense_has_no_limits() {
    for report in [
        json!(null),
        json!({}),
        json!({"rate_limits": null}),
        json!({"rate_limits": {"limits": [{"percent": "95"}, {"kind": "weekly_all"}, 7]}}),
        json!({"rateLimits": {"rateLimits": {"primary": null, "secondary": {}}}}),
        json!({"command": {"data": {"groups": [{"name": "x", "buckets": [{}]}, null]}}}),
        json!({"command": {"data": {"groups": []}}}),
    ] {
        assert_eq!(read(&report), [], "{report}");
    }
    assert_eq!(fullest(&[], Some("m"), NOW), None);
}

#[test]
fn numbers_and_lists_out_of_range_are_kept_in_bounds() {
    let many: Vec<_> = (0..1000)
        .map(|_| json!({"percent": 400, "resets_at": "nonsense"}))
        .collect();
    let limits = read(&json!({"rate_limits": {"limits": many}}));
    assert_eq!(limits.len(), MAX_LIMITS);
    assert_eq!((limits[0].used, limits[0].resets_at_ms), (100.0, None));
    let odd = json!({"rateLimits": {"rateLimits": {"primary": {"usedPercent": -3, "resetsAt": i64::MAX}}}});
    assert_eq!(read(&odd)[0].used, 0.0);
    let name = "é".repeat(100_000);
    let odd = json!({"command": {"data": {"groups": [
        {"name": name, "description": name, "buckets": [{"remaining_fraction": 0.5}]}]}}});
    assert_eq!(left(&read(&odd), Some(&name)), 50.0);
}

#[test]
fn the_agent_with_the_most_left_comes_first_and_the_silent_ones_last() {
    let order = |agents: Vec<Agent>| -> Vec<String> {
        by_most_left(agents).into_iter().map(|a| a.id).collect()
    };
    let agents = vec![
        agent("silent", None),
        agent("out", Some(0.0)),
        agent("low", Some(5.0)),
        agent("some", Some(5.1)),
        agent("b", Some(72.0)),
        agent("a", Some(72.0)),
        agent("also-silent", None),
    ];
    assert_eq!(order(agents), ["a", "b", "some", "also-silent", "silent"]);
    assert!(order(vec![agent("out", Some(0.0))]).is_empty());
}

#[test]
fn the_fuller_an_agent_the_sooner_it_is_asked_again() {
    let minutes = |used| good_for(used).as_secs() / 60;
    assert_eq!(minutes(None), 10);
    assert_eq!(minutes(Some(49.9)), 10);
    assert_eq!(minutes(Some(50.0)), 3);
    assert_eq!(minutes(Some(80.0)), 1);
    assert_eq!(minutes(Some(100.0)), 1);
}

#[test]
fn antigravity_says_in_words_that_its_quota_is_reached() {
    let said = |text| antigravity_quota_reached(text).map(|d| d.map(|d| d.as_secs()));
    let quota = "Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 1h56m59s.";
    assert_eq!(said(quota), Some(Some(7019)));
    assert_eq!(
        said("Individual quota reached. Resets in 3d2h."),
        Some(Some(266_400))
    );
    assert_eq!(
        said("Individual quota reached. Resets in 45s"),
        Some(Some(45))
    );
    assert_eq!(said("Individual quota reached."), Some(None));
    assert_eq!(
        said("Individual quota reached. Resets in a while."),
        Some(None)
    );
    assert_eq!(
        said("Individual quota reached. Resets in 99999999999999999999h."),
        Some(None)
    );
    // Of a minute, not of the plan.
    assert_eq!(said("Quota exceeded for requests per minute"), None);
    assert_eq!(said("the disk quota was read"), None);
    assert_eq!(said("boom"), None);
}

/// What OpenCode 2.7.0 answers with a made-up account.
fn go_says(rolling: f64, limited: bool) -> Value {
    json!({
        "workspace": {"id": "org_madeup", "name": "Made up", "usageURL": "https://example.com/org_madeup"},
        "go": {
            "rolling": {"percent": rolling, "limited": limited, "resetsAt": NOW + 3 * HOUR},
            "weekly": {"percent": 12, "limited": false, "resetsAt": NOW + 80 * HOUR},
            "monthly": {"percent": 7.5, "limited": false, "resetsAt": NOW + 400 * HOUR},
        },
        "budgets": [{"id": "b", "limit": 5, "spent": 4}],
    })
}

#[test]
fn the_go_plan_counts_only_for_its_own_models() {
    let report = opencode::report(&go_says(42.0, false), true);
    // Whose account it is stays out of it.
    let text = report.to_string();
    assert!(
        !text.contains("org") && !text.contains("spent") && !text.contains("example"),
        "{text}"
    );
    let limits = read(&report);
    assert_eq!(limits.len(), 3);
    let glm = fullest(&limits, Some("opencode-go/glm-5.3"), NOW).unwrap();
    assert_eq!((glm.used, glm.resets_at_ms), (42.0, Some(NOW + 3 * HOUR)));
    // Paid otherwise, or not known.
    for model in [
        Some("opencode/glm-5.3"),
        Some("openrouter/opencode-go/glm"),
        Some("opencode-gold/x"),
        Some("opencode-go"),
        None,
    ] {
        assert_eq!(fullest(&limits, model, NOW), None, "{model:?}");
    }
    let plan = opencode::go_plan(&report).unwrap();
    assert!(plan.has_account && !plan.needs_account);
    let windows = plan
        .windows
        .iter()
        .map(|w| (w.name, w.used, w.resets_at_ms.unwrap() - NOW));
    assert_eq!(
        windows.collect::<Vec<_>>(),
        [
            ("5-hour", 42.0, 3 * HOUR),
            ("Weekly", 12.0, 80 * HOUR),
            ("Monthly", 7.5, 400 * HOUR)
        ]
    );
}

#[test]
fn a_go_plan_that_is_used_up_says_so_at_any_percent() {
    let report = opencode::report(&go_says(97.4, true), true);
    let limit = fullest(&read(&report), Some("opencode-go/glm-5.3"), NOW).unwrap();
    assert_eq!(limit.used, 100.0);
    assert!(opencode::go_plan(&report).unwrap().windows[0].is_reached);
    // Until it has reset: then the next fuller one counts.
    let later = fullest(&read(&report), Some("opencode-go/x"), NOW + 4 * HOUR);
    assert_eq!(later.unwrap().used, 12.0);
}

#[test]
fn without_a_go_plan_or_an_account_there_are_no_limits() {
    let plan = |data: Value, keeps: bool| opencode::go_plan(&opencode::report(&data, keeps));
    let of = |has_account, needs_account| {
        Some(opencode::GoPlan {
            has_account,
            needs_account,
            windows: Vec::new(),
        })
    };
    // An account without the plan.
    assert_eq!(
        plan(json!({"workspace": {}, "budgets": []}), true),
        of(true, false)
    );
    assert_eq!(plan(Value::Null, true), of(false, true));
    assert_eq!(plan(Value::Null, false), of(false, false));
    // Not OpenCode's.
    assert_eq!(opencode::go_plan(&json!({"rateLimits": {}})), None);
}

#[test]
fn a_go_plan_that_makes_no_sense_says_nothing() {
    let data = json!({"go": {
        "rolling": {"percent": "many", "limited": true, "resetsAt": NOW},
        "weekly": {"percent": 1e300, "resetsAt": -4},
        "monthly": {"percent": -3, "limited": "yes", "resetsAt": 1e300},
        "yearly": {"percent": 50},
    }});
    let windows = opencode::go_plan(&opencode::report(&data, false))
        .unwrap()
        .windows;
    let windows = windows
        .iter()
        .map(|w| (w.id, w.used, w.is_reached, w.resets_at_ms));
    assert_eq!(
        windows.collect::<Vec<_>>(),
        [("weekly", 100.0, true, None), ("monthly", 0.0, false, None)]
    );
}

/// Said a while ago: a limit that began anew since isn't known.
#[test]
fn of_an_old_go_plan_only_what_still_runs_holds() {
    let window =
        |percent: f64, at: i64| json!({ "percent": percent, "limited": false, "resetsAt": at });
    let go = json!({ "go": { "rolling": window(100.0, 1_000), "weekly": window(12.0, 5_000) } });
    let said = opencode::report(&go, true);
    let left = |now| {
        let still = opencode::still(said.clone(), now)?;
        let windows = opencode::go_plan(&still)?.windows;
        Some(windows.iter().map(|w| w.id).collect::<Vec<_>>())
    };
    assert_eq!(left(999), Some(vec!["rolling", "weekly"]));
    assert_eq!(left(1_000), Some(vec!["weekly"]));
    assert_eq!(left(5_000), None);
    // No plan stays none, and another agent's report isn't one.
    let none = opencode::report(&json!({}), true);
    assert_eq!(opencode::still(none.clone(), 9_000), Some(none));
    assert_eq!(opencode::still(json!({}), 0), None);
}
