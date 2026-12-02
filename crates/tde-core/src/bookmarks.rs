//! Bookmarks as vim marks (decisions 31 and 33).
//!
//! A bookmark points at an item by its id and may hold a mark letter (`a`-`z`,
//! `A`-`Z`). Two sources feed one set:
//!
//! - `bookmarks:` in the config, **read-only** to tde (the config is a stow symlink);
//! - the per-machine state file `bookmarks.yaml`, written when the portal makes one.
//!
//! A letter set in config always wins. An auto letter (`b`) is sticky: the first
//! letter of the name if it is free, else the next free `a-z`, then `A-Z`, and it is
//! never reshuffled, except when config takes the letter, which moves the auto mark
//! and says so once. This module is pure data and file I/O on a path it is given;
//! the caller decides where the state file lives.

use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Detail, EntityKind, HostId, Item, ItemId, LinkKind};

/// A bookmark written in the config: `bookmarks:` in `config.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BookmarkDef {
    /// The name shown, and the match key when a bookmark's target has moved ids.
    pub name: String,
    /// What it points at: an item id such as `project:example.com/team/api`.
    pub target: String,
    /// The mark letter, `a`-`z` or `A`-`Z`. Config wins over an auto letter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<char>,
}

/// A bookmark made in the portal, as the state file holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateMark {
    /// The name shown.
    pub name: String,
    /// The item id it points at.
    pub target: String,
    /// Its mark letter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<char>,
    /// Whether tde chose the letter (`b`), so it may move when config takes it.
    #[serde(default)]
    pub auto: bool,
}

/// The state file: `bookmarks.yaml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct StateFile {
    bookmarks: Vec<StateMark>,
}

/// A bookmark from either source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    /// The name shown.
    pub name: String,
    /// The item id it points at.
    pub target: String,
    /// Its letter, when it has one.
    pub key: Option<char>,
    /// Whether it comes from config (read-only).
    pub from_config: bool,
}

/// What [`Marks::assign`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assigned {
    /// The letter the bookmark now holds.
    pub key: char,
    /// Another bookmark that lost the letter, with the one it moved to (`None` when
    /// every letter is taken and it is left with none).
    pub moved: Option<(String, Option<char>)>,
}

/// A bookmark that cannot be made or read.
#[derive(Debug, thiserror::Error)]
pub enum MarkError {
    /// The letter is not `a`-`z` or `A`-`Z`.
    #[error("'{0} is not a letter: marks are a-z and A-Z")]
    NotLetter(char),
    /// The letter is set in config, which wins.
    #[error("'{0} is set in the config, which wins")]
    InConfig(char),
    /// The target is bookmarked in config, which tde never writes.
    #[error("{0} is in the config: set its key there")]
    ConfigTarget(String),
    /// Another tde holds the lock on the state file.
    #[error("{} is locked by another tde", .0.file_name().map_or_else(|| "bookmarks.yaml".into(), |n| n.to_string_lossy()))]
    Locked(PathBuf),
    /// All 52 letters are taken.
    #[error("every mark letter is taken")]
    Full,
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

/// Whether `c` can be a mark letter.
pub const fn is_mark(c: char) -> bool {
    c.is_ascii_alphabetic()
}

/// Check the config's bookmarks: a letter is `a`-`z`/`A`-`Z` and held once, and
/// every bookmark has a name and a target. The message names the entry.
pub fn validate(defs: &[BookmarkDef]) -> Result<(), String> {
    let mut seen = HashSet::new();
    for d in defs {
        if d.name.trim().is_empty() || d.target.trim().is_empty() {
            return Err("bookmarks: every bookmark needs a name and a target".to_owned());
        }
        if let Some(k) = d.key {
            if !is_mark(k) {
                return Err(format!(
                    "bookmarks[{}]: key '{k}' is not a letter (a-z, A-Z)",
                    d.name
                ));
            }
            if !seen.insert(k) {
                return Err(format!("bookmarks[{}]: key '{k}' is used twice", d.name));
            }
        }
    }
    Ok(())
}

/// Every bookmark of this machine: the config's, then the state file's.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Marks {
    config: Vec<BookmarkDef>,
    state: Vec<StateMark>,
    /// A bookmark's stored target and name to the id it has now, where the id
    /// changed (a tmux session id restarts with the server) or now belongs to
    /// another name, and the name found it again. Set by `resolve`. Keyed by the
    /// name too, since two bookmarks may hold one stored id once names re-key.
    resolved: BTreeMap<(String, String), String>,
}

impl Marks {
    /// Config bookmarks only, with nothing made in the portal.
    pub fn from_config(config: &[BookmarkDef]) -> Self {
        Self::new(config, Vec::new()).0
    }

    /// Both sources. A state mark whose letter config holds (or that repeats an
    /// earlier state letter) moves to the next free letter; the second value says
    /// so, one notice per move, for the caller to show once.
    pub fn new(config: &[BookmarkDef], state: Vec<StateMark>) -> (Self, Vec<String>) {
        let mut marks = Self {
            config: config.to_vec(),
            state: Vec::new(),
            resolved: BTreeMap::new(),
        };
        let mut notices = Vec::new();
        for mut m in state {
            if let Some(k) = m.key
                && (!is_mark(k) || marks.holder(k).is_some())
            {
                let old = k;
                m.key = marks.free_letter(&m.name);
                m.auto = true;
                notices.push(match m.key {
                    Some(new) => {
                        format!(
                            "'{old} now belongs to another bookmark: {} moved to '{new}",
                            m.name
                        )
                    }
                    None => format!(
                        "'{old} now belongs to another bookmark: {} lost its letter",
                        m.name
                    ),
                });
            }
            marks.state.push(m);
        }
        (marks, notices)
    }

    /// Read the state file at `path`; a missing file is no bookmarks.
    pub fn load(config: &[BookmarkDef], path: &Path) -> Result<(Self, Vec<String>), MarkError> {
        let state = match std::fs::read_to_string(path) {
            Ok(text) if text.trim().is_empty() => StateFile::default(),
            Ok(text) => {
                serde_saphyr::from_str::<StateFile>(&text).map_err(|e| MarkError::Parse {
                    path: path.to_owned(),
                    message: e.to_string(),
                })?
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => StateFile::default(),
            Err(source) => {
                return Err(MarkError::Io {
                    path: path.to_owned(),
                    source,
                });
            }
        };
        Ok(Self::new(config, state.bookmarks))
    }

    /// Write the state file: the bookmarks made in the portal, never the config's.
    /// The write goes to a sibling file and is renamed into place. Callers hold the
    /// lock.
    fn save(&self, path: &Path) -> Result<(), MarkError> {
        let io_err = |source| MarkError::Io {
            path: path.to_owned(),
            source,
        };
        let file = StateFile {
            bookmarks: self.state.clone(),
        };
        let mut text = String::from(
            "# Bookmarks made in the tde portal, one file per machine.\n\
             # Promote one into the config with `tde bookmark export`.\n",
        );
        text.push_str(
            &serde_saphyr::to_string(&file).map_err(|e| MarkError::Parse {
                path: path.to_owned(),
                message: e.to_string(),
            })?,
        );
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(io_err)?;
        }
        let tmp = path.with_extension(format!("yaml.{}.tmp", std::process::id()));
        std::fs::write(&tmp, text).map_err(io_err)?;
        std::fs::rename(&tmp, path).map_err(io_err)
    }

    /// Every bookmark: config first, then the portal's.
    pub fn all(&self) -> Vec<Mark> {
        let cfg = self.config.iter().map(|d| Mark {
            name: d.name.clone(),
            target: d.target.clone(),
            key: d.key,
            from_config: true,
        });
        let st = self.state.iter().map(|m| Mark {
            name: m.name.clone(),
            target: m.target.clone(),
            key: m.key,
            from_config: false,
        });
        cfg.chain(st).collect()
    }

    /// The bookmark on `letter`.
    pub fn holder(&self, letter: char) -> Option<Mark> {
        self.all().into_iter().find(|m| m.key == Some(letter))
    }

    /// The bookmark pointing at `target`.
    pub fn for_target(&self, target: &str) -> Option<Mark> {
        self.all()
            .into_iter()
            .find(|m| self.is(&m.target, &m.name, target))
    }

    /// Whether the bookmark `name` on the stored target `stored` is the item `id`,
    /// directly or through [`Marks::resolve`].
    fn is(&self, stored: &str, name: &str, id: &str) -> bool {
        target_of(&self.resolved, stored, name) == id
    }

    /// The id `mark` points at now: where [`Marks::resolve`] found it, else its
    /// stored target. Hand this, not `mark.target`, to [`Marks::for_target`],
    /// [`Marks::assign`] or [`Marks::remove`], which match on the id it has now.
    pub fn target<'a>(&'a self, mark: &'a Mark) -> &'a str {
        target_of(&self.resolved, &mark.target, &mark.name)
    }

    /// Match each bookmark to an item of `items`: by id, else by the same name and
    /// kind (a session that came back with a new id). A bookmark whose target is in
    /// neither form has nothing to point at yet and is left alone.
    ///
    /// A directory with several names gives its first name the plain ids and each
    /// further one `…#<name>`, so reordering the names moves the ids. When the
    /// target id is there but its item has another name, a bookmark goes to the item
    /// of its own name in the same place, when there is one, and keeps the id when
    /// there is not. Only the mapping changes: the stored target is rewritten the
    /// next time the portal writes that bookmark, and never in the config.
    pub fn resolve(&mut self, items: &[Item]) {
        self.resolved.clear();
        let mut found = Vec::new();
        for m in self.all() {
            let kind = m.target.split(':').next().unwrap_or_default();
            let named = |i: &&Item| i.kind().name() == kind && i.name == m.name;
            if let Some(at) = items.iter().find(|i| i.id.as_str() == m.target) {
                if at.name == m.name {
                    continue;
                }
                let place = places(at, items);
                // A remote project's worktrees may be on several hosts: the one on
                // the target's own host comes first.
                if let Some(i) = items
                    .iter()
                    .filter(named)
                    .filter(|i| places(i, items).iter().any(|p| place.contains(p)))
                    .min_by_key(|i| i.host != at.host)
                {
                    found.push(((m.target.clone(), m.name.clone()), i.id.to_string()));
                }
                continue;
            }
            // Gone: the same name, in the same place first.
            let place = base(&m.target, &m.name);
            if let Some(i) = items
                .iter()
                .filter(named)
                .find(|i| places(i, items).contains(&place))
                .or_else(|| items.iter().find(named))
            {
                found.push(((m.target.clone(), m.name.clone()), i.id.to_string()));
            }
        }
        self.resolved.extend(found);
    }

    /// The bookmarks as graph items, each linked to its target and in its target's
    /// profile. A bookmark whose
    /// target is not in `items` is left out (a link to nothing would be refused),
    /// but keeps its letter in the file.
    pub fn items(&self, items: &[Item], host: &HostId) -> Vec<Item> {
        self.all()
            .into_iter()
            .filter_map(|m| {
                let target = target_of(&self.resolved, &m.target, &m.name).to_owned();
                let to = items.iter().find(|i| i.id.as_str() == target)?;
                let key = m
                    .key
                    .map_or_else(|| format!("n:{}", m.name), |k| k.to_string());
                Some(
                    Item::new(
                        ItemId::on_host(EntityKind::Bookmark, host, &key),
                        m.name,
                        host.clone(),
                        to.profile,
                        Detail::Bookmark { key: m.key },
                    )
                    .link(LinkKind::Bookmarked, &ItemId::new(target)),
                )
            })
            .collect()
    }

    /// The marks already on bookmark items (the sample data's), as portal marks that
    /// are not saved anywhere.
    pub fn from_items(items: &[Item]) -> Self {
        let state = items
            .iter()
            .filter_map(|i| {
                let Detail::Bookmark { key } = i.detail else {
                    return None;
                };
                let to = i.links.iter().find(|l| l.kind == LinkKind::Bookmarked)?;
                Some(StateMark {
                    name: i.name.clone(),
                    target: to.to.to_string(),
                    key,
                    auto: false,
                })
            })
            .collect();
        Self::new(&[], state).0
    }

    /// The next free letter for `name`: its first letter if free, else the next free
    /// `a-z`, then `A-Z`.
    pub fn free_letter(&self, name: &str) -> Option<char> {
        let taken: HashSet<char> = self.all().iter().filter_map(|m| m.key).collect();
        name.chars()
            .next()
            .map(|c| c.to_ascii_lowercase())
            .filter(char::is_ascii_lowercase)
            .into_iter()
            .chain('a'..='z')
            .chain('A'..='Z')
            .find(|c| !taken.contains(c))
    }

    /// Bookmark `target` (shown as `name`) on `letter`, or on the next free letter
    /// when `None`. A target already bookmarked keeps its auto letter (sticky) and
    /// takes an explicit one. An explicit letter held by a bookmark made in the
    /// portal moves that bookmark to a free letter; one held by config is refused.
    pub fn assign(
        &mut self,
        target: &str,
        name: &str,
        letter: Option<char>,
    ) -> Result<Assigned, MarkError> {
        if let Some(c) = letter
            && !is_mark(c)
        {
            return Err(MarkError::NotLetter(c));
        }
        // A target bookmarked in config is read-only: decide before anything moves.
        if let Some(d) = self
            .config
            .iter()
            .find(|d| self.is(&d.target, &d.name, target))
        {
            return match (letter, d.key) {
                (None, Some(key)) => Ok(Assigned { key, moved: None }),
                (Some(c), Some(key)) if c == key => Ok(Assigned { key, moved: None }),
                _ => Err(MarkError::ConfigTarget(d.name.clone())),
            };
        }
        let mut moved = None;
        if let Some(c) = letter
            && let Some(h) = self.holder(c)
            && !self.is(&h.target, &h.name, target)
        {
            if h.from_config {
                return Err(MarkError::InConfig(c));
            }
            let new = self.free_letter(&h.name).filter(|n| *n != c);
            if let Some(m) = self.state.iter_mut().find(|m| m.key == Some(c)) {
                m.key = new;
                m.auto = true;
                moved = Some((m.name.clone(), new));
            }
        }
        if let Some(i) = self
            .state
            .iter()
            .position(|m| self.is(&m.target, &m.name, target))
        {
            let key = match (letter, self.state[i].key) {
                (Some(c), _) => c,
                (None, Some(k)) => k,
                (None, None) => self.free_letter(name).ok_or(MarkError::Full)?,
            };
            let m = &mut self.state[i];
            m.target = target.to_owned();
            m.key = Some(key);
            m.auto = letter.is_none();
            return Ok(Assigned { key, moved });
        }
        let key = match letter {
            Some(c) => c,
            None => self.free_letter(name).ok_or(MarkError::Full)?,
        };
        self.state.push(StateMark {
            name: name.to_owned(),
            target: target.to_owned(),
            key: Some(key),
            auto: letter.is_none(),
        });
        Ok(Assigned { key, moved })
    }

    /// Remove the bookmark on `target`, when the portal made it. Config bookmarks
    /// stay (the config is read-only to tde).
    pub fn remove(&mut self, target: &str) -> bool {
        let before = self.state.len();
        let resolved = &self.resolved;
        self.state
            .retain(|m| target_of(resolved, &m.target, &m.name) != target);
        self.state.len() != before
    }

    /// YAML that promotes the bookmarks made in the portal into config: a
    /// `bookmarks:` list to paste into `config.yaml`. Empty when there are none.
    /// Written by the YAML serializer, so any name round-trips through the config.
    pub fn export(&self) -> Result<String, MarkError> {
        if self.state.is_empty() {
            return Ok(String::new());
        }
        #[derive(Serialize)]
        struct Export {
            bookmarks: Vec<BookmarkDef>,
        }
        let bookmarks = self
            .state
            .iter()
            .map(|m| BookmarkDef {
                name: m.name.clone(),
                target: m.target.clone(),
                key: m.key,
            })
            .collect();
        serde_saphyr::to_string(&Export { bookmarks }).map_err(|e| MarkError::Parse {
            path: PathBuf::from("bookmarks.yaml"),
            message: e.to_string(),
        })
    }

    /// Make `change` and write it to the state file at `path`, safely against another
    /// tde doing the same: under a lock file the file is read again, so what another
    /// portal saved since this one started is kept, the change is made on that, and
    /// the result replaces this set. With no `path` the change is in memory only.
    pub fn apply(
        &mut self,
        path: Option<&Path>,
        change: &Change<'_>,
    ) -> Result<Applied, MarkError> {
        let Some(path) = path else {
            return self.make(change);
        };
        let _lock = Lock::take(path)?;
        let (mut fresh, _) = Self::load(&self.config, path)?;
        fresh.resolved.clone_from(&self.resolved);
        let done = fresh.make(change)?;
        fresh.save(path)?;
        *self = fresh;
        Ok(done)
    }

    /// Write the state file again as it stands once config's letters are applied (a
    /// moved mark is written down, so its notice shows once), under the lock.
    pub fn settle(&mut self, path: &Path) -> Result<(), MarkError> {
        let _lock = Lock::take(path)?;
        let (mut fresh, _) = Self::load(&self.config, path)?;
        fresh.resolved.clone_from(&self.resolved);
        fresh.save(path)?;
        *self = fresh;
        Ok(())
    }

    fn make(&mut self, change: &Change<'_>) -> Result<Applied, MarkError> {
        match *change {
            Change::Assign {
                target,
                name,
                letter,
            } => self.assign(target, name, letter).map(Applied::Assigned),
            Change::Remove { target } => Ok(Applied::Removed(self.remove(target))),
        }
    }
}

/// The id the bookmark `name` on `stored` points at now: what [`Marks::resolve`]
/// mapped it to, else `stored`.
fn target_of<'a>(
    resolved: &'a BTreeMap<(String, String), String>,
    stored: &'a str,
    name: &str,
) -> &'a str {
    resolved
        .get(&(stored.to_owned(), name.to_owned()))
        .map_or(stored, String::as_str)
}

/// The id `id` of an item named `name` without the `#<name>` a further name of a
/// directory carries: the id the directory's first name has, or `id` itself.
///
/// A directory whose real path ends in `#<name>` (`/path/to/notes#notes`, named
/// `notes`) has the same base as `/path/to/notes`. That is harmless: the projects
/// source already skips a further name that would take such a key, and `resolve`
/// only moves a bookmark to an item that also has the bookmark's saved name.
fn base<'a>(id: &'a str, name: &str) -> &'a str {
    id.strip_suffix(name)
        .and_then(|rest| rest.strip_suffix('#'))
        .unwrap_or(id)
}

/// Where `item` is, as the ids that name its directory: its own id without a
/// `#<name>`, and those of its worktrees (a project with a git remote has an id of
/// its own, but its worktree is on the path).
fn places<'a>(item: &'a Item, items: &'a [Item]) -> Vec<&'a str> {
    std::iter::once(base(item.id.as_str(), &item.name))
        .chain(
            items
                .iter()
                .filter(|w| w.kind() == EntityKind::Worktree && w.parents.contains(&item.id))
                .map(|w| base(w.id.as_str(), &w.name)),
        )
        .collect()
}

/// A change to the bookmarks made in the portal.
#[derive(Debug, Clone, Copy)]
pub enum Change<'a> {
    /// Bookmark `target`, on `letter` or the next free one.
    Assign {
        /// The item id.
        target: &'a str,
        /// The name shown.
        name: &'a str,
        /// The letter, or `None` for the next free one.
        letter: Option<char>,
    },
    /// Take the bookmark off `target`.
    Remove {
        /// The item id.
        target: &'a str,
    },
}

/// What [`Marks::apply`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applied {
    /// A bookmark was made.
    Assigned(Assigned),
    /// A bookmark was removed, or there was none to remove.
    Removed(bool),
}

/// An advisory lock on a file beside the state file, held while the state file is
/// read and rewritten ([`crate::lock`]).
struct Lock {
    _file: std::fs::File,
}

/// How long a writer waits for another tde before it gives up.
const LOCK_WAIT: std::time::Duration = crate::lock::WAIT;

impl Lock {
    fn take(state: &Path) -> Result<Self, MarkError> {
        Self::take_for(state, LOCK_WAIT)
    }

    fn take_for(state: &Path, wait: std::time::Duration) -> Result<Self, MarkError> {
        crate::lock::take(state, wait)
            .map(|_file| Self { _file })
            .map_err(|e| match e {
                crate::lock::LockError::Busy => MarkError::Locked(state.to_owned()),
                crate::lock::LockError::Io(source) => MarkError::Io {
                    path: state.to_owned(),
                    source,
                },
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(name: &str, target: &str, key: Option<char>) -> BookmarkDef {
        BookmarkDef {
            name: name.into(),
            target: target.into(),
            key,
        }
    }

    #[test]
    fn auto_letter_is_the_first_letter_then_the_next_free() {
        let mut m = Marks::default();
        assert_eq!(m.assign("t:1", "api", None).expect("ok").key, 'a');
        assert_eq!(m.assign("t:2", "app", None).expect("ok").key, 'b');
        assert_eq!(m.assign("t:3", "9lives", None).expect("ok").key, 'c');
    }

    #[test]
    fn auto_letters_are_sticky_and_never_reshuffle() {
        let mut m = Marks::default();
        m.assign("t:1", "api", None).expect("ok");
        m.assign("t:2", "app", None).expect("ok");
        m.remove("t:1");
        // 'a is free again, but the other mark stays on 'b.
        assert_eq!(m.assign("t:2", "app", None).expect("ok").key, 'b');
        assert_eq!(m.for_target("t:2").expect("ok").key, Some('b'));
    }

    #[test]
    fn falls_through_to_capitals_after_z() {
        let mut m = Marks::default();
        for (i, c) in ('a'..='z').enumerate() {
            m.assign(&format!("t:{i}"), "1", None).expect("ok");
            assert!(m.holder(c).is_some());
        }
        assert_eq!(m.assign("t:more", "1", None).expect("ok").key, 'A');
    }

    #[test]
    fn full_set_is_an_error() {
        let mut m = Marks::default();
        for i in 0..52 {
            m.assign(&format!("t:{i}"), "1", None).expect("ok");
        }
        assert!(matches!(
            m.assign("t:last", "1", None),
            Err(MarkError::Full)
        ));
    }

    #[test]
    fn config_wins_and_the_auto_mark_moves_with_one_notice() {
        let state = vec![StateMark {
            name: "api".into(),
            target: "t:1".into(),
            key: Some('a'),
            auto: true,
        }];
        let (m, notices) = Marks::new(&[def("notes", "t:2", Some('a'))], state);
        assert_eq!(m.holder('a').expect("ok").target, "t:2");
        assert_eq!(m.for_target("t:1").expect("ok").key, Some('b'));
        assert_eq!(notices.len(), 1);
        assert!(notices[0].contains("api moved to 'b"), "{notices:?}");
        // Saved and read back, the conflict is gone, so the notice is not repeated.
        let (_, again) = Marks::new(&[def("notes", "t:2", Some('a'))], m.state.clone());
        assert!(again.is_empty());
    }

    #[test]
    fn explicit_letter_moves_a_portal_mark_and_refuses_a_config_one() {
        let mut m = Marks::from_config(&[def("notes", "t:9", Some('n'))]);
        m.assign("t:1", "api", Some('x')).expect("ok");
        let got = m.assign("t:2", "web", Some('x')).expect("ok");
        assert_eq!(got.key, 'x');
        assert_eq!(got.moved, Some(("api".to_owned(), Some('a'))));
        assert!(matches!(
            m.assign("t:3", "z", Some('n')),
            Err(MarkError::InConfig('n'))
        ));
        assert!(matches!(
            m.assign("t:3", "z", Some('1')),
            Err(MarkError::NotLetter('1'))
        ));
    }

    #[test]
    fn config_bookmarks_cannot_be_removed() {
        let mut m = Marks::from_config(&[def("notes", "t:9", Some('n'))]);
        assert!(!m.remove("t:9"));
        assert_eq!(m.all().len(), 1);
    }

    #[test]
    fn state_file_round_trips_and_a_missing_file_is_empty() {
        let dir = std::env::temp_dir().join(format!("tde-marks-{}", std::process::id()));
        let path = dir.join("state").join("bookmarks.yaml");
        let (empty, _) = Marks::load(&[], &path).expect("ok");
        assert!(empty.all().is_empty());
        let mut m = Marks::default();
        m.assign("project:example.com/team/api", "api", None)
            .expect("ok");
        m.assign("session:host-a:tmux/$1", "web: 1", Some('w'))
            .expect("ok");
        m.save(&path).expect("ok");
        let (back, notices) = Marks::load(&[], &path).expect("ok");
        assert!(notices.is_empty());
        assert_eq!(back, m);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_bad_state_file_names_the_path() {
        let dir = std::env::temp_dir().join(format!("tde-marks-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("ok");
        let path = dir.join("bookmarks.yaml");
        std::fs::write(&path, "bookmarks: 7\n").expect("ok");
        let err = Marks::load(&[], &path).expect_err("an error");
        assert!(err.to_string().contains("bookmarks.yaml"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_prints_only_portal_bookmarks_and_the_config_reads_it_back() {
        let mut m = Marks::from_config(&[def("notes", "t:9", Some('n'))]);
        let names = [
            "api",
            "@home",
            "`tick",
            "needs: quoting",
            "null",
            "\u{1b}[31mred",
            "line\nbreak",
            "#hash",
            "- dash",
            "yes",
        ];
        let keys = ['a', 'y', 'q', 'Y', 'b', 'c', 'd', 'e', 'f', 'g'];
        for (i, (n, k)) in names.iter().zip(keys).enumerate() {
            m.assign(&format!("x:{i}"), n, Some(k)).expect("ok");
        }
        let out = m.export().expect("export");
        assert!(!out.contains("notes"), "{out}");
        let back = crate::Config::parse(&out, Path::new("export.yaml")).expect("config reads it");
        let got: Vec<_> = back
            .bookmarks
            .iter()
            .map(|b| (b.name.as_str(), b.key))
            .collect();
        let want: Vec<_> = names.iter().copied().zip(keys.map(Some)).collect();
        assert_eq!(got, want);
        assert_eq!(Marks::default().export().expect("export"), "");
    }

    #[test]
    fn m_on_a_keyless_config_bookmark_is_refused_and_moves_nothing() {
        let (mut m, _) = Marks::new(
            &[def("notes", "t:9", None)],
            vec![StateMark {
                name: "api".into(),
                target: "t:1".into(),
                key: Some('x'),
                auto: false,
            }],
        );
        let err = m.assign("t:9", "notes", Some('x')).expect_err("refused");
        assert!(matches!(err, MarkError::ConfigTarget(_)), "{err}");
        assert!(err.to_string().contains("set its key there"));
        assert_eq!(m.holder('x').expect("still there").name, "api");
        // With a key of its own it can be marked on that letter again, and `b` reads it.
        let (mut m, _) = Marks::new(&[def("notes", "t:9", Some('n'))], Vec::new());
        assert_eq!(m.assign("t:9", "notes", None).expect("ok").key, 'n');
        assert_eq!(m.assign("t:9", "notes", Some('n')).expect("ok").key, 'n');
        assert!(m.assign("t:9", "notes", Some('k')).is_err());
    }

    #[test]
    fn a_target_that_came_back_under_a_new_id_keeps_its_own_letter() {
        let (mut m, _) = Marks::new(
            &[],
            vec![StateMark {
                name: "web".into(),
                target: "session:host-a:tmux/$1".into(),
                key: Some('w'),
                auto: false,
            }],
        );
        m.resolve(&[item("session:host-a:tmux/$7", "web")]);
        let got = m
            .assign("session:host-a:tmux/$7", "web", Some('w'))
            .expect("ok");
        assert_eq!((got.key, got.moved), ('w', None));
    }

    #[test]
    fn a_displaced_mark_with_no_letter_left_is_reported() {
        let mut m = Marks::default();
        for i in 0..52 {
            m.assign(&format!("t:{i}"), "1", None).expect("ok");
        }
        let got = m.assign("t:new", "new", Some('a')).expect("ok");
        assert_eq!(got.key, 'a');
        assert_eq!(got.moved, Some(("1".to_owned(), None)));
    }

    fn scratch_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tde-marks-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("bookmarks.yaml")
    }

    #[test]
    fn two_portals_keep_each_others_bookmarks() {
        let path = scratch_path("two");
        // Both started from the same (empty) file.
        let (mut a, _) = Marks::load(&[], &path).expect("load");
        let (mut b, _) = Marks::load(&[], &path).expect("load");
        a.apply(
            Some(&path),
            &Change::Assign {
                target: "t:1",
                name: "api",
                letter: None,
            },
        )
        .expect("a");
        let got = b
            .apply(
                Some(&path),
                &Change::Assign {
                    target: "t:2",
                    name: "app",
                    letter: None,
                },
            )
            .expect("b");
        // B saw A's `a` when it re-read, so its own mark took the next letter.
        assert_eq!(
            got,
            Applied::Assigned(Assigned {
                key: 'b',
                moved: None
            })
        );
        let (back, _) = Marks::load(&[], &path).expect("load");
        assert_eq!(back.holder('a').expect("api kept").target, "t:1");
        assert_eq!(back.holder('b').expect("app kept").target, "t:2");
        assert!(
            path.with_extension("yaml.lock").exists(),
            "the lock file stays"
        );
        let _ = std::fs::remove_dir_all(path.parent().expect("dir"));
    }

    #[test]
    fn many_writers_at_once_lose_nothing() {
        let path = scratch_path("many");
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let (mut m, _) = Marks::load(&[], &path).expect("load");
                    m.apply(
                        Some(&path),
                        &Change::Assign {
                            target: &format!("t:{i}"),
                            name: "1",
                            letter: None,
                        },
                    )
                    .expect("apply");
                })
            })
            .collect();
        for h in handles {
            h.join().expect("thread");
        }
        let (back, _) = Marks::load(&[], &path).expect("load");
        assert_eq!(back.all().len(), 8);
        let letters: HashSet<_> = back.all().iter().filter_map(|m| m.key).collect();
        assert_eq!(letters.len(), 8, "every mark has its own letter");
        let _ = std::fs::remove_dir_all(path.parent().expect("dir"));
    }

    #[test]
    fn a_lock_file_left_behind_does_not_block_and_is_never_deleted() {
        let path = scratch_path("left");
        std::fs::create_dir_all(path.parent().expect("dir")).expect("dir");
        let lock = path.with_extension("yaml.lock");
        // What a crashed tde leaves: the file, with no lock held on it.
        std::fs::write(&lock, "").expect("lock");
        let mut m = Marks::default();
        m.apply(
            Some(&path),
            &Change::Assign {
                target: "t:1",
                name: "api",
                letter: None,
            },
        )
        .expect("an unheld lock file is taken");
        assert!(lock.exists(), "the lock file is never deleted");
        let _ = std::fs::remove_dir_all(path.parent().expect("dir"));
    }

    #[test]
    fn a_held_lock_times_out_with_a_clear_error() {
        let path = scratch_path("held");
        let held = Lock::take(&path).expect("first");
        let err = Lock::take_for(&path, std::time::Duration::from_millis(50))
            .err()
            .expect("second waits, then fails");
        assert!(matches!(err, MarkError::Locked(_)), "{err}");
        assert_eq!(err.to_string(), "bookmarks.yaml is locked by another tde");
        drop(held);
        Lock::take_for(&path, std::time::Duration::from_millis(50)).expect("free again");
        let _ = std::fs::remove_dir_all(path.parent().expect("dir"));
    }

    fn item(id: &str, name: &str) -> Item {
        let kind = id.split(':').next().expect("ok");
        let detail = if kind == "session" {
            Detail::Session {
                mux: "tmux".into(),
                attached: false,
                key: None,
                server_started: None,
            }
        } else {
            Detail::Host {
                local: true,
                profiles: crate::Profile::all(),
            }
        };
        Item::new(
            ItemId::new(id),
            name,
            HostId::new("host-a"),
            crate::Profile::Personal,
            detail,
        )
    }

    #[test]
    fn a_bookmark_follows_its_target_to_a_new_id_by_name() {
        let state = vec![StateMark {
            name: "web".into(),
            target: "session:host-a:tmux/$1".into(),
            key: Some('w'),
            auto: false,
        }];
        let (mut m, _) = Marks::new(&[], state);
        let now = [item("session:host-a:tmux/$7", "web")];
        m.resolve(&now);
        assert_eq!(
            m.for_target("session:host-a:tmux/$7").expect("ok").key,
            Some('w')
        );
        let made = m.items(&now, &HostId::new("host-a"));
        assert_eq!(made.len(), 1);
        assert_eq!(made[0].links[0].to.as_str(), "session:host-a:tmux/$7");
        // The file follows the target the next time it is written.
        m.assign("session:host-a:tmux/$7", "web", None).expect("ok");
        assert_eq!(m.state[0].target, "session:host-a:tmux/$7");
    }

    #[test]
    fn a_bookmark_with_no_target_in_sight_makes_no_item_but_keeps_its_letter() {
        let (mut m, _) = Marks::new(
            &[],
            vec![StateMark {
                name: "gone".into(),
                target: "session:host-a:tmux/$1".into(),
                key: Some('g'),
                auto: false,
            }],
        );
        let now = [item("session:host-a:tmux/$2", "other")];
        m.resolve(&now);
        assert!(m.items(&now, &HostId::new("host-a")).is_empty());
        assert_eq!(m.holder('g').expect("ok").name, "gone");
        assert_ne!(m.free_letter("gone"), Some('g'));
    }

    const NOTES: &str = "/path/to/src/notes";

    /// A name of the directory `NOTES`: its project (`id`) and that project's
    /// worktree (`at`, the path with any `#<name>`), as the projects source makes.
    fn named(id: &str, at: &str, name: &str) -> [Item; 2] {
        let project = Item::new(
            ItemId::new(id),
            name,
            HostId::new("host-a"),
            crate::Profile::Personal,
            Detail::Project { remote: None },
        );
        let worktree = Item::new(
            ItemId::new(format!("worktree:host-a:{at}")),
            name,
            HostId::new("host-a"),
            crate::Profile::Personal,
            Detail::Worktree {
                path: NOTES.into(),
                branch: None,
                ahead: 0,
                behind: 0,
                changed: 0,
            },
        )
        .child_of(&ItemId::new(id));
        [project, worktree]
    }

    /// `first` holds the directory's plain ids and `second` the `#<name>` ones.
    fn two_names(first: &str, second: &str) -> Vec<Item> {
        let plain = format!("project:host-a:{NOTES}");
        let further = format!("{NOTES}#{second}");
        let mut items = named(&plain, NOTES, first).to_vec();
        items.extend(named(
            &format!("project:host-a:{further}"),
            &further,
            second,
        ));
        items
    }

    fn portal(name: &str, target: &str, key: char) -> StateMark {
        StateMark {
            name: name.into(),
            target: target.into(),
            key: Some(key),
            auto: false,
        }
    }

    fn linked(m: &Marks, items: &[Item]) -> Vec<(String, String)> {
        m.items(items, &HostId::new("host-a"))
            .into_iter()
            .map(|b| (b.name, b.links[0].to.to_string()))
            .collect()
    }

    #[test]
    fn a_bookmark_stays_on_its_name_when_the_names_of_a_directory_swap() {
        let plain = format!("project:host-a:{NOTES}");
        let wt = format!("worktree:host-a:{NOTES}");
        // Made while `notes` held the plain ids: one in the portal, one in config.
        let (mut m, _) = Marks::new(
            &[def("notes", &wt, Some('W'))],
            vec![portal("notes", &plain, 'n')],
        );
        // sesh's two sessions swapped, so `reviews` now holds the plain ids.
        let now = two_names("reviews", "notes");
        m.resolve(&now);
        let moved = format!("{plain}#notes");
        assert_eq!(
            linked(&m, &now),
            vec![
                ("notes".to_owned(), format!("{wt}#notes")),
                ("notes".to_owned(), moved.clone()),
            ]
        );
        assert_eq!(m.for_target(&moved).expect("on notes").key, Some('n'));
        assert!(m.for_target(&plain).is_none(), "reviews is not bookmarked");
        // The config is never written: the config mark still stores its old id.
        assert_eq!(m.config[0].target, wt);
        // The file follows when the portal writes that bookmark again.
        m.assign(&moved, "notes", None).expect("ok");
        assert_eq!(m.state[0].target, moved);
    }

    #[test]
    fn the_same_name_on_the_plain_ids_is_unchanged() {
        let plain = format!("project:host-a:{NOTES}");
        let (mut m, _) = Marks::new(&[], vec![portal("notes", &plain, 'n')]);
        let now = two_names("notes", "reviews");
        m.resolve(&now);
        assert!(m.resolved.is_empty());
        assert_eq!(linked(&m, &now), vec![("notes".to_owned(), plain.clone())]);
        assert_eq!(m.for_target(&plain).expect("ok").key, Some('n'));
    }

    #[test]
    fn a_saved_name_on_no_item_in_that_place_leaves_the_id() {
        let plain = format!("project:host-a:{NOTES}");
        // The bookmark was renamed, and `docs` is a project elsewhere.
        let mut items = two_names("notes", "reviews");
        items.extend(named(
            "project:host-a:/path/to/src/docs",
            "/path/to/src/docs",
            "docs",
        ));
        let (mut m, _) = Marks::new(&[], vec![portal("docs", &plain, 'd')]);
        m.resolve(&items);
        assert_eq!(linked(&m, &items), vec![("docs".to_owned(), plain)]);
    }

    #[test]
    fn a_project_with_a_remote_is_found_by_its_worktree() {
        // The first name has the remote's id, the further one the directory's.
        let remote = "project:example.com/team/notes";
        let further = format!("{NOTES}#notes");
        let mut now = named(remote, NOTES, "reviews").to_vec();
        now.extend(named(
            &format!("project:host-a:{further}"),
            &further,
            "notes",
        ));
        let (mut m, _) = Marks::new(&[], vec![portal("notes", remote, 'n')]);
        m.resolve(&now);
        assert_eq!(
            linked(&m, &now),
            vec![("notes".to_owned(), format!("project:host-a:{further}"))]
        );
    }

    #[test]
    fn two_bookmarks_on_one_stored_id_resolve_each_by_name() {
        let plain = format!("project:host-a:{NOTES}");
        // `notes` was made before the swap and `reviews` after: both store `plain`.
        let (mut m, _) = Marks::new(
            &[],
            vec![portal("notes", &plain, 'n'), portal("reviews", &plain, 'r')],
        );
        let now = two_names("reviews", "notes");
        m.resolve(&now);
        assert_eq!(
            linked(&m, &now),
            vec![
                ("notes".to_owned(), format!("{plain}#notes")),
                ("reviews".to_owned(), plain.clone()),
            ]
        );
        assert_eq!(m.for_target(&plain).expect("ok").key, Some('r'));
        // Taking the bookmark off reviews leaves the one on notes.
        assert!(m.remove(&plain));
        assert_eq!(m.all().len(), 1);
        assert_eq!(m.all()[0].name, "notes");
    }

    #[test]
    fn a_gone_further_name_is_found_again_in_its_own_place_first() {
        let plain = format!("project:host-a:{NOTES}");
        // A `reviews` elsewhere is listed first, but the bookmark's own directory wins.
        let mut now = named(
            "project:host-a:/path/to/src/other",
            "/path/to/src/other",
            "reviews",
        )
        .to_vec();
        now.extend(two_names("reviews", "notes"));
        let (mut m, _) = Marks::new(
            &[],
            vec![portal("reviews", &format!("{plain}#reviews"), 'r')],
        );
        m.resolve(&now);
        assert_eq!(linked(&m, &now), vec![("reviews".to_owned(), plain)]);
    }

    #[test]
    fn a_moved_target_is_found_removed_and_relettered_by_its_id_now() {
        let (mut m, _) = Marks::new(&[], vec![portal("web", "session:host-a:tmux/$1", 'w')]);
        m.resolve(&[item("session:host-a:tmux/$7", "web")]);
        let mark = m.holder('w').expect("ok");
        // What a bookmark's own row hands over: the id it has now.
        let now = m.target(&mark).to_owned();
        assert_eq!(now, "session:host-a:tmux/$7");
        assert_eq!(m.for_target(&now).expect("ok").key, Some('w'));
        assert!(m.for_target("session:host-a:tmux/$1").is_none());
        let got = m.assign(&now, "web", Some('x')).expect("ok");
        assert_eq!((got.key, got.moved), ('x', None));
        assert_eq!(m.all().len(), 1, "no second mark: {:?}", m.all());
        assert!(m.remove(&now));
        assert!(m.all().is_empty());
    }

    #[test]
    fn a_remote_project_prefers_the_name_on_its_own_host() {
        let remote = "project:example.com/team/notes";
        let further = format!("{NOTES}#notes");
        let on = |host: &str, mut i: Item| {
            i.host = HostId::new(host);
            i.id = ItemId::new(i.id.as_str().replace("host-a", host));
            i.parents = i
                .parents
                .iter()
                .map(|p| ItemId::new(p.as_str().replace("host-a", host)))
                .collect();
            i
        };
        // One clone per host. The project item seen is host-a's; host-b's further
        // name is listed first.
        let [p_a, w_a] = named(remote, NOTES, "reviews");
        let [_, w_b] = named(remote, NOTES, "reviews");
        let [n_a, nw_a] = named(&format!("project:host-a:{further}"), &further, "notes");
        let [n_b, nw_b] = named(&format!("project:host-a:{further}"), &further, "notes");
        let mut w_b = on("host-b", w_b);
        w_b.parents = vec![ItemId::new(remote)];
        let now = vec![
            on("host-b", n_b),
            on("host-b", nw_b),
            p_a,
            w_a,
            w_b,
            n_a,
            nw_a,
        ];
        let (mut m, _) = Marks::new(&[], vec![portal("notes", remote, 'n')]);
        m.resolve(&now);
        assert_eq!(
            linked(&m, &now),
            vec![("notes".to_owned(), format!("project:host-a:{further}"))]
        );
    }

    #[test]
    fn config_validation_names_the_entry() {
        assert!(validate(&[def("a", "t:1", Some('a')), def("b", "t:2", None)]).is_ok());
        let e = validate(&[def("a", "t:1", Some('a')), def("b", "t:2", Some('a'))])
            .expect_err("an error");
        assert!(e.contains("bookmarks[b]") && e.contains("twice"), "{e}");
        let e = validate(&[def("a", "t:1", Some('1'))]).expect_err("an error");
        assert!(e.contains("not a letter"), "{e}");
        assert!(validate(&[def("", "t:1", None)]).is_err());
    }
}
