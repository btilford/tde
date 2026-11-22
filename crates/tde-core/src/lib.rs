//! Config, theme, icons and the entity model shared by every tde crate.
//!
//! - [`config`]: the strict, typed loader for `~/.config/tde/config.yaml` (decision 51).
//! - [`layers`]: `config.d/` drop-ins, the merge rules and value origins (decision 56).
//! - [`theme`]: semantic color tokens, palettes and the contrast lint (decisions 14, 39).
//! - [`icons`]: glyphs for each entity kind and state in three sets (decision 39).
//! - [`kind`]: the entity kinds and states those glyphs and colors are keyed on.
//! - [`model`]: items, edges, project identity and the profile gate (decision 5,
//!   principle 4).

pub mod config;
pub mod icons;
pub mod kind;
pub mod layers;
pub mod model;
pub mod theme;

pub use config::{Config, ConfigError};
pub use icons::IconSet;
pub use kind::{EntityKind, State};
pub use model::{
    Detail, Edge, EdgeKind, Graph, HostId, Item, ItemId, Link, LinkKind, ModelError, Profile,
    ProfileFilter,
};
pub use theme::{Color, Palette, Theme};
