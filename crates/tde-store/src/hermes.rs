//! Hermes: sessions to panes, and the `state.db` fallback.
//!
//! Hermes runs every session, CLI and Telegram alike, inside its gateway process, so
//! its hooks carry no `$TMUX_PANE`, `$REX_BLOCK` or `$ZELLIJ_PANE_ID`, and the payload
//! `cwd` is the gateway's. tde keys Hermes events on `session_id` and finds the pane
//! two ways, in order:
//!
//! 1. its own launch record (`launches.jsonl`, written when tde starts
//!    `hermes --resume <id>` in a pane), then
//! 2. the argv of a `hermes` process in a pane (process inspection, not screen
//!    scraping): [`resume_id`].
//!
//! A session with no pane (Telegram, cron) keeps its `hermes:<session>` key and still
//! updates its portal item.

use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use tde_core::State;

use crate::event::{Panes, StoreError};
use crate::status::Statuses;

/// tde started a Hermes session in a pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Launch {
    /// When, seconds since the Unix epoch.
    pub at: i64,
    /// The Hermes session id.
    pub session: String,
    /// The pane.
    pub pane: Panes,
}

/// The launch record under the state dir.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launches {
    path: PathBuf,
}

impl Launches {
    /// The record in `state_dir`.
    pub fn new(state_dir: &Path) -> Self {
        Self {
            path: state_dir.join("launches.jsonl"),
        }
    }

    /// Record a launch.
    pub fn append(&self, launch: &Launch) -> Result<(), StoreError> {
        let err = |source| StoreError::Io {
            path: self.path.clone(),
            source,
        };
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir).map_err(err)?;
        }
        let mut line = serde_json::to_string(launch).map_err(|e| err(e.into()))?;
        line.push('\n');
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .and_then(|mut f| f.write_all(line.as_bytes()))
            .map_err(err)
    }

    /// Every launch, oldest first. Missing file: none.
    pub fn read(&self) -> Result<Vec<Launch>, StoreError> {
        match fs::read_to_string(&self.path) {
            Ok(t) => Ok(t
                .lines()
                .filter_map(|l| serde_json::from_str(l).ok())
                .collect()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(source) => Err(StoreError::Io {
                path: self.path.clone(),
                source,
            }),
        }
    }
}

/// The session id in a `hermes` argv: `--resume <id>`, `--resume=<id>`, `-r <id>`.
/// `latest` names no session and gives `None`.
pub fn resume_id<S: AsRef<str>>(argv: &[S]) -> Option<String> {
    let program = argv.first()?.as_ref();
    let base = program.rsplit(['/', '\\']).next().unwrap_or(program);
    if base != "hermes" && base != "hermes.exe" {
        return None;
    }
    let mut it = argv.iter().skip(1).map(AsRef::as_ref);
    while let Some(a) = it.next() {
        let id = if a == "--resume" || a == "-r" {
            it.next()
        } else {
            a.strip_prefix("--resume=")
        };
        if let Some(id) = id.filter(|id| !id.is_empty() && *id != "latest") {
            return Some(id.to_owned());
        }
    }
    None
}

/// The pane of `session`: the newest launch record first, then a pane whose process
/// argv resumes it.
pub fn pane_for(
    session: &str,
    launches: &[Launch],
    procs: &[(Panes, Vec<String>)],
) -> Option<Panes> {
    launches
        .iter()
        .rev()
        .find(|l| l.session == session)
        .map(|l| l.pane.clone())
        .or_else(|| {
            procs
                .iter()
                .find(|(_, argv)| resume_id(argv).as_deref() == Some(session))
                .map(|(p, _)| p.clone())
        })
}

/// Give every Hermes status the pane it runs in, where one is known. `procs` is each
/// pane's process argv, from the mux adapters.
pub fn attach_panes(statuses: &mut Statuses, launches: &[Launch], procs: &[(Panes, Vec<String>)]) {
    for (_, s) in statuses.iter_mut() {
        if s.agent != "hermes" || !s.pane.is_empty() {
            continue;
        }
        if let Some(p) = s
            .session
            .as_deref()
            .and_then(|id| pane_for(id, launches, procs))
        {
            s.pane = p;
        }
    }
}

/// The fallback when the Hermes hooks are not installed: working or idle from the
/// mtime of `state.db-wal`, which changes on every write the gateway makes. It cannot
/// show blocked: pending approvals live in gateway memory.
pub fn wal_state(wal_mtime: Option<i64>, now: i64, window: i64) -> Option<State> {
    wal_mtime.map(|m| {
        if now - m <= window {
            State::Working
        } else {
            State::Idle
        }
    })
}

/// [`wal_state`] for the gateway in `hermes_home` (read-only: only the mtime).
pub fn wal_state_in(hermes_home: &Path, now: i64, window: i64) -> Option<State> {
    let mtime = fs::metadata(hermes_home.join("state.db-wal"))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_secs()).ok());
    wal_state(mtime, now, window)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Event, Source};
    use crate::signal::Signal;

    fn tmux(p: &str) -> Panes {
        Panes {
            tmux: Some(p.into()),
            ..Panes::default()
        }
    }

    #[test]
    fn resume_ids_from_argv() {
        assert_eq!(
            resume_id(&["hermes", "--resume", "local-abc"]).as_deref(),
            Some("local-abc")
        );
        assert_eq!(
            resume_id(&[
                "/path/to/hermes",
                "--resume=20260101_000000_0a0b0c0d",
                "chat"
            ])
            .as_deref(),
            Some("20260101_000000_0a0b0c0d")
        );
        assert_eq!(resume_id(&["hermes", "-r", "x"]).as_deref(), Some("x"));
        assert_eq!(resume_id(&["hermes", "--resume", "latest"]), None);
        assert_eq!(resume_id(&["hermes", "chat"]), None);
        assert_eq!(resume_id(&["vim", "--resume", "x"]), None);
    }

    #[test]
    fn launch_record_wins_over_argv_and_telegram_keeps_no_pane() {
        let launches = vec![Launch {
            at: 1,
            session: "s1".into(),
            pane: tmux("%1"),
        }];
        let procs = vec![
            (
                tmux("%9"),
                vec!["hermes".into(), "--resume".into(), "s1".into()],
            ),
            (
                tmux("%2"),
                vec!["hermes".into(), "--resume".into(), "s2".into()],
            ),
        ];
        assert_eq!(pane_for("s1", &launches, &procs), Some(tmux("%1")));
        assert_eq!(pane_for("s2", &launches, &procs), Some(tmux("%2")));
        assert_eq!(pane_for("tg", &launches, &procs), None);

        let ev = |session: &str| Event {
            at: 5,
            agent: "hermes".into(),
            event: "on_stream_start".into(),
            session: Some(session.into()),
            pane: Panes::default(),
            cwd: None,
            signal: Signal::Working,
            source: Source::Hook,
        };
        let mut st = Statuses::fold(&[ev("s2"), ev("tg")]);
        attach_panes(&mut st, &launches, &procs);
        let host = tde_core::HostId::new("h");
        let s2 = st.get("hermes:s2").expect("s2");
        assert_eq!(
            Statuses::agent_id(&host, "hermes:s2", s2).as_str(),
            "agent:h:tmux:%2"
        );
        let tg = st
            .get("hermes:tg")
            .expect("telegram session still has a status");
        assert_eq!(
            Statuses::agent_id(&host, "hermes:tg", tg).as_str(),
            "agent:h:hermes:tg"
        );
    }

    #[test]
    fn launches_round_trip() {
        let dir = std::env::temp_dir().join(format!("tde-store-{}-launches", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let l = Launches::new(&dir);
        assert!(l.read().expect("empty").is_empty());
        let launch = Launch {
            at: 1,
            session: "s".into(),
            pane: tmux("%1"),
        };
        l.append(&launch).expect("append");
        assert_eq!(l.read().expect("read"), vec![launch]);
    }

    #[test]
    fn wal_fallback_is_working_or_idle_only() {
        assert_eq!(wal_state(Some(100), 105, 10), Some(State::Working));
        assert_eq!(wal_state(Some(100), 200, 10), Some(State::Idle));
        assert_eq!(wal_state(None, 200, 10), None);
        assert_eq!(wal_state_in(Path::new("/nonexistent/hermes"), 0, 10), None);
    }
}
