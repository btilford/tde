//! The entity model (epic "Model", decision 5).
//!
//! Every source fills the same [`Item`] type, so the portal treats sessions, agents,
//! projects and bookmarks alike. An item names its parents (`contains` edges, more than
//! one allowed) and its other outgoing edges ([`Link`]); a [`Graph`] merges the items
//! of every source and checks the edges.
//!
//! Two rules are enforced here rather than left to callers:
//!
//! - **The profile gate (principle 4).** Every item carries a [`Profile`]. [`Graph::build`]
//!   refuses any edge between a personal and a work item, and [`ProfileFilter`] is the
//!   only way to narrow a view. A machine is not data, so a host is joined to its items
//!   by their `host` field, never by an edge: one laptop can hold both profiles without
//!   linking them.
//! - **Project identity.** A project is keyed by its git remote URL
//!   ([`ItemId::project`]), so the same repo seen on two hosts is one project, and each
//!   clone is a [`Detail::Worktree`] child that carries its own host.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::kind::{EntityKind, State};

/// Where an item's data may go (principle 4). There is no "both": an item is one or
/// the other, and the daemon never links or replicates across the two.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Profile {
    /// Personal projects and data.
    Personal,
    /// An employer's or client's projects and data.
    Work,
}

impl Profile {
    /// Both profiles.
    pub const ALL: [Self; 2] = [Self::Personal, Self::Work];

    /// Both profiles, as a set: the default for a host.
    pub fn all() -> BTreeSet<Self> {
        Self::ALL.into_iter().collect()
    }

    /// The name tde shows and accepts.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Personal => "personal",
            Self::Work => "work",
        }
    }
}

/// The name of a host, as tde knows it (the config name or ssh alias, not a DNS name).
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct HostId(String);

impl HostId {
    /// A host name.
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    /// The name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for HostId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A stable item key, `<kind>:<...>`. Two sources that report the same thing must
/// build the same id, which is what the constructors are for.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct ItemId(String);

impl ItemId {
    /// An id from its string form, as read back from JSON.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// The string form.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The id of a host: `host:<name>`.
    pub fn host(host: &HostId) -> Self {
        Self(format!("host:{host}"))
    }

    /// The id of a project with a git remote: `project:<host>/<path>` of the
    /// normalized URL (see [`remote_key`]), so every clone of a repo on every host
    /// maps to one project. `None` when the URL has no host part (a local path
    /// remote); use [`ItemId::local_project`] for those.
    pub fn project(remote: &str) -> Option<Self> {
        remote_key(remote).map(|k| Self(format!("project:{k}")))
    }

    /// The id of a project with no usable remote: a plain directory on one host.
    pub fn local_project(host: &HostId, path: &str) -> Self {
        Self(format!("project:{host}:{path}"))
    }

    /// The id of anything that lives on one host: `<kind>:<host>:<key>`, where the
    /// key is unique for that kind on that host (a path, a session name, a pane id).
    pub fn on_host(kind: EntityKind, host: &HostId, key: &str) -> Self {
        Self(format!("{}:{host}:{key}", kind.name()))
    }

    /// Whether this pane id names the pane `wanted`, as an agent's status gives it
    /// (`pane:<host>:<mux>/<pane>`, from `$TMUX_PANE` or `$REX_BLOCK`): the same id,
    /// or the Rex adapter's `pane:<host>:rex/<session>/<block>` for that block. A
    /// status knows the block alone; the adapter keys panes by session too.
    pub fn is_pane(&self, wanted: &Self) -> bool {
        if self == wanted {
            return true;
        }
        let Some((prefix, block)) = wanted.0.split_once(":rex/") else {
            return false;
        };
        !block.contains('/')
            && self
                .0
                .strip_prefix(prefix)
                .and_then(|r| r.strip_prefix(":rex/"))
                .and_then(|r| r.rsplit_once('/'))
                .is_some_and(|(_, b)| b == block)
    }
}

impl fmt::Display for ItemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Normalize a git remote URL to `<host>/<path>`, so the ssh, scp-style and https
/// spellings of one repo agree: `git@example.com:team/api.git`,
/// `ssh://git@example.com:22/team/api` and `https://example.com/team/api/` all give
/// `example.com/team/api`. The host is lowercased and the user, port and `.git`
/// suffix are dropped; the path keeps its case. `None` for a URL with no host
/// (`/srv/git/api.git`, `file:///...`).
pub fn remote_key(url: &str) -> Option<String> {
    let url = url.trim();
    let (authority, path) = if let Some((scheme, rest)) = url.split_once("://") {
        if scheme.eq_ignore_ascii_case("file") {
            return None;
        }
        rest.split_once('/')?
    } else {
        // scp-like `[user@]host:path`. A colon after a slash is a local path, and so
        // is a single-letter authority: a Windows drive (`C:\src\api`), as git
        // itself reads it.
        let (authority, path) = url.split_once(':')?;
        if authority.contains('/') || authority.len() == 1 {
            return None;
        }
        (authority, path)
    };
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = host.split_once(':').map_or(host, |(h, _)| h);
    let path = path.trim_matches('/');
    let path = path
        .strip_suffix(".git")
        .unwrap_or(path)
        .trim_end_matches('/');
    if host.is_empty() || path.is_empty() {
        return None;
    }
    Some(format!("{}/{path}", host.to_ascii_lowercase()))
}

/// The edges of the model. `contains` is stored as an item's `parents`; the rest as
/// its `links`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    /// Parent to child: root → project → worktree → session → window → pane.
    Contains,
    /// Pane → the agent running in it.
    Runs,
    /// Work item → the session, worktree or pane doing it.
    Tracks,
    /// Bookmark → what it points at.
    Bookmarked,
}

/// The kinds of edge an item can declare in `links` (everything but `contains`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LinkKind {
    /// Pane → agent.
    Runs,
    /// Work item → session, worktree or pane.
    Tracks,
    /// Bookmark → any item.
    Bookmarked,
}

impl From<LinkKind> for EdgeKind {
    fn from(k: LinkKind) -> Self {
        match k {
            LinkKind::Runs => Self::Runs,
            LinkKind::Tracks => Self::Tracks,
            LinkKind::Bookmarked => Self::Bookmarked,
        }
    }
}

/// An outgoing edge declared by an item.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Link {
    /// What the edge means.
    pub kind: LinkKind,
    /// The item it points at.
    pub to: ItemId,
}

/// One edge of a [`Graph`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Edge {
    /// What the edge means.
    pub kind: EdgeKind,
    /// Its tail: the parent for `contains`.
    pub from: ItemId,
    /// Its head: the child for `contains`.
    pub to: ItemId,
}

/// The kind-specific part of an item. Serialized inline, tagged by `kind`.
///
/// Paths are strings, not `PathBuf`: an item can describe a host on another OS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Detail {
    /// A machine tde reaches.
    Host {
        /// True for the machine tde runs on.
        local: bool,
        /// The views that show this host. One laptop can hold both profiles, so the
        /// default is both; a work-issued machine is `[work]` and never shows in a
        /// personal view ([`ProfileFilter::admits`]).
        #[serde(default = "Profile::all")]
        profiles: BTreeSet<Profile>,
        /// Its operating system, as Rust names it: `macos`, `linux`, `windows`,
        /// `freebsd`. `None` when the host has not said.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        os: Option<String>,
        /// On Linux, the distribution's `ID` from `/etc/os-release` (`arch`,
        /// `cachyos`, `ubuntu`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        distro: Option<String>,
    },
    /// A projects directory.
    Root {
        /// Its path on the item's host.
        path: String,
    },
    /// A repo or directory.
    Project {
        /// The git remote URL as configured, if any. The id is derived from it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remote: Option<String>,
    },
    /// A checkout of a project on one host: a clone or a linked worktree.
    Worktree {
        /// Its path on the item's host.
        path: String,
        /// The checked-out branch; `None` when detached.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
        /// Commits ahead of upstream.
        #[serde(default)]
        ahead: u32,
        /// Commits behind upstream.
        #[serde(default)]
        behind: u32,
        /// Changed files in the working tree.
        #[serde(default)]
        changed: u32,
    },
    /// A story, issue, handoff or plan file. tde links to it and never owns it.
    WorkItem {
        /// The system that owns it, for example `vault` or `gitlab`.
        source: String,
        /// Its key in that system, for example a note path or an issue number.
        reference: String,
    },
    /// A multiplexer session.
    Session {
        /// The multiplexer: `rex`, `tmux` or `zellij`.
        mux: String,
        /// Whether a client is attached.
        #[serde(default)]
        attached: bool,
        /// The multiplexer's own id for the session, when it has one that survives a
        /// rename (tmux's `$N`). Ids are keyed by name, so a surface that acts on a
        /// session later targets this instead and never a different session that has
        /// since taken the name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        /// When its multiplexer server started, seconds since the Unix epoch, when
        /// it says. A status from before then cannot be of a pane in it: tmux
        /// numbers panes from `%0` again after its server restarts. (Not the
        /// session's own creation: a pane moved into a newer session keeps its id.)
        #[serde(default, skip_serializing_if = "Option::is_none")]
        server_started: Option<i64>,
    },
    /// A multiplexer window or tab.
    Window {
        /// Its index in the session.
        index: u32,
    },
    /// A Rex block or tmux pane.
    Pane {
        /// The working directory.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        /// The foreground command.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        /// The tde surface that marked this pane as its own: `<layout>/<surface>`
        /// for a layout's pane, `nav` or `cmd` for one opened on its own. Such a
        /// pane is tde's chrome, never the user's work, and lists leave it out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chrome: Option<String>,
        /// The title the program in it set, when it says more than the host or the
        /// directory: Claude Code titles its pane with the conversation's title.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// Whether nothing runs in it but its own shell: it was started as a plain
        /// shell (no command of its own, or the multiplexer's default command),
        /// that shell is in the foreground, and no job holds the terminal. An
        /// agent typed into it has exited, whatever it last reported.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        idle: bool,
        /// When the program holding its terminal started, seconds since the Unix
        /// epoch, where the multiplexer can say: on tmux the leader of the terminal's
        /// foreground process group, on this machine's Rex server the foreground
        /// process Rex reports. Something started after an agent's last event is not
        /// that agent, which ran before it reported anything.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        foreground_started: Option<i64>,
    },
    /// A coding agent.
    Agent {
        /// The agent program, for example `claude`, `opencode` or `pi`.
        program: String,
        /// The message of its last status hook, for example what it is blocked on.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        /// Its session's name in the agent, read from the agent's store on every
        /// refresh: the one the user set (Claude Code's `/rename`, pi's `/name`),
        /// else the title the agent generated (Claude Code's). Rows show it in
        /// place of the program; `None` when it has none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// Whether the user set [`Detail::Agent`]'s `name`, rather than the agent
        /// generating it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        name_set: bool,
    },
    /// A saved agent conversation that can be resumed.
    Conversation {
        /// The agent program that saved it.
        program: String,
        /// The agent's own id for it, the one its resume flag takes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
        /// The directory it ran in. `None` for a Hermes session started on the
        /// phone, which resumes in `$HOME`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        /// The project it groups under: the repo or directory name, or
        /// "Hermes, no project".
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        /// The model that last answered.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// Where it was held, for Hermes: `cli`, `tui`, or `telegram · <chat>`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel: Option<String>,
        /// How many user and assistant messages it has.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        messages: Option<u32>,
        /// When it started, seconds since the Unix epoch.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        started_at: Option<i64>,
        /// Its newest messages, oldest first, for History's preview.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        last: Vec<Said>,
        /// The command that resumes it, run in `cwd` (decision 13). Empty when
        /// unknown.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        resume: Vec<String>,
        /// The pane its live agent runs in, when it is running now: selecting it
        /// switches there instead of resuming a second copy.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pane: Option<ItemId>,
    },
    /// A bookmark. Its target is its `bookmarked` link.
    Bookmark {
        /// The jump key, if one is set.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<char>,
    },
}

/// One message of a saved conversation, as a preview shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Said {
    /// `user` or `assistant`.
    pub role: String,
    /// The text, on one line and shortened.
    pub text: String,
}

impl Detail {
    /// A pane known by its directory and command only: tde's chrome on none of it,
    /// no title, not idle, no foreground start. [`Detail::with_chrome`] marks it as
    /// a surface's.
    pub fn pane(cwd: Option<&str>, command: Option<&str>) -> Self {
        Self::Pane {
            cwd: cwd.map(str::to_owned),
            command: command.map(str::to_owned),
            chrome: None,
            title: None,
            idle: false,
            foreground_started: None,
        }
    }

    /// This pane, marked as the tde surface `chrome` (`<layout>/<surface>`, `nav`,
    /// `cmd`). Any other detail is returned as it is.
    #[must_use]
    pub fn with_chrome(mut self, chrome: Option<String>) -> Self {
        if let Self::Pane { chrome: c, .. } = &mut self {
            *c = chrome;
        }
        self
    }

    /// A host shown in both profiles' views.
    pub fn host(local: bool) -> Self {
        Self::Host {
            local,
            profiles: Profile::all(),
            os: None,
            distro: None,
        }
    }

    /// The entity kind this detail describes.
    pub const fn kind(&self) -> EntityKind {
        match self {
            Self::Host { .. } => EntityKind::Host,
            Self::Root { .. } => EntityKind::Root,
            Self::Project { .. } => EntityKind::Project,
            Self::Worktree { .. } => EntityKind::Worktree,
            Self::WorkItem { .. } => EntityKind::WorkItem,
            Self::Session { .. } => EntityKind::Session,
            Self::Window { .. } => EntityKind::Window,
            Self::Pane { .. } => EntityKind::Pane,
            Self::Agent { .. } => EntityKind::Agent,
            Self::Conversation { .. } => EntityKind::Conversation,
            Self::Bookmark { .. } => EntityKind::Bookmark,
        }
    }
}

/// One entity, as a source reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Item {
    /// Its stable key.
    pub id: ItemId,
    /// The name tde shows.
    pub name: String,
    /// The host it lives on. For a project, which spans hosts, the host it was first
    /// seen on; its clones carry their own.
    pub host: HostId,
    /// Where its data may go. A host carries the profile of the source that reported
    /// it; which views show the host is its `Detail::Host::profiles`, not this.
    pub profile: Profile,
    /// Live state, when the source knows one. Status is data, not hierarchy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<State>,
    /// Last activity, in seconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_at: Option<i64>,
    /// The items that contain this one. More than one is allowed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parents: Vec<ItemId>,
    /// Its other outgoing edges.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<Link>,
    /// The kind and its fields.
    #[serde(flatten)]
    pub detail: Detail,
}

impl Item {
    /// An item with no state, parents or links.
    pub fn new(
        id: ItemId,
        name: impl Into<String>,
        host: HostId,
        profile: Profile,
        detail: Detail,
    ) -> Self {
        Self {
            id,
            name: name.into(),
            host,
            profile,
            state: None,
            changed_at: None,
            parents: Vec::new(),
            links: Vec::new(),
            detail,
        }
    }

    /// Its entity kind.
    pub const fn kind(&self) -> EntityKind {
        self.detail.kind()
    }

    /// Whether it is one of tde's own panes (its nav, context sidebar, status line
    /// or command line), which a list of the user's panes leaves out.
    pub const fn is_chrome(&self) -> bool {
        matches!(
            self.detail,
            Detail::Pane {
                chrome: Some(_),
                ..
            }
        )
    }

    /// Whether it is a pane whose directory is gone: deleted (`… (deleted)`), or
    /// moved to workmux's trash when its worktree was removed. What still runs in
    /// it is a leftover to close.
    pub fn cwd_gone(&self) -> bool {
        matches!(&self.detail, Detail::Pane { cwd: Some(cwd), .. } if dir_gone(cwd))
    }

    /// With a state.
    #[must_use]
    pub fn with_state(mut self, state: State) -> Self {
        self.state = Some(state);
        self
    }

    /// With a last-activity time.
    #[must_use]
    pub fn changed_at(mut self, unix_seconds: i64) -> Self {
        self.changed_at = Some(unix_seconds);
        self
    }

    /// With one more parent.
    #[must_use]
    pub fn child_of(mut self, parent: &ItemId) -> Self {
        self.parents.push(parent.clone());
        self
    }

    /// With one more outgoing edge.
    #[must_use]
    pub fn link(mut self, kind: LinkKind, to: &ItemId) -> Self {
        self.links.push(Link {
            kind,
            to: to.clone(),
        });
        self
    }
}

/// Which kinds may contain which (epic "Model"). Hosts contain through the `host`
/// field, agents hang off panes through `runs`, and bookmarks through `bookmarked`,
/// so none of those three takes a parent.
pub const fn can_contain(parent: EntityKind, child: EntityKind) -> bool {
    use EntityKind as K;
    matches!(
        (parent, child),
        (K::Root, K::Project)
            | (
                K::Project,
                K::Worktree | K::Session | K::WorkItem | K::Conversation
            )
            | (K::Worktree, K::Session | K::Conversation)
            | (K::Session, K::Window | K::Pane)
            | (K::Window, K::Pane)
    )
}

/// Whether a link of this kind may join these kinds.
pub const fn can_link(kind: LinkKind, from: EntityKind, to: EntityKind) -> bool {
    use EntityKind as K;
    match kind {
        LinkKind::Runs => matches!((from, to), (K::Pane, K::Agent)),
        LinkKind::Tracks => matches!(
            (from, to),
            (K::WorkItem, K::Session | K::Worktree | K::Pane)
        ),
        LinkKind::Bookmarked => matches!(from, K::Bookmark) && !matches!(to, K::Bookmark),
    }
}

/// A broken model: what [`Graph::build`] refuses.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ModelError {
    /// Two items share an id. Only projects merge, because their id is host-free.
    #[error("duplicate item {0}")]
    Duplicate(ItemId),
    /// An edge or merge would join a personal and a work item (principle 4).
    #[error("{from} ({from_profile}) and {to} ({to_profile}) are in different profiles")]
    CrossProfile {
        /// One end.
        from: ItemId,
        /// Its profile.
        from_profile: &'static str,
        /// The other end.
        to: ItemId,
        /// Its profile.
        to_profile: &'static str,
    },
    /// An edge names an item that no source reported.
    #[error("{from} has a {kind:?} edge to missing item {to}")]
    Dangling {
        /// The edge kind.
        kind: EdgeKind,
        /// The item declaring it.
        from: ItemId,
        /// The missing item.
        to: ItemId,
    },
    /// An edge between kinds the model does not allow.
    #[error("{from} ({from_kind}) cannot have a {kind:?} edge to {to} ({to_kind})")]
    InvalidEdge {
        /// The edge kind.
        kind: EdgeKind,
        /// Its tail.
        from: ItemId,
        /// The tail's kind.
        from_kind: &'static str,
        /// Its head.
        to: ItemId,
        /// The head's kind.
        to_kind: &'static str,
    },
    /// A parent and child on different hosts, where neither is a project.
    #[error("{child} on {child_host} cannot be contained by {parent} on {parent_host}")]
    HostMismatch {
        /// The parent.
        parent: ItemId,
        /// Its host.
        parent_host: HostId,
        /// The child.
        child: ItemId,
        /// Its host.
        child_host: HostId,
    },
}

fn cross_profile(a: &Item, b: &Item) -> ModelError {
    ModelError::CrossProfile {
        from: a.id.clone(),
        from_profile: a.profile.name(),
        to: b.id.clone(),
        to_profile: b.profile.name(),
    }
}

/// The profiles a view may show. Build every user-facing list through one of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProfileFilter {
    personal: bool,
    work: bool,
}

impl ProfileFilter {
    /// Show both profiles (each item is still one or the other).
    pub const ALL: Self = Self {
        personal: true,
        work: true,
    };

    /// Show one profile only.
    pub const fn only(profile: Profile) -> Self {
        match profile {
            Profile::Personal => Self {
                personal: true,
                work: false,
            },
            Profile::Work => Self {
                personal: false,
                work: true,
            },
        }
    }

    /// Whether this view may show data of `profile`.
    pub const fn allows(self, profile: Profile) -> bool {
        match profile {
            Profile::Personal => self.personal,
            Profile::Work => self.work,
        }
    }

    /// Whether this view may show `item`. A host is shown when the view allows any
    /// of its `profiles`: a machine is not work or personal data, and one laptop can
    /// hold both, but a work-only machine stays out of a personal view (principle 4).
    /// Hosts never take part in an edge, so showing one links nothing.
    pub fn admits(self, item: &Item) -> bool {
        match &item.detail {
            Detail::Host { profiles, .. } => profiles.iter().any(|p| self.allows(*p)),
            _ => self.allows(item.profile),
        }
    }

    /// The items this view may show, in order.
    pub fn apply<'a, I>(self, items: I) -> impl Iterator<Item = &'a Item>
    where
        I: IntoIterator<Item = &'a Item>,
    {
        items.into_iter().filter(move |i| self.admits(i))
    }
}

/// The merged, checked items of every source, ordered by id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Graph {
    items: BTreeMap<ItemId, Item>,
}

impl Graph {
    /// Merge and check items. Projects with the same id (one remote, several hosts)
    /// merge into one item whose parents and links are the union; any other repeated
    /// id is an error. Every edge must point at a reported item, join kinds the model
    /// allows, and stay within one profile.
    pub fn build(items: impl IntoIterator<Item = Item>) -> Result<Self, ModelError> {
        let mut map: BTreeMap<ItemId, Item> = BTreeMap::new();
        for item in items {
            match map.get_mut(&item.id) {
                None => {
                    map.insert(item.id.clone(), item);
                }
                Some(have) => {
                    if have.kind() != EntityKind::Project || item.kind() != EntityKind::Project {
                        return Err(ModelError::Duplicate(item.id));
                    }
                    if have.profile != item.profile {
                        return Err(cross_profile(have, &item));
                    }
                    for p in item.parents {
                        if !have.parents.contains(&p) {
                            have.parents.push(p);
                        }
                    }
                    for l in item.links {
                        if !have.links.contains(&l) {
                            have.links.push(l);
                        }
                    }
                }
            }
        }
        let graph = Self { items: map };
        graph.check()?;
        Ok(graph)
    }

    fn check(&self) -> Result<(), ModelError> {
        for edge in self.edges() {
            let (Some(from), Some(to)) = (self.items.get(&edge.from), self.items.get(&edge.to))
            else {
                let (declarer, missing) = if edge.kind == EdgeKind::Contains {
                    (edge.to, edge.from)
                } else {
                    (edge.from, edge.to)
                };
                return Err(ModelError::Dangling {
                    kind: edge.kind,
                    from: declarer,
                    to: missing,
                });
            };
            let allowed = match edge.kind {
                EdgeKind::Contains => can_contain(from.kind(), to.kind()),
                EdgeKind::Runs => can_link(LinkKind::Runs, from.kind(), to.kind()),
                EdgeKind::Tracks => can_link(LinkKind::Tracks, from.kind(), to.kind()),
                EdgeKind::Bookmarked => can_link(LinkKind::Bookmarked, from.kind(), to.kind()),
            };
            if !allowed {
                return Err(ModelError::InvalidEdge {
                    kind: edge.kind,
                    from: edge.from,
                    from_kind: from.kind().name(),
                    to: edge.to,
                    to_kind: to.kind().name(),
                });
            }
            if from.profile != to.profile {
                return Err(cross_profile(from, to));
            }
            let spans_hosts =
                from.kind() == EntityKind::Project || to.kind() == EntityKind::Project;
            if edge.kind == EdgeKind::Contains && !spans_hosts && from.host != to.host {
                return Err(ModelError::HostMismatch {
                    parent: edge.from,
                    parent_host: from.host.clone(),
                    child: edge.to,
                    child_host: to.host.clone(),
                });
            }
        }
        Ok(())
    }

    /// Every item, ordered by id.
    pub fn items(&self) -> impl Iterator<Item = &Item> {
        self.items.values()
    }

    /// The item with this id.
    pub fn get(&self, id: &ItemId) -> Option<&Item> {
        self.items.get(id)
    }

    /// The number of items.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether there are no items.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Every edge, `contains` first per item, in item order.
    pub fn edges(&self) -> Vec<Edge> {
        let mut out = Vec::new();
        for item in self.items.values() {
            out.extend(item.parents.iter().map(|p| Edge {
                kind: EdgeKind::Contains,
                from: p.clone(),
                to: item.id.clone(),
            }));
            out.extend(item.links.iter().map(|l| Edge {
                kind: l.kind.into(),
                from: item.id.clone(),
                to: l.to.clone(),
            }));
        }
        out
    }

    /// The items `id` contains.
    pub fn children(&self, id: &ItemId) -> Vec<&Item> {
        self.items
            .values()
            .filter(|i| i.parents.contains(id))
            .collect()
    }

    /// The clones of a project: its worktree children, each with its own host.
    pub fn clones(&self, project: &ItemId) -> Vec<&Item> {
        self.children(project)
            .into_iter()
            .filter(|i| i.kind() == EntityKind::Worktree)
            .collect()
    }

    /// Everything on one host. This is the host's `contains` relation.
    pub fn on_host<'a>(&'a self, host: &'a HostId) -> impl Iterator<Item = &'a Item> {
        self.items.values().filter(move |i| &i.host == host)
    }

    /// The part of the graph a view may show: the items of the allowed profiles, plus
    /// the hosts any of them may see. Edges never cross profiles and never touch a host, so the result is
    /// still a valid graph.
    pub fn view(&self, filter: ProfileFilter) -> Self {
        Self {
            items: self
                .items
                .iter()
                .filter(|(_, i)| filter.admits(i))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        }
    }

    /// The items, ordered by id.
    pub fn into_items(self) -> Vec<Item> {
        self.items.into_values().collect()
    }
}

/// Whether a pane's foreground `command` is an interactive shell, under any path or
/// login `-` prefix.
pub fn is_shell(command: &str) -> bool {
    let name = command.rsplit('/').next().unwrap_or(command);
    let name = name.trim_start_matches('-');
    matches!(
        name,
        "sh" | "bash" | "zsh" | "fish" | "nu" | "dash" | "ksh" | "tcsh" | "elvish" | "xonsh"
    )
}

/// Whether a pane's directory `cwd` is gone: the kernel reports a deleted one as
/// `<path> (deleted)`, and workmux moves a removed worktree into a
/// `.workmux_trash_…` directory before it deletes it.
pub fn dir_gone(cwd: &str) -> bool {
    cwd.ends_with(" (deleted)")
        || cwd
            .split(['/', '\\'])
            .any(|part| part.starts_with(".workmux_trash_"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_status_pane_id_names_the_rex_adapters_pane_of_its_block() {
        use super::{EntityKind, HostId, ItemId};
        let h = HostId::new("host-a");
        let id = |key: &str| ItemId::on_host(EntityKind::Pane, &h, key);
        let wanted = id("rex/block:b1");
        assert!(id("rex/session:s1/block:b1").is_pane(&wanted));
        assert!(id("rex/block:b1").is_pane(&wanted));
        assert!(!id("rex/session:s1/block:b2").is_pane(&wanted));
        assert!(!id("rex/session:s1/xblock:b1").is_pane(&wanted));
        assert!(
            !ItemId::on_host(
                EntityKind::Pane,
                &HostId::new("host-b"),
                "rex/session:s1/block:b1"
            )
            .is_pane(&wanted),
            "another host's block"
        );
        assert!(id("tmux/%3").is_pane(&id("tmux/%3")));
        assert!(!id("tmux/%3").is_pane(&id("tmux/%4")));
    }

    use super::*;

    fn host(n: &str) -> HostId {
        HostId::new(n)
    }

    fn project(remote: &str, on: &str, p: Profile) -> Item {
        let id = ItemId::project(remote).expect("remote");
        Item::new(
            id,
            "api",
            host(on),
            p,
            Detail::Project {
                remote: Some(remote.to_owned()),
            },
        )
    }

    fn worktree(on: &str, path: &str, parent: &ItemId, p: Profile) -> Item {
        Item::new(
            ItemId::on_host(EntityKind::Worktree, &host(on), path),
            "api",
            host(on),
            p,
            Detail::Worktree {
                path: path.to_owned(),
                branch: Some("master".to_owned()),
                ahead: 0,
                behind: 0,
                changed: 0,
            },
        )
        .child_of(parent)
    }

    #[test]
    fn remote_spellings_of_one_repo_agree() {
        let want = Some("example.com/team/api".to_owned());
        for url in [
            "git@example.com:team/api.git",
            "Example.COM:team/api",
            "ssh://git@example.com/team/api.git",
            "ssh://git@example.com:2222/team/api",
            "https://example.com/team/api",
            "https://user@example.com/team/api.git/",
            "  https://example.com/team/api/  ",
        ] {
            assert_eq!(remote_key(url), want, "{url}");
        }
    }

    #[test]
    fn local_remotes_have_no_key() {
        for url in [
            "/srv/git/api.git",
            "file:///srv/git/api",
            "C:\\src\\api",
            "c:/src/api.git",
            "./api",
            "",
            "host:",
        ] {
            assert_eq!(remote_key(url), None, "{url}");
        }
    }

    #[test]
    fn one_remote_on_two_hosts_is_one_project_with_two_clones() {
        let ssh = "git@example.com:team/api.git";
        let https = "https://example.com/team/api";
        let pid = ItemId::project(ssh).expect("id");
        let g = Graph::build([
            project(ssh, "host-a", Profile::Personal),
            project(https, "host-b", Profile::Personal),
            worktree("host-a", "/path/to/api", &pid, Profile::Personal),
            worktree("host-b", "/path/to/api", &pid, Profile::Personal),
        ])
        .expect("valid");
        assert_eq!(
            g.items()
                .filter(|i| i.kind() == EntityKind::Project)
                .count(),
            1
        );
        let hosts: Vec<_> = g.clones(&pid).iter().map(|c| c.host.as_str()).collect();
        assert_eq!(hosts, ["host-a", "host-b"]);
    }

    #[test]
    fn merging_a_project_across_profiles_is_refused() {
        let r = "git@example.com:team/api.git";
        let err = Graph::build([
            project(r, "host-a", Profile::Personal),
            project(r, "host-b", Profile::Work),
        ])
        .expect_err("cross-profile merge");
        assert!(matches!(err, ModelError::CrossProfile { .. }), "{err}");
    }

    #[test]
    fn an_edge_across_profiles_is_refused() {
        let r = "git@example.com:team/api.git";
        let pid = ItemId::project(r).expect("id");
        let err = Graph::build([
            project(r, "host-a", Profile::Personal),
            worktree("host-a", "/path/to/api", &pid, Profile::Work),
        ])
        .expect_err("cross-profile edge");
        assert!(matches!(err, ModelError::CrossProfile { .. }), "{err}");
    }

    #[test]
    fn duplicate_non_project_ids_are_refused() {
        let r = "git@example.com:team/api.git";
        let pid = ItemId::project(r).expect("id");
        let w = worktree("host-a", "/path/to/api", &pid, Profile::Personal);
        let err =
            Graph::build([project(r, "host-a", Profile::Personal), w.clone(), w]).expect_err("dup");
        assert!(matches!(err, ModelError::Duplicate(_)), "{err}");
    }

    #[test]
    fn dangling_and_invalid_edges_are_refused() {
        let pid = ItemId::project("git@example.com:team/api.git").expect("id");
        let err = Graph::build([worktree("host-a", "/p", &pid, Profile::Personal)])
            .expect_err("dangling");
        assert!(matches!(err, ModelError::Dangling { .. }), "{err}");

        let h = Item::new(
            ItemId::host(&host("host-a")),
            "host-a",
            host("host-a"),
            Profile::Personal,
            Detail::host(true),
        );
        let wt = worktree("host-a", "/p", &h.id, Profile::Personal);
        let err = Graph::build([h, wt]).expect_err("host is not a parent");
        assert!(matches!(err, ModelError::InvalidEdge { .. }), "{err}");
    }

    #[test]
    fn a_session_cannot_hold_a_pane_on_another_host() {
        let a = host("host-a");
        let s = Item::new(
            ItemId::on_host(EntityKind::Session, &a, "main"),
            "main",
            a,
            Profile::Personal,
            Detail::Session {
                mux: "tmux".to_owned(),
                attached: false,
                key: None,
                server_started: None,
            },
        );
        let b = host("host-b");
        let pane = Item::new(
            ItemId::on_host(EntityKind::Pane, &b, "%1"),
            "%1",
            b,
            Profile::Personal,
            Detail::pane(None, None),
        )
        .child_of(&s.id);
        let err = Graph::build([s, pane]).expect_err("host mismatch");
        assert!(matches!(err, ModelError::HostMismatch { .. }), "{err}");
    }

    #[test]
    fn a_host_shows_only_in_the_views_its_profiles_allow() {
        let shared = Item::new(
            ItemId::host(&host("host-a")),
            "host-a",
            host("host-a"),
            Profile::Personal,
            Detail::host(true),
        );
        let work_only = Item::new(
            ItemId::host(&host("host-w")),
            "host-w",
            host("host-w"),
            Profile::Work,
            Detail::Host {
                local: false,
                profiles: [Profile::Work].into_iter().collect(),
                os: None,
                distro: None,
            },
        );
        let personal = ProfileFilter::only(Profile::Personal);
        let work = ProfileFilter::only(Profile::Work);
        // Premise: the shared host's item profile is personal, so a work view can only
        // show it through `profiles`.
        assert_eq!(shared.profile, Profile::Personal);
        assert!(personal.admits(&shared) && work.admits(&shared));
        assert!(work.admits(&work_only));
        assert!(
            !personal.admits(&work_only),
            "work-only host in a personal view"
        );
        assert!(ProfileFilter::ALL.admits(&work_only));
    }

    #[test]
    fn a_host_without_profiles_in_json_defaults_to_both() {
        let json = r#"{"id":"host:host-a","name":"host-a","host":"host-a","profile":"personal","kind":"host","local":true}"#;
        let item: Item = serde_json::from_str(json).expect("de");
        assert_eq!(item.detail, Detail::host(true));
    }

    #[test]
    fn personal_filter_drops_work_items() {
        let items = [
            project("git@example.com:me/a.git", "host-a", Profile::Personal),
            project("git@example.com:corp/b.git", "host-a", Profile::Work),
        ];
        let personal: Vec<_> = ProfileFilter::only(Profile::Personal)
            .apply(&items)
            .map(|i| i.profile)
            .collect();
        assert_eq!(personal, [Profile::Personal]);
        assert_eq!(ProfileFilter::ALL.apply(&items).count(), 2);
    }

    #[test]
    fn items_round_trip_through_json_with_an_inline_kind() {
        let r = "git@example.com:team/api.git";
        let pid = ItemId::project(r).expect("id");
        let item = worktree("host-a", "/path/to/api", &pid, Profile::Personal)
            .with_state(State::Working)
            .changed_at(1_700_000_000);
        let json = serde_json::to_value(&item).expect("ser");
        assert_eq!(json["kind"], "worktree");
        assert_eq!(json["profile"], "personal");
        assert_eq!(json["host"], "host-a");
        let back: Item = serde_json::from_value(json).expect("de");
        assert_eq!(back, item);
    }

    #[test]
    fn a_deleted_or_trashed_directory_is_gone() {
        assert!(dir_gone("/path/to/wt (deleted)"));
        assert!(dir_gone("/path/to/.workmux_trash_api-fix/src"));
        assert!(!dir_gone("/path/to/api"));
        assert!(!dir_gone("/path/to/deleted"));
        assert!(!dir_gone("/path/to/my.workmux_trash_notes"));
        let pane = |cwd: &str| {
            Item::new(
                ItemId::new("pane:h/%1"),
                "%1",
                HostId::new("h"),
                Profile::Personal,
                Detail::pane(Some(cwd), None),
            )
        };
        assert!(pane("/path/to/wt (deleted)").cwd_gone());
        assert!(!pane("/path/to/wt").cwd_gone());
    }
}
