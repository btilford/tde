//! Multiplexer adapters: Rex, tmux and zellij (decisions 2, 12, 27, 28).
//!
//! A context has exactly one multiplexer ([`detect`]); tde never merges two into one
//! context. Each adapter reports that multiplexer's sessions, windows and panes as
//! items, and acts on them through [`Mux`], the surface the portal's keys call.
//!
//! Ids name their multiplexer, `<kind>:<host>:<mux>/<key>`, so a tmux pane and a Rex
//! block can never collide, and an adapter refuses an id that is not its own
//! ([`AdapterError::Foreign`]).

pub mod rex;
pub mod tmux;
pub mod zellij;

use tde_core::{EntityKind, HostId, ItemId, MuxKind, Profile};

use crate::{Adapter, AdapterError, Runner};

pub use rex::Rex;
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
    /// `$ZELLIJ`: set inside zellij.
    pub zellij: Option<String>,
    /// `$ZELLIJ_SESSION_NAME`: the zellij session.
    pub zellij_session: Option<String>,
    /// `$ZELLIJ_PANE_ID`: the zellij terminal pane number.
    pub zellij_pane: Option<String>,
}

impl Env {
    /// The variables of this process. Empty values count as unset.
    pub fn from_process() -> Self {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    /// The variables as `lookup` reports them. Empty values count as unset.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let get = |k: &str| lookup(k).filter(|v| !v.is_empty());
        Self {
            tmux: get("TMUX"),
            tmux_pane: get("TMUX_PANE"),
            rex_session: get("REX_SESSION"),
            rex_block: get("REX_BLOCK"),
            zellij: get("ZELLIJ"),
            zellij_session: get("ZELLIJ_SESSION_NAME"),
            zellij_pane: get("ZELLIJ_PANE_ID"),
        }
    }
}

/// The multiplexer of this context (decision 12). `$TMUX` means tmux, also tmux
/// inside Rex or zellij: the innermost wins, and tmux is the one that sets a variable
/// only its own panes inherit. Then zellij, for zellij started inside Rex. Then
/// `$REX_SESSION` means Rex. Otherwise `default`, the config's `default_mux`.
pub fn detect(env: &Env, default: MuxKind) -> MuxKind {
    if env.tmux.is_some() {
        MuxKind::Tmux
    } else if env.zellij.is_some() || env.zellij_session.is_some() {
        MuxKind::Zellij
    } else if env.rex_session.is_some() {
        MuxKind::Rex
    } else {
        default
    }
}

/// A session to create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSession {
    /// Its name.
    pub name: String,
    /// The working directory of its first pane.
    pub cwd: String,
    /// A shell command to start in it instead of a shell, for example an agent.
    pub command: Option<String>,
}

/// What the portal does with a multiplexer. Every target is an item id this adapter
/// reported; an id of another multiplexer or host is refused, never guessed at.
pub trait Mux: Adapter {
    /// Which multiplexer this is.
    fn kind(&self) -> MuxKind;

    /// The session tde runs in, from `$TMUX_PANE`, `$REX_SESSION` or
    /// `$ZELLIJ_SESSION_NAME`. `None` outside this multiplexer.
    fn current(&self) -> Result<Option<ItemId>, AdapterError>;

    /// Bring the client to a session, window or pane.
    fn switch(&self, target: &ItemId) -> Result<(), AdapterError>;

    /// Create a session, detached, and return its id. Switch to it with
    /// [`Mux::switch`].
    fn create(&self, new: &NewSession) -> Result<ItemId, AdapterError>;

    /// Rename a session and return its new id.
    fn rename(&self, session: &ItemId, name: &str) -> Result<ItemId, AdapterError>;

    /// Kill a session.
    fn kill(&self, session: &ItemId) -> Result<(), AdapterError>;
}

/// The adapter for `kind` on the local host, boxed so a caller holds whichever
/// [`detect`] chose.
pub fn local<R: Runner + 'static>(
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

    fn env(vars: &[(&str, &str)]) -> Env {
        Env::from_lookup(|k| {
            vars.iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| (*v).to_owned())
        })
    }

    #[test]
    fn tmux_wins_even_inside_rex_or_zellij() {
        let e = env(&[
            ("TMUX", "/tmp/tmux-1/default,1,0"),
            ("REX_SESSION", "s1"),
            ("ZELLIJ", "0"),
        ]);
        assert_eq!(detect(&e, MuxKind::Rex), MuxKind::Tmux);
    }

    #[test]
    fn rex_session_without_tmux_is_rex() {
        let e = env(&[("REX_SESSION", "s1"), ("REX_BLOCK", "b1")]);
        assert_eq!(detect(&e, MuxKind::Tmux), MuxKind::Rex);
    }

    #[test]
    fn zellij_inside_rex_is_zellij() {
        let e = env(&[("REX_SESSION", "s1"), ("ZELLIJ", "0")]);
        assert_eq!(detect(&e, MuxKind::Tmux), MuxKind::Zellij);
    }

    #[test]
    fn neither_is_the_configured_default() {
        for k in MuxKind::ALL {
            assert_eq!(detect(&Env::default(), k), k);
        }
    }

    #[test]
    fn empty_variables_count_as_unset() {
        let e = env(&[("TMUX", ""), ("REX_SESSION", "s1")]);
        assert_eq!(e.tmux, None);
        assert_eq!(detect(&e, MuxKind::Tmux), MuxKind::Rex);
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
