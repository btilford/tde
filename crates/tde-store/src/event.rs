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

/// How many days of events the log keeps. The portal reads the last week.
pub const KEEP_DAYS: i64 = 14;

/// The file in `events/` that `tde push --no-daemon` queues pushes in, one JSON
/// object per line, until a daemon takes them.
pub const PUSH_QUEUE: &str = "pushes.ndjson";

/// The most bytes the push queue holds: 4 MiB.
pub const PUSH_QUEUE_MAX: u64 = 4 << 20;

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
    /// The worktree database could not be opened, read or written.
    #[error("{}: {source}", path.display())]
    Db {
        /// The database file.
        path: PathBuf,
        /// The underlying error.
        source: rusqlite::Error,
    },
    /// The worktree database was written by a newer tde.
    #[error(
        "{}: schema version {found} is newer than this tde supports ({supported}); upgrade tde",
        path.display()
    )]
    Schema {
        /// The database file.
        path: PathBuf,
        /// The version in the file.
        found: u32,
        /// The newest version this tde knows.
        supported: u32,
    },
    /// A state file that is not what tde wrote (frecency).
    #[error("{}: {message}", path.display())]
    Corrupt {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        message: String,
    },
    /// Another tde holds a state file's lock and did not let go.
    #[error("{}: locked by another tde", path.display())]
    Locked {
        /// The file.
        path: PathBuf,
    },
    /// A path that is not UTF-8, which the database cannot hold.
    #[error("{}: not a UTF-8 path", path.display())]
    NotUtf8 {
        /// The path.
        path: PathBuf,
    },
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

/// tde's data directory, for what the user keeps (History exports): `$TDE_DATA_DIR`,
/// else `$XDG_DATA_HOME/tde`, else `~/.local/share/tde`. The same layout on macOS.
pub fn data_dir() -> Result<PathBuf, StoreError> {
    if let Some(d) = std::env::var_os("TDE_DATA_DIR").filter(|d| !d.is_empty()) {
        return Ok(PathBuf::from(d));
    }
    if let Some(d) = std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()) {
        return Ok(PathBuf::from(d).join("tde"));
    }
    dirs::home_dir()
        .map(|h| h.join(".local").join("share").join("tde"))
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

    /// The pane it names in `kind`.
    pub fn get(&self, kind: tde_core::MuxKind) -> Option<&str> {
        match kind {
            tde_core::MuxKind::Tmux => self.tmux.as_deref(),
            tde_core::MuxKind::Rex => self.rex.as_deref(),
            tde_core::MuxKind::Zellij => self.zellij.as_deref(),
        }
    }

    /// The innermost pane as `<mux>:<id>`: the one the agent actually draws in.
    /// Rex wraps the others, so tmux and zellij win when nested inside it.
    pub fn key(&self) -> Option<String> {
        use crate::suggested::{LogKey, LogMux};
        [
            (LogMux::Tmux, &self.tmux),
            (LogMux::Zellij, &self.zellij),
            (LogMux::Rex, &self.rex),
        ]
        .into_iter()
        .find_map(|(mux, pane)| {
            let pane = pane.clone()?;
            Some(LogKey::Pane { mux, pane }.to_string())
        })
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
    /// A "the user looked at it" event for the status under `key` (see
    /// [`crate::Statuses::key_of`]), from `by` (for example `portal` or `tmux`).
    pub fn viewed(key: &str, by: &str, at: i64) -> Self {
        let (pane, session) = match key.split_once(':') {
            Some(("tmux", id)) => (
                Panes {
                    tmux: Some(id.to_owned()),
                    ..Panes::default()
                },
                None,
            ),
            Some(("zellij", id)) => (
                Panes {
                    zellij: Some(id.to_owned()),
                    ..Panes::default()
                },
                None,
            ),
            Some(("rex", id)) => (
                Panes {
                    rex: Some(id.to_owned()),
                    ..Panes::default()
                },
                None,
            ),
            Some((_, session)) => (Panes::default(), Some(session.to_owned())),
            None => (Panes::default(), None),
        };
        // A session key is `<agent>:<session>`, so the event must carry that agent.
        let agent = match key.split_once(':') {
            Some((a, _)) if pane.is_empty() => a.to_owned(),
            _ => by.to_owned(),
        };
        Self {
            at,
            agent,
            event: "viewed".into(),
            session,
            pane,
            cwd: None,
            signal: Signal::Viewed,
            source: Source::Hook,
        }
    }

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

    /// Append one event to the file of its day. The directory is owner-only (0700)
    /// and each file 0600: the log names projects and what agents are blocked on.
    /// The first event of a new day prunes day files older than [`KEEP_DAYS`].
    pub fn append(&self, event: &Event) -> Result<(), StoreError> {
        let mut dir = fs::DirBuilder::new();
        dir.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            dir.mode(0o700);
        }
        dir.create(&self.dir).map_err(io_err(&self.dir))?;
        let path = self.dir.join(format!("{}.jsonl", utc_date(event.at)));
        let mut line = serde_json::to_string(event).map_err(|e| StoreError::Io {
            path: path.clone(),
            source: e.into(),
        })?;
        line.push('\n');
        let new_day = !path.exists();
        let mut opts = OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        let mut f = opts.open(&path).map_err(io_err(&path))?;
        // Modes on create only cover new paths: tighten a directory or day file an
        // earlier build left more open.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700))
                .map_err(io_err(&self.dir))?;
            f.set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(io_err(&path))?;
        }
        f.write_all(line.as_bytes()).map_err(io_err(&path))?;
        if new_day {
            self.prune(event.at, KEEP_DAYS)?;
        }
        Ok(())
    }

    /// The file `tde push --no-daemon` queues pushes in: [`PUSH_QUEUE`] in the
    /// `events/` directory. Its extension keeps it out of the day files that
    /// [`Self::read_recent`] reads and [`Self::prune`] deletes.
    pub fn push_queue(&self) -> PathBuf {
        self.dir.join(PUSH_QUEUE)
    }

    /// Append one queued push (a line of JSON, without its newline) for the daemon
    /// to take when it runs. Under an exclusive lock, so a daemon taking the queue
    /// never loses a line written meanwhile. Refused once the queue holds
    /// [`PUSH_QUEUE_MAX`] bytes: nothing takes it until a daemon runs.
    pub fn queue_push(&self, line: &str) -> Result<(), StoreError> {
        let path = self.push_queue();
        let mut f = self.open_queue(&path)?;
        f.lock().map_err(io_err(&path))?;
        let len = f.metadata().map_err(io_err(&path))?.len();
        if len + line.len() as u64 + 1 > PUSH_QUEUE_MAX {
            return Err(StoreError::Io {
                path,
                source: io::Error::other(format!(
                    "the queue holds {len} bytes, the limit is {PUSH_QUEUE_MAX}: start the \
                     daemon (`tde daemon --ensure`) to take it"
                )),
            });
        }
        let mut line = line.replace('\n', " ");
        line.push('\n');
        f.write_all(line.as_bytes()).map_err(io_err(&path))
    }

    /// Take every queued push, oldest first, and empty the queue. A missing queue
    /// is an empty one.
    pub fn take_pushes(&self) -> Result<Vec<String>, StoreError> {
        let path = self.push_queue();
        match fs::metadata(&path) {
            Ok(m) if m.len() == 0 => return Ok(Vec::new()),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(io_err(&path)(e)),
        }
        let mut f = self.open_queue(&path)?;
        f.lock().map_err(io_err(&path))?;
        let mut text = String::new();
        io::Read::read_to_string(&mut f, &mut text).map_err(io_err(&path))?;
        f.set_len(0).map_err(io_err(&path))?;
        Ok(text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(str::to_owned)
            .collect())
    }

    /// The queue, opened to read and append, owner-only like the day files.
    fn open_queue(&self, path: &Path) -> Result<fs::File, StoreError> {
        let mut dir = fs::DirBuilder::new();
        dir.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            dir.mode(0o700);
        }
        dir.create(&self.dir).map_err(io_err(&self.dir))?;
        let mut opts = OpenOptions::new();
        opts.create(true).read(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        opts.open(path).map_err(io_err(path))
    }

    /// Delete day files more than `keep` days before `now`'s day.
    pub fn prune(&self, now: i64, keep: i64) -> Result<(), StoreError> {
        let cutoff = format!("{}.jsonl", utc_date(now - keep * 86_400));
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Ok(());
        };
        for e in entries.filter_map(Result::ok) {
            let name = e.file_name().to_string_lossy().into_owned();
            // Day files only: YYYY-MM-DD.jsonl sorts by date.
            if name.len() == cutoff.len() && name.ends_with(".jsonl") && name < cutoff {
                let p = e.path();
                fs::remove_file(&p).map_err(io_err(&p))?;
            }
        }
        Ok(())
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
    fn queued_pushes_are_taken_once_and_kept_out_of_the_day_files() {
        let dir = scratch("queue");
        let log = EventLog::new(&dir);
        assert!(log.take_pushes().expect("queue").is_empty(), "no queue yet");
        log.queue_push(r#"{"a":1}"#).expect("queue");
        log.queue_push("{\"b\":\n2}").expect("queue");
        log.append(&ev(1_795_262_400, Signal::Done)).expect("queue");
        assert_eq!(
            log.read_recent(7).expect("queue").len(),
            1,
            "not read as events"
        );
        log.prune(1_795_262_400 + 100 * 86_400, 1).expect("queue");
        assert!(log.push_queue().exists(), "never pruned");
        assert_eq!(
            log.take_pushes().expect("queue"),
            [r#"{"a":1}"#, "{\"b\": 2}"]
        );
        assert!(log.take_pushes().expect("queue").is_empty(), "taken once");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(log.push_queue())
                .expect("queue")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let big = "x".repeat(usize::try_from(PUSH_QUEUE_MAX).expect("queue"));
        assert!(log.queue_push(&big).is_err(), "over the cap");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_day_prunes_old_files_and_the_log_is_owner_only() {
        let dir = scratch("prune");
        let log = EventLog::new(&dir);
        let day = 86_400;
        let t0 = 1_795_262_400; // 2026-11-21
        log.append(&ev(t0 - 20 * day, Signal::Done)).expect("old");
        fs::write(log.dir().join("notes.txt"), "kept").expect("write");
        log.append(&ev(t0 - 3 * day, Signal::Done)).expect("recent");
        log.append(&ev(t0, Signal::Done)).expect("today");
        let mut names: Vec<String> = fs::read_dir(log.dir())
            .expect("dir")
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["2026-11-18.jsonl", "2026-11-21.jsonl", "notes.txt"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = |p: &Path| fs::metadata(p).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode(&log.dir().join("2026-11-21.jsonl")), 0o600);
            assert_eq!(mode(log.dir()), 0o700);
        }
    }

    #[cfg(unix)]
    #[test]
    fn append_tightens_a_log_an_earlier_build_left_open() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = scratch("tighten");
        let log = EventLog::new(&dir);
        let day = log.dir().join("2026-11-21.jsonl");
        fs::create_dir_all(log.dir()).expect("mkdir");
        fs::write(&day, "").expect("write");
        fs::set_permissions(log.dir(), fs::Permissions::from_mode(0o755)).expect("chmod");
        fs::set_permissions(&day, fs::Permissions::from_mode(0o644)).expect("chmod");
        log.append(&ev(1_795_262_400, Signal::Done))
            .expect("append");
        let mode = |p: &Path| fs::metadata(p).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode(log.dir()), 0o700);
        assert_eq!(mode(&day), 0o600);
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
    fn viewed_events_land_on_the_key_they_name() {
        for key in [
            "tmux:%3",
            "zellij:7",
            "rex:block:1",
            "hermes:local-1",
            "pi:abc",
        ] {
            assert_eq!(Event::viewed(key, "portal", 0).key(), key);
        }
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
