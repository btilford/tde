//! [`MuxBridge`]: the portal's [`MuxActions`] carried out by a [`Mux`] adapter.
//!
//! The portal names what to act on with a [`Target`] (contract in
//! `tde_core::actions`). Most targets are this multiplexer's own sessions, windows and
//! panes, which go to the adapter as they are. The others are resolved here, from the
//! items of the snapshot the portal opened on:
//!
//! - an agent acts through the pane that runs it;
//! - a saved conversation resumes in a new pane in its directory, running its
//!   agent's resume command (decision 13), or switches to the pane its agent runs
//!   in when it is running now;
//! - a project (or a conversation with no resume command) switches to the session
//!   of the same name, or a new one in its directory (decision 20).

use std::collections::{HashMap, HashSet};

use tde_core::custom_actions::{Open, Prepared, Via};
use tde_core::{
    Attach, Detail, EntityKind, Item, ItemId, LinkKind, MuxActions, MuxError, MuxKey, MuxKind,
    Switched, Target,
};

use super::tmux::tmux_name;
use super::{Binding, KeyTable, Mux, NewSession};
use crate::{AdapterError, Runner};

/// Opens a custom action on another Rex server: what a [`MuxBridge`] does with a
/// row reached through Rex ([`Via::Rex`]).
pub trait RexRemote {
    /// Open `action`, whose `via` is [`Via::Rex`], on its server.
    fn open(&self, action: &Prepared) -> Result<(), AdapterError>;
}

/// [`RexRemote`] through the `rex` CLI, run by a [`Runner`]
/// ([`super::rex::open_action`]).
#[derive(Debug, Clone)]
pub struct RexServers<R>(pub R);

impl<R: Runner> RexRemote for RexServers<R> {
    fn open(&self, action: &Prepared) -> Result<(), AdapterError> {
        super::rex::open_action(&self.0, action).unwrap_or_else(|| {
            Err(AdapterError::Unsupported {
                adapter: MuxKind::Rex.name().to_owned(),
                operation: "an action that is not on a Rex server",
            })
        })
    }
}

/// Carries out the portal's actions with one multiplexer.
pub struct MuxBridge {
    mux: Box<dyn Mux>,
    /// Where an action on a row of another Rex server opens; `None`: refused.
    remote: Option<Box<dyn RexRemote>>,
    /// Agent → the pane that runs it.
    pane_of: HashMap<ItemId, ItemId>,
    /// Session → the panes in it that run an agent, in snapshot order.
    agent_panes: HashMap<ItemId, Vec<ItemId>>,
    /// The sessions by name, for "switch to the project's session": the name the
    /// multiplexer keeps, or the shown one when it is the same.
    sessions: HashMap<String, ItemId>,
    /// Sessions shown under a shorter name than the one the multiplexer keeps
    /// (workmux's `<glyph> api` is shown as `api`), by the shown name. Matched only
    /// when no session has the name itself and only one is shown under it.
    shown_as: Vec<(String, ItemId)>,
    /// Ids the multiplexer reported, sessions, windows and panes.
    own: HashSet<ItemId>,
    /// Where a new session starts when its target has no directory.
    cwd: String,
    /// What [`MuxActions::keys`] last returned, to run one.
    bindings: Vec<Binding>,
    /// Rows whose session was renamed: the row's id, as the portal holds it, to
    /// the session's id now. tmux and zellij key sessions by name and the portal
    /// does not rebuild its rows, so a row keeps its id from before a rename. Only
    /// a row's own id is ever a key, never an id a session held in between, so one
    /// session's rename cannot redirect another session's row.
    moved: HashMap<ItemId, ItemId>,
    /// Rows whose session was killed, and pinned sessions that were killed. They
    /// never act again, so a later session that takes the same name is not reached
    /// through them.
    killed: HashSet<ItemId>,
    /// Session rows whose snapshot item carried the multiplexer's own id for the
    /// session (tmux's `$N`): the row's id to an id built on that key. A pinned
    /// row resolves to its pin before anything is looked up, and every piece of
    /// state about its session (`agent_panes`, `killed`) is keyed by the pin, never
    /// by a name. A rename, in tde or outside it, does not change the pin and no
    /// new session can take it, so a stale row never reaches another session. A
    /// pin that is gone fails; there is no fallback to the name. Pinned rows never
    /// enter `moved`.
    pinned: HashMap<ItemId, ItemId>,
    /// Saved conversations: how to resume each.
    resumes: HashMap<ItemId, Resume>,
    /// Where a conversation with no directory resumes: `$HOME` (decision 13).
    home: Option<String>,
    /// The session tde runs in, where a resumed conversation with no directory
    /// opens its pane.
    current: Option<ItemId>,
    /// The sessions that run in a checkout, by the checkout's path: where a resumed
    /// conversation in that checkout opens its pane.
    checkouts: Vec<(String, ItemId)>,
    /// Told about every agent tde starts in a pane.
    on_launch: Option<LaunchHook>,
    /// Told about every session and pane tde creates, with what it was spawned
    /// from ([`super::spawn_record`]).
    on_spawn: Option<SpawnHook>,
    /// The command to type into a session tde creates, by the session's name and the
    /// directory it starts in (sesh's `startup_command`).
    startups: Startups,
}

/// Startup commands by `(session name, directory)`: see [`MuxBridge::with_startups`].
pub type Startups = HashMap<(String, String), String>;

/// What [`MuxBridge::on_launch`] calls.
type LaunchHook = Box<dyn FnMut(&Launched)>;

/// What [`MuxBridge::on_spawn`] calls.
type SpawnHook = Box<dyn FnMut(&tde_core::spawn::Spawn)>;

/// How to resume one saved conversation.
#[derive(Debug, Clone)]
struct Resume {
    program: String,
    session: String,
    cwd: Option<String>,
    argv: Vec<String>,
    pane: Option<ItemId>,
}

/// An agent tde started in a pane, to resume a saved conversation. Hermes hooks
/// carry no pane, so the caller records this to map the session to the pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launched {
    /// The agent program.
    pub program: String,
    /// The conversation's session id.
    pub session: String,
    /// The pane it runs in.
    pub pane: ItemId,
}

impl std::fmt::Debug for MuxBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MuxBridge")
            .field("mux", &self.mux.kind())
            .field("sessions", &self.sessions.len())
            .finish_non_exhaustive()
    }
}

/// What a bridge knows of the multiplexer's items, by row.
struct Index {
    pinned: HashMap<ItemId, ItemId>,
    resumes: HashMap<ItemId, Resume>,
    pane_of: HashMap<ItemId, ItemId>,
    agent_panes: HashMap<ItemId, Vec<ItemId>>,
    sessions: HashMap<String, ItemId>,
    shown_as: Vec<(String, ItemId)>,
    own: HashSet<ItemId>,
    checkouts: Vec<(String, ItemId)>,
}

impl Index {
    fn of(kind: MuxKind, items: &[Item]) -> Self {
        let mux_item = |i: &&Item| {
            matches!(
                i.kind(),
                EntityKind::Session | EntityKind::Window | EntityKind::Pane
            ) && is_of(&i.id, kind)
        };
        let by_id: HashMap<&ItemId, &Item> = items.iter().map(|i| (&i.id, i)).collect();
        let pinned: HashMap<ItemId, ItemId> = items
            .iter()
            .filter(mux_item)
            .filter_map(|item| match &item.detail {
                Detail::Session { key: Some(key), .. } => Some((
                    item.id.clone(),
                    ItemId::on_host(
                        EntityKind::Session,
                        &item.host,
                        &format!("{}/{key}", kind.name()),
                    ),
                )),
                _ => None,
            })
            .collect();
        // A pane's session, by its pin when it has one.
        let session_of = |pane: &Item| -> Option<ItemId> {
            let mut at = pane;
            for _ in 0..4 {
                if at.kind() == EntityKind::Session {
                    return Some(pinned.get(&at.id).unwrap_or(&at.id).clone());
                }
                at = by_id.get(at.parents.first()?)?;
            }
            None
        };
        let resumes = items
            .iter()
            .filter_map(|item| match &item.detail {
                Detail::Conversation {
                    program,
                    session: Some(session),
                    cwd,
                    resume,
                    pane,
                    ..
                } if !resume.is_empty() || pane.is_some() => Some((
                    item.id.clone(),
                    Resume {
                        program: program.clone(),
                        session: session.clone(),
                        cwd: cwd.clone(),
                        argv: resume.clone(),
                        pane: pane.clone(),
                    },
                )),
                _ => None,
            })
            .collect();
        let mut pane_of = HashMap::new();
        let mut agent_panes: HashMap<ItemId, Vec<ItemId>> = HashMap::new();
        let mut sessions = HashMap::new();
        let mut shown_as = Vec::new();
        let mut checkouts = Vec::new();
        let mut own: HashSet<ItemId> = pinned.values().cloned().collect();
        for item in items.iter().filter(mux_item) {
            own.insert(item.id.clone());
            match item.kind() {
                EntityKind::Session => {
                    let id = pinned.get(&item.id).unwrap_or(&item.id);
                    // The checkout it runs in, as the snapshot linked it.
                    for parent in item.parents.iter().filter_map(|p| by_id.get(p)) {
                        if let Detail::Worktree { path, .. } = &parent.detail {
                            checkouts.push((path.clone(), id.clone()));
                        }
                    }
                    if keyed_by_name(item) {
                        sessions.insert(item.name.clone(), id.clone());
                    } else {
                        shown_as.push((item.name.clone(), id.clone()));
                    }
                }
                EntityKind::Pane => {
                    let runs: Vec<&ItemId> = item
                        .links
                        .iter()
                        .filter(|l| l.kind == LinkKind::Runs)
                        .map(|l| &l.to)
                        .collect();
                    if runs.is_empty() {
                        continue;
                    }
                    for agent in runs {
                        pane_of.insert(agent.clone(), item.id.clone());
                    }
                    if let Some(s) = session_of(item) {
                        agent_panes.entry(s).or_default().push(item.id.clone());
                    }
                }
                _ => {}
            }
        }
        Self {
            pinned,
            resumes,
            pane_of,
            agent_panes,
            sessions,
            shown_as,
            own,
            checkouts,
        }
    }
}

impl MuxBridge {
    /// A bridge to `mux`, which reported (among others) `items`. A new session whose
    /// target has no directory starts in `cwd`.
    pub fn new(mux: Box<dyn Mux>, items: &[Item], cwd: impl Into<String>) -> Self {
        let Index {
            pinned,
            resumes,
            pane_of,
            agent_panes,
            sessions,
            shown_as,
            own,
            checkouts,
        } = Index::of(mux.kind(), items);
        Self {
            mux,
            remote: None,
            pane_of,
            agent_panes,
            sessions,
            shown_as,
            own,
            cwd: cwd.into(),
            bindings: Vec::new(),
            moved: HashMap::new(),
            killed: HashSet::new(),
            pinned,
            resumes,
            home: None,
            current: None,
            checkouts,
            on_launch: None,
            on_spawn: None,
            startups: HashMap::new(),
        }
    }

    /// Take in a fresh snapshot of the multiplexer: every row is pinned again to
    /// the session that has its name now, and what this bridge killed or renamed
    /// is forgotten, since the snapshot says what is there. A surface that lives
    /// for hours (the nav) calls this on each snapshot, so a session renamed and
    /// another made under its old name outside tde is never acted on by the old
    /// pin. Saved conversations' resumes are kept: a snapshot of the multiplexer
    /// does not list them.
    pub fn refresh(&mut self, items: &[Item]) {
        let fresh = Index::of(self.mux.kind(), items);
        self.pinned = fresh.pinned;
        self.pane_of = fresh.pane_of;
        self.agent_panes = fresh.agent_panes;
        self.sessions = fresh.sessions;
        self.shown_as = fresh.shown_as;
        self.own = fresh.own;
        self.checkouts = fresh.checkouts;
        self.moved.clear();
        self.killed.clear();
        if !fresh.resumes.is_empty() {
            self.resumes = fresh.resumes;
        }
    }

    /// Open actions on rows of another Rex server through `remote`. Without it,
    /// such an action is refused.
    #[must_use]
    pub fn with_rex_remote(mut self, remote: Box<dyn RexRemote>) -> Self {
        self.remote = Some(remote);
        self
    }

    /// Type a command into the first pane of a session this bridge creates
    /// (`startup_command`, decision 19). Only a session created under that name *and*
    /// in that directory gets it, as sesh starts its own session: switching to one
    /// that exists runs nothing, and neither does another name in the directory or
    /// the same name somewhere else.
    #[must_use]
    pub fn with_startups(mut self, startups: Startups) -> Self {
        self.startups = startups;
        self
    }

    /// [`MuxBridge::with_startups`] for a bridge made before the projects were read.
    pub fn set_startups(&mut self, startups: Startups) {
        self.startups = startups;
    }

    /// The multiplexer's keys from `bindings` read elsewhere (a worker of the
    /// portal's), kept to run one: [`MuxActions::keys`] without the read.
    pub fn keys_from(&mut self, bindings: Vec<Binding>) -> Vec<MuxKey> {
        // The `?` menu lists what a keyboard can press: root and prefix, no mouse.
        self.bindings = bindings
            .into_iter()
            .filter(|b| matches!(b.table, KeyTable::Root | KeyTable::Prefix) && !b.is_mouse())
            .collect();
        let mux = self.kind().name();
        self.bindings
            .iter()
            .map(|b| MuxKey {
                mux: mux.to_owned(),
                keys: b.keys.clone(),
                action: b.command.clone(),
            })
            .collect()
    }

    /// Resume conversations that have no directory in `home`.
    #[must_use]
    pub fn with_home(mut self, home: Option<String>) -> Self {
        self.home = home;
        self
    }

    /// Open resumed conversations in `session`, the one tde runs in.
    #[must_use]
    pub fn with_current(mut self, session: Option<ItemId>) -> Self {
        self.current = session;
        self
    }

    /// Call `f` for every agent started in a pane.
    #[must_use]
    pub fn on_launch(mut self, f: impl FnMut(&Launched) + 'static) -> Self {
        self.on_launch = Some(Box::new(f));
        self
    }

    /// Call `f` with the lineage row of every session and pane this bridge creates
    /// (portal create, a resumed conversation's pane or session), so the caller can
    /// keep it.
    #[must_use]
    pub fn on_spawn(mut self, f: impl FnMut(&tde_core::spawn::Spawn) + 'static) -> Self {
        self.on_spawn = Some(Box::new(f));
        self
    }

    fn spawned(&mut self, child: &ItemId) {
        if let Some(f) = self.on_spawn.as_mut() {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
            if let Some(row) = super::spawn_record(self.mux.as_ref(), child, now) {
                f(&row);
            }
        }
    }

    /// Resume a saved conversation: switch to its live pane, or open one running its
    /// resume command, where its repo's work is:
    ///
    /// - in a session that runs in the conversation's checkout, as a new pane there;
    /// - else, when the conversation has a directory, in a session of its own named
    ///   for that directory and its agent ([`resume_session_name`]), or the one
    ///   already made for it, so resuming twice never starts a second copy;
    /// - else (no directory: `$HOME`) in the session tde runs in.
    ///
    /// A multiplexer that cannot open a pane (zellij, for now) always gets the
    /// session of its own.
    fn resume(&mut self, name: &str, r: Resume) -> Result<Switched, MuxError> {
        if let Some(pane) = r.pane.as_ref().filter(|p| self.own.contains(*p)) {
            return self.mux.switch(pane).map_err(error);
        }
        if r.argv.is_empty() {
            return Err(MuxError::Unsupported(format!("{name} cannot be resumed")));
        }
        let dir = r
            .cwd
            .clone()
            .or_else(|| self.home.clone())
            .unwrap_or_else(|| self.cwd.clone());
        let target = match r.cwd.as_deref() {
            Some(cwd) => match self.checkout_session(cwd) {
                Some(session) => Some(session),
                None => return self.resume_in_own_session(&r, dir),
            },
            None => self
                .current
                .as_ref()
                .map(|c| self.pinned.get(c).unwrap_or(c).clone()),
        };
        // Typed into a shell when it can be, so the agent is that shell's job: C-z
        // suspends it to a prompt, and the shell stays when it ends.
        let line = typed(&r.argv);
        let argv: &[String] = if line.is_some() { &[] } else { &r.argv };
        match self.mux.open_pane(target.as_ref(), &dir, argv) {
            Ok(pane) => {
                self.own.insert(pane.clone());
                self.spawned(&pane);
                if let Some(line) = &line {
                    self.mux.send(&pane, line).map_err(|e| {
                        MuxError::Failed(format!(
                            "opened a shell for {name}, but typing `{line}`: {e}"
                        ))
                    })?;
                }
                self.launched(&r, &pane);
                self.mux
                    .switch(&pane)
                    .map_err(|e| MuxError::Failed(format!("opened {name}, but {e}")))
            }
            Err(AdapterError::Unsupported { .. }) => self.resume_in_own_session(&r, dir),
            Err(e) => Err(error(e)),
        }
    }

    /// The session that runs in the checkout holding `dir`: the deepest checkout,
    /// then the first session in it by name. Never one this bridge killed.
    fn checkout_session(&self, dir: &str) -> Option<ItemId> {
        self.checkouts
            .iter()
            .filter(|(path, id)| under(dir, path) && !self.killed.contains(id))
            .max_by(|(a, x), (b, y)| a.len().cmp(&b.len()).then_with(|| y.cmp(x)))
            .map(|(_, id)| id.clone())
    }

    /// Resume in a session of the conversation's own, made for it or made before.
    fn resume_in_own_session(&mut self, r: &Resume, dir: String) -> Result<Switched, MuxError> {
        // Named for its directory only when the conversation has one: the fallback
        // directory says nothing about the work.
        let session = resume_session_name(&r.program, &r.session, r.cwd.as_deref());
        let by_id = resume_session_name_by_id(&r.program, &r.session);
        for known in [&session, &by_id] {
            if let Some(id) = self.session_named(known) {
                return self.mux.switch(id).map_err(error);
            }
        }
        let line = typed(&r.argv);
        let id = self
            .mux
            .create(&NewSession {
                name: session.clone(),
                cwd: dir,
                command: line.is_none().then(|| r.argv.clone()),
            })
            .map_err(error)?;
        self.own.insert(id.clone());
        self.spawned(&id);
        self.sessions.insert(session.clone(), id.clone());
        if let Some(line) = &line {
            self.mux.send(&id, line).map_err(|e| {
                MuxError::Failed(format!("created {session}, but typing `{line}`: {e}"))
            })?;
        }
        self.mux
            .switch(&id)
            .map_err(|e| MuxError::Failed(format!("created {session}, but {e}")))
    }

    fn launched(&mut self, r: &Resume, pane: &ItemId) {
        if let Some(f) = self.on_launch.as_mut() {
            f(&Launched {
                program: r.program.clone(),
                session: r.session.clone(),
                pane: pane.clone(),
            });
        }
    }

    /// The multiplexer this bridges to.
    pub fn kind(&self) -> MuxKind {
        self.mux.kind()
    }

    /// The pane the user is in now ([`Mux::focused`]).
    pub fn focused(&self) -> Result<Option<ItemId>, AdapterError> {
        self.mux.focused()
    }

    /// The pane tde runs in ([`Mux::own_pane`]).
    pub fn own_pane(&self) -> Option<ItemId> {
        self.mux.own_pane()
    }

    /// A fresh snapshot of the multiplexer, for a surface that outlives the one it
    /// opened on (the context sidebar, when focus lands on a pane it has not seen).
    pub fn snapshot(&self) -> Result<Vec<Item>, AdapterError> {
        self.mux.snapshot()
    }

    /// The id `target`'s row acts on now: its pin if it has one, else its own id,
    /// unless its session was renamed. Every lookup goes through this first. A
    /// row whose session was killed is refused.
    fn resolve(&self, target: &Target) -> Result<ItemId, MuxError> {
        // A pinned row is judged by its pin only: a name-keyed entry in `killed`
        // may belong to another session that once had the row's name.
        let (id, dead) = match self.pinned.get(&target.id) {
            Some(pin) => (pin, self.killed.contains(pin)),
            None => (
                self.moved.get(&target.id).unwrap_or(&target.id),
                self.killed.contains(&target.id),
            ),
        };
        if dead {
            return Err(MuxError::Unsupported(format!("{} was killed", target.name)));
        }
        Ok(id.clone())
    }

    /// The session already named like `name`, as tmux would keep it: one with that
    /// very name first, else the only one shown under it.
    fn session_named(&self, name: &str) -> Option<&ItemId> {
        let kept = tmux_name(name);
        if let Some(id) = self.sessions.get(name).or_else(|| {
            self.sessions
                .iter()
                .find(|(n, _)| tmux_name(n) == kept)
                .map(|(_, id)| id)
        }) {
            return Some(id);
        }
        let mut shown = self
            .shown_as
            .iter()
            .filter(|(n, _)| n == name || tmux_name(n) == kept)
            .map(|(_, id)| id);
        match (shown.next(), shown.next()) {
            (Some(id), None) => Some(id),
            _ => None,
        }
    }

    /// Drop every name `id` answers to.
    fn forget_session(&mut self, id: &ItemId) {
        self.sessions.retain(|_, s| s != id);
        self.shown_as.retain(|(_, s)| s != id);
    }

    /// Create a session `name` in `cwd`, remember it, type its startup command into
    /// it and switch to it.
    fn create_and_switch(&mut self, name: &str, cwd: &str) -> Result<Switched, MuxError> {
        let id = self
            .mux
            .create(&NewSession {
                name: name.to_owned(),
                cwd: cwd.to_owned(),
                command: None,
            })
            .map_err(error)?;
        self.own.insert(id.clone());
        self.spawned(&id);
        self.sessions.insert(name.to_owned(), id.clone());
        if let Some(command) = self.startups.get(&(name.to_owned(), cwd.to_owned())) {
            // Typed into the shell the session starts with, as sesh does, so the
            // shell is still there when the command ends. The text is one argument
            // and no multiplexer reads it as a command (`Mux::send`).
            self.mux.send(&id, command).map_err(|e| {
                MuxError::Failed(format!("created {name}, but its startup command: {e}"))
            })?;
        }
        // The session exists now, so a client that cannot switch still says so.
        self.mux
            .switch(&id)
            .map_err(|e| MuxError::Failed(format!("created {name}, but {e}")))
    }
}

impl MuxActions for MuxBridge {
    fn switch(&mut self, target: &Target) -> Result<Switched, MuxError> {
        let id = self.resolve(target)?;
        if let Some(r) = self.resumes.get(&id).cloned() {
            return self.resume(&target.name, r);
        }
        if let Some(pane) = self.pane_of.get(&id) {
            return self.mux.switch(pane).map_err(error);
        }
        if self.own.contains(&id) || is_of(&id, self.kind()) {
            return self.mux.switch(&id).map_err(error);
        }
        // Only a project or saved conversation is matched by name (decision 20).
        // Any other id this bridge did not report, such as another multiplexer's
        // session or an agent with no pane here, is refused, never guessed at.
        if !matches!(
            entity_kind(&id),
            Some(EntityKind::Project | EntityKind::Conversation)
        ) {
            return Err(MuxError::Unsupported(format!(
                "{}: {id} is not one of mine",
                self.kind()
            )));
        }
        if let Some(session) = self.session_named(&target.name) {
            return self.mux.switch(session).map_err(error);
        }
        let Some(path) = target.path.clone() else {
            return Err(MuxError::Unsupported(format!(
                "{} has no directory to start a session in",
                target.name
            )));
        };
        self.create_and_switch(&target.name.clone(), &path)
    }

    fn new_session(&mut self, target: &Target, name: &str) -> Result<Switched, MuxError> {
        let cwd = target.path.clone().unwrap_or_else(|| self.cwd.clone());
        self.create_and_switch(name, &cwd)
    }

    fn rename(&mut self, target: &Target, name: &str) -> Result<(), MuxError> {
        // A window or a pane is named by the multiplexer's own id, which a rename
        // keeps: nothing here is keyed by its name.
        let named = |k: tde_core::EntityKind| {
            target
                .id
                .as_str()
                .strip_prefix(k.name())
                .is_some_and(|r| r.starts_with(':'))
        };
        if named(tde_core::EntityKind::Window) || named(tde_core::EntityKind::Pane) {
            return self.mux.rename(&target.id, name).map(drop).map_err(error);
        }
        let old = self.resolve(target)?;
        let new = self.mux.rename(&old, name).map_err(error)?;
        if self.pinned.contains_key(&target.id) {
            // Everything about the session is keyed by its pin, which a rename
            // does not change: only the name it answers to moves.
            self.forget_session(&old);
            self.sessions.insert(name.to_owned(), old);
            return Ok(());
        }
        if new != old {
            // Rows already moved to this session follow it, and so does this row.
            // Keys are row ids only: `old` becomes a key only when it is this
            // row's own id, so no other row's entry is replaced.
            for to in self.moved.values_mut().filter(|to| **to == old) {
                *to = new.clone();
            }
            self.moved
                .entry(target.id.clone())
                .or_insert_with(|| new.clone());
            self.moved.retain(|from, to| from != to);
            if let Some(panes) = self.agent_panes.remove(&old) {
                self.agent_panes.insert(new.clone(), panes);
            }
        }
        self.forget_session(&old);
        self.own.insert(new.clone());
        self.sessions.insert(name.to_owned(), new);
        Ok(())
    }

    fn refresh(&mut self, items: &[Item]) {
        MuxBridge::refresh(self, items);
    }

    /// A pane needs no [`MuxBridge::resolve`]: pane ids are never pinned or moved
    /// (tmux's `%N` is not reused while its server lives), and the `pane:` check
    /// with the adapter's own id check keeps a session or another host's id out.
    fn close_pane(&mut self, target: &Target) -> Result<(), MuxError> {
        if !target.id.as_str().starts_with("pane:") {
            return Err(MuxError::Unsupported(format!(
                "{} is not a pane",
                target.name
            )));
        }
        self.mux.kill_pane(&target.id).map_err(error)
    }

    fn kill(&mut self, target: &Target) -> Result<(), MuxError> {
        let id = self.resolve(target)?;
        self.mux.kill(&id).map_err(error)?;
        self.forget_session(&id);
        if self.pinned.contains_key(&target.id) {
            // The pin is the session: every row pinned to it is dead, no other.
            self.killed.insert(id);
            return Ok(());
        }
        // This row, every row moved to the session, and the row that still holds
        // the session's id unmoved (a key in `moved` is another session's row).
        self.killed.insert(target.id.clone());
        let rows: Vec<ItemId> = self
            .moved
            .iter()
            .filter(|(_, to)| **to == id)
            .map(|(from, _)| from.clone())
            .collect();
        for row in rows {
            self.moved.remove(&row);
            self.killed.insert(row);
        }
        if !self.moved.contains_key(&id) {
            self.killed.insert(id);
        }
        Ok(())
    }

    fn send(&mut self, target: &Target, text: &str) -> Result<(), MuxError> {
        // An agent row is typed into its pane, a session row into its lead agent's
        // pane, or the session's active pane when it runs no agent.
        let id = self.resolve(target)?;
        let to = self
            .pane_of
            .get(&id)
            .or_else(|| self.agent_panes.get(&id).and_then(|p| p.first()))
            .unwrap_or(&id)
            .clone();
        // Text and Enter over a draft the user left in the agent's input line would
        // send the two as one message: nothing is typed then. A screen that cannot be
        // read, or shows no input line tde knows, is typed into as before.
        if let Ok(screen) = self.mux.capture(&to)
            && super::prompt::has_draft(&screen.text) == Some(true)
        {
            return Err(MuxError::Unsupported(format!(
                "{} has a draft in its prompt: send or clear it there first",
                target.name
            )));
        }
        self.mux.send(&to, text).map_err(error)
    }

    fn types_keys(&self) -> bool {
        self.mux.types_keys()
    }

    fn sends(&self) -> bool {
        self.mux.replies()
    }

    fn type_keys(&mut self, target: &Target, text: &str) -> Result<(), MuxError> {
        let id = self.resolve(target)?;
        let to = self
            .pane_of
            .get(&id)
            .or_else(|| self.agent_panes.get(&id).and_then(|p| p.first()))
            .unwrap_or(&id)
            .clone();
        self.mux.type_text(&to, text).map_err(error)
    }

    fn open(&mut self, action: &Prepared) -> Result<Switched, MuxError> {
        let float = super::Float {
            title: action.title.clone(),
            command: action.argv.clone(),
            cwd: action.cwd.clone(),
            cols: None,
            focus: action.focus,
        };
        // A row on another Rex server opens there, through its API: never here.
        if let Some(Via::Rex { server, .. }) = &action.via {
            let Some(remote) = &self.remote else {
                return Err(MuxError::Unsupported(format!(
                    "{} runs on Rex server {server}, which this surface cannot reach",
                    action.name
                )));
            };
            return remote.open(action).map(|()| Switched::Done).map_err(error);
        }
        match action.open {
            // A tmux popup opens over no other: the action takes this one's place.
            // An action that must not take focus never takes this terminal either.
            Open::Popup if self.mux.in_popup() && action.focus => Ok(Switched::Attach(
                Attach::in_dir(&action.argv, action.cwd.as_deref()),
            )),
            Open::Popup => self.mux.float(&float).map(|()| Switched::Done),
            Open::Split => self.mux.split(&float).map(|()| Switched::Done),
        }
        .map_err(error)
    }

    fn keys(&mut self) -> Vec<MuxKey> {
        let bindings = self.mux.bindings().unwrap_or_default();
        self.keys_from(bindings)
    }

    fn run_key(&mut self, key: &MuxKey) -> Result<(), MuxError> {
        let binding = self
            .bindings
            .iter()
            .find(|b| b.keys == key.keys && b.command == key.action)
            .ok_or_else(|| MuxError::Unsupported(format!("{} is not bound", key.keys)))?;
        self.mux.run_binding(binding).map_err(error)
    }
}

/// Whether a session is shown under the name its multiplexer keys it by: its id
/// ends in that name. workmux's `<glyph> api`, shown as `api`, is not, and neither
/// is a Rex session, keyed by its id.
fn keyed_by_name(session: &Item) -> bool {
    let id = session.id.as_str();
    id.strip_suffix(session.name.as_str())
        .is_some_and(|rest| rest.ends_with('/') || rest.ends_with(':'))
}

/// `argv` as a line to type into the user's shell, when no word in it needs
/// quoting: letters, digits and `_-./:=@%+,`, and no word that starts with `=`
/// (zsh expands that). A resumed agent (`claude --resume <id>`) usually is. `None`
/// otherwise: the program then starts on its own, never through a shell, whose
/// quoting tde cannot know (fish's is not POSIX's).
pub fn typed(argv: &[String]) -> Option<String> {
    let plain = |a: &String| {
        !a.is_empty()
            && !a.starts_with('=')
            && a.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-./:=@%+,".contains(&b))
    };
    (!argv.is_empty() && argv.iter().all(plain)).then(|| argv.join(" "))
}

/// The session of its own a saved conversation resumes in (`program`'s
/// conversation `id`, which ran in `cwd`): `<dir>-<program>-<hash>`, where
/// `<dir>` is the last part of `cwd` (the checkout, so a linked worktree's branch
/// directory) and `<hash>` comes from the whole id. The name says where the work is
/// and which agent; the hash keeps two conversations in one directory apart, and
/// is the same on every resume, so resuming twice finds the session it made.
///
/// With no usable directory it is [`resume_session_name_by_id`]'s name.
pub fn resume_session_name(program: &str, id: &str, cwd: Option<&str>) -> String {
    let dir = cwd
        .map(|c| c.trim_end_matches('/'))
        .and_then(|c| c.rsplit('/').next())
        .map(safe_name)
        .filter(|d| d.chars().any(|c| c.is_ascii_alphanumeric()));
    match dir {
        Some(dir) => format!(
            "{dir}-{program}-{:08x}",
            tde_core::paths::fnv1a(id.as_bytes()) & 0xffff_ffff
        ),
        None => resume_session_name_by_id(program, id),
    }
}

/// The name a resume session had before it was named for its directory:
/// `<program>-<id>`, built from the whole id so two conversations never share one
/// (Hermes ids of one day share their first characters). Characters a multiplexer
/// would rewrite or misread become `_`, and then a stable hash of the full id is
/// added, so ids that differ only there stay apart. Still looked up, so a session
/// made under it is found again rather than started twice.
pub fn resume_session_name_by_id(program: &str, id: &str) -> String {
    let safe = safe_name(id);
    if safe == id {
        format!("{program}-{safe}")
    } else {
        format!(
            "{program}-{safe}-{:08x}",
            tde_core::paths::fnv1a(id.as_bytes()) & 0xffff_ffff
        )
    }
}

/// Whether `path` is `dir` or below it, on a path-segment boundary.
fn under(path: &str, dir: &str) -> bool {
    let dir = dir.trim_end_matches('/');
    path == dir
        || path
            .strip_prefix(dir)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// `s` with the characters a multiplexer would rewrite or misread made `_`.
fn safe_name(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// `argv` as one POSIX `sh` command line, for showing to a person (`tde
/// conversation show`, `resume --print`). Never run: tde passes argv to the
/// multiplexer as separate arguments, because a user's shell (fish) does not read
/// POSIX quoting the same way.
pub fn shell_line(argv: &[String]) -> String {
    tde_core::shell_line(argv)
}

/// Whether `id` names an item of `kind`'s multiplexer (`<entity>:<host>:<mux>/...`).
fn is_of(id: &ItemId, kind: MuxKind) -> bool {
    id.as_str()
        .splitn(3, ':')
        .nth(2)
        .is_some_and(|rest| rest.starts_with(&format!("{}/", kind.name())))
}

/// The entity kind an id starts with (`project:...`), if it names one.
fn entity_kind(id: &ItemId) -> Option<EntityKind> {
    let prefix = id.as_str().split(':').next()?;
    EntityKind::ALL.into_iter().find(|k| k.name() == prefix)
}

/// An adapter's error as the portal shows it: what cannot be done here, or what the
/// multiplexer said.
fn error(e: AdapterError) -> MuxError {
    match e {
        AdapterError::Foreign { .. }
        | AdapterError::BadName { .. }
        | AdapterError::NoClient { .. }
        | AdapterError::Refused { .. }
        | AdapterError::Unsupported { .. } => MuxError::Unsupported(e.to_string()),
        _ => MuxError::Failed(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use tde_core::{Attach, Detail, HostId, Profile};

    use super::*;

    /// What tde puts in a session or window it creates from `inside()`: the
    /// session and pane of `$TMUX` and `$TMUX_PANE`.
    const PARENT: &str = r#"TDE_SPAWN_PARENT={"session":"$0","pane":"%1"}"#;
    use crate::mux::{Env, Tmux};
    use crate::{CommandOutput, FixtureRunner};

    const AGENT: &str = "agent:host-a:claude/one";

    fn key(args: &[&str]) -> String {
        std::iter::once("tmux")
            .chain(args.iter().copied())
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn item(id: &str, name: &str, detail: Detail) -> Item {
        Item::new(
            ItemId::new(id),
            name,
            HostId::new("host-a"),
            Profile::Personal,
            detail,
        )
    }

    /// Session `api` with a window holding an editor pane and an agent pane, and
    /// session `notes.daily` with one plain pane.
    fn items() -> Vec<Item> {
        let pane = |cmd: &str| Detail::pane(Some("/path/to/api"), Some(cmd));
        let session = || Detail::Session {
            mux: "tmux".to_owned(),
            attached: false,
            key: None,
            server_started: None,
        };
        vec![
            item("session:host-a:tmux/api", "api", session()),
            item("window:host-a:tmux/@1", "edit", Detail::Window { index: 0 })
                .child_of(&ItemId::new("session:host-a:tmux/api")),
            item("pane:host-a:tmux/%1", "%1", pane("nvim"))
                .child_of(&ItemId::new("window:host-a:tmux/@1")),
            item("pane:host-a:tmux/%2", "%2", pane("claude"))
                .child_of(&ItemId::new("window:host-a:tmux/@1"))
                .link(LinkKind::Runs, &ItemId::new(AGENT)),
            item("session:host-a:tmux/notes_daily", "notes_daily", session()),
        ]
    }

    fn inside() -> Env {
        Env {
            tmux: Some("/tmp/tmux-0/default,1,0".to_owned()),
            tmux_pane: Some("%1".to_owned()),
            ..Env::default()
        }
    }

    fn bridge(r: FixtureRunner, env: Env) -> MuxBridge {
        let tmux = Tmux::new(r, HostId::new("host-a"), Profile::Personal, env);
        MuxBridge::new(Box::new(tmux), &items(), "/path/to/here")
    }

    #[test]
    fn a_card_answers_only_where_the_multiplexer_can_type_into_its_pane() {
        // What the portal's and the nav's cards ask the bridge: tmux and Rex type a
        // key and a reply; zellij does neither yet, so its cards say "answer in the
        // pane" and "reply not supported yet".
        let host = || HostId::new("host-a");
        let of = |kind| {
            MuxBridge::new(
                crate::mux::local(
                    kind,
                    FixtureRunner::new(),
                    host(),
                    Profile::Personal,
                    Env::default(),
                ),
                &items(),
                "/path/to/here",
            )
        };
        for kind in [tde_core::MuxKind::Tmux, tde_core::MuxKind::Rex] {
            let b = of(kind);
            assert!(b.types_keys() && b.sends(), "{kind:?}");
        }
        let z = of(tde_core::MuxKind::Zellij);
        assert!(!z.types_keys(), "zellij types no key");
        assert!(!z.sends(), "zellij takes no reply");
    }

    fn t(id: &str, name: &str, path: Option<&str>) -> Target {
        Target {
            id: ItemId::new(id),
            name: name.to_owned(),
            path: path.map(str::to_owned),
        }
    }

    fn ok() -> CommandOutput {
        CommandOutput::ok("")
    }

    #[test]
    fn switch_goes_to_the_session_or_to_the_agent_pane() {
        let r = FixtureRunner::new()
            .with(&key(&["switch-client", "-t", "=api"]), ok())
            .with(&key(&["switch-client", "-t", "%2"]), ok());
        let mut b = bridge(r, inside());
        assert_eq!(
            b.switch(&t("session:host-a:tmux/api", "api", None))
                .expect("session"),
            Switched::Done
        );
        assert_eq!(
            b.switch(&t(AGENT, "api", None)).expect("agent"),
            Switched::Done
        );
    }

    /// A row of another host, whatever mux its id names, is never switched to here:
    /// the id of a remote host's `main` is not this machine's `main`. The fixture
    /// would answer the switch to this machine's, so reaching it would succeed.
    #[test]
    fn a_remote_hosts_session_id_never_switches_this_machines_session() {
        let r = FixtureRunner::new().with(&key(&["switch-client", "-t", "=main"]), ok());
        let mut b = bridge(r, inside());
        for id in ["session:vps:tmux/main", "pane:vps:tmux/%2"] {
            let e = b.switch(&t(id, "main", None)).expect_err(id);
            assert!(!matches!(e, MuxError::StillLoading), "{id}: {e:?}");
        }
        assert_eq!(
            b.switch(&t("session:host-a:tmux/main", "main", None))
                .expect("this machine's own"),
            Switched::Done
        );
    }

    /// A bridge over `sessions`, each `(tmux name, shown name)`.
    fn bridge_over(r: FixtureRunner, sessions: &[(&str, &str)]) -> MuxBridge {
        let items: Vec<Item> = sessions
            .iter()
            .map(|(real, shown)| {
                item(
                    &format!("session:host-a:tmux/{real}"),
                    shown,
                    Detail::Session {
                        mux: "tmux".to_owned(),
                        attached: false,
                        key: None,
                        server_started: None,
                    },
                )
            })
            .collect();
        let tmux = Tmux::new(r, HostId::new("host-a"), Profile::Personal, inside());
        MuxBridge::new(Box::new(tmux), &items, "/path/to/here")
    }

    fn project(name: &str) -> Target {
        t(
            &format!("project:example.com/team/{name}"),
            name,
            Some("/path/to/api"),
        )
    }

    #[test]
    fn a_project_picks_the_session_with_its_very_name_over_a_workmux_one() {
        let glyph = "\u{f418} api";
        // Either order of the snapshot: the plain `api` wins.
        for sessions in [
            [(glyph, "api"), ("api", "api")],
            [("api", "api"), (glyph, "api")],
        ] {
            let r = FixtureRunner::new().with(&key(&["switch-client", "-t", "=api"]), ok());
            let mut b = bridge_over(r, &sessions);
            assert_eq!(b.switch(&project("api")).expect("api"), Switched::Done);
        }
    }

    #[test]
    fn a_workmux_session_alone_under_the_name_is_the_projects() {
        let glyph = "\u{f418} api";
        let r =
            FixtureRunner::new().with(&key(&["switch-client", "-t", &format!("={glyph}")]), ok());
        let mut b = bridge_over(r, &[(glyph, "api")]);
        assert_eq!(b.switch(&project("api")).expect("api"), Switched::Done);
    }

    #[test]
    fn two_sessions_shown_under_the_name_are_never_guessed_between() {
        let new = [
            "new-session",
            "-d",
            "-P",
            "-F",
            "#{session_name}",
            "-s",
            "api",
            "-c",
            "/path/to/api",
            "-e",
            PARENT,
        ];
        let r = FixtureRunner::new()
            .with(&key(&new), CommandOutput::ok("api\n"))
            .with(&key(&["switch-client", "-t", "=api"]), ok());
        let mut b = bridge_over(r, &[("\u{f418} api", "api"), ("\u{f0645} api", "api")]);
        assert_eq!(b.switch(&project("api")).expect("created"), Switched::Done);
    }

    #[test]
    fn a_project_switches_to_its_session_or_creates_one_in_its_directory() {
        let new = [
            "new-session",
            "-d",
            "-P",
            "-F",
            "#{session_name}",
            "-s",
            "web",
            "-c",
            "/path/to/web",
            "-e",
            PARENT,
        ];
        let r = FixtureRunner::new()
            .with(&key(&["switch-client", "-t", "=notes_daily"]), ok())
            .with(&key(&new), CommandOutput::ok("web\n"))
            .with(&key(&["switch-client", "-t", "=web"]), ok());
        let mut b = bridge(r, inside());
        // `notes.daily` is the name tmux keeps as `notes_daily`.
        assert_eq!(
            b.switch(&t(
                "project:example.com/team/notes",
                "notes.daily",
                Some("/path/to/notes"),
            ))
            .expect("existing session"),
            Switched::Done
        );
        assert_eq!(
            b.switch(&t(
                "project:example.com/team/web",
                "web",
                Some("/path/to/web"),
            ))
            .expect("new session"),
            Switched::Done
        );
        // The second time, the session made the first time.
        assert_eq!(
            b.switch(&t(
                "project:example.com/team/web",
                "web",
                Some("/path/to/web"),
            ))
            .expect("its session"),
            Switched::Done
        );
        let err = b
            .switch(&t("conversation:host-a:claude/x", "lost", None))
            .expect_err("nowhere to start");
        assert!(matches!(err, MuxError::Unsupported(_)), "{err}");
    }

    #[test]
    fn new_session_starts_in_the_target_directory_or_the_fallback() {
        // Inside tmux the session is spawned from `inside()`'s pane; outside, from
        // nothing, so no `-e`.
        let new = |name: &str, cwd: &str, inside: bool| {
            let mut args = vec![
                "new-session",
                "-d",
                "-P",
                "-F",
                "#{session_name}",
                "-s",
                name,
                "-c",
                cwd,
            ];
            if inside {
                args.extend(["-e", PARENT]);
            }
            key(&args)
        };
        let r = FixtureRunner::new()
            .with(&new("w1", "/path/to/api", true), CommandOutput::ok("w1\n"))
            .with(&key(&["switch-client", "-t", "=w1"]), ok())
            .with(
                &new("w2", "/path/to/here", false),
                CommandOutput::ok("w2\n"),
            )
            .with(&key(&["has-session", "-t", "=w2"]), ok());
        let mut b = bridge(r.clone(), inside());
        assert_eq!(
            b.new_session(
                &t("session:host-a:tmux/api", "api", Some("/path/to/api")),
                "w1",
            )
            .expect("new"),
            Switched::Done
        );
        // Outside a tmux client the session is made, and the answer is how to
        // attach the terminal to it.
        let mut outside = bridge(r, Env::default());
        assert_eq!(
            outside
                .new_session(&t("session:host-a:tmux/api", "api", None), "w2")
                .expect("new"),
            Switched::Attach(Attach::new(["tmux", "attach-session", "-t", "=w2"]))
        );
    }

    fn startups(list: &[(&str, &str, &str)]) -> Startups {
        list.iter()
            .map(|(n, d, c)| (((*n).to_owned(), (*d).to_owned()), (*c).to_owned()))
            .collect()
    }

    /// A bridge that can create `name` in `dir` and type into it, logging every tmux
    /// command, for "was it typed" checks.
    fn startup_bridge(
        name: &str,
        dir: &str,
        list: &[(&str, &str, &str)],
    ) -> (MuxBridge, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        let new = key(&[
            "new-session",
            "-d",
            "-P",
            "-F",
            "#{session_name}",
            "-s",
            name,
            "-c",
            dir,
            "-e",
            PARENT,
        ]);
        let t = format!("={name}:");
        let r = FixtureRunner::new()
            .with(&new, CommandOutput::ok(format!("{name}\n")))
            .with(&key(&["send-keys", "-t", &t, "-l", "--", "nvim ."]), ok())
            .with(&key(&["send-keys", "-t", &t, "Enter"]), ok())
            .with(&key(&["switch-client", "-t", &format!("={name}")]), ok());
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let tmux = Tmux::new(
            Logged(r, log.clone()),
            HostId::new("host-a"),
            Profile::Personal,
            inside(),
        );
        let b =
            MuxBridge::new(Box::new(tmux), &items(), "/path/to/here").with_startups(startups(list));
        (b, log)
    }

    fn typed(log: &std::sync::Arc<std::sync::Mutex<Vec<String>>>) -> usize {
        log.lock()
            .map(|l| {
                l.iter()
                    .filter(|c| c.contains("send-keys") && c.contains("-l"))
                    .count()
            })
            .unwrap_or(0)
    }

    const WEB: (&str, &str, &str) = ("web", "/path/to/web", "nvim .");

    #[test]
    fn a_created_session_gets_its_startup_command_and_an_existing_one_does_not() {
        let (mut b, log) = startup_bridge("web", "/path/to/web", &[WEB]);
        let web = t("project:example.com/team/web", "web", Some("/path/to/web"));
        assert_eq!(b.switch(&web).expect("created"), Switched::Done);
        assert_eq!(typed(&log), 1, "typed once, on create");
        assert_eq!(b.switch(&web).expect("switched"), Switched::Done);
        assert_eq!(b.switch(&web).expect("switched again"), Switched::Done);
        assert_eq!(typed(&log), 1, "switching to it runs nothing");
    }

    #[test]
    fn a_session_with_no_startup_command_types_nothing() {
        let (mut b, log) = startup_bridge(
            "web",
            "/path/to/web",
            &[("other", "/path/to/other", "make")],
        );
        assert_eq!(
            b.switch(&t(
                "project:example.com/team/web",
                "web",
                Some("/path/to/web"),
            ))
            .expect("created"),
            Switched::Done
        );
        assert_eq!(typed(&log), 0);
    }

    #[test]
    fn another_name_in_the_same_directory_does_not_run_it() {
        let (mut b, log) = startup_bridge("scratch", "/path/to/web", &[WEB]);
        assert_eq!(
            b.new_session(
                &t("project:example.com/team/web", "web", Some("/path/to/web")),
                "scratch",
            )
            .expect("new"),
            Switched::Done
        );
        assert_eq!(typed(&log), 0);
    }

    #[test]
    fn the_same_name_in_another_directory_does_not_run_it() {
        // `n` on another project, typing `web`; or a scanned repo also called web.
        let (mut b, log) = startup_bridge("web", "/path/to/other", &[WEB]);
        assert_eq!(
            b.new_session(
                &t(
                    "project:host-a:/path/to/other",
                    "other",
                    Some("/path/to/other"),
                ),
                "web",
            )
            .expect("new"),
            Switched::Done
        );
        assert_eq!(typed(&log), 0, "nvim . would run in the wrong place");
        let (mut b, log) = startup_bridge("web", "/path/to/other", &[WEB]);
        assert_eq!(
            b.switch(&t(
                "project:host-a:/path/to/other",
                "web",
                Some("/path/to/other"),
            ))
            .expect("created"),
            Switched::Done
        );
        assert_eq!(typed(&log), 0);
    }

    #[test]
    fn new_session_under_the_same_name_and_directory_types_it() {
        let (mut b, log) = startup_bridge("web", "/path/to/web", &[WEB]);
        assert_eq!(
            b.new_session(
                &t("project:example.com/team/web", "web", Some("/path/to/web")),
                "web",
            )
            .expect("new"),
            Switched::Done
        );
        assert_eq!(typed(&log), 1);
    }

    #[test]
    fn a_startup_command_that_cannot_be_typed_is_reported_after_the_session_exists() {
        let new = key(&[
            "new-session",
            "-d",
            "-P",
            "-F",
            "#{session_name}",
            "-s",
            "web",
            "-c",
            "/path/to/web",
            "-e",
            PARENT,
        ]);
        let r = FixtureRunner::new().with(&new, CommandOutput::ok("web\n"));
        let tmux = Tmux::new(r, HostId::new("host-a"), Profile::Personal, inside());
        let mut b = MuxBridge::new(Box::new(tmux), &items(), "/path/to/here")
            .with_startups(startups(&[WEB]));
        let err = b
            .switch(&t(
                "project:example.com/team/web",
                "web",
                Some("/path/to/web"),
            ))
            .expect_err("send fails");
        assert!(
            err.to_string()
                .starts_with("created web, but its startup command"),
            "{err}"
        );
    }

    #[test]
    fn rename_and_kill_act_on_the_session() {
        let r = FixtureRunner::new()
            .with(
                &key(&["display-message", "-p", "-t", "=api", "#{session_id}"]),
                CommandOutput::ok("$1\n"),
            )
            .with(&key(&["rename-session", "-t", "$1", "site"]), ok())
            .with(
                &key(&["display-message", "-p", "-t", "$1", "#{session_name}"]),
                CommandOutput::ok("site\n"),
            )
            .with(&key(&["kill-session", "-t", "=site"]), ok())
            .with(&key(&["switch-client", "-t", "=site"]), ok());
        let mut b = bridge(r, inside());
        b.rename(&t("session:host-a:tmux/api", "api", None), "site")
            .expect("rename");
        // A project named like the new name finds the renamed session.
        assert_eq!(
            b.switch(&t("project:example.com/team/site", "site", None))
                .expect("renamed session"),
            Switched::Done
        );
        b.kill(&t("session:host-a:tmux/site", "site", None))
            .expect("kill");
    }

    #[test]
    fn send_types_into_the_agent_pane() {
        let r = FixtureRunner::new()
            .with(&key(&["send-keys", "-t", "%2", "-l", "--", "go on"]), ok())
            .with(&key(&["send-keys", "-t", "%2", "Enter"]), ok())
            .with(
                &key(&["send-keys", "-t", "=notes_daily:", "-l", "--", "ls"]),
                ok(),
            )
            .with(&key(&["send-keys", "-t", "=notes_daily:", "Enter"]), ok());
        let mut b = bridge(r, inside());
        // The agent row, and the session row that carries the agent.
        b.send(&t(AGENT, "api", None), "go on").expect("agent");
        b.send(&t("session:host-a:tmux/api", "api", None), "go on")
            .expect("session with an agent");
        // A session with no agent: its active pane.
        b.send(
            &t("session:host-a:tmux/notes_daily", "notes_daily", None),
            "ls",
        )
        .expect("plain session");
    }

    #[test]
    fn send_types_nothing_over_a_draft_in_the_agents_prompt() {
        let rule = "─".repeat(20);
        let screen = |input: &str| CommandOutput::ok(format!("{rule}\n❯ {input}\n{rule}\n"));
        let typed = [
            key(&["send-keys", "-t", "%2", "-l", "--", "go on"]),
            key(&["send-keys", "-t", "%2", "Enter"]),
        ];
        // A draft: refused, and nothing typed (the fixture answers no send-keys).
        let r = FixtureRunner::new().with(
            &key(&["capture-pane", "-p", "-e", "-t", "%2"]),
            screen("half a thought"),
        );
        let mut b = bridge(r, inside());
        let e = b
            .send(&t(AGENT, "api", None), "go on")
            .expect_err("a draft is in the way");
        assert!(matches!(e, MuxError::Unsupported(_)), "{e:?}");
        assert!(
            e.to_string().contains("api has a draft in its prompt"),
            "{e}"
        );
        // An empty input line: typed as before.
        let r = FixtureRunner::new()
            .with(&key(&["capture-pane", "-p", "-e", "-t", "%2"]), screen(""))
            .with(&typed[0], ok())
            .with(&typed[1], ok());
        let mut b = bridge(r, inside());
        b.send(&t(AGENT, "api", None), "go on").expect("no draft");
    }

    #[test]
    fn foreign_targets_are_refused_as_unsupported() {
        let mut b = bridge(FixtureRunner::new(), inside());
        let err = b
            .kill(&t("session:host-a:rex/api", "api", None))
            .expect_err("foreign");
        assert!(matches!(err, MuxError::Unsupported(_)), "{err}");
    }

    #[test]
    fn keys_list_keyboard_bindings_and_run_them() {
        let r = FixtureRunner::new()
            .with(
                &key(&["show-options", "-gv", "prefix"]),
                CommandOutput::ok("C-b\n"),
            )
            .with(
                &key(&["list-keys", "-T", "root"]),
                CommandOutput::ok(
                    "bind-key -T root MouseDown1Pane select-pane -t =\nbind-key -T root C-l select-pane -R\n",
                ),
            )
            .with(
                &key(&["list-keys", "-T", "prefix"]),
                CommandOutput::ok("bind-key -T prefix c new-window\n"),
            )
            .with(&key(&["if-shell", "-F", "1", "new-window"]), ok());
        let mut b = bridge(r, inside());
        let keys = b.keys();
        let shown: Vec<(&str, &str, &str)> = keys
            .iter()
            .map(|k| (k.mux.as_str(), k.keys.as_str(), k.action.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                ("tmux", "C-l", "select-pane -R"),
                ("tmux", "C-b c", "new-window")
            ]
        );
        b.run_key(&keys[1]).expect("run");
        let err = b
            .run_key(&MuxKey {
                mux: "tmux".to_owned(),
                keys: "C-b q".to_owned(),
                action: "display-panes".to_owned(),
            })
            .expect_err("not bound");
        assert!(matches!(err, MuxError::Unsupported(_)), "{err}");
    }

    #[test]
    fn a_mux_that_cannot_list_keys_has_none() {
        let mut b = bridge(FixtureRunner::new(), inside());
        assert!(b.keys().is_empty());
    }

    #[test]
    fn a_row_from_before_a_rename_keeps_acting_on_the_renamed_session() {
        let r = FixtureRunner::new()
            .with(
                &key(&[
                    "display-message",
                    "-p",
                    "-t",
                    "=notes_daily",
                    "#{session_id}",
                ]),
                CommandOutput::ok("$2\n"),
            )
            .with(&key(&["rename-session", "-t", "$2", "log"]), ok())
            .with(
                &key(&["display-message", "-p", "-t", "$2", "#{session_name}"]),
                CommandOutput::ok("log\n"),
            )
            .with(
                &key(&["display-message", "-p", "-t", "=log", "#{session_id}"]),
                // The same session; another id only so the fixtures stay apart.
                CommandOutput::ok("$7\n"),
            )
            .with(&key(&["rename-session", "-t", "$7", "journal"]), ok())
            .with(
                &key(&["display-message", "-p", "-t", "$7", "#{session_name}"]),
                CommandOutput::ok("journal\n"),
            )
            .with(
                &key(&[
                    "new-session",
                    "-d",
                    "-P",
                    "-F",
                    "#{session_name}",
                    "-s",
                    "notes_daily",
                    "-c",
                    "/path/to/here",
                    "-e",
                    PARENT,
                ]),
                CommandOutput::ok("notes_daily\n"),
            )
            .with(&key(&["switch-client", "-t", "=notes_daily"]), ok())
            .with(
                &key(&["send-keys", "-t", "=journal:", "-l", "--", "ls"]),
                ok(),
            )
            .with(&key(&["send-keys", "-t", "=journal:", "Enter"]), ok())
            .with(&key(&["switch-client", "-t", "=journal"]), ok())
            .with(&key(&["kill-session", "-t", "=journal"]), ok());
        // Every call to `=notes_daily` after the first rename is missing from the
        // fixtures, so acting on a new session that took the old name would fail.
        let mut b = bridge(r, inside());
        let row = t("session:host-a:tmux/notes_daily", "notes_daily", None);
        b.rename(&row, "log").expect("first rename");
        // A new session takes the old name. The stale row must never reach it.
        assert_eq!(
            b.new_session(&t("host:host-a", "host-a", None), "notes_daily")
                .expect("a new session with the old name"),
            Switched::Done
        );
        // The same row, renamed again, typed into, switched to and killed.
        b.rename(&row, "journal").expect("second rename, same row");
        b.send(&row, "ls").expect("send");
        assert_eq!(b.switch(&row).expect("switch"), Switched::Done);
        b.kill(&row).expect("kill");
    }

    #[test]
    fn renaming_a_session_with_an_agent_keeps_sending_to_the_agent() {
        let r = FixtureRunner::new()
            .with(
                &key(&["display-message", "-p", "-t", "=api", "#{session_id}"]),
                CommandOutput::ok("$1\n"),
            )
            .with(&key(&["rename-session", "-t", "$1", "site"]), ok())
            .with(
                &key(&["display-message", "-p", "-t", "$1", "#{session_name}"]),
                CommandOutput::ok("site\n"),
            )
            .with(&key(&["send-keys", "-t", "%2", "-l", "--", "go"]), ok())
            .with(&key(&["send-keys", "-t", "%2", "Enter"]), ok());
        let mut b = bridge(r, inside());
        let row = t("session:host-a:tmux/api", "api", None);
        b.rename(&row, "site").expect("rename");
        b.send(&row, "go").expect("the agent pane");
    }

    #[test]
    fn switch_never_guesses_at_ids_it_did_not_report() {
        // A session `api` exists, so a name match would find it: it must not.
        let mut b = bridge(FixtureRunner::new(), inside());
        for id in [
            "session:host-a:rex/api",
            "window:host-b:zellij/api/0",
            "pane:host-a:rex/s/block:1",
            "agent:host-b:claude/elsewhere",
            "bookmark:api",
        ] {
            let err = b.switch(&t(id, "api", Some("/path/to/api"))).expect_err(id);
            assert!(matches!(err, MuxError::Unsupported(_)), "{id}: {err}");
        }
    }

    /// Sessions `api` (`$1`) and `notes_daily` (`$2`) as a snapshot reports them,
    /// each carrying tmux's own id.
    fn keyed_items() -> Vec<Item> {
        vec![keyed("api", "$1"), keyed("notes_daily", "$2")]
    }

    /// A tmux session item `name` carrying its id `key`, as a snapshot reports it.
    fn keyed(name: &str, key: &str) -> Item {
        item(
            &format!("session:host-a:tmux/{name}"),
            name,
            Detail::Session {
                mux: "tmux".to_owned(),
                attached: false,
                key: Some(key.to_owned()),
                server_started: None,
            },
        )
    }

    #[test]
    fn a_stale_row_acts_on_its_own_session_by_id_never_by_name() {
        // `api` was renamed to `old-api` outside tde and a new session took the
        // name `api`. The fixtures know `$1` only: a call by `=api` has no answer.
        let r = FixtureRunner::new()
            .with(&key(&["kill-session", "-t", "$1"]), ok())
            .with(&key(&["switch-client", "-t", "$1"]), ok())
            .with(&key(&["send-keys", "-t", "$1:", "-l", "--", "hi"]), ok())
            .with(&key(&["send-keys", "-t", "$1:", "Enter"]), ok());
        let tmux = Tmux::new(r, HostId::new("host-a"), Profile::Personal, inside());
        let mut b = MuxBridge::new(Box::new(tmux), &keyed_items()[1..], "/");
        // `notes_daily` is `$2`: no fixture, so it fails rather than reaching `$1`.
        assert!(
            b.kill(&t("session:host-a:tmux/notes_daily", "n", None))
                .is_err()
        );

        let r = FixtureRunner::new()
            .with(&key(&["kill-session", "-t", "$1"]), ok())
            .with(&key(&["switch-client", "-t", "$1"]), ok());
        let tmux = Tmux::new(r, HostId::new("host-a"), Profile::Personal, inside());
        let mut b = MuxBridge::new(Box::new(tmux), &keyed_items(), "/");
        let row = t("session:host-a:tmux/api", "api", None);
        assert_eq!(b.switch(&row).expect("by id"), Switched::Done);
        b.kill(&row).expect("by id");
    }

    #[test]
    fn a_row_whose_session_is_gone_fails_cleanly_and_does_not_fall_back_to_the_name() {
        // `$1` is gone; a session now called `api` exists but is not fixtured, nor
        // is `send-keys` to it: any fallback to `=api` would be a different error.
        let gone = || CommandOutput::failed(1, "can't find session: $1");
        let r = FixtureRunner::new()
            .with(&key(&["kill-session", "-t", "$1"]), gone())
            .with(&key(&["switch-client", "-t", "$1"]), gone())
            .with(&key(&["send-keys", "-t", "$1:", "-l", "--", "hi"]), gone())
            .with(
                &key(&["display-message", "-p", "-t", "$1", "#{session_name}"]),
                gone(),
            )
            .with(&key(&["rename-session", "-t", "$1", "x"]), gone());
        let tmux = Tmux::new(r, HostId::new("host-a"), Profile::Personal, inside());
        let mut b = MuxBridge::new(Box::new(tmux), &keyed_items(), "/");
        let row = t("session:host-a:tmux/api", "api", None);
        let session_gone = |r: Result<(), MuxError>| {
            let err = r.expect_err("gone");
            assert!(err.to_string().contains("session gone"), "{err}");
        };
        session_gone(b.switch(&row).map(drop));
        session_gone(b.send(&row, "hi"));
        session_gone(b.rename(&row, "x"));
        session_gone(b.kill(&row));
    }

    /// `tmux rename-session` of `sid` to `to`, then its read-back.
    fn pinned_rename(script: Script, sid: &str, to: &str) -> Script {
        script
            .answer(&key(&["rename-session", "-t", sid, to]), "")
            .answer(
                &key(&["display-message", "-p", "-t", sid, "#{session_name}"]),
                &format!("{to}\n"),
            )
    }

    #[test]
    fn rename_back_keeps_the_row_on_the_same_session() {
        // A (`$1`) goes a→b→a→c. Once A has left `b`, X (`$2`) takes it, as
        // tmux allows only for a free name.
        let mut script = Script::default();
        for (sid, to) in [("$1", "b"), ("$1", "a"), ("$2", "b"), ("$1", "c")] {
            script = pinned_rename(script, sid, to);
        }
        let script = script
            .answer(&key(&["kill-session", "-t", "$1"]), "")
            .answer(&key(&["switch-client", "-t", "$2"]), "");
        let calls = std::sync::Arc::clone(&script.calls);
        let tmux = Tmux::new(script, HostId::new("host-a"), Profile::Personal, inside());
        let items = [keyed("a", "$1"), keyed("x", "$2")];
        let mut b = MuxBridge::new(Box::new(tmux), &items, "/");
        let row_a = t("session:host-a:tmux/a", "a", None);
        let row_x = t("session:host-a:tmux/x", "x", None);
        b.rename(&row_a, "b").expect("a to b");
        b.rename(&row_a, "a").expect("b back to a");
        b.rename(&row_x, "b").expect("X takes the free b");
        b.rename(&row_a, "c").expect("a to c");
        b.kill(&row_a).expect("kill A");
        assert_eq!(b.switch(&row_x).expect("X lives on"), Switched::Done);
        let calls = calls.lock().expect("lock");
        assert_eq!(
            calls.iter().map(String::as_str).collect::<Vec<_>>(),
            [
                "tmux rename-session -t $1 b",
                "tmux display-message -p -t $1 #{session_name}",
                "tmux rename-session -t $1 a",
                "tmux display-message -p -t $1 #{session_name}",
                "tmux rename-session -t $2 b",
                "tmux display-message -p -t $2 #{session_name}",
                "tmux rename-session -t $1 c",
                "tmux display-message -p -t $1 #{session_name}",
                "tmux kill-session -t $1",
                "tmux switch-client -t $2",
            ],
        );
    }

    #[test]
    fn pinned_rows_never_redirect_through_one_anothers_renames() {
        // The !10 sequence on pinned rows: A a→b, X x→a, X a→z, kill A.
        let mut script = Script::default();
        for (sid, to) in [("$1", "b"), ("$2", "a"), ("$2", "z")] {
            script = pinned_rename(script, sid, to);
        }
        let script = script
            .answer(&key(&["kill-session", "-t", "$1"]), "")
            .answer(&key(&["switch-client", "-t", "$2"]), "")
            .answer(&key(&["send-keys", "-t", "$2:", "-l", "--", "ls"]), "")
            .answer(&key(&["send-keys", "-t", "$2:", "Enter"]), "");
        let calls = std::sync::Arc::clone(&script.calls);
        let tmux = Tmux::new(script, HostId::new("host-a"), Profile::Personal, inside());
        let items = [keyed("a", "$1"), keyed("x", "$2")];
        let mut b = MuxBridge::new(Box::new(tmux), &items, "/");
        let row_a = t("session:host-a:tmux/a", "a", None);
        let row_x = t("session:host-a:tmux/x", "x", None);
        b.rename(&row_a, "b").expect("A to b");
        b.rename(&row_x, "a").expect("X to a");
        b.rename(&row_x, "z").expect("X to z");
        b.kill(&row_a).expect("kill A");
        // Killing A leaves X, now `z`, usable through its row.
        assert_eq!(b.switch(&row_x).expect("switch X"), Switched::Done);
        b.send(&row_x, "ls").expect("send X");
        let err = b.send(&row_a, "ls").expect_err("A is dead");
        assert!(matches!(err, MuxError::Unsupported(_)), "{err}");
        let calls = calls.lock().expect("lock");
        let kills: Vec<&str> = calls
            .iter()
            .map(String::as_str)
            .filter(|c| c.contains("kill-session"))
            .collect();
        assert_eq!(kills, ["tmux kill-session -t $1"], "{calls:?}");
        assert!(
            !calls.iter().any(|c| c.contains('=')),
            "never by name: {calls:?}"
        );
    }

    #[test]
    fn an_outside_rename_then_a_tde_rename_never_misroutes_send() {
        // A = `a` (`$1`) runs agent pane %10; X = `x` (`$2`) runs %20. Outside
        // tde, A is renamed to `q`; then X is renamed to `a` in tde. Row A types
        // into A's pane, never X's.
        let window = |id: &str, session: &str| {
            item(id, "w", Detail::Window { index: 0 })
                .child_of(&ItemId::new(format!("session:host-a:tmux/{session}")))
        };
        let pane = |id: &str, w: &str, agent: &str| {
            item(id, id, Detail::pane(None, None))
                .child_of(&ItemId::new(w))
                .link(LinkKind::Runs, &ItemId::new(agent))
        };
        let items = [
            keyed("a", "$1"),
            keyed("x", "$2"),
            window("window:host-a:tmux/@1", "a"),
            window("window:host-a:tmux/@2", "x"),
            pane(
                "pane:host-a:tmux/%10",
                "window:host-a:tmux/@1",
                "agent:host-a:claude/a",
            ),
            pane(
                "pane:host-a:tmux/%20",
                "window:host-a:tmux/@2",
                "agent:host-a:claude/x",
            ),
        ];
        let script = pinned_rename(Script::default(), "$2", "a")
            .answer(&key(&["send-keys", "-t", "%10", "-l", "--", "rm"]), "")
            .answer(&key(&["send-keys", "-t", "%10", "Enter"]), "")
            .answer(&key(&["send-keys", "-t", "%20", "-l", "--", "ok"]), "")
            .answer(&key(&["send-keys", "-t", "%20", "Enter"]), "");
        let calls = std::sync::Arc::clone(&script.calls);
        let tmux = Tmux::new(script, HostId::new("host-a"), Profile::Personal, inside());
        let mut b = MuxBridge::new(Box::new(tmux), &items, "/");
        let row_a = t("session:host-a:tmux/a", "a", None);
        let row_x = t("session:host-a:tmux/x", "x", None);
        b.rename(&row_x, "a").expect("X to a");
        b.send(&row_a, "rm").expect("send A");
        b.send(&row_x, "ok").expect("send X");
        let calls = calls.lock().expect("lock");
        let sends: Vec<&str> = calls
            .iter()
            .map(String::as_str)
            .filter(|c| c.contains("send-keys"))
            .collect();
        assert_eq!(
            sends,
            [
                "tmux send-keys -t %10 -l -- rm",
                "tmux send-keys -t %10 Enter",
                "tmux send-keys -t %20 -l -- ok",
                "tmux send-keys -t %20 Enter",
            ],
            "row A types into A's pane only"
        );
    }

    #[test]
    fn a_pinned_row_is_not_killed_by_an_unpinned_session_that_took_its_name() {
        // tde makes `web` (unpinned), renames it to `api`, and kills it. The
        // pinned row `api` (`$1`, renamed away outside tde) must stay alive.
        let script = Script::default()
            .answer(
                &key(&[
                    "new-session",
                    "-d",
                    "-P",
                    "-F",
                    "#{session_name}",
                    "-s",
                    "web",
                    "-c",
                    "/",
                    "-e",
                    PARENT,
                ]),
                "web\n",
            )
            .answer(&key(&["switch-client", "-t", "=web"]), "")
            .renames("web", "$5", "api")
            .answer(&key(&["kill-session", "-t", "=api"]), "")
            .answer(&key(&["kill-session", "-t", "$1"]), "");
        let tmux = Tmux::new(script, HostId::new("host-a"), Profile::Personal, inside());
        let mut b = MuxBridge::new(Box::new(tmux), &[keyed("api", "$1")], "/");
        assert_eq!(
            b.new_session(&t("host:host-a", "host-a", None), "web")
                .expect("web"),
            Switched::Done
        );
        let web = t("session:host-a:tmux/web", "web", None);
        b.rename(&web, "api").expect("web to api");
        b.kill(&web).expect("kill web");
        b.kill(&t("session:host-a:tmux/api", "api", None))
            .expect("the pinned row still acts on `$1`");
    }

    #[test]
    fn a_failed_rename_read_back_still_maps_the_row() {
        // Unkeyed row (a session made by tde): the rename lands, the read-back of
        // its name fails, and the row must still follow the rename.
        let r = FixtureRunner::new()
            .with(
                &key(&["display-message", "-p", "-t", "=api", "#{session_id}"]),
                CommandOutput::ok("$1\n"),
            )
            .with(&key(&["rename-session", "-t", "$1", "site.v2"]), ok())
            .with(&key(&["kill-session", "-t", "=site_v2"]), ok());
        let mut b = bridge(r, inside());
        let row = t("session:host-a:tmux/api", "api", None);
        b.rename(&row, "site.v2").expect("the rename took");
        b.kill(&row)
            .expect("the row followed it, as tmux renamed it");

        // Keyed row: the same failure, and the row stays on `$1`.
        let r = FixtureRunner::new()
            .with(&key(&["rename-session", "-t", "$1", "site"]), ok())
            .with(&key(&["kill-session", "-t", "$1"]), ok());
        let tmux = Tmux::new(r, HostId::new("host-a"), Profile::Personal, inside());
        let mut b = MuxBridge::new(Box::new(tmux), &keyed_items(), "/");
        b.rename(&row, "site").expect("the rename took");
        b.kill(&row).expect("still `$1`");
    }

    /// Answers each command line from a queue, in order, and records every call:
    /// for a sequence where tmux gives the same command different answers.
    #[derive(Debug, Default)]
    struct Script {
        answers: std::sync::Mutex<HashMap<String, std::collections::VecDeque<String>>>,
        calls: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl Script {
        fn answer(self, line: &str, stdout: &str) -> Self {
            self.answers
                .lock()
                .expect("lock")
                .entry(line.to_owned())
                .or_default()
                .push_back(stdout.to_owned());
            self
        }

        /// tmux's three calls for renaming session `from` (tmux id `sid`) to `to`.
        fn renames(self, from: &str, sid: &str, to: &str) -> Self {
            self.answer(
                &key(&[
                    "display-message",
                    "-p",
                    "-t",
                    &format!("={from}"),
                    "#{session_id}",
                ]),
                &format!("{sid}\n"),
            )
            .answer(&key(&["rename-session", "-t", sid, to]), "")
            .answer(
                &key(&["display-message", "-p", "-t", sid, "#{session_name}"]),
                &format!("{to}\n"),
            )
        }
    }

    impl crate::Runner for Script {
        fn run(&self, program: &str, args: &[&str]) -> std::io::Result<CommandOutput> {
            let line = std::iter::once(program)
                .chain(args.iter().copied())
                .collect::<Vec<_>>()
                .join(" ");
            self.calls.lock().expect("lock").push(line.clone());
            let next = self
                .answers
                .lock()
                .expect("lock")
                .get_mut(&line)
                .and_then(std::collections::VecDeque::pop_front);
            next.map(CommandOutput::ok).ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::NotFound, format!("unscripted `{line}`"))
            })
        }

        fn read(&self, path: &str) -> std::io::Result<String> {
            Err(std::io::Error::new(std::io::ErrorKind::NotFound, path))
        }
    }

    #[test]
    fn one_sessions_renames_never_redirect_another_sessions_row() {
        let session = |name: &str| {
            item(
                &format!("session:host-a:tmux/{name}"),
                name,
                Detail::Session {
                    mux: "tmux".to_owned(),
                    attached: false,
                    key: None,
                    server_started: None,
                },
            )
        };
        // A is tmux's `$1`, X is `$2`.
        let script = Script::default()
            .renames("a", "$1", "b")
            .renames("x", "$2", "a")
            .renames("a", "$2", "z")
            .answer(&key(&["kill-session", "-t", "=b"]), "");
        let calls = std::sync::Arc::clone(&script.calls);
        let tmux = Tmux::new(script, HostId::new("host-a"), Profile::Personal, inside());
        let mut b = MuxBridge::new(Box::new(tmux), &[session("a"), session("x")], "/");
        let row_a = t("session:host-a:tmux/a", "a", None);
        let row_x = t("session:host-a:tmux/x", "x", None);
        b.rename(&row_a, "b").expect("A to b");
        b.rename(&row_x, "a").expect("X to a");
        b.rename(&row_x, "z").expect("X to z");
        b.kill(&row_a).expect("kill A, now b");
        let calls = calls.lock().expect("lock");
        assert_eq!(
            calls.last().map(String::as_str),
            Some("tmux kill-session -t =b"),
            "row A kills A, never X: {calls:?}"
        );
        assert!(
            !calls.iter().any(|c| c.contains("kill-session -t =z")),
            "{calls:?}"
        );
    }

    #[test]
    fn a_killed_row_never_acts_on_a_later_session_of_the_same_name() {
        let new = key(&[
            "new-session",
            "-d",
            "-P",
            "-F",
            "#{session_name}",
            "-s",
            "notes_daily",
            "-c",
            "/path/to/here",
            "-e",
            PARENT,
        ]);
        let r = FixtureRunner::new()
            .with(&key(&["kill-session", "-t", "=notes_daily"]), ok())
            .with(&new, CommandOutput::ok("notes_daily\n"))
            .with(&key(&["switch-client", "-t", "=notes_daily"]), ok())
            .with(
                &key(&["send-keys", "-t", "=notes_daily:", "-l", "--", "ls"]),
                ok(),
            )
            .with(&key(&["send-keys", "-t", "=notes_daily:", "Enter"]), ok());
        let mut b = bridge(r, inside());
        let row = t("session:host-a:tmux/notes_daily", "notes_daily", None);
        b.kill(&row).expect("kill");
        assert_eq!(
            b.new_session(&t("host:host-a", "host-a", None), "notes_daily")
                .expect("a new session with the same name"),
            Switched::Done
        );
        // Every action below would succeed against the new session: each must
        // be refused instead.
        let refused = |r: Result<(), MuxError>| {
            let err = r.expect_err("a killed row");
            assert!(
                matches!(&err, MuxError::Unsupported(m) if m.contains("was killed")),
                "{err}"
            );
        };
        refused(b.kill(&row));
        refused(b.switch(&row).map(drop));
        refused(b.send(&row, "ls"));
        refused(b.rename(&row, "other"));
    }

    #[test]
    fn rows_moved_to_a_killed_session_are_killed_too() {
        let script = Script::default()
            .renames("api", "$1", "site")
            .answer(&key(&["kill-session", "-t", "=site"]), "");
        let tmux = Tmux::new(script, HostId::new("host-a"), Profile::Personal, inside());
        let mut b = MuxBridge::new(Box::new(tmux), &items(), "/path/to/here");
        let row = t("session:host-a:tmux/api", "api", None);
        b.rename(&row, "site").expect("rename");
        // Killed through a row built after the rename, by the session's new id.
        b.kill(&t("session:host-a:tmux/site", "site", None))
            .expect("kill");
        let err = b.send(&row, "hi").expect_err("the old row is dead too");
        assert!(matches!(err, MuxError::Unsupported(_)), "{err}");
    }

    fn conversation(id: &str, cwd: Option<&str>, argv: &[&str], pane: Option<&str>) -> Item {
        let session = id.rsplit('/').next().unwrap_or(id);
        item(
            id,
            "saved",
            Detail::Conversation {
                program: id
                    .split(':')
                    .nth(2)
                    .and_then(|k| k.split('/').next())
                    .unwrap_or("x")
                    .to_owned(),
                session: Some(session.to_owned()),
                cwd: cwd.map(str::to_owned),
                project: None,
                model: None,
                channel: None,
                messages: None,
                started_at: None,
                last: Vec::new(),
                resume: argv.iter().map(|a| (*a).to_owned()).collect(),
                pane: pane.map(ItemId::new),
            },
        )
    }

    #[test]
    fn a_saved_conversation_resumes_in_a_new_pane_in_its_directory() {
        // The `api` session runs in the conversation's checkout: its pane opens
        // there, wherever tde runs.
        let mut all = in_checkout(items(), "session:host-a:tmux/api", "/path/to/my api");
        all.push(conversation(
            "conversation:host-a:claude/u-1",
            Some("/path/to/my api"),
            &["claude", "--resume", "u-1"],
            None,
        ));
        all.push(conversation(
            "conversation:host-a:hermes/tg-1",
            None,
            &["hermes", "--resume", "tg-1"],
            None,
        ));
        all.push(conversation(
            "conversation:host-a:claude/live",
            Some("/path/to/api"),
            &["claude", "--resume", "live"],
            Some("pane:host-a:tmux/%2"),
        ));
        let open = |cwd: &str, argv: &[&str]| {
            let mut args = vec![
                "new-window",
                "-P",
                "-F",
                "#{pane_id}",
                "-c",
                cwd,
                "-e",
                PARENT,
                "-t",
                "=api:",
            ];
            args.extend(argv);
            key(&args)
        };
        // A shell in the new window, the resume typed into it: C-z suspends the
        // agent to that shell's prompt.
        let r = FixtureRunner::new()
            .with(&open("/path/to/my api", &[]), CommandOutput::ok("%7\n"))
            .with(&open("/path/to/home", &[]), CommandOutput::ok("%8\n"))
            .with(
                &key(&["send-keys", "-t", "%7", "-l", "--", "claude --resume u-1"]),
                ok(),
            )
            .with(&key(&["send-keys", "-t", "%7", "Enter"]), ok())
            .with(
                &key(&["send-keys", "-t", "%8", "-l", "--", "hermes --resume tg-1"]),
                ok(),
            )
            .with(&key(&["send-keys", "-t", "%8", "Enter"]), ok())
            .with(&key(&["switch-client", "-t", "%7"]), ok())
            .with(&key(&["switch-client", "-t", "%8"]), ok())
            .with(&key(&["switch-client", "-t", "%2"]), ok());
        let tmux = Tmux::new(r, HostId::new("host-a"), Profile::Personal, inside());
        let launched = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = launched.clone();
        // tde runs in `api` too: where the conversation with no directory opens.
        let mut b = MuxBridge::new(Box::new(tmux), &all, "/path/to/here")
            .with_home(Some("/path/to/home".to_owned()))
            .with_current(Some(ItemId::new("session:host-a:tmux/api")))
            .on_launch(move |l| seen.borrow_mut().push(l.clone()));

        assert_eq!(
            b.switch(&t(
                "conversation:host-a:claude/u-1",
                "saved",
                Some("/path/to/my api"),
            ))
            .expect("resume claude"),
            Switched::Done
        );
        // No directory (a Telegram session): $HOME.
        assert_eq!(
            b.switch(&t("conversation:host-a:hermes/tg-1", "saved", None))
                .expect("resume hermes"),
            Switched::Done
        );
        // Running now: switch to its pane, start nothing.
        assert_eq!(
            b.switch(&t(
                "conversation:host-a:claude/live",
                "saved",
                Some("/path/to/api"),
            ))
            .expect("live"),
            Switched::Done
        );
        let l = launched.borrow();
        assert_eq!(l.len(), 2);
        assert_eq!(l[1].program, "hermes");
        assert_eq!(l[1].session, "tg-1");
        assert_eq!(l[1].pane.as_str(), "pane:host-a:tmux/%8");
    }

    /// `items` with `session` running in a checkout at `path`, as the snapshot's
    /// linking puts it.
    fn in_checkout(mut items: Vec<Item>, session: &str, path: &str) -> Vec<Item> {
        let wt = ItemId::on_host(EntityKind::Worktree, &HostId::new("host-a"), path);
        items.push(item(
            wt.as_str(),
            "checkout",
            Detail::Worktree {
                path: path.to_owned(),
                branch: Some("main".to_owned()),
                ahead: 0,
                behind: 0,
                changed: 0,
            },
        ));
        for i in items.iter_mut().filter(|i| i.id.as_str() == session) {
            i.parents.push(wt.clone());
        }
        items
    }

    #[test]
    fn a_conversation_resumes_in_its_checkouts_session_not_the_current_one() {
        // `api` runs in the checkout; tde runs in `web`. A directory below the
        // checkout's top is still that checkout.
        let mut all = in_checkout(items(), "session:host-a:tmux/api", "/path/to/src/api");
        all.push(conversation(
            "conversation:host-a:claude/u-2",
            Some("/path/to/src/api/crates/core"),
            &["claude", "--resume", "u-2"],
            None,
        ));
        let open = key(&[
            "new-window",
            "-P",
            "-F",
            "#{pane_id}",
            "-c",
            "/path/to/src/api/crates/core",
            "-e",
            PARENT,
            "-t",
            "=api:",
        ]);
        let r = FixtureRunner::new()
            .with(&open, CommandOutput::ok("%9\n"))
            .with(
                &key(&["send-keys", "-t", "%9", "-l", "--", "claude --resume u-2"]),
                ok(),
            )
            .with(&key(&["send-keys", "-t", "%9", "Enter"]), ok())
            .with(&key(&["switch-client", "-t", "%9"]), ok());
        let tmux = Tmux::new(r, HostId::new("host-a"), Profile::Personal, inside());
        let mut b = MuxBridge::new(Box::new(tmux), &all, "/path/to/here")
            .with_current(Some(ItemId::new("session:host-a:tmux/web")));
        assert_eq!(
            b.switch(&t("conversation:host-a:claude/u-2", "saved", None))
                .expect("into the checkout's session"),
            Switched::Done
        );
    }

    #[test]
    fn a_conversation_whose_checkout_has_no_session_gets_one_of_its_own() {
        // Nothing runs in /path/to/src/billing: no pane in the current session,
        // which would put the agent under unrelated work, but a session named for
        // the checkout and the agent.
        let mut all = items();
        all.push(conversation(
            "conversation:host-a:claude/u-3",
            Some("/path/to/src/billing"),
            &["claude", "--resume", "u-3"],
            None,
        ));
        let name = resume_session_name("claude", "u-3", Some("/path/to/src/billing"));
        assert!(name.starts_with("billing-claude-"), "{name}");
        let new = key(&[
            "new-session",
            "-d",
            "-P",
            "-F",
            "#{session_name}",
            "-s",
            &name,
            "-c",
            "/path/to/src/billing",
            "-e",
            PARENT,
        ]);
        let pane = format!("={name}:");
        let r = FixtureRunner::new()
            .with(&new, CommandOutput::ok(format!("{name}\n")))
            .with(
                &key(&["send-keys", "-t", &pane, "-l", "--", "claude --resume u-3"]),
                ok(),
            )
            .with(&key(&["send-keys", "-t", &pane, "Enter"]), ok())
            .with(&key(&["switch-client", "-t", &format!("={name}")]), ok());
        let tmux = Tmux::new(r, HostId::new("host-a"), Profile::Personal, inside());
        let mut b = MuxBridge::new(Box::new(tmux), &all, "/path/to/here")
            .with_current(Some(ItemId::new("session:host-a:tmux/web")));
        assert_eq!(
            b.switch(&t("conversation:host-a:claude/u-3", "saved", None))
                .expect("a session of its own"),
            Switched::Done
        );
    }

    #[test]
    fn a_mux_that_cannot_open_a_pane_starts_a_session_running_the_resume() {
        // Named for the checkout and the agent, not the conversation's raw id.
        let name = resume_session_name("opencode", "ses_1", Some("/path/to/web"));
        assert!(name.starts_with("web-opencode-"), "{name}");
        let switch = format!("={name}");
        let new = [
            "new-session",
            "-d",
            "-P",
            "-F",
            "#{session_name}",
            "-s",
            &name,
            "-c",
            "/path/to/web",
            "-e",
            PARENT,
        ];
        let pane = format!("={name}:");
        let r = FixtureRunner::new()
            .with(&key(&new), CommandOutput::ok(format!("{name}\n")))
            .with(
                &key(&[
                    "send-keys",
                    "-t",
                    &pane,
                    "-l",
                    "--",
                    "opencode --session ses_1",
                ]),
                ok(),
            )
            .with(&key(&["send-keys", "-t", &pane, "Enter"]), ok())
            .with(&key(&["switch-client", "-t", &switch]), ok());
        let mux = NoPanes(Tmux::new(
            r,
            HostId::new("host-a"),
            Profile::Personal,
            inside(),
        ));
        let mut all = items();
        all.push(conversation(
            "conversation:host-a:opencode/ses_1",
            Some("/path/to/web"),
            &["opencode", "--session", "ses_1"],
            None,
        ));
        let mut b = MuxBridge::new(Box::new(mux), &all, "/path/to/here");
        assert_eq!(
            b.switch(&t("conversation:host-a:opencode/ses_1", "saved", None))
                .expect("session fallback"),
            Switched::Done
        );
        // Resuming it again switches to that session: no second `new-session`,
        // which would fail on tmux and replace the agent's pane on zellij.
        assert_eq!(
            b.switch(&t("conversation:host-a:opencode/ses_1", "saved", None))
                .expect("the same session"),
            Switched::Done
        );
        // Also across portal runs: a later bridge finds the session by name.
        all.push(item(
            &format!("session:host-a:tmux/{name}"),
            &name,
            Detail::Session {
                mux: "tmux".to_owned(),
                attached: false,
                key: None,
                server_started: None,
            },
        ));
        let r = FixtureRunner::new().with(&key(&["switch-client", "-t", &switch]), ok());
        let mux = NoPanes(Tmux::new(
            r,
            HostId::new("host-a"),
            Profile::Personal,
            inside(),
        ));
        let mut b = MuxBridge::new(Box::new(mux), &all, "/path/to/here");
        assert_eq!(
            b.switch(&t("conversation:host-a:opencode/ses_1", "saved", None))
                .expect("existing session, nothing created"),
            Switched::Done
        );
    }

    #[test]
    fn shell_lines_quote_what_the_shell_would_split() {
        let argv = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            shell_line(&argv(&["pi", "--session", "/path/to/s.jsonl"])),
            "pi --session /path/to/s.jsonl"
        );
        assert_eq!(
            shell_line(&argv(&["a b", "it's", ""])),
            r"'a b' 'it'\''s' ''"
        );
    }

    /// A tmux that says whether it runs in a popup, and is asked nothing else.
    struct Popup(bool, Tmux<FixtureRunner>);
    impl crate::Adapter for Popup {
        fn name(&self) -> &str {
            "tmux"
        }
        fn snapshot(&self) -> Result<Vec<Item>, AdapterError> {
            Ok(Vec::new())
        }
    }
    impl Mux for Popup {
        fn kind(&self) -> MuxKind {
            MuxKind::Tmux
        }
        fn current(&self) -> Result<Option<ItemId>, AdapterError> {
            Ok(None)
        }
        fn switch(&self, t: &ItemId) -> Result<Switched, AdapterError> {
            self.1.switch(t)
        }
        fn create(&self, n: &NewSession) -> Result<ItemId, AdapterError> {
            self.1.create(n)
        }
        fn rename(&self, s: &ItemId, n: &str) -> Result<ItemId, AdapterError> {
            self.1.rename(s, n)
        }
        fn kill(&self, s: &ItemId) -> Result<(), AdapterError> {
            self.1.kill(s)
        }
        fn send(&self, t: &ItemId, x: &str) -> Result<(), AdapterError> {
            self.1.send(t, x)
        }
        fn float(&self, f: &super::super::Float) -> Result<(), AdapterError> {
            self.1.float(f)
        }
        fn split(&self, f: &super::super::Float) -> Result<(), AdapterError> {
            self.1.split(f)
        }
        fn in_popup(&self) -> bool {
            self.0
        }
    }

    #[test]
    fn an_action_on_a_row_of_another_rex_server_opens_there_never_here() {
        use tde_core::custom_actions::{Open, Prepared, Via};
        let p = Prepared {
            name: "top".to_owned(),
            title: "tde · top".to_owned(),
            line: "top".to_owned(),
            argv: ["sh", "-c", "top"].map(str::to_owned).into(),
            cwd: Some("/path/to/api".to_owned()),
            open: Open::Split,
            via: Some(Via::Rex {
                server: "host-b".to_owned(),
                session: "session:01".to_owned(),
                block: Some("block:02".to_owned()),
            }),
            ..Prepared::default()
        };
        let f = super::super::Float {
            title: "tde · top".to_owned(),
            command: p.argv.clone(),
            cwd: p.cwd.clone(),
            cols: None,
            ..super::super::Float::default()
        };
        let split = super::super::place::rex_split(&f, "session:01", "block:02");
        // The local multiplexer is asked nothing: its runner has no fixtures.
        let local = || {
            Box::new(Tmux::new(
                FixtureRunner::new(),
                HostId::new("host-a"),
                Profile::Personal,
                Env::default(),
            ))
        };
        let r = FixtureRunner::new().with(
            &format!("rex -S host-b api call -s session:01 session.new_split {split}"),
            ok(),
        );
        let mut b =
            MuxBridge::new(local(), &[], "/path/to/here").with_rex_remote(Box::new(RexServers(r)));
        assert_eq!(b.open(&p).expect("on host-b"), Switched::Done);
        let mut b = MuxBridge::new(local(), &[], "/path/to/here");
        let err = b.open(&p).expect_err("no way to Rex servers");
        assert!(err.to_string().contains("host-b"), "{err}");
    }

    #[test]
    fn an_action_opened_without_focus_goes_to_the_background() {
        use tde_core::custom_actions::{Open, Prepared};
        let mut p = Prepared {
            name: "ci".to_owned(),
            title: "tde · ci".to_owned(),
            line: "gh run view".to_owned(),
            argv: ["sh", "-c", "gh run view"].map(str::to_owned).into(),
            cwd: Some("/path/to/a".to_owned()),
            open: Open::Split,
            via: None,
            focus: false,
        };
        let env = Env {
            tmux_pane: Some("%9".to_owned()),
            ..Env::default()
        };
        let r = FixtureRunner::new()
            .with(
                "tmux split-window -h -d -t %9 -c /path/to/a sh -c gh run view",
                ok(),
            )
            .with(
                "tmux display-message -p -t %9 #{client_width}",
                CommandOutput::ok("120\n"),
            )
            .with(
                "tmux new-window -d -a -t %9 -n tde · ci -c /path/to/a sh -c gh run view",
                ok(),
            );
        let tmux = Tmux::new(r, HostId::new("host-a"), Profile::Personal, env);
        // Even from a tmux popup: a popup that must not take focus is a window.
        let mut b = MuxBridge::new(Box::new(Popup(true, tmux)), &[], "/path/to/here");
        assert_eq!(b.open(&p).expect("split"), Switched::Done);
        p.open = Open::Popup;
        assert_eq!(b.open(&p).expect("window"), Switched::Done);
    }

    #[test]
    fn an_action_opens_as_a_popup_or_a_split_and_in_a_tmux_popup_takes_its_place() {
        use tde_core::custom_actions::{Open, Prepared};
        let mut p = Prepared {
            name: "lg".to_owned(),
            title: "tde · lg".to_owned(),
            line: "lazygit -p '/path/to/a'".to_owned(),
            argv: ["sh", "-c", "lazygit -p '/path/to/a'"]
                .map(str::to_owned)
                .into(),
            cwd: Some("/path/to/a".to_owned()),
            open: Open::Popup,
            via: None,
            ..Prepared::default()
        };
        let env = Env {
            tmux_pane: Some("%9".to_owned()),
            ..Env::default()
        };
        let r = FixtureRunner::new()
            .with(
                "tmux display-popup -E -t %9 -w 80% -h 70% -T tde · lg -d /path/to/a \
                 sh -c lazygit -p '/path/to/a'",
                ok(),
            )
            .with(
                "tmux display-message -p -t %9 #{client_width}",
                CommandOutput::ok("120\n"),
            )
            .with(
                "tmux split-window -h -t %9 -c /path/to/a sh -c lazygit -p '/path/to/a'",
                ok(),
            );
        let tmux = Tmux::new(r, HostId::new("host-a"), Profile::Personal, env);
        let mut b = MuxBridge::new(Box::new(Popup(false, tmux)), &[], "/path/to/here");
        assert_eq!(b.open(&p).expect("popup"), Switched::Done);
        p.open = Open::Split;
        assert_eq!(b.open(&p).expect("split"), Switched::Done);
        // In a tmux popup, a popup action runs in this terminal once it closes.
        p.open = Open::Popup;
        let tmux = Tmux::new(
            FixtureRunner::new(),
            HostId::new("host-a"),
            Profile::Personal,
            Env::default(),
        );
        let mut b = MuxBridge::new(Box::new(Popup(true, tmux)), &[], "/path/to/here");
        let Switched::Attach(a) = b.open(&p).expect("here") else {
            panic!("runs here");
        };
        assert_eq!(
            a.argv,
            [
                "sh",
                "-c",
                "cd -- \"$1\" || exit; shift; exec \"$@\"",
                "sh",
                "/path/to/a",
                "sh",
                "-c",
                "lazygit -p '/path/to/a'"
            ]
        );
    }

    /// tmux without `open_pane`, as zellij is for now.
    struct NoPanes<R: crate::Runner>(Tmux<R>);
    impl<R: crate::Runner> crate::Adapter for NoPanes<R> {
        fn name(&self) -> &str {
            "tmux"
        }
        fn snapshot(&self) -> Result<Vec<Item>, AdapterError> {
            self.0.snapshot()
        }
    }
    impl<R: crate::Runner> Mux for NoPanes<R> {
        fn kind(&self) -> MuxKind {
            MuxKind::Tmux
        }
        fn current(&self) -> Result<Option<ItemId>, AdapterError> {
            Ok(None)
        }
        fn switch(&self, t: &ItemId) -> Result<Switched, AdapterError> {
            self.0.switch(t)
        }
        fn create(&self, n: &NewSession) -> Result<ItemId, AdapterError> {
            self.0.create(n)
        }
        fn rename(&self, s: &ItemId, n: &str) -> Result<ItemId, AdapterError> {
            self.0.rename(s, n)
        }
        fn kill(&self, s: &ItemId) -> Result<(), AdapterError> {
            self.0.kill(s)
        }
        fn send(&self, t: &ItemId, x: &str) -> Result<(), AdapterError> {
            self.0.send(t, x)
        }
    }

    /// A fixture runner that also logs every command line it runs.
    struct Logged(FixtureRunner, std::sync::Arc<std::sync::Mutex<Vec<String>>>);
    impl crate::Runner for Logged {
        fn run(&self, program: &str, args: &[&str]) -> std::io::Result<CommandOutput> {
            if let Ok(mut log) = self.1.lock() {
                log.push(
                    std::iter::once(program)
                        .chain(args.iter().copied())
                        .collect::<Vec<_>>()
                        .join(" "),
                );
            }
            self.0.run(program, args)
        }
        fn read(&self, path: &str) -> std::io::Result<String> {
            self.0.read(path)
        }
    }

    #[test]
    fn resume_session_names_say_where_and_which_agent() {
        let web = Some("/path/to/web");
        let a = resume_session_name("opencode", "ses_2b8f0c1a9ffeQx1", web);
        let b = resume_session_name("opencode", "ses_2b8f0c1a9ffeQx2", web);
        assert!(a.starts_with("web-opencode-"), "{a}");
        assert_ne!(a, b, "two conversations in one directory");
        assert_eq!(
            a,
            resume_session_name("opencode", "ses_2b8f0c1a9ffeQx1", Some("/path/to/web/")),
            "stable, and a trailing slash says the same"
        );
        // A linked worktree's directory is usually its branch.
        assert!(
            resume_session_name("claude", "x", Some("/path/to/worktrees/api/fix.rate"))
                .starts_with("fix_rate-claude-")
        );
        // No directory, or none with a name in it: the name by id.
        for cwd in [None, Some("/"), Some("/path/to/...")] {
            assert_eq!(
                resume_session_name("pi", "s1", cwd),
                resume_session_name_by_id("pi", "s1"),
                "{cwd:?}"
            );
        }
    }

    #[test]
    fn resume_session_names_by_id_come_from_the_whole_id() {
        let a = resume_session_name_by_id("opencode", "ses_2b8f0c1a9ffeQx1");
        let b = resume_session_name_by_id("opencode", "ses_2b8f0c1a9ffeQx2");
        assert_eq!(a, "opencode-ses_2b8f0c1a9ffeQx1");
        assert_ne!(a, b);
        assert_ne!(
            resume_session_name_by_id("hermes", "20260101_000000_0a0b0c0d"),
            resume_session_name_by_id("hermes", "20260101_000001_0e0f0a0b"),
            "one day's Hermes sessions"
        );
        assert_ne!(
            resume_session_name_by_id("pi", "a.b"),
            resume_session_name_by_id("pi", "a_b"),
            "a rewritten character does not merge two ids"
        );
        assert!(resume_session_name_by_id("pi", "a.b").starts_with("pi-a_b-"));
    }

    #[test]
    fn a_session_made_under_the_old_name_is_found_again() {
        let old = resume_session_name_by_id("opencode", "ses_1");
        let r = FixtureRunner::new().with(&key(&["switch-client", "-t", &format!("={old}")]), ok());
        let mux = NoPanes(Tmux::new(
            r,
            HostId::new("host-a"),
            Profile::Personal,
            inside(),
        ));
        let mut all = items();
        all.push(conversation(
            "conversation:host-a:opencode/ses_1",
            Some("/path/to/web"),
            &["opencode", "--session", "ses_1"],
            None,
        ));
        all.push(item(
            &format!("session:host-a:tmux/{old}"),
            &old,
            Detail::Session {
                mux: "tmux".to_owned(),
                attached: false,
                key: None,
                server_started: None,
            },
        ));
        let mut b = MuxBridge::new(Box::new(mux), &all, "/path/to/here");
        // The fixture has no `new-session`: creating one would fail the test.
        assert_eq!(
            b.switch(&t("conversation:host-a:opencode/ses_1", "saved", None))
                .expect("the old session, nothing created"),
            Switched::Done
        );
    }

    #[test]
    fn resuming_two_conversations_with_a_shared_prefix_opens_two_sessions() {
        let new = |name: &str, _id: &str| {
            key(&[
                "new-session",
                "-d",
                "-P",
                "-F",
                "#{session_name}",
                "-s",
                name,
                "-c",
                "/path/to/web",
                "-e",
                PARENT,
            ])
        };
        let typed = |name: &str, id: &str| {
            let pane = format!("={name}:");
            [
                key(&[
                    "send-keys",
                    "-t",
                    &pane,
                    "-l",
                    "--",
                    &format!("opencode --session {id}"),
                ]),
                key(&["send-keys", "-t", &pane, "Enter"]),
            ]
        };
        let web = Some("/path/to/web");
        let (n1, n2) = (
            &resume_session_name("opencode", "ses_2b8f0c1a9ffeQx1", web),
            &resume_session_name("opencode", "ses_2b8f0c1a9ffeQx2", web),
        );
        let r = FixtureRunner::new()
            .with(
                &new(n1, "ses_2b8f0c1a9ffeQx1"),
                CommandOutput::ok(format!("{n1}\n")),
            )
            .with(
                &new(n2, "ses_2b8f0c1a9ffeQx2"),
                CommandOutput::ok(format!("{n2}\n")),
            )
            .with(&typed(n1, "ses_2b8f0c1a9ffeQx1")[0], ok())
            .with(&typed(n1, "ses_2b8f0c1a9ffeQx1")[1], ok())
            .with(&typed(n2, "ses_2b8f0c1a9ffeQx2")[0], ok())
            .with(&typed(n2, "ses_2b8f0c1a9ffeQx2")[1], ok())
            .with(&key(&["switch-client", "-t", &format!("={n1}")]), ok())
            .with(&key(&["switch-client", "-t", &format!("={n2}")]), ok());
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mux = NoPanes(Tmux::new(
            Logged(r, log.clone()),
            HostId::new("host-a"),
            Profile::Personal,
            inside(),
        ));
        let mut all = items();
        for id in ["ses_2b8f0c1a9ffeQx1", "ses_2b8f0c1a9ffeQx2"] {
            all.push(conversation(
                &format!("conversation:host-a:opencode/{id}"),
                Some("/path/to/web"),
                &["opencode", "--session", id],
                None,
            ));
        }
        let mut b = MuxBridge::new(Box::new(mux), &all, "/path/to/here");
        for id in [
            "ses_2b8f0c1a9ffeQx1",
            "ses_2b8f0c1a9ffeQx2",
            "ses_2b8f0c1a9ffeQx1",
        ] {
            assert_eq!(
                b.switch(&t(
                    &format!("conversation:host-a:opencode/{id}"),
                    "saved",
                    None,
                ))
                .expect("resume"),
                Switched::Done
            );
        }
        // Two conversations, two sessions; the first again, no third.
        let log = log.lock().map(|l| l.clone()).unwrap_or_default();
        let created: Vec<&String> = log.iter().filter(|l| l.contains("new-session")).collect();
        assert_eq!(created.len(), 2, "{log:#?}");
        assert!(
            created[0].contains(n1) && created[1].contains(n2),
            "{log:#?}"
        );
        let switched: Vec<&String> = log.iter().filter(|l| l.contains("switch-client")).collect();
        assert_eq!(switched.len(), 3, "{log:#?}");
        assert!(switched[2].ends_with(&format!("={n1}")), "{log:#?}");
    }

    /// A line is typed only when no word in it needs quoting in any shell.
    #[test]
    fn only_plain_words_are_typed_into_a_shell() {
        let v = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            super::typed(&v(&["claude", "--resume", "1f0e-ab12"])).as_deref(),
            Some("claude --resume 1f0e-ab12")
        );
        assert_eq!(
            super::typed(&v(&["pi", "--session", "/path/to/s.json", "--x=1,2@a%b+c"])).as_deref(),
            Some("pi --session /path/to/s.json --x=1,2@a%b+c")
        );
        for bad in [
            &["pi", "--session", "/path/to/my file"][..],
            &["a", "$HOME"],
            &["a", "b;c"],
            &["a", "'q'"],
            &["a", "~/x"],
            &["a", "*"],
            &["=cmd"],
            &["a", ""],
            &[],
        ] {
            assert_eq!(super::typed(&v(bad)), None, "{bad:?}");
        }
    }

    /// A resume whose words need quoting starts the agent on its own, as before:
    /// tde never quotes for a shell it does not know.
    #[test]
    fn a_resume_that_needs_quoting_starts_the_agent_directly() {
        let mut all = in_checkout(items(), "session:host-a:tmux/api", "/path/to/api");
        all.push(conversation(
            "conversation:host-a:pi/s-1",
            Some("/path/to/api"),
            &["pi", "--session", "/path/to/my session.json"],
            None,
        ));
        let open = key(&[
            "new-window",
            "-P",
            "-F",
            "#{pane_id}",
            "-c",
            "/path/to/api",
            "-e",
            PARENT,
            "-t",
            "=api:",
            "pi",
            "--session",
            "/path/to/my session.json",
        ]);
        // No `send-keys` fixture: typing would fail the test.
        let r = FixtureRunner::new()
            .with(&open, CommandOutput::ok("%6\n"))
            .with(&key(&["switch-client", "-t", "%6"]), ok());
        let tmux = Tmux::new(r, HostId::new("host-a"), Profile::Personal, inside());
        let mut b = MuxBridge::new(Box::new(tmux), &all, "/path/to/here");
        assert_eq!(
            b.switch(&t("conversation:host-a:pi/s-1", "saved", None))
                .expect("started directly"),
            Switched::Done
        );
    }
}
