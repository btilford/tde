//! The nav's preview float (story tde-nav-float-preview): a peek at the pane under
//! the nav's cursor, beside the nav, that follows the cursor and never takes focus.
//!
//! The nav rows say only an agent's state, what it is blocked on and its age. What
//! the agent last said, and its live screen, show here instead:
//!
//! - a header ([`head_lines`]): the row's name, state and age, then the last answer
//!   (its conversation's last assistant message, or its pane's last lines);
//! - under it, a live mirror of the pane: its screen, with its colors, read again at
//!   a modest rate ([`REFRESH`]) and only while the float is open.
//!
//! Where it draws is the multiplexer's business ([`PeekHost`]): on tmux a pane the
//! nav owns, split off beside it with no focus change, running a follower process
//! the nav tells which pane to mirror; on Rex a floating layer opened without focus.
//! In `--fake` the nav draws it itself, beside its rows; on the phone (`--full`) it
//! replaces them ([`PeekMode::Inline`]).
//!
//! Moving the cursor fast does not queue reads: [`Debounce`] tells the float a new
//! pane only once the cursor has rested on its row for [`SETTLE`], the latest row
//! winning.

use std::time::{Duration, Instant};

use crate::nav::{NavLine, Seg, Tone};
use tde_core::{EntityKind, IconSet, ItemId, State};

/// How long the cursor rests on a row before the float shows that row's pane:
/// holding `j` tells it nothing on the way.
pub const SETTLE: Duration = Duration::from_millis(150);

/// How often the live mirror is read again while the float is open.
pub const REFRESH: Duration = Duration::from_secs(1);

/// How many lines of the last answer the header shows.
pub const ANSWER_LINES: usize = 3;

/// A message as the header reads it: its head, and how it ends when the head is
/// not all of it (story tde-nav-last-answer-tail).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Words {
    /// Its start, or all of it when [`Words::tail`] is `None`.
    pub head: String,
    /// Its last characters, none the head holds, when it is too long to keep whole.
    pub tail: Option<String>,
}

impl From<&str> for Words {
    fn from(head: &str) -> Self {
        Self {
            head: head.to_owned(),
            tail: None,
        }
    }
}

/// What the header says the row last said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// Its conversation's last assistant message, as plain text.
    Said(Words),
    /// A blocked agent: the question it waits on, from its card, on one line. Its
    /// dialog's choices are the card's to answer, not the header's. `None` when its
    /// status message names no question (the card says only `Waiting on you`): then
    /// the pane's last line that is not a dialog choice, from the mirror's own read.
    Asks(Option<String>),
    /// Its pane's last lines: taken from the mirror's own read, never a read of
    /// their own.
    Screen,
    /// Its conversation is still being looked up.
    Pending,
    /// It is linked to a conversation that has said nothing yet.
    Nothing,
}

/// The header of the float: what row it shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    /// What the row is: an agent, a pane or a session.
    pub kind: EntityKind,
    /// Its name: `web/claude`, `api/zsh`, `notes`.
    pub name: String,
    /// Its state, when it has one.
    pub state: Option<State>,
    /// Its age, `5m`, or empty.
    pub age: String,
    /// What it last said.
    pub answer: Answer,
}

/// What the float shows: the pane to mirror, and its header. A session or window
/// row mirrors its active pane (the capture of a session is its focused pane's).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spot {
    /// The pane, window or session to mirror.
    pub pane: ItemId,
    /// The header.
    pub head: Head,
}

/// The header's lines at `w` columns: the row's glyph, name, state and age, its last
/// answer under a guide (`│ …`), then a rule. `screen` is the mirror's plain text,
/// for [`Answer::Screen`]. Every line fits `w` columns, multibyte names included.
///
/// A said answer that fits [`ANSWER_LINES`] shows whole; a longer one shows its
/// first line, then how it ends ([`said_lines`]).
pub fn head_lines(head: &Head, g: IconSet, screen: Option<&[String]>, w: usize) -> Vec<NavLine> {
    let seg = |text: String, tone: Tone| Seg { text, tone };
    let tone = head.state.map_or(Tone::Muted, Tone::State);
    let mut right = Vec::new();
    if let Some(s) = head.state {
        right.push(seg(format!("{} ", s.name()), tone));
    }
    if !head.age.is_empty() {
        right.push(seg(head.age.clone(), Tone::Plain));
    }
    let mut out = vec![NavLine {
        left: vec![
            seg(format!("{} ", head.state.map_or(" ", |s| g.state(s))), tone),
            seg(format!("{} ", g.kind(head.kind)), Tone::Muted),
            seg(head.name.clone(), Tone::Header),
        ],
        right,
        ..NavLine::default()
    }];
    let guide = |text: String| NavLine {
        left: vec![seg(format!("│ {text}"), Tone::Muted)],
        ..NavLine::default()
    };
    let room = w.saturating_sub(2);
    let lines: Vec<String> = match &head.answer {
        Answer::Said(t) => said_lines(t, room),
        // One line whatever it holds: a newline in a message never makes two.
        Answer::Asks(Some(q)) => vec![crate::nav::cut(&one_line(q), room)],
        // No question named: the pane's last line that is neither a dialog choice
        // nor the harness's chrome (box rules, status and mode lines).
        Answer::Asks(None) => vec![
            screen
                .and_then(|s| {
                    let said: Vec<String> = s.iter().filter(|l| !choice_row(l)).cloned().collect();
                    crate::nav::last_lines(&said, 1).pop()
                })
                .map_or_else(
                    || "⋯".to_owned(),
                    |l| {
                        let l = l.trim_matches(|c: char| c == '│' || c.is_whitespace());
                        crate::nav::cut(&one_line(l), room)
                    },
                ),
        ],
        Answer::Screen => screen.map_or_else(
            || vec!["⋯".to_owned()],
            |s| {
                // A blocked agent's dialog choices are its card's, not what it
                // said; any other pane keeps its numbered lines.
                let blocked = head.state == Some(State::Blocked);
                let said: Vec<String> = s
                    .iter()
                    .filter(|l| !(blocked && choice_row(l)))
                    .cloned()
                    .collect();
                crate::nav::last_lines(&said, ANSWER_LINES)
                    .into_iter()
                    .map(|l| crate::nav::cut(l.trim(), room))
                    .collect()
            },
        ),
        Answer::Pending => vec!["⋯".to_owned()],
        Answer::Nothing => vec!["nothing said yet".to_owned()],
    };
    out.extend(lines.into_iter().map(guide));
    out.push(NavLine {
        left: vec![seg("─".repeat(w), Tone::Muted)],
        ..NavLine::default()
    });
    out
}

/// A said answer in at most [`ANSWER_LINES`] lines of `room` columns. One that fits
/// shows whole. A longer one shows its first line, then its ending, marked `…`: the
/// last lines, or, when it ends in a question, that question (with the line before
/// it when the question takes one line). The ending never repeats the first line.
fn said_lines(t: &Words, room: usize) -> Vec<String> {
    use crate::nav::wrap;
    let all = |s: &str, r: usize| wrap(s, r, usize::MAX);
    if t.tail.is_none() {
        let whole = all(&t.head, room);
        if whole.len() <= ANSWER_LINES {
            return whole;
        }
    }
    let ending = t.tail.as_deref().unwrap_or(&t.head);
    let k = ANSWER_LINES - 1;
    // One column for the `…` that marks what is left out.
    let r = room.saturating_sub(1).max(1);
    let mut end = match question(ending) {
        Some((before, q)) => {
            let q = all(q, r);
            let before = all(before, r);
            // With no tail the head is all of it: its first line is shown already.
            let spare = if t.tail.is_none() {
                before.len().saturating_sub(1)
            } else {
                before.len()
            };
            let ctx = k.saturating_sub(q.len()).min(spare);
            let mut out = before[before.len() - ctx..].to_vec();
            out.extend(q);
            out
        }
        // The earliest sentence whose rest fits: the ending never opens on the
        // last word of a sentence it leaves out. None fits: its last lines.
        None => sentence_starts(ending)
            .into_iter()
            // With no tail the head is all of it: never repeat its first line.
            .filter(|&i| t.tail.is_some() || i >= first_len(&t.head, r))
            .map(|i| all(ending[i..].trim_start(), r))
            .find(|l| l.len() <= k)
            .unwrap_or_else(|| all(ending, r)),
    };
    let end = end.split_off(end.len().saturating_sub(k));
    // The first line ends at a word, marked: the rest of the head is left out.
    let mut first = all(&t.head, r);
    first.truncate(1);
    if let Some(l) = first.first_mut().filter(|l| !l.ends_with('…')) {
        l.push('…');
    }
    let mut out = first;
    out.extend(
        end.into_iter()
            .enumerate()
            .map(|(i, l)| if i == 0 { format!("…{l}") } else { l }),
    );
    out
}

/// Where each sentence after the first starts in `t`, in bytes, first to last:
/// after `.`, `!` or `?` and a space, or after a full-width `。`, `！` or `？`, the
/// same ends as [`question`].
fn sentence_starts(t: &str) -> Vec<usize> {
    t.char_indices()
        .filter(|&(i, c)| {
            let after = &t[i + c.len_utf8()..];
            !after.trim().is_empty()
                && (matches!(c, '。' | '！' | '？')
                    || (matches!(c, '.' | '!' | '?') && after.starts_with(' ')))
        })
        .map(|(i, c)| i + c.len_utf8())
        .collect()
}

/// How many bytes of `head` its first line at `r` columns shows.
fn first_len(head: &str, r: usize) -> usize {
    crate::nav::wrap(head, r, usize::MAX)
        .first()
        .map_or(0, String::len)
}

/// A message that ends in a question, split before that last sentence: what comes
/// before it, and the question. A sentence ends at `.`, `!` or `?` and a space, or
/// at a full-width `。`, `！` or `？`.
fn question(t: &str) -> Option<(&str, &str)> {
    let t = t.trim_end();
    let body = t.strip_suffix('?').or_else(|| t.strip_suffix('？'))?;
    let start = body
        .char_indices()
        .rev()
        .find(|&(i, c)| {
            matches!(c, '。' | '！' | '？')
                || (matches!(c, '.' | '!' | '?') && body[i + c.len_utf8()..].starts_with(' '))
        })
        .map_or(0, |(i, c)| i + c.len_utf8());
    Some((t[..start].trim_end(), t[start..].trim_start()))
}

/// `s` on one line: whitespace runs, newlines included, as one space.
fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A dialog's choice row, which a blocked agent's header leaves out: one numbered
/// choice a row, with or without its cursor glyph (`1. Yes`,
/// `❯ 2. Yes, and don't ask again`, `3) No`), or the choices on one row, a bare
/// number before each (`1 yes   2 yes, and do not ask again   3 no`).
pub fn choice_row(line: &str) -> bool {
    let t = line
        .trim_start()
        .trim_start_matches(['❯', '›', '>', '●', '│'])
        .trim_start();
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    let listed = (1..=2).contains(&digits)
        && t[digits..]
            .strip_prefix(['.', ')'])
            .is_some_and(|rest| rest.starts_with(' '));
    listed || inline_choices(t)
}

/// Choices on one row, as a dialog lays them out: it starts with `1` and a label,
/// and each later choice is a number of one or two digits and its label, set off
/// from the one before by a gap of two or more spaces (`1 yes  2 always  3 no`). A
/// line of prose has single spaces between its words, so `1 file changed,
/// 2 insertions(+)` and `1 of 2 done` are not choices.
fn inline_choices(t: &str) -> bool {
    // A label: what follows a number and one space, never a space or a digit.
    let label = |r: &str| r.starts_with(|c: char| !c.is_whitespace() && !c.is_ascii_digit());
    let Some(first) = t.strip_prefix("1 ").filter(|r| label(r)) else {
        return false;
    };
    let b = first.as_bytes();
    let mut later = 0;
    let mut i = 0;
    while i + 1 < b.len() {
        if b[i] == b' ' && b[i + 1] == b' ' {
            let mut j = i;
            while j < b.len() && b[j] == b' ' {
                j += 1;
            }
            let digits = b[j..].iter().take_while(|c| c.is_ascii_digit()).count();
            // Spaces and digits are ASCII, so `j + digits` is a char boundary.
            if (1..=2).contains(&digits) && first[j + digits..].strip_prefix(' ').is_some_and(label)
            {
                later += 1;
            }
            i = j;
        } else {
            i += 1;
        }
    }
    later >= 1
}

/// Tells the float which pane to show, once the cursor has rested on a row for
/// [`SETTLE`]: fast moves tell it nothing, and only the last row is told. A row
/// already shown whose header changed (its state, its answer) is told at once: that
/// asks for no read of its own.
#[derive(Debug, Clone, Default)]
pub struct Debounce {
    /// The row the cursor rests on, not told yet, and since when.
    resting: Option<(Spot, Instant)>,
    /// What the float was told last.
    told: Option<Spot>,
}

impl Debounce {
    /// What to tell the float now, if anything, with the cursor's row `want` at
    /// `now`. `None` (a header row, a host that is down) tells nothing and keeps
    /// the float on what it shows.
    pub fn next(&mut self, want: Option<Spot>, now: Instant) -> Option<Spot> {
        let Some(want) = want else {
            self.resting = None;
            return None;
        };
        if self.told.as_ref().is_some_and(|t| t.pane == want.pane) {
            self.resting = None;
            if self.told.as_ref() == Some(&want) {
                return None;
            }
            self.told = Some(want.clone());
            return Some(want);
        }
        let since = match &self.resting {
            Some((r, at)) if r.pane == want.pane => *at,
            _ => now,
        };
        if now.saturating_duration_since(since) >= SETTLE {
            self.resting = None;
            self.told = Some(want.clone());
            return Some(want);
        }
        self.resting = Some((want, since));
        None
    }

    /// Whether a row is waiting out [`SETTLE`]: the loop wakes soon to tell it.
    pub const fn settling(&self) -> bool {
        self.resting.is_some()
    }

    /// The row the float shows is gone: it is told nothing until the cursor
    /// settles on a row again.
    pub fn gone(&mut self) {
        *self = Self::default();
    }

    /// What the float was told last.
    pub const fn told(&self) -> Option<&Spot> {
        self.told.as_ref()
    }

    /// The float closed: the next open starts over.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Where the float draws, for the multiplexer the nav runs in. Every call is quick
/// (one multiplexer command or one small file write) and made on the nav's thread:
/// only a toggle, a settled cursor or a header change makes one.
pub trait PeekHost {
    /// Open the float beside the nav, without moving focus. `Err` says why not.
    fn open(&mut self) -> Result<(), String>;
    /// Show `spot` in the open float; `None` when the row it shows is gone: the
    /// float stops reading that pane and says so.
    fn show(&mut self, spot: Option<&Spot>) -> Result<(), String>;
    /// Close the float, if it is open. Never fails: what is left closes itself once
    /// it finds the nav gone.
    fn close(&mut self);
}

/// How the nav's float is drawn here.
pub enum PeekMode {
    /// By the multiplexer, outside the nav: a pane or a layer.
    Host(Box<dyn PeekHost>),
    /// By the nav itself: beside its rows, or over them where it is narrow.
    Inline,
    /// Nowhere: why not, said when the toggle is pressed.
    Unavailable(String),
}

impl std::fmt::Debug for PeekMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Host(_) => f.write_str("Host"),
            Self::Inline => f.write_str("Inline"),
            Self::Unavailable(why) => write!(f, "Unavailable({why:?})"),
        }
    }
}

/// The plain text of styled screen lines.
pub fn plain(lines: &[crate::renderer::Styled]) -> Vec<String> {
    lines
        .iter()
        .map(|spans| spans.iter().map(|s| s.content.as_ref()).collect())
        .collect()
}

/// The float's lines below the header: the last `rows` lines of the screen, so the
/// prompt at the bottom of an agent's pane stays in view.
pub fn mirror_rows(screen: &[crate::renderer::Styled], rows: usize) -> &[crate::renderer::Styled] {
    // Trailing blank lines are the empty part of the screen, not output.
    let end = screen
        .iter()
        .rposition(|l| l.iter().any(|s| !s.content.trim().is_empty()))
        .map_or(0, |i| i + 1);
    &screen[end.saturating_sub(rows)..end]
}

/// What the float says when the row it showed is gone.
pub const GONE: &str = "that row is gone: move to another to see it here";

/// Whether `w` columns are enough for the nav and the float side by side in one
/// terminal (`--fake`): else the float replaces the rows, as on the phone.
pub const fn fits_beside(w: u16) -> bool {
    w >= BESIDE_MIN
}

/// The narrowest terminal that draws the nav and the float side by side.
pub const BESIDE_MIN: u16 = 80;

/// The nav's width beside the float in one terminal.
pub const NAV_COLS: u16 = 42;

#[cfg(test)]
mod tests;
