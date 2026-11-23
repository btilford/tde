//! The one state machine (decision 25): working, blocked (with kind and message),
//! idle, done (not seen), error, and quiet after a timeout.
//!
//! [`Statuses::fold`] replays the log in time order. Each status is keyed as
//! [`Event::key`] says: the pane, or the agent's session where there is no pane.

use std::collections::{BTreeMap, HashSet};

use tde_core::{EntityKind, HostId, ItemId, State};

use crate::event::{Event, Panes, Source};
use crate::signal::{BlockKind, Signal};

/// Where an agent is in the machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    /// A turn is running.
    Working,
    /// Waiting on the user.
    Blocked {
        /// On what.
        kind: BlockKind,
        /// The agent's text.
        message: Option<String>,
    },
    /// Alive, waiting for a prompt.
    Idle,
    /// The last turn finished.
    Done,
    /// The last turn failed.
    Error {
        /// Why.
        message: Option<String>,
    },
    /// The session closed.
    Ended,
}

/// One agent's status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// The agent program.
    pub agent: String,
    /// Its phase.
    pub phase: Phase,
    /// The last event's time, seconds since the Unix epoch.
    pub last: i64,
    /// Whether the user has looked since the last turn ended (decision 26).
    pub viewed: bool,
    /// The agent's session id.
    pub session: Option<String>,
    /// The panes it reported (for Hermes, the pane [`crate::hermes`] mapped it to).
    pub pane: Panes,
    /// Its working directory.
    pub cwd: Option<String>,
    /// Whether `rex events` has reported on this key: then hooks only fill gaps.
    pub from_rex: bool,
}

/// How long a working or idle agent may stay silent before it shows as quiet.
pub const QUIET_AFTER: i64 = 15 * 60;

impl Status {
    fn new(e: &Event) -> Self {
        Self {
            agent: crate::signal::agent_name(&e.agent),
            phase: Phase::Idle,
            last: e.at,
            viewed: false,
            session: None,
            pane: Panes::default(),
            cwd: None,
            from_rex: false,
        }
    }

    /// One transition.
    pub fn apply(&mut self, signal: &Signal, at: i64) {
        self.last = self.last.max(at);
        match signal {
            Signal::SessionStart => {
                if self.phase == Phase::Ended {
                    self.phase = Phase::Idle;
                }
            }
            Signal::Working | Signal::Unblocked { .. } => {
                self.phase = Phase::Working;
                self.viewed = false;
            }
            Signal::Blocked { kind, message } => {
                self.phase = Phase::Blocked {
                    kind: *kind,
                    message: message.clone(),
                };
            }
            Signal::Done => {
                self.phase = Phase::Done;
                self.viewed = false;
            }
            Signal::Failed { message } => {
                self.phase = Phase::Error {
                    message: message.clone(),
                };
                self.viewed = false;
            }
            // An interrupt after a finished turn keeps "done": the result is still
            // unseen.
            Signal::Idle => {
                if matches!(self.phase, Phase::Working | Phase::Blocked { .. }) {
                    self.phase = Phase::Idle;
                }
            }
            Signal::SessionEnd => self.phase = Phase::Ended,
            Signal::Viewed => self.viewed = true,
            // A todo list says the agent is alive, nothing about its phase.
            Signal::Todos { .. } | Signal::Task { .. } => {}
        }
    }

    /// The state to show at `now`. Working and idle agents that have said nothing for
    /// `quiet_after` seconds, and ended sessions, are quiet. Blocked, done and error
    /// stay: they need the user whatever the time.
    pub fn state(&self, now: i64, quiet_after: i64) -> State {
        let stale = now - self.last > quiet_after;
        match &self.phase {
            Phase::Blocked { .. } => State::Blocked,
            Phase::Done => State::Done,
            Phase::Error { .. } => State::Error,
            Phase::Ended => State::Quiet,
            Phase::Working | Phase::Idle if stale => State::Quiet,
            Phase::Working => State::Working,
            Phase::Idle => State::Idle,
        }
    }

    /// The status message: what the agent is blocked on, or why it failed.
    pub fn message(&self) -> Option<String> {
        match &self.phase {
            Phase::Blocked { kind, message } => Some(match message {
                Some(m) => format!("{}: {m}", kind.name()),
                None => kind.name().to_owned(),
            }),
            Phase::Error { message } => message.clone(),
            _ => None,
        }
    }
}

/// Whether a hook signal is one Rex reports itself. Once Rex has spoken for a key,
/// these come from Rex only; hooks keep the rest (blocked, viewed, session bounds).
const fn rex_covers(signal: &Signal) -> bool {
    matches!(
        signal,
        Signal::Working | Signal::Done | Signal::Idle | Signal::Failed { .. }
    )
}

/// Every agent's status, by key.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Statuses {
    by_key: BTreeMap<String, Status>,
}

impl Statuses {
    /// Replay `events` (any order; sorted here by time, stably).
    pub fn fold<'a>(events: impl IntoIterator<Item = &'a Event>) -> Self {
        let mut events: Vec<&Event> = events.into_iter().collect();
        events.sort_by_key(|e| e.at);
        let mut by_key: BTreeMap<String, Status> = BTreeMap::new();
        for e in events {
            // "Viewed" marks an agent that exists; it never starts one, and the tool
            // that sent it (a tmux focus hook, the portal) is not the agent.
            if e.signal == Signal::Viewed {
                if let Some(s) = by_key.get_mut(&e.key()) {
                    s.apply(&e.signal, e.at);
                }
                continue;
            }
            let s = by_key.entry(e.key()).or_insert_with(|| Status::new(e));
            if e.source == Source::Rex {
                s.from_rex = true;
            } else if s.from_rex && rex_covers(&e.signal) {
                continue;
            }
            if e.agent != "rex" {
                s.agent = crate::signal::agent_name(&e.agent);
            }
            if e.session.is_some() {
                s.session.clone_from(&e.session);
            }
            if !e.pane.is_empty() {
                s.pane = e.pane.clone();
            }
            if e.cwd.is_some() {
                s.cwd.clone_from(&e.cwd);
            }
            s.apply(&e.signal, e.at);
        }
        Self { by_key }
    }

    /// The statuses, by key.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Status)> {
        self.by_key.iter().map(|(k, s)| (k.as_str(), s))
    }

    /// Mutable access, for [`crate::hermes::attach_panes`].
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&str, &mut Status)> {
        self.by_key.iter_mut().map(|(k, s)| (k.as_str(), s))
    }

    /// The status under `key`.
    pub fn get(&self, key: &str) -> Option<&Status> {
        self.by_key.get(key)
    }

    /// How many agents.
    pub fn len(&self) -> usize {
        self.by_key.len()
    }

    /// No agent has reported.
    pub fn is_empty(&self) -> bool {
        self.by_key.is_empty()
    }

    /// The agent item id of a status on `host`: keyed on its pane once one is known
    /// (so it matches the mux adapters' agent ids), else on the status key.
    pub fn agent_id(host: &HostId, key: &str, status: &Status) -> ItemId {
        let key = status.pane.key().unwrap_or_else(|| key.to_owned());
        ItemId::on_host(EntityKind::Agent, host, &key)
    }

    /// The status key of an agent item id on `host`, the inverse of
    /// [`Statuses::agent_id`]: `agent:<host>:<key>` gives `<key>`.
    pub fn key_of<'a>(host: &HostId, id: &'a ItemId) -> Option<&'a str> {
        id.as_str()
            .strip_prefix("agent:")?
            .strip_prefix(host.as_str())?
            .strip_prefix(':')
    }

    /// The agent ids whose result the user has seen, for `Portal::with_viewed`.
    pub fn viewed(&self, host: &HostId) -> HashSet<ItemId> {
        self.iter()
            .filter(|(_, s)| s.viewed)
            .map(|(k, s)| Self::agent_id(host, k, s))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(at: i64, signal: Signal) -> Event {
        Event {
            at,
            agent: "claude".into(),
            event: String::new(),
            session: Some("s".into()),
            pane: Panes {
                tmux: Some("%1".into()),
                ..Panes::default()
            },
            cwd: None,
            signal,
            source: Source::Hook,
        }
    }

    fn state_after(signals: &[Signal]) -> State {
        let events: Vec<Event> = signals
            .iter()
            .enumerate()
            .map(|(i, s)| ev(i64::try_from(i).unwrap_or(0), s.clone()))
            .collect();
        let st = Statuses::fold(&events);
        st.get("tmux:%1").expect("status").state(10, QUIET_AFTER)
    }

    fn blocked() -> Signal {
        Signal::Blocked {
            kind: BlockKind::Approval,
            message: Some("Bash".into()),
        }
    }

    #[test]
    fn a_turn_goes_working_blocked_working_done() {
        assert_eq!(state_after(&[Signal::SessionStart]), State::Idle);
        assert_eq!(
            state_after(&[Signal::SessionStart, Signal::Working]),
            State::Working
        );
        assert_eq!(state_after(&[Signal::Working, blocked()]), State::Blocked);
        assert_eq!(
            state_after(&[
                Signal::Working,
                blocked(),
                Signal::Unblocked { denied: true }
            ]),
            State::Working,
            "a timed-out approval leaves blocked"
        );
        assert_eq!(state_after(&[Signal::Working, Signal::Done]), State::Done);
        assert_eq!(
            state_after(&[Signal::Working, Signal::Failed { message: None }]),
            State::Error
        );
    }

    #[test]
    fn an_interrupt_idles_a_running_turn_but_keeps_done() {
        assert_eq!(state_after(&[Signal::Working, Signal::Idle]), State::Idle);
        assert_eq!(
            state_after(&[Signal::Working, Signal::Done, Signal::Idle]),
            State::Done
        );
    }

    #[test]
    fn silence_turns_working_quiet_but_not_blocked_or_done() {
        let st = Statuses::fold(&[ev(0, Signal::Working)]);
        let s = st.get("tmux:%1").expect("status");
        assert_eq!(s.state(QUIET_AFTER, QUIET_AFTER), State::Working);
        assert_eq!(s.state(QUIET_AFTER + 1, QUIET_AFTER), State::Quiet);
        let st = Statuses::fold(&[ev(0, blocked())]);
        let s = st.get("tmux:%1").expect("status");
        assert_eq!(s.state(1_000_000, QUIET_AFTER), State::Blocked);
        assert_eq!(s.message().as_deref(), Some("approval: Bash"));
        assert_eq!(state_after(&[Signal::SessionEnd]), State::Quiet);
    }

    #[test]
    fn viewed_is_reset_by_the_next_turn() {
        let host = HostId::new("host-a");
        let id = ItemId::new("agent:host-a:tmux:%1");
        let st = Statuses::fold(&[ev(0, Signal::Done), ev(1, Signal::Viewed)]);
        assert!(st.viewed(&host).contains(&id));
        let st = Statuses::fold(&[
            ev(0, Signal::Done),
            ev(1, Signal::Viewed),
            ev(2, Signal::Working),
            ev(3, Signal::Done),
        ]);
        assert!(st.viewed(&host).is_empty());
    }

    #[test]
    fn a_viewed_event_marks_but_never_creates_or_renames() {
        let mut v = ev(1, Signal::Viewed);
        v.agent = "tmux".into();
        let st = Statuses::fold(std::slice::from_ref(&v));
        assert!(st.is_empty(), "no agent in that pane");
        let st = Statuses::fold(&[ev(0, Signal::Done), v]);
        let s = st.get("tmux:%1").expect("status");
        assert!(s.viewed);
        assert_eq!(s.agent, "claude");
    }

    #[test]
    fn the_agent_name_does_not_depend_on_which_source_spoke_first() {
        let rex = |at, agent: &str| Event {
            agent: agent.into(),
            source: Source::Rex,
            pane: Panes {
                rex: Some("block:1".into()),
                ..Panes::default()
            },
            ..ev(at, Signal::Working)
        };
        let hook = |at| Event {
            pane: Panes {
                rex: Some("block:1".into()),
                ..Panes::default()
            },
            ..ev(at, blocked())
        };
        for events in [
            [rex(0, "claude-code"), hook(1)],
            [hook(0), rex(1, "claude-code")],
        ] {
            let st = Statuses::fold(&events);
            assert_eq!(st.get("rex:block:1").expect("status").agent, "claude");
        }
    }

    #[test]
    fn agent_ids_map_back_to_keys() {
        let host = HostId::new("host-a");
        let st = Statuses::fold(&[ev(0, Signal::Done)]);
        let s = st.get("tmux:%1").expect("status");
        let id = Statuses::agent_id(&host, "tmux:%1", s);
        assert_eq!(Statuses::key_of(&host, &id), Some("tmux:%1"));
        assert_eq!(Statuses::key_of(&HostId::new("host-b"), &id), None);
        assert_eq!(
            Statuses::key_of(&host, &ItemId::new("session:host-a:x")),
            None
        );
    }

    #[test]
    fn in_rex_hooks_only_fill_the_gaps() {
        let rex = |at, signal| Event {
            agent: "rex".into(),
            source: Source::Rex,
            pane: Panes::default(),
            session: None,
            ..ev(at, signal)
        };
        let hook = |at, signal| {
            let mut e = ev(at, signal);
            e.pane = Panes {
                rex: Some("block:1".into()),
                ..Panes::default()
            };
            e
        };
        let mut r = rex(0, Signal::Working);
        r.pane.rex = Some("block:1".into());
        let mut r2 = rex(3, Signal::Done);
        r2.pane.rex = Some("block:1".into());
        let events = [
            r,
            hook(1, Signal::Done), // Rex covers turn ends: dropped
            hook(2, blocked()),    // a gap Rex has no event for: kept
            r2,
            hook(4, Signal::Viewed), // also a gap
        ];
        let st = Statuses::fold(&events[..3]);
        assert_eq!(
            st.get("rex:block:1").expect("status").state(5, QUIET_AFTER),
            State::Blocked
        );
        let st = Statuses::fold(&events);
        let s = st.get("rex:block:1").expect("status");
        assert_eq!(s.state(5, QUIET_AFTER), State::Done);
        assert!(s.viewed);
        assert_eq!(s.agent, "claude", "the hook names the agent, not Rex");
    }
}
