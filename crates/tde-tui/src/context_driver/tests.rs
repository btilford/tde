use std::sync::{Condvar, Mutex};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tde_adapters::fake::{FAKE_NOW, FakeWork};
use tde_adapters::{Adapter, Fake};
use tde_core::{EntityKind, HostId, IconSet, Profile, ProfileFilter, Theme};

use super::*;
use crate::context_view::render_context;
use crate::section::{Redraw, SPIN};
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

    fn close(&self) {
        *self.open.lock().expect("lock") = false;
    }

    /// A gate open from the start.
    fn opened() -> Self {
        let g = Self::default();
        g.open();
        g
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
    /// The focus read waits here when set: a wedged multiplexer.
    focus_wedged: Option<Gate>,
    /// Where focus is: the refactor pane unless set.
    focused: Mutex<Option<ItemId>>,
    /// The branch reads wait here when set, and say which checkout they read.
    branch: Option<Gate>,
    /// The `:` lines wait here when set.
    command: Option<Gate>,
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
        if let Some(g) = &self.focus_wedged {
            g.wait();
        }
        if *self.focus_fails.lock().expect("lock") {
            return Err("tmux: lost the client".to_owned());
        }
        let f = self.focused.lock().expect("lock").clone();
        Ok(Some(f.unwrap_or_else(refactor_pane)))
    }

    fn branch(&self, at: &Locus) -> Vec<Reference> {
        let Some(g) = &self.branch else {
            return Vec::new();
        };
        g.wait();
        let dir = at
            .worktree
            .as_ref()
            .map_or_else(String::new, |w| w.display().to_string());
        vec![Reference::new(
            tde_core::RefGroup::Code,
            format!("branch of {dir}"),
        )]
    }

    fn command(&self, line: &crate::cmdline::Line, _: &Locus) -> Result<String, String> {
        if let Some(g) = &self.command {
            g.wait();
        }
        if line.verb.name == "run" {
            return Ok(format!("ran :run {}", line.words.join(" ")));
        }
        Ok(format!("ran :{}", line.verb.name))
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
    assert!(
        Redraw::wait(d.wait(), true, d.loading()) <= SPIN,
        "spinners turn while a part loads"
    );
    assert_eq!(
        Redraw::wait(d.wait(), false, d.loading()),
        d.wait(),
        "no motion: no wait cut short for the spinner"
    );
    let first = draw(d.sidebar());
    assert!(first.contains("╭─ tde · context"), "the frame: {first}");
    assert!(
        first.contains("Ticket Checks Plan Links"),
        "the tabs' place, before the ticket: {first}"
    );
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
    assert_eq!(
        Redraw::wait(d.wait(), true, d.loading()),
        d.wait(),
        "nothing loads: no spinner to turn"
    );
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
        Some("no pane or session named `nowhere`")
    );
    assert!(d.shown().is_none());
    // Drawn all the same, and still open: an unknown target is a problem line,
    // not an exit.
    let s = draw(d.sidebar());
    assert!(s.contains("╭─ tde · context"), "{s}");
    assert!(s.contains("no pane or session named"), "{s}");
    assert!(!d.sidebar().closed());
}

#[test]
fn a_wedged_focus_read_says_so_on_the_problem_line() {
    let source = Arc::new(Gated {
        focus_wedged: Some(Gate::default()),
        ..Gated::default()
    });
    source.panes.open();
    source.ticket.open();
    source.todos.open();
    let mut d = ContextDriver::with_deadline(
        Sidebar::new(Graph::default(), FAKE_NOW),
        Arc::clone(&source) as Arc<dyn ContextSource>,
        Showing::Focus,
        Duration::from_millis(50),
    )
    .with_wake(Arc::new(Wake::new()));
    pump_until(&mut d, "no problem shown", |d| {
        d.sidebar()
            .status()
            .is_some_and(|s| s.contains("slow to say where focus is"))
    });
    let t = Instant::now();
    d.pump();
    assert!(t.elapsed() < Duration::from_millis(100), "pump never waits");
    if let Some(g) = &source.focus_wedged {
        g.open();
    }
    pump_until(&mut d, "the problem stayed", |d| {
        d.sidebar().status().is_none() && d.shown().is_some()
    });
}

#[test]
fn a_colon_line_runs_on_a_worker_and_says_what_it_did() {
    let source = Arc::new(Gated {
        command: Some(Gate::default()),
        ..Gated::default()
    });
    source.panes.open();
    source.ticket.open();
    source.todos.open();
    let mut d = driver(Arc::clone(&source), Showing::Focus);
    pump_until(&mut d, "never settled", |d| !d.loading());
    d.sidebar_mut().key(crate::keys::Key::Char(':'));
    for c in "link API-150".chars() {
        d.sidebar_mut().key(crate::keys::Key::Char(c));
    }
    d.sidebar_mut().key(crate::keys::Key::Enter);
    let t = Instant::now();
    assert!(d.pump(), "the line started: a change");
    assert!(t.elapsed() < Duration::from_millis(100), "pump never waits");
    assert_eq!(d.sidebar().flash(), Some("⋯ running :link"));
    if let Some(g) = &source.command {
        g.open();
    }
    pump_until(&mut d, "never said", |d| {
        d.sidebar().flash() == Some("ran :link")
    });
}

#[test]
fn a_branch_read_for_the_last_checkout_is_loading_again_for_this_one() {
    let source = Arc::new(Gated {
        branch: Some(Gate::opened()),
        ..Gated::default()
    });
    source.panes.open();
    source.ticket.open();
    source.todos.open();
    let mut d = driver(Arc::clone(&source), Showing::Focus);
    pump_until(&mut d, "the first branch never came", |d| {
        !d.loading() && d.sidebar().load().branch == Load::Ready(())
    });
    let first = d.sidebar().locus().clone();
    // Focus moves to the tools pane, whose branch read is held.
    if let Some(g) = &source.branch {
        g.close();
    }
    *source.focused.lock().expect("lock") = Some(ItemId::on_host(
        EntityKind::Pane,
        &HostId::new("host-b"),
        "7",
    ));
    pump_until(&mut d, "focus never moved", |d| {
        d.sidebar().locus() != &first
    });
    pump_until(&mut d, "the old checkout's links stood", |d| {
        d.sidebar().load().branch.is_loading()
    });
    assert!(d.loading(), "its spinner turns");
    if let Some(g) = &source.branch {
        g.open();
    }
    pump_until(&mut d, "the new links never came", |d| {
        d.sidebar().load().branch == Load::Ready(())
    });
}

#[test]
fn a_wedged_read_draws_nothing_until_it_answers() {
    let source = Arc::new(Gated::default());
    source.ticket.open();
    source.todos.open();
    let mut d = driver(Arc::clone(&source), Showing::Pinned);
    pump_until(&mut d, "the ticket and todos never came", |d| {
        !d.sidebar().load().ticket.is_loading() && !d.sidebar().load().todos.is_loading()
    });
    // The panes are wedged: pump after pump changes nothing, so the loop draws
    // nothing with motion off.
    let mut redraw = Redraw::new();
    assert!(redraw.due(false, d.loading()), "the first frame");
    for _ in 0..10 {
        redraw.mark_if(d.pump());
        assert!(!redraw.due(false, d.loading()), "nothing changed");
        std::thread::sleep(Duration::from_millis(5));
    }
    source.panes.open();
    let mut drew = false;
    for _ in 0..400 {
        redraw.mark_if(d.pump());
        if redraw.due(false, d.loading()) {
            drew = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(drew, "the panes' answer is drawn");
}

#[test]
fn run_runs_on_the_pane_the_sidebar_shows() {
    let source = Arc::new(Gated::default());
    source.panes.open();
    source.ticket.open();
    source.todos.open();
    let mut d = driver(Arc::clone(&source), Showing::Focus);
    pump_until(&mut d, "never settled", |d| !d.loading());
    let shown = d.shown().expect("a pane shown").to_string();
    d.sidebar_mut().key(crate::keys::Key::Char(':'));
    for c in "run lazygit".chars() {
        d.sidebar_mut().key(crate::keys::Key::Char(c));
    }
    d.sidebar_mut().key(crate::keys::Key::Enter);
    let want = format!("ran :run lazygit {shown}");
    pump_until(&mut d, "never said", |d| {
        d.sidebar().flash() == Some(want.as_str())
    });
}
