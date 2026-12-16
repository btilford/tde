//! Suggested actions on this machine (criterion 6 of the custom actions story):
//! the hook event log's events matched to the actions `on` them, on the rows the
//! multiplexer reports ([`tde_core::custom_actions::suggest`]).
//!
//! The nav and the status bar compute them on each snapshot, from the log they
//! read for the agents anyway ([`crate::nav::read_log`]): no watcher of their own.
//! `!` in the nav and `prefix a !` (`tde run --suggested`) run the newest one and,
//! once it opened, remember it as acted on (`actions/seen/` in the state
//! directory), so every surface stops offering it. An `auto: true` action is opened
//! by the first surface to see its event, without focus, beside the event's pane
//! ([`open_auto`]): the nav and `tde status --follow`, never a one-off read.

use std::collections::BTreeSet;
use std::path::Path;

use tde_adapters::action_facts::{LiveFacts, SampleFacts, ssh_config_path};
use tde_adapters::{Adapter as _, Fake};
use tde_core::custom_actions::suggest::{
    self, Happened, Happening, Resolved, Suggestion, SuggestionId,
};
use tde_core::custom_actions::{ActionDef, Event, Facts, suggests};
use tde_core::{Config, Detail, EntityKind, HostId, Item, ItemId};
use tde_store::suggested::{Claim, LogKey, Seen, claim_auto, happened, opened_auto, release_auto};

/// The suggestions on `items`, this machine's rows (agents added), from `events`,
/// the log: newest first.
pub(crate) fn live(
    config: &Config,
    items: &[Item],
    host: &HostId,
    events: &[tde_store::Event],
    now: i64,
) -> Vec<Suggestion> {
    if !suggests(&config.actions) {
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
    let matcher = Matcher {
        actions: &config.actions,
        items,
        host,
        seen: &seen,
        now,
        facts: &facts,
    };
    matcher.suggest(&happened(events), |h| row_of(items, host, h))
}

/// What suggestions are matched against: the actions, the rows (`items` on
/// `host`), what is seen, the time and how git is read.
struct Matcher<'a> {
    actions: &'a [ActionDef],
    items: &'a [Item],
    host: &'a HostId,
    seen: &'a BTreeSet<SuggestionId>,
    now: i64,
    facts: &'a dyn Facts,
}

impl Matcher<'_> {
    /// The suggestions of `happened`, each on the row `row` finds.
    fn suggest(
        &self,
        happened: &[Happened],
        row: impl Fn(&Happened) -> Option<ItemId>,
    ) -> Vec<Suggestion> {
        let on: Vec<&ActionDef> = self.actions.iter().filter(|a| !a.on.is_empty()).collect();
        let change = on.iter().any(|a| a.needs_change());
        let git = on.iter().any(|a| a.needs_facts());
        suggest::suggest(happened, self.actions, self.seen, self.now, |h| {
            let target = row(h)?;
            let (mut cx, shown) =
                crate::run_action::resolve(self.items, self.host, target.as_str(), |_| {
                    None::<ItemId>
                })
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
/// of the user's ([`pane_in`]) in the directory it was written in.
fn row_of(items: &[Item], host: &HostId, h: &Happened) -> Option<ItemId> {
    if let LogKey::Pane { mux, pane } = LogKey::parse(&h.key) {
        let want = ItemId::on_host(EntityKind::Pane, host, &format!("{}/{pane}", mux.name()));
        if let Some(i) = items.iter().find(|i| i.id.is_pane(&want)) {
            return Some(i.id.clone());
        }
    }
    pane_in(items, h.cwd.as_deref()?)
}

/// The user's pane (never tde's own) for directory `dir`: one whose directory is
/// `dir` or holds it, the deepest first, then the one active last, then by id, so
/// every surface picks the same.
fn pane_in(items: &[Item], dir: &str) -> Option<ItemId> {
    // By path components, so `/path/to/api` does not hold `/path/to/api-old`, on
    // any platform's separators.
    let holds = |cwd: &str| Path::new(dir).starts_with(Path::new(cwd));
    items
        .iter()
        .filter_map(|i| match &i.detail {
            Detail::Pane {
                cwd: Some(c),
                chrome: None,
                ..
            } if holds(c) => Some((c.len(), i.changed_at, std::cmp::Reverse(&i.id), i)),
            _ => None,
        })
        .max_by(|a, b| (a.0, a.1, &a.2).cmp(&(b.0, b.1, &b.2)))
        .map(|(.., i)| i.id.clone())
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
            trusted: true,
        })
        .collect();
    let host = HostId::new("host-a");
    let matcher = Matcher {
        actions,
        items: &items,
        host: &host,
        seen: &BTreeSet::new(),
        now,
        facts: &SampleFacts,
    };
    matcher.suggest(&happened, |h| Some(ItemId::new(h.key.clone())))
}

/// The newest suggestion on this machine now: what `tde run --suggested` runs.
pub(crate) fn newest(config: &Config) -> anyhow::Result<Option<Suggestion>> {
    if !suggests(&config.actions) {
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
        .and_then(|d| Ok(Seen::new(&d).mark(s)?));
    if let Err(e) = marked {
        eprintln!("tde: remembering the suggestion: {e:#}");
    }
}

/// Whether `target` is a zellij pane: zellij cannot open one without focus, so an
/// `auto` action there stays a suggestion.
fn on_zellij(target: &ItemId) -> bool {
    target
        .as_str()
        .splitn(3, ':')
        .nth(2)
        .is_some_and(|key| key.starts_with("zellij/"))
}

/// Open the `auto` suggestions new enough to ([`suggest::opens_now`]) without
/// focus, beside their own pane, each by the one surface that claims it first, and
/// take them out of `list`: opened, they are no longer suggested. One that opened
/// on its row lately ([`Claim::Limited`]), or whose open fails, stays suggested; a
/// failure goes to the actions log, the surface having no line to say it on.
pub(crate) fn open_auto(config_path: &Path, list: &mut Vec<Suggestion>, now: i64) {
    let Ok(state) = tde_store::state_dir() else {
        return;
    };
    open_auto_in(&state, list, now, |o| {
        crate::run_action::launch_with(config_path, o.name, o.target, false, false, Some(o.beside))
            .map(drop)
    });
}

/// How an `auto` action opens: never with focus.
#[derive(Debug, PartialEq, Eq)]
struct AutoOpen<'a> {
    /// The action.
    name: &'a str,
    /// Its row.
    target: &'a str,
    /// The pane it opens beside: the event's own, not the surface's.
    beside: &'a str,
}

impl<'a> AutoOpen<'a> {
    fn of(s: &'a Suggestion) -> Self {
        Self {
            name: &s.action,
            target: s.target.as_str(),
            beside: s.target.as_str(),
        }
    }
}

/// [`open_auto`] with the state directory and the opener given.
fn open_auto_in(
    state: &Path,
    list: &mut Vec<Suggestion>,
    now: i64,
    mut open: impl FnMut(&AutoOpen<'_>) -> Result<(), String>,
) {
    let problem = |s: &Suggestion, e: &str| {
        crate::run_action::log_problem(state, &s.action, s.target.as_str(), e);
    };
    list.retain(|s| {
        if !suggest::opens_now(s, now) || on_zellij(&s.target) {
            return true;
        }
        match claim_auto(state, s, now) {
            Ok(Claim::Taken) => false,
            Ok(Claim::Limited) => true,
            Ok(Claim::Won) => match open(&AutoOpen::of(s)) {
                Ok(()) => {
                    if let Err(e) = opened_auto(state, s, now) {
                        problem(s, &format!("{e}"));
                    }
                    if let Err(e) = Seen::new(state).mark(s) {
                        problem(s, &format!("{e}"));
                    }
                    false
                }
                Err(e) => {
                    problem(s, &format!("opening on its own: {e}"));
                    if let Err(e) = release_auto(state, s) {
                        problem(s, &format!("{e}"));
                    }
                    true
                }
            },
            Err(e) => {
                problem(s, &format!("claiming its open: {e}"));
                true
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nav::FakeSource;
    use crate::stagger::Stagger;
    use tde_adapters::fake::FAKE_NOW;
    use tde_tui::nav::{Nav, NavSource as _};

    fn actions(yaml: &str) -> Vec<ActionDef> {
        let config = Config::parse(yaml, Path::new("/path/to/config.yaml")).expect("config");
        config.actions
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/tmp"))
                .join(format!("tde-cli-suggest-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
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

    fn pane(host: &HostId, key: &str, cwd: &str, chrome: Option<&str>, active: i64) -> Item {
        Item::new(
            ItemId::on_host(EntityKind::Pane, host, key),
            key,
            host.clone(),
            tde_core::Profile::Personal,
            Detail::Pane {
                cwd: Some(cwd.to_owned()),
                command: None,
                chrome: chrome.map(str::to_owned),
                title: None,
                idle: false,
                foreground_started: None,
            },
        )
        .changed_at(active)
    }

    fn at(key: &str, cwd: Option<&str>) -> Happened {
        Happened {
            key: key.to_owned(),
            at: 0,
            what: Happening::Moved,
            cwd: cwd.map(str::to_owned),
            trusted: true,
        }
    }

    #[test]
    fn an_event_finds_its_pane_or_a_pane_in_its_directory() {
        let host = HostId::new("host-a");
        let items = [
            pane(&host, "tmux/%1", "/path/to/api", Some("nav"), 50),
            pane(&host, "tmux/%3", "/path/to/api", None, 10),
        ];
        let row = |h| row_of(&items, &host, &h).map(|i| i.as_str().to_owned());
        assert_eq!(
            row(at("tmux:%1", None)).as_deref(),
            Some("pane:host-a:tmux/%1")
        );
        // By directory: the user's pane, never tde's own.
        assert_eq!(
            row(at("dir:/path/to/api", Some("/path/to/api"))).as_deref(),
            Some("pane:host-a:tmux/%3")
        );
        assert_eq!(row(at("tmux:%9", None)), None);
    }

    #[test]
    fn a_directory_finds_the_deepest_pane_holding_it_then_the_one_active_last() {
        let host = HostId::new("host-a");
        let items = [
            pane(&host, "tmux/%1", "/path/to", None, 90),
            pane(&host, "tmux/%2", "/path/to/api", None, 10),
            pane(&host, "tmux/%3", "/path/to/api", None, 30),
            pane(&host, "tmux/%4", "/path/to/api-old", None, 99),
            pane(&host, "tmux/%5", "/path/to/api/src", None, 99),
        ];
        let find = |dir: &str| pane_in(&items, dir).map(|i| i.as_str().to_owned());
        assert_eq!(
            find("/path/to/api").as_deref(),
            Some("pane:host-a:tmux/%3"),
            "two panes in the directory: the one active last"
        );
        assert_eq!(
            find("/path/to/api/docs").as_deref(),
            Some("pane:host-a:tmux/%3")
        );
        assert_eq!(find("/path/to/web").as_deref(), Some("pane:host-a:tmux/%1"));
        assert_eq!(find("/elsewhere"), None);
        let mut tie = items.to_vec();
        tie[1] = tie[1].clone().changed_at(30);
        let first = pane_in(&tie, "/path/to/api");
        tie.reverse();
        assert_eq!(pane_in(&tie, "/path/to/api"), first, "in any order");
    }

    fn auto(at: i64) -> Suggestion {
        Suggestion {
            action: "ci".into(),
            event: Event::PipelineFailed,
            at,
            key: "tmux:%1".into(),
            target: ItemId::new("pane:host-a:tmux/%1"),
            shown: "api".into(),
            auto: true,
        }
    }

    #[test]
    fn an_auto_action_opens_once_across_surfaces_and_old_events_stay_suggestions() {
        let state = scratch("auto");
        let now = 1_000;
        let mut opened = Vec::new();
        // The nav and the status bar see the same event.
        for _surface in 0..2 {
            let mut list = vec![auto(now - 10), auto(now - suggest::AUTO_WITHIN - 1)];
            open_auto_in(&state, &mut list, now, |o| {
                opened.push(o.name.to_owned());
                Ok(())
            });
            assert_eq!(list.len(), 1, "the old one is only suggested");
            assert_eq!(list[0].at, now - suggest::AUTO_WITHIN - 1);
        }
        assert_eq!(opened, ["ci"], "exactly once");
        let seen = Seen::new(&state).ids().expect("seen");
        assert!(seen.contains(&auto(now - 10).id()));
        let _ = std::fs::remove_dir_all(&state);
    }

    #[test]
    fn a_failed_auto_open_stays_suggested_is_logged_and_is_tried_again() {
        let state = scratch("auto-fails");
        let now = 1_000;
        let mut list = vec![auto(now - 10)];
        open_auto_in(&state, &mut list, now, |_| Err("tmux refused".into()));
        assert_eq!(list.len(), 1, "still suggested");
        assert!(
            Seen::new(&state).ids().expect("seen").is_empty(),
            "not seen"
        );
        let log = std::fs::read_to_string(state.join("actions.log")).expect("logged");
        assert!(log.contains("opening on its own: tmux refused"), "{log}");
        let mut tried = 0;
        open_auto_in(&state, &mut list, now + 1, |_| {
            tried += 1;
            Ok(())
        });
        assert_eq!((tried, list.len()), (1, 0), "the claim was given up");
        let _ = std::fs::remove_dir_all(&state);
    }

    #[test]
    fn an_auto_action_opens_once_per_row_in_five_minutes() {
        let state = scratch("auto-every");
        let mut opened = 0;
        let mut run = |at: i64, now: i64| {
            let mut list = vec![auto(at)];
            open_auto_in(&state, &mut list, now, |_| {
                opened += 1;
                Ok(())
            });
            list.len()
        };
        assert_eq!(run(1_000, 1_000), 0, "opened");
        assert_eq!(run(1_060, 1_060), 1, "a minute on: only suggested");
        let later = 1_000 + suggest::AUTO_EVERY;
        assert_eq!(run(later, later), 0, "opened again");
        assert_eq!(opened, 2);
        let _ = std::fs::remove_dir_all(&state);
    }

    #[test]
    fn an_auto_action_in_zellij_stays_a_suggestion() {
        let state = scratch("auto-zellij");
        let mut list = vec![Suggestion {
            target: ItemId::new("pane:host-a:zellij/4"),
            ..auto(990)
        }];
        open_auto_in(&state, &mut list, 1_000, |_| {
            panic!("zellij cannot open unfocused")
        });
        assert_eq!(list.len(), 1);
        let _ = std::fs::remove_dir_all(&state);
    }

    #[test]
    fn an_auto_action_opens_beside_its_events_pane() {
        let state = scratch("auto-beside");
        let mut list = vec![Suggestion {
            target: ItemId::new("pane:host-a:tmux/%3"),
            ..auto(990)
        }];
        let mut asked = Vec::new();
        open_auto_in(&state, &mut list, 1_000, |o| {
            asked.push(format!("{} {} beside {}", o.name, o.target, o.beside));
            Ok(())
        });
        assert_eq!(
            asked,
            ["ci pane:host-a:tmux/%3 beside pane:host-a:tmux/%3"],
            "the event's pane, not the surface's"
        );
        let _ = std::fs::remove_dir_all(&state);
    }

    /// `tde nav --fake` with an action on `agent.done`: the sample's finished
    /// agent is suggested, its footer offers it on `!`, and `!` asks for it on its
    /// own row with the cursor where it was.
    #[test]
    fn the_fake_nav_offers_the_suggestion_on_bang() {
        let config = Config::parse(
            "actions:\n  - name: review\n    run: tuicr\n    on: [agent.done]\n",
            Path::new("/path/to/config.yaml"),
        )
        .expect("config");
        let source = FakeSource {
            filter: tde_core::ProfileFilter::ALL,
            actions: config.actions,
            stagger: Stagger::default(),
        };
        let data = source.snapshot().expect("sample");
        let first = data.suggestions.first().cloned().expect("a suggestion");
        assert_eq!(first.action, "review");
        let mut nav = Nav::new(tde_core::Lenses::default(), "host-project", FAKE_NOW);
        nav.set_data(data);
        let line = tde_tui::nav_view::mode_line(&nav, 60);
        let hints: String = line.right.iter().map(|s| s.text.as_str()).collect();
        assert!(hints.starts_with("! review "), "{hints:?}");
        let tde_tui::nav::NavOutcome::Run(tde_tui::nav::NavRequest::Suggested(s)) =
            nav.key(tde_tui::keys::Key::Char('!'))
        else {
            panic!("! runs the suggestion");
        };
        assert_eq!(s, first, "its own row, whatever the cursor is on");
        assert!(source.run_suggested(&s).expect("sample").contains("review"));
    }
}
