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
use std::fmt::Write as _;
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
    /// Another bookmark that lost the letter and moved, with its new one.
    pub moved: Option<(String, char)>,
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
    /// A stored target to the id it has now, where the id changed (a tmux session
    /// id restarts with the server) and the name found it again. Set by `resolve`.
    resolved: BTreeMap<String, String>,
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
    /// The write goes to a sibling file and is renamed into place.
    pub fn save(&self, path: &Path) -> Result<(), MarkError> {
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
        let tmp = path.with_extension("yaml.tmp");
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
        self.all().into_iter().find(|m| self.is(&m.target, target))
    }

    /// Whether the stored target `stored` is the item `id`, directly or through
    /// [`Marks::resolve`].
    fn is(&self, stored: &str, id: &str) -> bool {
        stored == id || self.resolved.get(stored).is_some_and(|r| r == id)
    }

    /// Match each bookmark to an item of `items`: by id, else by the same name and
    /// kind (a session that came back with a new id). A bookmark whose target is in
    /// neither form has nothing to point at yet and is left alone.
    pub fn resolve(&mut self, items: &[Item]) {
        self.resolved.clear();
        let mut found = Vec::new();
        for m in self.all() {
            if items.iter().any(|i| i.id.as_str() == m.target) {
                continue;
            }
            let kind = m.target.split(':').next().unwrap_or_default();
            if let Some(i) = items
                .iter()
                .find(|i| i.kind().name() == kind && i.name == m.name)
            {
                found.push((m.target, i.id.to_string()));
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
                let target = self
                    .resolved
                    .get(&m.target)
                    .map_or(m.target.as_str(), String::as_str);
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
        let mut moved = None;
        if let Some(c) = letter
            && let Some(h) = self.holder(c)
            && h.target != target
        {
            if h.from_config {
                return Err(MarkError::InConfig(c));
            }
            let new = self.free_letter(&h.name).filter(|n| *n != c);
            if let Some(m) = self.state.iter_mut().find(|m| m.key == Some(c)) {
                m.key = new;
                m.auto = true;
                moved = new.map(|n| (m.name.clone(), n));
            }
        }
        if let Some(i) = self.state.iter().position(|m| self.is(&m.target, target)) {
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
        if let Some(d) = self.config.iter().find(|d| self.is(&d.target, target)) {
            // Already bookmarked in config: read-only, nothing to add.
            let key = d.key.or(letter).ok_or(MarkError::Full)?;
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
        let resolved = self.resolved.clone();
        self.state
            .retain(|m| m.target != target && resolved.get(&m.target).is_none_or(|r| r != target));
        self.state.len() != before
    }

    /// YAML that promotes the bookmarks made in the portal into config: a
    /// `bookmarks:` list to paste into `config.yaml`. Empty when there are none.
    pub fn export(&self) -> String {
        let mut out = String::new();
        if self.state.is_empty() {
            return out;
        }
        out.push_str("bookmarks:\n");
        for m in &self.state {
            let _ = writeln!(out, "  - name: {}", scalar(&m.name));
            let _ = writeln!(out, "    target: {}", scalar(&m.target));
            if let Some(k) = m.key {
                let _ = writeln!(out, "    key: {k}");
            }
        }
        out
    }
}

/// A YAML scalar: plain when it is safe, else double-quoted.
fn scalar(s: &str) -> String {
    let plain = !s.is_empty()
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '/' | '.' | ':' | '@'))
        && !s.starts_with(['-', ':', '.'])
        && !matches!(
            s.to_ascii_lowercase().as_str(),
            "null" | "true" | "false" | "yes" | "no" | "on" | "off" | "~"
        )
        && s.parse::<f64>().is_err();
    if plain {
        s.to_owned()
    } else {
        format!("{s:?}")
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
        assert_eq!(got.moved, Some(("api".to_owned(), 'a')));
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
    fn export_prints_only_portal_bookmarks_as_config_yaml() {
        let mut m = Marks::from_config(&[def("notes", "t:9", Some('n'))]);
        m.assign("project:example.com/team/api", "api", None)
            .expect("ok");
        m.assign("t:2", "needs: quoting", Some('q')).expect("ok");
        let out = m.export();
        assert!(out.starts_with("bookmarks:\n"), "{out}");
        assert!(
            out.contains("  - name: api\n    target: project:example.com/team/api\n    key: a\n")
        );
        assert!(out.contains("name: \"needs: quoting\""), "{out}");
        assert!(!out.contains("notes"));
        assert_eq!(Marks::default().export(), "");
    }

    fn item(id: &str, name: &str) -> Item {
        let kind = id.split(':').next().expect("ok");
        let detail = if kind == "session" {
            Detail::Session {
                mux: "tmux".into(),
                attached: false,
                key: None,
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
