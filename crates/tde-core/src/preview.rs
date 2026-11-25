//! The portal preview's config and layout maths (decisions 18 and 34).
//!
//! `preview.layout` picks how the preview sits beside the results: `columns` puts it
//! to the right, `rows` above or below them at the full width (`preview.position`),
//! and `auto` (the default) uses columns only when the preview gets about
//! [`PREVIEW_COLS`] columns beside about [`RESULTS_COLS`] of results, plus the
//! bookmarks pane when it shows: about 160 columns in practice. [`arrange`] is the
//! pure part, so every width is tested without a terminal.
//!
//! `preview.<kind>.command` replaces the built-in preview of one row kind with a
//! program's output, read as terminal text (SGR colors kept). It is an argv list,
//! never a shell string.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The width the preview wants beside the results before `auto` puts it there.
pub const PREVIEW_COLS: usize = 80;

/// The narrowest results list beside a preview.
pub const RESULTS_COLS: usize = 40;

/// The bookmarks pane's width, without its divider.
pub const PANE_COLS: usize = 24;

/// The narrowest window that shows the bookmarks pane (decision 31).
pub const PANE_FROM: usize = 100;

/// The narrowest preview `columns` accepts before it falls back to rows.
pub const MIN_SIDE_COLS: usize = 32;

/// Below this many window columns (a phone) there is no preview: the rows are rich
/// and carry the details themselves (decision 34).
pub const PREVIEW_FROM: usize = 60;

/// The fewest lines a rows preview gets: fewer show a title and a stub of the
/// screen, cut off before what matters (the question an agent asks), so it hides.
pub const ROWS_MIN_PREVIEW: usize = 8;

/// The fewest body lines a rows layout needs: a preview of [`ROWS_MIN_PREVIEW`]
/// lines, the rule under it and a band of results. Fewer, and the preview hides.
pub const ROWS_MIN_BODY: usize = ROWS_MIN_PREVIEW + 1 + ROWS_MIN_RESULTS;

/// The fewest result lines a rows layout leaves under (or over) the preview.
pub const ROWS_MIN_RESULTS: usize = 6;

/// The columns the portal's frame takes: a border and a margin on each side.
const FRAME: usize = 4;

/// The columns a divider between two panes takes: ` │ `.
const DIVIDER: usize = 3;

/// `preview.layout`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum PreviewLayout {
    /// Columns when the window is wide enough (about 160 columns), else rows.
    #[default]
    Auto,
    /// The preview to the right of the results, whenever it gets
    /// [`MIN_SIDE_COLS`] columns.
    Columns,
    /// The preview above or below the results, at the full width.
    Rows,
}

/// `preview.position`: where a rows layout puts the preview.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum PreviewPosition {
    /// Above the results; the search line moves under the preview, next to the
    /// results it filters.
    #[default]
    Top,
    /// Below the results.
    Bottom,
}

/// `preview.<kind>`: one row kind's preview.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct KindPreview {
    /// A program and its arguments whose output replaces the built-in preview, for
    /// example `[git, -C, "{path}", log, --oneline, -20]`. Never run by a shell.
    /// `{id}`, `{name}`, `{path}` and `{host}` in an argument are replaced by the
    /// row's. It runs on a worker thread with a deadline, and `--fake` never runs it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
}

impl KindPreview {
    /// The command, when one is set and names a program.
    pub fn argv(&self) -> Option<&[String]> {
        self.command
            .as_deref()
            .filter(|a| a.first().is_some_and(|p| !p.is_empty()))
    }
}

/// The `preview:` section of the config.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PreviewConfig {
    /// `auto` (the default), `columns` or `rows`.
    pub layout: PreviewLayout,
    /// Where a rows layout puts the preview: `top` (the default) or `bottom`.
    pub position: PreviewPosition,
    /// Whether the preview shows when the portal opens (default `true`). `C-/`
    /// (`tde:preview`) shows or hides it while the portal is open.
    pub show: bool,
    /// A live session's preview: its focused pane's screen and its windows and panes.
    pub session: KindPreview,
    /// A live pane's preview (a bookmarked pane): its screen.
    pub pane: KindPreview,
    /// A live agent's preview: its screen, state, message and time in state.
    pub agent: KindPreview,
    /// A saved conversation's preview: History's.
    pub conversation: KindPreview,
    /// A project's preview: its VCS summary and README.
    pub project: KindPreview,
    /// A bookmark's preview: its target's.
    pub bookmark: KindPreview,
}

impl Default for PreviewConfig {
    fn default() -> Self {
        Self {
            layout: PreviewLayout::Auto,
            position: PreviewPosition::Top,
            show: true,
            session: KindPreview::default(),
            pane: KindPreview::default(),
            agent: KindPreview::default(),
            conversation: KindPreview::default(),
            project: KindPreview::default(),
            bookmark: KindPreview::default(),
        }
    }
}

/// Where the preview goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// To the right of the results, this many columns wide.
    Beside {
        /// Its width, without the divider.
        width: usize,
    },
    /// Above the results, at the full width, this many lines tall (without the
    /// rule under it). The search line sits under it.
    Above {
        /// Its height.
        height: usize,
    },
    /// Below the results, at the full width.
    Below {
        /// Its height, without the rule over it.
        height: usize,
    },
}

/// The portal body's parts across one window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Arrangement {
    /// The preview, or `None` when it does not show.
    pub preview: Option<Placement>,
    /// The bookmarks pane's width, when it shows. It sits left of the results.
    pub pane: Option<usize>,
    /// The results list's width.
    pub list: usize,
}

impl Arrangement {
    /// Whether rows are slim: a preview carries the details (decision 34).
    pub const fn slim(&self) -> bool {
        self.preview.is_some()
    }
}

/// What [`arrange`] lays out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Space {
    /// The window's columns, frame included.
    pub cols: usize,
    /// The lines the preview and the results share: the body, without the search
    /// line and the status line under it.
    pub body: usize,
    /// Whether the bookmarks pane wants to show. It shows from [`PANE_FROM`] columns.
    pub pane: bool,
    /// Whether the preview wants to show (`preview.show`, toggled by `C-/`).
    pub preview: bool,
}

/// Lay the body out (decisions 31 and 34).
///
/// - `auto`: columns when the preview gets [`PREVIEW_COLS`] beside [`RESULTS_COLS`]
///   (and the pane), else rows.
/// - `columns`: columns when the preview gets at least [`MIN_SIDE_COLS`], else rows.
/// - `rows`: rows.
///
/// A rows layout needs [`PREVIEW_FROM`] columns and [`ROWS_MIN_BODY`] lines, else the
/// preview hides. The pane sits beside the results in every layout.
pub fn arrange(layout: PreviewLayout, position: PreviewPosition, space: Space) -> Arrangement {
    let inner = space.cols.saturating_sub(FRAME);
    let pane = (space.pane && space.cols >= PANE_FROM).then_some(PANE_COLS);
    let pane_w = pane.map_or(0, |w| w + DIVIDER);
    let band = inner.saturating_sub(pane_w);
    let hidden = Arrangement {
        preview: None,
        pane,
        list: band,
    };
    if !space.preview {
        return hidden;
    }
    let fits = |side: usize| band >= RESULTS_COLS + DIVIDER + side;
    let columns = match layout {
        PreviewLayout::Auto => fits(PREVIEW_COLS),
        PreviewLayout::Columns => fits(MIN_SIDE_COLS),
        PreviewLayout::Rows => false,
    };
    if columns {
        let floor = if layout == PreviewLayout::Auto {
            PREVIEW_COLS
        } else {
            MIN_SIDE_COLS
        };
        // The list gets up to half, so a slim row's name and note fit (`(ended
        // 12m)`), and the preview keeps its 80.
        let list = (band / 2)
            .clamp(RESULTS_COLS, 72)
            .min(band - DIVIDER - floor);
        return Arrangement {
            preview: Some(Placement::Beside {
                width: band - list - DIVIDER,
            }),
            pane,
            list,
        };
    }
    if space.cols < PREVIEW_FROM || space.body < ROWS_MIN_BODY {
        return hidden;
    }
    // About half the body, leaving the results their band and a rule between.
    let height = (space.body / 2).clamp(ROWS_MIN_PREVIEW, space.body - ROWS_MIN_RESULTS - 1);
    Arrangement {
        preview: Some(match position {
            PreviewPosition::Top => Placement::Above { height },
            PreviewPosition::Bottom => Placement::Below { height },
        }),
        pane,
        list: band,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(cols: usize, pane: bool) -> Arrangement {
        arrange(
            PreviewLayout::Auto,
            PreviewPosition::Top,
            Space {
                cols,
                body: 24,
                pane,
                preview: true,
            },
        )
    }

    #[test]
    fn auto_at_every_canvas_width() {
        // 50: a phone, no preview, rich rows.
        let a = at(50, false);
        assert_eq!(a.preview, None);
        assert_eq!(a.list, 46);
        assert!(!a.slim());
        // 80: rows, the preview on top.
        assert_eq!(at(80, false).preview, Some(Placement::Above { height: 12 }));
        assert_eq!(at(80, false).list, 76);
        // 100: rows, and the pane beside the results.
        let a = at(100, true);
        assert_eq!(a.preview, Some(Placement::Above { height: 12 }));
        assert_eq!(a.pane, Some(PANE_COLS));
        assert_eq!(a.list, 96 - PANE_COLS - 3);
        // 120: still rows, with or without the pane (an 80-column preview needs 127).
        assert!(matches!(
            at(120, false).preview,
            Some(Placement::Above { .. })
        ));
        assert!(matches!(
            at(120, true).preview,
            Some(Placement::Above { .. })
        ));
        // 160: columns, the pane included.
        let a = at(160, true);
        let Some(Placement::Beside { width }) = a.preview else {
            panic!("columns at 160: {a:?}");
        };
        assert!(width >= PREVIEW_COLS, "{a:?}");
        assert!(a.list >= RESULTS_COLS, "{a:?}");
        assert_eq!(PANE_COLS + 3 + a.list + 3 + width, 156);
        // 200: columns, a wider list.
        let a = at(200, true);
        let Some(Placement::Beside { width }) = a.preview else {
            panic!("columns at 200: {a:?}");
        };
        assert_eq!(PANE_COLS + 3 + a.list + 3 + width, 196);
        assert!(a.list > at(160, true).list);
    }

    #[test]
    fn auto_switches_to_columns_near_160_with_the_pane_and_earlier_without() {
        let first = |pane: bool| {
            (60..260)
                .find(|&c| matches!(at(c, pane).preview, Some(Placement::Beside { .. })))
                .expect("columns somewhere")
        };
        assert_eq!(first(true), 154);
        assert_eq!(first(false), 127);
    }

    #[test]
    fn a_rows_preview_is_never_a_stub() {
        let at_body = |body| {
            arrange(
                PreviewLayout::Auto,
                PreviewPosition::Top,
                Space {
                    cols: 80,
                    body,
                    pane: false,
                    preview: true,
                },
            )
            .preview
        };
        // 80x24 has 16 body lines: an 8-line preview.
        assert_eq!(at_body(16), Some(Placement::Above { height: 8 }));
        assert_eq!(at_body(ROWS_MIN_BODY - 1), None);
    }

    #[test]
    fn the_columns_list_fits_a_slim_row_at_180() {
        let a = at(180, true);
        assert!(a.list >= 64, "{a:?}");
        assert!(matches!(a.preview, Some(Placement::Beside { width }) if width >= PREVIEW_COLS));
    }

    #[test]
    fn the_pane_shows_from_100_columns_only() {
        assert_eq!(at(99, true).pane, None);
        assert_eq!(at(100, true).pane, Some(PANE_COLS));
        assert_eq!(at(200, false).pane, None);
    }

    #[test]
    fn bottom_puts_the_rows_preview_below() {
        let a = arrange(
            PreviewLayout::Rows,
            PreviewPosition::Bottom,
            Space {
                cols: 200,
                body: 24,
                pane: false,
                preview: true,
            },
        );
        assert_eq!(a.preview, Some(Placement::Below { height: 12 }));
    }

    #[test]
    fn columns_falls_back_to_rows_when_the_side_would_be_too_narrow() {
        let space = |cols| Space {
            cols,
            body: 24,
            pane: false,
            preview: true,
        };
        let a = arrange(PreviewLayout::Columns, PreviewPosition::Top, space(120));
        let Some(Placement::Beside { width }) = a.preview else {
            panic!("{a:?}");
        };
        assert!(width >= MIN_SIDE_COLS);
        let a = arrange(PreviewLayout::Columns, PreviewPosition::Top, space(78));
        assert!(matches!(a.preview, Some(Placement::Above { .. })), "{a:?}");
    }

    #[test]
    fn hidden_or_short_has_no_preview_and_rich_rows() {
        for preview in [false, true] {
            let a = arrange(
                PreviewLayout::Auto,
                PreviewPosition::Top,
                Space {
                    cols: 120,
                    body: if preview { ROWS_MIN_BODY - 1 } else { 24 },
                    pane: false,
                    preview,
                },
            );
            assert_eq!(a.preview, None);
            assert_eq!(a.list, 116);
        }
    }

    #[test]
    fn rows_height_leaves_the_results_their_band() {
        for body in ROWS_MIN_BODY..60 {
            let a = arrange(
                PreviewLayout::Rows,
                PreviewPosition::Top,
                Space {
                    cols: 120,
                    body,
                    pane: false,
                    preview: true,
                },
            );
            let Some(Placement::Above { height }) = a.preview else {
                panic!("{body}: {a:?}");
            };
            assert!(
                height >= ROWS_MIN_PREVIEW && height + 1 + ROWS_MIN_RESULTS <= body,
                "{body}"
            );
        }
    }

    #[test]
    fn a_command_names_a_program() {
        let k = |c: Option<Vec<&str>>| KindPreview {
            command: c.map(|v| v.into_iter().map(str::to_owned).collect()),
        };
        assert!(k(None).argv().is_none());
        assert!(k(Some(vec![])).argv().is_none());
        assert!(k(Some(vec![""])).argv().is_none());
        assert_eq!(k(Some(vec!["git", "log"])).argv().map(<[_]>::len), Some(2));
    }

    #[test]
    fn config_reads_and_defaults() {
        let d = PreviewConfig::default();
        assert!(d.show);
        assert_eq!(d.layout, PreviewLayout::Auto);
        assert_eq!(d.position, PreviewPosition::Top);
    }
}
