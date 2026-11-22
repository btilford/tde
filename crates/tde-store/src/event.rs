//! The event record and the append-only log under `~/.local/state/tde/events/`.
//!
//! One JSON object per line, one file per UTC day (`2026-11-21.jsonl`). A hook appends
//! one line with a single `write` to a file opened for append, so hooks that fire at
//! the same time from different agents never interleave within a line. The log keeps
//! only what the state machine needs, never the raw payload: a Claude
//! `UserPromptSubmit` payload carries the prompt, and a Hermes payload can carry the
//! whole conversation.

use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::signal::Signal;

/// The log could not be read or written.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// A file or directory under the state dir.
    #[error("{}: {source}", path.display())]
    Io {
        /// The path.
        path: PathBuf,
        /// The underlying error.
        source: io::Error,
    },
    /// No state directory could be determined (no home directory).
    #[error("cannot determine the state directory: no home directory")]
    NoStateDir,
}

fn io_err(path: &Path) -> impl FnOnce(io::Error) -> StoreError + '_ {
    move |source| StoreError::Io {
        path: path.to_owned(),
        source,
    }
}

/// tde's state directory: `$TDE_STATE_DIR`, else `$XDG_STATE_HOME/tde`, else
/// `~/.local/state/tde`. The same layout on macOS (which has no XDG state dir), so
/// one path works everywhere.
pub fn state_dir() -> Result<PathBuf, StoreError> {
    if let Some(d) = std::env::var_os("TDE_STATE_DIR").filter(|d| !d.is_empty()) {
        return Ok(PathBuf::from(d));
    }
    if let Some(d) = std::env::var_os("XDG_STATE_HOME").filter(|d| !d.is_empty()) {
        return Ok(PathBuf::from(d).join("tde"));
    }
    dirs::home_dir()
        .map(|h| h.join(".local").join("state").join("tde"))
        .ok_or(StoreError::NoStateDir)
}

/// The panes a hook ran in, from the multiplexers' environment variables. More than
/// one is set when multiplexers nest (tmux inside a Rex block).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Panes {
    /// `$REX_BLOCK`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rex: Option<String>,
    /// `$TMUX_PANE`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmux: Option<String>,
    /// `$ZELLIJ_PANE_ID`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zellij: Option<String>,
}

impl Panes {
    /// The panes named by `env` (a lookup, so tests need no real environment).
    /// Empty values count as unset.
    pub fn from_env(env: impl Fn(&str) -> Option<String>) -> Self {
        let get = |k: &str| env(k).filter(|v| !v.is_empty());
        Self {
            rex: get("REX_BLOCK"),
            tmux: get("TMUX_PANE"),
            zellij: get("ZELLIJ_PANE_ID"),
        }
    }

    /// No pane at all: a Hermes hook, or an agent outside any multiplexer.
    pub fn is_empty(&self) -> bool {
        self.rex.is_none() && self.tmux.is_none() && self.zellij.is_none()
    }

    /// The innermost pane as `<mux>:<id>`: the one the agent actually draws in.
    /// Rex wraps the others, so tmux and zellij win when nested inside it.
    pub fn key(&self) -> Option<String> {
        self.tmux
            .as_ref()
            .map(|p| format!("tmux:{p}"))
            .or_else(|| self.zellij.as_ref().map(|p| format!("zellij:{p}")))
            .or_else(|| self.rex.as_ref().map(|p| format!("rex:{p}")))
    }
}

/// Where an event came from (decision 25: in Rex, `rex events` first, hooks for the
/// gaps).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// An agent or shell hook.
    #[default]
    Hook,
    /// `rex events`.
    Rex,
}

impl Source {
    fn is_hook(&self) -> bool {
        *self == Self::Hook
    }
}

/// One line of the log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// When, in seconds since the Unix epoch.
    pub at: i64,
    /// The agent: `claude`, `opencode`, `pi`, `hermes`, `shell` or `rex`.
    pub agent: String,
    /// The agent's own event name, for example `Stop` or `on_stream_start`.
    pub event: String,
    /// The agent's session id, when the payload has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The panes the hook ran in.
    #[serde(default, skip_serializing_if = "Panes::is_empty")]
    pub pane: Panes,
    /// The agent's working directory, when it reported one. Hermes reports the
    /// gateway's, so it is dropped for Hermes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// What the event means for the state machine.
    pub signal: Signal,
    /// Hook or Rex.
    #[serde(default, skip_serializing_if = "Source::is_hook")]
    pub source: Source,
}

impl Event {
    /// The key a status is tracked under: the pane when the hook knows it, else the
    /// agent's session. Hermes is always keyed on its session, since its hooks never
    /// see a pane (see [`crate::hermes`]).
    pub fn key(&self) -> String {
        if self.agent != "hermes"
            && let Some(p) = self.pane.key()
        {
            return p;
        }
        format!(
            "{}:{}",
            self.agent,
            self.session.as_deref().unwrap_or("unknown")
        )
    }
}

/// The civil date (UTC) of a Unix time, as `YYYY-MM-DD`. Howard Hinnant's
/// `civil_from_days`, so the store needs no date crate.
pub fn utc_date(unix_seconds: i64) -> String {
    let z = unix_seconds.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The event log in one state directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventLog {
    dir: PathBuf,
}

impl EventLog {
    /// The log under `state_dir` (its `events/` subdirectory).
    pub fn new(state_dir: &Path) -> Self {
        Self {
            dir: state_dir.join("events"),
        }
    }

    /// The `events/` directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Append one event to the file of its day.
    pub fn append(&self, event: &Event) -> Result<(), StoreError> {
        fs::create_dir_all(&self.dir).map_err(io_err(&self.dir))?;
        let path = self.dir.join(format!("{}.jsonl", utc_date(event.at)));
        let mut line = serde_json::to_string(event).map_err(|e| StoreError::Io {
            path: path.clone(),
            source: e.into(),
        })?;
        line.push('\n');
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(io_err(&path))?;
        f.write_all(line.as_bytes()).map_err(io_err(&path))
    }

    /// Every event of the last `days` day files, oldest first. A missing directory is
    /// an empty log, and a line that does not parse (a newer tde, a torn write) is
    /// skipped rather than failing the portal.
    pub fn read_recent(&self, days: usize) -> Result<Vec<Event>, StoreError> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(e) => e,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(io_err(&self.dir)(e)),
        };
        let mut files: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
            .collect();
        files.sort();
        let skip = files.len().saturating_sub(days);
        let mut events = Vec::new();
        for path in &files[skip..] {
            let text = fs::read_to_string(path).map_err(io_err(path))?;
            events.extend(
                text.lines()
                    .filter_map(|l| serde_json::from_str::<Event>(l).ok()),
            );
        }
        events.sort_by_key(|e| e.at);
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tde-store-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    fn ev(at: i64, signal: Signal) -> Event {
        Event {
            at,
            agent: "claude".into(),
            event: "Stop".into(),
            session: Some("s1".into()),
            pane: Panes {
                tmux: Some("%3".into()),
                ..Panes::default()
            },
            cwd: None,
            signal,
            source: Source::Hook,
        }
    }

    #[test]
    fn utc_dates() {
        assert_eq!(utc_date(0), "1970-01-01");
        assert_eq!(utc_date(951_782_400), "2000-02-29");
        assert_eq!(utc_date(1_795_305_599), "2026-11-21");
        assert_eq!(utc_date(-1), "1969-12-31");
    }

    #[test]
    fn panes_from_env_prefer_the_innermost() {
        let env = |k: &str| match k {
            "REX_BLOCK" => Some("block:1".to_owned()),
            "TMUX_PANE" => Some("%7".to_owned()),
            "ZELLIJ_PANE_ID" => Some(String::new()),
            _ => None,
        };
        let p = Panes::from_env(env);
        assert_eq!(p.zellij, None, "empty counts as unset");
        assert_eq!(p.key().as_deref(), Some("tmux:%7"));
        assert!(Panes::from_env(|_| None).is_empty());
    }

    #[test]
    fn hermes_is_keyed_on_its_session_even_with_a_pane() {
        let mut e = ev(1, Signal::Working);
        assert_eq!(e.key(), "tmux:%3");
        e.agent = "hermes".into();
        assert_eq!(e.key(), "hermes:s1");
    }

    #[test]
    fn append_then_read_round_trips_and_skips_bad_lines() {
        let dir = scratch("roundtrip");
        let log = EventLog::new(&dir);
        assert!(log.read_recent(7).expect("empty").is_empty());
        log.append(&ev(1_795_262_500, Signal::Working))
            .expect("append");
        log.append(&ev(1_795_262_400, Signal::Done))
            .expect("append");
        let file = log.dir().join("2026-11-21.jsonl");
        let mut text = fs::read_to_string(&file).expect("read");
        text.push_str("not json\n");
        fs::write(&file, text).expect("write");
        let got = log.read_recent(7).expect("read");
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].signal, Signal::Done, "sorted by time");
    }
}
