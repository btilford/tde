//! Agents' todo lists, folded from the event log into checks (decision 43a).
//!
//! The Checks tab grows from what an agent adds: Claude Code's `TodoWrite` and
//! opencode's `todo.updated` send the list whole ([`Signal::Todos`]); Claude Code's
//! task tools send one task at a time ([`Signal::Task`]). Each status key (pane, or
//! session where there is no pane, as [`Event::key`]) gets one list. An item keeps
//! when it first appeared, and when and by whom it was ticked.

use std::collections::BTreeMap;

use tde_core::{Check, CheckSource, CheckState, Tick};

use crate::event::Event;
use crate::signal::{Signal, TodoStatus, agent_name};

const fn state(s: TodoStatus) -> CheckState {
    match s {
        TodoStatus::Pending => CheckState::Open,
        TodoStatus::InProgress => CheckState::Active,
        TodoStatus::Completed => CheckState::Done,
    }
}

/// Move `check` to `to`, recording who ticked it when it becomes done.
fn advance(check: &mut Check, to: CheckState, by: &str, at: i64) {
    if to == CheckState::Done && check.state != CheckState::Done {
        check.ticked = Some(Tick {
            at,
            by: by.to_owned(),
        });
    } else if to != CheckState::Done {
        check.ticked = None;
    }
    check.state = to;
}

fn added(text: &str, by: &str, at: i64) -> Check {
    let mut c = Check::new(text, CheckSource::Agent);
    c.added = Some(Tick {
        at,
        by: by.to_owned(),
    });
    c
}

/// One agent's lists as they stand. The two kinds are kept apart: a whole-list
/// write (`TodoWrite`, `todo.updated`) replaces only the whole list, never the
/// tasks the task tools added one by one, and the reverse.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct List {
    /// The last whole list, in its order.
    todos: Vec<Check>,
    /// `(task id, check)`, in creation order.
    tasks: Vec<(String, Check)>,
}

impl List {
    fn is_empty(&self) -> bool {
        self.todos.is_empty() && self.tasks.is_empty()
    }

    fn task(&mut self, id: &str, content: Option<&str>, to: Option<CheckState>, by: &str, at: i64) {
        let pos = self.tasks.iter().position(|(i, _)| i == id);
        let check = match pos {
            Some(p) => &mut self.tasks[p].1,
            None => {
                let Some(text) = content else {
                    // An update to a task tde never saw created: nothing to show.
                    return;
                };
                self.tasks.push((id.to_owned(), added(text, by, at)));
                &mut self.tasks.last_mut().expect("just pushed").1
            }
        };
        if let Some(text) = content {
            text.clone_into(&mut check.text);
        }
        if let Some(to) = to {
            advance(check, to, by, at);
        }
    }

    /// The new whole list. Each item takes over the first old item with its words
    /// that no earlier item took, so it keeps when it was added and ticked; a list
    /// that names the same words twice gets two items, each with its own history.
    fn replace(&mut self, items: &[crate::signal::Todo], by: &str, at: i64) {
        let old = std::mem::take(&mut self.todos);
        let mut used = vec![false; old.len()];
        for t in items {
            let prior = old
                .iter()
                .enumerate()
                .find(|(i, c)| !used[*i] && c.same_text(&t.content))
                .map(|(i, c)| {
                    used[i] = true;
                    c.clone()
                });
            let mut c = prior.unwrap_or_else(|| added(&t.content, by, at));
            t.content.clone_into(&mut c.text);
            advance(&mut c, state(t.status), by, at);
            self.todos.push(c);
        }
    }

    fn checks(&self) -> Vec<Check> {
        self.todos
            .iter()
            .chain(self.tasks.iter().map(|(_, c)| c))
            .cloned()
            .collect()
    }
}

/// Every agent's todo list, by status key.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Todos {
    by_key: BTreeMap<String, List>,
}

impl Todos {
    /// Replay `events` (any order; sorted here by time, stably).
    pub fn fold<'a>(events: impl IntoIterator<Item = &'a Event>) -> Self {
        let mut events: Vec<&Event> = events.into_iter().collect();
        events.sort_by_key(|e| e.at);
        let mut by_key: BTreeMap<String, List> = BTreeMap::new();
        for e in events {
            let by = agent_name(&e.agent);
            match &e.signal {
                Signal::Todos { items } => {
                    by_key.entry(e.key()).or_default().replace(items, &by, e.at);
                }
                Signal::Task {
                    id,
                    content,
                    status,
                    deleted,
                } => {
                    let list = by_key.entry(e.key()).or_default();
                    if *deleted {
                        list.tasks.retain(|(i, _)| i != id);
                    } else {
                        list.task(id, content.as_deref(), status.map(state), &by, e.at);
                    }
                }
                // A new session starts a new list.
                Signal::SessionStart => {
                    by_key.remove(&e.key());
                }
                _ => {}
            }
        }
        by_key.retain(|_, l| !l.is_empty());
        Self { by_key }
    }

    /// The checks under status key `key`: the whole list in the agent's order,
    /// then the tasks in the order they were created.
    pub fn get(&self, key: &str) -> Vec<Check> {
        self.by_key.get(key).map(List::checks).unwrap_or_default()
    }

    /// The status keys that have a list.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.by_key.keys().map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::event::Panes;
    use crate::signal::from_hook;

    /// Hook payloads as Claude Code sends them, one per line, placeholders only.
    const SESSION: &str = include_str!("../tests/fixtures/claude-todos.jsonl");

    fn events(fixture: &str) -> Vec<Event> {
        fixture
            .lines()
            .filter(|l| !l.trim().is_empty())
            .enumerate()
            .filter_map(|(i, l)| {
                let v: Value = serde_json::from_str(l).expect("fixture line");
                let name = v["hook_event_name"]
                    .as_str()
                    .expect("event name")
                    .to_owned();
                let h = from_hook("claude", &name, &v)?;
                Some(Event {
                    at: 100 + i64::try_from(i).expect("small") * 60,
                    agent: "claude".into(),
                    event: name,
                    session: h.session,
                    pane: Panes {
                        tmux: Some("%1".into()),
                        ..Panes::default()
                    },
                    cwd: h.cwd,
                    signal: h.signal,
                    source: crate::Source::Hook,
                })
            })
            .collect()
    }

    #[test]
    fn a_session_grows_its_list_and_records_who_ticked_what() {
        let t = Todos::fold(&events(SESSION));
        let got = t.get("tmux:%1");
        let rows: Vec<_> = got
            .iter()
            .map(|c| (c.text.as_str(), c.state, c.ticked.as_ref().map(|k| k.at)))
            .collect();
        assert_eq!(
            rows,
            [
                ("Move the v1 handlers", CheckState::Done, Some(220)),
                ("Run the suite", CheckState::Done, Some(280)),
                ("Rerun the bundle check", CheckState::Active, None),
                ("Write the changelog entry", CheckState::Open, None),
            ]
        );
        assert!(got.iter().all(|c| c.source == CheckSource::Agent));
        // The whole-list item keeps when it first appeared, across rewrites.
        assert_eq!(got[0].added.as_ref().map(|k| k.at), Some(160));
        assert_eq!(
            got[0].ticked.as_ref().map(|k| k.by.as_str()),
            Some("claude")
        );
        assert_eq!(t.keys().collect::<Vec<_>>(), ["tmux:%1"]);
    }

    #[test]
    fn a_new_session_starts_a_new_list_and_deleted_tasks_go() {
        let mut ev = events(SESSION);
        let last = ev.last().map_or(0, |e| e.at);
        let mut start = ev[0].clone();
        start.at = last + 1;
        start.signal = Signal::SessionStart;
        ev.push(start);
        assert!(Todos::fold(&ev).get("tmux:%1").is_empty());

        let mut ev = events(SESSION);
        let mut del = ev[0].clone();
        del.at = last + 1;
        del.signal = Signal::Task {
            id: "7".into(),
            content: None,
            status: None,
            deleted: true,
        };
        ev.push(del);
        let left = Todos::fold(&ev).get("tmux:%1");
        assert!(!left.iter().any(|c| c.text == "Write the changelog entry"));
    }

    fn todo_event(at: i64, items: &[(&str, TodoStatus)]) -> Event {
        Event {
            at,
            agent: "claude".into(),
            event: "PostToolUse".into(),
            session: Some("abc".into()),
            pane: Panes {
                tmux: Some("%1".into()),
                ..Panes::default()
            },
            cwd: None,
            signal: Signal::Todos {
                items: items
                    .iter()
                    .map(|(c, s)| crate::signal::Todo {
                        content: (*c).to_owned(),
                        status: *s,
                    })
                    .collect(),
            },
            source: crate::Source::Hook,
        }
    }

    #[test]
    fn the_same_words_twice_are_two_items_with_their_own_history() {
        use TodoStatus::{Completed, Pending};
        let ev = [
            todo_event(
                10,
                &[("Run the suite", Completed), ("Run the suite", Pending)],
            ),
            todo_event(
                20,
                &[("Run the suite", Completed), ("Run the suite", Completed)],
            ),
        ];
        let got = Todos::fold(&ev).get("tmux:%1");
        let ticks: Vec<_> = got
            .iter()
            .map(|c| (c.state, c.ticked.as_ref().map(|t| t.at)))
            .collect();
        // The first was ticked at 10 and stays so; the second was ticked at 20.
        assert_eq!(
            ticks,
            [(CheckState::Done, Some(10)), (CheckState::Done, Some(20))]
        );
    }

    #[test]
    fn a_whole_list_write_keeps_the_tasks_and_a_task_keeps_the_list() {
        use TodoStatus::{InProgress, Pending};
        let mut create = todo_event(20, &[]);
        create.signal = Signal::Task {
            id: "1".into(),
            content: Some("Task from TaskCreate".into()),
            status: Some(InProgress),
            deleted: false,
        };
        let ev = [
            todo_event(10, &[("From TodoWrite", Pending)]),
            create,
            todo_event(30, &[("From TodoWrite", InProgress), ("Another", Pending)]),
        ];
        let got = Todos::fold(&ev).get("tmux:%1");
        let texts: Vec<_> = got.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, ["From TodoWrite", "Another", "Task from TaskCreate"]);
        assert_eq!(got[2].state, CheckState::Active);
    }
}
