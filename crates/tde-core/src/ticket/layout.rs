//! How a ticket's fields and sections are grouped (story tde-ticket-layout, decision 43a).
//!
//! A **group** is a card or a tab. A *tab* is one more tab in the context sidebar; a
//! *card* is a titled, bordered block inside a tab (the Ticket tab unless `tab` names
//! another). A field's `group` puts it in a group, and a group's `sections` put core
//! sections (relationships, links, comments, activity, acceptance criteria) in it.
//!
//! - A source may send `groups[]` in the ticket; `tickets.sources[].layout`
//!   ([`LayoutConfig`]) adds, renames, reorders or hides groups and moves fields
//!   between them. Config wins. Both are applied once, in `Ticket::from_source`.
//! - [`Ticket::layout`](super::Ticket::layout) resolves a ticket into the pages the
//!   sidebar draws. A field whose group does not exist is a warning, not an error:
//!   the field stays in the Ticket tab's default list.
//! - An empty group is not drawn and an empty tab is not shown.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Field, Ticket};

/// What a group is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum GroupKind {
    /// A titled, bordered block inside a tab.
    #[default]
    Card,
    /// A tab of the context sidebar.
    Tab,
}

/// A core section that a group can hold, by name.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Section {
    /// The parent, children, blockers, dependencies and related tickets.
    Relationships,
    /// The external links.
    Links,
    /// The comments.
    Comments,
    /// The activity.
    Activity,
    /// The acceptance criteria.
    Acceptance,
}

impl Section {
    /// The name in the format.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Relationships => "relationships",
            Self::Links => "links",
            Self::Comments => "comments",
            Self::Activity => "activity",
            Self::Acceptance => "acceptance",
        }
    }
}

/// The names the sidebar's own tabs have; a tab group may not take one.
pub const RESERVED_TABS: &[&str] = &["ticket", "checks", "plan", "links", "agents"];

/// A group: `{name, kind, label, position}` and what is in it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Group {
    /// Its key, unique in the ticket: what a field's `group` names.
    pub name: String,
    /// `card` (the default) or `tab`.
    #[serde(default)]
    pub kind: GroupKind,
    /// What the sidebar calls it. The name when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Groups show in ascending `position`; ties keep the order they were sent in.
    #[serde(default)]
    pub position: i64,
    /// For a card: the tab group it is in. The Ticket tab when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
    /// Core sections that show in this group instead of at the end of the Ticket tab.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sections: Vec<Section>,
    /// Not drawn, nor anything in it. A source may send it; the config's `layout`
    /// `hide` overrides it either way.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hide: bool,
}

impl Group {
    /// What the sidebar calls it.
    pub fn title(&self) -> &str {
        self.label.as_deref().unwrap_or(&self.name)
    }
}

/// `tickets.sources[].layout`: changes to a source's groups. Config wins.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct LayoutConfig {
    /// Groups to add, or to change by `name` when the source sends one: only the keys
    /// set here replace the source's.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<GroupChange>,
    /// Move fields: `{field name: group}`. `null` takes a field out of its group,
    /// into the Ticket tab's default list.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, Option<String>>,
}

impl LayoutConfig {
    /// Whether it changes nothing.
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty() && self.fields.is_empty()
    }
}

/// One group in `layout.groups`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GroupChange {
    /// The group to add or change.
    pub name: String,
    /// `card` or `tab`. A new group is a card unless this says tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<GroupKind>,
    /// Rename it: what the sidebar calls it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Reorder it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<i64>,
    /// For a card: the tab group it is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
    /// Core sections it holds, replacing the source's list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sections: Option<Vec<Section>>,
    /// `true` hides it and everything in it; `false` shows a group the source hid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hide: Option<bool>,
}

impl GroupChange {
    /// A change to the group `name` that changes nothing yet.
    pub fn named(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            kind: None,
            label: None,
            position: None,
            tab: None,
            sections: None,
            hide: None,
        }
    }

    /// Hide the group.
    #[must_use]
    pub const fn hidden(mut self) -> Self {
        self.hide = Some(true);
        self
    }
}

/// Why a layout is not valid.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LayoutError {
    /// A group with no name.
    #[error("a group has an empty `name`")]
    EmptyName,
    /// Two groups share a name.
    #[error("two groups are named `{0}`")]
    Duplicate(String),
    /// A tab named like one of the sidebar's own.
    #[error("tab group `{0}` is named like a built-in tab ({tabs})", tabs = RESERVED_TABS.join(", "))]
    Reserved(String),
}

/// `s` without control characters, for text a source controls that is printed.
pub fn printable(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}

/// Why group `g` cannot be in a layout, if it cannot.
fn bad_group(g: &Group) -> Option<LayoutError> {
    if g.name.trim().is_empty() {
        return Some(LayoutError::EmptyName);
    }
    reserved(g.name.as_str(), g.kind, g.label.as_deref())
}

/// A tab named, or labelled, like a built-in tab.
fn reserved(name: &str, kind: GroupKind, label: Option<&str>) -> Option<LayoutError> {
    if kind != GroupKind::Tab {
        return None;
    }
    [Some(name), label]
        .into_iter()
        .flatten()
        .find(|n| RESERVED_TABS.contains(&n.trim().to_ascii_lowercase().as_str()))
        .map(|n| LayoutError::Reserved(printable(n)))
}

/// The strict check of the merged groups: names unique (ignoring case), no tab like
/// a built-in one. A hidden group is not drawn, so it is not checked.
fn check_merged(groups: &[Group]) -> Result<(), LayoutError> {
    let mut seen = BTreeSet::new();
    for g in groups.iter().filter(|g| !g.hide) {
        if let Some(e) = bad_group(g) {
            return Err(e);
        }
        if !seen.insert(g.name.to_ascii_lowercase()) {
            return Err(LayoutError::Duplicate(printable(&g.name)));
        }
    }
    Ok(())
}

impl LayoutConfig {
    /// The checks a schema cannot express.
    pub fn validate(&self) -> Result<(), LayoutError> {
        let mut seen = BTreeSet::new();
        // A hidden entry is not drawn, so it is not checked (as in `check_merged`).
        for g in self.groups.iter().filter(|g| g.hide != Some(true)) {
            if g.name.trim().is_empty() {
                return Err(LayoutError::EmptyName);
            }
            if !seen.insert(g.name.to_ascii_lowercase()) {
                return Err(LayoutError::Duplicate(g.name.clone()));
            }
            if let Some(e) = reserved(&g.name, g.kind.unwrap_or_default(), g.label.as_deref()) {
                return Err(e);
            }
        }
        Ok(())
    }

    /// Apply to a ticket's groups and fields: the source's groups first, then this
    /// layout over them.
    ///
    /// A source group that cannot be used (no name, a name already taken ignoring
    /// case, a tab like a built-in one) is dropped with a warning, the first of a
    /// name winning, so one bad group never loses the ticket. The strict check runs
    /// on the merged result, ignoring hidden groups.
    pub(super) fn apply(&self, t: &mut Ticket) -> Result<(), LayoutError> {
        let mut seen = BTreeSet::new();
        let mut kept = Vec::new();
        for g in std::mem::take(&mut t.groups) {
            let why = bad_group(&g).map(|e| e.to_string()).or_else(|| {
                (!seen.insert(g.name.to_ascii_lowercase()))
                    .then(|| format!("two groups are named `{}`", printable(&g.name)))
            });
            // A group the config hides by name is dealt with: no warning for it.
            let hidden = self
                .groups
                .iter()
                .any(|c| c.hide == Some(true) && c.name.eq_ignore_ascii_case(&g.name));
            match why {
                Some(_) if hidden => {}
                Some(why) => t
                    .layout_warnings
                    .push(format!("group `{}` is ignored: {why}", printable(&g.name))),
                None => kept.push(g),
            }
        }
        t.groups = kept;
        for c in &self.groups {
            if let Some(g) = t
                .groups
                .iter_mut()
                .find(|g| g.name.eq_ignore_ascii_case(&c.name))
            {
                if let Some(k) = c.kind {
                    g.kind = k;
                }
                if c.label.is_some() {
                    g.label.clone_from(&c.label);
                }
                if let Some(p) = c.position {
                    g.position = p;
                }
                if c.tab.is_some() {
                    g.tab.clone_from(&c.tab);
                }
                if let Some(s) = &c.sections {
                    g.sections.clone_from(s);
                }
                if let Some(h) = c.hide {
                    g.hide = h;
                }
            } else {
                t.groups.push(Group {
                    name: c.name.clone(),
                    kind: c.kind.unwrap_or_default(),
                    label: c.label.clone(),
                    position: c.position.unwrap_or(0),
                    tab: c.tab.clone(),
                    sections: c.sections.clone().unwrap_or_default(),
                    hide: c.hide.unwrap_or(false),
                });
            }
        }
        check_merged(&t.groups)?;
        for f in &mut t.fields {
            if let Some(to) = self.fields.get(&f.name) {
                f.group.clone_from(to);
            }
        }
        Ok(())
    }
}

// ── Resolving ──────────────────────────────────────────────────────────────────

/// What one page of the sidebar draws: the Ticket tab, or a tab group.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Page<'a> {
    /// Fields with no card, in `position` order.
    pub fields: Vec<&'a Field>,
    /// Core sections placed straight on a tab group, in the order they were placed.
    pub sections: Vec<Section>,
    /// Cards, in `position` order.
    pub cards: Vec<Card<'a>>,
}

impl Page<'_> {
    /// Whether there is nothing to draw.
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty() && self.sections.is_empty() && self.cards.is_empty()
    }
}

/// A card and what is in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card<'a> {
    /// The group.
    pub group: &'a Group,
    /// Its fields, in `position` order.
    pub fields: Vec<&'a Field>,
    /// Its core sections.
    pub sections: Vec<Section>,
}

/// A ticket resolved into pages.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Layout<'a> {
    /// The Ticket tab.
    pub main: Page<'a>,
    /// Tab groups that have something to draw, in `position` order.
    pub tabs: Vec<(&'a Group, Page<'a>)>,
    /// Sections placed in a group, hidden or not: the Ticket tab leaves these out of
    /// its default places.
    pub placed: BTreeSet<Section>,
    /// What did not resolve and fell back to the default list.
    pub warnings: Vec<String>,
}

impl Layout<'_> {
    /// The page of tab group `name`, by its exact name.
    pub fn tab(&self, name: &str) -> Option<&Page<'_>> {
        self.tabs
            .iter()
            .find(|(g, _)| g.name == name)
            .map(|(_, p)| p)
    }
}

/// The tab a group's contents are on: itself for a tab, its `tab` for a card.
fn tab_of<'a>(g: &'a Group, by_name: &BTreeMap<&str, &'a Group>) -> Option<&'a Group> {
    match g.kind {
        GroupKind::Tab => Some(g),
        GroupKind::Card => g
            .tab
            .as_deref()
            .and_then(|n| by_name.get(n).copied())
            .filter(|t| t.kind == GroupKind::Tab),
    }
}

impl Ticket {
    /// Resolve the ticket's groups into what the sidebar draws.
    pub fn layout<'a>(&'a self) -> Layout<'a> {
        let mut out = Layout {
            warnings: self.layout_warnings.clone(),
            ..Layout::default()
        };
        let by_name: BTreeMap<&str, &Group> =
            self.groups.iter().map(|g| (g.name.as_str(), g)).collect();
        let mut ordered: Vec<&Group> = self.groups.iter().collect();
        ordered.sort_by_key(|g| g.position);

        // Where each group's contents go: its own page, a tab's page, or nowhere.
        // `visible` is false for a hidden group or a card on a hidden tab.
        let tab_of = |g: &'a Group| tab_of(g, &by_name);
        let visible = |g: &'a Group| !g.hide && tab_of(g).is_none_or(|t| !t.hide);

        for g in &ordered {
            if g.kind == GroupKind::Card
                && let Some(n) = g.tab.as_deref()
                && tab_of(g).is_none()
            {
                out.warnings.push(format!(
                    "card `{}`: `{}` is not a tab group, so it is in the Ticket tab",
                    printable(&g.name),
                    printable(n)
                ));
            }
        }

        let mut fields: Vec<&Field> = self.fields.iter().collect();
        fields.sort_by_key(|f| f.position);

        let mut pages: BTreeMap<&str, Page<'_>> = BTreeMap::new();
        let mut cards: BTreeMap<&str, Card<'_>> = BTreeMap::new();
        for g in &ordered {
            match g.kind {
                GroupKind::Tab => {
                    pages.insert(&g.name, Page::default());
                }
                GroupKind::Card => {
                    cards.insert(
                        &g.name,
                        Card {
                            group: g,
                            fields: Vec::new(),
                            sections: Vec::new(),
                        },
                    );
                }
            }
        }

        for f in fields {
            match f.group.as_deref() {
                None => out.main.fields.push(f),
                Some(n) => match by_name.get(n) {
                    None => {
                        out.warnings.push(format!(
                            "field `{}`: there is no group `{}`",
                            printable(&f.name),
                            printable(n)
                        ));
                        out.main.fields.push(f);
                    }
                    Some(g) if !visible(g) => {}
                    Some(g) => match g.kind {
                        GroupKind::Tab => {
                            if let Some(p) = pages.get_mut(n) {
                                p.fields.push(f);
                            }
                        }
                        GroupKind::Card => {
                            if let Some(c) = cards.get_mut(n) {
                                c.fields.push(f);
                            }
                        }
                    },
                },
            }
        }

        for g in &ordered {
            for s in &g.sections {
                if !out.placed.insert(*s) {
                    out.warnings.push(format!(
                        "section `{}` is in two groups; `{}` is ignored",
                        s.name(),
                        printable(&g.name)
                    ));
                    continue;
                }
                if !visible(g) {
                    continue;
                }
                match g.kind {
                    GroupKind::Tab => {
                        if let Some(p) = pages.get_mut(g.name.as_str()) {
                            p.sections.push(*s);
                        }
                    }
                    GroupKind::Card => {
                        if let Some(c) = cards.get_mut(g.name.as_str()) {
                            c.sections.push(*s);
                        }
                    }
                }
            }
        }

        for g in &ordered {
            if g.kind != GroupKind::Card || !visible(g) {
                continue;
            }
            let Some(mut card) = cards.remove(g.name.as_str()) else {
                continue;
            };
            card.sections.retain(|s| self.has(*s));
            if card.is_blank() {
                continue;
            }
            match tab_of(g).and_then(|t| pages.get_mut(t.name.as_str())) {
                Some(p) => p.cards.push(card),
                None => out.main.cards.push(card),
            }
        }

        for g in &ordered {
            if g.kind != GroupKind::Tab || !visible(g) {
                continue;
            }
            if let Some(mut p) = pages.remove(g.name.as_str()) {
                p.sections.retain(|s| self.has(*s));
                if !p.is_empty() {
                    out.tabs.push((g, p));
                }
            }
        }
        out
    }

    /// Whether the ticket has anything in core section `s`.
    pub fn has(&self, s: Section) -> bool {
        match s {
            Section::Relationships => !self.relationships.is_empty(),
            Section::Links => !self.links.is_empty(),
            Section::Comments => !self.comments.is_empty(),
            Section::Activity => !self.activity.is_empty(),
            Section::Acceptance => !self.acceptance.is_empty(),
        }
    }
}

impl Card<'_> {
    fn is_blank(&self) -> bool {
        self.fields.is_empty() && self.sections.is_empty()
    }
}
