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
use tde_core::{EntityKind, Glyphs, ItemId, State};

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
    /// An agent's program (`claude`): its glyph and color are the nav row's
    /// ([`tde_core::Glyphs::agent_mark`]), not every agent's.
    pub program: Option<String>,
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
/// first line, then how it ends ([`said_lines`]). The answer always takes
/// [`ANSWER_LINES`] lines, blank ones under a short answer, so the mirror below
/// starts on the same row whichever row the cursor is on.
pub fn head_lines(
    head: &Head,
    g: impl Into<Glyphs>,
    screen: Option<&[String]>,
    w: usize,
) -> Vec<NavLine> {
    let g: Glyphs = g.into();
    let seg = |text: String, tone: Tone| Seg { text, tone };
    let tone = head.state.map_or(Tone::Muted, Tone::State);
    let mut right = Vec::new();
    if let Some(s) = head.state {
        right.push(seg(format!("{} ", s.name()), tone));
    }
    if !head.age.is_empty() {
        right.push(seg(head.age.clone(), Tone::Plain));
    }
    // A row with no state starts at its kind's glyph, flush with the rest. An
    // agent's is its program's, in the color the nav's row draws it in.
    let (kind_glyph, kind_color) = match (&head.program, head.kind) {
        (Some(p), EntityKind::Agent) => g.agent_mark(p),
        _ => (g.kind(head.kind), g.kind_color(head.kind)),
    };
    let glyph = head.state.map(|s| seg(format!("{} ", g.state(s)), tone));
    let mut out = vec![NavLine {
        left: glyph
            .into_iter()
            .chain([
                seg(format!("{kind_glyph} "), crate::nav::mark_tone(kind_color)),
                seg(head.name.clone(), Tone::Header),
            ])
            .collect(),
        right,
        ..NavLine::default()
    }];
    // The guide is muted; what an agent said is plain text, as legible as the
    // mirror under it. A placeholder (`⋯`, nothing said yet) stays muted, and so
    // does a shell's last lines: the mirror right under it shows them again.
    let quiet = matches!(head.answer, Answer::Pending | Answer::Nothing)
        || (head.kind != EntityKind::Agent && head.answer == Answer::Screen);
    let said_tone = if quiet { Tone::Muted } else { Tone::Plain };
    // Inline code and strong text in a said answer, carried from line to line, but
    // not across a gap: a line that follows something left out starts plain. For a
    // said answer [`said_lines`] says which lines do, so a reply that opens with a
    // `…` of its own keeps its span.
    let mut open = None;
    let mut guide = |(text, after_gap): (String, bool)| {
        if after_gap {
            open = None;
        }
        let mut left = vec![seg("│ ".to_owned(), Tone::Muted)];
        left.extend(styled(&text, said_tone, &mut open));
        NavLine {
            left,
            ..NavLine::default()
        }
    };
    let room = w.saturating_sub(2);
    let lines: Vec<(String, bool)> = match &head.answer {
        Answer::Said(t) => said_lines(
            &Words {
                head: mark(&t.head),
                tail: t.tail.as_deref().map(mark),
            },
            room,
        ),
        _ => cut_gaps(other_lines(head, screen, room)),
    };
    // A fixed height: the mirror under it stays put as the cursor moves between
    // rows whose answers take one line and three.
    let pad = ANSWER_LINES.saturating_sub(lines.len());
    out.extend(lines.into_iter().map(&mut guide));
    out.extend(std::iter::repeat_with(|| guide((String::new(), false))).take(pad));
    out.push(NavLine {
        left: vec![seg("─".repeat(w), Tone::Muted)],
        ..NavLine::default()
    });
    out
}

/// Each line with whether it follows a gap, for an answer that is not said:
/// where its text was cut, a line ending in `…` or opening with it.
fn cut_gaps(lines: Vec<String>) -> Vec<(String, bool)> {
    let mut cut = false;
    lines
        .into_iter()
        .map(|l| {
            let after_gap = cut || l.starts_with('…');
            cut = l.ends_with('…');
            (l, after_gap)
        })
        .collect()
}

/// The lines of an answer that is not [`Answer::Said`], in `room` columns.
fn other_lines(head: &Head, screen: Option<&[String]>, room: usize) -> Vec<String> {
    match &head.answer {
        // Read by said_lines.
        Answer::Said(_) => Vec::new(),
        // One line whatever it holds: a newline in a message never makes two.
        // Two lines at most, its end kept: a command's trailing flags matter.
        Answer::Asks(Some(q)) => asks_lines(q, room),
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
    }
}

/// Zero-width stand-ins for the markers of a span, so wrapping and cutting count
/// only what shows: open and close of inline code, then of strong text.
const CODE: (char, char) = ('\u{2060}', '\u{2061}');
const STRONG: (char, char) = ('\u{2062}', '\u{2063}');

fn is_mark(c: char) -> bool {
    [CODE.0, CODE.1, STRONG.0, STRONG.1].contains(&c)
}

/// `text` with its inline code and `**strong**` spans (as [`highlight::prose`]
/// reads them) wrapped in zero-width marks, their backticks and asterisks gone. An
/// unmatched backtick, an empty span and a mark already in `text` stay literal.
fn mark(text: &str) -> String {
    use crate::highlight::Class;
    let clean: String = text.chars().filter(|c| !is_mark(*c)).collect();
    let runs = crate::highlight::prose(std::slice::from_ref(&clean))
        .pop()
        .unwrap_or_default();
    let mut out = String::new();
    for (class, t) in runs {
        let span = match class {
            Some(Class::String) => t
                .strip_prefix('`')
                .and_then(|r| r.strip_suffix('`'))
                .map(|i| (i, CODE)),
            Some(Class::Strong) => t
                .strip_prefix("**")
                .and_then(|r| r.strip_suffix("**"))
                .map(|i| (i, STRONG)),
            _ => None,
        };
        match span {
            Some((inner, (open, close))) if !inner.is_empty() => {
                out.push(open);
                out.push_str(inner);
                out.push(close);
            }
            _ => out.push_str(&t),
        }
    }
    out
}

/// One wrapped line as segments: plain in `tone`, code and strong in their class.
/// `open` is the span the line starts in. A line that meets a close before any open
/// starts inside that span (a wrap or a gap cut its opening off); one with no mark
/// carries the previous line's span.
fn styled(line: &str, tone: Tone, open: &mut Option<crate::highlight::Class>) -> Vec<Seg> {
    use crate::highlight::Class;
    let class_of = |c: char| {
        if c == CODE.0 || c == CODE.1 {
            Class::String
        } else {
            Class::Strong
        }
    };
    if let Some(c) = line
        .chars()
        .find(|c| is_mark(*c))
        .filter(|c| *c == CODE.1 || *c == STRONG.1)
    {
        *open = Some(class_of(c));
    }
    let mut out = Vec::new();
    let mut text = String::new();
    let flush = |text: &mut String, open: &Option<Class>, out: &mut Vec<Seg>| {
        if !text.is_empty() {
            out.push(Seg {
                text: std::mem::take(text),
                tone: open.map_or(tone, Tone::Syntax),
            });
        }
    };
    for c in line.chars() {
        if is_mark(c) {
            flush(&mut text, open, &mut out);
            *open = (c == CODE.0 || c == STRONG.0).then(|| class_of(c));
        } else {
            text.push(c);
        }
    }
    flush(&mut text, open, &mut out);
    if out.is_empty() {
        out.push(Seg {
            text: String::new(),
            tone,
        });
    }
    out
}

/// A said answer in at most [`ANSWER_LINES`] lines of `room` columns. One that fits
/// shows whole. A longer one shows its first line, then its ending: the last lines,
/// or, when it ends in a question, that question (with the line before it when the
/// question takes one line). The ending never repeats the first line.
///
/// One `…` marks one gap: it opens the ending when something between the first line
/// and the ending is left out, and there is none when nothing is. A question longer
/// than the lines left keeps its start and its end, the middle cut: its start says
/// what is asked, its end is the `?` to answer.
fn said_lines(t: &Words, room: usize) -> Vec<(String, bool)> {
    // Each line with whether it was cut: a word longer than the line.
    let all = |s: &str, r: usize| wrap_cut(s, r);
    let text = |ls: &[(String, bool)]| ls.iter().map(|l| l.0.clone()).collect::<Vec<_>>();
    if t.tail.is_none() {
        let whole = all(&t.head, room);
        if whole.len() <= ANSWER_LINES {
            return after_cuts(whole, None);
        }
    }
    let ending = t.tail.as_deref().unwrap_or(&t.head);
    let k = ANSWER_LINES - 1;
    // One column for the `…` that marks what is left out.
    let r = room.saturating_sub(1).max(1);
    let first_len = first_len(&t.head, r);
    let mut end = match question(ending) {
        // With no tail, a question that starts on the first line has its start
        // shown already: its last lines, after that first line.
        Some((_, q)) if t.tail.is_none() && ending.trim_end().len() - q.len() < first_len => {
            all(ending[first_len..].trim(), r)
        }
        Some((before, q)) => {
            let mut q = all(q, r);
            if q.len() > k {
                // Its start, then its end: the middle is what is left out. Its
                // first line may carry a `…` at each end: one column less.
                let last = q.pop().unwrap_or_default();
                q = all(text(&q).join(" ").as_str(), r.saturating_sub(1).max(1));
                q.truncate(k.saturating_sub(1));
                if let Some(l) = q.last_mut() {
                    if !l.0.ends_with('…') {
                        l.0.push('…');
                    }
                    // The middle is left out after it.
                    l.1 = true;
                }
                q.push(last);
            }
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
            .filter(|&i| t.tail.is_some() || i >= first_len)
            .map(|i| all(ending[i..].trim_start(), r))
            .find(|l| l.len() <= k)
            .unwrap_or_else(|| all(ending, r)),
    };
    let end = end.split_off(end.len().saturating_sub(k));
    let mut first = all(&t.head, r);
    first.truncate(1);
    // A gap: a tail is never next to the head, and with no tail, what of the head
    // lies between its first line and the ending.
    let gap = t.tail.is_some() || {
        let bare = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        let opens = end.first().map_or("", |l| l.0.trim_end_matches('…'));
        !bare(&t.head[first_len..]).starts_with(&bare(opens))
    };
    // A first line cut inside a word already marks the gap.
    let marked = first.first().is_some_and(|l| l.0.ends_with('…'));
    let at = first.len();
    let mut out = first;
    out.extend(end.into_iter().enumerate().map(|(i, (l, c))| {
        if i == 0 && gap && !marked && !l.starts_with('…') {
            (format!("…{l}"), c)
        } else {
            (l, c)
        }
    }));
    after_cuts(out, gap.then_some(at))
}

/// Lines with whether each was cut, as lines with whether each follows a gap: the
/// line after a cut one, and the line at `gap`, the ending after what is left out.
fn after_cuts(lines: Vec<(String, bool)>, gap: Option<usize>) -> Vec<(String, bool)> {
    let mut cut = false;
    lines
        .into_iter()
        .enumerate()
        .map(|(i, (l, c))| {
            let after = cut || gap == Some(i);
            cut = c;
            (l, after)
        })
        .collect()
}

/// [`crate::nav::wrap`] with no line limit, each line with whether it was cut: only
/// a word longer than `w` is.
fn wrap_cut(text: &str, w: usize) -> Vec<(String, bool)> {
    use unicode_width::UnicodeWidthStr;
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        let next = if cur.is_empty() {
            word.to_owned()
        } else {
            format!("{cur} {word}")
        };
        if next.width() <= w || cur.is_empty() {
            cur = next;
        } else {
            lines.push(std::mem::take(&mut cur));
            cur = word.to_owned();
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
        .into_iter()
        .map(|l| {
            let cut = l.width() > w;
            (crate::nav::cut(&l, w), cut)
        })
        .collect()
}

/// Whether `c`, at byte `i` of `t`, ends a sentence: `.`, `!` or `?` and a space,
/// with closing quotes or brackets between (`?) `, `?" `), or a full-width `。`,
/// `！` or `？`. A `.` after a version (`v2. `), a bare
/// number (`step 3. `) or a common abbreviation (`e.g. `, `i.e. `, `vs. `) ends
/// nothing; after a hash that ends in a digit (`abc123. `) it does.
fn ends_sentence(t: &str, i: usize, c: char) -> bool {
    if matches!(c, '。' | '！' | '？') {
        return true;
    }
    if !matches!(c, '.' | '!' | '?') {
        return false;
    }
    let after = t[i + c.len_utf8()..].trim_start_matches(closer);
    if !after.starts_with(char::is_whitespace) {
        return false;
    }
    if c != '.' {
        return true;
    }
    let word = t[..i]
        .rsplit(char::is_whitespace)
        .next()
        .unwrap_or_default()
        .trim_start_matches(['(', '"', '\'', '“', '‘'])
        .to_ascii_lowercase();
    // A version (`v2`) or a list number (`3`), never a hash that ends in a digit.
    let numbered = |w: &str| !w.is_empty() && w.bytes().all(|b| b.is_ascii_digit());
    let version = word
        .strip_prefix('v')
        .is_some_and(|n| numbered(n.split('.').next().unwrap_or_default()));
    !(numbered(&word) || version || ABBREVIATIONS.contains(&word.as_str()))
}

/// Words that end in a `.` that ends no sentence: [`ends_sentence`].
const ABBREVIATIONS: &[&str] = &[
    "e.g", "i.e", "vs", "cf", "approx", "mr", "mrs", "ms", "dr", "fig",
];

/// What may follow the mark that ends a sentence: a closing quote or bracket.
fn closer(c: char) -> bool {
    is_mark(c)
        || matches!(
            c,
            ')' | ']' | '}' | '"' | '\'' | '”' | '’' | '»' | '」' | '』' | '）'
        )
}

/// What may trail a question after its `?`: a closing quote or bracket, an emoji
/// and its joiners, or a space between them (`?)`, `?"`, `? 🎉`).
fn trails_question(c: char) -> bool {
    closer(c)
        || c.is_whitespace()
        // Emoji: pictographs, the symbol blocks, joiners and variation selectors.
        // A dash, a rule or an arrow (the dingbat arrows from U+2794 on) is not an
        // emoji: `Why? —` asks nothing.
        || matches!(
            u32::from(c),
            0x1F000..=0x1FAFF | 0x2600..=0x2793 | 0x2B50 | 0x2B55 | 0x200D | 0xFE0E | 0xFE0F
        )
}

/// Where each sentence after the first starts in `t`, in bytes, first to last
/// ([`ends_sentence`]).
fn sentence_starts(t: &str) -> Vec<usize> {
    t.char_indices()
        .filter(|&(i, c)| ends_sentence(t, i, c))
        .map(|(i, c)| {
            let rest = &t[i + c.len_utf8()..];
            t.len() - rest.trim_start_matches(closer).len()
        })
        .filter(|&i| !t[i..].trim().is_empty())
        .collect()
}

/// How many bytes of `head` its first line at `r` columns shows, in `head`'s own
/// bytes: the end of the last word that line holds. [`crate::nav::wrap`] joins
/// words with one space, so its own lengths are not `head`'s.
fn first_len(head: &str, r: usize) -> usize {
    let words = crate::nav::wrap(head, r, usize::MAX)
        .first()
        .map_or(0, |l| l.split_whitespace().count());
    let mut end = 0;
    let mut rest = head;
    for _ in 0..words {
        let start = rest.len() - rest.trim_start().len();
        let word = rest[start..]
            .find(char::is_whitespace)
            .unwrap_or(rest.len() - start);
        end += start + word;
        rest = &head[end..];
    }
    end
}

/// Whether a said answer ends in a question: what the stalled row's card says
/// instead of `quiet`.
pub fn asks(t: &Words) -> bool {
    // Read as the header does: a `?` may be closed by a code or strong mark.
    question(&mark(t.tail.as_deref().unwrap_or(&t.head))).is_some()
}

/// A message that ends in a question, split before that last sentence: what comes
/// before it, and the question ([`ends_sentence`]). The question may trail closing
/// quotes, brackets or emoji (`…next?)`, `Push it? 🚀`).
fn question(t: &str) -> Option<(&str, &str)> {
    let t = t.trim_end();
    let body = t.trim_end_matches(trails_question);
    let body = body.strip_suffix('?').or_else(|| body.strip_suffix('？'))?;
    let start = body
        .char_indices()
        .rev()
        .find(|&(i, c)| ends_sentence(body, i, c))
        .map_or(0, |(i, c)| {
            let rest = &body[i + c.len_utf8()..];
            body.len() - rest.trim_start_matches(closer).len()
        });
    Some((t[..start].trim_end(), t[start..].trim_start()))
}

/// A blocked agent's question in at most two lines of `room` columns: whole when it
/// fits, else its start and its end with the middle cut, so a command's trailing
/// flags survive (`… --no-cache`).
fn asks_lines(q: &str, room: usize) -> Vec<String> {
    let q = one_line(q);
    if room < 2 {
        return vec![crate::nav::cut(&q, room)];
    }
    let lines = crate::nav::wrap(&q, room, usize::MAX);
    if lines.len() <= 2 {
        return lines;
    }
    let first = lines[0].clone();
    // The end: as many of its last words as fit after the `…`, else its last chars,
    // never a word the first line holds.
    let shown = first
        .trim_end_matches('…')
        .split_whitespace()
        .count()
        .max(1);
    let words: Vec<&str> = q.split_whitespace().skip(shown).collect();
    let mut end = String::new();
    for w in words.iter().rev() {
        let next = if end.is_empty() {
            (*w).to_owned()
        } else {
            format!("{w} {end}")
        };
        if unicode_width::UnicodeWidthStr::width(next.as_str()) + 1 > room {
            break;
        }
        end = next;
    }
    if end.is_empty() {
        let mut used = 0;
        let mut at = q.len();
        for (i, c) in q.char_indices().rev() {
            used += unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
            if used + 1 > room {
                break;
            }
            at = i;
        }
        end = q[at..].to_owned();
    }
    // A first line cut inside its word already marks the gap.
    let mark = if first.ends_with('…') { "" } else { "…" };
    vec![first, format!("{mark}{end}")]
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

/// Choices on one row, as a dialog lays them out: the row splits at its gaps (two
/// or more spaces) into parts, and two or more of them in a row, from the first,
/// are a number and one space and its label, numbered `1`, `2`, `3` … in turn
/// (`1 yes  2 always  3 no`). A cursor glyph may stand before any of them
/// (`❯ 2 No`), a box's edge after the row (`│`), and a hint after the last choice
/// (`(esc to cancel)`). The last choice's label never holds the next number and a
/// word (`1 yes  2 no 3 x` is no dialog's), though an earlier one may
/// (`1 Retry 2 times  2 Skip`). A line of prose has single spaces between its
/// words, so `1 file changed, 2 insertions(+)` and `1 of 2 done` are not choices,
/// and a table's numbered columns (`1 alice    20 dev`) do not count from 1 in
/// turn.
fn inline_choices(t: &str) -> bool {
    // A label: what follows a number and one space, never a space or a digit.
    let label = |r: &str| r.starts_with(|c: char| !c.is_whitespace() && !c.is_ascii_digit());
    let parts: Vec<&str> = t
        .trim_end()
        .trim_end_matches('│')
        .split("  ")
        .map(|p| p.trim().trim_start_matches(['❯', '›', '>', '●']).trim())
        .filter(|p| !p.is_empty())
        .collect();
    let mut n = 0;
    for p in &parts {
        match p.strip_prefix(&format!("{} ", n + 1)) {
            Some(rest) if label(rest) => n += 1,
            // A hint after the choices ends them; anything before them is no row.
            _ => break,
        }
    }
    if n < 2 {
        return false;
    }
    // The last choice's label running on into the next number: `2 no 3 x`.
    let last = parts[n - 1];
    let next = format!(" {} ", n + 1);
    !last
        .match_indices(&next)
        .any(|(i, m)| label(&last[i + m.len()..]))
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
