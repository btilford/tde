//! Saved agent conversations: claude, pi, opencode and Hermes (decisions 13, 18, 29).
//!
//! Each agent keeps its conversations in its own store. A [`ConversationSource`]
//! reads one store into [`Conversation`]s: a title or first prompt, the last few
//! messages for the preview, age, model, directory and, for Hermes, the channel.
//! [`Conversations`] runs every source and turns the result into portal items, and
//! [`merge_live`] folds a conversation whose agent is running now into that agent,
//! so the two show as one item.
//!
//! - [`claude`][]: `~/.claude/projects/<cwd-slug>/<uuid>.jsonl`.
//! - [`pi`][]: `~/.pi/agent/sessions/--<cwd-slug>--/<time>_<uuid>.jsonl`.
//! - [`opencode`][]: `opencode session list --format json`, falling back to
//!   `opencode.db`.
//! - [`hermes`][]: `~/.hermes/state.db`, read-only. `hermes sessions list` has no
//!   machine-readable output, so the store is the primary source.
//! - [`cache`][]: the metadata cache `meta.db`. JSONL files are read from the byte
//!   offset where the last read stopped; the SQLite stores are asked one cheap
//!   question to learn whether anything changed.
//!
//! Unlike the multiplexer adapters, these read files and databases by path rather
//! than through a [`crate::Runner`]: a JSONL file is read from an offset and a store
//! is opened read-only, which a whole-file `read` cannot express. Tests point them
//! at invented stores in a temporary directory. Commands (`opencode`) still go
//! through a runner.

pub mod cache;
pub mod claude;
pub mod hermes;
mod jsonl;
pub mod opencode;
pub mod pi;
mod sqlite;
mod text;
pub mod transcript;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tde_core::{Detail, EntityKind, HostId, Item, ItemId, Profile, State};

use crate::mux::Warnings;
use crate::{Adapter, AdapterError, Runner};

pub use cache::{Cache, CacheError};
pub use claude::Claude;
pub use hermes::Hermes;
pub use jsonl::TAIL;
pub use opencode::Opencode;
pub use pi::Pi;

/// How many messages a preview keeps (decision 18: the last 3 to 5).
pub const PREVIEW: usize = 5;

/// The project of a Hermes session that has no directory (decision 13). Almost
/// every session started from Telegram is one.
pub const HERMES_NO_PROJECT: &str = tde_core::history::HERMES_NO_PROJECT;

/// The project of any other conversation with no directory.
pub const NO_PROJECT: &str = tde_core::history::NO_PROJECT;

/// An agent whose conversations tde can list and resume.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentKind {
    /// Claude Code.
    Claude,
    /// pi.
    Pi,
    /// opencode.
    Opencode,
    /// Hermes.
    Hermes,
}

impl AgentKind {
    /// Every agent.
    pub const ALL: [Self; 4] = [Self::Claude, Self::Pi, Self::Opencode, Self::Hermes];

    /// The program name, as tde shows it and as hooks report it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Pi => "pi",
            Self::Opencode => "opencode",
            Self::Hermes => "hermes",
        }
    }

    /// The agent a program name names.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.name() == name)
    }
}

/// One message of a preview.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    /// `user` or `assistant`.
    pub role: String,
    /// The text, on one line and shortened: its head.
    pub text: String,
    /// How a message too long for [`Message::text`] ends: its last
    /// characters, on one line, none that `text` already holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tail: Option<String>,
    /// When, seconds since the Unix epoch, if the store says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<i64>,
}

/// A saved conversation, as its agent's store describes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conversation {
    /// The agent that saved it.
    pub agent: AgentKind,
    /// The agent's own id for it.
    pub id: String,
    /// The file it is stored in, for the file-based stores.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Its title, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Whether the user set the title: a generated one (a summary) does not
    /// replace it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub title_fixed: bool,
    /// The title the agent generated for itself, apart from [`Conversation::title`]:
    /// Claude Code's `ai-title`. A running agent's row falls back to it when the
    /// user gave the session no name ([`session_name`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_title: Option<String>,
    /// The first thing the user typed, for a conversation with no title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_prompt: Option<String>,
    /// The directory it ran in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The root of the git repo it ran in, when the store records it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_root: Option<String>,
    /// The branch checked out there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_branch: Option<String>,
    /// The model that last answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Where it was held (Hermes): `cli`, `tui`, `oneshot` or `telegram · <chat>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    /// User and assistant messages in it.
    #[serde(default)]
    pub messages: u32,
    /// When it started, seconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    /// Its last activity, seconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_active: Option<i64>,
    /// The newest messages, oldest first, at most [`PREVIEW`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preview: Vec<Message>,
}

impl Conversation {
    /// An empty conversation of `agent` with id `id`.
    pub fn new(agent: AgentKind, id: impl Into<String>) -> Self {
        Self {
            agent,
            id: id.into(),
            file: None,
            title: None,
            title_fixed: false,
            generated_title: None,
            first_prompt: None,
            cwd: None,
            git_root: None,
            git_branch: None,
            model: None,
            channel: None,
            messages: 0,
            started_at: None,
            last_active: None,
            preview: Vec::new(),
        }
    }

    /// Add a message: count it, remember it as the first prompt if it is the first
    /// thing the user said, and keep it in the preview.
    pub fn push(&mut self, role: &str, text: &str, at: Option<i64>) {
        let tail = text::tail_line(text, text::PREVIEW_CHARS, text::PREVIEW_CHARS);
        let text = text::one_line(text, text::PREVIEW_CHARS);
        if text.is_empty() {
            return;
        }
        self.messages = self.messages.saturating_add(1);
        if role == "user" && self.first_prompt.is_none() {
            self.first_prompt = Some(text.clone());
        }
        if let Some(at) = at {
            self.touch(at);
        }
        self.preview.push(Message {
            role: role.to_owned(),
            text,
            tail,
            at,
        });
        if self.preview.len() > PREVIEW {
            let extra = self.preview.len() - PREVIEW;
            self.preview.drain(..extra);
        }
    }

    /// Note activity at `at`.
    pub fn touch(&mut self, at: i64) {
        self.started_at = Some(self.started_at.map_or(at, |s| s.min(at)));
        self.last_active = Some(self.last_active.map_or(at, |l| l.max(at)));
    }

    /// The name tde shows: the title, else the first prompt, else the id.
    pub fn name(&self) -> String {
        let name = self
            .title
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .or(self.first_prompt.as_deref())
            .unwrap_or(&self.id);
        text::one_line(name, text::NAME_CHARS)
    }

    /// The project it groups under: the name of its repo or directory. A Hermes
    /// session with no directory is [`HERMES_NO_PROJECT`].
    pub fn project(&self) -> String {
        let dir = self.git_root.as_deref().or(self.cwd.as_deref());
        match dir.and_then(base_name) {
            Some(name) => name.to_owned(),
            None if self.agent == AgentKind::Hermes => HERMES_NO_PROJECT.to_owned(),
            None => NO_PROJECT.to_owned(),
        }
    }

    /// The command that resumes it (decision 13), to run in its directory. Hermes
    /// restores the directory frozen into the session itself; tde opens the pane
    /// there (or in `$HOME`) so the shell around it matches.
    pub fn resume(&self) -> Vec<String> {
        let (program, flag, arg) = match self.agent {
            AgentKind::Claude => ("claude", "--resume", self.id.as_str()),
            AgentKind::Pi => ("pi", "--session", self.file.as_deref().unwrap_or(&self.id)),
            AgentKind::Opencode => ("opencode", "--session", self.id.as_str()),
            AgentKind::Hermes => ("hermes", "--resume", self.id.as_str()),
        };
        vec![program.to_owned(), flag.to_owned(), arg.to_owned()]
    }

    /// Its item id on `host`: `conversation:<host>:<agent>/<id>`.
    pub fn item_id(&self, host: &HostId) -> ItemId {
        ItemId::on_host(
            EntityKind::Conversation,
            host,
            &format!("{}/{}", self.agent.name(), self.id),
        )
    }

    /// The portal item.
    pub fn to_item(&self, host: &HostId, profile: Profile) -> Item {
        let item = Item::new(
            self.item_id(host),
            self.name(),
            host.clone(),
            profile,
            Detail::Conversation {
                program: self.agent.name().to_owned(),
                session: Some(self.id.clone()),
                cwd: self.cwd.clone(),
                project: Some(self.project()),
                model: self.model.clone(),
                channel: self.channel.clone(),
                messages: Some(self.messages),
                started_at: self.started_at,
                last: self
                    .preview
                    .iter()
                    .map(|m| tde_core::Said {
                        role: m.role.clone(),
                        text: m.text.clone(),
                    })
                    .collect(),
                resume: self.resume(),
                pane: None,
            },
        );
        match self.last_active {
            Some(at) => item.changed_at(at),
            None => item,
        }
    }
}

/// The last component of a path, `/` or `\` separated.
fn base_name(path: &str) -> Option<&str> {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|n| !n.is_empty())
}

/// One agent's store of conversations.
pub trait ConversationSource: Send + Sync {
    /// The agent.
    fn agent(&self) -> AgentKind;

    /// Its conversations, newest first. A store that does not exist has none.
    /// `cache` holds what earlier reads found, so only what changed is read again.
    fn list(&self, cache: &Cache) -> Result<Vec<Conversation>, AdapterError>;
}

/// Where each agent keeps its conversations on one machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stores {
    /// claude: `~/.claude/projects`.
    pub claude: PathBuf,
    /// pi: `~/.pi/agent/sessions`.
    pub pi: PathBuf,
    /// opencode's database: `$XDG_DATA_HOME/opencode/opencode.db`.
    pub opencode_db: PathBuf,
    /// Hermes: `~/.hermes/state.db`.
    pub hermes_db: PathBuf,
}

impl Stores {
    /// Every folder an agent keeps its own files in, by agent: its whole home
    /// (`~/.claude`, `~/.pi`, `~/.hermes`) and, for opencode, its data folder and
    /// `config` (its config folder, normally `~/.config/opencode`). tde never writes
    /// into any of them.
    pub fn agent_homes(&self, config: &Path) -> Vec<(AgentKind, PathBuf)> {
        let up = |p: &Path, n: usize| {
            let mut p = p.to_path_buf();
            for _ in 0..n {
                p.pop();
            }
            p
        };
        vec![
            // `~/.claude/projects`.
            (AgentKind::Claude, up(&self.claude, 1)),
            // `~/.pi/agent/sessions`.
            (AgentKind::Pi, up(&self.pi, 2)),
            (AgentKind::Opencode, up(&self.opencode_db, 1)),
            (AgentKind::Opencode, config.to_path_buf()),
            // `~/.hermes/state.db`.
            (AgentKind::Hermes, up(&self.hermes_db, 1)),
        ]
    }

    /// The default places under `home`. `data_home` is `$XDG_DATA_HOME` when set;
    /// opencode uses `~/.local/share` otherwise, on every platform.
    pub fn under(home: &Path, data_home: Option<&Path>) -> Self {
        let data = data_home.map_or_else(|| home.join(".local").join("share"), Path::to_path_buf);
        Self {
            claude: home.join(".claude").join("projects"),
            pi: home.join(".pi").join("agent").join("sessions"),
            opencode_db: data.join("opencode").join("opencode.db"),
            hermes_db: home.join(".hermes").join("state.db"),
        }
    }
}

/// Every source, as one [`Adapter`] reporting conversation items.
pub struct Conversations {
    sources: Vec<Box<dyn ConversationSource>>,
    cache: Cache,
    host: HostId,
    profile: Profile,
    warnings: Warnings,
}

impl std::fmt::Debug for Conversations {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Conversations")
            .field(
                "sources",
                &self.sources.iter().map(|s| s.agent()).collect::<Vec<_>>(),
            )
            .field("host", &self.host)
            .finish_non_exhaustive()
    }
}

impl Conversations {
    /// No sources yet, reporting items on `host` with `profile`.
    pub fn new(host: HostId, profile: Profile, cache: Cache) -> Self {
        Self {
            sources: Vec::new(),
            cache,
            host,
            profile,
            warnings: Warnings::default(),
        }
    }

    /// The four agents' default stores. `opencode` is asked through `runner`;
    /// `all` also lists Hermes `cron` and `subagent` sessions.
    pub fn local<R: Runner + Send + Sync + 'static>(
        host: HostId,
        profile: Profile,
        cache: Cache,
        stores: &Stores,
        runner: R,
        all: bool,
    ) -> Self {
        Self::new(host, profile, cache)
            .with(Claude::new(&stores.claude))
            .with(Pi::new(&stores.pi))
            .with(Opencode::new(runner, &stores.opencode_db))
            .with(Hermes::new(&stores.hermes_db).all_sources(all))
    }

    /// With one more source.
    #[must_use]
    pub fn with(mut self, source: impl ConversationSource + 'static) -> Self {
        self.sources.push(Box::new(source));
        self
    }

    /// Every source's conversations, newest first, and the errors of the sources
    /// that could not be read (the others still report).
    pub fn list(&self) -> (Vec<Conversation>, Vec<AdapterError>) {
        let mut all = Vec::new();
        let mut errors = Vec::new();
        for s in &self.sources {
            match s.list(&self.cache) {
                Ok(found) => all.extend(found),
                Err(e) => errors.push(e),
            }
        }
        all.sort_by(|a, b| {
            b.last_active
                .cmp(&a.last_active)
                .then_with(|| a.agent.cmp(&b.agent))
                .then_with(|| a.id.cmp(&b.id))
        });
        (all, errors)
    }

    /// What the last [`Adapter::snapshot`] skipped: the sources that failed.
    /// Draining.
    pub fn warnings(&self) -> Vec<AdapterError> {
        self.warnings.take()
    }
}

impl Adapter for Conversations {
    fn name(&self) -> &str {
        "conversations"
    }

    fn snapshot(&self) -> Result<Vec<Item>, AdapterError> {
        let (found, errors) = self.list();
        for e in errors {
            self.warnings.push(e);
        }
        let mut seen = HashSet::new();
        Ok(found
            .iter()
            .filter(|c| seen.insert((c.agent, c.id.clone())))
            .map(|c| c.to_item(&self.host, self.profile))
            .collect())
    }
}

/// An agent running now, as its status hooks report it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Live {
    /// The agent program.
    pub program: String,
    /// Its session id.
    pub session: String,
    /// Its agent item id.
    pub agent: ItemId,
    /// The pane it runs in, as a pane item id, when known.
    pub pane: Option<ItemId>,
    /// Its state now.
    pub state: Option<State>,
}

/// A running agent's session name, as [`session_name`] reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionName {
    /// The name: on one line, cut to [`NAME_MAX`] characters.
    pub name: String,
    /// Whether the user set it (Claude Code's `/rename`, pi's `/name`); `false` for
    /// one the agent generated (Claude Code's `ai-title`).
    pub set: bool,
}

impl SessionName {
    /// `name`, put on one line and cut to [`NAME_MAX`] characters: it is text read
    /// from a file, and goes on a row. `None` when nothing of it is left.
    pub fn new(name: &str, set: bool) -> Option<Self> {
        let one_line = one_line(name);
        let mut out: String = one_line.chars().take(NAME_MAX).collect();
        if one_line.chars().count() > NAME_MAX {
            out.push('…');
        }
        (!out.is_empty()).then_some(Self { name: out, set })
    }
}

/// `s` on one line: control characters and runs of white space become one space.
pub fn one_line(s: &str) -> String {
    s.split(char::is_control)
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Running agent `program`'s session `session` name, read from its store each time
/// it is asked, so a rename shows on the next refresh. Claude Code: the name
/// `/rename` set, else the title it generated ([`Claude::session_name`]); pi: the
/// name `/name` set ([`Pi::session_name`]). `None` when it has none, and for
/// opencode and Hermes, whose stores hold a title they generate themselves, which
/// no field tells apart from one the user set.
pub fn session_name(
    stores: &Stores,
    cache: &Cache,
    program: &str,
    session: &str,
) -> Option<SessionName> {
    match AgentKind::from_name(program)? {
        AgentKind::Claude => Claude::new(&stores.claude).session_name(session, cache),
        AgentKind::Pi => Pi::new(&stores.pi).session_name(session, cache),
        AgentKind::Opencode | AgentKind::Hermes => None,
    }
}

/// The most characters of a session's name [`session_name`] keeps.
pub const NAME_MAX: usize = 60;

/// Make a running agent and its saved conversation one item (decision 13). A
/// conversation whose agent has an item of its own is dropped; one whose agent runs
/// in a pane that is in `items` takes the agent's state and that pane, so selecting
/// it switches there instead of resuming a second copy. One whose pane is unknown
/// takes the state alone; one whose known pane is gone stays saved.
pub fn merge_live(items: &mut Vec<Item>, live: &[Live]) {
    let ids: HashSet<ItemId> = items.iter().map(|i| i.id.clone()).collect();
    items.retain_mut(|item| {
        let Detail::Conversation {
            program,
            session: Some(session),
            pane,
            ..
        } = &mut item.detail
        else {
            return true;
        };
        let Some(l) = live
            .iter()
            .find(|l| l.program == *program && l.session == *session)
        else {
            return true;
        };
        if ids.contains(&l.agent) {
            return false;
        }
        // A pane that is in `items` is where it runs. With no pane known (a Hermes
        // session with no launch record) the agent still runs. A known pane that is
        // gone was killed without ending the session: not live.
        match l.pane.as_ref().map(|p| ids.iter().find(|id| id.is_pane(p))) {
            Some(Some(p)) => {
                *pane = Some(p.clone());
                item.state = l.state;
            }
            Some(_) => {}
            None => item.state = l.state,
        }
        true
    });
}

/// Invented conversations for demos and screenshots (`--fake`), at
/// [`crate::fake::FAKE_NOW`]: one of each agent, and a Telegram session with no
/// directory.
pub fn sample() -> Vec<Conversation> {
    use crate::fake::FAKE_NOW;
    const MIN: i64 = 60;
    const HOUR: i64 = 60 * MIN;
    const DAY: i64 = 24 * HOUR;
    let conv = |agent, id: &str, title: Option<&str>, cwd: Option<&str>, model: &str, ago: i64| {
        let mut c = Conversation::new(agent, id);
        c.title = title.map(str::to_owned);
        c.cwd = cwd.map(str::to_owned);
        c.model = Some(model.to_owned());
        c.started_at = Some(FAKE_NOW - ago - HOUR);
        c.last_active = Some(FAKE_NOW - ago);
        c
    };
    let mut out = vec![
        conv(
            AgentKind::Claude,
            "0b5c3d1e-1111-4222-8333-444455556666",
            Some("api auth middleware"),
            Some("/path/to/api"),
            "claude-sonnet",
            25 * MIN,
        ),
        conv(
            AgentKind::Hermes,
            "20260101_000000_0a0b0c0d",
            None,
            None,
            "hermes-default",
            2 * HOUR,
        ),
        conv(
            AgentKind::Opencode,
            "ses_2b8f0c1a9ffeQx1",
            Some("fix flaky deploy test"),
            Some("/path/to/deploy"),
            "gpt-codex",
            5 * HOUR,
        ),
        conv(
            AgentKind::Pi,
            "7f1e2d3c-0000-4111-8222-933344445555",
            Some("weekly tasks"),
            Some("/path/to/notes"),
            "qwen-coder",
            DAY,
        ),
        conv(
            AgentKind::Claude,
            "9e8d7c6b-aaaa-4bbb-8ccc-ddddeeeeffff",
            Some("rate limits"),
            Some("/path/to/api"),
            "claude-opus",
            3 * DAY,
        ),
    ];
    let talk: [&[(&str, &str)]; 5] = [
        &[
            ("user", "Add token checks to the auth middleware"),
            (
                "assistant",
                "I read the middleware; the token is never verified.",
            ),
            ("user", "Verify it and add a test"),
            ("assistant", "Token checks are in. Tests pass."),
        ],
        &[
            ("user", "save this link for the reading list"),
            ("assistant", "Saved to the reading list."),
            ("user", "and remind me on friday"),
        ],
        &[
            ("user", "The deploy test fails one run in five"),
            ("assistant", "It races the health check. I added a wait."),
        ],
        &[
            ("user", "Summarize the open tasks"),
            ("assistant", "Three tasks are open; one is due today."),
        ],
        &[
            ("user", "Why do we hit the rate limit?"),
            ("assistant", "Retries do not back off."),
        ],
    ];
    for (c, msgs) in out.iter_mut().zip(talk) {
        let at = c.last_active;
        for (role, text) in msgs {
            c.push(role, text, None);
        }
        c.last_active = at;
    }
    out[1].channel = Some("telegram · Phone".to_owned());
    out
}

/// `n` invented conversations for History's demo, screenshots and the large-fixture
/// tests (`--fake`): every agent, a handful of projects, Hermes on Telegram and in
/// its TUI, spread over the weeks before [`crate::fake::FAKE_NOW`]. Deterministic;
/// the newest is 90 minutes old, outside the default live window, so the other
/// modes' default lists are unchanged.
pub fn history_sample(n: usize) -> Vec<Conversation> {
    use crate::fake::FAKE_NOW;
    const MIN: i64 = 60;
    const TITLES: [&str; 24] = [
        "worktree store review",
        "token checks in the middleware",
        "flaky deploy test",
        "retry with backoff",
        "release notes draft",
        "schema migration plan",
        "warm the cache on start",
        "login redirect loop",
        "weekly tasks",
        "reading list",
        "packing list for the trip",
        "split the config loader",
        "uploader retries",
        "cli help text",
        "parser benchmark",
        "triage open issues",
        "dependency upgrades",
        "dark theme colors",
        "router pairing",
        "sketch the v2 routes",
        "log rotation",
        "backup script",
        "standup notes",
        "grocery list",
    ];
    const PROJECTS: [Option<&str>; 7] = [
        Some("/path/to/api"),
        Some("/path/to/deploy"),
        Some("/path/to/notes"),
        Some("/path/to/tools"),
        Some("/path/to/web"),
        Some("/path/to/infra"),
        None,
    ];
    const TALK: [(&str, &str); 6] = [
        (
            "Look at the failing step",
            "The step times out; the wait was too short.",
        ),
        (
            "Can you draft it?",
            "Drafted. Three sections, one open question.",
        ),
        (
            "Why is it slow?",
            "Each call opens a new connection. I pooled them.",
        ),
        (
            "Add a test for it",
            "Added. It fails before the fix and passes after.",
        ),
        (
            "Summarize what changed",
            "Two files: the loader and its tests.",
        ),
        ("What is left?", "One review comment, about naming."),
    ];
    // A small linear congruential generator: the same data on every run.
    let mut seed: u64 = 0x2545_f491;
    let mut next = move |m: u64| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % m.max(1)
    };
    let mut at = FAKE_NOW - 90 * MIN;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let (agent, model) = match next(10) {
            0..=3 => (AgentKind::Claude, ["claude-opus", "claude-sonnet"][i % 2]),
            4..=5 => (AgentKind::Opencode, ["gpt-codex", "qwen-coder"][i % 2]),
            6..=7 => (AgentKind::Hermes, "hermes-default"),
            _ => (AgentKind::Pi, "qwen-coder"),
        };
        let mut c = Conversation::new(agent, format!("h{i:05}-{:08x}", next(u64::from(u32::MAX))));
        let title = TITLES[usize::try_from(next(24)).unwrap_or(0)];
        c.title = Some(if i < TITLES.len() {
            title.to_owned()
        } else {
            format!("{title} ({})", i / TITLES.len() + 1)
        });
        c.model = Some(model.to_owned());
        let project = PROJECTS[usize::try_from(next(7)).unwrap_or(0)];
        if agent == AgentKind::Hermes {
            match next(3) {
                0 => c.channel = Some("telegram · Phone".to_owned()),
                1 => {
                    c.channel = Some("tui".to_owned());
                    c.cwd = project.map(str::to_owned);
                }
                _ => {
                    c.channel = Some("cli".to_owned());
                    c.cwd = project.map(str::to_owned);
                }
            }
        } else {
            c.cwd = Some(project.unwrap_or("/path/to/scratch").to_owned());
        }
        for k in 0..2 + next(2) {
            let (q, a) =
                TALK[usize::try_from((u64::try_from(i).unwrap_or(0) + k) % 6).unwrap_or(0)];
            c.push("user", q, None);
            c.push("assistant", a, None);
        }
        c.messages = u32::try_from(4 + next(110)).unwrap_or(4);
        c.started_at = Some(at - i64::try_from(10 + next(170)).unwrap_or(10) * MIN);
        c.last_active = Some(at);
        out.push(c);
        // Busy days and quiet ones: steps of 20 minutes to most of a day.
        let span = if next(5) == 0 { 1500 } else { 500 };
        at -= i64::try_from(20 + next(span)).unwrap_or(20) * MIN;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_history_sample_is_invented_varied_and_stable() {
        let a = history_sample(60);
        assert_eq!(a, history_sample(60), "deterministic");
        assert_eq!(a.len(), 60);
        let newest = a.iter().filter_map(|c| c.last_active).max().expect("times");
        assert!(
            crate::fake::FAKE_NOW - newest >= 90 * 60,
            "outside the live window"
        );
        for agent in AgentKind::ALL {
            assert!(a.iter().any(|c| c.agent == agent), "{agent:?}");
        }
        assert!(
            a.iter()
                .any(|c| c.channel.as_deref() == Some("telegram · Phone"))
        );
        for c in &a {
            for dir in c.cwd.iter() {
                assert!(dir.starts_with("/path/to/"), "{dir}");
            }
            assert!(c.started_at <= c.last_active);
        }
        let big = history_sample(1200);
        let mut ids: Vec<_> = big.iter().map(|c| c.id.clone()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 1200, "ids are unique");
    }

    #[test]
    fn push_keeps_the_newest_five_and_the_first_prompt() {
        let mut c = Conversation::new(AgentKind::Claude, "u");
        for i in 0..7 {
            c.push(
                if i % 2 == 0 { "user" } else { "assistant" },
                &format!("m{i}"),
                Some(i),
            );
        }
        c.push("user", "   ", None);
        assert_eq!(c.messages, 7);
        assert_eq!(c.first_prompt.as_deref(), Some("m0"));
        let texts: Vec<&str> = c.preview.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, ["m2", "m3", "m4", "m5", "m6"]);
        assert_eq!((c.started_at, c.last_active), (Some(0), Some(6)));
    }

    /// A long message keeps its head and how it ends; a short one only itself. A
    /// cached row from before tails existed reads back with none, which is why the
    /// cache's version went up: such a row is dropped, never served as complete.
    #[test]
    fn push_keeps_a_long_messages_head_and_tail() {
        let mut c = Conversation::new(AgentKind::Claude, "u");
        let long = format!(
            "{} Outcome: all 42 pass. Push it?",
            "preamble word ".repeat(40)
        );
        c.push("assistant", &long, None);
        c.push("assistant", "short", None);
        let [m, short] = &c.preview[..] else {
            panic!("{:?}", c.preview);
        };
        assert!(m.text.starts_with("preamble") && m.text.ends_with('…'));
        assert_eq!(m.text.chars().count(), text::PREVIEW_CHARS);
        let tail = m.tail.as_deref().expect("a tail");
        assert!(tail.ends_with("Outcome: all 42 pass. Push it?"), "{tail}");
        assert!(tail.chars().count() <= text::PREVIEW_CHARS);
        assert_eq!(short.tail, None);
        let old: Message =
            serde_json::from_str(r#"{"role":"assistant","text":"x"}"#).expect("an old row");
        assert_eq!(old.tail, None);
        let back: Message =
            serde_json::from_str(&serde_json::to_string(m).expect("json")).expect("row");
        assert_eq!(&back, m);
    }

    #[test]
    fn names_projects_and_resume_commands() {
        let mut c = Conversation::new(AgentKind::Hermes, "local-1");
        assert_eq!(c.name(), "local-1");
        assert_eq!(c.project(), HERMES_NO_PROJECT);
        c.first_prompt = Some("look at this link".into());
        assert_eq!(c.name(), "look at this link");
        c.title = Some("Release notes".into());
        assert_eq!(c.name(), "Release notes");
        c.cwd = Some("/path/to/project/sub".into());
        assert_eq!(c.project(), "sub");
        c.git_root = Some("/path/to/project/".into());
        assert_eq!(c.project(), "project");
        assert_eq!(c.resume(), ["hermes", "--resume", "local-1"]);

        let mut p = Conversation::new(AgentKind::Pi, "abc");
        assert_eq!(p.project(), NO_PROJECT);
        p.file = Some("/path/to/s.jsonl".into());
        assert_eq!(p.resume(), ["pi", "--session", "/path/to/s.jsonl"]);
        assert_eq!(
            Conversation::new(AgentKind::Opencode, "ses_1").resume(),
            ["opencode", "--session", "ses_1"]
        );
        assert_eq!(
            Conversation::new(AgentKind::Claude, "u").resume(),
            ["claude", "--resume", "u"]
        );
    }

    #[test]
    fn items_carry_what_the_portal_and_resume_need() {
        let mut c = Conversation::new(AgentKind::Claude, "u-1");
        c.title = Some("auth middleware".into());
        c.cwd = Some("/path/to/api".into());
        c.model = Some("model-a".into());
        c.last_active = Some(100);
        let item = c.to_item(&HostId::new("h"), Profile::Work);
        assert_eq!(item.id.as_str(), "conversation:h:claude/u-1");
        assert_eq!(item.name, "auth middleware");
        assert_eq!(item.changed_at, Some(100));
        assert_eq!(item.profile, Profile::Work);
        match item.detail {
            Detail::Conversation {
                program,
                session,
                cwd,
                project,
                model,
                resume,
                ..
            } => {
                assert_eq!(program, "claude");
                assert_eq!(session.as_deref(), Some("u-1"));
                assert_eq!(cwd.as_deref(), Some("/path/to/api"));
                assert_eq!(project.as_deref(), Some("api"));
                assert_eq!(model.as_deref(), Some("model-a"));
                assert_eq!(resume, ["claude", "--resume", "u-1"]);
            }
            other => panic!("not a conversation: {other:?}"),
        }
    }

    #[test]
    fn a_live_agent_and_its_conversation_are_one_item() {
        let h = HostId::new("h");
        let conv =
            |id: &str| Conversation::new(AgentKind::Claude, id).to_item(&h, Profile::Personal);
        let pane = ItemId::on_host(EntityKind::Pane, &h, "tmux/%3");
        let agent = ItemId::on_host(EntityKind::Agent, &h, "tmux:%3");
        let pane_item = Item::new(
            pane.clone(),
            "%3",
            h.clone(),
            Profile::Personal,
            Detail::pane(None, None),
        );
        let live = |session: &str| Live {
            program: "claude".into(),
            session: session.into(),
            agent: agent.clone(),
            pane: Some(pane.clone()),
            state: Some(State::Working),
        };

        // No agent item: the conversation takes the pane and the state.
        let mut items = vec![conv("a"), conv("b"), pane_item.clone()];
        merge_live(&mut items, &[live("a")]);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].state, Some(State::Working));
        assert!(
            matches!(&items[0].detail, Detail::Conversation { pane: Some(p), .. } if *p == pane)
        );
        assert_eq!(items[1].state, None);

        // An agent item: the conversation folds into it.
        let agent_item = Item::new(
            agent.clone(),
            "claude",
            h.clone(),
            Profile::Personal,
            Detail::Agent {
                program: "claude".into(),
                message: None,
                name: None,
                name_set: false,
            },
        );
        let mut items = vec![conv("a"), conv("b"), agent_item];
        merge_live(&mut items, &[live("a")]);
        let names: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(names, ["conversation:h:claude/b", "agent:h:tmux:%3"]);

        // A pane that is gone is not live here: the conversation stays saved.
        let mut items = vec![conv("a")];
        merge_live(&mut items, &[live("a")]);
        assert_eq!(items[0].state, None);
        assert!(matches!(
            &items[0].detail,
            Detail::Conversation { pane: None, .. }
        ));

        // No pane known (a Hermes session with no launch record): the agent still
        // runs, so the conversation takes its state, with no pane.
        let mut items = vec![conv("a")];
        let no_pane = Live {
            pane: None,
            ..live("a")
        };
        merge_live(&mut items, &[no_pane]);
        assert_eq!(items[0].state, Some(State::Working));

        // Rex: the status names the block, the adapter's pane id has the session too.
        // The conversation takes the adapter's pane.
        let rex_pane = ItemId::on_host(EntityKind::Pane, &h, "rex/session:s1/block:b1");
        let mut items = vec![
            conv("a"),
            Item {
                id: rex_pane.clone(),
                ..pane_item.clone()
            },
        ];
        let in_rex = Live {
            pane: Some(ItemId::on_host(EntityKind::Pane, &h, "rex/block:b1")),
            ..live("a")
        };
        merge_live(&mut items, &[in_rex]);
        assert_eq!(items[0].state, Some(State::Working));
        assert!(
            matches!(&items[0].detail, Detail::Conversation { pane: Some(p), .. } if *p == rex_pane)
        );
    }

    #[test]
    fn stores_default_under_home() {
        let s = Stores::under(Path::new("/home/user"), None);
        assert_eq!(s.claude, Path::new("/home/user/.claude/projects"));
        assert_eq!(s.pi, Path::new("/home/user/.pi/agent/sessions"));
        assert_eq!(
            s.opencode_db,
            Path::new("/home/user/.local/share/opencode/opencode.db")
        );
        assert_eq!(s.hermes_db, Path::new("/home/user/.hermes/state.db"));
        let s = Stores::under(Path::new("/home/user"), Some(Path::new("/data")));
        assert_eq!(s.opencode_db, Path::new("/data/opencode/opencode.db"));
    }
}
