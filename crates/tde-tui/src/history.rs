//! The portal's History mode (story tde-history-view, decision 58): its state over
//! the rows the portal already holds. The rules (grouping, sort, filters, the week
//! strip) are [`tde_core::history`]; this keeps what the user picked and maps
//! records to portal rows. Nothing here reads a store: History is built once from
//! [`Entries`] (served from the `meta.db` cache) and each key only re-arranges it.

use std::path::{Path, PathBuf};

use tde_core::daterange::{self, Date, FixedZone, WeekStart, Zone};
use tde_core::history::{
    self, Arranged, Chip, Filter, FilterError, Grouping, History, HistoryConfig, HistoryWindow,
    Query, Record, Sort, StripDay,
};
use tde_core::history_state::{Change, HistoryMarks, StateError};

use crate::entry::{Entries, Entry, RowKind};

/// The zone History reads days in, with `Debug` for the portal.
pub struct ZoneBox(Box<dyn Zone>);

impl std::fmt::Debug for ZoneBox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Zone")
    }
}

impl Zone for ZoneBox {
    fn offset_at(&self, utc: i64) -> i32 {
        self.0.offset_at(utc)
    }
}

/// One group as the view draws it: its header and where its rows start in the
/// portal's list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    /// The header.
    pub label: String,
    /// How many rows it has.
    pub count: usize,
    /// The list index of its first row.
    pub first: usize,
}

/// History's state.
#[derive(Debug)]
pub struct HistoryState {
    zone: ZoneBox,
    history: History,
    /// The portal row of each record.
    rows: Vec<usize>,
    filter: Filter,
    day: Option<Date>,
    week: Date,
    group: Grouping,
    sort: Sort,
    /// `history.window`, which the date filter follows from day to day until the
    /// user picks another range.
    window: HistoryWindow,
    today: Date,
    arranged: Arranged,
    stale: bool,
    /// Hidden, pinned and tags ([`tde_core::history_state`]).
    marks: HistoryMarks,
    /// Where they are saved; `None` keeps them in memory (`--fake`).
    marks_path: Option<PathBuf>,
}

impl HistoryState {
    /// History in UTC, weeks from Monday, at `now`.
    pub fn new(now: i64) -> Self {
        let mut h = Self {
            zone: ZoneBox(Box::new(FixedZone(0))),
            history: History::default(),
            rows: Vec::new(),
            filter: Filter::default(),
            day: None,
            week: Date::from_days(0),
            group: Grouping::default(),
            sort: Sort::default(),
            window: HistoryWindow::default(),
            today: Date::from_days(0),
            arranged: Arranged::default(),
            stale: true,
            marks: HistoryMarks::default(),
            marks_path: None,
        };
        h.set_now(now);
        h.week = h.this_week();
        h
    }

    /// In `zone`, weeks starting on `week`, opening as `config` says (`history.*`).
    pub fn configure(
        &mut self,
        zone: Box<dyn Zone>,
        week: WeekStart,
        config: &HistoryConfig,
        now: i64,
    ) {
        self.zone = ZoneBox(zone);
        self.history = History::new(Vec::new(), &self.zone, week);
        self.group = config.group;
        self.sort = config.sort;
        self.set_now(now);
        self.week = self.this_week();
        self.window = config.window.clone();
        self.filter.range = self.window.range(self.today, week);
        self.stale = true;
    }

    /// With the hidden, pinned and tagged conversations, saved to `path` when
    /// they change.
    pub fn set_marks(&mut self, marks: HistoryMarks, path: Option<PathBuf>) {
        self.marks = marks;
        self.marks_path = path;
        self.stale = true;
    }

    /// Read the state file again: what another portal saved since is now known.
    /// A file that does not read leaves the marks as they are.
    pub fn reload(&mut self) {
        let Some(path) = &self.marks_path else {
            return;
        };
        if let Ok(fresh) = HistoryMarks::load(path)
            && fresh != self.marks
        {
            self.marks = fresh;
            self.stale = true;
        }
    }

    /// Whether the `hidden` filter is on: the list is the hidden ones.
    pub const fn showing_hidden(&self) -> bool {
        self.filter.hidden
    }

    /// The marks.
    pub const fn marks(&self) -> &HistoryMarks {
        &self.marks
    }

    /// Where the marks are saved.
    pub fn marks_path(&self) -> Option<&Path> {
        self.marks_path.as_deref()
    }

    /// Make `changes` and save them, safely against another portal doing the same
    /// ([`HistoryMarks::apply`]).
    ///
    /// # Errors
    /// The state file is locked by another tde, or cannot be written.
    pub fn apply(&mut self, changes: &[Change<'_>]) -> Result<(), StateError> {
        self.marks.apply(self.marks_path.as_deref(), changes)?;
        self.stale = true;
        Ok(())
    }

    fn week_start(&self) -> WeekStart {
        self.history.week_start()
    }

    fn this_week(&self) -> Date {
        self.today.week_start(self.week_start())
    }

    /// The clock moved: today may be a new day. A strip on this week follows it.
    pub fn set_now(&mut self, now: i64) {
        let today = daterange::from_epoch(&self.zone, now).date;
        if today != self.today {
            let following = self.week == self.this_week();
            // A date filter still on the window's range moves with the day: `7d`
            // after midnight is the seven days ending on the new today.
            let windowed = self.filter.range == self.window.range(self.today, self.week_start());
            self.today = today;
            if following {
                self.week = self.this_week();
            }
            if windowed {
                self.filter.range = self.window.range(self.today, self.week_start());
            }
        }
    }

    /// The rows changed (a kill, a bookmark): rebuild the records on the next
    /// arrange.
    pub fn invalidate(&mut self) {
        self.stale = true;
    }

    fn rebuild(&mut self, entries: &Entries) {
        let mut records = Vec::new();
        self.rows.clear();
        for (i, e) in entries.rows.iter().enumerate() {
            if e.row != RowKind::Conversation {
                continue;
            }
            let meta = entries.conversations.get(&e.id);
            let mark = self.marks.get(e.id.as_str());
            records.push(Record {
                name: e.name.clone(),
                agent: e.program.clone().unwrap_or_default(),
                project: meta.and_then(|m| m.project.clone()),
                model: meta.and_then(|m| m.model.clone()),
                channel: meta.and_then(|m| m.channel.clone()),
                messages: meta.and_then(|m| m.messages),
                started_at: meta.and_then(|m| m.started_at),
                last_active: e.changed_at,
                hidden: mark.is_some_and(|m| m.hidden),
                pinned: mark.is_some_and(|m| m.pinned),
                tags: mark.map(|m| m.tags.clone()).unwrap_or_default(),
            });
            self.rows.push(i);
        }
        self.history = History::new(records, &self.zone, self.week_start());
        self.stale = false;
    }

    /// The list for the search `text`, as portal row indexes in order.
    pub fn arrange(&mut self, entries: &Entries, text: &str) -> Vec<usize> {
        if self.stale {
            self.rebuild(entries);
        }
        let q = Query {
            filter: &self.filter,
            day: self.day,
            week: self.week,
            group: self.group,
            sort: self.sort,
            text,
        };
        self.arranged = self.history.view(&q, &self.zone, self.today);
        self.arranged.rows().map(|r| self.rows[r]).collect()
    }

    /// The groups of the last arrange, with where each starts in the list.
    pub fn groups(&self) -> Vec<Group> {
        let mut first = 0;
        self.arranged
            .sections
            .iter()
            .map(|s| {
                let g = Group {
                    label: s.label.clone(),
                    count: s.rows.len(),
                    first,
                };
                first += s.rows.len();
                g
            })
            .collect()
    }

    /// The week strip.
    pub fn strip(&self) -> [StripDay; 7] {
        history::strip(self.arranged.strip, self.week, self.day, self.today)
    }

    /// The active filters as chips.
    pub fn chips(&self) -> Vec<Chip> {
        self.filter.chips(self.today)
    }

    /// The filter bar's text.
    pub fn filter_line(&self) -> String {
        self.filter.line()
    }

    /// Today, in the zone.
    pub const fn today(&self) -> Date {
        self.today
    }

    /// The first day of the strip's week.
    pub const fn week(&self) -> Date {
        self.week
    }

    /// The selected day.
    pub const fn day(&self) -> Option<Date> {
        self.day
    }

    /// The grouping.
    pub const fn group(&self) -> Grouping {
        self.group
    }

    /// The sort.
    pub const fn sort(&self) -> Sort {
        self.sort
    }

    /// The first day of the week.
    pub fn week_starts(&self) -> WeekStart {
        self.week_start()
    }

    /// The ISO week number of the strip's week.
    pub fn week_number(&self) -> u8 {
        history::iso_week(self.week.add_days(3))
    }

    /// The local date and time of an instant.
    pub fn local(&self, t: i64) -> daterange::LocalDateTime {
        daterange::from_epoch(&self.zone, t)
    }

    /// When a row was last active, as its row says it: `14:02` in day groups and
    /// for today, else `Thu 12 Nov`.
    pub fn when(&self, t: i64) -> String {
        let at = self.local(t);
        if self.group == Grouping::Day || at.date == self.today {
            at.clock()
        } else if at.date.year() == self.today.year() {
            at.date.label()
        } else {
            format!("{} {}", at.date.label(), at.date.year())
        }
    }

    /// `h`/`l`: select the day `days` away (from today when none is selected).
    pub fn step_day(&mut self, days: i64) {
        let d = history::step_day(self.day, self.week, days, self.today);
        self.day = Some(d);
        self.week = d.week_start(self.week_start());
    }

    /// `H`/`L`: the week `weeks` away; a selected day moves with it. Never past
    /// this week.
    pub fn step_week(&mut self, weeks: i64) {
        let this = self.this_week();
        self.week = self.week.add_days(7 * weeks).min(this);
        if let Some(d) = self.day {
            let moved = d.add_days(7 * weeks).min(self.today);
            self.day = Some(moved);
            self.week = moved.week_start(self.week_start());
        }
    }

    /// Select `day` (a click on the strip); never after today.
    pub fn select(&mut self, day: Date) {
        let d = day.min(self.today);
        self.day = Some(d);
        self.week = d.week_start(self.week_start());
    }

    /// `0`: every day again.
    pub fn clear_day(&mut self) {
        self.day = None;
    }

    /// `gn`: the next grouping.
    pub fn cycle_group(&mut self) {
        self.group = self.group.next();
    }

    /// `gN`: the previous grouping.
    pub fn cycle_group_back(&mut self) {
        self.group = self.group.prev();
    }

    /// `s`.
    pub fn cycle_sort(&mut self) {
        self.sort = self.sort.next();
    }

    /// Set the grouping (`:group project`).
    pub fn set_group(&mut self, group: Grouping) {
        self.group = group;
    }

    /// Set the sort (`:sort name`).
    pub fn set_sort(&mut self, sort: Sort) {
        self.sort = sort;
    }

    /// `X`: no filters, no day.
    pub fn clear(&mut self) {
        self.filter.clear();
        self.day = None;
    }

    /// The date picker chose `range`; all time clears the date filter. The strip
    /// moves to the week the range ends in.
    pub fn set_range(&mut self, range: daterange::Range) {
        self.filter.range = (range != daterange::Range::ALL).then_some(range);
        self.day = None;
        let last = range
            .end
            .map(|e| {
                if e.is_midnight() {
                    e.date.add_days(-1)
                } else {
                    e.date
                }
            })
            .map_or(self.today, |d| d.min(self.today));
        self.week = last.week_start(self.week_start());
    }

    /// `:filter key=value ...`: sets the keys named, keeps the others.
    ///
    /// # Errors
    /// What is wrong with the text.
    pub fn set_filter(&mut self, text: &str) -> Result<(), FilterError> {
        self.filter.set_pairs(text, self.today, self.week_start())
    }

    /// The filter bar's text, applied.
    ///
    /// # Errors
    /// The first pair that does not parse; nothing changes then.
    pub fn apply_line(&mut self, line: &str) -> Result<(), FilterError> {
        self.filter.apply_line(line, self.today, self.week_start())
    }

    /// `A` on `e`: keep only its agent, or stop. Returns what changed.
    pub fn toggle_agent(&mut self, e: &Entry) -> Option<String> {
        let agent = e.program.as_deref()?;
        self.filter.toggle_agent(agent);
        Some(if self.filter.agents.contains(agent) {
            format!("agent: {agent}")
        } else {
            format!("agent filter: no {agent}")
        })
    }

    /// `P` on `e`: keep only its project, or stop. Returns what changed.
    pub fn toggle_project(&mut self, entries: &Entries, e: &Entry) -> Option<String> {
        let project = entries
            .conversations
            .get(&e.id)
            .and_then(|m| m.project.clone());
        let name = if history::is_no_project(project.as_deref()) {
            history::NO_PROJECT.to_owned()
        } else {
            project.unwrap_or_default()
        };
        self.filter.toggle_project(&name);
        Some(if self.filter.projects.contains(&name.to_lowercase()) {
            format!("project: {name}")
        } else {
            format!("project filter: no {name}")
        })
    }
}

#[cfg(test)]
mod tests;
