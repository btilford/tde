//! Custom actions (`actions:`) as the surfaces offer them: what a row says of
//! itself for an action's variables and `when` ([`context_of`]), and the actions
//! that apply to it, each with a key for a menu ([`Offered`]).

use std::sync::Arc;

use tde_core::custom_actions::binds::{Bound, Menus, Scope, Section, Surface};
use tde_core::custom_actions::{ActionDef, Context, Facts, RexAt, Var, find};
use tde_core::{EntityKind, Item, ItemId};

use crate::entry::{Entries, Entry, HostStatus, RowKind};
use crate::keys::Key;

/// The config's actions and what reads git for them, shared by a surface.
#[derive(Clone)]
pub struct Actions {
    /// `actions:`, in config order.
    pub defs: Arc<Vec<ActionDef>>,
    /// What git knows of a row's directory.
    pub facts: Arc<dyn Facts + Send + Sync>,
    /// `menus:`, as the config sets it.
    pub menus: Arc<Menus>,
    /// The keys that run an action, every scope ([`bindings`]).
    pub bound: Arc<Vec<Bound>>,
}

impl std::fmt::Debug for Actions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Actions")
            .field("defs", &self.defs)
            .field("menus", &self.menus)
            .field("bound", &self.bound)
            .finish_non_exhaustive()
    }
}

impl Default for Actions {
    fn default() -> Self {
        Self {
            defs: Arc::new(Vec::new()),
            facts: Arc::new(tde_core::custom_actions::NoFacts),
            menus: Arc::new(Menus::new()),
            bound: Arc::new(Vec::new()),
        }
    }
}

/// The keys that run your actions, from `keys:`, each action's `key` and its
/// `bind:` ([`tde_core::custom_actions::binds::bindings`]). A loaded config has been
/// checked already, a `bind:` on a key tde binds by default included; the error
/// (`actions[lazygit].bind[1]: …`) is for a config built some other way.
pub fn bindings(config: &tde_core::Config) -> Result<Vec<Bound>, String> {
    tde_core::custom_actions::binds::bindings(&config.keys, &config.actions)
        .map_err(|(entry, message)| format!("{entry}: {message}"))
}

/// An action a menu offers for a row, with the letter that runs it there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offered {
    /// The key in the menu: the action's own `key` when it is a free character,
    /// else the next free digit; `None` when none is left (Enter still runs it).
    pub key: Option<char>,
    /// Its name.
    pub name: String,
    /// Whether git has still to say if it applies: run now, it opens once git has
    /// answered, or says why it does not apply.
    pub loading: bool,
}

impl Actions {
    /// The config's actions, menus and keys ([`bindings`]), with `facts` to read
    /// git. Fails on a `bind:` that takes a key tde binds without `override`.
    pub fn from_config(
        config: &tde_core::Config,
        facts: Arc<dyn Facts + Send + Sync>,
    ) -> Result<Self, String> {
        Ok(Self {
            defs: Arc::new(config.actions.clone()),
            facts,
            menus: Arc::new(config.menus.clone()),
            bound: Arc::new(bindings(config)?),
        })
    }

    /// Whether there are any.
    pub fn is_empty(&self) -> bool {
        self.defs.is_empty()
    }

    /// `cx` with what git knows of its directory read in.
    pub fn probed(&self, mut cx: Context) -> Context {
        let change = self.defs.iter().any(ActionDef::needs_change);
        cx.probe(self.facts.as_ref(), change);
        cx
    }

    /// Whether any action needs git's answer for a row ([`ActionDef::needs_facts`]).
    pub fn needs_facts(&self) -> bool {
        self.defs.iter().any(ActionDef::needs_facts)
    }

    /// The menu of `surface` ([`tde_core::custom_actions::binds::menu`]).
    pub fn menu(&self, surface: Surface) -> Vec<Section> {
        tde_core::custom_actions::binds::menu(surface, &self.menus, &self.defs)
    }

    /// Your actions in the menu of `surface`, in its order.
    pub fn menu_actions(&self, surface: Surface) -> Vec<String> {
        tde_core::custom_actions::binds::menu_actions(surface, &self.menus, &self.defs)
    }

    /// The action `key` runs in `scope`, if one does.
    pub fn key_action(&self, scope: Scope, key: Key) -> Option<&str> {
        self.bound
            .iter()
            .find(|b| b.scope == scope && b.key == key)
            .map(|b| b.action.as_str())
    }

    /// The keys that run an action in `scope`, in order.
    pub fn keys_in(&self, scope: Scope) -> Vec<&Bound> {
        self.bound.iter().filter(|b| b.scope == scope).collect()
    }

    /// The actions among `names` (in that order) that apply to `cx` (already
    /// [`Actions::probed`]), keyed for a menu whose own keys are `taken`.
    pub fn offered(&self, names: &[String], cx: &Context, taken: &[char]) -> Vec<Offered> {
        self.keyed(
            self.named(names)
                .filter(|a| a.check(cx).is_ok())
                .map(|a| (a, false)),
            taken,
        )
    }

    /// [`Actions::offered`] before git has answered for `cx`: the actions that need
    /// no git and apply, and every one that needs git, marked loading. On a remote
    /// row every action waits for how its host is reached.
    pub fn offered_loading(&self, names: &[String], cx: &Context, taken: &[char]) -> Vec<Offered> {
        self.keyed(
            self.named(names).filter_map(|a| {
                if a.needs_facts() || !cx.local {
                    Some((a, true))
                } else {
                    a.check(cx).is_ok().then_some((a, false))
                }
            }),
            taken,
        )
    }

    fn named<'a>(&'a self, names: &'a [String]) -> impl Iterator<Item = &'a ActionDef> + 'a {
        names.iter().filter_map(|n| find(&self.defs, n).ok())
    }

    fn keyed<'a>(
        &self,
        actions: impl Iterator<Item = (&'a ActionDef, bool)>,
        taken: &[char],
    ) -> Vec<Offered> {
        let mut used: Vec<char> = taken.to_vec();
        actions
            .map(|(a, loading)| {
                let action_key = a.key.as_ref().and_then(|k| match k.key() {
                    Key::Char(c) if !used.contains(&c) => Some(c),
                    _ => None,
                });
                let key = action_key.or_else(|| ('1'..='9').find(|d| !used.contains(d)));
                used.extend(key);
                Offered {
                    key,
                    name: a.name.clone(),
                    loading,
                }
            })
            .collect()
    }
}

/// What git says of a row's directory, read off the UI thread: one read at a time
/// on a worker ([`crate::worker::Fetch`]), kept per directory while the surface is
/// open, so a menu opens at once and a row read before is not read again.
pub struct Prober {
    actions: Actions,
    fetch: crate::worker::Fetch<(ProbeKey, Context), Context>,
    /// The probed context of each read, by [`probe_key`]: a directory, or a remote
    /// row's host.
    cache: std::collections::HashMap<ProbeKey, Context>,
    /// A row asked for while another was being read: read next.
    want: Option<Context>,
}

impl std::fmt::Debug for Prober {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Prober")
            .field("cached", &self.cache.len())
            .field("fetch", &self.fetch)
            .finish_non_exhaustive()
    }
}

/// How long a read may take before the surface stops waiting on it (the git
/// runner's own bound is shorter).
const PROBE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);

impl Prober {
    /// A prober for `actions`.
    pub fn new(actions: Actions) -> Self {
        Self::with_deadline(actions, PROBE_DEADLINE)
    }

    /// A prober for `actions` that stops waiting on a read after `deadline`.
    pub fn with_deadline(actions: Actions, deadline: std::time::Duration) -> Self {
        let a = actions.clone();
        let fetch = crate::worker::Fetch::with_arg(
            move |cx: Context| (probe_key(&cx), a.probed(cx)),
            deadline,
        );
        Self {
            actions,
            fetch,
            cache: std::collections::HashMap::new(),
            want: None,
        }
    }

    /// The actions it reads for.
    pub const fn actions(&self) -> &Actions {
        &self.actions
    }

    /// `cx` with what git knows of its directory, if that is known: at once for a
    /// row nothing is asked about (no directory, no action that needs git, no
    /// actions) and for a directory read before. A remote row asks how its host is
    /// reached, once per host and Rex session. Else `None`, and the read is started.
    pub fn get(&mut self, cx: &Context) -> Option<Context> {
        let asks = if cx.local {
            cx.dir.is_some() && self.actions.needs_facts()
        } else {
            !self.actions.is_empty()
        };
        if !asks {
            return Some(cx.clone());
        }
        if let Some(probed) = self.cache.get(&probe_key(cx)) {
            let mut out = cx.clone();
            out.checkout.clone_from(&probed.checkout);
            out.via.clone_from(&probed.via);
            for (var, value) in &probed.values {
                out.values.entry(*var).or_insert_with(|| value.clone());
            }
            return Some(out);
        }
        if !self.fetch.start_with(cx.clone()) {
            self.want = Some(cx.clone());
        }
        None
    }

    /// Take in a read that has come, and start the one waiting. Never waits.
    /// Returns whether one came.
    pub fn tick(&mut self) -> bool {
        let Some((dir, probed)) = self.fetch.poll() else {
            return false;
        };
        self.cache.insert(dir, probed);
        if let Some(next) = self.want.take()
            && !self.cache.contains_key(&probe_key(&next))
        {
            let _ = self.fetch.start_with(next);
        }
        true
    }

    /// Whether a read is out and not yet past its deadline: the surface should look
    /// again soon. A stalled read is not busy, so a hung git does not keep the
    /// surface waking; its answer is still taken in if it ever comes.
    pub fn busy(&self) -> bool {
        self.fetch.busy() && !self.fetch.stalled()
    }

    /// Whether the read out is past its deadline: git has not answered.
    pub fn stalled(&self) -> bool {
        self.fetch.stalled()
    }

    /// Forget every read: the checkouts may have moved on.
    pub fn forget(&mut self) {
        self.cache.clear();
    }
}

/// What a read for a row is kept under.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum ProbeKey {
    /// A local row: its directory, which git is asked about.
    Dir(String),
    /// A remote row: its host and Rex session, which say how it is reached.
    Remote {
        host: Option<String>,
        rex: Option<tde_core::custom_actions::RexAt>,
    },
}

/// The key `cx`'s read is kept under.
fn probe_key(cx: &Context) -> ProbeKey {
    if cx.local {
        ProbeKey::Dir(cx.dir.clone().unwrap_or_default())
    } else {
        ProbeKey::Remote {
            host: cx.host.clone(),
            rex: cx.rex.clone(),
        }
    }
}

/// What a portal row says of itself: its kind, state, host and directory, the Rex
/// session it is in, and on another host the worktree and branch the snapshot
/// (`entries`) gives its session.
pub fn context_of(e: &Entry, entries: &Entries) -> Context {
    let kind = match e.row {
        RowKind::Session => Some(EntityKind::Session),
        RowKind::Agent => Some(EntityKind::Agent),
        RowKind::Conversation => Some(EntityKind::Conversation),
        RowKind::Project => Some(EntityKind::Project),
        RowKind::Bookmark => e.target.as_ref().map(|(_, k)| *k),
    };
    let mut cx = Context {
        kind,
        state: e.shown_state(),
        host: Some(e.host.to_string()),
        local: e.host_status == HostStatus::Local,
        dir: e.path.clone(),
        rex: RexAt::of_ids(
            e.session.as_ref().map(ItemId::as_str),
            e.pane.as_ref().map(ItemId::as_str),
        ),
        ..Context::default()
    };
    from_snapshot(&mut cx, entries, e.session.as_ref());
    cx
}

/// On a remote row, `{worktree}` and `{branch}` from the snapshot's worktree of
/// `session`: git is never run on another host.
fn from_snapshot(cx: &mut Context, entries: &Entries, session: Option<&ItemId>) {
    if cx.local {
        return;
    }
    if let Some(w) = session.and_then(|s| entries.worktrees.get(s)) {
        cx.values.insert(Var::Worktree, w.path.clone());
        if let Some(b) = &w.branch {
            cx.values.insert(Var::Branch, b.clone());
        }
    }
}

/// What a pane says of itself: a pane, or the agent running in it (`agent`, its
/// row), with the pane's directory. `local` when it is on this machine; on another
/// host, `{worktree}` and `{branch}` come from its session's worktree in `entries`.
pub fn pane_context(pane: &Item, agent: Option<&Entry>, local: bool, entries: &Entries) -> Context {
    let dir = match &pane.detail {
        tde_core::Detail::Pane { cwd, .. } => cwd.clone(),
        _ => None,
    };
    let session = agent.and_then(|a| a.session.clone()).or_else(|| {
        entries
            .panes
            .iter()
            .find(|(_, panes)| panes.iter().any(|p| p.id == pane.id))
            .map(|(s, _)| s.clone())
    });
    let mut cx = Context {
        kind: Some(if agent.is_some() {
            EntityKind::Agent
        } else {
            pane.kind()
        }),
        state: agent.and_then(Entry::shown_state).or(pane.state),
        host: Some(pane.host.to_string()),
        local,
        dir,
        rex: RexAt::of_ids(session.as_ref().map(ItemId::as_str), Some(pane.id.as_str())),
        ..Context::default()
    };
    from_snapshot(&mut cx, entries, session.as_ref());
    cx
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The actions of a config holding `yaml`, an `actions:` list.
    pub(crate) fn defs(yaml: &str) -> Vec<ActionDef> {
        tde_core::Config::parse(yaml, std::path::Path::new("/path/to/config.yaml"))
            .expect("valid")
            .actions
    }

    #[test]
    fn offered_actions_take_their_own_free_key_or_a_digit() {
        let a = Actions {
            defs: Arc::new(defs(
                "actions:\n\
                 - {name: lg, run: lazygit, key: g}\n\
                 - {name: dash, run: gh dash, key: s}\n\
                 - {name: plain, run: top}\n\
                 - {name: hidden, run: 'tuicr {mr}'}\n",
            )),
            ..Actions::default()
        };
        let names: Vec<String> = a.defs.iter().map(|d| d.name.clone()).collect();
        let got = a.offered(&names, &Context::default(), &['s', 'n']);
        assert_eq!(
            got,
            [
                Offered {
                    key: Some('g'),
                    name: "lg".to_owned(),
                    loading: false,
                },
                Offered {
                    key: Some('1'),
                    name: "dash".to_owned(),
                    loading: false,
                },
                Offered {
                    key: Some('2'),
                    name: "plain".to_owned(),
                    loading: false,
                },
            ],
            "s is the menu's own; hidden has no {{mr}}"
        );
    }

    /// Facts that reach `my-host` over ssh, and panic if git is asked.
    struct SshOnly;

    impl Facts for SshOnly {
        fn checkout(&self, _: &str) -> Option<tde_core::custom_actions::Checkout> {
            panic!("a remote row is never probed with git")
        }
        fn change(&self, _: &str) -> Option<String> {
            panic!("a remote row is never probed with git")
        }
        fn reach(&self, host: &str) -> tde_core::custom_actions::Reach {
            tde_core::custom_actions::Reach {
                rex: false,
                ssh: host == "my-host",
            }
        }
    }

    #[test]
    fn a_remote_row_waits_for_how_its_host_is_reached_then_runs_over_ssh() {
        let a = Actions {
            defs: Arc::new(defs("actions:\n- {name: top, run: top}\n")),
            facts: Arc::new(SshOnly),
            ..Actions::default()
        };
        let names = vec!["top".to_owned()];
        let mut prober = Prober::new(a.clone());
        let row = Context {
            kind: Some(EntityKind::Session),
            host: Some("my-host".to_owned()),
            local: false,
            dir: Some("/path/to/api".to_owned()),
            ..Context::default()
        };
        assert!(prober.get(&row).is_none(), "asked off the UI thread");
        assert!(
            a.offered_loading(&names, &row, &[])[0].loading,
            "offered, loading"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !prober.tick() {
            assert!(std::time::Instant::now() < deadline, "the read came");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let cx = prober.get(&row).expect("known now");
        let p = a.defs[0].prepare(&cx).expect("over ssh");
        assert_eq!(p.argv[..4], ["ssh", "-t", "--", "my-host"]);
        // Another host is not reached: hidden, and said why.
        let mut far = row.clone();
        far.host = Some("elsewhere".to_owned());
        let _ = prober.get(&far);
        while !prober.tick() {
            assert!(std::time::Instant::now() < deadline, "the read came");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let cx = prober.get(&far).expect("known now");
        assert!(a.offered(&names, &cx, &[]).is_empty());
    }
}
