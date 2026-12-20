//! Rex, through the `rex` CLI (decision 28).
//!
//! - `rex ls --json` lists sessions (`{"sessions": [{"session_id", "label"}]}`).
//! - `rex window ls -s <session> --json` gives one session's windows, each with its
//!   layers and their blocks.
//! - Each terminal block's foreground process, cwd and title come from the poller
//!   ([`super::rex_poll`]): one `rex do -e` script for every block, through a cache
//!   on disk that every tde process shares, so many navs cost about what one does.
//!   On another server (`-S`), the same script also reads when each block's
//!   program started, with one `ps` on that server's host.
//! - `rex -S <host> do session.select` switches; `rex new`, `rex session rename` and
//!   `rex kill` create, rename and kill.
//! - `rex run -s <session> --cwd <dir> --json -- <argv>` opens a block in a new
//!   window, which is how a saved conversation resumes in its checkout's session.
//!
//! Rex ids (`session:<uuid>`, `window:<uuid>`, `block:<uuid>`) are stable across
//! renames, so items are keyed by them: `session:<host>:rex/<session>`,
//! `window:<host>:rex/<session>/<window>` and `pane:<host>:rex/<session>/<block>`.
//! `$REX_SESSION` holds the same full session id. The session is part of a window or
//! block key so a switch can select the session first, then focus inside it.

use std::collections::HashMap;

use serde_json::Value;
use tde_core::{Detail, EntityKind, HostId, Item, ItemId, MuxKind, Profile, Switched};

use super::rex_poll::{BlockInfo, BlockRef, RexCache, RexPoller, foreground, foreground_pid};
use super::{
    Binding, Env, Float, Ids, KeyTable, Mux, NewSession, Screen, Warnings, check_name,
    check_rename, json_list, json_str, place, spawn,
};
use crate::{Adapter, AdapterError, Runner};

/// The block type whose blocks are terminals, with a `process` method.
const TERMINAL: &str = "com.superlogical.terminal";

/// The flavor of a Rex terminal block running a shell: what a block tde opens is,
/// and what `rex.exec.session` runs a command in.
pub const SHELL_FLAVOR: &str = "com.superlogical.terminal.shell";

/// A terminal block's foreground cwd and program, either may be unknown.
type Process = (Option<String>, Option<String>);

/// What Rex's `process` call says of a terminal block, and the pid of the
/// `/usr/bin/login` it named instead of a program, for [`under_login`]; and the
/// title a program last set (`title`), which is where Claude Code names its
/// conversation.
#[derive(Debug, Default)]
struct Found {
    process: Process,
    login: Option<u32>,
    title: Option<String>,
    /// The foreground process's pid, on this machine's server only: a remote
    /// server's processes are not ours to read.
    pid: Option<u32>,
    /// When the foreground process started, as another server's host read it
    /// ([`BlockInfo::started`]), kept steady across reads by its server and pid.
    started: Option<i64>,
}

impl Found {
    /// A terminal block's foreground cwd and program and its title, from Rex's
    /// answers. A block that cannot say is still listed, without them.
    ///
    /// On macOS Rex names `/usr/bin/login`, root's, with no cwd: then the pid comes
    /// back too, for [`under_login`] to look below it. Only on this machine's server
    /// (`server` none); another server's processes are not ours to list, and its
    /// program's start comes from its own host instead.
    fn from_info(info: &BlockInfo, server: Option<&str>, runner: &impl Runner) -> Self {
        let Some(v) = &info.process else {
            return Self::default();
        };
        let title = info
            .title
            .as_ref()
            .and_then(|t| json_str(t, &["title"]))
            .filter(|t| !t.is_empty());
        let Some(p) = foreground(v) else {
            return Self::default();
        };
        let cwd = json_str(p, &["cwd"]);
        let name = json_str(p, &["name"]);
        let any_pid = foreground_pid(v);
        let pid = any_pid
            .filter(|_| server.is_none())
            .and_then(|pid| u32::try_from(pid).ok());
        let login = pid.filter(|_| cwd.is_none() && name.as_deref() == Some("login"));
        let started = server
            .zip(info.started)
            .zip(any_pid)
            .map(|((server, at), pid)| super::started::remote(server, pid, at, runner));
        Self {
            process: (cwd, name),
            login,
            title,
            pid,
            started,
        }
    }
}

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
    /// The active window of each session and the focused block of each window, as
    /// the last snapshot read them, for [`Mux::active`].
    active: std::sync::Mutex<Vec<ItemId>>,
    /// The reads that poll: listings and blocks, shared with other tde processes
    /// through its cache, if it has one.
    poll: RexPoller,
}

impl<R: Runner> Rex<R> {
    /// The local Rex server, reported as `host` under `profile`. Reads go through
    /// the cache in `env`'s [`Env::rex_cache`], if it names one.
    pub fn new(runner: R, host: HostId, profile: Profile, env: Env) -> Self {
        let poll = RexPoller::new(env.rex_cache.as_deref().map(|d| RexCache::new(d, None)));
        Self {
            runner,
            ids: Ids::new(host, MuxKind::Rex),
            profile,
            env,
            server: None,
            warnings: Warnings::default(),
            active: std::sync::Mutex::default(),
            poll,
        }
    }

    /// Share reads through `cache` (none: read Rex every time), for tests.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_cache(mut self, cache: Option<RexCache>) -> Self {
        self.poll = RexPoller::new(cache);
        self
    }

    /// Talk to `server` (`rex -S <server>`): a host label from `rex hosts`, or an
    /// address. The host id given to [`Rex::new`] should name that host. tde does not
    /// run inside a server it reaches this way, so it has no current session there.
    #[must_use]
    pub fn on_server(mut self, server: impl Into<String>) -> Self {
        let server = server.into();
        self.poll = self.poll.for_server(&server);
        self.server = Some(server);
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
        self.parse(args, &out)
    }

    fn parse(&self, args: &[&str], out: &str) -> Result<Value, AdapterError> {
        serde_json::from_str(out).map_err(|e| {
            self.ids
                .parse_error(format!("bad JSON from rex {}: {e}", args.join(" ")))
        })
    }

    /// `rex <args>` for a listing that only reads, through the poller; `focus`
    /// for the read that says where focus is.
    fn listing(&self, args: &[&str], focus: bool) -> Result<String, AdapterError>
    where
        R: Sync,
    {
        self.poll.listing(&|a: &[&str]| self.rex(a), args, focus)
    }

    /// `rex window ls` of `session`, through the poller.
    fn window_ls(&self, session: &str, focus: bool) -> Result<Value, AdapterError>
    where
        R: Sync,
    {
        let args = ["window", "ls", "-s", session, "--json", "--short=false"];
        self.parse(&args, &self.listing(&args, focus)?)
    }

    /// Run `change`, which changes the server: what the poller lists is out of
    /// date before it (a read meanwhile is dropped too) and after it.
    fn changing<T>(
        &self,
        change: impl FnOnce() -> Result<T, AdapterError>,
    ) -> Result<T, AdapterError> {
        self.poll.changed();
        let done = change();
        self.poll.changed();
        done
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

    fn lock_active(&self) -> std::sync::MutexGuard<'_, Vec<ItemId>> {
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// One session's windows and their blocks, appended to `items`. Each terminal
    /// block's index in `items` goes to `terminals`, with the block, for
    /// [`Rex::fill_processes`]; the block focused in the session's active window, if
    /// any, to `focused`.
    fn windows(
        &self,
        session: &str,
        items: &mut Vec<Item>,
        terminals: &mut Vec<(usize, BlockRef)>,
        focused: &mut Vec<String>,
    ) -> Result<(), AdapterError>
    where
        R: Sync,
    {
        let v = self.window_ls(session, false)?;
        let active = json_str(&v, &["active_window_id"]);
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
            if active.as_deref() == Some(id.as_str()) {
                focused.extend(json_str(w, &["focused_block_id"]));
                self.lock_active().push(window_id.clone());
            }
            if let Some(b) = json_str(w, &["focused_block_id"]) {
                self.lock_active()
                    .push(self.ids.id(EntityKind::Pane, &format!("{session}/{b}")));
            }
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
                    let block = BlockRef {
                        session: session.to_owned(),
                        block: id.clone(),
                        host: json_str(b, &["host_id"]),
                    };
                    terminals.push((items.len(), block));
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
                            foreground_started: None,
                        },
                    )
                    .child_of(&window_id),
                );
            }
        }
        Ok(())
    }

    /// Fill in each terminal block's cwd and program, given as (index, block), from
    /// the poller; `focused` blocks are read again sooner.
    fn fill_processes(
        &self,
        items: &mut [Item],
        terminals: &[(usize, BlockRef)],
        focused: &[String],
    ) where
        R: Sync,
    {
        let blocks: Vec<BlockRef> = terminals.iter().map(|(_, b)| b.clone()).collect();
        let infos = self.poll.blocks(
            &|a: &[&str]| self.rex(a),
            &|| super::started::clock_now(&self.runner),
            &blocks,
            focused,
        );
        let server = self.server.as_deref();
        let found: Vec<(usize, Found)> = terminals
            .iter()
            .map(|(i, b)| {
                let f = infos
                    .get(&b.block)
                    .map(|f| Found::from_info(f, server, &self.runner));
                (*i, f.unwrap_or_default())
            })
            .collect();
        let logins: Vec<u32> = found.iter().filter_map(|(_, f)| f.login).collect();
        let below = if logins.is_empty() {
            HashMap::new()
        } else {
            under_login(&self.runner, &logins)
        };
        // What runs under each login, else what Rex named, with its pid.
        let found: Vec<(usize, Found)> = found
            .into_iter()
            .map(|(i, mut f)| {
                if let Some((process, pid)) = f.login.and_then(|l| below.get(&l).cloned()) {
                    f.process = process;
                    f.pid = Some(pid);
                }
                (i, f)
            })
            .collect();
        let pids: Vec<String> = found
            .iter()
            .filter_map(|(_, f)| f.pid.map(|p| p.to_string()))
            .collect();
        let pid_refs: Vec<&str> = pids.iter().map(String::as_str).collect();
        let starts = super::started::started(&self.runner, &pid_refs);
        for (i, f) in found {
            let foreground_started = f
                .pid
                .and_then(|p| starts.get(p.to_string().as_str()).copied())
                .or(f.started);
            let (cwd, command) = f.process;
            if let Some(item) = items.get_mut(i) {
                // A label outlives the tde that set it: a block whose program
                // is now something else is the user's again.
                let chrome = match &item.detail {
                    Detail::Pane { chrome, .. } => chrome.clone(),
                    _ => None,
                }
                .filter(|_| command.as_deref().is_none_or(runs_tde));
                // Only a title that says more than where the pane is, as on tmux:
                // not a shell prompt's, not Claude Code's name before a conversation
                // has one. Rex starts a block with no title, so there is no host
                // default to leave out.
                let title = f.title.as_deref().and_then(|t| {
                    super::tmux::pane_title(t, "", command.as_deref().unwrap_or_default())
                });
                item.detail = Detail::Pane {
                    cwd,
                    command,
                    chrome,
                    title,
                    idle: false,
                    foreground_started,
                };
            }
        }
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
    ///
    /// With `window` the app also shows that tab. `rex window focus` and `rex block
    /// focus` only move the server's active window: the app keeps showing the tab
    /// it had (a Rex bug), so a pane in another tab is reached through this.
    fn select(&self, session: &str, window: Option<&str>) -> Result<(), AdapterError> {
        let client = self.app_client();
        // The app's `session.select` takes `session_id`; apps before 1.0 took
        // `session`, and say they know no `session_id`. Those take no window.
        let mut args = vec![format!("session_id={session}")];
        args.extend(window.map(|w| format!("window_id={w}")));
        let mut got = self.select_with(client.as_deref(), &args);
        if let Err(AdapterError::Failed { stderr, .. }) = &got
            && stderr.contains("no argument named \"session_id\"")
        {
            args = vec![format!("session={session}")];
            got = self.select_with(client.as_deref(), &args);
        }
        match got {
            Err(AdapterError::Failed { stderr, .. }) if stderr.contains("no app client") => {
                let mut argv = vec!["rex".to_owned()];
                if let Some(s) = &self.server {
                    argv.extend(["-S".to_owned(), s.clone()]);
                }
                argv.extend(["do".to_owned(), "session.select".to_owned()]);
                argv.extend(args);
                Err(AdapterError::NoClient {
                    adapter: MuxKind::Rex.name().to_owned(),
                    why: "no Rex app is connected".to_owned(),
                    command: tde_core::shell_line(&argv),
                })
            }
            other => other.map(drop),
        }
    }

    /// `rex [-C client] do session.select <args>`.
    fn select_with(&self, client: Option<&str>, select: &[String]) -> Result<String, AdapterError> {
        let mut args: Vec<&str> = Vec::with_capacity(4 + select.len());
        if let Some(c) = client {
            args.extend(["-C", c]);
        }
        args.extend(["do", "session.select"]);
        args.extend(select.iter().map(String::as_str));
        self.rex(&args)
    }

    /// The window of `session` that holds `block`, from `rex window ls`.
    fn window_of(&self, session: &str, block: &str) -> Option<String> {
        let v = self
            .json(&["window", "ls", "-s", session, "--json", "--short=false"])
            .ok()?;
        v.get("windows")?.as_array()?.iter().find_map(|w| {
            let holds = w
                .get("layers")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|l| l.get("blocks").and_then(Value::as_array))
                .flatten()
                .any(|b| json_str(b, &["block_id"]).as_deref() == Some(block));
            holds.then(|| json_str(w, &["window_id"])).flatten()
        })
    }
}

impl<R: Runner + Sync> Adapter for Rex<R> {
    fn name(&self) -> &str {
        MuxKind::Rex.name()
    }

    fn snapshot(&self) -> Result<Vec<Item>, AdapterError> {
        let got = self.read_snapshot();
        if let Some(why) = self.poll.take_unshared() {
            self.warnings.push(AdapterError::Parse {
                adapter: MuxKind::Rex.name().to_owned(),
                message: format!(
                    "cannot lock the poll cache ({why}): this tde reads Rex without sharing"
                ),
            });
        }
        got
    }
}

impl<R: Runner + Sync> Rex<R> {
    /// [`Adapter::snapshot`], before its warnings are collected.
    fn read_snapshot(&self) -> Result<Vec<Item>, AdapterError> {
        self.lock_active().clear();
        let out = self.listing(&["ls", "--json", "--short=false"], false)?;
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
        let mut focused = Vec::new();
        for id in &ids {
            // A session that cannot be listed (it ended between the two calls) keeps
            // its row without windows rather than failing the whole snapshot; the
            // error goes to `warnings`.
            let mut found = Vec::new();
            let mut blocks = Vec::new();
            match self.windows(id, &mut found, &mut blocks, &mut focused) {
                Ok(()) => {
                    let base = items.len();
                    terminals.extend(blocks.into_iter().map(|(i, b)| (base + i, b)));
                    items.append(&mut found);
                }
                Err(e) => self.warnings.push(e),
            }
        }
        self.fill_processes(&mut items, &terminals, &focused);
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

    fn active(&self) -> Result<Vec<ItemId>, AdapterError> {
        Ok(self.lock_active().clone())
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
        let v = self.window_ls(session, true)?;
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

    fn spawn_parent(&self) -> tde_core::spawn::SpawnParent {
        self.env.spawn_parent()
    }

    fn own_pane(&self) -> Option<ItemId> {
        let session = self.env.rex_session.as_deref()?;
        let block = self.env.rex_block.as_deref()?;
        Some(self.ids.id(EntityKind::Pane, &format!("{session}/{block}")))
    }

    fn switch(&self, target: &ItemId) -> Result<Switched, AdapterError> {
        self.changing(|| {
            match self.ids.parse(target)? {
                (EntityKind::Session, session) => self.select(session, None)?,
                (kind, key) => {
                    let (session, inner) = key
                        .split_once('/')
                        .ok_or_else(|| self.ids.foreign(target))?;
                    // The tab to show: the window itself, or the one holding the block.
                    let window = if kind == EntityKind::Window {
                        Some(inner.to_owned())
                    } else {
                        self.window_of(session, inner)
                    };
                    self.select(session, window.as_deref())?;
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
        })
    }

    fn create(&self, new: &NewSession) -> Result<ItemId, AdapterError> {
        check_name(MuxKind::Rex, &new.name)?;
        self.changing(|| {
            let mut args = vec!["new", &new.name, "--cwd", &new.cwd, "--json"];
            let parent = spawn::assignment(&self.env);
            args.extend(parent.iter().flat_map(|p| ["--env", p.as_str()]));
            if let Some(argv) = new.command.as_ref().filter(|a| !a.is_empty()) {
                // The program and its arguments as they are: no shell reads them.
                args.push("--");
                args.extend(argv.iter().map(String::as_str));
            }
            let v = self.json(&args)?;
            let id = json_str(&v, &["session_id"])
                .ok_or_else(|| self.ids.parse_error("rex new printed no session_id"))?;
            Ok(self.ids.id(EntityKind::Session, &id))
        })
    }

    /// `rex run`: a new window in `session` (else the focused one) with one block
    /// in `cwd` running `argv`, not focused, since the caller switches to it.
    fn open_pane(
        &self,
        session: Option<&ItemId>,
        cwd: &str,
        argv: &[String],
    ) -> Result<ItemId, AdapterError> {
        let session = session.map(|s| self.ids.session(s)).transpose()?;
        self.changing(|| {
            let mut args = vec!["run", "--cwd", cwd, "--focus=false", "--json"];
            let parent = spawn::assignment(&self.env);
            args.extend(parent.iter().flat_map(|p| ["--env", p.as_str()]));
            if let Some(s) = session {
                args.extend(["-s", s]);
            }
            // The program and its arguments as they are, as `create` passes them. None:
            // the user's login shell, as a new terminal starts (`rex run` needs a
            // command).
            let shell = std::env::var("SHELL")
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "sh".to_owned());
            args.push("--");
            if argv.is_empty() {
                args.extend([shell.as_str(), "-l"]);
            } else {
                args.extend(argv.iter().map(String::as_str));
            }
            let v = self.json(&args)?;
            let block = v
                .get("block_ids")
                .and_then(Value::as_array)
                .and_then(|b| b.first())
                .and_then(Value::as_str)
                .filter(|b| b.starts_with("block:"))
                .ok_or_else(|| self.ids.parse_error("rex run printed no block_ids"))?
                .to_owned();
            let session = match session {
                Some(s) => s.to_owned(),
                None => {
                    let v = self.json(&["block", "inspect", &block, "--json"])?;
                    json_str(&v, &["session_id"])
                        .filter(|s| s.starts_with("session:"))
                        .ok_or_else(|| {
                            self.ids
                                .parse_error("rex block inspect printed no session_id")
                        })?
                }
            };
            Ok(self.ids.id(EntityKind::Pane, &format!("{session}/{block}")))
        })
    }

    fn rename(&self, session: &ItemId, name: &str) -> Result<ItemId, AdapterError> {
        let refused = |why: &str| AdapterError::Refused {
            adapter: MuxKind::Rex.name().to_owned(),
            why: why.to_owned(),
        };
        match self.ids.parse(session)? {
            (EntityKind::Window, key) => {
                let (s, window) = key
                    .split_once('/')
                    .ok_or_else(|| self.ids.foreign(session))?;
                check_rename(MuxKind::Rex, name)?;
                return self.changing(|| {
                    self.rex(&["window", "rename", "-s", s, window, name])?;
                    Ok(session.clone())
                });
            }
            (EntityKind::Pane, key) => {
                let (s, block) = key
                    .split_once('/')
                    .ok_or_else(|| self.ids.foreign(session))?;
                check_rename(MuxKind::Rex, name)?;
                // tde's marks live in the labels of the blocks it opens: a label
                // that reads as marks would make a user's block tde's own, and a
                // block that carries them keeps them.
                if tde_core::marks::rex_label_marks(name).is_some() {
                    return Err(refused(&format!("{name:?} reads as tde's own block label")));
                }
                let v = self.json(&["block", "inspect", block, "--json"])?;
                if json_str(&v, &["label"])
                    .is_some_and(|l| tde_core::marks::rex_label_marks(&l).is_some())
                {
                    return Err(refused(
                        "tde opened this block: its label holds tde's marks",
                    ));
                }
                return self.changing(|| {
                    self.rex(&["block", "rename", "-s", s, block, name])?;
                    Ok(session.clone())
                });
            }
            (EntityKind::Session, _) => {}
            _ => return Err(self.ids.foreign(session)),
        }
        let id = self.ids.session(session)?;
        check_rename(MuxKind::Rex, name)?;
        self.changing(|| {
            self.rex(&["session", "rename", id, name])?;
            // Keyed by Rex's id, which a rename keeps.
            Ok(session.clone())
        })
    }

    fn kill(&self, session: &ItemId) -> Result<(), AdapterError> {
        let id = self.ids.session(session)?;
        self.changing(|| self.rex(&["kill", id]).map(drop))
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

    fn split(&self, split: &Float) -> Result<(), AdapterError> {
        let Some(session) = self.env.rex_session.as_deref() else {
            return Err(AdapterError::Unsupported {
                adapter: MuxKind::Rex.name().to_owned(),
                operation: "a split outside a Rex session",
            });
        };
        let view = self.json(&["api", "call", "-s", session, "session.view"])?;
        let anchor = self
            .env
            .rex_block
            .clone()
            .or_else(|| place::rex_focused_block(&view))
            .ok_or_else(|| self.ids.parse_error("session.view names no focused block"))?;
        let args = place::rex_split(split, session, &anchor);
        self.rex(&["api", "call", "-s", session, "session.new_split", &args])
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

    fn leave_float(&self) -> Result<bool, AdapterError> {
        let (Some(session), Some(block)) = (
            self.env.rex_session.as_deref(),
            self.env.rex_block.as_deref(),
        ) else {
            return Ok(false);
        };
        let view = self.json(&["api", "call", "-s", session, "session.view"])?;
        let Some(layer) = float_of(&view, block) else {
            return Ok(false);
        };
        // Minimized, not closed: closing the layer would end this process with it.
        // Rex gives focus back to the layer used before, where the binding then acts.
        let args = serde_json::json!({
            "session_id": session,
            "layer_id": layer,
            "state": "minimized",
        })
        .to_string();
        self.rex(&[
            "api",
            "call",
            "-s",
            session,
            "session.set_layer_state",
            &args,
        ])
        .map(|_| true)
    }
}

/// The host labels Rex knows (`rex hosts --json`): the servers a remote row's
/// action can reach through Rex. Never starts a local server (`--autostart=false`).
pub fn host_labels(runner: &impl Runner) -> Result<Vec<String>, AdapterError> {
    let out = runner.stdout("rex", &["hosts", "--json", "--autostart=false"])?;
    let ids = Ids::new(HostId::new("rex"), MuxKind::Rex);
    Ok(json_list(&out, &["hosts"], &ids)?
        .iter()
        .filter_map(|h| json_str(h, &["label", "name"]))
        .collect())
}

/// Open `f` in `session` on another Rex server, `server` (`rex -S <server> api call
/// …`): a floating layer, or with `split` a split beside `block` (the session's
/// focused block when `None`). The command travels as JSON in the call, so no
/// shell on the server reads it again, and its directory is one there.
pub fn open_on_server(
    runner: &impl Runner,
    server: &str,
    session: &str,
    block: Option<&str>,
    f: &Float,
    split: bool,
) -> Result<(), AdapterError> {
    let ids = Ids::new(HostId::new(server), MuxKind::Rex);
    for (what, word) in [
        ("server", Some(server)),
        ("session", Some(session)),
        ("block", block),
    ] {
        if word.is_some_and(|w| w.is_empty() || w.starts_with('-') || w.contains(char::is_control))
        {
            return Err(ids.parse_error(format!("refusing the Rex {what} {word:?}")));
        }
    }
    let call = |args: &[&str]| {
        let mut full = vec!["-S", server, "api", "call", "-s", session];
        full.extend_from_slice(args);
        runner.stdout("rex", &full)
    };
    if !split {
        let args = place::rex_layer(f, session);
        return call(&["session.new_layer", &args]).map(drop);
    }
    let anchor = match block {
        Some(b) => b.to_owned(),
        None => {
            let out = call(&["session.view"])?;
            let view: Value = serde_json::from_str(&out)
                .map_err(|e| ids.parse_error(format!("bad JSON from session.view: {e}")))?;
            place::rex_focused_block(&view)
                .ok_or_else(|| ids.parse_error("session.view names no focused block"))?
        }
    };
    let args = place::rex_split(f, session, &anchor);
    call(&["session.new_split", &args]).map(drop)
}

/// Open a custom action on the Rex server of its row ([`Via::Rex`]), where its
/// `open` says ([`open_on_server`]). `None` for an action that runs no such way.
///
/// [`Via::Rex`]: tde_core::custom_actions::Via::Rex
pub fn open_action(
    runner: &impl Runner,
    action: &tde_core::custom_actions::Prepared,
) -> Option<Result<(), AdapterError>> {
    let Some(tde_core::custom_actions::Via::Rex {
        server,
        session,
        block,
    }) = &action.via
    else {
        return None;
    };
    let f = Float {
        title: action.title.clone(),
        command: action.argv.clone(),
        cwd: action.cwd.clone(),
        cols: None,
        focus: action.focus,
    };
    let split = action.open == tde_core::custom_actions::Open::Split;
    Some(open_on_server(
        runner,
        server,
        session,
        block.as_deref(),
        &f,
        split,
    ))
}

/// The floating layer of `session.view` that holds `block`, if it is in one.
fn float_of(view: &Value, block: &str) -> Option<String> {
    view.get("windows")?
        .as_array()?
        .iter()
        .filter_map(|w| w.get("layers")?.as_array())
        .flatten()
        .filter(|l| json_str(l, &["kind"]).as_deref() == Some("floating"))
        .find(|l| {
            l.get("blocks").and_then(Value::as_array).is_some_and(|bs| {
                bs.iter()
                    .any(|b| json_str(b, &["block_id"]).as_deref() == Some(block))
            })
        })
        .and_then(|l| json_str(l, &["layer_id"]))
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
                note: String::new(),
                repeat: false,
            })
        })
        .collect()
}

/// What each `login` in `logins` runs, with its cwd and pid, keyed by login's pid.
///
/// A stopgap: Rex on macOS starts every terminal block through `/usr/bin/login`,
/// which runs as root, and its `process` call names that wrapper with no cwd. The
/// program is the process nearest login in the terminal's foreground group (`+` in
/// `ps`'s stat): the job the shell runs, not that job's own children. Else login's
/// first child. One `ps` and one `lsof` for every
/// block; a process whose cwd cannot be read keeps its name. Drop this once Rex
/// reports the process under login itself.
fn under_login(runner: &impl Runner, logins: &[u32]) -> HashMap<u32, (Process, u32)> {
    let Ok(ps) = runner.stdout("ps", &["-A", "-o", "pid=,ppid=,stat=,comm="]) else {
        return HashMap::new();
    };
    let procs: Vec<Ps> = ps.lines().filter_map(parse_ps).collect();
    let chosen: Vec<(u32, &Ps)> = logins
        .iter()
        .filter_map(|&login| below(&procs, login).map(|p| (login, p)))
        .collect();
    if chosen.is_empty() {
        return HashMap::new();
    }
    let pids = chosen
        .iter()
        .map(|(_, p)| p.pid.to_string())
        .collect::<Vec<_>>()
        .join(",");
    // lsof exits 1 when it could not read one of them; the rest is still printed.
    let cwds = runner
        .run("lsof", &["-a", "-d", "cwd", "-p", &pids, "-Fpn"])
        .map(|o| parse_lsof(&o.stdout))
        .unwrap_or_default();
    chosen
        .into_iter()
        .map(|(login, p)| {
            let cwd = cwds.get(&p.pid).cloned();
            (login, ((cwd, Some(program(&p.comm).to_owned())), p.pid))
        })
        .collect()
}

/// One line of `ps -o pid=,ppid=,stat=,comm=`.
#[derive(Debug, PartialEq, Eq)]
struct Ps {
    pid: u32,
    ppid: u32,
    stat: String,
    comm: String,
}

/// `78456 78195 S+   claude` into its fields. The command is the rest of the line,
/// spaces and all.
fn parse_ps(line: &str) -> Option<Ps> {
    fn field(s: &str) -> Option<(&str, &str)> {
        let s = s.trim_start();
        let end = s.find(char::is_whitespace)?;
        Some((&s[..end], &s[end..]))
    }
    let (pid, rest) = field(line)?;
    let (ppid, rest) = field(rest)?;
    let (stat, rest) = field(rest)?;
    let comm = rest.trim();
    if comm.is_empty() {
        return None;
    }
    Some(Ps {
        pid: pid.parse().ok()?,
        ppid: ppid.parse().ok()?,
        stat: stat.to_owned(),
        comm: comm.to_owned(),
    })
}

/// The process under `login` that a block runs: the nearest in the foreground group
/// (`nvim` under a shell that waits on it, not the helpers `nvim` starts), else
/// login's first child.
fn below(procs: &[Ps], login: u32) -> Option<&Ps> {
    let mut level = vec![login];
    let mut first_child = None;
    // Bounded, so a pid cycle in a garbled listing cannot loop.
    for depth in 0..32 {
        let next: Vec<&Ps> = procs.iter().filter(|p| level.contains(&p.ppid)).collect();
        if next.is_empty() {
            break;
        }
        if depth == 0 {
            first_child = next.iter().min_by_key(|p| p.pid).copied();
        }
        if let Some(p) = next
            .iter()
            .filter(|p| p.stat.contains('+'))
            .min_by_key(|p| p.pid)
        {
            return Some(p);
        }
        level = next.iter().map(|p| p.pid).collect();
    }
    first_child
}

/// A program name from `ps`'s comm: `/bin/zsh` and a login shell's `-zsh` are `zsh`.
fn program(comm: &str) -> &str {
    let base = comm.rsplit('/').next().unwrap_or(comm);
    base.strip_prefix('-').unwrap_or(base)
}

/// `lsof -Fpn` output (`p<pid>`, then `f<fd>` and `n<path>` lines) into each pid's
/// cwd.
fn parse_lsof(out: &str) -> HashMap<u32, String> {
    let mut cwds = HashMap::new();
    let mut pid = None;
    for line in out.lines() {
        if let Some(p) = line.strip_prefix('p') {
            pid = p.parse().ok();
        } else if let (Some(path), Some(p)) = (line.strip_prefix('n'), pid) {
            cwds.entry(p).or_insert_with(|| path.to_owned());
        }
    }
    cwds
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
            "flavor": "com.superlogical.terminal.shell", "host_id": "host-own"}
         ]}]},
        {"window_id": "window:01a2-0012", "label": "run",
         "layers": [
           {"layer_id": "layer:2", "kind": "tiled", "blocks": [
             {"block_id": "block:01a2-0121", "label": "shell",
              "creator_name": "com.superlogical.terminal", "host_id": "host-other"}]},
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
                &k(&format!("block call -s {S1} -b block:01a2-0111 process")),
                CommandOutput::ok(NVIM),
            )
            .with(
                &k(&format!("block call -s {S1} -b block:01a2-0121 process")),
                CommandOutput::ok(
                    r#"{"last_exit": null, "foreground": null,
                  "child": {"name": "sleep", "cwd": "/path/to/api"}}"#,
                ),
            )
            .with(
                &k(&format!("block call -s {S2} -b block:01a2-0211 process")),
                CommandOutput::failed(1, "Error: block exited\n"),
            )
    }

    fn rex(r: FixtureRunner, env: Env) -> Rex<FixtureRunner> {
        Rex::new(r, HostId::new("host-a"), Profile::Personal, env)
    }

    #[test]
    fn a_blocks_title_is_kept_when_it_names_the_work() {
        let claude = r#"{"last_exit": null,
          "child": {"pid": 20, "name": "claude", "cwd": "/path/to/api"},
          "foreground": {"pid": 20, "name": "claude", "cwd": "/path/to/api"}}"#;
        let r = listing("")
            .with(
                &format!("rex block call -s {S1} -b block:01a2-0111 process"),
                CommandOutput::ok(claude),
            )
            // Claude Code's conversation title, behind its spinner.
            .with(
                &format!("rex block call -s {S1} -b block:01a2-0111 title"),
                CommandOutput::ok(r#"{"title": "\u2733 Fix auth middleware", "owner": {"pid": 20, "name": "claude"}}"#),
            )
            // A shell prompt's title says where the pane is, not what it does.
            .with(
                &format!("rex block call -s {S1} -b block:01a2-0121 title"),
                CommandOutput::ok(r#"{"title": "~/src/api: zsh"}"#),
            );
        let items = rex(r, Env::default()).snapshot().expect("snapshot");
        let title = |id: &str| match &items.iter().find(|i| i.id.as_str() == id).expect(id).detail {
            Detail::Pane { title, .. } => title.clone(),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            title("pane:host-a:rex/session:01a2-0001/block:01a2-0111").as_deref(),
            Some("Fix auth middleware")
        );
        assert_eq!(
            title("pane:host-a:rex/session:01a2-0001/block:01a2-0121"),
            None
        );
    }

    /// A local block's foreground program carries when it started, which is what
    /// tells it from an agent that reported from that block before. A remote
    /// server's processes are not ours to read here: see
    /// [`a_remote_blocks_start_is_read_on_its_host`].
    #[test]
    fn a_local_blocks_foreground_carries_its_start() {
        let started = |r: FixtureRunner, remote: bool| {
            let mut rex = rex(r, Env::default());
            if remote {
                rex = rex.on_server("host-b");
            }
            rex.snapshot()
                .expect("snapshot")
                .into_iter()
                .find(|i| i.id.as_str().ends_with("/block:01a2-0111"))
                .map(|i| match i.detail {
                    Detail::Pane {
                        foreground_started, ..
                    } => foreground_started,
                    other => panic!("{other:?}"),
                })
                .expect("block")
        };
        let proc = |r: FixtureRunner| {
            r.with_file("/proc/stat", "btime 1700000000\n").with_file(
                "/proc/11/stat",
                "11 (nvim) S 10 11 10 34817 11 0 0 0 0 0 0 0 0 0 20 0 1 0 900 0",
            )
        };
        assert_eq!(started(proc(listing("")), false), Some(1_700_000_009));
        assert_eq!(started(proc(listing("-S host-b ")), true), None);
        assert_eq!(started(listing(""), false), None, "nothing to read: none");
    }

    /// The batch read of another server's blocks with `starts`: every terminal
    /// block, run in the first one's session.
    fn remote_batch() -> String {
        format!(
            "rex -S host-b do -s {S1} -e {} blocks={S1} block:01a2-0111,{S1} block:01a2-0121,{S2} block:01a2-0211 starts=1",
            super::super::rex_poll::BATCH
        )
    }

    fn start_of(items: &[Item], block: &str) -> Option<i64> {
        items
            .iter()
            .find(|i| i.id.as_str().ends_with(block))
            .map(|i| match &i.detail {
                Detail::Pane {
                    foreground_started, ..
                } => *foreground_started,
                other => panic!("{other:?}"),
            })
            .expect("block")
    }

    /// The batch's answer for another server's blocks: nvim (pid 11) on the
    /// server's own host, `sleep` pid 11 on another of its hosts, and pid 12 on a
    /// host the listing does not name; the server's boot is `boot`, and the `ps`
    /// ran on `ps_boot`.
    fn remote_answer(boot: &str, ps_boot: &str) -> String {
        format!(
            r#"{{"block:01a2-0111": {{"process": {NVIM}}},
                "block:01a2-0121": {{"process": {{"foreground": {{"pid": 11, "name": "sleep"}}}}}},
                "block:01a2-0211": {{"process": {{"foreground": {{"pid": 12, "name": "sleep"}}}}}},
                "host": "host-own", "boot": "{boot}",
                "etime": "tde-boot {ps_boot}\r\n   11       01:05\r\n   12       00:09\n"}}"#
        )
    }

    /// This machine's clock, as `/proc` gives it: 1_700_000_000 seconds since the
    /// epoch at boot, `up` seconds ago. Each test names its own boot, so the
    /// process-wide earliest `btime` of one never moves another's.
    fn clock(r: FixtureRunner, boot: &str, up: i64) -> FixtureRunner {
        r.with_file("/proc/stat", "btime 1700000000\n")
            .with_file("/proc/sys/kernel/random/boot_id", &format!("{boot}\n"))
            .with_file("/proc/uptime", &format!("{up}.25 0.00\n"))
    }

    /// Another server's block: its program's start is read on that server's host,
    /// by the one `ps` the batch read runs there for every block, counted back from
    /// this machine's clock. A block whose pid `ps` did not list has none.
    #[test]
    fn a_remote_blocks_start_is_read_on_its_host() {
        let r = listing("-S host-b ").with(
            &remote_batch(),
            CommandOutput::ok(remote_answer("boot-b", "boot-b")),
        );
        let items = rex(clock(r, "rex-remote-start", 1_000), Env::default())
            .on_server("host-b")
            .snapshot()
            .expect("snapshot");
        assert_eq!(
            start_of(&items, "/block:01a2-0111"),
            Some(1_700_001_000 - 65),
            "nvim's start"
        );
        // Pid 11 on another of the server's hosts is another process.
        assert_eq!(start_of(&items, "/block:01a2-0121"), None, "another host");
        // The listing does not say where pid 12 runs.
        assert_eq!(start_of(&items, "/block:01a2-0211"), None, "host unknown");
    }

    /// The `ps` ran on another boot than the server's (its exec landed on another
    /// host), or one of the two could not say: its pids are not the server's, and
    /// no block has a start.
    #[test]
    fn a_ps_on_another_boot_gives_no_start() {
        for (boot, ps_boot) in [("boot-b", "boot-c"), ("boot-b", ""), ("", "boot-b")] {
            let r = listing("-S host-b ").with(
                &remote_batch(),
                CommandOutput::ok(remote_answer(boot, ps_boot)),
            );
            let items = rex(clock(r, "rex-other-boot", 1_000), Env::default())
                .on_server("host-b")
                .snapshot()
                .expect("snapshot");
            assert_eq!(
                start_of(&items, "/block:01a2-0111"),
                None,
                "{boot:?} vs {ps_boot:?}"
            );
        }
    }

    /// A start read again a second later, its age a second more, is the same start;
    /// and an hour's clock step forward on this machine moves neither the clock it
    /// is counted back from nor the start.
    #[test]
    fn a_remote_start_holds_across_reads_and_a_clock_step() {
        let read = |up: i64, btime: i64, etime: &str| {
            let answer = format!(
                r#"{{"block:01a2-0111": {{"process": {NVIM}}}, "host": "host-own", "boot": "b",
                    "etime": "tde-boot b\n   11 {etime}\n"}}"#
            );
            let r = listing("-S host-c ")
                .with(
                    &remote_batch().replace("-S host-b", "-S host-c"),
                    CommandOutput::ok(answer),
                )
                .with_file("/proc/stat", &format!("btime {btime}\n"))
                .with_file("/proc/sys/kernel/random/boot_id", "rex-step\n")
                .with_file("/proc/uptime", &format!("{up}.00 0.00\n"));
            let items = rex(r, Env::default())
                .on_server("host-c")
                .snapshot()
                .expect("snapshot");
            start_of(&items, "/block:01a2-0111")
        };
        assert_eq!(read(1_000, 1_700_000_000, "01:05"), Some(1_700_000_935));
        assert_eq!(read(1_001, 1_700_000_000, "01:05"), Some(1_700_000_935));
        assert_eq!(read(1_002, 1_700_003_600, "01:07"), Some(1_700_000_935));
    }

    /// The batch with `-s` fails (the session ended, or the `ps` overran): it is
    /// read once more without it, and the blocks are still listed, with no start.
    #[test]
    fn a_failed_start_read_still_lists_the_blocks() {
        let batch = format!(r#"{{"block:01a2-0111": {{"process": {NVIM}}}}}"#);
        let plain = format!(
            "rex -S host-b do -e {} blocks={S1} block:01a2-0111,{S1} block:01a2-0121,{S2} block:01a2-0211",
            super::super::rex_poll::BATCH
        );
        let r = listing("-S host-b ")
            .with(
                &remote_batch(),
                CommandOutput::failed(1, "Error: timed out\n"),
            )
            .with(&plain, CommandOutput::ok(&batch));
        let items = rex(r, Env::default())
            .on_server("host-b")
            .snapshot()
            .expect("snapshot");
        let nvim = items
            .iter()
            .find(|i| i.id.as_str().ends_with("/block:01a2-0111"))
            .expect("listed");
        assert_eq!(
            nvim.detail,
            Detail::pane(Some("/path/to/api/src"), Some("nvim")),
            "read by the plain batch"
        );
        assert_eq!(start_of(&items, "/block:01a2-0111"), None);
    }

    #[test]
    fn a_remote_block_whose_host_cannot_say_has_no_start() {
        let batch = format!(r#"{{"block:01a2-0111": {{"process": {NVIM}}}}}"#);
        let r = listing("-S host-b ").with(&remote_batch(), CommandOutput::ok(&batch));
        let items = rex(r, Env::default())
            .on_server("host-b")
            .snapshot()
            .expect("snapshot");
        assert_eq!(start_of(&items, "/block:01a2-0111"), None);
        let items = rex(listing("-S host-b "), Env::default())
            .on_server("host-b")
            .snapshot()
            .expect("snapshot");
        assert_eq!(start_of(&items, "/block:01a2-0111"), None);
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
            Detail::pane(Some("/path/to/api/src"), Some("nvim")),
            "the foreground process wins"
        );
        assert_eq!(
            pane(5),
            Detail::pane(Some("/path/to/api"), Some("sleep")),
            "no foreground falls back to the child"
        );
        let none = Detail::pane(None, None);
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
                &format!("rex block call -s {S2} -b block:01a2-0211 process"),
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
            Detail::pane(Some("/path/to/api/src"), Some("nvim")),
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
    fn active_comes_from_the_last_snapshot_with_no_read_of_its_own() {
        let rx = rex(listing(""), Env::default());
        assert!(rx.active().expect("before").is_empty());
        rx.snapshot().expect("snapshot");
        let ids: Vec<String> = rx
            .active()
            .expect("active")
            .into_iter()
            .map(|i| i.as_str().to_owned())
            .collect();
        assert_eq!(
            ids,
            [
                format!("window:host-a:rex/{S1}/window:01a2-0011"),
                format!("pane:host-a:rex/{S1}/block:01a2-0111"),
            ]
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

    /// `rex block focus` and `rex window focus` move only the server's active window:
    /// the app keeps showing its tab. So a pane in another tab is shown by
    /// `session.select` with the `window_id` of the tab that holds it.
    #[test]
    fn switching_to_a_block_shows_its_tab_then_focuses_it() {
        let r = listing("")
            .with(
                &format!("rex do session.select session_id={S1} window_id=window:01a2-0012"),
                CommandOutput::ok(""),
            )
            .with("rex block focus block:01a2-0121", CommandOutput::ok(""))
            .with("rex window focus window:01a2-0012", CommandOutput::ok(""));
        let x = rex(r, Env::default());
        // The block is in the second tab, not the one Rex has active.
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

    /// A block the window listing does not show still gets its session selected.
    #[test]
    fn switching_to_a_block_in_no_listed_tab_selects_the_session() {
        let r = listing("")
            .with(
                &format!("rex do session.select session_id={S1}"),
                CommandOutput::ok(""),
            )
            .with("rex block focus block:01a2-9999", CommandOutput::ok(""));
        let x = rex(r, Env::default());
        assert_eq!(
            x.switch(&ItemId::new(format!(
                "pane:host-a:rex/{S1}/block:01a2-9999"
            )))
            .expect("block"),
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
    fn tabs_and_blocks_rename_by_id_and_a_blocks_marks_are_kept() {
        let r = FixtureRunner::new()
            .with(
                "rex window rename -s session:01a2-0001 window:01a2-0011 a;b $(x)",
                CommandOutput::ok(""),
            )
            .with(
                "rex block inspect block:01a2-0111 --json",
                CommandOutput::ok(r#"{"block_id": "block:01a2-0111", "label": "shell"}"#),
            )
            .with(
                "rex block rename -s session:01a2-0001 block:01a2-0111 logs",
                CommandOutput::ok(""),
            )
            .with(
                "rex block inspect block:01a2-0122 --json",
                CommandOutput::ok(r#"{"block_id": "block:01a2-0122", "label": "tde · nav (dev)"}"#),
            );
        let x = rex(r, Env::default());
        let tab = ItemId::new("window:host-a:rex/session:01a2-0001/window:01a2-0011");
        assert_eq!(x.rename(&tab, "a;b $(x)").expect("tab"), tab, "ids survive");
        let block = ItemId::new("pane:host-a:rex/session:01a2-0001/block:01a2-0111");
        assert_eq!(x.rename(&block, "logs").expect("block"), block);
        // A label that reads as tde's marks would make the user's block tde's own.
        let err = x.rename(&block, "tde · nav").expect_err("a mark");
        assert!(matches!(err, AdapterError::Refused { .. }), "{err}");
        // tde's own block keeps the label its marks are in.
        let ours = ItemId::new("pane:host-a:rex/session:01a2-0001/block:01a2-0122");
        let err = x.rename(&ours, "logs").expect_err("tde's block");
        assert!(err.to_string().contains("tde's marks"), "{err}");
        for bad in ["", "-x", "a\nb"] {
            let err = x.rename(&block, bad).expect_err("bad");
            assert!(
                matches!(err, AdapterError::BadName { .. }),
                "{bad:?}: {err}"
            );
        }
    }

    #[test]
    fn open_pane_runs_a_block_in_the_session_or_the_focused_one() {
        let out =
            r#"{"window_id": "window:01a2-0041", "block_ids": ["block:01a2-0411"], "revision": 2}"#;
        let r = FixtureRunner::new()
            .with(
                "rex run --cwd /path/to/web --focus=false --json -s session:01a2-0003 -- claude --resume u-1",
                CommandOutput::ok(out),
            )
            .with(
                "rex run --cwd /path/to/web --focus=false --json -- claude --resume u-1",
                CommandOutput::ok(out),
            )
            .with(
                "rex block inspect block:01a2-0411 --json",
                CommandOutput::ok(r#"{"block_id": "block:01a2-0411", "session_id": "session:01a2-0009"}"#),
            );
        let x = rex(r, Env::default());
        let argv = ["claude", "--resume", "u-1"].map(str::to_owned);
        let session = ItemId::new("session:host-a:rex/session:01a2-0003");
        assert_eq!(
            x.open_pane(Some(&session), "/path/to/web", &argv)
                .expect("in the session")
                .as_str(),
            "pane:host-a:rex/session:01a2-0003/block:01a2-0411"
        );
        // No session: Rex puts it in the focused one, and says which.
        assert_eq!(
            x.open_pane(None, "/path/to/web", &argv)
                .expect("in the focused session")
                .as_str(),
            "pane:host-a:rex/session:01a2-0009/block:01a2-0411"
        );
        let err = x
            .open_pane(
                Some(&ItemId::new(format!("session:host-a:tmux/{S1}"))),
                "/x",
                &argv,
            )
            .expect_err("foreign");
        assert!(matches!(err, AdapterError::Foreign { .. }), "{err}");
    }

    /// No program: the user's login shell, which `rex run` needs named.
    #[test]
    fn open_pane_with_no_program_runs_the_users_shell() {
        let shell = std::env::var("SHELL")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "sh".to_owned());
        let r = FixtureRunner::new().with(
            &format!(
                "rex run --cwd /path/to/web --focus=false --json -s session:01a2-0003 -- {shell} -l"
            ),
            CommandOutput::ok(r#"{"block_ids": ["block:01a2-0412"]}"#),
        );
        let session = ItemId::new("session:host-a:rex/session:01a2-0003");
        assert_eq!(
            rex(r, Env::default())
                .open_pane(Some(&session), "/path/to/web", &[])
                .expect("a shell")
                .as_str(),
            "pane:host-a:rex/session:01a2-0003/block:01a2-0412"
        );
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
    fn leaving_a_float_minimizes_the_layer_this_block_is_in() {
        let set = serde_json::json!({
            "session_id": S1, "layer_id": "layer:3", "state": "minimized",
        })
        .to_string();
        let r = FixtureRunner::new()
            .with(
                &format!("rex api call -s {S1} session.view"),
                CommandOutput::ok(S1_WINDOWS),
            )
            .with(
                &format!("rex api call -s {S1} session.set_layer_state {set}"),
                CommandOutput::ok("{}"),
            );
        let env = |block: &str| Env {
            rex_session: Some(S1.to_owned()),
            rex_block: Some(block.to_owned()),
            ..Env::default()
        };
        assert!(
            rex(r.clone(), env("block:01a2-0122"))
                .leave_float()
                .expect("left")
        );
        // A block in the window's layout is in no float: nothing to hide.
        assert!(!rex(r, env("block:01a2-0111")).leave_float().expect("tiled"));
        assert!(
            !rex(FixtureRunner::new(), Env::default())
                .leave_float()
                .expect("outside")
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
    fn split_opens_after_the_block_tde_runs_in() {
        let f = Float {
            title: "tde · lazygit".to_owned(),
            command: ["sh", "-c", "lazygit -p '/path/to/api'"]
                .map(str::to_owned)
                .into(),
            cwd: Some("/path/to/api".to_owned()),
            cols: None,
            ..Float::default()
        };
        let json = place::rex_split(&f, S2, "block:01a2-0411");
        let r = FixtureRunner::new()
            .with(
                &format!("rex api call -s {S2} session.view"),
                CommandOutput::ok("{}"),
            )
            .with(
                &format!("rex api call -s {S2} session.new_split {json}"),
                CommandOutput::ok("{\"block_ids\":[\"block:2\"]}"),
            );
        let env = Env {
            rex_session: Some(S2.to_owned()),
            rex_block: Some("block:01a2-0411".to_owned()),
            ..Env::default()
        };
        rex(r, env).split(&f).expect("split");
        let err = rex(FixtureRunner::new(), Env::default())
            .split(&f)
            .expect_err("outside Rex");
        assert!(err.to_string().contains("outside a Rex session"), "{err}");
    }

    #[test]
    fn float_opens_a_floating_layer_in_the_session_tde_runs_in() {
        let f = Float {
            title: "tde · portal".to_owned(),
            command: ["tde", "portal"].map(str::to_owned).into(),
            cwd: None,
            cols: Some(120),
            ..Float::default()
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
    fn an_action_on_another_server_opens_through_its_api_with_dash_s() {
        let f = Float {
            title: "tde · top".to_owned(),
            command: ["sh", "-c", "top"].map(str::to_owned).into(),
            cwd: Some("/path/to/api".to_owned()),
            cols: None,
            ..Float::default()
        };
        let layer = place::rex_layer(&f, S2);
        let split = place::rex_split(&f, S2, "block:7");
        let focused = place::rex_split(&f, S2, "block:b");
        let r = FixtureRunner::new()
            .with(
                &format!("rex -S host-b api call -s {S2} session.new_layer {layer}"),
                CommandOutput::ok("{\"layer_id\":\"layer:1\"}"),
            )
            .with(
                &format!("rex -S host-b api call -s {S2} session.new_split {split}"),
                CommandOutput::ok("{}"),
            )
            .with(
                &format!("rex -S host-b api call -s {S2} session.view"),
                CommandOutput::ok(
                    r#"{"active_window_id":"w1","windows":[{"window_id":"w1",
                    "focused_block_id":"block:b"}]}"#,
                ),
            )
            .with(
                &format!("rex -S host-b api call -s {S2} session.new_split {focused}"),
                CommandOutput::ok("{}"),
            );
        open_on_server(&r, "host-b", S2, None, &f, false).expect("layer");
        open_on_server(&r, "host-b", S2, Some("block:7"), &f, true).expect("split");
        open_on_server(&r, "host-b", S2, None, &f, true).expect("split by focus");
        // The command is the argv itself, in the JSON: no shell line.
        let v: Value = serde_json::from_str(&layer).expect("json");
        assert_eq!(v["layout"]["block"]["options"]["command"][2], "top");
        assert_eq!(v["layout"]["block"]["options"]["cwd"], "/path/to/api");
        for (server, session) in [("-oX", S2), ("host-b", "-s"), ("", S2)] {
            assert!(
                open_on_server(&FixtureRunner::new(), server, session, None, &f, false).is_err(),
                "{server:?} {session:?}"
            );
        }
    }

    #[test]
    fn host_labels_never_start_a_server() {
        let r = FixtureRunner::new().with(
            "rex hosts --json --autostart=false",
            CommandOutput::ok(r#"{"hosts": [{"label": "host-b"}, {"name": "host-c"}]}"#),
        );
        assert_eq!(host_labels(&r).expect("labels"), ["host-b", "host-c"]);
    }

    #[test]
    fn float_outside_a_rex_session_is_unsupported() {
        let f = Float {
            title: "tde · portal".to_owned(),
            command: ["tde", "portal"].map(str::to_owned).into(),
            cwd: None,
            cols: Some(120),
            ..Float::default()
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

    // macOS: Rex names root's `/usr/bin/login` with no cwd.
    const LOGIN_A: &str = r#"{"last_exit": null,
      "child": {"pid": 500, "user_id": 0, "user": "root", "name": "login", "path": "/usr/bin/login"},
      "foreground": {"pid": 500, "user_id": 0, "user": "root", "name": "login", "path": "/usr/bin/login"},
      "home": "/path/to/home"}"#;
    const LOGIN_B: &str = r#"{"last_exit": null,
      "child": {"pid": 600, "name": "login", "path": "/usr/bin/login"},
      "foreground": null}"#;
    const PS: &str = "    1     0 Ss   /sbin/launchd
  500     1 Ss+  /usr/bin/login
  501   500 Ss   /bin/zsh
  502   501 S+   nvim
  504   502 S+   node
  503   501 S    /path/to/a tool with spaces
  600     1 Ss+  /usr/bin/login
  601   600 Ss+  -zsh
";
    const PS_ARGS: &str = "ps -A -o pid=,ppid=,stat=,comm=";

    fn login_listing(prefix: &str) -> FixtureRunner {
        let k = |rest: &str| format!("rex {prefix}{rest}");
        listing(prefix)
            .with(
                &k(&format!("block call -s {S2} -b block:01a2-0211 process")),
                CommandOutput::ok(LOGIN_A),
            )
            .with(
                &k(&format!("block call -s {S1} -b block:01a2-0121 process")),
                CommandOutput::ok(LOGIN_B),
            )
            .with(PS_ARGS, CommandOutput::ok(PS))
            // Only nvim's cwd is readable; lsof says so with exit 1.
            .with(
                "lsof -a -d cwd -p 601,502 -Fpn",
                CommandOutput {
                    code: Some(1),
                    stdout: "p502\nfcwd\nn/path/to/web\n".to_owned(),
                    stderr: String::new(),
                },
            )
    }

    fn pane_of(items: &[Item], block: &str) -> (Option<String>, Option<String>) {
        let item = items
            .iter()
            .find(|i| i.id.as_str().ends_with(block))
            .expect("block listed");
        match &item.detail {
            Detail::Pane { cwd, command, .. } => (cwd.clone(), command.clone()),
            other => panic!("not a pane: {other:?}"),
        }
    }

    #[test]
    fn a_block_under_macos_login_shows_the_process_below_it() {
        // One ps and one lsof for both blocks, in the order they are listed.
        let items = rex(login_listing(""), Env::default())
            .snapshot()
            .expect("snapshot");
        assert_eq!(
            pane_of(&items, "block:01a2-0211"),
            (Some("/path/to/web".to_owned()), Some("nvim".to_owned())),
            "the foreground job under login, not its children, with its cwd"
        );
        assert_eq!(
            pane_of(&items, "block:01a2-0121"),
            (None, Some("zsh".to_owned())),
            "a cwd lsof cannot read leaves the name"
        );
        assert_eq!(
            pane_of(&items, "block:01a2-0111"),
            (Some("/path/to/api/src".to_owned()), Some("nvim".to_owned())),
            "a block Rex reports fully is left alone"
        );
    }

    #[test]
    fn login_is_kept_when_ps_fails_or_the_server_is_remote() {
        let k = |rest: &str| format!("rex {rest}");
        let r = listing("").with(
            &k(&format!("block call -s {S2} -b block:01a2-0211 process")),
            CommandOutput::ok(LOGIN_A),
        );
        let items = rex(r, Env::default()).snapshot().expect("snapshot");
        assert_eq!(
            pane_of(&items, "block:01a2-0211"),
            (None, Some("login".to_owned()))
        );
        let remote = Rex::new(
            login_listing("-S host-b "),
            HostId::new("host-b"),
            Profile::Personal,
            Env::default(),
        )
        .on_server("host-b");
        let items = remote.snapshot().expect("snapshot");
        assert_eq!(
            pane_of(&items, "block:01a2-0211"),
            (None, Some("login".to_owned())),
            "a remote server's processes are not this machine's"
        );
    }

    #[test]
    fn ps_lines_parse_with_spaces_in_the_command() {
        let procs: Vec<Ps> = PS.lines().filter_map(parse_ps).collect();
        assert_eq!(procs.len(), 8);
        assert_eq!(
            procs[5],
            Ps {
                pid: 503,
                ppid: 501,
                stat: "S".to_owned(),
                comm: "/path/to/a tool with spaces".to_owned(),
            }
        );
        assert_eq!(parse_ps(""), None);
        assert_eq!(parse_ps("  12 1 S"), None, "no command");
        assert_eq!(parse_ps("x 1 S sh"), None);
    }

    #[test]
    fn below_login_is_the_nearest_foreground_process() {
        let procs: Vec<Ps> = PS.lines().filter_map(parse_ps).collect();
        assert_eq!(below(&procs, 500).map(|p| p.pid), Some(502));
        assert_eq!(below(&procs, 600).map(|p| p.pid), Some(601));
        assert_eq!(below(&procs, 999), None, "a login that is gone");
        // No foreground process: login's first child.
        let quiet: Vec<Ps> = ["500 1 Ss /usr/bin/login", "501 500 Ss /bin/zsh"]
            .into_iter()
            .filter_map(parse_ps)
            .collect();
        assert_eq!(below(&quiet, 500).map(|p| p.pid), Some(501));
        // A cycle in a garbled listing ends.
        let cycle: Vec<Ps> = ["7 8 S+ a", "8 7 S+ b"]
            .into_iter()
            .filter_map(parse_ps)
            .collect();
        assert!(below(&cycle, 7).is_some());
    }

    #[test]
    fn program_names_and_lsof_output() {
        assert_eq!(program("/bin/zsh"), "zsh");
        assert_eq!(program("-zsh"), "zsh");
        assert_eq!(program("claude"), "claude");
        let cwds = parse_lsof("p1\nfcwd\nn/path/to/a\np2\nfcwd\nn/path/to/b\nn/ignored\n");
        assert_eq!(cwds.get(&1).map(String::as_str), Some("/path/to/a"));
        assert_eq!(cwds.get(&2).map(String::as_str), Some("/path/to/b"));
        assert!(parse_lsof("").is_empty());
    }

    /// The poller's load, counted against a fake Rex: `sessions` sessions of
    /// `blocks` terminal blocks each, every `rex` it runs counted by what it asks.
    mod poll_load {
        use std::collections::HashMap;
        use std::io;
        use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};

        use super::*;
        use crate::mux::rex_poll::{self, FOCUSED_TTL, RexCache};
        use std::sync::atomic::AtomicBool;

        #[derive(Default)]
        struct Fake {
            sessions: usize,
            blocks: usize,
            /// A Rex too old for `rex do -e`.
            no_batch: bool,
            calls: Mutex<HashMap<&'static str, usize>>,
            /// The `blocks=` argument of each batch.
            batches: Mutex<Vec<String>>,
            running: AtomicUsize,
            most: AtomicUsize,
            /// Rex not answering: every call fails.
            down: AtomicBool,
            /// A batch that reaches no session: every block an error.
            batch_errors: bool,
            /// How long a batch takes.
            batch_ms: u64,
            /// Another nav's read of `ls`, landing in this cache while a session
            /// is killed.
            racing: Mutex<Option<RexCache>>,
            /// Every `rex block call` fails: the block's program has exited.
            calls_fail: bool,
            /// The cache's clock, moved on by each batch as long as it takes.
            clock: Option<Arc<AtomicU64>>,
        }

        fn session(i: usize) -> String {
            format!("session:0000-{i:04}")
        }

        fn block(s: usize, b: usize) -> String {
            format!("block:{s:04}-{b:04}")
        }

        fn process(b: &str) -> String {
            format!(r#"{{"foreground": {{"pid": 7, "name": "sh", "cwd": "/path/to/{b}"}}}}"#)
        }

        impl Fake {
            fn new(sessions: usize, blocks: usize) -> Arc<Self> {
                Arc::new(Self {
                    sessions,
                    blocks,
                    ..Self::default()
                })
            }

            fn count(&self, what: &'static str) {
                *self.calls.lock().expect("lock").entry(what).or_default() += 1;
            }

            fn calls(&self, what: &str) -> usize {
                self.calls
                    .lock()
                    .expect("lock")
                    .get(what)
                    .copied()
                    .unwrap_or(0)
            }

            fn total(&self) -> usize {
                self.calls.lock().expect("lock").values().sum()
            }

            fn answer(&self, args: &[&str]) -> CommandOutput {
                if self.down.load(Ordering::SeqCst) {
                    self.count("down");
                    return CommandOutput::failed(1, "Error: no server\n");
                }
                match args {
                    ["kill", _] => {
                        self.count("kill");
                        if let Some(c) = self.racing.lock().expect("lock").as_ref() {
                            c.keep_listing(
                                &["ls", "--json", "--short=false"],
                                r#"{"sessions": []}"#,
                                c.since(),
                            );
                        }
                        CommandOutput::ok("")
                    }
                    ["ls", ..] => {
                        self.count("ls");
                        let list: Vec<String> = (0..self.sessions)
                            .map(|i| format!(r#"{{"session_id": "{}"}}"#, session(i)))
                            .collect();
                        CommandOutput::ok(format!(r#"{{"sessions": [{}]}}"#, list.join(",")))
                    }
                    ["window", "ls", "-s", s, ..] => {
                        self.count("window ls");
                        let i: usize = s
                            .rsplit('-')
                            .next()
                            .and_then(|n| n.parse().ok())
                            .expect("session number");
                        let blocks: Vec<String> = (0..self.blocks)
                            .map(|b| {
                                format!(
                                    r#"{{"block_id": "{}", "creator_name": "{TERMINAL}"}}"#,
                                    block(i, b)
                                )
                            })
                            .collect();
                        CommandOutput::ok(format!(
                            r#"{{"active_window_id": "window:{i}", "windows": [
                              {{"window_id": "window:{i}", "focused_block_id": "{}",
                                "layers": [{{"blocks": [{}]}}]}}]}}"#,
                            block(i, 0),
                            blocks.join(",")
                        ))
                    }
                    ["do", "-e", script, arg] if *script == rex_poll::BATCH => {
                        self.count("do");
                        if self.no_batch {
                            return CommandOutput::failed(
                                1,
                                "Error: unknown shorthand flag: 'e'\n",
                            );
                        }
                        std::thread::sleep(std::time::Duration::from_millis(self.batch_ms));
                        if let Some(clock) = &self.clock {
                            clock.fetch_add(100, Ordering::SeqCst);
                        }
                        let list = arg.strip_prefix("blocks=").expect("blocks=");
                        if self.batch_errors {
                            let out: Vec<String> = list
                                .split(',')
                                .map(|p| {
                                    let b = p.split(' ').nth(1).expect("block");
                                    format!(r#""{b}": {{"error": "stream is not attached (status=409)"}}"#)
                                })
                                .collect();
                            return CommandOutput::ok(format!("{{{}}}", out.join(",")));
                        }
                        self.batches.lock().expect("lock").push(list.to_owned());
                        let out: Vec<String> = list
                            .split(',')
                            .map(|p| {
                                let b = p.split(' ').nth(1).expect("block");
                                format!(
                                    r#""{b}": {{"process": {}, "title": {{"title": "{b} work"}}}}"#,
                                    process(b)
                                )
                            })
                            .collect();
                        CommandOutput::ok(format!("{{{}}}", out.join(",")))
                    }
                    ["block", "call", "-s", _, "-b", b, method] => {
                        self.count("block call");
                        if self.calls_fail {
                            return CommandOutput::failed(1, "Error: block has no process\n");
                        }
                        let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
                        self.most.fetch_max(now, Ordering::SeqCst);
                        std::thread::sleep(std::time::Duration::from_millis(2));
                        self.running.fetch_sub(1, Ordering::SeqCst);
                        match *method {
                            "process" => CommandOutput::ok(process(b)),
                            _ => CommandOutput::ok(format!(r#"{{"title": "{b} work"}}"#)),
                        }
                    }
                    other => panic!("unexpected rex {other:?}"),
                }
            }
        }

        #[derive(Clone)]
        struct Counting(Arc<Fake>);

        impl Runner for Counting {
            fn run(&self, program: &str, args: &[&str]) -> io::Result<CommandOutput> {
                // When the blocks' programs started: one `ps` a refresh, not Rex's
                // load, and no answer here.
                if program == "ps" {
                    return Ok(CommandOutput::failed(1, ""));
                }
                assert_eq!(program, "rex");
                Ok(self.0.answer(args))
            }

            fn read(&self, path: &str) -> io::Result<String> {
                Err(io::Error::new(io::ErrorKind::NotFound, path.to_owned()))
            }
        }

        fn temp(name: &str) -> std::path::PathBuf {
            let dir =
                std::env::temp_dir().join(format!("tde-rexpoll-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            dir
        }

        fn nav(fake: &Arc<Fake>, cache: Option<RexCache>) -> Rex<Counting> {
            Rex::new(
                Counting(Arc::clone(fake)),
                HostId::new("host-a"),
                Profile::Personal,
                Env::default(),
            )
            .with_cache(cache)
        }

        fn cwd_of(items: &[Item], s: usize, b: usize) -> Option<String> {
            let key = format!("pane:host-a:rex/{}/{}", session(s), block(s, b));
            items
                .iter()
                .find(|i| i.id.as_str() == key)
                .and_then(|i| match &i.detail {
                    Detail::Pane { cwd, .. } => cwd.clone(),
                    _ => None,
                })
        }

        const SESSIONS: usize = 3;
        const BLOCKS: usize = 8;
        const NAVS: usize = 6;

        /// What one refresh cost before the poller: `ls`, a `window ls` per
        /// session, and `process` and `title` per block.
        const BEFORE_PER_NAV: usize = 1 + SESSIONS + 2 * SESSIONS * BLOCKS;

        #[test]
        fn one_refresh_reads_every_block_in_one_rex() {
            let fake = Fake::new(SESSIONS, BLOCKS);
            let items = nav(&fake, None).snapshot().expect("snapshot");
            assert_eq!(fake.calls("block call"), 0);
            assert_eq!(fake.calls("do"), 1);
            assert_eq!(fake.total(), 1 + SESSIONS + 1, "O(sessions), not O(blocks)");
            assert_eq!(
                cwd_of(&items, 2, 7).as_deref(),
                Some("/path/to/block:0002-0007")
            );
            let title = items.iter().find_map(|i| match &i.detail {
                Detail::Pane { title, .. } => title.clone(),
                _ => None,
            });
            assert!(title.is_some_and(|t| t.ends_with(" work")));
        }

        #[test]
        fn many_navs_cost_about_one() {
            let fake = Fake::new(SESSIONS, BLOCKS);
            let dir = temp("navs");
            let cache = RexCache::new(&dir, None).with_clock(|| 1_000_000);
            for _ in 0..NAVS {
                let items = nav(&fake, Some(cache.clone()))
                    .snapshot()
                    .expect("snapshot");
                assert_eq!(
                    cwd_of(&items, 1, 3).as_deref(),
                    Some("/path/to/block:0001-0003")
                );
            }
            let after = fake.total();
            let before = NAVS * BEFORE_PER_NAV;
            eprintln!(
                "{NAVS} navs, {SESSIONS} sessions x {BLOCKS} blocks: before {before} rex, after {after}"
            );
            assert_eq!(
                after,
                1 + SESSIONS + 1,
                "the first nav reads; the others share it"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn only_expired_blocks_are_read_again() {
            let fake = Fake::new(SESSIONS, BLOCKS);
            let dir = temp("ttl");
            let now = Arc::new(AtomicU64::new(1_000_000));
            let t = Arc::clone(&now);
            let cache = RexCache::new(&dir, None).with_clock(move || t.load(Ordering::SeqCst));
            nav(&fake, Some(cache.clone()))
                .snapshot()
                .expect("snapshot");
            now.fetch_add(
                u64::try_from(FOCUSED_TTL.as_millis()).expect("ms") + 1,
                Ordering::SeqCst,
            );
            nav(&fake, Some(cache)).snapshot().expect("snapshot");
            let batches = fake.batches.lock().expect("lock").clone();
            assert_eq!(batches.len(), 2);
            // Past the focused block's time to live, not the others': only each
            // session's focused block is read again.
            let again: Vec<String> = (0..SESSIONS)
                .map(|s| format!("{} {}", session(s), block(s, 0)))
                .collect();
            assert_eq!(batches[1], again.join(","));
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn an_old_rex_reads_block_by_block_two_at_a_time_and_caches() {
            let fake = Arc::new(Fake {
                sessions: SESSIONS,
                blocks: BLOCKS,
                no_batch: true,
                ..Fake::default()
            });
            let dir = temp("old");
            let cache = RexCache::new(&dir, None).with_clock(|| 1_000_000);
            let items = nav(&fake, Some(cache.clone()))
                .snapshot()
                .expect("snapshot");
            assert_eq!(
                cwd_of(&items, 0, 5).as_deref(),
                Some("/path/to/block:0000-0005")
            );
            assert_eq!(fake.calls("block call"), 2 * SESSIONS * BLOCKS);
            assert!(fake.most.load(Ordering::SeqCst) <= rex_poll::PARALLEL);
            let first = fake.total();
            for _ in 1..NAVS {
                nav(&fake, Some(cache.clone()))
                    .snapshot()
                    .expect("snapshot");
            }
            assert_eq!(fake.total(), first, "the other navs read the cache");
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn a_change_is_seen_on_the_next_read() {
            let fake = Fake::new(1, 1);
            let dir = temp("change");
            let cache = RexCache::new(&dir, None).with_clock(|| 1_000_000);
            let n = nav(&fake, Some(cache));
            n.snapshot().expect("snapshot");
            n.snapshot().expect("snapshot");
            assert_eq!(fake.calls("ls"), 1);
            n.poll.changed();
            n.snapshot().expect("snapshot");
            assert_eq!(fake.calls("ls"), 2);
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn navs_reading_at_once_read_each_thing_once() {
            let fake = Arc::new(Fake {
                sessions: SESSIONS,
                blocks: BLOCKS,
                batch_ms: 100,
                ..Fake::default()
            });
            let dir = temp("together");
            let cache = RexCache::new(&dir, None);
            let start = Arc::new(std::sync::Barrier::new(NAVS));
            let navs: Vec<_> = (0..NAVS)
                .map(|_| {
                    let (fake, cache, start) =
                        (Arc::clone(&fake), cache.clone(), Arc::clone(&start));
                    std::thread::spawn(move || {
                        start.wait();
                        nav(&fake, Some(cache)).snapshot().expect("snapshot")
                    })
                })
                .collect();
            for n in navs {
                let items = n.join().expect("nav");
                assert_eq!(
                    cwd_of(&items, 2, 4).as_deref(),
                    Some("/path/to/block:0002-0004")
                );
            }
            assert_eq!(fake.calls("do"), 1, "one batch for every nav");
            assert_eq!(fake.calls("ls"), 1);
            assert_eq!(fake.calls("window ls"), SESSIONS);
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn a_rex_that_is_down_is_not_asked_again_by_every_nav() {
            let fake = Fake::new(SESSIONS, BLOCKS);
            fake.down.store(true, Ordering::SeqCst);
            let dir = temp("down");
            let cache = RexCache::new(&dir, None).with_clock(|| 1_000_000);
            for _ in 0..NAVS {
                let failed = nav(&fake, Some(cache.clone())).snapshot();
                assert!(failed.is_err_and(|e| e.to_string().contains("no server")));
            }
            assert_eq!(
                fake.calls("down"),
                1,
                "backed off: the others answer from the cache"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn a_batch_that_reaches_no_session_falls_back_to_block_calls() {
            let fake = Arc::new(Fake {
                sessions: 1,
                blocks: 2,
                batch_errors: true,
                ..Fake::default()
            });
            let dir = temp("errors");
            let cache = RexCache::new(&dir, None).with_clock(|| 1_000_000);
            let items = nav(&fake, Some(cache)).snapshot().expect("snapshot");
            assert_eq!(
                cwd_of(&items, 0, 1).as_deref(),
                Some("/path/to/block:0000-0001")
            );
            assert_eq!(fake.calls("block call"), 4, "process and title for each");
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn a_listing_read_during_a_change_is_dropped_after_it() {
            let fake = Fake::new(1, 1);
            let dir = temp("race");
            let cache = RexCache::new(&dir, None).with_clock(|| 1_000_000);
            *fake.racing.lock().expect("lock") = Some(cache.clone());
            let n = nav(&fake, Some(cache));
            n.snapshot().expect("snapshot");
            n.kill(&ItemId::new(format!("session:host-a:rex/{}", session(0))))
                .expect("kill");
            n.snapshot().expect("snapshot");
            assert_eq!(
                fake.calls("ls"),
                2,
                "the listing read during the kill is not kept"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn a_block_that_cannot_answer_does_not_fail_the_listing() {
            // One block whose program has exited: the batch answers it with an
            // error, and so does each `rex block call`.
            let now = Arc::new(AtomicU64::new(1_000_000));
            let fake = Arc::new(Fake {
                sessions: 1,
                blocks: 1,
                batch_errors: true,
                calls_fail: true,
                clock: Some(Arc::clone(&now)),
                ..Fake::default()
            });
            let dir = temp("no-block");
            let t = Arc::clone(&now);
            let cache = RexCache::new(&dir, None).with_clock(move || t.load(Ordering::SeqCst));
            let n = nav(&fake, Some(cache));
            let first = n.snapshot().expect("first snapshot");
            assert!(
                first
                    .iter()
                    .any(|i| matches!(i.detail, Detail::Pane { .. }))
            );
            assert_eq!(cwd_of(&first, 0, 0), None, "listed without a cwd");
            // The listing has expired; the failed block read is still recent.
            now.fetch_add(1_950, Ordering::SeqCst);
            let second = n.snapshot().expect("second snapshot");
            assert!(
                second
                    .iter()
                    .any(|i| matches!(i.detail, Detail::Pane { .. }))
            );
            assert_eq!(fake.calls("ls"), 2, "the listing is read again");
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn a_cache_that_cannot_be_locked_warns_once() {
            let fake = Fake::new(SESSIONS, BLOCKS);
            let dir = temp("unlockable");
            std::fs::create_dir_all(&dir).expect("dir");
            let base = dir.join("file");
            std::fs::write(&base, "").expect("file");
            let n = nav(&fake, Some(RexCache::new(&base, None)));
            let items = n.snapshot().expect("snapshot");
            assert_eq!(
                cwd_of(&items, 1, 3).as_deref(),
                Some("/path/to/block:0001-0003")
            );
            let warnings = n.warnings();
            assert_eq!(warnings.len(), 1, "{warnings:?}");
            assert!(warnings[0].to_string().contains("without sharing"));
            n.snapshot().expect("snapshot");
            assert_eq!(n.warnings().len(), 1, "one a snapshot");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
