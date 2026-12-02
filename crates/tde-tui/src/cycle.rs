//! The attention cycle (story tde-attention-cycle, P10): `]a` and `[a` step through
//! everything that needs you, like vim's quickfix list.
//!
//! The list itself is each surface's own (the nav's agents, the portal's session
//! rows), ordered by urgency ([`Attention`]: blocked, error, stalled, done-unseen),
//! then by host, name and id. Never by age, so a row does not move because a clock
//! ticked. [`Cycle`] is the part they share: it keeps the order it started a walk
//! with, so items do not jump about while you cycle and an answered one drops out
//! with the walk carrying on from where it was.

use tde_core::ItemId;

/// Which way a step goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    /// `]a`: the next one.
    Next,
    /// `[a`: the one before.
    Prev,
}

/// Where a step landed: the item, and its place in the walk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Landed {
    /// The item.
    pub id: ItemId,
    /// Its place in the walk, from 1. The walk keeps the order it started with,
    /// so this is not the number the status line says ([`Landed::said`] counts
    /// within the item's group).
    pub place: usize,
    /// How long the walk is.
    pub of: usize,
    /// The step went past the last item (or before the first) and came round.
    pub wrapped: bool,
}

impl Landed {
    /// What the status line says of it, `name` being its row's. `need` and `look`
    /// are what needs you and what wants a look now, each in the surface's order:
    /// the item is labelled and counted by the group it is in now, not by its
    /// place in the walk, which keeps the order it started with (an agent that
    /// blocks partway round is at the end of the walk, and still needs you). So
    /// every number matches one the user sees beside it: `2 of 3 need you · web`,
    /// `1 of 2 to look at · cli`.
    pub fn said(&self, need: &[ItemId], look: &[ItemId], name: &str) -> String {
        let wrapped = if self.wrapped { "wrapped to " } else { "" };
        let at = |ids: &[ItemId]| ids.iter().position(|id| *id == self.id);
        if let Some(i) = at(need) {
            format!("{wrapped}{} of {} need you · {name}", i + 1, need.len())
        } else {
            let i = at(look);
            debug_assert!(i.is_some(), "the walk lands only on what is in a group");
            let i = i.unwrap_or(0);
            format!("{wrapped}{} of {} to look at · {name}", i + 1, look.len())
        }
    }
}

/// A walk through the items that need you.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cycle {
    /// The order the walk started with, less what has dropped out, plus what has
    /// arrived since at the end.
    ids: Vec<ItemId>,
}

impl Cycle {
    /// Whether a walk is going: a step has been taken and not reset.
    pub const fn active(&self) -> bool {
        !self.ids.is_empty()
    }

    /// Where a step from `here` would land, with the walk left as it is: the next stop,
    /// for the footer.
    pub fn peek(&self, now: &[ItemId], here: Option<&ItemId>, dir: Dir) -> Option<Landed> {
        self.clone().step(now, here, dir)
    }

    /// End the walk: the next step starts from the top of the current list.
    pub fn reset(&mut self) {
        self.ids.clear();
    }

    /// Step from `here` (the item the cursor is on, if it is on one) through `now`,
    /// the items that need you at this moment, most urgent first. `None` when none
    /// does, which also ends the walk.
    ///
    /// - From an item the walk knows, it carries on in the walk's own order, even
    ///   when `here` no longer needs you (it was just answered): the step is to the
    ///   neighbour it had, not to the top.
    /// - From anywhere else it starts a new walk on `now`: the first item going
    ///   forward, the last going back, wherever `here` is. `]a` is "take me to the
    ///   most urgent", and the cursor's resting place on a fresh screen is not a
    ///   choice.
    /// - It wraps at both ends.
    pub fn step(&mut self, now: &[ItemId], here: Option<&ItemId>, dir: Dir) -> Option<Landed> {
        let old = std::mem::take(&mut self.ids);
        let known = here.and_then(|h| old.iter().position(|i| i == h));
        let (list, at) = match known {
            Some(p) => {
                let mut list: Vec<ItemId> =
                    old.iter().filter(|i| now.contains(i)).cloned().collect();
                let before = old[..p].iter().filter(|i| now.contains(i)).count();
                let alive = now.contains(&old[p]);
                for n in now {
                    if !list.contains(n) {
                        list.push(n.clone());
                    }
                }
                // The item's own place when it still counts, else the gap it left.
                let at = match (dir, alive) {
                    (Dir::Next, true) => Some(before + 1),
                    (Dir::Next, false) => Some(before),
                    (Dir::Prev, _) => before.checked_sub(1),
                };
                (list, at)
            }
            None => (now.to_vec(), None),
        };
        if list.is_empty() {
            return None;
        }
        let len = list.len();
        // A new walk starts at an end: that is not a wrap. Going past one in a walk
        // that was under way is.
        let started = known.is_some();
        let (at, wrapped) = match (at, dir) {
            (Some(a), _) if a < len => (a, false),
            // Past either end, or a step back from the first: wrap.
            (_, Dir::Next) => (0, started),
            (_, Dir::Prev) => (len - 1, started),
        };
        let id = list[at].clone();
        self.ids = list;
        Some(Landed {
            id,
            place: at + 1,
            of: len,
            wrapped,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(names: &[&str]) -> Vec<ItemId> {
        names
            .iter()
            .map(|n| ItemId::new(format!("agent:h:{n}")))
            .collect()
    }

    fn id(n: &str) -> ItemId {
        ItemId::new(format!("agent:h:{n}"))
    }

    #[test]
    fn an_agent_that_blocks_mid_walk_is_said_to_need_you_though_it_walks_last() {
        // b and s need you, w wants a look. The walk starts.
        let mut c = Cycle::default();
        let first = ids(&["b", "s", "w"]);
        let a = c.step(&first, None, Dir::Next).expect("b");
        assert_eq!(
            a.said(&ids(&["b", "s"]), &ids(&["w"]), "b"),
            "1 of 2 need you · b"
        );
        // n blocks: the surface sorts it with what needs you, the walk appends it.
        let now = ids(&["b", "n", "s", "w"]);
        let need = ids(&["b", "n", "s"]);
        let look = ids(&["w"]);
        let s = c.step(&now, Some(&a.id), Dir::Next).expect("s");
        assert_eq!(s.said(&need, &look, "s"), "3 of 3 need you · s");
        let w = c.step(&now, Some(&s.id), Dir::Next).expect("w");
        assert_eq!(w.said(&need, &look, "w"), "1 of 1 to look at · w");
        let n = c.step(&now, Some(&w.id), Dir::Next).expect("n");
        assert_eq!(n.id, id("n"), "the walk keeps its order: n is last");
        assert_eq!(n.said(&need, &look, "n"), "2 of 3 need you · n");
    }

    #[test]
    fn an_agent_that_stalls_mid_walk_is_said_to_want_a_look() {
        let mut c = Cycle::default();
        let now = ids(&["b", "s", "w"]);
        let b = c.step(&now, None, Dir::Next).expect("b");
        // s stops waiting on you and goes quiet: it moves to the look group.
        let need = ids(&["b"]);
        let look = ids(&["s", "w"]);
        let s = c.step(&now, Some(&b.id), Dir::Next).expect("s");
        assert_eq!(s.id, id("s"));
        assert_eq!(s.said(&need, &look, "s"), "1 of 2 to look at · s");
        let w = c.step(&now, Some(&s.id), Dir::Next).expect("w");
        assert_eq!(w.said(&need, &look, "w"), "2 of 2 to look at · w");
        let again = c.step(&now, Some(&w.id), Dir::Next).expect("b");
        assert_eq!(
            again.said(&need, &look, "b"),
            "wrapped to 1 of 1 need you · b"
        );
    }

    #[test]
    fn a_new_walk_starts_at_the_top_going_forward_and_the_bottom_going_back() {
        let now = ids(&["a", "b", "c"]);
        let mut c = Cycle::default();
        assert_eq!(c.step(&now, None, Dir::Next).map(|l| l.id), Some(id("a")));
        let mut c = Cycle::default();
        assert_eq!(c.step(&now, None, Dir::Prev).map(|l| l.id), Some(id("c")));
    }

    #[test]
    fn a_step_says_when_it_wrapped_and_peek_leaves_the_walk_alone() {
        let now = ids(&["a", "b"]);
        let mut c = Cycle::default();
        let a = c.step(&now, None, Dir::Next).expect("a");
        assert!(!a.wrapped, "starting a walk is not a wrap");
        let peeked = c.peek(&now, Some(&a.id), Dir::Next).expect("b");
        assert_eq!(peeked.id, id("b"));
        let b = c.step(&now, Some(&a.id), Dir::Next).expect("b");
        assert_eq!(b.id, peeked.id);
        let round = c.step(&now, Some(&b.id), Dir::Next).expect("a again");
        assert!(round.wrapped && round.place == 1);
        let back = c.step(&now, Some(&round.id), Dir::Prev).expect("b again");
        assert!(
            back.wrapped && back.place == 2,
            "back over the first wraps too"
        );
    }

    #[test]
    fn it_steps_in_order_and_wraps() {
        let now = ids(&["a", "b", "c"]);
        let mut c = Cycle::default();
        let mut at = None;
        let mut seen = Vec::new();
        for _ in 0..4 {
            let l = c.step(&now, at.as_ref(), Dir::Next).expect("lands");
            seen.push((l.id.clone(), l.place, l.of));
            at = Some(l.id);
        }
        assert_eq!(
            seen,
            [
                (id("a"), 1, 3),
                (id("b"), 2, 3),
                (id("c"), 3, 3),
                (id("a"), 1, 3)
            ]
        );
        let l = c.step(&now, Some(&id("a")), Dir::Prev).expect("lands");
        assert_eq!(l.id, id("c"), "back from the first wraps to the last");
    }

    #[test]
    fn the_order_holds_while_the_list_reorders() {
        let mut c = Cycle::default();
        let a = c.step(&ids(&["a", "b", "c"]), None, Dir::Next).expect("a");
        // `c` became more urgent than `b`: the walk keeps the order it began with.
        let b = c
            .step(&ids(&["a", "c", "b"]), Some(&a.id), Dir::Next)
            .expect("b");
        assert_eq!(b.id, id("b"));
    }

    #[test]
    fn an_answered_item_drops_out_and_the_walk_goes_to_its_neighbour() {
        let mut c = Cycle::default();
        c.step(&ids(&["a", "b", "c"]), None, Dir::Next).expect("a");
        let b = c
            .step(&ids(&["a", "b", "c"]), Some(&id("a")), Dir::Next)
            .expect("b");
        // `b` was answered: it no longer needs you, and the next is `c`, not `a`.
        let next = c
            .step(&ids(&["a", "c"]), Some(&b.id), Dir::Next)
            .expect("c");
        assert_eq!((next.id, next.place, next.of), (id("c"), 2, 2));
        // And the same going back from a gap.
        let mut c = Cycle::default();
        c.step(&ids(&["a", "b", "c"]), None, Dir::Next);
        c.step(&ids(&["a", "b", "c"]), Some(&id("a")), Dir::Next);
        let back = c
            .step(&ids(&["a", "c"]), Some(&id("b")), Dir::Prev)
            .expect("a");
        assert_eq!(back.id, id("a"));
    }

    #[test]
    fn the_last_answered_item_wraps_to_the_first() {
        let mut c = Cycle::default();
        c.step(&ids(&["a", "b"]), None, Dir::Next);
        let b = c
            .step(&ids(&["a", "b"]), Some(&id("a")), Dir::Next)
            .expect("b");
        let next = c.step(&ids(&["a"]), Some(&b.id), Dir::Next).expect("a");
        assert_eq!(next.id, id("a"));
    }

    #[test]
    fn something_that_arrives_mid_walk_goes_to_the_end() {
        let mut c = Cycle::default();
        c.step(&ids(&["a", "b"]), None, Dir::Next);
        let l = c
            .step(&ids(&["new", "a", "b"]), Some(&id("a")), Dir::Next)
            .expect("b");
        assert_eq!((l.id, l.of), (id("b"), 3));
        let l = c
            .step(&ids(&["new", "a", "b"]), Some(&id("b")), Dir::Next)
            .expect("new");
        assert_eq!(l.id, id("new"), "after the ones the walk had");
    }

    #[test]
    fn from_a_row_off_the_walk_it_starts_over_at_the_top_or_the_bottom() {
        let now = ids(&["a", "b", "c"]);
        for here in ["x", "a", "b"] {
            let mut c = Cycle::default();
            assert_eq!(
                c.step(&now, Some(&id(here)), Dir::Next).map(|l| l.id),
                Some(id("a"))
            );
            let mut c = Cycle::default();
            assert_eq!(
                c.step(&now, Some(&id(here)), Dir::Prev).map(|l| l.id),
                Some(id("c"))
            );
        }
    }

    #[test]
    fn nothing_needing_you_ends_the_walk() {
        let mut c = Cycle::default();
        c.step(&ids(&["a"]), None, Dir::Next);
        assert!(c.active());
        assert_eq!(c.step(&[], Some(&id("a")), Dir::Next), None);
        assert!(!c.active());
    }
}
