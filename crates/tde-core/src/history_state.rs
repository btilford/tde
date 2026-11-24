//! What the user did to a saved conversation inside tde (story
//! tde-history-actions, decision 9 and 10 of the history design): hidden, pinned,
//! tags. It lives in `history.yaml` under the XDG state dir.
//!
//! - **tde-side only.** An agent's own files are never modified or deleted; hiding a
//!   conversation only keeps it out of History until it is shown again.
//! - Keyed by the conversation's item id, so the file does not depend on any
//!   search index or on the `meta.db` cache.
//! - Written like the bookmarks: under an advisory lock, after reading the file
//!   again, so two portals open at once keep each other's changes
//!   ([`HistoryMarks::apply`]).

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::lock::{self, LockError};

/// The state file's name.
pub const FILE: &str = "history.yaml";

/// What is set on one conversation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Mark {
    /// Kept out of History until shown again.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// Listed first in its group, and kept whatever the date range.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// Free-text tags, lowercase ([`tag`]).
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub tags: BTreeSet<String>,
}

impl Mark {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// The state file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct StateFile {
    conversations: BTreeMap<String, Mark>,
}

/// A change to one conversation's marks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change<'a> {
    /// Hide it, or show it again.
    Hide {
        /// The conversation's item id.
        id: &'a str,
        /// Whether it is hidden.
        hidden: bool,
    },
    /// Pin it, or unpin it.
    Pin {
        /// The conversation's item id.
        id: &'a str,
        /// Whether it is pinned.
        pinned: bool,
    },
    /// Add a tag (already through [`tag`]).
    AddTag {
        /// The conversation's item id.
        id: &'a str,
        /// The tag.
        tag: &'a str,
    },
    /// Take a tag off.
    RemoveTag {
        /// The conversation's item id.
        id: &'a str,
        /// The tag.
        tag: &'a str,
    },
}

/// The state file could not be read or written.
#[derive(Debug, thiserror::Error)]
pub enum StateError {
    /// Another tde holds the lock on the state file.
    #[error("{FILE} is locked by another tde")]
    Locked(PathBuf),
    /// The state file could not be read or written.
    #[error("{}: {source}", path.display())]
    Io {
        /// The state file.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The state file is not valid YAML of the expected shape.
    #[error("{}: {message}", path.display())]
    Parse {
        /// The state file.
        path: PathBuf,
        /// What is wrong.
        message: String,
    },
}

/// A tag as stored: trimmed, lowercase, runs of whitespace as `-`, no commas.
/// `None` when nothing is left.
pub fn tag(text: &str) -> Option<String> {
    let t: Vec<&str> = text
        .trim()
        .trim_start_matches('#')
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|w| !w.is_empty())
        .collect();
    let t = t.join("-").to_lowercase();
    (!t.is_empty()).then_some(t)
}

/// The tags and removals a tag prompt's text says: words split by commas or spaces,
/// `-name` removing one. `(added, removed)`.
pub fn parse_tags(text: &str) -> (Vec<String>, Vec<String>) {
    let mut added = Vec::new();
    let mut removed = Vec::new();
    for w in text.split(|c: char| c.is_whitespace() || c == ',') {
        let (list, w) = match w.strip_prefix('-') {
            Some(rest) => (&mut removed, rest),
            None => (&mut added, w),
        };
        if let Some(t) = tag(w)
            && !list.contains(&t)
        {
            list.push(t);
        }
    }
    (added, removed)
}

/// Every conversation's marks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HistoryMarks {
    conversations: BTreeMap<String, Mark>,
}

impl HistoryMarks {
    /// The marks of the state file at `path`; a missing file is none.
    ///
    /// # Errors
    /// [`StateError`] when the file cannot be read or is not the expected YAML.
    pub fn load(path: &Path) -> Result<Self, StateError> {
        let file = match std::fs::read_to_string(path) {
            Ok(text) if text.trim().is_empty() => StateFile::default(),
            Ok(text) => {
                serde_saphyr::from_str::<StateFile>(&text).map_err(|e| StateError::Parse {
                    path: path.to_owned(),
                    message: e.to_string(),
                })?
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => StateFile::default(),
            Err(source) => {
                return Err(StateError::Io {
                    path: path.to_owned(),
                    source,
                });
            }
        };
        Ok(Self {
            conversations: file.conversations,
        })
    }

    /// The marks on conversation `id`, if any are set.
    pub fn get(&self, id: &str) -> Option<&Mark> {
        self.conversations.get(id)
    }

    /// Whether `id` is hidden.
    pub fn hidden(&self, id: &str) -> bool {
        self.get(id).is_some_and(|m| m.hidden)
    }

    /// Whether `id` is pinned.
    pub fn pinned(&self, id: &str) -> bool {
        self.get(id).is_some_and(|m| m.pinned)
    }

    /// Every tag in use, sorted, for completion.
    pub fn all_tags(&self) -> BTreeSet<String> {
        self.conversations
            .values()
            .flat_map(|m| m.tags.iter().cloned())
            .collect()
    }

    /// Make `changes` and write the state file at `path`, safely against another
    /// tde doing the same: under a lock file the file is read again, so what another
    /// portal saved since this one started is kept, the changes are made on that,
    /// and the result replaces this set. With no `path` the changes are in memory
    /// only (`--fake`).
    ///
    /// # Errors
    /// [`StateError`] when the lock is held for the whole wait, or the file cannot
    /// be read or written. Nothing changes then.
    pub fn apply(&mut self, path: Option<&Path>, changes: &[Change<'_>]) -> Result<(), StateError> {
        let Some(path) = path else {
            for c in changes {
                self.make(*c);
            }
            return Ok(());
        };
        let _lock = lock::take(path, lock::WAIT).map_err(|e| match e {
            LockError::Busy => StateError::Locked(path.to_owned()),
            LockError::Io(source) => StateError::Io {
                path: path.to_owned(),
                source,
            },
        })?;
        let mut fresh = Self::load(path)?;
        for c in changes {
            fresh.make(*c);
        }
        fresh.save(path)?;
        *self = fresh;
        Ok(())
    }

    fn make(&mut self, change: Change<'_>) {
        let id = match change {
            Change::Hide { id, .. }
            | Change::Pin { id, .. }
            | Change::AddTag { id, .. }
            | Change::RemoveTag { id, .. } => id,
        };
        let mark = self.conversations.entry(id.to_owned()).or_default();
        match change {
            Change::Hide { hidden, .. } => mark.hidden = hidden,
            Change::Pin { pinned, .. } => mark.pinned = pinned,
            Change::AddTag { tag, .. } => {
                mark.tags.insert(tag.to_owned());
            }
            Change::RemoveTag { tag, .. } => {
                mark.tags.remove(tag);
            }
        }
        if mark.is_empty() {
            self.conversations.remove(id);
        }
    }

    /// Write the file: to a sibling that is renamed into place. Callers hold the
    /// lock.
    fn save(&self, path: &Path) -> Result<(), StateError> {
        let io_err = |source| StateError::Io {
            path: path.to_owned(),
            source,
        };
        let file = StateFile {
            conversations: self.conversations.clone(),
        };
        let mut text = String::from(
            "# What the tde History view remembers: hidden, pinned and tagged conversations.\n\
             # tde only reads the agents' own files; hiding never deletes anything.\n",
        );
        text.push_str(
            &serde_saphyr::to_string(&file).map_err(|e| StateError::Parse {
                path: path.to_owned(),
                message: e.to_string(),
            })?,
        );
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(io_err)?;
        }
        let tmp = path.with_extension(format!("yaml.{}.tmp", std::process::id()));
        std::fs::write(&tmp, text).map_err(io_err)?;
        std::fs::rename(&tmp, path).map_err(|e| {
            // Do not leave the sibling behind.
            let _ = std::fs::remove_file(&tmp);
            io_err(e)
        })
    }
}

#[cfg(test)]
mod tests;
