//! The lens engine (decisions 5, 51; proposals P16, P17).
//!
//! A [`Lens`] is a group-by path, a [`Filter`] and a [`Layout`]. [`Lens::apply`] is a pure
//! function from a [`Graph`] to a [`View`]: nested [`Section`]s of [`Row`]s, already
//! ordered. The nav, the dashboard and the portal all draw from it, so they share one
//! set of lenses. Nothing here draws anything.
//!
//! # The group-by path
//!
//! `group_by` is a list of [`Level`]s. The **last** level names the rows (an entity
//! kind: `project`, `session`, `agent`...); every level before it is a header, nested
//! in order. So `[host, project]` is "host headers over project rows", and
//! `[status, agent]` is "status headers over agent rows". A row that has no header at
//! some level goes into that level's trailing "ungrouped" section, which always sorts
//! last. A row with several headers at one level (a session tracked by two work items)
//! appears under each.
//!
//! # Attention order
//!
//! Within a section, rows sort by [`Attention`] (needs you, error, done-unseen,
//! working, silent, idle, cached), then by age: the most recently active first, rows with no
//! activity time last, then by name. A row's attention is the most urgent one among the
//! item itself and everything under it, so a session shows what its agents need.
//!
//! `tde-core` cannot depend on `tde-store`, which holds the status machine, so the
//! attention the model cannot express ([`Attention::Silent`], and an unseen
//! [`Attention::DoneUnseen`] the store knows better) comes in through
//! [`Inputs::attention`]. Without an input an item's attention comes from its
//! [`State`](crate::kind::State).
//!
//! # Config
//!
//! `lenses:` and `groups:` in `config.yaml` are lists of named entries, so `config.d/`
//! drop-ins merge them by name. The seven built-in lenses are always there; an entry in
//! `lenses:` with a built-in's name replaces it, and any other name adds a lens.
//! [`Lenses::resolve`] is the checked, merged set.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::kind::{EntityKind, State};
use crate::model::{Detail, Graph, HostId, Item, ItemId, Profile, remote_key};
use crate::spawn::{Parent, SpawnedBy};

/// How urgent a row is, most urgent first. The derived order is the sort order.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Attention {
    /// Waiting on the user.
    NeedsYou,
    /// The last turn failed.
    Error,
    /// Finished, and the user has not looked yet.
    DoneUnseen,
    /// A turn is running.
    Working,
    /// Working, but tde has heard nothing for `status.silent_after`: an unknown, not
    /// a warning. Ranks just below working.
    #[serde(alias = "stalled")]
    Silent,
    /// Alive, waiting for a prompt.
    Idle,
    /// Nothing live: quiet, or only a saved copy.
    Cached,
}

impl Attention {
    /// All levels, most urgent first.
    pub const ALL: [Self; 7] = [
        Self::NeedsYou,
        Self::Error,
        Self::DoneUnseen,
        Self::Working,
        Self::Silent,
        Self::Idle,
        Self::Cached,
    ];

    /// The attention a state implies when nothing says otherwise.
    pub const fn from_state(state: State) -> Self {
        match state {
            State::Blocked => Self::NeedsYou,
            State::Error => Self::Error,
            State::Done => Self::DoneUnseen,
            State::Silent => Self::Silent,
            State::Working => Self::Working,
            State::Idle => Self::Idle,
            State::Quiet => Self::Cached,
        }
    }

    /// Whether it needs you: the one definition behind `? N need you` on every
    /// surface. Waiting on you, or in error: what only you can move on. A finished
    /// agent not seen is counted on its own ([`Attention::wants_a_look`]), never in
    /// this, and a silent one is counted in neither.
    pub const fn needs_you(self) -> bool {
        matches!(self, Self::NeedsYou | Self::Error)
    }

    /// Whether a collapsed row rolls it up ([`crate::rollup`]): what needs the user
    /// (blocked, which includes an input wait the agent's hooks reported; error) or
    /// is worth a look (done, not seen). Working, silent, idle and cached never do.
    pub const fn rolls_up(self) -> bool {
        matches!(self, Self::NeedsYou | Self::Error | Self::DoneUnseen)
    }

    /// Whether it is worth a look though it waits on no one: done and not seen.
    /// Counted beside need you, and on the `]a` walk after it. A silent agent is
    /// not: tde has no evidence of a problem, only of no news.
    pub const fn wants_a_look(self) -> bool {
        matches!(self, Self::DoneUnseen)
    }

    /// The name tde shows, for example `needs you`.
    pub const fn label(self) -> &'static str {
        match self {
            Self::NeedsYou => "needs you",
            Self::Error => "error",
            Self::Silent => "silent",
            Self::DoneUnseen => "done, unseen",
            Self::Working => "working",
            Self::Idle => "idle",
            Self::Cached => "cached",
        }
    }
}

/// One step of a group-by path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// The machine the item runs on.
    Host,
    /// The project, which is the repo: one project across every host that has a clone.
    Project,
    /// The checkout.
    Worktree,
    /// The work items that track it (or track something that contains it).
    WorkItem,
    /// The multiplexer session.
    Session,
    /// The coding agent.
    Agent,
    /// Its [`Attention`]. Only as a header.
    Status,
    /// Your own groups from `groups:`. Only as a header.
    Group,
    /// What spawned it ([`crate::spawn`]): the root of its spawn chain (a session,
    /// or for an agent an agent), which heads the whole chain with its own row
    /// first. Only as a header. As the last header, the rows under it are the tree
    /// in order, each with its [`Row::depth`]. A parent that has ended still heads
    /// what it spawned, marked gone; a root that spawned nothing, and anything with
    /// no recorded parent, is under "top level".
    Parent,
}

impl Level {
    /// The name config files use, for example `work_item`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Project => "project",
            Self::Worktree => "worktree",
            Self::WorkItem => "work_item",
            Self::Session => "session",
            Self::Agent => "agent",
            Self::Status => "status",
            Self::Group => "group",
            Self::Parent => "parent",
        }
    }

    /// The kind of item a level lists as rows; `None` for the header-only levels.
    pub const fn row_kind(self) -> Option<EntityKind> {
        match self {
            Self::Host => Some(EntityKind::Host),
            Self::Project => Some(EntityKind::Project),
            Self::Worktree => Some(EntityKind::Worktree),
            Self::WorkItem => Some(EntityKind::WorkItem),
            Self::Session => Some(EntityKind::Session),
            Self::Agent => Some(EntityKind::Agent),
            Self::Status | Self::Group | Self::Parent => None,
        }
    }

    /// The label of the section that holds rows with no header at this level.
    pub const fn none_label(self) -> &'static str {
        match self {
            Self::Host => "no host",
            Self::Project => "no project",
            Self::Worktree => "no worktree",
            Self::WorkItem => "no work item",
            Self::Session => "no session",
            Self::Agent => "no agent",
            Self::Status => "no status",
            Self::Group => "ungrouped",
            Self::Parent => "top level",
        }
    }
}

/// How a surface lays a lens out (epic: cards, list or dashboard). The engine only
/// carries it; the surface decides what it looks like.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    /// A card for each row.
    Cards,
    /// One line for each row.
    #[default]
    List,
    /// Tiles and counts.
    Dashboard,
}

/// Which rows a lens keeps. Every field that is set must match; a list matches when
/// any of its entries does. The default keeps everything.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Filter {
    /// Keep rows on these hosts.
    pub hosts: Vec<String>,
    /// Keep rows of these projects: a name, an id or a git remote, on the row or on
    /// anything that contains it.
    pub projects: Vec<String>,
    /// Keep rows at these attention levels.
    pub attention: Vec<Attention>,
    /// Keep rows of this profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<Profile>,
}

/// A lens: a group-by path, a filter and a layout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Lens {
    /// Its name, which `tde nav --lens` and `:lens` take.
    pub name: String,
    /// The key that picks it in a lens picker: one character, or a digit written
    /// without quotes (`key: 1`, which YAML reads as an integer).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "key_from_char_or_digit"
    )]
    #[schemars(schema_with = "key_schema")]
    pub key: Option<char>,
    /// The group-by path: headers first, then the kind of row.
    pub group_by: Vec<Level>,
    /// Which rows to keep.
    #[serde(default)]
    pub filter: Filter,
    /// How a surface draws it.
    #[serde(default)]
    pub layout: Layout,
}

/// A key as written: a character, or an integer YAML read from an unquoted digit.
#[derive(Deserialize)]
#[serde(untagged)]
enum RawKey {
    Int(i64),
    Text(String),
}

fn key_from_char_or_digit<'de, D>(d: D) -> Result<Option<char>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error;
    match Option::<RawKey>::deserialize(d)? {
        None => Ok(None),
        Some(RawKey::Int(n)) => u8::try_from(n)
            .ok()
            .filter(|n| *n <= 9)
            .map(|n| char::from(b'0' + n))
            .map(Some)
            .ok_or_else(|| D::Error::custom(format!("key {n} is not a single digit 0-9"))),
        Some(RawKey::Text(t)) => {
            let mut chars = t.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Ok(Some(c)),
                _ => Err(D::Error::custom(format!(
                    "key {t:?} is not a single character"
                ))),
            }
        }
    }
}

fn key_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "anyOf": [
            {"type": "null"},
            {"type": "string", "minLength": 1, "maxLength": 1},
            {"type": "integer", "minimum": 0, "maximum": 9}
        ]
    })
}

/// A group you define (`groups:`), shown as a header by the `group` level. An item is
/// in the group when **any** of the criteria match it or anything that contains it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GroupDef {
    /// The header's name.
    pub name: String,
    /// Directories. Matches a checkout or pane working directory at or below one. A
    /// checkout that matches takes in every other checkout of its repo on that host,
    /// so linked worktrees elsewhere sit with the repo.
    #[serde(default)]
    pub path: Vec<String>,
    /// Repos, as a git remote in any spelling, a project name or a project id.
    #[serde(default)]
    pub repo: Vec<String>,
    /// Tags, which come from [`Inputs::tags`]. The nav and the dashboard give an
    /// agent and its session the tags History set (`t`) on the conversation that
    /// agent runs, so a resumed conversation lands in its group again.
    #[serde(default)]
    pub tag: Vec<String>,
    /// Sort this group before all unpinned ones.
    #[serde(default)]
    pub pin: bool,
    /// Sort position among pinned, or among unpinned, groups; lower is first. Groups
    /// with no order follow those with one, in config order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<i32>,
}

/// A lens or group that cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LensError {
    /// An entry has no name.
    #[error("{section}: an entry has an empty name")]
    EmptyName {
        /// `lenses` or `groups`.
        section: &'static str,
    },
    /// Two entries of one list share a name.
    #[error("{section}: the name {name:?} is used twice")]
    Duplicate {
        /// `lenses` or `groups`.
        section: &'static str,
        /// The repeated name.
        name: String,
    },
    /// A lens lists no levels.
    #[error("lenses[{lens}]: group_by is empty")]
    EmptyPath {
        /// The lens.
        lens: String,
    },
    /// A lens ends in a level that cannot be a row.
    #[error("lenses[{lens}]: the last level of group_by must name the rows, not {level:?}")]
    NotRows {
        /// The lens.
        lens: String,
        /// The level.
        level: &'static str,
    },
    /// A level appears twice in one path.
    #[error("lenses[{lens}]: group_by lists {level:?} twice")]
    RepeatedLevel {
        /// The lens.
        lens: String,
        /// The level.
        level: &'static str,
    },
    /// Two lenses share a picker key.
    #[error("lenses: the key {key:?} picks both {first:?} and {second:?}")]
    DuplicateKey {
        /// The key.
        key: char,
        /// The first lens.
        first: String,
        /// The second lens.
        second: String,
    },
    /// A group matches nothing because it has no criteria.
    #[error("groups[{group}]: set at least one of path, repo or tag")]
    EmptyGroup {
        /// The group.
        group: String,
    },
}

impl LensError {
    /// The config entry at fault, as it is keyed in the origins (`lenses[name]`),
    /// so the error can name the file that set it.
    pub fn entry(&self) -> String {
        match self {
            Self::EmptyName { section } => format!("{section}[]"),
            Self::Duplicate { section, name } => format!("{section}[{name}]"),
            Self::EmptyPath { lens }
            | Self::NotRows { lens, .. }
            | Self::RepeatedLevel { lens, .. } => format!("lenses[{lens}]"),
            Self::DuplicateKey { second, .. } => format!("lenses[{second}]"),
            Self::EmptyGroup { group } => format!("groups[{group}]"),
        }
    }
}

impl Lens {
    fn new(name: &str, key: char, group_by: &[Level]) -> Self {
        Self {
            name: name.to_owned(),
            key: Some(key),
            group_by: group_by.to_vec(),
            filter: Filter::default(),
            layout: Layout::List,
        }
    }

    /// The seven lenses tde ships, in picker order. `lineage` (parent session over
    /// the sessions it spawned) has no picker key, so a config lens on `6` still
    /// loads. `work-item` (one card per work item, no headers) is what `tde dash`
    /// shows. It is last and has no picker key either.
    pub fn builtins() -> Vec<Self> {
        use Level as L;
        vec![
            Self::new("host-project", '1', &[L::Host, L::Project]),
            Self::new("status-agent", '2', &[L::Status, L::Agent]),
            Self::new("work-item-session", '3', &[L::WorkItem, L::Session]),
            Self::new("repo-worktree", '4', &[L::Project, L::Worktree]),
            Self::new("group-session", '5', &[L::Group, L::Session]),
            Self {
                key: None,
                ..Self::new("lineage", ' ', &[L::Parent, L::Session])
            },
            Self {
                name: "work-item".to_owned(),
                key: None,
                group_by: vec![L::WorkItem],
                filter: Filter::default(),
                layout: Layout::Cards,
            },
        ]
    }

    /// Whether this lens can be applied.
    pub fn validate(&self) -> Result<(), LensError> {
        let lens = self.name.clone();
        if self.name.trim().is_empty() {
            return Err(LensError::EmptyName { section: "lenses" });
        }
        let Some((last, _)) = self.group_by.split_last() else {
            return Err(LensError::EmptyPath { lens });
        };
        if last.row_kind().is_none() {
            return Err(LensError::NotRows {
                lens,
                level: last.name(),
            });
        }
        for (i, level) in self.group_by.iter().enumerate() {
            if self.group_by[..i].contains(level) {
                return Err(LensError::RepeatedLevel {
                    lens,
                    level: level.name(),
                });
            }
        }
        Ok(())
    }
}

impl GroupDef {
    /// Whether this group can match anything.
    pub fn validate(&self) -> Result<(), LensError> {
        if self.name.trim().is_empty() {
            return Err(LensError::EmptyName { section: "groups" });
        }
        if self.path.is_empty() && self.repo.is_empty() && self.tag.is_empty() {
            return Err(LensError::EmptyGroup {
                group: self.name.clone(),
            });
        }
        Ok(())
    }

    /// This group with a leading `~` in each `path` read as the home directory, as
    /// every other path in the config is. Matching compares paths as text, so
    /// `~/work` would otherwise match nothing.
    fn with_home(&self, home: Option<&str>) -> Self {
        Self {
            path: self.path.iter().map(|p| expand_home(p, home)).collect(),
            ..self.clone()
        }
    }
}

/// `~` and `~/rest` with `home` in place of the `~`; anything else (and everything,
/// when there is no home) as it is. `~user` is left alone.
fn expand_home(raw: &str, home: Option<&str>) -> String {
    match (raw.strip_prefix('~'), home) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => {
            format!("{}{rest}", home.trim_end_matches('/'))
        }
        _ => raw.to_owned(),
    }
}

/// The lens the nav opens on with no `--lens`: one header per project, its
/// worktrees under it.
pub const NAV_DEFAULT_LENS: &str = "repo-worktree";

/// The checked set of lenses and groups: the built-ins, then the config's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lenses {
    lenses: Vec<Lens>,
    groups: Vec<GroupDef>,
}

impl Default for Lenses {
    fn default() -> Self {
        Self {
            lenses: Lens::builtins(),
            groups: Vec::new(),
        }
    }
}

impl Lenses {
    /// Check the config's lists and merge them over the built-ins: an entry with a
    /// built-in's name replaces it, any other is added after them.
    pub fn resolve(lenses: &[Lens], groups: &[GroupDef]) -> Result<Self, LensError> {
        check_unique("lenses", lenses.iter().map(|l| l.name.as_str()))?;
        check_unique("groups", groups.iter().map(|g| g.name.as_str()))?;
        lenses.iter().try_for_each(Lens::validate)?;
        groups.iter().try_for_each(GroupDef::validate)?;
        let mut all = Lens::builtins();
        for lens in lenses {
            match all.iter_mut().find(|l| l.name == lens.name) {
                Some(slot) => *slot = lens.clone(),
                None => all.push(lens.clone()),
            }
        }
        let mut keys: BTreeMap<char, &str> = BTreeMap::new();
        for lens in &all {
            if let Some(key) = lens.key
                && let Some(first) = keys.insert(key, &lens.name)
            {
                // Name the entry the user wrote as `second`, which is what the error
                // points the file at: a built-in has no file.
                let is_user = |name: &str| lenses.iter().any(|l| l.name == name);
                let (first, second) = if is_user(first) && !is_user(&lens.name) {
                    (lens.name.clone(), first.to_owned())
                } else {
                    (first.to_owned(), lens.name.clone())
                };
                return Err(LensError::DuplicateKey { key, first, second });
            }
        }
        let home = dirs::home_dir();
        let home = home.as_deref().and_then(std::path::Path::to_str);
        Ok(Self {
            lenses: all,
            groups: groups.iter().map(|g| g.with_home(home)).collect(),
        })
    }

    /// Every lens, in picker order.
    pub fn all(&self) -> &[Lens] {
        &self.lenses
    }

    /// The default lens: [`NAV_DEFAULT_LENS`], project headers over worktrees, as
    /// config defines it (it may replace the built-in); the first lens if a set
    /// has none of that name.
    pub fn default_lens(&self) -> &Lens {
        // `resolve` and `default` always start from the built-ins.
        self.get(NAV_DEFAULT_LENS).unwrap_or(&self.lenses[0])
    }

    /// The lens with this name.
    pub fn get(&self, name: &str) -> Option<&Lens> {
        self.lenses.iter().find(|l| l.name == name)
    }

    /// The lens a picker key chooses.
    pub fn by_key(&self, key: char) -> Option<&Lens> {
        self.lenses.iter().find(|l| l.key == Some(key))
    }

    /// The groups the `group` level shows.
    pub fn groups(&self) -> &[GroupDef] {
        &self.groups
    }

    /// Apply the lens called `name`.
    pub fn apply(&self, name: &str, graph: &Graph, inputs: &Inputs) -> Option<View> {
        self.get(name)
            .map(|lens| lens.apply(graph, &self.groups, inputs))
    }
}

fn check_unique<'a>(
    section: &'static str,
    names: impl Iterator<Item = &'a str>,
) -> Result<(), LensError> {
    let mut seen = BTreeSet::new();
    for name in names {
        if !name.trim().is_empty() && !seen.insert(name) {
            return Err(LensError::Duplicate {
                section,
                name: name.to_owned(),
            });
        }
    }
    Ok(())
}

/// What the engine needs that the graph does not hold.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Inputs {
    /// Attention that replaces what an item's state implies: the status machine's
    /// silent and done-unseen verdicts.
    pub attention: BTreeMap<ItemId, Attention>,
    /// The tags on items, for `groups:` entries that match by tag.
    pub tags: BTreeMap<ItemId, BTreeSet<String>>,
    /// What spawned each item, for the `parent` level ([`crate::spawn::resolve`]).
    pub spawned_by: BTreeMap<ItemId, SpawnedBy>,
}

/// What a header is, and how it sorts and compares.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum SectionKey {
    /// An item: a project, worktree, session, agent or work item.
    Item(ItemId),
    /// A host.
    Host(HostId),
    /// An attention level.
    Status(Attention),
    /// A group from `groups:`, by name.
    Group(String),
    /// A parent that has ended, as its row named it.
    Gone(String),
    /// Rows with no header at this level.
    Ungrouped,
}

/// One row: an item, with what the lens computed about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The item.
    pub id: ItemId,
    /// Its name.
    pub name: String,
    /// Its kind.
    pub kind: EntityKind,
    /// The host this row is on. A project spans hosts, so under a host header this is
    /// that header's host.
    pub host: HostId,
    /// The most urgent attention of the item and everything under it.
    pub attention: Attention,
    /// The latest activity of the item and everything under it.
    pub changed_at: Option<i64>,
    /// How far down its spawn chain it is, when the lens's last header is
    /// `parent`: 0 for the chain's root (or the first live item under a parent that
    /// has ended), 1 for what it spawned, and so on. 0 under any other lens.
    pub depth: usize,
}

/// A header and what is under it: rows, or the next level's sections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// What the header is.
    pub key: SectionKey,
    /// What it says.
    pub label: String,
    /// The most urgent attention of anything under it.
    pub attention: Attention,
    /// The next level's headers; empty at the last header level.
    pub sections: Vec<Section>,
    /// Its rows; empty above the last header level.
    pub rows: Vec<Row>,
}

impl Section {
    /// The rows under this header at any depth. A row under two headers of a lower
    /// level counts once for each.
    pub fn row_count(&self) -> usize {
        self.rows.len() + self.sections.iter().map(Self::row_count).sum::<usize>()
    }
}

/// A lens applied: ordered sections of ordered rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    /// The lens.
    pub lens: String,
    /// How to draw it.
    pub layout: Layout,
    /// The top-level headers. Empty when the lens has no header levels.
    pub sections: Vec<Section>,
    /// The rows, when the lens has no header levels.
    pub rows: Vec<Row>,
}

impl View {
    /// The number of rows at any depth.
    pub fn row_count(&self) -> usize {
        self.rows.len() + self.sections.iter().map(Section::row_count).sum::<usize>()
    }

    /// Whether the lens found nothing.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.sections.is_empty()
    }
}

impl Lens {
    /// Apply the lens to a graph. `groups` is what the `group` level draws on. The
    /// graph should already be narrowed to the views profiles
    /// ([`Graph::view`]); the engine adds only [`Filter::profile`].
    pub fn apply(&self, graph: &Graph, groups: &[GroupDef], inputs: &Inputs) -> View {
        let mut view = View {
            lens: self.name.clone(),
            layout: self.layout,
            sections: Vec::new(),
            rows: Vec::new(),
        };
        let Some((leaf_level, headers)) = self.group_by.split_last() else {
            return view;
        };
        let Some(kind) = leaf_level.row_kind() else {
            return view;
        };
        let ix = Index::new(graph, inputs);
        let tree = headers.last() == Some(&Level::Parent);
        let mut members: Vec<(Vec<SectionKey>, Row)> = Vec::new();
        for leaf in graph.items().filter(|i| i.kind() == kind) {
            for path in ix.paths(headers, leaf, groups) {
                let host = path.iter().find_map(|k| match k {
                    SectionKey::Host(h) => Some(h),
                    _ => None,
                });
                let (attention, changed_at) = ix.rollup(leaf, host);
                if !self.filter.admits(&ix, leaf, host, attention) {
                    continue;
                }
                let row = Row {
                    id: leaf.id.clone(),
                    name: leaf.name.clone(),
                    kind,
                    host: host.cloned().unwrap_or_else(|| leaf.host.clone()),
                    attention,
                    changed_at,
                    depth: if tree { ix.lineage(leaf).0.len() } else { 0 },
                };
                members.push((path, row));
            }
        }
        let (sections, rows) = nest(&ix, headers, groups, members, 0);
        view.sections = sections;
        view.rows = rows;
        view
    }
}

impl Filter {
    fn admits(&self, ix: &Index<'_>, leaf: &Item, host: Option<&HostId>, att: Attention) -> bool {
        if self.profile.is_some_and(|p| p != leaf.profile) {
            return false;
        }
        if !self.attention.is_empty() && !self.attention.contains(&att) {
            return false;
        }
        if !self.hosts.is_empty() {
            let on = |h: &HostId| self.hosts.iter().any(|n| n == h.as_str());
            let hit = host.map_or_else(|| ix.hosts_of(leaf).iter().any(on), on);
            if !hit {
                return false;
            }
        }
        if !self.projects.is_empty() {
            let mut chain = ix.ancestors(leaf);
            chain.push(leaf);
            if !chain
                .iter()
                .any(|i| i.kind() == EntityKind::Project && project_matches(i, &self.projects))
            {
                return false;
            }
        }
        true
    }
}

/// Group `members` by the key at `depth`, recursing until the headers run out.
fn nest(
    ix: &Index<'_>,
    headers: &[Level],
    groups: &[GroupDef],
    members: Vec<(Vec<SectionKey>, Row)>,
    depth: usize,
) -> (Vec<Section>, Vec<Row>) {
    if depth == headers.len() {
        let mut rows: Vec<Row> = members.into_iter().map(|(_, r)| r).collect();
        // Under a parent header the rows are its spawn tree, read top down: each
        // item before what it spawned, siblings by name.
        if headers.last() == Some(&Level::Parent) {
            rows.sort_by_cached_key(|r| ix.tree_key(r));
            return (Vec::new(), rows);
        }
        rows.sort_by(|a, b| {
            (a.attention, Reverse(a.changed_at), &a.name, &a.id).cmp(&(
                b.attention,
                Reverse(b.changed_at),
                &b.name,
                &b.id,
            ))
        });
        return (Vec::new(), rows);
    }
    let mut by_key: BTreeMap<SectionKey, Vec<(Vec<SectionKey>, Row)>> = BTreeMap::new();
    for member in members {
        by_key
            .entry(member.0[depth].clone())
            .or_default()
            .push(member);
    }
    let mut sections: Vec<Section> = by_key
        .into_iter()
        .map(|(key, members)| {
            let (sections, rows) = nest(ix, headers, groups, members, depth + 1);
            let attention = rows
                .iter()
                .map(|r| r.attention)
                .chain(sections.iter().map(|s| s.attention))
                .min()
                .unwrap_or(Attention::Cached);
            Section {
                label: ix.label(&key, headers[depth]),
                key,
                attention,
                sections,
                rows,
            }
        })
        .collect();
    sections.sort_by_cached_key(|s| ix.section_order(&s.key, &s.label, groups));
    (sections, Vec::new())
}

/// Whether `item` (a project) is one of `patterns`: its name, its id, or its remote
/// in any spelling.
fn project_matches(item: &Item, patterns: &[String]) -> bool {
    let remote = match &item.detail {
        Detail::Project { remote } => remote.as_deref().and_then(remote_key),
        _ => None,
    };
    patterns.iter().any(|p| {
        p == &item.name
            || p == item.id.as_str()
            || remote
                .as_deref()
                .is_some_and(|r| remote_key(p).is_some_and(|k| k == r))
    })
}

/// Whether `path` is `prefix` or below it, on a path-segment boundary.
fn path_under(path: &str, prefix: &str) -> bool {
    let prefix = prefix.trim_end_matches('/');
    path == prefix
        || path
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// The graph's edges indexed the ways the engine walks them.
struct Index<'a> {
    graph: &'a Graph,
    inputs: &'a Inputs,
    /// Contained items and the agent a pane runs.
    down: BTreeMap<&'a ItemId, Vec<&'a ItemId>>,
    /// Containers, and the pane that runs an agent.
    up: BTreeMap<&'a ItemId, Vec<&'a ItemId>>,
    /// The work items that track an item.
    tracked_by: BTreeMap<&'a ItemId, Vec<&'a ItemId>>,
    /// The live items something was spawned from, with the kind of what they
    /// spawned: a session that only an agent was placed under spawned no session.
    spawned_from: BTreeSet<(&'a ItemId, EntityKind)>,
}

impl<'a> Index<'a> {
    fn new(graph: &'a Graph, inputs: &'a Inputs) -> Self {
        use crate::model::LinkKind;
        let mut down: BTreeMap<&ItemId, Vec<&ItemId>> = BTreeMap::new();
        let mut up: BTreeMap<&ItemId, Vec<&ItemId>> = BTreeMap::new();
        let mut tracked_by: BTreeMap<&ItemId, Vec<&ItemId>> = BTreeMap::new();
        for item in graph.items() {
            for parent in &item.parents {
                down.entry(parent).or_default().push(&item.id);
                up.entry(&item.id).or_default().push(parent);
            }
            for link in &item.links {
                match link.kind {
                    LinkKind::Runs => {
                        down.entry(&item.id).or_default().push(&link.to);
                        up.entry(&link.to).or_default().push(&item.id);
                    }
                    LinkKind::Tracks => tracked_by.entry(&link.to).or_default().push(&item.id),
                    LinkKind::Bookmarked => {}
                }
            }
        }
        let spawned_from = inputs
            .spawned_by
            .iter()
            .filter_map(|(child, s)| match &s.parent {
                Parent::Item(id) if graph.get(id).is_some() => Some((id, graph.get(child)?.kind())),
                _ => None,
            })
            .collect();
        Self {
            graph,
            inputs,
            down,
            up,
            tracked_by,
            spawned_from,
        }
    }

    /// The live items `item` descends from by spawn, its chain's root first, and
    /// the label of the parent that ended above them, if the chain stops at one.
    fn lineage(&self, item: &Item) -> (Vec<&'a Item>, Option<String>) {
        let mut chain: Vec<&'a Item> = Vec::new();
        let mut seen: BTreeSet<&ItemId> = BTreeSet::from([&item.id]);
        let mut at = &item.id;
        let mut gone = None;
        while let Some(by) = self.inputs.spawned_by.get(at) {
            match &by.parent {
                Parent::Item(id) => match self.graph.get(id) {
                    // A loop in the rows: stop where it closes.
                    Some(p) if seen.insert(&p.id) => {
                        chain.push(p);
                        at = &p.id;
                    }
                    Some(_) => break,
                    None => {
                        gone = Some(id.to_string());
                        break;
                    }
                },
                Parent::Gone(label) => {
                    gone = Some(label.clone());
                    break;
                }
            }
        }
        chain.reverse();
        (chain, gone)
    }

    /// Where a row sorts in its spawn tree: the names (then ids) down its chain.
    fn tree_key(&self, row: &Row) -> Vec<(String, ItemId)> {
        let chain = self
            .graph
            .get(&row.id)
            .map(|i| self.lineage(i).0)
            .unwrap_or_default();
        chain
            .into_iter()
            .map(|i| (i.name.to_lowercase(), i.id.clone()))
            .chain(std::iter::once((row.name.to_lowercase(), row.id.clone())))
            .collect()
    }

    fn walk(&self, start: &Item, edges: &BTreeMap<&'a ItemId, Vec<&'a ItemId>>) -> Vec<&'a Item> {
        let mut seen: BTreeSet<&ItemId> = BTreeSet::from([&start.id]);
        let mut stack = vec![&start.id];
        let mut out = Vec::new();
        while let Some(id) = stack.pop() {
            for next in edges.get(id).into_iter().flatten() {
                if seen.insert(next)
                    && let Some(item) = self.graph.get(next)
                {
                    out.push(item);
                    stack.push(&item.id);
                }
            }
        }
        out
    }

    /// Everything that contains `item`, and the panes that run it.
    fn ancestors(&self, item: &Item) -> Vec<&'a Item> {
        self.walk(item, &self.up)
    }

    fn descendants(&self, item: &Item) -> Vec<&'a Item> {
        self.walk(item, &self.down)
    }

    /// The nearest ancestors of `kind`: the walk stops at each match.
    fn nearest(&self, item: &Item, kind: EntityKind) -> Vec<&'a Item> {
        let mut seen: BTreeSet<&ItemId> = BTreeSet::from([&item.id]);
        let mut stack = vec![&item.id];
        let mut out = Vec::new();
        while let Some(id) = stack.pop() {
            for next in self.up.get(id).into_iter().flatten() {
                if seen.insert(next)
                    && let Some(found) = self.graph.get(next)
                {
                    if found.kind() == kind {
                        out.push(found);
                    } else {
                        stack.push(&found.id);
                    }
                }
            }
        }
        out
    }

    /// The hosts an item is on. A project is on every host that has a clone.
    fn hosts_of(&self, item: &Item) -> Vec<HostId> {
        if item.kind() == EntityKind::Project {
            let hosts: BTreeSet<HostId> = self
                .graph
                .clones(&item.id)
                .into_iter()
                .map(|w| w.host.clone())
                .collect();
            if !hosts.is_empty() {
                return hosts.into_iter().collect();
            }
        }
        vec![item.host.clone()]
    }

    fn own_attention(&self, item: &Item) -> Option<Attention> {
        self.inputs
            .attention
            .get(&item.id)
            .copied()
            .or_else(|| item.state.map(Attention::from_state))
    }

    /// The most urgent attention and the latest activity of an item and everything
    /// under it. With `host`, only the parts on that host count: a project's row under
    /// a host header says what happens on that host.
    fn rollup(&self, item: &Item, host: Option<&HostId>) -> (Attention, Option<i64>) {
        let mut attention = Attention::Cached;
        let mut changed = None;
        let own = host.is_none() || item.kind() != EntityKind::Project;
        let parts = std::iter::once(item).chain(self.descendants(item));
        for part in parts {
            // A work item under a project tracks work; its state is not what is
            // happening in the project, so only a work item row reports its own.
            let counts = if std::ptr::eq(part, item) {
                own
            } else {
                part.kind() != EntityKind::WorkItem && host.is_none_or(|h| &part.host == h)
            };
            if !counts {
                continue;
            }
            if let Some(a) = self.own_attention(part) {
                attention = attention.min(a);
            }
            changed = changed.max(part.changed_at);
        }
        (attention, changed)
    }

    /// Every header path a row sits under, one key per level. A level with no key
    /// gives [`SectionKey::Ungrouped`]; a level with several multiplies the paths.
    fn paths(&self, headers: &[Level], leaf: &Item, groups: &[GroupDef]) -> Vec<Vec<SectionKey>> {
        let mut paths: Vec<Vec<SectionKey>> = vec![Vec::new()];
        for level in headers {
            let mut next = Vec::new();
            for path in paths {
                let host = path.iter().find_map(|k| match k {
                    SectionKey::Host(h) => Some(h),
                    _ => None,
                });
                let mut keys = self.keys(*level, leaf, host, groups);
                if keys.is_empty() {
                    keys.push(SectionKey::Ungrouped);
                }
                for key in keys {
                    let mut p = path.clone();
                    p.push(key);
                    next.push(p);
                }
            }
            paths = next;
        }
        paths
    }

    fn keys(
        &self,
        level: Level,
        leaf: &Item,
        host: Option<&HostId>,
        groups: &[GroupDef],
    ) -> Vec<SectionKey> {
        match level {
            Level::Host => self
                .hosts_of(leaf)
                .into_iter()
                .map(SectionKey::Host)
                .collect(),
            Level::Status => vec![SectionKey::Status(self.rollup(leaf, host).0)],
            // The root of its spawn chain heads the whole tree, the root's own row
            // first under it; a root that spawned nothing is at the top level.
            Level::Parent => match self.lineage(leaf) {
                (_, Some(label)) => vec![SectionKey::Gone(label)],
                (chain, None) => match chain.first() {
                    Some(root) => vec![SectionKey::Item(root.id.clone())],
                    None if self.spawned_from.contains(&(&leaf.id, leaf.kind())) => {
                        vec![SectionKey::Item(leaf.id.clone())]
                    }
                    None => Vec::new(),
                },
            },
            Level::Group => groups
                .iter()
                .filter(|g| self.in_group(leaf, g))
                .map(|g| SectionKey::Group(g.name.clone()))
                .collect(),
            Level::WorkItem => {
                let mut ids = BTreeSet::new();
                let chain = std::iter::once(leaf).chain(self.ancestors(leaf));
                for item in chain {
                    for w in self.tracked_by.get(&item.id).into_iter().flatten() {
                        ids.insert((*w).clone());
                    }
                }
                ids.into_iter().map(SectionKey::Item).collect()
            }
            Level::Project | Level::Worktree | Level::Session | Level::Agent => level
                .row_kind()
                .map(|kind| {
                    self.nearest(leaf, kind)
                        .into_iter()
                        .map(|i| i.id.clone())
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .map(SectionKey::Item)
                        .collect()
                })
                .unwrap_or_default(),
        }
    }

    /// Whether the item, or anything containing it, matches one of the group's
    /// criteria.
    fn in_group(&self, leaf: &Item, group: &GroupDef) -> bool {
        let mut chain = self.ancestors(leaf);
        chain.push(leaf);
        let tagged = |i: &Item| {
            self.inputs
                .tags
                .get(&i.id)
                .is_some_and(|t| group.tag.iter().any(|g| t.contains(g)))
        };
        if chain.iter().any(|i| tagged(i)) {
            return true;
        }
        if !group.repo.is_empty()
            && chain
                .iter()
                .any(|i| i.kind() == EntityKind::Project && project_matches(i, &group.repo))
        {
            return true;
        }
        if group.path.is_empty() {
            return false;
        }
        // Where it is: its containers' paths, and the working directories under it.
        // A project spans hosts and so reaches every host's roots; a path names a
        // directory on one machine, so for anything else only that host counts.
        //
        // Every checkout of its project counts too. A linked worktree is a sibling of
        // the main checkout under the project, never below it, and usually lives in a
        // directory of its own; without this, a group naming where a repo is cloned
        // misses every worktree of it. The host rule still applies, so a checkout on
        // another machine decides nothing for this one.
        let checkouts: Vec<&Item> = chain
            .iter()
            .filter(|i| i.kind() == EntityKind::Project)
            .flat_map(|p| self.graph.clones(&p.id))
            .collect();
        let mut places = chain;
        places.extend(checkouts);
        places.extend(self.descendants(leaf));
        let spans_hosts = leaf.kind() == EntityKind::Project;
        places
            .iter()
            .filter(|i| spans_hosts || i.host == leaf.host)
            .filter_map(|i| item_path(i))
            .any(|p| group.path.iter().any(|prefix| path_under(p, prefix)))
    }

    fn label(&self, key: &SectionKey, level: Level) -> String {
        match key {
            SectionKey::Item(id) => self
                .graph
                .get(id)
                .map_or_else(|| id.to_string(), |i| i.name.clone()),
            SectionKey::Host(h) => h.to_string(),
            SectionKey::Status(a) => a.label().to_owned(),
            SectionKey::Group(name) => name.clone(),
            SectionKey::Gone(label) => format!("{label} (gone)"),
            SectionKey::Ungrouped => level.none_label().to_owned(),
        }
    }

    /// Where a header sorts among its siblings. Ungrouped is always last; a status by
    /// urgency; groups pinned first, then by `order`, then config position; the local
    /// host first; anything else by name.
    fn section_order(
        &self,
        key: &SectionKey,
        label: &str,
        groups: &[GroupDef],
    ) -> (u8, i64, i64, String) {
        let name = label.to_lowercase();
        match key {
            SectionKey::Ungrouped => (9, 0, 0, name),
            SectionKey::Gone(_) => (1, 0, 0, name),
            SectionKey::Status(a) => (0, *a as i64, 0, name),
            SectionKey::Group(n) => {
                let pos = groups.iter().position(|g| &g.name == n);
                let def = pos.and_then(|p| groups.get(p));
                let pinned = def.is_some_and(|g| g.pin);
                let order = def.and_then(|g| g.order).map_or(i64::MAX, i64::from);
                let pos = i64::try_from(pos.unwrap_or(usize::MAX)).unwrap_or(i64::MAX);
                (u8::from(!pinned), order, pos, name)
            }
            SectionKey::Host(h) => {
                let local = self
                    .graph
                    .get(&ItemId::host(h))
                    .is_some_and(|i| matches!(i.detail, Detail::Host { local: true, .. }));
                (u8::from(!local), 0, 0, name)
            }
            SectionKey::Item(_) => (0, 0, 0, name),
        }
    }
}

/// The directory an item sits in, when it has one.
fn item_path(item: &Item) -> Option<&str> {
    match &item.detail {
        Detail::Root { path } | Detail::Worktree { path, .. } => Some(path),
        Detail::Pane { cwd, .. } => cwd.as_deref(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn silent_ranks_just_below_working_and_is_not_attention() {
        let all = Attention::ALL;
        let at = |a: Attention| all.iter().position(|x| *x == a).expect("listed");
        assert_eq!(at(Attention::Silent), at(Attention::Working) + 1);
        assert_eq!(at(Attention::Idle), at(Attention::Silent) + 1);
        assert!(Attention::Working < Attention::Silent && Attention::Silent < Attention::Idle);
        assert!(!Attention::Silent.needs_you());
        assert!(!Attention::Silent.wants_a_look());
        assert!(Attention::DoneUnseen.wants_a_look());
        assert_eq!(Attention::from_state(State::Silent), Attention::Silent);
        assert_eq!(Attention::Silent.label(), "silent");
    }

    #[test]
    fn silent_attention_is_written_silent_and_the_old_stalled_is_still_read() {
        assert_eq!(
            serde_json::to_string(&Attention::Silent).expect("ser"),
            "\"silent\""
        );
        for text in ["\"silent\"", "\"stalled\""] {
            let a: Attention = serde_json::from_str(text).expect(text);
            assert_eq!(a, Attention::Silent);
        }
    }

    use super::*;

    #[test]
    fn attention_order_is_the_documented_one() {
        let mut shuffled = [
            Attention::Cached,
            Attention::Working,
            Attention::NeedsYou,
            Attention::Idle,
            Attention::DoneUnseen,
            Attention::Silent,
            Attention::Error,
        ];
        shuffled.sort();
        assert_eq!(shuffled, Attention::ALL);
    }

    #[test]
    fn every_state_has_an_attention() {
        let got: Vec<_> = State::ALL
            .iter()
            .map(|s| Attention::from_state(*s))
            .collect();
        for a in [
            Attention::NeedsYou,
            Attention::Error,
            Attention::Silent,
            Attention::DoneUnseen,
            Attention::Working,
            Attention::Idle,
            Attention::Cached,
        ] {
            assert!(got.contains(&a), "{a:?}");
        }
    }

    #[test]
    fn a_tilde_in_a_group_path_is_the_home_directory() {
        let home = Some("/home/user");
        assert_eq!(expand_home("~/work/", home), "/home/user/work/");
        assert_eq!(expand_home("~", home), "/home/user");
        assert_eq!(expand_home("~/x", Some("/home/user/")), "/home/user/x");
        assert_eq!(expand_home("~other/x", home), "~other/x");
        assert_eq!(expand_home("/srv/~/x", home), "/srv/~/x");
        assert_eq!(expand_home("~/x", None), "~/x");
        // Resolving expands every group's paths, and a pane below one then matches.
        let group = GroupDef {
            name: "Work".to_owned(),
            path: vec!["~/work/".to_owned(), "/srv/code".to_owned()],
            repo: Vec::new(),
            tag: Vec::new(),
            pin: false,
            order: None,
        };
        let set = Lenses::resolve(&[], &[group]).expect("resolve");
        let paths = &set.groups()[0].path;
        assert_eq!(paths[1], "/srv/code");
        if let Some(h) = dirs::home_dir()
            .as_deref()
            .and_then(std::path::Path::to_str)
        {
            let expanded = &paths[0];
            assert!(!expanded.starts_with('~'), "{expanded}");
            assert!(path_under(&format!("{h}/work/api"), expanded));
        }
    }

    #[test]
    fn paths_match_on_segment_boundaries() {
        assert!(path_under("/a/b", "/a/b"));
        assert!(path_under("/a/b/c", "/a/b/"));
        assert!(!path_under("/a/bc", "/a/b"));
    }

    #[test]
    fn builtins_are_valid_and_have_distinct_keys() {
        let set = Lenses::resolve(&[], &[]).expect("builtins");
        assert_eq!(set.all().len(), 7);
        assert_eq!(set.default_lens().name, "repo-worktree");
        let lineage = set.get("lineage").expect("lineage");
        assert_eq!(lineage.group_by, [Level::Parent, Level::Session]);
        assert_eq!(lineage.key, None);
        assert_eq!(set.get("work-item").map(|l| l.layout), Some(Layout::Cards));
        assert_eq!(set.get("work-item").and_then(|l| l.key), None);
        for (i, key) in ['1', '2', '3', '4', '5'].into_iter().enumerate() {
            assert_eq!(set.by_key(key), set.all().get(i));
        }
    }

    #[test]
    fn bad_lenses_and_groups_are_named() {
        let lens = |name: &str, g: &[Level]| Lens {
            name: name.into(),
            key: None,
            group_by: g.to_vec(),
            filter: Filter::default(),
            layout: Layout::List,
        };
        let r = |l: Vec<Lens>| Lenses::resolve(&l, &[]).expect_err("invalid").to_string();
        assert!(r(vec![lens("x", &[])]).contains("group_by is empty"));
        assert!(r(vec![lens("x", &[Level::Host, Level::Status])]).contains("last level"));
        assert!(r(vec![lens("x", &[Level::Host, Level::Host])]).contains("twice"));
        assert!(r(vec![lens("x", &[Level::Host]), lens("x", &[Level::Host])]).contains("twice"));
        assert!(r(vec![lens(" ", &[Level::Host])]).contains("empty name"));
        let mut a = lens("a", &[Level::Session]);
        a.key = Some('1');
        assert!(r(vec![a]).contains("picks both"));
        let g = GroupDef {
            name: "g".into(),
            path: vec![],
            repo: vec![],
            tag: vec![],
            pin: false,
            order: None,
        };
        let err = Lenses::resolve(&[], &[g]).expect_err("empty group");
        assert!(err.to_string().contains("set at least one"), "{err}");
    }

    #[test]
    fn a_key_clash_names_the_user_defined_lens() {
        let mine = |name: &str, key: char| Lens {
            key: Some(key),
            name: name.to_owned(),
            ..Lens::builtins().remove(0)
        };
        // Added after the built-ins: it is the second.
        let e = Lenses::resolve(&[mine("mine", '2')], &[]).expect_err("clash");
        assert_eq!(e.entry(), "lenses[mine]");
        // Replacing an early built-in with a late one's key: the built-in comes
        // second in order, but the entry named is still the user's.
        let e = Lenses::resolve(&[mine("host-project", '3')], &[]).expect_err("clash");
        assert_eq!(e.entry(), "lenses[host-project]");
    }

    #[test]
    fn the_key_schema_allows_null_a_string_or_a_digit() {
        let schema = crate::Config::schema();
        let any_of = schema["$defs"]["Lens"]["properties"]["key"]["anyOf"]
            .as_array()
            .expect("anyOf");
        let types: Vec<_> = any_of.iter().map(|a| a["type"].as_str()).collect();
        assert_eq!(types, [Some("null"), Some("string"), Some("integer")]);
    }

    #[test]
    fn a_config_lens_replaces_a_builtin_of_the_same_name() {
        let mut mine = Lens::builtins().remove(0);
        mine.group_by = vec![Level::Project];
        mine.key = None;
        let set = Lenses::resolve(&[mine.clone()], &[]).expect("ok");
        assert_eq!(set.all().len(), 7);
        assert_eq!(set.get("host-project"), Some(&mine));
        assert!(set.by_key('1').is_none());
    }
}
