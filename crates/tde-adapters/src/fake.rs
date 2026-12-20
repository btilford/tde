//! The portal mockup's data as an adapter, for tests, demos and the benchmark.
//!
//! It mirrors the shape of the mockup boards (four hosts, one down and one still
//! loading; an `api` project cloned on every host with three agents in different
//! states; saved conversations; bookmarks), plus a work-profile project on the local
//! host so the profile gate has something to keep out. Every path, host and remote is
//! a placeholder: `/path/to/...`, `host-a` to `host-d`, `example.com`.
//!
//! Like real per-host adapters, it reports the `api` project once per host, with a
//! different spelling of the remote on one of them; [`tde_core::Graph::build`] merges
//! the copies.

use std::collections::HashMap;

use tde_core::{
    Anchor, Check, CheckSource, CheckState, Detail, EntityKind, Graph, HostId, Item, ItemId,
    LinkKind, Plan, Profile, RefGroup, Reference, State, WorkItem, WorkItemSource,
};

use crate::{Adapter, AdapterError};

/// The "now" the fake data is relative to, in seconds since the Unix epoch. Fixed so
/// ages and orderings are the same on every run.
pub const FAKE_NOW: i64 = 1_800_000_000;

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// The mockup data, optionally padded with idle agents to benchmark size.
#[derive(Debug, Clone, Copy, Default)]
pub struct Fake {
    extra_agents: usize,
    nav: bool,
    card: bool,
}

/// The agent the nav and card samples show as stalled: the nav board's `pi review` in
/// `cli`, working but silent for 25 minutes.
pub const FAKE_STALLED_AGENT: &str = "agent:host-a:%12";

/// The agent the sample world has moved on by the time it is read again: `web`'s
/// claude, asking a new question ([`FAKE_MOVED_ON_MESSAGE`]). `tde portal --fake`'s
/// fresh read says so, so a reply to its old card shows the send guard's refusal.
pub const FAKE_MOVED_ON_AGENT: &str = "agent:host-a:%10";

/// What [`FAKE_MOVED_ON_AGENT`] asks when read again.
pub const FAKE_MOVED_ON_MESSAGE: &str = "clarify: Which branch should it go on?";

/// The agent of [`Fake::card`] whose host answers slowly: a fresh read of it takes a
/// moment, so the card shows `checking…`.
pub const FAKE_SLOW_AGENT: &str = "agent:host-a:%14";

impl Fake {
    /// Exactly the mockup data.
    pub const fn mockup() -> Self {
        Self {
            extra_agents: 0,
            nav: false,
            card: false,
        }
    }

    /// The mockup plus `n` idle agents, each in its own session and pane on `host-c`.
    /// For the benchmark, which needs portal-sized lists (the mockup shows 118 agents).
    pub const fn with_extra_agents(n: usize) -> Self {
        Self {
            extra_agents: n,
            nav: false,
            card: false,
        }
    }

    /// The mockup plus what the nav boards show beside it (SurfWorkspace,
    /// SurfNavRail): a second blocked agent with a question, a session with two
    /// agents, sessions with plain panes, and ages on the cached sessions. The
    /// refactor agent's message carries its block kind, as the status machine
    /// writes it, so its card has choices.
    pub const fn nav() -> Self {
        Self {
            extra_agents: 0,
            nav: true,
            card: false,
        }
    }

    /// The nav's data plus a deploy agent asking to run a long command, with an
    /// "allow for this session" choice: what the card screenshots need.
    pub const fn card() -> Self {
        Self {
            extra_agents: 0,
            nav: true,
            card: true,
        }
    }

    /// The one sample every `--fake` surface shows: the portal, the nav, the status
    /// bar, the context sidebar and the layouts. It is [`Fake::card`], the mockup with
    /// everything the nav boards and the card shots add, so the `N need you` count is
    /// the same on every surface and in every picture.
    pub const fn sample() -> Self {
        Self::card()
    }
}

impl Adapter for Fake {
    fn name(&self) -> &str {
        "fake"
    }

    fn snapshot(&self) -> Result<Vec<Item>, AdapterError> {
        let mut b = Builder::default();
        mockup(&mut b);
        if self.nav {
            nav(&mut b);
        }
        if self.card {
            card(&mut b);
            dash(&mut b);
        }
        if self.nav {
            titles(&mut b);
        }
        for i in 0..self.extra_agents {
            let wt = b.worktree_id("host-c", "/path/to/src/api");
            let name = format!("api-task-{i:03}");
            let s = b.session("host-c", "tmux", &name, &wt, State::Idle);
            let ago = i64::try_from(i).unwrap_or(i64::MAX).saturating_mul(MINUTE);
            b.agent_in(
                "host-c",
                &s,
                &format!("%{}", 100 + i),
                "/path/to/src/api",
                AgentRow {
                    program: "claude",
                    message: None,
                    state: State::Idle,
                    changed_at: FAKE_NOW.saturating_sub(ago),
                },
            );
        }
        Ok(b.items)
    }
}

/// Startup commands for the sample projects, by `(session name, directory)`: the
/// second session on the notes directory runs its own command, as a sesh session
/// would. `tde portal --fake` hands these to the portal, whose project preview shows
/// them (`runs gh dash`). Its recording multiplexer runs nothing, so it gets none.
pub fn sample_startups() -> crate::mux::Startups {
    [(
        ("reviews".to_owned(), "/path/to/src/notes".to_owned()),
        "gh dash".to_owned(),
    )]
    .into()
}

/// The sample's spawn lineage ([`tde_core::spawn`]), for the `lineage` lens under
/// `--fake`: a chain, infra spawned from api-docs-sync's agent pane and
/// billing-fix from infra; cli from web, inferred (the daemon read it from the
/// session's environment); and site-deploy, inferred too, from a session that has
/// since ended. The sample has no tmux server, so its rows keep no pid. Every
/// other session is at the top level.
pub fn sample_spawns() -> Vec<tde_core::spawn::Spawn> {
    use tde_core::spawn::{NodeKind, Spawn, SpawnParent};
    let row = |child: &str, session: Option<&str>, pane: Option<&str>| Spawn {
        host: "host-a".to_owned(),
        mux: Some(tde_core::MuxKind::Tmux),
        server_pid: None,
        child: NodeKind::Session,
        child_id: child.to_owned(),
        parent: SpawnParent {
            session: session.map(str::to_owned),
            pane: pane.map(str::to_owned),
            agent: None,
            name: None,
        },
        created_at: FAKE_NOW - HOUR,
        inferred: false,
    };
    vec![
        row("infra", None, Some("%3")),
        row("billing-fix", Some("infra"), None),
        Spawn {
            inferred: true,
            ..row("cli", Some("web"), None)
        },
        Spawn {
            inferred: true,
            ..row("site-deploy", Some("$98"), Some("%98"))
        },
    ]
}

/// Open history for the mockup, as `(item, visits, last visit)`: what a frecency
/// store would hold after a few days of use. The portal has no store yet (a later
/// story persists it), so demos and tests seed an in-memory one from this.
pub fn mockup_visits() -> Vec<(ItemId, u32, i64)> {
    let on = |kind, host: &str, key: &str| ItemId::on_host(kind, &HostId::new(host), key);
    let mut v = vec![
        (
            on(EntityKind::Session, "host-b", "rex/api-refactor"),
            12,
            FAKE_NOW - 2 * MINUTE,
        ),
        (
            on(EntityKind::Session, "host-a", "tmux/infra"),
            8,
            FAKE_NOW - HOUR,
        ),
        (
            on(EntityKind::Conversation, "host-a", "api auth middleware"),
            1,
            FAKE_NOW - 3 * DAY,
        ),
    ];
    if let Some(api) = ItemId::project("git@example.com:team/api.git") {
        v.push((api, 5, FAKE_NOW - DAY));
    }
    v
}

/// The mockup's work items as a [`WorkItemSource`], for `tde context --fake`.
///
/// Built from a graph: every work item there is found through the sessions,
/// worktrees and panes it `tracks`. The `api v2 routes` story has the content of the
/// SurfContextTabs board; any other work item has only its title, so the sidebar
/// shows the sections a sparse ticket has and no more.
#[derive(Debug, Clone, Default)]
pub struct FakeWork {
    by_anchor: HashMap<ItemId, WorkItem>,
    by_item: HashMap<ItemId, WorkItem>,
}

impl FakeWork {
    /// The work items of `graph`, by what they track and by their own id.
    pub fn new(graph: &Graph) -> Self {
        let mut by_anchor = HashMap::new();
        let mut by_item = HashMap::new();
        for item in graph.items().filter(|i| i.kind() == EntityKind::WorkItem) {
            let Detail::WorkItem { source, reference } = &item.detail else {
                continue;
            };
            let mut work = if reference == "Roadmap/Stories/api-v2" {
                api_v2()
            } else if let Some(w) = dash_work(reference) {
                w
            } else {
                WorkItem {
                    title: item.name.clone(),
                    meta: vec![source.clone()],
                    ..WorkItem::default()
                }
            };
            work.item = Some(item.id.clone());
            for l in item.links.iter().filter(|l| l.kind == LinkKind::Tracks) {
                by_anchor.insert(l.to.clone(), work.clone());
            }
            by_item.insert(item.id.clone(), work);
        }
        Self { by_anchor, by_item }
    }
}

impl WorkItemSource for FakeWork {
    fn lookup(&self, anchor: &Anchor) -> Option<WorkItem> {
        self.by_anchor.get(anchor.id()).cloned()
    }

    fn by_item(&self, item: &ItemId) -> Option<WorkItem> {
        self.by_item.get(item).cloned()
    }
}

/// The work items the dashboard sample adds ([`dash`]): a kind, a status and a size
/// each, and plan tasks on all but the one that has not started. Invented.
fn dash_work(reference: &str) -> Option<WorkItem> {
    let task = |t: &str| Check::new(t, CheckSource::Plan);
    let done = |t: &str| Check::new(t, CheckSource::Plan).ticked("claude", FAKE_NOW - HOUR);
    let plan = |kind: &str, name: &str, tasks: Vec<Check>| Plan {
        name: name.to_owned(),
        kind: kind.to_owned(),
        tasks,
    };
    let item = |title: &str, meta: &[&str], plans: Vec<Plan>| WorkItem {
        title: title.to_owned(),
        meta: meta.iter().map(|m| (*m).to_owned()).collect(),
        plans,
        ..WorkItem::default()
    };
    Some(match reference {
        "Roadmap/Stories/cli-ui-parity" => item(
            "cli: UI parity",
            &["story", "in-progress", "size L"],
            vec![plan(
                "plan",
                "Plans/cli-ui-parity.md",
                vec![
                    done("list every portal key"),
                    done("port the key table"),
                    task("check on the pi review pane").with_state(CheckState::Active),
                    task("match the empty states"),
                    task("screenshots at four widths"),
                ],
            )],
        ),
        "Roadmap/Stories/api-gateway-tests" => item(
            "api: gateway tests",
            &["story", "in-progress", "size M"],
            vec![plan(
                "plan",
                "Plans/api-gateway-tests.md",
                vec![
                    done("stub the upstream"),
                    task("cover the auth paths"),
                    task("run against stage"),
                    task("wire into CI"),
                ],
            )],
        ),
        "Handoffs/api-docs-sync" => item(
            "api: docs sync",
            &["handoff", "chore"],
            vec![plan(
                "handoff",
                "Handoffs/api-docs-sync.md",
                vec![done("regenerate the reference"), done("fix the dead links")],
            )],
        ),
        "Roadmap/Stories/api-ios-build" => item(
            "api: iOS build",
            &["story", "in-progress", "size S"],
            vec![plan(
                "plan",
                "Plans/api-ios-build.md",
                vec![
                    done("bump the SDK"),
                    task("fix the signing step"),
                    task("archive in CI"),
                ],
            )],
        ),
        "Roadmap/Stories/api-rate-limits" => {
            item("api rate limits", &["story", "ready", "size S"], Vec::new())
        }
        _ => return None,
    })
}

/// The SurfContextTabs story: three repos, ticket and plan checks, links in every
/// group. Ticks are minutes before [`FAKE_NOW`].
fn api_v2() -> WorkItem {
    let at = |m: i64| FAKE_NOW - m * MINUTE;
    let ticket = |t: &str| Check::new(t, CheckSource::Ticket);
    let plan = |t: &str| Check::new(t, CheckSource::Plan);
    WorkItem {
        item: None,
        title: "Move v1 handlers to v2 routes".to_owned(),
        meta: vec!["story".into(), "in-progress".into(), "size M".into()],
        parent: Some("API v2".to_owned()),
        description: Some(
            "Move every v1 handler under routes/v2, keep the public paths, and delete the \
             old handlers once the tests pass."
                .to_owned(),
        ),
        acceptance: vec![
            ticket("v2 router mounts v1 paths").ticked("claude", at(46)),
            ticket("tests moved, 14 pass"),
            ticket("bundle check runs clean")
                .with_state(CheckState::Active)
                .note("blocked on you"),
            ticket("docs pages cover v2").in_repo("docs"),
            ticket("gateway tests hit v2").in_repo("gateway"),
        ],
        plans: vec![
            Plan {
                name: "Plans/api-v2.md".to_owned(),
                kind: "plan".to_owned(),
                tasks: vec![
                    plan("move handlers into routes/v2").ticked("claude", at(52)),
                    plan("rename imports").ticked("claude", at(50)),
                    plan("old handlers deleted").ticked("claude", at(26)),
                    plan("update the docs site").in_repo("docs"),
                ],
            },
            Plan {
                name: "Handoffs/api-v2.md".to_owned(),
                kind: "handoff".to_owned(),
                tasks: vec![plan("open the MR with the media section")],
            },
        ],
        done: vec![
            Check::new("lint + clippy clean", CheckSource::Ticket).ticked("ci", at(4)),
            Check::new("no secrets (betterleaks)", CheckSource::Ticket).ticked("ci", at(4)),
            Check::new("changelog entry", CheckSource::Ticket),
            Check::new("MR approved", CheckSource::Ticket),
        ],
        notes: None,
        links: vec![
            Reference::new(RefGroup::Code, "MR !42 feat/api-v2")
                .detail("2h")
                .ok(true),
            Reference::new(RefGroup::Code, "pipeline #881")
                .detail("4m 12s")
                .ok(true),
            Reference::new(RefGroup::Code, "stack api-v2 › routes › docs").detail("2/3"),
            Reference::new(RefGroup::Environments, "local")
                .detail("localhost:3000")
                .ok(true),
            Reference::new(RefGroup::Environments, "stage")
                .detail("stage ↗")
                .ok(true),
            Reference::new(RefGroup::Environments, "prod")
                .detail("not deployed")
                .ok(false),
            Reference::new(RefGroup::Notes, "story Roadmap/Stories/api-v2"),
            Reference::new(RefGroup::Notes, "plan Plans/api-v2.md"),
            Reference::new(RefGroup::Notes, "handoff Handoffs/api-v2.md"),
            Reference::new(RefGroup::Elsewhere, "artifact API v2 diagram ↗"),
            Reference::new(RefGroup::Elsewhere, "doc API style guide ↗"),
        ],
        id: Some("API-142".to_owned()),
        origin: Some("from branch".to_owned()),
        ticket: fake_ticket().map(Box::new),
        ..WorkItem::default()
    }
}

/// The ticket-only sections of the fake story: custom fields in a card and a tab, a
/// comment and a blocker, as a ticket source would print them. Invented.
const FAKE_TICKET: &str = r#"{
  "id": "API-142",
  "relationships": {"blocked_by": [{"id": "API-139", "title": "gateway auth", "status": "review"}]},
  "comments": [{"author": "sam", "time": "2026-11-20", "body": "Routes look right, check the auth paths."}],
  "groups": [
    {"name": "schedule", "label": "Schedule", "position": 1},
    {"name": "review", "kind": "tab", "label": "Review", "position": 1, "sections": ["comments"]}
  ],
  "fields": [
    {"name": "component", "type": "enum", "position": 0, "label": "Component",
     "value": "routes", "options": ["routes", "auth", "docs"]},
    {"name": "estimate", "type": "int", "position": 1, "label": "Points", "value": 5, "group": "schedule"},
    {"name": "due", "type": "date", "position": 2, "label": "Due", "value": "2026-12-04", "group": "schedule"},
    {"name": "reviewer", "type": "string", "position": 3, "label": "Reviewer", "value": "sam", "group": "review"},
    {"name": "approved", "type": "enum", "position": 4, "label": "Approval", "value": "pending",
     "options": ["pending", "approved"], "group": "review"}
  ]
}"#;

fn fake_ticket() -> Option<tde_core::ticket::Ticket> {
    serde_json::from_str(FAKE_TICKET).ok()
}

/// The hook payloads an agent in the mockup's `api-refactor` pane sent, as Claude
/// Code sends them, one JSON object per line: what `tde context --fake` folds
/// into the Checks tab through the same path as real hooks. Line `n` is `n` minutes
/// apart, ending a minute before [`FAKE_NOW`].
pub const FAKE_TODO_HOOKS: &str = include_str!("fake-todos.jsonl");

/// The mockup pane [`FAKE_TODO_HOOKS`] ran in: the `rex` block of `api-refactor`.
pub const FAKE_TODO_PANE: &str = "1";

/// Collects items and hands out the ids it built them with. Everything is built in
/// the current `profile`, so the work tree is one switch rather than an argument on
/// every row.
struct Builder {
    items: Vec<Item>,
    profile: Profile,
}

impl Default for Builder {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            profile: Profile::Personal,
        }
    }
}

/// The agent half of a mockup row.
struct AgentRow<'a> {
    program: &'a str,
    message: Option<&'a str>,
    state: State,
    changed_at: i64,
}

impl Builder {
    fn push(&mut self, item: Item) -> ItemId {
        let id = item.id.clone();
        self.items.push(item);
        id
    }

    fn host(&mut self, name: &str, local: bool, state: State) -> ItemId {
        let h = HostId::new(name);
        self.push(
            Item::new(
                ItemId::host(&h),
                name,
                h,
                Profile::Personal,
                Detail::host(local),
            )
            .with_state(state),
        )
    }

    fn root(&mut self, host: &str, path: &str) -> ItemId {
        let h = HostId::new(host);
        self.push(Item::new(
            ItemId::on_host(EntityKind::Root, &h, path),
            path,
            h,
            self.profile,
            Detail::Root {
                path: path.to_owned(),
            },
        ))
    }

    fn project(&mut self, host: &str, name: &str, remote: &str, root: &ItemId) -> ItemId {
        let id = ItemId::project(remote).unwrap_or_else(|| {
            ItemId::local_project(&HostId::new(host), &format!("/path/to/src/{name}"))
        });
        self.push(
            Item::new(
                id,
                name,
                HostId::new(host),
                self.profile,
                Detail::Project {
                    remote: Some(remote.to_owned()),
                },
            )
            .child_of(root),
        )
    }

    fn local_project(&mut self, host: &str, name: &str, path: &str, root: &ItemId) -> ItemId {
        let h = HostId::new(host);
        self.push(
            Item::new(
                ItemId::local_project(&h, path),
                name,
                h,
                Profile::Personal,
                Detail::Project { remote: None },
            )
            .child_of(root),
        )
    }

    fn worktree_id(&self, host: &str, path: &str) -> ItemId {
        ItemId::on_host(EntityKind::Worktree, &HostId::new(host), path)
    }

    fn worktree(
        &mut self,
        host: &str,
        name: &str,
        path: &str,
        branch: &str,
        (ahead, changed): (u32, u32),
        project: &ItemId,
    ) -> ItemId {
        let id = self.worktree_id(host, path);
        self.push(
            Item::new(
                id,
                name,
                HostId::new(host),
                self.profile,
                Detail::Worktree {
                    path: path.to_owned(),
                    branch: Some(branch.to_owned()),
                    ahead,
                    behind: 0,
                    changed,
                },
            )
            .child_of(project),
        )
    }

    fn session(
        &mut self,
        host: &str,
        mux: &str,
        name: &str,
        parent: &ItemId,
        state: State,
    ) -> ItemId {
        let h = HostId::new(host);
        self.push(
            Item::new(
                ItemId::on_host(EntityKind::Session, &h, &format!("{mux}/{name}")),
                name,
                h,
                self.profile,
                Detail::Session {
                    mux: mux.to_owned(),
                    attached: false,
                    key: None,
                    server_started: None,
                },
            )
            .with_state(state)
            .child_of(parent),
        )
    }

    /// A pane in `session` running an agent. Returns the agent's id.
    fn agent_in(
        &mut self,
        host: &str,
        session: &ItemId,
        pane: &str,
        cwd: &str,
        row: AgentRow<'_>,
    ) -> ItemId {
        let AgentRow {
            program,
            message,
            state,
            changed_at,
        } = row;
        let h = HostId::new(host);
        let agent = self.push(
            Item::new(
                ItemId::on_host(EntityKind::Agent, &h, pane),
                program,
                h.clone(),
                self.profile,
                Detail::Agent {
                    program: program.to_owned(),
                    message: message.map(str::to_owned),
                    name: None,
                    name_set: false,
                },
            )
            .with_state(state)
            .changed_at(changed_at),
        );
        self.push(
            Item::new(
                ItemId::on_host(EntityKind::Pane, &h, pane),
                pane,
                h,
                self.profile,
                Detail::pane(Some(cwd), Some(program)),
            )
            .with_state(state)
            .changed_at(changed_at)
            .child_of(session)
            .link(LinkKind::Runs, &agent),
        );
        agent
    }

    /// A pane in `session` that runs no agent.
    fn pane(
        &mut self,
        host: &str,
        session: &ItemId,
        pane: &str,
        cwd: &str,
        command: &str,
        at: i64,
    ) {
        let h = HostId::new(host);
        self.push(
            Item::new(
                ItemId::on_host(EntityKind::Pane, &h, pane),
                pane,
                h,
                self.profile,
                Detail::pane(Some(cwd), Some(command)),
            )
            .changed_at(at)
            .child_of(session),
        );
    }

    /// A saved claude conversation in `project`, last active `ago` seconds before
    /// [`FAKE_NOW`], with the metadata and last messages History shows.
    fn conversation(
        &mut self,
        host: &str,
        title: &str,
        project: &str,
        parent: &ItemId,
        ago: i64,
    ) -> ItemId {
        let h = HostId::new(host);
        let said = |role: &str, text: &str| tde_core::Said {
            role: role.to_owned(),
            text: text.to_owned(),
        };
        self.push(
            Item::new(
                ItemId::on_host(EntityKind::Conversation, &h, title),
                title,
                h,
                self.profile,
                Detail::Conversation {
                    program: "claude".to_owned(),
                    session: None,
                    cwd: None,
                    project: Some(project.to_owned()),
                    model: Some("claude-sonnet".to_owned()),
                    channel: None,
                    messages: Some(u32::try_from(8 + title.len()).unwrap_or(8)),
                    started_at: Some(FAKE_NOW - ago - 40 * MINUTE),
                    last: vec![
                        said("user", &format!("Pick up where we left off: {title}")),
                        said(
                            "assistant",
                            "Read the notes. Two steps left; starting the first.",
                        ),
                        said("user", "Go ahead, and add a test"),
                        said("assistant", "Done. The test covers both paths and passes."),
                    ],
                    resume: Vec::new(),
                    pane: None,
                },
            )
            .changed_at(FAKE_NOW - ago)
            .child_of(parent),
        )
    }

    fn bookmark(&mut self, key: char, name: &str, target: &ItemId) -> ItemId {
        let h = HostId::new("host-a");
        self.push(
            Item::new(
                ItemId::on_host(EntityKind::Bookmark, &h, &key.to_string()),
                name,
                h,
                self.profile,
                Detail::Bookmark { key: Some(key) },
            )
            .link(LinkKind::Bookmarked, target),
        )
    }

    fn work_item(
        &mut self,
        source: &str,
        reference: &str,
        name: &str,
        project: &ItemId,
        tracks: &ItemId,
        state: State,
    ) -> ItemId {
        let id = self.untracked_work_item(source, reference, name, project, state);
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
            item.links.push(tde_core::Link {
                kind: LinkKind::Tracks,
                to: tracks.clone(),
            });
        }
        id
    }

    /// A work item that tracks nothing yet: no session has started on it.
    fn untracked_work_item(
        &mut self,
        source: &str,
        reference: &str,
        name: &str,
        project: &ItemId,
        state: State,
    ) -> ItemId {
        let h = HostId::new("host-a");
        self.push(
            Item::new(
                ItemId::on_host(EntityKind::WorkItem, &h, &format!("{source}/{reference}")),
                name,
                h,
                self.profile,
                Detail::WorkItem {
                    source: source.to_owned(),
                    reference: reference.to_owned(),
                },
            )
            .with_state(state)
            .child_of(project),
        )
    }
}

fn mockup(b: &mut Builder) {
    // Hosts: the local one, an always-on server, a VPS still loading, a Mac that is down.
    b.host("host-a", true, State::Idle);
    b.host("host-b", false, State::Idle);
    b.host("host-c", false, State::Working);
    b.host("host-d", false, State::Error);

    let src_a = b.root("host-a", "/path/to/src");
    let wts_b = b.root("host-b", "/path/to/worktrees");
    let src_c = b.root("host-c", "/path/to/src");
    let src_d = b.root("host-d", "/path/to/src");

    // One repo, four hosts, two remote spellings: one project after the merge.
    let ssh = "git@example.com:team/api.git";
    let api = b.project("host-a", "api", ssh, &src_a);
    b.project("host-b", "api", ssh, &wts_b);
    b.project("host-c", "api", "https://example.com/team/api", &src_c);
    b.project("host-d", "api", ssh, &src_d);

    let wt_a = b.worktree("host-a", "api", "/path/to/src/api", "master", (0, 0), &api);
    let wt_b = b.worktree(
        "host-b",
        "api",
        "/path/to/worktrees/api-v2/api",
        "feat/api-v2",
        (2, 3),
        &api,
    );
    let wt_c = b.worktree(
        "host-c",
        "api",
        "/path/to/src/api",
        "feat/gateway-tests",
        (1, 0),
        &api,
    );
    let wt_d = b.worktree("host-d", "api", "/path/to/src/api", "master", (0, 0), &api);

    // The three agents of the results list, plus the cached session on the down host.
    let refactor = b.session("host-b", "rex", "api-refactor", &wt_b, State::Blocked);
    b.agent_in(
        "host-b",
        &refactor,
        "1",
        "/path/to/worktrees/api-v2/api",
        AgentRow {
            program: "claude",
            // As the status machine writes it: the block kind first.
            message: Some("approval: Bash: rm -rf dist/"),
            state: State::Blocked,
            changed_at: FAKE_NOW - 2 * MINUTE,
        },
    );
    let docs = b.session("host-a", "tmux", "api-docs-sync", &wt_a, State::Done);
    b.agent_in(
        "host-a",
        &docs,
        "%3",
        "/path/to/src/api",
        AgentRow {
            program: "claude",
            message: None,
            state: State::Done,
            changed_at: FAKE_NOW - 9 * MINUTE,
        },
    );
    let gateway = b.session("host-c", "tmux", "api-gateway-tests", &wt_c, State::Working);
    b.agent_in(
        "host-c",
        &gateway,
        "%1",
        "/path/to/src/api",
        AgentRow {
            program: "pi",
            message: None,
            state: State::Working,
            changed_at: FAKE_NOW,
        },
    );
    b.session("host-d", "tmux", "api-ios-build", &wt_d, State::Quiet);

    b.conversation("host-a", "api auth middleware", "api", &wt_a, 12 * MINUTE);
    b.conversation("host-b", "fix api rate limits", "api", &wt_b, 5 * DAY);

    let infra = b.project("host-a", "infra", "git@example.com:team/infra.git", &src_a);
    let wt_infra = b.worktree(
        "host-a",
        "infra",
        "/path/to/src/infra",
        "master",
        (0, 1),
        &infra,
    );
    b.session("host-a", "tmux", "infra", &wt_infra, State::Idle);
    let notes = b.local_project("host-a", "notes", "/path/to/src/notes", &src_a);
    b.worktree(
        "host-a",
        "notes",
        "/path/to/src/notes",
        "main",
        (0, 0),
        &notes,
    );
    // A second sesh session on the same directory: a project of its own, keyed by
    // the directory and its name, whose worktree is the same directory (see
    // `projects`). Its startup command is in [`sample_startups`], which the portal's
    // project preview shows.
    let reviews = b.local_project("host-a", "reviews", "/path/to/src/notes#reviews", &src_a);
    b.push(
        Item::new(
            ItemId::on_host(
                EntityKind::Worktree,
                &HostId::new("host-a"),
                "/path/to/src/notes#reviews",
            ),
            "reviews",
            HostId::new("host-a"),
            Profile::Personal,
            Detail::Worktree {
                path: "/path/to/src/notes".to_owned(),
                branch: Some("main".to_owned()),
                ahead: 0,
                behind: 0,
                changed: 0,
            },
        )
        .child_of(&reviews),
    );

    b.work_item(
        "vault",
        "Roadmap/Stories/api-v2",
        "api v2 routes",
        &api,
        &refactor,
        State::Blocked,
    );

    b.bookmark('a', "api", &api);
    b.bookmark('i', "infra", &infra);
    b.bookmark('n', "notes", &notes);
    b.bookmark('r', "api-refactor", &refactor);

    // Work profile, on the same local host. None of it may reach a personal view.
    b.profile = Profile::Work;
    let work = b.root("host-a", "/path/to/work");
    let billing = b.project(
        "host-a",
        "billing",
        "git@example.com:corp/billing.git",
        &work,
    );
    let wt_bill = b.worktree(
        "host-a",
        "billing",
        "/path/to/work/billing",
        "fix/rounding",
        (1, 1),
        &billing,
    );
    let bill_s = b.session("host-a", "tmux", "billing-fix", &wt_bill, State::Working);
    b.agent_in(
        "host-a",
        &bill_s,
        "%7",
        "/path/to/work/billing",
        AgentRow {
            program: "claude",
            message: None,
            state: State::Working,
            changed_at: FAKE_NOW - MINUTE,
        },
    );
    b.work_item(
        "tracker",
        "WORK-1",
        "invoice rounding",
        &billing,
        &bill_s,
        State::Working,
    );
    b.conversation("host-a", "billing refactor plan", "billing", &wt_bill, DAY);
    b.bookmark('b', "billing", &billing);
    // A bookmarked pane: a row of its own, previewed by its screen.
    b.bookmark(
        'w',
        "billing agent pane",
        &ItemId::on_host(EntityKind::Pane, &HostId::new("host-a"), "%7"),
    );
    b.profile = Profile::Personal;
}

/// What the card screenshots add to the nav's data: an agent blocked on a long
/// command with a choice that lasts for the session. Invented, like the rest.
fn card(b: &mut Builder) {
    let src_a = ItemId::new("root:host-a:/path/to/src");
    let site = b.project("host-a", "site", "git@example.com:team/site.git", &src_a);
    let wt = b.worktree("host-a", "site", "/path/to/src/site", "main", (1, 0), &site);
    let s = b.session("host-a", "tmux", "site-deploy", &wt, State::Blocked);
    b.agent_in(
        "host-a",
        &s,
        "%14",
        "/path/to/src/site",
        AgentRow {
            program: "claude",
            message: Some(
                "approval: Bash: ./scripts/deploy.sh --env staging --tag v2.4.1 --migrate --no-cache",
            ),
            state: State::Blocked,
            changed_at: FAKE_NOW - 8 * MINUTE,
        },
    );
}

/// What the dashboard adds (SurfDashboard): a work item on each of the sample's
/// sessions that has none, so its cards cover every attention level, and one with
/// no session yet. They add no session, pane or agent, so the portal, the nav's
/// first lens and the status bar count the same as before. Invented, like the rest.
fn dash(b: &mut Builder) {
    let at = |id: &str| ItemId::new(id);
    let api = ItemId::project("git@example.com:team/api.git").unwrap_or_else(|| at("api"));
    let cli = ItemId::project("git@example.com:team/cli.git").unwrap_or_else(|| at("cli"));
    for (reference, name, project, session, state) in [
        (
            "Roadmap/Stories/cli-ui-parity",
            "cli: UI parity",
            &cli,
            "session:host-a:tmux/cli",
            State::Working,
        ),
        (
            "Roadmap/Stories/api-gateway-tests",
            "api: gateway tests",
            &api,
            "session:host-c:tmux/api-gateway-tests",
            State::Working,
        ),
        (
            "Handoffs/api-docs-sync",
            "api: docs sync",
            &api,
            "session:host-a:tmux/api-docs-sync",
            State::Done,
        ),
        // The CI build failed: the work item's own state, on a host that is down.
        (
            "Roadmap/Stories/api-ios-build",
            "api: iOS build",
            &api,
            "session:host-d:tmux/api-ios-build",
            State::Error,
        ),
    ] {
        b.work_item("vault", reference, name, project, &at(session), state);
    }
    // The build failed three minutes ago.
    let ios = at("work_item:host-a:vault/Roadmap/Stories/api-ios-build");
    if let Some(i) = b.items.iter_mut().find(|i| i.id == ios) {
        i.changed_at = Some(FAKE_NOW - 3 * MINUTE);
    }
    b.untracked_work_item(
        "vault",
        "Roadmap/Stories/api-rate-limits",
        "api rate limits",
        &api,
        State::Idle,
    );
}

/// What the nav boards add to the mockup. Invented, like the rest.
fn nav(b: &mut Builder) {
    let at = |id: &str| ItemId::new(id);
    for item in &mut b.items {
        // The cached sessions keep the age of their last report.
        if item.id == at("session:host-d:tmux/api-ios-build") {
            item.changed_at = Some(FAKE_NOW - 2 * HOUR);
        }
        if item.id == at("agent:host-c:%1") {
            item.changed_at = Some(FAKE_NOW - 4 * MINUTE);
        }
        if item.id == at("session:host-a:tmux/infra") {
            item.changed_at = Some(FAKE_NOW - 12 * MINUTE);
        }
    }
    let src_a = at("root:host-a:/path/to/src");
    let wts_b = at("root:host-b:/path/to/worktrees");

    // host-b: a session with an editor and no agent.
    let tools = b.project("host-b", "tools", "git@example.com:team/tools.git", &wts_b);
    let wt_tools = b.worktree(
        "host-b",
        "tools",
        "/path/to/worktrees/tools",
        "main",
        (0, 0),
        &tools,
    );
    let tools_s = b.session("host-b", "rex", "tools", &wt_tools, State::Idle);
    b.pane(
        "host-b",
        &tools_s,
        "7",
        "/path/to/worktrees/tools",
        "nvim",
        FAKE_NOW - DAY,
    );

    // laptop: an agent asking a question, and a session with two agents.
    let web = b.project("host-a", "web", "git@example.com:team/web.git", &src_a);
    let wt_web = b.worktree("host-a", "web", "/path/to/src/web", "main", (0, 0), &web);
    let web_s = b.session("host-a", "tmux", "web", &wt_web, State::Blocked);
    b.agent_in(
        "host-a",
        &web_s,
        "%10",
        "/path/to/src/web",
        AgentRow {
            program: "claude",
            message: Some("clarify: Which ADR number for this?"),
            state: State::Blocked,
            changed_at: FAKE_NOW - 6 * MINUTE,
        },
    );
    let cli = b.project("host-a", "cli", "git@example.com:team/cli.git", &src_a);
    let wt_cli = b.worktree(
        "host-a",
        "cli",
        "/path/to/src/cli",
        "feat/ui-parity",
        (4, 0),
        &cli,
    );
    let cli_s = b.session("host-a", "tmux", "cli", &wt_cli, State::Working);
    for (pane, program, ago, state) in [
        ("%11", "claude", MINUTE, State::Working),
        ("%12", "pi", 25 * MINUTE, State::Stalled),
    ] {
        b.agent_in(
            "host-a",
            &cli_s,
            pane,
            "/path/to/src/cli",
            AgentRow {
                program,
                message: None,
                state,
                changed_at: FAKE_NOW - ago,
            },
        );
    }
    let infra_s = at("session:host-a:tmux/infra");
    b.pane(
        "host-a",
        &infra_s,
        "%4",
        "/path/to/src/infra",
        "zsh",
        FAKE_NOW - 12 * MINUTE,
    );
    // The `dev` layout applied in infra's window: its nav, context and status line
    // run tde and carry the layout's marks. tde's own panes, so no surface lists
    // them: infra still reads `1 pane`.
    for (pane, surface) in [("%20", "nav"), ("%21", "context"), ("%22", "status")] {
        b.pane(
            "host-a",
            &infra_s,
            pane,
            "/path/to/src/infra",
            "tde",
            FAKE_NOW - 12 * MINUTE,
        );
        if let Some(p) = b.items.last_mut()
            && let Detail::Pane { chrome, .. } = &mut p.detail
        {
            *chrome = Some(format!("dev/{surface}"));
        }
    }

    // host-b: a linked worktree of tools that workmux made. tmux knows the session
    // as `<icon> tools-lint`; tde keys it by that name and shows `tools-lint`, under
    // the tools project.
    let wt_lint = b.worktree(
        "host-b",
        "tools-lint",
        "/path/to/worktrees/tools/tools-lint",
        "fix/lint",
        (1, 2),
        &tools,
    );
    let h = HostId::new("host-b");
    let lint_s = b.push(
        Item::new(
            ItemId::on_host(EntityKind::Session, &h, "tmux/\u{f418} tools-lint"),
            "tools-lint",
            h,
            Profile::Personal,
            Detail::Session {
                mux: "tmux".to_owned(),
                attached: false,
                key: None,
                server_started: None,
            },
        )
        .with_state(State::Idle)
        .child_of(&wt_lint),
    );
    b.pane(
        "host-b",
        &lint_s,
        "%30",
        "/path/to/worktrees/tools/tools-lint",
        "zsh",
        FAKE_NOW - 3 * HOUR,
    );

    // laptop: a session whose worktree was removed under it. Its agent and shell
    // still run in the deleted directory, so nothing places it under a project, and
    // its agent reports no state (`add_agents` drops it): leftovers, drawn as gone.
    let h = HostId::new("host-a");
    let old_s = b.push(
        Item::new(
            ItemId::on_host(EntityKind::Session, &h, "tmux/old-flags"),
            "old-flags",
            h,
            Profile::Personal,
            Detail::Session {
                mux: "tmux".to_owned(),
                attached: false,
                key: None,
                server_started: None,
            },
        )
        .changed_at(FAKE_NOW - 2 * HOUR),
    );
    b.agent_in(
        "host-a",
        &old_s,
        "%40",
        "/path/to/src/old-flags (deleted)",
        AgentRow {
            program: "claude",
            message: None,
            state: State::Idle,
            changed_at: FAKE_NOW - 2 * HOUR,
        },
    );
    for id in ["agent:host-a:%40", "pane:host-a:%40"] {
        if let Some(i) = b.items.iter_mut().find(|i| i.id.as_str() == id) {
            i.state = None;
        }
    }
    b.pane(
        "host-a",
        &old_s,
        "%41",
        "/path/to/src/old-flags (deleted)",
        "zsh",
        FAKE_NOW - 2 * HOUR,
    );
}

/// The titles Claude Code gives its panes: the conversation's title, beside the
/// program in the nav. Other agents leave the title alone. One session has a name.
fn titles(b: &mut Builder) {
    for (pane, title) in [
        ("pane:host-b:1", "Move v1 handlers to v2 routes"),
        ("pane:host-a:%10", "Routing ADR"),
        ("pane:host-a:%11", "Port list view to the new UI"),
        ("pane:host-a:%7", "Invoice rounding fix"),
        ("pane:host-a:%14", "Staging deploy"),
        ("pane:host-a:%40", "Old flag parser"),
    ] {
        if let Some(Detail::Pane { title: t, .. }) = b
            .items
            .iter_mut()
            .find(|i| i.id.as_str() == pane)
            .map(|i| &mut i.detail)
        {
            *t = Some(title.to_owned());
        }
    }
    // Sessions the user renamed in Claude Code (`/rename`): their rows show the
    // name in place of the program.
    for (agent, n) in [
        ("agent:host-a:%11", "ui-port"),
        ("agent:host-c:%1", "gateway tests"),
    ] {
        if let Some(Detail::Agent { name, name_set, .. }) = b
            .items
            .iter_mut()
            .find(|i| i.id.as_str() == agent)
            .map(|i| &mut i.detail)
        {
            *name = Some(n.to_owned());
            *name_set = true;
        }
    }
    // A session Claude Code titled itself, never renamed: its name is its pane
    // title, too long for the default nav's row.
    if let Some(Detail::Agent { name, .. }) = b
        .items
        .iter_mut()
        .find(|i| i.id.as_str() == "agent:host-a:%7")
        .map(|i| &mut i.detail)
    {
        *name = Some("Invoice rounding fix".to_owned());
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use tde_core::{Graph, ProfileFilter};

    use super::*;

    fn graph() -> Graph {
        Graph::build(Fake::mockup().snapshot().expect("snapshot")).expect("valid model")
    }

    /// The acceptance test for the profile gate: the fake data has work items of
    /// every kind that carries data, and a personal-only view shows none of them.
    /// Remove the filter (or make `allows` return true) and this fails.
    #[test]
    fn a_work_item_never_appears_in_a_personal_only_view() {
        let g = graph();
        let work: Vec<_> = g.items().filter(|i| i.profile == Profile::Work).collect();
        assert!(
            work.iter().any(|i| i.kind() == EntityKind::WorkItem),
            "fixture must hold a work-profile work item"
        );
        assert!(work.len() >= 7, "fixture must hold a work-profile tree");

        let personal = g.view(ProfileFilter::only(Profile::Personal));
        assert!(!personal.is_empty());
        for item in personal.items().filter(|i| i.kind() != EntityKind::Host) {
            assert_eq!(item.profile, Profile::Personal, "{} leaked", item.id);
        }
        for w in &work {
            assert!(personal.get(&w.id).is_none(), "{} leaked", w.id);
        }

        let raw = Fake::mockup().snapshot().expect("snapshot");
        assert!(
            ProfileFilter::only(Profile::Personal)
                .apply(&raw)
                .all(|i| i.profile == Profile::Personal || i.kind() == EntityKind::Host)
        );
        assert!(
            ProfileFilter::only(Profile::Personal)
                .apply(&raw)
                .all(|i| i.profile != Profile::Work)
        );
    }

    /// A machine is not work data: a work-only view keeps every host and its state,
    /// and still shows no personal item of any other kind.
    #[test]
    fn a_work_only_view_keeps_its_hosts_and_drops_personal_items() {
        let g = graph();
        let work = g.view(ProfileFilter::only(Profile::Work));
        let hosts: Vec<_> = work
            .items()
            .filter(|i| i.kind() == EntityKind::Host)
            .map(|i| (i.host.as_str(), i.state))
            .collect();
        assert_eq!(
            hosts,
            [
                ("host-a", Some(State::Idle)),
                ("host-b", Some(State::Idle)),
                ("host-c", Some(State::Working)),
                ("host-d", Some(State::Error)),
            ]
        );
        let others: Vec<_> = work
            .items()
            .filter(|i| i.kind() != EntityKind::Host)
            .collect();
        assert!(!others.is_empty());
        for item in others {
            assert_eq!(item.profile, Profile::Work, "{} leaked", item.id);
        }
        let personal_ids: Vec<_> = g
            .items()
            .filter(|i| i.profile == Profile::Personal && i.kind() != EntityKind::Host)
            .map(|i| i.id.clone())
            .collect();
        assert!(!personal_ids.is_empty());
        for id in &personal_ids {
            assert!(work.get(id).is_none(), "{id} leaked");
        }
    }

    #[test]
    fn every_item_names_a_known_host() {
        let g = graph();
        let hosts: HashSet<_> = g
            .items()
            .filter(|i| i.kind() == EntityKind::Host)
            .map(|i| i.host.clone())
            .collect();
        assert_eq!(hosts.len(), 4);
        for item in g.items() {
            assert!(hosts.contains(&item.host), "{} on unknown host", item.id);
        }
    }

    #[test]
    fn api_is_one_project_with_a_clone_on_every_host() {
        let g = graph();
        let api = ItemId::project("git@example.com:team/api.git").expect("id");
        assert_eq!(api.as_str(), "project:example.com/team/api");
        let item = g.get(&api).expect("api project");
        assert_eq!(item.parents.len(), 4, "a root on each host");
        let mut hosts: Vec<_> = g.clones(&api).iter().map(|c| c.host.to_string()).collect();
        hosts.sort();
        assert_eq!(hosts, ["host-a", "host-b", "host-c", "host-d"]);
    }

    #[test]
    fn covers_every_entity_kind() {
        let g = graph();
        let kinds: HashSet<_> = g.items().map(Item::kind).collect();
        for k in EntityKind::ALL {
            // The mockup has no windows: Rex blocks sit in the session directly.
            if k != EntityKind::Window {
                assert!(kinds.contains(&k), "no {}", k.name());
            }
        }
    }

    #[test]
    fn agents_match_the_mockup_states() {
        let g = graph();
        let states: Vec<_> = g
            .items()
            .filter(|i| i.kind() == EntityKind::Agent && i.profile == Profile::Personal)
            .map(|i| (i.name.as_str(), i.host.as_str(), i.state))
            .collect();
        for want in [
            ("claude", "host-b", Some(State::Blocked)),
            ("claude", "host-a", Some(State::Done)),
            ("pi", "host-c", Some(State::Working)),
        ] {
            assert!(states.contains(&want), "{want:?} not in {states:?}");
        }
    }

    /// This is a public repo: the fake data must stay placeholders.
    #[test]
    fn only_placeholder_paths_hosts_and_remotes() {
        for item in Fake::mockup().snapshot().expect("snapshot") {
            assert!(
                ["host-a", "host-b", "host-c", "host-d"].contains(&item.host.as_str()),
                "{}",
                item.host
            );
            match &item.detail {
                Detail::Root { path } | Detail::Worktree { path, .. } => {
                    assert!(path.starts_with("/path/to/"), "{path}");
                }
                Detail::Project {
                    remote: Some(remote),
                } => assert!(remote.contains("example.com"), "{remote}"),
                Detail::Pane { cwd: Some(cwd), .. } => {
                    assert!(cwd.starts_with("/path/to/"), "{cwd}");
                }
                _ => {}
            }
        }
    }

    /// The sample is in every public screenshot: its projects carry generic names
    /// only, never one that reads as somebody's real repo.
    #[test]
    fn the_sample_projects_have_generic_names() {
        let generic = [
            "api", "billing", "cli", "infra", "notes", "reviews", "site", "tools", "web",
        ];
        let mut seen = Vec::new();
        for item in Fake::sample().snapshot().expect("snapshot") {
            if item.kind() == EntityKind::Project {
                assert!(generic.contains(&item.name.as_str()), "{}", item.name);
                seen.push(item.name);
            }
            if let Detail::Project {
                remote: Some(remote),
            } = &item.detail
            {
                assert!(
                    ["/team/", ":team/", ":corp/"]
                        .iter()
                        .any(|owner| remote.contains(owner)),
                    "{remote}"
                );
            }
        }
        seen.sort();
        seen.dedup();
        assert_eq!(seen, generic);
    }

    #[test]
    fn extra_agents_scale_the_data_and_stay_valid() {
        let base = graph().len();
        let items = Fake::with_extra_agents(200).snapshot().expect("snapshot");
        let g = Graph::build(items).expect("valid");
        assert_eq!(g.len(), base + 200 * 3);
        assert!(g.items().filter(|i| i.kind() == EntityKind::Agent).count() > 200);
    }

    #[test]
    fn mockup_visits_name_items_of_the_mockup() {
        let g = graph();
        let visits = mockup_visits();
        assert!(!visits.is_empty());
        for (id, n, at) in visits {
            assert!(g.get(&id).is_some(), "{id} is not in the mockup");
            assert!(n > 0 && at <= FAKE_NOW, "{id}");
        }
    }

    #[test]
    fn fake_work_is_found_through_what_it_tracks() {
        let g = graph();
        let work = FakeWork::new(&g);
        let refactor = ItemId::on_host(
            EntityKind::Session,
            &HostId::new("host-b"),
            "rex/api-refactor",
        );
        let w = work
            .lookup(&Anchor::Session(refactor))
            .expect("the api story");
        assert_eq!(w.title, "Move v1 handlers to v2 routes");
        assert!(w.item.is_some_and(|id| g.get(&id).is_some()));
        let infra = ItemId::on_host(EntityKind::Session, &HostId::new("host-a"), "tmux/infra");
        assert!(work.lookup(&Anchor::Session(infra)).is_none());
        // The work-profile item has only its title.
        let billing = ItemId::on_host(
            EntityKind::Session,
            &HostId::new("host-a"),
            "tmux/billing-fix",
        );
        let b = work.lookup(&Anchor::Session(billing)).expect("billing");
        assert_eq!(b.title, "invoice rounding");
        assert!(b.description.is_none() && b.acceptance.is_empty() && b.links.is_empty());
    }

    #[test]
    fn fake_todo_hooks_are_placeholder_json() {
        for l in FAKE_TODO_HOOKS.lines().filter(|l| !l.trim().is_empty()) {
            let v: serde_json::Value = serde_json::from_str(l).expect("json line");
            assert!(v.get("hook_event_name").is_some(), "{l}");
        }
    }

    #[test]
    fn snapshot_is_deterministic() {
        let a = Fake::mockup().snapshot().expect("a");
        let b = Fake::mockup().snapshot().expect("b");
        assert_eq!(a, b);
    }
}
