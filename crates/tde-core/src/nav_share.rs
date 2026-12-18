//! What every nav on this machine shares, so the navs in each session act as one
//! (`nav.share: all`): the lens, the folds, the filter and the row the cursor is
//! on. It lives in `nav.yaml` under the state dir.
//!
//! A multiplexer block or pane belongs to one session, so each session runs a nav
//! of its own. Each writes this file after the user changes one of these, and
//! reads it twice a second; the last write wins. Switching sessions, the nav there
//! already shows the same rows, folded the same, with the cursor on the same row.
//! The scroll offset, `--dense`, `--no-dense` and `--full` stay with each nav: they depend on the
//! size of its pane.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::model::ItemId;

/// The state file's name.
pub const FILE: &str = "nav.yaml";

/// The `nav` section of the config.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct NavConfig {
    /// Whether the navs in every session share their lens, folds, filter and
    /// cursor, so they act as one nav: `all` (the default) or `none`.
    pub share: NavShare,
    /// The status line as the nav's last row, above its footer: `auto` (the
    /// default) in Rex, which has no room for the 1-row status bar; `always`; or
    /// `never`.
    pub status_line: StatusLine,
    /// How `tde nav` opens: `full` (the default: session blocks with their agents,
    /// cards and last output) or `condensed` (one row per session). `z` switches
    /// either way; `tde nav --dense` opens condensed and `--no-dense` (or the phone's
    /// `--full`) full, whatever this says. Asked by `tde configure` (decision 44);
    /// the default is decision 42's.
    pub start: NavStart,
    /// Keep a nav in every window (Rex: tab): the daemon opens one in each window
    /// it has not seen before, where the nav would open with `tde nav --toggle`.
    /// A nav closed in a window stays closed there until `tde nav --toggle` opens it
    /// again; with this on, the toggle acts on its own window only. Off by default.
    pub every_window: bool,
}

/// `nav.start`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum NavStart {
    /// Session blocks with their agents, cards and last output: the default
    /// (decision 42). Decision 44 has `tde configure` ask it.
    #[default]
    Full,
    /// One row per session: state glyph, name, agent and age.
    Condensed,
}

impl NavStart {
    /// Whether the nav opens condensed.
    pub const fn condensed(self) -> bool {
        matches!(self, Self::Condensed)
    }
}

/// `nav.status_line`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum StatusLine {
    /// In Rex, whose blocks are too tall for the status bar's own pane.
    #[default]
    Auto,
    /// In every multiplexer.
    Always,
    /// Never.
    Never,
}

/// `nav.share`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum NavShare {
    /// Every nav on this machine shows the same lens, folds, filter and cursor.
    #[default]
    All,
    /// Each nav keeps its own.
    None,
}

/// What the navs share.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NavShared {
    /// The lens shown.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub lens: String,
    /// Each block's or group's fold: `true` folded, `false` open.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub folds: BTreeMap<ItemId, bool>,
    /// The filter applied (not one still being typed).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub filter: String,
    /// The row the cursor is on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<Row>,
}

/// A row of the nav, by the items it shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", deny_unknown_fields)]
pub enum Row {
    /// A block's head.
    Block {
        /// The block.
        block: ItemId,
    },
    /// An agent in a block.
    Agent {
        /// The block.
        block: ItemId,
        /// The agent.
        agent: ItemId,
    },
    /// A pane that runs no agent.
    Pane {
        /// The block.
        block: ItemId,
        /// The pane.
        pane: ItemId,
    },
    /// A root group's header, by its fold id.
    Group {
        /// The group's fold id.
        group: ItemId,
    },
}

impl NavShared {
    /// The state in `path`. `None` when there is none yet or it cannot be read: a
    /// nav then keeps what it shows.
    pub fn load(path: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        serde_saphyr::from_str(&text).ok()
    }

    /// Replace the file at `path` with this state: written to a sibling that is
    /// renamed into place, so a nav reading it never sees half of it.
    ///
    /// # Errors
    /// When the file cannot be written.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut text = String::from(
            "# What every tde nav on this machine shows: lens, folds, filter, cursor.\n\
             # The navs write it as you use them; nav.share: none in the config stops it.\n",
        );
        text.push_str(&serde_saphyr::to_string(self).map_err(io::Error::other)?);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension(format!("yaml.{}.tmp", std::process::id()));
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path).inspect_err(|_| {
            // Do not leave the sibling behind.
            let _ = std::fs::remove_file(&tmp);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> NavShared {
        NavShared {
            lens: "group-session".to_owned(),
            folds: [
                (ItemId::new("session:host-a:rex/session:s1"), true),
                (ItemId::new("group:Public"), false),
            ]
            .into_iter()
            .collect(),
            filter: "api".to_owned(),
            cursor: Some(Row::Agent {
                block: ItemId::new("session:host-a:rex/session:s1"),
                agent: ItemId::new("agent:host-a:rex:block:b1"),
            }),
        }
    }

    #[test]
    fn the_state_survives_a_save_and_a_load() {
        let dir = std::env::temp_dir().join(format!("tde-nav-share-{}", std::process::id()));
        let path = dir.join(FILE);
        assert_eq!(NavShared::load(&path), None, "no file yet");
        let s = sample();
        s.save(&path).expect("save");
        assert_eq!(NavShared::load(&path), Some(s));
        // An empty state is a valid one.
        NavShared::default().save(&path).expect("save");
        assert_eq!(NavShared::load(&path), Some(NavShared::default()));
        // Something that is not tde's is ignored, never an error.
        std::fs::write(&path, "cursor: [1, 2\n").expect("write");
        assert_eq!(NavShared::load(&path), None);
        let left: Vec<_> = std::fs::read_dir(&dir)
            .expect("dir")
            .filter_map(Result::ok)
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left, [std::ffi::OsString::from(FILE)], "no sibling left");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn share_defaults_to_all() {
        assert_eq!(NavConfig::default().share, NavShare::All);
    }

    #[test]
    fn nav_start_is_full_unless_the_config_says_condensed() {
        let path = std::path::Path::new("x");
        let c = crate::Config::parse("mouse: true\n", path).expect("loads");
        assert_eq!(c.nav.start, NavStart::Full);
        assert!(!c.nav.start.condensed());
        let c = crate::Config::parse("nav:\n  start: condensed\n", path).expect("loads");
        assert!(c.nav.start.condensed());
        assert!(crate::Config::parse("nav:\n  start: folded\n", path).is_err());
    }
}
