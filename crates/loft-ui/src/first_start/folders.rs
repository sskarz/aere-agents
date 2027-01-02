// Changed for Aere Agents: new here.
//! Recent workspace folders for onboarding Step 3, gathered strictly from
//! detected agents' existing session history (`Request::EarlierChats`) —
//! zero disk crawl, zero macOS folder-permission prompts.

use loft_protocol::{EarlierChat, HarnessId};

/// At most this many recent folder chips appear beside `Choose…`.
const MAX_RECENT: usize = 3;

/// One recent folder chip shown in Step 3's sketched pocket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FolderOption {
    pub(super) path: String,
    pub(super) name: String,
    /// Which detected agent's session history this folder came from (`None` when chosen via `Choose…`).
    pub(super) from: Option<HarnessId>,
    pub(super) updated_at_ms: i64,
}

/// What the user has decided for Step 3's workspace folder.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) enum FolderPick {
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
pub(super) fn leaf_name(raw: &str) -> String {
    let norm = normalize_path(raw);
    norm.rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(norm)
        .to_owned()
}

/// Merges folders from one agent's `EarlierChats` response into `recent`.
/// Skips internal per-chat scratch folders (`own_folder == true`) and blanks.
pub(super) fn merge_from_history(
    recent: &mut Vec<FolderOption>,
    harness: &HarnessId,
    chats: &[EarlierChat],
) {
    for chat in chats {
        if chat.own_folder {
            continue;
        }
        let Some(raw) = chat.folder.as_deref() else {
            continue;
        };
        let norm = normalize_path(raw);
        if norm.is_empty() {
            continue;
        }
        let updated = chat.updated_at_ms.unwrap_or(0);
        if let Some(existing) = recent
            .iter_mut()
            .find(|it| normalize_path(&it.path) == norm)
        {
            if existing.from.is_some() && updated > existing.updated_at_ms {
                existing.updated_at_ms = updated;
                existing.from = Some(harness.clone());
            }
            continue;
        }
        recent.push(FolderOption {
            path: norm.to_owned(),
            name: leaf_name(norm),
            from: Some(harness.clone()),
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
pub(super) fn insert_chosen(recent: &mut Vec<FolderOption>, raw: String) -> Option<String> {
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
pub(super) fn selected_path<'a>(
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

    fn chat(folder: Option<&str>, own_folder: bool, updated_at_ms: Option<i64>) -> EarlierChat {
        EarlierChat {
            id: "c".into(),
            folder: folder.map(Into::into),
            own_folder,
            updated_at_ms,
            ..Default::default()
        }
    }

    #[test]
    fn merges_only_non_scratch_agent_folders_newest_first() {
        let claude = HarnessId(HarnessId::CLAUDE.into());
        let codex = HarnessId(HarnessId::CODEX.into());
        let mut recent = Vec::new();
        merge_from_history(
            &mut recent,
            &claude,
            &[
                chat(Some("/tmp/scratch"), true, Some(900)),
                chat(Some("   "), false, Some(800)),
                chat(None, false, Some(700)),
                chat(Some("/Users/me/code/my-app/"), false, Some(300)),
                chat(Some("/Users/me/code/alpha"), false, Some(100)),
            ],
        );
        merge_from_history(
            &mut recent,
            &codex,
            &[
                chat(Some("/Users/me/code/my-app"), false, Some(500)),
                chat(Some("/Users/me/code/website"), false, Some(400)),
                chat(Some("/Users/me/code/older"), false, Some(50)),
            ],
        );
        let names: Vec<(&str, Option<&str>)> = recent
            .iter()
            .map(|it| (it.name.as_str(), it.from.as_ref().map(HarnessId::as_str)))
            .collect();
        assert_eq!(
            names,
            [
                ("my-app", Some(HarnessId::CODEX)),
                ("website", Some(HarnessId::CODEX)),
                ("alpha", Some(HarnessId::CLAUDE)),
            ]
        );
        assert_eq!(
            selected_path(&FolderPick::Auto, &recent),
            Some("/Users/me/code/my-app")
        );
        assert_eq!(selected_path(&FolderPick::Skipped, &recent), None);
    }

    #[test]
    fn insert_chosen_promotes_and_keeps_user_pick_without_agent_badge() {
        let claude = HarnessId(HarnessId::CLAUDE.into());
        let mut recent = vec![FolderOption {
            path: "/Users/me/a".into(),
            name: "a".into(),
            from: Some(claude.clone()),
            updated_at_ms: 100,
        }];
        let chosen = insert_chosen(&mut recent, "/Users/me/code/ios-kit/".into());
        assert_eq!(chosen.as_deref(), Some("/Users/me/code/ios-kit"));
        assert_eq!(recent[0].name, "ios-kit");
        assert_eq!(recent[0].from, None);
        // History updates never overwrite a user-chosen chip's badge.
        merge_from_history(
            &mut recent,
            &claude,
            &[chat(Some("/Users/me/code/ios-kit"), false, Some(999))],
        );
        assert_eq!(recent[0].from, None);
    }
}
