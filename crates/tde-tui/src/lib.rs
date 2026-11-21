//! Terminal UI surfaces for tde, the portal first (surface 1).
//!
//! The portal is split so its logic is testable without a terminal:
//!
//! - [`entry`]: rows built from the entity graph, one per session (decision 38).
//! - [`mode`]: the tabs and their order (decision 20).
//! - [`rank`]: nucleo search, frecency and the ranking tiers (decision 26).
//! - [`portal`]: the state and the keys this story handles (decision 35).
//! - [`view`]: drawing through ratatui, after the canvas boards (decisions 34, 39, 40).
//! - [`run()`]: the terminal loop.

pub mod entry;
pub mod mode;
pub mod portal;
pub mod rank;
pub mod run;
pub mod view;

pub use entry::{Entries, Entry, HostStatus, RowKind};
pub use mode::Mode;
pub use portal::{InputMode, Key, Outcome, Portal, RowStyle};
pub use rank::{Frecency, MemoryFrecency, Search, Signals, Tier, rank};
pub use run::run;
pub use view::{Look, render};
