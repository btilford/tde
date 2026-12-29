//! Drawing the portal with ratatui, after the canvas boards.
//!
//! ```text
//! ╭─ tde · portal ───────────────── 4 hosts · 1 down · 2 need you ─╮
//! │  All 9   Sessions 5   Agents 5   Projects 3   Bookmarks 4       │   tabs, counts
//! ├━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┤   focus divider
//! │  / api                                                  6 of 9  │   search
//! │                                                                 │
//! │  ✗ 1 host unreachable · showing cache                           │   banners
//! │ ▌r ? ◆ api-refactor claude              blocked  host-b     2m  │   rows
//! ├─────────────────────────────────────────────────────────────────┤
//! │  INSERT   esc normal   C-u clear   C-c close                    │   mode line
//! ╰─────────────────────────────────────────────────────────────────╯
//! ```
//!
//! Surfaces never name a color: everything comes from [`Theme`] tokens, and every
//! state has its own glyph from [`IconSet`] so color is only the second cue
//! (decision 39).

use crate::highlight::Class;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color as TuiColor, Modifier, Style};
use ratatui::text::{Line, Span};
use tde_core::{
    BookmarksPane, Color, EntityKind, Glyphs, IconSet, Placement, PreviewConfig, Space, State,
    Theme,
};
use unicode_width::UnicodeWidthStr;

use crate::card::press_again;
use crate::entry::{Entry, HostStatus, RowKind};
use crate::graphics::{Plan, Slots};
use crate::keys::{Action, Context};
use crate::mode::Mode;
use crate::portal::{
    CardShown, CardStatus, Hit, InputMode, Overlay, Portal, PreviewKind, PromptKind, RowStyle,
    Subject,
};
use crate::preview::{Preview, Shown};
use crate::section::{Load, elapsed, pulse, spinner, spinner_now};

/// A theme color as ratatui draws it. ANSI colors stay ANSI, so the terminal's
/// palette (Ghostty, Rex, wallust) decides the RGB.
pub fn tui_color(c: Color) -> TuiColor {
    match c {
        // `inverse` is reverse video, drawn by `Look::selected`; anywhere else it
        // is the default.
        Color::Default | Color::Dim | Color::Inverse => TuiColor::Reset,
        Color::Ansi(i) | Color::Indexed(i) => match i {
            0 => TuiColor::Black,
            1 => TuiColor::Red,
            2 => TuiColor::Green,
            3 => TuiColor::Yellow,
            4 => TuiColor::Blue,
            5 => TuiColor::Magenta,
            6 => TuiColor::Cyan,
            7 => TuiColor::Gray,
            8 => TuiColor::DarkGray,
            9 => TuiColor::LightRed,
            10 => TuiColor::LightGreen,
            11 => TuiColor::LightYellow,
            12 => TuiColor::LightBlue,
            13 => TuiColor::LightMagenta,
            14 => TuiColor::LightCyan,
            15 => TuiColor::White,
            // Never masked into the 16: a config error is caught before it gets here
            // (`ThemeConfig::validate`), and 16 to 255 are the 256-color palette.
            i => TuiColor::Indexed(i),
        },
        Color::Rgb(rgb) => TuiColor::Rgb(rgb.0, rgb.1, rgb.2),
    }
}

/// Paint `area` of `buf` with the look's ground ([`Look::ground`]): every surface's
/// frame starts here, so no cell is left in the terminal's default foreground.
pub fn paint_ground(look: &Look, area: Rect, buf: &mut Buffer) {
    buf.set_style(area, look.ground());
}

/// A logo plan being read on a thread: set once it is read, and seen by every
/// surface drawn with the look, one that closed before it was ready included.
#[derive(Debug, Clone, Default)]
pub(crate) struct LaterPlan(pub(crate) std::sync::Arc<std::sync::OnceLock<Plan>>);

impl LaterPlan {
    /// The plan, once it is read.
    pub(crate) fn get(&self) -> Option<&Plan> {
        self.0.get()
    }
}

/// The styles the portal draws with, resolved once from the theme.
#[derive(Debug, Clone)]
pub struct Look {
    pub(crate) theme: Theme,
    pub(crate) icons: Glyphs,
    /// The agent logos uploaded this run; empty draws two-letter labels.
    pub(crate) slots: Slots,
    /// The logos to upload when the terminal starts, if any.
    pub(crate) logos: Option<Plan>,
    /// The logos, still being read on a worker ([`Look::with_logos_later`]).
    pub(crate) logos_later: Option<LaterPlan>,
    /// Whether a section still loading turns its spinner (`ui.motion`).
    pub(crate) motion: bool,
}

/// How far a blocked glyph's color eases toward the wash at the peak of its pulse
/// (0 is none, 1 is the wash itself, which would hide the glyph): far enough to
/// read as a breath, not so far that the glyph is lost. At 0.3 the glyph keeps the
/// 3:1 a glyph needs on the wash in the dark and the light preset; the tests hold it.
const PULSE_DEPTH: f32 = 0.3;

/// Whether `TDE_MOTION` turns motion off: `0`, `false`, `off` or `no`.
fn motion_off_by_env(var: impl Fn(&str) -> Option<String>) -> bool {
    var("TDE_MOTION").is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        )
    })
}

impl Look {
    /// Draw with this theme and glyphs: a set, or a set with the config's
    /// overrides ([`tde_core::Icons::glyphs`]).
    pub fn new(theme: Theme, icons: impl Into<Glyphs>) -> Self {
        Self {
            theme,
            icons: icons.into(),
            slots: Slots::EMPTY,
            logos: None,
            logos_later: None,
            motion: true,
        }
    }

    /// Turn the spinners of sections still loading, or draw them still
    /// (`ui.motion: false`).
    ///
    /// `TDE_MOTION=0` (or `false`, `off`, `no`) in the environment stills them too,
    /// whatever the config says: for a screen reader, a slow link, or a capture that
    /// must draw the same frame every run.
    #[must_use]
    pub fn with_motion(mut self, motion: bool) -> Self {
        self.motion = motion && !motion_off_by_env(|k| std::env::var(k).ok());
        self
    }

    /// Whether spinners turn: a loop redraws every [`crate::section::SPIN`] only
    /// then.
    pub const fn motion(&self) -> bool {
        self.motion
    }

    /// Draw agent logos where the terminal can: [`mod@crate::run`] decides and uploads
    /// them once the terminal is in raw mode.
    #[must_use]
    pub fn with_logos(mut self, plan: Plan) -> Self {
        self.logos = Some(plan);
        self
    }

    /// Draw agent logos where the terminal can, once `read` has found them: it runs
    /// on a thread of its own (reading the environment and each logo, an SVG
    /// rasterized, is slow), and the surface draws text labels until it is done.
    #[must_use]
    pub fn with_logos_later(mut self, read: impl FnOnce() -> Plan + Send + 'static) -> Self {
        let later = LaterPlan::default();
        let cell = std::sync::Arc::clone(&later.0);
        let spawned = std::thread::Builder::new()
            .name("tde-logos".to_owned())
            .spawn(move || {
                // A read that panics draws text labels, never a surface left waiting.
                let plan = std::panic::catch_unwind(std::panic::AssertUnwindSafe(read))
                    .unwrap_or_default();
                let _ = cell.set(plan);
            });
        if spawned.is_ok() {
            self.logos_later = Some(later);
        }
        self
    }

    /// Draw these uploaded logos (tests, and [`mod@crate::run`] after uploading).
    #[must_use]
    pub fn with_slots(mut self, slots: Slots) -> Self {
        self.slots = slots;
        self
    }

    /// A row's mark: an agent's program glyph and color (`icons.programs`), else
    /// its kind's (`icons.kinds`); `None` for no color of the config's.
    pub(crate) fn row_mark(
        &self,
        kind: EntityKind,
        program: Option<&str>,
    ) -> (&'static str, Option<Color>) {
        match (kind, program) {
            (EntityKind::Agent, Some(p)) => self.icons.agent_mark(p),
            _ => (self.icons.kind(kind), self.icons.kind_color(kind)),
        }
    }

    /// An agent's two-cell slot: its logo, else its glyph from the config
    /// (`icons.programs`) or its label, in its color (else muted).
    pub(crate) fn agent(&self, program: &str) -> Vec<Span<'static>> {
        if self.slots.id(program).is_some() {
            return self.slots.spans(program, self.muted());
        }
        let style = |c: Option<Color>| c.map_or_else(|| self.muted(), Self::fg);
        match self.icons.program(program) {
            // One cell (`Overrides::validate`), padded to the slot's two. The glyph
            // wears the program's brand color; a label is text, and only a color the
            // config gave it draws it (`cl` in clay would read as a state).
            Some(g) => vec![Span::styled(
                format!("{g} "),
                style(self.icons.program_color(program)),
            )],
            None => self
                .slots
                .spans(program, style(self.icons.configured_program_color(program))),
        }
    }

    /// An agent's slot with its program's whole name (`claude`, not `cl`), padded to
    /// `wide` cells and a space, so the column after it lines up. A logo, or a glyph
    /// the config gave the program, stays what it is: the name only stands in for the
    /// label. `wide` 0 is the plain slot.
    pub(crate) fn agent_spelled(&self, program: &str, wide: usize) -> Vec<Span<'static>> {
        if wide == 0 || !self.spellable(program) {
            return self.agent(program);
        }
        let style = self
            .icons
            .configured_program_color(program)
            .map_or_else(|| self.muted(), Self::fg);
        vec![Span::styled(format!("{program:<wide$} "), style)]
    }

    /// The widest name among `programs` that [`Look::agent_spelled`] would write out,
    /// or 0 when none would be (every one has a logo or a glyph), or all are empty.
    pub(crate) fn spelled_width<'a>(&self, programs: impl Iterator<Item = &'a str>) -> usize {
        programs
            .filter(|p| self.spellable(p))
            .map(|p| p.chars().count())
            .max()
            .unwrap_or(0)
    }

    /// Whether the slot for `program` is text: no logo, no configured glyph, and a name.
    fn spellable(&self, program: &str) -> bool {
        !program.is_empty()
            && self.slots.id(program).is_none()
            && self.icons.program(program).is_none()
    }

    /// [`Look::agent`] muted, for a leftover's row: a glyph or label in the muted
    /// style; a logo as it is, which has no muted form.
    pub(crate) fn agent_muted(&self, program: &str) -> Vec<Span<'static>> {
        match self.icons.program(program) {
            Some(g) if self.slots.id(program).is_none() => {
                vec![Span::styled(format!("{g} "), self.muted())]
            }
            _ => self.slots.spans(program, self.muted()),
        }
    }

    /// Foreground `c`. `default` sets no foreground, so the cell keeps the ground's
    /// `text.body` ([`Look::ground`]); `dim` is that plus the dim attribute, so it
    /// needs no palette slot, and tmux's inactive `window-style` (which remaps only
    /// the terminal's default foreground) never dims it a second time.
    pub(crate) fn fg(c: Color) -> Style {
        match c {
            Color::Default => Style::new(),
            Color::Dim => Style::new().add_modifier(Modifier::DIM),
            c => Style::new().fg(tui_color(c)),
        }
    }

    /// The style every frame starts from: `text.body` as the foreground of every
    /// cell, so text drawn with no color of its own is in an explicit color. With
    /// `text.body: default` it is the terminal's own foreground, as before.
    pub fn ground(&self) -> Style {
        Style::new().fg(tui_color(self.theme.text))
    }

    /// A foreground token as drawn on a fill: `default` and `dim` are `text.body`
    /// (dim gives way on a fill, see [`Look::selected`]).
    fn on_fill(&self, c: Color) -> TuiColor {
        match c {
            Color::Default | Color::Dim => tui_color(self.theme.text),
            c => tui_color(c),
        }
    }

    pub(crate) fn muted(&self) -> Style {
        Self::fg(self.theme.text_muted)
    }

    /// Decoration only: a rule, a `│` or `·` between fields. Never information.
    pub(crate) fn faint(&self) -> Style {
        Self::fg(self.theme.text_faint)
    }

    /// The `●` on rows in the selection: its own token, bold, so it never depends on
    /// telling two palette colors apart.
    fn selection(&self) -> Style {
        Self::fg(self.theme.selection).add_modifier(Modifier::BOLD)
    }

    /// A selected row's name: bold and underlined, whatever the palette.
    fn chosen_name(style: Style) -> Style {
        style.add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
    }

    /// A bookmark's mark letter: the `mark` token, bold, yellow by default.
    pub(crate) fn mark(&self) -> Style {
        Self::fg(self.theme.mark).add_modifier(Modifier::BOLD)
    }

    pub(crate) fn accent(&self) -> Style {
        Self::fg(self.theme.accent)
    }

    /// The tab that is open, on every surface: the accent, bold and underlined, so it
    /// reads as the current one without the fill a selected row has.
    pub(crate) fn active_tab(&self) -> Style {
        self.accent()
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
    }

    /// A highlighted class's style: its `syntax.*` token; a heading in the accent,
    /// bold; strong text bold.
    pub(crate) fn syntax(&self, class: Class) -> Style {
        let t = &self.theme;
        match class {
            Class::Comment => Self::fg(t.syntax_comment),
            Class::Keyword => Self::fg(t.syntax_keyword),
            Class::String => Self::fg(t.syntax_string),
            Class::Number => Self::fg(t.syntax_number),
            Class::Function => Self::fg(t.syntax_function),
            Class::Type => Self::fg(t.syntax_type),
            Class::Heading => self.accent().add_modifier(Modifier::BOLD),
            Class::Strong => Style::new().add_modifier(Modifier::BOLD),
        }
    }

    /// A highlighted line as spans.
    pub(crate) fn highlighted(&self, line: &crate::highlight::Line) -> Vec<Span<'static>> {
        line.iter()
            .map(|(class, text)| match class {
                Some(c) => Span::styled(text.clone(), self.syntax(*c)),
                None => Span::raw(text.clone()),
            })
            .collect()
    }

    /// The warning tone (`status.warn`): a quota getting close, a refusal. Not a
    /// state: never the silent agent's color.
    pub(crate) fn warn(&self) -> Style {
        Self::fg(self.theme.status_warn)
    }

    pub(crate) fn state(&self, s: State) -> Style {
        Self::fg(self.theme.status(s))
    }

    /// The glyph and style an agent in state `s` draws with now. A working agent's
    /// glyph is the spinner's frame; a blocked one's pulses ([`Look::pulse`]); every
    /// other state, and every state with motion off, draws still. One clock
    /// ([`crate::section::elapsed`]) serves every surface, so two rows in the same
    /// state are always on the same frame.
    pub(crate) fn live(&self, s: State) -> (&'static str, Style) {
        self.live_at(s, elapsed())
    }

    /// [`Look::live`] `at` into the run: the frame is a function of the time, so a
    /// test names it.
    pub(crate) fn live_at(&self, s: State, at: std::time::Duration) -> (&'static str, Style) {
        if !self.motion {
            return (self.icons.state(s), self.state(s));
        }
        match s {
            State::Working => (spinner(self.icons, at, true), self.state(s)),
            State::Blocked => (self.icons.state(s), self.pulse(pulse(at))),
            _ => (self.icons.state(s), self.state(s)),
        }
    }

    /// The blocked glyph at `t` into its pulse (0 to 1, [`crate::section::pulse`]).
    /// At truecolor, with a `bg.attention` wash to fade into, its color eases from
    /// `status.blocked` toward the wash and back; otherwise (256 colors, or no wash)
    /// it flips to reverse video for the second half of the beat, since bold alone
    /// does not show on a glyph.
    pub(crate) fn pulse(&self, t: f32) -> Style {
        let base = self.state(State::Blocked);
        if let (Color::Rgb(from), Color::Rgb(to)) =
            (self.theme.status(State::Blocked), self.theme.bg_attention)
        {
            return Self::fg(Color::Rgb(from.mix(to, t * PULSE_DEPTH)));
        }
        if t >= 0.5 {
            base.add_modifier(Modifier::REVERSED)
        } else {
            base
        }
    }

    /// The selected row's fill, with its text in `text.selected`. Dim or palette
    /// text on a palette-colored fill is the worst case for legibility (the red
    /// `blocked` and the dim second line vanished on the blue fill), so every text on
    /// it takes `text.selected`, never dim; the glyph still tells states apart.
    ///
    /// The default fill, `inverse`, is reverse video of the terminal's own colors:
    /// the cell's foreground (the default) becomes the fill and its background (the
    /// default, or `text.selected`) the text.
    /// The selected row keeps each span's own colors (state, muted, accent) on a fill
    /// of its own, instead of drawing every text in `text.selected`: the fill is a
    /// `#rrggbb` tint (tde's truecolor preset) and `text.selected` is not set. A fill
    /// you pick, or `inverse`, still draws every text in `text.selected`.
    pub(crate) fn keeps_state_on_selected(&self) -> bool {
        matches!(self.theme.bg_selected, Color::Rgb(_))
            && matches!(self.theme.text_selected, Color::Default | Color::Dim)
    }

    /// A button that is not the current one: `text.body` on the faint `bg.focus`
    /// panel where there is one, plain text where there is not (256 colors, where the
    /// current one is reverse video).
    pub(crate) fn button(&self, current: bool) -> Style {
        if current {
            return self.selected().add_modifier(Modifier::BOLD);
        }
        let mut s = Style::new().fg(tui_color(self.theme.text));
        if self.theme.has_focus_fill() {
            s = s.bg(tui_color(self.theme.bg_focus));
        }
        s
    }

    /// The button that kills or overwrites. It is not the "current" one, since Enter
    /// does nothing on a confirm: it is the error colour in bold with a `✗` glyph, so
    /// it reads without colour and never looks like a selected row.
    pub(crate) fn danger_button(&self) -> Style {
        let mut s = self
            .button(false)
            .fg(tui_color(self.theme.status_error))
            .add_modifier(Modifier::BOLD);
        // On the wash, as every row that needs you is: the faint panel is for the
        // buttons that are only choices.
        if self.theme.has_attention_fill() {
            s = s.bg(tui_color(self.theme.bg_attention));
        }
        s
    }

    /// The line on the `bg.attention` wash, padded to `iw`, when `needs` and the theme
    /// draws one: a row or card that needs you. Every span keeps its own colors and
    /// gets the fill, a logo's placeholder cells excepted (their foreground names the
    /// image). The selected row's fill is drawn after this and wins.
    pub(crate) fn wash(
        &self,
        needs: bool,
        mut l: Vec<Span<'static>>,
        iw: usize,
    ) -> Vec<Span<'static>> {
        if !needs || !self.theme.has_attention_fill() {
            return l;
        }
        let fill = tui_color(self.theme.bg_attention);
        l.push(Span::raw(" ".repeat(iw.saturating_sub(width(&l)))));
        l.into_iter()
            .map(|s| {
                if s.content.starts_with(crate::graphics::PLACEHOLDER) {
                    s
                } else {
                    let style = s.style.bg(fill);
                    Span::styled(s.content, style)
                }
            })
            .collect()
    }

    pub(crate) fn selected(&self) -> Style {
        if self.theme.bg_selected == Color::Inverse {
            // The fill is `text.body`, explicit: tmux's inactive remap cannot grey it.
            return Style::new()
                .fg(tui_color(self.theme.text))
                .bg(tui_color(self.theme.text_selected))
                .add_modifier(Modifier::REVERSED)
                .remove_modifier(Modifier::DIM);
        }
        Style::new()
            .fg(self.on_fill(self.theme.text_selected))
            .bg(tui_color(self.theme.bg_selected))
            .remove_modifier(Modifier::DIM)
    }
}

/// "now", "9m", "2h", "3d".
pub fn age(now: i64, at: i64) -> String {
    let s = (now - at).max(0);
    match s {
        s if s < 60 => "now".to_owned(),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

pub(crate) fn width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|s| s.content.width()).sum()
}

/// The least the lead and the name of a row keep (the glyph, the state and a name a
/// reader can tell from its neighbours) before the host label gives way.
const NAME_MIN: usize = 24;

/// The word, the age, the margin and the gap the right side of a row always takes.
const RIGHT_FIXED: usize = 9 + 4 + 1 + 1;

/// The most columns the host label of a row of `iw` columns may take: what is left
/// once the name has its [`NAME_MIN`], and never under 6. A long host name (a CI
/// runner's is 30-odd characters) is cut with an ellipsis before it squeezes the
/// name column to a bare `…`.
fn host_room(iw: usize) -> usize {
    iw.saturating_sub(NAME_MIN + RIGHT_FIXED).max(6)
}

pub(crate) fn pad(s: &str, n: usize) -> String {
    let w = s.width();
    if w >= n {
        s.to_owned()
    } else {
        format!("{s}{}", " ".repeat(n - w))
    }
}

pub(crate) fn pad_left(s: &str, n: usize) -> String {
    let w = s.width();
    if w >= n {
        s.to_owned()
    } else {
        format!("{}{s}", " ".repeat(n - w))
    }
}

/// Cut spans to `max` columns, ending in `…` when anything was cut.
pub(crate) fn fit(spans: Vec<Span<'static>>, max: usize) -> Vec<Span<'static>> {
    if width(&spans) <= max {
        return spans;
    }
    let mut out = Vec::new();
    let mut used = 0;
    for s in spans {
        let w = s.content.width();
        if used + w < max {
            used += w;
            out.push(s);
            continue;
        }
        let mut cut = String::new();
        for c in s.content.chars() {
            let cw = c.to_string().width();
            // A zero-width char (a combining mark, a placeholder's diacritic) stays
            // with the char before it.
            if cw > 0 && used + cw + 1 > max {
                break;
            }
            used += cw;
            cut.push(c);
        }
        cut.push('…');
        out.push(Span::styled(cut, s.style));
        break;
    }
    out
}

/// `left`, a gap, then `right` flush with the end of `w` columns. `left` gives way.
pub(crate) fn spread(
    left: Vec<Span<'static>>,
    right: Vec<Span<'static>>,
    w: usize,
) -> Vec<Span<'static>> {
    let rw = width(&right);
    let mut out = fit(left, w.saturating_sub(rw + 1));
    let gap = w.saturating_sub(width(&out) + rw);
    out.push(Span::raw(" ".repeat(gap)));
    out.extend(right);
    out
}

fn join(parts: Vec<Vec<Span<'static>>>, sep: &Span<'static>) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    for (i, p) in parts.into_iter().enumerate() {
        if i > 0 {
            out.push(sep.clone());
        }
        out.extend(p);
    }
    out
}

pub(crate) fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The width of the actions pane that takes the preview's place (decision 32).
const SIDE_MIN: usize = 80;

/// Below this many columns the sources still out are counted (`⠹ 2/4`) in the
/// header, in place of their chips and of the search line's bar.
const NARROW_FEED: usize = 60;

/// The narrowest window that shows the bookmarks pane beside the results.
const PANE_MIN: usize = 100;

/// Whether the bookmarks pane wants to show: not in the bookmarks mode (which is the
/// list), not hidden, with bookmarks to show (or forced). It shows from 100 columns
/// ([`tde_core::preview::arrange`]).
fn pane_wanted(portal: &Portal) -> bool {
    portal.mode() != Mode::Bookmarks
        && match portal.bookmarks_pane() {
            BookmarksPane::Hide => false,
            BookmarksPane::Show => true,
            BookmarksPane::Auto => portal.entries().has_bookmarks,
        }
}

fn rect(x: usize, y: usize, w: usize, h: usize) -> Rect {
    let c = |v: usize| u16::try_from(v).unwrap_or(u16::MAX);
    Rect::new(c(x), c(y), c(w), c(h))
}

/// A body line and what a click on it hits.
pub(crate) type Line_ = (Vec<Span<'static>>, Option<Hit>);

/// Lines drawn as a block, with click targets relative to its top left:
/// `(x, y, width, height, hit)`.
#[derive(Debug, Default)]
pub(crate) struct Panel {
    pub(crate) lines: Vec<Vec<Span<'static>>>,
    pub(crate) hits: Vec<(usize, usize, usize, usize, Hit)>,
    /// A preview still being read: its length says nothing yet.
    pub(crate) loading: bool,
}

/// Draw the portal into `buf`. Returns where the terminal cursor goes: the search
/// in insert mode, or the text of an open prompt. Records what each click hits.
pub fn render(
    portal: &mut Portal,
    look: &Look,
    area: Rect,
    buf: &mut Buffer,
) -> Option<(u16, u16)> {
    portal.hits.clear();
    portal.preview_tick();
    let w = usize::from(area.width);
    let h = usize::from(area.height);
    if w < 24 || h < 8 {
        buf.set_line(
            area.x,
            area.y,
            &Line::raw("tde: window too small"),
            area.width,
        );
        return None;
    }
    let (ax, ay) = (usize::from(area.x), usize::from(area.y));
    // A one-column margin inside the frame on both sides, as on the boards.
    let iw = w - 4;
    let border = Style::new();
    let put = |y: usize, spans: Vec<Span<'static>>, buf: &mut Buffer| {
        let y = area.y + u16::try_from(y).unwrap_or(u16::MAX);
        let mut line = vec![Span::styled("│ ", border)];
        let body = fit(spans, iw);
        let pad_n = iw.saturating_sub(width(&body));
        line.extend(body);
        line.push(Span::raw(" ".repeat(pad_n)));
        line.push(Span::styled(" │", border));
        buf.set_line(area.x, y, &Line::from(line), area.width);
    };
    let rule = |y: usize, l: &str, fill: &str, r: &str, style: Style, buf: &mut Buffer| {
        let y = area.y + u16::try_from(y).unwrap_or(u16::MAX);
        let line = Line::from(vec![
            Span::styled(l.to_owned(), border),
            Span::styled(fill.repeat(w - 2), style),
            Span::styled(r.to_owned(), border),
        ]);
        buf.set_line(area.x, y, &line, area.width);
    };

    // Header.
    let top = header(portal, look, w);
    buf.set_line(area.x, area.y, &Line::from(top), area.width);
    let (tab_spans, tab_spots) = tabs(portal, look, iw);
    for (m, x, tw) in tab_spots {
        portal
            .hits
            .push((rect(ax + 2 + x, ay + 1, tw, 1), Hit::Tab(m)));
    }
    put(1, tab_spans, buf);
    rule(2, "├", "━", "┤", Look::fg(look.theme.border_focus), buf);

    // Search line.
    let total = portal.total(portal.mode());
    let mut left = vec![
        Span::raw(" "),
        Span::styled("/ ", look.accent().add_modifier(Modifier::BOLD)),
    ];
    // Frame, margin, " / ", then the query.
    let cursor_x = area.x + 5 + u16::try_from(portal.query().width()).unwrap_or(0);
    if portal.query().is_empty() {
        left.push(Span::styled("type to search…", look.muted()));
    } else {
        left.push(Span::raw(portal.query().to_owned()));
    }
    let mut right = Vec::new();
    let chosen = portal.selection_len();
    if chosen > 0 || portal.multi() {
        right.push(Span::styled(
            format!("{chosen} selected · "),
            look.accent().add_modifier(Modifier::BOLD),
        ));
    }
    // While a source is out, how many are in: the count below may still grow. A
    // narrow screen has it in the header instead, in place of the chips.
    if iw >= NARROW_FEED
        && let Some(bar) = crate::portal_feed::bar(look, portal.parts(), false)
    {
        right.push(Span::styled(
            format!("{bar} · "),
            look.state(State::Working),
        ));
    }
    // A search on the Agents tab reaches every saved conversation, not only the live
    // ones: say how many of the matches are not running, in the warning colour, so an
    // old conversation is not taken for an agent that is working.
    if portal.mode() == Mode::Agents && !portal.query().trim().is_empty() {
        let ended = portal.visible().filter(|e| e.ended()).count();
        if ended > 0 {
            right.push(Span::styled(format!("{ended} ended · "), look.warn()));
        }
    }
    right.push(Span::styled(
        format!("{} of {total} ", portal.shown()),
        look.muted(),
    ));
    let search = spread(left, right, iw);
    let history = portal.mode() == Mode::History;
    let status = if history {
        crate::history_view::status(portal, look, iw)
    } else {
        Vec::new()
    };

    let overlay = portal.overlay().cloned();
    let card = matches!(
        overlay,
        Some(Overlay::Actions { .. } | Overlay::Confirm(_) | Overlay::Overwrite { .. })
    );
    let help = matches!(overlay, Some(Overlay::Help { .. }));
    // The `:` line's completion stands on the rows above the mode line, at most
    // six (three when narrow) (P4). Where the list is laid out with it (the usual
    // case) the list gives up those rows, so its own last rows (`… N more`, the
    // hosts still loading) stay in sight; the list keeps at least four rows.
    let list_layout = !history && !card && !help;
    let cmd_rows: Vec<Vec<Span<'static>>> = portal
        .cmd_line()
        .map(|edit| {
            let comp = crate::cmdline::complete(edit.text(), &portal.cmd_ctx());
            let said = crate::cmdline_view::Said::default();
            let rows = crate::cmdline_view::above(edit, &comp, &said, look, iw, portal.now());
            let room = if list_layout {
                (h - 6).saturating_sub(4)
            } else {
                h.saturating_sub(6)
            };
            rows[rows.len().saturating_sub(room)..].to_vec()
        })
        .unwrap_or_default();
    let mut search_y = 3;
    let mut help_cursor = None;
    if list_layout {
        // The preview layouts (decision 34): the search line may sit under the
        // preview, so the whole region is laid out together.
        let region = h - 6 - cmd_rows.len();
        let (lines, at) = arranged(portal, look, area, iw, region, search, status);
        search_y = 3 + at;
        for y in 0..region {
            put(3 + y, lines.get(y).cloned().unwrap_or_default(), buf);
        }
    } else {
        put(3, search, buf);
        put(4, status, buf);
        let body_top = 5;
        let body_h = h - 3 - body_top;
        let side = card && w >= SIDE_MIN;
        // The filter bar edits in the mode line: the preview stays, so nothing jumps.
        let bar_open = matches!(
            portal.overlay(),
            Some(Overlay::Prompt {
                kind: PromptKind::Filter,
                ..
            })
        );
        let conv_preview = history
            && !card
            && (portal.overlay().is_none() || bar_open)
            && w >= PANE_MIN
            && (portal.preview || !portal.has_previews());
        let split = side || conv_preview;
        let lines: Vec<Line_> = if let Some(Overlay::Help { query, cursor }) = &overlay {
            let (l, at) = help_body(portal, look, query, *cursor, body_h, iw);
            help_cursor = Some((
                area.x + 2 + u16::try_from(at).unwrap_or(0),
                area.y + u16::try_from(body_top).unwrap_or(0),
            ));
            l
        } else {
            let side_w = if history {
                (iw * 2 / 5).clamp(30, 60)
            } else {
                (iw / 3).clamp(30, 44)
            };
            let list_w = if split { iw - side_w - 3 } else { iw };
            let bottom = if card && !side {
                sheet(portal, look, overlay.as_ref(), list_w)
            } else if portal.overlay().is_none() {
                which_key(portal, look, list_w)
            } else {
                Panel::default()
            };
            let avail = body_h.saturating_sub(bottom.lines.len()).max(1);
            let style = if split {
                RowStyle::Slim
            } else {
                portal.row_style()
            };
            let mut list = if history {
                let (l, strip_hits) = crate::history_view::body(portal, look, list_w, avail);
                // Under a card or a prompt the strip is not a click target.
                let strip_hits = if portal.overlay().is_none() {
                    strip_hits
                } else {
                    Vec::new()
                };
                for (x, y, hw, hit) in strip_hits {
                    portal
                        .hits
                        .push((rect(ax + 2 + x, ay + body_top + y, hw, 1), hit));
                }
                l
            } else {
                body(portal, look, list_w, avail, style, true, false)
            };
            list.truncate(avail);
            while list.len() < avail {
                list.push((Vec::new(), None));
            }
            let panel = if side {
                side_panel(portal, look, overlay.as_ref(), side_w)
            } else if conv_preview {
                crate::history_view::preview(portal, look, side_w, avail)
            } else {
                Panel::default()
            };
            let px = ax + 2 + list_w + 3;
            for &(x, y, hw, hh, hit) in &panel.hits {
                portal
                    .hits
                    .push((rect(px + x, ay + body_top + y, hw, hh), hit));
            }
            let mut out = Vec::new();
            for (i, (spans, hit)) in list.into_iter().enumerate() {
                if !split {
                    out.push((spans, hit));
                    continue;
                }
                // List, a divider, the pane: the pane's hits are recorded here, the
                // list's below with the rest.
                let mut l = fit(spans, list_w);
                let pad_n = list_w.saturating_sub(width(&l));
                l.push(Span::raw(" ".repeat(pad_n)));
                l.push(Span::styled(" │ ", look.faint()));
                l.extend(fit(panel.lines.get(i).cloned().unwrap_or_default(), side_w));
                if let Some(hit) = hit {
                    portal
                        .hits
                        .push((rect(ax + 2, ay + body_top + i, list_w, 1), hit));
                }
                out.push((l, None));
            }
            let base = body_top + out.len();
            for &(x, y, hw, hh, hit) in &bottom.hits {
                portal
                    .hits
                    .push((rect(ax + 2 + x, ay + base + y, hw, hh), hit));
            }
            out.extend(bottom.lines.into_iter().map(|l| (l, None)));
            out
        };
        for y in 0..body_h {
            let (spans, hit) = lines.get(y).cloned().unwrap_or_default();
            if let Some(hit) = hit {
                portal
                    .hits
                    .push((rect(ax + 2, ay + body_top + y, iw, 1), hit));
            }
            put(body_top + y, spans, buf);
        }
    }

    for (i, l) in cmd_rows.iter().enumerate() {
        put(h - 3 - cmd_rows.len() + i, l.clone(), buf);
    }
    rule(h - 3, "├", "─", "┤", border, buf);
    let (mode, prompt_x) = mode_line(portal, look, iw);
    put(h - 2, mode, buf);
    rule(h - 1, "╰", "─", "╯", border, buf);
    if let Some(picker) = portal.picker() {
        // The date picker floats over the portal; it has the keys until it closes.
        // Clear its box first, so the rows below do not show through its gaps.
        use crate::datepicker_view::{HEIGHT, WIDTH};
        let (pw, ph) = (WIDTH.min(area.width), HEIGHT.min(area.height));
        let px = area.x + (area.width - pw) / 2;
        let py = area.y + (area.height - ph) / 2;
        for y in py..py + ph {
            for x in px..px + pw {
                let cell = &mut buf[(x, y)];
                cell.reset();
                cell.set_style(look.ground());
            }
        }
        crate::datepicker_view::render_date_picker(picker, look, area, buf);
        portal.hits.clear();
        return None;
    }
    if let Some(x) = prompt_x {
        return Some((
            area.x + 2 + u16::try_from(x).unwrap_or(0),
            area.y + u16::try_from(h - 2).unwrap_or(0),
        ));
    }
    if help_cursor.is_some() {
        return help_cursor;
    }
    (portal.input() == InputMode::Insert && portal.overlay().is_none())
        .then_some((cursor_x, area.y + u16::try_from(search_y).unwrap_or(3)))
}

/// The region under the tabs in the preview layouts (decision 34): the search line
/// and its status line, the results band (with the bookmarks pane on its left) and
/// the preview beside, above or below it. Returns the lines and where the search
/// line is among them; records the rows' click targets.
fn arranged(
    portal: &mut Portal,
    look: &Look,
    area: Rect,
    iw: usize,
    region: usize,
    search: Vec<Span<'static>>,
    status: Vec<Span<'static>>,
) -> (Vec<Vec<Span<'static>>>, usize) {
    let (ax, ay) = (usize::from(area.x), usize::from(area.y));
    let PreviewConfig {
        layout, position, ..
    } = *portal.preview_config();
    let shows = portal.preview && portal.has_previews();
    let band_total = region.saturating_sub(2);
    let arr = tde_core::preview::arrange(
        layout,
        position,
        Space {
            cols: usize::from(area.width),
            body: band_total,
            pane: pane_wanted(portal),
            preview: shows,
        },
    );
    // Slim while the preview carries the details, rich without it (decision 34);
    // with no source at all the flag alone decides (tests).
    let style = if arr.preview.is_some() || (portal.preview && !portal.has_previews()) {
        RowStyle::Slim
    } else {
        RowStyle::Rich
    };
    let (mut above, mut below, beside) = match arr.preview {
        Some(Placement::Above { height }) => (height, 0, 0),
        Some(Placement::Below { height }) => (0, height, 0),
        Some(Placement::Beside { width }) => (0, 0, width),
        None => (0, 0, 0),
    };
    let mut rows_h = above.max(below);
    let mut band_h = band_total.saturating_sub(if rows_h > 0 { rows_h + 1 } else { 0 });
    let pane_w = arr.pane.unwrap_or(0);
    let list_w = arr.list;
    // Without the preview the slim row keeps its agent; beside it, the preview's
    // header has it (decision 34).
    let tag = arr.preview.is_none();
    let preview = match arr.preview {
        Some(_) if beside > 0 => preview_panel(portal, look, beside, band_h),
        Some(_) => preview_panel(portal, look, iw, rows_h),
        None => Panel::default(),
    };
    // A rows preview gives its empty lines to a list that runs out of room, down to
    // its floor, so a short preview does not cost rows.
    if rows_h > 0 {
        let floor = tde_core::preview::ROWS_MIN_PREVIEW.min(rows_h);
        let spare = rows_h - preview.lines.len().clamp(floor, rows_h);
        // Not while it loads: `Loading…` is one line, and the list would grow, then
        // shrink when the screen lands, moving the search line twice.
        if spare > 0 && !preview.loading {
            let need = body(portal, look, list_w, usize::MAX / 2, style, tag, pane_w > 0).len();
            let give = spare.min(need.saturating_sub(band_h));
            rows_h -= give;
            band_h += give;
            if above > 0 {
                above = rows_h;
            } else {
                below = rows_h;
            }
        }
    }
    let rule = || vec![Span::styled("─".repeat(iw), look.faint())];
    let mut out: Vec<Vec<Span<'static>>> = Vec::new();
    if above > 0 {
        for i in 0..above {
            out.push(preview.lines.get(i).cloned().unwrap_or_default());
        }
        out.push(rule());
    }
    let search_at = out.len();
    out.push(search);
    out.push(status);
    let band_top = out.len();
    let bottom = if portal.overlay().is_none() {
        which_key(portal, look, list_w)
    } else {
        Panel::default()
    };
    let avail = band_h.saturating_sub(bottom.lines.len()).max(1);
    let mut list = body(portal, look, list_w, avail, style, tag, pane_w > 0);
    list.truncate(avail);
    let pane = if pane_w > 0 {
        bookmarks_panel(portal, look)
    } else {
        Panel::default()
    };
    let list_x = ax + 2 + if pane_w > 0 { pane_w + 3 } else { 0 };
    for i in 0..band_h {
        let (spans, hit) = if i < avail {
            list.get(i).cloned().unwrap_or_default()
        } else {
            (
                bottom.lines.get(i - avail).cloned().unwrap_or_default(),
                None,
            )
        };
        let mut l = Vec::new();
        if pane_w > 0 {
            let cell = fit(pane.lines.get(i).cloned().unwrap_or_default(), pane_w);
            let n = pane_w.saturating_sub(width(&cell));
            l.extend(cell);
            l.push(Span::raw(" ".repeat(n)));
            l.push(Span::styled(" │ ", look.faint()));
        }
        let cell = fit(spans, list_w);
        let n = list_w.saturating_sub(width(&cell));
        l.extend(cell);
        if beside > 0 {
            l.push(Span::raw(" ".repeat(n)));
            l.push(Span::styled(" │ ", look.faint()));
            l.extend(fit(
                preview.lines.get(i).cloned().unwrap_or_default(),
                beside,
            ));
        }
        if let Some(hit) = hit {
            portal
                .hits
                .push((rect(list_x, ay + 3 + band_top + i, list_w, 1), hit));
        }
        out.push(l);
    }
    let base = ay + 3 + band_top + avail;
    for &(x, y, hw, hh, hit) in &bottom.hits {
        portal.hits.push((rect(list_x + x, base + y, hw, hh), hit));
    }
    if below > 0 {
        out.push(rule());
        for i in 0..below {
            out.push(preview.lines.get(i).cloned().unwrap_or_default());
        }
    }
    (out, search_at)
}

fn header(portal: &Portal, look: &Look, w: usize) -> Vec<Span<'static>> {
    let e = portal.entries();
    let down = e.hosts_with(HostStatus::Down).count();
    let loading = e.hosts_with(HostStatus::Loading).count();
    let need = portal.need_you();
    let sep = Span::styled(" · ", look.faint());
    let mut alerts = Vec::new();
    if down > 0 {
        alerts.push(vec![Span::styled(
            format!("{down} down"),
            look.state(State::Error),
        )]);
    }
    if loading > 0 {
        alerts.push(vec![Span::styled(
            format!("{loading} loading"),
            look.state(State::Working),
        )]);
    }
    if need > 0 {
        alerts.push(vec![Span::styled(
            format!("{need} need you"),
            look.state(State::Blocked).add_modifier(Modifier::BOLD),
        )]);
    }
    let hosts = vec![Span::raw(plural(e.hosts.len(), "host", "hosts"))];
    let live = (portal.mode() == Mode::Agents && portal.query().trim().is_empty())
        .then(|| vec![Span::styled(live_counts(portal), look.muted())]);
    // A chip for each source of the rows still out, while one is; the narrow
    // header drops those already in.
    let chips = crate::portal_feed::chips(look, portal.parts(), true);
    let chips_short = crate::portal_feed::chips(look, portal.parts(), false);
    // Where even those do not fit: how many sources are in, `⠹ 2/4`.
    let compact: Vec<Vec<Span<'static>>> = crate::portal_feed::bar(look, portal.parts(), true)
        .map(|b| vec![Span::styled(b, look.state(State::Working))])
        .into_iter()
        .collect();
    let narrow = w < NARROW_FEED + 2;
    let build = |long: bool, fewer: bool| {
        let mut left = vec![
            Span::raw("╭─ "),
            Span::styled("tde", look.accent().add_modifier(Modifier::BOLD)),
        ];
        if long {
            left.push(Span::styled(" · portal", look.muted()));
        }
        left.push(Span::raw(" "));
        let mut parts = Vec::new();
        // No hosts yet: the sessions are still loading, and their chip says so.
        if !e.hosts.is_empty() && (long || (alerts.is_empty() && chips.is_empty())) {
            parts.push(hosts.clone());
        }
        parts.extend(live.iter().cloned());
        let shown = if fewer {
            &compact
        } else if long {
            &chips
        } else {
            &chips_short
        };
        parts.extend(shown.iter().cloned());
        parts.extend(alerts.iter().cloned());
        let mut right = vec![Span::raw(" ")];
        right.extend(join(parts, &sep));
        right.push(Span::raw(" ─╮"));
        (left, right)
    };
    let fits = |(l, r): &(Vec<Span<'static>>, Vec<Span<'static>>)| width(l) + width(r) < w;
    let (mut left, mut right) = build(true, narrow);
    if !fits(&(left.clone(), right.clone())) {
        (left, right) = build(false, narrow);
    }
    // The chips cut short would hide what is still out: the count stays instead.
    if !fits(&(left.clone(), right.clone())) && !narrow {
        (left, right) = build(false, true);
    }
    let fill = w.saturating_sub(width(&left) + width(&right));
    left.push(Span::raw("─".repeat(fill)));
    left.extend(right);
    fit(left, w)
}

fn ago(now: i64, t: i64) -> String {
    match age(now, t).as_str() {
        "now" => "just now".to_owned(),
        a => format!("{a} ago"),
    }
}

/// The Agents header: `2 running, 1 ended 12m ago` (decision 58). Running is an
/// agent that is working, idle or blocked on a host that answers; one that is done,
/// failed or on a host that is down is not. Done ones are counted apart.
fn live_counts(portal: &Portal) -> String {
    let (now, window) = (portal.now(), portal.live_window());
    let rows = portal
        .entries()
        .rows
        .iter()
        .filter(|r| r.in_mode(Mode::Agents) && r.listed_in(Mode::Agents, now, window));
    let (mut running, mut done, mut ended, mut last) = (0, 0, 0, None::<i64>);
    for r in rows {
        if r.ended() {
            ended += 1;
            last = last.max(r.changed_at);
        } else if r.cached() {
            // Its state is old: neither running nor done.
        } else if matches!(r.state, Some(State::Working | State::Idle | State::Blocked)) {
            running += 1;
        } else if r.state == Some(State::Done) {
            done += 1;
        }
    }
    let mut parts = Vec::new();
    if running > 0 || (ended == 0 && done == 0) {
        parts.push(format!("{running} running"));
    }
    if done > 0 {
        parts.push(format!("{done} done"));
    }
    if ended > 0 {
        parts.push(match (ended, last) {
            (1, Some(t)) => format!("1 ended {}", ago(now, t)),
            (n, Some(t)) => format!("{n} ended, last {}", ago(now, t)),
            (n, None) => format!("{n} ended"),
        });
    }
    parts.join(", ")
}

/// The tabs, and where each one sits: `(mode, x, width)` within the line.
fn tabs(
    portal: &Portal,
    look: &Look,
    iw: usize,
) -> (Vec<Span<'static>>, Vec<(Mode, usize, usize)>) {
    let build = |words: bool| {
        let mut out = Vec::new();
        let mut spots = Vec::new();
        for (i, m) in Mode::ALL.into_iter().enumerate() {
            if i > 0 {
                out.push(Span::raw("  "));
            }
            let x = width(&out);
            let label = match (words, m.icon_kind()) {
                (false, Some(k)) => look.icons.kind(k).to_owned(),
                _ => m.label().to_owned(),
            };
            // A tab whose source is still out shows a spinner in place of its count.
            let n = crate::portal_feed::pending_mark(look, portal.parts(), m)
                .map_or_else(|| portal.count(m).to_string(), str::to_owned);
            if m == portal.mode() {
                // In brackets and the tab style, so it never reads as the selected
                // row's fill; the same width as the plain tab, so nothing moves.
                out.push(Span::styled(format!("[{label} {n}]"), look.active_tab()));
            } else {
                out.push(Span::styled(format!(" {label} "), look.muted()));
                out.push(Span::raw(format!("{n} ")));
            }
            spots.push((m, x, width(&out) - x));
        }
        (out, spots)
    };
    let words = build(true);
    if width(&words.0) <= iw {
        words
    } else {
        build(false)
    }
}

/// The mode a badge names. One table gives its colour on every surface, so a NORMAL
/// reads the same in the portal, the nav, the dashboard and the sidebar: it is the
/// focus border's, the one calm mode; typing, picking and the overlays that take
/// keys are the accent; a question that waits for a yes is the error colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModeBadge {
    /// `NORMAL`, `NOR`: keys are commands.
    Normal,
    /// `INSERT`, `INS`: keys are text.
    Insert,
    /// `VISUAL`: a selection is open.
    Visual,
    /// `ACTIONS`: the actions menu.
    Actions,
    /// `KILL?`, `CLOSE?`, `OVERWRITE?`: a confirm.
    Confirm,
}

impl ModeBadge {
    /// The colour the badge is drawn in.
    pub fn color(self, theme: &Theme) -> Color {
        match self {
            Self::Normal => theme.border_focus,
            Self::Insert | Self::Visual | Self::Actions => theme.accent,
            Self::Confirm => theme.status_error,
        }
    }
}

/// A mode badge: `text` in the colour of `mode`.
pub(crate) fn mode_badge(text: &str, mode: ModeBadge, look: &Look) -> Span<'static> {
    badge(text, mode.color(&look.theme))
}

/// Test helper: the foreground of the first cell of `word` in `buf`, the way a render
/// test asks which colour a mode badge was drawn in.
#[cfg(test)]
pub(crate) fn badge_fg(buf: &ratatui::buffer::Buffer, word: &str) -> Option<ratatui::style::Color> {
    let n = word.chars().count() as u16;
    (0..buf.area.height).find_map(|y| {
        (0..buf.area.width.saturating_sub(n)).find_map(|x| {
            let at: String = (0..n).map(|i| buf[(x + i, y)].symbol()).collect();
            (at == word).then(|| buf[(x, y)].fg)
        })
    })
}

pub(crate) fn badge(name: &str, color: Color) -> Span<'static> {
    Span::styled(
        name.to_owned(),
        Look::fg(color).add_modifier(Modifier::REVERSED | Modifier::BOLD),
    )
}

pub(crate) fn hints(out: &mut Vec<Span<'static>>, look: &Look, pairs: &[(String, &str)]) {
    for (k, what) in pairs {
        out.push(Span::raw("  "));
        out.push(Span::styled(k.clone(), look.muted()));
        out.push(Span::raw(format!(" {what}")));
    }
}

/// The mode line. Hints follow the mode (decisions 23 and 39): in insert, `]` and `/`
/// are typed, so they are not offered. An open prompt is edited here, and the
/// second value is where its cursor goes.
fn mode_line(portal: &Portal, look: &Look, iw: usize) -> (Vec<Span<'static>>, Option<usize>) {
    let map = portal.keymap();
    let key = |ctx: Context, a: Action| map.hint(ctx, a);
    let k = |s: &str| s.to_owned();
    let mut out = Vec::new();
    // The next stop of the cycle, written out where the line is wide enough (`→ web`),
    // else `next`: the key is pinned in the line, so the jumps are predictable.
    let next_text = match portal.next_stop() {
        Some(name) if iw > 80 => format!("→ {name}"),
        _ => "next".to_owned(),
    };
    let mut pin: Option<usize> = None;
    let mut pairs: Vec<(String, &str)> = Vec::new();
    if portal.picker().is_some() {
        out.push(badge(" DATE ", look.theme.accent));
        out.push(Span::raw(" "));
        hints(
            &mut out,
            look,
            // Spelled as the picker spells its own hints.
            &[(k("Enter"), "apply"), (k("Esc"), "close")],
        );
        return (out, None);
    }
    match portal.overlay() {
        Some(Overlay::Prompt {
            kind,
            text,
            targets,
        }) => {
            out.push(badge(&format!(" {} ", kind.label()), look.theme.accent));
            out.push(Span::raw(" "));
            let tag = *kind == PromptKind::Tag;
            let export = *kind == PromptKind::Export;
            // What is typed, as shown: an export path with the home as `~`.
            let full = if export {
                portal.shown_path(text)
            } else {
                text.clone()
            };
            // Under the tag field: the tags in use that the word typed starts, or
            // with nothing typed, the one separator rule.
            let say = if tag {
                let found = portal.tag_matches(text);
                if !found.is_empty() {
                    let shown: Vec<String> = found.iter().take(3).cloned().collect();
                    Some(format!("tab: {}", shown.join(" ")))
                } else if text.is_empty() {
                    Some("space or comma between tags".to_owned())
                } else {
                    None
                }
            } else {
                None
            };
            let say_w = say.as_ref().map_or(0, |s| s.chars().count() + 2);
            // What may stand on the right, fullest first. The way out (`esc`) is
            // always the last to go; hints give way from the middle.
            let esc = (k("esc"), "cancel");
            // A reply goes out on Enter: say so, not `ok`.
            let ok = (
                k("enter"),
                if *kind == PromptKind::Reply {
                    "send"
                } else {
                    "ok"
                },
            );
            let sets: Vec<Vec<(String, &str)>> = if tag {
                vec![
                    vec![
                        (k("tab"), "complete"),
                        ok.clone(),
                        (k("-tag"), "remove"),
                        esc.clone(),
                    ],
                    vec![ok, esc.clone()],
                    vec![esc],
                ]
            } else if *kind == PromptKind::Command {
                vec![
                    vec![
                        (k("tab"), "complete"),
                        (k("↑"), "history"),
                        ok.clone(),
                        esc.clone(),
                    ],
                    vec![ok, esc.clone()],
                    vec![esc],
                ]
            } else {
                vec![vec![ok, esc.clone()], vec![esc]]
            };
            let hint_spans = |set: &[(String, &str)]| {
                let mut r = Vec::new();
                hints(&mut r, look, set);
                r
            };
            let least = hint_spans(&sets[sets.len() - 1]);
            if *kind == PromptKind::Filter {
                out.push(Span::styled("filter › ", look.muted()));
            } else if *kind != PromptKind::Command {
                let what = match (kind, targets.as_slice()) {
                    (PromptKind::Tag | PromptKind::Export, [_, _, ..]) => {
                        plural(targets.len(), "conversation", "conversations")
                    }
                    _ => Portal::describe(targets),
                };
                let what = if iw < 70 && what.chars().count() > 14 {
                    format!("{}…", what.chars().take(13).collect::<String>())
                } else {
                    what
                };
                let label = format!("{what} › ");
                // An export path, and a tag suggestion, have priority over the row's
                // name: the name shows only when they fit beside it, so the folder or
                // the suggestion is seen.
                let need = full.chars().count() + if tag { say_w } else { 0 };
                let fits = width(&out) + label.chars().count() + need + width(&least) + 2 <= iw;
                // Dropping the name only helps a tag suggestion that then fits.
                let helps = width(&out) + need + width(&least) + 2 <= iw;
                if fits || (!export && (say.is_none() || !helps)) {
                    out.push(Span::styled(label, look.muted()));
                }
            }
            // A field longer than its room scrolls: its end, where the cursor is,
            // stays in sight.
            let floor = full.chars().count().min(if export { 24 } else { 10 });
            let right = sets
                .iter()
                .map(|s| hint_spans(s))
                .find(|r| width(&out) + floor + say_w + width(r) + 2 <= iw)
                .unwrap_or(least);
            let room = iw.saturating_sub(width(&out) + width(&right) + 2);
            let shown = if export {
                squeeze_path(&full, room)
            } else if tag {
                tail(&full, room)
            } else {
                full
            };
            out.push(Span::raw(shown));
            let x = width(&out);
            if let Some(say) = say
                && x + say_w + width(&right) + 1 < iw
            {
                out.push(Span::styled(format!("  {say}"), look.muted()));
            }
            return (spread(out, right, iw), Some(x));
        }
        Some(Overlay::Actions { .. }) => {
            out.push(mode_badge(" ACTIONS ", ModeBadge::Actions, look));
            pairs.extend([
                (k("j k"), "move"),
                (k("enter"), "run"),
                (k("letter"), "run it"),
                (k("esc"), "back"),
            ]);
        }
        Some(Overlay::Help { .. }) => {
            out.push(badge(" KEYS ", look.theme.accent));
            pairs.extend([
                (k("type"), "filter"),
                (k("↑ ↓"), "move"),
                (k("enter"), "run"),
                (k("esc"), "back"),
            ]);
        }
        Some(Overlay::Confirm(_)) => {
            out.push(mode_badge(" KILL? ", ModeBadge::Confirm, look));
            pairs.extend([(k("y"), "kill"), (k("n"), "cancel"), (k("esc"), "cancel")]);
        }
        Some(Overlay::Overwrite { .. }) => {
            out.push(mode_badge(" OVERWRITE? ", ModeBadge::Confirm, look));
            pairs.extend([
                (k("y"), "overwrite"),
                (k("n"), "cancel"),
                (k("esc"), "cancel"),
            ]);
        }
        None => {
            let (pending, arg) = portal.pending();
            match portal.input() {
                InputMode::Insert => {
                    out.push(mode_badge(" INSERT ", ModeBadge::Insert, look));
                    let ctx = Context::Insert;
                    for (a, what) in [
                        (Action::Normal, "normal"),
                        (Action::Actions, "actions"),
                        (Action::ClearQuery, "clear"),
                        (Action::Quit, "close"),
                    ] {
                        if let Some(h) = key(ctx, a) {
                            pairs.push((h, what));
                        }
                    }
                }
                InputMode::Normal | InputMode::Visual => {
                    let visual = portal.input() == InputMode::Visual;
                    if visual {
                        out.push(mode_badge(" VISUAL ", ModeBadge::Visual, look));
                    } else {
                        out.push(mode_badge(" NORMAL ", ModeBadge::Normal, look));
                    }
                    if !pending.is_empty() || arg.is_some() {
                        let mut typed = crate::keys::format_keys(pending);
                        if let Some(a) = arg {
                            typed =
                                format!("{} …", map.hint(Context::Normal, a).unwrap_or_default());
                        }
                        out.push(Span::raw(" "));
                        out.push(Span::styled(
                            typed,
                            look.accent().add_modifier(Modifier::BOLD),
                        ));
                        pairs.push((k("esc"), "cancel"));
                    } else if visual {
                        let ctx = Context::Normal;
                        for (a, what) in [
                            (Action::Toggle, "keep"),
                            (Action::Actions, "act on range"),
                            (Action::Back, "cancel"),
                        ] {
                            if let Some(h) = key(ctx, a) {
                                pairs.push((h, what));
                            }
                        }
                    } else if portal.mode() == Mode::History {
                        let ctx = Context::History;
                        // The hidden view is for showing things again: say how.
                        if portal.history().showing_hidden()
                            && let Some(h) = key(ctx, Action::Hide)
                        {
                            pairs.push((h, "unhide"));
                        }
                        for (a, b, what) in [
                            (Action::PrevDay, Action::NextDay, "day"),
                            (Action::PrevWeek, Action::NextWeek, "week"),
                        ] {
                            if let (Some(a), Some(b)) = (key(ctx, a), key(ctx, b)) {
                                pairs.push((format!("{a} {b}"), what));
                            }
                        }
                        for (a, b, what) in [
                            (Action::NextMode, Action::PrevMode, "tab"),
                            (Action::CycleGroup, Action::PrevGroup, "group"),
                        ] {
                            if let (Some(a), Some(b)) = (map.hint(ctx, a), map.hint(ctx, b)) {
                                pairs.push((format!("{a} {b}"), what));
                            }
                        }
                        for (a, what) in [
                            (Action::CycleSort, "sort"),
                            (Action::PickDate, "date"),
                            (Action::FilterBar, "filter"),
                            (Action::Switch, "resume"),
                            (Action::Actions, "actions"),
                            (Action::Help, "keys"),
                        ] {
                            if let Some(h) = key(ctx, a) {
                                pairs.push((h, what));
                            }
                        }
                    } else {
                        let ctx = Context::Normal;
                        if let Some(h) = key(ctx, Action::Search) {
                            pairs.push((h, "search"));
                        }
                        if let (Some(n), Some(p)) = (
                            map.hint(ctx, Action::NextMode),
                            map.hint(ctx, Action::PrevMode),
                        ) {
                            pairs.push((format!("{n} {p}"), "tab"));
                        }
                        // Rows that carry a mark letter can be reached with `'` and that
                        // letter: say so while one is on screen, or the letters read as
                        // decoration.
                        if portal.visible().any(|e| e.mark.is_some())
                            && let Some(h) = key(ctx, Action::Jump)
                        {
                            pairs.push((format!("{h}+mark"), "jump"));
                        }
                        // `]a`, written close, while something needs you: pinned, so it
                        // stays whatever else gives way.
                        if portal.can_cycle()
                            && let Some(h) = key(ctx, Action::AttentionNext)
                        {
                            pin = Some(pairs.len());
                            pairs.push((h.replace(' ', ""), next_text.as_str()));
                        }
                        for (a, what) in [
                            (Action::Actions, "actions"),
                            (Action::Visual, "select"),
                            (Action::Help, "keys"),
                            (Action::Quit, "close"),
                        ] {
                            if let Some(h) = key(ctx, a) {
                                pairs.push((h, what));
                            }
                        }
                    }
                }
            }
        }
    }
    out.push(Span::raw(" "));
    let right = portal
        .flash()
        .map(|f| {
            let style = if portal.flash_quiet() {
                look.muted()
            } else {
                look.accent()
            };
            vec![Span::styled(format!("{f} "), style)]
        })
        .unwrap_or_default();
    // The message gives way before the badge does: the mode is never cut, and nor is
    // the pinned `]a` hint beside it.
    let pinned_w = pin.map_or(0, |i| 2 + pairs[i].0.width() + 1 + pairs[i].1.width());
    let whole = right.clone();
    let right = if right.is_empty() {
        right
    } else {
        fit(right, iw.saturating_sub(width(&out) + 1 + pinned_w))
    };
    // Hints that do not fit go from the middle: the first ones say how to move,
    // the last ones how to get help and out, and a hint is never cut mid-word. A
    // gap of three keeps the last hint apart from the message.
    let room =
        iw.saturating_sub(width(&out) + width(&right) + if right.is_empty() { 0 } else { 3 });
    let hint_width = |p: &[(String, &str)]| {
        p.iter()
            .map(|(k, w)| 2 + k.width() + 1 + w.width())
            .sum::<usize>()
    };
    while pairs.len() > 1 && hint_width(&pairs) > room {
        // From the middle, but never the pinned one.
        let others: Vec<usize> = (0..pairs.len()).filter(|i| Some(*i) != pin).collect();
        if others.is_empty() || (pin.is_none() && others.len() == 1) {
            break;
        }
        let at = others[others.len() / 2];
        pairs.remove(at);
        if let Some(p) = pin
            && at < p
        {
            pin = Some(p - 1);
        }
    }
    // No hint fits beside the message, the pinned one included: the message takes
    // the room that was kept for it, so it is not cut for a hint that is not shown.
    let right = if hint_width(&pairs) > room {
        pairs.clear();
        if whole.is_empty() {
            right
        } else {
            fit(whole, iw.saturating_sub(width(&out) + 1))
        }
    } else {
        right
    };
    hints(&mut out, look, &pairs);
    if right.is_empty() {
        (out, None)
    } else {
        // The message wins over the hints: it says what just happened.
        (spread(out, right, iw), None)
    }
}

/// How old the caches of the hosts that are down are, for the banner: ` from 3h
/// ago` for one host, ` (nas 3h ago, vps 2d ago)` for more. Nothing for a host
/// whose cache has no time.
fn cache_ages(down: &[(String, Option<i64>)], now: i64) -> String {
    match down {
        [(_, Some(t))] => format!(" from {}", ago(now, *t)),
        [_] => String::new(),
        many => {
            let aged: Vec<String> = many
                .iter()
                .filter_map(|(h, t)| Some(format!("{h} {}", ago(now, (*t)?))))
                .collect();
            if aged.is_empty() {
                String::new()
            } else {
                format!(" ({})", aged.join(", "))
            }
        }
    }
}

/// The body lines: first-run block, hosts-down banner, then the rows from the one
/// at the top of the window, or the empty state. Scrolls to keep the cursor's row
/// in the `avail` lines.
fn body(
    portal: &mut Portal,
    look: &Look,
    iw: usize,
    avail: usize,
    style: RowStyle,
    tag: bool,
    pane: bool,
) -> Vec<Line_> {
    let mut out: Vec<Line_> = getting_started(portal, look)
        .into_iter()
        .map(|l| (l, None))
        .collect();
    let down: Vec<(String, Option<i64>)> = portal
        .entries()
        .hosts_with(HostStatus::Down)
        .map(|h| (h.id.to_string(), h.cached_at))
        .collect();
    if !down.is_empty() {
        out.push((
            vec![
                Span::raw("  "),
                Span::styled(
                    format!(
                        "{} {} unreachable · showing cache{}",
                        look.icons.state(State::Error),
                        plural(down.len(), "host", "hosts"),
                        cache_ages(&down, portal.now())
                    ),
                    look.state(State::Error),
                ),
            ],
            None,
        ));
        out.push((Vec::new(), None));
    }
    let hosts_loading: Vec<String> = portal
        .entries()
        .hosts_with(HostStatus::Loading)
        .map(|h| h.id.to_string())
        .collect();

    if portal.shown() == 0 {
        out.extend(
            empty_state(portal, look, &hosts_loading)
                .into_iter()
                .map(|l| (l, None)),
        );
        return out;
    }

    // At the foot of the list: each host and each source still out.
    let ell = crate::section::ellipsis(look.icons);
    let mut loading: Vec<(&'static str, Style, String)> = hosts_loading
        .iter()
        .map(|h| {
            (
                look.icons.state(State::Working),
                look.state(State::Working),
                format!("{h}: loading{ell}"),
            )
        })
        .collect();
    for p in portal.parts().iter().filter(|p| p.status.is_loading()) {
        loading.push(if p.stalled {
            (
                look.icons.state(State::Silent),
                look.warn(),
                format!("{}: not answered yet, still waiting", p.name()),
            )
        } else {
            (
                spinner_now(look.icons, look.motion()),
                look.state(State::Working),
                format!("{}: loading{ell}", p.name()),
            )
        });
    }
    let cursor = portal.cursor();
    // The phone has no preview: the cursor's blocked agent shows its card inline
    // (board FinderPhone).
    let card = (style == RowStyle::Rich)
        .then(|| portal.card_shown())
        .flatten();
    let silent = portal.silent_shown();
    // A row's lines, drawn when the window asks for it: a search can match thousands
    // of rows, and only the few that fit on screen are ever drawn.
    let draw_row = |portal: &mut Portal, i: usize| -> Vec<Vec<Span<'static>>> {
        let Some(e) = portal.row_at(i).cloned() else {
            return Vec::new();
        };
        let e = &e;
        let matches = portal.name_matches(&e.name, &e.haystack());
        // A session row wears what it rolls up, as the nav and the dash do.
        let shown = portal.collapsed(e);
        let e = &shown;
        let sel = Sel {
            cursor: i == cursor,
            chosen: portal.is_selected(i),
        };
        let inline = if sel.cursor { card.as_ref() } else { None };
        let mut lines = match style {
            RowStyle::Slim => vec![slim(
                e,
                &matches,
                sel,
                portal.now(),
                look,
                iw,
                RowOpts {
                    extra: tag,
                    marks: !pane,
                },
            )],
            RowStyle::Rich => rich(
                e,
                &matches,
                sel,
                portal.now(),
                look,
                iw,
                RowOpts {
                    extra: inline.is_none(),
                    marks: !pane,
                },
            ),
        };
        if sel.cursor {
            lines = lines.into_iter().map(|l| select(l, look, iw)).collect();
        } else {
            // What needs you wears the wash; under the cursor the selected fill wins.
            let needs = e
                .shown_state()
                .is_some_and(|s| tde_core::Attention::from_state(s).needs_you());
            lines = lines.into_iter().map(|l| look.wash(needs, l, iw)).collect();
        }
        if let Some(c) = inline {
            for l in card_lines(c, look, iw.saturating_sub(7), true) {
                let mut row = vec![bar(sel, look), Span::raw("      ")];
                row.extend(l);
                lines.push(fit(row, iw));
            }
        } else if sel.cursor
            && style == RowStyle::Rich
            && let Some(s) = &silent
        {
            // The detail line of a silent row, where there is no preview (50 columns).
            let mut row = vec![bar(sel, look), Span::raw("      ")];
            row.extend(silent_line(s, portal.now(), look, iw.saturating_sub(7)));
            lines.push(fit(row, iw));
        }
        if style == RowStyle::Rich {
            lines.push(Vec::new());
        }
        lines
    };
    // Keep the cursor's row in the window. When rows are cut below it, the last
    // line says how many: `… 3 more`.
    let total = portal.shown();
    let mut drawn: Vec<Option<Vec<Vec<Span<'static>>>>> = (0..total).map(|_| None).collect();
    let mut height = |portal: &mut Portal, i: usize| -> usize {
        drawn[i].get_or_insert_with(|| draw_row(portal, i)).len()
    };
    let mut window = |room: usize, portal: &mut Portal| {
        let mut top = portal.top.min(cursor);
        while top < cursor && (top..=cursor).map(|i| height(portal, i)).sum::<usize>() > room {
            top += 1;
        }
        // The rows from `top` that fit whole.
        let mut used = 0;
        let mut end = top;
        while end < total {
            let h = height(portal, end);
            if used + h > room {
                break;
            }
            used += h;
            end += 1;
        }
        (top, end.max((cursor + 1).min(total)))
    };
    let room = avail.saturating_sub(out.len()).max(1);
    // A host still loading keeps its line at the foot of the list whatever the
    // height: a list that fills the room must not push it out of sight. Only a list
    // too short for the cursor's row and those lines gives them up.
    let reserve = if room > loading.len() + 1 {
        loading.len()
    } else {
        0
    };
    let room = room - reserve;
    let (mut top, mut end) = window(room, portal);
    if end < total && room > 1 {
        (top, end) = window(room - 1, portal);
    }
    portal.top = top;
    for (i, lines) in drawn.iter_mut().enumerate().take(end).skip(top) {
        for l in lines.take().unwrap_or_default() {
            out.push((l, Some(Hit::Row(i))));
        }
    }
    if end < total {
        out.push((
            vec![Span::styled(
                format!("   … {} more", total - end),
                look.muted(),
            )],
            None,
        ));
        if reserve == 0 {
            return out;
        }
    }
    for (glyph, style, what) in loading {
        out.push((
            vec![
                Span::raw("   "),
                Span::styled(glyph, style),
                Span::styled(format!(" {what}"), look.muted()),
            ],
            None,
        ));
    }
    out
}

/// Fill a row with the selected background, to the full width. Its text takes
/// `text.selected` ([`Look::selected`]), except a logo's placeholder cells, whose
/// foreground names the image.
pub(crate) fn select(mut l: Vec<Span<'static>>, look: &Look, iw: usize) -> Vec<Span<'static>> {
    let pad_n = iw.saturating_sub(width(&l));
    l.push(Span::raw(" ".repeat(pad_n)));
    l.into_iter()
        .map(|s| {
            // A logo's placeholder cells name the image by their foreground: kept,
            // and never reversed. A span already reversed (the state glyph's chip)
            // keeps its own color.
            let style = if s.content.starts_with(crate::graphics::PLACEHOLDER)
                || s.style.add_modifier.contains(Modifier::REVERSED)
            {
                s.style
            } else if look.keeps_state_on_selected() {
                // A tint: the span keeps its own color (state, muted, accent), and
                // text with none is the body text.
                let fill = look.selected();
                let own = s
                    .style
                    .remove_modifier(Modifier::DIM)
                    .bg(fill.bg.unwrap_or_default());
                if own.fg.is_some() {
                    own
                } else {
                    own.fg(fill.fg.unwrap_or_default())
                }
            } else {
                s.style.patch(look.selected())
            };
            Span::styled(s.content, style)
        })
        .collect()
}

/// How a row is marked: the cursor's row, and rows in the selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sel {
    pub(crate) cursor: bool,
    pub(crate) chosen: bool,
}

/// What a portal row draws besides the row itself.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RowOpts {
    /// A slim row's agent tag, or whether a rich row ends with its message line.
    pub(crate) extra: bool,
    /// The bookmark's mark letter: off while the bookmarks pane lists it.
    pub(crate) marks: bool,
}

/// The `●` that marks a row in the selection (`*` in ASCII).
fn check_mark(look: &Look) -> &'static str {
    if look.icons == IconSet::Ascii {
        "*"
    } else {
        "●"
    }
}

/// The first column: `▌` on the cursor's row, `●` on selected rows (no state glyph
/// uses either). A row that is both keeps `▌` here and shows `●` in [`gap`].
pub(crate) fn bar(sel: Sel, look: &Look) -> Span<'static> {
    match (sel.cursor, sel.chosen) {
        (true, _) => Span::styled("▌", look.accent()),
        (false, true) => Span::styled(check_mark(look), look.selection()),
        (false, false) => Span::raw(" "),
    }
}

/// The cell between the mark and the state glyph: `●` only when the row is both the
/// cursor's and in the selection, because `bar` is showing `▌` then.
pub(crate) fn gap(sel: Sel, look: &Look) -> Span<'static> {
    if sel.cursor && sel.chosen {
        Span::styled(check_mark(look), look.selection())
    } else {
        Span::raw(" ")
    }
}

/// The bookmarks pane beside the results (decision 27): every bookmarked row with
/// its jump key, in the order the rows are kept.
fn bookmarks_panel(portal: &Portal, look: &Look) -> Panel {
    let mut p = Panel::default();
    p.lines.push(vec![Span::styled(
        "BOOKMARKS",
        Style::new().add_modifier(Modifier::BOLD),
    )]);
    // Until the bookmarks are resolved against every source, what they point at is
    // not known: a spinner, as their chip and tab show.
    let out = portal
        .parts()
        .iter()
        .find(|p| p.source == crate::portal_feed::Source::Bookmarks);
    if let Some(Load::Loading { since }) = out.map(|p| &p.status) {
        p.lines.push(crate::section::loading_spans(
            look,
            crate::portal_feed::Source::Bookmarks.what(),
            since.elapsed(),
        ));
        return p;
    }
    let marked: Vec<_> = portal.entries().rows.iter().filter(|e| e.pinned).collect();
    if marked.is_empty() {
        p.lines.push(vec![Span::styled(
            "None yet. b bookmarks the row.",
            look.muted(),
        )]);
    }
    for e in marked {
        let key = e.mark.map_or_else(|| " ".to_owned(), |c| c.to_string());
        p.lines.push(vec![
            Span::styled(format!("{key} "), look.mark()),
            Span::styled(look.icons.kind(e.kind).to_owned(), look.accent()),
            Span::raw(format!(" {}", e.name)),
        ]);
    }
    p
}

/// The preview of the row under the cursor (decision 18), `w` columns by `h` lines:
/// a title line, what the row is, then what was read for it. A live session shows
/// its windows and panes, then its focused pane's screen; a live agent its state,
/// message and time in state, then its screen; a pane its screen; a saved
/// conversation History's preview; a project (and a bookmarked directory) its VCS
/// summary and README. A `preview.<kind>.command` replaces what is read.
fn preview_panel(portal: &mut Portal, look: &Look, w: usize, h: usize) -> Panel {
    let mut p = Panel::default();
    let bold = Style::new().add_modifier(Modifier::BOLD);
    let Some(Subject {
        entry: e,
        kind,
        want,
    }) = portal.preview_subject()
    else {
        p.lines.push(vec![Span::styled("PREVIEW", bold)]);
        p.lines
            .push(vec![Span::styled("Nothing to preview.", look.muted())]);
        return p;
    };
    if kind == PreviewKind::Conversation && want.is_none() {
        return crate::history_view::preview(portal, look, w, h);
    }
    // A short preview (a top band at 80x24) keeps its room for what was read: one
    // title line, no directory, no blank line, at most one pane.
    let compact = h < 10;
    let title = match kind {
        PreviewKind::Session => "SESSION",
        PreviewKind::Pane => "PANE",
        PreviewKind::Agent => "AGENT",
        PreviewKind::Conversation => "CONVERSATION",
        PreviewKind::Project => "PROJECT",
        PreviewKind::Bookmark => "BOOKMARK",
    };
    // The row beside it already shows the state, host and age (decision 34): the
    // header adds what the slim row leaves out, the agent by its full name.
    let mut head = vec![
        Span::styled(title, bold),
        Span::styled(format!(" · {}", e.name), look.muted()),
    ];
    if kind == PreviewKind::Agent
        && let Some(prog) = &e.program
    {
        head.push(Span::styled(format!(" · {prog}"), look.muted()));
    }
    let panes = portal
        .entries()
        .panes
        .get(&e.id)
        .cloned()
        .unwrap_or_default();
    let gone = match kind {
        PreviewKind::Agent => e.gone,
        PreviewKind::Session => !panes.is_empty() && panes.iter().all(|p| p.gone),
        _ => false,
    };
    // What the row says of a removed worktree, in the same words, then the title
    // its program set (the conversation's, for Claude Code), cut after a word to
    // the room left: the title goes first, never the gone mark or `stale`.
    if gone {
        head.push(Span::styled(
            format!(" · {}", crate::nav::GONE),
            look.muted(),
        ));
    }
    if kind == PreviewKind::Agent
        && let Some(t) = &e.title
    {
        let room = w
            .saturating_sub(width(&head))
            .saturating_sub(" · ".width() + " · stale".width());
        if let Some(t) = crate::nav::cut_title(t, room) {
            head.push(Span::styled(format!(" · {t}"), look.muted()));
        }
    }
    p.lines.push(head);
    // A blocked agent, or a session carrying one, shows its card: an agent's under
    // its title, a session's after its directory and panes.
    let card = matches!(kind, PreviewKind::Agent | PreviewKind::Session)
        .then(|| portal.card_shown())
        .flatten();
    match kind {
        PreviewKind::Agent if card.is_some() => {}
        PreviewKind::Agent => {
            if let Some(msg) = &e.message {
                p.lines.push(vec![
                    Span::styled("msg ", look.muted()),
                    Span::raw(msg.clone()),
                ]);
            }
        }
        PreviewKind::Session => {
            if !compact && let Some(path) = &e.path {
                p.lines.push(vec![Span::styled(path.clone(), look.muted())]);
            }
            // A few panes, so the screen keeps most of the room.
            let room = if compact { 1 } else { (h / 3).max(1) };
            for (i, pane) in panes.iter().enumerate() {
                if i + 1 == room && panes.len() > room {
                    p.lines.push(vec![Span::styled(
                        format!("  +{} more panes", panes.len() - i),
                        look.muted(),
                    )]);
                    break;
                }
                p.lines.push(pane_line(pane, look));
            }
        }
        PreviewKind::Pane | PreviewKind::Bookmark => {
            if !compact && let Some(path) = &e.path {
                p.lines.push(vec![Span::styled(path.clone(), look.muted())]);
            }
        }
        PreviewKind::Project => {
            // What tells two names on one directory apart: the directory (in the
            // header when the preview is short), what it runs, and who else is there.
            if let Some(path) = &e.path {
                if compact {
                    p.lines[0].push(Span::styled(format!(" · {path}"), look.muted()));
                } else {
                    p.lines.push(vec![Span::styled(path.clone(), look.muted())]);
                }
            }
            let mut about: Vec<Vec<Span<'static>>> = Vec::new();
            if let Some(cmd) = e
                .path
                .as_deref()
                .and_then(|dir| portal.startup_of(&e.name, dir))
            {
                about.push(vec![
                    Span::styled("runs ", look.muted()),
                    Span::raw(cmd.to_owned()),
                ]);
            }
            if let Some(others) = portal.entries().shared.get(&e.id) {
                about.push(vec![
                    Span::styled("also: ", look.muted()),
                    Span::raw(others.join(", ")),
                ]);
            }
            if compact && !about.is_empty() {
                let mut line = Vec::new();
                for (i, a) in about.into_iter().enumerate() {
                    if i > 0 {
                        line.push(Span::styled(" · ", look.faint()));
                    }
                    line.extend(a);
                }
                p.lines.push(line);
            } else {
                p.lines.extend(about);
            }
        }
        PreviewKind::Conversation => {}
    }
    // A silent agent has nothing to answer: its card is one line of what to do.
    let silent = card
        .is_none()
        .then(|| portal.silent_shown())
        .flatten()
        .filter(|_| matches!(kind, PreviewKind::Agent | PreviewKind::Session));
    if let Some(c) = &card {
        if kind == PreviewKind::Session && !compact {
            p.lines.push(Vec::new());
        }
        p.lines.extend(card_lines(c, look, w, false));
    } else if let Some(s) = &silent {
        if kind == PreviewKind::Session && !compact {
            p.lines.push(Vec::new());
        }
        p.lines.push(silent_line(s, portal.now(), look, w));
    }
    // A blank row between the card and the screen, at every size.
    if !compact || card.is_some() || silent.is_some() {
        p.lines.push(Vec::new());
    }
    // The screen's own choice lines would read as a second card: while a card
    // shows, in any state, they are left out, and blank rows do not pile up.
    let drop_choices = card.is_some();
    let screen_of = |lines: &[Vec<Span<'static>>]| -> Vec<Vec<Span<'static>>> {
        let mut out: Vec<Vec<Span<'static>>> = Vec::new();
        for l in lines {
            let text: String = l.iter().map(|s| s.content.as_ref()).collect();
            if drop_choices && crate::card::is_choice_line(&text) {
                continue;
            }
            let blank = text.trim().is_empty();
            if drop_choices
                && blank
                && out.last().is_some_and(|p: &Vec<Span<'static>>| {
                    p.iter().all(|s| s.content.trim().is_empty())
                })
            {
                continue;
            }
            out.push(l.clone());
        }
        out
    };
    // Under a card, a tail too short to read (under two rows) is left out.
    let tail_room = |room: usize| if card.is_some() && room < 2 { 0 } else { room };
    let Some(want) = want else {
        let why = if e.cached() {
            let state = if e.host_status == HostStatus::Loading {
                "still loading"
            } else {
                "down"
            };
            format!("{} is {state}: nothing live to show.", e.host)
        } else {
            "Nothing to preview.".to_owned()
        };
        p.lines.push(vec![Span::styled(why, look.muted())]);
        return p;
    };
    let room = h.saturating_sub(p.lines.len());
    match portal.preview_of(&want) {
        None => {}
        Some(Preview::Loading) => {
            p.lines.push(vec![Span::styled("Loading…", look.muted())]);
            p.loading = true;
        }
        Some(Preview::TimedOut) => {
            p.lines.push(vec![Span::styled(
                "The preview took too long to read.",
                look.muted(),
            )]);
        }
        Some(Preview::Ready(Shown::Failed(why))) => {
            p.lines.push(vec![Span::styled(
                format!("No preview: {why}"),
                look.muted(),
            )]);
        }
        Some(Preview::Stale(shown)) => {
            // The last good screen: the latest read failed or took too long.
            p.lines[0].push(Span::styled(" · stale", look.muted()));
            if let Shown::Lines(lines) = shown {
                let lines = screen_of(lines);
                let room = tail_room(room);
                let skip = lines.len().saturating_sub(room);
                p.lines.extend(
                    lines.into_iter().skip(skip).skip_while(|l| {
                        drop_choices && l.iter().all(|s| s.content.trim().is_empty())
                    }),
                );
            }
        }
        Some(Preview::Ready(Shown::Lines(lines))) => {
            if lines.is_empty() {
                p.lines.push(vec![Span::styled("(empty)", look.muted())]);
            }
            // The bottom of a screen is where the prompt and the latest output are:
            // when room is short, the top goes.
            let lines = screen_of(lines);
            let room = tail_room(room);
            let skip = lines.len().saturating_sub(room);
            p.lines.extend(
                lines
                    .into_iter()
                    .skip(skip)
                    .skip_while(|l| drop_choices && l.iter().all(|s| s.content.trim().is_empty())),
            );
        }
        Some(Preview::Ready(Shown::Project(preview, readme))) => {
            if let Some(v) = &preview.vcs {
                let style = if v.dirty() {
                    look.state(State::Working)
                } else {
                    look.muted()
                };
                p.lines.push(vec![Span::styled(v.line(), style)]);
                p.lines.push(Vec::new());
            }
            if preview.readme.is_empty() {
                p.lines.push(vec![Span::styled(
                    if preview.vcs.is_some() {
                        "No README."
                    } else {
                        "No repo, no README."
                    },
                    look.muted(),
                )]);
            }
            for line in readme {
                p.lines.push(look.highlighted(line));
            }
        }
    }
    p.lines.truncate(h.max(1));
    p
}

/// A silent agent's card, one line (story tde-attention-cycle): what to act on, since
/// there is nothing to answer. `◌ pi · no output 25m · ⏎ jump`, shortened to fit `w`.
pub(crate) fn silent_line(
    s: &crate::portal::SilentShown,
    now: i64,
    look: &Look,
    w: usize,
) -> Vec<Span<'static>> {
    let age = s
        .since
        .map_or_else(String::new, |t| format!(" {}", age(now, t)));
    let full = format!("{} · no output{age} · ⏎ jump", s.program);
    let text = if full.width() + 2 <= w {
        full
    } else {
        format!("{} · {}{age} · ⏎", s.program, "silent")
    };
    vec![
        Span::styled(
            look.icons.state(State::Silent).to_owned(),
            look.state(State::Silent),
        ),
        Span::raw(" "),
        Span::styled(text, look.muted()),
    ]
}

/// A blocked agent's card (story tde-blocked-card), `w` columns wide: the question
/// (a permission's command wraps and is never cut silently), its choices, then the
/// hint ([`crate::card::hint`]). A choice waiting for its second press keeps its
/// label and says so in its place, `2 Always · press again`. A question a fresh read
/// found new is marked `new`. On the phone the choices are padded buttons with a
/// blank row above and below (decision 37).
pub(crate) fn card_lines(
    c: &CardShown,
    look: &Look,
    w: usize,
    phone: bool,
) -> Vec<Vec<Span<'static>>> {
    let bold = Style::new().add_modifier(Modifier::BOLD);
    let mut lead = vec![
        Span::styled(
            look.icons.state(State::Blocked).to_owned(),
            look.state(State::Blocked),
        ),
        Span::raw(" "),
    ];
    if c.new {
        lead.push(Span::styled(
            "new",
            look.accent().add_modifier(Modifier::REVERSED),
        ));
        lead.push(Span::raw(" "));
    }
    let room = w.saturating_sub(width(&lead)).max(8);
    let mut out = Vec::new();
    let approval = c.card.kind == crate::card::CardKind::Approval;
    for (i, l) in crate::nav::question_rows(&c.card.question, room, approval)
        .into_iter()
        .enumerate()
    {
        let mut row = if i == 0 {
            lead.clone()
        } else {
            vec![Span::raw(" ".repeat(width(&lead)))]
        };
        row.push(Span::styled(l, bold));
        out.push(fit(row, w));
    }
    let live = matches!(c.status, CardStatus::Open | CardStatus::Checking(_));
    if c.has_choices() && live {
        let shown: Vec<Span<'static>> = c
            .card
            .choices
            .iter()
            .map(|ch| {
                let armed = c.armed == Some(ch.key);
                let text = if armed {
                    press_again(ch)
                } else {
                    format!("{} {}", ch.key, ch.short())
                };
                let style = if armed {
                    look.accent()
                        .add_modifier(Modifier::BOLD | Modifier::REVERSED)
                } else if phone {
                    look.muted().add_modifier(Modifier::REVERSED)
                } else {
                    Style::new()
                };
                Span::styled(if phone { format!(" {text} ") } else { text }, style)
            })
            .collect();
        let gap = if phone { "  " } else { "   " };
        let mut row = vec![Span::raw("  ")];
        for (i, s) in shown.iter().enumerate() {
            if i > 0 {
                row.push(Span::raw(gap));
            }
            row.push(s.clone());
        }
        if phone {
            out.push(Vec::new());
        }
        if width(&row) <= w {
            out.push(row);
        } else {
            // Too wide for one row: one per row, as the agent's own menu has them,
            // padded to one width.
            let widest = shown.iter().map(|s| s.content.width()).max().unwrap_or(0);
            for s in shown {
                let pad = widest.saturating_sub(s.content.width());
                let padded = Span::styled(format!("{}{}", s.content, " ".repeat(pad)), s.style);
                out.push(fit(vec![Span::raw("  "), padded], w));
            }
        }
        if phone {
            out.push(Vec::new());
        }
    }
    // Waiting is not an error: only the armed choice's hint is accented.
    let style = if c.armed.is_some() {
        look.accent()
    } else {
        look.muted()
    };
    // The parts that fit, the last ones going first.
    let mut parts = c.hint.clone();
    while parts.len() > 1 && 2 + parts.join(" · ").width() > w {
        parts.pop();
    }
    if !parts.is_empty() {
        out.push(fit(
            vec![Span::raw("  "), Span::styled(parts.join(" · "), style)],
            w,
        ));
    }
    out
}

/// One pane of a session preview: its state glyph, its window (`1:api`), then what
/// runs in it (the agent by its full name, else the command), then its state. The
/// multiplexer's own id (`%3`) shows only when there is nothing else to name it by.
fn pane_line(pane: &crate::entry::PaneInfo, look: &Look) -> Vec<Span<'static>> {
    let mut l = vec![Span::raw("  ")];
    // A pane in a removed worktree is a leftover: no state glyph, muted, and the
    // nav's words for it.
    l.push(match pane.state {
        Some(st) if !pane.gone => {
            let (glyph, style) = look.live(st);
            Span::styled(glyph, style)
        }
        _ => Span::raw(" "),
    });
    l.push(Span::raw(" "));
    if let Some((index, name)) = &pane.window {
        let tone = if pane.gone {
            look.muted()
        } else {
            look.accent()
        };
        l.push(Span::styled(format!("{index}:{name} "), tone));
    }
    match pane.agent.as_ref().or(pane.command.as_ref()) {
        Some(what) if pane.gone => l.push(Span::styled(what.clone(), look.muted())),
        Some(what) => l.push(Span::raw(what.clone())),
        None => {
            let tail = pane
                .id
                .as_str()
                .rsplit(['/', ':'])
                .next()
                .unwrap_or_default();
            l.push(Span::styled(tail.to_owned(), look.muted()));
        }
    }
    if pane.gone {
        l.push(Span::styled(
            format!(" · {}", crate::nav::GONE),
            look.muted(),
        ));
    }
    // The state is the glyph: its word is on the row beside the preview.
    l
}

/// The actions menu's hint for the send-to-agent chord (decision 57 as amended):
/// the menu opens on `a` and sends on `a`, so `a a` from normal mode is one chord.
fn send_chord_hint(portal: &Portal) -> Option<String> {
    portal
        .menu_chord(Action::Send)
        .map(|c| format!(" chord: {c} sends to the agent"))
}

/// The key bound to the actions menu, normal mode first, for panel titles.
fn actions_key(portal: &Portal) -> Option<String> {
    let map = portal.keymap();
    [Context::Normal, Context::Insert]
        .into_iter()
        .find_map(|c| map.hint(c, Action::Actions))
}

/// The actions menu or the kill card, in the preview's place (decision 32).
fn side_panel(portal: &Portal, look: &Look, overlay: Option<&Overlay>, w: usize) -> Panel {
    let mut p = Panel::default();
    let bold = Style::new().add_modifier(Modifier::BOLD);
    match overlay {
        Some(Overlay::Actions { cursor }) => {
            p.lines.push(vec![
                Span::styled("ACTIONS", bold),
                Span::styled(
                    format!(" · {}", Portal::describe(&portal.targets())),
                    look.muted(),
                ),
                Span::styled(
                    actions_key(portal).map_or_else(String::new, |k| format!(" · {k}")),
                    look.muted(),
                ),
            ]);
            p.lines.push(Vec::new());
            for (i, entry) in portal.menu_entries().iter().enumerate() {
                // A section's heading (`menus.portal[].title`), above its first item.
                if let Some(h) = &entry.heading {
                    if i > 0 {
                        p.lines.push(Vec::new());
                    }
                    p.lines.push(vec![Span::styled(h.clone(), look.muted())]);
                }
                let (key, label) = (&entry.key, &entry.label);
                let key = key.map_or(' ', |k| k);
                let mut l = vec![
                    bar(
                        Sel {
                            cursor: i == *cursor,
                            chosen: false,
                        },
                        look,
                    ),
                    Span::styled(
                        format!(" {key}  "),
                        look.accent().add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(label.clone()),
                ];
                if i == *cursor {
                    l = select(l, look, w);
                }
                p.hits.push((0, p.lines.len(), w, 1, Hit::Menu(i)));
                p.lines.push(l);
            }
            if let Some(hint) = send_chord_hint(portal) {
                p.lines.push(Vec::new());
                p.lines.push(vec![Span::styled(hint, look.muted())]);
            }
        }
        Some(Overlay::Overwrite { path, .. }) => {
            p.lines.push(vec![Span::styled(
                format!(
                    "Overwrite {}?",
                    tail(&file_name(path), w.saturating_sub(12).max(8))
                ),
                look.state(State::Error).add_modifier(Modifier::BOLD),
            )]);
            p.lines.push(Vec::new());
            for l in wrap_path(&portal.shown_path(path), w.saturating_sub(2).max(8)) {
                p.lines.push(vec![Span::raw(format!("  {l}"))]);
            }
            p.lines.push(Vec::new());
            p.lines
                .push(vec![Span::styled("It already exists.", look.muted())]);
            p.lines.push(Vec::new());
            let y = p.lines.len();
            let (line, spots) = buttons(
                look,
                &[
                    ("y", "overwrite", Hit::Confirm(true), Btn::Danger),
                    ("n", "cancel", Hit::Confirm(false), Btn::Plain),
                ],
                14,
            );
            for (x, bw, hit) in spots {
                p.hits.push((x, y, bw, 1, hit));
            }
            p.lines.push(line);
        }
        Some(Overlay::Confirm(targets)) => {
            p.lines.push(vec![Span::styled(
                format!("Kill {}?", Portal::describe(targets)),
                look.state(State::Error).add_modifier(Modifier::BOLD),
            )]);
            p.lines.push(Vec::new());
            for t in targets.iter().take(6) {
                p.lines.push(vec![Span::raw(format!("  {}", t.name))]);
            }
            p.lines.push(Vec::new());
            p.lines.push(vec![Span::styled(
                "Its panes and agents stop.",
                look.muted(),
            )]);
            p.lines.push(Vec::new());
            let y = p.lines.len();
            let (line, spots) = buttons(
                look,
                &[
                    ("y", "kill", Hit::Confirm(true), Btn::Danger),
                    ("n", "cancel", Hit::Confirm(false), Btn::Plain),
                ],
                12,
            );
            for (x, bw, hit) in spots {
                p.hits.push((x, y, bw, 1, hit));
            }
            p.lines.push(line);
        }
        _ => {}
    }
    p
}

/// Padded buttons with a blank cell between them: the line, and each button's
/// `(x, width, hit)`.
/// The last `max` columns of `s`, led by `…` when it was cut.
fn tail(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_owned();
    }
    let keep = max.saturating_sub(1);
    let rest: String = s.chars().skip(n - keep).collect();
    format!("…{rest}")
}

/// `path` in `room` columns with its folder still named: `…/exports/…ware.md`.
/// The folder gets at most half the room, the file name's end the rest.
fn squeeze_path(path: &str, room: usize) -> String {
    let n = path.chars().count();
    if n <= room {
        return path.to_owned();
    }
    let p = std::path::Path::new(path);
    let (Some(dir), Some(file)) = (
        p.parent()
            .and_then(|d| d.file_name())
            .map(|d| d.to_string_lossy()),
        p.file_name().map(|f| f.to_string_lossy()),
    ) else {
        return tail(path, room);
    };
    // `…/` + folder + `/` + at least 8 of the file name, or give up on the folder.
    let dir_room = (room / 2).saturating_sub(3).min(dir.chars().count());
    if dir_room < 4 || room < dir_room + 3 + 8 {
        return tail(path, room);
    }
    let dir = if dir.chars().count() > dir_room {
        format!("{}…", dir.chars().take(dir_room - 1).collect::<String>())
    } else {
        dir.into_owned()
    };
    let file_room = room - dir.chars().count() - 3;
    format!("…/{dir}/{}", tail(&file, file_room))
}

/// The file name of `path`, as the card names it.
fn file_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map_or_else(|| path.to_owned(), |n| n.to_string_lossy().into_owned())
}

/// `path` in lines of at most `w` columns, broken after a `/`. A piece that is
/// longer than a line alone is cut from the front with `…`, so the end of the name
/// (`.md`) is never lost.
fn wrap_path(path: &str, w: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut line = String::new();
    for part in path.split_inclusive('/') {
        if !line.is_empty() && line.chars().count() + part.chars().count() > w {
            out.push(std::mem::take(&mut line));
        }
        line.push_str(part);
    }
    if !line.is_empty() {
        out.push(line);
    }
    out.into_iter().map(|l| tail(&l, w)).collect()
}

/// How a button is drawn: plain, the current one, or the destructive choice.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Btn {
    Plain,
    Current,
    Danger,
}

impl Btn {
    fn style(self, look: &Look) -> Style {
        match self {
            Btn::Plain => look.button(false),
            Btn::Current => look.button(true),
            Btn::Danger => look.danger_button(),
        }
    }
}

fn buttons(
    look: &Look,
    items: &[(&str, &str, Hit, Btn)],
    bw: usize,
) -> (Vec<Span<'static>>, Vec<(usize, usize, Hit)>) {
    let mut out = Vec::new();
    let mut spots = Vec::new();
    for (i, (key, label, hit, kind)) in items.iter().enumerate() {
        if i > 0 {
            out.push(Span::raw(" "));
        }
        let x = width(&out);
        let glyph = if *kind == Btn::Danger { "✗ " } else { "" };
        let text = pad(&format!(" {key}  {glyph}{label}"), bw);
        out.push(Span::styled(text, kind.style(look)));
        spots.push((x, bw, *hit));
    }
    (out, spots)
}

/// The actions menu or the kill card as a bottom sheet, below 80 columns (decision 32).
/// Buttons are two lines tall with a blank cell between them, so a tap on the
/// phone lands on one (decision 37).
fn sheet(portal: &Portal, look: &Look, overlay: Option<&Overlay>, w: usize) -> Panel {
    let mut p = Panel::default();
    let title = match overlay {
        Some(Overlay::Confirm(t)) => format!(" kill {}? ", Portal::describe(t)),
        Some(Overlay::Overwrite { path, .. }) => format!(
            " overwrite {}? ",
            tail(&file_name(path), w.saturating_sub(16).max(8))
        ),
        _ => match actions_key(portal) {
            Some(k) => format!(" actions · {} · {k} ", Portal::describe(&portal.targets())),
            None => format!(" actions · {} ", Portal::describe(&portal.targets())),
        },
    };
    let tw = title.width();
    p.lines.push(vec![
        Span::styled("── ".to_owned(), look.faint()),
        Span::styled(title, Style::new().add_modifier(Modifier::BOLD)),
        Span::styled("─".repeat(w.saturating_sub(tw + 3)), look.faint()),
    ]);
    let menu = portal.menu_items();
    let items: Vec<(String, &str, Hit, Btn)> = match overlay {
        Some(Overlay::Actions { cursor }) => menu
            .iter()
            .enumerate()
            .map(|(i, (k, label))| {
                (
                    k.map_or_else(|| " ".to_owned(), |k| k.to_string()),
                    label.as_str(),
                    Hit::Menu(i),
                    if i == *cursor {
                        Btn::Current
                    } else {
                        Btn::Plain
                    },
                )
            })
            .collect(),
        Some(Overlay::Confirm(_)) => vec![
            ("y".to_owned(), "kill", Hit::Confirm(true), Btn::Danger),
            ("n".to_owned(), "cancel", Hit::Confirm(false), Btn::Plain),
        ],
        Some(Overlay::Overwrite { .. }) => vec![
            ("y".to_owned(), "overwrite", Hit::Confirm(true), Btn::Danger),
            ("n".to_owned(), "cancel", Hit::Confirm(false), Btn::Plain),
        ],
        _ => Vec::new(),
    };
    let per = if w >= 60 { 3 } else { 2 };
    let bw = (w.saturating_sub(per - 1)) / per;
    for row in items.chunks(per) {
        let y = p.lines.len();
        let mut line = Vec::new();
        for (i, (key, label, hit, kind)) in row.iter().enumerate() {
            if i > 0 {
                line.push(Span::raw(" "));
            }
            let x = width(&line);
            let on = *kind == Btn::Current;
            let style = kind.style(look);
            let glyph = if *kind == Btn::Danger { "✗ " } else { "" };
            // A label too long for its button takes its short form, then is cut:
            // a button never runs into the next one or past the border.
            let text = format!(" {key}  {glyph}{label}");
            let text = if text.chars().count() > bw {
                format!(" {key}  {glyph}{}", short_label(label))
            } else {
                text
            };
            let text: String = text.chars().take(bw).collect();
            let text = pad(&text, bw);
            if on && look.keeps_state_on_selected() {
                // The current one carries the row's `▌`, as every selected row does.
                let rest: String = text.chars().skip(1).collect();
                line.push(Span::styled("▌", style.fg(tui_color(look.theme.accent))));
                line.push(Span::styled(rest, style));
            } else {
                line.push(Span::styled(text, style));
            }
            p.hits.push((x, y, bw, 2, *hit));
        }
        p.lines.push(line);
        p.lines.push(Vec::new());
    }
    if matches!(overlay, Some(Overlay::Actions { .. }))
        && let Some(hint) = send_chord_hint(portal)
    {
        p.lines.push(vec![Span::styled(hint, look.muted())]);
    }
    p
}

/// The short form of a menu label, for narrow buttons.
fn short_label(label: &str) -> &str {
    match label {
        "copy resume command" => "copy resume",
        "export markdown" => "export",
        "resume in pane" => "resume",
        "command line" => "command",
        "open project" => "project",
        other => other,
    }
}

/// which-key: what can follow the keys pressed so far (decision 23).
fn which_key(portal: &Portal, look: &Look, w: usize) -> Panel {
    let mut p = Panel::default();
    let (pending, arg) = portal.pending();
    let cells: Vec<(String, String)> = match arg {
        Some(Action::MarkAs) => {
            let mut v = vec![("a-z".to_owned(), "bookmark on that letter".to_owned())];
            v.extend(portal.entries().rows.iter().filter_map(|e| {
                e.mark
                    .map(|m| (m.to_string(), format!("taken: {}", e.name)))
            }));
            v
        }
        Some(_) => {
            let mut v: Vec<(String, String)> = portal
                .entries()
                .rows
                .iter()
                .filter_map(|e| e.mark.map(|m| (m.to_string(), e.name.clone())))
                .collect();
            v.sort();
            if v.is_empty() {
                v.push(("".to_owned(), "no bookmarks yet".to_owned()));
            }
            v
        }
        None if !pending.is_empty() => portal
            .continuations()
            .into_iter()
            .map(|(k, a)| (k, a.what().to_owned()))
            .collect(),
        None => return p,
    };
    let title = match arg {
        Some(a) => format!(
            " {} … ",
            portal.keymap().hint(Context::Normal, a).unwrap_or_default()
        ),
        None => format!(" {} … ", crate::keys::format_keys(pending)),
    };
    p.lines.push(vec![
        Span::styled("── ".to_owned(), look.faint()),
        Span::styled(title.clone(), look.accent().add_modifier(Modifier::BOLD)),
        Span::styled(
            "─".repeat(w.saturating_sub(title.width() + 3)),
            look.faint(),
        ),
    ]);
    let cw = 26.min(w);
    let per = (w / cw).max(1);
    for row in cells.chunks(per) {
        let mut line = Vec::new();
        for (k, what) in row {
            let cell = vec![
                Span::styled(
                    format!(" {}", pad(k, 4)),
                    look.accent().add_modifier(Modifier::BOLD),
                ),
                Span::raw(what.clone()),
            ];
            let mut cell = fit(cell, cw - 1);
            let n = cw.saturating_sub(width(&cell));
            cell.push(Span::raw(" ".repeat(n)));
            line.extend(cell);
        }
        p.lines.push(line);
    }
    p
}

/// The `?` menu (decision 23): a filter line, then every key grouped, scrolled to
/// keep the highlighted entry in view. Returns the lines and where the filter's
/// cursor goes.
fn help_body(
    portal: &Portal,
    look: &Look,
    query: &str,
    cursor: usize,
    h: usize,
    w: usize,
) -> (Vec<Line_>, usize) {
    let items = portal.help_shown();
    let total = portal.help_items().len();
    let mut out: Vec<Line_> = Vec::new();
    let head = vec![
        Span::styled(" KEYS ", Style::new().add_modifier(Modifier::BOLD)),
        Span::styled(" / ", look.accent().add_modifier(Modifier::BOLD)),
        if query.is_empty() {
            Span::styled("type to filter…", look.muted())
        } else {
            Span::raw(query.to_owned())
        },
        Span::styled(format!("   {} of {total}", items.len()), look.muted()),
    ];
    let at = " KEYS  / ".width() + query.width();
    out.push((head, None));
    out.push((Vec::new(), None));
    let mut lines: Vec<Line_> = Vec::new();
    let mut cursor_line = 0;
    let mut group = String::new();
    for (i, item) in items.iter().enumerate() {
        if item.group != group {
            group.clone_from(&item.group);
            if !lines.is_empty() {
                lines.push((Vec::new(), None));
            }
            lines.push((
                vec![Span::styled(
                    format!("  {}", group.to_uppercase()),
                    look.muted().add_modifier(Modifier::BOLD),
                )],
                None,
            ));
        }
        if i == cursor {
            cursor_line = lines.len();
        }
        let mut l = vec![
            bar(
                Sel {
                    cursor: i == cursor,
                    chosen: false,
                },
                look,
            ),
            Span::styled(format!("   {}", pad(&item.keys, 16)), look.accent()),
            Span::raw(format!(" {}", item.what)),
        ];
        if i == cursor {
            l = select(l, look, w);
        }
        lines.push((l, Some(Hit::Help(i))));
    }
    if items.is_empty() {
        lines.push((
            vec![Span::styled(
                format!("   No key matches \"{query}\""),
                look.muted(),
            )],
            None,
        ));
    }
    let room = h.saturating_sub(out.len()).max(1);
    let skip = (cursor_line + 1).saturating_sub(room);
    out.extend(lines.into_iter().skip(skip));
    (out, at)
}

/// The left part both row styles share: selection bar, mark, state, kind, name.
fn lead(
    e: &Entry,
    matches: &[usize],
    sel: Sel,
    now: i64,
    look: &Look,
    marks: bool,
) -> Vec<Span<'static>> {
    let dim = e.cached();
    let mut out = vec![bar(sel, look)];
    // The mark letter is in the row only while the bookmarks pane, which lists it, is
    // not beside the results (decision 31).
    out.push(match e.mark {
        Some(k) if marks => Span::styled(k.to_string(), look.mark()),
        _ => Span::raw(" "),
    });
    out.push(gap(sel, look));
    // On the selected fill every text is `text.selected`: the state stays told apart
    // by its glyph, drawn bold there.
    let on = |st: Style| {
        if sel.cursor {
            st.add_modifier(Modifier::BOLD)
        } else {
            st
        }
    };
    out.push(match e.shown_state() {
        // An answer sent or being checked: the agent no longer asks, so its row does
        // not keep the blocked glyph.
        Some(_) if e.note.is_some() && !dim => Span::styled("·", on(look.faint())),
        // On the selected row the glyph is a chip of its own state color, kept by
        // `select` (reverse video of its color): bold alone does not show on a glyph.
        Some(s) if sel.cursor && !look.keeps_state_on_selected() => Span::styled(
            look.icons.state(s),
            on(look.state(s)).add_modifier(Modifier::REVERSED),
        ),
        Some(s) => {
            // Off the cursor the glyph is live: a working row's spinner, a blocked
            // row's pulse. Under it the glyph stays still, a chip of its own color.
            let (glyph, style) = if sel.cursor {
                (look.icons.state(s), look.state(s))
            } else {
                look.live(s)
            };
            Span::styled(glyph, on(style))
        }
        None => Span::raw(" "),
    });
    out.push(Span::raw(" "));
    let (glyph, color) = look.row_mark(e.kind, e.program.as_deref());
    let kind_style = match color {
        _ if dim => look.muted(),
        Some(c) => Look::fg(c),
        None => Style::new(),
    };
    out.push(Span::styled(glyph, kind_style));
    out.push(Span::raw(" "));
    let name_style = if dim { look.muted() } else { Style::new() };
    let name_style = if sel.chosen {
        Look::chosen_name(name_style)
    } else {
        name_style
    };
    let hit = look.accent().add_modifier(Modifier::BOLD);
    for (i, c) in e.name.chars().enumerate() {
        let s = if matches.contains(&i) {
            hit
        } else {
            name_style
        };
        out.push(Span::styled(c.to_string(), s));
    }
    if let Some(note) = e.ended_note(now) {
        out.push(Span::styled(format!(" {note}"), look.muted()));
    }
    out
}

fn word_style(e: &Entry, look: &Look) -> Style {
    if e.note.is_some() && !e.cached() {
        return look.accent();
    }
    match (e.row, e.shown_state()) {
        (RowKind::Conversation, _) => look.muted(),
        (_, Some(s)) => look.state(s),
        _ => look.muted(),
    }
}

fn agents_badge(e: &Entry) -> Option<String> {
    (e.more_agents > 0).then(|| format!("+{}", e.more_agents))
}

/// One line: state, kind, name (and agent), then state word, host and age. With the
/// preview beside it (`tag` false) the agent is in the preview's header only
/// (decision 34).
fn slim(
    e: &Entry,
    matches: &[usize],
    sel: Sel,
    now: i64,
    look: &Look,
    iw: usize,
    opts: RowOpts,
) -> Vec<Span<'static>> {
    let tag = opts.extra;
    let mut left = lead(e, matches, sel, now, look, opts.marks);
    if tag && let (RowKind::Session | RowKind::Agent, Some(p)) = (e.row, &e.program) {
        left.push(Span::raw(" "));
        left.extend(look.agent(p));
    }
    if let Some(b) = agents_badge(e) {
        left.push(Span::styled(format!(" {b}"), look.muted()));
    }
    let age_s = e.shown_age_at().map(|t| age(now, t)).unwrap_or_default();
    // The host label is always drawn, local or not: results keep it (review finding 8).
    let word = if sel.cursor {
        word_style(e, look).add_modifier(Modifier::BOLD)
    } else {
        word_style(e, look)
    };
    let right = vec![
        Span::styled(
            pad(
                &crate::nav::cut(e.word().or(e.count.as_deref()).unwrap_or(""), 8),
                9,
            ),
            word,
        ),
        Span::styled(
            pad(&crate::nav::cut(e.host.as_str(), host_room(iw)), 9),
            look.muted(),
        ),
        Span::styled(
            pad_left(&age_s, 4),
            if e.cached() {
                look.muted()
            } else {
                Style::new()
            },
        ),
        Span::raw(" "),
    ];
    spread(left, right, iw)
}

/// Two lines: the name and age, then "agent · host · state" (decision 34). A blocked
/// agent adds what it is blocked on, unless its card shows below (`message` off).
fn rich(
    e: &Entry,
    matches: &[usize],
    sel: Sel,
    now: i64,
    look: &Look,
    iw: usize,
    opts: RowOpts,
) -> Vec<Vec<Span<'static>>> {
    let message = opts.extra;
    let left = lead(e, matches, sel, now, look, opts.marks);
    let bar = || bar(sel, look);
    let age_s = e.shown_age_at().map(|t| age(now, t)).unwrap_or_default();
    let first = spread(
        left,
        vec![Span::raw(pad_left(&age_s, 4)), Span::raw(" ")],
        iw,
    );

    let mut what = match (e.row, &e.program) {
        (RowKind::Session | RowKind::Agent | RowKind::Conversation, Some(p)) => look.agent(p),
        (RowKind::Session | RowKind::Agent | RowKind::Conversation, None) => vec![Span::styled(
            EntityKind::Session.name().to_owned(),
            look.muted(),
        )],
        (RowKind::Project, _) => vec![Span::styled(
            EntityKind::Project.name().to_owned(),
            look.muted(),
        )],
        (RowKind::Bookmark, _) => vec![Span::styled(
            EntityKind::Bookmark.name().to_owned(),
            look.muted(),
        )],
    };
    if let Some(b) = agents_badge(e) {
        what.push(Span::styled(format!(" {b}"), look.muted()));
    }
    let mut parts = vec![what, vec![Span::styled(e.host.to_string(), look.muted())]];
    if let Some(word) = e.word().or(e.count.as_deref()) {
        let style = if sel.cursor {
            word_style(e, look).add_modifier(Modifier::BOLD)
        } else {
            word_style(e, look)
        };
        parts.push(vec![Span::styled(word.to_owned(), style)]);
    }
    let mut second = vec![bar(), Span::raw("      ")];
    second.extend(join(parts, &Span::styled(" · ", look.faint())));
    let mut out = vec![first, fit(second, iw)];
    if let (true, Some(State::Blocked), Some(msg)) = (message, e.shown_state(), &e.message) {
        out.push(fit(
            vec![
                bar(),
                Span::raw("      "),
                Span::styled(look.icons.state(State::Blocked), look.state(State::Blocked)),
                // `approval: Bash: …` reads as its card does: `Allow Bash: …`.
                Span::raw(format!(" {}", crate::card::card(Some(msg)).question)),
            ],
            iw,
        ));
    }
    out
}

/// The first-run block (decision 40): what is missing, with what fixes it. Each line
/// hides once its item exists, and the block with the last of them.
fn getting_started(portal: &Portal, look: &Look) -> Vec<Vec<Span<'static>>> {
    // What is missing is not known until every source is in.
    if portal.loading() {
        return Vec::new();
    }
    let e = portal.entries();
    let mut items: Vec<(EntityKind, &str)> = Vec::new();
    if !e.has_bookmarks {
        items.push((
            EntityKind::Bookmark,
            "No bookmarks yet. Select a row and press b, or m and a letter.",
        ));
    }
    if e.hosts.len() <= 1 {
        items.push((
            EntityKind::Host,
            "Only this machine is known. Add hosts: tde host import ssh",
        ));
    }
    if !e.has_roots {
        items.push((EntityKind::Root, "No roots set. Set roots in config."));
    }
    if !e.has_agent_status {
        items.push((
            EntityKind::Agent,
            "No agent hooks. Status needs them: tde setup claude",
        ));
    }
    if items.is_empty() {
        return Vec::new();
    }
    let mut out = vec![vec![
        Span::raw("  "),
        Span::styled("GETTING STARTED", Style::new().add_modifier(Modifier::BOLD)),
    ]];
    for (k, text) in items {
        out.push(vec![
            Span::raw("   "),
            Span::styled(look.icons.kind(k), look.accent()),
            Span::raw(format!(" {text}")),
        ]);
    }
    out.push(Vec::new());
    out
}

/// No rows while sources of them are still out: what is being read leads
/// (`⠹ loading sessions, history and projects…`), and whether anything matches is
/// said only once they are in.
fn empty_while_loading(portal: &Portal, look: &Look) -> Option<Vec<Vec<Span<'static>>>> {
    use crate::portal_feed::{and_list, loading_names, stalled_names};
    let out_now = loading_names(portal.parts());
    let stalled = stalled_names(portal.parts());
    if out_now.is_empty() && stalled.is_empty() {
        return None;
    }
    let indent = || Span::raw("        ");
    let mut out = vec![Vec::new()];
    if !out_now.is_empty() {
        out.push(vec![
            indent(),
            Span::styled(
                spinner_now(look.icons, look.motion()),
                look.state(State::Working),
            ),
            Span::raw(format!(
                " loading {}{}",
                and_list(&out_now),
                crate::section::ellipsis(look.icons)
            )),
        ]);
    }
    if !stalled.is_empty() {
        let verb = if stalled.len() == 1 { "has" } else { "have" };
        out.push(vec![
            indent(),
            Span::styled(look.icons.state(State::Silent), look.warn()),
            Span::raw(format!(
                " {} {verb} not answered yet; still waiting",
                and_list(&stalled)
            )),
        ]);
    }
    out.push(Vec::new());
    let q = portal.query().trim();
    let said = if q.is_empty() {
        "Nothing here yet.".to_owned()
    } else {
        format!("Nothing matches \"{q}\" yet.")
    };
    out.push(vec![indent(), Span::styled(said, look.muted())]);
    Some(out)
}

/// No rows (decision 40): say what found nothing, and offer the next step.
fn empty_state(portal: &Portal, look: &Look, loading: &[String]) -> Vec<Vec<Span<'static>>> {
    if let Some(out) = empty_while_loading(portal, look) {
        return out;
    }
    let mode = portal.mode();
    let q = portal.query().trim();
    let indent = || Span::raw("        ");
    let headline = match (q.is_empty(), mode) {
        (false, Mode::All) => format!("Nothing matches \"{q}\""),
        (false, m) => format!("No {} matches \"{q}\"", m.noun()),
        (true, Mode::All) => "Nothing here yet".to_owned(),
        (true, m) => format!("No {}s yet", m.noun()),
    };
    let mut out = vec![
        Vec::new(),
        vec![
            indent(),
            Span::styled(headline, Style::new().add_modifier(Modifier::BOLD)),
        ],
        Vec::new(),
    ];
    // In insert, the tab capitals are typed, so the hint starts with `esc`.
    // With nothing anywhere, the first-run block is the next step, or the hosts
    // still loading.
    if portal.entries().rows.is_empty() {
        out.extend(still_loading(look, loading));
        return out;
    }
    let esc = if portal.input() == InputMode::Insert {
        "esc "
    } else {
        ""
    };
    // The tab's own key (`*` All, `P` Projects): one press from any tab.
    // A tab whose key the user unbound gets no line.
    let tab_key = |a: Action| portal.keymap().hint(Context::Normal, a);
    let hint = |keys: String, text: String| {
        vec![
            indent(),
            Span::styled(keys, look.accent()),
            Span::raw(format!(" {text}")),
        ]
    };
    if mode != Mode::All
        && let Some(k) = tab_key(Action::ModeAll)
    {
        let n = portal.entries().count(Mode::All);
        out.push(hint(
            format!("{esc}{k}"),
            format!("search All instead ({})", plural(n, "item", "items")),
        ));
    }
    if !q.is_empty() {
        out.push(hint("C-u".to_owned(), "clear the query".to_owned()));
    }
    if mode != Mode::Projects
        && let Some(k) = tab_key(Action::ModeProjects)
    {
        out.push(hint(
            format!("{esc}{k}"),
            "search Projects, to start a new session".to_owned(),
        ));
    }
    out.extend(still_loading(look, loading));
    out
}

/// `◔ host-c and host-d are still loading. More may appear.`, after a blank line;
/// nothing when nothing is.
fn still_loading(look: &Look, loading: &[String]) -> Vec<Vec<Span<'static>>> {
    if loading.is_empty() {
        return Vec::new();
    }
    let verb = if loading.len() == 1 { "is" } else { "are" };
    let names = crate::portal_feed::and_list(loading);
    vec![
        Vec::new(),
        vec![
            Span::raw("        "),
            // Still: the header's chips are what turns.
            Span::styled(look.icons.state(State::Working), look.state(State::Working)),
            Span::styled(
                format!(" {names} {verb} still loading. More may appear."),
                look.muted(),
            ),
        ],
    ]
}

#[cfg(test)]
mod tests;
