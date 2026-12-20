//! `tde conversation`: saved agent conversations (decisions 13, 18, 29).
//!
//! - `ls` lists the conversations of claude, pi, opencode and Hermes, newest first,
//!   grouped by project.
//! - `show` prints one: title, age, model, directory, channel and the last messages.
//! - `resume` opens it again in a new pane in its directory, through the
//!   multiplexer tde runs in.
//! - `cache` prints where the metadata cache is; `--clear` deletes it.
//!
//! The portal and `tde snapshot` list the same conversations through [`add`].

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, bail};
use clap::{Args, Subcommand};
use serde_json::{Value, json};
use tde_adapters::conversations::{
    self, AgentKind, Cache, Conversation, Conversations, Live, Stores, cache, transcript,
};
use tde_adapters::mux::{Launched, shell_line};
use tde_adapters::{LocalHost, SystemRunner};
use tde_core::{Config, Detail, EntityKind, HostId, Item, ItemId, MuxActions, Profile, Target};
use tde_store::hermes::{Launch, Launches};
use tde_store::{Panes, Statuses};

use crate::{Local, emit, local, unix_now};

#[derive(Debug, Subcommand)]
pub enum ConversationCommand {
    /// List saved conversations, newest first, grouped by project.
    Ls(LsArgs),
    /// Show one conversation: its details and its last messages.
    Show(ShowArgs),
    /// Resume a conversation in a new pane in its directory.
    Resume(ResumeArgs),
    /// Print where the metadata cache is, or delete it with --clear.
    Cache(CacheArgs),
}

#[derive(Debug, Args)]
pub struct LsArgs {
    /// Only this agent's conversations.
    #[arg(long, value_enum)]
    agent: Option<AgentArg>,
    /// Also list Hermes cron and subagent sessions, hidden by default.
    #[arg(long)]
    all: bool,
    /// Print JSON, with each conversation's preview.
    #[arg(long)]
    json: bool,
    /// List the built-in sample conversations instead of this machine's.
    #[arg(long)]
    fake: bool,
}

#[derive(Debug, Args)]
pub struct ShowArgs {
    /// The conversation: its id, a unique prefix of it, or its item id.
    id: String,
    /// Print JSON.
    #[arg(long)]
    json: bool,
    /// Show one of the built-in sample conversations instead.
    #[arg(long)]
    fake: bool,
}

#[derive(Debug, Args)]
pub struct ResumeArgs {
    /// The conversation: its id, a unique prefix of it, or its item id.
    id: String,
    /// Print the command and directory instead of opening a pane.
    #[arg(long)]
    print: bool,
}

#[derive(Debug, Args)]
pub struct CacheArgs {
    /// Delete the cache. It is rebuilt on the next read.
    #[arg(long)]
    clear: bool,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum AgentArg {
    Claude,
    Pi,
    Opencode,
    Hermes,
}

impl From<AgentArg> for AgentKind {
    fn from(a: AgentArg) -> Self {
        match a {
            AgentArg::Claude => Self::Claude,
            AgentArg::Pi => Self::Pi,
            AgentArg::Opencode => Self::Opencode,
            AgentArg::Hermes => Self::Hermes,
        }
    }
}

pub fn run(cmd: &ConversationCommand, config_path: &std::path::Path) -> Result<ExitCode> {
    match cmd {
        ConversationCommand::Ls(args) => ls(args),
        ConversationCommand::Show(args) => show(args),
        ConversationCommand::Resume(args) => resume(args, config_path),
        ConversationCommand::Cache(args) => cache_cmd(args),
    }
}

/// `meta.db` in tde's cache directory ([`tde_core::paths::cache_dir`]).
pub(crate) fn cache_path() -> Option<PathBuf> {
    tde_core::paths::cache_dir().map(|d| d.join("meta.db"))
}

/// The home directory, where conversations with no directory resume.
pub(crate) fn home() -> Option<String> {
    dirs::home_dir().map(|h| h.display().to_string())
}

/// The agents' stores under this user's home.
pub(crate) fn stores() -> Option<Stores> {
    let data = std::env::var_os("XDG_DATA_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from);
    dirs::home_dir().map(|h| Stores::under(&h, data.as_deref()))
}

/// The names of running agents' sessions ([`crate::nav::name_agents`]),
/// read from the agents' own stores through the metadata cache, so a long
/// transcript is read only from where the last read stopped.
pub(crate) struct SessionNames {
    stores: Option<Stores>,
    cache: Cache,
}

impl SessionNames {
    /// This user's stores and the cache, opened once for the process: a nav asks on
    /// every snapshot, and the cache's connection need not be opened again each
    /// time. With no cache, each read is whole.
    pub(crate) fn shared() -> &'static Self {
        static NAMES: std::sync::OnceLock<SessionNames> = std::sync::OnceLock::new();
        NAMES.get_or_init(|| Self {
            stores: stores(),
            cache: cache_path()
                .and_then(|p| Cache::open(&p).ok())
                .unwrap_or_else(Cache::none),
        })
    }

    /// The name of `program`'s session `session` ([`conversations::session_name`]).
    pub(crate) fn get(&self, program: &str, session: &str) -> Option<conversations::SessionName> {
        conversations::session_name(self.stores.as_ref()?, &self.cache, program, session)
    }
}

/// What History's export needs to know about one saved conversation.
#[derive(Debug, Clone)]
struct Exportable {
    agent: AgentKind,
    session: String,
    header: transcript::Header,
    resume: Vec<String>,
    said: Vec<tde_core::Said>,
}

/// History's export: the conversation as markdown, read whole from the agent's own
/// store (never written to). With no store (`--fake`) it is the conversation's
/// preview, which says so.
#[derive(Debug)]
pub struct Exporter {
    stores: Option<Stores>,
    guarded: Vec<(AgentKind, PathBuf)>,
    rows: std::collections::HashMap<ItemId, Exportable>,
}

impl Exporter {
    /// The exporter for the conversations among `items`, reading `stores` when
    /// `read` (not `--fake`). The agents' homes under `stores` are guarded either
    /// way: a sample export typed into `~/.claude` is refused too.
    pub fn of(items: &[Item], stores: Option<Stores>, read: bool) -> Self {
        let mut rows = std::collections::HashMap::new();
        for item in items {
            let Detail::Conversation {
                program,
                session,
                cwd,
                project,
                model,
                started_at,
                last,
                resume,
                ..
            } = &item.detail
            else {
                continue;
            };
            let Some(agent) = AgentKind::from_name(program) else {
                continue;
            };
            // Every saved conversation has its agent's id; the sample data's own
            // live ones do not, and the id of the item stands in.
            let session = session.clone().unwrap_or_else(|| {
                item.id
                    .as_str()
                    .rsplit('/')
                    .next()
                    .unwrap_or_default()
                    .to_owned()
            });
            let started = started_at.map(|t| {
                let at = tde_core::daterange::from_epoch(&tde_core::daterange::FixedZone(0), t);
                format!(
                    "{:04}-{:02}-{:02} {} UTC",
                    at.date.year(),
                    at.date.month(),
                    at.date.day(),
                    at.clock()
                )
            });
            rows.insert(
                item.id.clone(),
                Exportable {
                    agent,
                    session: session.clone(),
                    header: transcript::Header {
                        name: item.name.clone(),
                        agent: program.clone(),
                        id: session.clone(),
                        project: project
                            .clone()
                            .filter(|p| !tde_core::history::is_no_project(Some(p))),
                        model: model.clone(),
                        directory: cwd.clone(),
                        tags: Vec::new(),
                        started,
                    },
                    resume: resume.clone(),
                    said: last.clone(),
                },
            );
        }
        // Each agent's home, and each store folder on its own: one linked onto
        // another disk resolves somewhere its home does not.
        let guarded = stores.as_ref().map(guarded).unwrap_or_default();
        Self {
            stores: stores.filter(|_| read),
            guarded,
            rows,
        }
    }
}

impl tde_tui::Exporter for Exporter {
    fn store_of(&self, path: &Path) -> Option<String> {
        // Each guarded folder as written and as resolved: a home that is a link (or
        // a store folder linked onto another disk) matches either way.
        self.guarded.iter().find_map(|(agent, dir)| {
            let real = tde_core::paths::resolve(dir);
            let inside = path.starts_with(dir) || real.is_ok_and(|r| path.starts_with(r));
            inside.then(|| agent.name().to_owned())
        })
    }

    fn markdown(&self, id: &ItemId, tags: &[String]) -> Result<String, String> {
        let Some(row) = self.rows.get(id) else {
            return Err("that conversation is not here".to_owned());
        };
        let mut header = row.header.clone();
        header.tags = tags.to_vec();
        let Some(stores) = &self.stores else {
            // Sample data: there is no store, so the preview is all there is.
            let turns: Vec<transcript::Turn> = row
                .said
                .iter()
                .map(|m| transcript::Turn {
                    role: m.role.clone(),
                    text: m.text.clone(),
                    at: None,
                })
                .collect();
            return Ok(transcript::markdown(&header, &turns));
        };
        // A pi conversation resumes by its file: use it when it is one.
        let file = row
            .resume
            .last()
            .map(PathBuf::from)
            .filter(|p| p.is_absolute() && p.is_file());
        let turns = transcript::read(stores, row.agent, &row.session, file.as_deref())
            .map_err(|e| e.to_string())?;
        if turns.is_empty() {
            return Err("it has no messages to export".to_owned());
        }
        Ok(transcript::markdown(&header, &turns))
    }
}

/// What an export may not write into: each agent's home; its conversation store on
/// its own (it may be linked onto another disk); and where every link one level
/// down in a home, or in its `skills/`, really points (a stowed `~/.claude/agents`
/// or skill lives in a dotfiles repo, and the agent reads it from there). Listed
/// once, when the exporter is made; links deeper than that are not followed.
fn guarded(stores: &Stores) -> Vec<(AgentKind, PathBuf)> {
    let homes = stores.agent_homes(&opencode_config(stores));
    let mut g = homes.clone();
    // opencode's store folder is already its data home.
    g.push((AgentKind::Claude, stores.claude.clone()));
    g.push((AgentKind::Pi, stores.pi.clone()));
    for (agent, home) in &homes {
        for dir in [home.clone(), home.join("skills")] {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for e in entries.flatten() {
                let linked = e.file_type().is_ok_and(|t| t.is_symlink());
                if let (true, Ok(real)) = (linked, tde_core::paths::resolve(&e.path())) {
                    g.push((*agent, real));
                }
            }
        }
    }
    g
}

/// opencode's config folder: `$XDG_CONFIG_HOME/opencode`, else `~/.config/opencode`
/// under the home the stores are in.
fn opencode_config(stores: &Stores) -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| stores.claude.parent()?.parent().map(|h| h.join(".config")))
        .unwrap_or_default()
        .join("opencode")
}

/// Every source on this machine. A cache that cannot be opened is reported and
/// skipped: the lists still come, only slower.
fn source(host: HostId, all: bool, warn: &mut dyn FnMut(String)) -> Option<Conversations> {
    let stores = stores()?;
    let cache = match cache_path().map(|p| Cache::open(&p)) {
        Some(Ok(c)) => c,
        Some(Err(e)) => {
            warn(format!("conversation cache: {e}"));
            Cache::none()
        }
        None => Cache::none(),
    };
    Some(Conversations::local(
        host,
        Profile::Personal,
        cache,
        &stores,
        SystemRunner,
        all,
    ))
}

/// The saved conversations of `programs` only, as the nav links them to its done
/// and stalled agents ([`tde_tui::talk`]): no other store is read, and opencode's
/// command runs only when an opencode agent needs it. Problems go to `warn`.
pub(crate) fn talks(
    host: &HostId,
    programs: &std::collections::BTreeSet<String>,
    warn: &mut dyn FnMut(String),
) -> Vec<tde_tui::talk::Talk> {
    let Some(stores) = stores() else {
        return Vec::new();
    };
    let cache = match cache_path().map(|p| Cache::open(&p)) {
        Some(Ok(c)) => c,
        Some(Err(e)) => {
            warn(format!("conversation cache: {e}"));
            Cache::none()
        }
        None => Cache::none(),
    };
    let mut src = Conversations::new(host.clone(), Profile::Personal, cache);
    let wants = |a: AgentKind| programs.contains(a.name());
    if wants(AgentKind::Claude) {
        src = src.with(conversations::Claude::new(&stores.claude));
    }
    if wants(AgentKind::Pi) {
        src = src.with(conversations::Pi::new(&stores.pi));
    }
    if wants(AgentKind::Opencode) {
        src = src.with(conversations::Opencode::new(
            SystemRunner,
            &stores.opencode_db,
        ));
    }
    if wants(AgentKind::Hermes) {
        src = src.with(conversations::Hermes::new(&stores.hermes_db));
    }
    let (found, errors) = src.list();
    for e in errors {
        warn(e.to_string());
    }
    found.iter().map(talk_of).collect()
}

/// `t` with its answer kept as a store's read keeps it: its head, and its ending
/// when the head is not all of it. For the sample, whose answers are whole.
pub(crate) fn as_stored(mut t: tde_tui::talk::Talk) -> tde_tui::talk::Talk {
    let Some(said) = t.said.take() else {
        return t;
    };
    let mut c = Conversation::new(AgentKind::Claude, "");
    c.push("assistant", &said, None);
    let m = c.preview.pop();
    t.said = m.as_ref().map(|m| m.text.clone());
    t.said_tail = m.and_then(|m| m.tail);
    t
}

/// A conversation as the nav links it: its id, directories, age and last answer.
fn talk_of(c: &Conversation) -> tde_tui::talk::Talk {
    let last = c.preview.iter().rev().find(|m| m.role == "assistant");
    tde_tui::talk::Talk {
        program: c.agent.name().to_owned(),
        session: c.id.clone(),
        dirs: c.cwd.iter().chain(&c.git_root).cloned().collect(),
        last_active: c.last_active,
        said: last.map(|m| m.text.clone()),
        said_tail: last.and_then(|m| m.tail.clone()),
    }
}

fn local_host() -> Result<HostId> {
    Ok(LocalHost::new(SystemRunner, Profile::Personal).host_id()?)
}

/// Every conversation, with each failing source reported to stderr.
fn list(all: bool) -> Result<(HostId, Vec<Conversation>)> {
    let host = local_host()?;
    let mut warn = |w: String| eprintln!("tde: {w}");
    let Some(src) = source(host.clone(), all, &mut warn) else {
        return Ok((host, Vec::new()));
    };
    let (found, errors) = src.list();
    for e in errors {
        warn(e.to_string());
    }
    Ok((host, found))
}

/// The saved conversations as items, into `items` (the portal and the snapshot).
/// A conversation whose agent runs now in one of `items`' panes is folded into it
/// ([`conversations::merge_live`]), with the state `timeouts` give it (the configured
/// `status.stalled_after`). Problems go to `warn`.
pub(crate) fn add(
    items: &mut Vec<Item>,
    timeouts: tde_store::Timeouts,
    warn: &mut dyn FnMut(String),
) {
    let Some(host) = items
        .iter()
        .find(|i| matches!(i.detail, Detail::Host { local: true, .. }))
        .map(|i| i.host.clone())
    else {
        return;
    };
    let Some(src) = source(host.clone(), false, warn) else {
        return;
    };
    match tde_adapters::Adapter::snapshot(&src) {
        Ok(found) => items.extend(found),
        Err(e) => warn(e.to_string()),
    }
    for e in src.warnings() {
        warn(e.to_string());
    }
    match live(&host, timeouts) {
        Ok(live) => conversations::merge_live(items, &live),
        Err(e) => warn(format!("{e:#}")),
    }
}

/// What [`read`] found on `host`: the saved conversations, and the agents running
/// now, to merge into the items once the panes are known ([`merge`]).
#[derive(Debug, Clone, Default)]
pub(crate) struct Found {
    pub(crate) items: Vec<Item>,
    pub(crate) live: Vec<Live>,
    /// What could not be read; the rest still loads.
    pub(crate) warnings: Vec<String>,
}

/// [`add`]'s reads, on their own: for the portal, which reads them on a worker
/// while the panes are read on another.
pub(crate) fn read(host: &HostId, timeouts: tde_store::Timeouts) -> Found {
    let mut found = Found::default();
    let mut warn = |w: String| found.warnings.push(w);
    let Some(src) = source(host.clone(), false, &mut warn) else {
        return found;
    };
    let mut items = Vec::new();
    match tde_adapters::Adapter::snapshot(&src) {
        Ok(f) => items.extend(f),
        Err(e) => warn(e.to_string()),
    }
    for e in src.warnings() {
        warn(e.to_string());
    }
    let live = match live(host, timeouts) {
        Ok(live) => live,
        Err(e) => {
            warn(format!("{e:#}"));
            Vec::new()
        }
    };
    found.items = items;
    found.live = live;
    found
}

/// [`read`]'s conversations into `items`, the live ones on their panes.
pub(crate) fn merge(items: &mut Vec<Item>, found: &Found) {
    items.extend(found.items.iter().cloned());
    conversations::merge_live(items, &found.live);
}

/// The agents running now, from the last day of the event log: those with a
/// session id and a state other than ended.
fn live(host: &HostId, timeouts: tde_store::Timeouts) -> Result<Vec<Live>> {
    let dir = tde_store::state_dir()?;
    let events = tde_store::EventLog::new(&dir)
        .read_recent(1)
        .context("reading the event log")?;
    let mut statuses = Statuses::fold(&events);
    let launches = Launches::new(&dir)
        .read()
        .context("reading the launch record")?;
    tde_store::hermes::attach_panes(&mut statuses, &launches, &[]);
    Ok(live_of(host, &statuses, unix_now(), timeouts))
}

/// The live agents of `statuses` at `now`, each in the state `timeouts` give it.
fn live_of(
    host: &HostId,
    statuses: &Statuses,
    now: i64,
    timeouts: tde_store::Timeouts,
) -> Vec<Live> {
    statuses
        .iter()
        .filter(|(_, s)| !matches!(s.phase, tde_store::Phase::Ended))
        .filter_map(|(key, s)| {
            Some(Live {
                program: s.agent.clone(),
                session: s.session.clone()?,
                agent: Statuses::agent_id(host, key, s),
                pane: s
                    .pane
                    .key()
                    .map(|k| ItemId::on_host(EntityKind::Pane, host, &k.replacen(':', "/", 1))),
                state: Some(s.state(now, timeouts)),
            })
        })
        .collect()
}

/// Record a Hermes session tde started in a pane: its hooks carry no pane, so
/// this is how its events find the pane (decision 25).
pub(crate) fn record_launch(l: &Launched) {
    if l.program != AgentKind::Hermes.name() {
        return;
    }
    let Some((mux, key)) = l
        .pane
        .as_str()
        .rsplit_once(':')
        .and_then(|(_, k)| k.split_once('/'))
    else {
        return;
    };
    let mut pane = Panes::default();
    match mux {
        "tmux" => pane.tmux = Some(key.to_owned()),
        "rex" => pane.rex = Some(key.to_owned()),
        "zellij" => pane.zellij = Some(key.to_owned()),
        _ => return,
    }
    let launch = Launch {
        at: unix_now(),
        session: l.session.clone(),
        pane,
    };
    let recorded = tde_store::state_dir()
        .map_err(anyhow::Error::from)
        .and_then(|dir| Ok(Launches::new(&dir).append(&launch)?));
    if let Err(e) = recorded {
        eprintln!("tde: recording the Hermes launch: {e:#}");
    }
}

/// The sample conversations on the sample host, at the sample clock.
fn fake() -> (HostId, Vec<Conversation>, i64) {
    (
        HostId::new("host-a"),
        conversations::sample(),
        tde_adapters::fake::FAKE_NOW,
    )
}

fn ls(args: &LsArgs) -> Result<ExitCode> {
    let (host, mut found, now) = if args.fake {
        fake()
    } else {
        let (host, found) = list(args.all)?;
        (host, found, unix_now())
    };
    if let Some(agent) = args.agent {
        let agent = AgentKind::from(agent);
        found.retain(|c| c.agent == agent);
    }
    if args.json {
        let rows: Vec<Value> = found.iter().map(|c| to_json(c, &host)).collect();
        emit(&format!("{}\n", serde_json::to_string_pretty(&rows)?))?;
    } else {
        emit(&render_list(&found, now))?;
    }
    Ok(ExitCode::SUCCESS)
}

fn to_json(c: &Conversation, host: &HostId) -> Value {
    let mut v = serde_json::to_value(c).unwrap_or(Value::Null);
    if let Value::Object(map) = &mut v {
        map.insert("item".into(), json!(c.item_id(host).as_str()));
        map.insert("name".into(), json!(c.name()));
        map.insert("project".into(), json!(c.project()));
        map.insert("resume".into(), json!(c.resume()));
    }
    v
}

/// Grouped by project, the project with the newest conversation first.
fn render_list(found: &[Conversation], now: i64) -> String {
    let mut groups: BTreeMap<String, (usize, Vec<&Conversation>)> = BTreeMap::new();
    for (i, c) in found.iter().enumerate() {
        groups
            .entry(c.project())
            .or_insert((i, Vec::new()))
            .1
            .push(c);
    }
    let mut groups: Vec<_> = groups.into_iter().collect();
    groups.sort_by_key(|(_, (first, _))| *first);
    let mut out = String::new();
    for (project, (_, convs)) in groups {
        let _ = writeln!(out, "{project}");
        for c in convs {
            let age = c
                .last_active
                .map_or_else(|| "-".to_owned(), |at| age(now, at));
            let mut extra = Vec::new();
            if let Some(ch) = &c.channel {
                extra.push(ch.clone());
            }
            if let Some(m) = &c.model {
                extra.push(m.clone());
            }
            let extra = if extra.is_empty() {
                String::new()
            } else {
                format!("  ({})", extra.join(", "))
            };
            let _ = writeln!(
                out,
                "  {:<8} {:>4}  {}{extra}  {}",
                c.agent.name(),
                age,
                c.name(),
                c.id
            );
        }
    }
    out
}

/// A short age: `now`, `5m`, `3h`, `2d`, `6w`.
fn age(now: i64, at: i64) -> String {
    let s = (now - at).max(0);
    match s {
        0..60 => "now".to_owned(),
        60..3600 => format!("{}m", s / 60),
        3600..86_400 => format!("{}h", s / 3600),
        86_400..1_209_600 => format!("{}d", s / 86_400),
        _ => format!("{}w", s / 604_800),
    }
}

/// The one conversation `query` names: an item id, `<agent>/<id>`, an id, or a
/// unique prefix of an id.
fn find<'a>(found: &'a [Conversation], host: &HostId, query: &str) -> Result<&'a Conversation> {
    let exact: Vec<&Conversation> = found
        .iter()
        .filter(|c| {
            c.id == query
                || c.item_id(host).as_str() == query
                || format!("{}/{}", c.agent.name(), c.id) == query
        })
        .collect();
    let matches = if exact.is_empty() {
        found.iter().filter(|c| c.id.starts_with(query)).collect()
    } else {
        exact
    };
    match matches.as_slice() {
        [one] => Ok(one),
        [] => bail!("no saved conversation matches {query:?}"),
        many => bail!(
            "{query:?} matches {} conversations: {}",
            many.len(),
            many.iter()
                .take(5)
                .map(|c| format!("{}/{}", c.agent.name(), c.id))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn show(args: &ShowArgs) -> Result<ExitCode> {
    let (host, found, now) = if args.fake {
        fake()
    } else {
        let (host, found) = list(true)?;
        (host, found, unix_now())
    };
    let c = find(&found, &host, &args.id)?;
    if args.json {
        emit(&format!(
            "{}\n",
            serde_json::to_string_pretty(&to_json(c, &host))?
        ))?;
    } else {
        emit(&render_one(c, now))?;
    }
    Ok(ExitCode::SUCCESS)
}

fn render_one(c: &Conversation, now: i64) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{}", c.name());
    let mut field = |k: &str, v: Option<String>| {
        if let Some(v) = v {
            let _ = writeln!(out, "  {k:<9} {v}");
        }
    };
    field("agent", Some(c.agent.name().to_owned()));
    field("id", Some(c.id.clone()));
    field("age", c.last_active.map(|at| age(now, at)));
    field("project", Some(c.project()));
    field("cwd", c.cwd.clone());
    field("branch", c.git_branch.clone());
    field("model", c.model.clone());
    field("channel", c.channel.clone());
    field("messages", Some(c.messages.to_string()));
    field("resume", Some(shell_line(&c.resume())));
    if !c.preview.is_empty() {
        let _ = writeln!(out);
        for m in &c.preview {
            let _ = writeln!(out, "  {:<9} {}", m.role, m.text);
        }
    }
    out
}

fn resume(args: &ResumeArgs, config_path: &std::path::Path) -> Result<ExitCode> {
    let (host, found) = list(true)?;
    let c = find(&found, &host, &args.id)?;
    let dir = c
        .cwd
        .clone()
        .or_else(home)
        .unwrap_or_else(|| ".".to_owned());
    if args.print {
        emit(&format!(
            "cd {} && {}\n",
            shell_line(&[dir]),
            shell_line(&c.resume())
        ))?;
        return Ok(ExitCode::SUCCESS);
    }
    let config = Config::load_from(config_path)?;
    let Local {
        mut items,
        current,
        mux,
    } = local(&config)?;
    let Some(mux) = mux else {
        bail!(
            "no multiplexer to open a pane in; run it yourself:\n  cd {} && {}",
            shell_line(&[dir]),
            shell_line(&c.resume())
        );
    };
    let item = c.to_item(&host, Profile::Personal);
    let target = Target {
        id: item.id.clone(),
        name: item.name.clone(),
        path: c.cwd.clone(),
    };
    items.push(item);
    let cwd = std::env::current_dir().map_or_else(|_| ".".to_owned(), |d| d.display().to_string());
    let mut bridge = crate::lineage::bridge(mux, &items, cwd)
        .with_home(home())
        .with_current(current)
        .on_launch(record_launch);
    let switched = bridge
        .switch(&target)
        .with_context(|| format!("resuming {}", c.name()))?;
    crate::attach::finish(switched)
}

fn cache_cmd(args: &CacheArgs) -> Result<ExitCode> {
    let Some(path) = cache_path() else {
        bail!("no cache directory: set XDG_CACHE_HOME or HOME");
    };
    if args.clear {
        let found = cache::delete(&path).with_context(|| format!("deleting {}", path.display()))?;
        emit(&format!(
            "{} {}\n",
            if found { "deleted" } else { "no cache at" },
            path.display()
        ))?;
    } else {
        emit(&format!("{}\n", path.display()))?;
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_talk_carries_the_last_assistant_message_and_both_directories() {
        let mut c = Conversation::new(AgentKind::Claude, "s-1");
        c.cwd = Some("/path/to/project/sub".into());
        c.git_root = Some("/path/to/project".into());
        c.push("user", "Fix the test", Some(10));
        c.push("assistant", "Fixed it.", Some(20));
        c.push("user", "Thanks", Some(30));
        let t = talk_of(&c);
        assert_eq!(t.program, "claude");
        assert_eq!(t.session, "s-1");
        assert_eq!(t.dirs, ["/path/to/project/sub", "/path/to/project"]);
        assert_eq!(t.last_active, Some(30));
        assert_eq!(t.said.as_deref(), Some("Fixed it."));
        assert_eq!(t.said_tail, None, "short: no tail");
    }

    /// A long answer reaches the nav with its ending, and the sample's answers are
    /// cut as a store's read would cut them.
    #[test]
    fn a_talk_carries_a_long_answers_ending() {
        let mut c = Conversation::new(AgentKind::Opencode, "s-2");
        c.push(
            "assistant",
            &format!("{}Should I push?", "Step done. ".repeat(40)),
            None,
        );
        let t = talk_of(&c);
        assert!(t.said.as_deref().is_some_and(|s| s.ends_with('…')));
        assert!(
            t.said_tail
                .as_deref()
                .is_some_and(|s| s.ends_with("Should I push?"))
        );
        let (_, talks) = tde_tui::talk::sample(0);
        let stored: Vec<_> = talks.into_iter().map(as_stored).collect();
        // Every answer the sample has is long; one conversation has said nothing.
        for t in stored.iter().filter(|t| t.said.is_some()) {
            assert!(
                t.said_tail.is_some(),
                "the sample's answers are long: {t:?}"
            );
        }
        assert!(
            stored[0]
                .said_tail
                .as_deref()
                .is_some_and(|s| s.contains("Outcome"))
        );
        assert!(
            stored[1]
                .said_tail
                .as_deref()
                .is_some_and(|s| s.ends_with('?'))
        );
    }

    /// A History portal over the sample conversations, exporting with the real
    /// exporter guarding the agents' homes under `root`, files to `root/exports`.
    #[cfg(unix)]
    fn guarded_portal(root: &Path) -> tde_tui::Portal {
        use tde_adapters::Adapter as _;
        let host = HostId::new("host-a");
        let mut items = tde_adapters::Fake::mockup().snapshot().expect("snapshot");
        items.extend(
            conversations::history_sample(4)
                .iter()
                .map(|c| c.to_item(&host, Profile::Personal)),
        );
        let exporter = Exporter::of(&items, Some(Stores::under(root, None)), false);
        let g = tde_core::Graph::build(items).expect("graph");
        let entries =
            tde_tui::Entries::build(&g.view(tde_core::ProfileFilter::only(Profile::Personal)));
        tde_tui::Portal::new(entries, tde_adapters::fake::FAKE_NOW)
            .with_exporter(exporter, root.join("exports"))
            .with_mode(tde_tui::Mode::History)
            .with_normal_start()
    }

    #[cfg(unix)]
    fn export_to(p: &mut tde_tui::Portal, path: &Path) -> String {
        use tde_tui::Key;
        p.handle(Key::Char('E'));
        p.handle(Key::Ctrl('u'));
        for c in path.display().to_string().chars() {
            p.handle(Key::Char(c));
        }
        p.handle(Key::Enter);
        assert!(p.overlay().is_none(), "{}: no card", path.display());
        p.flash().unwrap_or_default().to_owned()
    }

    /// The portal and the real exporter together, so the guard cannot drift from
    /// what the TUI tests imitate.
    #[cfg(unix)]
    #[test]
    fn the_portal_with_the_real_exporter_refuses_what_stowed_links_point_to() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!("tde-stowed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join(".claude");
        let dots = root.join("dotfiles");
        // A stowed `agents` folder and a stowed skill, as GNU stow leaves them.
        std::fs::create_dir_all(dots.join("agents")).expect("dir");
        std::fs::create_dir_all(dots.join("skills").join("review")).expect("dir");
        std::fs::write(dots.join("skills").join("review").join("SKILL.md"), "mine").expect("skill");
        std::fs::create_dir_all(home.join("skills")).expect("dir");
        symlink(dots.join("agents"), home.join("agents")).expect("link");
        symlink(
            dots.join("skills").join("review"),
            home.join("skills").join("review"),
        )
        .expect("link");
        let root = root.canonicalize().expect("real");
        let (home, dots) = (root.join(".claude"), root.join("dotfiles"));
        let mut p = guarded_portal(&root);
        const OWN: &str = "that is in claude's own files: pick another place";
        for target in [
            // Through the home, and the real folders typed directly.
            home.join("agents").join("evil.md"),
            dots.join("agents").join("direct.md"),
            home.join("skills").join("review").join("SKILL.md"),
            dots.join("skills").join("review").join("SKILL.md"),
            dots.join("skills").join("review").join("new.md"),
        ] {
            let flash = export_to(&mut p, &target);
            assert!(flash.ends_with(OWN), "{}: {flash}", target.display());
        }
        assert_eq!(
            std::fs::read_to_string(dots.join("skills").join("review").join("SKILL.md"))
                .expect("skill"),
            "mine"
        );
        assert!(!dots.join("agents").join("direct.md").exists());
        // `~/.claude/..` is the home's parent, not the home: allowed.
        let flash = export_to(&mut p, &home.join("..").join("notes.md"));
        assert!(flash.starts_with("exported to"), "{flash}");
        assert!(root.join("notes.md").exists());
        // An ordinary export still works.
        let flash = export_to(&mut p, &root.join("exports").join("plain.md"));
        assert!(flash.starts_with("exported to"), "{flash}");
        let _ = std::fs::remove_dir_all(&root);
    }

    fn conv(agent: AgentKind, id: &str, cwd: Option<&str>, at: i64) -> Conversation {
        let mut c = Conversation::new(agent, id);
        c.cwd = cwd.map(str::to_owned);
        c.last_active = Some(at);
        c.title = Some(format!("title {id}"));
        c
    }

    #[test]
    fn history_export_refuses_the_agents_whole_homes() {
        use tde_core::paths::resolve;
        use tde_tui::Exporter as _;
        // A scratch home; nothing in it exists until a test makes it.
        let root = std::env::temp_dir().join(format!("tde-store-of-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("home");
        let stores = Stores::under(&root, None);
        let ex = Exporter::of(&[], Some(stores.clone()), true);
        let of = |p: std::path::PathBuf| ex.store_of(&resolve(&p).expect("resolves"));
        // The whole home, not only the conversation folders: `~/.claude/CLAUDE.md`.
        assert_eq!(
            of(root.join(".claude").join("CLAUDE.md")).as_deref(),
            Some("claude")
        );
        assert_eq!(
            of(stores.claude.join("x").join("a.md")).as_deref(),
            Some("claude")
        );
        assert_eq!(of(root.join(".pi").join("notes.md")).as_deref(), Some("pi"));
        assert_eq!(
            of(root.join(".hermes").join("notes.md")).as_deref(),
            Some("hermes")
        );
        assert_eq!(
            of(root
                .join(".local")
                .join("share")
                .join("opencode")
                .join("a.md"))
            .as_deref(),
            Some("opencode")
        );
        assert_eq!(
            of(opencode_config(&stores).join("a.md")).as_deref(),
            Some("opencode")
        );
        assert_eq!(of(root.join("exports").join("a.md")), None);
        assert_eq!(
            of(root.join(".claude-notes.md")),
            None,
            "a prefix is not a home"
        );
        // `..` and an existing home resolve the same.
        std::fs::create_dir_all(root.join(".claude")).expect("dir");
        assert_eq!(
            of(root.join("nope").join("..").join(".claude").join("x.md")).as_deref(),
            Some("claude")
        );
        // A store folder linked onto another disk is guarded where it really is.
        #[cfg(unix)]
        {
            let disk = root.join("other-disk");
            std::fs::create_dir_all(disk.join("p")).expect("dir");
            std::fs::create_dir_all(root.join(".claude")).expect("dir");
            std::os::unix::fs::symlink(&disk, &stores.claude).expect("link");
            let ex = Exporter::of(&[], Some(stores.clone()), true);
            let real = resolve(&disk.join("p").join("x.md")).expect("ok");
            assert_eq!(ex.store_of(&real).as_deref(), Some("claude"));
        }
        // `--fake` reads no store but still guards the homes.
        let fake = Exporter::of(&[], Some(stores.clone()), false);
        assert_eq!(
            fake.store_of(&resolve(&root.join(".claude").join("CLAUDE.md")).expect("ok"))
                .as_deref(),
            Some("claude")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn history_export_reads_the_whole_store_and_falls_back_to_the_preview() {
        use tde_tui::Exporter as _;
        let host = HostId::new("host-a");
        let root = std::env::temp_dir().join(format!("tde-export-{}", std::process::id()));
        let dir = root.join(".claude").join("projects").join("-path-to-api");
        std::fs::create_dir_all(&dir).expect("dir");
        let text = concat!(
            r#"{"type":"user","message":{"role":"user","content":"line one\nline two"}}"#,
            "\n",
            r#"{"type":"assistant","message":{"role":"assistant","content":"done"}}"#,
            "\n",
        );
        std::fs::write(dir.join("abc.jsonl"), text).expect("write");
        let mut c = Conversation::new(AgentKind::Claude, "abc");
        c.title = Some("api auth".to_owned());
        c.cwd = Some("/path/to/api".to_owned());
        c.push("user", "only the preview", None);
        let item = c.to_item(&host, Profile::Personal);
        let stores = Stores::under(&root, None);
        let md = Exporter::of(std::slice::from_ref(&item), Some(stores), true)
            .markdown(&item.id, &["keep".to_owned()])
            .expect("exported");
        assert!(md.starts_with("# api auth\n"), "{md}");
        assert!(md.contains("- tags: keep"), "{md}");
        assert!(md.contains("line one\nline two"), "the whole message\n{md}");
        assert!(!md.contains("only the preview"), "{md}");
        // No store (`--fake`): the preview is what there is.
        let md = Exporter::of(std::slice::from_ref(&item), None, false)
            .markdown(&item.id, &[])
            .expect("exported");
        assert!(md.contains("only the preview"), "{md}");
        let missing = Exporter::of(&[], None, false).markdown(&item.id, &[]);
        assert!(missing.is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_live_conversations_state_uses_the_configured_stalled_after() {
        use tde_store::{Event, Panes, Source, Timeouts, signal::Signal};
        let ev = |at, signal| Event {
            at,
            agent: "claude".into(),
            event: String::new(),
            session: Some("s1".into()),
            pane: Panes {
                tmux: Some("%1".into()),
                ..Panes::default()
            },
            cwd: None,
            signal,
            source: Source::Hook,
        };
        let statuses = Statuses::fold(&[ev(0, Signal::Working)]);
        let host = HostId::new("host-a");
        let state = |stalled_after: i64| {
            let t = Timeouts {
                stalled_after,
                ..Timeouts::default()
            };
            live_of(&host, &statuses, 5 * 60, t)[0].state
        };
        // Five silent minutes: stalled for a 2m setting, working for the default 20m.
        assert_eq!(state(2 * 60), Some(tde_core::State::Stalled));
        assert_eq!(
            state(Timeouts::default().stalled_after),
            Some(tde_core::State::Working)
        );
    }

    #[test]
    fn lists_group_by_project_newest_first() {
        let found = [
            conv(AgentKind::Claude, "a", Some("/path/to/api"), 990),
            conv(AgentKind::Hermes, "tg", None, 900),
            conv(AgentKind::Pi, "b", Some("/path/to/api"), 100),
        ];
        let out = render_list(&found, 1000);
        assert_eq!(
            out,
            "api\n  claude    now  title a  a\n  pi        15m  title b  b\nHermes, no project\n  hermes     1m  title tg  tg\n"
        );
    }

    #[test]
    fn find_takes_ids_prefixes_and_item_ids() {
        let host = HostId::new("h");
        let found = [
            conv(AgentKind::Claude, "abc-1", None, 1),
            conv(AgentKind::Claude, "abc-2", None, 1),
            conv(AgentKind::Hermes, "xyz", None, 1),
        ];
        assert_eq!(find(&found, &host, "xy").expect("prefix").id, "xyz");
        assert_eq!(find(&found, &host, "abc-1").expect("id").id, "abc-1");
        assert_eq!(
            find(&found, &host, "conversation:h:claude/abc-2")
                .expect("item")
                .id,
            "abc-2"
        );
        assert!(find(&found, &host, "abc").is_err(), "ambiguous");
        assert!(find(&found, &host, "nope").is_err());
    }

    #[test]
    fn ages() {
        assert_eq!(age(100, 100), "now");
        assert_eq!(age(4000, 100), "1h");
        assert_eq!(age(100 + 3 * 86_400, 100), "3d");
        assert_eq!(age(100 + 30 * 86_400, 100), "4w");
    }
}
