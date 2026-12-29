//! Fuzzy search and ranking (decision 26).
//!
//! - Empty query: pinned bookmarks, then items that need you (blocked agents, then
//!   done and not viewed), then working, then silent (working tde cannot see), then
//!   frecency.
//! - Typed query: the nucleo score decides, and frecency only breaks ties.
//! - Either way the current session comes last.
//!
//! [`rank`] is a pure function from rows and signals to an order, so every tier is
//! tested without a terminal.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use tde_core::ItemId;

use crate::entry::Entry;
use crate::mode::Mode;

/// How often and how recently each item was opened (frequency × recency).
///
/// There is no store yet: [`MemoryFrecency`] keeps it for one run. Persisting it, and
/// importing zoxide scores for directories, is a later story.
pub trait Frecency {
    /// The score of `id` at time `now` (seconds since the Unix epoch). Zero for an
    /// item never opened. Higher ranks first.
    fn score(&self, id: &ItemId, now: i64) -> f64;

    /// Record that `id` was opened at `at`.
    fn visit(&mut self, id: &ItemId, at: i64);
}

/// Frecency in memory, lost when the portal closes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MemoryFrecency {
    visits: HashMap<ItemId, (u32, i64)>,
}

impl MemoryFrecency {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// A store seeded with `(id, visit count, last visit)` triples.
    pub fn from_visits(visits: impl IntoIterator<Item = (ItemId, u32, i64)>) -> Self {
        Self {
            visits: visits
                .into_iter()
                .map(|(id, n, at)| (id, (n, at)))
                .collect(),
        }
    }
}

/// The recency weight of a visit `age` seconds old, zoxide's buckets.
fn recency(age: i64) -> f64 {
    const HOUR: i64 = 3600;
    match age {
        a if a < HOUR => 4.0,
        a if a < 24 * HOUR => 2.0,
        a if a < 7 * 24 * HOUR => 0.5,
        _ => 0.25,
    }
}

impl Frecency for MemoryFrecency {
    fn score(&self, id: &ItemId, now: i64) -> f64 {
        self.visits
            .get(id)
            .map_or(0.0, |&(n, last)| f64::from(n) * recency(now - last))
    }

    fn visit(&mut self, id: &ItemId, at: i64) {
        let v = self.visits.entry(id.clone()).or_insert((0, at));
        v.0 = v.0.saturating_add(1);
        v.1 = v.1.max(at);
    }
}

/// The empty-query tiers of decision 26, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tier {
    /// A bookmarked row.
    Pinned,
    /// A blocked agent.
    Blocked,
    /// An agent whose last turn failed.
    Error,
    /// An agent that is done, result not viewed.
    DoneUnviewed,
    /// A working agent, by frecency.
    Working,
    /// A working agent tde has heard nothing from: just below working, above the rest.
    /// Not attention, so it is not in the tiers above.
    Silent,
    /// Everything else, by frecency.
    Rest,
}

impl Tier {
    /// The tier of a row.
    pub fn of(entry: &Entry, viewed: bool) -> Self {
        if entry.pinned {
            Self::Pinned
        } else if entry.wants_attention(viewed) {
            if entry.shown_state() == Some(tde_core::State::Blocked) {
                Self::Blocked
            } else if entry.shown_state() == Some(tde_core::State::Error) {
                Self::Error
            } else {
                Self::DoneUnviewed
            }
        } else {
            match entry.shown_state() {
                Some(tde_core::State::Working) if !entry.cached() => Self::Working,
                Some(tde_core::State::Silent) if !entry.cached() => Self::Silent,
                _ => Self::Rest,
            }
        }
    }
}

/// What ranking needs beyond the rows.
pub struct Signals<'a> {
    /// The session the portal was opened from. It ranks last.
    pub current: Option<&'a ItemId>,
    /// Agents whose done result the user has seen, by agent item id. A row is viewed
    /// when the agent it carries is ([`Entry::viewed_key`]).
    pub viewed: &'a HashSet<ItemId>,
    /// Open history.
    pub frecency: &'a dyn Frecency,
    /// Now, in seconds since the Unix epoch.
    pub now: i64,
    /// How long after its last activity an ended conversation is still listed, in
    /// seconds (`agents.live_window`). Only the empty query applies it.
    pub live_window: i64,
}

impl Signals<'_> {
    fn is_current(&self, e: &Entry) -> bool {
        self.current
            .is_some_and(|c| &e.id == c || e.session.as_ref() == Some(c))
    }
}

/// A reusable nucleo matcher. Keep one: it owns a sizeable scratch buffer.
pub struct Search {
    matcher: Matcher,
    buf: Vec<char>,
}

impl Default for Search {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for Search {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Search").finish_non_exhaustive()
    }
}

impl Search {
    /// A matcher with nucleo's defaults.
    pub fn new() -> Self {
        Self {
            matcher: Matcher::new(Config::DEFAULT),
            buf: Vec::new(),
        }
    }

    fn pattern(query: &str) -> Pattern {
        Pattern::parse(query, CaseMatching::Smart, Normalization::Smart)
    }

    /// The score of `haystack` for `query`, `None` when it does not match.
    pub fn score(&mut self, query: &str, haystack: &str) -> Option<u32> {
        Self::pattern(query).score(Utf32Str::new(haystack, &mut self.buf), &mut self.matcher)
    }

    /// The score of `haystack` for a query parsed once, for a loop over many rows.
    fn score_with(&mut self, pattern: &Pattern, haystack: &str) -> Option<u32> {
        pattern.score(Utf32Str::new(haystack, &mut self.buf), &mut self.matcher)
    }

    /// The char positions of `haystack` that `query` matched, sorted.
    pub fn indices(&mut self, query: &str, haystack: &str) -> Vec<u32> {
        let mut out = Vec::new();
        Self::pattern(query).indices(
            Utf32Str::new(haystack, &mut self.buf),
            &mut self.matcher,
            &mut out,
        );
        out.sort_unstable();
        out.dedup();
        out
    }
}

/// The indices of the rows of `mode` that match `query`, best first.
pub fn rank(
    rows: &[Entry],
    mode: Mode,
    query: &str,
    signals: &Signals<'_>,
    search: &mut Search,
) -> Vec<usize> {
    let query = query.trim();
    let frecency = |e: &Entry| signals.frecency.score(&e.id, signals.now);
    let by_frecency = |a: &Entry, b: &Entry| frecency(b).total_cmp(&frecency(a));
    let stable = |a: &Entry, b: &Entry| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.id.as_str().cmp(b.id.as_str()))
    };

    // The query is parsed once, not once per row.
    let pattern = Search::pattern(query);
    let mut keyed: Vec<(usize, bool, u32)> = Vec::new();
    for (i, e) in rows.iter().enumerate().filter(|(_, e)| e.in_mode(mode)) {
        // The default list is what is live; a typed query spans every saved
        // conversation, so nothing is unreachable (decision 58).
        if query.is_empty() && !e.listed_in(mode, signals.now, signals.live_window) {
            continue;
        }
        let score = if query.is_empty() {
            0
        } else {
            match search.score_with(&pattern, &e.haystack()) {
                Some(s) => s,
                None => continue,
            }
        };
        keyed.push((i, signals.is_current(e), score));
    }

    keyed.sort_by(|&(ia, ca, sa), &(ib, cb, sb)| {
        let (a, b) = (&rows[ia], &rows[ib]);
        let first = ca.cmp(&cb); // current last
        if query.is_empty() {
            let ta = Tier::of(a, signals.viewed.contains(a.viewed_key()));
            let tb = Tier::of(b, signals.viewed.contains(b.viewed_key()));
            first
                .then(ta.cmp(&tb))
                .then_with(|| by_frecency(a, b))
                // Within a tier, the most recent activity first: what changed last is
                // what you most likely want.
                .then_with(|| Reverse(a.changed_at).cmp(&Reverse(b.changed_at)))
                .then_with(|| stable(a, b))
        } else {
            first
                .then(sb.cmp(&sa))
                .then_with(|| by_frecency(a, b))
                .then_with(|| stable(a, b))
        }
    });
    keyed.into_iter().map(|(i, _, _)| i).collect()
}

#[cfg(test)]
mod tests {
    use tde_core::{EntityKind, HostId, State};

    use super::*;
    use crate::entry::{HostStatus, RowKind};

    fn entry(name: &str) -> Entry {
        Entry {
            id: ItemId::new(format!("session:host-a:{name}")),
            row: RowKind::Session,
            kind: EntityKind::Session,
            name: name.to_owned(),
            program: None,
            more_agents: 0,
            agents: Vec::new(),
            own_state: None,
            beneath: None,
            count: None,
            state: Some(State::Idle),
            message: None,
            host: HostId::new("host-a"),
            host_status: HostStatus::Local,
            changed_at: Some(1_000),
            pinned: false,
            mark: None,
            session: Some(ItemId::new(format!("session:host-a:{name}"))),
            path: None,
            agent: None,
            pane: None,
            target: None,
            agent_since: None,
            note: None,
            title: None,
            gone: false,
            agent_name: None,
        }
    }

    fn with_state(name: &str, s: State) -> Entry {
        Entry {
            state: Some(s),
            ..entry(name)
        }
    }

    fn names(rows: &[Entry], order: &[usize]) -> Vec<String> {
        order.iter().map(|&i| rows[i].name.clone()).collect()
    }

    struct Fixture {
        viewed: HashSet<ItemId>,
        frecency: MemoryFrecency,
        current: Option<ItemId>,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                viewed: HashSet::new(),
                frecency: MemoryFrecency::new(),
                current: None,
            }
        }

        fn rank(&self, rows: &[Entry], query: &str) -> Vec<String> {
            let signals = Signals {
                current: self.current.as_ref(),
                viewed: &self.viewed,
                frecency: &self.frecency,
                now: 10_000,
                live_window: 3600,
            };
            names(
                rows,
                &rank(rows, Mode::All, query, &signals, &mut Search::new()),
            )
        }
    }

    /// The empty query follows [`tde_core::Attention::ALL`]: a silent agent ranks right
    /// after working, above an idle row, a quiet one and a seen done one.
    #[test]
    fn silent_ranks_right_after_working_and_above_the_rest() {
        let mut f = Fixture::new();
        let rows = vec![
            with_state("idle", State::Idle),
            with_state("silent", State::Silent),
            with_state("quiet", State::Quiet),
            with_state("working", State::Working),
            with_state("seen-done", State::Done),
            with_state("blocked", State::Blocked),
            with_state("unseen-done", State::Done),
        ];
        f.viewed.insert(rows[4].viewed_key().clone());
        assert_eq!(
            f.rank(&rows, ""),
            [
                "blocked",
                "unseen-done",
                "working",
                "silent",
                "idle",
                "quiet",
                "seen-done"
            ]
            .map(str::to_owned),
        );
    }

    fn tiers() -> Vec<Entry> {
        vec![
            entry("frequent"),
            with_state("done", State::Done),
            entry("rare"),
            with_state("blocked", State::Blocked),
            Entry {
                pinned: true,
                mark: Some('p'),
                ..entry("pinned")
            },
        ]
    }

    #[test]
    fn empty_query_ranks_pinned_then_blocked_then_done_then_frecency() {
        let rows = tiers();
        let mut f = Fixture::new();
        f.frecency = MemoryFrecency::from_visits([
            (rows[0].id.clone(), 9, 9_000),
            (rows[2].id.clone(), 1, 9_000),
        ]);
        assert_eq!(
            f.rank(&rows, ""),
            ["pinned", "blocked", "done", "frequent", "rare"]
        );
    }

    #[test]
    fn a_pinned_row_outranks_a_blocked_one() {
        let rows = vec![
            with_state("blocked", State::Blocked),
            Entry {
                pinned: true,
                ..entry("pinned")
            },
        ];
        assert_eq!(Fixture::new().rank(&rows, ""), ["pinned", "blocked"]);
    }

    #[test]
    fn a_viewed_done_row_drops_to_frecency() {
        let rows = vec![
            entry("visited"),
            with_state("done", State::Done),
            with_state("blocked", State::Blocked),
        ];
        let mut f = Fixture::new();
        assert_eq!(f.rank(&rows, ""), ["blocked", "done", "visited"]);
        f.viewed.insert(rows[1].id.clone());
        f.frecency = MemoryFrecency::from_visits([(rows[0].id.clone(), 3, 9_900)]);
        assert_eq!(f.rank(&rows, ""), ["blocked", "visited", "done"]);
    }

    #[test]
    fn viewing_an_agent_demotes_the_session_row_that_carries_it() {
        let agent = ItemId::new("agent:host-a:%1");
        let rows = vec![
            entry("visited"),
            Entry {
                agent: Some(agent.clone()),
                ..with_state("done", State::Done)
            },
        ];
        let mut f = Fixture::new();
        f.frecency = MemoryFrecency::from_visits([(rows[0].id.clone(), 3, 9_900)]);
        assert_eq!(f.rank(&rows, ""), ["done", "visited"]);
        // Keyed by the session row's id: not the agent, so it still needs you.
        f.viewed.insert(rows[1].id.clone());
        assert_eq!(f.rank(&rows, ""), ["done", "visited"]);
        f.viewed = HashSet::from([agent]);
        assert_eq!(f.rank(&rows, ""), ["visited", "done"]);
    }

    #[test]
    fn a_blocked_row_on_a_down_host_does_not_need_you() {
        let rows = vec![
            entry("live"),
            Entry {
                host_status: HostStatus::Down,
                ..with_state("cached", State::Blocked)
            },
        ];
        let mut f = Fixture::new();
        f.frecency = MemoryFrecency::from_visits([(rows[0].id.clone(), 1, 9_000)]);
        assert_eq!(f.rank(&rows, ""), ["live", "cached"]);
    }

    #[test]
    fn frecency_weighs_recent_visits_over_old_ones() {
        let rows = vec![entry("old"), entry("recent")];
        let mut f = Fixture::new();
        // 3 visits a month ago (3 × 0.25) lose to 1 visit just now (1 × 4).
        f.frecency = MemoryFrecency::from_visits([
            (rows[0].id.clone(), 3, 10_000 - 30 * 86_400),
            (rows[1].id.clone(), 1, 9_999),
        ]);
        assert_eq!(f.rank(&rows, ""), ["recent", "old"]);
    }

    #[test]
    fn visit_raises_the_score() {
        let mut f = MemoryFrecency::new();
        let id = ItemId::new("x");
        assert!(f.score(&id, 0).abs() < f64::EPSILON);
        f.visit(&id, 0);
        let one = f.score(&id, 0);
        f.visit(&id, 0);
        assert!(f.score(&id, 0) > one);
    }

    #[test]
    fn typed_query_ranks_by_score_and_ignores_tiers() {
        let rows = vec![
            Entry {
                pinned: true,
                ..entry("fix api rate limits")
            },
            with_state("rapid", State::Blocked),
            entry("api"),
            entry("infra"),
        ];
        let got = Fixture::new().rank(&rows, "api");
        assert_eq!(got[0], "api", "best score first, not the pinned row");
        assert!(!got.contains(&"infra".to_owned()), "non-matches drop");
        assert!(got.contains(&"fix api rate limits".to_owned()));
    }

    #[test]
    fn frecency_breaks_ties_between_equal_scores() {
        let rows = vec![entry("api-b"), entry("api-a")];
        let mut f = Fixture::new();
        assert_eq!(f.rank(&rows, "api"), ["api-a", "api-b"], "by name");
        f.frecency = MemoryFrecency::from_visits([(rows[0].id.clone(), 2, 9_000)]);
        assert_eq!(f.rank(&rows, "api"), ["api-b", "api-a"], "by frecency");
    }

    #[test]
    fn the_current_session_comes_last_with_and_without_a_query() {
        let rows = vec![
            Entry {
                pinned: true,
                ..with_state("api-here", State::Blocked)
            },
            entry("api-there"),
        ];
        let mut f = Fixture::new();
        f.current = rows[0].session.clone();
        f.frecency = MemoryFrecency::from_visits([(rows[0].id.clone(), 99, 9_999)]);
        assert_eq!(f.rank(&rows, ""), ["api-there", "api-here"]);
        assert_eq!(f.rank(&rows, "api-here"), ["api-there", "api-here"]);
    }

    #[test]
    fn an_agent_row_of_the_current_session_also_comes_last() {
        let mut agent = with_state("api-here", State::Blocked);
        agent.id = ItemId::new("agent:host-a:%1");
        agent.row = RowKind::Conversation; // in Mode::All
        let rows = vec![agent, entry("other")];
        let mut f = Fixture::new();
        f.current = Some(ItemId::new("session:host-a:api-here"));
        assert_eq!(f.rank(&rows, ""), ["other", "api-here"]);
    }

    #[test]
    fn match_indices_are_char_positions_in_the_haystack() {
        let mut s = Search::new();
        assert_eq!(s.indices("api", "fix api rate"), [4, 5, 6]);
        assert!(s.indices("zz", "api").is_empty());
    }

    fn conversation(name: &str, state: Option<State>, ago: i64) -> Entry {
        Entry {
            row: RowKind::Conversation,
            kind: EntityKind::Conversation,
            state,
            changed_at: Some(10_000 - ago),
            session: None,
            ..entry(name)
        }
    }

    /// Running, just ended and old: the three cases of the live window.
    fn conversations() -> Vec<Entry> {
        vec![
            conversation("running", Some(State::Working), 9_000),
            conversation("just-ended", None, 12 * 60),
            conversation("old", None, 3 * 86_400),
        ]
    }

    #[test]
    fn the_default_list_holds_running_and_recently_ended_conversations() {
        let rows = conversations();
        let f = Fixture::new();
        assert_eq!(
            f.rank(&rows, "").len(),
            2,
            "old is out, running is in whatever its age"
        );
        let got = f.rank(&rows, "");
        assert!(got.contains(&"running".to_owned()) && got.contains(&"just-ended".to_owned()));
    }

    #[test]
    fn a_typed_query_reaches_every_saved_conversation() {
        let rows = conversations();
        assert_eq!(Fixture::new().rank(&rows, "old"), ["old"]);
    }

    #[test]
    fn a_zero_window_keeps_running_conversations_only() {
        let rows = conversations();
        let f = Fixture::new();
        let signals = Signals {
            current: None,
            viewed: &f.viewed,
            frecency: &f.frecency,
            now: 10_000,
            live_window: 0,
        };
        let order = rank(&rows, Mode::All, "", &signals, &mut Search::new());
        assert_eq!(names(&rows, &order), ["running"]);
    }

    #[test]
    fn an_old_bookmarked_conversation_stays_listed_in_all_and_bookmarks() {
        let old = Entry {
            pinned: true,
            ..conversation("old-pinned", None, 3 * 86_400)
        };
        let rows = vec![old, conversation("old", None, 3 * 86_400)];
        let f = Fixture::new();
        assert_eq!(f.rank(&rows, ""), ["old-pinned"]);
        let signals = Signals {
            current: None,
            viewed: &f.viewed,
            frecency: &f.frecency,
            now: 10_000,
            live_window: 3600,
        };
        let order = rank(&rows, Mode::Bookmarks, "", &signals, &mut Search::new());
        assert_eq!(names(&rows, &order), ["old-pinned"]);
        // Agents holds what is live only: a bookmark does not bring it back there.
        let order = rank(&rows, Mode::Agents, "", &signals, &mut Search::new());
        assert!(order.is_empty(), "{:?}", names(&rows, &order));
        // A typed query still reaches it in Agents.
        let order = rank(&rows, Mode::Agents, "pinned", &signals, &mut Search::new());
        assert_eq!(names(&rows, &order), ["old-pinned"]);
    }
}
