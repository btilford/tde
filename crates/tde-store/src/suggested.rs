//! What the surfaces keep of suggested actions
//! ([`tde_core::custom_actions::suggest`]), under `actions/` in the state
//! directory, so the nav and the status bar agree:
//!
//! - `actions/seen/<hash>`: one file per suggestion acted on or dismissed, its
//!   id inside. A file each, so two surfaces marking at once lose nothing. Files
//!   older than [`suggest::TTL`] are removed on the next mark: by then the
//!   suggestion is gone anyway.
//! - `actions/auto/<hash>`: one empty file per `auto` open. The first surface to
//!   see the event creates it (`create_new`) and opens the action; every other one
//!   finds it there and does not, so it opens exactly once. A failed open removes
//!   it again ([`release_auto`]).
//! - `actions/auto/every-<hash>`: when an action last opened on its own on a row,
//!   so it opens at most once per [`suggest::AUTO_EVERY`] there ([`opened_auto`]).
//!
//! [`happened`] reads the event log as suggestions read it, keyed by [`LogKey`].

use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use tde_core::custom_actions::Event as ActionEvent;
use tde_core::custom_actions::suggest::{self, Happened, Happening, Suggestion, SuggestionId};

use crate::{Event, Signal, Source, StoreError};

/// The directory under the state directory.
pub const DIR: &str = "actions";

/// A multiplexer the log names a pane of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LogMux {
    /// tmux: `%3`.
    Tmux,
    /// zellij: the terminal pane number.
    Zellij,
    /// Rex: the block id.
    Rex,
}

impl LogMux {
    /// The name the log writes: `tmux`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Tmux => "tmux",
            Self::Zellij => "zellij",
            Self::Rex => "rex",
        }
    }
}

/// What the log keys an event by ([`Event::key`]): its pane, else a pane-less
/// notice's directory, else the agent's session.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum LogKey {
    /// A pane: `tmux:%3`.
    Pane {
        /// Its multiplexer.
        mux: LogMux,
        /// Its id there.
        pane: String,
    },
    /// The directory a notice with no pane was written in: `dir:/path/to/api`.
    Dir(String),
    /// Anything else: an agent's session (`claude:<session>`).
    Session(String),
}

impl LogKey {
    /// The key as written.
    pub fn parse(key: &str) -> Self {
        let Some((head, rest)) = key.split_once(':') else {
            return Self::Session(key.to_owned());
        };
        let mux = match head {
            "tmux" => LogMux::Tmux,
            "zellij" => LogMux::Zellij,
            "rex" => LogMux::Rex,
            "dir" => return Self::Dir(rest.to_owned()),
            _ => return Self::Session(key.to_owned()),
        };
        Self::Pane {
            mux,
            pane: rest.to_owned(),
        }
    }
}

impl fmt::Display for LogKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pane { mux, pane } => write!(f, "{}:{pane}", mux.name()),
            Self::Dir(dir) => write!(f, "dir:{dir}"),
            Self::Session(key) => f.write_str(key),
        }
    }
}

/// The log as suggestions read it: a finished turn is `agent.done`, a notice its
/// event; a turn starting or a block retires the pane's `agent.done`
/// ([`Happening::Turned`]), and a session starting or ending all its events
/// ([`Happening::Moved`]). Anything else says nothing here. A notice with no pane is
/// keyed by its directory ([`LogKey::Dir`]), so it finds the row by that. A line a
/// hook wrote is trusted; one from `rex events` ([`Source::Rex`]), read from a
/// terminal's output, is not, and never opens an `auto` action.
pub fn happened(events: &[Event]) -> Vec<Happened> {
    events
        .iter()
        .filter_map(|e| {
            let what = match &e.signal {
                Signal::Done => Happening::Event(ActionEvent::AgentDone),
                Signal::Notice { event } => Happening::Event(ActionEvent::from_name(event)?),
                Signal::Working | Signal::Blocked { .. } => Happening::Turned,
                Signal::SessionStart | Signal::SessionEnd => Happening::Moved,
                _ => return None,
            };
            let key = match (&e.signal, e.pane.key(), &e.cwd) {
                (Signal::Notice { .. }, None, Some(cwd)) => LogKey::Dir(cwd.clone()).to_string(),
                _ => e.key(),
            };
            Some(Happened {
                key,
                at: e.at,
                what,
                cwd: e.cwd.clone(),
                trusted: e.source == Source::Hook,
            })
        })
        .collect()
}

/// FNV-1a: a stable name for an id, the same in every build and process.
fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// A file's name for `text`.
fn hashed(text: &str) -> String {
    format!("{:016x}", fnv(text))
}

fn io_err(path: &Path) -> impl FnOnce(io::Error) -> StoreError + use<> {
    let path = path.to_owned();
    move |source| StoreError::Io { path, source }
}

/// The files in `dir` older than `keep`, by their modified time.
fn older_than(dir: &Path, keep: std::time::Duration) -> Vec<PathBuf> {
    let Ok(list) = fs::read_dir(dir) else {
        return Vec::new();
    };
    list.flatten()
        .filter(|f| {
            f.metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > keep)
        })
        .map(|f| f.path())
        .collect()
}

/// The suggestions acted on or dismissed, a file each under `actions/seen/`.
#[derive(Debug, Clone)]
pub struct Seen {
    dir: PathBuf,
}

impl Seen {
    /// The record in the state directory `state`.
    pub fn new(state: &Path) -> Self {
        Self {
            dir: state.join(DIR).join("seen"),
        }
    }

    /// The ids seen. A file that cannot be read is no record: its suggestion
    /// shows again rather than a surface failing.
    pub fn ids(&self) -> Result<BTreeSet<SuggestionId>, StoreError> {
        let list = match fs::read_dir(&self.dir) {
            Ok(list) => list,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
            Err(e) => return Err(io_err(&self.dir)(e)),
        };
        Ok(list
            .flatten()
            .filter_map(|f| fs::read_to_string(f.path()).ok())
            .map(|id| SuggestionId::from(id.trim_end().to_owned()))
            .collect())
    }

    /// Remember `s` as acted on or dismissed. Marks older than [`suggest::TTL`]
    /// are removed on the way.
    pub fn mark(&self, s: &Suggestion) -> Result<(), StoreError> {
        crate::private::private_dir(&self.dir).map_err(io_err(&self.dir))?;
        for old in older_than(&self.dir, ttl()) {
            let _ = fs::remove_file(old);
        }
        let id = s.id();
        let path = self.dir.join(hashed(id.as_str()));
        crate::private::write_private(&path, id.as_str().as_bytes()).map_err(io_err(&path))
    }
}

fn ttl() -> std::time::Duration {
    std::time::Duration::from_secs(suggest::TTL.unsigned_abs())
}

/// How long an auto claim is kept: past it the event is too old to open anyway.
const CLAIM_KEEP: std::time::Duration = std::time::Duration::from_secs(24 * 3600);

/// What [`claim_auto`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Claim {
    /// This caller opens it.
    Won,
    /// Another surface did, or is: it is not this caller's to open or show.
    Taken,
    /// The action opened on its own on this row less than
    /// [`suggest::AUTO_EVERY`] ago: it is only suggested.
    Limited,
}

fn auto_dir(state: &Path) -> PathBuf {
    state.join(DIR).join("auto")
}

fn claim_path(state: &Path, s: &Suggestion) -> PathBuf {
    auto_dir(state).join(hashed(s.id().as_str()))
}

fn every_path(state: &Path, s: &Suggestion) -> PathBuf {
    auto_dir(state).join(format!("every-{}", hashed(&s.auto_key())))
}

/// Claim the `auto` open of `s` at `now` in the state directory `state`: [`Claim::Won`]
/// for the one caller that creates its file. Claims older than a day are cleared
/// on the way.
pub fn claim_auto(state: &Path, s: &Suggestion, now: i64) -> Result<Claim, StoreError> {
    let dir = auto_dir(state);
    crate::private::private_dir(&dir).map_err(io_err(&dir))?;
    for old in older_than(&dir, CLAIM_KEEP) {
        let _ = fs::remove_file(old);
    }
    let path = claim_path(state, s);
    // Opened already, by this surface or another: not to open or show again.
    if path.exists() {
        return Ok(Claim::Taken);
    }
    let last = fs::read_to_string(every_path(state, s))
        .ok()
        .and_then(|t| t.trim().parse::<i64>().ok());
    if last.is_some_and(|t| now - t < suggest::AUTO_EVERY) {
        return Ok(Claim::Limited);
    }
    let mut open = fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    match open.open(&path) {
        Ok(_) => Ok(Claim::Won),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(Claim::Taken),
        Err(e) => Err(io_err(&path)(e)),
    }
}

/// Give up a [`Claim::Won`] whose open failed, so `s` is suggested again.
pub fn release_auto(state: &Path, s: &Suggestion) -> Result<(), StoreError> {
    let path = claim_path(state, s);
    match fs::remove_file(&path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(io_err(&path)(e)),
        _ => Ok(()),
    }
}

/// Note that `s` opened on its own at `now`: its action does not again on its row
/// for [`suggest::AUTO_EVERY`].
pub fn opened_auto(state: &Path, s: &Suggestion, now: i64) -> Result<(), StoreError> {
    let path = every_path(state, s);
    crate::private::write_private(&path, now.to_string().as_bytes()).map_err(io_err(&path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Panes, Source};

    fn scratch(name: &str) -> PathBuf {
        let dir = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/tmp"))
            .join(format!("tde-store-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn sample(at: i64) -> Suggestion {
        Suggestion {
            action: "review".into(),
            event: ActionEvent::AgentDone,
            at,
            key: "tmux:%1".into(),
            target: tde_core::ItemId::new("pane:host-a:tmux/%1"),
            shown: "api".into(),
            auto: true,
        }
    }

    fn ev(signal: Signal, pane: Option<&str>, cwd: Option<&str>) -> Event {
        Event {
            at: 1,
            agent: "tde".into(),
            event: "x".into(),
            session: None,
            pane: Panes {
                tmux: pane.map(str::to_owned),
                ..Panes::default()
            },
            cwd: cwd.map(str::to_owned),
            signal,
            source: Source::Hook,
        }
    }

    #[test]
    fn an_auto_open_is_claimed_once_released_on_failure_and_limited_per_row() {
        let dir = scratch("claim");
        let s = sample(100);
        assert_eq!(claim_auto(&dir, &s, 100).expect("first"), Claim::Won);
        assert_eq!(claim_auto(&dir, &s, 100).expect("again"), Claim::Taken);
        release_auto(&dir, &s).expect("the open failed");
        assert_eq!(claim_auto(&dir, &s, 101).expect("retry"), Claim::Won);
        opened_auto(&dir, &s, 101).expect("opened");
        let next = sample(200);
        assert_eq!(
            claim_auto(&dir, &next, 200).expect("soon after"),
            Claim::Limited
        );
        let later = 101 + suggest::AUTO_EVERY;
        assert_eq!(claim_auto(&dir, &next, later).expect("later"), Claim::Won);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn seen_ids_persist_and_marks_from_two_surfaces_both_stay() {
        let dir = scratch("seen");
        let (a, b) = (Seen::new(&dir), Seen::new(&dir));
        assert!(a.ids().expect("none yet").is_empty());
        a.mark(&sample(100)).expect("mark");
        b.mark(&sample(200)).expect("mark");
        let ids = a.ids().expect("read");
        assert!(ids.contains(&sample(100).id()) && ids.contains(&sample(200).id()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn log_keys_round_trip() {
        for key in [
            "tmux:%3",
            "zellij:4",
            "rex:block:1",
            "dir:/path/to/api",
            "claude:s1",
        ] {
            assert_eq!(LogKey::parse(key).to_string(), key);
        }
        assert_eq!(
            LogKey::parse("rex:block:1"),
            LogKey::Pane {
                mux: LogMux::Rex,
                pane: "block:1".into()
            }
        );
        assert_eq!(LogKey::parse("dir:/a:b"), LogKey::Dir("/a:b".into()));
    }

    #[test]
    fn the_log_reads_as_events_and_moves() {
        let notice = |e: &str| Signal::Notice { event: e.into() };
        let got = happened(&[
            ev(Signal::Done, Some("%1"), None),
            ev(notice("mr.opened"), Some("%1"), Some("/path/to/api")),
            ev(notice("mr.opened"), None, Some("/path/to/api")),
            ev(notice("deploy.done"), Some("%1"), None),
            ev(Signal::Working, Some("%1"), None),
            ev(Signal::Tool, Some("%1"), None),
            ev(Signal::Idle, Some("%1"), None),
        ]);
        let keys: Vec<(&str, &Happening)> = got.iter().map(|h| (h.key.as_str(), &h.what)).collect();
        assert_eq!(
            keys,
            [
                ("tmux:%1", &Happening::Event(ActionEvent::AgentDone)),
                ("tmux:%1", &Happening::Event(ActionEvent::MrOpened)),
                ("dir:/path/to/api", &Happening::Event(ActionEvent::MrOpened)),
                ("tmux:%1", &Happening::Turned),
            ]
        );
        assert!(got.iter().all(|h| h.trusted), "a hook wrote each");
        let moved = happened(&[ev(Signal::SessionEnd, Some("%1"), None)]);
        assert_eq!(moved[0].what, Happening::Moved);
    }

    #[test]
    fn a_line_from_rex_events_is_not_trusted() {
        let rex = Event {
            source: Source::Rex,
            ..ev(Signal::Done, Some("%1"), None)
        };
        let got = happened(&[rex]);
        assert_eq!(got[0].what, Happening::Event(ActionEvent::AgentDone));
        assert!(
            !got[0].trusted,
            "terminal output never opens an auto action"
        );
    }

    #[test]
    fn a_notice_is_no_agents_status_and_an_older_build_skips_it() {
        let line = serde_json::to_string(&ev(
            Signal::Notice {
                event: "mr.opened".into(),
            },
            Some("%1"),
            None,
        ))
        .expect("json");
        let back: Event = serde_json::from_str(&line).expect("read");
        assert!(crate::Statuses::fold(&[back]).iter().next().is_none());
        // A build without `Notice` meets a `type` it does not know: the line does
        // not parse, and `read_recent` drops it line by line.
        let v: serde_json::Value = serde_json::from_str(&line).expect("value");
        assert_eq!(v["signal"]["type"], "notice");
    }
}
