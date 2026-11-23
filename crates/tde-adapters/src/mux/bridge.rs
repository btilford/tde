//! [`MuxBridge`]: the portal's [`MuxActions`] carried out by a [`Mux`] adapter.
//!
//! The portal names what to act on with a [`Target`] (contract in
//! `tde_core::actions`). Most targets are this multiplexer's own sessions, windows and
//! panes, which go to the adapter as they are. The others are resolved here, from the
//! items of the snapshot the portal opened on:
//!
//! - an agent acts through the pane that runs it;
//! - a project or saved conversation switches to the session of the same name, or a
//!   new one in its directory (decision 20).

use std::collections::{HashMap, HashSet};

use tde_core::{
    Detail, EntityKind, Item, ItemId, LinkKind, MuxActions, MuxError, MuxKey, MuxKind, Target,
};

use super::tmux::tmux_name;
use super::{Binding, KeyTable, Mux, NewSession};
use crate::AdapterError;

/// Carries out the portal's actions with one multiplexer.
pub struct MuxBridge {
    mux: Box<dyn Mux>,
    /// Agent → the pane that runs it.
    pane_of: HashMap<ItemId, ItemId>,
    /// Session → the panes in it that run an agent, in snapshot order.
    agent_panes: HashMap<ItemId, Vec<ItemId>>,
    /// The sessions by name, for "switch to the project's session".
    sessions: HashMap<String, ItemId>,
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
}

impl std::fmt::Debug for MuxBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MuxBridge")
            .field("mux", &self.mux.kind())
            .field("sessions", &self.sessions.len())
            .finish_non_exhaustive()
    }
}

impl MuxBridge {
    /// A bridge to `mux`, which reported (among others) `items`. A new session whose
    /// target has no directory starts in `cwd`.
    pub fn new(mux: Box<dyn Mux>, items: &[Item], cwd: impl Into<String>) -> Self {
        let kind = mux.kind();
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
        let mut pane_of = HashMap::new();
        let mut agent_panes: HashMap<ItemId, Vec<ItemId>> = HashMap::new();
        let mut sessions = HashMap::new();
        let mut own: HashSet<ItemId> = pinned.values().cloned().collect();
        for item in items.iter().filter(mux_item) {
            own.insert(item.id.clone());
            match item.kind() {
                EntityKind::Session => {
                    let id = pinned.get(&item.id).unwrap_or(&item.id);
                    sessions.insert(item.name.clone(), id.clone());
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
            mux,
            pane_of,
            agent_panes,
            sessions,
            own,
            cwd: cwd.into(),
            bindings: Vec::new(),
            moved: HashMap::new(),
            killed: HashSet::new(),
            pinned,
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

    /// The session already named like `name`, as tmux would keep it.
    fn session_named(&self, name: &str) -> Option<&ItemId> {
        self.sessions.get(name).or_else(|| {
            let kept = tmux_name(name);
            self.sessions
                .iter()
                .find(|(n, _)| tmux_name(n) == kept)
                .map(|(_, id)| id)
        })
    }

    /// Create a session `name` in `cwd`, remember it and switch to it.
    fn create_and_switch(&mut self, name: &str, cwd: &str) -> Result<(), MuxError> {
        let id = self
            .mux
            .create(&NewSession {
                name: name.to_owned(),
                cwd: cwd.to_owned(),
                command: None,
            })
            .map_err(error)?;
        self.own.insert(id.clone());
        self.sessions.insert(name.to_owned(), id.clone());
        // The session exists now, so a client that cannot switch still says so.
        self.mux
            .switch(&id)
            .map_err(|e| MuxError::Failed(format!("created {name}, but {e}")))
    }
}

impl MuxActions for MuxBridge {
    fn switch(&mut self, target: &Target) -> Result<(), MuxError> {
        let id = self.resolve(target)?;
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

    fn new_session(&mut self, target: &Target, name: &str) -> Result<(), MuxError> {
        let cwd = target.path.clone().unwrap_or_else(|| self.cwd.clone());
        self.create_and_switch(name, &cwd)
    }

    fn rename(&mut self, target: &Target, name: &str) -> Result<(), MuxError> {
        let old = self.resolve(target)?;
        let new = self.mux.rename(&old, name).map_err(error)?;
        if self.pinned.contains_key(&target.id) {
            // Everything about the session is keyed by its pin, which a rename
            // does not change: only the name it answers to moves.
            self.sessions.retain(|_, s| *s != old);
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
        self.sessions.retain(|_, s| *s != old);
        self.own.insert(new.clone());
        self.sessions.insert(name.to_owned(), new);
        Ok(())
    }

    fn kill(&mut self, target: &Target) -> Result<(), MuxError> {
        let id = self.resolve(target)?;
        self.mux.kill(&id).map_err(error)?;
        self.sessions.retain(|_, s| *s != id);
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
        self.mux.send(&to, text).map_err(error)
    }

    fn keys(&mut self) -> Vec<MuxKey> {
        // The `?` menu lists what a keyboard can press: root and prefix, no mouse.
        self.bindings = self
            .mux
            .bindings()
            .unwrap_or_default()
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

    fn run_key(&mut self, key: &MuxKey) -> Result<(), MuxError> {
        let binding = self
            .bindings
            .iter()
            .find(|b| b.keys == key.keys && b.command == key.action)
            .ok_or_else(|| MuxError::Unsupported(format!("{} is not bound", key.keys)))?;
        self.mux.run_binding(binding).map_err(error)
    }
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
        | AdapterError::Unsupported { .. } => MuxError::Unsupported(e.to_string()),
        _ => MuxError::Failed(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use tde_core::{Detail, HostId, Profile};

    use super::*;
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
        let pane = |cmd: &str| Detail::Pane {
            cwd: Some("/path/to/api".to_owned()),
            command: Some(cmd.to_owned()),
        };
        let session = || Detail::Session {
            mux: "tmux".to_owned(),
            attached: false,
            key: None,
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
        b.switch(&t("session:host-a:tmux/api", "api", None))
            .expect("session");
        b.switch(&t(AGENT, "api", None)).expect("agent");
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
        ];
        let r = FixtureRunner::new()
            .with(&key(&["switch-client", "-t", "=notes_daily"]), ok())
            .with(&key(&new), CommandOutput::ok("web\n"))
            .with(&key(&["switch-client", "-t", "=web"]), ok());
        let mut b = bridge(r, inside());
        // `notes.daily` is the name tmux keeps as `notes_daily`.
        b.switch(&t(
            "project:example.com/team/notes",
            "notes.daily",
            Some("/path/to/notes"),
        ))
        .expect("existing session");
        b.switch(&t(
            "project:example.com/team/web",
            "web",
            Some("/path/to/web"),
        ))
        .expect("new session");
        // The second time, the session made the first time.
        b.switch(&t(
            "project:example.com/team/web",
            "web",
            Some("/path/to/web"),
        ))
        .expect("its session");
        let err = b
            .switch(&t("conversation:host-a:claude/x", "lost", None))
            .expect_err("nowhere to start");
        assert!(matches!(err, MuxError::Unsupported(_)), "{err}");
    }

    #[test]
    fn new_session_starts_in_the_target_directory_or_the_fallback() {
        let new = |name: &str, cwd: &str| {
            key(&[
                "new-session",
                "-d",
                "-P",
                "-F",
                "#{session_name}",
                "-s",
                name,
                "-c",
                cwd,
            ])
        };
        let r = FixtureRunner::new()
            .with(&new("w1", "/path/to/api"), CommandOutput::ok("w1\n"))
            .with(&key(&["switch-client", "-t", "=w1"]), ok())
            .with(&new("w2", "/path/to/here"), CommandOutput::ok("w2\n"));
        let mut b = bridge(r.clone(), inside());
        b.new_session(
            &t("session:host-a:tmux/api", "api", Some("/path/to/api")),
            "w1",
        )
        .expect("new");
        // Outside a tmux client the session is made but cannot be shown: say so.
        let mut outside = bridge(r, Env::default());
        let err = outside
            .new_session(&t("session:host-a:tmux/api", "api", None), "w2")
            .expect_err("no client");
        assert!(err.to_string().starts_with("created w2, but"), "{err}");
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
        b.switch(&t("project:example.com/team/site", "site", None))
            .expect("renamed session");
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
        b.new_session(&t("host:host-a", "host-a", None), "notes_daily")
            .expect("a new session with the old name");
        // The same row, renamed again, typed into, switched to and killed.
        b.rename(&row, "journal").expect("second rename, same row");
        b.send(&row, "ls").expect("send");
        b.switch(&row).expect("switch");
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
        b.switch(&row).expect("by id");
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
        session_gone(b.switch(&row));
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
        b.switch(&row_x).expect("X lives on");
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
        b.switch(&row_x).expect("switch X");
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
            item(
                id,
                id,
                Detail::Pane {
                    cwd: None,
                    command: None,
                },
            )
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
                ]),
                "web\n",
            )
            .answer(&key(&["switch-client", "-t", "=web"]), "")
            .renames("web", "$5", "api")
            .answer(&key(&["kill-session", "-t", "=api"]), "")
            .answer(&key(&["kill-session", "-t", "$1"]), "");
        let tmux = Tmux::new(script, HostId::new("host-a"), Profile::Personal, inside());
        let mut b = MuxBridge::new(Box::new(tmux), &[keyed("api", "$1")], "/");
        b.new_session(&t("host:host-a", "host-a", None), "web")
            .expect("web");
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
        b.new_session(&t("host:host-a", "host-a", None), "notes_daily")
            .expect("a new session with the same name");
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
        refused(b.switch(&row));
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
}
