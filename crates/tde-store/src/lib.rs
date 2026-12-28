//! Local state tde owns: the agent event log, the status it folds into and the
//! worktree records. Never work data.
//!
//! Decision 25: agents report their own state. A hook runs `tde hook <agent> <event>`
//! with the agent's payload on stdin; [`signal::from_hook`] turns that into one
//! [`Signal`], and [`EventLog::append`] adds it to `~/.local/state/tde/events/` with
//! the pane the hook ran in. [`Statuses::fold`] replays the log through one state
//! machine ([`Status`]): working, blocked, idle, done (not seen), error, and quiet
//! after a timeout.
//!
//! - [`event`]: the record and the append-only log.
//! - [`signal`]: per-agent maps from hook events to signals.
//! - [`status`]: the state machine, the viewed set and the Rex precedence rule.
//! - [`hermes`]: session-to-pane mapping and the `state.db` fallback, because Hermes
//!   hooks run in its gateway and carry no pane.
//! - [`todos`]: agents' todo lists folded into checks for the context sidebar.
//! - [`rex`]: `rex events --json --all` lines (OSC 7501 program status), read before
//!   hooks in Rex.
//! - [`frecency`]: how often and how recently items were opened, `frecency.json`.
//! - [`observe`]: `tde observe`'s last list of a host's sources, names only.
//! - [`worktree`]: worktree records in the SQLite database `tde.db`.
//! - [`lineage`]: spawn lineage, in the same database.
//! - [`suggested`]: suggested actions acted on or dismissed, and `auto` claims.

pub mod blocked;
pub mod event;
pub mod frecency;
pub mod hermes;
pub mod lineage;
pub mod observe;
mod private;
pub mod remote;
pub mod rex;
pub mod signal;
pub mod status;
pub mod suggested;
pub mod todos;
pub mod worktree;

pub use event::{
    Event, EventLog, KEEP_DAYS, PUSH_QUEUE, PUSH_QUEUE_MAX, Panes, Source, StoreError, data_dir,
    state_dir,
};
pub use frecency::{FrecencyStore, Visit};
pub use signal::{BlockKind, Signal};
pub use status::{Phase, Status, Statuses, Timeouts};
pub use todos::Todos;
pub use worktree::{Inserted, NewWorktree, Origin, Step, StepState, Worktree, WorktreeStore};
