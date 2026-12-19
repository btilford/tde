//! The pane tree a surface reads: from the daemon when one answers (`get panes`),
//! else from a poller of its own (ADR "IPC push contract" §7).
//!
//! Both hosts run the same [`MuxPoller`] over the same [`read_tree`]: the daemon one
//! per multiplexer server, shared by every surface; a surface without a daemon one
//! per multiplexer in-process, at [`FALLBACK_EVERY`]. So N surfaces connected to the
//! daemon cost about one surface's reads, and a surface on its own costs what it
//! did, with its reads in one tick (rows and status bar) shared.
//!
//! Only reads move. What acts on a multiplexer (switch, open or close a nav, focus,
//! toggle) still calls it directly.
//!
//! This module also turns a tree into the wire's [`MuxSession`]s and back into
//! items, so a surface reading from the daemon sees the items it would have read
//! itself.

use std::sync::Arc;
use std::time::Duration;

use tde_adapters::AdapterError;
use tde_adapters::mux::poll::{MuxPoller, Tree, read_tree};
use tde_adapters::mux::{Env, Mux};
use tde_core::{Detail, EntityKind, HostId, Item, ItemId, MuxKind, Profile};
use tde_proto::ipc::{MuxPane, MuxSession, MuxWindow};

/// How long a surface without a daemon keeps a read of its multiplexer: about the
/// fastest any surface re-reads its rows.
pub(crate) const FALLBACK_EVERY: Duration = Duration::from_secs(1);

/// How often the daemon re-reads a multiplexer server someone asks for.
pub(crate) const DAEMON_EVERY: Duration = Duration::from_secs(1);

/// The oldest daemon tree a surface takes its focus from, in whole seconds: twice
/// the daemon's interval, to allow for a read in flight and `at`'s rounding. An
/// older one is a server the daemon backs off from (slow or failing), and focus
/// must follow the user's switch at once, so the surface asks the multiplexer.
const FOCUS_MAX_AGE: i64 = 2 * DAEMON_EVERY.as_secs() as i64;

/// What a surface read of its multiplexer.
#[derive(Debug)]
pub(crate) struct Read {
    /// The sessions, windows and panes.
    pub items: Vec<Item>,
    /// What the read skipped past.
    pub warnings: Vec<Arc<AdapterError>>,
    /// Set when the daemon answered: the active windows and panes, from which the
    /// current session and focus are known with no read of the multiplexer.
    pub active: Option<Vec<ItemId>>,
    /// Set when the daemon answered: when it read the tree, seconds since the Unix
    /// epoch.
    pub at: Option<i64>,
}

/// The tree of `kind` for a surface: the daemon's when it serves this surface's
/// server of `kind`, else read through `reader` by this process's own poller.
pub(crate) fn read(kind: MuxKind, env: &Env, reader: &dyn Mux) -> Result<Read, Arc<AdapterError>> {
    if let Ok(got) = from_daemon(kind, env) {
        return Ok(got);
    }
    let polled = in_process(kind).get(|| read_tree(reader, false));
    let tree = polled.answer?;
    Ok(Read {
        items: tree.items.clone(),
        warnings: shared(&tree),
        active: None,
        at: None,
    })
}

/// The tree of `reader` read now, past every cache.
pub(crate) fn read_now(reader: &dyn Mux) -> Result<Read, Arc<AdapterError>> {
    let tree = read_tree(reader, false).map_err(Arc::new)?;
    Ok(Read {
        items: tree.items,
        warnings: tree.warnings.into_iter().map(Arc::new).collect(),
        active: None,
        at: None,
    })
}

/// The pane the user is in now, for a surface whose own pane is `own`: from the
/// daemon's tree when it serves this server (the active pane of the active window
/// of the session `own` is in), else `ask` the multiplexer.
pub(crate) fn focused(
    kind: MuxKind,
    env: &Env,
    own: Option<ItemId>,
    ask: impl FnOnce() -> Result<Option<ItemId>, AdapterError>,
) -> Result<Option<ItemId>, AdapterError> {
    if matches!(kind, MuxKind::Tmux | MuxKind::Rex)
        && let Some(own) = &own
        && let Ok(read) = from_daemon(kind, env)
        && let Some(focus) = focus_from(&read, own, crate::unix_now())
    {
        return Ok(focus);
    }
    ask()
}

/// The focus a daemon tree gives for `own` at `now`, or `None` when the surface
/// should ask the multiplexer instead: a tree that is not the daemon's, is older
/// than [`FOCUS_MAX_AGE`], carries warnings (it may be the read before a failing
/// one), or does not hold `own` yet (a pane just opened).
pub(crate) fn focus_from(read: &Read, own: &ItemId, now: i64) -> Option<Option<ItemId>> {
    let active = read.active.as_ref()?;
    let at = read.at?;
    if now.saturating_sub(at) > FOCUS_MAX_AGE
        || !read.warnings.is_empty()
        || session_of(&read.items, own).is_none()
    {
        return None;
    }
    Some(focus_in(&read.items, active, own))
}

/// The session holding `own` in `items`, and its active window's active pane.
pub(crate) fn focus_in(items: &[Item], active: &[ItemId], own: &ItemId) -> Option<ItemId> {
    let session = session_of(items, own)?;
    let window = items.iter().find(|i| {
        matches!(i.detail, Detail::Window { .. })
            && i.parents.contains(&session)
            && active.contains(&i.id)
    })?;
    items
        .iter()
        .find(|i| {
            matches!(i.detail, Detail::Pane { .. })
                && i.parents.contains(&window.id)
                && active.contains(&i.id)
        })
        .map(|i| i.id.clone())
}

/// The session `pane` is in: its window's parent.
pub(crate) fn session_of(items: &[Item], pane: &ItemId) -> Option<ItemId> {
    let parent = |id: &ItemId| {
        items
            .iter()
            .find(|i| &i.id == id)
            .and_then(|i| i.parents.first().cloned())
    };
    parent(&parent(pane)?)
}

fn shared(tree: &Tree) -> Vec<Arc<AdapterError>> {
    tree.warnings
        .iter()
        .map(|e| Arc::new(clone_error(e)))
        .collect()
}

/// An [`AdapterError`] again, for a warning read once and reported on every read
/// that shares it. An I/O error keeps its kind and text.
fn clone_error(e: &AdapterError) -> AdapterError {
    match e {
        AdapterError::Spawn { program, source } => AdapterError::Spawn {
            program: program.clone(),
            source: std::io::Error::new(source.kind(), source.to_string()),
        },
        AdapterError::Failed {
            program,
            code,
            stderr,
        } => AdapterError::Failed {
            program: program.clone(),
            code: *code,
            stderr: stderr.clone(),
        },
        other => AdapterError::Parse {
            adapter: "mux".to_owned(),
            message: other.to_string(),
        },
    }
}

/// This process's poller of `kind`.
fn in_process(kind: MuxKind) -> &'static MuxPoller {
    static POLLERS: [MuxPoller; 3] = [
        MuxPoller::new(FALLBACK_EVERY),
        MuxPoller::new(FALLBACK_EVERY),
        MuxPoller::new(FALLBACK_EVERY),
    ];
    &POLLERS[kind_index(kind)]
}

pub(crate) const fn kind_index(kind: MuxKind) -> usize {
    match kind {
        MuxKind::Rex => 0,
        MuxKind::Tmux => 1,
        MuxKind::Zellij => 2,
    }
}

/// Whether a read failed because the multiplexer is not installed: an empty tree.
pub(crate) fn missing(e: &AdapterError) -> bool {
    matches!(e, AdapterError::Spawn { source, .. } if source.kind() == std::io::ErrorKind::NotFound)
}

/// The tmux server a tmux client in `env` talks to: the socket in `$TMUX`, else
/// the default one under `$TMUX_TMPDIR` (or `/tmp`). Its directory resolved, as tmux
/// resolves it (macOS's `/tmp` is `/private/tmp`), so two spellings compare equal.
pub(crate) fn tmux_server(env: &Env) -> Option<String> {
    let path = match env.tmux.as_deref().and_then(|t| t.split(',').next()) {
        Some(socket) if !socket.is_empty() => std::path::PathBuf::from(socket),
        _ => {
            let dir = std::env::var_os("TMUX_TMPDIR")
                .filter(|d| !d.is_empty())
                .map_or_else(|| std::path::PathBuf::from("/tmp"), Into::into);
            dir.join(format!("tmux-{}", uid()?)).join("default")
        }
    };
    let resolved = match (path.parent(), path.file_name()) {
        (Some(dir), Some(name)) => {
            std::fs::canonicalize(dir).map_or(path.clone(), |d| d.join(name))
        }
        _ => path,
    };
    Some(resolved.display().to_string())
}

#[cfg(unix)]
fn uid() -> Option<u32> {
    Some(nix::unistd::getuid().as_raw())
}

#[cfg(not(unix))]
const fn uid() -> Option<u32> {
    None
}

/// The server a session of `kind` is on, as [`MuxSession::server`] names it.
pub(crate) fn server_of(kind: MuxKind, env: &Env) -> Option<String> {
    match kind {
        MuxKind::Tmux => tmux_server(env),
        // `rex` reaches another server through `$REX_SERVER`.
        MuxKind::Rex => std::env::var("REX_SERVER").ok().filter(|s| !s.is_empty()),
        MuxKind::Zellij => None,
    }
}

// ── The wire ──────────────────────────────────────────────────────────────────

/// The key of an item id of `kind` on `host` from `mux`: what follows
/// `<kind>:<host>:<mux>/`.
fn key_of<'a>(id: &'a ItemId, kind: EntityKind, host: &HostId, mux: MuxKind) -> Option<&'a str> {
    id.as_str()
        .strip_prefix(&format!("{}:{host}:{}/", kind.name(), mux.name()))
}

/// A pane's id as the wire names it, `<mux>:<id>`, from its item key: tmux's `%N`,
/// Rex's block (the key's last part), zellij's terminal number.
fn wire_pane(mux: MuxKind, key: &str) -> String {
    let last = key.rsplit('/').next().unwrap_or(key);
    let id = match mux {
        MuxKind::Zellij => last.strip_prefix("terminal_").unwrap_or(last),
        MuxKind::Rex | MuxKind::Tmux => last,
    };
    format!("{}:{id}", mux.name())
}

/// `tree`, read from `mux` on `server`, as the wire's sessions. Each node carries
/// its item id, so [`from_wire`] gives the items back.
pub(crate) fn to_wire(mux: MuxKind, server: Option<&str>, tree: &Tree) -> Vec<MuxSession> {
    let items = &tree.items;
    let active = |id: &ItemId| tree.active.contains(id);
    fn children<'a>(
        items: &'a [Item],
        parent: &'a ItemId,
        f: fn(&Detail) -> bool,
    ) -> impl Iterator<Item = &'a Item> {
        items
            .iter()
            .filter(move |i| f(&i.detail) && i.parents.contains(parent))
    }
    items
        .iter()
        .filter_map(|s| {
            let Detail::Session {
                attached,
                key,
                server_started,
                ..
            } = &s.detail
            else {
                return None;
            };
            let session_key = key_of(&s.id, EntityKind::Session, &s.host, mux)?;
            let windows = children(items, &s.id, |d| matches!(d, Detail::Window { .. }))
                .filter_map(|w| {
                    let Detail::Window { index } = w.detail else {
                        return None;
                    };
                    let wkey = key_of(&w.id, EntityKind::Window, &w.host, mux)?;
                    let panes = children(items, &w.id, |d| matches!(d, Detail::Pane { .. }))
                        .filter_map(|p| {
                            let Detail::Pane {
                                cwd,
                                command,
                                chrome,
                                title,
                                idle,
                                foreground_started,
                            } = &p.detail
                            else {
                                return None;
                            };
                            let pkey = key_of(&p.id, EntityKind::Pane, &p.host, mux)?;
                            Some(MuxPane {
                                id: wire_pane(mux, pkey),
                                title: title.clone().unwrap_or_default(),
                                process: command.clone(),
                                cwd: cwd.clone(),
                                active: active(&p.id),
                                agent: None,
                                item: Some(p.id.as_str().to_owned()),
                                name: Some(p.name.clone()),
                                chrome: chrome.clone(),
                                idle: *idle,
                                foreground_started: *foreground_started,
                            })
                        })
                        .collect();
                    Some(MuxWindow {
                        id: wkey.rsplit('/').next().unwrap_or(wkey).to_owned(),
                        name: w.name.clone(),
                        active: active(&w.id),
                        panes,
                        item: Some(w.id.as_str().to_owned()),
                        index: Some(index),
                    })
                })
                .collect();
            Some(MuxSession {
                mux: mux.into(),
                id: key.clone().unwrap_or_else(|| session_key.to_owned()),
                name: s.name.clone(),
                windows,
                item: Some(s.id.as_str().to_owned()),
                server: server.map(str::to_owned),
                attached: *attached,
                server_started: *server_started,
                changed_at: s.changed_at,
            })
        })
        .collect()
}

/// The items and active ids of `sessions` (those of `mux` on `server`), as `host`
/// under `profile`; `None` when a node has no item id (a daemon that sends none).
pub(crate) fn from_wire(
    sessions: &[MuxSession],
    mux: MuxKind,
    server: Option<&str>,
    host: &HostId,
    profile: Profile,
) -> Option<(Vec<Item>, Vec<ItemId>)> {
    let mut items = Vec::new();
    let mut active = Vec::new();
    let mut panes = Vec::new();
    let mut windows = Vec::new();
    let item = |id: &ItemId, name: &str, detail: Detail| {
        Item::new(id.clone(), name, host.clone(), profile, detail)
    };
    for s in sessions
        .iter()
        .filter(|s| s.mux.kind() == Some(mux) && s.server.as_deref() == server)
    {
        let sid = ItemId::new(s.item.as_deref()?);
        let session_key = key_of(&sid, EntityKind::Session, host, mux)?;
        let mut session = item(
            &sid,
            &s.name,
            Detail::Session {
                mux: mux.name().to_owned(),
                attached: s.attached,
                key: (s.id != session_key).then(|| s.id.clone()),
                server_started: s.server_started,
            },
        );
        session.changed_at = s.changed_at;
        items.push(session);
        for w in &s.windows {
            let wid = ItemId::new(w.item.as_deref()?);
            if w.active {
                active.push(wid.clone());
            }
            windows.push(
                item(
                    &wid,
                    &w.name,
                    Detail::Window {
                        index: w.index.unwrap_or_default(),
                    },
                )
                .child_of(&sid),
            );
            for p in &w.panes {
                let pid = ItemId::new(p.item.as_deref()?);
                if p.active {
                    active.push(pid.clone());
                }
                let name = p.name.clone().unwrap_or_else(|| p.id.clone());
                panes.push(
                    item(
                        &pid,
                        &name,
                        Detail::Pane {
                            cwd: p.cwd.clone(),
                            command: p.process.clone(),
                            chrome: p.chrome.clone(),
                            title: (!p.title.is_empty()).then(|| p.title.clone()),
                            idle: p.idle,
                            foreground_started: p.foreground_started,
                        },
                    )
                    .child_of(&wid),
                );
            }
        }
    }
    // In the order the adapters give them: sessions, then windows, then panes.
    items.append(&mut windows);
    items.append(&mut panes);
    Some((items, active))
}

/// Why this surface reads `kind` itself though a daemon answers, as of its last
/// read; `None` while the daemon serves it, or when no daemon answers (the
/// ordinary fallback, which needs no word). For the nav to say so.
static POLLING: std::sync::Mutex<[Option<String>; 3]> = std::sync::Mutex::new([None, None, None]);

/// The line a surface shows while it reads `kind` itself though a daemon answers,
/// and why.
pub(crate) fn polling(kind: MuxKind) -> Option<String> {
    POLLING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)[kind_index(kind)]
    .as_ref()
    .map(|why| polling_line(kind, why))
}

fn polling_line(kind: MuxKind, why: &str) -> String {
    format!("{kind}: this surface polls {kind} itself: {why}")
}

/// The daemon's tree of `kind` on this surface's server, when one answers. `Err`
/// sends the surface to its own poller: with why, when a daemon answered.
#[cfg(unix)]
fn from_daemon(kind: MuxKind, env: &Env) -> Result<Read, Option<String>> {
    let got = ask_daemon(kind, env);
    POLLING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)[kind_index(kind)] =
        got.as_ref().err().cloned().flatten();
    got
}

#[cfg(unix)]
fn ask_daemon(kind: MuxKind, env: &Env) -> Result<Read, Option<String>> {
    let server = server_of(kind, env);
    // A failure (a read that timed out, with nothing read before) is not ours to
    // classify from here: read for ourselves, which fails the way it always did.
    let (reply, ipc) = match daemon::panes(kind, server.as_deref()) {
        daemon::Answer::None => return Err(None),
        daemon::Answer::Not(why) => return Err(Some(why)),
        daemon::Answer::Panes(reply, ipc) => (reply, ipc),
    };
    let reply = reply.map_err(|e| Some(format!("the daemon's read failed: {e}")))?;
    // A daemon before version 3 cannot be told the server: it reads the one its own
    // environment names, and cannot answer for another. Nor can one before version
    // 5 told no server (this machine's default Rex server) whose own environment
    // names another; from version 5 such a daemon refuses, so this cannot happen.
    if (ipc < 3 || (server.is_none() && ipc < 5))
        && let Some(other) = reply
            .sessions
            .iter()
            .find(|s| s.mux.kind() == Some(kind) && s.server.as_deref() != server.as_deref())
    {
        let theirs = other.server.as_deref().unwrap_or("its default");
        return Err(Some(format!(
            "the daemon reads the {kind} server its environment names ({theirs}) and, at \
             IPC version {ipc}, cannot be told this one; restart it"
        )));
    }
    let host = crate::link::local_host()
        .map_err(|e| Some(format!("this machine's host name could not be read: {e}")))?;
    let (items, active) = from_wire(
        &reply.sessions,
        kind,
        server.as_deref(),
        &host,
        Profile::Personal,
    )
    .ok_or_else(|| Some("the daemon's tree names no items".to_owned()))?;
    // No sessions: this multiplexer may not be installed, or (a daemon before
    // version 3) the daemon may read another server with none on it. An empty read
    // is cheap: do it ourselves, which tells them apart.
    if items.is_empty() {
        return Err(Some(format!("the daemon's read found no {kind} sessions")));
    }
    let warnings = reply
        .warnings
        .into_iter()
        .map(|w| {
            Arc::new(AdapterError::Parse {
                adapter: kind.name().to_owned(),
                message: w,
            })
        })
        .collect();
    Ok(Read {
        items,
        warnings,
        active: Some(active),
        at: Some(reply.at),
    })
}

#[cfg(not(unix))]
fn from_daemon(_kind: MuxKind, _env: &Env) -> Result<Read, Option<String>> {
    Err(None)
}

/// `get panes` through the process's link to the daemon ([`crate::daemon_link`]).
#[cfg(unix)]
mod daemon {
    use tde_core::MuxKind;
    use tde_proto::ipc::{ErrorCode, Get, PanesReply, Reply};

    use crate::daemon_link;

    /// What the daemon answered to `get panes`.
    pub(super) enum Answer {
        /// No daemon answers.
        None,
        /// A daemon answers, but not with this surface's panes: why.
        Not(String),
        /// Its reply or its failure, and the version it spoke.
        Panes(Result<PanesReply, String>, u32),
    }

    /// `get panes` of `kind` on `server`, which a daemon of version 3 on is told;
    /// with no server, a daemon of version 5 on is told this surface wants the
    /// default one.
    pub(super) fn panes(kind: MuxKind, server: Option<&str>) -> Answer {
        let mut spoke = 0;
        let Some(reply) = daemon_link::get_with(|ipc| {
            spoke = ipc;
            Get::Panes {
                mux: Some(kind.into()),
                server: server.filter(|_| ipc >= 3).map(str::to_owned),
                default_server: server.is_none() && ipc >= 5,
            }
        }) else {
            return Answer::None;
        };
        match reply {
            Ok(Reply::Panes(r)) => Answer::Panes(Ok(r), spoke),
            // An older daemon that does not serve panes, or a server it will not
            // read: read for ourselves.
            Err(f) if f.code == ErrorCode::Refused => {
                Answer::Not(format!("the daemon refused: {}", f.message))
            }
            Err(f) => Answer::Panes(Err(f.message), spoke),
            Ok(_) => {
                // Confused: drop the connection and read in-process.
                daemon_link::forget();
                Answer::Not("the daemon answered `get panes` with something else".to_owned())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the nav shows while it reads a multiplexer itself though a daemon
    /// answers: the multiplexer, and why. Nothing while none is recorded.
    #[test]
    fn a_surface_polling_for_itself_says_why() {
        let set = |why: Option<&str>| {
            POLLING
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)[kind_index(MuxKind::Zellij)] =
                why.map(str::to_owned);
        };
        set(None);
        assert_eq!(polling(MuxKind::Zellij), None);
        set(Some("the daemon refused: no"));
        assert_eq!(
            polling(MuxKind::Zellij).as_deref(),
            Some("zellij: this surface polls zellij itself: the daemon refused: no")
        );
        set(None);
    }

    fn host() -> HostId {
        HostId::new("host-a")
    }

    fn id(s: &str) -> ItemId {
        ItemId::new(s)
    }

    fn it(i: &str, name: &str, detail: Detail) -> Item {
        Item::new(id(i), name, host(), Profile::Personal, detail)
    }

    fn pane(cwd: &str, command: &str) -> Detail {
        Detail::pane(Some(cwd), Some(command))
    }

    /// What the tmux adapter reports: sessions keyed by name with their `$N`.
    fn tmux_tree() -> Tree {
        let mut api = it(
            "session:host-a:tmux/api",
            "api",
            Detail::Session {
                mux: "tmux".into(),
                attached: true,
                key: Some("$1".into()),
                server_started: Some(1_699_990_000),
            },
        );
        api.changed_at = Some(1_700_000_000);
        let notes = it(
            "session:host-a:tmux/notes daily",
            "notes daily",
            Detail::Session {
                mux: "tmux".into(),
                attached: false,
                key: Some("$2".into()),
                server_started: Some(1_699_990_000),
            },
        );
        let items = vec![
            api,
            notes,
            it("window:host-a:tmux/@1", "nvim", Detail::Window { index: 0 })
                .child_of(&id("session:host-a:tmux/api")),
            it(
                "window:host-a:tmux/@2",
                "shell",
                Detail::Window { index: 1 },
            )
            .child_of(&id("session:host-a:tmux/api")),
            it("window:host-a:tmux/@3", "main", Detail::Window { index: 0 })
                .child_of(&id("session:host-a:tmux/notes daily")),
            it("pane:host-a:tmux/%1", "%1", pane("/path/to/api", "nvim"))
                .child_of(&id("window:host-a:tmux/@1")),
            it(
                "pane:host-a:tmux/%2",
                "%2",
                Detail::pane(Some("/path/to/api/src"), Some("tde")).with_chrome(Some("nav".into())),
            )
            .child_of(&id("window:host-a:tmux/@2")),
            it(
                "pane:host-a:tmux/%3",
                "%3",
                Detail::Pane {
                    cwd: Some("/path/to/notes".into()),
                    command: Some("zsh".into()),
                    chrome: None,
                    title: Some("Fix the notes".into()),
                    idle: true,
                    foreground_started: None,
                },
            )
            .child_of(&id("window:host-a:tmux/@3")),
        ];
        Tree {
            items,
            active: vec![
                id("window:host-a:tmux/@2"),
                id("pane:host-a:tmux/%1"),
                id("pane:host-a:tmux/%2"),
                id("window:host-a:tmux/@3"),
                id("pane:host-a:tmux/%3"),
            ],
            warnings: vec![],
        }
    }

    /// What the Rex adapter reports: everything keyed by Rex's ids, windows and
    /// blocks under their session.
    fn rex_tree() -> Tree {
        let s = "session:01a2-0001";
        let w = format!("window:host-a:rex/{s}/window:01a2-0011");
        let items = vec![
            it(
                &format!("session:host-a:rex/{s}"),
                "api",
                Detail::Session {
                    mux: "rex".into(),
                    attached: false,
                    key: None,
                    server_started: None,
                },
            ),
            it(&w, "edit", Detail::Window { index: 0 })
                .child_of(&id(&format!("session:host-a:rex/{s}"))),
            it(
                &format!("pane:host-a:rex/{s}/block:01a2-0111"),
                "shell",
                pane("/path/to/api", "nvim"),
            )
            .child_of(&id(&w)),
        ];
        Tree {
            items,
            active: vec![id(&w), id(&format!("pane:host-a:rex/{s}/block:01a2-0111"))],
            warnings: vec![],
        }
    }

    #[test]
    fn a_tmux_tree_goes_over_the_wire_and_comes_back_the_same() {
        let tree = tmux_tree();
        let wire = to_wire(MuxKind::Tmux, Some("/path/to/sock"), &tree);
        assert_eq!(wire.len(), 2);
        assert_eq!(wire[0].id, "$1", "tmux's own session id");
        assert_eq!(wire[0].windows[1].panes[0].id, "tmux:%2");
        assert_eq!(wire[0].windows[1].panes[0].chrome.as_deref(), Some("nav"));
        assert!(wire[0].windows[1].active && wire[0].windows[1].panes[0].active);
        // Through JSON, as the daemon sends it.
        let json = serde_json::to_string(&wire).expect("json");
        let wire: Vec<MuxSession> = serde_json::from_str(&json).expect("parse");
        let (items, active) = from_wire(
            &wire,
            MuxKind::Tmux,
            Some("/path/to/sock"),
            &host(),
            Profile::Personal,
        )
        .expect("items");
        assert_eq!(items, tree.items);
        let mut want = tree.active.clone();
        want.sort();
        let mut got = active;
        got.sort();
        assert_eq!(got, want);
    }

    #[test]
    fn a_rex_tree_comes_back_the_same_with_block_ids_on_the_wire() {
        let tree = rex_tree();
        let wire = to_wire(MuxKind::Rex, None, &tree);
        assert_eq!(wire[0].id, "session:01a2-0001");
        assert_eq!(wire[0].windows[0].id, "window:01a2-0011");
        assert_eq!(wire[0].windows[0].panes[0].id, "rex:block:01a2-0111");
        let (items, _) =
            from_wire(&wire, MuxKind::Rex, None, &host(), Profile::Personal).expect("items");
        assert_eq!(items, tree.items);
    }

    #[test]
    fn another_servers_sessions_are_not_ours() {
        let wire = to_wire(MuxKind::Tmux, Some("/path/to/other"), &tmux_tree());
        let (items, _) = from_wire(
            &wire,
            MuxKind::Tmux,
            Some("/path/to/sock"),
            &host(),
            Profile::Personal,
        )
        .expect("read");
        assert!(items.is_empty());
    }

    #[test]
    fn a_node_without_an_item_id_cannot_be_rebuilt() {
        let mut wire = to_wire(MuxKind::Rex, None, &rex_tree());
        wire[0].windows[0].panes[0].item = None;
        assert!(from_wire(&wire, MuxKind::Rex, None, &host(), Profile::Personal).is_none());
    }

    #[test]
    fn focus_is_the_active_pane_of_the_active_window_of_our_session() {
        let tree = tmux_tree();
        // From %1 (session api, window @1 not active): @2's active pane.
        assert_eq!(
            focus_in(&tree.items, &tree.active, &id("pane:host-a:tmux/%1")),
            Some(id("pane:host-a:tmux/%2"))
        );
        assert_eq!(
            focus_in(&tree.items, &tree.active, &id("pane:host-a:tmux/%3")),
            Some(id("pane:host-a:tmux/%3"))
        );
        assert_eq!(
            focus_in(&tree.items, &tree.active, &id("pane:host-a:tmux/%9")),
            None,
            "a pane the tree does not hold"
        );
        assert_eq!(
            session_of(&tree.items, &id("pane:host-a:tmux/%3")),
            Some(id("session:host-a:tmux/notes daily"))
        );
    }

    #[test]
    fn focus_comes_from_a_recent_daemon_tree_else_the_mux_is_asked() {
        let tree = tmux_tree();
        let daemon = |at: i64| Read {
            items: tree.items.clone(),
            warnings: vec![],
            active: Some(tree.active.clone()),
            at: Some(at),
        };
        let own = id("pane:host-a:tmux/%1");
        let now = 1_700_000_100;
        assert_eq!(
            focus_from(&daemon(now - 1), &own, now),
            Some(Some(id("pane:host-a:tmux/%2")))
        );
        assert_eq!(
            focus_from(&daemon(now - FOCUS_MAX_AGE), &own, now),
            Some(Some(id("pane:host-a:tmux/%2")))
        );
        // Older: a backed-off server. Ask.
        assert_eq!(
            focus_from(&daemon(now - FOCUS_MAX_AGE - 1), &own, now),
            None
        );
        // Warnings: maybe the read before a failure. Ask.
        let mut warned = daemon(now);
        warned.warnings.push(Arc::new(AdapterError::Parse {
            adapter: "tmux".into(),
            message: "lost server".into(),
        }));
        assert_eq!(focus_from(&warned, &own, now), None);
        // Our pane not in the tree yet. Ask.
        assert_eq!(
            focus_from(&daemon(now), &id("pane:host-a:tmux/%9"), now),
            None
        );
        // Not the daemon's tree. Ask.
        let own_read = Read {
            active: None,
            at: None,
            ..daemon(now)
        };
        assert_eq!(focus_from(&own_read, &own, now), None);
    }

    #[test]
    fn wire_pane_ids_name_their_mux() {
        assert_eq!(wire_pane(MuxKind::Tmux, "%3"), "tmux:%3");
        assert_eq!(wire_pane(MuxKind::Rex, "session:1/block:2"), "rex:block:2");
        assert_eq!(wire_pane(MuxKind::Zellij, "work/terminal_2"), "zellij:2");
    }

    #[test]
    fn the_tmux_server_is_the_socket_in_tmux_else_the_default() {
        let inside = Env {
            tmux: Some("/path/to/sock,12,0".into()),
            ..Env::default()
        };
        assert_eq!(tmux_server(&inside).as_deref(), Some("/path/to/sock"));
        #[cfg(unix)]
        assert!(
            tmux_server(&Env::default()).is_some_and(|s| s.ends_with("/default")),
            "the default socket"
        );
    }
}
