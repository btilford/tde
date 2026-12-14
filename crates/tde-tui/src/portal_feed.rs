//! The portal's rows, as they arrive. The portal is drawn at once, its search line
//! usable from the first frame; each source of its rows (the multiplexer's
//! sessions, the agents' statuses, the saved conversations of History, the
//! projects, then the bookmarks resolved against all of them) is read on a worker
//! and fed in as it answers. The header shows a chip for each source still out
//! (`sessions ⠹ · history ⠹ · projects ✓`), and the search line how many are in.
//!
//! [`PortalFeed`] is what [`crate::run::run_fed`] pumps; the CLI's feed reads this
//! machine or the sample. A source arriving re-ranks the rows around the query and
//! the cursor's row ([`crate::Portal::set_entries`]). Until the multiplexer has
//! answered, its actions say so ([`Pending`]).

use ratatui::style::Modifier;
use ratatui::text::Span;
use tde_core::{MuxActions, MuxError, MuxKey, State, Switched, Target};

use crate::section::{Load, Status, progress, spinner};
use crate::view::Look;

/// One source of the portal's rows, as its chip shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    /// What the chip says: `sessions`, `history`.
    pub name: String,
    /// Where it stands.
    pub status: Status,
}

impl Part {
    /// A part named `name`, standing at `status`.
    pub fn new(name: impl Into<String>, status: Status) -> Self {
        Self {
            name: name.into(),
            status,
        }
    }
}

/// Where the portal's rows come from while it runs.
pub trait PortalFeed {
    /// Take in what the workers answered since the last call, into `portal`. Never
    /// waits. Returns whether anything changed, so the loop draws.
    fn pump(&mut self, portal: &mut crate::Portal) -> bool;
    /// What the portal's actions go to: a stand-in that says the sessions are still
    /// loading until the multiplexer has answered.
    fn mux(&mut self) -> &mut dyn MuxActions;
    /// Whether a source is still out: the loop then wakes to pump it.
    fn loading(&self) -> bool;
}

/// A feed with everything there from the start: the portal given its rows whole.
pub struct Ready<'a>(pub &'a mut dyn MuxActions);

impl std::fmt::Debug for Ready<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Ready")
    }
}

impl PortalFeed for Ready<'_> {
    fn pump(&mut self, _: &mut crate::Portal) -> bool {
        false
    }
    fn mux(&mut self) -> &mut dyn MuxActions {
        self.0
    }
    fn loading(&self) -> bool {
        false
    }
}

/// The multiplexer while it has not answered yet: every action says so, and the
/// portal stays open.
#[derive(Debug, Default, Clone, Copy)]
pub struct Pending;

/// What an action says while the multiplexer is still being read.
pub const STILL_LOADING: &str = "the sessions are still loading: try again in a moment";

impl Pending {
    fn no<T>() -> Result<T, MuxError> {
        Err(MuxError::Failed(STILL_LOADING.to_owned()))
    }
}

impl MuxActions for Pending {
    fn switch(&mut self, _: &Target) -> Result<Switched, MuxError> {
        Self::no()
    }
    fn new_session(&mut self, _: &Target, _: &str) -> Result<Switched, MuxError> {
        Self::no()
    }
    fn rename(&mut self, _: &Target, _: &str) -> Result<(), MuxError> {
        Self::no()
    }
    fn kill(&mut self, _: &Target) -> Result<(), MuxError> {
        Self::no()
    }
    fn send(&mut self, _: &Target, _: &str) -> Result<(), MuxError> {
        Self::no()
    }
    fn keys(&mut self) -> Vec<MuxKey> {
        Vec::new()
    }
    fn run_key(&mut self, _: &MuxKey) -> Result<(), MuxError> {
        Self::no()
    }
}

/// The header's chips: one per source still loading (a spinner) or that failed
/// (`✗`), and with `done`, `✓` for those in while any other is still out. Empty
/// once every source is in.
pub fn chips(look: &Look, parts: &[Part], done: bool) -> Vec<Vec<Span<'static>>> {
    let out = parts.iter().any(|p| p.status.is_loading());
    let failed = parts.iter().any(|p| matches!(p.status, Load::Failed(_)));
    if !(out || failed) {
        return Vec::new();
    }
    parts
        .iter()
        .filter_map(|p| {
            let (glyph, style) = match &p.status {
                Load::Loading { since } => (
                    spinner(look.icons, since.elapsed(), look.motion()),
                    look.state(State::Working),
                ),
                Load::Failed(_) => (look.icons.state(State::Error), look.state(State::Error)),
                Load::Ready(()) | Load::Stale((), _) if out && done => {
                    (look.icons.state(State::Done), look.muted())
                }
                Load::Ready(()) | Load::Stale((), _) => return None,
            };
            Some(vec![
                Span::styled(format!("{} ", p.name), look.muted()),
                Span::styled(glyph, style.add_modifier(Modifier::BOLD)),
            ])
        })
        .collect()
}

/// The search line's count of sources in, while any is out: `██░░░ 2/5`.
pub fn bar(look: &Look, parts: &[Part]) -> Option<String> {
    if !parts.iter().any(|p| p.status.is_loading()) {
        return None;
    }
    let done = parts.iter().filter(|p| !p.status.is_loading()).count();
    Some(progress(look.icons, done, parts.len(), parts.len().min(5)))
}

/// The names of the sources still loading, for the empty state.
pub fn loading_names(parts: &[Part]) -> Vec<String> {
    parts
        .iter()
        .filter(|p| p.status.is_loading())
        .map(|p| p.name.clone())
        .collect()
}

/// Why each failed source failed, `name: why`.
pub fn failures(parts: &[Part]) -> Vec<String> {
    parts
        .iter()
        .filter_map(|p| p.status.problem().map(|why| format!("{}: {why}", p.name)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tde_core::{IconSet, Theme};

    fn text(spans: &[Vec<Span<'static>>]) -> Vec<String> {
        spans
            .iter()
            .map(|s| s.iter().map(|s| s.content.to_string()).collect())
            .collect()
    }

    #[test]
    fn chips_show_what_is_out_and_go_once_all_are_in() {
        let look = Look::new(Theme::default(), IconSet::Unicode).with_motion(false);
        let mut parts = vec![
            Part::new("sessions", Load::Ready(())),
            Part::new("history", Load::loading()),
        ];
        assert_eq!(
            text(&chips(&look, &parts, true)),
            ["sessions ✓", "history ◔"]
        );
        assert_eq!(text(&chips(&look, &parts, false)), ["history ◔"]);
        assert_eq!(bar(&look, &parts).as_deref(), Some("█░ 1/2"));
        assert_eq!(loading_names(&parts), ["history"]);
        parts[1].status = Load::Ready(());
        assert!(chips(&look, &parts, true).is_empty());
        assert_eq!(bar(&look, &parts), None);
        parts[1].status = Load::Failed("no store".into());
        assert_eq!(text(&chips(&look, &parts, true)), ["history ✗"]);
        assert_eq!(failures(&parts), ["history: no store"]);
    }

    #[test]
    fn the_stand_in_says_the_sessions_are_still_loading() {
        let mut p = Pending;
        let t = Target {
            id: tde_core::ItemId::new("session:host-a/main"),
            name: "main".into(),
            path: None,
        };
        assert_eq!(
            p.switch(&t).err().map(|e| e.to_string()).as_deref(),
            Some(STILL_LOADING)
        );
        assert!(p.keys().is_empty());
    }
}
