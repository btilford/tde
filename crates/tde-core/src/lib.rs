//! Config, theme, icons and the entity model shared by every tde crate.
//!
//! - [`config`]: the strict, typed loader for `~/.config/tde/config.yaml` (decision 51).
//! - [`layers`]: `config.d/` drop-ins, the merge rules and value origins (decision 56).
//! - [`theme`]: semantic color tokens, palettes and the contrast lint (decisions 14, 39).
//! - [`icons`]: glyphs for each entity kind and state in three sets (decision 39).
//! - [`agents`]: the agents tde draws a logo or a two-cell label for.
//! - [`kind`]: the entity kinds and states those glyphs and colors are keyed on.
//! - [`mux`]: the multiplexer kinds (decision 12).
//! - [`model`]: items, edges, project identity and the profile gate (decision 5,
//!   principle 4).
//! - [`lens`]: lenses (group-by, filter, layout) applied to the model (decisions 5, 51).
//! - [`history`]: the History view's grouping, sort, filters and week strip (decision 58).
//! - [`keys`]: key and mouse settings (decisions 20, 37).
//! - [`nav_share`]: what the navs in every session share, so they act as one nav.
//! - [`observe`]: `tde observe`'s sources and the shell commands they open (P7).
//! - [`text`]: outside text made safe to print on one terminal line.
//! - [`actions`]: the multiplexer actions surfaces call, behind a trait.
//! - [`names`]: branch names and ticket ids, checked before they reach a path or an argument.
//! - [`bookmarks`]: bookmarks as vim marks, from config and the per-machine state file (decision 33).
//! - [`preview`]: the portal preview's config and layout maths (decisions 18, 34).
//! - [`projects`]: where projects come from (roots, zoxide, sesh) and the project preview data.
//! - [`tz`]: the local time zone from the system tz database, DST-correct.
//! - [`work`]: work items for the context sidebar, behind a source trait (decision 43).
//! - [`spawn`]: spawn lineage, `TDE_SPAWN_PARENT` and its placement on the graph.

pub mod actions;
pub mod agents;
pub mod bookmarks;
pub mod cmdline;
pub mod config;
pub mod config_example;
pub mod custom_actions;
pub mod daemon;
pub mod daterange;
pub mod history;
pub mod history_state;
pub mod hosts;
pub mod icons;
pub mod keys;
pub mod kind;
pub mod layers;
pub mod layout;
pub mod lens;
pub mod lock;
pub mod marks;
pub mod mcp;
pub mod model;
pub mod mux;
pub mod names;
pub mod nav_share;
pub mod observe;
pub mod paths;
pub mod portal_view;
pub mod preview;
pub mod projects;
pub mod rollup;
pub mod spawn;
pub mod status;
pub mod text;
pub mod theme;
pub mod ticket;
pub mod tz;
pub mod work;
pub mod worktree;

pub use actions::{Attach, MuxActions, MuxError, MuxKey, Switched, Target, shell_line};
pub use agents::{AgentConfig, AgentsConfig};
pub use bookmarks::{Assigned, BookmarkDef, Mark, MarkError, Marks, StateMark};
pub use config::{Config, ConfigError, UiConfig};
pub use daemon::DaemonConfig;
pub use daterange::{Date, Preset, Range, WeekStart};
pub use history::{Grouping, HistoryConfig, Sort};
pub use icons::{AgentIconMode, Glyphs, IconSet, IconStyle, Icons};
pub use keys::{KeyPreset, KeysConfig, Mouse};
pub use kind::{EntityKind, State};
pub use layout::{Layout, LayoutPane};
pub use lens::{Attention, GroupDef, Inputs, Lens, LensError, Lenses, View};
pub use model::{
    Detail, Edge, EdgeKind, Graph, HostId, Item, ItemId, Link, LinkKind, ModelError, Profile,
    ProfileFilter, Said, dir_gone, is_shell,
};
pub use mux::{DefaultMux, MuxKind};
pub use names::{BranchError, TicketId, TicketIdError, branch_name, sanitize_branch};

pub use mcp::{McpConfig, McpPushKind};
pub use observe::{Found, ObserveConfig, ObserveSourceConfig, SignalKind};
pub use portal_view::{BookmarksPane, PortalView, ViewLayout, ViewMode, ViewStart};
pub use preview::{
    Arrangement, KindPreview, Placement, PreviewConfig, PreviewLayout, PreviewPosition, Space,
};
pub use projects::{ProjectEntry, ProjectPreview, ProjectsConfig, Vcs, VcsSummary, ZoxideMode};
pub use status::{SilentAfter, StatusConfig};
pub use theme::{
    Background, BackgroundSetting, BackgroundSource, Color, ColorDepth, Palette, PaletteError,
    PresetUse, Similar, Theme, ThemeConfig, ThemePreset,
};
pub use work::{
    Anchor, Check, CheckSource, CheckState, Locus, NoWork, Plan, RefGroup, Reference, Tick,
    WorkItem, WorkItemSource,
};
pub use worktree::{BranchTemplate, PathTemplate, WorktreeConfig, path_component};
