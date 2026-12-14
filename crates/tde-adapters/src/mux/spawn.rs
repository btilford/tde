//! `TDE_SPAWN_PARENT` for what the adapters create, and the [`Spawn`] row of a
//! child they made ([`tde_core::spawn`]).
//!
//! The parent's session and pane come from this process's own variables
//! ([`Env`]); the agent running in that pane comes from the status log, which this
//! crate cannot read, so the binary registers how to find it
//! ([`set_agent_of_pane`]). Without one, the variable names no agent.

use std::sync::OnceLock;

use tde_core::spawn::{NodeKind, Spawn, SpawnParent};
use tde_core::{ItemId, MuxKind};

use super::{Env, Mux};

/// Finds the agent session running in a pane: the multiplexer and the pane's id
/// as it names it (`%7`, a Rex block id, a zellij pane number).
pub type AgentOfPane = fn(MuxKind, &str) -> Option<String>;

static AGENT_OF_PANE: OnceLock<AgentOfPane> = OnceLock::new();

/// Register how [`Env::spawn_parent`] finds the agent in this process's pane. Set
/// once by the binary; a second call changes nothing.
pub fn set_agent_of_pane(f: AgentOfPane) {
    let _ = AGENT_OF_PANE.set(f);
}

impl Env {
    /// The multiplexer this process runs in and its session and pane there, as
    /// that multiplexer names them; the innermost wins, as in [`super::detect`].
    fn own_place(&self) -> Option<(MuxKind, Option<String>, Option<String>)> {
        if self.tmux.is_some() || self.tmux_pane.is_some() {
            let session = self
                .tmux
                .as_deref()
                .and_then(|t| t.rsplit(',').next())
                .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                .map(|n| format!("${n}"));
            return Some((MuxKind::Tmux, session, self.tmux_pane.clone()));
        }
        if self.zellij.is_some() || self.zellij_session.is_some() {
            return Some((
                MuxKind::Zellij,
                self.zellij_session.clone(),
                self.zellij_pane.clone(),
            ));
        }
        if self.rex_session.is_some() || self.rex_block.is_some() {
            return Some((
                MuxKind::Rex,
                self.rex_session.clone(),
                self.rex_block.clone(),
            ));
        }
        None
    }

    /// What a session or pane created from this process is spawned from: this
    /// process's session and pane and the agent running there. Empty outside any
    /// multiplexer.
    pub fn spawn_parent(&self) -> SpawnParent {
        let Some((kind, session, pane)) = self.own_place() else {
            return SpawnParent::default();
        };
        let agent = pane
            .as_deref()
            .and_then(|p| AGENT_OF_PANE.get().and_then(|f| f(kind, p)));
        // A zellij session's id is its name; tmux's and Rex's names are the
        // adapter's to look up ([`crate::mux::Mux::spawn_parent`]).
        let name = (kind == MuxKind::Zellij).then(|| session.clone()).flatten();
        SpawnParent {
            session,
            pane,
            agent,
            name,
        }
    }

    /// The pid of the tmux server `$TMUX` names ([`tmux_var_pid`]).
    pub fn tmux_server_pid(&self) -> Option<u32> {
        tmux_var_pid(self.tmux.as_deref()?)
    }
}

/// The server pid in a `$TMUX` value, `socket,pid,session`: the field before the
/// last, counted from the end, since the socket path may itself contain commas.
pub fn tmux_var_pid(tmux: &str) -> Option<u32> {
    tmux.rsplit(',').nth(1)?.parse().ok()
}

/// The row of a child `mux` just created: a session or pane id it returned. `None`
/// for any other id. The parent is [`Mux::spawn_parent`].
pub fn spawn_record(mux: &dyn Mux, child: &ItemId, now: i64) -> Option<Spawn> {
    let (kind, rest) = child.as_str().split_once(':')?;
    let kind = match kind {
        "session" => NodeKind::Session,
        "pane" => NodeKind::Pane,
        _ => return None,
    };
    let (host, key) = rest.split_once(':')?;
    let key = key.strip_prefix(&format!("{}/", mux.kind().name()))?;
    let child_id = match kind {
        NodeKind::Session => mux.session_key(child).unwrap_or_else(|| key.to_owned()),
        // A Rex pane id is `<session>/<block>`: the block is what names it.
        _ => key.rsplit('/').next().unwrap_or(key).to_owned(),
    };
    Some(Spawn {
        host: host.to_owned(),
        mux: mux.kind().name().to_owned(),
        server_pid: mux.server_pid(),
        child: kind,
        child_id,
        parent: mux.spawn_parent(),
        created_at: now,
        inferred: false,
    })
}

/// `TDE_SPAWN_PARENT=<json>` for a child of `env`'s process, or `None` when it
/// names nothing.
pub(crate) fn assignment(env: &Env) -> Option<String> {
    let p = env.spawn_parent();
    (!p.is_empty()).then(|| format!("{}={}", tde_core::spawn::SPAWN_PARENT_ENV, p.to_json()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parent_is_this_process_s_place_innermost_first() {
        let tmux = Env {
            tmux: Some("/path/to/socket,4242,3".to_owned()),
            tmux_pane: Some("%7".to_owned()),
            rex_block: Some("block:1".to_owned()),
            ..Env::default()
        };
        let p = tmux.spawn_parent();
        assert_eq!(p.session.as_deref(), Some("$3"));
        assert_eq!(p.pane.as_deref(), Some("%7"));
        assert_eq!(tmux.tmux_server_pid(), Some(4242));
        let rex = Env {
            rex_session: Some("session:01".to_owned()),
            rex_block: Some("block:1".to_owned()),
            ..Env::default()
        };
        assert_eq!(
            rex.spawn_parent(),
            SpawnParent {
                session: Some("session:01".to_owned()),
                pane: Some("block:1".to_owned()),
                agent: None,
                name: None,
            }
        );
        assert!(Env::default().spawn_parent().is_empty());
        assert_eq!(assignment(&Env::default()), None);
        assert_eq!(
            assignment(&tmux).as_deref(),
            Some(r#"TDE_SPAWN_PARENT={"session":"$3","pane":"%7"}"#)
        );
    }

    #[test]
    fn the_tmux_pid_is_read_from_the_end_so_a_comma_in_the_socket_is_fine() {
        assert_eq!(tmux_var_pid("/path/to/socket,4242,3"), Some(4242));
        assert_eq!(tmux_var_pid("/path/to/a,b/socket,4242,3"), Some(4242));
        assert_eq!(tmux_var_pid("/path/to/socket"), None);
        assert_eq!(tmux_var_pid(""), None);
        let env = Env {
            tmux: Some("/path/to/a,b/socket,4242,3".to_owned()),
            ..Env::default()
        };
        assert_eq!(env.tmux_server_pid(), Some(4242));
    }

    /// A name with quotes, backslashes, braces or a newline (a zellij session can
    /// be called anything) survives the variable intact and never breaks it.
    #[test]
    fn hostile_values_round_trip_through_the_variable() {
        let hostile = "a \"b\" \\ } {\nc=d";
        let env = Env {
            zellij: Some("0".to_owned()),
            zellij_session: Some(hostile.to_owned()),
            zellij_pane: Some("7".to_owned()),
            ..Env::default()
        };
        let line = assignment(&env).expect("set");
        let value = line
            .strip_prefix(&format!("{}=", tde_core::spawn::SPAWN_PARENT_ENV))
            .expect("the variable");
        assert!(!value.contains('\n'), "one line: {value}");
        let back = SpawnParent::parse(value).expect("parses");
        assert_eq!(back.session.as_deref(), Some(hostile));
        assert_eq!(back.pane.as_deref(), Some("7"));
        assert_eq!(SpawnParent::parse(&back.to_json()), Some(back));
    }
}
