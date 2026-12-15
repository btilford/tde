//! What the surfaces keep of suggested actions
//! ([`tde_core::custom_actions::suggest`]), under `actions/` in the state
//! directory, so the nav and the status bar agree:
//!
//! - `actions/seen.json`: the suggestions acted on or dismissed, by id, with their
//!   event's time. Entries older than [`suggest::TTL`] are dropped on the next
//!   write: by then the suggestion is gone anyway.
//! - `actions/auto/<hash>`: one empty file per `auto` open. The first surface to
//!   see the event creates it (`create_new`) and opens the action; every other one
//!   finds it there and does not, so it opens exactly once.
//!
//! [`happened`] reads the event log as suggestions read it.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tde_core::custom_actions::Event as ActionEvent;
use tde_core::custom_actions::suggest::{self, Happened, Happening, Suggestion};

use crate::{Event, Signal, StoreError};

/// The directory under the state directory.
pub const DIR: &str = "actions";

/// The log as suggestions read it: a finished turn is `agent.done`, a notice its
/// event, and a turn starting, a block, or a session starting or ending moves the
/// pane on. Anything else says nothing here. A notice with no pane is keyed by its
/// directory, so it finds the row by that ([`Happened::cwd`]).
pub fn happened(events: &[Event]) -> Vec<Happened> {
    events
        .iter()
        .filter_map(|e| {
            let what = match &e.signal {
                Signal::Done => Happening::Event(ActionEvent::AgentDone),
                Signal::Notice { event } => Happening::Event(ActionEvent::from_name(event)?),
                Signal::Working
                | Signal::Blocked { .. }
                | Signal::SessionStart
                | Signal::SessionEnd => Happening::Moved,
                _ => return None,
            };
            let key = match (&e.signal, e.pane.key(), &e.cwd) {
                (Signal::Notice { .. }, None, Some(cwd)) => format!("dir:{cwd}"),
                _ => e.key(),
            };
            Some(Happened {
                key,
                at: e.at,
                what,
                cwd: e.cwd.clone(),
            })
        })
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    id: String,
    at: i64,
}

/// The suggestions acted on or dismissed, in `actions/seen.json`.
#[derive(Debug, Clone)]
pub struct Seen {
    path: PathBuf,
}

impl Seen {
    /// The record in the state directory `state`.
    pub fn new(state: &Path) -> Self {
        Self {
            path: state.join(DIR).join("seen.json"),
        }
    }

    fn entries(&self) -> Result<Vec<Entry>, StoreError> {
        match fs::read(&self.path) {
            // A file that does not parse is no record: suggestions show again
            // rather than a surface failing.
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_default()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(source) => Err(StoreError::Io {
                path: self.path.clone(),
                source,
            }),
        }
    }

    /// The ids seen.
    pub fn ids(&self) -> Result<BTreeSet<String>, StoreError> {
        Ok(self.entries()?.into_iter().map(|e| e.id).collect())
    }

    /// Remember `s` as acted on or dismissed at `now`.
    pub fn mark(&self, s: &Suggestion, now: i64) -> Result<(), StoreError> {
        let mut entries = self.entries()?;
        entries.retain(|e| now - e.at <= suggest::TTL && e.id != s.id());
        entries.push(Entry {
            id: s.id(),
            at: s.at,
        });
        let bytes = serde_json::to_vec(&entries).map_err(|e| StoreError::Io {
            path: self.path.clone(),
            source: io::Error::other(e),
        })?;
        crate::private::write_private(&self.path, &bytes).map_err(|source| StoreError::Io {
            path: self.path.clone(),
            source,
        })
    }
}

/// FNV-1a: a stable name for an id, the same in every build and process.
fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// How long an auto claim is kept: past it the event is too old to open anyway.
const CLAIM_KEEP: std::time::Duration = std::time::Duration::from_secs(24 * 3600);

/// Claim the `auto` open of `s` in the state directory `state`: `true` for the one
/// caller that creates its file, `false` for every other. Claims older than a day
/// are cleared on the way.
pub fn claim_auto(state: &Path, s: &Suggestion) -> Result<bool, StoreError> {
    let dir = state.join(DIR).join("auto");
    let io_err = |path: &Path| {
        let path = path.to_owned();
        move |source| StoreError::Io { path, source }
    };
    crate::private::private_dir(&dir).map_err(io_err(&dir))?;
    if let Ok(list) = fs::read_dir(&dir) {
        for f in list.flatten() {
            let old = f
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > CLAIM_KEEP);
            if old {
                let _ = fs::remove_file(f.path());
            }
        }
    }
    let path = dir.join(format!("{:016x}", fnv(&s.id())));
    let mut open = fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    match open.open(&path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(io_err(&path)(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Panes, Source};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tde-store-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn sample(at: i64) -> Suggestion {
        Suggestion {
            action: "review".into(),
            event: ActionEvent::AgentDone,
            at,
            key: "tmux:%1".into(),
            target: "pane:host-a:tmux/%1".into(),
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
    fn an_auto_open_is_claimed_exactly_once() {
        let dir = scratch("claim");
        let s = sample(100);
        assert!(claim_auto(&dir, &s).expect("first"));
        assert!(!claim_auto(&dir, &s).expect("second"), "the other surface");
        assert!(claim_auto(&dir, &sample(101)).expect("another event"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn seen_ids_persist_and_old_ones_drop() {
        let dir = scratch("seen");
        let seen = Seen::new(&dir);
        assert!(seen.ids().expect("none yet").is_empty());
        seen.mark(&sample(100), 100).expect("mark");
        assert!(seen.ids().expect("read").contains(&sample(100).id()));
        seen.mark(&sample(200 + suggest::TTL), 200 + suggest::TTL)
            .expect("later");
        let ids = seen.ids().expect("read");
        assert!(!ids.contains(&sample(100).id()), "past the TTL");
        assert_eq!(ids.len(), 1);
        let _ = fs::remove_dir_all(&dir);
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
                ("tmux:%1", &Happening::Moved),
            ]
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
