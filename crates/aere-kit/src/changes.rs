//! What agents changed about their project, so that it can be undone, and whether they may.
//!
//! What a change is, whoever calls knows: here each is a value of theirs. One that can't be read (a newer engine wrote it) is theirs to leave
//! out, and takes neither the others nor the rule with it.

use crate::{Kit, Refusal, no, read};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io;

/// The oldest go first.
pub const MAX_CHANGES: usize = 60;

/// `changes.json`
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Changes {
    /// Whether agents may, in a word of the caller's. `None`: as from the start.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    /// The newest last.
    pub records: Vec<Value>,
}

impl Kit {
    pub fn changes(&self) -> Result<Changes, Refusal> {
        match read(&self.folder.join("changes.json"))? {
            // (Never written over when it can't be read, nor taken for "nobody said anything": a No would be gone.)
            Some(text) => serde_json::from_str(&text)
                .or_else(|err| no(format!("The list of what agents changed is damaged: {err}"))),
            None => Ok(Changes::default()),
        }
    }

    pub fn edit_changes<T>(
        &self,
        edit: impl FnOnce(&mut Changes) -> Result<T, Refusal>,
    ) -> Result<T, Refusal> {
        let _alone = self.alone();
        let mut changes = self.changes()?;
        let done = edit(&mut changes)?;
        let extra = changes.records.len().saturating_sub(MAX_CHANGES);
        changes.records.drain(..extra);
        self.make()?;
        let text = serde_json::to_vec_pretty(&changes).map_err(io::Error::other)?;
        loft_config::replace_private(&self.folder.join("changes.json"), &text)?;
        Ok(done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::Try;
    use serde_json::json;

    #[test]
    fn the_newest_changes_are_kept() {
        let home = Try::new();
        let kit = home.kit();
        assert_eq!(kit.changes().unwrap(), Changes::default());
        for n in 0..MAX_CHANGES + 3 {
            kit.edit_changes(|changes| {
                changes.records.push(json!(n));
                changes.rule = Some("never".into());
                Ok(())
            })
            .unwrap();
        }
        let changes = kit.changes().unwrap();
        assert_eq!(changes.records.len(), MAX_CHANGES);
        assert_eq!(
            (&changes.records[0], changes.rule),
            (&json!(3), Some("never".into()))
        );
    }

    #[cfg(unix)]
    #[test]
    fn only_the_person_s_account_reads_them() {
        use std::os::unix::fs::PermissionsExt as _;
        let home = Try::new();
        let kit = home.kit();
        kit.edit_changes(|_| Ok(())).unwrap();
        let file = std::fs::metadata(kit.folder.join("changes.json")).unwrap();
        assert_eq!(file.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn a_damaged_list_is_nobody_s_yes() {
        let home = Try::new();
        let kit = home.kit();
        kit.edit_changes(|_| Ok(())).unwrap();
        std::fs::write(kit.folder.join("changes.json"), "{").unwrap();
        assert!(kit.changes().is_err());
        assert!(kit.edit_changes(|_| Ok(())).is_err());
        assert_eq!(
            std::fs::read_to_string(kit.folder.join("changes.json")).unwrap(),
            "{"
        );
    }

    #[test]
    fn what_was_refused_is_not_written() {
        let home = Try::new();
        let kit = home.kit();
        let refused = kit.edit_changes(|changes| {
            changes.rule = Some("alone".into());
            no::<()>("No.")
        });
        assert!(refused.is_err());
        assert_eq!(kit.changes().unwrap(), Changes::default());
    }
}
