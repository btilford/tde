//! The status bar (surface P3, decisions 45 and P3): one line for a TDE block at the
//! bottom of the window, printed by `tde status --line`.
//!
//! ```text
//!  ▤ Move v1 handlers to v2 routes │ MR !42 ✓ │ stack 2/3 │ ✓ health   quota █████░░░ 62% 4h12m │  ? 2 need you
//! ```
//!
//! [`Bar`] is what the line says: the focused work item, its MR and pipeline, its
//! stack position, its environment links, health and quota, and how many things need
//! you. [`fit`] lays it out in a width, as styled [`Span`]s with theme [`Tone`]s:
//!
//! - Segments run from the left; quota, a suggested action (`! review · agent.done ·
//!   api`, which `prefix a !` runs) and `? N need you` sit at the far right.
//! - An absent segment takes no space and leaves no separator.
//! - As the width shrinks the work item title shortens with `…` first and labels
//!   shorten (`!42 ✓`, `2/3`, a quota glyph for the word), then segments drop in the
//!   story's order: environment links, health, stack, then the quota bar (its
//!   percent stays). Past those the rest goes, see [`stages`]. `? N need you` never
//!   drops, and stays far right.
//! - Every text from a source has its control characters made spaces
//!   ([`Bar::sanitized`]): a title cannot break the line or reach the terminal as
//!   an escape sequence.
//!
//! Nothing here prints or talks to a multiplexer: the bar never sets the tmux or Rex
//! status line (decision 45).

use tde_core::text::clean_line as clean;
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
    /// How long you kept an agent waiting today, seconds: in `--json`, not drawn yet.
    pub blocked_today: Option<i64>,
    /// The newest suggested action (`on:`), which `prefix a !` runs: `! review ·
    /// agent.done · api` beside the count, `! review` when short.
    pub suggestion: Option<tde_core::custom_actions::suggest::Suggestion>,
}

impl Bar {
    /// Whether the bar has nothing but its need-you count to say.
    pub fn only_counts(&self) -> bool {
        self.work.is_none()
            && self.code.is_none()
            && self.stack.is_none()
            && self.envs.is_empty()
            && self.health.is_none()
            && self.quota.is_none()
    }

    /// The work item's segments: its title (none when blank), MR and pipeline (links
    /// in [`RefGroup::Code`] labelled `MR …`, `PR …` and `pipeline …`), a `stack …`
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
        .sanitized()
    }

    /// Give the bar a change request when it has none: git-spice's id for the
    /// branch (`!36` is an MR, `#12` a PR).
    pub fn or_change(&mut self, id: &str) {
        if self.code.as_ref().is_some_and(|c| c.change.is_some()) {
            return;
        }
        let kind = if id.starts_with('!') { "MR" } else { "PR" };
        let code = self.code.get_or_insert_with(Code::default);
        code.change = Some((kind.to_owned(), id.to_owned()));
        *self = std::mem::take(self).sanitized();
    }

    /// The bar with every text's control characters made spaces, and a title that
    /// is blank taken as none. [`fit`] lays out only this form.
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.work = self
            .work
            .map(|t| clean(&t))
            .filter(|t| !t.trim().is_empty());
        if let Some(c) = &mut self.code {
            c.change = c
                .change
                .take()
                .map(|(k, i)| (clean(&k), clean(&i)))
                .filter(|(_, i)| !i.trim().is_empty());
        }
        for e in &mut self.envs {
            e.text = clean(&e.text);
        }
        self.envs.retain(|e| !e.text.trim().is_empty());
        if let Some(h) = &mut self.health {
            h.label = clean(&h.label);
        }
        if let Some(s) = &mut self.suggestion {
            s.shown = clean(&s.shown);
        }
        self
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
    /// `text.muted`: labels, a quota well under its limit.
    Muted,
    /// `text.faint`: the separators between segments, decoration only.
    Faint,
    /// `accent`: the work item glyph.
    Accent,
    /// `status.done`: a green check.
    Good,
    /// `status.warn`: a quota getting close (75 to 89%).
    Warn,
    /// `status.error`: a red check, a quota at 90% or more.
    Bad,
    /// `status.blocked`, reversed: the `? N need you` chip while N > 0.
    Chip,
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
    ascii: bool,
    work: &'static str,
    good: &'static str,
    bad: &'static str,
    /// What leads `N need you`: the set's blocked state glyph, so the count wears
    /// the same mark as the agents it counts.
    blocked: &'static str,
    quota: &'static str,
    reset: &'static str,
    sep: &'static str,
    env_sep: &'static str,
    full: &'static str,
    empty: &'static str,
    ellipsis: &'static str,
}

impl Glyphs {
    fn of(g: tde_core::Glyphs) -> Self {
        let set = g.set();
        let ascii = matches!(set, IconSet::Ascii);
        Self {
            ascii,
            work: g.kind(EntityKind::WorkItem),
            good: g.state(State::Done),
            bad: g.state(State::Error),
            blocked: g.state(State::Blocked),
            quota: match set {
                IconSet::Nerd => "\u{f0e4}", // nf-fa-gauge (tachometer)
                IconSet::Unicode => "◔",
                IconSet::Ascii => "Q",
            },
            // The reset time's label, the same at every width: `↻4h12m`.
            reset: if ascii { "~" } else { "↻" },
            sep: if ascii { "|" } else { "│" },
            env_sep: if ascii { ", " } else { " · " },
            full: if ascii { "#" } else { "█" },
            empty: if ascii { "-" } else { "░" },
            ellipsis: if ascii { "..." } else { "…" },
        }
    }

    /// An environment link's text in this set: `↗` is `^` in ASCII.
    fn env(self, text: &str) -> String {
        if self.ascii {
            text.replace('↗', "^")
        } else {
            text.to_owned()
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
    /// Long labels: `MR !42 ✓ pipeline`, `stack 2/3`, `quota`. Medium ones
    /// (`MR !42 ✓`) while `false` and [`Stage::short`] is too. The reset time is
    /// `↻4h12m` at every width.
    pub long: bool,
    /// Short labels: `!42 ✓`, `2/3`, a quota glyph for the `quota` word.
    pub short: bool,
    /// The quota's reset time.
    pub reset: bool,
    /// The fewest columns the title may shorten to here, `None` once it is gone
    /// (with the work item glyph).
    pub title_min: Option<usize>,
    /// The MR and pipeline.
    pub code: bool,
    /// The quota percent.
    pub quota: bool,
    /// `? N need you`, else `? N`.
    pub need_long: bool,
}

/// The fewest columns the title shortens to before a segment drops.
pub const TITLE_MIN: usize = 20;

/// A `title_min` that keeps the title whole: it is never cut at that stage.
const WHOLE: usize = usize::MAX;

/// The shrink order. Each stage keeps no more than the one before; [`fit`] takes the
/// first one that fits, shortening the title down to its `title_min`.
///
/// The outer loop is the story's drop order: everything, then without environment
/// links, health, stack and the quota bar, in that order. Inside each drop level,
/// labels shorten (long, medium, short) with the title whole, and only then is the
/// title cut, down to [`TITLE_MIN`]. While the environment links are still shown the
/// title is never cut: they give way to it (the mockup's 120-column row). Past the
/// drops, the reset time goes, the title shortens to 8 columns and then goes with
/// its glyph, then the quota, the MR, and `? N need you` becomes `? N`.
pub fn stages() -> Vec<Stage> {
    let full = Stage {
        envs: true,
        health: true,
        stack: true,
        quota_bar: true,
        long: true,
        short: false,
        reset: true,
        title_min: Some(WHOLE),
        code: true,
        quota: true,
        need_long: true,
    };
    let labels = |d: Stage| {
        [
            d,
            Stage { long: false, ..d },
            Stage {
                long: false,
                short: true,
                ..d
            },
        ]
    };
    let mut out = Vec::new();
    let drops = [
        full,
        Stage {
            envs: false,
            ..full
        },
        Stage {
            envs: false,
            health: false,
            ..full
        },
        Stage {
            envs: false,
            health: false,
            stack: false,
            ..full
        },
        Stage {
            envs: false,
            health: false,
            stack: false,
            quota_bar: false,
            ..full
        },
    ];
    for (i, d) in drops.into_iter().enumerate() {
        out.extend(labels(d));
        if i > 0 {
            out.push(Stage {
                long: false,
                short: true,
                title_min: Some(TITLE_MIN),
                ..d
            });
        }
    }
    let last = out[out.len() - 1];
    let no_reset = Stage {
        reset: false,
        title_min: Some(WHOLE),
        ..last
    };
    let cut = Stage {
        title_min: Some(TITLE_MIN),
        ..no_reset
    };
    let short_title = Stage {
        title_min: Some(8),
        ..no_reset
    };
    let no_title = Stage {
        title_min: None,
        ..no_reset
    };
    let no_quota = Stage {
        quota: false,
        ..no_title
    };
    let no_code = Stage {
        code: false,
        ..no_quota
    };
    let short_need = Stage {
        need_long: false,
        ..no_code
    };
    out.extend([
        no_reset,
        cut,
        short_title,
        no_title,
        no_quota,
        no_code,
        short_need,
    ]);
    out
}

/// Cells of the quota bar.
const BAR_CELLS: usize = 8;

/// The widest line [`fit`] lays out; a larger width is taken as this.
pub const MAX_WIDTH: usize = 1000;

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

/// The quota bar's tone: muted well under the limit, warning from 75%, red from 90%.
pub(crate) const fn quota_tone(percent: u8) -> Tone {
    match percent {
        0..75 => Tone::Muted,
        75..90 => Tone::Warn,
        _ => Tone::Bad,
    }
}

/// The quota bar's fill: the accent well under the limit (a bar is neither a state
/// nor information in words), warning from 75%, red from 90%. The same on the status
/// line, the nav bar and the dashboard.
pub(crate) const fn quota_bar_tone(percent: u8) -> Tone {
    match percent {
        0..75 => Tone::Accent,
        75..90 => Tone::Warn,
        _ => Tone::Bad,
    }
}

/// The key the suggestion segment names: `prefix a !` runs it from any pane.
pub const SUGGESTED_KEY: &str = "!";

/// The most columns the suggestion segment gives an action's or a row's name: a
/// long one is cut, so the segment never pushes the count off the line.
const SUGGESTED_NAME_MAX: usize = 16;

/// `? N need you` (or `? N`): a chip, padded, while N > 0; muted at 0. The `?` is the
/// icon set's blocked glyph, which is `?` in the Unicode and ASCII sets.
fn need_span(n: usize, long: bool, g: Glyphs) -> Span {
    let mark = g.blocked;
    let text = if long {
        format!("{mark} {n} need you")
    } else {
        format!("{mark} {n}")
    };
    if n > 0 {
        Span::new(format!(" {text} "), Tone::Chip)
    } else {
        Span::new(text, Tone::Muted)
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
    // The glyph goes with the title: alone it says nothing.
    if bar.work.is_some() && stage.title_min.is_some() {
        left.push(vec![
            Span::new(g.work, Tone::Accent),
            Span::new(" ", Tone::Plain),
            // The title: replaced by `fit` once it knows the room.
            Span::new(String::new(), Tone::Plain),
        ]);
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
        let mut s = Vec::new();
        for (i, e) in bar.envs.iter().enumerate() {
            if i > 0 {
                s.push(Span::new(g.env_sep, Tone::Faint));
            }
            s.push(Span::new(g.env(&e.text), Tone::Plain));
        }
        left.push(s);
    }
    if let (true, Some(h)) = (stage.health, &bar.health) {
        let ok = check(Some(h.ok)).into_iter();
        let mut s: Vec<Span> = ok.collect();
        s.push(Span::new(format!(" {}", h.label), Tone::Plain));
        left.push(s);
    }
    let mut right = Vec::new();
    if stage.quota
        && let Some(q) = bar.quota
    {
        let mut words: Vec<Span> = Vec::new();
        words.push(if stage.short {
            Span::new(g.quota, Tone::Muted)
        } else {
            Span::new("quota", Tone::Muted)
        });
        if stage.quota_bar {
            let filled = (usize::from(q.percent.min(100)) * BAR_CELLS + 50) / 100;
            words.push(Span::new(
                format!(
                    "{}{}",
                    g.full.repeat(filled),
                    g.empty.repeat(BAR_CELLS - filled)
                ),
                quota_bar_tone(q.percent),
            ));
        }
        // The warning outlives the bar: the percent carries it once the bar is gone.
        let pct = if q.percent >= 75 {
            quota_tone(q.percent)
        } else {
            Tone::Plain
        };
        words.push(Span::new(format!("{}%", q.percent), pct));
        if stage.reset
            && let Some(r) = q.resets_in
        {
            words.push(Span::new(
                format!("{}{}", g.reset, duration(r)),
                Tone::Muted,
            ));
        }
        let mut s = Vec::new();
        for (i, w) in words.into_iter().enumerate() {
            if i > 0 {
                s.push(Span::new(" ", Tone::Plain));
            }
            s.push(w);
        }
        right.push(s);
    }
    // The suggestion goes with the long count: past that, only `? N` is left.
    if stage.need_long
        && let Some(sug) = &bar.suggestion
    {
        let cut = |name: &str| shorten(name, SUGGESTED_NAME_MAX, g.ellipsis);
        let action = cut(&sug.action);
        let text = if stage.short {
            action
        } else {
            format!("{action} · {} · {}", sug.event.name(), cut(&sug.shown))
        };
        right.push(vec![
            Span::new(SUGGESTED_KEY, Tone::Accent),
            Span::new(format!(" {text}"), Tone::Plain),
        ]);
    }
    right.push(vec![need_span(bar.need_you, stage.need_long, g)]);
    (left, right)
}

/// `parts` joined with ` │ `.
fn join(parts: Vec<Vec<Span>>, g: Glyphs) -> Vec<Span> {
    let mut out = Vec::new();
    for (i, p) in parts.into_iter().enumerate() {
        if i > 0 {
            out.push(Span::new(format!(" {} ", g.sep), Tone::Faint));
        }
        out.extend(p);
    }
    out
}

/// The first stage that fits `w`, laid out with an empty title.
struct Layout {
    left: Vec<Span>,
    right: Vec<Span>,
    /// The gap between the sides.
    gap: usize,
    /// The columns left for the title (and padding).
    room: usize,
    /// The title's width there, as wide as the room allows.
    title_w: usize,
}

/// The stage [`fit`] takes at `w`.
fn layout(bar: &Bar, w: usize, g: Glyphs) -> Option<Layout> {
    for stage in &stages() {
        let (left, right) = segments(bar, stage, g);
        let left = join(left, g);
        let right = join(right, g);
        // Margins, and a gap of two between the sides when there is a left one.
        let gap = if left.is_empty() { 0 } else { 2 };
        let Some(room) = w.checked_sub(width(&left) + width(&right) + gap + 2) else {
            continue;
        };
        let title = bar.work.as_deref().filter(|_| stage.title_min.is_some());
        let title_w = match title {
            Some(t) => {
                let min = stage.title_min.unwrap_or(0).min(t.width()).max(1);
                if room < min {
                    continue;
                }
                room.min(t.width())
            }
            None => 0,
        };
        return Some(Layout {
            left,
            right,
            gap,
            room,
            title_w,
        });
    }
    None
}

/// `bar` laid out in exactly `w` columns (fewer only when even `? N` does not fit;
/// at most [`MAX_WIDTH`]): a one-column margin at each end, the left segments, a
/// gap, then the right ones. Texts are [`Bar::sanitized`] first.
///
/// Within a stage the title takes the room there is; when a segment drops, the room
/// it frees goes to the title, so the title can be a little longer just past a drop
/// than just before it. Capping it there instead leaves a wide line half empty.
pub fn fit(bar: &Bar, w: usize, set: impl Into<tde_core::Glyphs>) -> Vec<Span> {
    let bar = bar.clone().sanitized();
    let w = w.min(MAX_WIDTH);
    let g = Glyphs::of(set.into());
    if let Some(Layout {
        mut left,
        right,
        gap,
        room,
        title_w,
    }) = layout(&bar, w, g)
    {
        let title_w = match bar.work.as_deref() {
            Some(t) if title_w > 0 => {
                let t = shorten(t, title_w, g.ellipsis);
                let tw = t.width();
                if let Some(s) = left.get_mut(2) {
                    s.text = t;
                }
                tw
            }
            _ => 0,
        };
        let mut out = vec![Span::new(" ", Tone::Plain)];
        out.extend(left);
        out.push(Span::new(" ".repeat(room + gap - title_w), Tone::Plain));
        out.extend(right);
        out.push(Span::new(" ", Tone::Plain));
        return out;
    }
    // Narrower than ` ? N `: as much of `? N` as fits.
    let n = bar.need_you;
    let text = shorten(&format!("{} {n}", g.blocked), w, "");
    vec![Span::new(
        text,
        if n > 0 { Tone::Chip } else { Tone::Muted },
    )]
}

/// The spans' text, unstyled.
pub fn plain(spans: &[Span]) -> String {
    spans.iter().map(|s| s.text.as_str()).collect()
}

#[cfg(test)]
mod tests;
