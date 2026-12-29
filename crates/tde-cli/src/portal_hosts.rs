//! The portal's remote hosts (story tde-hosts-portal-render): each host of the
//! config is asked over ssh on its own worker ([`tde_adapters::remote`]), and its
//! rows stream in as it answers.
//!
//! Until it answers, a host shows the snapshot kept from its last answer
//! ([`tde_store::remote`]) as loading: quiet rows, never a claim that something
//! needs you. A host that answers shows what it said, and the answer is kept. One
//! that does not shows the kept snapshot as down, with its age, or nothing when
//! none was kept; why is said once the terminal is back.
//!
//! Only what the portal lists of a machine is taken from a host: its sessions,
//! windows, panes and agents. Its conversations, projects and worktrees stay there,
//! and a name or an id this machine already has is never replaced by a host's.
//!
//! A host's answer is data from another machine, and is checked before anything of it
//! is shown or kept ([`adapt`]): one host item, every item on that host and not on
//! this machine, every id and name free of control characters, every edge inside the
//! host's own items, and a graph that builds. A snapshot that fails is not shown and
//! not kept, and the host is said to have sent one that is not valid.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use tde_adapters::remote::{self, Fetched};
use tde_adapters::{BoundedRunner, Runner};
use tde_core::hosts::{Hosts, ssh_target};
use tde_core::text::clean_line;
use tde_core::text::is_clean;
use tde_core::{Detail, EntityKind, Graph, HostId, Item, ItemId, Profile, State};
use tde_proto::Snapshot;
use tde_store::remote as kept;
use tde_tui::section::{Load, Section};

use crate::portal_open::Reach;
use crate::unix_now;

/// How long a host may take before its chip shows it as not answering: a little
/// past the ask's own budget ([`remote::BUDGET`]), which kills ssh first.
const DEADLINE: Duration = Duration::from_secs(5);

/// The kinds of a host's items the portal lists of it.
const KINDS: [EntityKind; 5] = [
    EntityKind::Host,
    EntityKind::Session,
    EntityKind::Window,
    EntityKind::Pane,
    EntityKind::Agent,
];

/// What asking a host came to.
#[derive(Debug, Clone)]
pub(crate) enum Answer {
    /// It answered now.
    Up(Snapshot),
    /// It did not: why, and the snapshot kept from its last answer, with its time.
    Down {
        why: String,
        cache: Option<(Snapshot, i64)>,
    },
}

/// One host of the config, asked.
pub(crate) struct Remote {
    /// As the config names it.
    name: String,
    /// The last kept snapshot, shown while the host has not answered.
    cache: Option<(Snapshot, i64)>,
    section: Section<Answer>,
    /// The answer's trouble was said already.
    said: bool,
}

impl std::fmt::Debug for Remote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Remote")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl Remote {
    /// A host whose answer `section` reads, started, with `cache` to show first.
    pub(crate) fn new(
        name: &str,
        cache: Option<(Snapshot, i64)>,
        mut section: Section<Answer>,
    ) -> Self {
        section.start();
        Self {
            name: name.to_owned(),
            cache,
            section,
            said: false,
        }
    }
}

/// Ask each host of `hosts` (as ssh names it), showing what was kept of it first.
/// `state` is the state directory, `None` when there is none: nothing is kept then.
pub(crate) fn start(hosts: &Hosts, state: Option<PathBuf>, local: &HostId) -> Vec<Remote> {
    hosts
        .keys()
        .map(|name| {
            let target = ssh_target(hosts, name).to_owned();
            let asked = HostId::new(name);
            let cache = load_cache(state.as_deref(), &target, local, &asked);
            let (dir, local) = (state.clone(), local.clone());
            let section = Section::new(
                format!("the host {name}"),
                move || {
                    let runner = BoundedRunner::new(remote::BUDGET);
                    Ok(ask(&runner, dir.as_deref(), &target, &local, &asked))
                },
                DEADLINE,
            );
            Remote::new(name, cache, section)
        })
        .collect()
}

/// The snapshot kept of `target`, when there is one that is still valid: a file that
/// was edited into something [`adapt`] refuses is as good as none.
fn load_cache(
    state: Option<&std::path::Path>,
    target: &str,
    local: &HostId,
    asked: &HostId,
) -> Option<(Snapshot, i64)> {
    state
        .and_then(|d| kept::load(d, target).ok().flatten())
        .filter(|(s, _)| adapt(s, None, None, local, asked, &HashSet::new()).is_ok())
}

/// Ask `target`: what it says is kept; when it says nothing, what was kept comes
/// back instead.
fn ask(
    runner: &dyn Runner,
    state: Option<&std::path::Path>,
    target: &str,
    local: &HostId,
    asked: &HostId,
) -> Answer {
    let down = |why: String| Answer::Down {
        why,
        cache: load_cache(state, target, local, asked),
    };
    // One connection per host, kept in tde's own state directory, when there is one.
    let reuse = state.and_then(remote::reuse_dir);
    match remote::fetch(runner, target, Profile::Personal, reuse.as_deref()) {
        Fetched::Up { snapshot, .. } => {
            // Nothing that fails the check is shown or kept.
            if let Err(why) = adapt(&snapshot, None, None, local, asked, &HashSet::new()) {
                return down(why);
            }
            let at = unix_now();
            if let Some(dir) = state {
                // A snapshot that cannot be kept is still shown.
                let _ = kept::save(dir, target, &snapshot, at);
            }
            Answer::Up(snapshot)
        }
        Fetched::Down(why) => down(why),
    }
}

/// Whether any host has not answered yet.
pub(crate) fn loading(remotes: &[Remote]) -> bool {
    remotes
        .iter()
        .any(|r| r.section.is_loading() || r.section.busy())
}

/// Ask these hosts again, now, each on its own worker as at the start: a host whose
/// read is still out is left to it. Why a host that fails again does so is said
/// again. Returns how many were started.
pub(crate) fn retry(remotes: &mut [Remote], hosts: &[HostId]) -> usize {
    let mut started = 0;
    for r in remotes
        .iter_mut()
        .filter(|r| hosts.iter().any(|h| h.as_str() == r.name))
    {
        if r.section.start() {
            r.said = false;
            started += 1;
        }
    }
    started
}

/// Whether any host is past its deadline.
pub(crate) fn stalled(remotes: &[Remote]) -> bool {
    remotes.iter().any(|r| r.section.stalled())
}

/// Take in the answers that came. Returns whether any did, and what to say about
/// the hosts that did not answer.
pub(crate) fn poll(remotes: &mut [Remote], warnings: &mut Vec<String>) -> bool {
    let mut changed = false;
    for r in remotes {
        if !r.section.poll() {
            continue;
        }
        changed = true;
        if r.said {
            continue;
        }
        match r.section.value() {
            Some(Answer::Down { why, cache }) => {
                let kept = if cache.is_some() {
                    " (showing what was kept)"
                } else {
                    ""
                };
                warnings.push(format!("host {}: {why}{kept}", r.name));
                r.said = true;
            }
            Some(Answer::Up(_)) => {}
            None => {
                if let Some(why) = r.section.load().problem() {
                    warnings.push(format!("host {}: {why}", r.name));
                    r.said = true;
                }
            }
        }
    }
    changed
}

/// The items of every host as it stands: an answer, the kept snapshot while there is
/// none, or nothing. `local` is this machine, and `taken` the ids it has (and an
/// earlier host's): neither is ever replaced, and a host that claims one of its
/// hosts' ids is not shown.
pub(crate) fn items(remotes: &[Remote], taken: &HashSet<ItemId>, local: &HostId) -> Vec<Item> {
    let mut taken = taken.clone();
    let mut out = Vec::new();
    for r in remotes {
        let shown = match r.section.value() {
            Some(Answer::Up(s)) => Some((s, None, None)),
            // Asked again: its kept rows are loading, as they were at the start.
            Some(Answer::Down {
                cache: Some((s, at)),
                ..
            }) if r.section.busy() => Some((s, Some(State::Working), Some(*at))),
            Some(Answer::Down {
                cache: Some((s, at)),
                ..
            }) => Some((s, Some(State::Error), Some(*at))),
            Some(Answer::Down { cache: None, .. }) => None,
            None if r.section.is_loading() => r
                .cache
                .as_ref()
                .map(|(s, at)| (s, Some(State::Working), Some(*at))),
            None => None,
        };
        let Some((snapshot, state, at)) = shown else {
            continue;
        };
        let Ok(adapted) = adapt(snapshot, state, at, local, &HostId::new(&r.name), &taken) else {
            continue;
        };
        for item in adapted {
            taken.insert(item.id.clone());
            out.push(item);
        }
    }
    out
}

/// A host's answer as the portal lists it, or why it is not valid. The answer came
/// from another machine, so nothing of it is trusted, and it is bound to the host
/// that was asked, `asked` (as the config names it):
///
/// - of the kinds the portal lists of a host, with exactly one host item, and every
///   item on that host: an item that names another host is a host speaking for
///   another, and the whole answer is refused;
/// - every id built as its kind and that host make it (`session:<host>:<key>`, the
///   host item's `host:<host>`), so an id cannot name another host's item;
/// - ids, hosts and names free of control characters, the free text of each item
///   cleaned, and edges only to the host's own items;
/// - then the host is `asked` and nothing else: what it calls itself (its hostname,
///   which two machines can share, or which can differ from the config's name) is
///   written over in every item and id. `asked` is never this machine (`local`) and
///   holds no `:`, which would make an id's parts ambiguous;
/// - the host's own item no longer this machine, in `state` (`Error` for a host that
///   is down, `Working` while it loads), with the time of its last answer;
/// - an id twice, or one `taken` has, kept once, the first (the host item's id taken
///   refuses the answer);
/// - a graph of these items alone that builds.
fn adapt(
    snapshot: &Snapshot,
    state: Option<State>,
    at: Option<i64>,
    local: &HostId,
    asked: &HostId,
    taken: &HashSet<ItemId>,
) -> Result<Vec<Item>, String> {
    const INVALID: &str = "its snapshot is not valid: ";
    if asked == local {
        return Err(format!("{INVALID}the host is named as this machine is"));
    }
    if asked.as_str().contains(':') {
        return Err(format!("{INVALID}its name in the config has a colon"));
    }
    let listed: Vec<&Item> = snapshot
        .items
        .iter()
        .filter(|i| KINDS.contains(&i.kind()))
        .collect();
    let mut hosts = listed.iter().filter(|i| i.kind() == EntityKind::Host);
    let (Some(host), None) = (hosts.next(), hosts.next()) else {
        return Err(format!("{INVALID}it does not name exactly one host"));
    };
    let reported = host.host.clone();
    if !is_clean(reported.as_str()) || reported.as_str().contains(':') {
        return Err(format!(
            "{INVALID}it names itself in a way that is not readable"
        ));
    }
    // The id an item of `kind` has on the reported host, and on the asked one.
    let id_of = |kind: EntityKind, on: &HostId, key: &str| ItemId::on_host(kind, on, key);
    let mut ids: Vec<(ItemId, ItemId)> = Vec::new();
    let mut seen = taken.clone();
    let mut kept: Vec<Item> = Vec::new();
    for item in listed {
        if item.host != reported {
            return Err(format!("{INVALID}an item names another host"));
        }
        let kind = item.kind();
        let rest = if kind == EntityKind::Host {
            (item.id == ItemId::host(&reported)).then_some("")
        } else {
            item.id
                .as_str()
                .strip_prefix(&format!("{}:{reported}:", kind.name()))
                .filter(|r| !r.is_empty())
        };
        let Some(rest) = rest else {
            return Err(format!("{INVALID}an id is not its host's own"));
        };
        let edges = item.parents.iter().chain(item.links.iter().map(|l| &l.to));
        if !is_clean(item.id.as_str()) || !edges.into_iter().all(|e| is_clean(e.as_str())) {
            return Err(format!("{INVALID}an id has a control character"));
        }
        let new = if kind == EntityKind::Host {
            ItemId::host(asked)
        } else {
            id_of(kind, asked, rest)
        };
        if seen.insert(new.clone()) {
            ids.push((item.id.clone(), new));
            kept.push(item.clone());
        }
    }
    if taken.contains(&ItemId::host(asked)) {
        return Err(format!("{INVALID}another host already has its id"));
    }
    let renamed: std::collections::HashMap<&ItemId, &ItemId> =
        ids.iter().map(|(old, new)| (old, new)).collect();
    for item in &mut kept {
        let own = item.id.clone();
        item.id = (*renamed[&own]).clone();
        item.host = asked.clone();
        item.parents = item
            .parents
            .iter()
            .filter_map(|p| renamed.get(p).map(|n| (*n).clone()))
            .collect();
        item.links = item
            .links
            .drain(..)
            .filter_map(|mut l| {
                l.to = (*renamed.get(&l.to)?).clone();
                Some(l)
            })
            .collect();
        item.name = clean_line(&item.name);
        clean_detail(&mut item.detail);
        if let Detail::Host { local, .. } = &mut item.detail {
            *local = false;
            item.state = state;
            item.changed_at = at;
        }
    }
    Graph::build(kept.clone()).map_err(|e| format!("{INVALID}{}", clean_line(&e.to_string())))?;
    Ok(kept)
}

/// The free text of a detail, cleaned: it came over the wire.
fn clean_detail(detail: &mut Detail) {
    fn one(s: &mut String) {
        *s = clean_line(s);
    }
    fn opt(s: &mut Option<String>) {
        if let Some(s) = s {
            one(s);
        }
    }
    match detail {
        Detail::Host { os, distro, .. } => {
            opt(os);
            opt(distro);
        }
        Detail::Session { mux, key, .. } => {
            one(mux);
            opt(key);
        }
        Detail::Pane {
            cwd,
            command,
            chrome,
            title,
            ..
        } => {
            opt(cwd);
            opt(command);
            opt(chrome);
            opt(title);
        }
        Detail::Agent {
            program,
            message,
            name,
            ..
        } => {
            one(program);
            opt(message);
            opt(name);
        }
        _ => {}
    }
}

/// How the host the config calls `name` stands: it answered, did not, or has not
/// yet. `None` for a name that is not a host of the config.
pub(crate) fn reach(remotes: &[Remote], name: &str) -> Option<Reach> {
    let r = remotes.iter().find(|r| r.name == name)?;
    Some(match r.section.value() {
        Some(Answer::Up(_)) => Reach::Up,
        Some(Answer::Down { .. }) if r.section.busy() => Reach::Loading,
        Some(Answer::Down { why, .. }) => Reach::Down(why.clone()),
        None if r.section.is_loading() => Reach::Loading,
        None => Reach::Down(
            r.section
                .load()
                .problem()
                .map_or_else(|| "no answer".to_owned(), str::to_owned),
        ),
    })
}

/// What the chip says of the hosts: still out, or in.
pub(crate) fn status(remotes: &[Remote]) -> Load<()> {
    if loading(remotes) {
        Load::loading()
    } else {
        Load::Ready(())
    }
}

#[cfg(test)]
mod tests {
    use tde_core::{HostId, ItemId};

    use super::*;

    fn host_item(name: &str, local: bool) -> Item {
        let id = HostId::new(name);
        let mut item = Item::new(
            ItemId::host(&id),
            name,
            id,
            Profile::Personal,
            Detail::host(local),
        );
        item.state = Some(State::Working);
        item
    }

    fn session(host: &str, name: &str) -> Item {
        let id = HostId::new(host);
        Item::new(
            ItemId::on_host(EntityKind::Session, &id, name),
            name,
            id,
            Profile::Personal,
            Detail::Session {
                mux: "tmux".to_owned(),
                attached: false,
                key: None,
                server_started: None,
            },
        )
    }

    fn project(host: &str, name: &str) -> Item {
        let id = HostId::new(host);
        Item::new(
            ItemId::local_project(&id, name),
            name,
            id,
            Profile::Personal,
            Detail::Project { remote: None },
        )
    }

    fn snapshot() -> Snapshot {
        // The odd name is the session's name only: its id is clean, as an id must be.
        let mut odd = session("vps", "odd");
        odd.name = "bad\u{1b}[2Jname".to_owned();
        Snapshot::new(vec![
            host_item("vps", true),
            session("vps", "work"),
            odd,
            project("vps", "app"),
        ])
    }

    #[test]
    fn a_host_s_items_are_the_kinds_the_portal_lists_with_clean_names() {
        let items =
            adapt(&snapshot(), None, None, &local(), &asked(), &HashSet::new()).expect("valid");
        let names: Vec<_> = items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names.len(), 3, "the project stays on its host: {names:?}");
        assert!(names.iter().all(|n| !n.contains('\u{1b}')), "{names:?}");
        assert!(matches!(items[0].detail, Detail::Host { local: false, .. }));
    }

    #[test]
    fn a_host_that_is_down_wears_error_and_the_time_of_its_last_answer() {
        let items = adapt(
            &snapshot(),
            Some(State::Error),
            Some(1_000),
            &local(),
            &asked(),
            &HashSet::new(),
        )
        .expect("valid");
        assert_eq!(items[0].state, Some(State::Error));
        assert_eq!(items[0].changed_at, Some(1_000));
        assert_eq!(items[1].state, None, "its sessions keep their own state");
    }

    fn local() -> HostId {
        HostId::new("laptop")
    }

    /// The name the config gives the host the fixture snapshots come from: not the
    /// name they report (`vps`), as with an alias.
    fn asked() -> HostId {
        HostId::new("box")
    }

    fn refused(snapshot: &Snapshot) -> String {
        adapt(snapshot, None, None, &local(), &asked(), &HashSet::new()).expect_err("refused")
    }

    #[test]
    fn an_id_this_machine_has_is_never_replaced_by_a_host_s() {
        let mut taken = HashSet::new();
        taken.insert(ItemId::on_host(EntityKind::Session, &asked(), "work"));
        let items = adapt(&snapshot(), None, None, &local(), &asked(), &taken).expect("valid");
        let names: Vec<_> = items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names.len(), 2, "the host and the odd session: {names:?}");
        assert!(!names.contains(&"work"));
    }

    #[test]
    fn a_host_named_as_this_machine_or_as_an_earlier_host_is_refused() {
        let mut taken = HashSet::new();
        taken.insert(ItemId::host(&asked()));
        let why = adapt(&snapshot(), None, None, &local(), &asked(), &taken).expect_err("taken");
        assert!(why.contains("already has its id"), "{why}");
        let why = adapt(&snapshot(), None, None, &local(), &local(), &HashSet::new())
            .expect_err("this machine");
        assert!(why.contains("named as this machine"), "{why}");
        let colon = HostId::new("a:b");
        let why =
            adapt(&snapshot(), None, None, &local(), &colon, &HashSet::new()).expect_err("colon");
        assert!(why.contains("colon"), "{why}");
    }

    #[test]
    fn a_host_is_the_host_that_was_asked_whatever_it_calls_itself() {
        let items =
            adapt(&snapshot(), None, None, &local(), &asked(), &HashSet::new()).expect("valid");
        for i in &items {
            assert_eq!(i.host, asked(), "{}", i.name);
            assert!(!i.id.as_str().contains("vps"), "{}", i.id);
        }
        assert_eq!(items[0].id, ItemId::host(&asked()));
        // Even one that calls itself what this machine is called: its rows are the
        // asked host's, and cannot be this machine's.
        let mut same = snapshot();
        for i in &mut same.items {
            i.host = local();
        }
        same.items[0].id = ItemId::host(&local());
        for i in &mut same.items[1..] {
            i.id = ItemId::new(i.id.as_str().replace("vps", "laptop"));
        }
        let items = adapt(&same, None, None, &local(), &asked(), &HashSet::new()).expect("valid");
        assert!(items.iter().all(|i| i.host == asked()));
    }

    #[test]
    fn two_machines_with_one_hostname_stay_two_hosts() {
        let a = Answer::Up(snapshot());
        let b = Answer::Up(snapshot());
        let mut remotes = vec![
            Remote::new("one", None, answered(a)),
            Remote::new("two", None, answered(b)),
        ];
        pump(&mut remotes);
        let shown = items(&remotes, &HashSet::new(), &local());
        let hosts: HashSet<_> = shown
            .iter()
            .filter(|i| i.kind() == EntityKind::Host)
            .map(|i| i.host.clone())
            .collect();
        assert_eq!(hosts.len(), 2, "both shown: {hosts:?}");
    }

    #[test]
    fn an_id_that_names_another_host_than_the_item_is_refused() {
        // The item says vps; its id says it is the laptop's own session.
        let mut s = snapshot();
        s.items[1].id = ItemId::new("session:laptop:tmux/$0");
        assert!(refused(&s).contains("not its host's own"));
        // The host item's id must be its own host's.
        let mut s = snapshot();
        s.items[0].id = ItemId::new("host:laptop");
        assert!(refused(&s).contains("not its host's own"));
        // An id of another kind, or with no key.
        let mut s = snapshot();
        s.items[1].id = ItemId::new("window:vps:work");
        assert!(refused(&s).contains("not its host's own"));
        let mut s = snapshot();
        s.items[1].id = ItemId::new("session:vps:");
        assert!(refused(&s).contains("not its host's own"));
    }

    #[test]
    fn a_host_speaking_for_another_is_refused_whole() {
        let mut spoof = snapshot();
        spoof.items.push(session("laptop", "main"));
        assert!(refused(&spoof).contains("another host"));
        let mut two = snapshot();
        two.items.push(host_item("nas", true));
        assert!(refused(&two).contains("exactly one host"));
        let none = Snapshot::new(vec![session("vps", "work")]);
        assert!(refused(&none).contains("exactly one host"));
    }

    #[test]
    fn an_id_with_a_control_character_is_refused() {
        let mut s = snapshot();
        s.items[1].id = ItemId::new("session:vps:a\u{1b}[2J");
        assert!(refused(&s).contains("control character"));
        let mut s = snapshot();
        s.items[1].parents = vec![ItemId::new("host:vps\u{7}")];
        assert!(refused(&s).contains("control character"));
    }

    #[test]
    fn an_id_sent_twice_is_kept_once_and_edges_outside_the_host_are_dropped() {
        let id = HostId::new("vps");
        let mut s = snapshot();
        s.items.push(session("vps", "work"));
        let mut window = Item::new(
            ItemId::on_host(EntityKind::Window, &id, "work:0"),
            "0",
            id.clone(),
            Profile::Personal,
            Detail::Window { index: 0 },
        );
        window.parents = vec![
            ItemId::on_host(EntityKind::Session, &id, "work"),
            ItemId::on_host(EntityKind::Session, &local(), "main"),
        ];
        s.items.push(window);
        let items = adapt(&s, None, None, &local(), &asked(), &HashSet::new()).expect("valid");
        assert_eq!(items.iter().filter(|i| i.name == "work").count(), 1);
        let window = items.iter().find(|i| i.name == "0").expect("window");
        assert_eq!(
            window.parents,
            [ItemId::on_host(EntityKind::Session, &asked(), "work")]
        );
    }

    #[test]
    fn the_free_text_of_a_detail_is_cleaned() {
        let id = HostId::new("vps");
        let mut s = snapshot();
        s.items.push(Item::new(
            ItemId::on_host(EntityKind::Pane, &id, "%1"),
            "pane",
            id,
            Profile::Personal,
            Detail::Pane {
                cwd: Some("/path/to/project".to_owned()),
                command: Some("vim\u{1b}[31m".to_owned()),
                chrome: None,
                title: Some("t\u{7}itle".to_owned()),
                idle: false,
                foreground_started: None,
            },
        ));
        let items = adapt(&s, None, None, &local(), &asked(), &HashSet::new()).expect("valid");
        let pane = items.iter().find(|i| i.name == "pane").expect("pane");
        let Detail::Pane { command, title, .. } = &pane.detail else {
            panic!("pane");
        };
        for text in [command, title] {
            assert!(text.as_deref().is_some_and(is_clean), "{text:?}");
        }
    }

    #[test]
    fn a_snapshot_whose_graph_does_not_build_is_refused() {
        let mut s = snapshot();
        let (a, b) = (s.items[1].id.clone(), s.items[2].id.clone());
        s.items[1].parents = vec![b];
        s.items[2].parents = vec![a];
        let why = refused(&s);
        assert!(why.starts_with("its snapshot is not valid: "), "{why}");
    }

    #[test]
    fn a_kept_snapshot_that_is_no_longer_valid_is_as_good_as_none() {
        let dir = std::env::temp_dir().join(format!("tde-portal-hosts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        kept::save(&dir, "vps", &snapshot(), 5).expect("save");
        assert!(load_cache(Some(&dir), "vps", &local(), &asked()).is_some());
        let mut bad = snapshot();
        bad.items.push(session("laptop", "main"));
        kept::save(&dir, "vps", &bad, 6).expect("save");
        assert!(load_cache(Some(&dir), "vps", &local(), &asked()).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn answered(a: Answer) -> Section<Answer> {
        Section::new("the host", move || Ok(a.clone()), Duration::from_secs(5))
    }

    fn pump(remotes: &mut [Remote]) -> Vec<String> {
        let mut said = Vec::new();
        for _ in 0..400 {
            poll(remotes, &mut said);
            if !loading(remotes) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        said
    }

    #[test]
    fn a_host_shows_its_kept_snapshot_loading_and_then_what_it_says() {
        let (tx, rx) = std::sync::mpsc::channel::<Answer>();
        let rx = std::sync::Mutex::new(rx);
        let section = Section::new(
            "the host",
            move || {
                rx.lock()
                    .map_err(|e| e.to_string())?
                    .recv()
                    .map_err(|e| e.to_string())
            },
            Duration::from_secs(5),
        );
        let mut remotes = vec![Remote::new("vps", Some((snapshot(), 900)), section)];
        let before = items(&remotes, &HashSet::new(), &local());
        assert_eq!(before[0].state, Some(State::Working));
        assert_eq!(before[0].changed_at, Some(900));
        assert!(loading(&remotes));
        tx.send(Answer::Up(Snapshot::new(vec![host_item("vps", true)])))
            .expect("send");
        pump(&mut remotes);
        let after = items(&remotes, &HashSet::new(), &local());
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].state, None, "it answered: up");
    }

    #[test]
    fn a_host_that_does_not_answer_shows_its_kept_snapshot_down_and_says_why_once() {
        let down = Answer::Down {
            why: "no answer in 2 s".to_owned(),
            cache: Some((snapshot(), 900)),
        };
        let mut remotes = vec![Remote::new("vps", None, answered(down))];
        let said = pump(&mut remotes);
        assert_eq!(said, ["host vps: no answer in 2 s (showing what was kept)"]);
        let shown = items(&remotes, &HashSet::new(), &local());
        assert_eq!(shown[0].state, Some(State::Error));
        let mut again = Vec::new();
        poll(&mut remotes, &mut again);
        assert!(again.is_empty());
    }

    #[test]
    fn a_host_that_does_not_answer_and_has_nothing_kept_shows_nothing() {
        let down = Answer::Down {
            why: "ssh: connect to host vps port 22: Connection refused".to_owned(),
            cache: None,
        };
        let mut remotes = vec![Remote::new("vps", None, answered(down))];
        let said = pump(&mut remotes);
        assert_eq!(said.len(), 1);
        assert!(items(&remotes, &HashSet::new(), &local()).is_empty());
    }

    #[test]
    fn hosts_never_share_an_id() {
        let a = Answer::Up(snapshot());
        let b = Answer::Up(snapshot());
        let mut remotes = vec![
            Remote::new("a", None, answered(a)),
            Remote::new("b", None, answered(b)),
        ];
        pump(&mut remotes);
        let shown = items(&remotes, &HashSet::new(), &local());
        let ids: HashSet<_> = shown.iter().map(|i| i.id.clone()).collect();
        assert_eq!(ids.len(), shown.len(), "no id twice");
    }

    /// The ask goes over a kept connection when the state directory can hold one,
    /// and is kept either way.
    #[test]
    #[cfg(unix)]
    fn a_host_is_asked_over_a_kept_connection_in_the_state_directory() {
        use std::os::unix::fs::PermissionsExt;
        use tde_adapters::{CommandOutput, FixtureRunner};
        let state = std::path::PathBuf::from(format!("/tmp/tde-h{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&state);
        std::fs::create_dir_all(&state).expect("state");
        std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700)).expect("chmod");
        let snap = serde_json::to_string(&snapshot()).expect("json");
        let key = |dir: Option<&std::path::Path>| {
            let (p, a) = remote::ssh_command("vps.example", "tde snapshot --json", dir);
            std::iter::once(p).chain(a).collect::<Vec<_>>().join(" ")
        };
        let kept_dir = state.join("ssh");
        let runner =
            FixtureRunner::default().with(&key(Some(&kept_dir)), CommandOutput::ok(snap.clone()));
        let got = ask(&runner, Some(&state), "vps.example", &local(), &asked());
        assert!(matches!(got, Answer::Up(_)), "{got:?}");
        // With no state directory there is nowhere to keep one: plain ssh.
        let runner = FixtureRunner::default().with(&key(None), CommandOutput::ok(snap));
        let got = ask(&runner, None, "vps.example", &local(), &asked());
        assert!(matches!(got, Answer::Up(_)), "{got:?}");
        let _ = std::fs::remove_dir_all(&state);
    }
}
