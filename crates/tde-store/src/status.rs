//! The one state machine (decision 25): working, blocked (with kind and message),
//! idle, done (not seen), error, and quiet or silent after a timeout.
//!
//! This is the one place that decides what needs the user. [`Status::state`] says
//! silent (a working agent that went silent), and [`Status::attention`] and
//! [`Statuses::attention`] turn a status into the lens engine's [`Attention`], with
//! done-unseen. Every surface (nav, portal, context) reads those and never repeats
//! the rule.
//!
//! [`Statuses::fold`] replays the log in time order. Each status is keyed as
//! [`Event::key`] says: the pane, or the agent's session where there is no pane.

use std::collections::{BTreeMap, HashSet};

use tde_core::{Attention, EntityKind, HostId, ItemId, SilentAfter, State};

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
    /// When the phase last changed, seconds since the Unix epoch. Heartbeats (tool
    /// calls, todo updates) never move it; every new block does, even on the same
    /// message. It identifies "this ask", so an answer is only ever to the ask that
    /// was shown, however busy the agent's other tools are.
    pub since: i64,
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
    /// When the agent in this pane started, seconds since the Unix epoch: its first
    /// event, moved by a new session start or a new session id. The nav takes a
    /// conversation for this agent's only when it changed after this.
    pub started: i64,
    /// The shell in this pane, from its hooks' last command start.
    pub shell: Option<String>,
    /// The program that shell last started (`mise` for `mise run build`).
    pub program: Option<String>,
}

/// How long an idle agent, or an ended session, may stay silent before it shows as
/// quiet. A working agent never goes quiet: it goes silent ([`Timeouts`]).
pub const QUIET_AFTER: i64 = 15 * 60;

/// The silences that change what a status shows, in seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    /// An idle agent this silent is quiet.
    pub quiet_after: i64,
    /// A working agent this silent is silent (`status.silent_after`).
    pub silent_after: i64,
}

impl Timeouts {
    /// The defaults with `silent_after` from the config.
    pub const fn with_silent(silent_after: SilentAfter) -> Self {
        Self {
            quiet_after: QUIET_AFTER,
            silent_after: silent_after.secs(),
        }
    }
}

impl Default for Timeouts {
    fn default() -> Self {
        Self::with_silent(SilentAfter::DEFAULT)
    }
}

impl Status {
    fn new(e: &Event) -> Self {
        Self {
            agent: crate::signal::agent_name(&e.agent),
            phase: Phase::Idle,
            last: e.at,
            since: e.at,
            viewed: false,
            session: None,
            pane: Panes::default(),
            cwd: None,
            from_rex: false,
            started: e.at,
            shell: None,
            program: None,
        }
    }

    /// One transition.
    pub fn apply(&mut self, signal: &Signal, at: i64) {
        // Looking at a result is the user's act, not the agent's: it is not output,
        // so it never resets the silent clock.
        if *signal != Signal::Viewed {
            self.last = self.last.max(at);
        }
        match signal {
            // A session opens in a program that has just started (a resume
            // included), so nothing of an earlier run in this pane carries over:
            // not a block, a turn or a finished result of the old process.
            Signal::SessionStart => {
                self.started = at;
                if self.phase != Phase::Idle {
                    self.phase = Phase::Idle;
                    self.since = at;
                    self.viewed = false;
                }
            }
            Signal::Working | Signal::ShellCommand { .. } | Signal::Unblocked { .. } => {
                self.phase = Phase::Working;
                self.viewed = false;
                self.since = at;
            }
            Signal::Blocked { kind, message } => {
                self.since = at;
                self.phase = Phase::Blocked {
                    kind: *kind,
                    message: message.clone(),
                };
            }
            Signal::Done => {
                self.phase = Phase::Done;
                self.viewed = false;
                self.since = at;
            }
            Signal::Failed { message } => {
                self.phase = Phase::Error {
                    message: message.clone(),
                };
                self.viewed = false;
                self.since = at;
            }
            // An interrupt after a finished turn keeps "done": the result is still
            // unseen.
            Signal::Idle => {
                if matches!(self.phase, Phase::Working | Phase::Blocked { .. }) {
                    self.phase = Phase::Idle;
                    self.since = at;
                }
            }
            Signal::SessionEnd => {
                self.phase = Phase::Ended;
                self.since = at;
            }
            Signal::Viewed => self.viewed = true,
            // A todo list says the agent is alive, nothing about its phase.
            // A heartbeat: the agent is alive (`last` moved), its phase is not changed.
            Signal::Todos { .. } | Signal::Task { .. } | Signal::Tool => {}
            // A notice is for suggestions, never an agent's ([`Statuses::fold`]
            // skips it before it gets here).
            Signal::Notice { .. } => {}
        }
    }

    /// The state to show at `now`. A working agent that has said nothing (no output,
    /// no tool event: every event moves [`Status::last`]) for `silent_after` seconds
    /// is silent. A command the shell hooks reported never is: they say when it
    /// starts and ends and nothing between, so a TUI or `ssh` left open is as silent
    /// as a hung one. Idle agents silent for `quiet_after` seconds, and ended
    /// sessions, are quiet. Blocked, done and error stay: they need the user whatever
    /// the time.
    pub fn state(&self, now: i64, t: Timeouts) -> State {
        let silent = now - self.last;
        match &self.phase {
            Phase::Blocked { .. } => State::Blocked,
            Phase::Done => State::Done,
            Phase::Error { .. } => State::Error,
            Phase::Ended => State::Quiet,
            Phase::Working
                if silent >= t.silent_after && self.agent != crate::signal::SHELL_AGENT =>
            {
                State::Silent
            }
            Phase::Working => State::Working,
            Phase::Idle if silent > t.quiet_after => State::Quiet,
            Phase::Idle => State::Idle,
        }
    }

    /// How urgent the status is at `now`: [`Self::state`], with a finished turn the
    /// user has seen ([`Status::viewed`]) no longer needing them.
    pub fn attention(&self, now: i64, t: Timeouts) -> Attention {
        match self.state(now, t) {
            State::Done if self.viewed => Attention::Idle,
            state => Attention::from_state(state),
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
        Signal::Working
            | Signal::ShellCommand { .. }
            | Signal::Done
            | Signal::Idle
            | Signal::Failed { .. }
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
        Self::fold_observed(events, |_, _, _| {})
    }

    /// [`Statuses::fold`], telling `observe` each time an event moves a status in or
    /// out of the blocked phase: the key, whether it is blocked now, and when. An
    /// event that leaves a status blocked (a second ask) is not reported.
    pub fn fold_observed<'a>(
        events: impl IntoIterator<Item = &'a Event>,
        mut observe: impl FnMut(&str, bool, i64),
    ) -> Self {
        let mut events: Vec<&Event> = events.into_iter().collect();
        events.sort_by_key(|e| e.at);
        let mut by_key: BTreeMap<String, Status> = BTreeMap::new();
        for e in events {
            // A notice (`tde hook tde mr.opened`) is no agent's: it neither starts
            // a status nor names one, whoever's pane it was written in.
            if matches!(e.signal, Signal::Notice { .. }) {
                continue;
            }
            // "Viewed" marks an agent that exists; it never starts one, and the tool
            // that sent it (a tmux focus hook, the portal) is not the agent.
            if e.signal == Signal::Viewed {
                if let Some(s) = by_key.get_mut(&e.key()) {
                    s.apply(&e.signal, e.at);
                }
                continue;
            }
            let s = by_key.entry(e.key()).or_insert_with(|| Status::new(e));
            // What the shell ran is kept even where Rex reports the state.
            if let Signal::ShellCommand { shell, program } = &e.signal {
                s.shell = Some(shell.clone());
                s.program.clone_from(program);
            }
            if e.source == Source::Rex {
                s.from_rex = true;
            } else if s.from_rex && rex_covers(&e.signal) {
                continue;
            }
            if e.agent != "rex" {
                s.agent = crate::signal::agent_name(&e.agent);
            }
            if e.session.is_some() {
                // Another session in the same pane: a new agent's lifetime.
                if s.session.is_some() && s.session != e.session {
                    s.started = e.at;
                }
                s.session.clone_from(&e.session);
            }
            if !e.pane.is_empty() {
                s.pane = e.pane.clone();
            }
            if e.cwd.is_some() {
                s.cwd.clone_from(&e.cwd);
            }
            let was = matches!(s.phase, Phase::Blocked { .. });
            s.apply(&e.signal, e.at);
            let is = matches!(s.phase, Phase::Blocked { .. });
            if was != is {
                observe(&e.key(), is, e.at);
            }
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

    /// The attention of every agent still running on `host` ([`Status::attention`]):
    /// its state's, except a finished turn the user has seen, which is idle. The lens
    /// engine takes it as `Inputs::attention`, keyed on the agent ids the mux adapters
    /// use, so every surface reads one verdict.
    pub fn attention(&self, host: &HostId, now: i64, t: Timeouts) -> BTreeMap<ItemId, Attention> {
        self.iter()
            .filter(|(_, s)| s.phase != Phase::Ended)
            .map(|(k, s)| (Self::agent_id(host, k, s), s.attention(now, t)))
            .collect()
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
        st.get("tmux:%1")
            .expect("status")
            .state(10, Timeouts::default())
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
    fn silence_turns_idle_quiet_but_not_blocked_or_done() {
        let st = Statuses::fold(&[ev(0, Signal::Working)]);
        let s = st.get("tmux:%1").expect("status");
        assert_eq!(
            s.state(QUIET_AFTER + 1, Timeouts::default()),
            State::Working
        );
        let st = Statuses::fold(&[ev(0, Signal::Idle), ev(0, Signal::SessionStart)]);
        let s = st.get("tmux:%1").expect("status");
        assert_eq!(s.state(QUIET_AFTER, Timeouts::default()), State::Idle);
        assert_eq!(s.state(QUIET_AFTER + 1, Timeouts::default()), State::Quiet);
        let st = Statuses::fold(&[ev(0, blocked())]);
        let s = st.get("tmux:%1").expect("status");
        assert_eq!(s.state(1_000_000, Timeouts::default()), State::Blocked);
        assert_eq!(s.message().as_deref(), Some("approval: Bash"));
        assert_eq!(state_after(&[Signal::SessionEnd]), State::Quiet);
    }

    /// The fake clock: every time here is a number of seconds, so no test sleeps.
    fn at(minutes: i64) -> i64 {
        minutes * 60
    }

    #[test]
    fn a_working_agent_silent_for_silent_after_is_silent() {
        let t = Timeouts::default();
        let st = Statuses::fold(&[ev(0, Signal::Working)]);
        let s = st.get("tmux:%1").expect("status");
        assert_eq!(s.state(at(19) + 59, t), State::Working);
        assert_eq!(s.state(at(20), t), State::Silent, "exactly N minutes");
        assert_eq!(s.state(at(300), t), State::Silent, "and it stays so");
        assert_eq!(s.attention(at(20), t), Attention::Silent);
        assert_eq!(s.attention(at(19), t), Attention::Working);
    }

    #[test]
    fn a_tool_heartbeat_resets_the_silent_clock_without_changing_the_phase() {
        let t = Timeouts::default();
        // A 35-minute turn of tool calls and nothing else: never silent.
        let beats: Vec<Event> = std::iter::once(ev(0, Signal::Working))
            .chain((1..=7).map(|i| ev(at(i * 5), Signal::Tool)))
            .collect();
        let st = Statuses::fold(&beats);
        let s = st.get("tmux:%1").expect("status");
        assert_eq!(s.state(at(35), t), State::Working);
        assert_eq!(s.state(at(54), t), State::Working);
        assert_eq!(
            s.state(at(55), t),
            State::Silent,
            "20 minutes after the last tool"
        );
        // The heartbeat is not a turn: a finished agent stays finished.
        let st = Statuses::fold(&[ev(0, Signal::Done), ev(1, Signal::Tool)]);
        assert_eq!(st.get("tmux:%1").expect("status").phase, Phase::Done);
    }

    #[test]
    fn a_repeated_approval_is_a_new_ask_and_heartbeats_do_not_move_since() {
        // Claude never leaves Blocked within a turn: the tools after an answer are
        // heartbeats, and the next approval has the same message.
        let st = Statuses::fold(&[
            ev(0, Signal::Working),
            ev(10, Signal::Tool),
            ev(20, blocked()),
            ev(30, Signal::Tool),
            ev(40, Signal::Tool),
        ]);
        let s = st.get("tmux:%1").expect("status");
        assert_eq!(s.since, 20, "heartbeats leave the ask's time alone");
        assert_eq!(s.last, 40);
        assert_eq!(s.message().as_deref(), Some("approval: Bash"));
        let st = Statuses::fold(&[
            ev(0, Signal::Working),
            ev(20, blocked()),
            ev(30, Signal::Tool),
            ev(50, blocked()),
        ]);
        let s = st.get("tmux:%1").expect("status");
        assert_eq!(s.since, 50, "the same message again is a new block");
    }

    #[test]
    fn looking_at_a_result_is_not_output_and_leaves_the_clock_alone() {
        let t = Timeouts::default();
        let st = Statuses::fold(&[ev(0, Signal::Working), ev(at(19), Signal::Viewed)]);
        let s = st.get("tmux:%1").expect("status");
        assert_eq!(s.state(at(20), t), State::Silent, "Viewed did not reset it");
        assert_eq!(s.last, 0);
    }

    #[test]
    fn any_event_resets_the_silent_clock() {
        let t = Timeouts::default();
        // A tool event (a todo update) is not a phase change, but it is output.
        let todos = Signal::Task {
            id: "1".into(),
            content: None,
            status: None,
            deleted: false,
        };
        let st = Statuses::fold(&[ev(0, Signal::Working), ev(at(15), todos)]);
        let s = st.get("tmux:%1").expect("status");
        assert_eq!(s.state(at(30), t), State::Working, "15 minutes of silence");
        assert_eq!(s.state(at(35), t), State::Silent);
    }

    #[test]
    fn the_threshold_is_the_configs() {
        let st = Statuses::fold(&[ev(0, Signal::Working)]);
        let s = st.get("tmux:%1").expect("status");
        let five = Timeouts::with_silent("5m".parse().expect("duration"));
        assert_eq!(s.state(at(4), five), State::Working);
        assert_eq!(s.state(at(5), five), State::Silent);
    }

    #[test]
    fn only_a_working_agent_stalls() {
        let t = Timeouts::default();
        let cases = [
            (blocked(), State::Blocked),
            (Signal::Done, State::Done),
            (Signal::Failed { message: None }, State::Error),
        ];
        for (signal, want) in cases {
            let st = Statuses::fold(&[ev(0, signal)]);
            let s = st.get("tmux:%1").expect("status");
            assert_eq!(s.state(at(600), t), want);
        }
        let st = Statuses::fold(&[ev(0, Signal::SessionStart)]);
        let s = st.get("tmux:%1").expect("status");
        assert_eq!(s.state(at(600), t), State::Quiet, "idle, not silent");
    }

    #[test]
    fn done_is_attention_until_it_is_viewed() {
        let t = Timeouts::default();
        let st = Statuses::fold(&[ev(0, Signal::Done)]);
        let s = st.get("tmux:%1").expect("status");
        assert_eq!(s.attention(at(1), t), Attention::DoneUnseen);
        let st = Statuses::fold(&[ev(0, Signal::Done), ev(1, Signal::Viewed)]);
        let s = st.get("tmux:%1").expect("status");
        assert_eq!(s.attention(at(1), t), Attention::Idle);
    }

    #[test]
    fn attention_is_keyed_on_the_agent_ids_the_adapters_use() {
        let host = HostId::new("host-a");
        let st = Statuses::fold(&[ev(0, Signal::Working)]);
        let got = st.attention(&host, at(25), Timeouts::default());
        let id = ItemId::new("agent:host-a:tmux:%1");
        assert_eq!(got.get(&id), Some(&Attention::Silent));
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

    /// An agent's lifetime starts at its first event, and again at a new session
    /// start or a new session id in the same pane; a turn does not move it.
    #[test]
    fn started_is_the_agents_first_event_and_moves_with_a_new_session() {
        let st = Statuses::fold(&[ev(10, Signal::Working), ev(20, Signal::Done)]);
        assert_eq!(st.get("tmux:%1").expect("status").started, 10);
        let st = Statuses::fold(&[
            ev(10, Signal::Working),
            ev(30, Signal::SessionStart),
            ev(40, Signal::Done),
        ]);
        assert_eq!(st.get("tmux:%1").expect("status").started, 30);
        let mut other = ev(50, Signal::Working);
        other.session = Some("t".into());
        let st = Statuses::fold(&[ev(10, Signal::Working), other]);
        assert_eq!(st.get("tmux:%1").expect("status").started, 50);
    }

    /// A session start is a program that has just started (a resume included): a
    /// block, a turn or an unseen result of the old process in the pane is gone.
    #[test]
    fn a_session_start_clears_what_the_old_process_left() {
        for old in [
            Signal::Working,
            Signal::Done,
            Signal::Blocked {
                kind: BlockKind::Approval,
                message: None,
            },
            Signal::Failed { message: None },
            Signal::SessionEnd,
        ] {
            let st = Statuses::fold(&[ev(10, old), ev(30, Signal::SessionStart)]);
            let s = st.get("tmux:%1").expect("status");
            assert_eq!((s.phase.clone(), s.since, s.started), (Phase::Idle, 30, 30));
            assert!(!s.viewed);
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
            st.get("rex:block:1")
                .expect("status")
                .state(5, Timeouts::default()),
            State::Blocked
        );
        let st = Statuses::fold(&events);
        let s = st.get("rex:block:1").expect("status");
        assert_eq!(s.state(5, Timeouts::default()), State::Done);
        assert!(s.viewed);
        assert_eq!(s.agent, "claude", "the hook names the agent, not Rex");
    }

    #[test]
    fn a_shell_command_works_like_working_and_leaves_its_names_on_the_pane() {
        let shell = |at, program: Option<&str>| Event {
            agent: "shell".into(),
            session: None,
            ..ev(
                at,
                Signal::ShellCommand {
                    shell: "fish".into(),
                    program: program.map(str::to_owned),
                },
            )
        };
        let st = Statuses::fold(&[shell(0, Some("mise")), ev(5, Signal::Idle)]);
        let s = st.get("tmux:%1").expect("status");
        assert_eq!(s.shell.as_deref(), Some("fish"));
        assert_eq!(s.program.as_deref(), Some("mise"));
        assert_eq!(
            Statuses::fold(&[shell(0, Some("mise"))])
                .get("tmux:%1")
                .expect("status")
                .phase,
            Phase::Working
        );
        // The next command replaces it, a line with no program too.
        let st = Statuses::fold(&[shell(0, Some("mise")), shell(9, None)]);
        assert_eq!(st.get("tmux:%1").expect("status").program, None);
    }

    /// The shell hooks say when a command starts and ends, nothing between: a TUI
    /// (`aerc`) or an `ssh` left open is working, never silent. An agent's silence
    /// still stalls, and once the shell's next command takes the pane, its own.
    #[test]
    fn a_shell_command_never_stalls() {
        let shell = |at, program: &str| Event {
            agent: "shell".into(),
            session: None,
            ..ev(
                at,
                Signal::ShellCommand {
                    shell: "fish".into(),
                    program: Some(program.to_owned()),
                },
            )
        };
        let t = Timeouts::default();
        let late = 10 + t.silent_after * 3;
        let st = Statuses::fold(&[shell(10, "aerc")]);
        assert_eq!(
            st.get("tmux:%1").expect("status").state(late, t),
            State::Working
        );
        // An old hook's bare start, too.
        let bare = Event {
            agent: "shell".into(),
            session: None,
            ..ev(10, Signal::Working)
        };
        let st = Statuses::fold(&[bare]);
        assert_eq!(
            st.get("tmux:%1").expect("status").state(late, t),
            State::Working
        );
        let st = Statuses::fold(&[ev(10, Signal::Working)]);
        assert_eq!(
            st.get("tmux:%1").expect("status").state(late, t),
            State::Silent
        );
        // An agent typed into the shell, then gone silent: the agent's.
        let st = Statuses::fold(&[shell(5, "claude"), ev(10, Signal::Working)]);
        assert_eq!(
            st.get("tmux:%1").expect("status").state(late, t),
            State::Silent
        );
    }
}
