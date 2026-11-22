//! Rex, through the `rex` CLI (`rex ls`, `rex window ls`, `rex block ls`, all with
//! `--json`, and `rex -S <host> do session.select` to switch, decision 28).
//!
//! Rex ids are opaque and stable across renames, so items are keyed by them:
//! `session:<host>:rex/<session>`, `window:<host>:rex/<session>/<window>` and
//! `pane:<host>:rex/<session>/<block>`. The session is part of a window or block key
//! so a switch can select the session first, then focus inside it.
//!
//! The JSON is read field by field with a few accepted spellings per field (`label`
//! or `name`, `session` or `session_id`, ...) rather than through a fixed struct, so
//! a field Rex adds or renames costs a column, not the whole listing.

use std::collections::HashMap;

use serde_json::Value;
use tde_core::{Detail, EntityKind, HostId, Item, ItemId, MuxKind, Profile};

use super::{Env, Ids, Mux, NewSession, json_bool, json_list, json_str, json_u64};
use crate::{Adapter, AdapterError, Runner};

const ID: &[&str] = &["id", "ID"];
const LABEL: &[&str] = &["label", "name", "title"];
const SESSION: &[&str] = &["session", "session_id", "sessionId"];
const WINDOW: &[&str] = &["window", "window_id", "windowId"];
const CWD: &[&str] = &["cwd", "pwd", "working_directory", "workingDirectory"];
const COMMAND: &[&str] = &["command", "program", "process"];

/// Rex on one host: this machine's server, or another one by its `rex hosts` label
/// ([`Rex::on_server`]).
#[derive(Debug)]
pub struct Rex<R> {
    runner: R,
    ids: Ids,
    profile: Profile,
    env: Env,
    server: Option<String>,
}

impl<R: Runner> Rex<R> {
    /// The local Rex server, reported as `host` under `profile`.
    pub fn new(runner: R, host: HostId, profile: Profile, env: Env) -> Self {
        Self {
            runner,
            ids: Ids::new(host, MuxKind::Rex),
            profile,
            env,
            server: None,
        }
    }

    /// Talk to the server of `label` (`rex -S <label>`). The host id given to
    /// [`Rex::new`] should be that label; a remote server has no current session.
    #[must_use]
    pub fn on_server(mut self, label: impl Into<String>) -> Self {
        self.server = Some(label.into());
        self.env = Env::default();
        self
    }

    /// The labels of the hosts `rex hosts` lists.
    pub fn hosts(&self) -> Result<Vec<String>, AdapterError> {
        let out = self.runner.stdout("rex", &["hosts", "--json"])?;
        Ok(json_list(&out, &["hosts"], &self.ids)?
            .iter()
            .filter_map(|h| json_str(h, LABEL))
            .collect())
    }

    fn rex(&self, args: &[&str]) -> Result<String, AdapterError> {
        let mut full: Vec<&str> = Vec::with_capacity(args.len() + 2);
        if let Some(s) = &self.server {
            full.extend(["-S", s.as_str()]);
        }
        full.extend_from_slice(args);
        self.runner.stdout("rex", &full)
    }

    fn list(&self, args: &[&str], wrapper: &str) -> Result<Vec<Value>, AdapterError> {
        json_list(&self.rex(args)?, &[wrapper], &self.ids)
    }

    fn item(&self, kind: EntityKind, key: &str, name: &str, detail: Detail) -> Item {
        Item::new(
            self.ids.id(kind, key),
            name,
            self.ids.host().clone(),
            self.profile,
            detail,
        )
    }

    fn select(&self, session: &str) -> Result<(), AdapterError> {
        self.rex(&["do", "session.select", &format!("session={session}")])
            .map(drop)
    }
}

impl<R: Runner> Adapter for Rex<R> {
    fn name(&self) -> &str {
        MuxKind::Rex.name()
    }

    fn snapshot(&self) -> Result<Vec<Item>, AdapterError> {
        let sessions = self.list(&["ls", "--json", "--short=false"], "sessions")?;

        let mut items = Vec::new();
        for s in &sessions {
            let id =
                json_str(s, ID).ok_or_else(|| self.ids.parse_error("session without an id"))?;
            let attached = json_bool(s, &["attached", "focused"])
                .or_else(|| match s.get("clients") {
                    Some(Value::Array(c)) => Some(!c.is_empty()),
                    Some(Value::Number(n)) => Some(n.as_u64().is_some_and(|n| n > 0)),
                    _ => None,
                })
                .unwrap_or(false);
            let name = json_str(s, LABEL).unwrap_or_else(|| id.clone());
            items.push(self.item(
                EntityKind::Session,
                &id,
                &name,
                Detail::Session {
                    mux: MuxKind::Rex.name().to_owned(),
                    attached,
                },
            ));
        }

        let windows = self.list(
            &["window", "ls", "-A", "--json", "--short=false"],
            "windows",
        )?;
        // Window id -> its session, for blocks that name only their window.
        let mut window_session: HashMap<String, String> = HashMap::new();
        for (n, w) in windows.iter().enumerate() {
            let (Some(id), Some(session)) = (json_str(w, ID), json_str(w, SESSION)) else {
                return Err(self.ids.parse_error("window without an id or session"));
            };
            let index = json_u64(w, &["index", "position"])
                .and_then(|i| u32::try_from(i).ok())
                .unwrap_or_else(|| u32::try_from(n).unwrap_or(u32::MAX));
            let name = json_str(w, LABEL).unwrap_or_else(|| id.clone());
            items.push(
                self.item(
                    EntityKind::Window,
                    &format!("{session}/{id}"),
                    &name,
                    Detail::Window { index },
                )
                .child_of(&self.ids.id(EntityKind::Session, &session)),
            );
            window_session.insert(id, session);
        }

        let blocks = self.list(&["block", "ls", "-A", "--json", "--short=false"], "blocks")?;
        for b in &blocks {
            let id = json_str(b, ID).ok_or_else(|| self.ids.parse_error("block without an id"))?;
            let window = json_str(b, WINDOW);
            let Some(session) = json_str(b, SESSION)
                .or_else(|| window.as_ref().and_then(|w| window_session.get(w).cloned()))
            else {
                return Err(self.ids.parse_error(format!("block {id} names no session")));
            };
            let parent = match &window {
                Some(w) if window_session.contains_key(w) => {
                    self.ids.id(EntityKind::Window, &format!("{session}/{w}"))
                }
                _ => self.ids.id(EntityKind::Session, &session),
            };
            let name = json_str(b, LABEL).unwrap_or_else(|| id.clone());
            items.push(
                self.item(
                    EntityKind::Pane,
                    &format!("{session}/{id}"),
                    &name,
                    Detail::Pane {
                        cwd: json_str(b, CWD),
                        command: json_str(b, COMMAND),
                    },
                )
                .child_of(&parent),
            );
        }
        Ok(items)
    }
}

impl<R: Runner> Mux for Rex<R> {
    fn kind(&self) -> MuxKind {
        MuxKind::Rex
    }

    fn current(&self) -> Result<Option<ItemId>, AdapterError> {
        Ok(self
            .env
            .rex_session
            .as_deref()
            .map(|s| self.ids.id(EntityKind::Session, s)))
    }

    fn switch(&self, target: &ItemId) -> Result<(), AdapterError> {
        match self.ids.parse(target)? {
            (EntityKind::Session, session) => self.select(session),
            (kind, key) => {
                let (session, inner) = key
                    .split_once('/')
                    .ok_or_else(|| self.ids.foreign(target))?;
                self.select(session)?;
                let noun = if kind == EntityKind::Window {
                    "window"
                } else {
                    "block"
                };
                self.rex(&[noun, "focus", inner]).map(drop)
            }
        }
    }

    fn create(&self, new: &NewSession) -> Result<ItemId, AdapterError> {
        let mut args = vec!["new", &new.name, "--cwd", &new.cwd, "--json"];
        if let Some(cmd) = &new.command {
            args.extend(["--", "sh", "-c", cmd]);
        }
        let out = self.rex(&args)?;
        let v: Value = serde_json::from_str(&out)
            .map_err(|e| self.ids.parse_error(format!("bad JSON from rex new: {e}")))?;
        let id = json_str(&v, ID)
            .or_else(|| v.get("session").and_then(|s| json_str(s, ID)))
            .ok_or_else(|| self.ids.parse_error("rex new printed no session id"))?;
        Ok(self.ids.id(EntityKind::Session, &id))
    }

    fn rename(&self, session: &ItemId, name: &str) -> Result<ItemId, AdapterError> {
        let id = self.ids.session(session)?;
        self.rex(&["session", "rename", id, name])?;
        // Keyed by Rex's id, which a rename keeps.
        Ok(session.clone())
    }

    fn kill(&self, session: &ItemId) -> Result<(), AdapterError> {
        let id = self.ids.session(session)?;
        self.rex(&["kill", id]).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use tde_core::Graph;

    use super::*;
    use crate::{CommandOutput, FixtureRunner};

    const SESSIONS: &str = r#"[
      {"id": "s-1111", "label": "api", "clients": [{"id": "c-1"}]},
      {"id": "s-2222", "label": "notes", "clients": []}
    ]"#;
    const WINDOWS: &str = r#"[
      {"id": "w-1", "session": "s-1111", "label": "edit", "index": 0},
      {"id": "w-2", "session": "s-1111", "label": "run", "index": 1},
      {"id": "w-3", "session_id": "s-2222", "label": "main"}
    ]"#;
    const BLOCKS: &str = r#"{"blocks": [
      {"id": "b-1", "session": "s-1111", "window": "w-1", "label": "nvim", "cwd": "/path/to/api", "command": "nvim"},
      {"id": "b-2", "window": "w-2", "title": "claude", "pwd": "/path/to/api"},
      {"id": "b-3", "session": "s-2222", "window": "w-3"}
    ]}"#;

    fn listing(prefix: &str) -> FixtureRunner {
        FixtureRunner::new()
            .with(
                &format!("rex {prefix}ls --json --short=false"),
                CommandOutput::ok(SESSIONS),
            )
            .with(
                &format!("rex {prefix}window ls -A --json --short=false"),
                CommandOutput::ok(WINDOWS),
            )
            .with(
                &format!("rex {prefix}block ls -A --json --short=false"),
                CommandOutput::ok(BLOCKS),
            )
    }

    fn rex(r: FixtureRunner, env: Env) -> Rex<FixtureRunner> {
        Rex::new(r, HostId::new("host-a"), Profile::Personal, env)
    }

    #[test]
    fn lists_sessions_windows_and_blocks_with_their_cwd() {
        let items = rex(listing(""), Env::default())
            .snapshot()
            .expect("snapshot");
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "session:host-a:rex/s-1111",
                "session:host-a:rex/s-2222",
                "window:host-a:rex/s-1111/w-1",
                "window:host-a:rex/s-1111/w-2",
                "window:host-a:rex/s-2222/w-3",
                "pane:host-a:rex/s-1111/b-1",
                "pane:host-a:rex/s-1111/b-2",
                "pane:host-a:rex/s-2222/b-3",
            ]
        );
        assert_eq!(items[0].name, "api");
        assert_eq!(
            items[0].detail,
            Detail::Session {
                mux: "rex".to_owned(),
                attached: true
            }
        );
        assert_eq!(
            items[1].detail,
            Detail::Session {
                mux: "rex".to_owned(),
                attached: false
            }
        );
        assert_eq!(
            items[4].detail,
            Detail::Window { index: 2 },
            "falls back to its position"
        );
        // b-2 names only its window; its session comes from the window.
        assert_eq!(
            items[6].parents,
            [ItemId::new("window:host-a:rex/s-1111/w-2")]
        );
        assert_eq!(
            items[6].detail,
            Detail::Pane {
                cwd: Some("/path/to/api".to_owned()),
                command: None
            }
        );
        assert_eq!(items[7].name, "b-3");
        Graph::build(items).expect("a valid graph");
    }

    #[test]
    fn current_session_is_rex_session() {
        let env = Env {
            rex_session: Some("s-2222".to_owned()),
            rex_block: Some("b-3".to_owned()),
            ..Env::default()
        };
        let cur = rex(FixtureRunner::new(), env).current().expect("current");
        assert_eq!(cur, Some(ItemId::new("session:host-a:rex/s-2222")));
    }

    #[test]
    fn a_remote_server_is_reached_with_dash_s_and_has_no_current_session() {
        let env = Env {
            rex_session: Some("s-local".to_owned()),
            ..Env::default()
        };
        let r = listing("-S host-b ").with(
            "rex -S host-b do session.select session=s-1111",
            CommandOutput::ok(""),
        );
        let remote = Rex::new(r, HostId::new("host-b"), Profile::Personal, env).on_server("host-b");
        assert_eq!(remote.current().expect("current"), None);
        let items = remote.snapshot().expect("snapshot");
        assert!(items.iter().all(|i| i.host.as_str() == "host-b"));
        remote
            .switch(&ItemId::new("session:host-b:rex/s-1111"))
            .expect("switch");
    }

    #[test]
    fn switching_to_a_block_selects_its_session_then_focuses_it() {
        let r = FixtureRunner::new()
            .with(
                "rex do session.select session=s-1111",
                CommandOutput::ok(""),
            )
            .with("rex block focus b-2", CommandOutput::ok(""))
            .with("rex window focus w-2", CommandOutput::ok(""));
        let x = rex(r, Env::default());
        x.switch(&ItemId::new("pane:host-a:rex/s-1111/b-2"))
            .expect("block");
        x.switch(&ItemId::new("window:host-a:rex/s-1111/w-2"))
            .expect("window");
    }

    #[test]
    fn create_rename_and_kill() {
        let r = FixtureRunner::new()
            .with(
                "rex new web --cwd /path/to/web --json -- sh -c claude --resume",
                CommandOutput::ok(r#"{"id": "s-3333", "label": "web"}"#),
            )
            .with("rex session rename s-3333 site", CommandOutput::ok(""))
            .with("rex kill s-3333", CommandOutput::ok(""));
        let x = rex(r, Env::default());
        let id = x
            .create(&NewSession {
                name: "web".to_owned(),
                cwd: "/path/to/web".to_owned(),
                command: Some("claude --resume".to_owned()),
            })
            .expect("create");
        assert_eq!(id.as_str(), "session:host-a:rex/s-3333");
        assert_eq!(
            x.rename(&id, "site").expect("rename"),
            id,
            "ids survive a rename"
        );
        x.kill(&id).expect("kill");
    }

    #[test]
    fn never_acts_on_another_multiplexer() {
        let x = rex(FixtureRunner::new(), Env::default());
        let err = x
            .kill(&ItemId::new("session:host-a:tmux/s-1111"))
            .expect_err("foreign");
        assert!(matches!(err, AdapterError::Foreign { .. }), "{err}");
    }

    #[test]
    fn hosts_lists_labels() {
        let r = FixtureRunner::new().with(
            "rex hosts --json",
            CommandOutput::ok(r#"[{"label": "host-b"}, {"name": "host-c"}, {}]"#),
        );
        let hosts = rex(r, Env::default()).hosts().expect("hosts");
        assert_eq!(hosts, ["host-b", "host-c"]);
    }

    #[test]
    fn a_session_without_an_id_is_a_parse_error() {
        let r = FixtureRunner::new().with(
            "rex ls --json --short=false",
            CommandOutput::ok(r#"[{"label": "x"}]"#),
        );
        let err = rex(r, Env::default()).snapshot().expect_err("bad");
        assert!(matches!(err, AdapterError::Parse { .. }), "{err}");
    }
}
