//! Suggestions: an action whose `on` names an event that just happened in a pane
//! it applies to, offered on one key (`!` in the nav, `prefix a !` elsewhere).
//!
//! What happened comes from the hook event log (decision 25): an agent's finished
//! turn is `agent.done`, and `tde hook tde <event>` writes the others. Per pane
//! (a log key, [`Happened::key`]) and event, only the newest occurrence counts: a
//! `mr.opened` stands beside a later `agent.done` in the same pane, and a second
//! `pipeline.failed` replaces the first, as a new suggestion. A pane's `agent.done` is
//! retired when its agent works again or blocks; all of its events when its
//! session starts or ends; any event after [`TTL`]. The same event again within [`SAME_WITHIN`] is
//! one occurrence reported twice (a hook and Rex reporting one turn), and keeps the
//! first one's time.
//!
//! Only an event a hook reported ([`Happened::trusted`]) opens an `auto` action. One
//! read from a terminal's output (Rex's program status) can be forged by whatever
//! prints there, so it is only suggested.
//!
//! An action is suggested only where it would run: its `when` holds and every
//! variable it names has a value ([`ActionDef::check`]). One acted on or dismissed
//! is in `seen` and stays gone. Nothing here reads a file or a clock: the surfaces
//! pass the log, the seen ids and the time.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use super::{ActionDef, Context, Event, suggests};
use crate::ItemId;

/// How long a suggestion stands after its event, in seconds.
pub const TTL: i64 = 30 * 60;

/// How old an event an `auto` action still opens on, in seconds: older than this
/// and no surface was running when it happened, so it is only suggested.
pub const AUTO_WITHIN: i64 = 120;

/// How often one `auto` action opens on one row at most, in seconds: an event
/// repeated sooner is only suggested.
pub const AUTO_EVERY: i64 = 5 * 60;

/// Within how many seconds the same event in the same pane is one occurrence
/// reported twice, not a new one.
pub const SAME_WITHIN: i64 = 10;

/// What one log line means here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Happening {
    /// One of the events an action can be `on`.
    Event(Event),
    /// The pane's session started or ended. It retires all the pane's events.
    Moved,
    /// The pane's agent started a turn or blocked. It retires the pane's
    /// `agent.done` only: a notice (`pipeline.failed`, `mr.opened`) stands.
    Turned,
}

/// One log line, as suggestions read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Happened {
    /// The log's key for it: the pane (`tmux:%3`), else the agent's session, else
    /// the directory a pane-less notice was written in.
    pub key: String,
    /// When, in seconds since the Unix epoch.
    pub at: i64,
    /// What it means.
    pub what: Happening,
    /// The directory it was reported in, when it was.
    pub cwd: Option<String>,
    /// A hook reported it (an agent's hooks, `tde hook tde`), not a terminal's
    /// output: only such an event opens an `auto` action.
    pub trusted: bool,
}

/// The row a happening is on, as a surface finds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// The row's item id: what `tde run --target` takes.
    pub target: ItemId,
    /// The row's name, as the surfaces show it.
    pub shown: String,
    /// What the row says of itself, git read when an action needs it.
    pub cx: Context,
}

/// What a suggestion is remembered by once acted on or dismissed, and an `auto`
/// open claimed by: the action, the event, the key and the time. Each occurrence
/// of an event has its own.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SuggestionId(String);

impl SuggestionId {
    /// The id as written: `review|agent.done|tmux:%3|1700000000`.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<String> for SuggestionId {
    fn from(id: String) -> Self {
        Self(id)
    }
}

impl fmt::Display for SuggestionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One action offered for one event on one row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    /// The action's name.
    pub action: String,
    /// The event.
    pub event: Event,
    /// When it happened.
    pub at: i64,
    /// The log key it happened under.
    pub key: String,
    /// The row it runs on.
    pub target: ItemId,
    /// The row's name.
    pub shown: String,
    /// The action opens on its own: it is `auto: true` and a hook reported the
    /// event ([`Happened::trusted`]).
    pub auto: bool,
}

impl Suggestion {
    /// The id it is remembered by ([`SuggestionId`]).
    pub fn id(&self) -> SuggestionId {
        SuggestionId(format!(
            "{}|{}|{}|{}",
            self.action,
            self.event.name(),
            self.key,
            self.at
        ))
    }

    /// What an `auto` open is limited by ([`AUTO_EVERY`]): the action and its row.
    pub fn auto_key(&self) -> String {
        format!("{}|{}", self.action, self.target.as_str())
    }
}

/// The live events, newest first: per key and event the last occurrence, unless
/// the key moved after it, no older than [`TTL`] at `now`. A repeat within
/// [`SAME_WITHIN`] of the occurrence it follows keeps that one's time.
pub fn live(happened: &[Happened], now: i64) -> Vec<&Happened> {
    let mut sorted: Vec<&Happened> = happened.iter().collect();
    sorted.sort_by_key(|h| h.at);
    let mut by_key: BTreeMap<(&str, Event), &Happened> = BTreeMap::new();
    for h in sorted {
        match h.what {
            Happening::Moved => by_key.retain(|(k, _), _| *k != h.key),
            Happening::Turned => {
                by_key.retain(|(k, e), _| *k != h.key || *e != Event::AgentDone);
            }
            Happening::Event(e) => {
                let slot = (h.key.as_str(), e);
                let twice = by_key
                    .get(&slot)
                    .is_some_and(|first| h.at - first.at <= SAME_WITHIN);
                if !twice {
                    by_key.insert(slot, h);
                }
            }
        }
    }
    let mut out: Vec<&Happened> = by_key
        .into_values()
        .filter(|h| h.at <= now && now - h.at <= TTL)
        .collect();
    out.sort_by_key(|h| std::cmp::Reverse(h.at));
    out
}

/// The suggestions for `happened`, newest first and, for one event, in config
/// order. `resolve` finds the row a happening is on (`None`: it is on no row this
/// surface knows, and nothing is suggested); it is asked only for events some
/// action is `on`. An action whose `when` does not hold there, or that names a
/// variable with no value, is not suggested. Ids in `seen` stay gone.
pub fn suggest(
    happened: &[Happened],
    actions: &[ActionDef],
    seen: &BTreeSet<SuggestionId>,
    now: i64,
    mut resolve: impl FnMut(&Happened) -> Option<Resolved>,
) -> Vec<Suggestion> {
    let mut out = Vec::new();
    if !suggests(actions) {
        return out;
    }
    for h in live(happened, now) {
        let Happening::Event(event) = h.what else {
            continue;
        };
        let on: Vec<&ActionDef> = actions.iter().filter(|a| a.on.contains(&event)).collect();
        if on.is_empty() {
            continue;
        }
        let Some(row) = resolve(h) else {
            continue;
        };
        let trusted = trusted(happened, h);
        for a in on {
            if a.check(&row.cx).is_err() {
                continue;
            }
            let s = Suggestion {
                action: a.name.clone(),
                event,
                at: h.at,
                key: h.key.clone(),
                target: row.target.clone(),
                shown: row.shown.clone(),
                auto: a.auto && trusted,
            };
            if !seen.contains(&s.id()) {
                out.push(s);
            }
        }
    }
    out
}

/// Whether a hook reported `h`: it, or the same event in the same pane within
/// [`SAME_WITHIN`] after it, which [`live`] folds into it.
fn trusted(happened: &[Happened], h: &Happened) -> bool {
    h.trusted
        || happened.iter().any(|o| {
            o.trusted
                && o.key == h.key
                && o.what == h.what
                && (0..=SAME_WITHIN).contains(&(o.at - h.at))
        })
}

/// Whether an `auto` suggestion is still new enough at `now` to open on its own
/// ([`AUTO_WITHIN`]).
pub fn opens_now(s: &Suggestion, now: i64) -> bool {
    s.auto && now - s.at <= AUTO_WITHIN
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custom_actions::Context;
    use crate::{EntityKind, State};

    fn actions(yaml: &str) -> Vec<ActionDef> {
        serde_saphyr::from_str(yaml).expect("actions")
    }

    fn ev(key: &str, at: i64, what: Happening) -> Happened {
        Happened {
            key: key.to_owned(),
            at,
            what,
            cwd: None,
            trusted: true,
        }
    }

    fn done(key: &str, at: i64) -> Happened {
        ev(key, at, Happening::Event(Event::AgentDone))
    }

    /// Every key is a row named after it, an agent that is done, in a directory.
    fn rows(h: &Happened) -> Option<Resolved> {
        Some(Resolved {
            target: ItemId::new(format!("pane:host-a:{}", h.key)),
            shown: h.key.clone(),
            cx: Context {
                kind: Some(EntityKind::Agent),
                state: Some(State::Done),
                dir: Some("/path/to/api".to_owned()),
                ..Context::default()
            },
        })
    }

    const REVIEW: &str = "
- name: review
  run: tuicr
  on: [agent.done]
- name: ci
  run: gh run view
  on: [pipeline.failed]
  auto: true
";

    #[test]
    fn each_panes_events_are_suggested_newest_first() {
        let a = actions(REVIEW);
        let happened = [
            done("tmux:%1", 100),
            done("tmux:%2", 200),
            ev("tmux:%1", 150, Happening::Event(Event::PipelineFailed)),
        ];
        let got = suggest(&happened, &a, &BTreeSet::new(), 300, rows);
        let seen: Vec<(&str, &str)> = got
            .iter()
            .map(|s| (s.action.as_str(), s.key.as_str()))
            .collect();
        assert_eq!(
            seen,
            [
                ("review", "tmux:%2"),
                ("ci", "tmux:%1"),
                ("review", "tmux:%1")
            ]
        );
        assert!(got[1].auto);
    }

    #[test]
    fn a_pane_that_moves_on_retires_its_events_and_a_double_report_keeps_the_first() {
        let a = actions(REVIEW);
        let superseded = [
            done("tmux:%1", 100),
            ev("tmux:%1", 110, Happening::Event(Event::PipelineFailed)),
            ev("tmux:%1", 120, Happening::Moved),
        ];
        assert!(suggest(&superseded, &a, &BTreeSet::new(), 200, rows).is_empty());
        let repeated = [done("tmux:%1", 100), done("tmux:%1", 100 + SAME_WITHIN)];
        let got = suggest(&repeated, &a, &BTreeSet::new(), 200, rows);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].at, 100, "a hook and Rex reporting one turn");
        let again = [
            done("tmux:%1", 100),
            ev("tmux:%1", 110, Happening::Moved),
            done("tmux:%1", 130),
        ];
        assert_eq!(suggest(&again, &a, &BTreeSet::new(), 200, rows)[0].at, 130);
    }

    #[test]
    fn a_new_occurrence_replaces_the_last_as_a_new_suggestion() {
        let a = actions(REVIEW);
        let failed = |at| {
            ev(
                "dir:/path/to/api",
                at,
                Happening::Event(Event::PipelineFailed),
            )
        };
        let first = suggest(&[failed(100)], &a, &BTreeSet::new(), 400, rows);
        let seen: BTreeSet<SuggestionId> = [first[0].id()].into();
        let again = [failed(100), failed(300)];
        let got = suggest(&again, &a, &seen, 400, rows);
        assert_eq!(got.len(), 1, "one per pane and event");
        assert_eq!(
            got[0].at, 300,
            "the newest, offered again though the first was seen"
        );
        assert_ne!(got[0].id(), first[0].id());
    }

    #[test]
    fn events_of_different_kinds_in_one_pane_stand_side_by_side() {
        let a = actions(
            "
- name: review
  run: tuicr
  on: [agent.done]
- name: mr
  run: glab mr view
  on: [mr.opened]
",
        );
        let h = [
            ev("tmux:%1", 100, Happening::Event(Event::MrOpened)),
            done("tmux:%1", 200),
        ];
        let got = suggest(&h, &a, &BTreeSet::new(), 300, rows);
        let names: Vec<&str> = got.iter().map(|s| s.action.as_str()).collect();
        assert_eq!(
            names,
            ["review", "mr"],
            "the newest first, neither clobbered"
        );
    }

    #[test]
    fn an_event_older_than_the_ttl_is_not_suggested() {
        let a = actions(REVIEW);
        let h = [done("tmux:%1", 1000)];
        assert_eq!(suggest(&h, &a, &BTreeSet::new(), 1000 + TTL, rows).len(), 1);
        assert!(suggest(&h, &a, &BTreeSet::new(), 1001 + TTL, rows).is_empty());
    }

    #[test]
    fn an_action_whose_when_fails_or_that_misses_a_variable_is_hidden() {
        let a = actions(
            "
- name: sessions-only
  run: tuicr
  on: [agent.done]
  when: {kind: [session]}
- name: needs-file
  run: nvim {file}
  on: [agent.done]
- name: review
  run: tuicr
  on: [agent.done]
",
        );
        let got = suggest(&[done("tmux:%1", 100)], &a, &BTreeSet::new(), 200, rows);
        let names: Vec<&str> = got.iter().map(|s| s.action.as_str()).collect();
        assert_eq!(names, ["review"], "never run with an empty {{file}}");
    }

    #[test]
    fn a_dismissed_suggestion_stays_dismissed_and_others_stand() {
        let a = actions(REVIEW);
        let h = [done("tmux:%1", 100), done("tmux:%2", 110)];
        let all = suggest(&h, &a, &BTreeSet::new(), 200, rows);
        let seen: BTreeSet<SuggestionId> = [all[0].id()].into();
        let left = suggest(&h, &a, &seen, 300, rows);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].key, "tmux:%1");
    }

    #[test]
    fn nothing_is_resolved_without_an_action_on_the_event() {
        let a = actions("- name: review\n  run: tuicr\n  on: [mr.opened]\n");
        let mut asked = 0;
        let got = suggest(&[done("tmux:%1", 100)], &a, &BTreeSet::new(), 200, |h| {
            asked += 1;
            rows(h)
        });
        assert!(got.is_empty());
        assert_eq!(asked, 0);
    }

    #[test]
    fn an_auto_action_opens_only_while_its_event_is_new() {
        let a = actions(REVIEW);
        let h = [ev("tmux:%1", 100, Happening::Event(Event::PipelineFailed))];
        let s = &suggest(&h, &a, &BTreeSet::new(), 100 + AUTO_WITHIN, rows)[0];
        assert!(opens_now(s, 100 + AUTO_WITHIN));
        assert!(!opens_now(s, 101 + AUTO_WITHIN));
    }

    #[test]
    fn an_event_read_from_terminal_output_is_suggested_but_never_opens_auto() {
        let a = actions(REVIEW);
        let forged = Happened {
            trusted: false,
            ..ev("rex:b1", 100, Happening::Event(Event::PipelineFailed))
        };
        let got = suggest(
            std::slice::from_ref(&forged),
            &a,
            &BTreeSet::new(),
            100,
            rows,
        );
        assert_eq!(got.len(), 1, "still suggested");
        assert!(!got[0].auto);
        assert!(!opens_now(&got[0], 100));
        let hook = ev("rex:b1", 100, Happening::Event(Event::PipelineFailed));
        let got = suggest(&[hook], &a, &BTreeSet::new(), 100, rows);
        assert!(got[0].auto, "a hook's event opens it");
        assert!(opens_now(&got[0], 100));
        // Rex first, the hook a moment later: one occurrence, which a hook reported.
        let both = [
            forged.clone(),
            ev("rex:b1", 105, Happening::Event(Event::PipelineFailed)),
        ];
        let got = suggest(&both, &a, &BTreeSet::new(), 110, rows);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].at, 100);
        assert!(got[0].auto);
        // A hook's event long after is not this occurrence's.
        let later = [
            forged,
            ev("tmux:%1", 105, Happening::Event(Event::PipelineFailed)),
        ];
        let got = suggest(&later, &a, &BTreeSet::new(), 110, rows);
        let rex = got.iter().find(|s| s.key == "rex:b1").expect("rex");
        assert!(!rex.auto, "another pane's hook vouches for nothing here");
    }

    #[test]
    fn a_turn_retires_agent_done_and_leaves_the_notices() {
        let a = actions(
            "
- name: review
  run: tuicr
  on: [agent.done]
- name: ci
  run: gh run view
  on: [pipeline.failed]
- name: mr
  run: glab mr view
  on: [mr.opened]
",
        );
        let h = [
            ev("tmux:%1", 100, Happening::Event(Event::PipelineFailed)),
            ev("tmux:%1", 110, Happening::Event(Event::MrOpened)),
            done("tmux:%1", 120),
            ev("tmux:%1", 130, Happening::Turned),
        ];
        let got = suggest(&h, &a, &BTreeSet::new(), 200, rows);
        let names: Vec<&str> = got.iter().map(|s| s.action.as_str()).collect();
        assert_eq!(
            names,
            ["mr", "ci"],
            "the agent working again retires only its done"
        );
    }

    #[test]
    fn event_names_round_trip() {
        for &e in Event::ALL {
            assert_eq!(Event::from_name(e.name()), Some(e));
            let yaml = serde_saphyr::to_string(&e).expect("serialize");
            assert_eq!(
                yaml.trim(),
                e.name(),
                "one name for config, log and messages"
            );
        }
        assert_eq!(Event::from_name("agent.finished"), None);
    }
}
