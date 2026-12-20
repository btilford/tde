//! Work items as the context sidebar shows them (decisions 43, 43a), behind a source
//! trait.
//!
//! tde owns no work data: a story, issue, plan or handoff lives in its own system
//! and a [`WorkItemSource`] reads it. The sidebar finds the item for the focused pane
//! through the pane, its session or its worktree ([`Anchor`]), in that order, and
//! shows whatever the source has: a tab or a section with no data is not drawn.
//!
//! Three sources exist: the fake adapter's; the ticket sources of
//! [`crate::ticket`], which run a configured command and also look a ticket id up
//! from the pane's branch and worktree ([`Locus`]); and, for the dashboard, the work
//! items those sources' `list` commands report, found by their graph item
//! ([`WorkItemSource::by_item`]).

use std::path::PathBuf;

use crate::ItemId;
use crate::ticket::Ticket;

/// Where a check came from (decision 43a).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CheckSource {
    /// The ticket's acceptance criteria.
    Ticket,
    /// The plan's or handoff's tasks.
    Plan,
    /// An agent's todo list, through its hooks (decision 25).
    Agent,
}

impl CheckSource {
    /// The name the sidebar shows.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Ticket => "ticket",
            Self::Plan => "plan",
            Self::Agent => "agent",
        }
    }
}

/// How far a check is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CheckState {
    /// Not started.
    Open,
    /// In progress.
    Active,
    /// Done.
    Done,
}

/// Who changed a check, and when.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Tick {
    /// Seconds since the Unix epoch.
    pub at: i64,
    /// An agent program (`claude`) or a person.
    pub by: String,
}

/// One item of the Checks tab.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Check {
    /// What has to be true.
    pub text: String,
    /// How far it is.
    pub state: CheckState,
    /// Where it came from.
    pub source: CheckSource,
    /// The repo it belongs to, for work that spans several. `None` belongs to all.
    pub repo: Option<String>,
    /// Who ticked it, and when: set once it is done.
    pub ticked: Option<Tick>,
    /// Who added it, for items an agent added.
    pub added: Option<Tick>,
    /// A short note, for example `blocked on you`.
    pub note: Option<String>,
}

impl Check {
    /// An open check from `source`.
    pub fn new(text: impl Into<String>, source: CheckSource) -> Self {
        Self {
            text: text.into(),
            state: CheckState::Open,
            source,
            repo: None,
            ticked: None,
            added: None,
            note: None,
        }
    }

    /// In `state`.
    #[must_use]
    pub const fn with_state(mut self, state: CheckState) -> Self {
        self.state = state;
        self
    }

    /// Done, ticked by `by` at `at`.
    #[must_use]
    pub fn ticked(mut self, by: &str, at: i64) -> Self {
        self.state = CheckState::Done;
        self.ticked = Some(Tick {
            at,
            by: by.to_owned(),
        });
        self
    }

    /// Belonging to one repo.
    #[must_use]
    pub fn in_repo(mut self, repo: &str) -> Self {
        self.repo = Some(repo.to_owned());
        self
    }

    /// With a note.
    #[must_use]
    pub fn note(mut self, note: &str) -> Self {
        self.note = Some(note.to_owned());
        self
    }

    /// The text compared case- and space-insensitively, so an agent's todo can tick
    /// the ticket's check of the same words.
    pub fn same_text(&self, other: &str) -> bool {
        let norm = |s: &str| {
            s.split_whitespace()
                .map(str::to_lowercase)
                .collect::<Vec<_>>()
                .join(" ")
        };
        norm(&self.text) == norm(other)
    }
}

/// The groups of the Links tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RefGroup {
    /// MRs, pipelines, stacks.
    Code,
    /// Where it runs: local, stage, prod.
    Environments,
    /// Story, plan and handoff notes.
    Notes,
    /// Anything else: an artifact, a doc.
    Elsewhere,
}

impl RefGroup {
    /// Every group, in the order the tab shows them.
    pub const ALL: [Self; 4] = [Self::Code, Self::Environments, Self::Notes, Self::Elsewhere];

    /// The heading the tab shows.
    pub const fn heading(self) -> &'static str {
        match self {
            Self::Code => "CODE",
            Self::Environments => "ENVIRONMENTS",
            Self::Notes => "NOTES",
            Self::Elsewhere => "ELSEWHERE",
        }
    }
}

/// One link of a work item.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Reference {
    /// Its group.
    pub group: RefGroup,
    /// What it is, for example `MR !42 feat/api-v2`.
    pub label: String,
    /// Its status or address, right-aligned, for example `✓ 2h` or `localhost:3000`.
    pub detail: Option<String>,
    /// Whether it is in a good state (`✓`, `●`), a bad one, or neither.
    pub ok: Option<bool>,
}

impl Reference {
    /// A link in `group`.
    pub fn new(group: RefGroup, label: impl Into<String>) -> Self {
        Self {
            group,
            label: label.into(),
            detail: None,
            ok: None,
        }
    }

    /// With a right-aligned detail.
    #[must_use]
    pub fn detail(mut self, d: impl Into<String>) -> Self {
        self.detail = Some(d.into());
        self
    }

    /// Good (`true`) or not (`false`).
    #[must_use]
    pub const fn ok(mut self, ok: bool) -> Self {
        self.ok = Some(ok);
        self
    }
}

/// A plan or handoff and its tasks.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Plan {
    /// Its name, for example `Plans/api-v2.md`.
    pub name: String,
    /// `plan` or `handoff`.
    pub kind: String,
    /// Its tasks, as checks with source [`CheckSource::Plan`].
    pub tasks: Vec<Check>,
}

/// A story, issue, plan or handoff as a source reports it. Every part but the title
/// is optional, and the sidebar draws only the parts that are set.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct WorkItem {
    /// The work item in the entity graph, when it has one: the sidebar finds the
    /// agents on this work through it.
    pub item: Option<ItemId>,
    /// Its title.
    pub title: String,
    /// The kind, status and size, for example `story`, `in-progress`, `size M`.
    pub meta: Vec<String>,
    /// The epic or parent, for example `API v2`.
    pub parent: Option<String>,
    /// The description.
    pub description: Option<String>,
    /// Acceptance criteria, as checks with source [`CheckSource::Ticket`].
    pub acceptance: Vec<Check>,
    /// The plans and handoffs for it.
    pub plans: Vec<Plan>,
    /// The definition of done: checks that apply to every work item.
    pub done: Vec<Check>,
    /// Free notes.
    pub notes: Option<String>,
    /// Its links.
    pub links: Vec<Reference>,
    /// Its ticket id, for a work item from a ticket source.
    pub id: Option<String>,
    /// Where the id came from, for example `from branch`.
    pub origin: Option<String>,
    /// Why this is an old copy: the last fetch failed or timed out. `None` is fresh.
    pub stale: Option<String>,
    /// The ticket it was read from, for the sections only tickets have: custom
    /// fields, relationships, comments and activity.
    pub ticket: Option<Box<Ticket>>,
}

/// What a source looks a work item up by: the focused pane, its session or its
/// worktree.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Anchor {
    /// A pane (a Rex block or tmux pane).
    Pane(ItemId),
    /// A multiplexer session.
    Session(ItemId),
    /// A checkout.
    Worktree(ItemId),
}

impl Anchor {
    /// The item it names.
    pub const fn id(&self) -> &ItemId {
        match self {
            Self::Pane(id) | Self::Session(id) | Self::Worktree(id) => id,
        }
    }
}

/// Where a pane is, beyond its anchors: what a ticket id can be inferred from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Locus {
    /// The worktree's directory.
    pub worktree: Option<PathBuf>,
    /// The branch checked out there.
    pub branch: Option<String>,
}

/// Reads work items for the sidebar. tde never writes through it.
pub trait WorkItemSource {
    /// The work item linked to `anchor`, if any.
    fn lookup(&self, anchor: &Anchor) -> Option<WorkItem>;

    /// The first work item of `anchors`, tried in order (pane, session, worktree).
    fn find(&self, anchors: &[Anchor]) -> Option<WorkItem> {
        anchors.iter().find_map(|a| self.lookup(a))
    }

    /// The work item that is `item` in the entity graph, found by the item itself
    /// rather than by what it tracks: how the dashboard reads a work item with no
    /// session yet. The default knows none.
    fn by_item(&self, item: &ItemId) -> Option<WorkItem> {
        let _ = item;
        None
    }

    /// The work item for a pane with `anchors` at `locus`. The default ignores
    /// `locus`; a ticket source infers an id from it.
    fn locate(&self, anchors: &[Anchor], _locus: &Locus) -> Option<WorkItem> {
        self.find(anchors)
    }

    /// Forget the cached copy of what was located last, and fetch it again (`r`).
    fn refresh(&self) {}

    /// Whether something arrived since the last call (a fetch that finished in the
    /// background), so the sidebar should look again. Never blocks.
    fn changed(&self) -> bool {
        false
    }
}

/// A source with no work items.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoWork;

impl WorkItemSource for NoWork {
    fn lookup(&self, _: &Anchor) -> Option<WorkItem> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct One(ItemId);

    impl WorkItemSource for One {
        fn lookup(&self, anchor: &Anchor) -> Option<WorkItem> {
            (anchor.id() == &self.0).then(|| WorkItem {
                title: anchor.id().to_string(),
                ..WorkItem::default()
            })
        }
    }

    #[test]
    fn find_tries_anchors_in_order() {
        let s = ItemId::new("session:h:tmux/a");
        let src = One(s.clone());
        let anchors = [
            Anchor::Pane(ItemId::new("pane:h:tmux/%1")),
            Anchor::Session(s.clone()),
            Anchor::Worktree(ItemId::new("worktree:h:/w")),
        ];
        assert_eq!(src.find(&anchors).map(|w| w.title), Some(s.to_string()));
        assert!(NoWork.find(&anchors).is_none());
    }

    #[test]
    fn same_text_ignores_case_and_spacing() {
        let c = Check::new("Tests  moved, 14 pass", CheckSource::Ticket);
        assert!(c.same_text("tests moved, 14 PASS"));
        assert!(!c.same_text("tests moved"));
    }

    #[test]
    fn ticking_marks_done_with_who_and_when() {
        let c = Check::new("x", CheckSource::Plan).ticked("claude", 5);
        assert_eq!(c.state, CheckState::Done);
        assert_eq!(
            c.ticked,
            Some(Tick {
                at: 5,
                by: "claude".into()
            })
        );
    }
}
