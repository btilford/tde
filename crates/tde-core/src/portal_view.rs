//! Portal views: named presets for `tde portal --view <name>` (decisions 27, 36, 41).
//!
//! A view sets the mode the portal opens in, its layout, where the cursor starts and
//! whether the bookmarks pane shows. Six are built in; `views:` in the config adds
//! more and replaces a built-in of the same name. The flags `--mode`, `--layout`,
//! `--start` and `--no-bookmarks` override the view they come with.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The mode a view opens in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ViewMode {
    /// Sessions, saved conversations, projects and bookmarks.
    #[default]
    All,
    /// One row per session.
    Sessions,
    /// One row per agent.
    Agents,
    /// Projects.
    Projects,
    /// Bookmarked items.
    Bookmarks,
    /// Saved conversations, by day, with the week strip and filters.
    History,
}

/// How a view lays out its results.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ViewLayout {
    /// Results, with a bookmarks pane beside them when there is room.
    #[default]
    Combined,
    /// One list, no bookmarks pane.
    Single,
    /// Bookmarks only: the bookmarks mode, with no pane beside it.
    Bookmarks,
}

/// Where the cursor starts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ViewStart {
    /// In the search line: typed characters go to the query.
    #[default]
    Search,
    /// In normal mode: `j`/`k` and the letter keys work at once.
    Normal,
}

/// Whether the bookmarks pane shows beside the results.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum BookmarksPane {
    /// Show it when there are bookmarks and room for it.
    #[default]
    Auto,
    /// Always show it, with a hint when there are no bookmarks.
    Show,
    /// Never show it.
    Hide,
}

/// One view: a named preset for `tde portal`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PortalView {
    /// The mode to open in: `all`, `sessions`, `agents`, `projects`, `bookmarks` or
    /// `history`.
    pub mode: ViewMode,
    /// `combined` (results with a bookmarks pane), `single` (one list) or
    /// `bookmarks` (bookmarks only).
    pub layout: ViewLayout,
    /// `search` (the default) or `normal`.
    pub start: ViewStart,
    /// `auto` (the default), `show` or `hide`.
    pub bookmarks_pane: BookmarksPane,
    /// The key after the multiplexer prefix that opens this view, for
    /// `tde keys export`, in the notation of `keys.launch`. The built-in `all` view
    /// opens on `keys.launch`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

/// The key after the multiplexer prefix that opens the built-in `history` view.
pub const HISTORY_KEY: &str = "H";

/// The key after the multiplexer prefix that opens the built-in `sessions` view.
pub const SESSIONS_KEY: &str = "S";

/// The key after the multiplexer prefix that opens the built-in `agents` view.
pub const AGENTS_KEY: &str = "A";

/// The key after the multiplexer prefix that opens the built-in `bookmarks` view.
pub const BOOKMARKS_KEY: &str = "B";

/// The views tde ships: `all`, `sessions`, `agents`, `bookmarks`, `history` and
/// `search`. Each mode's view has the capital the portal uses for that tab, so one
/// letter reaches it from the multiplexer and from inside the portal.
pub fn built_in() -> BTreeMap<String, PortalView> {
    BTreeMap::from([
        ("all".to_owned(), PortalView::default()),
        (
            "sessions".to_owned(),
            PortalView {
                mode: ViewMode::Sessions,
                key: Some(SESSIONS_KEY.to_owned()),
                ..PortalView::default()
            },
        ),
        (
            "agents".to_owned(),
            PortalView {
                mode: ViewMode::Agents,
                key: Some(AGENTS_KEY.to_owned()),
                ..PortalView::default()
            },
        ),
        (
            "bookmarks".to_owned(),
            PortalView {
                mode: ViewMode::Bookmarks,
                layout: ViewLayout::Bookmarks,
                start: ViewStart::Normal,
                bookmarks_pane: BookmarksPane::Hide,
                key: Some(BOOKMARKS_KEY.to_owned()),
            },
        ),
        (
            "history".to_owned(),
            PortalView {
                mode: ViewMode::History,
                layout: ViewLayout::Single,
                start: ViewStart::Normal,
                bookmarks_pane: BookmarksPane::Hide,
                key: Some(HISTORY_KEY.to_owned()),
            },
        ),
        (
            "search".to_owned(),
            PortalView {
                layout: ViewLayout::Single,
                bookmarks_pane: BookmarksPane::Hide,
                ..PortalView::default()
            },
        ),
    ])
}

/// No view of this name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("no view named {name}: known views are {}", known.join(", "))]
pub struct UnknownView {
    /// The name asked for.
    pub name: String,
    /// The names that exist.
    pub known: Vec<String>,
}

/// Every view: the built-ins, with the config's laid over them (one of the same
/// name replaces a built-in). `tde keys export` binds the keys of these.
pub fn all(configured: &BTreeMap<String, PortalView>) -> BTreeMap<String, PortalView> {
    let mut out = built_in();
    out.extend(configured.iter().map(|(k, v)| (k.clone(), v.clone())));
    out
}

/// The view `name`: the config's own, else a built-in.
pub fn resolve(
    name: &str,
    configured: &BTreeMap<String, PortalView>,
) -> Result<PortalView, UnknownView> {
    if let Some(v) = configured.get(name) {
        return Ok(v.clone());
    }
    let builtin = built_in();
    builtin.get(name).cloned().ok_or_else(|| {
        let mut known: Vec<String> = builtin.keys().chain(configured.keys()).cloned().collect();
        known.sort();
        known.dedup();
        UnknownView {
            name: name.to_owned(),
            known,
        }
    })
}

impl PortalView {
    /// The view with the flags of `tde portal` laid over it. A flag beats the view:
    /// `--layout bookmarks` opens the bookmarks mode unless `--mode` says otherwise,
    /// `--layout combined` brings back a pane the view hid, and `--no-bookmarks`
    /// hides it.
    #[must_use]
    pub fn overridden(
        mut self,
        mode: Option<ViewMode>,
        layout: Option<ViewLayout>,
        start: Option<ViewStart>,
        no_bookmarks: bool,
    ) -> Self {
        if let Some(l) = layout {
            self.layout = l;
            match l {
                ViewLayout::Bookmarks => self.mode = ViewMode::Bookmarks,
                ViewLayout::Combined if self.bookmarks_pane == BookmarksPane::Hide => {
                    self.bookmarks_pane = BookmarksPane::Auto;
                }
                _ => {}
            }
        }
        if let Some(m) = mode {
            self.mode = m;
        }
        if let Some(st) = start {
            self.start = st;
        }
        if no_bookmarks {
            self.bookmarks_pane = BookmarksPane::Hide;
        }
        self
    }

    /// The pane setting that applies: only the `combined` layout has a pane.
    pub fn pane(&self) -> BookmarksPane {
        if self.layout == ViewLayout::Combined {
            self.bookmarks_pane
        } else {
            BookmarksPane::Hide
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_three_built_ins_follow_decision_36() {
        let none = BTreeMap::new();
        let all = resolve("all", &none).expect("all");
        assert_eq!(
            (all.mode, all.start, all.bookmarks_pane),
            (ViewMode::All, ViewStart::Search, BookmarksPane::Auto)
        );
        let bm = resolve("bookmarks", &none).expect("bookmarks");
        assert_eq!(
            (bm.mode, bm.start),
            (ViewMode::Bookmarks, ViewStart::Normal)
        );
        assert_eq!(bm.pane(), BookmarksPane::Hide);
        let search = resolve("search", &none).expect("search");
        assert_eq!(search.mode, ViewMode::All);
        assert_eq!(search.start, ViewStart::Search);
        assert_eq!(search.pane(), BookmarksPane::Hide);
        assert_eq!(all.pane(), BookmarksPane::Auto);
    }

    #[test]
    fn sessions_agents_and_bookmarks_are_built_ins_on_their_capitals() {
        let none = BTreeMap::new();
        for (name, mode, key) in [
            ("sessions", ViewMode::Sessions, SESSIONS_KEY),
            ("agents", ViewMode::Agents, AGENTS_KEY),
            ("bookmarks", ViewMode::Bookmarks, BOOKMARKS_KEY),
        ] {
            let v = resolve(name, &none).expect(name);
            assert_eq!((v.mode, v.key.as_deref()), (mode, Some(key)), "{name}");
        }
        assert_eq!(
            resolve("all", &none).expect("all").key,
            None,
            "all is keys.launch"
        );
    }

    #[test]
    fn history_is_a_built_in_with_its_own_key() {
        let none = BTreeMap::new();
        let h = resolve("history", &none).expect("history");
        assert_eq!(
            (h.mode, h.start, h.pane(), h.key.as_deref()),
            (
                ViewMode::History,
                ViewStart::Normal,
                BookmarksPane::Hide,
                Some(HISTORY_KEY)
            )
        );
        let mine = BTreeMap::from([(
            "history".to_owned(),
            PortalView {
                mode: ViewMode::History,
                ..PortalView::default()
            },
        )]);
        let views = all(&mine);
        assert_eq!(views["history"].key, None, "the config's view replaces it");
        assert!(views.contains_key("bookmarks"));
    }

    #[test]
    fn a_configured_view_replaces_a_built_in_and_adds_new_ones() {
        let cfg = BTreeMap::from([
            (
                "search".to_owned(),
                PortalView {
                    mode: ViewMode::Agents,
                    ..PortalView::default()
                },
            ),
            ("mine".to_owned(), PortalView::default()),
        ]);
        assert_eq!(
            resolve("search", &cfg).expect("search").mode,
            ViewMode::Agents
        );
        assert!(resolve("mine", &cfg).is_ok());
    }

    #[test]
    fn an_unknown_view_lists_the_known_ones() {
        let cfg = BTreeMap::from([("mine".to_owned(), PortalView::default())]);
        let err = resolve("nope", &cfg).expect_err("unknown");
        assert_eq!(
            err.to_string(),
            "no view named nope: known views are agents, all, bookmarks, history, mine, search, sessions"
        );
    }

    #[test]
    fn flags_beat_the_view() {
        let none = BTreeMap::new();
        let all = resolve("all", &none).expect("all");
        let v = all
            .clone()
            .overridden(None, Some(ViewLayout::Bookmarks), None, false);
        assert_eq!(
            (v.mode, v.pane()),
            (ViewMode::Bookmarks, BookmarksPane::Hide)
        );
        let v = all.clone().overridden(
            Some(ViewMode::Agents),
            Some(ViewLayout::Bookmarks),
            None,
            false,
        );
        assert_eq!(v.mode, ViewMode::Agents);
        let v = all
            .clone()
            .overridden(None, None, Some(ViewStart::Normal), true);
        assert_eq!(
            (v.start, v.pane()),
            (ViewStart::Normal, BookmarksPane::Hide)
        );
        let search = resolve("search", &none).expect("search");
        let v = search.overridden(None, Some(ViewLayout::Combined), None, false);
        assert_eq!(v.pane(), BookmarksPane::Auto);
        assert_eq!(all.pane(), BookmarksPane::Auto);
    }
}
