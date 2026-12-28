//! Source and multiplexer adapters (principle 2, decision 11).
//!
//! An adapter turns what a source exposes (files, command output) into
//! [`tde_core::Item`]s. Adapters are pure: they read through a [`Runner`], never
//! `std::process` directly, so a test hands them fixtures and the daemon can later
//! run the same code against a remote host.
//!
//! - [`Adapter`]: the trait every source implements.
//! - [`runner`]: the one seam for command execution, with a real and a fixture runner.
//! - [`host::LocalHost`]: the machine tde runs on.
//! - [`mux`]: Rex, tmux and zellij, the [`mux::Mux`] actions, and [`mux::MuxBridge`],
//!   which carries out the portal's `MuxActions` with them.
//! - [`git`]: worktree lists and worktree state, read through `git` subprocesses.
//! - [`forge`]: a branch's MR or PR status from `glab`/`gh`, and its place in a gh stack.
//! - [`conversations`]: saved claude, pi, opencode and Hermes conversations, their
//!   metadata cache, and folding a running agent into its conversation.
//! - [`logos`]: agent logos found in their local installs, and SVGs rasterized and cached.
//! - [`observe`]: the logs and metrics sources of `tde observe` on a host, found
//!   in one bounded probe.
//! - [`fake::Fake`]: the mockup data, for tests, demos and the benchmark.
//! - [`setup`]: `tde setup <agent>`, merging status hooks into agents' configs.
//! - [`projects`]: repos under roots, zoxide, the sesh config, and the project preview.
//! - [`tickets`]: ticket source commands and the sidebar's ticket source.

pub mod action_facts;
pub mod conversations;
pub mod fake;
pub mod forge;
pub mod git;
pub mod host;
pub mod logos;
pub mod mux;
pub mod observe;
pub mod projects;
pub mod remote;
pub mod runner;
pub mod setup;
pub mod tickets;

use thiserror::Error;

use tde_core::{Item, ItemId};

pub use fake::{Fake, FakeWork};
pub use host::LocalHost;
pub use mux::{Mux, NewSession};
pub use runner::{
    BoundedRunner, Cancel, CancelOnDrop, CommandOutput, DirEntry, FixtureRunner, Runner,
    SystemRunner,
};

/// A source of items.
pub trait Adapter {
    /// A short name for messages, for example `tmux` or `fake`.
    fn name(&self) -> &str;

    /// Everything the source knows now. Items may repeat a project another adapter
    /// also reports (same remote); build a [`tde_core::Graph`] to merge and check them.
    fn snapshot(&self) -> Result<Vec<Item>, AdapterError>;

    /// A stream of changes, for the daemon. Declared so adapters are shaped for it;
    /// no adapter implements it until the daemon story does.
    fn subscribe(&self) -> Result<Subscription, AdapterError> {
        Err(AdapterError::Unsupported {
            adapter: self.name().to_owned(),
            operation: "subscribe",
        })
    }
}

/// A change stream from [`Adapter::subscribe`]. Opaque until the daemon story gives
/// it events.
#[derive(Debug)]
#[non_exhaustive]
pub struct Subscription {}

/// Why an adapter could not report.
#[derive(Debug, Error)]
pub enum AdapterError {
    /// A command could not be started.
    #[error("{program}: {source}")]
    Spawn {
        /// The program.
        program: String,
        /// Why.
        #[source]
        source: std::io::Error,
    },
    /// A command ran and failed.
    #[error("{program} exited with {code}: {stderr}", code = code.map_or_else(|| "a signal".to_owned(), |c| c.to_string()))]
    Failed {
        /// The program.
        program: String,
        /// Its exit code, `None` when killed by a signal.
        code: Option<i32>,
        /// Its standard error, trimmed.
        stderr: String,
    },
    /// A command's output was not what the adapter expects.
    #[error("{adapter}: {message}")]
    Parse {
        /// The adapter.
        adapter: String,
        /// What was wrong.
        message: String,
    },
    /// An id this adapter did not report: another multiplexer's, or another host's.
    /// Adapters refuse rather than guess, so two multiplexers never mix (decision 12).
    #[error("{adapter}: {id} is not one of mine")]
    Foreign {
        /// The adapter.
        adapter: String,
        /// The id.
        id: ItemId,
    },
    /// A name the multiplexer's CLI would misread: empty, starting with `-`, or
    /// (for a rename) holding a control character.
    #[error("{adapter}: {name:?} is not a usable name")]
    BadName {
        /// The adapter.
        adapter: String,
        /// The name.
        name: String,
    },
    /// The session an action was aimed at, by the multiplexer's own id, no longer
    /// exists. Never retried by name: the name may belong to another session now.
    #[error("{adapter}: session gone ({id})")]
    SessionGone {
        /// The adapter.
        adapter: String,
        /// The id of the session that is gone.
        id: ItemId,
    },
    /// The multiplexer needs a client to do this and none is connected, and it has
    /// no way to attach one from a terminal: Rex switches its app, and with no app
    /// open there is nothing to switch. `command` does it once one is.
    #[error("{adapter}: {why}; open it, then run: {command}")]
    NoClient {
        /// The adapter.
        adapter: String,
        /// What is missing, for example `no Rex app is connected`.
        why: String,
        /// The command line that does the action then.
        command: String,
    },
    /// The adapter will not do this to this target, and says why: a Rex block tde
    /// opened keeps the label its marks are in.
    #[error("{adapter}: {why}")]
    Refused {
        /// The adapter.
        adapter: String,
        /// Why not.
        why: String,
    },
    /// The adapter does not do this yet.
    #[error("{adapter}: {operation} is not implemented")]
    Unsupported {
        /// The adapter.
        adapter: String,
        /// The operation.
        operation: &'static str,
    },
}
