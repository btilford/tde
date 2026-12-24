//! A part of a surface that loads on its own: a host list, a ticket, the todo
//! lists. Each one is read on a worker ([`crate::worker::Fetch`]), and the surface
//! draws its frame and every section that has arrived at once, a spinner in each
//! one that has not ([`loading_spans`]), and why for one that failed
//! ([`failed_spans`]).
//!
//! [`Load`] is a section's state, [`Section`] a section with its worker.
//! [`Redraw`] is when a loop draws: as its data changes, and every [`SPIN`] while a
//! spinner turns (`ui.motion`). With motion off it never draws more often than its
//! data changes, however often it polls.
//!
//! ```text
//! ⠹ reading the panes…
//! ✗ ticket sources: no such file
//! ███░░ 3/5
//! ```

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use ratatui::text::Span;
use tde_core::{Glyphs, IconSet, State};

use crate::view::Look;
use crate::worker::Fetch;

/// How often a spinner turns: how often a loop redraws while a section loads.
pub const SPIN: Duration = Duration::from_millis(100);

/// The spinner's frames with nerd or unicode glyphs.
const BRAILLE: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
/// The spinner's frames with ascii glyphs.
const ASCII: [&str; 4] = ["|", "/", "-", "\\"];

/// The spinner's frame `elapsed` into a load. Braille dots with nerd and unicode
/// glyphs, `|/-\` with ascii; with `motion` off (`ui.motion: false`) the still
/// `working` glyph of the set.
pub fn spinner(glyphs: Glyphs, elapsed: Duration, motion: bool) -> &'static str {
    if !motion {
        return glyphs.state(State::Working);
    }
    let frames: &[&'static str] = if glyphs == IconSet::Ascii {
        &ASCII
    } else {
        &BRAILLE
    };
    let n = elapsed.as_millis() / SPIN.as_millis();
    let i = usize::try_from(n % frames.len() as u128).unwrap_or(0);
    frames[i]
}

/// Whether `s` shows a frame of the turning braille spinner, whichever frame: a
/// spinner drawn by the process's clock ([`spinner_now`]) may be on any of them.
#[cfg(test)]
pub(crate) fn shows_spinner(s: &str) -> bool {
    BRAILLE.iter().any(|f| s.contains(f))
}

/// When the spinners of this process started: what [`spinner_now`] and
/// [`Redraw`] turn by, so every spinner on screen turns on the same frame.
fn epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

/// The spinner's frame now: [`spinner`] by the process's one clock, for a part
/// with no start of its own (a host still loading).
pub fn spinner_now(glyphs: Glyphs, motion: bool) -> &'static str {
    spinner(glyphs, epoch().elapsed(), motion)
}

/// The spinner's frame number now, by the process's one clock.
fn frame() -> u128 {
    epoch().elapsed().as_millis() / SPIN.as_millis()
}

/// Frames in one pulse of a blocked agent's glyph: with [`SPIN`] that is once a
/// second.
const PULSE_FRAMES: u128 = 10;

/// How far into its pulse a blocked glyph is `elapsed` into the run: 0 at rest, 1 at
/// the peak, a triangle over [`PULSE_FRAMES`] frames of [`SPIN`] each. It steps with
/// the spinner's frames, so one clock and one redraw rate serve both.
pub fn pulse(elapsed: Duration) -> f32 {
    let n = (elapsed.as_millis() / SPIN.as_millis() % PULSE_FRAMES) as u8;
    let half = (PULSE_FRAMES / 2) as u8;
    f32::from(if n > half { 2 * half - n } else { n }) / f32::from(half)
}

/// How long the process's one clock has run: what every moving glyph turns by.
pub fn elapsed() -> Duration {
    epoch().elapsed()
}

/// When a surface's loop draws, and how long it may wait for an event. One rule for
/// every loop: draw when something changed ([`Redraw::mark`]: a key, a read that
/// answered, a status that moved), or, with `motion` on while a spinner shows, when
/// the spinner's frame turned. A wedged read, or a spinner with `ui.motion: false`,
/// draws nothing.
#[derive(Debug)]
pub struct Redraw {
    dirty: bool,
    /// The spinner frame last drawn, while one turns.
    frame: Option<u128>,
}

impl Default for Redraw {
    fn default() -> Self {
        Self::new()
    }
}

impl Redraw {
    /// Drawn at once: the first frame.
    pub const fn new() -> Self {
        Self {
            dirty: true,
            frame: None,
        }
    }

    /// Something changed: draw on the next [`Redraw::due`].
    pub const fn mark(&mut self) {
        self.dirty = true;
    }

    /// Mark when `changed`.
    pub const fn mark_if(&mut self, changed: bool) {
        self.dirty |= changed;
    }

    /// Whether to draw now: something changed, or with `motion` and a spinner
    /// showing (`spinning`), its frame turned. Clears the mark.
    pub fn due(&mut self, motion: bool, spinning: bool) -> bool {
        let frame = (motion && spinning).then(frame);
        let due = self.dirty || (frame.is_some() && frame != self.frame);
        if due {
            self.dirty = false;
            self.frame = frame;
        }
        due
    }

    /// How long the loop may wait for an event: `base` (what its reads ask for),
    /// cut to the spinner's next frame while one turns.
    pub fn wait(base: Duration, motion: bool, spinning: bool) -> Duration {
        if !(motion && spinning) {
            return base;
        }
        let spin = SPIN.as_millis();
        let into = epoch().elapsed().as_millis() % spin;
        let next = u64::try_from(spin - into).unwrap_or(1).max(1);
        base.min(Duration::from_millis(next))
    }
}

/// Where one section stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Load<T> {
    /// Nothing has arrived yet: the first read is out since `since`.
    Loading {
        /// When the section started loading.
        since: Instant,
    },
    /// What the last read answered.
    Ready(T),
    /// What an earlier read answered, kept because the last one failed, and why.
    Stale(T, String),
    /// Nothing ever arrived: the read failed, and why.
    Failed(String),
}

/// A section's state without its data: what a model keeps to draw it.
pub type Status = Load<()>;

impl<T> Load<T> {
    /// Loading from now.
    pub fn loading() -> Self {
        Self::Loading {
            since: Instant::now(),
        }
    }

    /// What arrived, fresh or stale.
    pub const fn value(&self) -> Option<&T> {
        match self {
            Self::Ready(v) | Self::Stale(v, _) => Some(v),
            Self::Loading { .. } | Self::Failed(_) => None,
        }
    }

    /// Whether nothing has arrived and the first read is still out.
    pub const fn is_loading(&self) -> bool {
        matches!(self, Self::Loading { .. })
    }

    /// Why the last read failed, stale or failed.
    pub fn problem(&self) -> Option<&str> {
        match self {
            Self::Stale(_, why) | Self::Failed(why) => Some(why),
            Self::Loading { .. } | Self::Ready(_) => None,
        }
    }

    /// How long it has been loading: zero once anything arrived.
    pub fn elapsed(&self) -> Duration {
        match self {
            Self::Loading { since } => since.elapsed(),
            _ => Duration::ZERO,
        }
    }

    /// Take in a read's answer: a value is ready; a failure keeps the value it had
    /// as stale, and with none the section has failed.
    pub fn arrive(&mut self, answer: Result<T, String>) {
        let old = std::mem::replace(self, Self::Failed(String::new()));
        *self = match (answer, old) {
            (Ok(v), _) => Self::Ready(v),
            (Err(why), Self::Ready(v) | Self::Stale(v, _)) => Self::Stale(v, why),
            (Err(why), _) => Self::Failed(why),
        };
    }

    /// The state without the data.
    pub fn status(&self) -> Status {
        match self {
            Self::Loading { since } => Load::Loading { since: *since },
            Self::Ready(_) => Load::Ready(()),
            Self::Stale(_, why) => Load::Stale((), why.clone()),
            Self::Failed(why) => Load::Failed(why.clone()),
        }
    }
}

/// A section and the worker that reads it, the way [`Fetch`] reads: one read at a
/// time, never waited on, stalled past its deadline. A section with an argument
/// `A` hands each read what it is for ([`Section::with_arg`]).
pub struct Section<T, A = ()> {
    what: String,
    fetch: Fetch<Result<T, String>, A>,
    load: Load<T>,
    /// When the read in flight, or the last one, started.
    asked: Option<Instant>,
}

impl<T, A> std::fmt::Debug for Section<T, A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Section")
            .field("what", &self.what)
            .field("fetch", &self.fetch)
            .finish_non_exhaustive()
    }
}

impl<T: Send + 'static> Section<T> {
    /// A section that reads with `read`, named `what` while it loads ("the
    /// panes"), stalled after `deadline`. Loading until its first answer.
    pub fn new(
        what: impl Into<String>,
        read: impl Fn() -> Result<T, String> + Send + Sync + 'static,
        deadline: Duration,
    ) -> Self {
        Self::with_arg(what, move |()| read(), deadline)
    }

    /// Start a read unless one is in flight. Returns whether one started.
    pub fn start(&mut self) -> bool {
        self.start_with(())
    }
}

impl<T: Send + 'static, A: Send + 'static> Section<T, A> {
    /// [`Section::new`], each read handed what [`Section::start_with`] says.
    pub fn with_arg(
        what: impl Into<String>,
        read: impl Fn(A) -> Result<T, String> + Send + Sync + 'static,
        deadline: Duration,
    ) -> Self {
        Self {
            what: what.into(),
            fetch: Fetch::with_arg(read, deadline),
            load: Load::loading(),
            asked: None,
        }
    }

    /// What the section reads, in words: what its spinner says it is reading.
    pub fn what(&self) -> &str {
        &self.what
    }

    /// Start a read of `arg` unless one is in flight. Returns whether one started.
    pub fn start_with(&mut self, arg: A) -> bool {
        let started = self.fetch.start_with(arg);
        if started {
            self.asked = Some(Instant::now());
        }
        started
    }

    /// Whether a read is due: none was asked yet, or the last one was asked at least
    /// `every` ago.
    pub fn due(&self, every: Duration) -> bool {
        self.asked.is_none_or(|t| t.elapsed() >= every)
    }

    /// When the read in flight, or the last one, was asked.
    pub const fn asked(&self) -> Option<Instant> {
        self.asked
    }

    /// Read again at the next [`Section::due`], whatever the interval.
    pub const fn soon(&mut self) {
        self.asked = None;
    }

    /// Take in the answer of the read in flight, if it came. Returns whether one
    /// came. Never waits.
    pub fn poll(&mut self) -> bool {
        match self.fetch.poll() {
            Some(answer) => {
                self.load.arrive(answer);
                true
            }
            None => false,
        }
    }

    /// Where the section stands.
    pub const fn load(&self) -> &Load<T> {
        &self.load
    }

    /// What arrived, fresh or stale.
    pub const fn value(&self) -> Option<&T> {
        self.load.value()
    }

    /// Where it stands, without the data.
    pub fn status(&self) -> Status {
        self.load.status()
    }

    /// Whether nothing has arrived yet.
    pub const fn is_loading(&self) -> bool {
        self.load.is_loading()
    }

    /// Whether a read is in flight.
    pub const fn busy(&self) -> bool {
        self.fetch.busy()
    }

    /// Whether the read in flight is past its deadline.
    pub fn stalled(&self) -> bool {
        self.fetch.stalled()
    }
}

/// `…`, or `...` where the glyphs are ascii.
pub(crate) fn ellipsis(glyphs: Glyphs) -> &'static str {
    if glyphs == IconSet::Ascii {
        "..."
    } else {
        "…"
    }
}

/// One section still loading, `elapsed` in: `⠹ reading <what>…`, muted.
pub fn loading_spans(look: &Look, what: &str, elapsed: Duration) -> Vec<Span<'static>> {
    let spin = spinner(look.icons, elapsed, look.motion());
    vec![
        Span::styled(spin, look.state(State::Working)),
        Span::styled(
            format!(" reading {what}{}", ellipsis(look.icons)),
            look.muted(),
        ),
    ]
}

/// One section that failed: `✗ <what>: <why>`, in the error color.
pub fn failed_spans(look: &Look, what: &str, why: &str) -> Vec<Span<'static>> {
    vec![Span::styled(
        format!("{} {what}: {why}", look.icons.state(State::Error)),
        look.state(State::Error),
    )]
}

/// What a section shows in place of its data: a spinner while it loads, why while
/// it has failed, nothing once it has data (fresh or stale).
pub fn status_spans(look: &Look, what: &str, status: &Status) -> Option<Vec<Span<'static>>> {
    match status {
        Load::Loading { since } => Some(loading_spans(look, what, since.elapsed())),
        Load::Failed(why) => Some(failed_spans(look, what, why)),
        Load::Ready(()) | Load::Stale((), _) => None,
    }
}

/// A count read so far out of a known total, as the dashboard's quota bar draws it:
/// `███░░ 3/5` in `cells` cells (`###-- 3/5` in ascii).
pub fn progress(glyphs: Glyphs, done: usize, total: usize, cells: usize) -> String {
    let (full, empty) = if glyphs == IconSet::Ascii {
        ("#", "-")
    } else {
        ("█", "░")
    };
    let filled = (done.min(total) * cells).checked_div(total).unwrap_or(0);
    format!(
        "{}{} {done}/{total}",
        full.repeat(filled),
        empty.repeat(cells - filled)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tde_core::Theme;

    fn wait_for<T: Send + 'static>(s: &mut Section<T>) {
        for _ in 0..400 {
            if s.poll() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("no answer");
    }

    #[test]
    fn the_spinner_turns_every_tick_and_wraps() {
        let g: Glyphs = IconSet::Unicode.into();
        assert_eq!(spinner(g, Duration::ZERO, true), "⠋");
        assert_eq!(spinner(g, Duration::from_millis(99), true), "⠋");
        assert_eq!(spinner(g, Duration::from_millis(100), true), "⠙");
        assert_eq!(spinner(g, Duration::from_millis(1000), true), "⠋");
        let n: Glyphs = IconSet::Nerd.into();
        assert_eq!(spinner(n, Duration::from_millis(250), true), "⠹");
        let a: Glyphs = IconSet::Ascii.into();
        let frames: Vec<_> = (0..5)
            .map(|i| spinner(a, Duration::from_millis(i * 100), true))
            .collect();
        assert_eq!(frames, ["|", "/", "-", "\\", "|"]);
    }

    #[test]
    fn without_motion_the_spinner_is_the_still_working_glyph() {
        for set in [IconSet::Nerd, IconSet::Unicode, IconSet::Ascii] {
            let g: Glyphs = set.into();
            let still = g.state(State::Working);
            assert_eq!(spinner(g, Duration::ZERO, false), still);
            assert_eq!(spinner(g, Duration::from_millis(300), false), still);
        }
    }

    #[test]
    fn a_load_goes_ready_then_stale_and_a_first_failure_fails() {
        let mut l: Load<u8> = Load::loading();
        assert!(l.is_loading());
        assert_eq!(l.value(), None);
        l.arrive(Ok(1));
        assert_eq!(l, Load::Ready(1));
        l.arrive(Err("host down".into()));
        assert_eq!(l, Load::Stale(1, "host down".into()));
        assert_eq!(l.value(), Some(&1));
        assert_eq!(l.problem(), Some("host down"));
        assert_eq!(l.status(), Load::Stale((), "host down".into()));
        l.arrive(Ok(2));
        assert_eq!(l, Load::Ready(2));

        let mut f: Load<u8> = Load::loading();
        f.arrive(Err("no tmux".into()));
        assert_eq!(f, Load::Failed("no tmux".into()));
        assert_eq!(f.elapsed(), Duration::ZERO);
        f.arrive(Ok(3));
        assert_eq!(f.value(), Some(&3));
    }

    #[test]
    fn a_section_loads_on_its_worker_and_keeps_its_value_while_it_reads_again() {
        let (tx, rx) = std::sync::mpsc::channel::<Result<u8, String>>();
        let rx = std::sync::Mutex::new(rx);
        let mut s = Section::new(
            "the panes",
            move || rx.lock().expect("lock").recv().unwrap_or(Ok(0)),
            Duration::from_secs(5),
        );
        assert_eq!(s.what(), "the panes");
        assert!(s.due(Duration::from_secs(5)), "never read: due");
        assert!(s.start());
        assert!(!s.due(Duration::from_secs(5)));
        assert!(!s.poll(), "nothing yet, and no wait");
        assert!(s.is_loading() && s.busy());
        tx.send(Ok(4)).expect("send");
        wait_for(&mut s);
        assert_eq!(s.value(), Some(&4));
        // A second read: the value stays until it answers.
        assert!(s.start());
        assert_eq!(s.value(), Some(&4));
        tx.send(Err("timed out".into())).expect("send");
        wait_for(&mut s);
        assert_eq!(s.load(), &Load::Stale(4, "timed out".into()));
        s.soon();
        assert!(s.due(Duration::from_secs(60)));
    }

    #[test]
    fn spans_say_what_is_read_and_why_one_failed() {
        let look = Look::new(Theme::default(), IconSet::Unicode);
        let text =
            |s: Vec<Span<'static>>| s.iter().map(|s| s.content.to_string()).collect::<String>();
        assert_eq!(
            text(loading_spans(&look, "the panes", Duration::ZERO)),
            "⠋ reading the panes…"
        );
        let still = look.clone().with_motion(false);
        assert_eq!(
            text(loading_spans(
                &still,
                "the panes",
                Duration::from_millis(500)
            )),
            "◔ reading the panes…"
        );
        let ascii = Look::new(Theme::default(), IconSet::Ascii);
        assert_eq!(
            text(loading_spans(&ascii, "the panes", Duration::ZERO)),
            "| reading the panes..."
        );
        assert_eq!(
            text(failed_spans(&look, "ticket", "no source")),
            "✗ ticket: no source"
        );
        assert!(status_spans(&look, "x", &Load::Ready(())).is_none());
        assert!(status_spans(&look, "x", &Load::Stale((), "slow".into())).is_none());
        assert!(status_spans(&look, "x", &Load::loading()).is_some());
    }

    #[test]
    fn progress_fills_its_cells_with_the_count() {
        let u: Glyphs = IconSet::Unicode.into();
        assert_eq!(progress(u, 2, 5, 5), "██░░░ 2/5");
        assert_eq!(progress(u, 0, 0, 4), "░░░░ 0/0");
        assert_eq!(progress(u, 9, 3, 3), "███ 9/3");
        let a: Glyphs = IconSet::Ascii.into();
        assert_eq!(progress(a, 1, 2, 4), "##-- 1/2");
    }

    #[test]
    fn a_loop_draws_on_a_change_and_on_a_turn_only_with_motion() {
        let mut r = Redraw::new();
        assert!(r.due(false, false), "the first frame");
        assert!(!r.due(false, false), "nothing changed");
        assert!(!r.due(false, true), "a spinner with motion off: no redraw");
        r.mark();
        assert!(r.due(false, true));
        assert!(!r.due(false, true));
        // With motion, the next frame of the spinner is a redraw, and only it.
        assert!(r.due(true, true), "the first spinning frame");
        assert!(!r.due(true, true), "same frame");
        std::thread::sleep(SPIN + Duration::from_millis(5));
        assert!(r.due(true, true), "the spinner turned");
        assert!(!r.due(true, false), "no spinner shown: nothing to turn");
    }

    #[test]
    fn the_wait_is_cut_to_the_next_frame_only_while_a_spinner_turns() {
        let base = Duration::from_millis(500);
        assert_eq!(Redraw::wait(base, false, true), base);
        assert_eq!(Redraw::wait(base, true, false), base);
        assert!(Redraw::wait(base, true, true) <= SPIN);
        let short = Duration::from_millis(1);
        assert_eq!(
            Redraw::wait(short, true, true),
            short,
            "never longer than base"
        );
    }

    #[test]
    fn the_pulse_is_a_triangle_that_beats_once_a_second() {
        let at = |ms| pulse(Duration::from_millis(ms));
        let beat: Vec<_> = (0..10).map(|i| at(i * 100)).collect();
        // Rests, rises to the peak at half a second, and falls back.
        assert!((beat[0] - 0.0).abs() < f32::EPSILON, "{beat:?}");
        assert!((beat[5] - 1.0).abs() < f32::EPSILON, "{beat:?}");
        assert!(beat[..5].windows(2).all(|w| w[0] < w[1]), "{beat:?}");
        assert!(beat[5..].windows(2).all(|w| w[0] > w[1]), "{beat:?}");
        // Whole seconds later it is the same beat, and it holds within a frame.
        assert!((at(3000) - beat[0]).abs() < f32::EPSILON);
        assert!((at(3550) - beat[5]).abs() < f32::EPSILON);
        assert!((at(599) - at(500)).abs() < f32::EPSILON);
    }
}
