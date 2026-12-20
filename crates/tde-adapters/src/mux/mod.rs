//! Multiplexer adapters: Rex, tmux and zellij (decisions 2, 12, 27, 28).
//!
//! A context has exactly one multiplexer ([`detect`]); tde never merges two into one
//! context. Each adapter reports that multiplexer's sessions, windows and panes as
//! items, and acts on them through [`Mux`], the surface the portal's keys call.
//!
//! Ids name their multiplexer, `<kind>:<host>:<mux>/<key>`, so a tmux pane and a Rex
//! block can never collide, and an adapter refuses an id that is not its own
//! ([`AdapterError::Foreign`]).

pub mod bridge;
pub mod events;
pub mod place;
pub mod poll;
pub mod prompt;
pub mod rex;
pub mod rex_control;
pub mod rex_poll;
pub mod spawn;
pub mod started;
pub mod tmux;
pub mod tmux_control;
pub mod zellij;

use tde_core::{EntityKind, HostId, ItemId, MuxKind, Profile, Switched};

use crate::{Adapter, AdapterError, Runner};

pub use bridge::{Launched, MuxBridge, RexRemote, RexServers, Startups, shell_line};
pub use place::Float;
pub use rex::Rex;
pub use spawn::{set_agent_of_pane, spawn_record, tmux_var_pid};
pub use tmux::Tmux;
pub use zellij::Zellij;

/// The environment variables that place tde inside a multiplexer.
///
/// Read once ([`Env::from_process`]) and passed in, so detection and "which session
/// am I in" are tested without touching the real environment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Env {
    /// `$TMUX`: the tmux socket, pid and session index.
    pub tmux: Option<String>,
    /// `$TMUX_PANE`: the pane tde runs in, for example `%12`.
    pub tmux_pane: Option<String>,
    /// `$REX_SESSION`: the Rex session id.
    pub rex_session: Option<String>,
    /// `$REX_BLOCK`: the Rex block id.
    pub rex_block: Option<String>,
    /// `$REX_CLIENT`: the Rex client to act on, when the user named one.
    pub rex_client: Option<String>,
    /// `$ZELLIJ`: set inside zellij.
    pub zellij: Option<String>,
    /// `$ZELLIJ_SESSION_NAME`: the zellij session.
    pub zellij_session: Option<String>,
    /// `$ZELLIJ_PANE_ID`: the zellij terminal pane number.
    pub zellij_pane: Option<String>,
    /// The tmux client a command acts for (`tde jump --client`), when it was not
    /// started from that client's own pane, as a `run-shell` key bind is not.
    /// Never read from the environment.
    pub tmux_client: Option<String>,
    /// Where Rex reads are shared between tde processes
    /// ([`rex_poll::default_dir`]): set by [`Env::from_process`], none elsewhere,
    /// so a test never reads or writes it.
    pub rex_cache: Option<std::path::PathBuf>,
}

/// The client this process's surface follows, captured at launch
/// ([`capture_client`]).
static CLIENT: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Set by [`serve_no_client`]: this process acts for no client.
static NO_CLIENT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Make this process act for no tmux or Rex client, whatever its environment: the
/// daemon's. Started from a popup it inherits `$TMUX` without `$TMUX_PANE`, and
/// would otherwise take that popup's client for its own for as long as it runs.
pub fn serve_no_client() {
    NO_CLIENT.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Capture the client a surface was started for (its key bind's `--client`: tmux
/// `#{client_name}`, Rex `ctx.client_id`), once per process: every
/// [`Env::from_process`] after it acts for that client, so a switch from the
/// surface moves the client that opened it, not whichever tmux would pick.
pub fn capture_client(name: &str) {
    if !name.is_empty() {
        let _ = CLIENT.set(name.to_owned());
    }
}

impl Env {
    /// The variables of this process. Empty values count as unset.
    ///
    /// Rex sets `$REX_BLOCK` in its terminals, and `$REX_SESSION` not in every
    /// version: inside a block that names no session, the session is the block's,
    /// asked of `rex` once per process ([`Env::with_rex_session`]).
    pub fn from_process() -> Self {
        static SESSION: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        static OWN_CLIENT: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        let mut env = Self::from_lookup(|k| std::env::var(k).ok());
        env.rex_cache = rex_poll::default_dir();
        let no_client = NO_CLIENT.load(std::sync::atomic::Ordering::Relaxed);
        if env.apply_client(no_client, CLIENT.get().map(String::as_str)) {
            // A popup or a run-shell, not a client's own pane: which client is
            // ambiguous to tmux, and may be tde's control client.
            env.tmux_client = OWN_CLIENT
                .get_or_init(|| tmux::own_client(&crate::SystemRunner, &env))
                .clone();
        }
        if env.needs_rex_session() {
            env.rex_session = SESSION
                .get_or_init(|| {
                    env.clone()
                        .with_rex_session(&crate::SystemRunner)
                        .rex_session
                })
                .clone();
        }
        env
    }

    /// Apply this process's client: none at all when it serves no client
    /// ([`serve_no_client`], `$REX_CLIENT` ignored too), else the captured one
    /// ([`capture_client`]), which wins over `$REX_CLIENT` as it does in tmux: an
    /// explicit `--client` names the client that opened the surface. Whether tmux's
    /// own client is still to be found: in tmux, outside any client's pane.
    fn apply_client(&mut self, no_client: bool, captured: Option<&str>) -> bool {
        if no_client {
            self.tmux_client = None;
            self.rex_client = None;
            false
        } else if let Some(c) = captured {
            if self.tmux.is_some() {
                self.tmux_client = Some(c.to_owned());
            } else {
                self.rex_client = Some(c.to_owned());
            }
            false
        } else {
            self.tmux.is_some() && self.tmux_pane.is_none()
        }
    }

    /// Whether the Rex session is known only through the block: `$REX_BLOCK` set,
    /// `$REX_SESSION` not, and no tmux or zellij that would win over Rex ([`detect`]).
    fn needs_rex_session(&self) -> bool {
        self.rex_session.is_none()
            && self.rex_block.is_some()
            && self.tmux.is_none()
            && self.zellij.is_none()
            && self.zellij_session.is_none()
    }

    /// `self` with the Rex session filled in from the block, when only the block is
    /// known: `rex block inspect` names the session a block is in. A block `rex`
    /// cannot find (no server, no `rex` on `PATH`) leaves it unset.
    #[must_use]
    pub fn with_rex_session(mut self, runner: &impl Runner) -> Self {
        if self.needs_rex_session()
            && let Some(block) = &self.rex_block
        {
            self.rex_session = rex::session_of_block(runner, block);
        }
        self
    }

    /// The variables as `lookup` reports them. Empty values count as unset.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let get = |k: &str| lookup(k).filter(|v| !v.is_empty());
        Self {
            tmux: get("TMUX"),
            tmux_pane: get("TMUX_PANE"),
            rex_session: get("REX_SESSION"),
            rex_block: get("REX_BLOCK"),
            rex_client: get("REX_CLIENT"),
            zellij: get("ZELLIJ"),
            zellij_session: get("ZELLIJ_SESSION_NAME"),
            zellij_pane: get("ZELLIJ_PANE_ID"),
            tmux_client: None,
            rex_cache: None,
        }
    }
}

/// The multiplexer of this context (decision 12); the innermost wins.
///
/// - `$TMUX` alone means tmux, also tmux inside Rex.
/// - `$TMUX` and zellij's variables together are ambiguous, because each passes its
///   variables to what it starts: zellij inside tmux inherits `$TMUX_PANE`, and a
///   tmux server started inside zellij hands `$ZELLIJ` to its panes. tde asks tmux
///   what runs in `$TMUX_PANE`: `zellij` there means zellij is inside it, and so is
///   the inner one. A tmux that does not answer (it exited after starting zellij)
///   also means zellij.
/// - zellij's variables without `$TMUX` mean zellij, also zellij inside Rex.
/// - `$REX_SESSION` or `$REX_BLOCK` means Rex: Rex sets the block in its terminals,
///   and the session not in every version.
/// - Otherwise `default`, the config's `default_mux`, which may be none.
pub fn detect(env: &Env, default: Option<MuxKind>, runner: &impl Runner) -> Option<MuxKind> {
    let zellij = env.zellij.is_some() || env.zellij_session.is_some();
    if env.tmux.is_some() {
        if zellij && tmux_runs_zellij(env, runner) {
            Some(MuxKind::Zellij)
        } else {
            Some(MuxKind::Tmux)
        }
    } else if zellij {
        Some(MuxKind::Zellij)
    } else if env.rex_session.is_some() || env.rex_block.is_some() {
        Some(MuxKind::Rex)
    } else {
        default
    }
}

/// Whether the tmux pane in `$TMUX_PANE` runs zellij, or tmux cannot say.
fn tmux_runs_zellij(env: &Env, runner: &impl Runner) -> bool {
    let Some(pane) = &env.tmux_pane else {
        return true;
    };
    runner
        .stdout(
            "tmux",
            &[
                "display-message",
                "-p",
                "-t",
                pane,
                "#{pane_current_command}",
            ],
        )
        .map_or(true, |out| out.trim() == "zellij")
}

/// Refuse a session name a multiplexer CLI would read as a flag, or that is empty.
pub(crate) fn check_name(mux: MuxKind, name: &str) -> Result<(), AdapterError> {
    if name.is_empty() || name.starts_with('-') {
        return Err(AdapterError::BadName {
            adapter: mux.name().to_owned(),
            name: name.to_owned(),
        });
    }
    Ok(())
}

/// Refuse a new name for a session, window or block that [`check_name`] refuses,
/// or that holds a control character: a newline or a tab would make a name that
/// no list of tde's or the multiplexer's shows as one line. The name itself is
/// passed as one argument, never through a shell, so `;` or `$(…)` in it are only
/// characters.
pub(crate) fn check_rename(mux: MuxKind, name: &str) -> Result<(), AdapterError> {
    check_name(mux, name)?;
    if name.chars().any(char::is_control) {
        return Err(AdapterError::BadName {
            adapter: mux.name().to_owned(),
            name: name.to_owned(),
        });
    }
    Ok(())
}

/// A session to create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSession {
    /// Its name.
    pub name: String,
    /// The working directory of its first pane.
    pub cwd: String,
    /// A program and its arguments to start in it instead of a shell, for example
    /// an agent. Passed to the multiplexer as separate arguments and never through
    /// a shell, so no argument is ever read as shell syntax (the user's shell may
    /// be fish, whose quoting differs from POSIX sh).
    pub command: Option<Vec<String>>,
}

/// The key table a [`Binding`] lives in.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum KeyTable {
    /// Keys the multiplexer takes with no prefix: tmux's `root` table, a Rex binding
    /// of one key. These are the keys a TDE surface can never receive.
    Root,
    /// Keys after the prefix: tmux's `prefix` table, a Rex key sequence.
    Prefix,
    /// Any other table or mode, by its name: a Rex mode such as `resize`.
    Other(String),
}

/// One key the live multiplexer binds, as it reports it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Binding {
    /// The table it is in.
    pub table: KeyTable,
    /// The keys as the multiplexer writes them: `C-h`, or `C-b c` with the prefix
    /// first; `ctrl+h`, or `ctrl+b>c` for a Rex sequence, as `init.lua` writes it.
    pub keys: String,
    /// What it does, as the multiplexer writes it: a tmux command line, or a Rex
    /// action followed by its arguments as `key=value`.
    pub command: String,
    /// How to run it from the CLI: for Rex, the action's `key=value` arguments, one
    /// argument each. Empty for tmux, which takes [`Binding::command`] whole.
    pub args: Vec<String>,
    /// What it does in words, where the multiplexer keeps a note for it (tmux's
    /// `list-keys -N`: `Split window horizontally`). Empty when there is none.
    pub note: String,
    /// tmux's `bind-key -r`: the key repeats, pressed again without the prefix.
    pub repeat: bool,
}

impl Binding {
    /// Whether it is a mouse event (tmux's `MouseDown1Pane`, `WheelUpStatus`, ...)
    /// rather than a key a keyboard sends.
    pub fn is_mouse(&self) -> bool {
        const MOUSE: [&str; 7] = [
            "Mouse",
            "Wheel",
            "DoubleClick",
            "TripleClick",
            "SecondClick",
            "ThirdClick",
            "DragEnd",
        ];
        let last = self.keys.rsplit(' ').next().unwrap_or(&self.keys);
        // tmux writes modifiers first: `M-MouseDown3Pane`, `C-S-WheelUpPane`.
        let mut key = last;
        while let Some(rest) = ["C-", "M-", "S-"].iter().find_map(|m| key.strip_prefix(m)) {
            key = rest;
        }
        MOUSE.iter().any(|m| key.starts_with(m))
    }
}

/// What the portal does with a multiplexer. Every target is an item id this adapter
/// reported; an id of another multiplexer or host is refused, never guessed at.
pub trait Mux: Adapter {
    /// Which multiplexer this is.
    fn kind(&self) -> MuxKind;

    /// The session tde runs in, from `$TMUX_PANE`, `$REX_SESSION` or
    /// `$ZELLIJ_SESSION_NAME`. `None` outside this multiplexer.
    fn current(&self) -> Result<Option<ItemId>, AdapterError>;

    /// Bring the client to a session, window or pane. Outside a client of this
    /// multiplexer (no `$TMUX`, no `$ZELLIJ`) there is none to bring, so nothing is
    /// switched and [`Switched::Attach`] says how to attach a terminal to it instead.
    /// Inside one the answer is always [`Switched::Done`].
    fn switch(&self, target: &ItemId) -> Result<Switched, AdapterError>;

    /// The pane the user is in now, in the session tde runs in: the active pane of
    /// its active window. Read on demand, so a surface that follows focus (the
    /// context sidebar) polls it rather than installing hooks. `None` outside this
    /// multiplexer, or where it cannot say (zellij).
    fn focused(&self) -> Result<Option<ItemId>, AdapterError> {
        Ok(None)
    }

    /// The pane tde itself runs in, from `$TMUX_PANE` or `$REX_BLOCK`. A surface that
    /// follows focus ignores it, so focusing the sidebar keeps what it shows.
    fn own_pane(&self) -> Option<ItemId> {
        None
    }

    /// Create a session, detached, and return its id. Switch to it with
    /// [`Mux::switch`].
    fn create(&self, new: &NewSession) -> Result<ItemId, AdapterError>;

    /// Open a new pane in `cwd` running `argv` (a program and its arguments, never
    /// read by a shell; empty for the user's shell), in
    /// `session` when given and else wherever the multiplexer puts a new window,
    /// and return the pane's id. Used to resume a saved conversation (decision 13).
    /// zellij does not do this yet; [`MuxBridge`] then starts a session that runs
    /// the command instead.
    fn open_pane(
        &self,
        session: Option<&ItemId>,
        cwd: &str,
        argv: &[String],
    ) -> Result<ItemId, AdapterError> {
        let _ = (session, cwd, argv);
        Err(AdapterError::Unsupported {
            adapter: self.kind().name().to_owned(),
            operation: "opening a pane",
        })
    }

    /// Rename what `item` is and return its new id: a session, and where the
    /// multiplexer names them, a window (a tmux window, a Rex tab) or a pane (a Rex
    /// block's label; on tmux, which names no pane, the window it is in). An id the
    /// adapter cannot rename is refused, never guessed at.
    fn rename(&self, item: &ItemId, name: &str) -> Result<ItemId, AdapterError>;

    /// Kill a session.
    fn kill(&self, session: &ItemId) -> Result<(), AdapterError>;

    /// Close a pane and what runs in it.
    fn kill_pane(&self, pane: &ItemId) -> Result<(), AdapterError> {
        let _ = pane;
        Err(AdapterError::Unsupported {
            adapter: self.kind().name().to_owned(),
            operation: "closing a pane",
        })
    }

    /// Type `text` into a pane, or into a session's active pane, then press Enter.
    /// The text goes as one argument and is never read by a shell or as keys.
    fn send(&self, target: &ItemId, text: &str) -> Result<(), AdapterError>;

    /// Type `text` into a pane, or into a session's active pane, with no Enter: a
    /// key for a select prompt, which acts on it by itself. Same rules as
    /// [`Mux::send`].
    fn type_text(&self, target: &ItemId, text: &str) -> Result<(), AdapterError> {
        let _ = (target, text);
        Err(AdapterError::Unsupported {
            adapter: self.name().to_owned(),
            operation: "typing without Enter",
        })
    }

    /// Whether [`Mux::type_text`] is implemented here: tmux and Rex, not zellij,
    /// whose `write-chars` is not tested to reach a pane that is not focused.
    fn types_keys(&self) -> bool {
        false
    }

    /// Whether a card's reply may go through [`Mux::send`] to a pane that may not
    /// have focus. Not zellij yet: `write-chars` is documented for the focused pane,
    /// and its `--pane-id` path is not verified on a real server.
    fn replies(&self) -> bool {
        true
    }

    /// The keys the running multiplexer binds in its root and prefix tables (and,
    /// for Rex, its modes). Empty when it cannot say, as for zellij.
    fn bindings(&self) -> Result<Vec<Binding>, AdapterError> {
        Ok(Vec::new())
    }

    /// The live root-table bindings as `(keys, command)` pairs: the keys the
    /// multiplexer takes before any TDE surface sees them (decision 57). Mouse
    /// events are left out.
    fn root_keys(&self) -> Result<Vec<(String, String)>, AdapterError> {
        Ok(self
            .bindings()?
            .into_iter()
            .filter(|b| b.table == KeyTable::Root && !b.is_mouse())
            .map(|b| (b.keys, b.command))
            .collect())
    }

    /// Run what a binding from [`Mux::bindings`] does, as if its keys were pressed.
    fn run_binding(&self, binding: &Binding) -> Result<(), AdapterError> {
        let _ = binding;
        Err(AdapterError::Unsupported {
            adapter: self.kind().name().to_owned(),
            operation: "running a key binding",
        })
    }

    /// Step out of the float this process runs in before it runs a binding (the key
    /// menu's Enter): hide that floating layer, so focus goes back to the pane it
    /// came from and the binding acts there, as if the float had closed first.
    /// `Ok(false)` when this process is not in a float the adapter can hide: tmux
    /// runs the key menu's choice after its popup has closed instead.
    fn leave_float(&self) -> Result<bool, AdapterError> {
        Ok(false)
    }

    /// The width in columns of the window or client the portal would float over, as
    /// the multiplexer reports it: not this process's terminal, which may be a
    /// narrow split of a wide window, or none at all when started from a key
    /// binding. `None` when it cannot say.
    fn window_cols(&self) -> Option<u16> {
        None
    }

    /// Open `float` in this multiplexer's floating layer, centered at about 80% x
    /// 70% and the whole window when narrow (decision 27). Returns once the layer is
    /// open, or, for tmux, once it closes. Run from a process inside the
    /// multiplexer.
    fn float(&self, float: &Float) -> Result<(), AdapterError> {
        let _ = float;
        Err(AdapterError::Unsupported {
            adapter: self.kind().name().to_owned(),
            operation: "a floating layer",
        })
    }

    /// Open `split` beside the pane the user is in, running its command and
    /// closing with it: tmux `split-window -h`, a Rex split after the focused
    /// block, a zellij pane to the right. Its `cols` is not used. A custom action's
    /// `open: split`.
    fn split(&self, split: &Float) -> Result<(), AdapterError> {
        let _ = split;
        Err(AdapterError::Unsupported {
            adapter: self.kind().name().to_owned(),
            operation: "a split",
        })
    }

    /// Whether this process runs in the multiplexer's popup rather than a pane: a
    /// tmux popup, which cannot open another over it ([`Mux::float`] would do
    /// nothing). tmux gives a popup's command no `$TMUX_PANE`.
    fn in_popup(&self) -> bool {
        false
    }

    /// What a session's focused pane, or a pane, shows now: its visible screen as
    /// terminal text, SGR colors kept, for the portal preview (decision 18). Read
    /// only; it never starts a server or changes the pane. Unsupported where the
    /// multiplexer cannot capture one pane on request (zellij's `dump-screen` writes a
    /// file and reads the focused pane only).
    fn capture(&self, target: &ItemId) -> Result<Screen, AdapterError> {
        let _ = target;
        Err(AdapterError::Unsupported {
            adapter: self.kind().name().to_owned(),
            operation: "capturing a pane",
        })
    }

    /// What the last [`Adapter::snapshot`] skipped past rather than failed on, for
    /// example a session that could not be listed. Draining: a second call returns
    /// nothing until the next snapshot.
    fn warnings(&self) -> Vec<AdapterError> {
        Vec::new()
    }

    /// The active window of each session and the active pane of each window, for a
    /// tree that shows them ([`poll::read_tree`]): what [`Mux::focused`] says of every
    /// session at once, so a surface reading that tree need not ask. Empty where the
    /// multiplexer cannot say (zellij). Rex answers from its last snapshot.
    fn active(&self) -> Result<Vec<ItemId>, AdapterError> {
        Ok(Vec::new())
    }

    /// What a session or pane this adapter creates is spawned from: the value of
    /// `TDE_SPAWN_PARENT` it puts in the child's environment ([`Env::spawn_parent`]).
    fn spawn_parent(&self) -> tde_core::spawn::SpawnParent {
        tde_core::spawn::SpawnParent::default()
    }

    /// The pid of the server this adapter talks to, where ids are numbered per
    /// server and reused after a restart (tmux). `None` elsewhere, or when it
    /// cannot say.
    fn server_pid(&self) -> Option<u32> {
        None
    }

    /// The id a session keeps across a rename, as a spawn row names it: tmux's
    /// `$N`. By default the key of the session's item id.
    fn session_key(&self, session: &ItemId) -> Option<String> {
        let marker = format!(":{}/", self.kind().name());
        let (_, key) = session.as_str().split_once(&marker)?;
        Some(key.to_owned())
    }

    /// Where a session not made by tde says it was spawned from, read from its own
    /// environment the first time it is seen: `TDE_SPAWN_PARENT`, else a
    /// `TMUX_PANE` the creating client left in it. `session` is the session's key
    /// ([`Mux::session_key`]). `None` where the multiplexer cannot say (Rex,
    /// zellij).
    fn spawned_from(&self, session: &str) -> Option<tde_core::spawn::SpawnParent> {
        let _ = session;
        None
    }
}

/// A pane's screen from [`Mux::capture`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Screen {
    /// The lines as the terminal draws them, with SGR escape sequences (`ESC [ … m`)
    /// for colors and attributes. A renderer turns them into styled lines.
    pub text: String,
}

/// The errors an adapter skips past during a snapshot, kept for [`Mux::warnings`].
#[derive(Debug, Default)]
pub(crate) struct Warnings(std::sync::Mutex<Vec<AdapterError>>);

impl Warnings {
    pub(crate) fn push(&self, e: AdapterError) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(e);
    }

    pub(crate) fn take(&self) -> Vec<AdapterError> {
        std::mem::take(
            &mut *self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }
}

/// The adapter for `kind` on the local host, boxed so a caller holds whichever
/// [`detect`] chose.
pub fn local<R: Runner + Sync + 'static>(
    kind: MuxKind,
    runner: R,
    host: HostId,
    profile: Profile,
    env: Env,
) -> Box<dyn Mux> {
    match kind {
        MuxKind::Rex => Box::new(Rex::new(runner, host, profile, env)),
        MuxKind::Tmux => Box::new(Tmux::new(runner, host, profile, env)),
        MuxKind::Zellij => Box::new(Zellij::new(runner, host, profile, env)),
    }
}

/// [`local`], for a reader on another thread: the portal's preview worker captures
/// panes through it while the UI thread keeps the keys.
pub fn local_shared<R: Runner + Send + Sync + 'static>(
    kind: MuxKind,
    runner: R,
    host: HostId,
    profile: Profile,
    env: Env,
) -> std::sync::Arc<dyn Mux + Send + Sync> {
    match kind {
        MuxKind::Rex => std::sync::Arc::new(Rex::new(runner, host, profile, env)),
        MuxKind::Tmux => std::sync::Arc::new(Tmux::new(runner, host, profile, env)),
        MuxKind::Zellij => std::sync::Arc::new(Zellij::new(runner, host, profile, env)),
    }
}

/// Builds and reads back the ids of one multiplexer on one host.
#[derive(Debug, Clone)]
pub(crate) struct Ids {
    host: HostId,
    mux: MuxKind,
}

impl Ids {
    pub(crate) const fn new(host: HostId, mux: MuxKind) -> Self {
        Self { host, mux }
    }

    pub(crate) const fn host(&self) -> &HostId {
        &self.host
    }

    /// `<kind>:<host>:<mux>/<key>`.
    pub(crate) fn id(&self, kind: EntityKind, key: &str) -> ItemId {
        ItemId::on_host(kind, &self.host, &format!("{}/{key}", self.mux.name()))
    }

    /// The kind and key of one of our ids, or [`AdapterError::Foreign`].
    pub(crate) fn parse<'a>(&self, id: &'a ItemId) -> Result<(EntityKind, &'a str), AdapterError> {
        for kind in [EntityKind::Session, EntityKind::Window, EntityKind::Pane] {
            let prefix = format!("{}:{}:{}/", kind.name(), self.host, self.mux.name());
            if let Some(key) = id.as_str().strip_prefix(&prefix)
                && !key.is_empty()
            {
                return Ok((kind, key));
            }
        }
        Err(self.foreign(id))
    }

    /// The key of one of our session ids.
    pub(crate) fn session<'a>(&self, id: &'a ItemId) -> Result<&'a str, AdapterError> {
        match self.parse(id)? {
            (EntityKind::Session, key) => Ok(key),
            _ => Err(self.foreign(id)),
        }
    }

    pub(crate) fn foreign(&self, id: &ItemId) -> AdapterError {
        AdapterError::Foreign {
            adapter: self.mux.name().to_owned(),
            id: id.clone(),
        }
    }

    pub(crate) fn parse_error(&self, message: impl Into<String>) -> AdapterError {
        AdapterError::Parse {
            adapter: self.mux.name().to_owned(),
            message: message.into(),
        }
    }
}

/// The first of `keys` that `v` has as a string (or a number, as text).
pub(crate) fn json_str(v: &serde_json::Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| match v.get(*k)? {
        serde_json::Value::String(s) if !s.is_empty() => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

/// The first of `keys` that `v` has as a boolean.
pub(crate) fn json_bool(v: &serde_json::Value, keys: &[&str]) -> Option<bool> {
    keys.iter().find_map(|k| v.get(*k)?.as_bool())
}

/// The first of `keys` that `v` has as a non-negative integer.
pub(crate) fn json_u64(v: &serde_json::Value, keys: &[&str]) -> Option<u64> {
    keys.iter().find_map(|k| v.get(*k)?.as_u64())
}

/// A JSON list: either the top-level array, or the array under the first of
/// `wrappers` (`{"sessions": [...]}`).
pub(crate) fn json_list(
    text: &str,
    wrappers: &[&str],
    ids: &Ids,
) -> Result<Vec<serde_json::Value>, AdapterError> {
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let v: serde_json::Value =
        serde_json::from_str(text).map_err(|e| ids.parse_error(format!("bad JSON: {e}")))?;
    match v {
        serde_json::Value::Array(a) => Ok(a),
        serde_json::Value::Null => Ok(Vec::new()),
        serde_json::Value::Object(mut o) => wrappers
            .iter()
            .find_map(|w| match o.remove(*w) {
                Some(serde_json::Value::Array(a)) => Some(a),
                _ => None,
            })
            .ok_or_else(|| ids.parse_error("expected a JSON list")),
        _ => Err(ids.parse_error("expected a JSON list")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CommandOutput, FixtureRunner};

    fn env(vars: &[(&str, &str)]) -> Env {
        Env::from_lookup(|k| {
            vars.iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| (*v).to_owned())
        })
    }

    #[test]
    fn tmux_wins_inside_rex() {
        let e = env(&[("TMUX", "/tmp/tmux-1/default,1,0"), ("REX_SESSION", "s1")]);
        assert_eq!(detect(&e, Some(MuxKind::Rex), &none()), Some(MuxKind::Tmux));
    }

    fn none() -> FixtureRunner {
        FixtureRunner::new()
    }

    #[test]
    fn serving_no_client_clears_tmux_and_rex_clients() {
        let mut e = env(&[("TMUX", "/path/to/tmux,1,0"), ("REX_CLIENT", "c-user")]);
        e.tmux_client = Some("/dev/pts/3".to_owned());
        assert!(!e.apply_client(true, Some("/dev/pts/4")));
        assert_eq!(e.tmux_client, None);
        assert_eq!(e.rex_client, None);

        let mut e = env(&[("REX_SESSION", "s1"), ("REX_CLIENT", "c-user")]);
        assert!(!e.apply_client(true, None));
        assert_eq!(e.rex_client, None);
    }

    #[test]
    fn an_explicit_client_wins_over_rex_client() {
        let mut e = env(&[("REX_SESSION", "s1"), ("REX_CLIENT", "c-env")]);
        assert!(!e.apply_client(false, Some("c-flag")));
        assert_eq!(e.rex_client.as_deref(), Some("c-flag"));
        assert_eq!(e.tmux_client, None);

        let mut e = env(&[("TMUX", "/path/to/tmux,1,0"), ("REX_CLIENT", "c-env")]);
        assert!(!e.apply_client(false, Some("/dev/pts/4")));
        assert_eq!(e.tmux_client.as_deref(), Some("/dev/pts/4"));

        // Nothing captured: `$REX_CLIENT` stands, and tmux outside a pane looks for
        // its own client.
        let mut e = env(&[("REX_SESSION", "s1"), ("REX_CLIENT", "c-env")]);
        assert!(!e.apply_client(false, None));
        assert_eq!(e.rex_client.as_deref(), Some("c-env"));
        let mut e = env(&[("TMUX", "/path/to/tmux,1,0")]);
        assert!(e.apply_client(false, None));
        let mut e = env(&[("TMUX", "/path/to/tmux,1,0"), ("TMUX_PANE", "%1")]);
        assert!(!e.apply_client(false, None));
    }

    fn pane_runs(command: &str) -> FixtureRunner {
        FixtureRunner::new().with(
            "tmux display-message -p -t %4 #{pane_current_command}",
            CommandOutput::ok(format!("{command}\n")),
        )
    }

    #[test]
    fn tmux_and_zellij_together_ask_tmux_which_is_inside() {
        let e = env(&[
            ("TMUX", "/tmp/tmux-1/default,1,0"),
            ("TMUX_PANE", "%4"),
            ("ZELLIJ", "0"),
            ("ZELLIJ_SESSION_NAME", "api"),
        ]);
        // zellij started inside tmux: the tmux pane runs zellij.
        assert_eq!(
            detect(&e, None, &pane_runs("zellij")),
            Some(MuxKind::Zellij)
        );
        // tmux started inside zellij: the tmux pane runs tde's shell.
        assert_eq!(detect(&e, None, &pane_runs("zsh")), Some(MuxKind::Tmux));
        // tmux is gone: only zellij is left.
        assert_eq!(detect(&e, None, &none()), Some(MuxKind::Zellij));
    }

    #[test]
    fn rex_session_without_tmux_is_rex() {
        let e = env(&[("REX_SESSION", "s1"), ("REX_BLOCK", "b1")]);
        assert_eq!(detect(&e, Some(MuxKind::Tmux), &none()), Some(MuxKind::Rex));
    }

    #[test]
    fn a_rex_block_without_a_session_is_rex_and_rex_names_its_session() {
        let e = env(&[("REX_BLOCK", "block:b1")]);
        assert_eq!(detect(&e, Some(MuxKind::Tmux), &none()), Some(MuxKind::Rex));
        let inspect = FixtureRunner::new().with(
            "rex --autostart=false block inspect block:b1 --json",
            CommandOutput::ok(r#"{"session_id": "session:s1", "block": {"block_id": "block:b1"}}"#),
        );
        let filled = e.clone().with_rex_session(&inspect);
        assert_eq!(filled.rex_session.as_deref(), Some("session:s1"));
        // No rex to ask: the block is still Rex, with no session.
        assert_eq!(e.clone().with_rex_session(&none()).rex_session, None);
        // A session Rex set is kept, and tmux around the block is never asked about.
        let set = env(&[("REX_BLOCK", "block:b1"), ("REX_SESSION", "session:s2")]);
        assert_eq!(
            set.with_rex_session(&inspect).rex_session.as_deref(),
            Some("session:s2")
        );
        let in_tmux = env(&[
            ("REX_BLOCK", "block:b1"),
            ("TMUX", "/tmp/tmux-1/default,1,0"),
        ]);
        assert_eq!(in_tmux.with_rex_session(&inspect).rex_session, None);
    }

    #[test]
    fn zellij_inside_rex_is_zellij() {
        let e = env(&[("REX_SESSION", "s1"), ("ZELLIJ", "0")]);
        assert_eq!(
            detect(&e, Some(MuxKind::Tmux), &none()),
            Some(MuxKind::Zellij)
        );
    }

    #[test]
    fn neither_is_the_configured_default() {
        for k in MuxKind::ALL {
            assert_eq!(detect(&Env::default(), Some(k), &none()), Some(k));
        }
        assert_eq!(detect(&Env::default(), None, &none()), None);
    }

    #[test]
    fn empty_variables_count_as_unset() {
        let e = env(&[("TMUX", ""), ("REX_SESSION", "s1")]);
        assert_eq!(e.tmux, None);
        assert_eq!(detect(&e, Some(MuxKind::Tmux), &none()), Some(MuxKind::Rex));
    }

    #[test]
    fn names_that_read_as_flags_are_refused() {
        for bad in ["", "-x", "--help"] {
            let err = check_name(MuxKind::Tmux, bad).expect_err("bad");
            assert!(matches!(err, AdapterError::BadName { .. }), "{err}");
        }
        check_name(MuxKind::Tmux, "api-2").expect("fine");
    }

    #[test]
    fn a_new_name_with_a_control_character_is_refused_and_shell_text_is_not() {
        for bad in ["", "-x", "a\nb", "a\rb", "tab\there", "esc\u{1b}[31m"] {
            let err = check_rename(MuxKind::Tmux, bad).expect_err("bad");
            assert!(
                matches!(err, AdapterError::BadName { .. }),
                "{bad:?}: {err}"
            );
        }
        // Only characters: each name goes to the multiplexer as one argument.
        for fine in ["a;b", "$(touch x)", "`id`", "it's \"x\"", "api 2"] {
            check_rename(MuxKind::Rex, fine).expect(fine);
        }
    }

    #[test]
    fn ids_round_trip_and_refuse_other_muxes_and_hosts() {
        let ids = Ids::new(HostId::new("host-a"), MuxKind::Tmux);
        let s = ids.id(EntityKind::Session, "api");
        assert_eq!(s.as_str(), "session:host-a:tmux/api");
        assert_eq!(ids.session(&s).expect("ours"), "api");
        let p = ids.id(EntityKind::Pane, "%3");
        assert_eq!(ids.parse(&p).expect("ours"), (EntityKind::Pane, "%3"));
        assert!(ids.session(&p).is_err(), "a pane is not a session");

        let rex = Ids::new(HostId::new("host-a"), MuxKind::Rex).id(EntityKind::Session, "api");
        let other_host =
            Ids::new(HostId::new("host-b"), MuxKind::Tmux).id(EntityKind::Session, "api");
        for id in [rex, other_host, ItemId::new("project:example.com/team/api")] {
            let err = ids.parse(&id).expect_err("foreign");
            assert!(matches!(err, AdapterError::Foreign { .. }), "{err}");
        }
    }

    #[test]
    fn json_lists_may_be_wrapped_or_empty() {
        let ids = Ids::new(HostId::new("host-a"), MuxKind::Rex);
        assert_eq!(json_list("", &[], &ids).expect("empty").len(), 0);
        assert_eq!(json_list("null", &[], &ids).expect("null").len(), 0);
        assert_eq!(json_list("[{}, {}]", &[], &ids).expect("array").len(), 2);
        let wrapped = json_list(r#"{"sessions": [{}]}"#, &["sessions"], &ids).expect("wrapped");
        assert_eq!(wrapped.len(), 1);
        assert!(json_list("{}", &["sessions"], &ids).is_err());
        assert!(json_list("not json", &[], &ids).is_err());
    }
}
