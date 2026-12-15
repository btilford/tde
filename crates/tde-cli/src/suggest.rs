//! Suggested actions on this machine (criterion 6 of the custom actions story):
//! the hook event log's events matched to the actions `on` them, on the rows the
//! multiplexer reports ([`tde_core::custom_actions::suggest`]).
//!
//! The nav and the status bar compute them on each snapshot, from the log they
//! read for the agents anyway ([`crate::nav::read_log`]): no watcher of their own.
//! `!` in the nav and `prefix a !` (`tde run --suggested`) run the newest one and
//! remember it as acted on (`actions/seen.json` in the state directory), so every
//! surface stops offering it. An `auto: true` action is opened by the first surface
//! to see its event, without focus ([`open_auto`]).

use std::path::Path;

use tde_adapters::action_facts::{LiveFacts, SampleFacts, ssh_config_path};
use tde_adapters::{Adapter as _, Fake};
use tde_core::custom_actions::suggest::{self, Happened, Happening, Resolved, Suggestion};
use tde_core::custom_actions::{ActionDef, Event, Facts};
use tde_core::{Config, Detail, EntityKind, HostId, Item, ItemId};
use tde_store::suggested::{Seen, claim_auto, happened};

/// The suggestions on `items`, this machine's rows (agents added), from `events`,
/// the log: newest first.
pub(crate) fn live(
    config: &Config,
    items: &[Item],
    host: &HostId,
    events: &[tde_store::Event],
    now: i64,
) -> Vec<Suggestion> {
    if config.actions.iter().all(|a| a.on.is_empty()) {
        return Vec::new();
    }
    let seen = tde_store::state_dir()
        .ok()
        .and_then(|d| Seen::new(&d).ids().ok())
        .unwrap_or_default();
    let facts = LiveFacts::new(
        tde_adapters::BoundedRunner::within(std::time::Duration::from_secs(2)),
        ssh_config_path(),
    );
    let on = On {
        actions: &config.actions,
        items,
        host,
        seen: &seen,
        now,
        facts: &facts,
    };
    on.suggest(&happened(events), |h| row_of(items, host, h))
}

/// What suggestions are matched against: the actions, the rows (`items` on
/// `host`), what is seen, the time and how git is read.
struct On<'a> {
    actions: &'a [ActionDef],
    items: &'a [Item],
    host: &'a HostId,
    seen: &'a std::collections::BTreeSet<String>,
    now: i64,
    facts: &'a dyn Facts,
}

impl On<'_> {
    /// The suggestions of `happened`, each on the row `row` finds.
    fn suggest(
        &self,
        happened: &[Happened],
        row: impl Fn(&Happened) -> Option<String>,
    ) -> Vec<Suggestion> {
        let on: Vec<&ActionDef> = self.actions.iter().filter(|a| !a.on.is_empty()).collect();
        let change = on.iter().any(|a| a.needs_change());
        let git = on.iter().any(|a| a.needs_facts());
        suggest::suggest(happened, self.actions, self.seen, self.now, |h| {
            let target = row(h)?;
            let (mut cx, shown) =
                crate::run_action::resolve(self.items, self.host, &target, |_| None::<ItemId>)
                    .ok()?;
            // A remote row is probed for how it is reached; a local one only when
            // an action asks git.
            if git || !cx.local {
                cx.probe(self.facts, change);
            }
            Some(Resolved { target, shown, cx })
        })
    }
}

/// The row an event is on: its pane, when the multiplexer reports it, else a pane
/// of the user's in the directory it was written in.
fn row_of(items: &[Item], host: &HostId, h: &Happened) -> Option<String> {
    if let Some((mux, pane)) = h.key.split_once(':')
        && matches!(mux, "tmux" | "zellij" | "rex")
    {
        let want = ItemId::on_host(EntityKind::Pane, host, &format!("{mux}/{pane}"));
        if let Some(i) = items.iter().find(|i| i.id.is_pane(&want)) {
            return Some(i.id.as_str().to_owned());
        }
    }
    let cwd = h.cwd.as_deref()?;
    items
        .iter()
        .find(|i| matches!(&i.detail, Detail::Pane { cwd: Some(c), chrome: None, .. } if c == cwd))
        .map(|i| i.id.as_str().to_owned())
}

/// When the sample's agents finished: a minute and a half before its clock.
const SAMPLE_AGO: i64 = 90;

/// The sample's suggestions (`--fake`): each finished agent of the sample is an
/// `agent.done`, matched to `actions` with the sample's facts. Nothing is seen.
pub(crate) fn sample(actions: &[ActionDef]) -> Vec<Suggestion> {
    let Ok(items) = Fake::sample().snapshot() else {
        return Vec::new();
    };
    let now = tde_adapters::fake::FAKE_NOW;
    let happened: Vec<Happened> = items
        .iter()
        .filter(|i| {
            matches!(i.detail, Detail::Agent { .. }) && i.state == Some(tde_core::State::Done)
        })
        .map(|i| Happened {
            key: i.id.as_str().to_owned(),
            at: now - SAMPLE_AGO,
            what: Happening::Event(Event::AgentDone),
            cwd: None,
        })
        .collect();
    let host = HostId::new("host-a");
    let seen = std::collections::BTreeSet::new();
    let on = On {
        actions,
        items: &items,
        host: &host,
        seen: &seen,
        now,
        facts: &SampleFacts,
    };
    on.suggest(&happened, |h| Some(h.key.clone()))
}

/// The newest suggestion on this machine now: what `tde run --suggested` runs.
pub(crate) fn newest(config: &Config) -> anyhow::Result<Option<Suggestion>> {
    if config.actions.iter().all(|a| a.on.is_empty()) {
        return Ok(None);
    }
    let mut warnings = Vec::new();
    let crate::LocalRead {
        mut items, host, ..
    } = crate::read_local(
        config,
        tde_adapters::mux::Env::from_process(),
        true,
        &mut |w| warnings.push(w),
    )?;
    for w in &warnings {
        eprintln!("tde: {w}");
    }
    let (statuses, events) = crate::nav::read_log()?;
    let now = crate::unix_now();
    crate::nav::add_agents(
        &mut items,
        &host,
        &statuses,
        now,
        crate::nav::timeouts(config),
    );
    Ok(live(config, &items, &host, &events, now).into_iter().next())
}

/// Remember `s` as acted on or dismissed, so no surface offers it again. A record
/// that cannot be written is said on stderr: the action still runs.
pub(crate) fn mark_seen(s: &Suggestion) {
    let marked = tde_store::state_dir()
        .map_err(anyhow::Error::from)
        .and_then(|d| Ok(Seen::new(&d).mark(s, crate::unix_now())?));
    if let Err(e) = marked {
        eprintln!("tde: remembering the suggestion: {e:#}");
    }
}

/// Open the `auto` suggestions new enough to ([`suggest::opens_now`]) without
/// focus, each by the one surface that claims it first, and take them out of
/// `list`: opened, they are no longer suggested. A claim or open that fails leaves
/// it suggested.
pub(crate) fn open_auto(config_path: &Path, list: &mut Vec<Suggestion>, now: i64) {
    let Ok(state) = tde_store::state_dir() else {
        return;
    };
    open_auto_in(&state, list, now, |s| {
        crate::run_action::launch_with(config_path, &s.action, &s.target, false, &["--no-focus"])
            .map(drop)
    });
}

/// [`open_auto`] with the state directory and the opener given.
fn open_auto_in(
    state: &Path,
    list: &mut Vec<Suggestion>,
    now: i64,
    mut open: impl FnMut(&Suggestion) -> Result<(), String>,
) {
    list.retain(|s| {
        if !suggest::opens_now(s, now) {
            return true;
        }
        match claim_auto(state, s) {
            // Another surface has it.
            Ok(false) => false,
            Ok(true) => match open(s) {
                Ok(()) => {
                    let _ = Seen::new(state).mark(s, now);
                    false
                }
                Err(e) => {
                    eprintln!("tde: {} on {}: {e}", s.action, s.shown);
                    true
                }
            },
            Err(_) => true,
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actions(yaml: &str) -> Vec<ActionDef> {
        let config = Config::parse(yaml, Path::new("/path/to/config.yaml")).expect("config");
        config.actions
    }

    #[test]
    fn the_samples_done_agent_is_suggested_and_a_session_only_action_is_not() {
        let a = actions(
            "actions:\n  - name: review\n    run: tuicr\n    on: [agent.done]\n  \
             - name: sessions\n    run: tuicr\n    on: [agent.done]\n    when: {kind: [session]}\n",
        );
        let got = sample(&a);
        assert!(!got.is_empty());
        assert!(got.iter().all(|s| s.action == "review"), "{got:?}");
        assert!(got.iter().all(|s| s.event == Event::AgentDone));
        assert!(sample(&actions("actions:\n  - name: lg\n    run: lazygit\n")).is_empty());
    }

    #[test]
    fn an_event_finds_its_pane_or_a_pane_in_its_directory() {
        let host = HostId::new("host-a");
        let pane = |key: &str, chrome: Option<&str>| {
            Item::new(
                ItemId::on_host(EntityKind::Pane, &host, key),
                key,
                host.clone(),
                tde_core::Profile::Personal,
                Detail::Pane {
                    cwd: Some("/path/to/api".to_owned()),
                    command: None,
                    chrome: chrome.map(str::to_owned),
                    title: None,
                    idle: false,
                },
            )
        };
        let items = [pane("tmux/%1", Some("nav")), pane("tmux/%3", None)];
        let h = |key: &str, cwd: Option<&str>| Happened {
            key: key.to_owned(),
            at: 0,
            what: Happening::Moved,
            cwd: cwd.map(str::to_owned),
        };
        assert_eq!(
            row_of(&items, &host, &h("tmux:%1", None)).as_deref(),
            Some("pane:host-a:tmux/%1")
        );
        // By directory: the user's pane, never tde's own.
        assert_eq!(
            row_of(&items, &host, &h("dir:/path/to/api", Some("/path/to/api"))).as_deref(),
            Some("pane:host-a:tmux/%3")
        );
        assert_eq!(row_of(&items, &host, &h("tmux:%9", None)), None);
    }

    fn auto(at: i64) -> Suggestion {
        Suggestion {
            action: "ci".into(),
            event: Event::PipelineFailed,
            at,
            key: "tmux:%1".into(),
            target: "pane:host-a:tmux/%1".into(),
            shown: "api".into(),
            auto: true,
        }
    }

    #[test]
    fn an_auto_action_opens_once_across_surfaces_and_old_events_stay_suggestions() {
        let state =
            std::env::temp_dir().join(format!("tde-cli-suggest-auto-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&state);
        let now = 1_000;
        let mut opened = Vec::new();
        // The nav and the status bar see the same event.
        for _surface in 0..2 {
            let mut list = vec![auto(now - 10), auto(now - suggest::AUTO_WITHIN - 1)];
            open_auto_in(&state, &mut list, now, |s| {
                opened.push(s.id());
                Ok(())
            });
            assert_eq!(list.len(), 1, "the old one is only suggested");
            assert_eq!(list[0].at, now - suggest::AUTO_WITHIN - 1);
        }
        assert_eq!(opened, [auto(now - 10).id()], "exactly once");
        let seen = Seen::new(&state).ids().expect("seen");
        assert!(seen.contains(&auto(now - 10).id()));
        let _ = std::fs::remove_dir_all(&state);
    }
}
