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

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use tde_adapters::BoundedRunner;
use tde_adapters::remote::{self, Fetched};
use tde_core::hosts::{Hosts, ssh_target};
use tde_core::text::clean_line;
use tde_core::{Detail, EntityKind, Item, ItemId, Profile, State};
use tde_proto::Snapshot;
use tde_store::remote as kept;
use tde_tui::section::{Load, Section};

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
pub(crate) fn start(hosts: &Hosts, state: Option<PathBuf>) -> Vec<Remote> {
    hosts
        .keys()
        .map(|name| {
            let target = ssh_target(hosts, name).to_owned();
            let cache = state
                .as_deref()
                .and_then(|d| kept::load(d, &target).ok().flatten());
            let dir = state.clone();
            let section = Section::new(
                format!("the host {name}"),
                move || Ok(ask(dir.as_deref(), &target)),
                DEADLINE,
            );
            Remote::new(name, cache, section)
        })
        .collect()
}

/// Ask `target`: what it says is kept; when it says nothing, what was kept comes
/// back instead.
fn ask(state: Option<&std::path::Path>, target: &str) -> Answer {
    let runner = BoundedRunner::new(remote::BUDGET);
    match remote::fetch(&runner, target, Profile::Personal) {
        Fetched::Up { snapshot, .. } => {
            let at = unix_now();
            if let Some(dir) = state {
                // A snapshot that cannot be kept is still shown.
                let _ = kept::save(dir, target, &snapshot, at);
            }
            Answer::Up(snapshot)
        }
        Fetched::Down(why) => Answer::Down {
            why,
            cache: state.and_then(|d| kept::load(d, target).ok().flatten()),
        },
    }
}

/// Whether any host has not answered yet.
pub(crate) fn loading(remotes: &[Remote]) -> bool {
    remotes.iter().any(|r| r.section.is_loading())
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
/// none, or nothing. Ids in `taken` (this machine's, and an earlier host's) are never
/// replaced.
pub(crate) fn items(remotes: &[Remote], taken: &HashSet<ItemId>) -> Vec<Item> {
    let mut taken = taken.clone();
    let mut out = Vec::new();
    for r in remotes {
        let shown = match r.section.value() {
            Some(Answer::Up(s)) => Some((s, None, None)),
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
        for item in adapt(snapshot, state, at, &taken) {
            taken.insert(item.id.clone());
            out.push(item);
        }
    }
    out
}

/// A host's items as the portal lists them: the kinds it lists, names cleaned (they
/// came over the wire), the host's own item no longer this machine and in `state`
/// (`Error` for a host that is down, `Working` while it loads, with the time of its
/// last answer), and none whose id `taken` has.
fn adapt(
    snapshot: &Snapshot,
    state: Option<State>,
    at: Option<i64>,
    taken: &HashSet<ItemId>,
) -> Vec<Item> {
    snapshot
        .items
        .iter()
        .filter(|i| KINDS.contains(&i.kind()) && !taken.contains(&i.id))
        .cloned()
        .map(|mut item| {
            item.name = clean_line(&item.name);
            if let Detail::Host { local, .. } = &mut item.detail {
                *local = false;
                item.state = state;
                item.changed_at = at;
            }
            item
        })
        .collect()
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
        Snapshot::new(vec![
            host_item("vps", true),
            session("vps", "work"),
            session("vps", "bad\u{1b}[2Jname"),
            project("vps", "app"),
        ])
    }

    #[test]
    fn a_host_s_items_are_the_kinds_the_portal_lists_with_clean_names() {
        let items = adapt(&snapshot(), None, None, &HashSet::new());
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
            &HashSet::new(),
        );
        assert_eq!(items[0].state, Some(State::Error));
        assert_eq!(items[0].changed_at, Some(1_000));
        assert_eq!(items[1].state, None, "its sessions keep their own state");
    }

    #[test]
    fn an_id_this_machine_has_is_never_replaced_by_a_host_s() {
        let mut taken = HashSet::new();
        taken.insert(ItemId::host(&HostId::new("vps")));
        taken.insert(ItemId::on_host(
            EntityKind::Session,
            &HostId::new("vps"),
            "work",
        ));
        let items = adapt(&snapshot(), None, None, &taken);
        assert_eq!(items.len(), 1, "only the odd session is left");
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
        let before = items(&remotes, &HashSet::new());
        assert_eq!(before[0].state, Some(State::Working));
        assert_eq!(before[0].changed_at, Some(900));
        assert!(loading(&remotes));
        tx.send(Answer::Up(Snapshot::new(vec![host_item("vps", true)])))
            .expect("send");
        pump(&mut remotes);
        let after = items(&remotes, &HashSet::new());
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
        let shown = items(&remotes, &HashSet::new());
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
        assert!(items(&remotes, &HashSet::new()).is_empty());
    }

    #[test]
    fn two_hosts_that_report_one_id_show_it_once() {
        let a = Answer::Up(snapshot());
        let b = Answer::Up(snapshot());
        let mut remotes = vec![
            Remote::new("a", None, answered(a)),
            Remote::new("b", None, answered(b)),
        ];
        pump(&mut remotes);
        let shown = items(&remotes, &HashSet::new());
        let ids: HashSet<_> = shown.iter().map(|i| i.id.clone()).collect();
        assert_eq!(ids.len(), shown.len(), "no id twice");
    }
}
