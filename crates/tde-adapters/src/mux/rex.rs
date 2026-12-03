//! Rex, through the `rex` CLI (decision 28).
//!
//! - `rex ls --json` lists sessions (`{"sessions": [{"session_id", "label"}]}`).
//! - `rex window ls -s <session> --json` gives one session's windows, each with its
//!   layers and their blocks.
//! - `rex block call -b <block> process` gives a terminal block's foreground process
//!   and its cwd.
//! - `rex -S <host> do session.select` switches; `rex new`, `rex session rename` and
//!   `rex kill` create, rename and kill.
//!
//! Rex ids (`session:<uuid>`, `window:<uuid>`, `block:<uuid>`) are stable across
//! renames, so items are keyed by them: `session:<host>:rex/<session>`,
//! `window:<host>:rex/<session>/<window>` and `pane:<host>:rex/<session>/<block>`.
//! `$REX_SESSION` holds the same full session id. The session is part of a window or
//! block key so a switch can select the session first, then focus inside it.

use serde_json::Value;
use tde_core::{Detail, EntityKind, HostId, Item, ItemId, MuxKind, Profile, Switched};

use super::{
    Binding, Env, Float, Ids, KeyTable, Mux, NewSession, Screen, Warnings, check_name, json_list,
    json_str, place,
};
use crate::{Adapter, AdapterError, Runner};

/// The block type whose blocks are terminals, with a `process` method.
const TERMINAL: &str = "com.superlogical.terminal";

/// A terminal block's foreground cwd and program, either may be unknown.
type Process = (Option<String>, Option<String>);

/// How many `rex block call` processes run at once.
const PARALLEL: usize = 8;

/// The session `block` is in, from `rex block inspect`: how tde finds its session in
/// a terminal where Rex set `$REX_BLOCK` and no `$REX_SESSION`. Never starts a
/// server; `None` when rex cannot say.
pub fn session_of_block(runner: &impl Runner, block: &str) -> Option<String> {
    let out = runner
        .stdout(
            "rex",
            &["--autostart=false", "block", "inspect", block, "--json"],
        )
        .ok()?;
    let v: Value = serde_json::from_str(&out).ok()?;
    json_str(&v, &["session_id"]).filter(|s| s.starts_with("session:"))
}

/// Whether a block's program, as Rex's `process` names it, is tde: `tde`, or
/// whatever this binary's file is called.
fn runs_tde(command: &str) -> bool {
    static OWN: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let own = OWN.get_or_init(|| {
        let exe = std::env::current_exe().ok()?;
        Some(exe.file_name()?.to_string_lossy().into_owned())
    });
    command == "tde" || own.as_deref() == Some(command)
}

/// Rex on one host: this machine's server, or another one by its `rex hosts` label
/// or address ([`Rex::on_server`]).
#[derive(Debug)]
pub struct Rex<R> {
    runner: R,
    ids: Ids,
    profile: Profile,
    env: Env,
    server: Option<String>,
    warnings: Warnings,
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
            warnings: Warnings::default(),
        }
    }

    /// Talk to `server` (`rex -S <server>`): a host label from `rex hosts`, or an
    /// address. The host id given to [`Rex::new`] should name that host. tde does not
    /// run inside a server it reaches this way, so it has no current session there.
    #[must_use]
    pub fn on_server(mut self, server: impl Into<String>) -> Self {
        self.server = Some(server.into());
        self.env = Env::default();
        self
    }

    /// The labels of the hosts `rex hosts` lists.
    pub fn hosts(&self) -> Result<Vec<String>, AdapterError> {
        let out = self.runner.stdout("rex", &["hosts", "--json"])?;
        Ok(json_list(&out, &["hosts"], &self.ids)?
            .iter()
            .filter_map(|h| json_str(h, &["label", "name"]))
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

    fn json(&self, args: &[&str]) -> Result<Value, AdapterError> {
        let out = self.rex(args)?;
        serde_json::from_str(&out).map_err(|e| {
            self.ids
                .parse_error(format!("bad JSON from rex {}: {e}", args.join(" ")))
        })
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

    /// One session's windows and their blocks, appended to `items`. Each terminal
    /// block's index in `items` goes to `terminals`, for [`Rex::fill_processes`].
    fn windows(
        &self,
        session: &str,
        items: &mut Vec<Item>,
        terminals: &mut Vec<(usize, String)>,
    ) -> Result<(), AdapterError> {
        let v = self.json(&["window", "ls", "-s", session, "--json", "--short=false"])?;
        let windows = v.get("windows").and_then(Value::as_array);
        for (index, w) in windows.into_iter().flatten().enumerate() {
            let id = json_str(w, &["window_id"])
                .ok_or_else(|| self.ids.parse_error("window without a window_id"))?;
            let key = format!("{session}/{id}");
            let name = json_str(w, &["label"]).unwrap_or_else(|| id.clone());
            items.push(
                self.item(
                    EntityKind::Window,
                    &key,
                    &name,
                    Detail::Window {
                        index: u32::try_from(index).unwrap_or(u32::MAX),
                    },
                )
                .child_of(&self.ids.id(EntityKind::Session, session)),
            );
            let window_id = self.ids.id(EntityKind::Window, &key);
            let layers = w.get("layers").and_then(Value::as_array);
            let blocks = layers
                .into_iter()
                .flatten()
                .filter_map(|l| l.get("blocks").and_then(Value::as_array))
                .flatten();
            for b in blocks {
                let id = json_str(b, &["block_id"])
                    .ok_or_else(|| self.ids.parse_error("block without a block_id"))?;
                if json_str(b, &["creator_name"]).as_deref() == Some(TERMINAL) {
                    terminals.push((items.len(), id.clone()));
                }
                let name = json_str(b, &["label"]).unwrap_or_else(|| id.clone());
                items.push(
                    self.item(
                        EntityKind::Pane,
                        &format!("{session}/{id}"),
                        &name,
                        Detail::Pane {
                            cwd: None,
                            command: None,
                            // A block tde opened carries its marks in its label.
                            chrome: tde_core::marks::rex_chrome(&name),
                            title: None,
                            idle: false,
                        },
                    )
                    .child_of(&window_id),
                );
            }
        }
        Ok(())
    }

    /// Fill in each terminal block's cwd and program. One `rex block call` per block,
    /// run [`PARALLEL`] at a time, so a portal over many blocks opens in a few round
    /// trips rather than one per block.
    fn fill_processes(&self, items: &mut [Item], terminals: &[(usize, String)])
    where
        R: Sync,
    {
        for chunk in terminals.chunks(PARALLEL) {
            let found: Vec<(usize, Process)> = std::thread::scope(|s| {
                let handles: Vec<_> = chunk
                    .iter()
                    .map(|(i, block)| s.spawn(move || (*i, self.process(block))))
                    .collect();
                handles.into_iter().filter_map(|h| h.join().ok()).collect()
            });
            for (i, (cwd, command)) in found {
                if let Some(item) = items.get_mut(i) {
                    // A label outlives the tde that set it: a block whose program
                    // is now something else is the user's again.
                    let chrome = match &item.detail {
                        Detail::Pane { chrome, .. } => chrome.clone(),
                        _ => None,
                    }
                    .filter(|_| command.as_deref().is_none_or(runs_tde));
                    item.detail = Detail::Pane {
                        cwd,
                        command,
                        chrome,
                        title: None,
                        idle: false,
                    };
                }
            }
        }
    }

    /// A terminal block's foreground cwd and program. A block that cannot say (it
    /// just exited, or its program is gone) is still listed, without them.
    fn process(&self, block: &str) -> Process {
        let Ok(v) = self.json(&["block", "call", "-b", block, "process"]) else {
            return (None, None);
        };
        let p = v
            .get("foreground")
            .filter(|p| p.is_object())
            .or_else(|| v.get("child"));
        p.map_or((None, None), |p| {
            (json_str(p, &["cwd"]), json_str(p, &["name"]))
        })
    }

    /// The app client a client action goes to: `$REX_CLIENT` when the user named
    /// one, else the client that owns the block tde runs in (the app showing it).
    /// With two apps connected (an old one left running after an update) Rex will
    /// not guess, and `session.select` without a client fails. `None` on a remote
    /// server, outside a block, or when Rex cannot say: then Rex picks, as before.
    fn app_client(&self) -> Option<String> {
        if self.server.is_some() {
            return None;
        }
        if let Some(c) = &self.env.rex_client {
            return Some(c.clone());
        }
        let block = self.env.rex_block.as_deref()?;
        let size = self.json(&["block", "call", "-b", block, "size"]).ok()?;
        json_str(&size, &["owner"]).filter(|o| o.starts_with("client:"))
    }

    /// Select `session` in the Rex app. `session.select` is an app client's action:
    /// with no app connected to the server Rex refuses it (`no app client is
    /// connected`), and Rex has no terminal client to attach instead, so the error
    /// says to open the app and gives the command to run then.
    fn select(&self, session: &str) -> Result<(), AdapterError> {
        let client = self.app_client();
        // The app's `session.select` takes `session_id`; apps before 1.0 took
        // `session`, and say they know no `session_id`.
        let mut arg = format!("session_id={session}");
        let mut got = self.select_with(client.as_deref(), &arg);
        if let Err(AdapterError::Failed { stderr, .. }) = &got
            && stderr.contains("no argument named \"session_id\"")
        {
            arg = format!("session={session}");
            got = self.select_with(client.as_deref(), &arg);
        }
        match got {
            Err(AdapterError::Failed { stderr, .. }) if stderr.contains("no app client") => {
                let mut argv = vec!["rex".to_owned()];
                if let Some(s) = &self.server {
                    argv.extend(["-S".to_owned(), s.clone()]);
                }
                argv.extend(["do".to_owned(), "session.select".to_owned(), arg]);
                Err(AdapterError::NoClient {
                    adapter: MuxKind::Rex.name().to_owned(),
                    why: "no Rex app is connected".to_owned(),
                    command: tde_core::shell_line(&argv),
                })
            }
            other => other.map(drop),
        }
    }

    /// `rex [-C client] do session.select <arg>`.
    fn select_with(&self, client: Option<&str>, arg: &str) -> Result<String, AdapterError> {
        let mut args: Vec<&str> = Vec::with_capacity(5);
        if let Some(c) = client {
            args.extend(["-C", c]);
        }
        args.extend(["do", "session.select", arg]);
        self.rex(&args)
    }
}

impl<R: Runner + Sync> Adapter for Rex<R> {
    fn name(&self) -> &str {
        MuxKind::Rex.name()
    }

    fn snapshot(&self) -> Result<Vec<Item>, AdapterError> {
        let out = self.rex(&["ls", "--json", "--short=false"])?;
        let sessions = json_list(&out, &["sessions"], &self.ids)?;
        let mut ids = Vec::with_capacity(sessions.len());
        let mut items = Vec::new();
        for s in &sessions {
            let id = json_str(s, &["session_id"])
                .ok_or_else(|| self.ids.parse_error("session without a session_id"))?;
            let name = json_str(s, &["label"]).unwrap_or_else(|| id.clone());
            // `rex ls` does not say which sessions a client shows.
            items.push(self.item(
                EntityKind::Session,
                &id,
                tde_core::marks::without_icon(&name),
                Detail::Session {
                    mux: MuxKind::Rex.name().to_owned(),
                    attached: false,
                    key: None,
                    server_started: None,
                },
            ));
            ids.push(id);
        }
        let mut terminals = Vec::new();
        for id in &ids {
            // A session that cannot be listed (it ended between the two calls) keeps
            // its row without windows rather than failing the whole snapshot; the
            // error goes to `warnings`.
            let mut found = Vec::new();
            let mut blocks = Vec::new();
            match self.windows(id, &mut found, &mut blocks) {
                Ok(()) => {
                    let base = items.len();
                    terminals.extend(blocks.into_iter().map(|(i, b)| (base + i, b)));
                    items.append(&mut found);
                }
                Err(e) => self.warnings.push(e),
            }
        }
        self.fill_processes(&mut items, &terminals);
        Ok(items)
    }
}

impl<R: Runner + Sync> Mux for Rex<R> {
    fn kind(&self) -> MuxKind {
        MuxKind::Rex
    }

    fn warnings(&self) -> Vec<AdapterError> {
        self.warnings.take()
    }

    fn current(&self) -> Result<Option<ItemId>, AdapterError> {
        Ok(self
            .env
            .rex_session
            .as_deref()
            .map(|s| self.ids.id(EntityKind::Session, s)))
    }

    fn focused(&self) -> Result<Option<ItemId>, AdapterError> {
        let Some(session) = self.env.rex_session.as_deref() else {
            return Ok(None);
        };
        // The session's active window and that window's focused block.
        let v = self.json(&["window", "ls", "-s", session, "--json", "--short=false"])?;
        let Some(active) = json_str(&v, &["active_window_id"]) else {
            return Ok(None);
        };
        let block = v
            .get("windows")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|w| json_str(w, &["window_id"]).as_deref() == Some(active.as_str()))
            .and_then(|w| json_str(w, &["focused_block_id"]));
        Ok(block.map(|b| self.ids.id(EntityKind::Pane, &format!("{session}/{b}"))))
    }

    fn own_pane(&self) -> Option<ItemId> {
        let session = self.env.rex_session.as_deref()?;
        let block = self.env.rex_block.as_deref()?;
        Some(self.ids.id(EntityKind::Pane, &format!("{session}/{block}")))
    }

    fn switch(&self, target: &ItemId) -> Result<Switched, AdapterError> {
        match self.ids.parse(target)? {
            (EntityKind::Session, session) => self.select(session)?,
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
                self.rex(&[noun, "focus", inner])?;
            }
        }
        // Rex moves its app, whether or not tde runs inside it.
        Ok(Switched::Done)
    }

    fn create(&self, new: &NewSession) -> Result<ItemId, AdapterError> {
        check_name(MuxKind::Rex, &new.name)?;
        let mut args = vec!["new", &new.name, "--cwd", &new.cwd, "--json"];
        if let Some(argv) = new.command.as_ref().filter(|a| !a.is_empty()) {
            // The program and its arguments as they are: no shell reads them.
            args.push("--");
            args.extend(argv.iter().map(String::as_str));
        }
        let v = self.json(&args)?;
        let id = json_str(&v, &["session_id"])
            .ok_or_else(|| self.ids.parse_error("rex new printed no session_id"))?;
        Ok(self.ids.id(EntityKind::Session, &id))
    }

    fn rename(&self, session: &ItemId, name: &str) -> Result<ItemId, AdapterError> {
        let id = self.ids.session(session)?;
        check_name(MuxKind::Rex, name)?;
        self.rex(&["session", "rename", id, name])?;
        // Keyed by Rex's id, which a rename keeps.
        Ok(session.clone())
    }

    fn kill(&self, session: &ItemId) -> Result<(), AdapterError> {
        let id = self.ids.session(session)?;
        self.rex(&["kill", id]).map(drop)
    }

    fn send(&self, target: &ItemId, text: &str) -> Result<(), AdapterError> {
        let (flag, value) = match self.ids.parse(target)? {
            // The session's focused block.
            (EntityKind::Session, session) => ("-s", session),
            (EntityKind::Pane, key) => (
                "-b",
                key.split_once('/')
                    .map(|(_, block)| block)
                    .ok_or_else(|| self.ids.foreign(target))?,
            ),
            _ => return Err(self.ids.foreign(target)),
        };
        // `rex send` types its text as is and adds nothing; `\r` is Enter.
        let typed = format!("{text}\r");
        self.rex(&["send", flag, value, "--", &typed]).map(drop)
    }

    fn types_keys(&self) -> bool {
        true
    }

    fn type_text(&self, target: &ItemId, text: &str) -> Result<(), AdapterError> {
        let (flag, value) = match self.ids.parse(target)? {
            (EntityKind::Session, session) => ("-s", session),
            (EntityKind::Pane, key) => (
                "-b",
                key.split_once('/')
                    .map(|(_, block)| block)
                    .ok_or_else(|| self.ids.foreign(target))?,
            ),
            _ => return Err(self.ids.foreign(target)),
        };
        self.rex(&["send", flag, value, "--", text]).map(drop)
    }

    fn capture(&self, target: &ItemId) -> Result<Screen, AdapterError> {
        let (flag, value) = match self.ids.parse(target)? {
            // The session's focused block.
            (EntityKind::Session, session) => ("-s", session),
            (EntityKind::Pane, key) => (
                "-b",
                key.split_once('/')
                    .map(|(_, block)| block)
                    .ok_or_else(|| self.ids.foreign(target))?,
            ),
            _ => return Err(self.ids.foreign(target)),
        };
        // VT keeps the colors; a preview never starts a server.
        let text = self.rex(&[
            "--autostart=false",
            "capture",
            flag,
            value,
            "--format=vt",
            "--trim",
        ])?;
        Ok(Screen { text })
    }

    fn bindings(&self) -> Result<Vec<Binding>, AdapterError> {
        let v = self.json(&["keymap", "--json"])?;
        Ok(parse_keymap(&v))
    }

    fn window_cols(&self) -> Option<u16> {
        let session = self.env.rex_session.as_deref()?;
        let view = self
            .json(&["api", "call", "-s", session, "session.view"])
            .ok()?;
        let block = place::rex_focused_block(&view)?;
        let size = self.json(&["block", "call", "-b", &block, "size"]).ok()?;
        place::rex_window_cols(&view, &block, size.get("columns")?.as_u64()?)
    }

    fn float(&self, float: &Float) -> Result<(), AdapterError> {
        let Some(session) = self.env.rex_session.as_deref() else {
            return Err(AdapterError::Unsupported {
                adapter: MuxKind::Rex.name().to_owned(),
                operation: "a floating layer outside a Rex session",
            });
        };
        let args = place::rex_layer(float, session);
        self.rex(&["api", "call", "-s", session, "session.new_layer", &args])
            .map(drop)
    }

    fn run_binding(&self, binding: &Binding) -> Result<(), AdapterError> {
        let action = binding.command.split(' ').next().unwrap_or_default();
        if action.is_empty() || action.starts_with('-') {
            return Err(self
                .ids
                .parse_error(format!("no action in `{}`", binding.command)));
        }
        let mut args = vec!["do", action];
        args.extend(binding.args.iter().map(String::as_str));
        self.rex(&args).map(drop)
    }
}

/// `rex keymap --json` as bindings: one key is the root table, a sequence the
/// prefix table, and a binding in a mode is that mode's.
fn parse_keymap(v: &Value) -> Vec<Binding> {
    let list = v.get("bindings").and_then(Value::as_array);
    list.into_iter()
        .flatten()
        .filter_map(|b| {
            let keys: Vec<&str> = b
                .get("keys")?
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .collect();
            let action = json_str(b, &["action"])?;
            if keys.is_empty() {
                return None;
            }
            let table = match json_str(b, &["mode"]) {
                Some(mode) => KeyTable::Other(mode),
                None if keys.len() == 1 => KeyTable::Root,
                None => KeyTable::Prefix,
            };
            let args: Vec<String> = b
                .get("args")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                // `rex do` types each `key=value` against the action's schema: a
                // string goes bare, anything else as its JSON. A list or object
                // argument is passed as JSON text; no binding tde has seen takes one.
                .map(|(k, v)| match v {
                    Value::String(s) => format!("{k}={s}"),
                    other => format!("{k}={other}"),
                })
                .collect();
            let command = std::iter::once(action.as_str())
                .chain(args.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(" ");
            Some(Binding {
                table,
                keys: keys.join(">"),
                command,
                args,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use tde_core::Graph;

    use super::*;
    use crate::{CommandOutput, FixtureRunner};

    // Shapes captured from rex against a private server; ids shortened.
    const S1: &str = "session:01a2-0001";
    const S2: &str = "session:01a2-0002";

    const SESSIONS: &str = r#"{"sessions": [
      {"session_id": "session:01a2-0001", "label": "api"},
      {"session_id": "session:01a2-0002", "label": "notes"}
    ]}"#;

    const S1_WINDOWS: &str = r#"{
      "revision": 3, "session_id": "session:01a2-0001", "label": "api",
      "active_window_id": "window:01a2-0011",
      "windows": [
        {"window_id": "window:01a2-0011", "label": "edit",
         "focused_block_id": "block:01a2-0111",
         "layers": [{"layer_id": "layer:1", "kind": "tiled", "blocks": [
           {"block_id": "block:01a2-0111", "label": "shell",
            "creator_name": "com.superlogical.terminal",
            "flavor": "com.superlogical.terminal.shell"}
         ]}]},
        {"window_id": "window:01a2-0012", "label": "run",
         "layers": [
           {"layer_id": "layer:2", "kind": "tiled", "blocks": [
             {"block_id": "block:01a2-0121", "label": "shell",
              "creator_name": "com.superlogical.terminal"}]},
           {"layer_id": "layer:3", "kind": "floating", "blocks": [
             {"block_id": "block:01a2-0122", "label": "docs",
              "creator_name": "com.example.browser"}]}
         ]}
      ]
    }"#;

    const S2_WINDOWS: &str = r#"{"session_id": "session:01a2-0002", "windows": [
      {"window_id": "window:01a2-0021", "label": "main", "layers": [{"blocks": [
        {"block_id": "block:01a2-0211", "creator_name": "com.superlogical.terminal"}
      ]}]}
    ]}"#;

    const NVIM: &str = r#"{"last_exit": null,
      "child": {"pid": 10, "name": "fish", "cwd": "/path/to/api"},
      "foreground": {"pid": 11, "name": "nvim", "cwd": "/path/to/api/src"},
      "home": "/path/to/home"}"#;

    fn listing(prefix: &str) -> FixtureRunner {
        let k = |rest: &str| format!("rex {prefix}{rest}");
        FixtureRunner::new()
            .with(&k("ls --json --short=false"), CommandOutput::ok(SESSIONS))
            .with(
                &k(&format!("window ls -s {S1} --json --short=false")),
                CommandOutput::ok(S1_WINDOWS),
            )
            .with(
                &k(&format!("window ls -s {S2} --json --short=false")),
                CommandOutput::ok(S2_WINDOWS),
            )
            .with(
                &k("block call -b block:01a2-0111 process"),
                CommandOutput::ok(NVIM),
            )
            .with(
                &k("block call -b block:01a2-0121 process"),
                CommandOutput::ok(
                    r#"{"last_exit": null, "foreground": null,
                  "child": {"name": "sleep", "cwd": "/path/to/api"}}"#,
                ),
            )
            .with(
                &k("block call -b block:01a2-0211 process"),
                CommandOutput::failed(1, "Error: block exited\n"),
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
                "session:host-a:rex/session:01a2-0001",
                "session:host-a:rex/session:01a2-0002",
                "window:host-a:rex/session:01a2-0001/window:01a2-0011",
                "pane:host-a:rex/session:01a2-0001/block:01a2-0111",
                "window:host-a:rex/session:01a2-0001/window:01a2-0012",
                "pane:host-a:rex/session:01a2-0001/block:01a2-0121",
                "pane:host-a:rex/session:01a2-0001/block:01a2-0122",
                "window:host-a:rex/session:01a2-0002/window:01a2-0021",
                "pane:host-a:rex/session:01a2-0002/block:01a2-0211",
            ]
        );
        assert_eq!(items[0].name, "api");
        assert_eq!(items[4].name, "run");
        assert_eq!(items[4].detail, Detail::Window { index: 1 });
        let pane = |n: usize| items[n].detail.clone();
        assert_eq!(
            pane(3),
            Detail::Pane {
                cwd: Some("/path/to/api/src".to_owned()),
                command: Some("nvim".to_owned()),
                chrome: None,
                title: None,
                idle: false,
            },
            "the foreground process wins"
        );
        assert_eq!(
            pane(5),
            Detail::Pane {
                cwd: Some("/path/to/api".to_owned()),
                command: Some("sleep".to_owned()),
                chrome: None,
                title: None,
                idle: false,
            },
            "no foreground falls back to the child"
        );
        let none = Detail::Pane {
            cwd: None,
            command: None,
            chrome: None,
            title: None,
            idle: false,
        };
        assert_eq!(pane(6), none, "a non-terminal block has no process");
        assert_eq!(pane(8), none, "a failed process call still lists the block");
        assert_eq!(
            items[6].parents,
            [ItemId::new(
                "window:host-a:rex/session:01a2-0001/window:01a2-0012"
            )]
        );
        assert_eq!(items[8].name, "block:01a2-0211");
        Graph::build(items).expect("a valid graph");
    }

    #[test]
    fn a_session_that_cannot_be_listed_keeps_its_row_and_spares_the_rest() {
        let r = FixtureRunner::new()
            .with("rex ls --json --short=false", CommandOutput::ok(SESSIONS))
            .with(
                &format!("rex window ls -s {S1} --json --short=false"),
                CommandOutput::failed(1, "Error: session not found\n"),
            )
            .with(
                &format!("rex window ls -s {S2} --json --short=false"),
                CommandOutput::ok(S2_WINDOWS),
            )
            .with(
                "rex block call -b block:01a2-0211 process",
                CommandOutput::ok(NVIM),
            );
        let x = rex(r, Env::default());
        let items = x.snapshot().expect("snapshot");
        let warnings = x.warnings();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(matches!(warnings[0], AdapterError::Failed { .. }));
        assert!(x.warnings().is_empty(), "draining");
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "session:host-a:rex/session:01a2-0001",
                "session:host-a:rex/session:01a2-0002",
                "window:host-a:rex/session:01a2-0002/window:01a2-0021",
                "pane:host-a:rex/session:01a2-0002/block:01a2-0211",
            ]
        );
        assert_eq!(
            items[3].detail,
            Detail::Pane {
                cwd: Some("/path/to/api/src".to_owned()),
                command: Some("nvim".to_owned()),
                chrome: None,
                title: None,
                idle: false,
            },
            "process details land on the right row after a skipped session"
        );
    }

    #[test]
    fn flag_like_names_are_refused() {
        let x = rex(FixtureRunner::new(), Env::default());
        let new = NewSession {
            name: "--help".to_owned(),
            cwd: "/path/to/web".to_owned(),
            command: None,
        };
        let err = x.create(&new).expect_err("flag");
        assert!(matches!(err, AdapterError::BadName { .. }), "{err}");
        let err = x
            .rename(&ItemId::new(format!("session:host-a:rex/{S1}")), "-x")
            .expect_err("flag");
        assert!(matches!(err, AdapterError::BadName { .. }), "{err}");
    }

    #[test]
    fn no_sessions_is_an_empty_snapshot() {
        let r = FixtureRunner::new().with(
            "rex ls --json --short=false",
            CommandOutput::ok(r#"{"sessions": []}"#),
        );
        assert!(rex(r, Env::default()).snapshot().expect("ok").is_empty());
    }

    #[test]
    fn current_session_is_rex_session() {
        let env = Env {
            rex_session: Some(S2.to_owned()),
            rex_block: Some("block:01a2-0211".to_owned()),
            ..Env::default()
        };
        let cur = rex(FixtureRunner::new(), env).current().expect("current");
        assert_eq!(
            cur,
            Some(ItemId::new("session:host-a:rex/session:01a2-0002"))
        );
    }

    #[test]
    fn focus_is_the_focused_block_of_the_active_window() {
        let env = Env {
            rex_session: Some(S1.to_owned()),
            rex_block: Some("block:01a2-0121".to_owned()),
            ..Env::default()
        };
        let r = FixtureRunner::new().with(
            &format!("rex window ls -s {S1} --json --short=false"),
            CommandOutput::ok(S1_WINDOWS),
        );
        let rx = rex(r, env);
        assert_eq!(
            rx.focused().expect("focused"),
            Some(ItemId::new(format!("pane:host-a:rex/{S1}/block:01a2-0111")))
        );
        assert_eq!(
            rx.own_pane(),
            Some(ItemId::new(format!("pane:host-a:rex/{S1}/block:01a2-0121")))
        );
        assert_eq!(
            rex(FixtureRunner::new(), Env::default())
                .focused()
                .expect("ok"),
            None
        );
    }

    #[test]
    fn a_remote_server_is_reached_with_dash_s_and_has_no_current_session() {
        let env = Env {
            rex_session: Some("session:local".to_owned()),
            ..Env::default()
        };
        let r = listing("-S host-b ").with(
            &format!("rex -S host-b do session.select session_id={S1}"),
            CommandOutput::ok(""),
        );
        let remote = Rex::new(r, HostId::new("host-b"), Profile::Personal, env).on_server("host-b");
        assert_eq!(remote.current().expect("current"), None);
        let items = remote.snapshot().expect("snapshot");
        assert!(items.iter().all(|i| i.host.as_str() == "host-b"));
        assert_eq!(
            remote
                .switch(&ItemId::new(format!("session:host-b:rex/{S1}")))
                .expect("switch"),
            Switched::Done
        );
    }

    #[test]
    fn switching_to_a_block_selects_its_session_then_focuses_it() {
        let r = FixtureRunner::new()
            .with(
                &format!("rex do session.select session_id={S1}"),
                CommandOutput::ok(""),
            )
            .with("rex block focus block:01a2-0121", CommandOutput::ok(""))
            .with("rex window focus window:01a2-0012", CommandOutput::ok(""));
        let x = rex(r, Env::default());
        assert_eq!(
            x.switch(&ItemId::new(format!(
                "pane:host-a:rex/{S1}/block:01a2-0121"
            )))
            .expect("block"),
            Switched::Done
        );
        assert_eq!(
            x.switch(&ItemId::new(format!(
                "window:host-a:rex/{S1}/window:01a2-0012"
            )))
            .expect("window"),
            Switched::Done
        );
    }

    #[test]
    fn switching_selects_in_the_app_that_shows_this_block() {
        let in_block = Env {
            rex_session: Some(S1.to_owned()),
            rex_block: Some("block:01a2-0121".to_owned()),
            ..Env::default()
        };
        // Two apps connected: the one that owns tde's own block is the user's.
        let r = FixtureRunner::new()
            .with(
                "rex block call -b block:01a2-0121 size",
                CommandOutput::ok(r#"{"columns":34,"rows":49,"owner":"client:01a2-app2"}"#),
            )
            .with(
                &format!("rex -C client:01a2-app2 do session.select session_id={S1}"),
                CommandOutput::ok(""),
            );
        let id = ItemId::new(format!("session:host-a:rex/{S1}"));
        assert_eq!(
            rex(r, in_block.clone()).switch(&id).expect("owner"),
            Switched::Done
        );
        // A client the user named wins, and the block is not asked.
        let named = Env {
            rex_client: Some("studio".to_owned()),
            ..in_block.clone()
        };
        let r = FixtureRunner::new().with(
            &format!("rex -C studio do session.select session_id={S1}"),
            CommandOutput::ok(""),
        );
        assert_eq!(rex(r, named).switch(&id).expect("named"), Switched::Done);
        // A block no client owns: Rex picks, as without a block.
        let r = FixtureRunner::new()
            .with(
                "rex block call -b block:01a2-0121 size",
                CommandOutput::ok(r#"{"columns":80,"rows":24,"owner":null}"#),
            )
            .with(
                &format!("rex do session.select session_id={S1}"),
                CommandOutput::ok(""),
            );
        assert_eq!(
            rex(r, in_block).switch(&id).expect("unowned"),
            Switched::Done
        );
    }

    #[test]
    fn an_app_from_before_session_id_is_selected_with_session() {
        let r = FixtureRunner::new()
            .with(
                &format!("rex do session.select session_id={S1}"),
                CommandOutput::failed(
                    2,
                    "Error: no argument named \"session_id\"; the action takes session",
                ),
            )
            .with(
                &format!("rex do session.select session={S1}"),
                CommandOutput::ok(""),
            );
        let id = ItemId::new(format!("session:host-a:rex/{S1}"));
        assert_eq!(
            rex(r, Env::default()).switch(&id).expect("old app"),
            Switched::Done
        );
    }

    #[test]
    fn switching_with_no_rex_app_says_to_open_it_and_what_to_run() {
        // What `rex do session.select` prints on a server no app is connected to.
        let none = || {
            CommandOutput::failed(
                3,
                "Error: client target default not found: no app client is connected",
            )
        };
        let r = FixtureRunner::new()
            .with(&format!("rex do session.select session_id={S1}"), none())
            .with(
                &format!("rex -S my-host do session.select session_id={S1}"),
                none(),
            );
        let id = ItemId::new(format!("session:host-a:rex/{S1}"));
        let err = rex(r.clone(), Env::default())
            .switch(&id)
            .expect_err("no app");
        let AdapterError::NoClient { command, .. } = &err else {
            panic!("{err}");
        };
        assert_eq!(command, &format!("rex do session.select session_id={S1}"));
        assert!(err.to_string().contains("no Rex app"), "{err}");
        let err = rex(r, Env::default())
            .on_server("my-host")
            .switch(&id)
            .expect_err("no app");
        assert!(
            err.to_string()
                .ends_with(&format!("rex -S my-host do session.select session_id={S1}")),
            "{err}"
        );
    }

    #[test]
    fn create_rename_and_kill() {
        let r = FixtureRunner::new()
            .with(
                "rex new web --cwd /path/to/web --json -- claude --resume",
                CommandOutput::ok(
                    r#"{"session_id": "session:01a2-0003", "initial_windows": [
                      {"window_id": "window:01a2-0031", "block_ids": ["block:01a2-0311"], "revision": 1}
                    ]}"#,
                ),
            )
            .with(
                "rex session rename session:01a2-0003 site",
                CommandOutput::ok(""),
            )
            .with("rex kill session:01a2-0003", CommandOutput::ok(""));
        let x = rex(r, Env::default());
        let id = x
            .create(&NewSession {
                name: "web".to_owned(),
                cwd: "/path/to/web".to_owned(),
                command: Some(vec!["claude".to_owned(), "--resume".to_owned()]),
            })
            .expect("create");
        assert_eq!(id.as_str(), "session:host-a:rex/session:01a2-0003");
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
            .kill(&ItemId::new(format!("session:host-a:tmux/{S1}")))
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
            CommandOutput::ok(r#"{"sessions": [{"label": "x"}]}"#),
        );
        let err = rex(r, Env::default()).snapshot().expect_err("bad");
        assert!(matches!(err, AdapterError::Parse { .. }), "{err}");
    }

    #[test]
    fn capture_reads_a_block_or_the_sessions_focused_block_as_vt_never_starting_a_server() {
        let r = FixtureRunner::new()
            .with(
                "rex --autostart=false capture -b block:01a2-0111 --format=vt --trim",
                CommandOutput::ok("\u{1b}[32mok\u{1b}[0m\n"),
            )
            .with(
                &format!("rex --autostart=false capture -s {S1} --format=vt --trim"),
                CommandOutput::ok("$ \n"),
            );
        let x = rex(r, Env::default());
        let s = x
            .capture(&ItemId::new(format!(
                "pane:host-a:rex/{S1}/block:01a2-0111"
            )))
            .expect("block");
        assert_eq!(s.text, "\u{1b}[32mok\u{1b}[0m\n");
        let s = x
            .capture(&ItemId::new(format!("session:host-a:rex/{S1}")))
            .expect("session");
        assert_eq!(s.text, "$ \n");
        let err = x
            .capture(&ItemId::new("pane:host-a:tmux/%1"))
            .expect_err("foreign");
        assert!(matches!(err, AdapterError::Foreign { .. }), "{err}");
    }

    #[test]
    fn send_types_into_a_block_or_the_session_then_enter() {
        let r = FixtureRunner::new()
            .with(
                "rex send -b block:01a2-0111 -- -n fix it\r",
                CommandOutput::ok(""),
            )
            .with(&format!("rex send -s {S1} -- hi\r"), CommandOutput::ok(""));
        let x = rex(r, Env::default());
        x.send(
            &ItemId::new(format!("pane:host-a:rex/{S1}/block:01a2-0111")),
            "-n fix it",
        )
        .expect("block");
        x.send(&ItemId::new(format!("session:host-a:rex/{S1}")), "hi")
            .expect("session");
        let err = x
            .send(&ItemId::new("pane:host-a:tmux/%1"), "hi")
            .expect_err("foreign");
        assert!(matches!(err, AdapterError::Foreign { .. }), "{err}");
    }

    #[test]
    fn a_card_choice_is_typed_into_its_block_with_no_enter() {
        // `rex send` adds nothing: a choice's digit goes alone, a reply ends in `\r`.
        let r = FixtureRunner::new()
            .with("rex send -b block:01a2-0111 -- 2", CommandOutput::ok(""))
            .with(
                "rex send -b block:01a2-0111 -- keep dist\r",
                CommandOutput::ok(""),
            );
        let x = rex(r, Env::default());
        assert!(x.types_keys());
        let block = ItemId::new(format!("pane:host-a:rex/{S1}/block:01a2-0111"));
        x.type_text(&block, "2").expect("digit");
        x.send(&block, "keep dist").expect("reply");
        let err = x
            .type_text(&ItemId::new("pane:host-a:tmux/%1"), "1")
            .expect_err("foreign");
        assert!(matches!(err, AdapterError::Foreign { .. }), "{err}");
    }

    // The shape `rex keymap --json` prints, captured from a private server.
    const KEYMAP: &str = r#"{"bindings": [
      {"keys": ["ctrl+h"], "action": "client.key.forward", "source": "init.lua:3"},
      {"keys": ["ctrl+b", "c"], "action": "client.tab.new", "source": "init.lua:2"},
      {"keys": ["cmd+d"], "action": "pane.split", "args": {"direction": "right", "ratio": 0.5},
       "source": "init.lua:1"},
      {"keys": ["left"], "action": "pane.resize", "mode": "resize", "source": "init.lua:4"}
    ], "diagnostics": [], "actions": []}"#;

    #[test]
    fn bindings_come_from_the_keymap() {
        let r = FixtureRunner::new().with("rex keymap --json", CommandOutput::ok(KEYMAP));
        let x = rex(r, Env::default());
        let got = x.bindings().expect("bindings");
        let pairs: Vec<(KeyTable, &str, &str)> = got
            .iter()
            .map(|b| (b.table.clone(), b.keys.as_str(), b.command.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [
                (KeyTable::Root, "ctrl+h", "client.key.forward"),
                (KeyTable::Prefix, "ctrl+b>c", "client.tab.new"),
                (
                    KeyTable::Root,
                    "cmd+d",
                    "pane.split direction=right ratio=0.5"
                ),
                (KeyTable::Other("resize".to_owned()), "left", "pane.resize"),
            ]
        );
        assert_eq!(got[2].args, ["direction=right", "ratio=0.5"]);
        assert_eq!(
            x.root_keys().expect("root"),
            [
                ("ctrl+h".to_owned(), "client.key.forward".to_owned()),
                (
                    "cmd+d".to_owned(),
                    "pane.split direction=right ratio=0.5".to_owned()
                ),
            ]
        );
    }

    #[test]
    fn a_binding_runs_its_action_with_its_arguments() {
        let r = FixtureRunner::new()
            .with("rex keymap --json", CommandOutput::ok(KEYMAP))
            .with(
                "rex do pane.split direction=right ratio=0.5",
                CommandOutput::ok(""),
            );
        let x = rex(r, Env::default());
        let split = x
            .bindings()
            .expect("bindings")
            .into_iter()
            .find(|b| b.keys == "cmd+d")
            .expect("cmd+d");
        x.run_binding(&split).expect("run");
    }

    #[test]
    fn float_opens_a_floating_layer_in_the_session_tde_runs_in() {
        let f = Float {
            title: "tde · portal".to_owned(),
            command: ["tde", "portal"].map(str::to_owned).into(),
            cwd: None,
            cols: Some(120),
        };
        let json = place::rex_layer(&f, S2);
        let r = FixtureRunner::new().with(
            &format!("rex api call -s {S2} session.new_layer {json}"),
            CommandOutput::ok("{\"layer_id\":\"layer:1\"}"),
        );
        let env = Env {
            rex_session: Some(S2.to_owned()),
            ..Env::default()
        };
        rex(r, env).float(&f).expect("layer");
    }

    #[test]
    fn float_outside_a_rex_session_is_unsupported() {
        let f = Float {
            title: "tde · portal".to_owned(),
            command: ["tde", "portal"].map(str::to_owned).into(),
            cwd: None,
            cols: Some(120),
        };
        let err = rex(FixtureRunner::new(), Env::default())
            .float(&f)
            .expect_err("no session");
        assert!(matches!(err, AdapterError::Unsupported { .. }), "{err}");
    }

    #[test]
    fn window_cols_is_the_focused_blocks_columns_over_its_share() {
        let view = r#"{"active_window_id":"w1","windows":[{"window_id":"w1",
            "focused_block_id":"block:b","layers":[{"kind":"tiled",
            "layout":{"rect":[0,0,0.5,1],"block_id":"block:b"}}]}]}"#;
        let r = FixtureRunner::new()
            .with(
                &format!("rex api call -s {S2} session.view"),
                CommandOutput::ok(view),
            )
            .with(
                "rex block call -b block:b size",
                CommandOutput::ok(r#"{"columns":25,"rows":24}"#),
            );
        let env = Env {
            rex_session: Some(S2.to_owned()),
            ..Env::default()
        };
        assert_eq!(rex(r, env).window_cols(), Some(50));
        assert_eq!(
            rex(FixtureRunner::new(), Env::default()).window_cols(),
            None
        );
    }
}
