//! Entity kinds and states.
//!
//! Only the names live here; the entity model itself is in [`crate::model`]. Icons and
//! theme colors are keyed on these, so the lists are the single source.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Every kind of entity tde shows (epic "Model").
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    /// A machine tde reaches, local or remote.
    Host,
    /// A projects directory.
    Root,
    /// A repo or directory.
    Project,
    /// A git or jj worktree of a project.
    Worktree,
    /// A story, issue, handoff or plan file.
    WorkItem,
    /// A multiplexer session.
    Session,
    /// A multiplexer window.
    Window,
    /// A Rex block or tmux pane.
    Pane,
    /// A coding agent.
    Agent,
    /// A saved agent conversation that can be resumed.
    Conversation,
    /// A bookmark to any other entity.
    Bookmark,
}

impl EntityKind {
    /// All kinds, in display order.
    pub const ALL: [Self; 11] = [
        Self::Host,
        Self::Root,
        Self::Project,
        Self::Worktree,
        Self::WorkItem,
        Self::Session,
        Self::Window,
        Self::Pane,
        Self::Agent,
        Self::Conversation,
        Self::Bookmark,
    ];

    /// The name tde shows and accepts, for example `work_item`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Root => "root",
            Self::Project => "project",
            Self::Worktree => "worktree",
            Self::WorkItem => "work_item",
            Self::Session => "session",
            Self::Window => "window",
            Self::Pane => "pane",
            Self::Agent => "agent",
            Self::Conversation => "conversation",
            Self::Bookmark => "bookmark",
        }
    }
}

/// The state of an entity (decision 39). Each has its own glyph; color is a second
/// cue, never the only one.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Waiting on the user.
    Blocked,
    /// Finished, result not seen yet.
    Done,
    /// Running.
    Working,
    /// Working, but tde has heard nothing for `status.silent_after`: working that tde
    /// cannot see. An unknown, not a warning (a long tool call looks the same).
    #[serde(alias = "stalled")]
    Silent,
    /// Alive and waiting for input.
    Idle,
    /// Failed.
    Error,
    /// Nothing live: quiet or cached.
    Quiet,
}

impl State {
    /// All states, in display order.
    pub const ALL: [Self; 7] = [
        Self::Blocked,
        Self::Done,
        Self::Working,
        Self::Silent,
        Self::Idle,
        Self::Error,
        Self::Quiet,
    ];

    /// The name tde shows and accepts, for example `blocked`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Blocked => "blocked",
            Self::Done => "done",
            Self::Working => "working",
            Self::Silent => "silent",
            Self::Idle => "idle",
            Self::Error => "error",
            Self::Quiet => "quiet",
        }
    }
}

#[cfg(test)]
mod silent_tests {
    use super::*;

    #[test]
    fn silent_is_written_silent_and_the_old_stalled_is_still_read() {
        assert_eq!(
            serde_json::to_string(&State::Silent).expect("ser"),
            "\"silent\""
        );
        assert_eq!(State::Silent.name(), "silent");
        for text in ["\"silent\"", "\"stalled\""] {
            let s: State = serde_json::from_str(text).expect(text);
            assert_eq!(s, State::Silent);
        }
    }
}
