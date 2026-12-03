//! The History view's rules (story tde-history-view, decision 58): grouping, sort,
//! filters and their chips, the week strip. Pure: the caller passes the zone and
//! today, so every rule is a unit test. The portal in `tde-tui` is a thin view over
//! [`History::view`].
//!
//! - Each saved conversation is a [`Record`]: the metadata the `meta.db` cache
//!   already holds. [`History::new`] works out each record's local days once, so a
//!   keystroke only filters and sorts what is in memory.
//! - A conversation's day is the day of its last activity, or of its start when the
//!   list is sorted by start ([`Sort::Started`]).
//! - Pins, hidden rows and tags (tde-history-actions) are kept by the portal in
//!   [`crate::history_state`] and arrive on each [`Record`]. A pinned row leads its
//!   group and ignores the date range; a hidden one shows only under the `hidden`
//!   filter. Search comes in tde-history-search; [`Query::text`] is the seam.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::agents;
use crate::daterange::{self, Date, Range, WeekStart, Weekday, Zone};

/// The project of a Hermes session that has no directory (decision 13).
pub const HERMES_NO_PROJECT: &str = "Hermes, no project";

/// The project of any other conversation with no directory.
pub const NO_PROJECT: &str = "no project";

/// Whether `project` is one of the two "no project" names, or none.
pub fn is_no_project(project: Option<&str>) -> bool {
    project.is_none_or(|p| p == NO_PROJECT || p == HERMES_NO_PROJECT || p.trim().is_empty())
}

/// One saved conversation, as History sees it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Record {
    /// The name shown: its title or first prompt.
    pub name: String,
    /// The agent program that saved it: `claude`, `hermes`, `opencode`, `pi`.
    pub agent: String,
    /// The project it groups under; one of the "no project" names or `None` when it
    /// has none ([`is_no_project`]).
    pub project: Option<String>,
    /// The model that last answered.
    pub model: Option<String>,
    /// Where it was held, for Hermes: `cli`, `tui`, `oneshot`, `telegram · <chat>`.
    pub channel: Option<String>,
    /// User and assistant messages.
    pub messages: Option<u32>,
    /// When it started, seconds since the Unix epoch.
    pub started_at: Option<i64>,
    /// Its last activity, seconds since the Unix epoch.
    pub last_active: Option<i64>,
    /// Hidden in tde ([`crate::history_state`]): kept out of the list unless the
    /// `hidden` filter is on.
    pub hidden: bool,
    /// Pinned in tde: first in its group, and kept whatever the date range.
    pub pinned: bool,
    /// The tags the user gave it, lowercase.
    pub tags: BTreeSet<String>,
}

impl Record {
    /// The project's name for grouping and filters: `no project` when it has none.
    pub fn project_name(&self) -> &str {
        match self.project.as_deref() {
            p if is_no_project(p) => NO_PROJECT,
            Some(p) => p,
            None => NO_PROJECT,
        }
    }

    /// Where it came from: `terminal`, `tui`, `telegram` or `oneshot` (decision 4 of
    /// the history design). Only Hermes says; every other agent is `terminal`.
    pub fn origin(&self) -> String {
        origin(&self.agent, self.channel.as_deref())
    }
}

/// The origin of a conversation by `agent` held on `channel`.
pub fn origin(agent: &str, channel: Option<&str>) -> String {
    if agent != "hermes" {
        return "terminal".to_owned();
    }
    let Some(c) = channel.map(str::trim).filter(|c| !c.is_empty()) else {
        return "terminal".to_owned();
    };
    let first = c
        .split(|ch: char| ch.is_whitespace() || ch == '·')
        .next()
        .unwrap_or(c)
        .to_lowercase();
    match first.as_str() {
        "cli" | "terminal" => "terminal".to_owned(),
        _ => first,
    }
}

macro_rules! cycle {
    ($t:ident { $($v:ident => $label:literal),* $(,)? }) => {
        impl $t {
            /// Every value, in cycle order.
            pub const ALL: &'static [Self] = &[$(Self::$v),*];

            /// The next value, wrapping.
            #[must_use]
            pub fn next(self) -> Self {
                let i = Self::ALL.iter().position(|v| *v == self).unwrap_or(0);
                Self::ALL[(i + 1) % Self::ALL.len()]
            }

            /// The previous value, wrapping.
            #[must_use]
            pub fn prev(self) -> Self {
                let i = Self::ALL.iter().position(|v| *v == self).unwrap_or(0);
                Self::ALL[(i + Self::ALL.len() - 1) % Self::ALL.len()]
            }

            /// The word the header shows.
            pub const fn label(self) -> &'static str {
                match self { $(Self::$v => $label),* }
            }
        }
    };
}

/// How the list is grouped (`g` cycles, `history.group`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Grouping {
    /// By day: Today, Yesterday, the weekdays of this week, then dates.
    #[default]
    Day,
    /// By project, "no project" last.
    Project,
    /// By agent.
    Agent,
    /// By channel or origin: terminal, tui, telegram, oneshot.
    Channel,
}

cycle!(Grouping { Day => "day", Project => "project", Agent => "agent", Channel => "channel" });

/// How rows are ordered (`s` cycles, `history.sort`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Sort {
    /// Last activity, newest first.
    #[default]
    Recent,
    /// Start time, newest first.
    Started,
    /// Name, then project, A to Z.
    Name,
}

cycle!(Sort { Recent => "recent", Started => "started", Name => "name" });

/// `history.window`: the date range History opens with, as the date picker's text
/// (`all`, `30d`, `this month`, `since mon`). `all` is the default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryWindow(String);

impl HistoryWindow {
    /// The text as written.
    pub fn text(&self) -> &str {
        &self.0
    }

    /// The range on `today`, or `None` for all time.
    pub fn range(&self, today: Date, week: WeekStart) -> Option<Range> {
        daterange::parse(&self.0, today, week)
            .ok()
            .filter(|r| *r != Range::ALL)
    }

    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Default for HistoryWindow {
    fn default() -> Self {
        Self("all".to_owned())
    }
}

impl std::str::FromStr for HistoryWindow {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        // The grammar does not depend on the day; any day checks it.
        let probe = Date::new(2026, 1, 15).unwrap_or_else(|| Date::from_days(0));
        daterange::parse(s, probe, WeekStart::Monday)
            .map(|_| Self(s.trim().to_owned()))
            .map_err(|e| format!("history.window: {e}"))
    }
}

impl Serialize for HistoryWindow {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for HistoryWindow {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

impl JsonSchema for HistoryWindow {
    fn schema_name() -> Cow<'static, str> {
        "HistoryWindow".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "A date range as the date picker reads it: all, 7d, 2w, this month, since mon.",
            "type": "string",
        })
    }
}

/// The `history` key: the History view's defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct HistoryConfig {
    /// How the list is grouped when History opens: `day` (the default), `project`,
    /// `agent` or `channel`.
    pub group: Grouping,
    /// How rows are sorted: `recent` (last activity, the default), `started` or
    /// `name`.
    pub sort: Sort,
    /// The date range History opens with, as the date picker reads it: `all` (the
    /// default), `30d`, `this month`, `since mon`.
    #[serde(skip_serializing_if = "HistoryWindow::is_default")]
    pub window: HistoryWindow,
}

/// A bound on the message count: `10+`, `..5`, `10..50`, `12`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Count {
    /// At least this many.
    pub min: Option<u32>,
    /// At most this many.
    pub max: Option<u32>,
}

impl Count {
    fn contains(self, n: u32) -> bool {
        self.min.is_none_or(|m| n >= m) && self.max.is_none_or(|m| n <= m)
    }

    fn parse(op: &str, value: &str) -> Result<Self, FilterError> {
        let num = |s: &str| {
            s.trim()
                .parse::<u32>()
                .map_err(|_| FilterError(format!("messages: {s:?} is not a number")))
        };
        let v = value.trim();
        Ok(match op {
            ">=" => Self {
                min: Some(num(v)?),
                max: None,
            },
            ">" => Self {
                min: Some(num(v)?.saturating_add(1)),
                max: None,
            },
            "<=" => Self {
                min: None,
                max: Some(num(v)?),
            },
            "<" => match num(v)? {
                0 => return Err(FilterError("messages<0 matches nothing".to_owned())),
                n => Self {
                    min: None,
                    max: Some(n - 1),
                },
            },
            _ => {
                if let Some(n) = v.strip_suffix('+') {
                    Self {
                        min: Some(num(n)?),
                        max: None,
                    }
                } else if let Some((a, b)) = v.split_once("..") {
                    let side = |s: &str| (!s.trim().is_empty()).then(|| num(s)).transpose();
                    Self {
                        min: side(a)?,
                        max: side(b)?,
                    }
                } else {
                    let n = num(v)?;
                    Self {
                        min: Some(n),
                        max: Some(n),
                    }
                }
            }
        })
    }
}

impl fmt::Display for Count {
    /// `10+`, `..5`, `10..50`, `12`: text [`Filter::set`] reads back.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.min, self.max) {
            (Some(a), Some(b)) if a == b => write!(f, "{a}"),
            (Some(a), Some(b)) => write!(f, "{a}..{b}"),
            (Some(a), None) => write!(f, "{a}+"),
            (None, Some(b)) => write!(f, "..{b}"),
            (None, None) => f.write_str(".."),
        }
    }
}

/// A filter that does not parse: what was wrong, fit for the mode line.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct FilterError(String);

/// A filter key: what `:filter key=value` sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    /// `agent=claude,pi` (or the two-letter labels `cl,pi`).
    Agent,
    /// `project=tde`.
    Project,
    /// `model=opus`: any model containing the text.
    Model,
    /// `channel=telegram`: the origin.
    Channel,
    /// `messages=10+`, `messages>=10`, `messages=10..50`.
    Messages,
    /// `date=7d`, as the date picker reads text.
    Date,
    /// `tag=review,later`: any of these tags.
    Tag,
    /// `pinned=yes`: only pinned conversations.
    Pinned,
    /// `hidden=yes`: only hidden conversations, to show or unhide them.
    Hidden,
}

impl Key {
    /// Every key, in chip order.
    pub const ALL: [Self; 9] = [
        Self::Agent,
        Self::Project,
        Self::Model,
        Self::Channel,
        Self::Messages,
        Self::Date,
        Self::Tag,
        Self::Pinned,
        Self::Hidden,
    ];

    /// The key's name in `:filter`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Project => "project",
            Self::Model => "model",
            Self::Channel => "channel",
            Self::Messages => "messages",
            Self::Date => "date",
            Self::Tag => "tag",
            Self::Pinned => "pinned",
            Self::Hidden => "hidden",
        }
    }

    /// The chip's short label.
    pub const fn chip(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Project => "proj",
            Self::Model => "model",
            Self::Channel => "via",
            Self::Messages => "msgs",
            Self::Date => "date",
            Self::Tag => "tag",
            Self::Pinned => "pin",
            Self::Hidden => "hidden",
        }
    }

    /// The key a name or alias stands for.
    pub fn parse(word: &str) -> Option<Self> {
        Some(match word.trim().to_lowercase().as_str() {
            "agent" | "agents" | "a" => Self::Agent,
            "project" | "proj" | "p" => Self::Project,
            "model" | "m" => Self::Model,
            "channel" | "via" | "origin" | "c" => Self::Channel,
            "messages" | "msgs" | "size" | "n" => Self::Messages,
            "date" | "d" | "when" => Self::Date,
            "tag" | "tags" | "t" => Self::Tag,
            "pinned" | "pin" => Self::Pinned,
            "hidden" | "hide" | "archived" => Self::Hidden,
            _ => return None,
        })
    }
}

/// One active filter, as a header chip: `agent:cl,op`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chip {
    /// The key it filters on.
    pub key: Key,
    /// The chip's text.
    pub text: String,
}

/// The History filters (decision 6 of the history design). Empty matches every
/// conversation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    /// Agent programs to keep.
    pub agents: BTreeSet<String>,
    /// Projects to keep, lowercase; `no project` keeps those with none.
    pub projects: BTreeSet<String>,
    /// Text a model must contain, lowercase.
    pub models: BTreeSet<String>,
    /// Origins to keep: `terminal`, `tui`, `telegram`, `oneshot`.
    pub channels: BTreeSet<String>,
    /// The message count.
    pub messages: Option<Count>,
    /// Within this range (local time): the last activity, or the start when the
    /// list is sorted by start.
    pub range: Option<Range>,
    /// Tags to keep: a conversation with any of them. They also keep it past the
    /// date range, so a tag finds its conversations whatever their age.
    pub tags: BTreeSet<String>,
    /// Only the pinned.
    pub pinned: bool,
    /// Only the hidden. Hidden conversations are left out of every other list.
    pub hidden: bool,
}

/// A yes or no for `pinned=` and `hidden=`.
fn yes_no(key: Key, v: &str) -> Result<bool, FilterError> {
    match v.trim().to_lowercase().as_str() {
        "yes" | "y" | "true" | "on" | "1" => Ok(true),
        "no" | "n" | "false" | "off" | "0" => Ok(false),
        other => Err(FilterError(format!(
            "{}: {other:?} is not yes or no",
            key.name()
        ))),
    }
}

/// The program a filter value names: `claude` or its label `cl`.
fn agent_name(v: &str) -> String {
    let v = v.trim().to_lowercase();
    agents::AGENTS
        .iter()
        .find(|a| **a == v || agents::label(a) == v)
        .map_or(v, |a| (*a).to_owned())
}

/// The `key=value` pairs of a line: a word holding `=`, `<` or `>` starts a pair,
/// other words continue the one before (a date's words: `date=last week`).
fn pairs(line: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in line.split_whitespace() {
        let starts_pair = word.find(['=', '>', '<']).is_some_and(|i| i > 0);
        match out.last_mut() {
            Some(last) if !starts_pair => {
                last.push(' ');
                last.push_str(word);
            }
            _ => out.push(word.to_owned()),
        }
    }
    out
}

/// The agent labels a filter value may name, for its error: `cl he op pi`.
fn known_agents() -> String {
    agents::AGENTS
        .iter()
        .map(|a| agents::label(a))
        .collect::<Vec<_>>()
        .join(" ")
}

fn values(v: &str) -> impl Iterator<Item = String> + '_ {
    v.split(',')
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
}

fn toggle(set: &mut BTreeSet<String>, v: String) {
    if !set.remove(&v) {
        set.insert(v);
    }
}

impl Filter {
    /// Whether no filter is set.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Clear every filter (`X`).
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Clear one key.
    pub fn unset(&mut self, key: Key) {
        match key {
            Key::Agent => self.agents.clear(),
            Key::Project => self.projects.clear(),
            Key::Model => self.models.clear(),
            Key::Channel => self.channels.clear(),
            Key::Messages => self.messages = None,
            Key::Date => self.range = None,
            Key::Tag => self.tags.clear(),
            Key::Pinned => self.pinned = false,
            Key::Hidden => self.hidden = false,
        }
    }

    /// Add `agent` if it is not kept, else drop it.
    pub fn toggle_agent(&mut self, agent: &str) {
        toggle(&mut self.agents, agent_name(agent));
    }

    /// Add `project` if it is not kept, else drop it.
    pub fn toggle_project(&mut self, project: &str) {
        toggle(&mut self.projects, project.trim().to_lowercase());
    }

    /// Set one key from `:filter` text: `agent=cl,op`, `messages>=10`,
    /// `date=last week`. An empty value clears the key.
    ///
    /// # Errors
    /// [`FilterError`] for an unknown key or a value that does not parse.
    pub fn set(&mut self, text: &str, today: Date, week: WeekStart) -> Result<Key, FilterError> {
        let text = text.trim();
        let at = text
            .find(['=', '>', '<'])
            .ok_or_else(|| FilterError(format!("{text}: write key=value, like agent=claude")))?;
        let (name, rest) = text.split_at(at);
        let key = Key::parse(name).ok_or_else(|| {
            FilterError(format!(
                "unknown filter {:?}: one of agent, project, model, channel, messages, date, tag, pinned, hidden",
                name.trim()
            ))
        })?;
        let (op, value) = ["<=", ">=", "=", "<", ">"]
            .iter()
            .find_map(|op| rest.strip_prefix(op).map(|v| (*op, v)))
            .unwrap_or(("=", rest));
        if key != Key::Messages && op != "=" {
            return Err(FilterError(format!("{}: use =", key.name())));
        }
        let value = value.trim();
        if value.is_empty() {
            self.unset(key);
            return Ok(key);
        }
        if key != Key::Date && value.contains(['=', '<', '>']) {
            return Err(FilterError(format!(
                "{}: one key per pair; separate pairs with spaces, like agent=cl messages=20+",
                key.name()
            )));
        }
        match key {
            Key::Agent => {
                let named: Vec<String> = values(value).map(|v| agent_name(&v)).collect();
                if let Some(bad) = named.iter().find(|a| !agents::AGENTS.contains(&a.as_str())) {
                    return Err(FilterError(format!(
                        "agent: unknown {bad:?} ({})",
                        known_agents()
                    )));
                }
                self.agents = named.into_iter().collect();
            }
            Key::Project => self.projects = values(value).collect(),
            Key::Model => self.models = values(value).collect(),
            Key::Channel => {
                self.channels = values(value).map(|v| origin("hermes", Some(&v))).collect();
            }
            Key::Messages => self.messages = Some(Count::parse(op, value)?),
            Key::Date => {
                let r = daterange::parse(value, today, week)
                    .map_err(|e| FilterError(format!("date: {e}")))?;
                self.range = (r != Range::ALL).then_some(r);
            }
            Key::Tag => {
                self.tags = values(value)
                    .filter_map(|v| crate::history_state::tag(&v))
                    .collect();
            }
            Key::Pinned => self.pinned = yes_no(key, value)?,
            Key::Hidden => self.hidden = yes_no(key, value)?,
        }
        Ok(key)
    }

    /// Set the keys `line` names, leaving the rest as they are (`:filter
    /// agent=cl,op messages=20+`): `key=value` pairs split by spaces, a date's words
    /// following `date=`.
    ///
    /// # Errors
    /// The first pair that does not parse; nothing changes then.
    pub fn set_pairs(
        &mut self,
        line: &str,
        today: Date,
        week: WeekStart,
    ) -> Result<(), FilterError> {
        let pairs = pairs(line);
        if pairs.is_empty() {
            return Err(FilterError(
                "filter: write key=value, like agent=claude".to_owned(),
            ));
        }
        let mut next = self.clone();
        for p in pairs {
            next.set(&p, today, week)?;
        }
        *self = next;
        Ok(())
    }

    /// Replace every filter but the date with the filter bar's text: the pairs of
    /// [`Filter::set_pairs`], a key left out being cleared. The date stays unless
    /// the line names one.
    ///
    /// # Errors
    /// The first pair that does not parse; nothing changes then.
    pub fn apply_line(
        &mut self,
        line: &str,
        today: Date,
        week: WeekStart,
    ) -> Result<(), FilterError> {
        let mut next = Self {
            range: self.range,
            ..Self::default()
        };
        // An empty bar clears every filter but the date.
        if !line.trim().is_empty() {
            next.set_pairs(line, today, week)?;
        }
        *self = next;
        Ok(())
    }

    /// The filter bar's text for everything but the date: what
    /// [`Filter::apply_line`] reads back.
    pub fn line(&self) -> String {
        let mut out = Vec::new();
        let join = |s: &BTreeSet<String>| s.iter().cloned().collect::<Vec<_>>().join(",");
        if !self.agents.is_empty() {
            out.push(format!("agent={}", join(&self.agents)));
        }
        if !self.projects.is_empty() {
            out.push(format!("project={}", join(&self.projects)));
        }
        if !self.models.is_empty() {
            out.push(format!("model={}", join(&self.models)));
        }
        if !self.channels.is_empty() {
            out.push(format!("channel={}", join(&self.channels)));
        }
        if let Some(c) = self.messages {
            out.push(format!("messages={c}"));
        }
        if !self.tags.is_empty() {
            out.push(format!("tag={}", join(&self.tags)));
        }
        if self.pinned {
            out.push("pinned=yes".to_owned());
        }
        if self.hidden {
            out.push("hidden=yes".to_owned());
        }
        out.join(" ")
    }

    /// The active filters as header chips, in [`Key::ALL`] order.
    pub fn chips(&self, today: Date) -> Vec<Chip> {
        let mut out = Vec::new();
        let mut push = |key: Key, text: String| out.push(Chip { key, text });
        if !self.agents.is_empty() {
            let labels: Vec<String> = self.agents.iter().map(|a| agents::label(a)).collect();
            push(Key::Agent, format!("agent:{}", labels.join(",")));
        }
        let join = |s: &BTreeSet<String>| s.iter().cloned().collect::<Vec<_>>().join(",");
        if !self.projects.is_empty() {
            push(Key::Project, format!("proj:{}", join(&self.projects)));
        }
        if !self.models.is_empty() {
            push(Key::Model, format!("model:{}", join(&self.models)));
        }
        if !self.channels.is_empty() {
            push(Key::Channel, format!("via:{}", join(&self.channels)));
        }
        if let Some(c) = self.messages {
            push(Key::Messages, format!("msgs:{c}"));
        }
        if let Some(r) = self.range {
            push(Key::Date, format!("date:{}", r.describe(today)));
        }
        if !self.tags.is_empty() {
            push(Key::Tag, format!("tag:{}", join(&self.tags)));
        }
        if self.pinned {
            push(Key::Pinned, "pinned".to_owned());
        }
        if self.hidden {
            push(Key::Hidden, "hidden".to_owned());
        }
        out
    }

    /// Whether `r` passes, `bounds` being [`Filter::range`] as instants. The date
    /// tests the same time the list groups and the strip counts by: the start under
    /// [`Sort::Started`], else the last activity.
    fn keeps(&self, r: &Record, bounds: (Option<i64>, Option<i64>), sort: Sort) -> bool {
        // Hidden conversations show only when asked for, and then only they do.
        if r.hidden != self.hidden {
            return false;
        }
        if self.pinned && !r.pinned {
            return false;
        }
        let tagged = r.tags.iter().any(|t| self.tags.contains(t));
        if !self.tags.is_empty() && !tagged {
            return false;
        }
        if !self.agents.is_empty() && !self.agents.contains(&r.agent) {
            return false;
        }
        if !self.projects.is_empty() && !self.projects.contains(&r.project_name().to_lowercase()) {
            return false;
        }
        if !self.models.is_empty() {
            let model = r.model.as_deref().unwrap_or("").to_lowercase();
            if !self.models.iter().any(|m| model.contains(m.as_str())) {
                return false;
            }
        }
        if !self.channels.is_empty() && !self.channels.contains(&r.origin()) {
            return false;
        }
        if let Some(c) = self.messages
            && !c.contains(r.messages.unwrap_or(0))
        {
            return false;
        }
        // A pin, or a tag being looked for, outlasts the date range.
        if self.range.is_some() && !r.pinned && !tagged {
            let t = if sort == Sort::Started {
                r.started_at.or(r.last_active)
            } else {
                r.last_active
            };
            let Some(t) = t else {
                return false;
            };
            if bounds.0.is_some_and(|s| t < s) || bounds.1.is_some_and(|e| t >= e) {
                return false;
            }
        }
        true
    }
}

/// What the list shows: the filters, the selected day and week, grouping, sort and
/// the search text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query<'a> {
    /// The filters.
    pub filter: &'a Filter,
    /// The day the week strip selected, if any.
    pub day: Option<Date>,
    /// The first day of the week the strip shows.
    pub week: Date,
    /// Grouping.
    pub group: Grouping,
    /// Sort.
    pub sort: Sort,
    /// Words every kept row has in its name, project, agent or model. The
    /// full-text search of tde-history-search replaces this.
    pub text: &'a str,
}

/// One group of the list: its header and its rows, indexes into the records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// The header: `Today`, `tde`, `claude`, `telegram`.
    pub label: String,
    /// The rows, in order.
    pub rows: Vec<usize>,
}

/// The list History draws.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Arranged {
    /// The groups, in order.
    pub sections: Vec<Section>,
    /// Conversations per day of the strip's week, before the day filter.
    pub strip: [usize; 7],
}

impl Arranged {
    /// Every row, in list order.
    pub fn rows(&self) -> impl Iterator<Item = usize> + '_ {
        self.sections.iter().flat_map(|s| s.rows.iter().copied())
    }

    /// How many rows the list has.
    pub fn len(&self) -> usize {
        self.sections.iter().map(|s| s.rows.len()).sum()
    }

    /// Whether the list is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Every saved conversation, with its local days worked out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct History {
    records: Vec<Record>,
    last_day: Vec<Option<Date>>,
    start_day: Vec<Option<Date>>,
    hay: Vec<String>,
    week_start: WeekStart,
}

fn local_day(zone: &dyn Zone, t: Option<i64>) -> Option<Date> {
    t.map(|t| daterange::from_epoch(zone, t).date)
}

impl History {
    /// `records`, their days in `zone`, weeks starting on `week_start`.
    pub fn new(records: Vec<Record>, zone: &dyn Zone, week_start: WeekStart) -> Self {
        let last_day = records
            .iter()
            .map(|r| local_day(zone, r.last_active))
            .collect();
        let start_day = records
            .iter()
            .map(|r| local_day(zone, r.started_at.or(r.last_active)))
            .collect();
        let hay = records
            .iter()
            .map(|r| {
                format!(
                    "{} {} {} {} {}",
                    r.name,
                    r.project_name(),
                    r.agent,
                    r.model.as_deref().unwrap_or(""),
                    r.tags.iter().cloned().collect::<Vec<_>>().join(" ")
                )
                .to_lowercase()
            })
            .collect();
        Self {
            records,
            last_day,
            start_day,
            hay,
            week_start,
        }
    }

    /// The records.
    pub fn records(&self) -> &[Record] {
        &self.records
    }

    /// The first day of the week.
    pub const fn week_start(&self) -> WeekStart {
        self.week_start
    }

    /// Record `i`'s day under `sort`: of its start for [`Sort::Started`], else of
    /// its last activity.
    pub fn day(&self, i: usize, sort: Sort) -> Option<Date> {
        let days = if sort == Sort::Started {
            &self.start_day
        } else {
            &self.last_day
        };
        days.get(i).copied().flatten()
    }

    /// The list for `q`, `today` and `zone` (for the date filter's bounds).
    pub fn view(&self, q: &Query<'_>, zone: &dyn Zone, today: Date) -> Arranged {
        let bounds = q.filter.range.map_or((None, None), |r| r.to_epoch(zone));
        let words: Vec<String> = q.text.split_whitespace().map(str::to_lowercase).collect();
        let mut strip = [0usize; 7];
        let mut kept: Vec<usize> = Vec::new();
        for (i, r) in self.records.iter().enumerate() {
            if !q.filter.keeps(r, bounds, q.sort) || !words.iter().all(|w| self.hay[i].contains(w))
            {
                continue;
            }
            let day = self.day(i, q.sort);
            if let Some(d) = day {
                let off = d.days() - q.week.days();
                if let Ok(off) = usize::try_from(off)
                    && off < 7
                {
                    strip[off] += 1;
                }
            }
            if q.day.is_none() || day == q.day {
                kept.push(i);
            }
        }
        self.sort(&mut kept, q.sort);
        // Pinned rows lead their group: a stable partition keeps the sort inside
        // each half.
        kept.sort_by_key(|&i| !self.records[i].pinned);
        let sections = match q.group {
            Grouping::Day => self.by_day(&kept, q.sort, today),
            g => self.by_key(&kept, g, q.sort),
        };
        Arranged { sections, strip }
    }

    fn sort(&self, rows: &mut [usize], sort: Sort) {
        let r = &self.records;
        let name = |i: usize| r[i].name.to_lowercase();
        match sort {
            Sort::Recent => rows.sort_by(|&a, &b| {
                r[b].last_active
                    .cmp(&r[a].last_active)
                    .then_with(|| name(a).cmp(&name(b)))
            }),
            Sort::Started => rows.sort_by(|&a, &b| {
                let s = |i: usize| r[i].started_at.or(r[i].last_active);
                s(b).cmp(&s(a)).then_with(|| name(a).cmp(&name(b)))
            }),
            Sort::Name => rows.sort_by_cached_key(|&i| {
                (
                    name(i),
                    r[i].project_name().to_lowercase(),
                    std::cmp::Reverse(r[i].last_active),
                )
            }),
        }
    }

    fn by_day(&self, rows: &[usize], sort: Sort, today: Date) -> Vec<Section> {
        let mut days: Vec<Option<Date>> = rows.iter().map(|&i| self.day(i, sort)).collect();
        days.sort_by(|a, b| match (a, b) {
            (Some(a), Some(b)) => b.cmp(a),
            (a, b) => b.is_some().cmp(&a.is_some()),
        });
        days.dedup();
        days.into_iter()
            .map(|d| Section {
                label: d.map_or_else(
                    || "no date".to_owned(),
                    |d| day_label(d, today, self.week_start),
                ),
                rows: rows
                    .iter()
                    .copied()
                    .filter(|&i| self.day(i, sort) == d)
                    .collect(),
            })
            .collect()
    }

    fn by_key(&self, rows: &[usize], group: Grouping, sort: Sort) -> Vec<Section> {
        let key = |i: usize| -> String {
            let r = &self.records[i];
            match group {
                Grouping::Project => r.project_name().to_owned(),
                Grouping::Agent => r.agent.clone(),
                Grouping::Channel => r.origin(),
                Grouping::Day => String::new(),
            }
        };
        let mut sections: Vec<Section> = Vec::new();
        for &i in rows {
            let k = key(i);
            match sections.iter_mut().find(|s| s.label == k) {
                Some(s) => s.rows.push(i),
                None => sections.push(Section {
                    label: k,
                    rows: vec![i],
                }),
            }
        }
        // Groups follow their best row; sorted by name, they go A to Z. "no
        // project" goes last either way.
        if sort == Sort::Name {
            sections.sort_by_key(|s| s.label.to_lowercase());
        }
        if group == Grouping::Project {
            sections.sort_by_key(|s| s.label == NO_PROJECT);
        }
        sections
    }
}

/// A day's group header: `Today`, `Yesterday`, a weekday name earlier this week,
/// then `Thu 12 Nov` (with the year when it is not this one).
pub fn day_label(day: Date, today: Date, week: WeekStart) -> String {
    if day == today {
        return "Today".to_owned();
    }
    if day == today.add_days(-1) {
        return "Yesterday".to_owned();
    }
    if day < today && day >= today.week_start(week) {
        return weekday_name(day.weekday()).to_owned();
    }
    if day.year() == today.year() {
        day.label()
    } else {
        format!("{} {}", day.label(), day.year())
    }
}

/// `Monday`.
pub const fn weekday_name(d: Weekday) -> &'static str {
    match d {
        Weekday::Mon => "Monday",
        Weekday::Tue => "Tuesday",
        Weekday::Wed => "Wednesday",
        Weekday::Thu => "Thursday",
        Weekday::Fri => "Friday",
        Weekday::Sat => "Saturday",
        Weekday::Sun => "Sunday",
    }
}

/// The ISO 8601 week number of `day`: 1 to 53, weeks starting Monday, week 1 being
/// the one with the year's first Thursday.
pub fn iso_week(day: Date) -> u8 {
    let thursday = day.add_days(3 - i64::from(day.weekday().index()));
    let jan1 = Date::new(thursday.year(), 1, 1).unwrap_or(thursday);
    u8::try_from((thursday.days() - jan1.days()) / 7 + 1).unwrap_or(1)
}

/// A sparkline bar for `n` of a week whose busiest day has `max`: `·` for none,
/// else `▁` to `█`.
pub fn bar(n: usize, max: usize) -> char {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    if n == 0 || max == 0 {
        return '·';
    }
    let i = (n * BARS.len()).div_ceil(max).clamp(1, BARS.len());
    BARS[i - 1]
}

/// One day of the week strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StripDay {
    /// The day.
    pub date: Date,
    /// Its conversations.
    pub count: usize,
    /// Its bar.
    pub bar: char,
    /// Whether it is the selected day.
    pub selected: bool,
    /// Whether it is today.
    pub today: bool,
}

/// The week strip: seven days from `week`, their bars scaled to the busiest.
pub fn strip(counts: [usize; 7], week: Date, day: Option<Date>, today: Date) -> [StripDay; 7] {
    let max = counts.iter().copied().max().unwrap_or(0);
    std::array::from_fn(|i| {
        let date = week.add_days(i64::try_from(i).unwrap_or(0));
        StripDay {
            date,
            count: counts[i],
            bar: bar(counts[i], max),
            selected: day == Some(date),
            today: date == today,
        }
    })
}

/// The day `h`/`l` (`days` = -1/1) or `H`/`L` (-7/7) selects from `day`: from no
/// selection, `h`/`l` start on today when it is in the shown week, else the week's
/// last or first day. Never after today.
pub fn step_day(day: Option<Date>, week: Date, days: i64, today: Date) -> Date {
    let next = match day {
        Some(d) => d.add_days(days),
        None if (week..week.add_days(7)).contains(&today) => today,
        None if days < 0 => week.add_days(6),
        None => week,
    };
    next.min(today)
}

#[cfg(test)]
mod tests;
