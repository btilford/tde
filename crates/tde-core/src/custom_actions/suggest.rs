//! Suggestions: an action whose `on` names an event that just happened in a pane
//! it applies to, offered on one key (`!` in the nav, `prefix a !` elsewhere).
//!
//! What happened comes from the hook event log (decision 25): an agent's finished
//! turn is `agent.done`, and `tde hook tde <event>` writes the others. Per pane
//! (a log key, [`Happened::key`]) only the newest event counts, and it is retired
//! when the pane moves on (the agent works again, blocks, or its session starts or
//! ends) or after [`TTL`]. The same event again with no move between is the first
//! one, so a hook and Rex reporting one turn suggest it once.
//!
//! An action is suggested only where it would run: its `when` holds and every
//! variable it names has a value ([`ActionDef::check`]). One acted on or dismissed
//! is in `seen` and stays gone. Nothing here reads a file or a clock: the surfaces
//! pass the log, the seen ids and the time.

use std::collections::{BTreeMap, BTreeSet};

use super::{ActionDef, Context, Event};

/// How long a suggestion stands after its event, in seconds.
pub const TTL: i64 = 30 * 60;

/// How old an event an `auto` action still opens on, in seconds: older than this
/// and no surface was running when it happened, so it is only suggested.
pub const AUTO_WITHIN: i64 = 120;

/// What one log line means here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Happening {
    /// One of the events an action can be `on`.
    Event(Event),
    /// The pane moved on: a turn started, a block, a session started or ended. It
    /// retires the pane's event.
    Moved,
}

/// One log line, as suggestions read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Happened {
    /// The log's key for it: the pane (`tmux:%3`), else the agent's session.
    pub key: String,
    /// When, in seconds since the Unix epoch.
    pub at: i64,
    /// What it means.
    pub what: Happening,
    /// The directory it was reported in, when it was.
    pub cwd: Option<String>,
}

/// The row a happening is on, as a surface finds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// The row's item id: what `tde run --target` takes.
    pub target: String,
    /// The row's name, as the surfaces show it.
    pub shown: String,
    /// What the row says of itself, git read when an action needs it.
    pub cx: Context,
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
    /// The row it runs on: an item id.
    pub target: String,
    /// The row's name.
    pub shown: String,
    /// The action opens on its own (`auto: true`).
    pub auto: bool,
}

impl Suggestion {
    /// The id it is remembered by once acted on or dismissed, and an `auto` open
    /// claimed by: the action, the event, the key and the time.
    pub fn id(&self) -> String {
        format!(
            "{}|{}|{}|{}",
            self.action,
            self.event.name(),
            self.key,
            self.at
        )
    }

    /// How a status line writes it, after its key: `review · agent.done · api`.
    pub fn line(&self) -> String {
        format!("{} · {} · {}", self.action, self.event.name(), self.shown)
    }
}

/// Each key's live event, newest first: the last event under the key with no move
/// after it, no older than [`TTL`] at `now`. A repeat of the same event with no move
/// between keeps the first one's time.
pub fn live(happened: &[Happened], now: i64) -> Vec<&Happened> {
    let mut sorted: Vec<&Happened> = happened.iter().collect();
    sorted.sort_by_key(|h| h.at);
    let mut by_key: BTreeMap<&str, &Happened> = BTreeMap::new();
    for h in sorted {
        match &h.what {
            Happening::Moved => {
                by_key.remove(h.key.as_str());
            }
            Happening::Event(e) => {
                let repeat = by_key
                    .get(h.key.as_str())
                    .is_some_and(|c| c.what == Happening::Event(*e));
                if !repeat {
                    by_key.insert(&h.key, h);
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
    seen: &BTreeSet<String>,
    now: i64,
    mut resolve: impl FnMut(&Happened) -> Option<Resolved>,
) -> Vec<Suggestion> {
    let mut out = Vec::new();
    if actions.iter().all(|a| a.on.is_empty()) {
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
                auto: a.auto,
            };
            if !seen.contains(&s.id()) {
                out.push(s);
            }
        }
    }
    out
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
        }
    }

    fn done(key: &str, at: i64) -> Happened {
        ev(key, at, Happening::Event(Event::AgentDone))
    }

    /// Every key is a row named after it, an agent that is done, in a directory.
    fn rows(h: &Happened) -> Option<Resolved> {
        Some(Resolved {
            target: format!("pane:host-a:{}", h.key),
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
    fn the_newest_event_per_pane_is_suggested_newest_first() {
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
        assert_eq!(seen, [("review", "tmux:%2"), ("ci", "tmux:%1")]);
        assert!(got[1].auto);
        assert_eq!(got[0].line(), "review · agent.done · tmux:%2");
    }

    #[test]
    fn a_pane_that_moves_on_retires_its_event_and_a_repeat_keeps_the_first() {
        let a = actions(REVIEW);
        let superseded = [done("tmux:%1", 100), ev("tmux:%1", 120, Happening::Moved)];
        assert!(suggest(&superseded, &a, &BTreeSet::new(), 200, rows).is_empty());
        let repeated = [done("tmux:%1", 100), done("tmux:%1", 101)];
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
        let seen: BTreeSet<String> = [all[0].id()].into();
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
    fn event_names_round_trip() {
        for e in Event::ALL {
            assert_eq!(Event::from_name(e.name()), Some(e));
        }
        assert_eq!(Event::from_name("agent.finished"), None);
    }
}
