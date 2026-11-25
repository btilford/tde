//! The multiplexer actions a surface asks for, behind a small trait.
//!
//! The portal decides *what* to do (switch to this session, kill those two) and
//! calls a [`MuxActions`]. The multiplexer adapters (Rex, tmux, zellij) implement it;
//! `--fake` and the tests use a recording fake. Nothing here talks to a terminal.

use crate::ItemId;

/// What an action acts on: the row's item, with what the multiplexer needs to find it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Target {
    /// The item. For [`MuxActions::kill`] and [`MuxActions::rename`] this is always
    /// the **session's** id, as the mux adapter reported it, even when the user
    /// picked the session's agent row. For [`MuxActions::switch`] and
    /// [`MuxActions::new_session`] it is the row's item (a session, agent, project
    /// or saved conversation); for [`MuxActions::send`], the session or agent row
    /// whose pane runs the agent.
    pub id: ItemId,
    /// Its name as shown, for example the session name.
    pub name: String,
    /// Its directory, when it has one: the project clone or the pane's cwd.
    pub path: Option<String>,
}

/// A key the multiplexer binds, for the `?` menu (decision 23).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MuxKey {
    /// The multiplexer: `rex`, `tmux` or `zellij`.
    pub mux: String,
    /// The keys as the multiplexer writes them, for example `C-b c` or `ctrl+b>c`.
    pub keys: String,
    /// What it does, for example `new-window` or `client.tab.new`.
    pub action: String,
}

/// A multiplexer action that failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MuxError {
    /// No multiplexer is running or configured.
    #[error("no multiplexer available")]
    NoMux,
    /// The multiplexer cannot do this for this target, for example kill a project.
    #[error("{0}")]
    Unsupported(String),
    /// The multiplexer reported an error.
    #[error("{0}")]
    Failed(String),
}

/// The multiplexer actions surfaces need.
pub trait MuxActions {
    /// Switch the client to `target`: a live session is selected, a project or saved
    /// conversation gets a session created in its directory first (decision 20).
    fn switch(&mut self, target: &Target) -> Result<(), MuxError>;
    /// Start a new session in `target`'s directory, named `name`.
    fn new_session(&mut self, target: &Target, name: &str) -> Result<(), MuxError>;
    /// Rename the session `target` to `name`.
    fn rename(&mut self, target: &Target, name: &str) -> Result<(), MuxError>;
    /// Kill the session `target`. The surface has already asked.
    fn kill(&mut self, target: &Target) -> Result<(), MuxError>;
    /// Send `text` to the agent in `target`'s pane, as typed input.
    fn send(&mut self, target: &Target, text: &str) -> Result<(), MuxError>;
    /// Type `text` into `target`'s pane with no Enter: a key for a select prompt.
    fn type_keys(&mut self, target: &Target, text: &str) -> Result<(), MuxError> {
        let _ = (target, text);
        Err(MuxError::Unsupported(
            "typing without Enter is not supported here".to_owned(),
        ))
    }
    /// Whether [`MuxActions::type_keys`] types here: a card's digits answer only
    /// then, and say "answer in the pane" otherwise.
    fn types_keys(&self) -> bool {
        false
    }
    /// Whether [`MuxActions::send`] can reach an agent at all: `r` replies only then.
    fn sends(&self) -> bool {
        true
    }
    /// The keys the multiplexer binds, for the `?` menu. Empty when unknown.
    fn keys(&mut self) -> Vec<MuxKey>;
    /// Run a multiplexer key's action, chosen from the `?` menu.
    fn run_key(&mut self, key: &MuxKey) -> Result<(), MuxError>;
}
