//! The multiplexer actions a surface asks for, behind a small trait.
//!
//! The portal decides *what* to do (switch to this session, kill those two) and
//! calls a [`MuxActions`]. The multiplexer adapters (Rex, tmux, zellij) implement it;
//! `--fake` and the tests use a recording fake. Nothing here talks to a terminal.

use crate::ItemId;

/// What an action acts on: the row's item, with what the multiplexer needs to find it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Target {
    /// The item. For [`MuxActions::kill`] this is always the **session's** id, as
    /// the mux adapter reported it, even when the user picked the session's agent
    /// row; for [`MuxActions::rename`] too, or a window's or pane's id, as the mux
    /// adapter reported it, for a rename of that window or pane. For [`MuxActions::switch`] and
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

/// What a switch came to.
///
/// Inside a multiplexer client the client is moved and that is the end of it. Outside
/// one (a plain terminal, no `$TMUX` or `$ZELLIJ`) there is no client to move, so the
/// adapter says how to attach this terminal to the target instead, and the caller
/// runs that once it has given the terminal back.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use = "outside a client, the switch is not done until the terminal attaches"]
pub enum Switched {
    /// The client shows the target now.
    Done,
    /// No client to move: attach this terminal with [`Attach::argv`].
    Attach(Attach),
}

/// How to attach a terminal to a switch's target, from outside the multiplexer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attach {
    /// The program and its arguments, for example `tmux attach-session -t =api`.
    /// Run as given, never through a shell.
    pub argv: Vec<String>,
    /// What the attach cannot do, to tell the user: zellij attaches to the session,
    /// not to one of its tabs.
    pub note: Option<String>,
}

impl Attach {
    /// An attach running `argv`, with nothing to say about it.
    pub fn new<S: Into<String>>(argv: impl IntoIterator<Item = S>) -> Self {
        Self {
            argv: argv.into_iter().map(Into::into).collect(),
            note: None,
        }
    }

    /// The same attach, with `note` to tell the user.
    #[must_use]
    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }

    /// [`Attach::argv`] as one POSIX `sh` line, to show a person.
    pub fn line(&self) -> String {
        shell_line(&self.argv)
    }
}

impl Attach {
    /// Run `argv` in `cwd` in this terminal: `sh` changes to the directory, given as
    /// an argument and never read as shell text, then runs the program.
    pub fn in_dir(argv: &[String], cwd: Option<&str>) -> Self {
        match cwd {
            None => Self::new(argv.iter().cloned()),
            Some(dir) => {
                let mut a: Vec<String> = [
                    "sh",
                    "-c",
                    "cd -- \"$1\" || exit; shift; exec \"$@\"",
                    "sh",
                    dir,
                ]
                .map(str::to_owned)
                .into();
                a.extend(argv.iter().cloned());
                Self::new(a)
            }
        }
    }
}

/// `argv` as one POSIX `sh` command line, for showing to a person. Never run: tde
/// passes argv to programs as separate arguments, because a user's shell (fish) does
/// not read POSIX quoting the same way.
pub fn shell_line(argv: &[String]) -> String {
    argv.iter()
        .map(|a| {
            let plain = !a.is_empty()
                && a.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-./:=@%+,".contains(&b));
            if plain {
                a.clone()
            } else {
                format!("'{}'", a.replace('\'', r"'\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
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
    /// The multiplexer is still being read (a surface drawn before its sessions
    /// arrived): nothing was done, and the same action works in a moment.
    #[error("the sessions are still loading: try again in a moment")]
    StillLoading,
}

/// The multiplexer actions surfaces need.
pub trait MuxActions {
    /// Switch the client to `target`: a live session is selected, a project or saved
    /// conversation gets a session created in its directory first (decision 20).
    /// Outside a client, [`Switched::Attach`] says how to attach to it instead.
    fn switch(&mut self, target: &Target) -> Result<Switched, MuxError>;
    /// Start a new session in `target`'s directory, named `name`, and switch to it
    /// as [`MuxActions::switch`] does.
    fn new_session(&mut self, target: &Target, name: &str) -> Result<Switched, MuxError>;
    /// Rename the session `target` to `name`; or, where the multiplexer names
    /// them, the window or pane `target` (a tmux window, which a tmux pane's id
    /// stands for; a Rex tab or block).
    fn rename(&mut self, target: &Target, name: &str) -> Result<(), MuxError>;
    /// Kill the session `target`. The surface has already asked.
    fn kill(&mut self, target: &Target) -> Result<(), MuxError>;
    /// Take in a fresh snapshot, `items`: a surface that outlives the snapshot it
    /// opened on calls this on each new one, so its actions go to what is there
    /// now. Nothing to do by default.
    fn refresh(&mut self, items: &[crate::Item]) {
        let _ = items;
    }
    /// Close the pane `target` and what runs in it. The surface has already asked.
    fn close_pane(&mut self, target: &Target) -> Result<(), MuxError> {
        let _ = target;
        Err(MuxError::Unsupported(
            "closing a pane is not supported here".to_owned(),
        ))
    }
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
    /// Open a custom action's command ([`crate::custom_actions::Prepared`]) where
    /// it says: a popup over the window or a split beside the pane you are in.
    /// [`Switched::Attach`] when it must run in this terminal instead, once the
    /// surface has closed: a tmux popup cannot open over another, so a popup action
    /// chosen in a surface that is itself in a tmux popup takes that popup's place.
    fn open(&mut self, action: &crate::custom_actions::Prepared) -> Result<Switched, MuxError> {
        let _ = action;
        Err(MuxError::Unsupported(
            "opening an action is not supported here".to_owned(),
        ))
    }
    /// The keys the multiplexer binds, for the `?` menu. Empty when unknown.
    fn keys(&mut self) -> Vec<MuxKey>;
    /// Run a multiplexer key's action, chosen from the `?` menu.
    fn run_key(&mut self, key: &MuxKey) -> Result<(), MuxError>;
}
