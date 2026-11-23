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

use tde_core::{EntityKind, Item, ItemId, LinkKind, MuxActions, MuxError, MuxKey, MuxKind, Target};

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
        let session_of = |pane: &Item| -> Option<ItemId> {
            let mut at = pane;
            for _ in 0..4 {
                if at.kind() == EntityKind::Session {
                    return Some(at.id.clone());
                }
                at = by_id.get(at.parents.first()?)?;
            }
            None
        };
        let mut pane_of = HashMap::new();
        let mut agent_panes: HashMap<ItemId, Vec<ItemId>> = HashMap::new();
        let mut sessions = HashMap::new();
        let mut own = HashSet::new();
        for item in items.iter().filter(mux_item) {
            own.insert(item.id.clone());
            match item.kind() {
                EntityKind::Session => {
                    sessions.insert(item.name.clone(), item.id.clone());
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
        }
    }

    /// The multiplexer this bridges to.
    pub fn kind(&self) -> MuxKind {
        self.mux.kind()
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
        if let Some(pane) = self.pane_of.get(&target.id) {
            return self.mux.switch(pane).map_err(error);
        }
        if self.own.contains(&target.id) || is_of(&target.id, self.kind()) {
            return self.mux.switch(&target.id).map_err(error);
        }
        // A project or saved conversation: its session, made if need be.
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
        let id = self.mux.rename(&target.id, name).map_err(error)?;
        self.sessions.retain(|_, s| *s != target.id);
        self.own.insert(id.clone());
        self.sessions.insert(name.to_owned(), id);
        Ok(())
    }

    fn kill(&mut self, target: &Target) -> Result<(), MuxError> {
        self.mux.kill(&target.id).map_err(error)?;
        self.sessions.retain(|_, s| *s != target.id);
        Ok(())
    }

    fn send(&mut self, target: &Target, text: &str) -> Result<(), MuxError> {
        // An agent row is typed into its pane, a session row into its lead agent's
        // pane, or the session's active pane when it runs no agent.
        let to = self
            .pane_of
            .get(&target.id)
            .or_else(|| self.agent_panes.get(&target.id).and_then(|p| p.first()))
            .unwrap_or(&target.id)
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

/// A session name as tmux keeps it: tmux rewrites `.` and `:` to `_`.
fn tmux_name(name: &str) -> String {
    name.replace(['.', ':'], "_")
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
}
