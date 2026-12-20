//! tmux, through `tmux list-*` with formats.
//!
//! One line per object, fields split by [`SEP`]. Each line has at most one free-text
//! field (a name, a path) and it comes last, so whatever it holds cannot shift the
//! columns; windows name their session by tmux's `$N` id. Sessions are keyed by
//! name (`session:<host>:tmux/<name>`), which outlives a server restart where tmux's
//! own `$N` ids do not; windows and panes by tmux's server-wide `@N` and `%N` ids.
//!
//! A name can change hands, so each session item also carries its `$N`
//! ([`Detail::Session::key`]). A session id whose key is `$N` (`session:<host>:tmux/$3`)
//! is acted on by that id, and when it no longer exists the action fails with
//! [`AdapterError::SessionGone`], never by falling back to a name.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use tde_core::{
    Attach, Detail, EntityKind, HostId, Item, ItemId, MuxKind, Profile, Switched, marks,
};

use tde_core::spawn::SpawnParent;

use super::{
    Binding, Env, Float, Ids, KeyTable, Mux, NewSession, Screen, check_name, check_rename, place,
    spawn, tmux_control,
};
use crate::{Adapter, AdapterError, Runner};

/// Between fields. Printable on purpose: tmux rewrites a tab or any other control
/// character in format output to `_` unless the locale is UTF-8, as in CI.
const SEP: &str = "|~|";
/// A session, with when the server started (`#{start_time}`, the same on every
/// line) and whether it is tde's control session ([`tmux_control::CONTROL_OPTION`])
/// before the name, last since a name may hold anything.
const SESSIONS: &str = concat!(
    "#{session_id}|~|#{session_attached}|~|#{session_activity}|~|#{start_time}|~|#{",
    tmux_control::control_option!(),
    "}|~|#{session_name}",
);
const WINDOWS: &str = "#{window_id}|~|#{window_index}|~|#{session_id}|~|#{window_name}";
const FOCUS: &str = "#{window_active}|~|#{pane_active}|~|#{pane_id}";
/// Every pane's place in the focus: whether its window is its session's active one
/// and it its window's, with both ids.
const ACTIVE: &str = "#{window_active}|~|#{pane_active}|~|#{window_id}|~|#{pane_id}";
/// A pane, with the marks tde sets on its own panes ([`tde_core::marks`]), whether
/// it was started with a command of its own (`1`; tmux records its
/// `default-command` as every plain pane's start command, so that one is not, as
/// is or quoted, which tmux does when it holds a space) and its process, before the
/// command and the path, last since a path may hold anything.
const PANES: &str = "#{pane_id}|~|#{window_id}|~|#{@tde-layout}|~|#{@tde-nav}|~|#{@tde-context}|~|#{@tde-cmd}\
                     |~|#{?#{||:#{==:#{pane_start_command},},\
                     #{||:#{==:#{pane_start_command},#{default-command}},\
                     #{==:#{pane_start_command},\"#{default-command}\"}}},0,1}\
                     |~|#{pane_pid}|~|#{pane_current_command}|~|#{pane_current_path}";
/// A pane's title, with the host (its title until a program sets one). A listing of
/// its own: a title may hold anything too, and only one field can be last.
const TITLES: &str = "#{pane_id}|~|#{host}|~|#{pane_title}";

/// The tmux server of this context: the one `$TMUX` names, or a private one
/// ([`Tmux::on_socket`]).
#[derive(Debug)]
pub struct Tmux<R> {
    runner: R,
    ids: Ids,
    profile: Profile,
    env: Env,
    /// The flag and value naming its server (`-L <name>` or `-S <path>`); none for
    /// the one `$TMUX` or the default names.
    socket: Option<(&'static str, String)>,
    /// Whether `new-session` and `new-window` take `-e` (tmux 3.2+), asked once
    /// ([`Tmux::takes_env`]).
    takes_env: OnceLock<bool>,
}

impl<R: Runner> Tmux<R> {
    /// tmux on `host`, reported under `profile`.
    pub fn new(runner: R, host: HostId, profile: Profile, env: Env) -> Self {
        Self {
            runner,
            ids: Ids::new(host, MuxKind::Tmux),
            profile,
            env,
            socket: None,
            takes_env: OnceLock::new(),
        }
    }

    /// Talk to the server on socket `name` (`tmux -L <name>`) instead of the default.
    /// Tests use this so they never reach a user's running tmux.
    #[must_use]
    pub fn on_socket(mut self, name: impl Into<String>) -> Self {
        self.socket = Some(("-L", name.into()));
        self
    }

    /// Talk to the server at socket `path` (`tmux -S <path>`), whatever `$TMUX`
    /// names: how the daemon reads a surface's server. tde does not run inside a
    /// server it reaches this way, so it has no current pane there.
    #[must_use]
    pub fn on_socket_path(mut self, path: impl Into<String>) -> Self {
        self.socket = Some(("-S", path.into()));
        self.env.tmux = None;
        self.env.tmux_pane = None;
        self.env.tmux_client = None;
        self
    }

    /// Where this process is in tmux, as `display-message` arguments: its pane
    /// (`-t %3`), else the client it acts for (`-c /dev/pts/3`: a popup's surface,
    /// which has no pane). `None` outside tmux, or with neither.
    fn here(&self) -> Option<[&str; 2]> {
        self.env.tmux.as_ref()?;
        match (&self.env.tmux_pane, &self.env.tmux_client) {
            (Some(p), _) => Some(["-t", p]),
            (None, Some(c)) => Some(["-c", c]),
            (None, None) => None,
        }
    }

    /// Whether this tmux takes `-e` on `new-session` and `new-window` (3.2+), from
    /// `tmux -V`, asked once. An older one fails the whole command on it, so a
    /// spawn there carries no `TDE_SPAWN_PARENT` and lineage falls back to what
    /// the daemon infers. A version tde cannot read (`master`, a failed call) is
    /// taken as new.
    fn takes_env(&self) -> bool {
        *self.takes_env.get_or_init(|| {
            self.runner
                .stdout("tmux", &["-V"])
                .map_or(true, |v| takes_env(&v))
        })
    }

    /// `-e TDE_SPAWN_PARENT=<json>` for a session or window created from here,
    /// when there is a parent to name and this tmux takes it.
    fn parent_env(&self) -> Option<String> {
        spawn::assignment(&self.env).filter(|_| self.takes_env())
    }

    fn tmux(&self, args: &[&str]) -> Result<String, AdapterError> {
        let mut full: Vec<&str> = Vec::with_capacity(args.len() + 2);
        if let Some((flag, s)) = &self.socket {
            full.extend([*flag, s.as_str()]);
        }
        full.extend_from_slice(args);
        self.runner.stdout("tmux", &full)
    }

    /// The width of the client that shows `pane`, when tmux says.
    fn client_width(&self, pane: Option<&str>) -> Option<u16> {
        let mut args = vec!["display-message", "-p"];
        args.extend(pane.into_iter().flat_map(|p| ["-t", p]));
        args.push("#{client_width}");
        self.tmux(&args).ok()?.trim().parse().ok()
    }

    /// Like [`Tmux::tmux`], but a missing server is an empty answer.
    fn list(&self, args: &[&str]) -> Result<String, AdapterError> {
        match self.tmux(args) {
            Err(AdapterError::Failed { stderr, .. })
                if stderr.contains("no server running")
                    || stderr.contains("error connecting to")
                    || stderr.contains("server exited unexpectedly")
                    || stderr.contains("no sessions") =>
            {
                Ok(String::new())
            }
            other => other,
        }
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

    /// The sessions, and each one's name by its `$N` id.
    fn sessions(&self) -> Result<(Vec<Item>, HashMap<String, String>), AdapterError> {
        let out = self.list(&["list-sessions", "-F", SESSIONS])?;
        let mut names = HashMap::new();
        let items = lines(&out)
            .map(|l| {
                fields::<6>(l)
                    .ok_or_else(|| self.ids.parse_error(format!("bad session line `{l}`")))
            })
            .filter(|f| !matches!(f, Ok([.., mark, name]) if tmux_control::is_control_session(name, mark)))
            .map(|f| {
                let [id, attached, activity, started, _, name] = f?;
                names.insert(id.to_owned(), name.to_owned());
                // Keyed by the name tmux knows; shown without a workmux icon.
                let mut item = self.item(
                    EntityKind::Session,
                    name,
                    marks::without_icon(name),
                    Detail::Session {
                        mux: MuxKind::Tmux.name().to_owned(),
                        attached: attached.parse::<u32>().is_ok_and(|n| n > 0),
                        key: Some(id.to_owned()),
                        server_started: started.parse::<i64>().ok(),
                    },
                );
                if let Ok(t) = activity.parse::<i64>() {
                    item = item.changed_at(t);
                }
                Ok(item)
            })
            .collect::<Result<_, AdapterError>>()?;
        Ok((items, names))
    }

    /// The windows of the listed sessions. One whose session is not in `sessions`
    /// was created between the two calls and waits for the next snapshot.
    fn windows(&self, sessions: &HashMap<String, String>) -> Result<Vec<Item>, AdapterError> {
        let out = self.list(&["list-windows", "-a", "-F", WINDOWS])?;
        let mut items = Vec::new();
        for l in lines(&out) {
            let [id, index, session, name] = fields::<4>(l)
                .ok_or_else(|| self.ids.parse_error(format!("bad window line `{l}`")))?;
            let index = index
                .parse()
                .map_err(|_| self.ids.parse_error(format!("bad window index `{index}`")))?;
            let Some(session) = sessions.get(session) else {
                continue;
            };
            items.push(
                self.item(EntityKind::Window, id, name, Detail::Window { index })
                    .child_of(&self.ids.id(EntityKind::Session, session)),
            );
        }
        Ok(items)
    }

    /// The panes of the listed windows, by the same rule as [`Tmux::windows`].
    fn panes(&self, windows: &HashSet<ItemId>) -> Result<Vec<Item>, AdapterError> {
        let out = self.list(&["list-panes", "-a", "-F", PANES])?;
        // Titles are extra: without them the panes are still listed.
        let titles = self
            .list(&["list-panes", "-a", "-F", TITLES])
            .unwrap_or_default();
        let titles: HashMap<&str, (&str, &str)> = lines(&titles)
            .filter_map(|l| {
                let [id, host, title] = fields::<3>(l)?;
                Some((id, (host, title)))
            })
            .collect();
        let mut rows = Vec::new();
        for l in lines(&out) {
            let Some(
                [
                    id,
                    window,
                    layout,
                    nav,
                    context,
                    cmd,
                    launched,
                    pid,
                    command,
                    cwd,
                ],
            ) = fields::<10>(l)
            else {
                return Err(self.ids.parse_error(format!("bad pane line `{l}`")));
            };
            rows.push((
                id,
                window,
                layout,
                nav,
                context,
                cmd,
                launched == "1",
                pid,
                command,
                cwd,
            ));
        }
        // What holds each pane's terminal: the pane's own process (a plain shell at
        // its prompt is idle) or a job or program it started, and when that started.
        let pids: Vec<&str> = rows.iter().map(|r| r.7).collect();
        let (fg, stats) = self.foregrounds(&pids);
        let groups: Vec<&str> = fg
            .values()
            .map(String::as_str)
            .filter(|g| g.parse::<u32>().is_ok_and(|g| g > 0))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let starts = super::started::started_reusing(&self.runner, &groups, &stats);
        let mut items = Vec::new();
        for (id, window, layout, nav, context, cmd, launched, pid, command, cwd) in rows {
            let (host, title) = titles.get(id).copied().unwrap_or_default();
            let window = self.ids.id(EntityKind::Window, window);
            if !windows.contains(&window) {
                continue;
            }
            items.push(
                self.item(
                    EntityKind::Pane,
                    id,
                    id,
                    Detail::Pane {
                        cwd: non_empty(cwd),
                        command: non_empty(command),
                        // A mark outlives what set it: a pane
                        // `respawn-pane`d into a shell keeps it, and is
                        // the user's again.
                        chrome: marks::chrome(layout, nav, context, cmd)
                            .filter(|_| runs_tde(command)),
                        title: pane_title(title, host, command),
                        idle: !launched
                            && tde_core::is_shell(command)
                            && fg.get(pid).is_some_and(|g| g == pid),
                        foreground_started: fg
                            .get(pid)
                            .and_then(|g| starts.get(g.as_str()))
                            .copied(),
                    },
                )
                .child_of(&window),
            );
        }
        Ok(items)
    }

    /// The foreground process group of each of `pids`' terminals, keyed by pid: the
    /// pid itself for a shell waiting at its prompt with no job running, else the
    /// job's (or a program's) group leader. Read from `/proc/<pid>/stat` where there
    /// is one (Linux; a slim image may have no `ps`), else one `ps` for the rest; a
    /// pid neither can say is left out. Second, the stat lines read on the way, by
    /// pid, so a group whose leader is the pane's own process is not read again.
    fn foregrounds<'a>(
        &self,
        pids: &[&'a str],
    ) -> (HashMap<&'a str, String>, HashMap<&'a str, String>) {
        let mut out = HashMap::new();
        let mut stats = HashMap::new();
        let mut ask = Vec::new();
        for &pid in pids {
            match self.runner.read(&format!("/proc/{pid}/stat")) {
                Ok(stat) => {
                    if let Some(t) = stat_tpgid(&stat) {
                        out.insert(pid, t.to_owned());
                    }
                    stats.insert(pid, stat);
                }
                Err(_) => ask.push(pid),
            }
        }
        out.extend(super::started::ps_column(&self.runner, "tpgid", &ask));
        (out, stats)
    }

    /// Run a tmux command aimed at the session `key` of `session`. A session named by
    /// its `$N` id that tmux cannot find is [`AdapterError::SessionGone`].
    fn on_session(
        &self,
        session: &ItemId,
        key: &str,
        args: &[&str],
    ) -> Result<String, AdapterError> {
        match self.tmux(args) {
            Err(AdapterError::Failed { stderr, .. })
                if is_session_id(key) && stderr.contains("can't find session") =>
            {
                Err(AdapterError::SessionGone {
                    adapter: MuxKind::Tmux.name().to_owned(),
                    id: session.clone(),
                })
            }
            other => other,
        }
    }

    /// How a terminal outside tmux attaches to `target` (tmux's target `t`): a
    /// window or pane is made current in its session first, with commands that need
    /// no client, and then the session is attached, on this server's socket.
    fn attach(
        &self,
        target: &ItemId,
        kind: EntityKind,
        key: &str,
        t: &str,
    ) -> Result<Attach, AdapterError> {
        let session = if kind == EntityKind::Session {
            // Checked now, so a session that is gone says so here rather than in
            // the terminal after tde has handed it over.
            self.on_session(target, key, &["has-session", "-t", t])?;
            t.to_owned()
        } else {
            self.tmux(&["select-window", "-t", t])?;
            if kind == EntityKind::Pane {
                self.tmux(&["select-pane", "-t", t])?;
            }
            let out = self.tmux(&["display-message", "-p", "-t", t, "#{session_id}"])?;
            let id = out.trim();
            if !is_session_id(id) {
                return Err(self.ids.parse_error(format!("no session for {t}: `{id}`")));
            }
            id.to_owned()
        };
        let mut argv = vec!["tmux".to_owned()];
        if let Some((flag, s)) = &self.socket {
            argv.extend([(*flag).to_owned(), s.clone()]);
        }
        argv.extend(["attach-session".to_owned(), "-t".to_owned(), session]);
        Ok(Attach::new(argv))
    }
}

impl<R: Runner> Adapter for Tmux<R> {
    fn name(&self) -> &str {
        MuxKind::Tmux.name()
    }

    fn snapshot(&self) -> Result<Vec<Item>, AdapterError> {
        let (mut items, names) = self.sessions()?;
        let windows = self.windows(&names)?;
        let ids: HashSet<ItemId> = windows.iter().map(|w| w.id.clone()).collect();
        items.extend(windows);
        items.extend(self.panes(&ids)?);
        Ok(items)
    }
}

impl<R: Runner> Mux for Tmux<R> {
    fn kind(&self) -> MuxKind {
        MuxKind::Tmux
    }

    fn current(&self) -> Result<Option<ItemId>, AdapterError> {
        let Some(at) = self.here() else {
            return Ok(None);
        };
        let mut args = vec!["display-message", "-p"];
        args.extend(at);
        args.push("#{session_name}");
        let out = self.tmux(&args)?;
        let name = out.trim_end_matches(['\r', '\n']);
        Ok((!name.is_empty()).then(|| self.ids.id(EntityKind::Session, name)))
    }

    fn focused(&self) -> Result<Option<ItemId>, AdapterError> {
        let Some(at) = self.here() else {
            return Ok(None);
        };
        if self.env.tmux_pane.is_none() {
            // A popup's surface: the pane its client shows.
            let mut args = vec!["display-message", "-p"];
            args.extend(at);
            args.push("#{pane_id}");
            let out = self.tmux(&args)?;
            let id = out.trim_end_matches(['\r', '\n']);
            return Ok((!id.is_empty()).then(|| self.ids.id(EntityKind::Pane, id)));
        }
        let pane = self.env.tmux_pane.as_deref().unwrap_or_default();
        // One read of the session's panes: the one active in the active window.
        let out = self.tmux(&["list-panes", "-s", "-t", pane, "-F", FOCUS])?;
        Ok(lines(&out)
            .filter_map(fields::<3>)
            .find(|[w, p, _]| *w == "1" && *p == "1")
            .map(|[_, _, id]| self.ids.id(EntityKind::Pane, id)))
    }

    fn active(&self) -> Result<Vec<ItemId>, AdapterError> {
        let out = self.list(&["list-panes", "-a", "-F", ACTIVE])?;
        let mut ids = Vec::new();
        for [window_active, pane_active, window, pane] in lines(&out).filter_map(fields::<4>) {
            let window = self.ids.id(EntityKind::Window, window);
            if window_active == "1" && !ids.contains(&window) {
                ids.push(window);
            }
            if pane_active == "1" {
                ids.push(self.ids.id(EntityKind::Pane, pane));
            }
        }
        Ok(ids)
    }

    fn own_pane(&self) -> Option<ItemId> {
        self.env
            .tmux
            .as_ref()
            .and(self.env.tmux_pane.as_deref())
            .map(|p| self.ids.id(EntityKind::Pane, p))
    }

    /// [`Env::spawn_parent`], with the parent session's name when `$TMUX` names
    /// this adapter's server.
    fn spawn_parent(&self) -> SpawnParent {
        let mut p = self.env.spawn_parent();
        if self.socket.is_none() {
            p.name = p.name.or_else(|| self.name_of(p.session.as_deref()?));
        }
        p
    }

    /// `$TMUX`'s pid when it names this server, else `#{pid}`.
    fn server_pid(&self) -> Option<u32> {
        if self.socket.is_none()
            && let Some(pid) = self.env.tmux_server_pid()
        {
            return Some(pid);
        }
        self.tmux(&["display-message", "-p", "#{pid}"])
            .ok()?
            .trim()
            .parse()
            .ok()
    }

    fn session_key(&self, session: &ItemId) -> Option<String> {
        let key = self.ids.session(session).ok()?;
        if is_session_id(key) {
            return Some(key.to_owned());
        }
        // `=name:`, a window target: `display-message -t =name` prints nothing
        // for a session no client is in.
        let out = self
            .tmux(&[
                "display-message",
                "-p",
                "-t",
                &format!("={key}:"),
                "#{session_id}",
            ])
            .ok()?;
        Some(out.trim().to_owned()).filter(|id| is_session_id(id))
    }

    /// The session's environment: `TMUX_PANE`, which tmux never sets in a session
    /// environment itself, so one there is the creating client's pane (its
    /// `update-environment` names it); else `TDE_SPAWN_PARENT`. The pane wins: a
    /// `TDE_SPAWN_PARENT` copied in beside it is the creating pane's own session's
    /// value, naming where *that* session came from, one level too high. When both
    /// name the same pane, the variable says more (the agent) and is kept.
    fn spawned_from(&self, session: &str) -> Option<SpawnParent> {
        // Only a `$N` id: an empty target is tmux's newest session, never the
        // one asked about.
        if !is_session_id(session) {
            return None;
        }
        let out = self.list(&["show-environment", "-t", session]).ok()?;
        let var = |name: &str| lines(&out).find_map(|l| l.strip_prefix(name)?.strip_prefix('='));
        let pane = var("TMUX_PANE").filter(|p| p.starts_with('%'));
        let named = var(tde_core::spawn::SPAWN_PARENT_ENV).and_then(SpawnParent::parse);
        let mut p = match (pane, named) {
            (Some(pane), Some(named)) if named.pane.as_deref() != Some(pane) => SpawnParent {
                pane: Some(pane.to_owned()),
                ..SpawnParent::default()
            },
            (_, Some(named)) => named,
            (Some(pane), None) => SpawnParent {
                pane: Some(pane.to_owned()),
                ..SpawnParent::default()
            },
            (None, None) => return None,
        };
        // The parent's name while it is still there to ask.
        if p.name.is_none() {
            let target = p.session.clone().or_else(|| p.pane.clone());
            p.name = target.and_then(|t| self.name_of(&t));
        }
        Some(p)
    }

    fn switch(&self, target: &ItemId) -> Result<Switched, AdapterError> {
        let (kind, key) = self.ids.parse(target)?;
        let t = if kind == EntityKind::Session {
            session_target(key)
        } else {
            key.to_owned()
        };
        if self.env.tmux.is_none() {
            return self.attach(target, kind, key, &t).map(Switched::Attach);
        }
        // Named when the caller is not a client's own pane (a key bind's run-shell):
        // with several clients attached tmux would pick one.
        let mut args = vec!["switch-client"];
        if let Some(c) = &self.env.tmux_client {
            args.extend(["-c", c]);
        }
        args.extend(["-t", &t]);
        self.on_session(target, key, &args)?;
        Ok(Switched::Done)
    }

    fn create(&self, new: &NewSession) -> Result<ItemId, AdapterError> {
        check_name(MuxKind::Tmux, &new.name)?;
        check_not_id(&new.name)?;
        let cwd = place::tmux_literal(&new.cwd);
        let mut args = vec![
            "new-session",
            "-d",
            "-P",
            "-F",
            "#{session_name}",
            "-s",
            &new.name,
            "-c",
            &cwd,
        ];
        // What it was spawned from, in its session environment (tmux 3.2+).
        let parent = self.parent_env();
        args.extend(parent.iter().flat_map(|p| ["-e", p.as_str()]));
        let argv = new
            .command
            .as_deref()
            .map(place::tmux_argv)
            .unwrap_or_default();
        args.extend(argv.iter().map(String::as_str));
        let out = self.tmux(&args)?;
        let name = out.trim_end_matches(['\r', '\n']);
        let name = if name.is_empty() { &new.name } else { name };
        Ok(self.ids.id(EntityKind::Session, name))
    }

    fn open_pane(
        &self,
        session: Option<&ItemId>,
        cwd: &str,
        argv: &[String],
    ) -> Result<ItemId, AdapterError> {
        // A new window: its one pane runs the program, and it becomes the
        // session's current window.
        let cwd = place::tmux_literal(cwd);
        let argv = place::tmux_argv(argv);
        let mut args = vec!["new-window", "-P", "-F", "#{pane_id}", "-c", &cwd];
        let parent = self.parent_env();
        args.extend(parent.iter().flat_map(|p| ["-e", p.as_str()]));
        let target;
        let key = match session {
            Some(s) => {
                let key = self.ids.session(s)?;
                target = format!("{}:", session_target(key));
                args.extend(["-t", &target]);
                Some((s, key))
            }
            None => None,
        };
        args.extend(argv.iter().map(String::as_str));
        let out = match key {
            Some((s, key)) => self.on_session(s, key, &args)?,
            None => self.tmux(&args)?,
        };
        let pane = out.trim();
        if pane.is_empty() {
            return Err(self
                .ids
                .parse_error("new-window printed no pane id".to_owned()));
        }
        Ok(self.ids.id(EntityKind::Pane, pane))
    }

    fn rename(&self, session: &ItemId, name: &str) -> Result<ItemId, AdapterError> {
        if let (EntityKind::Window | EntityKind::Pane, key) = self.ids.parse(session)? {
            check_rename(MuxKind::Tmux, name)?;
            // By id (`@N`, or `%N`, which tmux reads as the window holding the
            // pane: tmux names no pane). Window ids survive a rename, and a renamed
            // window stops following its program's name.
            // tmux expands formats in a new name (`#W`, `#{…}`): `##` keeps a `#`.
            self.tmux(&["rename-window", "-t", key, &place::tmux_literal(name)])?;
            return Ok(session.clone());
        }
        let key = self.ids.session(session)?;
        check_rename(MuxKind::Tmux, name)?;
        check_not_id(name)?;
        // tmux rewrites `.` and `:` in a name, so rename by the session's `$N` id
        // and read back the name it kept.
        let id = if is_session_id(key) {
            key.to_owned()
        } else {
            let out = self.tmux(&[
                "display-message",
                "-p",
                "-t",
                &format!("={key}"),
                "#{session_id}",
            ])?;
            out.trim().to_owned()
        };
        // As for a window: tmux would expand `#{…}` in the name.
        let literal = place::tmux_literal(name);
        self.on_session(session, key, &["rename-session", "-t", &id, &literal])?;
        // The rename is done. A failed read-back must not report it as failed, which
        // would leave the caller's row on the old name: use the name tmux keeps.
        let kept = self
            .tmux(&["display-message", "-p", "-t", &id, "#{session_name}"])
            .ok()
            .map(|out| out.trim_end_matches(['\r', '\n']).to_owned())
            .filter(|kept| !kept.is_empty())
            .unwrap_or_else(|| tmux_name(name));
        Ok(self.ids.id(EntityKind::Session, &kept))
    }

    fn kill(&self, session: &ItemId) -> Result<(), AdapterError> {
        let key = self.ids.session(session)?;
        self.on_session(session, key, &["kill-session", "-t", &session_target(key)])
            .map(drop)
    }

    fn kill_pane(&self, pane: &ItemId) -> Result<(), AdapterError> {
        match self.ids.parse(pane)? {
            (EntityKind::Pane, key) => self.tmux(&["kill-pane", "-t", key]).map(drop),
            _ => Err(self.ids.foreign(pane)),
        }
    }

    fn send(&self, target: &ItemId, text: &str) -> Result<(), AdapterError> {
        let (kind, key) = self.ids.parse(target)?;
        let t = match kind {
            // The session's active pane.
            EntityKind::Session => format!("{}:", session_target(key)),
            EntityKind::Pane => key.to_owned(),
            _ => return Err(self.ids.foreign(target)),
        };
        // `-l`: the text is typed as is, never looked up as key names.
        self.on_session(target, key, &["send-keys", "-t", &t, "-l", "--", text])?;
        self.on_session(target, key, &["send-keys", "-t", &t, "Enter"])
            .map(drop)
    }

    fn types_keys(&self) -> bool {
        true
    }

    fn type_text(&self, target: &ItemId, text: &str) -> Result<(), AdapterError> {
        let (kind, key) = self.ids.parse(target)?;
        let t = match kind {
            EntityKind::Session => format!("{}:", session_target(key)),
            EntityKind::Pane => key.to_owned(),
            _ => return Err(self.ids.foreign(target)),
        };
        self.on_session(target, key, &["send-keys", "-t", &t, "-l", "--", text])
            .map(drop)
    }

    fn capture(&self, target: &ItemId) -> Result<Screen, AdapterError> {
        let (kind, key) = self.ids.parse(target)?;
        let t = match kind {
            // The active pane of the session's active window.
            EntityKind::Session => format!("{}:", session_target(key)),
            EntityKind::Window | EntityKind::Pane => key.to_owned(),
            _ => return Err(self.ids.foreign(target)),
        };
        // `-p` prints, `-e` keeps the colors; the visible screen only.
        let text = self.on_session(target, key, &["capture-pane", "-p", "-e", "-t", &t])?;
        Ok(Screen { text })
    }

    fn bindings(&self) -> Result<Vec<Binding>, AdapterError> {
        let prefix = self.list(&["show-options", "-gv", "prefix"])?;
        let prefix = prefix.trim();
        let mut out = Vec::new();
        for (table, shown) in [("root", ""), ("prefix", prefix)] {
            let mut binds = parse_list_keys(&self.list(&["list-keys", "-T", table])?, shown);
            // The notes are a nicety: a tmux without `-N` (before 3.1) lists none.
            let notes = self
                .list(&["list-keys", "-N", "-P", "", "-T", table])
                .map(|o| parse_list_notes(&o))
                .unwrap_or_default();
            for b in &mut binds {
                let key = b.keys.rsplit(' ').next().unwrap_or(&b.keys);
                if let Some(n) = notes.get(key) {
                    b.note.clone_from(n);
                }
            }
            out.extend(binds);
        }
        Ok(out)
    }

    fn window_cols(&self) -> Option<u16> {
        self.client_width(self.env.tmux_pane.as_deref())
    }

    fn float(&self, float: &Float) -> Result<(), AdapterError> {
        let pane = self.env.tmux_pane.as_deref();
        // The popup is sized from the client's width, which tmux knows and this
        // process's own terminal may not: it can be a narrow split of a wide window.
        let mut float = float.clone();
        float.cols = float.cols.or_else(|| self.client_width(pane));
        let args = place::tmux_popup(&float, pane);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.tmux(&args).map(drop)
    }

    fn split(&self, split: &Float) -> Result<(), AdapterError> {
        let args = place::tmux_split(split, self.env.tmux_pane.as_deref());
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.tmux(&args).map(drop)
    }

    fn in_popup(&self) -> bool {
        // A popup's command gets the session's environment, which has `$TMUX` and
        // no `$TMUX_PANE`; a `run-shell` job has none of a terminal either.
        self.env.tmux.is_some()
            && self.env.tmux_pane.is_none()
            && std::io::IsTerminal::is_terminal(&std::io::stdin())
    }

    fn run_binding(&self, binding: &Binding) -> Result<(), AdapterError> {
        // tmux parses the command line itself, quoting and `{ }` blocks included;
        // `-F 1` is a condition that always holds, so no shell is involved.
        self.tmux(&["if-shell", "-F", "1", &binding.command])
            .map(drop)
    }
}

impl<R: Runner> Tmux<R> {
    /// The name of the session a `$N` session id or `%N` pane id is in, on this
    /// adapter's server. `None` for anything else, or when it has ended.
    fn name_of(&self, id: &str) -> Option<String> {
        if !(is_session_id(id) || id.starts_with('%')) {
            return None;
        }
        let name = self
            .list(&["display-message", "-p", "-t", id, "#{session_name}"])
            .ok()?;
        let name = name.trim();
        (!name.is_empty()).then(|| name.to_owned())
    }
}

/// Whether a session key is tmux's own `$N` id rather than a name.
fn is_session_id(key: &str) -> bool {
    key.strip_prefix('$')
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The tmux client a surface started without `--client` acts for, from `env`
/// (`$TMUX`): the client tmux names as current where it runs (a popup's own
/// client), unless that is a control client (tde's own, `_tde`: never a user's
/// view); else the most recently active non-control client of its own session
/// (`$TMUX`'s third field). `None` outside tmux, or where tmux does not say.
///
/// A pick among several user clients is said ([`several_clients_note`]): in tmux's
/// message log (`show-messages`) and on the status line of the client acted for.
pub fn own_client(runner: &impl Runner, env: &Env) -> Option<String> {
    let mut fields = env.tmux.as_deref()?.split(',');
    let socket = fields.next().filter(|s| !s.is_empty())?;
    let session = fields.nth(1);
    let ask = |args: &[&str]| -> Option<String> {
        let mut full = vec!["-S", socket];
        full.extend_from_slice(args);
        runner.stdout("tmux", &full).ok()
    };
    let user = |line: &str| -> Option<(u64, String)> {
        let mut f = line.splitn(3, "|~|");
        let activity = f.next()?.trim().parse().unwrap_or(0);
        let control = f.next()? == "1";
        let name = f.next()?.trim();
        (!control && !name.is_empty()).then(|| (activity, name.to_owned()))
    };
    const FORMAT: &str = "#{client_activity}|~|#{client_control_mode}|~|#{client_name}";
    if let Some((_, name)) = ask(&["display-message", "-p", FORMAT])
        .as_deref()
        .and_then(|o| user(o.lines().next()?))
    {
        return Some(name);
    }
    let target = format!("${}", session?);
    let users: Vec<(u64, String)> = ask(&["list-clients", "-t", &target, "-F", FORMAT])?
        .lines()
        .filter_map(user)
        .collect();
    let count = users.len();
    let (_, name) = users.into_iter().max_by_key(|(activity, _)| *activity)?;
    if let Some(note) = several_clients_note(&name, count) {
        let _ = ask(&["display-message", "-c", &name, &note]);
    }
    Some(name)
}

/// What [`own_client`] says when it picked one of `count` user clients: none when
/// there was no choice. tmux reads the message as a format, so `#` is doubled.
fn several_clients_note(name: &str, count: usize) -> Option<String> {
    (count > 1).then(|| {
        format!("tde: acting for {name}, the most recently active of {count} clients")
            .replace('#', "##")
    })
}

/// tmux's target for a session key: the `$N` id as it is, a name matched exactly.
fn session_target(key: &str) -> String {
    if is_session_id(key) {
        key.to_owned()
    } else {
        format!("={key}")
    }
}

/// A name that reads as a `$N` id would be taken for one, so none is made.
fn check_not_id(name: &str) -> Result<(), AdapterError> {
    if is_session_id(name) {
        return Err(AdapterError::BadName {
            adapter: MuxKind::Tmux.name().to_owned(),
            name: name.to_owned(),
        });
    }
    Ok(())
}

/// A session name as tmux keeps it: tmux rewrites `.` and `:` to `_`.
/// Whether a pane's current command is tde, or tmux in the moment before a pane it
/// just forked execs it. tde is this binary under whatever name it was installed
/// as (`.tde-wrapped` under a Nix wrapper), and `tde` itself.
fn runs_tde(command: &str) -> bool {
    static OWN: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let own = OWN.get_or_init(|| {
        let exe = std::env::current_exe().ok()?;
        Some(exe.file_name()?.to_string_lossy().into_owned())
    });
    matches!(command, "tde" | "tmux")
        || own.as_deref().is_some_and(|own| {
            // tmux shows the kernel's name for the process, cut to 15 bytes.
            own == command || (command.len() == 15 && own.starts_with(command))
        })
}

/// A pane's title, when it says more than where the pane is: not the host, in full or
/// short (tmux's default), not the command, not Claude Code's own name before a
/// conversation has a title, and not a shell's (`~/src: zsh`, `user@host: ~`,
/// `cargo test ~/src`). A
/// program's spinner before it (Claude Code's `✳`, a braille frame) is dropped, and
/// so is anything that would move or hide text on the terminal.
pub(super) fn pane_title(title: &str, host: &str, command: &str) -> Option<String> {
    let clean: String = title.chars().filter(|&c| !hidden(c)).collect();
    let t = clean
        .trim_start_matches(|c: char| spinner(c) || c.is_whitespace())
        .trim();
    let short = host.split('.').next().unwrap_or(host);
    let shell = t.starts_with(['/', '~'])
        || t.contains(": ~")
        || t.contains(": /")
        || t.contains(" ~/")
        || t.ends_with(" ~")
        || (!short.is_empty() && t.contains(&format!("@{short}")));
    let plain =
        t.is_empty() || t == host || t == short || t == command || t == "Claude Code" || shell;
    (!plain).then(|| t.to_owned())
}

/// A program's spinner frame: a braille pattern or a dingbat (`✳`, `✻`).
fn spinner(c: char) -> bool {
    matches!(c, '\u{2800}'..='\u{28ff}' | '\u{2700}'..='\u{27bf}' | '·' | '*')
}

/// A character that is not drawn as itself: a control character, or one that
/// reorders or hides text (bidi controls, zero-width marks, line and paragraph
/// separators, the soft hyphen).
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{2069}'
                | '\u{feff}'
        )
}

pub(super) fn tmux_name(name: &str) -> String {
    name.replace(['.', ':'], "_")
}

/// `tmux list-keys -T <table>` lines, `bind-key [-r] -T <table> <key> <command>`, as
/// bindings. A prefix-table key is written after `prefix` (`C-b c`). Keys tmux
/// escapes (`\"`, `\#`, or `'"'` in older releases) are unescaped.
fn parse_list_keys(out: &str, prefix: &str) -> Vec<Binding> {
    lines(out)
        .filter_map(|l| {
            let mut rest = l.trim_start().strip_prefix("bind-key")?;
            let mut table = None;
            let mut repeat = false;
            loop {
                let (word, after) = split_word(rest)?;
                rest = after;
                match word {
                    "-T" => {
                        let (t, after) = split_word(rest)?;
                        table = Some(t);
                        rest = after;
                    }
                    "-r" if table.is_none() => repeat = true,
                    w if w.starts_with('-') && table.is_none() => {}
                    key => {
                        let table = match table? {
                            "root" => KeyTable::Root,
                            "prefix" => KeyTable::Prefix,
                            other => KeyTable::Other(other.to_owned()),
                        };
                        let key = unescape_key(key);
                        let keys = if table == KeyTable::Prefix && !prefix.is_empty() {
                            format!("{prefix} {key}")
                        } else {
                            key
                        };
                        return Some(Binding {
                            table,
                            keys,
                            command: rest.trim().to_owned(),
                            args: Vec::new(),
                            note: String::new(),
                            repeat,
                        });
                    }
                }
            }
        })
        .collect()
}

/// `tmux list-keys -N -P '' -T <table>` lines, `<key> <note>` (the key unescaped,
/// padded to a column), as each key's note. A key with no note is left out.
fn parse_list_notes(out: &str) -> HashMap<String, String> {
    lines(out)
        .filter_map(|l| {
            let (key, note) = split_word(l)?;
            let note = note.trim();
            (!note.is_empty()).then(|| (key.to_owned(), note.to_owned()))
        })
        .collect()
}

/// The first whitespace-separated word of `s` and what follows it.
fn split_word(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_start();
    if s.is_empty() {
        return None;
    }
    Some(s.split_at(s.find(char::is_whitespace).unwrap_or(s.len())))
}

fn unescape_key(key: &str) -> String {
    let b = key.as_bytes();
    if b.len() >= 3 && (b[0] == b'\'' || b[0] == b'"') && b[b.len() - 1] == b[0] {
        return key[1..key.len() - 1].to_owned();
    }
    key.strip_prefix('\\')
        .filter(|k| !k.is_empty())
        .unwrap_or(key)
        .to_owned()
}

fn lines(out: &str) -> impl Iterator<Item = &str> {
    out.lines()
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.is_empty())
}

/// Split a line into exactly `N` fields at [`SEP`]; the last takes the rest.
fn fields<const N: usize>(line: &str) -> Option<[&str; N]> {
    let mut it = line.splitn(N, SEP);
    let mut out = [""; N];
    for slot in &mut out {
        *slot = it.next()?;
    }
    Some(out)
}

fn non_empty(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_owned())
}

/// The terminal's foreground process group in a `/proc/<pid>/stat` line: the
/// eighth field.
fn stat_tpgid(stat: &str) -> Option<&str> {
    super::started::stat_field(stat, 8)
}

/// Whether `tmux -V`'s answer (`tmux 3.4`, `tmux 3.2a`, `tmux next-3.6`,
/// `tmux openbsd-7.5`) is 3.2 or later: what `-e` on `new-session` and `new-window`
/// needs. One that names no version (`tmux master`) is taken as new.
fn takes_env(version: &str) -> bool {
    let v = version
        .trim()
        .strip_prefix("tmux ")
        .unwrap_or(version.trim());
    let v = v.rsplit('-').next().unwrap_or(v);
    let mut parts = v.split('.');
    let major = parts.next().and_then(|m| m.parse::<u32>().ok());
    let minor: String = parts
        .next()
        .unwrap_or("0")
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    match (major, minor.parse::<u32>()) {
        (Some(major), Ok(minor)) => (major, minor) >= (3, 2),
        _ => true,
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn the_foreground_group_is_read_past_a_command_with_spaces() {
        assert_eq!(
            stat_tpgid("102 (my (odd) sh) S 1 102 102 34817 102 4194304 0"),
            Some("102")
        );
        assert_eq!(
            stat_tpgid("109 (bash) S 1 109 109 34818 350 0"),
            Some("350")
        );
        assert_eq!(stat_tpgid("garbage"), None);
    }

    use tde_core::Graph;

    use super::*;
    use crate::{CommandOutput, FixtureRunner};

    fn key(args: &[&str]) -> String {
        std::iter::once("tmux")
            .chain(args.iter().copied())
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn listing() -> FixtureRunner {
        FixtureRunner::new()
            .with(
                &key(&["list-sessions", "-F", SESSIONS]),
                CommandOutput::ok(
                    "$1|~|1|~|1700000000|~|1699990000|~||~|api\n$2|~|0|~|1700000100|~||~||~|notes daily\n$3|~|1|~|1700000100|~|1699990000|~|1|~|_tde\n",
                ),
            )
            .with(
                &key(&["list-windows", "-a", "-F", WINDOWS]),
                CommandOutput::ok(
                    "@1|~|0|~|$1|~|nvim\n@2|~|1|~|$1|~|shell\n@3|~|0|~|$2|~|main |~| odd\n@9|~|0|~|$9|~|raced\n",
                ),
            )
            .with(
                &key(&["list-panes", "-a", "-F", TITLES]),
                CommandOutput::ok(
                    "%1|~|my-host.example.com|~|my-host.example.com\n%3|~|my-host.example.com|~|✳ Fix the |~| notes\n",
                ),
            )
            .with(
                &key(&["list-panes", "-a", "-F", PANES]),
                CommandOutput::ok(
                    "%1|~|@1|~||~||~||~||~|1|~|101|~|nvim|~|/path/to/api\n%2|~|@2|~||~||~||~||~|0|~|102|~|zsh|~|/path/to/api/src\n%3|~|@3|~||~||~||~||~|0|~|103|~|claude|~|/path/to/my |~| notes\n%9|~|@9|~||~||~||~||~|0|~|109|~|zsh|~|/path/to/raced\n",
                ),
            )
            // %2 holds its terminal; %9 (gone by now) has a job in front. %3's
            // process is read from `/proc`, with when it started; no other start is.
            .with(
                "ps -o pid=,tpgid= -p 101,102,109",
                CommandOutput::ok("  101   101\n  102   102\n  109   350\n"),
            )
            .with_file("/proc/stat", "cpu  1 2 3\nbtime 1699000000\n")
            .with_file(
                "/proc/103/stat",
                "103 (claude) S 1 103 103 34817 103 0 0 0 0 0 0 0 0 0 20 0 1 0 5000 0",
            )
    }

    fn tmux(r: FixtureRunner, env: Env) -> Tmux<FixtureRunner> {
        Tmux::new(r, HostId::new("host-a"), Profile::Personal, env)
    }

    fn inside(pane: &str) -> Env {
        Env {
            tmux: Some("/tmp/tmux-0/default,1,0".to_owned()),
            tmux_pane: Some(pane.to_owned()),
            ..Env::default()
        }
    }

    #[test]
    fn a_surface_without_client_acts_for_a_user_client_never_the_control_one() {
        const F: &str = "#{client_activity}|~|#{client_control_mode}|~|#{client_name}";
        let env = Env {
            tmux: Some("/path/to/sock,1,4".to_owned()),
            ..Env::default()
        };
        // A popup: tmux names the popup's client.
        let r = FixtureRunner::new().with(
            &key(&["-S", "/path/to/sock", "display-message", "-p", F]),
            CommandOutput::ok("10|~|0|~|/dev/pts/3\n"),
        );
        assert_eq!(own_client(&r, &env).as_deref(), Some("/dev/pts/3"));
        // A run-shell where tmux picks the control client: the session's latest user.
        let r = FixtureRunner::new()
            .with(
                &key(&["-S", "/path/to/sock", "display-message", "-p", F]),
                CommandOutput::ok("99|~|1|~|client-77\n"),
            )
            .with(
                &key(&["-S", "/path/to/sock", "list-clients", "-t", "$4", "-F", F]),
                CommandOutput::ok("5|~|0|~|/dev/pts/1\n9|~|0|~|/dev/pts/2\n99|~|1|~|client-77\n"),
            );
        assert_eq!(own_client(&r, &env).as_deref(), Some("/dev/pts/2"));
        assert_eq!(own_client(&FixtureRunner::new(), &Env::default()), None);
    }

    /// A runner that records the command lines it is given, answering from `inner`.
    struct Recording {
        inner: FixtureRunner,
        calls: std::sync::Mutex<Vec<String>>,
    }

    impl Runner for Recording {
        fn run(&self, program: &str, args: &[&str]) -> std::io::Result<CommandOutput> {
            self.calls
                .lock()
                .expect("calls")
                .push(format!("{program} {}", args.join(" ")));
            self.inner.run(program, args)
        }

        fn read(&self, path: &str) -> std::io::Result<String> {
            self.inner.read(path)
        }
    }

    #[test]
    fn picking_one_of_several_clients_says_so() {
        const F: &str = "#{client_activity}|~|#{client_control_mode}|~|#{client_name}";
        let env = Env {
            tmux: Some("/path/to/sock,1,4".to_owned()),
            ..Env::default()
        };
        let list = |clients: &str| Recording {
            inner: FixtureRunner::new()
                .with(
                    &key(&["-S", "/path/to/sock", "display-message", "-p", F]),
                    CommandOutput::ok("99|~|1|~|client-77\n"),
                )
                .with(
                    &key(&["-S", "/path/to/sock", "list-clients", "-t", "$4", "-F", F]),
                    CommandOutput::ok(clients),
                ),
            calls: std::sync::Mutex::default(),
        };
        let said = |r: &Recording| {
            r.calls
                .lock()
                .expect("calls")
                .iter()
                .filter(|c| c.contains("display-message -c"))
                .cloned()
                .collect::<Vec<_>>()
        };

        let r = list("5|~|0|~|/dev/pts/1\n9|~|0|~|/dev/pts/2\n99|~|1|~|client-77\n");
        assert_eq!(own_client(&r, &env).as_deref(), Some("/dev/pts/2"));
        assert_eq!(
            said(&r),
            ["tmux -S /path/to/sock display-message -c /dev/pts/2 \
                 tde: acting for /dev/pts/2, the most recently active of 2 clients"]
        );

        // One user client: no choice, nothing said.
        let r = list("5|~|0|~|/dev/pts/1\n99|~|1|~|client-77\n");
        assert_eq!(own_client(&r, &env).as_deref(), Some("/dev/pts/1"));
        assert!(said(&r).is_empty());

        assert_eq!(
            several_clients_note("c#1", 3).as_deref(),
            Some("tde: acting for c##1, the most recently active of 3 clients")
        );
    }

    #[test]
    fn lists_sessions_windows_and_panes_with_their_cwd() {
        let items = tmux(listing(), Env::default())
            .snapshot()
            .expect("snapshot");
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "session:host-a:tmux/api",
                "session:host-a:tmux/notes daily",
                "window:host-a:tmux/@1",
                "window:host-a:tmux/@2",
                "window:host-a:tmux/@3",
                "pane:host-a:tmux/%1",
                "pane:host-a:tmux/%2",
                "pane:host-a:tmux/%3",
            ]
        );
        assert_eq!(
            items[0].detail,
            Detail::Session {
                mux: "tmux".to_owned(),
                attached: true,
                key: Some("$1".to_owned()),
                server_started: Some(1_699_990_000),
            }
        );
        assert_eq!(items[0].changed_at, Some(1_700_000_000));
        assert!(
            matches!(
                &items[1].detail,
                Detail::Session {
                    server_started: None,
                    ..
                }
            ),
            "no start time read: none"
        );
        assert!(
            matches!(&items[5].detail, Detail::Pane { idle: false, .. }),
            "started with a command of its own: never idle"
        );
        assert!(
            matches!(&items[6].detail, Detail::Pane { idle: true, .. }),
            "a plain shell holding its own terminal"
        );
        assert_eq!(
            items[4].parents,
            [ItemId::new("session:host-a:tmux/notes daily")]
        );
        assert_eq!(
            items[7].detail,
            Detail::Pane {
                cwd: Some("/path/to/my |~| notes".to_owned()),
                command: Some("claude".to_owned()),
                chrome: None,
                title: Some("Fix the |~| notes".to_owned()),
                idle: false,
                foreground_started: Some(1_699_000_050),
            }
        );
        assert!(
            matches!(&items[5].detail, Detail::Pane { title: None, .. }),
            "titled with the host: no title"
        );
        Graph::build(items).expect("a valid graph");
    }

    /// A BSD `ps` exits 1 when a listed pid has gone, and still prints the rest: the
    /// panes it printed keep their foreground.
    #[test]
    fn a_pid_gone_from_ps_costs_the_other_panes_nothing() {
        let r = listing().with(
            "ps -o pid=,tpgid= -p 101,102,109",
            CommandOutput {
                code: Some(1),
                stdout: "  101   101\n  102   102\n".into(),
                stderr: String::new(),
            },
        );
        let items = tmux(r, Env::default()).snapshot().expect("snapshot");
        let pane = |id: &str| {
            items
                .iter()
                .find(|i| i.id.as_str() == id)
                .map(|i| &i.detail)
                .expect("pane")
        };
        assert!(
            matches!(pane("pane:host-a:tmux/%2"), Detail::Pane { idle: true, .. }),
            "{:?}",
            pane("pane:host-a:tmux/%2")
        );
    }

    /// Only a title a program set shows: never tmux's default (the host), the command
    /// or a shell's `<directory>: <command>`.
    #[test]
    fn a_pane_title_shows_only_when_a_program_set_one() {
        let t = |title| pane_title(title, "my-host.example.com", "claude");
        assert_eq!(t("✳ Handoff lookup").as_deref(), Some("Handoff lookup"));
        assert_eq!(t("⠂ Handoff lookup").as_deref(), Some("Handoff lookup"));
        assert_eq!(t("[wip] notes").as_deref(), Some("[wip] notes"));
        assert_eq!(
            t("“Fix” it").as_deref(),
            Some("“Fix” it"),
            "punctuation stays"
        );
        assert_eq!(t("bell\u{7} and\u{1b}[2J").as_deref(), Some("bell and[2J"));
        assert_eq!(t("a\u{202e}bc\u{200b}").as_deref(), Some("abc"));
        for plain in [
            "",
            "✳",
            "my-host.example.com",
            "my-host",
            "claude",
            "~/notes: claude - claude",
            "/path/to/api: zsh",
            "Claude Code",
            "✳ Claude Code",
            "user@my-host: ~/src",
            "[my-host] ~",
            "zsh: ~/src",
            "cargo test ~/src/tde",
            "\u{7}",
            "\u{202e}",
        ] {
            assert_eq!(t(plain), None, "{plain:?}");
        }
    }

    #[test]
    fn the_pane_listing_reads_every_mark_tde_sets() {
        for mark in [marks::LAYOUT, marks::NAV, marks::CONTEXT, marks::CMD] {
            assert!(PANES.contains(&format!("#{{{mark}}}")), "{mark} in {PANES}");
        }
    }

    /// A `dev` layout's three panes, a toggled nav and a toggled sidebar are tde's own; a pane where
    /// `tde nav` was run by hand carries no mark and is the user's.
    #[test]
    fn marked_panes_running_tde_are_chrome_and_a_hand_run_nav_or_respawned_shell_is_not() {
        let r = FixtureRunner::new()
            .with(
                &key(&["list-sessions", "-F", SESSIONS]),
                CommandOutput::ok("$1|~|1|~|1700000000|~|1699990000|~||~|\u{f418} api-lint\n"),
            )
            .with(
                &key(&["list-windows", "-a", "-F", WINDOWS]),
                CommandOutput::ok("@1|~|0|~|$1|~|main\n"),
            )
            .with(
                &key(&["list-panes", "-a", "-F", PANES]),
                CommandOutput::ok(concat!(
                    "%1|~|@1|~|dev/nav|~||~||~||~|0|~|200|~|tde|~|/path/to/api\n",
                    "%2|~|@1|~|dev/context|~||~||~||~|0|~|200|~|tde|~|/path/to/api\n",
                    "%3|~|@1|~|dev/status|~||~||~||~|0|~|200|~|tde|~|/path/to/api\n",
                    "%4|~|@1|~||~|1|~||~||~|0|~|200|~|tde|~|/path/to/api\n",
                    "%5|~|@1|~||~||~||~||~|0|~|200|~|tde|~|/path/to/api\n",
                    "%6|~|@1|~||~||~||~||~|0|~|200|~|zsh|~|/path/to/api\n",
                    // Marked, then respawned into a shell: the user's again.
                    "%7|~|@1|~|dev/nav|~||~||~||~|0|~|200|~|zsh|~|/path/to/api\n",
                    "%8|~|@1|~||~|1|~||~||~|0|~|200|~|fish|~|/path/to/api\n",
                    // Just forked, before tde execs.
                    "%9|~|@1|~|dev/nav|~||~||~||~|0|~|200|~|tmux|~|/path/to/api\n",
                    // A sidebar `tde context --toggle` opened.
                    "%10|~|@1|~||~||~|1|~||~|0|~|200|~|tde|~|/path/to/api\n",
                )),
            );
        let items = tmux(r, Env::default()).snapshot().expect("snapshot");
        let chrome: Vec<(&str, Option<&str>)> = items
            .iter()
            .filter_map(|i| match &i.detail {
                Detail::Pane { chrome, .. } => Some((i.id.as_str(), chrome.as_deref())),
                _ => None,
            })
            .collect();
        assert_eq!(
            chrome,
            [
                ("pane:host-a:tmux/%1", Some("dev/nav")),
                ("pane:host-a:tmux/%2", Some("dev/context")),
                ("pane:host-a:tmux/%3", Some("dev/status")),
                ("pane:host-a:tmux/%4", Some("nav")),
                ("pane:host-a:tmux/%5", None),
                ("pane:host-a:tmux/%6", None),
                ("pane:host-a:tmux/%7", None),
                ("pane:host-a:tmux/%8", None),
                ("pane:host-a:tmux/%9", Some("dev/nav")),
                ("pane:host-a:tmux/%10", Some("context")),
            ]
        );
        // The workmux session: keyed by the name tmux knows, shown without the icon.
        let session = &items[0];
        assert_eq!(session.id.as_str(), "session:host-a:tmux/\u{f418} api-lint");
        assert_eq!(session.name, "api-lint");
    }

    #[test]
    fn no_server_is_an_empty_snapshot() {
        let none = CommandOutput::failed(1, "no server running on /tmp/tmux-0/default\n");
        let r = FixtureRunner::new()
            .with(&key(&["list-sessions", "-F", SESSIONS]), none.clone())
            .with(&key(&["list-windows", "-a", "-F", WINDOWS]), none.clone())
            .with(&key(&["list-panes", "-a", "-F", PANES]), none);
        assert!(
            tmux(r, Env::default())
                .snapshot()
                .expect("empty")
                .is_empty()
        );
    }

    #[test]
    fn a_popup_surface_reads_where_its_client_is() {
        let env = Env {
            tmux: Some("/tmp/tmux-0/default,1,0".to_owned()),
            tmux_client: Some("/dev/pts/3".to_owned()),
            ..Env::default()
        };
        let r = FixtureRunner::new()
            .with(
                &key(&[
                    "display-message",
                    "-p",
                    "-c",
                    "/dev/pts/3",
                    "#{session_name}",
                ]),
                CommandOutput::ok("api\n"),
            )
            .with(
                &key(&["display-message", "-p", "-c", "/dev/pts/3", "#{pane_id}"]),
                CommandOutput::ok("%7\n"),
            );
        let t = tmux(r, env);
        assert_eq!(
            t.current().expect("current"),
            Some(ItemId::new("session:host-a:tmux/api"))
        );
        assert_eq!(
            t.focused().expect("focused"),
            Some(ItemId::new("pane:host-a:tmux/%7"))
        );
    }

    #[test]
    fn current_session_comes_from_tmux_pane() {
        let r = FixtureRunner::new().with(
            &key(&["display-message", "-p", "-t", "%3", "#{session_name}"]),
            CommandOutput::ok("notes daily\n"),
        );
        let cur = tmux(r, inside("%3")).current().expect("current");
        assert_eq!(cur, Some(ItemId::new("session:host-a:tmux/notes daily")));
    }

    #[test]
    fn active_names_each_sessions_window_and_each_windows_pane() {
        let r = FixtureRunner::new().with(
            &key(&["list-panes", "-a", "-F", ACTIVE]),
            CommandOutput::ok(
                "1|~|0|~|@1|~|%1\n1|~|1|~|@1|~|%2\n0|~|1|~|@2|~|%3\n1|~|1|~|@3|~|%4\n",
            ),
        );
        let ids: Vec<String> = tmux(r, Env::default())
            .active()
            .expect("active")
            .into_iter()
            .map(|i| i.as_str().to_owned())
            .collect();
        assert_eq!(
            ids,
            [
                "window:host-a:tmux/@1",
                "pane:host-a:tmux/%2",
                "pane:host-a:tmux/%3",
                "window:host-a:tmux/@3",
                "pane:host-a:tmux/%4",
            ]
        );
    }

    #[test]
    fn focus_is_the_active_pane_of_the_active_window() {
        let r = FixtureRunner::new().with(
            &key(&["list-panes", "-s", "-t", "%3", "-F", FOCUS]),
            CommandOutput::ok("0|~|1|~|%1\n1|~|0|~|%3\n1|~|1|~|%4\n"),
        );
        let t = tmux(r, inside("%3"));
        assert_eq!(
            t.focused().expect("focused"),
            Some(ItemId::new("pane:host-a:tmux/%4"))
        );
        assert_eq!(t.own_pane(), Some(ItemId::new("pane:host-a:tmux/%3")));
        let outside = tmux(FixtureRunner::new(), Env::default());
        assert_eq!(outside.focused().expect("ok"), None);
        assert_eq!(outside.own_pane(), None);
    }

    #[test]
    fn outside_tmux_there_is_no_current_session() {
        let cur = tmux(FixtureRunner::new(), Env::default())
            .current()
            .expect("ok");
        assert_eq!(cur, None);
    }

    #[test]
    fn switch_targets_sessions_exactly_and_panes_by_id() {
        let r = FixtureRunner::new()
            .with(
                &key(&["switch-client", "-t", "=api"]),
                CommandOutput::ok(""),
            )
            .with(&key(&["switch-client", "-t", "%2"]), CommandOutput::ok(""));
        let t = tmux(r, inside("%1"));
        assert_eq!(
            t.switch(&ItemId::new("session:host-a:tmux/api"))
                .expect("session"),
            Switched::Done
        );
        assert_eq!(
            t.switch(&ItemId::new("pane:host-a:tmux/%2")).expect("pane"),
            Switched::Done
        );
    }

    #[test]
    fn switch_names_the_client_when_one_is_given() {
        let r = FixtureRunner::new().with(
            &key(&["switch-client", "-c", "/dev/pts/3", "-t", "=api"]),
            CommandOutput::ok(""),
        );
        let env = Env {
            tmux_client: Some("/dev/pts/3".to_owned()),
            ..inside("%1")
        };
        assert_eq!(
            tmux(r, env)
                .switch(&ItemId::new("session:host-a:tmux/api"))
                .expect("switch"),
            Switched::Done
        );
    }

    fn attach_argv(s: Switched) -> Vec<String> {
        match s {
            Switched::Attach(a) => {
                assert_eq!(a.note, None, "tmux attaches to the very target");
                a.argv
            }
            Switched::Done => panic!("outside a client nothing can be switched"),
        }
    }

    #[test]
    fn switch_outside_a_client_attaches_to_the_session() {
        let r =
            FixtureRunner::new().with(&key(&["has-session", "-t", "=api"]), CommandOutput::ok(""));
        let s = tmux(r, Env::default())
            .switch(&ItemId::new("session:host-a:tmux/api"))
            .expect("attach");
        assert_eq!(attach_argv(s), ["tmux", "attach-session", "-t", "=api"]);
    }

    #[test]
    fn switch_outside_a_client_selects_a_window_or_pane_then_attaches_its_session() {
        let r = FixtureRunner::new()
            .with(&key(&["select-window", "-t", "@2"]), CommandOutput::ok(""))
            .with(
                &key(&["display-message", "-p", "-t", "@2", "#{session_id}"]),
                CommandOutput::ok("$1\n"),
            )
            .with(&key(&["select-window", "-t", "%3"]), CommandOutput::ok(""))
            .with(&key(&["select-pane", "-t", "%3"]), CommandOutput::ok(""))
            .with(
                &key(&["display-message", "-p", "-t", "%3", "#{session_id}"]),
                CommandOutput::ok("$2\n"),
            );
        let t = tmux(r, Env::default());
        let window = t
            .switch(&ItemId::new("window:host-a:tmux/@2"))
            .expect("window");
        assert_eq!(attach_argv(window), ["tmux", "attach-session", "-t", "$1"]);
        let pane = t.switch(&ItemId::new("pane:host-a:tmux/%3")).expect("pane");
        assert_eq!(attach_argv(pane), ["tmux", "attach-session", "-t", "$2"]);
    }

    #[test]
    fn switch_outside_a_client_attaches_on_the_items_own_socket() {
        let r = FixtureRunner::new()
            .with(
                "tmux -L tde-test has-session -t =api",
                CommandOutput::ok(""),
            )
            .with(
                "tmux -L tde-test select-window -t %3",
                CommandOutput::ok(""),
            )
            .with("tmux -L tde-test select-pane -t %3", CommandOutput::ok(""))
            .with(
                "tmux -L tde-test display-message -p -t %3 #{session_id}",
                CommandOutput::ok("$2\n"),
            );
        let t = tmux(r, Env::default()).on_socket("tde-test");
        let s = t
            .switch(&ItemId::new("session:host-a:tmux/api"))
            .expect("session");
        assert_eq!(
            attach_argv(s),
            ["tmux", "-L", "tde-test", "attach-session", "-t", "=api"]
        );
        let p = t.switch(&ItemId::new("pane:host-a:tmux/%3")).expect("pane");
        assert_eq!(
            attach_argv(p),
            ["tmux", "-L", "tde-test", "attach-session", "-t", "$2"]
        );
    }

    #[test]
    fn switch_outside_a_client_keeps_a_name_with_a_glyph_and_a_space_whole() {
        let name = "\u{2733} wm-my api";
        let r = FixtureRunner::new().with(
            &key(&["has-session", "-t", &format!("={name}")]),
            CommandOutput::ok(""),
        );
        let s = tmux(r, Env::default())
            .switch(&ItemId::new(format!("session:host-a:tmux/{name}")))
            .expect("attach");
        let Switched::Attach(a) = s else {
            panic!("outside a client it attaches");
        };
        // One argument, never split, and quoted whole when shown.
        assert_eq!(
            a.argv,
            ["tmux", "attach-session", "-t", &format!("={name}")]
        );
        assert_eq!(a.line(), format!("tmux attach-session -t '={name}'"));
    }

    #[test]
    fn switch_outside_a_client_says_when_the_session_is_not_there() {
        let r = FixtureRunner::new()
            .with(
                &key(&["has-session", "-t", "$7"]),
                CommandOutput::failed(1, "can't find session: $7"),
            )
            .with(
                &key(&["has-session", "-t", "=api"]),
                CommandOutput::failed(1, "no server running on /tmp/tmux-0/default"),
            );
        let t = tmux(r, Env::default());
        let err = t
            .switch(&ItemId::new("session:host-a:tmux/$7"))
            .expect_err("gone");
        assert!(matches!(err, AdapterError::SessionGone { .. }), "{err}");
        let err = t
            .switch(&ItemId::new("session:host-a:tmux/api"))
            .expect_err("no server");
        assert!(matches!(err, AdapterError::Failed { .. }), "{err}");
    }

    #[test]
    fn switch_inside_a_client_is_done() {
        let r = FixtureRunner::new().with(
            &key(&["switch-client", "-t", "=api"]),
            CommandOutput::ok(""),
        );
        let s = tmux(r, inside("%1"))
            .switch(&ItemId::new("session:host-a:tmux/api"))
            .expect("switch");
        assert_eq!(s, Switched::Done);
    }

    #[test]
    fn never_acts_on_another_multiplexer() {
        let t = tmux(FixtureRunner::new(), inside("%1"));
        for id in ["session:host-a:rex/api", "session:host-b:tmux/api"] {
            let err = t.switch(&ItemId::new(id)).expect_err("foreign");
            assert!(matches!(err, AdapterError::Foreign { .. }), "{err}");
            let err = t.kill(&ItemId::new(id)).expect_err("foreign");
            assert!(matches!(err, AdapterError::Foreign { .. }), "{err}");
        }
    }

    #[test]
    fn create_rename_and_kill() {
        let r = FixtureRunner::new()
            .with(
                &key(&[
                    "new-session",
                    "-d",
                    "-P",
                    "-F",
                    "#{session_name}",
                    "-s",
                    "web",
                    "-c",
                    "/path/to/web",
                    "env",
                    "claude",
                ]),
                CommandOutput::ok("web\n"),
            )
            .with(
                &key(&["display-message", "-p", "-t", "=web", "#{session_id}"]),
                CommandOutput::ok("$4\n"),
            )
            .with(
                &key(&["rename-session", "-t", "$4", "site.v2"]),
                CommandOutput::ok(""),
            )
            .with(
                &key(&["display-message", "-p", "-t", "$4", "#{session_name}"]),
                CommandOutput::ok("site_v2\n"),
            )
            .with(
                &key(&["kill-session", "-t", "=site_v2"]),
                CommandOutput::ok(""),
            );
        let t = tmux(r, Env::default());
        let id = t
            .create(&NewSession {
                name: "web".to_owned(),
                cwd: "/path/to/web".to_owned(),
                command: Some(vec!["claude".to_owned()]),
            })
            .expect("create");
        assert_eq!(id.as_str(), "session:host-a:tmux/web");
        let id = t.rename(&id, "site.v2").expect("rename");
        assert_eq!(
            id.as_str(),
            "session:host-a:tmux/site_v2",
            "the name tmux kept"
        );
        t.kill(&id).expect("kill");
        for bad in ["-x", ""] {
            let err = t.rename(&id, bad).expect_err("flag-like");
            assert!(matches!(err, AdapterError::BadName { .. }), "{err}");
            let new = NewSession {
                name: bad.to_owned(),
                cwd: "/path/to/web".to_owned(),
                command: None,
            };
            let err = t.create(&new).expect_err("flag-like");
            assert!(matches!(err, AdapterError::BadName { .. }), "{err}");
        }
    }

    #[test]
    fn windows_and_panes_rename_their_window_by_id_and_names_stay_one_argument() {
        let hostile = ["a;b", "$(touch x)", "two words", "#{pane_id} #W"];
        let mut r = FixtureRunner::new();
        for name in hostile {
            // A `#` doubled: tmux expands formats in a name.
            let sent = name.replace('#', "##");
            r = r
                .with(
                    &key(&["rename-window", "-t", "@3", &sent]),
                    CommandOutput::ok(""),
                )
                .with(
                    &key(&["rename-window", "-t", "%7", &sent]),
                    CommandOutput::ok(""),
                );
        }
        let t = tmux(r, Env::default());
        let window = ItemId::new("window:host-a:tmux/@3");
        let pane = ItemId::new("pane:host-a:tmux/%7");
        for name in hostile {
            assert_eq!(
                t.rename(&window, name).expect("window"),
                window,
                "ids survive"
            );
            assert_eq!(t.rename(&pane, name).expect("pane"), pane);
        }
        for bad in ["", "-x", "--help", "a\nb"] {
            let err = t.rename(&pane, bad).expect_err("refused");
            assert!(
                matches!(err, AdapterError::BadName { .. }),
                "{bad:?}: {err}"
            );
        }
        let err = t
            .rename(&ItemId::new("pane:host-a:rex/session:s/block:b"), "x")
            .expect_err("foreign");
        assert!(matches!(err, AdapterError::Foreign { .. }), "{err}");
    }

    /// tmux before 3.2 fails `new-session -e` and `new-window -e` outright: there a
    /// session or window tde creates carries no `TDE_SPAWN_PARENT`, and lineage
    /// falls back to what the daemon infers. 3.2 and later get it.
    #[test]
    fn the_parent_variable_is_passed_only_to_tmux_3_2_and_later() {
        let parent = r#"TDE_SPAWN_PARENT={"session":"$0","pane":"%1"}"#;
        let new = |with: bool| {
            let mut args = vec![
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
            if with {
                args.extend(["-e", parent]);
            }
            key(&args)
        };
        let window = |with: bool| {
            let mut args = vec!["new-window", "-P", "-F", "#{pane_id}", "-c", "/path/to/web"];
            if with {
                args.extend(["-e", parent]);
            }
            key(&args)
        };
        for (version, with) in [
            ("tmux 3.1c\n", false),
            ("tmux 2.9a\n", false),
            ("tmux 3.2a\n", true),
            ("tmux next-3.6\n", true),
        ] {
            // Only the command lines this version should run are answered.
            let r = FixtureRunner::new()
                .with(&key(&["-V"]), CommandOutput::ok(version))
                .with(&new(with), CommandOutput::ok("web\n"))
                .with(&window(with), CommandOutput::ok("%5\n"));
            let t = tmux(r, inside("%1"));
            let id = t
                .create(&NewSession {
                    name: "web".to_owned(),
                    cwd: "/path/to/web".to_owned(),
                    command: None,
                })
                .unwrap_or_else(|e| panic!("{version}: {e}"));
            assert_eq!(id.as_str(), "session:host-a:tmux/web");
            let pane = t
                .open_pane(None, "/path/to/web", &[])
                .unwrap_or_else(|e| panic!("{version}: {e}"));
            assert_eq!(pane.as_str(), "pane:host-a:tmux/%5");
        }
    }

    #[test]
    fn tmux_versions_read_as_taking_e_from_3_2() {
        for (v, takes) in [
            ("tmux 3.4", true),
            ("tmux 3.2", true),
            ("tmux 3.2a", true),
            ("tmux 3.1c", false),
            ("tmux 3.0", false),
            ("tmux 2.9a", false),
            ("tmux next-3.6", true),
            ("tmux openbsd-7.5", true),
            ("tmux master", true),
            ("", true),
        ] {
            assert_eq!(takes_env(v), takes, "{v:?}");
        }
    }

    #[test]
    fn a_session_id_key_is_targeted_as_the_id_and_a_vanished_one_is_gone() {
        let gone = || CommandOutput::failed(1, "can't find session: $7");
        let r = FixtureRunner::new()
            .with(&key(&["kill-session", "-t", "$3"]), CommandOutput::ok(""))
            .with(&key(&["kill-session", "-t", "$7"]), gone())
            .with(&key(&["switch-client", "-t", "$7"]), gone());
        let t = tmux(r, inside("%1"));
        t.kill(&ItemId::new("session:host-a:tmux/$3"))
            .expect("by id");
        let id = ItemId::new("session:host-a:tmux/$7");
        for err in [t.kill(&id), t.switch(&id).map(drop)] {
            let err = err.expect_err("gone");
            assert!(matches!(err, AdapterError::SessionGone { .. }), "{err}");
        }
        // A name that reads as an id would be taken for one.
        let err = t
            .create(&NewSession {
                name: "$3".to_owned(),
                cwd: "/path/to/web".to_owned(),
                command: None,
            })
            .expect_err("id-like");
        assert!(matches!(err, AdapterError::BadName { .. }), "{err}");
    }

    #[test]
    fn a_socket_path_prefixes_every_call_and_drops_the_current_pane() {
        let r = FixtureRunner::new()
            .with(
                "tmux -S /path/to/tmux-1000/x list-panes -a -F #{window_active}|~|#{pane_active}|~|#{window_id}|~|#{pane_id}",
                CommandOutput::ok("1|~|1|~|@1|~|%1\n"),
            );
        let env = Env {
            tmux: Some("/path/to/tmux-1000/default,1,0".into()),
            tmux_pane: Some("%9".into()),
            ..Env::default()
        };
        let t = tmux(r, env).on_socket_path("/path/to/tmux-1000/x");
        assert_eq!(t.active().expect("active").len(), 2);
        assert_eq!(t.own_pane(), None, "not inside that server");
        assert_eq!(t.current().expect("current"), None);
    }

    #[test]
    fn a_private_socket_prefixes_every_call() {
        let r = FixtureRunner::new().with(
            "tmux -L tde-test kill-session -t =api",
            CommandOutput::ok(""),
        );
        tmux(r, Env::default())
            .on_socket("tde-test")
            .kill(&ItemId::new("session:host-a:tmux/api"))
            .expect("kill");
    }

    #[test]
    fn send_types_literally_then_presses_enter() {
        let r = FixtureRunner::new()
            .with(
                &key(&["send-keys", "-t", "%3", "-l", "--", "-n fix it; now"]),
                CommandOutput::ok(""),
            )
            .with(
                &key(&["send-keys", "-t", "%3", "Enter"]),
                CommandOutput::ok(""),
            )
            .with(
                &key(&["send-keys", "-t", "=api:", "-l", "--", "hi"]),
                CommandOutput::ok(""),
            )
            .with(
                &key(&["send-keys", "-t", "=api:", "Enter"]),
                CommandOutput::ok(""),
            );
        let t = tmux(r, Env::default());
        t.send(&ItemId::new("pane:host-a:tmux/%3"), "-n fix it; now")
            .expect("pane");
        t.send(&ItemId::new("session:host-a:tmux/api"), "hi")
            .expect("session");
        let err = t
            .send(&ItemId::new("window:host-a:tmux/@1"), "hi")
            .expect_err("a window has no one pane");
        assert!(matches!(err, AdapterError::Foreign { .. }), "{err}");
    }

    #[test]
    fn type_text_types_literally_with_no_enter() {
        // Only the literal send is in the fixture: an Enter would not match it.
        let r = FixtureRunner::new().with(
            &key(&["send-keys", "-t", "%3", "-l", "--", "1"]),
            CommandOutput::ok(""),
        );
        let t = tmux(r, Env::default());
        assert!(t.types_keys());
        t.type_text(&ItemId::new("pane:host-a:tmux/%3"), "1")
            .expect("pane");
        assert!(
            t.send(&ItemId::new("pane:host-a:tmux/%3"), "1").is_err(),
            "the fixture refuses an Enter"
        );
    }

    #[test]
    fn capture_prints_the_visible_screen_with_colors() {
        let r = FixtureRunner::new()
            .with(
                &key(&["capture-pane", "-p", "-e", "-t", "%3"]),
                CommandOutput::ok("\u{1b}[1mcargo\u{1b}[0m test\n"),
            )
            .with(
                &key(&["capture-pane", "-p", "-e", "-t", "=api:"]),
                CommandOutput::ok("$ \n"),
            );
        let t = tmux(r, Env::default());
        let s = t
            .capture(&ItemId::new("pane:host-a:tmux/%3"))
            .expect("pane");
        assert_eq!(s.text, "\u{1b}[1mcargo\u{1b}[0m test\n");
        let s = t
            .capture(&ItemId::new("session:host-a:tmux/api"))
            .expect("the session's active pane");
        assert_eq!(s.text, "$ \n");
        let err = t
            .capture(&ItemId::new("pane:host-a:rex/x/block:1"))
            .expect_err("foreign");
        assert!(matches!(err, AdapterError::Foreign { .. }), "{err}");
    }

    const ROOT_KEYS: &str = concat!(
        r##"bind-key    -T root C-h     if-shell -F "#{@vim}" { send-keys C-h } { select-pane -L }"##,
        "\n",
        r"bind-key  -T root MouseDown1Pane            select-pane -t = \; send-keys -M",
        "\n",
        "bind-key -r -T root M-Up resize-pane -U\n",
    );
    const PREFIX_KEYS: &str = concat!(
        "bind-key    -T prefix c       new-window\n",
        r#"bind-key    -T prefix \"      split-window"#,
        "\n",
        r"bind-key    -T prefix \;      last-pane",
        "\n",
        "bind-key    -T prefix '#'     list-buffers\n",
        r"bind-key    -T prefix \\      send-prefix",
        "\n",
    );

    fn bound() -> FixtureRunner {
        FixtureRunner::new()
            .with(
                &key(&["show-options", "-gv", "prefix"]),
                CommandOutput::ok("C-a\n"),
            )
            .with(
                &key(&["list-keys", "-T", "root"]),
                CommandOutput::ok(ROOT_KEYS),
            )
            .with(
                &key(&["list-keys", "-T", "prefix"]),
                CommandOutput::ok(PREFIX_KEYS),
            )
    }

    #[test]
    fn bindings_read_root_and_prefix_tables() {
        let got = tmux(bound(), Env::default()).bindings().expect("bindings");
        let pairs: Vec<(KeyTable, &str, &str)> = got
            .iter()
            .map(|b| (b.table.clone(), b.keys.as_str(), b.command.as_str()))
            .collect();
        assert!(got[2].repeat, "bind-key -r: {:?}", got[2]);
        assert!(!got[3].repeat);
        assert_eq!(
            pairs,
            [
                (
                    KeyTable::Root,
                    "C-h",
                    "if-shell -F \"#{@vim}\" { send-keys C-h } { select-pane -L }"
                ),
                (
                    KeyTable::Root,
                    "MouseDown1Pane",
                    r"select-pane -t = \; send-keys -M"
                ),
                (KeyTable::Root, "M-Up", "resize-pane -U"),
                (KeyTable::Prefix, "C-a c", "new-window"),
                (KeyTable::Prefix, "C-a \"", "split-window"),
                (KeyTable::Prefix, "C-a ;", "last-pane"),
                (KeyTable::Prefix, "C-a #", "list-buffers"),
                (KeyTable::Prefix, "C-a \\", "send-prefix"),
            ]
        );
    }

    #[test]
    fn bindings_carry_the_notes_list_keys_n_prints() {
        // tmux prints the key unescaped, padded to a column, after `-P`'s text.
        let notes = concat!(
            " c       Create a new window\n",
            " \"       Split window vertically\n",
            " ;       Move to the previously active pane\n",
            " #       List all paste buffers\n",
        );
        let r = bound()
            .with(
                &key(&["list-keys", "-N", "-P", "", "-T", "prefix"]),
                CommandOutput::ok(notes),
            )
            .with(
                &key(&["list-keys", "-N", "-P", "", "-T", "root"]),
                CommandOutput::ok(" M-Up    Resize the pane up\n"),
            );
        let got = tmux(r, Env::default()).bindings().expect("bindings");
        let noted: Vec<(&str, &str)> = got
            .iter()
            .map(|b| (b.keys.as_str(), b.note.as_str()))
            .collect();
        assert_eq!(
            noted,
            [
                ("C-h", ""),
                ("MouseDown1Pane", ""),
                ("M-Up", "Resize the pane up"),
                ("C-a c", "Create a new window"),
                ("C-a \"", "Split window vertically"),
                ("C-a ;", "Move to the previously active pane"),
                ("C-a #", "List all paste buffers"),
                ("C-a \\", ""),
            ]
        );
    }

    #[test]
    fn root_keys_are_the_keyboard_keys_of_the_root_table() {
        let got = tmux(bound(), Env::default()).root_keys().expect("root");
        assert_eq!(
            got,
            [
                (
                    "C-h".to_owned(),
                    "if-shell -F \"#{@vim}\" { send-keys C-h } { select-pane -L }".to_owned()
                ),
                ("M-Up".to_owned(), "resize-pane -U".to_owned()),
            ]
        );
    }

    #[test]
    fn modifier_prefixed_mouse_bindings_are_not_keyboard_keys() {
        let root = concat!(
            "bind-key -T root C-k select-pane -U\n",
            "bind-key -T root M-MouseDown3Pane display-menu -t = -x M -y M \"x\" a b\n",
            "bind-key -T root M-MouseDrag1Pane resize-pane -M\n",
            "bind-key -T root C-MouseDown1Status swap-window -t 0\n",
            "bind-key -T root C-S-WheelUpPane scroll-up\n",
            "bind-key -T root M-Up resize-pane -U\n",
        );
        let key = |a: &[&str]| format!("tmux {}", a.join(" "));
        let r = FixtureRunner::new()
            .with(
                &key(&["show-options", "-gv", "prefix"]),
                CommandOutput::ok("C-b\n"),
            )
            .with(&key(&["list-keys", "-T", "root"]), CommandOutput::ok(root))
            .with(&key(&["list-keys", "-T", "prefix"]), CommandOutput::ok(""));
        let got: Vec<String> = tmux(r, Env::default())
            .root_keys()
            .expect("root")
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(got, ["C-k", "M-Up"]);
    }

    #[test]
    fn no_server_binds_nothing() {
        let none = CommandOutput::failed(1, "no server running on /tmp/tmux-0/default\n");
        let r = FixtureRunner::new()
            .with(&key(&["show-options", "-gv", "prefix"]), none.clone())
            .with(&key(&["list-keys", "-T", "root"]), none.clone())
            .with(&key(&["list-keys", "-T", "prefix"]), none);
        assert!(
            tmux(r, Env::default())
                .bindings()
                .expect("empty")
                .is_empty()
        );
    }

    #[test]
    fn a_binding_runs_through_tmux_own_parser() {
        let r = FixtureRunner::new().with(
            &key(&["if-shell", "-F", "1", "split-window -h"]),
            CommandOutput::ok(""),
        );
        tmux(r, inside("%1"))
            .run_binding(&Binding {
                table: KeyTable::Prefix,
                keys: "C-b %".to_owned(),
                command: "split-window -h".to_owned(),
                args: Vec::new(),
                note: String::new(),
                repeat: false,
            })
            .expect("run");
    }

    #[test]
    fn split_opens_beside_the_pane_tde_runs_in_with_the_command_as_arguments() {
        let f = Float {
            title: "tde · review".to_owned(),
            command: ["sh", "-c", "tuicr 'x; rm -rf ~'"]
                .map(str::to_owned)
                .into(),
            cwd: Some("/path/to/a#b".to_owned()),
            cols: None,
            ..Float::default()
        };
        let r = FixtureRunner::new().with(
            "tmux split-window -h -t %9 -c /path/to/a##b sh -c tuicr 'x; rm -rf ~'",
            CommandOutput::ok(""),
        );
        let env = Env {
            tmux: Some("/tmp/tmux-1/default,1,0".to_owned()),
            tmux_pane: Some("%9".to_owned()),
            ..Env::default()
        };
        let t = tmux(r, env);
        t.split(&f).expect("split");
        assert!(!t.in_popup(), "a pane is no popup");
    }

    #[test]
    fn float_opens_a_popup_over_the_pane_tde_runs_in() {
        let f = Float {
            title: "tde · portal".to_owned(),
            command: ["tde", "portal"].map(str::to_owned).into(),
            cwd: None,
            cols: Some(120),
            ..Float::default()
        };
        let r = FixtureRunner::new().with(
            "tmux display-popup -E -t %9 -w 80% -h 70% -T tde · portal tde portal",
            CommandOutput::ok(""),
        );
        let env = Env {
            tmux_pane: Some("%9".to_owned()),
            ..Env::default()
        };
        tmux(r, env).float(&f).expect("popup");
    }

    #[test]
    fn float_reports_a_refused_popup() {
        let f = Float {
            title: "tde · portal".to_owned(),
            command: ["tde", "portal"].map(str::to_owned).into(),
            cwd: None,
            cols: Some(120),
            ..Float::default()
        };
        let r = FixtureRunner::new().with(
            "tmux display-popup -E -w 80% -h 70% -T tde · portal tde portal",
            CommandOutput::failed(1, "no current client\n"),
        );
        let err = tmux(r, Env::default()).float(&f).expect_err("refused");
        assert!(err.to_string().contains("no current client"), "{err}");
    }

    #[test]
    fn float_fills_a_narrow_client() {
        let f = Float {
            title: "tde · portal".to_owned(),
            command: ["tde", "portal"].map(str::to_owned).into(),
            cwd: None,
            cols: None,
            ..Float::default()
        };
        let r = FixtureRunner::new()
            .with(
                "tmux display-message -p -t %9 #{client_width}",
                CommandOutput::ok("48\n"),
            )
            .with(
                "tmux display-popup -E -t %9 -w 100% -h 100% -T tde · portal tde portal",
                CommandOutput::ok(""),
            );
        let env = Env {
            tmux_pane: Some("%9".to_owned()),
            ..Env::default()
        };
        tmux(r, env).float(&f).expect("full-window popup");
    }

    #[test]
    fn window_cols_is_the_clients_width() {
        let r = FixtureRunner::new().with(
            "tmux display-message -p -t %9 #{client_width}",
            CommandOutput::ok("57\n"),
        );
        let env = Env {
            tmux_pane: Some("%9".to_owned()),
            ..Env::default()
        };
        assert_eq!(tmux(r, env).window_cols(), Some(57));
        assert_eq!(
            tmux(FixtureRunner::new(), Env::default()).window_cols(),
            None
        );
    }

    #[test]
    fn commands_go_as_separate_arguments_and_directories_as_literals() {
        let r = FixtureRunner::new()
            .with(
                &key(&[
                    "new-window",
                    "-P",
                    "-F",
                    "#{pane_id}",
                    "-c",
                    "/path/to/a##(x)##{y}",
                    "-t",
                    "=api:",
                    "claude",
                    "--resume",
                    "it's; $(x)",
                ]),
                CommandOutput::ok("%4\n"),
            )
            .with(
                &key(&[
                    "new-session",
                    "-d",
                    "-P",
                    "-F",
                    "#{session_name}",
                    "-s",
                    "solo",
                    "-c",
                    "/path/to/a##b",
                    "env",
                    "top",
                ]),
                CommandOutput::ok("solo\n"),
            );
        let t = tmux(r, Env::default());
        let argv = ["claude", "--resume", "it's; $(x)"].map(str::to_owned);
        let pane = t
            .open_pane(
                Some(&ItemId::new("session:host-a:tmux/api")),
                "/path/to/a#(x)#{y}",
                &argv,
            )
            .expect("open pane");
        assert_eq!(pane.as_str(), "pane:host-a:tmux/%4");
        // One word alone would go to the shell: tmux gets it through `env`.
        t.create(&NewSession {
            name: "solo".to_owned(),
            cwd: "/path/to/a#b".to_owned(),
            command: Some(vec!["top".to_owned()]),
        })
        .expect("create");
    }
}
