//! The attention cycle in the portal: order, stability, chords and answering.
//! Sample data and sample screens only.

use std::sync::Arc;
use std::time::Duration;

use tde_adapters::fake::FAKE_NOW;
use tde_adapters::{Adapter, Fake};
use tde_core::{Graph, Profile, ProfileFilter};

use super::*;
use crate::card::{Blocked, REPEAT, Reach};
use crate::entry::Entries;
use crate::keys::Key;
use crate::portal::{Outcome, Request};
use crate::preview::SamplePreviews;

fn sample() -> Portal {
    let g = Graph::build(Fake::card().snapshot().expect("snapshot")).expect("graph");
    let mut p = Portal::new(
        Entries::build(&g.view(ProfileFilter::only(Profile::Personal))),
        FAKE_NOW,
    )
    .with_previews(SamplePreviews);
    p.set_reach(Reach {
        keys: true,
        reply: true,
    });
    p.handle(Key::Esc);
    p
}

fn press(p: &mut Portal, keys: &str) {
    for c in keys.chars() {
        p.handle(Key::Char(c));
    }
}

/// How many rows of the card sample the `]a` walk visits: what needs you, then
/// what wants a look.
const WALK_LEN: usize = 4;

/// How many of them need you: the header's count (blocked or error).
const NEED_YOU: usize = 3;

fn here(p: &Portal) -> (String, Option<State>) {
    let e = p.cursor_entry().expect("a row");
    (e.name.clone(), e.state)
}

/// The rows the cycle visits in one round, from the top.
fn round(p: &mut Portal) -> Vec<(String, Option<State>)> {
    let n = p.attention_rows().len();
    (0..n)
        .map(|_| {
            press(p, "]a");
            here(p)
        })
        .collect()
}

#[test]
fn a_round_visits_blocked_then_error_then_done_unseen_and_never_a_silent_agent() {
    let mut p = sample();
    let seen = round(&mut p);
    let states: Vec<_> = seen.iter().map(|(_, s)| s.expect("state")).collect();
    let rank = |s: &State| match s {
        State::Blocked => 0,
        State::Error => 1,
        State::Done => 2,
        other => panic!("{other:?} does not need you"),
    };
    let ranks: Vec<_> = states.iter().map(rank).collect();
    let mut sorted = ranks.clone();
    sorted.sort_unstable();
    assert_eq!(ranks, sorted, "most urgent first: {seen:?}");
    assert!(states.contains(&State::Blocked));
    assert!(
        !states.contains(&State::Silent),
        "silent is not attention: {seen:?}"
    );
    assert!(states.contains(&State::Done));
    // It crosses hosts, and the first stop is the same on every walk.
    let hosts: std::collections::HashSet<_> = p
        .attention_rows()
        .iter()
        .map(|e| e.host.to_string())
        .collect();
    assert!(hosts.len() > 1, "{hosts:?}");
    let mut q = sample();
    assert_eq!(round(&mut q), seen, "the order is stable");
}

#[test]
fn a_round_wraps_and_bracket_a_back_reverses_it() {
    let mut p = sample();
    let seen = round(&mut p);
    press(&mut p, "]a");
    assert_eq!(here(&p), seen[0], "wrapped to the first");
    press(&mut p, "[a");
    assert_eq!(
        here(&p),
        *seen.last().expect("last"),
        "back from the first wraps"
    );
    press(&mut p, "[a");
    assert_eq!(here(&p), seen[seen.len() - 2]);
}

#[test]
fn the_chord_leaves_the_mode_alone_and_gt_still_switches() {
    let mut p = sample();
    let mode = p.mode();
    press(&mut p, "]a");
    assert_eq!(p.mode(), mode, "]a does not change the mode");
    press(&mut p, "[a");
    assert_eq!(p.mode(), mode);
    press(&mut p, "]");
    assert_eq!(p.mode(), mode, "a lone ] waits for the next key");
    press(&mut p, "t");
    assert_eq!(p.mode(), mode, "]t is no tab key");
    let mut p = sample();
    press(&mut p, "gtgt");
    assert_eq!(p.mode(), Mode::Agents);
}

#[test]
fn a_query_or_mode_that_hides_the_row_is_cleared() {
    let mut p = sample();
    press(&mut p, "/");
    press(&mut p, "zzzz-nothing");
    p.handle(Key::Esc);
    press(&mut p, "gt");
    assert_eq!(p.mode(), Mode::Sessions);
    // Back in normal mode with the search narrowing to nothing, the cycle still
    // finds every row that needs you.
    press(&mut p, "gT");
    assert_eq!(p.shown(), 0);
    press(&mut p, "]a");
    assert_eq!(p.query(), "");
    assert!(p.shown() > 0);
    assert_eq!(here(&p).1, Some(State::Blocked));
    // From a mode with no session rows.
    let mut p = sample();
    press(&mut p, "gtgtgt");
    assert_eq!(p.mode(), Mode::Projects);
    press(&mut p, "]a");
    assert_eq!(p.mode(), Mode::All);
    assert_eq!(here(&p).1, Some(State::Blocked));
}

#[test]
fn the_cursor_is_on_a_blocked_row_so_its_card_is_the_inline_answer() {
    let mut p = sample();
    press(&mut p, "]a");
    assert_eq!(here(&p).1, Some(State::Blocked));
    let card = p.card_shown().expect("the shared card shows on the row");
    assert!(!card.card.question.is_empty());
    // A silent row has no card: there is nothing to answer. The walk never stops on
    // it, so the cursor goes there by a search.
    press(&mut p, "/cli");
    p.handle(Key::Esc);
    press(&mut p, "j");
    assert_eq!(here(&p).1, Some(State::Silent));
    assert!(p.card_shown().is_none());
}

#[test]
fn the_default_starts_on_the_first_row_in_normal_mode() {
    let mut p = sample();
    p.handle(Key::Char('/'));
    assert_eq!(p.input(), InputMode::Insert);
    p.start_attention();
    assert_eq!(p.input(), InputMode::Normal);
    let first = here(&p);
    assert_eq!(first.1, Some(State::Blocked));
    assert_eq!(p.flash().map(|f| f.starts_with("1 of ")), Some(true));
    press(&mut p, "]a");
    assert_ne!(here(&p), first, "]a goes on from there");
}

#[test]
fn nothing_needing_you_says_so_and_opens_as_usual() {
    let calm: Vec<_> = Fake::card()
        .snapshot()
        .expect("snapshot")
        .into_iter()
        .map(|mut i| {
            if i.state == Some(State::Blocked)
                || i.state == Some(State::Silent)
                || i.state == Some(State::Done)
                || i.state == Some(State::Error)
            {
                i.state = Some(State::Idle);
            }
            i
        })
        .collect();
    let g = Graph::build(calm).expect("graph");
    let mut p = Portal::new(
        Entries::build(&g.view(ProfileFilter::only(Profile::Personal))),
        FAKE_NOW,
    );
    assert!(!p.can_cycle());
    p.start_attention();
    assert_eq!(p.flash(), Some("nothing needs you"));
    assert_eq!(p.input(), InputMode::Normal);
}

#[test]
fn the_header_counts_what_needs_you_and_the_cycle_walks_more() {
    let mut p = sample();
    let all = p.need_you();
    // The header: waiting on you or in error. The cycle: those, then what wants
    // a look (done and not seen).
    let waiting = p
        .attention_rows()
        .iter()
        .filter(|e| matches!(e.state, Some(State::Blocked | State::Error)))
        .count();
    assert_eq!(all, waiting);
    assert_eq!(all, NEED_YOU, "the sample's header count, said out loud");
    assert!(all < p.attention_rows().len());
    assert_eq!(
        p.attention_rows().len(),
        WALK_LEN,
        "the sample's rows the cycle walks"
    );
    // Blocked and done-unseen, each at least once, and nothing else: a silent agent
    // is on no walk.
    let states: std::collections::HashSet<_> =
        p.attention_rows().iter().filter_map(|e| e.state).collect();
    assert!(states.contains(&State::Done) && states.contains(&State::Blocked));
    assert!(
        states
            .iter()
            .all(|s| matches!(s, State::Blocked | State::Error | State::Done))
    );
    let mut seen = std::collections::HashSet::new();
    for _ in 0..all {
        press(&mut p, "]a");
        seen.insert(here(&p).0);
    }
    assert_eq!(seen.len(), all);
}

/// A fresh read that says the agent still asks what its row says.
fn still_asking(p: &mut Portal) {
    let rows: std::collections::HashMap<_, _> = p
        .entries
        .rows
        .iter()
        .filter_map(|e| Some((e.agent.clone()?, (e.message.clone(), e.agent_since))))
        .collect();
    let read = move |a: &ItemId| -> crate::card::Read {
        Ok(rows.get(a).map(|(m, s)| Blocked {
            message: m.clone(),
            since: *s,
        }))
    };
    let owned = std::mem::replace(p, Portal::new(Entries::default(), FAKE_NOW));
    *p = owned.with_blocked_on(Arc::new(read).as_ref().clone());
}

#[test]
fn an_answer_moves_to_the_next_row_and_the_answered_one_drops_out() {
    let mut p = sample();
    still_asking(&mut p);
    // The first blocked row that takes a numbered answer.
    let mut tried = Vec::new();
    loop {
        press(&mut p, "]a");
        let name = here(&p).0;
        if tried.contains(&name) {
            panic!("no card takes a digit: {tried:?}");
        }
        tried.push(name);
        for _ in 0..300 {
            p.preview_tick();
            if p.card_shown().is_some_and(|c| c.has_choices()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if p.card_shown().is_some_and(|c| c.has_choices()) {
            break;
        }
    }
    let (answered, _) = here(&p);
    let total = p.attention_rows().len();
    let before = p.need_you();
    std::thread::sleep(REPEAT + Duration::from_millis(30));
    press(&mut p, "1");
    let mut req = None;
    for _ in 0..400 {
        if let Some(r) = p.checked() {
            req = Some(r);
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let req = req.expect("the fresh read let it through");
    assert!(matches!(req, Request::Answer { .. }));
    p.finish(&req, Ok("sent".to_owned()));
    assert_ne!(here(&p).0, answered, "on to the next row");
    assert_eq!(p.need_you(), before - 1, "the header drops it at once");
    assert!(
        p.visible()
            .any(|e| e.name == answered && e.word() == Some("sent")),
        "the row says sent"
    );
    let said = p.flash().expect("flash").to_owned();
    assert!(said.starts_with("sent · "), "{said}");
    assert!(
        said.contains(" need you · ") || said.contains(" to look at · "),
        "{said}"
    );
    // The answered row is out of the walk: a whole round never lands on it again.
    for _ in 0..total {
        press(&mut p, "]a");
        assert_ne!(here(&p).0, answered);
    }
    let _ = Outcome::Continue;
}
