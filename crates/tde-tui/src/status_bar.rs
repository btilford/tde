//! The status bar (surface P3, decisions 45 and P3): one line for a TDE block at the
//! bottom of the window, printed by `tde status --line`.
//!
//! ```text
//!  ◆ Move v1 handlers to v2 routes │ MR !42 ✓ │ stack 2/3 │ ✓ health   quota ████░░░░ 62% 4h12m │ ? 2 need you
//! ```
//!
//! [`Bar`] is what the line says: the focused work item, its MR and pipeline, its
//! stack position, its environment links, health and quota, and how many things need
//! you. [`fit`] lays it out in a width, as styled [`Span`]s with theme [`Tone`]s:
//!
//! - Segments run from the left; quota and `? N need you` sit at the far right.
//! - An absent segment takes no space and leaves no separator.
//! - As the width shrinks the work item title shortens with `…` first, then segments
//!   drop in the story's order: environment links, health, stack, then the quota bar
//!   (its percent stays). Past those, labels shorten and the rest goes, see
//!   [`STAGES`]. `? N need you` never drops, and stays far right.
//!
//! Nothing here prints or talks to a multiplexer: the bar never sets the tmux or Rex
//! status line (decision 45).

use tde_core::{EntityKind, IconSet, RefGroup, State, WorkItem};
use unicode_width::{UnicodeWidthChar as _, UnicodeWidthStr as _};

/// The MR (or PR) and pipeline of the work item.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Code {
    /// The change request's kind and id, for example `("MR", "!42")`.
    pub change: Option<(String, String)>,
    /// Whether it is green: the pipeline's state when there is one, else the MR's.
    pub ok: Option<bool>,
    /// The work item has a pipeline link.
    pub pipeline: bool,
}

/// One environment link, for example `local :3000` or `stage ↗`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvLink {
    /// What the bar shows.
    pub text: String,
}

/// The health segment: a check of the thing being worked on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Health {
    /// Healthy or not.
    pub ok: bool,
    /// What it says, for example `health`.
    pub label: String,
}

/// The agent quota: how much of the limit is used, and when it resets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quota {
    /// Used, 0 to 100.
    pub percent: u8,
    /// Seconds until the limit resets.
    pub resets_in: Option<i64>,
}

/// Everything the bar can show. Every segment but the need-you count is optional.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bar {
    /// The focused work item's title.
    pub work: Option<String>,
    /// Its MR and pipeline.
    pub code: Option<Code>,
    /// Its stack position: the branch's place and the stack's length.
    pub stack: Option<(usize, usize)>,
    /// Its environment links.
    pub envs: Vec<EnvLink>,
    /// Health.
    pub health: Option<Health>,
    /// Quota.
    pub quota: Option<Quota>,
    /// How many things need you, the nav's count (decision P10).
    pub need_you: usize,
}

impl Bar {
    /// The work item's segments: its title, MR and pipeline (links in
    /// [`RefGroup::Code`] labelled `MR …`, `PR …` and `pipeline …`), a `stack …`
    /// link's `2/3` detail, and its environment links that are not down.
    pub fn from_work(work: &WorkItem) -> Self {
        let code_refs = || work.links.iter().filter(|r| r.group == RefGroup::Code);
        let change = code_refs().find_map(|r| {
            let mut words = r.label.split_whitespace();
            let kind = words.next()?;
            let id = words.next()?;
            matches!(kind, "MR" | "PR").then(|| ((kind.to_owned(), id.to_owned()), r.ok))
        });
        let pipeline = code_refs().find(|r| r.label.starts_with("pipeline"));
        let code = (change.is_some() || pipeline.is_some()).then(|| Code {
            ok: pipeline.map_or_else(|| change.as_ref().and_then(|c| c.1), |p| p.ok),
            change: change.map(|c| c.0),
            pipeline: pipeline.is_some(),
        });
        let stack = code_refs()
            .filter(|r| r.label.starts_with("stack"))
            .find_map(|r| parse_position(r.detail.as_deref()?));
        let envs = work
            .links
            .iter()
            .filter(|r| r.group == RefGroup::Environments && r.ok != Some(false))
            .map(|r| EnvLink {
                text: env_text(&r.label, r.detail.as_deref()),
            })
            .collect();
        Self {
            work: Some(work.title.clone()),
            code,
            stack,
            envs,
            ..Self::default()
        }
    }
}

/// `2/3` as `(2, 3)`.
fn parse_position(s: &str) -> Option<(usize, usize)> {
    let (a, b) = s.trim().split_once('/')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

/// `local` at `localhost:3000` is `local :3000`; a detail that already names the
/// link (`stage ↗`) stands for it.
fn env_text(label: &str, detail: Option<&str>) -> String {
    match detail {
        None => label.to_owned(),
        Some(d) if d == label || d.starts_with(&format!("{label} ")) => d.to_owned(),
        Some(d) => {
            let d = d.strip_prefix("localhost").unwrap_or(d);
            format!("{label} {d}")
        }
    }
}

/// How a span is drawn: a theme token, picked by the printer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// The default foreground.
    Plain,
    /// `text.muted`: separators and labels.
    Muted,
    /// `accent`: the work item glyph.
    Accent,
    /// `status.done`: a green check.
    Good,
    /// `status.error`: a red one.
    Bad,
    /// `status.blocked`: something needs you.
    Attention,
}

/// A run of text in one tone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    /// The text.
    pub text: String,
    /// Its tone.
    pub tone: Tone,
}

impl Span {
    fn new(text: impl Into<String>, tone: Tone) -> Self {
        Self {
            text: text.into(),
            tone,
        }
    }
}

/// The glyphs of an icon set the bar draws with.
#[derive(Debug, Clone, Copy)]
struct Glyphs {
    work: &'static str,
    good: &'static str,
    bad: &'static str,
    sep: &'static str,
    full: &'static str,
    empty: &'static str,
    ellipsis: &'static str,
}

impl Glyphs {
    const fn of(set: IconSet) -> Self {
        let ascii = matches!(set, IconSet::Ascii);
        Self {
            work: match set {
                IconSet::Unicode => "◆",
                _ => set.kind(EntityKind::WorkItem),
            },
            good: set.state(State::Done),
            bad: set.state(State::Error),
            sep: if ascii { "|" } else { "│" },
            full: if ascii { "#" } else { "█" },
            empty: if ascii { "-" } else { "░" },
            ellipsis: if ascii { "..." } else { "…" },
        }
    }
}

/// One step of the shrink order: what the line keeps at it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stage {
    /// Environment links.
    pub envs: bool,
    /// Health.
    pub health: bool,
    /// Stack position.
    pub stack: bool,
    /// The quota's bar (the percent is [`Stage::quota`]).
    pub quota_bar: bool,
    /// Long labels: `MR !42 ✓ pipeline`, `stack 2/3`, `quota`, `resets 4h12m`.
    /// Medium ones (`MR !42 ✓`, `4h12m`) while `false` and [`Stage::short`] is too.
    pub long: bool,
    /// Short labels: `!42 ✓`, `2/3`, no `quota` word.
    pub short: bool,
    /// The quota's reset time.
    pub reset: bool,
    /// The fewest columns the title may shorten to here, `None` once it is gone.
    pub title_min: Option<usize>,
    /// The work item's glyph and MR.
    pub code: bool,
    /// The quota percent.
    pub quota: bool,
    /// `? N need you`, else `? N`.
    pub need_long: bool,
}

/// The fewest columns the title shortens to before a segment drops.
pub const TITLE_MIN: usize = 24;

const FULL: Stage = Stage {
    envs: true,
    health: true,
    stack: true,
    quota_bar: true,
    long: true,
    short: false,
    reset: true,
    title_min: Some(TITLE_MIN),
    code: true,
    quota: true,
    need_long: true,
};

/// The shrink order. Each stage keeps less than the one before; [`fit`] takes the
/// first one that fits, shortening the title down to its `title_min` first. The
/// first five steps are the story's: long labels, then environment links, health,
/// stack and the quota bar drop.
pub const STAGES: [Stage; 13] = {
    let s0 = FULL;
    let s1 = Stage { long: false, ..s0 };
    let s2 = Stage { envs: false, ..s1 };
    let s3 = Stage {
        health: false,
        ..s2
    };
    let s4 = Stage { stack: false, ..s3 };
    let s5 = Stage {
        quota_bar: false,
        ..s4
    };
    let s6 = Stage { short: true, ..s5 };
    let s7 = Stage { reset: false, ..s6 };
    let s8 = Stage {
        title_min: Some(8),
        ..s7
    };
    let s9 = Stage {
        title_min: None,
        ..s8
    };
    let s10 = Stage { quota: false, ..s9 };
    let s11 = Stage { code: false, ..s10 };
    let s12 = Stage {
        need_long: false,
        ..s11
    };
    [s0, s1, s2, s3, s4, s5, s6, s7, s8, s9, s10, s11, s12]
};

/// Cells of the quota bar.
const BAR_CELLS: usize = 8;

/// `4h12m`, `12m`, `2d3h`.
pub fn duration(secs: i64) -> String {
    let m = secs.max(0) / 60;
    let (d, h, m) = (m / 1440, (m / 60) % 24, m % 60);
    match (d, h) {
        (0, 0) => format!("{m}m"),
        (0, h) => format!("{h}h{m:02}m"),
        (d, h) => format!("{d}d{h}h"),
    }
}

fn width(spans: &[Span]) -> usize {
    spans.iter().map(|s| s.text.width()).sum()
}

/// `text` in at most `w` columns, cut with `ellipsis` when it is longer.
fn shorten(text: &str, w: usize, ellipsis: &str) -> String {
    if text.width() <= w {
        return text.to_owned();
    }
    let room = w.saturating_sub(ellipsis.width());
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let cw = c.width().unwrap_or(0);
        if used + cw > room {
            break;
        }
        used += cw;
        out.push(c);
    }
    let out = out.trim_end().to_owned();
    if w >= ellipsis.width() {
        out + ellipsis
    } else {
        out
    }
}

/// The segments of `bar` at `stage`, left and right, with a placeholder title (its
/// text is filled in by [`fit`]). A segment is a list of spans.
fn segments(bar: &Bar, stage: &Stage, g: Glyphs) -> (Vec<Vec<Span>>, Vec<Vec<Span>>) {
    let mut left = Vec::new();
    let check = |ok: Option<bool>| match ok {
        Some(true) => Some(Span::new(g.good, Tone::Good)),
        Some(false) => Some(Span::new(g.bad, Tone::Bad)),
        None => None,
    };
    if bar.work.is_some() && (stage.code || stage.title_min.is_some()) {
        let mut s = vec![Span::new(g.work, Tone::Accent)];
        if stage.title_min.is_some() {
            // The title: replaced by `fit` once it knows the room.
            s.push(Span::new(" ", Tone::Plain));
            s.push(Span::new(String::new(), Tone::Plain));
        }
        left.push(s);
    }
    if stage.code
        && let Some(c) = &bar.code
    {
        let mut s = Vec::new();
        if let Some((kind, id)) = &c.change {
            let text = if stage.short {
                id.clone()
            } else {
                format!("{kind} {id}")
            };
            s.push(Span::new(text, Tone::Plain));
            if let Some(ok) = check(c.ok) {
                s.push(Span::new(" ", Tone::Plain));
                s.push(ok);
            }
            if c.pipeline && stage.long {
                s.push(Span::new(" pipeline", Tone::Muted));
            }
        } else if let Some(ok) = check(c.ok) {
            s.push(ok);
            s.push(Span::new(" pipeline", Tone::Muted));
        }
        if !s.is_empty() {
            left.push(s);
        }
    }
    if stage.stack
        && let Some((at, of)) = bar.stack
    {
        let mut s = Vec::new();
        if !stage.short {
            s.push(Span::new("stack ", Tone::Muted));
        }
        s.push(Span::new(format!("{at}/{of}"), Tone::Plain));
        left.push(s);
    }
    if stage.envs && !bar.envs.is_empty() {
        let text = bar
            .envs
            .iter()
            .map(|e| e.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        left.push(vec![Span::new(text, Tone::Plain)]);
    }
    if stage.health
        && let Some(h) = &bar.health
    {
        left.push(vec![
            check(Some(h.ok)).unwrap_or_else(|| Span::new("", Tone::Plain)),
            Span::new(format!(" {}", h.label), Tone::Plain),
        ]);
    }
    let mut right = Vec::new();
    if stage.quota
        && let Some(q) = bar.quota
    {
        let mut s = Vec::new();
        let mut words: Vec<Span> = Vec::new();
        if !stage.short {
            words.push(Span::new("quota", Tone::Muted));
        }
        if stage.quota_bar {
            let filled = (usize::from(q.percent.min(100)) * BAR_CELLS + 50) / 100;
            words.push(Span::new(
                format!(
                    "{}{}",
                    g.full.repeat(filled),
                    g.empty.repeat(BAR_CELLS - filled)
                ),
                if q.percent >= 90 {
                    Tone::Bad
                } else {
                    Tone::Plain
                },
            ));
        }
        words.push(Span::new(format!("{}%", q.percent), Tone::Plain));
        if stage.reset
            && let Some(r) = q.resets_in
        {
            let text = if stage.long {
                format!("resets {}", duration(r))
            } else {
                duration(r)
            };
            words.push(Span::new(text, Tone::Muted));
        }
        for (i, w) in words.into_iter().enumerate() {
            if i > 0 {
                s.push(Span::new(" ", Tone::Plain));
            }
            s.push(w);
        }
        right.push(s);
    }
    let n = bar.need_you;
    let text = if stage.need_long {
        format!("? {n} need you")
    } else {
        format!("? {n}")
    };
    right.push(vec![Span::new(
        text,
        if n > 0 { Tone::Attention } else { Tone::Muted },
    )]);
    (left, right)
}

/// `parts` joined with ` │ `.
fn join(parts: Vec<Vec<Span>>, g: Glyphs) -> Vec<Span> {
    let mut out = Vec::new();
    for (i, p) in parts.into_iter().enumerate() {
        if i > 0 {
            out.push(Span::new(format!(" {} ", g.sep), Tone::Muted));
        }
        out.extend(p);
    }
    out
}

/// `bar` laid out in exactly `w` columns (fewer only when even `? N` does not fit):
/// a one-column margin at each end, the left segments, a gap, then the right ones.
pub fn fit(bar: &Bar, w: usize, set: IconSet) -> Vec<Span> {
    let g = Glyphs::of(set);
    for stage in &STAGES {
        let (left, right) = segments(bar, stage, g);
        let mut left = join(left, g);
        let right = join(right, g);
        // Margins, and a gap of two between the sides when there is a left one.
        let gap = if left.is_empty() { 0 } else { 2 };
        let fixed = width(&left) + width(&right) + gap + 2;
        let title = bar.work.as_deref().filter(|_| stage.title_min.is_some());
        let title_w = match title {
            Some(t) => {
                let room = w.saturating_sub(fixed);
                let min = stage.title_min.unwrap_or(0).min(t.width());
                if room < min {
                    continue;
                }
                let t = shorten(t, room, g.ellipsis);
                let tw = t.width();
                if let Some(s) = left.get_mut(2) {
                    s.text = t;
                }
                tw
            }
            None if fixed > w => continue,
            None => 0,
        };
        let pad = w - fixed - title_w + gap;
        let mut out = vec![Span::new(" ", Tone::Plain)];
        out.extend(left);
        out.push(Span::new(" ".repeat(pad), Tone::Plain));
        out.extend(right);
        out.push(Span::new(" ", Tone::Plain));
        return out;
    }
    // Narrower than ` ? N `: as much of `? N` as fits.
    let n = bar.need_you;
    let text = shorten(&format!("? {n}"), w, "");
    vec![Span::new(
        text,
        if n > 0 { Tone::Attention } else { Tone::Muted },
    )]
}

/// The spans' text, unstyled.
pub fn plain(spans: &[Span]) -> String {
    spans.iter().map(|s| s.text.as_str()).collect()
}

#[cfg(test)]
mod tests;
