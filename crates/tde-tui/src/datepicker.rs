//! The date picker's state and keys (story tde-date-picker, decision 58).
//!
//! A popup for choosing a day or a range without typing ISO dates: presets, a month
//! grid and an input line for relative text. All date rules live in
//! [`tde_core::daterange`]; this module only holds what is focused and turns keys
//! into a choice. [`crate::datepicker_view`] draws it, and any surface can embed it:
//! feed it [`DatePicker::key`] and read [`DatePicker::outcome`].
//!
//! Keys:
//!
//! | Where | Keys |
//! |---|---|
//! | anywhere | `Tab` / `Shift-Tab` next / previous part, `/` or `i` the input line, `Esc` cancel |
//! | presets | `j` `k` move (the grid follows), `Enter` apply |
//! | grid | `h` `l` day, `j` `k` week, `H` `L` month, `Enter` pick, `v` start a range, `t` times |
//! | times | `j` `k` 15 minutes, `J` `K` an hour, `t` next field, then off |
//! | input | type relative text, `Enter` apply, `Esc` back to the presets |

use tde_core::daterange::{self, DAY_MINUTES, Date, ParseError, Preset, Range, WeekStart};

use crate::keys::Key;

/// Which part has the keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    /// The preset list.
    Presets,
    /// The month grid.
    Grid,
    /// The input line.
    Input,
}

/// Which time of day is being edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeField {
    /// The start time, on the first day.
    Start,
    /// The end time, on the last day.
    End,
}

/// The optional times of day on a grid choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Times {
    /// Minutes after midnight on the first day.
    pub start: u16,
    /// Minutes after midnight on the last day; 1440 is the end of that day.
    pub end: u16,
    /// The field being edited, if any.
    pub editing: Option<TimeField>,
}

/// How the picker closed, or that it has not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Still open.
    Open,
    /// The user chose this range.
    Picked(Range),
    /// The user backed out.
    Cancelled,
}

/// What the picker would apply now: a range, or the reason there is none.
pub type Preview = Result<Range, ParseError>;

/// The picker's state.
#[derive(Debug, Clone)]
pub struct DatePicker {
    today: Date,
    week: WeekStart,
    focus: Focus,
    preset: usize,
    cursor: Date,
    anchor: Option<Date>,
    input: String,
    times: Option<Times>,
    outcome: Outcome,
}

const STEP: u16 = 15;

impl DatePicker {
    /// A picker for `today`, on the first preset (Today).
    pub fn new(today: Date, week: WeekStart) -> Self {
        let mut p = Self {
            today,
            week,
            focus: Focus::Presets,
            preset: 0,
            cursor: today,
            anchor: None,
            input: String::new(),
            times: None,
            outcome: Outcome::Open,
        };
        p.sync_cursor();
        p
    }

    /// Start on a preset (an index into [`Preset::ALL`]; out of range is the last).
    #[must_use]
    pub fn with_preset(mut self, preset: Preset) -> Self {
        self.preset = Preset::ALL.iter().position(|p| *p == preset).unwrap_or(0);
        self.sync_cursor();
        self
    }

    /// Start with this text in the input line, which has the keys.
    #[must_use]
    pub fn with_input(mut self, text: &str) -> Self {
        text.clone_into(&mut self.input);
        self.focus = Focus::Input;
        self
    }

    /// Start on the grid, the cursor on `date`.
    #[must_use]
    pub fn with_cursor(mut self, date: Date) -> Self {
        self.cursor = date;
        self.focus = Focus::Grid;
        self
    }

    /// Start with a range begun at `date` (`v`).
    #[must_use]
    pub fn with_anchor(mut self, date: Date) -> Self {
        self.anchor = Some(date);
        self
    }

    /// Start with times on, editing the start (`t`).
    #[must_use]
    pub fn with_times(mut self, start: u16, end: u16) -> Self {
        self.times = Some(Times {
            start: start.min(DAY_MINUTES - 1),
            end: end.clamp(1, DAY_MINUTES),
            editing: Some(TimeField::Start),
        });
        self.focus = Focus::Grid;
        self
    }

    /// The day it is today.
    pub const fn today(&self) -> Date {
        self.today
    }

    /// The first day of the week.
    pub const fn week_start(&self) -> WeekStart {
        self.week
    }

    /// The part with the keys.
    pub const fn focus(&self) -> Focus {
        self.focus
    }

    /// The selected preset.
    pub fn preset(&self) -> Preset {
        Preset::ALL[self.preset]
    }

    /// The grid cursor.
    pub const fn cursor(&self) -> Date {
        self.cursor
    }

    /// Where a range was begun with `v`.
    pub const fn anchor(&self) -> Option<Date> {
        self.anchor
    }

    /// The input line's text.
    pub fn input(&self) -> &str {
        &self.input
    }

    /// The times of day, when on.
    pub const fn times(&self) -> Option<Times> {
        self.times
    }

    /// Whether the picker is still open, or how it closed.
    pub const fn outcome(&self) -> Outcome {
        self.outcome
    }

    /// Whether the picker has closed.
    pub const fn closed(&self) -> bool {
        !matches!(self.outcome, Outcome::Open)
    }

    /// What Enter would apply now, for the part that has the keys.
    pub fn preview(&self) -> Preview {
        match self.focus {
            Focus::Presets => Ok(self.preset().resolve(self.today, self.week)),
            Focus::Grid => Ok(self.grid_range()),
            Focus::Input => daterange::parse(&self.input, self.today, self.week),
        }
    }

    /// The range the grid marks: what Enter would apply, or, in the input line with
    /// text that does not parse, nothing.
    pub fn marked(&self) -> Option<Range> {
        self.preview().ok()
    }

    /// The month the grid shows: the cursor's on the grid, otherwise where the
    /// range being previewed begins (today for an open start or text that does not
    /// parse).
    pub fn month(&self) -> (i32, u8) {
        let at = match self.focus {
            Focus::Grid => self.cursor,
            _ => self
                .marked()
                .and_then(|r| r.start)
                .map_or(self.today, |s| s.date),
        };
        (at.year(), at.month())
    }

    fn grid_range(&self) -> Range {
        let (a, b) = self
            .anchor
            .map_or((self.cursor, self.cursor), |a| (a, self.cursor));
        match self.times {
            Some(t) => Range::timed(a.min(b), t.start, a.max(b), t.end),
            None => Range::days(a, b),
        }
    }

    /// Put the cursor at the start of the selected preset.
    fn sync_cursor(&mut self) {
        self.cursor = self
            .preset()
            .resolve(self.today, self.week)
            .start
            .map_or(self.today, |s| s.date);
        self.anchor = None;
    }

    fn pick(&mut self) {
        if let Ok(range) = self.preview() {
            self.outcome = Outcome::Picked(range);
        }
    }

    fn focus_next(&mut self, back: bool) {
        // Leaving the input for the grid lands the cursor on what the text meant.
        let order = [Focus::Presets, Focus::Grid, Focus::Input];
        let at = order.iter().position(|f| *f == self.focus).unwrap_or(0);
        let to = order[(at + if back { 2 } else { 1 }) % 3];
        if to == Focus::Grid
            && let Some(start) = self.marked().and_then(|r| r.start)
        {
            self.cursor = start.date;
        }
        self.anchor = None;
        if let Some(t) = self.times.as_mut() {
            t.editing = None;
        }
        self.focus = to;
    }

    /// Handle one key.
    pub fn key(&mut self, key: Key) {
        if self.closed() {
            return;
        }
        match (self.focus, key) {
            (Focus::Input, Key::Char(c)) => self.input.push(c),
            (Focus::Input, Key::Backspace) => {
                self.input.pop();
            }
            (Focus::Input, Key::Ctrl('u')) => self.input.clear(),
            (Focus::Input, Key::Enter) => self.pick(),
            (Focus::Input, Key::Esc) => self.focus = Focus::Presets,
            (_, Key::Esc) => {
                if let Some(t) = self.times.as_mut().filter(|t| t.editing.is_some()) {
                    t.editing = None;
                } else {
                    self.outcome = Outcome::Cancelled;
                }
            }
            (_, Key::Ctrl('c')) => self.outcome = Outcome::Cancelled,
            (_, Key::Tab) => self.focus_next(false),
            (_, Key::BackTab) => self.focus_next(true),
            (_, Key::Char('/' | 'i')) => self.focus = Focus::Input,
            (_, Key::Enter) => self.pick(),
            (Focus::Presets, k) => self.presets_key(k),
            (Focus::Grid, k) => self.grid_key(k),
            (Focus::Input, _) => {}
        }
    }

    fn presets_key(&mut self, key: Key) {
        let last = Preset::ALL.len() - 1;
        match key {
            Key::Char('j') | Key::Down => self.preset = (self.preset + 1).min(last),
            Key::Char('k') | Key::Up => self.preset = self.preset.saturating_sub(1),
            Key::Char('g') | Key::Home => self.preset = 0,
            Key::Char('G') | Key::End => self.preset = last,
            _ => return,
        }
        self.sync_cursor();
    }

    fn grid_key(&mut self, key: Key) {
        if let Some(Times {
            editing: Some(field),
            ..
        }) = self.times
        {
            self.time_key(field, key);
            return;
        }
        match key {
            Key::Char('h') | Key::Left => self.cursor = self.cursor.add_days(-1),
            Key::Char('l') | Key::Right => self.cursor = self.cursor.add_days(1),
            Key::Char('j') | Key::Down => self.cursor = self.cursor.add_days(7),
            Key::Char('k') | Key::Up => self.cursor = self.cursor.add_days(-7),
            Key::Char('H') | Key::PageUp => self.cursor = self.cursor.add_months(-1),
            Key::Char('L') | Key::PageDown => self.cursor = self.cursor.add_months(1),
            Key::Char('v') => self.anchor = self.anchor.xor(Some(self.cursor)),
            Key::Char('t') => {
                self.times = match self.times {
                    None => Some(Times {
                        start: 0,
                        end: DAY_MINUTES,
                        editing: Some(TimeField::Start),
                    }),
                    Some(_) => None,
                };
            }
            _ => {}
        }
    }

    fn time_key(&mut self, field: TimeField, key: Key) {
        let Some(t) = self.times.as_mut() else {
            return;
        };
        let slot = match field {
            TimeField::Start => &mut t.start,
            TimeField::End => &mut t.end,
        };
        let (lo, hi) = match field {
            TimeField::Start => (0, DAY_MINUTES - 1),
            TimeField::End => (1, DAY_MINUTES),
        };
        match key {
            Key::Char('j') | Key::Down => *slot = slot.saturating_sub(STEP).max(lo),
            Key::Char('k') | Key::Up => *slot = (*slot + STEP).min(hi),
            Key::Char('J') => *slot = slot.saturating_sub(60).max(lo),
            Key::Char('K') => *slot = (*slot + 60).min(hi),
            Key::Char('t') => {
                t.editing = match field {
                    TimeField::Start => Some(TimeField::End),
                    TimeField::End => None,
                };
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use tde_core::daterange::LocalDateTime;

    use super::*;

    fn d(y: i32, m: u8, day: u8) -> Date {
        Date::new(y, m, day).expect("a real date")
    }

    /// Thursday 19 November 2026.
    fn picker() -> DatePicker {
        DatePicker::new(d(2026, 11, 19), WeekStart::Monday)
    }

    fn keys(p: &mut DatePicker, s: &str) {
        for c in s.chars() {
            p.key(Key::Char(c));
        }
    }

    fn picked(p: &DatePicker) -> Range {
        match p.outcome() {
            Outcome::Picked(r) => r,
            other => panic!("not picked: {other:?}"),
        }
    }

    #[test]
    fn opens_on_today_with_the_grid_on_its_month() {
        let p = picker();
        assert_eq!(p.focus(), Focus::Presets);
        assert_eq!(p.preset(), Preset::Today);
        assert_eq!(p.month(), (2026, 11));
        assert_eq!(p.preview(), Ok(Range::day(d(2026, 11, 19))));
        assert_eq!(p.outcome(), Outcome::Open);
    }

    #[test]
    fn presets_move_and_apply() {
        let mut p = picker();
        keys(&mut p, "jj");
        assert_eq!(p.preset(), Preset::ThisWeek);
        assert_eq!(
            p.preview(),
            Ok(Range::days(d(2026, 11, 16), d(2026, 11, 22)))
        );
        assert_eq!(p.cursor(), d(2026, 11, 16), "the grid follows the preset");
        p.key(Key::Enter);
        assert_eq!(picked(&p), Range::days(d(2026, 11, 16), d(2026, 11, 22)));
        p.key(Key::Char('j'));
        assert_eq!(p.preset(), Preset::ThisWeek, "a closed picker ignores keys");
    }

    #[test]
    fn presets_stop_at_the_ends() {
        let mut p = picker();
        keys(&mut p, "k");
        assert_eq!(p.preset(), Preset::Today);
        keys(&mut p, "G");
        assert_eq!(p.preset(), Preset::AllTime);
        keys(&mut p, "j");
        assert_eq!(p.preset(), Preset::AllTime);
        p.key(Key::Enter);
        assert_eq!(picked(&p), Range::ALL);
    }

    #[test]
    fn all_time_shows_the_current_month() {
        let mut p = picker();
        keys(&mut p, "G");
        assert_eq!(p.month(), (2026, 11));
    }

    #[test]
    fn a_preset_that_begins_last_year_shows_that_month() {
        let mut p =
            DatePicker::new(d(2026, 1, 3), WeekStart::Monday).with_preset(Preset::Last30Days);
        assert_eq!(p.month(), (2025, 12), "last 30 days begins in December");
        p.key(Key::Tab);
        assert_eq!(p.cursor(), d(2025, 12, 5));
    }

    #[test]
    fn grid_moves_by_day_week_and_month() {
        let mut p = picker();
        p.key(Key::Tab);
        assert_eq!(p.focus(), Focus::Grid);
        assert_eq!(p.cursor(), d(2026, 11, 19));
        keys(&mut p, "h");
        assert_eq!(p.cursor(), d(2026, 11, 18));
        keys(&mut p, "l");
        keys(&mut p, "j");
        assert_eq!(p.cursor(), d(2026, 11, 26));
        keys(&mut p, "k");
        keys(&mut p, "k");
        assert_eq!(p.cursor(), d(2026, 11, 12));
        keys(&mut p, "L");
        assert_eq!(p.cursor(), d(2026, 12, 12));
        assert_eq!(p.month(), (2026, 12));
        keys(&mut p, "HH");
        assert_eq!(p.cursor(), d(2026, 10, 12));
    }

    #[test]
    fn month_moves_clamp_the_day_and_cross_years() {
        let mut p = DatePicker::new(d(2027, 1, 31), WeekStart::Monday).with_cursor(d(2027, 1, 31));
        keys(&mut p, "L");
        assert_eq!(p.cursor(), d(2027, 2, 28));
        keys(&mut p, "HH");
        assert_eq!(p.cursor(), d(2026, 12, 28));
        keys(&mut p, "l");
        keys(&mut p, "l");
        keys(&mut p, "l");
        keys(&mut p, "l");
        assert_eq!(p.cursor(), d(2027, 1, 1), "days cross the year");
    }

    #[test]
    fn enter_on_the_grid_picks_the_day() {
        let mut p = picker().with_cursor(d(2026, 11, 3));
        p.key(Key::Enter);
        assert_eq!(picked(&p), Range::day(d(2026, 11, 3)));
    }

    #[test]
    fn v_then_enter_picks_a_range_in_either_direction() {
        let mut p = picker().with_cursor(d(2026, 11, 10));
        keys(&mut p, "v");
        assert_eq!(p.anchor(), Some(d(2026, 11, 10)));
        keys(&mut p, "jh");
        assert_eq!(
            p.marked(),
            Some(Range::days(d(2026, 11, 10), d(2026, 11, 16))),
            "the grid marks the range as it grows"
        );
        p.key(Key::Enter);
        assert_eq!(picked(&p), Range::days(d(2026, 11, 10), d(2026, 11, 16)));

        let mut p = picker().with_cursor(d(2026, 11, 10));
        keys(&mut p, "vkk");
        p.key(Key::Enter);
        assert_eq!(picked(&p), Range::days(d(2026, 10, 27), d(2026, 11, 10)));
    }

    #[test]
    fn v_again_drops_the_anchor() {
        let mut p = picker().with_cursor(d(2026, 11, 10));
        keys(&mut p, "vlv");
        assert_eq!(p.anchor(), None);
        p.key(Key::Enter);
        assert_eq!(picked(&p), Range::day(d(2026, 11, 11)));
    }

    #[test]
    fn a_range_may_span_months_and_years() {
        let mut p = picker().with_cursor(d(2026, 12, 30));
        keys(&mut p, "vLl");
        p.key(Key::Enter);
        assert_eq!(picked(&p), Range::days(d(2026, 12, 30), d(2027, 1, 31)));
    }

    #[test]
    fn t_adds_times_to_the_choice() {
        let mut p = picker().with_cursor(d(2026, 11, 19));
        keys(&mut p, "t");
        assert_eq!(p.times().and_then(|t| t.editing), Some(TimeField::Start));
        // Start: 00:00 up to 09:00 (two hours of 15 minutes is 8 steps, 9 hours is K x9).
        keys(&mut p, "KKKKKKKKK");
        assert_eq!(p.times().map(|t| t.start), Some(9 * 60));
        keys(&mut p, "t");
        assert_eq!(p.times().and_then(|t| t.editing), Some(TimeField::End));
        // End: 24:00 down to 17:30.
        keys(&mut p, "JJJJJJ");
        keys(&mut p, "jj");
        assert_eq!(p.times().map(|t| t.end), Some(17 * 60 + 30));
        keys(&mut p, "t");
        assert_eq!(p.times().and_then(|t| t.editing), None);
        let want = Range::timed(d(2026, 11, 19), 9 * 60, d(2026, 11, 19), 17 * 60 + 30);
        assert_eq!(p.marked(), Some(want));
        p.key(Key::Enter);
        assert_eq!(picked(&p), want);
    }

    #[test]
    fn times_keep_to_the_day_and_the_range_to_its_order() {
        let mut p = picker().with_cursor(d(2026, 11, 19));
        keys(&mut p, "tjjjJ");
        assert_eq!(
            p.times().map(|t| t.start),
            Some(0),
            "no earlier than midnight"
        );
        keys(&mut p, "t");
        keys(&mut p, "K");
        assert_eq!(p.times().map(|t| t.end), Some(1440), "no later than 24:00");
        keys(&mut p, "J");
        keys(&mut p, "t");
        // End 23:00 start 00:00 stays a forward range.
        let r = p.marked().expect("range");
        assert!(r.start < r.end);
        assert_eq!(r.end, Some(LocalDateTime::new(d(2026, 11, 19), 23 * 60)));
    }

    #[test]
    fn t_when_set_turns_times_off_and_esc_leaves_the_field_first() {
        let mut p = picker().with_cursor(d(2026, 11, 19));
        keys(&mut p, "t");
        p.key(Key::Esc);
        assert_eq!(
            p.outcome(),
            Outcome::Open,
            "Esc leaves the time field, not the picker"
        );
        assert!(p.times().is_some());
        keys(&mut p, "t");
        assert!(p.times().is_none());
        assert_eq!(p.marked(), Some(Range::day(d(2026, 11, 19))));
    }

    #[test]
    fn input_resolves_live_and_applies_on_enter() {
        let mut p = picker();
        p.key(Key::Char('/'));
        assert_eq!(p.focus(), Focus::Input);
        keys(&mut p, "since mon");
        assert_eq!(p.input(), "since mon");
        assert_eq!(
            p.preview(),
            Ok(Range::days(d(2026, 11, 16), d(2026, 11, 19)))
        );
        assert_eq!(p.month(), (2026, 11));
        p.key(Key::Enter);
        assert_eq!(picked(&p), Range::days(d(2026, 11, 16), d(2026, 11, 19)));
    }

    #[test]
    fn input_that_does_not_parse_says_why_and_does_not_apply() {
        let mut p = picker().with_input("nov 31");
        let why = p.preview().expect_err("no such day");
        assert!(why.to_string().contains("30 days"), "{why}");
        assert_eq!(p.marked(), None);
        p.key(Key::Enter);
        assert_eq!(p.outcome(), Outcome::Open);
        // Fixing the text fixes the preview.
        p.key(Key::Backspace);
        p.key(Key::Backspace);
        keys(&mut p, "30");
        assert!(p.preview().is_ok());
    }

    #[test]
    fn typing_keys_are_text_in_the_input() {
        let mut p = picker().with_input("");
        keys(&mut p, "hjkl/ti");
        assert_eq!(p.input(), "hjkl/ti");
        assert_eq!(p.focus(), Focus::Input);
        p.key(Key::Ctrl('u'));
        assert_eq!(p.input(), "");
    }

    #[test]
    fn esc_backs_out_one_level() {
        let mut p = picker().with_input("2w");
        p.key(Key::Esc);
        assert_eq!(p.focus(), Focus::Presets);
        assert_eq!(p.input(), "2w", "the text is kept");
        assert_eq!(p.outcome(), Outcome::Open);
        p.key(Key::Esc);
        assert_eq!(p.outcome(), Outcome::Cancelled);
    }

    #[test]
    fn tab_cycles_and_carries_the_input_to_the_grid() {
        let mut p = picker().with_input("nov 3..nov 9");
        p.key(Key::Esc);
        p.key(Key::Tab);
        assert_eq!(p.focus(), Focus::Grid);
        let mut p = picker().with_input("nov 3..nov 9");
        p.key(Key::Tab);
        assert_eq!(p.focus(), Focus::Presets);
        p.key(Key::BackTab);
        assert_eq!(p.focus(), Focus::Input);
        p.key(Key::BackTab);
        assert_eq!(p.focus(), Focus::Grid);
        assert_eq!(
            p.cursor(),
            d(2026, 11, 3),
            "the grid lands on the text's range"
        );
    }

    #[test]
    fn slash_and_i_open_the_input_from_anywhere() {
        let mut p = picker();
        keys(&mut p, "i");
        assert_eq!(p.focus(), Focus::Input);
        let mut p = picker().with_cursor(d(2026, 11, 3));
        keys(&mut p, "/");
        assert_eq!(p.focus(), Focus::Input);
    }

    #[test]
    fn ctrl_c_cancels() {
        let mut p = picker().with_input("2w");
        p.key(Key::Ctrl('c'));
        assert_eq!(p.outcome(), Outcome::Cancelled);
    }

    #[test]
    fn week_start_comes_from_the_caller() {
        let mut p = DatePicker::new(d(2026, 11, 19), WeekStart::Sunday);
        keys(&mut p, "jj");
        assert_eq!(
            p.preview(),
            Ok(Range::days(d(2026, 11, 15), d(2026, 11, 21)))
        );
    }
}
