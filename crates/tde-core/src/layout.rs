//! Named layouts: `tde layout apply <name>` (surface P9).
//!
//! A layout names the TDE surfaces to open around the panes already in a window, each
//! on one edge of the window at a size. `dev` is built in; `layouts:` in the config
//! adds more and replaces a built-in of the same name. A layout is only a list of
//! panes for the multiplexer to split: tde has no layout engine of its own.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A TDE surface a layout can open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Surface {
    /// The nav sidebar, `tde nav`.
    Nav,
    /// The context sidebar, `tde context`.
    Context,
    /// The status bar, `tde status --line --follow`.
    Status,
}

impl Surface {
    /// Every surface, in the order they are documented.
    pub const ALL: [Self; 3] = [Self::Nav, Self::Context, Self::Status];

    /// Whether it follows another pane and is read while focus is elsewhere: the
    /// context sidebar and the status bar. `ui.undim_sidebars` keeps these at full
    /// color when unfocused.
    pub const fn follows(self) -> bool {
        matches!(self, Self::Context | Self::Status)
    }

    /// Its name, as the config writes it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Nav => "nav",
            Self::Context => "context",
            Self::Status => "status",
        }
    }

    /// The surface named `name`.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.name() == name)
    }

    /// The `tde` arguments that run it in a pane of its own.
    pub fn args(self) -> &'static [&'static str] {
        match self {
            Self::Nav => &["nav"],
            Self::Context => &["context"],
            Self::Status => &["status", "--line", "--follow"],
        }
    }

    /// The size it gets when the layout names none: the nav's 34 columns, the
    /// context sidebar's 42, the status bar's one row. Columns or rows, as the side
    /// it goes on says.
    pub const fn default_size(self) -> u16 {
        match self {
            Self::Nav => 34,
            Self::Context => 42,
            Self::Status => 1,
        }
    }
}

/// The edge of the window a pane goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    /// The left edge, full height.
    Left,
    /// The right edge, full height.
    Right,
    /// The top edge, full width.
    Top,
    /// The bottom edge, full width.
    Bottom,
}

impl Side {
    /// Its name, as the config writes it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Top => "top",
            Self::Bottom => "bottom",
        }
    }

    /// Whether the pane sits beside the others (left, right), so its size is in
    /// columns, rather than above or below them (rows).
    pub const fn beside(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }
}

/// The largest size a pane may ask for, in columns or rows.
pub const MAX_SIZE: u16 = 500;

/// One pane of a layout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LayoutPane {
    /// What runs in it: `nav`, `context` or `status`.
    pub surface: Surface,
    /// The edge of the window it spans: `left` or `right` (full height), `top` or
    /// `bottom` (full width).
    pub side: Side,
    /// Columns for `left` and `right`, rows for `top` and `bottom`. Default: the
    /// surface's own, 34 for the nav, 42 for the context sidebar, 1 for the status
    /// bar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u16>,
}

impl LayoutPane {
    /// Its size, or the surface's default.
    pub fn size(&self) -> u16 {
        self.size.unwrap_or_else(|| self.surface.default_size())
    }
}

/// One layout: the panes it opens, in order. Each spans the whole edge of the window
/// it goes on, so a later pane spans the ones before it: `dev` opens its status bar
/// last, and that row runs under the nav and the context sidebar.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Layout {
    /// The panes, in the order they open. A surface appears at most once.
    pub panes: Vec<LayoutPane>,
}

/// The layouts tde ships: `dev`, the nav on the left, the context sidebar on the
/// right and the status bar along the bottom (the SurfWorkspace board).
pub fn built_in() -> BTreeMap<String, Layout> {
    let pane = |surface, side| LayoutPane {
        surface,
        side,
        size: None,
    };
    BTreeMap::from([(
        "dev".to_owned(),
        Layout {
            panes: vec![
                pane(Surface::Nav, Side::Left),
                pane(Surface::Context, Side::Right),
                pane(Surface::Status, Side::Bottom),
            ],
        },
    )])
}

/// Every layout: the built-ins, with the config's laid over them (one of the same
/// name replaces a built-in).
pub fn all(configured: &BTreeMap<String, Layout>) -> BTreeMap<String, Layout> {
    let mut out = built_in();
    out.extend(configured.iter().map(|(k, v)| (k.clone(), v.clone())));
    out
}

/// No layout of this name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("no layout named {name}: known layouts are {}", known.join(", "))]
pub struct UnknownLayout {
    /// The name asked for.
    pub name: String,
    /// The names that exist.
    pub known: Vec<String>,
}

/// The layout `name`: the config's own, else a built-in.
pub fn resolve(name: &str, configured: &BTreeMap<String, Layout>) -> Result<Layout, UnknownLayout> {
    let every = all(configured);
    every.get(name).cloned().ok_or_else(|| UnknownLayout {
        name: name.to_owned(),
        known: every.keys().cloned().collect(),
    })
}

/// Whether `name` may name a layout: letters, digits, `-` and `_`. The name goes
/// into the mark on each pane a layout opens, so it is kept plain.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The checks a schema cannot express, for `layouts:` in the config: plain names,
/// at least one pane, each surface once, and sizes from 1 to [`MAX_SIZE`].
pub fn validate(layouts: &BTreeMap<String, Layout>) -> Result<(), String> {
    for (name, layout) in layouts {
        if !valid_name(name) {
            return Err(format!(
                "layouts: `{name}` is not a layout name: use letters, digits, - and _"
            ));
        }
        if layout.panes.is_empty() {
            return Err(format!("layouts.{name}: no panes"));
        }
        let mut seen = Vec::new();
        for p in &layout.panes {
            if seen.contains(&p.surface) {
                return Err(format!(
                    "layouts.{name}: {} is listed twice: a surface opens once",
                    p.surface.name()
                ));
            }
            seen.push(p.surface);
            if !(1..=MAX_SIZE).contains(&p.size()) {
                return Err(format!(
                    "layouts.{name}: {} size {} is out of range (1 to {MAX_SIZE})",
                    p.surface.name(),
                    p.size()
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dev_is_nav_context_and_the_bar_last_so_it_runs_full_width() {
        let dev = resolve("dev", &BTreeMap::new()).expect("built in");
        let got: Vec<_> = dev
            .panes
            .iter()
            .map(|p| (p.surface, p.side, p.size()))
            .collect();
        assert_eq!(
            got,
            [
                (Surface::Nav, Side::Left, 34),
                (Surface::Context, Side::Right, 42),
                (Surface::Status, Side::Bottom, 1),
            ]
        );
    }

    #[test]
    fn a_layout_of_your_own_replaces_a_built_in_of_its_name() {
        let mine = BTreeMap::from([(
            "dev".to_owned(),
            Layout {
                panes: vec![LayoutPane {
                    surface: Surface::Status,
                    side: Side::Top,
                    size: Some(2),
                }],
            },
        )]);
        assert_eq!(resolve("dev", &mine).expect("mine").panes.len(), 1);
        let err = resolve("nope", &mine).expect_err("unknown");
        assert_eq!(
            err.to_string(),
            "no layout named nope: known layouts are dev"
        );
    }

    #[test]
    fn layouts_parse_from_the_config_and_bad_ones_are_refused() {
        let path = std::path::Path::new("/path/to/config.yaml");
        let c = crate::Config::parse(
            "layouts:\n  focus:\n    panes:\n      - surface: status\n        side: top\n      \
             - {surface: nav, side: right, size: 28}\n",
            path,
        )
        .expect("parses");
        let focus = &c.layouts["focus"];
        assert_eq!(focus.panes[0].size(), 1);
        assert_eq!(focus.panes[1].side, Side::Right);
        assert_eq!(focus.panes[1].size(), 28);
        for bad in [
            "layouts:\n  x:\n    panes:\n      - {surface: dashboard, side: left}\n",
            "layouts:\n  x:\n    panes:\n      - {surface: nav, side: middle}\n",
            "layouts:\n  x:\n    panes:\n      - {surface: nav, side: left, width: 3}\n",
            "layouts:\n  x:\n    panes: []\n",
        ] {
            assert!(crate::Config::parse(bad, path).is_err(), "{bad}");
        }
    }

    #[test]
    fn names_panes_and_sizes_are_checked() {
        let one = |name: &str, panes: Vec<LayoutPane>| {
            validate(&BTreeMap::from([(name.to_owned(), Layout { panes })]))
        };
        let p = |surface, size| LayoutPane {
            surface,
            side: Side::Left,
            size,
        };
        assert!(one("my-dev_2", vec![p(Surface::Nav, None)]).is_ok());
        assert!(one("my dev", vec![p(Surface::Nav, None)]).is_err());
        assert!(one("a/b", vec![p(Surface::Nav, None)]).is_err());
        assert_eq!(one("x", vec![]), Err("layouts.x: no panes".to_owned()));
        assert!(
            one("x", vec![p(Surface::Nav, None), p(Surface::Nav, Some(20))])
                .expect_err("twice")
                .contains("listed twice")
        );
        assert!(one("x", vec![p(Surface::Nav, Some(0))]).is_err());
        assert!(one("x", vec![p(Surface::Nav, Some(MAX_SIZE + 1))]).is_err());
    }
}
