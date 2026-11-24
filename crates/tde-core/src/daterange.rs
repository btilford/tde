//! Date ranges for the date picker (story tde-date-picker, decision 58): calendar
//! arithmetic, presets, relative text and the half-open local-time range they all
//! resolve to. Pure: nothing here reads the clock or the time zone, so every rule is
//! a unit test. The widget in `tde-tui` is a thin view over this module.
//!
//! - Dates are civil (year, month, day) in the viewer's local time. A range is
//!   `[start, end)` over local date-times, so a day is `00:00` to the next `00:00`
//!   whether that day has 23, 24 or 25 hours.
//! - [`Zone`] turns a local date-time into an instant for callers that need one. It
//!   is a trait so DST rules are testable without a time zone database;
//!   [`crate::tz::TzZone`] is the system's.
//! - Text: [`parse`] accepts `2w`, `3d`, `yesterday`, `since mon`, `last week`,
//!   `nov 3..nov 9`, `2026-11-03` and says why when it cannot.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const DAY: i64 = 86_400;
/// Minutes in a day: the largest end-of-day time a picker can ask for is `24:00`.
pub const DAY_MINUTES: u16 = 1440;

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// A day of the week.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Weekday {
    /// Monday.
    Mon,
    /// Tuesday.
    Tue,
    /// Wednesday.
    Wed,
    /// Thursday.
    Thu,
    /// Friday.
    Fri,
    /// Saturday.
    Sat,
    /// Sunday.
    Sun,
}

impl Weekday {
    /// Monday first.
    pub const ALL: [Self; 7] = [
        Self::Mon,
        Self::Tue,
        Self::Wed,
        Self::Thu,
        Self::Fri,
        Self::Sat,
        Self::Sun,
    ];

    /// 0 for Monday to 6 for Sunday.
    pub const fn index(self) -> u8 {
        match self {
            Self::Mon => 0,
            Self::Tue => 1,
            Self::Wed => 2,
            Self::Thu => 3,
            Self::Fri => 4,
            Self::Sat => 5,
            Self::Sun => 6,
        }
    }

    /// `Mon`.
    pub const fn short(self) -> &'static str {
        match self {
            Self::Mon => "Mon",
            Self::Tue => "Tue",
            Self::Wed => "Wed",
            Self::Thu => "Thu",
            Self::Fri => "Fri",
            Self::Sat => "Sat",
            Self::Sun => "Sun",
        }
    }

    /// `Mo`, the header of a month grid column.
    pub fn two(self) -> &'static str {
        &self.short()[..2]
    }

    /// A weekday name or common abbreviation (`mon`, `tues`, `thursday`).
    pub fn parse(word: &str) -> Option<Self> {
        Some(match word {
            "mon" | "monday" => Self::Mon,
            "tue" | "tues" | "tuesday" => Self::Tue,
            "wed" | "weds" | "wednesday" => Self::Wed,
            "thu" | "thur" | "thurs" | "thursday" => Self::Thu,
            "fri" | "friday" => Self::Fri,
            "sat" | "saturday" => Self::Sat,
            "sun" | "sunday" => Self::Sun,
            _ => return None,
        })
    }
}

/// The first day of the week (`ui.week_start`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum WeekStart {
    /// Monday (the default).
    #[default]
    Monday,
    /// Sunday.
    Sunday,
    /// Saturday.
    Saturday,
}

impl WeekStart {
    /// The weekday a week begins on.
    pub const fn first(self) -> Weekday {
        match self {
            Self::Monday => Weekday::Mon,
            Self::Sunday => Weekday::Sun,
            Self::Saturday => Weekday::Sat,
        }
    }

    /// The seven weekdays, the first day of the week first.
    pub fn days(self) -> [Weekday; 7] {
        let at = usize::from(self.first().index());
        std::array::from_fn(|i| Weekday::ALL[(at + i) % 7])
    }
}

/// A calendar date in local time. Orders by date.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    year: i32,
    month: u8,
    day: u8,
}

impl Date {
    /// A real date, or `None` (month 13, 31 November, 29 February off a leap year).
    pub fn new(year: i32, month: u8, day: u8) -> Option<Self> {
        let valid = (1..=9999).contains(&year)
            && (1..=12).contains(&month)
            && day >= 1
            && day <= days_in_month(year, month);
        valid.then_some(Self { year, month, day })
    }

    /// The date `days` after 1970-01-01 (negative before it).
    pub fn from_days(days: i64) -> Self {
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + i64::from(month <= 2);
        Self {
            year: i32::try_from(year).unwrap_or(i32::MAX),
            month: u8::try_from(month).unwrap_or(1),
            day: u8::try_from(day).unwrap_or(1),
        }
    }

    /// Days since 1970-01-01.
    pub fn days(self) -> i64 {
        let y = i64::from(self.year) - i64::from(self.month <= 2);
        let era = y.div_euclid(400);
        let yoe = y.rem_euclid(400);
        let m = i64::from(self.month);
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(self.day) - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    /// The year.
    pub const fn year(self) -> i32 {
        self.year
    }

    /// The month, 1 to 12.
    pub const fn month(self) -> u8 {
        self.month
    }

    /// The day of the month, from 1.
    pub const fn day(self) -> u8 {
        self.day
    }

    /// The day of the week.
    pub fn weekday(self) -> Weekday {
        // 1970-01-01 was a Thursday (index 3).
        let i = (self.days() + 3).rem_euclid(7);
        Weekday::ALL[usize::try_from(i).unwrap_or(0)]
    }

    /// `days` later (earlier when negative).
    #[must_use]
    pub fn add_days(self, days: i64) -> Self {
        Self::from_days(self.days() + days)
    }

    /// `months` later (earlier when negative), the day clamped to the month's length:
    /// 31 January plus one month is 28 or 29 February.
    #[must_use]
    pub fn add_months(self, months: i64) -> Self {
        let index = i64::from(self.year) * 12 + i64::from(self.month) - 1 + months;
        let year = i32::try_from(index.div_euclid(12)).unwrap_or(i32::MAX);
        let month = u8::try_from(index.rem_euclid(12) + 1).unwrap_or(1);
        Self {
            year,
            month,
            day: self.day.min(days_in_month(year, month)),
        }
    }

    /// The first of this date's month.
    #[must_use]
    pub const fn first_of_month(self) -> Self {
        Self { day: 1, ..self }
    }

    /// The first day of this date's week.
    #[must_use]
    pub fn week_start(self, start: WeekStart) -> Self {
        let back = (self.weekday().index() + 7 - start.first().index()) % 7;
        self.add_days(-i64::from(back))
    }

    /// `Thu 19 Nov`.
    pub fn label(self) -> String {
        format!(
            "{} {} {}",
            self.weekday().short(),
            self.day,
            month_short(self.month)
        )
    }
}

impl fmt::Display for Date {
    /// `2026-11-19`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

impl std::str::FromStr for Date {
    type Err = ParseError;

    /// `2026-11-19`.
    fn from_str(s: &str) -> Result<Self, ParseError> {
        iso(s.trim())
    }
}

/// How many days `month` of `year` has.
pub const fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        _ => 28,
    }
}

/// `Nov`.
pub fn month_short(month: u8) -> &'static str {
    MONTHS
        .get(usize::from(month).wrapping_sub(1))
        .map_or("", |m| &m[..3])
}

/// `November`.
pub fn month_name(month: u8) -> &'static str {
    MONTHS
        .get(usize::from(month).wrapping_sub(1))
        .copied()
        .unwrap_or("")
}

/// A month number from a lowercase name or abbreviation (`nov`, `sept`, `november`).
fn month_from(word: &str) -> Option<u8> {
    if word.len() < 3 {
        return None;
    }
    let at = MONTHS.iter().position(|m| {
        let m = m.to_ascii_lowercase();
        m == word
            || (word.len() == 3 && m.starts_with(word))
            || (word == "sept" && m == "september")
    })?;
    u8::try_from(at + 1).ok()
}

/// The weeks of one month: seven slots each, `None` outside the month.
pub fn month_weeks(year: i32, month: u8, start: WeekStart) -> Vec<[Option<Date>; 7]> {
    let Some(first) = Date::new(year, month, 1) else {
        return Vec::new();
    };
    let lead = usize::from((first.weekday().index() + 7 - start.first().index()) % 7);
    let len = usize::from(days_in_month(year, month));
    let cells = lead + len;
    let mut weeks = Vec::with_capacity(cells.div_ceil(7));
    for w in 0..cells.div_ceil(7) {
        let mut row = [None; 7];
        for (i, slot) in row.iter_mut().enumerate() {
            let n = w * 7 + i;
            if n >= lead && n < cells {
                *slot = first.add_days(i64::try_from(n - lead).unwrap_or(0)).into();
            }
        }
        weeks.push(row);
    }
    weeks
}

/// A local date and time of day, to the minute. Orders chronologically.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LocalDateTime {
    /// The day.
    pub date: Date,
    /// Minutes after local midnight, below [`DAY_MINUTES`].
    pub minute: u16,
}

impl LocalDateTime {
    /// `minute` minutes into `date`. A minute of 1440 or more rolls into the next
    /// day, so `24:00` is the next day's midnight.
    pub fn new(date: Date, minute: u16) -> Self {
        let extra = minute / DAY_MINUTES;
        Self {
            date: date.add_days(i64::from(extra)),
            minute: minute % DAY_MINUTES,
        }
    }

    /// Midnight at the start of `date`.
    pub const fn midnight(date: Date) -> Self {
        Self { date, minute: 0 }
    }

    /// Whether this is a midnight.
    pub const fn is_midnight(self) -> bool {
        self.minute == 0
    }

    /// `09:30`.
    pub fn clock(self) -> String {
        format!("{:02}:{:02}", self.minute / 60, self.minute % 60)
    }
}

impl fmt::Display for LocalDateTime {
    /// `2026-11-19T09:30`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}T{}", self.date, self.clock())
    }
}

/// A half-open range of local time, `start <= t < end`. `None` is unbounded on that
/// side, so [`Range::ALL`] is all time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Range {
    /// First moment in the range, or unbounded.
    pub start: Option<LocalDateTime>,
    /// First moment after the range, or unbounded.
    pub end: Option<LocalDateTime>,
}

impl Range {
    /// All time.
    pub const ALL: Self = Self {
        start: None,
        end: None,
    };

    /// One whole day.
    pub fn day(date: Date) -> Self {
        Self::days(date, date)
    }

    /// Whole days, `first` and `last` both included. Swapped ends are put in order.
    pub fn days(first: Date, last: Date) -> Self {
        let (a, b) = if first <= last {
            (first, last)
        } else {
            (last, first)
        };
        Self {
            start: Some(LocalDateTime::midnight(a)),
            end: Some(LocalDateTime::midnight(b.add_days(1))),
        }
    }

    /// From `first` at `from` minutes to `last` at `to` minutes (exclusive; 1440 is
    /// the end of that day). Times past the end of a single day are clamped so the
    /// range is never empty or backwards.
    pub fn timed(first: Date, from: u16, last: Date, to: u16) -> Self {
        let (a, b) = if first <= last {
            (first, last)
        } else {
            (last, first)
        };
        let start = LocalDateTime::new(a, from.min(DAY_MINUTES - 1));
        let mut end = LocalDateTime::new(b, to.min(DAY_MINUTES));
        if end <= start {
            end = LocalDateTime::new(a, from.min(DAY_MINUTES - 1) + 1);
        }
        Self {
            start: Some(start),
            end: Some(end),
        }
    }

    /// Whether `t` falls inside.
    pub fn contains(self, t: LocalDateTime) -> bool {
        self.start.is_none_or(|s| s <= t) && self.end.is_none_or(|e| t < e)
    }

    /// The first and last whole days, when both ends are bounded midnights.
    pub fn whole_days(self) -> Option<(Date, Date)> {
        let (s, e) = (self.start?, self.end?);
        (s.is_midnight() && e.is_midnight()).then(|| (s.date, e.date.add_days(-1)))
    }

    /// The range as the preview line says it: `Mon 16 – Sun 22 Nov`, `Thu 19 Nov`,
    /// `All time`, or with times, `Thu 19 Nov 09:00 → Thu 19 Nov 17:30`. A year is
    /// added when it is not `today`'s.
    pub fn describe(self, today: Date) -> String {
        let year = |d: Date| {
            if d.year() == today.year() {
                String::new()
            } else {
                format!(" {}", d.year())
            }
        };
        if self == Self::ALL {
            return "All time".to_owned();
        }
        if let Some((a, b)) = self.whole_days() {
            return if a == b {
                format!("{}{}", a.label(), year(a))
            } else if a.year() == b.year() && a.month() == b.month() {
                format!(
                    "{} {} – {}{}",
                    a.weekday().short(),
                    a.day(),
                    b.label(),
                    year(b)
                )
            } else {
                format!("{}{} – {}{}", a.label(), year(a), b.label(), year(b))
            };
        }
        let side = |t: Option<LocalDateTime>, open: &str| {
            t.map_or_else(
                || open.to_owned(),
                |t| {
                    if t.is_midnight() {
                        format!("{}{}", t.date.label(), year(t.date))
                    } else {
                        format!("{}{} {}", t.date.label(), year(t.date), t.clock())
                    }
                },
            )
        };
        format!(
            "{} → {}",
            side(self.start, "the start"),
            side(self.end, "now")
        )
    }
}

/// A fixed set of choices the picker lists beside the month grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Preset {
    /// Today.
    Today,
    /// Yesterday.
    Yesterday,
    /// The week containing today.
    ThisWeek,
    /// The week before this one.
    LastWeek,
    /// The last seven days, today included.
    Last7Days,
    /// The last thirty days, today included.
    Last30Days,
    /// The calendar month containing today.
    ThisMonth,
    /// No limit.
    AllTime,
}

impl Preset {
    /// In the order the picker lists them.
    pub const ALL: [Self; 8] = [
        Self::Today,
        Self::Yesterday,
        Self::ThisWeek,
        Self::LastWeek,
        Self::Last7Days,
        Self::Last30Days,
        Self::ThisMonth,
        Self::AllTime,
    ];

    /// The label the picker shows.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Yesterday => "Yesterday",
            Self::ThisWeek => "This week",
            Self::LastWeek => "Last week",
            Self::Last7Days => "Last 7 days",
            Self::Last30Days => "Last 30 days",
            Self::ThisMonth => "This month",
            Self::AllTime => "All time",
        }
    }

    /// The range this preset means on `today`. A week or month is the whole calendar
    /// week or month, so "this week" reaches past today.
    pub fn resolve(self, today: Date, week: WeekStart) -> Range {
        match self {
            Self::Today => Range::day(today),
            Self::Yesterday => Range::day(today.add_days(-1)),
            Self::ThisWeek => week_of(today, week),
            Self::LastWeek => week_of(today.add_days(-7), week),
            Self::Last7Days => last_days(today, 7),
            Self::Last30Days => last_days(today, 30),
            Self::ThisMonth => month_of(today),
            Self::AllTime => Range::ALL,
        }
    }
}

fn week_of(date: Date, week: WeekStart) -> Range {
    let first = date.week_start(week);
    Range::days(first, first.add_days(6))
}

fn month_of(date: Date) -> Range {
    let first = date.first_of_month();
    Range::days(first, first.add_months(1).add_days(-1))
}

/// `n` days ending today, today included.
fn last_days(today: Date, n: i64) -> Range {
    Range::days(today.add_days(1 - n), today)
}

/// Why a piece of text is not a range.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ParseError(String);

const EXAMPLES: &str = "2w, yesterday, since mon, last week, nov 3..nov 9";
/// What `since` and `..` take: one day, not a period.
const ONE_DAY: &str = "since and .. take one day (mon, nov 3, 2026-11-03), not a period";

fn err<T>(message: impl Into<String>) -> Result<T, ParseError> {
    Err(ParseError(message.into()))
}

/// Resolve relative text to a range, on `today`.
///
/// | Text | Range |
/// |---|---|
/// | `today`, `yesterday` | that day |
/// | `this week`, `last week`, `this month`, `last month`, `this year`, `last year` | the whole calendar period |
/// | `all`, `all time` | no limit |
/// | `3d`, `2w`, `1m`, `1y` (also `last 3 days`) | that long, ending today, today included |
/// | `since mon`, `since nov 3` | from that day through today |
/// | `mon`, `nov 3`, `nov 3 2025`, `2026-11-03` | that day |
/// | `a..b` | from day `a` through day `b`, both included |
///
/// A month and day with no year is the most recent one not after today.
///
/// # Errors
/// [`ParseError`] says what was wrong, in words fit for the picker's input line.
pub fn parse(text: &str, today: Date, week: WeekStart) -> Result<Range, ParseError> {
    let text = text.trim().to_lowercase();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return err(format!("type a range: {EXAMPLES}"));
    }
    if let Some((a, b)) = text.split_once("..") {
        let (a, b) = (a.trim(), b.trim());
        if a.is_empty() || b.is_empty() {
            return err("a range needs both ends: nov 3..nov 9");
        }
        let (a, b) = (day(a, today, ONE_DAY)?, day(b, today, ONE_DAY)?);
        if a > b {
            return err(format!("{} is after {}", a.label(), b.label()));
        }
        return Ok(Range::days(a, b));
    }
    match text.as_str() {
        "today" => return Ok(Preset::Today.resolve(today, week)),
        "yesterday" => return Ok(Preset::Yesterday.resolve(today, week)),
        "all" | "all time" | "any" => return Ok(Range::ALL),
        "week" | "this week" => return Ok(Preset::ThisWeek.resolve(today, week)),
        "last week" => return Ok(Preset::LastWeek.resolve(today, week)),
        "month" | "this month" => return Ok(Preset::ThisMonth.resolve(today, week)),
        "last month" => return Ok(month_of(today.add_months(-1))),
        "year" | "this year" => return Ok(year_of(today.year())),
        "last year" => return Ok(year_of(today.year() - 1)),
        _ => {}
    }
    if let Some(rest) = text.strip_prefix("since ") {
        let from = day(rest, today, ONE_DAY)?;
        if from > today {
            return err(format!("{} is in the future", from.label()));
        }
        return Ok(Range::days(from, today));
    }
    if let Some(range) = relative(&text, today)? {
        return Ok(range);
    }
    day(&text, today, EXAMPLES).map(Range::day)
}

fn year_of(year: i32) -> Range {
    let first = Date::new(year, 1, 1);
    let last = Date::new(year, 12, 31);
    first
        .zip(last)
        .map_or(Range::ALL, |(a, b)| Range::days(a, b))
}

/// `3d`, `2 weeks`, `last 3 days`: a count and a unit.
fn relative(text: &str, today: Date) -> Result<Option<Range>, ParseError> {
    let text = text.strip_prefix("last ").unwrap_or(text);
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 {
        return Ok(None);
    }
    let (n, unit) = text.split_at(digits);
    let unit = unit.trim();
    let Ok(n) = n.parse::<i64>() else {
        return err(format!("{n} is too many"));
    };
    let months = match unit {
        "d" | "day" | "days" | "w" | "week" | "weeks" => 0,
        "m" | "month" | "months" => 1,
        "y" | "year" | "years" => 12,
        _ => return Ok(None),
    };
    if n == 0 {
        return err("how far back? 1 or more, like 2w");
    }
    if n > 9999 {
        return err(format!("{n} is too many"));
    }
    let per_week = i64::from(unit.starts_with('w')) * 6;
    let from = if months == 0 {
        today.add_days(1 - n - n * per_week)
    } else {
        today.add_months(-n * months).add_days(1)
    };
    if from.year() < 1 {
        return err(format!("{n}{unit} reaches back before year 1"));
    }
    Ok(Some(Range::days(from, today)))
}

/// One day (`hint` says what to try when the text is not one): `today`, `yesterday`, a weekday, `2026-11-03`, `nov 3`, `3 nov`,
/// `nov 3 2025`.
fn day(text: &str, today: Date, hint: &str) -> Result<Date, ParseError> {
    match text {
        "today" => return Ok(today),
        "yesterday" => return Ok(today.add_days(-1)),
        _ => {}
    }
    if let Some(wd) = Weekday::parse(text) {
        let back = (today.weekday().index() + 7 - wd.index()) % 7;
        return Ok(today.add_days(-i64::from(back)));
    }
    if text.contains('-') {
        return iso(text);
    }
    let words: Vec<&str> = text.split(' ').collect();
    let Some(at) = words.iter().position(|w| month_from(w).is_some()) else {
        return err(format!("don't know \"{text}\": try {hint}"));
    };
    let month = month_from(words[at]).unwrap_or(1);
    let nums: Vec<i32> = words
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != at)
        .filter_map(|(_, w)| {
            w.trim_end_matches("st")
                .trim_end_matches("nd")
                .trim_end_matches("rd")
                .trim_end_matches("th")
                .parse()
                .ok()
        })
        .collect();
    if nums.len() + 1 != words.len() || nums.is_empty() || nums.len() > 2 {
        return err(format!(
            "{} what? try {} 3",
            month_name(month),
            month_short(month).to_lowercase()
        ));
    }
    // `nov 3`, `nov 3 2025`, `3 nov 2025`, `2025 nov 3`: the year is the 4-digit one.
    let (d, year) = match nums.as_slice() {
        [a, b] if *a > 31 => (*b, Some(*a)),
        [a, b] => (*a, Some(*b)),
        [a] => (*a, None),
        _ => return err("too many numbers"),
    };
    let Ok(d) = u8::try_from(d) else {
        return err(format!("{d} is not a day"));
    };
    let Some(year) = year else {
        return yearless(month, d, today);
    };
    // `nov 3 25` is 2025; a year of three digits is a typo.
    let year = match year {
        0..=99 => 2000 + year,
        100..=999 => return err(format!("{year} is not a year: write 2026 or 26")),
        _ => year,
    };
    let Some(date) = Date::new(year, month, d) else {
        return err(format!(
            "{} {year} has {} days, not {d}",
            month_name(month),
            days_in_month(year, month)
        ));
    };
    Ok(date)
}

/// `nov 3` with no year: the most recent such date not after `today`. Steps back
/// over years that lack it (29 February).
fn yearless(month: u8, day: u8, today: Date) -> Result<Date, ParseError> {
    (0..=8)
        .filter_map(|back| Date::new(today.year() - back, month, day))
        .find(|d| *d <= today)
        .map_or_else(
            || {
                err(format!(
                    "{} has {} days, not {day}",
                    month_name(month),
                    // A leap year, so February is 29.
                    days_in_month(2024, month)
                ))
            },
            Ok,
        )
}

fn iso(text: &str) -> Result<Date, ParseError> {
    let parts: Vec<&str> = text.split('-').collect();
    let nums: Option<Vec<i32>> = parts.iter().map(|p| p.parse().ok()).collect();
    let (Some(n), [_, _, _]) = (nums, parts.as_slice()) else {
        return err(format!("\"{text}\" is not a date: use 2026-11-03"));
    };
    let (y, m, d) = (n[0], n[1], n[2]);
    let date = u8::try_from(m)
        .ok()
        .zip(u8::try_from(d).ok())
        .and_then(|(m, d)| Date::new(y, m, d));
    date.map_or_else(|| err(format!("{text}: no such date")), Ok)
}

/// A time zone, as far as the picker needs one: the offset in force at an instant.
/// [`crate::tz::local`] reads this machine's from the tz database; tests use
/// [`FixedZone`] or an invented zone.
pub trait Zone {
    /// Seconds east of UTC at the instant `utc` (seconds since the Unix epoch).
    fn offset_at(&self, utc: i64) -> i32;
}

/// A zone with one offset all year.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixedZone(pub i32);

impl Zone for FixedZone {
    fn offset_at(&self, _utc: i64) -> i32 {
        self.0
    }
}

/// The instant (seconds since the Unix epoch) of a local date-time.
///
/// A local time that happens twice (clocks go back) is the first time; one that never
/// happens (clocks go forward) is read with the offset from before the change, so it
/// lands the same distance after the gap. Ranges are half-open and built from
/// calendar days, so a day's `end` is always the next day's `start`, whatever its
/// length.
pub fn to_epoch(zone: &dyn Zone, t: LocalDateTime) -> i64 {
    let naive = t.date.days() * DAY + i64::from(t.minute) * 60;
    let before = zone.offset_at(naive - DAY);
    let after = zone.offset_at(naive + DAY);
    let candidates = [naive - i64::from(before), naive - i64::from(after)];
    let offsets = [before, after];
    let valid = candidates
        .iter()
        .zip(offsets)
        .filter(|(u, o)| zone.offset_at(**u) == *o)
        .map(|(u, _)| *u);
    valid.min().unwrap_or(candidates[0])
}

impl Range {
    /// The range as instants: `(start, end)`, `None` where unbounded.
    pub fn to_epoch(self, zone: &dyn Zone) -> (Option<i64>, Option<i64>) {
        (
            self.start.map(|t| to_epoch(zone, t)),
            self.end.map(|t| to_epoch(zone, t)),
        )
    }
}

/// The date and time of an instant in `zone`: the local "now" the picker starts from.
pub fn from_epoch(zone: &dyn Zone, utc: i64) -> LocalDateTime {
    let local = utc + i64::from(zone.offset_at(utc));
    let minute = u16::try_from(local.rem_euclid(DAY) / 60).unwrap_or(0);
    LocalDateTime {
        date: Date::from_days(local.div_euclid(DAY)),
        minute,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u8, day: u8) -> Date {
        Date::new(y, m, day).expect("a real date")
    }

    /// Thursday 19 November 2026.
    fn today() -> Date {
        d(2026, 11, 19)
    }

    fn parsed(text: &str) -> Range {
        parse(text, today(), WeekStart::Monday).unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    fn why(text: &str) -> String {
        parse(text, today(), WeekStart::Monday)
            .expect_err(text)
            .to_string()
    }

    #[test]
    fn civil_days_round_trip_and_weekdays() {
        assert_eq!(d(1970, 1, 1).days(), 0);
        assert_eq!(d(1970, 1, 1).weekday(), Weekday::Thu);
        assert_eq!(today().weekday(), Weekday::Thu);
        assert_eq!(d(2000, 2, 29).weekday(), Weekday::Tue);
        assert_eq!(d(1969, 12, 31).days(), -1);
        for n in (-800_000..800_000).step_by(997) {
            assert_eq!(Date::from_days(n).days(), n);
        }
        assert_eq!(Date::from_days(0), d(1970, 1, 1));
        assert_eq!(
            Date::from_days(11_000),
            d(2000, 1, 1).add_days(11_000 - 10_957)
        );
    }

    #[test]
    fn dates_must_exist() {
        assert!(Date::new(2026, 2, 29).is_none());
        assert!(Date::new(2028, 2, 29).is_some());
        assert!(Date::new(2100, 2, 29).is_none());
        assert!(Date::new(2000, 2, 29).is_some());
        assert!(Date::new(2026, 13, 1).is_none());
        assert!(Date::new(2026, 4, 31).is_none());
        assert!(Date::new(2026, 4, 0).is_none());
    }

    #[test]
    fn month_and_year_boundaries() {
        assert_eq!(d(2026, 12, 31).add_days(1), d(2027, 1, 1));
        assert_eq!(d(2027, 1, 1).add_days(-1), d(2026, 12, 31));
        assert_eq!(d(2028, 2, 28).add_days(1), d(2028, 2, 29));
        assert_eq!(d(2026, 2, 28).add_days(1), d(2026, 3, 1));
        assert_eq!(d(2026, 1, 31).add_months(1), d(2026, 2, 28));
        assert_eq!(d(2028, 1, 31).add_months(1), d(2028, 2, 29));
        assert_eq!(d(2026, 12, 15).add_months(1), d(2027, 1, 15));
        assert_eq!(d(2026, 1, 15).add_months(-1), d(2025, 12, 15));
        assert_eq!(d(2026, 3, 31).add_months(-13), d(2025, 2, 28));
    }

    #[test]
    fn week_start_moves_the_week() {
        let thu = today();
        assert_eq!(thu.week_start(WeekStart::Monday), d(2026, 11, 16));
        assert_eq!(thu.week_start(WeekStart::Sunday), d(2026, 11, 15));
        assert_eq!(thu.week_start(WeekStart::Saturday), d(2026, 11, 14));
        // The first day of a week is its own week start.
        assert_eq!(
            d(2026, 11, 16).week_start(WeekStart::Monday),
            d(2026, 11, 16)
        );
        // A week across a year boundary.
        assert_eq!(d(2027, 1, 1).week_start(WeekStart::Monday), d(2026, 12, 28));
        assert_eq!(WeekStart::Sunday.days()[0], Weekday::Sun);
        assert_eq!(WeekStart::Monday.days()[6], Weekday::Sun);
    }

    #[test]
    fn presets() {
        let p = |preset: Preset, w| preset.resolve(today(), w);
        let m = WeekStart::Monday;
        assert_eq!(p(Preset::Today, m), Range::day(today()));
        assert_eq!(p(Preset::Yesterday, m), Range::day(d(2026, 11, 18)));
        assert_eq!(
            p(Preset::ThisWeek, m),
            Range::days(d(2026, 11, 16), d(2026, 11, 22))
        );
        assert_eq!(
            p(Preset::LastWeek, m),
            Range::days(d(2026, 11, 9), d(2026, 11, 15))
        );
        assert_eq!(
            p(Preset::ThisWeek, WeekStart::Sunday),
            Range::days(d(2026, 11, 15), d(2026, 11, 21))
        );
        assert_eq!(
            p(Preset::Last7Days, m),
            Range::days(d(2026, 11, 13), today())
        );
        assert_eq!(
            p(Preset::Last30Days, m),
            Range::days(d(2026, 10, 21), today())
        );
        assert_eq!(
            p(Preset::ThisMonth, m),
            Range::days(d(2026, 11, 1), d(2026, 11, 30))
        );
        assert_eq!(p(Preset::AllTime, m), Range::ALL);
        assert_eq!(Preset::ALL.len(), 8);
    }

    #[test]
    fn ranges_are_half_open() {
        let r = Range::day(today());
        assert_eq!(r.start, Some(LocalDateTime::midnight(today())));
        assert_eq!(r.end, Some(LocalDateTime::midnight(d(2026, 11, 20))));
        assert!(r.contains(LocalDateTime::new(today(), 0)));
        assert!(r.contains(LocalDateTime::new(today(), 1439)));
        assert!(
            !r.contains(LocalDateTime::new(today(), 1440)),
            "next midnight is out"
        );
        assert!(!r.contains(LocalDateTime::new(d(2026, 11, 18), 1439)));
        assert!(Range::ALL.contains(LocalDateTime::midnight(d(1999, 1, 1))));
        // A range over a month and a year boundary.
        let r = Range::days(d(2026, 12, 30), d(2027, 1, 2));
        assert_eq!(r.end, Some(LocalDateTime::midnight(d(2027, 1, 3))));
        assert_eq!(r.whole_days(), Some((d(2026, 12, 30), d(2027, 1, 2))));
        // Swapped ends are put in order.
        assert_eq!(
            Range::days(today(), d(2026, 11, 16)),
            Range::days(d(2026, 11, 16), today())
        );
    }

    #[test]
    fn times_are_optional_and_never_backwards() {
        let r = Range::timed(today(), 9 * 60, today(), 17 * 60 + 30);
        assert_eq!(r.start.map(LocalDateTime::clock).as_deref(), Some("09:00"));
        assert_eq!(r.end.map(LocalDateTime::clock).as_deref(), Some("17:30"));
        assert!(r.contains(LocalDateTime::new(today(), 9 * 60)));
        assert!(!r.contains(LocalDateTime::new(today(), 17 * 60 + 30)));
        // 24:00 is the next midnight: the whole day.
        assert_eq!(Range::timed(today(), 0, today(), 1440), Range::day(today()));
        // An end at or before the start becomes one minute.
        let r = Range::timed(today(), 600, today(), 600);
        assert_eq!(r.end, Some(LocalDateTime::new(today(), 601)));
    }

    #[test]
    fn descriptions() {
        let t = today();
        assert_eq!(Range::ALL.describe(t), "All time");
        assert_eq!(Range::day(t).describe(t), "Thu 19 Nov");
        assert_eq!(parsed("this week").describe(t), "Mon 16 – Sun 22 Nov");
        assert_eq!(
            Range::days(d(2026, 11, 30), d(2026, 12, 6)).describe(t),
            "Mon 30 Nov – Sun 6 Dec"
        );
        assert_eq!(Range::day(d(2025, 3, 2)).describe(t), "Sun 2 Mar 2025");
        assert_eq!(
            Range::timed(t, 540, t, 1050).describe(t),
            "Thu 19 Nov 09:00 → Thu 19 Nov 17:30"
        );
    }

    #[test]
    fn grid_of_a_month() {
        // November 2026 starts on a Sunday.
        let weeks = month_weeks(2026, 11, WeekStart::Monday);
        assert_eq!(weeks.len(), 6);
        assert_eq!(
            weeks[0],
            [None, None, None, None, None, None, Some(d(2026, 11, 1))]
        );
        assert_eq!(weeks[1][0], Some(d(2026, 11, 2)));
        assert_eq!(weeks[5][0], Some(d(2026, 11, 30)));
        assert!(weeks[5][1..].iter().all(Option::is_none));
        let sunday_first = month_weeks(2026, 11, WeekStart::Sunday);
        assert_eq!(sunday_first[0][0], Some(d(2026, 11, 1)));
        assert_eq!(sunday_first.len(), 5);
        // Every day appears once.
        let days = weeks.iter().flatten().flatten().count();
        assert_eq!(days, 30);
        // February 2027 starts on a Monday: four exact weeks.
        assert_eq!(month_weeks(2027, 2, WeekStart::Monday).len(), 4);
        assert!(month_weeks(2026, 13, WeekStart::Monday).is_empty());
    }

    #[test]
    fn text_keywords() {
        assert_eq!(parsed("today"), Range::day(today()));
        assert_eq!(parsed("Yesterday"), Range::day(d(2026, 11, 18)));
        assert_eq!(
            parsed("  last   week "),
            Preset::LastWeek.resolve(today(), WeekStart::Monday)
        );
        assert_eq!(parsed("this week"), parsed("week"));
        assert_eq!(
            parsed("this month"),
            Preset::ThisMonth.resolve(today(), WeekStart::Monday)
        );
        assert_eq!(
            parsed("last month"),
            Range::days(d(2026, 10, 1), d(2026, 10, 31))
        );
        assert_eq!(
            parsed("this year"),
            Range::days(d(2026, 1, 1), d(2026, 12, 31))
        );
        assert_eq!(
            parsed("last year"),
            Range::days(d(2025, 1, 1), d(2025, 12, 31))
        );
        assert_eq!(parsed("all"), Range::ALL);
        assert_eq!(parsed("all time"), Range::ALL);
    }

    #[test]
    fn text_follows_the_week_start() {
        let sun = parse("this week", today(), WeekStart::Sunday).expect("ok");
        assert_eq!(sun, Range::days(d(2026, 11, 15), d(2026, 11, 21)));
    }

    #[test]
    fn text_relative_counts() {
        assert_eq!(parsed("1d"), Range::day(today()));
        assert_eq!(parsed("3d"), Range::days(d(2026, 11, 17), today()));
        assert_eq!(
            parsed("7d"),
            Preset::Last7Days.resolve(today(), WeekStart::Monday)
        );
        assert_eq!(parsed("2w"), Range::days(d(2026, 11, 6), today()));
        assert_eq!(parsed("1w"), parsed("7d"));
        assert_eq!(parsed("2 weeks"), parsed("2w"));
        assert_eq!(parsed("last 3 days"), parsed("3d"));
        assert_eq!(parsed("1m"), Range::days(d(2026, 10, 20), today()));
        assert_eq!(parsed("1y"), Range::days(d(2025, 11, 20), today()));
        // Counts reach back over month and year boundaries.
        let early = parse("3d", d(2027, 1, 1), WeekStart::Monday).expect("ok");
        assert_eq!(early, Range::days(d(2026, 12, 30), d(2027, 1, 1)));
        let leap = parse("1m", d(2028, 3, 31), WeekStart::Monday).expect("ok");
        assert_eq!(leap, Range::days(d(2028, 3, 1), d(2028, 3, 31)));
    }

    #[test]
    fn text_since() {
        // Thursday today: Monday is three days back.
        assert_eq!(parsed("since mon"), Range::days(d(2026, 11, 16), today()));
        assert_eq!(parsed("since thu"), Range::day(today()));
        assert_eq!(
            parsed("since friday"),
            Range::days(d(2026, 11, 13), today())
        );
        assert_eq!(parsed("since nov 3"), Range::days(d(2026, 11, 3), today()));
        assert_eq!(parsed("since 2026-11-03"), parsed("since nov 3"));
        assert_eq!(
            parsed("since yesterday"),
            Range::days(d(2026, 11, 18), today())
        );
        assert!(why("since 2026-11-25").contains("in the future"));
    }

    #[test]
    fn text_days_and_ranges() {
        assert_eq!(parsed("2026-11-03"), Range::day(d(2026, 11, 3)));
        assert_eq!(parsed("nov 3"), Range::day(d(2026, 11, 3)));
        assert_eq!(parsed("3 nov"), Range::day(d(2026, 11, 3)));
        assert_eq!(parsed("November 3rd"), Range::day(d(2026, 11, 3)));
        assert_eq!(parsed("nov 3 2025"), Range::day(d(2025, 11, 3)));
        assert_eq!(parsed("3 nov 2025"), Range::day(d(2025, 11, 3)));
        assert_eq!(parsed("mon"), Range::day(d(2026, 11, 16)));
        assert_eq!(
            parsed("nov 3..nov 9"),
            Range::days(d(2026, 11, 3), d(2026, 11, 9))
        );
        assert_eq!(parsed("nov 3 .. nov 9"), parsed("nov 3..nov 9"));
        assert_eq!(parsed("2026-11-03..2026-11-09"), parsed("nov 3..nov 9"));
        assert_eq!(parsed("mon..today"), Range::days(d(2026, 11, 16), today()));
    }

    #[test]
    fn month_day_without_a_year_is_not_in_the_future() {
        // 25 Dec has not come yet on 19 Nov 2026: it is last year's.
        assert_eq!(parsed("dec 25"), Range::day(d(2025, 12, 25)));
        // Today itself is fine.
        assert_eq!(parsed("nov 19"), Range::day(today()));
        assert_eq!(parsed("dec 25 2026"), Range::day(d(2026, 12, 25)));
    }

    #[test]
    fn a_yearless_date_is_the_most_recent_one_not_after_today() {
        let on = |today: Date, text: &str| {
            parse(text, today, WeekStart::Monday).unwrap_or_else(|e| panic!("{text}: {e}"))
        };
        // 29 February on a leap day is today; the day before it is last year's date
        // that exists: 2024.
        assert_eq!(on(d(2028, 1, 15), "feb 29"), Range::day(d(2024, 2, 29)));
        assert_eq!(on(d(2028, 3, 1), "feb 29"), Range::day(d(2028, 2, 29)));
        assert_eq!(on(d(2027, 3, 1), "feb 29"), Range::day(d(2024, 2, 29)));
        assert_eq!(on(d(2028, 2, 29), "feb 29"), Range::day(d(2028, 2, 29)));
        // 1900 was not a leap year, 2000 was.
        assert_eq!(on(d(2003, 6, 1), "feb 29"), Range::day(d(2000, 2, 29)));
        assert_eq!(on(d(2027, 3, 1), "29 feb"), Range::day(d(2024, 2, 29)));
    }

    #[test]
    fn two_digit_years_are_20xx_and_three_digit_years_are_refused() {
        assert_eq!(parsed("nov 3 25"), Range::day(d(2025, 11, 3)));
        assert_eq!(parsed("3 nov 05"), Range::day(d(2005, 11, 3)));
        assert_eq!(parsed("nov 3 2025"), Range::day(d(2025, 11, 3)));
        assert!(why("nov 3 202").contains("not a year"));
        assert!(why("nov 3 999").contains("not a year"));
    }

    #[test]
    fn counts_that_reach_before_year_one_say_so() {
        assert!(why("9999y").contains("before year 1"));
        assert!(why("9999 years").contains("before year 1"));
        assert!(why("99999d").contains("too many"));
        assert!(
            parse("9999m", today(), WeekStart::Monday).is_ok(),
            "833 years is fine"
        );
        assert!(parse("100y", today(), WeekStart::Monday).is_ok());
        assert!(parse("2025y", today(), WeekStart::Monday).is_ok());
    }

    #[test]
    fn since_and_ranges_say_they_take_one_day() {
        for text in ["since last week", "3d..today", "since 2w", "mon..last week"] {
            let m = why(text);
            assert!(m.contains("one day"), "{text}: {m}");
        }
        // A plain unknown word still lists the full examples.
        assert!(why("banana").contains("since mon"));
    }

    #[test]
    fn text_errors_say_why() {
        assert!(why("").contains("type a range"));
        assert!(why("   ").contains("type a range"));
        assert!(why("banana").contains("don't know \"banana\""));
        assert_eq!(why("nov 31"), "November has 30 days, not 31");
        assert_eq!(why("feb 30"), "February has 29 days, not 30");
        assert!(why("feb 29 2026").contains("28 days"));
        assert!(why("2026-13-01").contains("no such date"));
        assert!(why("2026-11").contains("not a date"));
        assert!(why("nov 9..nov 3").contains("after"));
        assert!(why("nov 3..").contains("both ends"));
        assert!(why("..nov 3").contains("both ends"));
        assert!(why("0d").contains("how far back"));
        assert!(why("99999d").contains("too many"));
        assert!(why("99999999999999999999d").contains("too many"));
        assert!(why("3x").contains("don't know"));
        assert!(why("nov").contains("November"));
        assert!(why("nov 3 4 5").contains("November"));
    }

    /// New York's rules in 2026: clocks go forward at 02:00 on 8 March, back at 02:00
    /// on 1 November.
    struct NewYork;

    impl Zone for NewYork {
        fn offset_at(&self, utc: i64) -> i32 {
            let spring = to_naive(d(2026, 3, 8), 2 * 60) + 5 * 3600;
            let fall = to_naive(d(2026, 11, 1), 2 * 60) + 4 * 3600;
            if (spring..fall).contains(&utc) {
                -4 * 3600
            } else {
                -5 * 3600
            }
        }
    }

    fn to_naive(date: Date, minute: i64) -> i64 {
        date.days() * DAY + minute * 60
    }

    fn at(date: Date, h: u16, m: u16) -> LocalDateTime {
        LocalDateTime::new(date, h * 60 + m)
    }

    #[test]
    fn dst_days_have_23_and_25_hours_but_stay_whole_days() {
        let z = NewYork;
        let hours = |day: Date| {
            let (s, e) = Range::day(day).to_epoch(&z);
            (e.expect("end") - s.expect("start")) / 3600
        };
        assert_eq!(hours(d(2026, 3, 7)), 24);
        assert_eq!(hours(d(2026, 3, 8)), 23, "spring forward");
        assert_eq!(hours(d(2026, 3, 9)), 24);
        assert_eq!(hours(d(2026, 10, 31)), 24);
        assert_eq!(hours(d(2026, 11, 1)), 25, "fall back");
        assert_eq!(hours(d(2026, 11, 2)), 24);
    }

    #[test]
    fn dst_adjacent_days_share_a_boundary() {
        let z = NewYork;
        for day in [
            d(2026, 3, 7),
            d(2026, 3, 8),
            d(2026, 10, 31),
            d(2026, 11, 1),
        ] {
            let (_, end) = Range::day(day).to_epoch(&z);
            let (next, _) = Range::day(day.add_days(1)).to_epoch(&z);
            assert_eq!(end, next, "{day}: no gap and no overlap between days");
        }
    }

    #[test]
    fn a_week_over_a_dst_change_is_seven_calendar_days() {
        let z = NewYork;
        let week = Range::days(d(2026, 3, 2), d(2026, 3, 8));
        let (s, e) = week.to_epoch(&z);
        assert_eq!((e.expect("e") - s.expect("s")) / 3600, 7 * 24 - 1);
        // The same week, asked for by text, is the same range.
        let by_text = parse("this week", d(2026, 3, 5), WeekStart::Monday).expect("ok");
        assert_eq!(by_text.to_epoch(&z), week.to_epoch(&z));
    }

    #[test]
    fn times_in_a_gap_and_a_fold() {
        let z = NewYork;
        // 02:30 on 8 March never happens: it reads with the old offset, 03:30 EDT.
        let gap = to_epoch(&z, at(d(2026, 3, 8), 2, 30));
        assert_eq!(from_epoch(&z, gap), at(d(2026, 3, 8), 3, 30));
        // 01:30 on 1 November happens twice: the first one, still EDT.
        let fold = to_epoch(&z, at(d(2026, 11, 1), 1, 30));
        assert_eq!(z.offset_at(fold), -4 * 3600);
        // Normal times convert and come back.
        for t in [
            at(d(2026, 7, 4), 12, 0),
            at(d(2026, 1, 1), 0, 0),
            at(d(2026, 12, 31), 23, 59),
        ] {
            assert_eq!(from_epoch(&z, to_epoch(&z, t)), t);
        }
        // Midnight UTC is the evening before in New York.
        assert_eq!(from_epoch(&z, 0), at(d(1969, 12, 31), 19, 0));
    }

    #[test]
    fn fixed_zone_and_unbounded_ends() {
        let z = FixedZone(2 * 3600);
        assert_eq!(to_epoch(&z, LocalDateTime::midnight(d(1970, 1, 1))), -7200);
        assert_eq!(Range::ALL.to_epoch(&z), (None, None));
        assert_eq!(from_epoch(&z, 0), at(d(1970, 1, 1), 2, 0));
    }

    #[test]
    fn dates_print_and_parse_as_iso() {
        assert_eq!(today().to_string(), "2026-11-19");
        assert_eq!("2026-11-19".parse::<Date>(), Ok(today()));
        assert!("2026-02-30".parse::<Date>().is_err());
        assert_eq!(at(today(), 9, 5).to_string(), "2026-11-19T09:05");
    }

    #[test]
    fn week_start_config_names() {
        let v: WeekStart = serde_json::from_str("\"sunday\"").expect("lowercase");
        assert_eq!(v, WeekStart::Sunday);
        assert!(serde_json::from_str::<WeekStart>("\"Monday\"").is_err());
        assert_eq!(WeekStart::default(), WeekStart::Monday);
    }
}
