//! Terminal UI surfaces for tde, the portal first (surface 1).
//!
//! The portal is split so its logic is testable without a terminal:
//!
//! - [`entry`]: rows built from the entity graph, one per session (decision 38).
//! - [`mode`]: the tabs and their order (decision 20).
//! - [`preview`]: the previews of each row kind, read on a worker thread (decisions 18, 27).
//! - [`renderer`]: terminal text to styled lines for pane previews (decision 4).
//! - [`rank`]: nucleo search, frecency and the ranking tiers (decision 26).
//! - [`keys`]: keys, actions and the keymap with its presets (decisions 20, 23).
//! - [`portal`]: the state, the keys and the actions menu (decisions 20, 32, 35).
//! - [`view`]: drawing through ratatui, after the canvas boards (decisions 34, 39, 40).
//! - [`graphics`]: agent logos with kitty graphics in a two-cell slot, the probe that
//!   decides, and the text labels they fall back to.
//! - [`bindfiles`]: reading multiplexer bind files, for `tde keys`.
//! - [`context`] and [`context_view`]: the context sidebar (surface P2, decision 43);
//!   [`context_driver`] reads its parts on workers.
//! - [`datepicker`] and [`datepicker_view`]: the date picker, a reusable popup over
//!   [`tde_core::daterange`] (decision 58).
//! - [`card`]: the inline card of a blocked agent and its send guard, shared by the
//!   nav and the portal.
//! - [`nav`] and [`nav_view`]: the nav sidebar (surface P1, decisions 38, 42).
//! - [`dash`] and [`dash_view`]: the dashboard (story tde-dashboard-overview): cards
//!   of the `work-item` lens, the summary line and the tabs.
//! - [`observe`] and [`observe_view`]: `tde observe`, the sources of a service's
//!   logs and metrics and the command each one opens (decision P7).
//! - [`cmdline`] and [`cmdline_view`]: the command line, its completion, history and
//!   `:send`'s send guard (decision 22, P4), for `tde cmd` and the `:` of the portal
//!   and the nav.
//! - [`whichkey`]: tde's which-key after the sub-prefix, for `tde keys --which-key`.
//! - [`keymenu`]: every key, searchable, grouped TDE and the current multiplexer,
//!   for `tde keys --menu`.
//! - [`configure`] and [`configure_view`]: `tde configure` full screen (board
//!   SurfConfigure): the sections, the questions of one, and a live preview of the
//!   YAML diff.
//! - [`worker`]: a read on a worker thread with a deadline, for the nav's snapshots.
//! - [`section`]: a part of a surface that loads on its own, its spinner while it
//!   loads and why it failed.
//! - [`run()`]: the terminal loop, mouse included (decision 37).
//! - [`attach`]: attaching the terminal when a switch outside the multiplexer has no
//!   client to move.

pub mod attach;
pub mod bindfiles;
pub mod card;
pub mod cmdline;
pub mod cmdline_view;
pub mod configure;
pub mod configure_view;
pub mod context;
pub mod context_driver;
pub mod context_view;
pub mod custom;
pub mod cycle;
pub mod dash;
pub mod dash_view;
pub mod datepicker;
pub mod datepicker_view;
pub mod entry;
pub mod fake_mux;
pub mod focus;
pub mod graphics;
pub mod highlight;
pub mod history;
pub mod history_view;
pub mod keymenu;
pub mod keys;
pub mod mode;
pub mod nav;
pub mod nav_view;
pub mod observe;
pub mod observe_view;
pub mod peek;
pub mod portal;
pub mod portal_feed;
pub mod preview;
pub mod rank;
pub mod renderer;
#[cfg(test)]
mod rollup_parity;
pub mod run;
pub mod section;
pub mod status_bar;
pub mod talk;
pub mod view;
pub mod wake;
pub mod whichkey;
pub mod worker;

pub use configure::{Configure, Drafter};
pub use configure_view::render_configure;
pub use context::{ContextLoad, Follow, Sidebar, Tab};
pub use context_driver::{ContextDriver, ContextSnap, ContextSource, Showing};
pub use context_view::render_context;
pub use dash::{Dash, DashLoad, DashModel, DashOutcome, DashTab, DashView};
pub use dash_view::render_dash;
pub use datepicker::{DatePicker, Outcome as PickOutcome};
pub use datepicker_view::render_date_picker;
pub use entry::{ConvMeta, Entries, Entry, HostStatus, PaneInfo, RowKind};
pub use fake_mux::{NoMux, RecordingMux};
pub use keys::{Action, Context, Key, KeyError, Keymap};
pub use mode::Mode;
pub use portal::{Exporter, InputMode, Outcome, Portal, Request, RowStyle};
pub use preview::{Previews, SamplePreviews, Want};
pub use rank::{Frecency, MemoryFrecency, Search, Signals, Tier, rank};
pub use renderer::{Ansi, Renderer};
pub use run::{
    DashDriver, DashFeed, Exit, NavDriver, Options, Order, QuotaRead, follow_line, run, run_cmd,
    run_configure, run_context, run_dash, run_date_picker, run_fed, run_follow, run_key_menu,
    run_key_menu_fed, run_nav, run_observe, run_which_key, terminal_cols, terminal_size,
};
pub use view::{Look, render};
