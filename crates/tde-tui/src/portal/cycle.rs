//! The attention cycle in the portal (story tde-attention-cycle, P10): `]a` and `[a`
//! put the cursor on the next row that needs you, across every host, most urgent
//! first. A blocked row's card is the shared one ([`crate::card`]) and shows on the
//! cursor's row as it always does, so each step shows the inline answer. After an
//! answer goes out the walk moves on to the next row.

use tde_core::{Attention, ItemId, State};

use super::{InputMode, Portal};
use crate::cycle::Dir;
use crate::entry::{Entry, RowKind};
use crate::mode::Mode;

/// A stalled agent's one-line card: `◑ pi · no output 25m · ⏎ jump`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StalledShown {
    /// The agent's program.
    pub program: String,
    /// When it last said anything, seconds since the Unix epoch.
    pub since: Option<i64>,
}

impl Portal {
    /// How urgently a row needs you, if it does. Only a session row that carries an
    /// agent, on a host that answers (a cached row's state is old). A blocked agent
    /// stops counting once it is answered from here or a fresh read says it is not
    /// blocked.
    pub(super) fn attention_of(&self, e: &Entry) -> Option<Attention> {
        if e.cached() || e.row != RowKind::Session || e.note.is_some() {
            return None;
        }
        let agent = e.agent.as_ref()?;
        match e.shown_state()? {
            State::Blocked if self.still_blocked(e, agent) => Some(Attention::NeedsYou),
            State::Error => Some(Attention::Error),
            State::Stalled => Some(Attention::Stalled),
            State::Done if !self.viewed(e) => Some(Attention::DoneUnseen),
            _ => None,
        }
    }

    /// The rows that need you, most urgent first (blocked, error, stalled, done and
    /// not seen), then by host, name and id: never by age, so the list does not
    /// reorder as time passes.
    fn attention_rows(&self) -> Vec<&Entry> {
        let mut rows: Vec<(Attention, &Entry)> = self
            .entries
            .rows
            .iter()
            .filter_map(|e| Some((self.attention_of(e)?, e)))
            .collect();
        rows.sort_by(|(a, x), (b, y)| {
            (a, &x.host, &x.name, &x.id).cmp(&(b, &y.host, &y.name, &y.id))
        });
        rows.into_iter().map(|(_, e)| e).collect()
    }

    /// Whether `]a` has anywhere to go.
    pub fn can_cycle(&self) -> bool {
        self.entries
            .rows
            .iter()
            .any(|e| self.attention_of(e).is_some())
    }

    /// Put the cursor on the row `id`, showing the list it is in: a query or a mode
    /// that hides it is cleared (the cycle is across everything).
    fn show_row(&mut self, id: &ItemId) -> bool {
        let find = |p: &Self| p.order.iter().position(|&i| p.entries.rows[i].id == *id);
        if find(self).is_none() {
            self.query.clear();
            if self.input != InputMode::Normal {
                self.input = InputMode::Normal;
            }
            self.set_mode(Mode::All);
        }
        let Some(at) = find(self) else {
            return false;
        };
        self.cursor = at;
        self.anchor = None;
        true
    }

    /// `]a` and `[a`. Returns where it landed, as the mode line says it.
    pub(super) fn attention(&mut self, dir: Dir) -> Option<String> {
        let walk = self.attention_rows();
        let group = |f: fn(Attention) -> bool| -> Vec<ItemId> {
            walk.iter()
                .filter(|e| self.attention_of(e).is_some_and(f))
                .map(|e| e.id.clone())
                .collect()
        };
        let (need, look) = (group(Attention::needs_you), group(Attention::wants_a_look));
        let rows: Vec<(ItemId, String)> = walk
            .into_iter()
            .map(|e| (e.id.clone(), e.name.clone()))
            .collect();
        let now: Vec<ItemId> = rows.iter().map(|(id, _)| id.clone()).collect();
        let here = self.cursor_entry().map(|e| e.id.clone());
        let Some(landed) = self.cycle.step(&now, here.as_ref(), dir) else {
            self.flash = Some("nothing needs you".to_owned());
            return None;
        };
        let name = rows
            .iter()
            .find(|(id, _)| *id == landed.id)
            .map(|(_, n)| n.clone())
            .unwrap_or_default();
        if !self.show_row(&landed.id) {
            return None;
        }
        let said = landed.said(&need, &look, &name);
        self.flash = Some(said.clone());
        self.flash_quiet = false;
        Some(said)
    }

    /// The name of the row `]a` would go to: the next stop, for the mode line, so the
    /// priority-ordered jumps are predictable.
    pub fn next_stop(&self) -> Option<String> {
        let rows = self.attention_rows();
        let now: Vec<ItemId> = rows.iter().map(|e| e.id.clone()).collect();
        let here = self.cursor_entry().map(|e| e.id.clone());
        let landed = self.cycle.peek(&now, here.as_ref(), Dir::Next)?;
        rows.iter()
            .find(|e| e.id == landed.id)
            .map(|e| e.name.clone())
    }

    /// The stalled agent on the cursor's row, for its one-line card: what to act on.
    pub fn stalled_shown(&self) -> Option<StalledShown> {
        let e = self.cursor_entry()?;
        (!e.cached()
            && !e.gone
            && e.row == RowKind::Session
            && e.shown_state() == Some(State::Stalled))
        .then(|| StalledShown {
            program: e.program.clone().unwrap_or_else(|| "agent".to_owned()),
            since: e.shown_age_at(),
        })
    }

    /// Say something about the rows of `agent` over their state: `checking`, `sent`.
    pub(crate) fn note_agent(&mut self, agent: &ItemId, note: Option<&'static str>) {
        for e in &mut self.entries.rows {
            if e.agent.as_ref() == Some(agent) {
                e.note = note;
            }
        }
    }

    /// Open on the first row that needs you, with the walk started, so `]a` goes on
    /// from there (`tde portal --attention`, and `prefix a a`). Normal mode, since the
    /// keys are the point. With nothing waiting, it says so and opens as usual.
    pub fn start_attention(&mut self) {
        self.input = InputMode::Normal;
        self.cycle.reset();
        self.attention(Dir::Next);
    }

    /// [`Portal::start_attention`] as a builder.
    #[must_use]
    pub fn with_attention(mut self) -> Self {
        self.start_attention();
        self.attention_wait = true;
        self
    }

    /// An answer went out to `agent`: in the middle of a walk, move to the next row
    /// that needs you. `said` is what the mode line said about the send.
    pub(super) fn advance_after(&mut self, agent: &ItemId, said: Option<String>) {
        let on_it = self
            .cursor_entry()
            .is_some_and(|e| e.agent.as_ref() == Some(agent));
        if !(self.cycle.active() && on_it) {
            self.flash = said;
            return;
        }
        let next = self.attention(Dir::Next);
        self.flash = match (said, next) {
            (Some(done), Some(next)) => Some(format!("{done} · {next}")),
            (Some(done), None) => Some(format!("{done} · nothing else needs you")),
            (None, Some(next)) => Some(next),
            (None, None) => Some("nothing else needs you".to_owned()),
        };
    }
}

#[cfg(test)]
mod tests;
