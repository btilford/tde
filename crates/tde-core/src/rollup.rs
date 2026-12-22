//! What a collapsed row shows: the one rule for the nav, the portal and the dash.
//!
//! A row that hides children (a group, a session, a window, a dash card) says one of
//! two things. If anything under it needs the user, the most urgent of that rolls up:
//! blocked (which includes a pane waiting on input that an agent's hooks reported),
//! error, or done and not yet seen. Anything else (working, silent, idle, cached) never
//! rolls up; the row shows a count of the level directly beneath it instead
//! (group: sessions, session: windows, window: panes). Agents are not counted apart.
//!
//! Every surface calls [`rollup`] and [`lead_order`], so they cannot disagree.

use crate::kind::State;
use crate::lens::Attention;

/// The level a count is of: what lies directly beneath the collapsed row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Beneath {
    /// A group's sessions.
    Sessions,
    /// A session's windows.
    Windows,
    /// A window's panes (or a session's, where its multiplexer has no windows).
    Panes,
}

impl Beneath {
    /// `(one, many)`: the noun for the count.
    pub const fn noun(self) -> (&'static str, &'static str) {
        match self {
            Self::Sessions => ("session", "sessions"),
            Self::Windows => ("window", "windows"),
            Self::Panes => ("pane", "panes"),
        }
    }

    /// `3 windows`, `1 window`.
    pub fn count(self, n: usize) -> String {
        let (one, many) = self.noun();
        format!("{n} {}", if n == 1 { one } else { many })
    }
}

/// What a collapsed row shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rollup {
    /// Something under it needs the user: the most urgent such attention.
    Needs(Attention),
    /// Nothing does: how many of the level beneath it holds. Zero shows nothing.
    Count(Beneath, usize),
    /// Everything under it is a cache (its host is down or still loading): the quiet
    /// glyph and `cached`. Stale data never claims that something needs you.
    Cached,
}

impl Rollup {
    /// The state whose glyph and color the row wears: only for [`Rollup::Needs`].
    pub const fn state(self) -> Option<State> {
        match self {
            Self::Needs(a) => Some(state_of(a)),
            Self::Cached => Some(State::Quiet),
            Self::Count(..) => None,
        }
    }

    /// The count as words (`3 windows`), for [`Rollup::Count`] of more than none.
    pub fn count_text(self) -> Option<String> {
        match self {
            Self::Count(unit, n) if n > 0 => Some(unit.count(n)),
            Self::Count(..) | Self::Needs(_) | Self::Cached => None,
        }
    }

    /// The word a rolled-up state says (`blocked`), or the count's words.
    pub fn word(self) -> Option<String> {
        match self {
            Self::Needs(a) => Some(state_of(a).name().to_owned()),
            Self::Cached => Some("cached".to_owned()),
            Self::Count(..) => self.count_text(),
        }
    }
}

/// The state whose glyph and color stand for an attention level.
pub const fn state_of(a: Attention) -> State {
    match a {
        Attention::NeedsYou => State::Blocked,
        Attention::Error => State::Error,
        Attention::Silent => State::Silent,
        Attention::DoneUnseen => State::Done,
        Attention::Working => State::Working,
        Attention::Idle => State::Idle,
        Attention::Cached => State::Quiet,
    }
}

/// The rule: `most_urgent` is the most urgent attention under the row (`None` when
/// there is nothing under it); `unit` and `n` describe the level beneath. A row of
/// nothing but cache ([`Attention::Cached`]) says so.
pub fn rollup(most_urgent: Option<Attention>, unit: Beneath, n: usize) -> Rollup {
    match most_urgent {
        Some(Attention::Cached) => Rollup::Cached,
        Some(a) if a.rolls_up() => Rollup::Needs(a),
        _ => Rollup::Count(unit, n),
    }
}

/// What a session counts: its windows, else its panes. One pane per item of
/// `panes`, each with the key of its window (`None` for a pane straight under the
/// session); tde's own chrome panes are left out by the caller. A window with no
/// pane left is not counted. Every surface counts through this.
pub fn beneath_session<K: Ord>(panes: impl IntoIterator<Item = Option<K>>) -> (Beneath, usize) {
    let mut n = 0;
    let mut windows = std::collections::BTreeSet::new();
    for p in panes {
        n += 1;
        windows.extend(p);
    }
    if windows.is_empty() {
        (Beneath::Panes, n)
    } else {
        (Beneath::Windows, windows.len())
    }
}

/// The most urgent of `attentions` that rolls up, or none.
pub fn most_urgent(attentions: impl IntoIterator<Item = Attention>) -> Option<Attention> {
    attentions.into_iter().min()
}

/// Where an agent sorts under a collapsed row, which decides the one that leads it
/// (its program, its pane, the jump target). What rolls up comes first, in
/// [`Attention`]'s order; a silent agent then comes before a working one (it ranks
/// below it by [`Attention`], but the lead is the one worth a glance), then the rest.
/// Only the first three show on the row ([`rollup`]); the rest is the target's order.
pub const fn lead_order(a: Attention) -> u8 {
    match a {
        Attention::NeedsYou => 0,
        Attention::Error => 1,
        Attention::DoneUnseen => 2,
        Attention::Silent => 3,
        Attention::Working => 4,
        Attention::Idle => 5,
        Attention::Cached => 6,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_needs_the_user_rolls_up() {
        for a in Attention::ALL {
            let r = rollup(Some(a), Beneath::Windows, 3);
            let needs = matches!(
                a,
                Attention::NeedsYou | Attention::Error | Attention::DoneUnseen
            );
            assert_eq!(matches!(r, Rollup::Needs(_)), needs, "{a:?}");
            assert_eq!(a.rolls_up(), needs, "{a:?}");
        }
    }

    #[test]
    fn the_most_urgent_leads() {
        let mix = [Attention::Working, Attention::DoneUnseen, Attention::Error];
        assert_eq!(most_urgent(mix), Some(Attention::Error));
        assert_eq!(
            rollup(most_urgent(mix), Beneath::Panes, 2),
            Rollup::Needs(Attention::Error)
        );
        assert_eq!(most_urgent([]), None);
    }

    #[test]
    fn a_cache_says_cached_and_never_needs_you() {
        let r = rollup(Some(Attention::Cached), Beneath::Windows, 3);
        assert_eq!(r, Rollup::Cached);
        assert_eq!(r.state(), Some(State::Quiet));
        assert_eq!(r.word().as_deref(), Some("cached"));
        assert_eq!(r.count_text(), None);
    }

    #[test]
    fn a_session_counts_windows_else_panes() {
        assert_eq!(
            beneath_session([Some(1), Some(1), Some(2)]),
            (Beneath::Windows, 2)
        );
        assert_eq!(beneath_session([None::<u32>, None]), (Beneath::Panes, 2));
        assert_eq!(
            beneath_session(Vec::<Option<u32>>::new()),
            (Beneath::Panes, 0)
        );
        assert_eq!(Beneath::Windows.count(1), "1 window");
        assert_eq!(Beneath::Windows.count(2), "2 windows");
    }

    #[test]
    fn otherwise_a_count_of_the_level_beneath() {
        let quiet = [Attention::Working, Attention::Silent, Attention::Idle];
        let r = rollup(most_urgent(quiet), Beneath::Windows, 3);
        assert_eq!(r, Rollup::Count(Beneath::Windows, 3));
        assert_eq!(r.count_text().as_deref(), Some("3 windows"));
        assert_eq!(r.state(), None);
        assert_eq!(Beneath::Sessions.count(1), "1 session");
        assert_eq!(Beneath::Panes.count(0), "0 panes");
        assert_eq!(rollup(None, Beneath::Panes, 0).count_text(), None);
    }

    #[test]
    fn lead_order_agrees_with_the_attention_order_for_what_rolls_up() {
        let mut up: Vec<Attention> = Attention::ALL
            .into_iter()
            .filter(|a| a.rolls_up())
            .collect();
        let by_order = {
            let mut v = up.clone();
            v.sort_by_key(|a| lead_order(*a));
            v
        };
        up.sort();
        assert_eq!(up, by_order);
        assert!(
            Attention::ALL
                .iter()
                .all(|a| { !a.rolls_up() || lead_order(*a) < lead_order(Attention::Silent) })
        );
    }
}
