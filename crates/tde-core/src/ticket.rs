//! Tickets from external commands (story tde-ticket-sources, decisions 43, 43a).
//!
//! tde has no built-in tracker adapter. A ticket source is a command in
//! `tickets.sources[]`: tde runs it with a ticket id and reads one ticket as JSON on
//! stdout, in the format of [`Ticket`] (published as JSON Schema by
//! `tde ticket schema`). The contract is read-only: tde never writes back.
//!
//! - [`TicketsConfig`] is the `tickets:` config section: the sources and the
//!   `id_patterns` that find an id in a branch tde did not name.
//! - [`Ticket::from_source`] maps, hides and validates one source's output.
//! - [`Inference`] finds the id for a pane: an explicit argument, a stored link, the
//!   branch, then the worktree path ([`IdOrigin`]).
//!
//! Every id, from any of those places or from a source's output, is a
//! [`TicketId`]; an invalid one is refused, never rewritten.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::str::FromStr;
use std::sync::OnceLock;
use std::time::Duration;

use regex::Regex;
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

mod layout;
mod list;
pub use layout::{
    Card, Group, GroupChange, GroupKind, Layout, LayoutConfig, LayoutError, Page, RESERVED_TABS,
    Section, printable,
};
pub use list::{Anchors, ListedPlan, ListedTicket, MAX_LISTED, read_list};

use crate::names::{TicketId, TicketIdError};
use crate::work::{Check, CheckSource, CheckState, RefGroup, Reference, WorkItem};
use crate::worktree::{BranchTemplate, PathTemplate};

// ── The format ─────────────────────────────────────────────────────────────────

/// One ticket, as a source command prints it. Only `id` is required (and filled in
/// with the requested id when missing); every section is optional. Unknown keys are
/// errors: map or hide them in the source's config.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(title = "tde ticket")]
pub struct Ticket {
    /// The ticket id: `[A-Za-z0-9][A-Za-z0-9._-]*`, at most 64 bytes, not ending in
    /// `-`, `.` or `.lock`, with no `--` or `..`.
    pub id: TicketId,
    /// The title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The status, for example `in-progress`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// The type, for example `story` or `bug`.
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The priority, for example `high`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    /// Who it is assigned to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    /// The description, markdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Acceptance criteria: a string, or `{text, done}`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acceptance: Vec<Criterion>,
    /// Parent, children, blockers, dependencies and related tickets.
    #[serde(default, skip_serializing_if = "Relationships::is_empty")]
    pub relationships: Relationships,
    /// External links: MRs and PRs, docs, other URLs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<ExternalLink>,
    /// Comments, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<Comment>,
    /// Activity, oldest first. An entry that is not valid is skipped with a warning;
    /// the rest of the ticket still loads.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub activity: Vec<Activity>,
    /// Custom fields, shown in `position` order with their `label`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<Field>,
    /// Layout groups, cards and tabs: what a field's `group` names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<Group>,
    /// What was dropped from the source's output so the rest could load: activity
    /// entries that are not valid, groups that are not. [`Ticket::layout`] reports
    /// them. Not part of the format.
    #[serde(skip)]
    pub warnings: Vec<String>,
}

/// One acceptance criterion.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Criterion {
    /// Just the text: not done.
    Text(String),
    /// The text and whether it is done.
    Full {
        /// What has to be true.
        text: String,
        /// Whether it is done.
        #[serde(default)]
        done: bool,
    },
}

impl Criterion {
    /// What has to be true.
    pub fn text(&self) -> &str {
        match self {
            Self::Text(t) | Self::Full { text: t, .. } => t,
        }
    }

    /// Whether it is done.
    pub const fn done(&self) -> bool {
        matches!(self, Self::Full { done: true, .. })
    }
}

/// Another ticket this one is related to.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Related {
    /// Its id.
    pub id: TicketId,
    /// Its title, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Its status, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

/// How a ticket relates to others.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Relationships {
    /// The parent, for example the epic.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<Related>,
    /// Its children.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Related>,
    /// What it blocks.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<Related>,
    /// What blocks it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub blocked_by: Vec<Related>,
    /// What it depends on.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<Related>,
    /// Related tickets.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub related: Vec<Related>,
}

impl Relationships {
    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.parent.is_none() && self.lists().iter().all(|(_, l)| l.is_empty())
    }

    /// The lists, with the label the sidebar shows, in display order.
    pub fn lists(&self) -> [(&'static str, &[Related]); 5] {
        [
            ("blocked by", &self.blocked_by),
            ("depends on", &self.depends_on),
            ("blocks", &self.blocks),
            ("children", &self.children),
            ("related", &self.related),
        ]
    }
}

/// What an external link points at.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum LinkKind {
    /// A merge request.
    Mr,
    /// A pull request.
    Pr,
    /// A document.
    Doc,
    /// Anything else.
    #[default]
    Url,
}

/// A link to somewhere outside the ticket.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExternalLink {
    /// Where it points.
    pub url: Url,
    /// What to call it. The URL when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// What it is: `mr`, `pr`, `doc` or `url` (the default).
    #[serde(default)]
    pub kind: LinkKind,
}

/// A comment.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Comment {
    /// Who wrote it.
    pub author: String,
    /// When.
    pub time: Timestamp,
    /// The text, markdown.
    pub body: String,
}

/// One activity entry: a status change, an assignment, a push.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Activity {
    /// When.
    pub time: Timestamp,
    /// Who did it.
    pub actor: String,
    /// What happened.
    pub text: String,
}

/// An ISO 8601 date (`2026-01-31`) or date-time (`2026-01-31T09:30:00Z`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Timestamp(String);

fn date_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(\d{4})-(\d{2})-(\d{2})(?:[T ](\d{2}):(\d{2})(?::(\d{2})(?:\.\d+)?)?(?:Z|[+-]\d{2}:?\d{2})?)?$",
        )
        .unwrap_or_else(|_| unreachable!("a constant, valid regex"))
    })
}

impl Timestamp {
    /// Validate `raw`.
    pub fn new(raw: &str) -> Result<Self, String> {
        let bad = || format!("`{raw}` is not an ISO 8601 date or date-time");
        let caps = date_re().captures(raw).ok_or_else(bad)?;
        let n = |i: usize| {
            caps.get(i)
                .map_or(Ok(0), |m| m.as_str().parse::<u32>().map_err(|_| bad()))
        };
        let (month, day) = (n(2)?, n(3)?);
        let (hour, minute, second) = (n(4)?, n(5)?, n(6)?);
        if !(1..=12).contains(&month)
            || !(1..=31).contains(&day)
            || hour > 23
            || minute > 59
            || second > 60
        {
            return Err(bad());
        }
        Ok(Self(raw.to_owned()))
    }

    /// The timestamp as given.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The date part, `YYYY-MM-DD`.
    pub fn date(&self) -> &str {
        self.0.get(..10).unwrap_or(&self.0)
    }
}

/// A URL with a scheme (`https:`, `mailto:`, `obsidian:` ...).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Url(String);

impl Url {
    /// Validate `raw`: a scheme, `:`, then no whitespace.
    pub fn new(raw: &str) -> Result<Self, String> {
        let ok = raw.split_once(':').is_some_and(|(scheme, rest)| {
            scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
                && !rest.is_empty()
        }) && !raw.chars().any(char::is_whitespace);
        if ok {
            Ok(Self(raw.to_owned()))
        } else {
            Err(format!("`{raw}` is not a URL (scheme:rest, no spaces)"))
        }
    }

    /// The URL.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

macro_rules! string_newtype_serde {
    ($t:ty, $name:literal, $schema:tt) => {
        impl Serialize for $t {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(&self.0)
            }
        }

        impl<'de> Deserialize<'de> for $t {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let s = String::deserialize(d)?;
                Self::new(&s).map_err(serde::de::Error::custom)
            }
        }

        impl JsonSchema for $t {
            fn schema_name() -> Cow<'static, str> {
                $name.into()
            }

            fn json_schema(_: &mut SchemaGenerator) -> Schema {
                json_schema!($schema)
            }
        }
    };
}

string_newtype_serde!(Timestamp, "Timestamp", {
    "description": "An ISO 8601 date (2026-01-31) or date-time (2026-01-31T09:30:00Z).",
    "type": "string",
    "pattern": r"^\d{4}-\d{2}-\d{2}([T ]\d{2}:\d{2}(:\d{2}(\.\d+)?)?(Z|[+-]\d{2}:?\d{2})?)?$"
});

string_newtype_serde!(Url, "Url", {
    "description": "A URL with a scheme, for example https://example.com/x.",
    "type": "string",
    "pattern": r"^[A-Za-z][A-Za-z0-9+.-]*:\S+$"
});

// ── Custom fields ──────────────────────────────────────────────────────────────

/// The type of a custom field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    /// A whole number.
    Int,
    /// One line of text.
    String,
    /// Markdown text.
    Markdown,
    /// An ISO 8601 date or date-time.
    Date,
    /// A URL.
    Url,
    /// A list of strings.
    List,
    /// One of `options`.
    Enum,
}

impl FieldType {
    /// Every type, as the format names it.
    pub const ALL: [Self; 7] = [
        Self::Int,
        Self::String,
        Self::Markdown,
        Self::Date,
        Self::Url,
        Self::List,
        Self::Enum,
    ];

    /// The name in the format.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Int => "int",
            Self::String => "string",
            Self::Markdown => "markdown",
            Self::Date => "date",
            Self::Url => "url",
            Self::List => "list",
            Self::Enum => "enum",
        }
    }
}

/// A custom field's value, checked against its type.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FieldValue {
    /// `int`.
    Int(i64),
    /// `string`, `markdown`, `date`, `url` or `enum`: the text.
    Text(String),
    /// `list`.
    List(Vec<String>),
}

impl FieldValue {
    /// The value as one line of text: a list joined with `, `.
    pub fn display(&self) -> String {
        match self {
            Self::Int(n) => n.to_string(),
            Self::Text(t) => t.clone(),
            Self::List(l) => l.join(", "),
        }
    }

    fn to_json(&self) -> Value {
        match self {
            Self::Int(n) => Value::from(*n),
            Self::Text(t) => Value::from(t.clone()),
            Self::List(l) => Value::from(l.clone()),
        }
    }
}

/// A custom field: `{name, type, position, label, value, group?, options?}`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Field {
    /// Its key, unique in the ticket.
    pub name: String,
    /// Its type.
    pub kind: FieldType,
    /// Where it goes: fields show in ascending `position`.
    pub position: i64,
    /// What the sidebar calls it.
    pub label: String,
    /// The value, checked against `kind`.
    pub value: FieldValue,
    /// The layout group it is in, a name from the ticket's `groups`. None, or a name
    /// no group has, puts it in the Ticket tab's default list.
    pub group: Option<String>,
    /// The allowed values of an `enum`.
    pub options: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawField {
    name: String,
    #[serde(rename = "type")]
    kind: FieldType,
    position: i64,
    label: String,
    value: Value,
    #[serde(default)]
    group: Option<String>,
    #[serde(default)]
    options: Option<Vec<String>>,
}

impl TryFrom<RawField> for Field {
    type Error = String;

    fn try_from(r: RawField) -> Result<Self, String> {
        let at = format!("field `{}`", r.name);
        if r.name.trim().is_empty() {
            return Err("a field has an empty `name`".to_owned());
        }
        let want = |what: &str| format!("{at}: type {} needs {what}", r.kind.name());
        let text = |v: &Value| v.as_str().map(str::to_owned);
        let value = match r.kind {
            FieldType::Int => FieldValue::Int(r.value.as_i64().ok_or_else(|| want("an integer"))?),
            FieldType::String | FieldType::Markdown => {
                FieldValue::Text(text(&r.value).ok_or_else(|| want("a string"))?)
            }
            FieldType::Date => {
                let t = text(&r.value).ok_or_else(|| want("a date string"))?;
                Timestamp::new(&t).map_err(|e| format!("{at}: {e}"))?;
                FieldValue::Text(t)
            }
            FieldType::Url => {
                let t = text(&r.value).ok_or_else(|| want("a URL string"))?;
                Url::new(&t).map_err(|e| format!("{at}: {e}"))?;
                FieldValue::Text(t)
            }
            FieldType::List => {
                let items = r
                    .value
                    .as_array()
                    .ok_or_else(|| want("a list of strings"))?;
                FieldValue::List(
                    items
                        .iter()
                        .map(|v| text(v).ok_or_else(|| want("a list of strings")))
                        .collect::<Result<_, _>>()?,
                )
            }
            FieldType::Enum => {
                let t = text(&r.value).ok_or_else(|| want("a string"))?;
                let options = r.options.as_deref().unwrap_or_default();
                if options.is_empty() {
                    return Err(format!("{at}: an enum needs `options`"));
                }
                if !options.contains(&t) {
                    return Err(format!(
                        "{at}: `{t}` is not one of its options ({})",
                        options.join(", ")
                    ));
                }
                FieldValue::Text(t)
            }
        };
        if r.kind != FieldType::Enum && r.options.is_some() {
            return Err(format!("{at}: only an enum takes `options`"));
        }
        Ok(Self {
            name: r.name,
            kind: r.kind,
            position: r.position,
            label: r.label,
            value,
            group: r.group,
            options: r.options.unwrap_or_default(),
        })
    }
}

impl<'de> Deserialize<'de> for Field {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = RawField::deserialize(d)?;
        Self::try_from(raw).map_err(serde::de::Error::custom)
    }
}

impl Serialize for Field {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut m = s.serialize_map(None)?;
        m.serialize_entry("name", &self.name)?;
        m.serialize_entry("type", &self.kind)?;
        m.serialize_entry("position", &self.position)?;
        m.serialize_entry("label", &self.label)?;
        m.serialize_entry("value", &self.value.to_json())?;
        if let Some(g) = &self.group {
            m.serialize_entry("group", g)?;
        }
        if self.kind == FieldType::Enum {
            m.serialize_entry("options", &self.options)?;
        }
        m.end()
    }
}

impl JsonSchema for Field {
    fn schema_name() -> Cow<'static, str> {
        "Field".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        let types: Vec<&str> = FieldType::ALL.iter().map(|t| t.name()).collect();
        let when = |t: &str, value: Value| {
            serde_json::json!({
                "if": { "properties": { "type": { "const": t } } },
                "then": { "properties": { "value": value } }
            })
        };
        json_schema!({
            "description": "A custom field, shown in the Ticket tab in `position` order with `label`.",
            "type": "object",
            "additionalProperties": false,
            "required": ["name", "type", "position", "label", "value"],
            "properties": {
                "name": { "type": "string", "minLength": 1, "description": "Its key, unique in the ticket." },
                "type": { "enum": types, "description": "The value's type." },
                "position": { "type": "integer", "description": "Fields show in ascending position." },
                "label": { "type": "string", "description": "What the sidebar calls it." },
                "value": { "description": "The value, of the field's type." },
                "group": { "type": "string", "description": "The name of a layout group (a card or a tab) from `groups`." },
                "options": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "An enum's allowed values." }
            },
            "allOf": [
                when("int", serde_json::json!({ "type": "integer" })),
                when("string", serde_json::json!({ "type": "string" })),
                when("markdown", serde_json::json!({ "type": "string" })),
                when("date", serde_json::json!({ "$ref": "#/$defs/Timestamp" })),
                when("url", serde_json::json!({ "$ref": "#/$defs/Url" })),
                when("list", serde_json::json!({ "type": "array", "items": { "type": "string" } })),
                {
                    "if": { "properties": { "type": { "const": "enum" } } },
                    "then": { "required": ["options"], "properties": { "value": { "type": "string" } } },
                    "else": { "not": { "required": ["options"] } }
                }
            ]
        })
    }
}

// ── Reading a source's output ──────────────────────────────────────────────────

/// Why a source's output is not a ticket.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TicketError {
    /// Not JSON, or JSON that does not match the format.
    #[error("not a valid ticket: {0}")]
    Invalid(String),
    /// A valid ticket, for another id.
    #[error("asked for ticket {asked}, the source returned {got}")]
    WrongId {
        /// The id asked for.
        asked: TicketId,
        /// The id it returned.
        got: TicketId,
    },
}

/// Take the activity entries that are not valid [`Activity`] out of `obj`, and say
/// why each one went. Activity is a log, often hand-written in a note, so one odd
/// line costs that line, not the ticket. Every other field stays strict.
fn drop_bad_activity(obj: &mut serde_json::Map<String, Value>) -> Vec<String> {
    let Some(Value::Array(entries)) = obj.get_mut("activity") else {
        return Vec::new();
    };
    let mut warnings = Vec::new();
    entries.retain(|e| match Activity::deserialize(e) {
        Ok(_) => true,
        Err(why) => {
            warnings.push(format!(
                "an activity entry is skipped: {}",
                layout::printable(&why.to_string())
            ));
            false
        }
    });
    warnings
}

impl Ticket {
    /// The JSON Schema of the format.
    pub fn schema() -> Value {
        Value::from(schemars::schema_for!(Ticket))
    }

    /// Read `stdout` of `source` asked for `id`: apply the source's `map` and `hide`,
    /// fill in a missing `id`, and validate. Fields come out in `position` order.
    pub fn from_source(
        stdout: &str,
        id: &TicketId,
        source: &SourceConfig,
    ) -> Result<Self, TicketError> {
        let v: Value = serde_json::from_str(stdout)
            .map_err(|e| TicketError::Invalid(layout::printable(&e.to_string())))?;
        let t = Self::from_value(v, Some(id), source)?;
        if &t.id != id {
            return Err(TicketError::WrongId {
                asked: id.clone(),
                got: t.id,
            });
        }
        Ok(t)
    }

    /// Read one ticket object `v` of `source`: apply its `map` and `hide`, fill in a
    /// missing `id` with `fill` (when given), and validate.
    pub(crate) fn from_value(
        mut v: Value,
        fill: Option<&TicketId>,
        source: &SourceConfig,
    ) -> Result<Self, TicketError> {
        let Value::Object(obj) = &mut v else {
            return Err(TicketError::Invalid("expected a JSON object".to_owned()));
        };
        for (from, to) in &source.map {
            if let Some(x) = obj.remove(from) {
                obj.insert(to.clone(), x);
            }
        }
        for h in &source.hide {
            if let Some(name) = h.strip_prefix("fields.") {
                if let Some(Value::Array(fields)) = obj.get_mut("fields") {
                    fields.retain(|f| f.get("name").and_then(Value::as_str) != Some(name));
                }
            } else {
                obj.remove(h);
            }
        }
        if let Some(id) = fill {
            obj.entry("id")
                .or_insert_with(|| Value::from(id.as_str().to_owned()));
        }
        let skipped = drop_bad_activity(obj);
        let mut t: Self = serde_json::from_value(v)
            .map_err(|e| TicketError::Invalid(layout::printable(&e.to_string())))?;
        t.warnings = skipped;
        let mut seen = BTreeSet::new();
        for f in &t.fields {
            if !seen.insert(f.name.as_str()) {
                return Err(TicketError::Invalid(format!(
                    "two fields are named `{}`",
                    layout::printable(&f.name)
                )));
            }
        }
        t.fields.sort_by_key(|f| f.position);
        source
            .layout
            .apply(&mut t)
            .map_err(|e| TicketError::Invalid(layout::printable(&e.to_string())))?;
        Ok(t)
    }

    /// The ticket as the sidebar shows it.
    pub fn to_work_item(&self) -> WorkItem {
        let meta = [&self.kind, &self.status, &self.priority, &self.assignee]
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        let parent = self
            .relationships
            .parent
            .as_ref()
            .map(|p| p.title.clone().unwrap_or_else(|| p.id.as_str().to_owned()));
        let acceptance = self
            .acceptance
            .iter()
            .map(|c| {
                let check = Check::new(c.text(), CheckSource::Ticket);
                if c.done() {
                    check.with_state(CheckState::Done)
                } else {
                    check
                }
            })
            .collect();
        let links = self
            .links
            .iter()
            .map(|l| {
                let group = match l.kind {
                    LinkKind::Mr | LinkKind::Pr => RefGroup::Code,
                    LinkKind::Doc => RefGroup::Notes,
                    LinkKind::Url => RefGroup::Elsewhere,
                };
                // An MR or PR is named by its kind and number (`MR !36`), so the
                // sidebar's label and the status bar's segment are the same
                // whether or not the source gave a label.
                let short = matches!(l.kind, LinkKind::Mr | LinkKind::Pr)
                    .then(|| change_label(l.url.as_str()))
                    .flatten();
                let given = l.label.as_deref().map(str::trim).filter(|g| !g.is_empty());
                let label = match (short, given) {
                    (Some(short), Some(g)) => change_with(&short, g),
                    (Some(short), None) => short,
                    (None, Some(g)) => g.to_owned(),
                    (None, None) => return Reference::new(group, l.url.as_str()),
                };
                Reference::new(group, label).detail(l.url.as_str())
            })
            .collect();
        WorkItem {
            title: self
                .title
                .clone()
                .unwrap_or_else(|| self.id.as_str().to_owned()),
            meta,
            parent,
            description: self.description.clone(),
            acceptance,
            links,
            id: Some(self.id.as_str().to_owned()),
            ticket: Some(Box::new(self.clone())),
            ..WorkItem::default()
        }
    }
}

/// `short` (`MR !36`) followed by what `label` says beyond it: `label`'s own kind
/// word (`MR`, `mr`) and the id (`!36`, any case) are dropped from it, so a label
/// that already names the change is not named twice. `MR !36 routes` from `routes`,
/// `mr !36` and `!36` are both `MR !36`. A label that leads with another change's id
/// (`MR !7 …` on `…/merge_requests/36`) is kept as given.
fn change_with(short: &str, label: &str) -> String {
    let (kind, id) = short.split_once(' ').unwrap_or((short, ""));
    let mut words: Vec<&str> = label.split_whitespace().collect();
    if words.first().is_some_and(|w| w.eq_ignore_ascii_case(kind)) {
        if words
            .get(1)
            .is_some_and(|w| w.starts_with(['!', '#']) && !w.eq_ignore_ascii_case(id))
        {
            return label.to_owned();
        }
        words.remove(0);
    }
    words.retain(|w| !w.eq_ignore_ascii_case(id));
    if words.is_empty() {
        short.to_owned()
    } else {
        format!("{short} {}", words.join(" "))
    }
}

/// `MR !36` for a GitLab merge request URL (`…/merge_requests/36`), `PR #12` for a
/// GitHub pull request (`…/pull/12`); `None` for any other URL.
pub fn change_label(url: &str) -> Option<String> {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let parts: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    parts.windows(2).rev().find_map(|w| {
        let n = w[1];
        if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        match w[0] {
            "merge_requests" => Some(format!("MR !{n}")),
            "pull" | "pulls" => Some(format!("PR #{n}")),
            _ => None,
        }
    })
}

// ── Config ─────────────────────────────────────────────────────────────────────

/// The keys of the core format, which a source's `map` may target.
pub const CORE_KEYS: &[&str] = &[
    "id",
    "title",
    "status",
    "type",
    "priority",
    "assignee",
    "description",
    "acceptance",
    "relationships",
    "links",
    "comments",
    "activity",
    "fields",
    "groups",
];

/// The `tickets:` section of the config.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct TicketsConfig {
    /// Commands that print a ticket as JSON, tried in order for an id.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<SourceConfig>,
    /// Regexes with a named `id` group, tried in order on a branch the
    /// `worktree.branch` template did not produce, for example `(?P<id>[A-Z]+-\d+)`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub id_patterns: Vec<IdPattern>,
}

/// The placeholder a source's argument may be, whole, to receive the id.
pub const ID_ARG: &str = "{id}";

/// One ticket source: a command run with the id, argv only, no shell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceConfig {
    /// The source's name, unique: `tde ticket show --source NAME`.
    pub name: String,
    /// The program, a path or a name on `PATH`. A leading `~` is the home directory,
    /// a relative path is relative to the config file's directory.
    pub command: String,
    /// Arguments before the id. An argument that is exactly `{id}` is replaced by
    /// the id; with none, the id is appended as the last argument. `{id}` inside a
    /// longer argument is a config error.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// How long a fetched ticket is reused, for example `5m` (the default), `30s`.
    #[serde(default = "default_ttl")]
    pub cache_ttl: Span,
    /// How long the command may run before it is killed, for example `10s` (the
    /// default).
    #[serde(default = "default_timeout")]
    pub timeout: Span,
    /// The command that prints every open work item of this source, as a JSON array
    /// of tickets (`docs/config.md#the-list-command-work-items-for-the-dashboard`):
    /// the program, then its arguments. argv only, never `{id}`; the program
    /// resolves like `command`. Empty: the source only looks tickets up by id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub list: Vec<String>,
    /// The command that changes a ticket (`tde ticket state`, `tde ticket comment`):
    /// the program, then its arguments, argv only and never `{id}` (the id is in the
    /// request). It reads one [`WriteRequest`] as JSON on standard input and prints the
    /// updated ticket in the ticket format, or exits non-zero with a reason on
    /// standard error. Empty: the source is read-only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub write: Vec<String>,
    /// Rename the source's top-level keys onto core ones: `{summary: title}`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub map: BTreeMap<String, String>,
    /// Keys to drop before validation, after `map`: a top-level key, or
    /// `fields.NAME` for one custom field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hide: Vec<String>,
    /// Values the source's scripts read, such as a workspace, team or project. tde
    /// does not interpret them: each is passed to `command` and `list` as the
    /// environment variable `TDE_SETTING_<KEY>`, and the whole map as `TDE_SETTINGS`
    /// (JSON). Keys are lowercase (`a-z`, `0-9`, `_`); values are text, whole numbers
    /// or booleans. Never put a token here: keep it in the tool's own auth.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: BTreeMap<String, Setting>,
    /// Add, rename, reorder or hide the ticket's layout groups and move fields
    /// between them. Wins over the groups the source sends.
    #[serde(default, skip_serializing_if = "LayoutConfig::is_empty")]
    pub layout: LayoutConfig,
}

/// One value in a source's `settings`: text, a whole number or a boolean.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Setting {
    /// `true` or `false`.
    Bool(bool),
    /// A whole number, such as a project id.
    Int(i64),
    /// Text.
    Text(String),
}

impl fmt::Display for Setting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bool(b) => write!(f, "{b}"),
            Self::Int(n) => write!(f, "{n}"),
            Self::Text(t) => f.write_str(t),
        }
    }
}

/// Words that mark a settings key as a secret: those belong in the tool's own auth.
const SECRET_WORDS: [&str; 5] = ["token", "secret", "password", "passwd", "key"];

const fn default_ttl() -> Span {
    Span(Duration::from_secs(300))
}

const fn default_timeout() -> Span {
    Span(Duration::from_secs(10))
}

/// Why `tickets` is not a valid config section.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TicketsConfigError {
    /// Two sources share a name.
    #[error("tickets.sources: two sources are named `{0}`")]
    DuplicateSource(String),
    /// A source with an empty name or command.
    #[error("tickets.sources[{0}]: `name` and `command` cannot be empty")]
    Empty(String),
    /// `{id}` inside a longer argument.
    #[error(
        "tickets.sources[{0}]: `{1}` has `{{id}}` inside it; the id is only ever a whole argument (`{{id}}` alone)"
    )]
    PartialId(String, String),
    /// A `list` whose program is empty.
    #[error("tickets.sources[{0}].list: the first item, the program, cannot be empty")]
    EmptyList(String),
    /// A `write` whose program is empty.
    #[error("tickets.sources[{0}].write: the first item, the program, cannot be empty")]
    EmptyWrite(String),
    /// `{id}` in a `write` command: the id is in the request on standard input.
    #[error(
        "tickets.sources[{0}].write: `{1}` has `{{id}}`; the id is in the request, not in the arguments"
    )]
    WriteId(String, String),
    /// `{id}` in a `list` command, which runs for no id.
    #[error("tickets.sources[{0}].list: `{1}` has `{{id}}`; a list command runs for no id")]
    ListId(String, String),
    /// A `map` target that is not a core key.
    #[error("tickets.sources[{0}].map: `{1}` is not a core ticket key ({keys})", keys = CORE_KEYS.join(", "))]
    MapTarget(String, String),
    /// A `layout` that is not valid.
    #[error("tickets.sources[{0}].layout: {1}")]
    Layout(String, LayoutError),
    /// A `settings` key that is not lowercase letters, digits and `_`.
    #[error(
        "tickets.sources[{0}].settings: `{1}` is not a valid key; use lowercase letters, digits and `_`, starting with a letter"
    )]
    SettingKey(String, String),
    /// A `settings` key that names a secret.
    #[error(
        "tickets.sources[{0}].settings: `{1}` looks like a secret; keep tokens and keys in the tool's own auth, not in the config"
    )]
    SettingSecret(String, String),
}

impl TicketsConfig {
    /// The checks a schema cannot express.
    pub fn validate(&self) -> Result<(), TicketsConfigError> {
        let mut names = BTreeSet::new();
        for s in &self.sources {
            if s.name.trim().is_empty() || s.command.trim().is_empty() {
                return Err(TicketsConfigError::Empty(s.name.clone()));
            }
            if !names.insert(s.name.as_str()) {
                return Err(TicketsConfigError::DuplicateSource(s.name.clone()));
            }
            for a in std::iter::once(&s.command).chain(&s.args) {
                if a.contains(ID_ARG) && a != ID_ARG {
                    return Err(TicketsConfigError::PartialId(s.name.clone(), a.clone()));
                }
            }
            if s.list.first().is_some_and(|p| p.trim().is_empty()) {
                return Err(TicketsConfigError::EmptyList(s.name.clone()));
            }
            if s.write.first().is_some_and(|p| p.trim().is_empty()) {
                return Err(TicketsConfigError::EmptyWrite(s.name.clone()));
            }
            if let Some(a) = s.write.iter().find(|a| a.contains(ID_ARG)) {
                return Err(TicketsConfigError::WriteId(s.name.clone(), a.clone()));
            }
            if let Some(a) = s.list.iter().find(|a| a.contains(ID_ARG)) {
                return Err(TicketsConfigError::ListId(s.name.clone(), a.clone()));
            }
            if s.command == ID_ARG {
                return Err(TicketsConfigError::PartialId(
                    s.name.clone(),
                    s.command.clone(),
                ));
            }
            if let Some(to) = s.map.values().find(|t| !CORE_KEYS.contains(&t.as_str())) {
                return Err(TicketsConfigError::MapTarget(s.name.clone(), to.clone()));
            }
            for k in s.settings.keys() {
                let ok = k.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                    && k.chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
                if !ok {
                    return Err(TicketsConfigError::SettingKey(s.name.clone(), k.clone()));
                }
                if k.split('_').any(|w| SECRET_WORDS.contains(&w)) {
                    return Err(TicketsConfigError::SettingSecret(s.name.clone(), k.clone()));
                }
            }
            s.layout
                .validate()
                .map_err(|e| TicketsConfigError::Layout(s.name.clone(), e))?;
        }
        Ok(())
    }

    /// The source named `name`.
    pub fn source(&self, name: &str) -> Option<&SourceConfig> {
        self.sources.iter().find(|s| s.name == name)
    }
}

/// What a source's `write` command is asked to do, as the JSON it reads on standard
/// input: `{"op": "state", "id": "ABC-1", "state": "Done"}` or
/// `{"op": "comment", "id": "ABC-1", "body": "text"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum WriteRequest {
    /// Move the ticket to a state of the tracker's own, named as the tracker names it.
    State {
        /// The ticket.
        id: String,
        /// The new state.
        state: String,
    },
    /// Add a comment.
    Comment {
        /// The ticket.
        id: String,
        /// The comment's text.
        body: String,
    },
}

impl WriteRequest {
    /// The ticket the request is for.
    pub fn id(&self) -> &str {
        match self {
            Self::State { id, .. } | Self::Comment { id, .. } => id,
        }
    }
}

impl SourceConfig {
    /// A source named `name` that runs `command`, with every other key at its
    /// default: no arguments, no list, a 5m cache and a 10s timeout.
    pub fn new(name: impl Into<String>, command: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            command: command.into(),
            args: Vec::new(),
            cache_ttl: default_ttl(),
            timeout: default_timeout(),
            list: Vec::new(),
            write: Vec::new(),
            map: BTreeMap::new(),
            hide: Vec::new(),
            settings: BTreeMap::new(),
            layout: LayoutConfig::default(),
        }
    }

    /// The environment a run of this source gets from `settings`: one
    /// `TDE_SETTING_<KEY>` per setting and `TDE_SETTINGS`, the whole map as JSON.
    /// Empty when there are no settings, so a run's environment is then unchanged.
    pub fn env(&self) -> Vec<(String, String)> {
        if self.settings.is_empty() {
            return Vec::new();
        }
        let mut out: Vec<(String, String)> = self
            .settings
            .iter()
            .map(|(k, v)| {
                (
                    format!("TDE_SETTING_{}", k.to_ascii_uppercase()),
                    v.to_string(),
                )
            })
            .collect();
        let json = serde_json::to_string(&self.settings).unwrap_or_else(|_| "{}".to_owned());
        out.push(("TDE_SETTINGS".to_owned(), json));
        out
    }

    /// The arguments for `id`: `{id}` replaced where it is a whole argument, else
    /// the id appended. The id is always exactly one argument.
    pub fn argv(&self, id: &TicketId) -> Vec<String> {
        let mut out: Vec<String> = self
            .args
            .iter()
            .map(|a| {
                if a == ID_ARG {
                    id.as_str().to_owned()
                } else {
                    a.clone()
                }
            })
            .collect();
        if !self.args.iter().any(|a| a == ID_ARG) {
            out.push(id.as_str().to_owned());
        }
        out
    }
}

/// A duration written `500ms`, `10s`, `5m` or `1h`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Span(pub Duration);

impl FromStr for Span {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let bad = || format!("`{s}` is not a duration: a number and ms, s, m or h, like `10s`");
        let split = s.find(|c: char| !c.is_ascii_digit()).ok_or_else(bad)?;
        let (n, unit) = s.split_at(split);
        let n: u64 = n.parse().map_err(|_| bad())?;
        let d = match unit {
            "ms" => Duration::from_millis(n),
            "s" => Duration::from_secs(n),
            "m" => Duration::from_secs(n.checked_mul(60).ok_or_else(bad)?),
            "h" => Duration::from_secs(n.checked_mul(3600).ok_or_else(bad)?),
            _ => return Err(bad()),
        };
        Ok(Self(d))
    }
}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ms = self.0.as_millis();
        if ms.is_multiple_of(3_600_000) && ms > 0 {
            write!(f, "{}h", ms / 3_600_000)
        } else if ms.is_multiple_of(60_000) && ms > 0 {
            write!(f, "{}m", ms / 60_000)
        } else if ms.is_multiple_of(1000) {
            write!(f, "{}s", ms / 1000)
        } else {
            write!(f, "{ms}ms")
        }
    }
}

impl Serialize for Span {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Span {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

impl JsonSchema for Span {
    fn schema_name() -> Cow<'static, str> {
        "Span".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "A duration: a number and ms, s, m or h, like 10s or 5m.",
            "type": "string",
            "pattern": "^[0-9]+(ms|s|m|h)$"
        })
    }
}

/// A regex with a named `id` group, for `tickets.id_patterns`.
#[derive(Debug, Clone)]
pub struct IdPattern(Regex, Regex);

impl IdPattern {
    /// Compile `raw`; it must have a named `id` group.
    pub fn new(raw: &str) -> Result<Self, String> {
        let re = Regex::new(raw).map_err(|e| format!("id pattern `{raw}`: {e}"))?;
        if !re.capture_names().flatten().any(|n| n == "id") {
            return Err(format!(
                "id pattern `{raw}` has no named `id` group, like (?P<id>[A-Z]+-\\d+)"
            ));
        }
        let whole =
            Regex::new(&format!("^(?:{raw})$")).map_err(|e| format!("id pattern `{raw}`: {e}"))?;
        Ok(Self(re, whole))
    }

    /// Whether `text` as a whole is an id by this pattern: the pattern matches all
    /// of it and its `id` group is all of it.
    pub fn is_whole_id(&self, text: &str) -> bool {
        self.1
            .captures(text)
            .and_then(|c| c.name("id"))
            .is_some_and(|m| m.as_str() == text)
    }

    /// The pattern as written.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// The `id` group of the first match in `text`, unchecked.
    pub fn find<'t>(&self, text: &'t str) -> Option<&'t str> {
        self.0
            .captures(text)
            .and_then(|c| c.name("id"))
            .map(|m| m.as_str())
    }
}

impl PartialEq for IdPattern {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for IdPattern {}

impl Serialize for IdPattern {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for IdPattern {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Self::new(&s).map_err(serde::de::Error::custom)
    }
}

impl JsonSchema for IdPattern {
    fn schema_name() -> Cow<'static, str> {
        "IdPattern".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "A regex with a named id group, for example (?P<id>[A-Z]+-\\d+).",
            "type": "string",
            "format": "regex"
        })
    }
}

// ── Inference ──────────────────────────────────────────────────────────────────

/// Where a pane's ticket id came from, in the order they are tried.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum IdOrigin {
    /// Given on the command line.
    Argument,
    /// The worktree record's stored link.
    Link,
    /// The branch name: the branch template, then `tickets.id_patterns`.
    Branch,
    /// The worktree path, through `{ticket}` in `worktree.path`.
    Worktree,
}

impl IdOrigin {
    /// What the sidebar shows beside the id.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Argument => "given",
            Self::Link => "from link",
            Self::Branch => "from branch",
            Self::Worktree => "from worktree",
        }
    }
}

/// What a pane offers to find its ticket id by.
#[derive(Debug, Clone, Copy, Default)]
pub struct Clues<'a> {
    /// An id given on the command line.
    pub argument: Option<&'a str>,
    /// The worktree record's link.
    pub link: Option<&'a str>,
    /// The branch checked out.
    pub branch: Option<&'a str>,
    /// The worktree's directory.
    pub worktree: Option<&'a Path>,
}

/// How ids are found: the templates and patterns of the config.
#[derive(Debug, Clone, Copy)]
pub struct Inference<'a> {
    /// `worktree.path`.
    pub path: &'a PathTemplate,
    /// `worktree.branch`.
    pub branch: Option<&'a BranchTemplate>,
    /// `tickets.id_patterns`.
    pub patterns: &'a [IdPattern],
    /// The home directory, for `~` in `worktree.path`.
    pub home: &'a Path,
}

impl Inference<'_> {
    /// The ticket id for `clues`: the argument, the link, the branch, then the
    /// worktree path. An invalid argument is an error; an invalid link, capture or
    /// match is skipped, and the next place is tried.
    pub fn infer(&self, clues: &Clues<'_>) -> Result<Option<(TicketId, IdOrigin)>, TicketIdError> {
        if let Some(a) = clues.argument {
            return TicketId::new(a).map(|id| Some((id, IdOrigin::Argument)));
        }
        let valid = |s: Option<&str>| s.and_then(|s| TicketId::new(s).ok());
        if let Some(id) = valid(clues.link) {
            return Ok(Some((id, IdOrigin::Link)));
        }
        if let Some(id) = clues.branch.and_then(|b| self.from_branch(b)) {
            return Ok(Some((id, IdOrigin::Branch)));
        }
        let from_path = clues
            .worktree
            .filter(|_| self.path.has_ticket())
            .and_then(|w| {
                self.path
                    .capture(w, self.home)
                    .and_then(|c| valid(c.ticket.as_deref()))
            });
        Ok(from_path.map(|id| (id, IdOrigin::Worktree)))
    }

    /// The id in `branch`: through the branch template, then the first pattern that
    /// matches with a valid id.
    ///
    /// With `id_patterns` set, a template capture counts only when one pattern takes
    /// it whole: `feat/{ticket}` captures `DEMO-7-paint` from `feat/DEMO-7-paint`, a
    /// branch tde did not name, and the patterns then find `DEMO-7` instead.
    pub fn from_branch(&self, branch: &str) -> Option<TicketId> {
        let templated = self
            .branch
            .filter(|t| t.has_ticket())
            .and_then(|t| t.capture(branch))
            .and_then(|c| c.ticket)
            .filter(|t| self.patterns.is_empty() || self.patterns.iter().any(|p| p.is_whole_id(t)))
            .and_then(|t| TicketId::new(&t).ok());
        templated.or_else(|| {
            self.patterns
                .iter()
                .find_map(|p| p.find(branch).and_then(|t| TicketId::new(t).ok()))
        })
    }
}

#[cfg(test)]
mod tests;
