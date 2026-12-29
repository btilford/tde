//! The portal's rows, as they arrive. The portal is drawn at once, its search line
//! usable from the first frame; each source of its rows (the multiplexer's
//! sessions, the agents' statuses, the saved conversations of History, the
//! projects, then the bookmarks resolved against all of them) is read on a worker
//! and fed in as it answers. The header shows a chip for each source still out
//! (`sessions ⠹ · history ⠹ · projects ✓`), each tab a spinner in place of its
//! count until its source is in, and the search line how many are in.
//!
//! [`PortalFeed`] is what [`crate::run::run_fed`] pumps; the CLI's feed reads this
//! machine or the sample. A source arriving re-ranks the rows around the query and
//! the cursor's row ([`crate::Portal::set_entries`]). Until the multiplexer has
//! answered, its actions say so ([`Unanswered`]). A source past its deadline keeps
//! its place, shown as not answering (the stalled glyph), and is still waited for.

use ratatui::style::Modifier;
use ratatui::text::Span;
use tde_core::{MuxActions, MuxError, MuxKey, State, Switched, Target};

use crate::mode::Mode;
use crate::section::{Load, Status, progress, spinner, spinner_now};
use crate::view::Look;

/// A source of the portal's rows: one name for its chip, its tab's pending mark
/// and its loading line ([`Source::name`]), and one for what its spinner says is
/// being read ([`Source::what`], the worker's [`crate::section::Section`] label).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    /// The multiplexer's sessions, with the agents' statuses on their panes.
    Sessions,
    /// The saved conversations.
    History,
    /// The projects.
    Projects,
    /// The bookmarks, resolved against every other source.
    Bookmarks,
    /// The hosts of the config, asked over ssh: their sessions and agents, from the
    /// last answer kept until the host answers now.
    Hosts,
}

impl Source {
    /// What its chip says: `sessions`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Sessions => "sessions",
            Self::History => "history",
            Self::Projects => "projects",
            Self::Bookmarks => "bookmarks",
            Self::Hosts => "hosts",
        }
    }

    /// What is being read, as a spinner says it: `reading the sessions…`.
    pub const fn what(self) -> &'static str {
        match self {
            Self::Sessions => "the sessions",
            Self::History => "History",
            Self::Projects => "the projects",
            Self::Bookmarks => "the bookmarks",
            Self::Hosts => "the hosts",
        }
    }

    /// The source a tab's count waits for: the Agents tab counts with the sessions
    /// (their statuses go on its panes); All has none of its own.
    pub const fn of_mode(mode: Mode) -> Option<Self> {
        match mode {
            Mode::Sessions | Mode::Agents => Some(Self::Sessions),
            Mode::History => Some(Self::History),
            Mode::Projects => Some(Self::Projects),
            Mode::Bookmarks => Some(Self::Bookmarks),
            // The hosts' rows are in the All, Sessions and Agents tabs with the
            // rest; no tab waits for them.
            Mode::All => None,
        }
    }
}

/// One source of the portal's rows, as its chip shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    /// Which source.
    pub source: Source,
    /// Where it stands.
    pub status: Status,
    /// Still loading past its deadline: shown as not answering, still waited for.
    pub stalled: bool,
}

impl Part {
    /// `source`, standing at `status`.
    pub const fn new(source: Source, status: Status) -> Self {
        Self {
            source,
            status,
            stalled: false,
        }
    }

    /// The same part, `stalled` past its deadline while it loads.
    #[must_use]
    pub const fn stalled(mut self, stalled: bool) -> Self {
        self.stalled = stalled;
        self
    }

    /// Its chip's name.
    pub const fn name(&self) -> &'static str {
        self.source.name()
    }

    /// Whether it is still loading and within its deadline.
    fn spinning(&self) -> bool {
        self.status.is_loading() && !self.stalled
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
    /// Ask these hosts again, now. Says what it did, for the mode line. Nothing to
    /// do by default: a feed with no hosts.
    fn retry_hosts(&mut self, hosts: &[tde_core::HostId]) -> String {
        let _ = hosts;
        String::new()
    }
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

/// The multiplexer while it has not answered yet: every action says so
/// ([`MuxError::StillLoading`]), and the portal stays open.
#[derive(Debug, Default, Clone, Copy)]
pub struct Unanswered;

impl Unanswered {
    const fn no<T>() -> Result<T, MuxError> {
        Err(MuxError::StillLoading)
    }
}

impl MuxActions for Unanswered {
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

/// The glyph and style of a part still out: a spinner, or past its deadline the
/// not-answering glyph, in the warning tone (a slow source is not an agent state).
fn pending_glyph(
    look: &Look,
    p: &Part,
    since: std::time::Instant,
) -> (&'static str, ratatui::style::Style) {
    if p.stalled {
        (look.icons.state(State::Silent), look.warn())
    } else {
        (
            spinner(look.icons, since.elapsed(), look.motion()),
            look.state(State::Working),
        )
    }
}

/// The header's chips: one per source still loading (a spinner, the stalled glyph
/// past its deadline) or that failed (`✗`), and with `done`, `✓` for those in while
/// any other is still out. Empty once every source is in.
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
                Load::Loading { since } => pending_glyph(look, p, *since),
                Load::Failed(_) => (look.icons.state(State::Error), look.state(State::Error)),
                Load::Ready(()) | Load::Stale((), _) if out && done => {
                    (look.icons.state(State::Done), look.muted())
                }
                Load::Ready(()) | Load::Stale((), _) => return None,
            };
            Some(vec![
                Span::styled(format!("{} ", p.name()), look.muted()),
                Span::styled(glyph, style.add_modifier(Modifier::BOLD)),
            ])
        })
        .collect()
}

/// How many sources are in, while any is out. Wide: `██░░░ 2/5`; `compact`, for a
/// narrow screen whose chips do not fit: `⠹ 2/5`, a spinner and the count.
pub fn bar(look: &Look, parts: &[Part], compact: bool) -> Option<String> {
    if !parts.iter().any(|p| p.status.is_loading()) {
        return None;
    }
    let done = parts.iter().filter(|p| !p.status.is_loading()).count();
    if compact {
        let glyph = if parts.iter().any(Part::spinning) {
            spinner_now(look.icons, look.motion())
        } else {
            look.icons.state(State::Silent)
        };
        return Some(format!("{glyph} {done}/{}", parts.len()));
    }
    Some(progress(look.icons, done, parts.len(), parts.len().min(5)))
}

/// The names of the sources still loading within their deadline, for the empty
/// state.
pub fn loading_names(parts: &[Part]) -> Vec<String> {
    parts
        .iter()
        .filter(|p| p.spinning())
        .map(|p| p.name().to_owned())
        .collect()
}

/// The names of the sources past their deadline, still waited for.
pub fn stalled_names(parts: &[Part]) -> Vec<String> {
    parts
        .iter()
        .filter(|p| p.status.is_loading() && p.stalled)
        .map(|p| p.name().to_owned())
        .collect()
}

/// `a`, `a and b`, `a, b and c`.
pub fn and_list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The mark a tab shows in place of its count while its source is out: a spinner,
/// or the stalled glyph past the deadline. `None` once it is in (or for All).
pub fn pending_mark(look: &Look, parts: &[Part], mode: Mode) -> Option<&'static str> {
    let source = Source::of_mode(mode)?;
    let p = parts.iter().find(|p| p.source == source)?;
    match p.status {
        Load::Loading { since } => Some(pending_glyph(look, p, since).0),
        _ => None,
    }
}

/// Why each failed source failed, `name: why`.
pub fn failures(parts: &[Part]) -> Vec<String> {
    parts
        .iter()
        .filter_map(|p| p.status.problem().map(|why| format!("{}: {why}", p.name())))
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
            Part::new(Source::Sessions, Load::Ready(())),
            Part::new(Source::History, Load::loading()),
        ];
        assert_eq!(
            text(&chips(&look, &parts, true)),
            ["sessions ✓", "history ◔"]
        );
        assert_eq!(text(&chips(&look, &parts, false)), ["history ◔"]);
        assert_eq!(bar(&look, &parts, false).as_deref(), Some("█░ 1/2"));
        assert_eq!(bar(&look, &parts, true).as_deref(), Some("◔ 1/2"));
        assert_eq!(loading_names(&parts), ["history"]);
        assert_eq!(pending_mark(&look, &parts, Mode::History), Some("◔"));
        assert_eq!(pending_mark(&look, &parts, Mode::Agents), None);
        assert_eq!(pending_mark(&look, &parts, Mode::All), None);
        parts[1].status = Load::Ready(());
        assert!(chips(&look, &parts, true).is_empty());
        assert_eq!(bar(&look, &parts, false), None);
        parts[1].status = Load::Failed("no store".into());
        assert_eq!(text(&chips(&look, &parts, true)), ["history ✗"]);
        assert_eq!(failures(&parts), ["history: no store"]);
    }

    #[test]
    fn a_source_past_its_deadline_shows_stalled_and_is_still_waited_for() {
        let look = Look::new(Theme::default(), IconSet::Unicode).with_motion(false);
        let stalled = look.icons.state(State::Silent);
        let parts = vec![
            Part::new(Source::Sessions, Load::Ready(())),
            Part::new(Source::History, Load::loading()).stalled(true),
        ];
        assert_eq!(
            text(&chips(&look, &parts, false)),
            [format!("history {stalled}")]
        );
        assert!(loading_names(&parts).is_empty(), "no longer just loading");
        assert_eq!(stalled_names(&parts), ["history"]);
        assert_eq!(pending_mark(&look, &parts, Mode::History), Some(stalled));
        assert_eq!(
            bar(&look, &parts, true).as_deref(),
            Some(format!("{stalled} 1/2").as_str())
        );
    }

    /// A source past its deadline is a warning, not an agent state: its chip is
    /// drawn in `status.warn`, never `status.silent`.
    #[test]
    fn a_source_past_its_deadline_is_drawn_in_the_warning_color() {
        let look = Look::new(Theme::default(), IconSet::Unicode).with_motion(false);
        let part = Part::new(Source::History, Load::loading()).stalled(true);
        let (glyph, style) = pending_glyph(&look, &part, std::time::Instant::now());
        assert_eq!(glyph, look.icons.state(State::Silent));
        assert_eq!(style, look.warn());
        assert_ne!(style, look.state(State::Silent));
    }

    #[test]
    fn names_join_as_a_list() {
        let n = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(and_list(&n(&[])), "");
        assert_eq!(and_list(&n(&["sessions"])), "sessions");
        assert_eq!(
            and_list(&n(&["sessions", "history", "projects"])),
            "sessions, history and projects"
        );
    }

    #[test]
    fn the_stand_in_says_the_sessions_are_still_loading() {
        let mut p = Unanswered;
        let t = Target {
            id: tde_core::ItemId::new("session:host-a/main"),
            name: "main".into(),
            path: None,
        };
        assert_eq!(p.switch(&t).err(), Some(MuxError::StillLoading));
        assert!(p.keys().is_empty());
    }
}
