use std::sync::{Condvar, Mutex};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tde_adapters::fake::{FAKE_NOW, FakeWork};
use tde_adapters::{Adapter, Fake};
use tde_core::{EntityKind, HostId, IconSet, Profile, ProfileFilter, Theme};

use super::*;
use crate::context_view::render_context;
use crate::view::Look;

fn graph() -> Graph {
    Graph::build(Fake::mockup().snapshot().expect("snapshot"))
        .expect("graph")
        .view(ProfileFilter::only(Profile::Personal))
}

fn refactor_pane() -> ItemId {
    ItemId::on_host(EntityKind::Pane, &HostId::new("host-b"), "1")
}

/// A read held until the test lets it go.
#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    cv: Condvar,
}

impl Gate {
    fn wait(&self) {
        let mut open = self.open.lock().expect("lock");
        while !*open {
            open = self.cv.wait(open).expect("wait");
        }
    }

    fn open(&self) {
        *self.open.lock().expect("lock") = true;
        self.cv.notify_all();
    }
}

/// The mockup, each part held behind its own gate.
#[derive(Default)]
struct Gated {
    panes: Gate,
    ticket: Gate,
    todos: Gate,
    /// The focus read fails while set.
    focus_fails: Mutex<bool>,
    /// The ticket source fails instead of answering.
    ticket_fails: bool,
}

impl ContextSource for Gated {
    fn snapshot(&self) -> Result<ContextSnap, String> {
        self.panes.wait();
        Ok(ContextSnap {
            graph: graph(),
            problem: None,
        })
    }

    fn focus(&self) -> Result<Option<ItemId>, String> {
        if *self.focus_fails.lock().expect("lock") {
            return Err("tmux: lost the client".to_owned());
        }
        Ok(Some(refactor_pane()))
    }

    fn work(&self) -> Result<Work, String> {
        self.ticket.wait();
        if self.ticket_fails {
            return Err("no such source".to_owned());
        }
        Ok(Box::new(FakeWork::new(&graph())))
    }

    fn todos(&self) -> Result<TodoLists, String> {
        self.todos.wait();
        Ok(Arc::new(|k: &PaneKey| {
            if k.key == "rex:1" {
                vec![Check::new(
                    "rerun bundle after cleanup",
                    tde_core::CheckSource::Agent,
                )]
            } else {
                Vec::new()
            }
        }))
    }

    fn now(&self) -> i64 {
        FAKE_NOW
    }
}

fn draw(s: &Sidebar) -> String {
    let (w, h) = (42, 30);
    let area = Rect::new(0, 0, w, h);
    let mut buf = Buffer::empty(area);
    let look = Look::new(Theme::default(), IconSet::Unicode);
    render_context(s, &look, area, &mut buf);
    (0..h)
        .map(|y| {
            (0..w)
                .map(|x| buf[(x, y)].symbol().to_owned())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Pump until `ok` holds of the sidebar, or fail with what it shows.
fn pump_until(d: &mut ContextDriver, what: &str, ok: impl Fn(&ContextDriver) -> bool) {
    for _ in 0..400 {
        d.pump();
        if ok(d) {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("{what}:\n{}", draw(d.sidebar()));
}

fn driver(source: Arc<Gated>, showing: Showing) -> ContextDriver {
    ContextDriver::new(Sidebar::new(Graph::default(), FAKE_NOW), source, showing)
        .with_wake(Arc::new(Wake::new()))
}

#[test]
fn the_first_frame_draws_before_any_data_and_fills_as_each_part_arrives() {
    let source = Arc::new(Gated::default());
    let mut d = driver(Arc::clone(&source), Showing::Focus);
    let t = Instant::now();
    d.pump();
    assert!(t.elapsed() < Duration::from_millis(100), "pump never waits");
    assert!(d.loading());
    assert_eq!(d.wait(true), SPIN, "spinners turn while a part loads");
    assert_ne!(d.wait(false), SPIN, "no motion: no redraw for the spinner");
    let first = draw(d.sidebar());
    assert!(first.contains("╭─ tde · context"), "the frame: {first}");
    for part in [
        "reading the panes…",
        "reading the ticket…",
        "reading the todo lists…",
    ] {
        assert!(first.contains(part), "{part}: {first}");
    }
    assert!(
        !first.contains("No work item"),
        "no empty state yet: {first}"
    );

    // The panes arrive: focus lands on the refactor pane; the ticket still loads.
    source.panes.open();
    pump_until(&mut d, "the panes never came", |d| {
        !d.sidebar().load().panes.is_loading() && d.shown().is_some()
    });
    let s = draw(d.sidebar());
    assert!(!s.contains("reading the panes"), "{s}");
    assert!(s.contains("reading the ticket…"), "{s}");

    // The ticket arrives: its tabs and title show; the todo lists still load.
    source.ticket.open();
    pump_until(&mut d, "the ticket never came", |d| {
        d.sidebar().tab().is_some()
    });
    let s = draw(d.sidebar());
    assert!(s.contains("[Ticket]"), "{s}");
    assert!(s.contains("Move v1 handlers to v2 routes"), "{s}");
    assert!(s.contains("reading the todo lists…"), "{s}");

    // The todo lists arrive: the agent's item joins the checks, no spinner left.
    source.todos.open();
    pump_until(&mut d, "the todo lists never came", |d| !d.loading());
    assert!(
        d.sidebar()
            .all_checks()
            .iter()
            .any(|c| c.text == "rerun bundle after cleanup")
    );
    let s = draw(d.sidebar());
    assert!(!s.contains("reading"), "{s}");
    assert_ne!(d.wait(true), SPIN, "nothing loads: no spinner to turn");
}

#[test]
fn a_part_that_fails_says_why_and_the_empty_state_follows() {
    let source = Arc::new(Gated {
        ticket_fails: true,
        ..Gated::default()
    });
    source.panes.open();
    source.ticket.open();
    source.todos.open();
    let mut d = driver(Arc::clone(&source), Showing::Focus);
    pump_until(&mut d, "never settled", |d| !d.loading());
    let s = draw(d.sidebar());
    assert!(s.contains("✗ the ticket: no such source"), "{s}");
    assert!(s.contains("No work item for this pane"), "{s}");
}

#[test]
fn a_focus_read_that_fails_shows_on_the_status_line_and_clears() {
    let source = Arc::new(Gated::default());
    *source.focus_fails.lock().expect("lock") = true;
    source.panes.open();
    source.ticket.open();
    source.todos.open();
    let mut d = driver(Arc::clone(&source), Showing::Focus);
    pump_until(&mut d, "no problem shown", |d| {
        d.sidebar().status() == Some("tmux: lost the client")
    });
    *source.focus_fails.lock().expect("lock") = false;
    pump_until(&mut d, "the problem stayed", |d| {
        d.sidebar().status().is_none()
    });
}

#[test]
fn a_named_target_is_found_in_the_first_snapshot_or_said_missing() {
    let source = Arc::new(Gated::default());
    source.panes.open();
    source.ticket.open();
    source.todos.open();
    let mut d = driver(Arc::clone(&source), Showing::Target("infra".to_owned()));
    pump_until(&mut d, "infra never shown", |d| d.shown().is_some());
    assert_eq!(
        d.shown().map(ItemId::as_str),
        Some("session:host-a:tmux/infra")
    );
    let mut d = driver(source, Showing::Target("nowhere".to_owned()));
    pump_until(&mut d, "no problem shown", |d| {
        d.sidebar().status().is_some()
    });
    assert_eq!(
        d.sidebar().status(),
        Some("--follow: no pane or session named `nowhere`")
    );
    assert!(d.shown().is_none());
}
