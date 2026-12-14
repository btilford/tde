//! Custom actions (`actions:`) as the surfaces offer them: what a row says of
//! itself for an action's variables and `when` ([`context_of`]), and the actions
//! that apply to it, each with a key for a menu ([`Offered`]).

use std::sync::Arc;

use tde_core::custom_actions::{ActionDef, Context, Facts, matching};
use tde_core::{EntityKind, Item};

use crate::entry::{Entry, HostStatus, RowKind};
use crate::keys::Key;

/// The config's actions and what reads git for them, shared by a surface.
#[derive(Clone)]
pub struct Actions {
    /// `actions:`, in config order.
    pub defs: Arc<Vec<ActionDef>>,
    /// What git knows of a row's directory.
    pub facts: Arc<dyn Facts + Send + Sync>,
}

impl std::fmt::Debug for Actions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Actions")
            .field("defs", &self.defs)
            .finish_non_exhaustive()
    }
}

impl Default for Actions {
    fn default() -> Self {
        Self {
            defs: Arc::new(Vec::new()),
            facts: Arc::new(tde_core::custom_actions::NoFacts),
        }
    }
}

/// An action a menu offers for a row, with the letter that runs it there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offered {
    /// The key in the menu: the action's own `key` when it is a free character,
    /// else the next free digit; `None` when none is left (Enter still runs it).
    pub key: Option<char>,
    /// Its name.
    pub name: String,
}

impl Actions {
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

    /// The actions that apply to `cx` (already [`Actions::probed`]), keyed for a
    /// menu whose own keys are `taken`.
    pub fn offered(&self, cx: &Context, taken: &[char]) -> Vec<Offered> {
        let mut used: Vec<char> = taken.to_vec();
        matching(&self.defs, cx)
            .into_iter()
            .map(|a| {
                let own = a.key.as_ref().and_then(|k| match k.key() {
                    Key::Char(c) if !used.contains(&c) => Some(c),
                    _ => None,
                });
                let key = own.or_else(|| ('1'..='9').find(|d| !used.contains(d)));
                used.extend(key);
                Offered {
                    key,
                    name: a.name.clone(),
                }
            })
            .collect()
    }
}

/// What a portal row says of itself: its kind, state, host and directory.
pub fn context_of(e: &Entry) -> Context {
    let kind = match e.row {
        RowKind::Session => Some(EntityKind::Session),
        RowKind::Agent => Some(EntityKind::Agent),
        RowKind::Conversation => Some(EntityKind::Conversation),
        RowKind::Project => Some(EntityKind::Project),
        RowKind::Bookmark => e.target.as_ref().map(|(_, k)| *k),
    };
    Context {
        kind,
        state: e.shown_state(),
        host: Some(e.host.to_string()),
        local: e.host_status == HostStatus::Local,
        dir: e.path.clone(),
        ..Context::default()
    }
}

/// What a pane says of itself: a pane, or the agent running in it (`agent`, its
/// row), with the pane's directory. `local` when it is on this machine.
pub fn pane_context(pane: &Item, agent: Option<&Entry>, local: bool) -> Context {
    let dir = match &pane.detail {
        tde_core::Detail::Pane { cwd, .. } => cwd.clone(),
        _ => None,
    };
    Context {
        kind: Some(if agent.is_some() {
            EntityKind::Agent
        } else {
            pane.kind()
        }),
        state: agent.and_then(Entry::shown_state).or(pane.state),
        host: Some(pane.host.to_string()),
        local,
        dir,
        ..Context::default()
    }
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
        let got = a.offered(&Context::default(), &['s', 'n']);
        assert_eq!(
            got,
            [
                Offered {
                    key: Some('g'),
                    name: "lg".to_owned()
                },
                Offered {
                    key: Some('1'),
                    name: "dash".to_owned()
                },
                Offered {
                    key: Some('2'),
                    name: "plain".to_owned()
                },
            ],
            "s is the menu's own; hidden has no {{mr}}"
        );
    }
}
