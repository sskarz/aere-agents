//! Pure state, Cue choreography, and recent-folder selection for Aere's
//! four-step animated Cue onboarding ("Drawn From Ink").
//!
//! No window code and no filesystem access: the UI feeds in session-history
//! folder records from detected agents' own session stores and hands the
//! resulting [`News`] to Cue.

use crate::{Ended, Job, News};

/// At most this many recent folder chips appear beside `Choose…`.
const MAX_RECENT: usize = 3;

/// Four-step onboarding progression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnboardingStep {
    Hello,
    Agents,
    Folder,
    Launch,
}

/// Discrete Cue animation reaction paired with a monotonic sequence id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CueReaction {
    #[default]
    Calm,
    Agree(u64),
    Celebrate(u64),
    Launch(u64),
}

/// Builds the [`News`] snapshot Cue plays for the current onboarding step and reaction.
pub fn onboarding_news(step: OnboardingStep, reaction: CueReaction, job: Job) -> News {
    let (answer, ended) = match reaction {
        CueReaction::Calm => (None, None),
        CueReaction::Agree(seq) => (Some((format!("first-start-agree-{seq}"), true)), None),
        CueReaction::Celebrate(seq) => (
            None,
            Some((format!("first-start-ready-{seq}"), Ended::Well, 10.)),
        ),
        CueReaction::Launch(seq) => (
            None,
            Some((format!("first-start-launch-{seq}"), Ended::Well, 150.)),
        ),
    };
    News {
        chat: "first start".into(),
        is_new: step != OnboardingStep::Launch,
        job,
        ended,
        answer,
        ..News::default()
    }
}

/// Neutral [`News`] snapshot used to quiet onboarding Cue reactions on handoff.
pub fn quiet_onboarding_news() -> News {
    News {
        chat: "first start".into(),
        is_new: false,
        job: Job::Rest,
        ..News::default()
    }
}

/// Borrowed session-history folder entry from an agent's session store.
#[derive(Debug, Clone, Copy)]
pub struct FolderHistoryEntry<'a> {
    pub path: Option<&'a str>,
    pub own_folder: bool,
    pub updated_at_ms: Option<i64>,
}

/// One recent folder chip shown in Step 3's sketched pocket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderOption {
    pub path: String,
    pub name: String,
    /// Harness id whose session store contained this folder (`None` when chosen via `Choose…`).
    pub from: Option<String>,
    pub updated_at_ms: i64,
}

/// What the person has decided for Step 3's workspace folder.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum FolderPick {
    /// Pre-selects the most recent agent folder if any exist.
    #[default]
    Auto,
    /// Explicitly chosen chip or path from `Choose…`.
    Picked(String),
    /// Explicitly skipped: launch with no folder.
    Skipped,
}

/// Strips surrounding whitespace and trailing path separators (keeping bare root `"/"`).
fn normalize_path(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed == "/" {
        return "/";
    }
    let stripped = trimmed.trim_end_matches(['/', '\\']);
    if stripped.is_empty() {
        trimmed
    } else {
        stripped
    }
}

/// Display name for a folder chip: its leaf directory name.
pub fn leaf_name(raw: &str) -> String {
    let norm = normalize_path(raw);
    norm.rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(norm)
        .to_owned()
}

/// Merges folder entries from one agent's session store into `recent`.
/// Skips internal per-chat scratch folders (`own_folder == true`) and blanks.
pub fn merge_recent_folders<'a>(
    recent: &mut Vec<FolderOption>,
    harness: &str,
    entries: impl IntoIterator<Item = FolderHistoryEntry<'a>>,
) {
    for entry in entries {
        if entry.own_folder {
            continue;
        }
        let Some(raw) = entry.path else {
            continue;
        };
        let norm = normalize_path(raw);
        if norm.is_empty() {
            continue;
        }
        let updated = entry.updated_at_ms.unwrap_or(0);
        if let Some(existing) = recent
            .iter_mut()
            .find(|it| normalize_path(&it.path) == norm)
        {
            if existing.from.is_some() && updated > existing.updated_at_ms {
                existing.updated_at_ms = updated;
                existing.from = Some(harness.to_owned());
            }
            continue;
        }
        recent.push(FolderOption {
            path: norm.to_owned(),
            name: leaf_name(norm),
            from: Some(harness.to_owned()),
            updated_at_ms: updated,
        });
    }
    recent.sort_by(|a, b| {
        b.updated_at_ms
            .cmp(&a.updated_at_ms)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.path.cmp(&b.path))
    });
    recent.truncate(MAX_RECENT);
}

/// Promotes a user-chosen path (from `Choose…`) to the front of `recent`.
pub fn insert_chosen_folder(recent: &mut Vec<FolderOption>, raw: String) -> Option<String> {
    let norm = normalize_path(&raw).to_owned();
    if norm.is_empty() {
        return None;
    }
    recent.retain(|it| normalize_path(&it.path) != norm);
    recent.insert(
        0,
        FolderOption {
            name: leaf_name(&norm),
            path: norm.clone(),
            from: None,
            updated_at_ms: i64::MAX,
        },
    );
    recent.truncate(MAX_RECENT);
    Some(norm)
}

/// Which folder path is currently selected for launch.
pub fn selected_folder_path<'a>(
    pick: &'a FolderPick,
    recent: &'a [FolderOption],
) -> Option<&'a str> {
    match pick {
        FolderPick::Auto => recent.first().map(|it| it.path.as_str()),
        FolderPick::Picked(path) => Some(path.as_str()),
        FolderPick::Skipped => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(
        path: Option<&str>,
        own_folder: bool,
        updated_at_ms: Option<i64>,
    ) -> FolderHistoryEntry<'_> {
        FolderHistoryEntry {
            path,
            own_folder,
            updated_at_ms,
        }
    }

    #[test]
    fn merges_only_non_scratch_agent_folders_newest_first() {
        let mut recent = Vec::new();
        merge_recent_folders(
            &mut recent,
            "claude",
            [
                entry(Some("/tmp/scratch"), true, Some(900)),
                entry(Some("   "), false, Some(800)),
                entry(None, false, Some(700)),
                entry(Some("/Users/me/code/my-app/"), false, Some(300)),
                entry(Some("/Users/me/code/alpha"), false, Some(100)),
            ],
        );
        merge_recent_folders(
            &mut recent,
            "codex",
            [
                entry(Some("/Users/me/code/my-app"), false, Some(500)),
                entry(Some("/Users/me/code/website"), false, Some(400)),
                entry(Some("/Users/me/code/older"), false, Some(50)),
            ],
        );
        let names: Vec<(&str, Option<&str>)> = recent
            .iter()
            .map(|it| (it.name.as_str(), it.from.as_deref()))
            .collect();
        assert_eq!(
            names,
            [
                ("my-app", Some("codex")),
                ("website", Some("codex")),
                ("alpha", Some("claude")),
            ]
        );
        assert_eq!(
            selected_folder_path(&FolderPick::Auto, &recent),
            Some("/Users/me/code/my-app")
        );
        assert_eq!(selected_folder_path(&FolderPick::Skipped, &recent), None);
    }

    #[test]
    fn insert_chosen_promotes_and_preserves_user_pick() {
        let mut recent = vec![FolderOption {
            path: "/Users/me/a".into(),
            name: "a".into(),
            from: Some("claude".into()),
            updated_at_ms: 100,
        }];
        let chosen = insert_chosen_folder(&mut recent, "/Users/me/code/ios-kit/".into());
        assert_eq!(chosen.as_deref(), Some("/Users/me/code/ios-kit"));
        assert_eq!(recent[0].name, "ios-kit");
        assert_eq!(recent[0].from, None);
        merge_recent_folders(
            &mut recent,
            "claude",
            [entry(Some("/Users/me/code/ios-kit"), false, Some(999))],
        );
        assert_eq!(recent[0].from, None);
    }

    #[test]
    fn onboarding_news_maps_steps_and_reactions() {
        let hello = onboarding_news(OnboardingStep::Hello, CueReaction::Calm, Job::Rest);
        assert!(hello.is_new && hello.answer.is_none() && hello.ended.is_none());

        let agreed = onboarding_news(OnboardingStep::Agents, CueReaction::Agree(2), Job::Rest);
        assert_eq!(agreed.answer, Some(("first-start-agree-2".into(), true)));

        let launch = onboarding_news(OnboardingStep::Launch, CueReaction::Launch(4), Job::Rest);
        assert!(!launch.is_new);
        assert_eq!(
            launch.ended,
            Some(("first-start-launch-4".into(), Ended::Well, 150.))
        );

        let quiet = quiet_onboarding_news();
        assert!(!quiet.is_new && quiet.job == Job::Rest && quiet.ended.is_none());
    }
}
