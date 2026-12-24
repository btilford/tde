//! How long the user kept an agent waiting: the wall time at least one agent spent
//! blocked on them, folded from the event log.
//!
//! The dashboard's summary line shows it as `blocked on you today 1h 10m`, and
//! `tde status --json` as `blocked_today`. It is the time a block was open, not the
//! sum over agents: three agents waiting through the same ten minutes count ten.

use std::collections::BTreeMap;

use crate::event::Event;
use crate::status::Statuses;

/// The seconds in `[from, to)` during which at least one agent was blocked on the
/// user, replaying `events` (any order). A block still open at `to` counts up to
/// `to`; one that began before `from` counts from `from`. A block is what the state
/// machine calls one ([`crate::Phase::Blocked`]): a session start or an answer ends
/// it, a second ask while blocked does not.
pub fn needs_you_seconds(events: &[Event], from: i64, to: i64) -> i64 {
    if to <= from {
        return 0;
    }
    let mut open: BTreeMap<String, i64> = BTreeMap::new();
    let mut spans: Vec<(i64, i64)> = Vec::new();
    Statuses::fold_observed(events, |key, blocked, at| {
        if blocked {
            open.insert(key.to_owned(), at);
        } else if let Some(start) = open.remove(key) {
            spans.push((start, at));
        }
    });
    spans.extend(open.into_values().map(|start| (start, to)));
    let mut clipped: Vec<(i64, i64)> = spans
        .into_iter()
        .map(|(a, b)| (a.max(from), b.min(to)))
        .filter(|(a, b)| a < b)
        .collect();
    clipped.sort_unstable();
    let mut total = 0;
    let mut reach = from;
    for (a, b) in clipped {
        let a = a.max(reach);
        if b > a {
            total += b - a;
            reach = b;
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Panes, Source};
    use crate::signal::{BlockKind, Signal};

    fn ev(at: i64, pane: &str, signal: Signal) -> Event {
        Event {
            at,
            agent: "claude".into(),
            event: "test".into(),
            session: None,
            pane: Panes {
                tmux: Some(pane.into()),
                ..Panes::default()
            },
            cwd: None,
            signal,
            source: Source::Hook,
        }
    }

    fn blocked(at: i64, pane: &str) -> Event {
        ev(
            at,
            pane,
            Signal::Blocked {
                kind: BlockKind::Approval,
                message: None,
            },
        )
    }

    fn answered(at: i64, pane: &str) -> Event {
        ev(at, pane, Signal::Working)
    }

    const DAY: i64 = 86_400;

    #[test]
    fn no_events_is_zero() {
        assert_eq!(needs_you_seconds(&[], 0, DAY), 0);
    }

    #[test]
    fn a_block_counts_from_the_ask_to_the_answer() {
        let log = [blocked(1_000, "%1"), answered(1_600, "%1")];
        assert_eq!(needs_you_seconds(&log, 0, DAY), 600);
    }

    #[test]
    fn two_agents_waiting_through_the_same_minutes_count_once() {
        // %1 waits 1000..1600, %2 waits 1200..1800: wall time 800, not 1200.
        let log = [
            blocked(1_000, "%1"),
            blocked(1_200, "%2"),
            answered(1_600, "%1"),
            answered(1_800, "%2"),
        ];
        assert_eq!(needs_you_seconds(&log, 0, DAY), 800);
        // Apart, they add.
        let apart = [
            blocked(1_000, "%1"),
            answered(1_100, "%1"),
            blocked(2_000, "%2"),
            answered(2_300, "%2"),
        ];
        assert_eq!(needs_you_seconds(&apart, 0, DAY), 400);
    }

    #[test]
    fn a_wait_still_open_counts_up_to_now() {
        let log = [blocked(1_000, "%1")];
        assert_eq!(needs_you_seconds(&log, 0, 1_500), 500);
    }

    #[test]
    fn the_day_boundary_cuts_a_block_that_crosses_it() {
        let day2 = DAY;
        // Asked 100 s before midnight, answered 250 s after.
        let log = [blocked(day2 - 100, "%1"), answered(day2 + 250, "%1")];
        // Yesterday gets the 100 s before it, today the 250 s after.
        assert_eq!(needs_you_seconds(&log, 0, day2), 100);
        assert_eq!(needs_you_seconds(&log, day2, day2 * 2), 250);
        // Still open across midnight: today counts from midnight to now.
        let open = [blocked(day2 - 100, "%1")];
        assert_eq!(needs_you_seconds(&open, day2, day2 + 60), 60);
    }

    #[test]
    fn a_second_ask_while_blocked_does_not_restart_the_wait() {
        let log = [
            blocked(1_000, "%1"),
            blocked(1_300, "%1"),
            answered(1_600, "%1"),
        ];
        assert_eq!(needs_you_seconds(&log, 0, DAY), 600);
    }

    #[test]
    fn a_session_start_ends_a_block_the_old_process_left() {
        let log = [blocked(1_000, "%1"), ev(1_200, "%1", Signal::SessionStart)];
        assert_eq!(needs_you_seconds(&log, 0, DAY), 200);
    }

    #[test]
    fn events_in_any_order_and_an_empty_window() {
        let log = [answered(1_600, "%1"), blocked(1_000, "%1")];
        assert_eq!(needs_you_seconds(&log, 0, DAY), 600);
        assert_eq!(needs_you_seconds(&log, 500, 500), 0);
        assert_eq!(needs_you_seconds(&log, 900, 100), 0);
    }
}
