// Added for Aere Agents.
//! Deleting a chat, a thread or a project at once, with Undo for a while:
//! what it takes with it, and what Undo couldn't bring back.

use crate::ids::*;
use crate::is_false;
use serde::{Deserialize, Serialize};

/// What is to be deleted.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Doomed {
    /// A chat, or a project's thread.
    Thread {
        thread_id: ThreadId,
    },
    /// The project's coordinator chat: a new one takes its place.
    Coordinator {
        project_id: ProjectId,
    },
    Project {
        project_id: ProjectId,
    },
}

/// What goes with it, and what of that is nowhere else.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Takes {
    /// A project's coordinator has a chat.
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_coordinator: bool,
    #[serde(default)]
    pub threads: u32,
    #[serde(default)]
    pub artifacts: u32,
    #[serde(default)]
    pub artifact_bytes: u64,
    #[serde(default)]
    pub notes: u32,
    #[serde(default)]
    pub automations: u32,
    /// All its tools, those that moved here too.
    #[serde(default)]
    pub tools: u32,
    #[serde(default)]
    pub skills: u32,
    /// Tools that moved here out of agents' own settings.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub moved_tools: u32,
    /// Its tools can't be read: some of them may have moved here too.
    #[serde(default, skip_serializing_if = "is_false")]
    pub tools_unread: bool,
    /// Things its agents may do without asking.
    #[serde(default)]
    pub allowed: u32,
    /// The agents that keep their own copy of a chat, whatever Aere does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keepers: Vec<HarnessId>,
    /// Where copies are kept, as a person writes it: "~/.aere/kept".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kept_in: String,
    #[serde(default)]
    pub loses: Loses,
}

/// What Undo couldn't bring back.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Loses {
    /// Threads (or the one chat) at work.
    #[serde(default)]
    pub working: u32,
    /// The project's coordinator is at work.
    #[serde(default, skip_serializing_if = "is_false")]
    pub coordinator_works: bool,
    /// Chats whose agent only still runs something in the background.
    #[serde(default)]
    pub background: u32,
    /// Chats their agent has no saved session of: after Undo it starts over
    /// from a summary.
    #[serde(default)]
    pub unsaved: u32,
    /// Threads' own copies of the project with changes that aren't committed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copies: Vec<UnsavedCopy>,
    /// Files in the folder that was made for the chat alone. They go with it,
    /// unless there are more than are counted: then the folder is kept.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub files: u32,
    /// There are more files than that.
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_more_files: bool,
    /// Which files they are, as [`UnsavedCopy::mark`] says it of a copy.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub files_mark: String,
}

fn is_zero(count: &u32) -> bool {
    *count == 0
}

impl Loses {
    /// Whether the person was told of less than there is now. (Files are
    /// looked at once more when the copy goes: one that changed is kept.)
    pub fn is_more_than(&self, told: &Self) -> bool {
        self.working > told.working
            || self.coordinator_works && !told.coordinator_works
            || self.background > told.background + told.working - self.working
            || self.unsaved > told.unsaved
    }

    /// Whether the person is asked before a chat or thread goes. (What isn't
    /// committed in a thread's copy is kept in any case.)
    pub fn asks(&self) -> bool {
        self.working > 0 || self.coordinator_works || self.background > 0 || self.unsaved > 0
    }
}

/// A thread's own copy of the project (its worktree) with changes that
/// aren't committed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnsavedCopy {
    pub thread_id: ThreadId,
    /// 3 for "t3".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u32>,
    pub title: String,
    /// Which of the project's folders it is a copy of, if the thread works in
    /// several.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    /// Where it is, as long as Undo is there.
    pub path: String,
    pub files: u32,
    /// There are more files than that.
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_more: bool,
    /// It holds something besides files: it is kept whatever the person says.
    #[serde(default, skip_serializing_if = "is_false")]
    pub always_kept: bool,
    /// What was in it, in a way that only says whether it is the same later:
    /// one that changed since the person saw this isn't removed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mark: String,
}

/// Something that was deleted and can come back for a while.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deletion {
    pub id: DeletionId,
    pub what: Doomed,
    /// How long there is for Undo.
    pub undo_ms: u64,
    /// Threads' copies that are kept.
    #[serde(default)]
    pub copies_kept: u32,
    /// The agents that keep their own copy of a chat.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keepers: Vec<HarnessId>,
    /// The agents that are asked to delete their own copy once Undo is over,
    /// and are known to do it. Only if that goes for every copy there is.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleters: Vec<HarnessId>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_asks_again_only_when_more_would_be_lost() {
        let told = Loses {
            working: 1,
            unsaved: 1,
            ..Loses::default()
        };
        assert!(told.asks());
        assert!(!told.is_more_than(&told));
        assert!(!Loses::default().is_more_than(&told));
        // One that worked is done, and left something running.
        let calmer = Loses {
            background: 1,
            ..Loses::default()
        };
        assert!(!calmer.is_more_than(&told));
        assert!(calmer.is_more_than(&Loses::default()));
        for more in [
            Loses {
                working: 2,
                ..told.clone()
            },
            Loses {
                unsaved: 2,
                ..told.clone()
            },
            Loses {
                coordinator_works: true,
                ..told.clone()
            },
            Loses {
                background: 1,
                ..told.clone()
            },
        ] {
            assert!(more.is_more_than(&told), "{more:?}");
        }
    }
}
