//! The portal's inline card (story tde-blocked-card, Surfaces 2): answer a blocked
//! agent from its preview, or from its row on the phone, without leaving the portal.
//!
//! The card logic is the nav's ([`crate::card`]): the question from the status
//! message, the numbered choices read off the agent's screen for that message, two
//! presses for an answer that lasts, the send guard, and the hint under the card.
//! Keys, in normal mode only, ahead of the keymap on a blocked row:
//!
//! - a digit answers a choice (with no Enter: a select prompt acts on the key);
//! - `r` opens the one-line reply, sent with Enter on `⏎` and never before. Only on a
//!   question whose screen shows no numbered menu: a line and Enter into a menu
//!   would pick an answer. On a blocked row `r` replaces rename, which stays in the
//!   actions menu;
//! - `esc` and `C-c` cancel a reply, a choice waiting for its second press, or an
//!   answer still being checked;
//! - `⏎` jumps to the pane, as on any row.
//!
//! Every answer waits for a fresh read of the agent ([`Portal::checked`]): sent only
//! while it is still blocked on the message the card shows, since the same time.
//! The read runs on a worker with a deadline, so no key waits for it.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use tde_core::{ItemId, State, Target};

use super::{InputMode, Outcome, Overlay, Portal, PromptKind, Request};
use crate::card::{
    self, Answers, Blocked, BlockedOn, Card, CardKind, Guard, HintFor, Press, Reach, Recheck,
    Verdict,
};
use crate::entry::{Entry, RowKind};
use crate::keys::Key;
use crate::preview::{Preview, PreviewState, Shown, Want};

/// What a card can do now: [`card::Phase`].
pub use crate::card::Phase as CardStatus;

/// The card on the cursor's row, as the view draws it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardShown {
    /// The agent.
    pub agent: ItemId,
    /// The question and the choices read for it. No choices where the multiplexer
    /// cannot type a key.
    pub card: Card,
    /// What it can do now.
    pub status: CardStatus,
    /// The choice waiting for its second press.
    pub armed: Option<char>,
    /// What the multiplexer can type.
    pub reach: Reach,
    /// The question is new: a fresh read found the agent asking it after the card
    /// showed another.
    pub new: bool,
    /// The hint under the card ([`card::hint`]), parts most needed first. Empty while
    /// the keys belong to something else (Visual mode, a mark prompt).
    pub hint: Vec<String>,
}

impl CardShown {
    /// Whether the card asks for a numbered choice it has read.
    pub fn has_choices(&self) -> bool {
        !self.card.choices.is_empty()
    }
}

/// The fresh read of agents, for a portal with no source: nothing is ever sent.
#[derive(Clone)]
pub(super) struct Reader(pub(super) BlockedOn);

impl std::fmt::Debug for Reader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Reader")
    }
}

/// The card's state in the portal.
#[derive(Debug, Default)]
pub(super) struct CardState {
    answers: Answers,
    reach: Reach,
    reader: Option<Reader>,
    check: Option<Recheck<Request>>,
    deadline: Option<Duration>,
    /// What a fresh read said each agent is blocked on, when it differs from the
    /// row: `Some(block)` while blocked, `None` for not blocked.
    fresh: HashMap<ItemId, Option<Blocked>>,
    /// The agents whose question a fresh read found new: marked `new`.
    renewed: HashSet<ItemId>,
    /// The agents whose screen could not be read for what they ask now: unknown,
    /// never "no menu", so neither a digit nor a reply.
    unread: HashSet<ItemId>,
    /// What the answer out for its fresh read sends: `1 Yes`, `reply`.
    checking: String,
    /// The agents answered from here, with what was sent: their cards take no more
    /// keys while this portal is open.
    answered: HashMap<ItemId, Answered>,
    /// What each answer going out was an answer to: the block's message and `since`,
    /// until [`Portal::answered`] files it with the answer.
    asked: HashMap<ItemId, Blocked>,
    /// Screens for the card, beside the preview's own: the phone has no preview,
    /// and a `preview.agent.command` shows something else.
    pub(super) screens: PreviewState,
    /// What the open reply answers.
    pub(super) reply_guard: Option<Guard>,
}

/// An answer sent from here: what was sent, and the ask it answered. A block with
/// another `since` (or message) is a new ask, even for the same text: Claude's
/// approvals repeat (`approval: Bash`) without the agent ever leaving Blocked.
#[derive(Debug)]
struct Answered {
    said: String,
    ask: Option<Blocked>,
}

/// A row's agent and what it is blocked on: `blocked` is false once a fresh read
/// said it is not.
struct Row {
    agent: ItemId,
    message: Option<String>,
    since: Option<i64>,
    blocked: bool,
}

impl CardState {
    /// An answer that did not go out: nothing was answered.
    pub(super) fn forget_ask(&mut self, agent: &ItemId) {
        self.asked.remove(agent);
    }
}

impl Portal {
    /// With `read`: what an agent is blocked on now, past every cache. Without it
    /// the portal never sends an answer.
    #[must_use]
    pub fn with_blocked_on(
        mut self,
        read: impl Fn(&ItemId) -> card::Read + Send + Sync + 'static,
    ) -> Self {
        self.card.reader = Some(Reader(std::sync::Arc::new(read)));
        self
    }

    /// The fresh read of agents, for `:send`'s send guard; `None` when the portal has
    /// none, and then nothing guarded is sent.
    pub fn blocked_reader(&self) -> Option<BlockedOn> {
        self.card
            .reader
            .as_ref()
            .map(|r| std::sync::Arc::clone(&r.0))
    }

    /// Give up on an answer's fresh read after `deadline` instead of
    /// [`card::RECHECK`], for tests.
    #[must_use]
    pub const fn with_recheck(mut self, deadline: Duration) -> Self {
        self.card.deadline = Some(deadline);
        self
    }

    /// What the multiplexer can type: the loop asks it.
    pub const fn set_reach(&mut self, reach: Reach) {
        self.card.reach = reach;
    }

    /// Whether an answer is out for its fresh read.
    pub const fn checking(&self) -> bool {
        self.card.check.is_some()
    }

    /// Whether `agent` still waits on an answer from here: not answered from this
    /// portal, and no fresh read has said it is not blocked.
    pub(super) fn still_blocked(&self, e: &Entry, agent: &ItemId) -> bool {
        self.answer_of(e, agent).is_none() && !matches!(self.card.fresh.get(agent), Some(None))
    }

    /// What was sent to `agent` from here, while it is still blocked on that same
    /// ask (message and `since`, a fresh read first). A new block of the same text
    /// is not answered.
    fn answer_of(&self, e: &Entry, agent: &ItemId) -> Option<&String> {
        let a = self.card.answered.get(agent)?;
        let now = match self.card.fresh.get(agent) {
            Some(Some(b)) => Some(b.clone()),
            _ => Some(Blocked {
                message: e.message.clone(),
                since: e.agent_since,
            }),
        };
        (a.ask.is_none() || a.ask == now).then_some(&a.said)
    }

    /// The agent `e` carries and what it is blocked on, a fresh read first: `None`
    /// when it has no card. A row whose fresh read said "not blocked" keeps its
    /// card, which says so.
    fn card_of_row(&self, e: &Entry) -> Option<Row> {
        // An agent in a removed worktree is a leftover to close: what it last
        // asked is not a question to answer (the nav offers no card either).
        if e.cached() || e.gone || !matches!(e.row, RowKind::Session | RowKind::Agent) {
            return None;
        }
        let agent = e.agent.clone()?;
        let row = |message: Option<String>, since: Option<i64>, blocked: bool| Row {
            agent: agent.clone(),
            message,
            since,
            blocked,
        };
        match self.card.fresh.get(&agent) {
            Some(Some(b)) => Some(row(b.message.clone(), b.since, true)),
            Some(None) => Some(row(e.message.clone(), e.agent_since, false)),
            None => (e.state == Some(State::Blocked))
                .then(|| row(e.message.clone(), e.agent_since, true)),
        }
    }

    /// Read the cursor's agent's screen for the message it is blocked on: its
    /// numbered choices, or that it shows none. From the preview when it shows that
    /// screen, else through the card's own state. Only a screen read since the last
    /// answer, or the last change of message, counts.
    fn read_choices(&mut self, e: &Entry, agent: &ItemId, message: Option<&str>) {
        if card::card(message).kind == CardKind::Secret {
            return;
        }
        let Some(pane) = e.pane.clone().or_else(|| e.session.clone()) else {
            return;
        };
        let want = Want::Screen(pane);
        let from_preview = self.preview
            && self
                .preview_subject()
                .and_then(|s| s.want)
                .is_some_and(|w| w == want);
        let state = if from_preview {
            &mut self.previews
        } else {
            &mut self.card.screens
        };
        let found = match state.get_fresh(&want) {
            Some(Preview::Ready(Shown::Lines(lines))) => {
                let text: Vec<String> = lines
                    .iter()
                    .map(|spans| spans.iter().map(|s| s.content.as_ref()).collect())
                    .collect();
                Some(card::parse_choices(&text))
            }
            // A read that failed or timed out says nothing about a menu: unknown,
            // never an empty read.
            Some(Preview::Ready(_) | Preview::TimedOut | Preview::Stale(_)) => {
                if !self.card.answers.read(agent, message) {
                    self.card.unread.insert(agent.clone());
                }
                None
            }
            _ => None,
        };
        if let Some(found) = found {
            self.card.unread.remove(agent);
            self.card
                .answers
                .set_choices(agent, message.map(str::to_owned), found);
        }
    }

    /// The card of the cursor's row, with its screen read: `None` when the row is
    /// not a blocked agent (or a session carrying one).
    pub fn card_shown(&mut self) -> Option<CardShown> {
        let e = self.cursor_entry()?.clone();
        let row = self.card_of_row(&e)?;
        let (agent, message) = (row.agent, row.message);
        if row.blocked && self.answer_of(&e, &agent).is_none() {
            self.read_choices(&e, &agent, message.as_deref());
        }
        let mut c = self.card.answers.card_of(&agent, message.as_deref());
        let reach = self.card.reach;
        if !reach.keys {
            c.choices.clear();
        }
        let read = self.card.answers.read(&agent, message.as_deref());
        let status = if !row.blocked {
            CardStatus::Gone
        } else if let Some(a) = self.answer_of(&e, &agent) {
            CardStatus::Answered(a.clone())
        } else if self
            .card
            .check
            .as_ref()
            .is_some_and(|k| k.guard().agent == agent)
        {
            CardStatus::Checking(self.card.checking.clone())
        } else if c.kind != CardKind::Secret && !read && self.card.unread.contains(&agent) {
            CardStatus::Unread
        } else if c.kind != CardKind::Secret && !read {
            CardStatus::Reading
        } else {
            CardStatus::Open
        };
        let armed = self.card.answers.armed_on(&agent, message.as_deref());
        let replying = matches!(
            self.overlay,
            Some(Overlay::Prompt {
                kind: PromptKind::Reply,
                ..
            })
        );
        // In Visual mode or a mark prompt the keys are not the card's.
        let busy = self.input == InputMode::Visual || self.arg_for.is_some();
        let hint = if busy {
            Vec::new()
        } else {
            card::hint(&HintFor {
                card: &c,
                phase: &status,
                reach,
                armed: armed.is_some(),
                insert: self.input == InputMode::Insert,
                replying,
                keys: ("⏎", "r"),
            })
        };
        Some(CardShown {
            new: self.card.renewed.contains(&agent),
            agent,
            card: c,
            status,
            armed,
            reach,
            hint,
        })
    }

    /// The pane an answer to `e`'s agent is typed into.
    fn answer_target(e: &Entry) -> Option<Target> {
        let pane = e.pane.clone()?;
        Some(Target {
            id: pane,
            name: format!(
                "{} in {}",
                e.program.as_deref().unwrap_or("the agent"),
                e.name
            ),
            path: e.path.clone(),
        })
    }

    /// A key on a blocked row's card, in normal mode. `None` lets the keymap have
    /// it.
    pub(super) fn card_key(&mut self, key: Key) -> Option<Outcome> {
        let Some(shown) = self.card_shown() else {
            self.card.answers.disarm();
            return None;
        };
        match key {
            Key::Char(d @ '1'..='9') => {
                self.card_digit(&shown, d);
                Some(Outcome::Continue)
            }
            Key::Char('r') => {
                self.open_reply(&shown);
                Some(Outcome::Continue)
            }
            Key::Esc => self.cancel_answer().map(|said| {
                self.flash = Some(said);
                Outcome::Continue
            }),
            _ => {
                self.card.answers.disarm();
                None
            }
        }
    }

    /// Why `shown` takes no answer now, if it does not.
    fn refuse(shown: &CardShown) -> Option<String> {
        match &shown.status {
            CardStatus::Gone => Some("nothing sent · it is no longer blocked".to_owned()),
            CardStatus::Answered(what) => Some(format!("nothing sent · already answered ({what})")),
            CardStatus::Checking(_) => {
                Some("nothing sent · still checking the last answer".to_owned())
            }
            CardStatus::Unread => {
                Some("nothing sent · its screen did not read: answer in the pane".to_owned())
            }
            CardStatus::Open | CardStatus::Reading => None,
        }
    }

    fn card_digit(&mut self, shown: &CardShown, d: char) {
        if let Some(why) = Self::refuse(shown) {
            self.flash = Some(why);
            return;
        }
        match shown.card.kind {
            CardKind::Question if shown.status == CardStatus::Reading => {
                self.flash = Some("nothing sent · still reading its screen".to_owned());
                return;
            }
            CardKind::Question => {
                self.flash = Some("a question: r replies".to_owned());
                return;
            }
            CardKind::Secret => {
                self.flash = Some("answer a password or login in the pane".to_owned());
                return;
            }
            CardKind::Approval => {}
        }
        if !shown.reach.keys {
            self.flash = Some("answer in the pane: this multiplexer cannot type a key".to_owned());
            return;
        }
        let Some(e) = self.cursor_entry().cloned() else {
            return;
        };
        let Some(row) = self.card_of_row(&e) else {
            return;
        };
        let choice = match self
            .card
            .answers
            .press(&row.agent, row.message.as_deref(), d, false)
        {
            Press::NotACard => return,
            Press::Quiet => {
                self.flash = Some("a key right after a send: not taken as an answer".to_owned());
                return;
            }
            Press::Unknown => {
                self.flash = Some(if shown.status == CardStatus::Reading {
                    "nothing sent · still reading its choices".to_owned()
                } else {
                    "answer in the pane: no choices read".to_owned()
                });
                return;
            }
            Press::NoSuch => {
                self.flash = Some(format!("nothing sent · no choice {d} here"));
                return;
            }
            // The chip says it, in place: `2 Always · press again`.
            Press::Armed(_) => {
                self.flash = None;
                return;
            }
            Press::TooSoon(_) => {
                self.flash = Some("too soon after the first press: still waiting".to_owned());
                return;
            }
            Press::Send(c) => c,
        };
        let Some(target) = Self::answer_target(&e) else {
            self.flash = Some("it has no pane to type into".to_owned());
            return;
        };
        let what = format!("{}: {}", target.name, choice.said());
        let req = Request::Answer {
            agent: row.agent.clone(),
            target,
            text: d.to_string(),
            enter: false,
            what,
        };
        self.card.checking = format!(
            "{} {}",
            choice.key,
            choice.short().trim_end_matches(" (2×)")
        );
        self.start_check(
            Guard {
                agent: row.agent,
                message: row.message,
                since: row.since,
            },
            req,
        );
    }

    /// `r` on a blocked row: the one-line reply, in the mode line. Only on a
    /// question whose screen shows no numbered menu.
    fn open_reply(&mut self, shown: &CardShown) {
        if let Some(why) = Self::refuse(shown) {
            self.flash = Some(why.replace("nothing sent · ", "⏎ jumps to it · "));
            return;
        }
        let read = shown.status != CardStatus::Reading;
        if let Some(why) = card::no_reply(&shown.card, read) {
            self.flash = Some(why.to_owned());
            return;
        }
        if !shown.reach.reply {
            self.flash = Some("reply not supported yet here: answer in the pane".to_owned());
            return;
        }
        let Some(e) = self.cursor_entry().cloned() else {
            return;
        };
        let (Some(target), Some(row)) = (Self::answer_target(&e), self.card_of_row(&e)) else {
            self.flash = Some("it has no pane to type into".to_owned());
            return;
        };
        self.card.answers.disarm();
        self.card.reply_guard = Some(Guard {
            agent: row.agent,
            message: row.message,
            since: row.since,
        });
        self.overlay = Some(Overlay::Prompt {
            kind: PromptKind::Reply,
            text: String::new(),
            targets: vec![target],
        });
    }

    /// `⏎` in the reply: checked, then sent with Enter. Nothing typed sends nothing.
    pub(super) fn submit_reply(&mut self, target: Option<Target>, text: String) -> Outcome {
        let guard = self.card.reply_guard.take();
        let (Some(target), Some(guard)) = (target, guard) else {
            return Outcome::Continue;
        };
        if text.is_empty() {
            self.flash = Some("empty reply: nothing sent".to_owned());
            return Outcome::Continue;
        }
        // The screen is read again as the line is typed: a menu that showed up
        // meanwhile takes no reply. Nothing is sent, and the line stays.
        let why = match self.card_shown() {
            Some(c) if c.agent == guard.agent => match c.status {
                CardStatus::Open => card::no_reply(&c.card, true).map(str::to_owned),
                CardStatus::Reading => Some("still reading its screen".to_owned()),
                _ => Self::refuse(&c),
            },
            _ => Some("it is not on the cursor's row any more".to_owned()),
        };
        if let Some(why) = why {
            self.flash = Some(format!(
                "nothing sent · {}",
                why.trim_start_matches("nothing sent · ")
            ));
            self.card.reply_guard = Some(guard);
            self.overlay = Some(Overlay::Prompt {
                kind: PromptKind::Reply,
                text,
                targets: vec![target],
            });
            return Outcome::Continue;
        }
        self.card.checking = "reply".to_owned();
        let req = Request::Answer {
            agent: guard.agent.clone(),
            what: target.name.clone(),
            target,
            text,
            enter: true,
        };
        self.start_check(guard, req);
        Outcome::Continue
    }

    /// Ask for the fresh read an answer waits on.
    fn start_check(&mut self, guard: Guard, req: Request) {
        if self.card.check.is_some() {
            self.flash = Some("nothing sent · still checking the last answer".to_owned());
            return;
        }
        let Some(Reader(read)) = self.card.reader.clone() else {
            self.flash = Some("nothing sent · cannot read the agent's state again".to_owned());
            return;
        };
        // Digits that follow at once are a paste or a burst, never the next answer.
        self.card.answers.quiet();
        let what = match &req {
            Request::Answer { what, .. } => what.clone(),
            _ => String::new(),
        };
        let deadline = self.card.deadline.unwrap_or(card::RECHECK);
        // The row says so, and stops counting as waiting, while the answer is checked.
        self.note_agent(&guard.agent, Some("checking"));
        self.card.check = Some(Recheck::with_deadline(&read, guard, req, deadline));
        self.flash = Some(format!("checking {what}…"));
        self.flash_quiet = false;
    }

    /// The answer whose fresh read came back, to carry out now: `Some` only when
    /// the agent is still blocked on what its card asked. A refusal says why and
    /// sends nothing. Called by the loop on every turn; never waits.
    pub fn checked(&mut self) -> Option<Request> {
        let check = self.card.check.take()?;
        let (req, guard, verdict) = match check.poll() {
            Ok(done) => done,
            Err(check) => {
                self.card.check = Some(check);
                return None;
            }
        };
        let who = match &req {
            Request::Answer { target, .. } => target.name.clone(),
            _ => String::new(),
        };
        // Anything but a send leaves the row what it was.
        if !matches!(verdict, Verdict::Same) {
            self.note_agent(&guard.agent, None);
        }
        match &verdict {
            Verdict::Same => {
                self.card.asked.insert(
                    guard.agent.clone(),
                    Blocked {
                        message: guard.message.clone(),
                        since: guard.since,
                    },
                );
                self.card.answers.sent(&guard.agent);
                return Some(req);
            }

            Verdict::Moved(b) => {
                // The card shows what it asks now, marked new; its screen is read
                // again.
                self.card.fresh.insert(guard.agent.clone(), Some(b.clone()));
                self.card.renewed.insert(guard.agent.clone());
                self.previews.invalidate();
                self.card.screens.invalidate();
            }
            Verdict::Gone => {
                self.card.fresh.insert(guard.agent.clone(), None);
            }
            Verdict::Failed(_) | Verdict::Late | Verdict::Asking(_) => {}
        }
        self.card.answers.disarm();
        self.flash = verdict.refusal(&who);
        self.flash_quiet = false;
        None
    }

    /// An answer went out: the card says so and takes no more keys.
    pub(super) fn answered(&mut self, agent: &ItemId, what: &str) {
        self.note_agent(agent, Some("sent"));
        let said = what.rsplit_once(": ").map_or("reply", |(_, w)| w);
        let ask = self.card.asked.remove(agent);
        self.card.answered.insert(
            agent.clone(),
            Answered {
                said: said.to_owned(),
                ask,
            },
        );
        self.card.renewed.remove(agent);
        self.previews.invalidate();
        self.card.screens.invalidate();
    }

    /// Cancel a reply, an answer being checked, or a choice waiting for its second
    /// press: what was cancelled, or `None` when there was nothing.
    pub(super) fn cancel_answer(&mut self) -> Option<String> {
        if matches!(
            self.overlay,
            Some(Overlay::Prompt {
                kind: PromptKind::Reply,
                ..
            })
        ) {
            self.overlay = None;
            self.card.reply_guard = None;
            return Some("reply cancelled: nothing sent".to_owned());
        }
        if let Some(check) = self.card.check.take() {
            let agent = check.guard().agent.clone();
            self.note_agent(&agent, None);
            return Some("answer cancelled: nothing sent".to_owned());
        }
        self.card
            .answers
            .disarm()
            .then(|| "cancelled: nothing sent".to_owned())
    }

    /// A paste, from bracketed paste: text for the line being typed (a reply, a
    /// prompt, the `?` filter or the search), on one line with control characters
    /// taken out. Anywhere else it is dropped: a paste is never read as keys.
    pub fn paste(&mut self, text: &str) {
        let (clean, lines) = card::clean_paste(text);
        let one_line = || lines.then(|| "pasted as one line: ⏎ sends it".to_owned());
        if self.picker.is_some() {
            self.flash = Some("paste ignored here".to_owned());
            return;
        }
        match &mut self.overlay {
            Some(Overlay::Prompt {
                kind: PromptKind::Command,
                text,
                ..
            }) => {
                self.cmd.paste(&clean);
                text.clone_from(&self.cmd.text().to_owned());
                self.flash = one_line();
            }
            Some(Overlay::Prompt { text, .. }) => {
                text.push_str(&clean);
                self.flash = one_line();
            }
            Some(Overlay::Help { query, cursor }) => {
                query.push_str(&clean);
                *cursor = 0;
            }
            Some(_) => self.flash = Some("paste ignored here".to_owned()),
            None if self.input == InputMode::Insert => {
                self.query.push_str(&clean);
                self.requery();
                self.flash = lines.then(|| "pasted as one line".to_owned());
            }
            None => {
                self.flash =
                    Some("paste ignored: r opens a reply on a question, / the search".to_owned());
            }
        }
        self.flash_quiet = false;
    }
}

#[cfg(test)]
mod tests;
