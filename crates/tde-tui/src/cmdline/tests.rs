use std::sync::Arc;

use super::*;
use crate::card::{Blocked, Read};
use crate::fake_mux::RecordingMux;

fn agent(name: &str, state: State, message: &str, since: i64) -> TargetRow {
    let id = ItemId::new(format!("agent:host-a:{name}"));
    TargetRow {
        target: Target {
            id: id.clone(),
            name: name.to_owned(),
            path: Some(format!("/path/to/{name}")),
        },
        session: Some(Target {
            id: ItemId::new(format!("session:host-a:tmux/{name}")),
            name: name.to_owned(),
            path: None,
        }),
        program: Some("claude".to_owned()),
        host: "host-a".to_owned(),
        state: Some(state),
        message: Some(message.to_owned()),
        since: Some(since),
        guard: (state == State::Blocked).then(|| Guard {
            agent: id.clone(),
            message: Some(message.to_owned()),
            since: Some(since),
        }),
        agent_id: Some(id),
    }
}

fn shell(name: &str) -> TargetRow {
    let mut r = agent(name, State::Idle, "", 0);
    r.program = None;
    r.message = None;
    r.agent_id = None;
    r
}

/// A fresh read that answers from a table: agent name → what it is blocked on now.
fn reader(now: Vec<(&'static str, Read)>) -> BlockedOn {
    Arc::new(move |a: &ItemId| {
        now.iter()
            .find(|(n, _)| a.as_str().ends_with(n))
            .map_or(Ok(None), |(_, r)| r.clone())
    })
}

fn blocked(message: &str, since: i64) -> Read {
    Ok(Some(Blocked {
        message: Some(message.to_owned()),
        since: Some(since),
    }))
}

#[test]
fn the_send_guard_sends_only_to_targets_still_blocked_on_the_same_ask() {
    let rows = vec![
        agent("api", State::Blocked, "approval: Bash", 100),
        // Moved on: working again.
        agent("web", State::Blocked, "clarify: Which one?", 100),
        // Blocked on another message now.
        agent("site", State::Blocked, "clarify: Which ADR?", 100),
        // The same text asked again: a new ask, since a new time.
        agent("docs", State::Blocked, "approval: Bash", 100),
        // Runs no agent: nothing to read again, sent as typed.
        shell("notes"),
    ];
    let read = reader(vec![
        ("api", blocked("approval: Bash", 100)),
        ("web", Ok(None)),
        ("site", blocked("clarify: Which branch?", 150)),
        ("docs", blocked("approval: Bash", 160)),
    ]);
    let mut mux = RecordingMux::default();
    let sent = send_rows(&rows, "yes", Some(&read), &mut mux);
    assert_eq!(mux.calls, ["send api yes", "send notes yes"]);
    assert_eq!(sent.sent, ["api", "notes"]);
    assert_eq!(
        sent.skipped,
        [
            ("web".to_owned(), "it is no longer blocked".to_owned()),
            (
                "site".to_owned(),
                "it is asking something else now".to_owned()
            ),
            (
                "docs".to_owned(),
                "it is asking something else now".to_owned()
            ),
        ]
    );
    assert!(!sent.all_sent());
    assert_eq!(
        sent.line(),
        "sent to api, notes · skipped web: it is no longer blocked · skipped site: it is \
         asking something else now · skipped docs: it is asking something else now"
    );
}

#[test]
fn a_target_that_was_working_and_is_blocked_at_send_is_skipped_and_named() {
    let rows = vec![
        // Working when the line was typed, blocked on a permission prompt now.
        agent("web", State::Working, "editing", 100),
        // Working then, and still not blocked: sent to.
        agent("api", State::Working, "editing", 100),
    ];
    let read = reader(vec![
        ("web", blocked("approval: Bash: rm -rf dist/", 140)),
        ("api", Ok(None)),
    ]);
    let mut mux = RecordingMux::default();
    let sent = send_rows(&rows, "yes", Some(&read), &mut mux);
    assert_eq!(mux.calls, ["send api yes"]);
    assert_eq!(
        sent.line(),
        "sent to api · skipped web: it is asking something now"
    );
    // A working agent whose state cannot be read again is not sent to either.
    let sent = send_rows(&rows[..1], "yes", None, &mut mux);
    assert_eq!(
        sent.line(),
        "nothing sent · skipped web: its state cannot be read again"
    );
}

#[test]
fn a_target_that_cannot_be_read_again_is_never_sent_to() {
    let rows = vec![agent("api", State::Blocked, "approval: Bash", 100)];
    let mut mux = RecordingMux::default();
    let sent = send_rows(&rows, "yes", None, &mut mux);
    assert!(mux.calls.is_empty());
    assert_eq!(
        sent.line(),
        "nothing sent · skipped api: its state cannot be read again"
    );
    let read = reader(vec![("api", Err("the event log does not read".to_owned()))]);
    let sent = send_rows(&rows, "yes", Some(&read), &mut mux);
    assert!(mux.calls.is_empty());
    assert_eq!(sent.skipped[0].1, "the event log does not read");
}

#[test]
fn the_guard_reads_each_target_right_before_its_own_send() {
    // The read of the second target happens after the first send went out.
    let rows = vec![
        agent("api", State::Blocked, "approval: Bash", 100),
        agent("web", State::Blocked, "approval: Bash", 100),
    ];
    let order = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let o = Arc::clone(&order);
    let read: BlockedOn = Arc::new(move |a: &ItemId| {
        o.lock().expect("lock").push(format!("read {}", a.as_str()));
        blocked("approval: Bash", 100)
    });
    struct Logged(Arc<std::sync::Mutex<Vec<String>>>, RecordingMux);
    impl MuxActions for Logged {
        fn switch(&mut self, t: &Target) -> Result<tde_core::Switched, tde_core::MuxError> {
            self.1.switch(t)
        }
        fn new_session(
            &mut self,
            t: &Target,
            n: &str,
        ) -> Result<tde_core::Switched, tde_core::MuxError> {
            self.1.new_session(t, n)
        }
        fn rename(&mut self, t: &Target, n: &str) -> Result<(), tde_core::MuxError> {
            self.1.rename(t, n)
        }
        fn kill(&mut self, t: &Target) -> Result<(), tde_core::MuxError> {
            self.1.kill(t)
        }
        fn send(&mut self, t: &Target, text: &str) -> Result<(), tde_core::MuxError> {
            self.0
                .lock()
                .expect("lock")
                .push(format!("send {}", t.name));
            self.1.send(t, text)
        }
        fn keys(&mut self) -> Vec<tde_core::MuxKey> {
            Vec::new()
        }
        fn run_key(&mut self, k: &tde_core::MuxKey) -> Result<(), tde_core::MuxError> {
            self.1.run_key(k)
        }
    }
    let mut mux = Logged(Arc::clone(&order), RecordingMux::default());
    let sent = send_rows(&rows, "yes", Some(&read), &mut mux);
    assert!(sent.all_sent());
    assert_eq!(
        *order.lock().expect("lock"),
        [
            "read agent:host-a:api",
            "send api",
            "read agent:host-a:web",
            "send web"
        ]
    );
}

/// A read that answers `read` after `delay`.
fn slow(delay: std::time::Duration, answer: Read) -> BlockedOn {
    Arc::new(move |_: &ItemId| {
        std::thread::sleep(delay);
        answer.clone()
    })
}

#[test]
fn a_read_that_hangs_skips_its_target_as_late_and_the_line_goes_on() {
    use std::time::{Duration, Instant};
    let rows = [
        agent("api", State::Blocked, "approval: Bash", 100),
        agent("web", State::Blocked, "approval: Bash", 100),
        agent("docs", State::Blocked, "approval: Bash", 100),
    ];
    // Only `web` is slow: its read takes far longer than a read may.
    let read: BlockedOn = Arc::new(|a: &ItemId| {
        if a.as_str().ends_with("web") {
            std::thread::sleep(Duration::from_millis(600));
        }
        blocked("approval: Bash", 100)
    });
    let mut mux = RecordingMux::default();
    let t = Instant::now();
    let sent = send_each_within(
        rows.iter().map(|r| (&r.target, r.expect())),
        "yes",
        Some(&read),
        &mut mux,
        Duration::from_millis(80),
        Duration::from_secs(10),
    );
    assert!(
        t.elapsed() < Duration::from_millis(400),
        "{:?}",
        t.elapsed()
    );
    assert_eq!(mux.calls, ["send api yes", "send docs yes"]);
    assert_eq!(
        sent.skipped,
        [("web".to_owned(), "it did not read in time".to_owned())]
    );
}

#[test]
fn the_reads_of_one_line_share_a_budget() {
    use std::time::{Duration, Instant};
    // Five agents, each read takes 100 ms and may take 1 s alone: but the line's
    // reads together have 250 ms, so the first are sent to and the rest are late.
    let rows: Vec<TargetRow> = (0..5)
        .map(|i| agent(&format!("a{i}"), State::Blocked, "approval: Bash", 100))
        .collect();
    let read = slow(Duration::from_millis(100), blocked("approval: Bash", 100));
    let mut mux = RecordingMux::default();
    let t = Instant::now();
    let sent = send_each_within(
        rows.iter().map(|r| (&r.target, r.expect())),
        "yes",
        Some(&read),
        &mut mux,
        Duration::from_secs(1),
        Duration::from_millis(250),
    );
    assert!(
        t.elapsed() < Duration::from_millis(450),
        "{:?}",
        t.elapsed()
    );
    assert!(
        !sent.sent.is_empty() && sent.sent.len() < 5,
        "{:?}",
        sent.sent
    );
    assert_eq!(sent.sent.len() + sent.skipped.len(), 5);
    assert!(
        sent.skipped
            .iter()
            .all(|(_, why)| why == "it did not read in time"),
        "{:?}",
        sent.skipped
    );
}

fn scope() -> Scope {
    Scope {
        rows: vec![
            agent(
                "api",
                State::Blocked,
                "approval: Bash: rm -rf dist/",
                1000 - 120,
            ),
            agent(
                "web",
                State::Blocked,
                "clarify: Which ADR number?",
                1000 - 360,
            ),
            agent("cli", State::Working, "", 900),
            shell("notes"),
        ],
        selection: Vec::new(),
        focused: Some(shell("notes")),
    }
}

fn ctx() -> Ctx {
    let mut c = Ctx::new(Surface::Cmd, 1000);
    c.scope = scope();
    c.lenses = vec![
        ("host".to_owned(), "by host".to_owned()),
        ("status".to_owned(), "by status".to_owned()),
    ];
    c
}

#[test]
fn targets_resolve_by_group_name_and_default() {
    let s = scope();
    let names = |specs: &[TargetSpec]| -> Vec<String> {
        s.resolve(specs)
            .expect("resolves")
            .iter()
            .map(|r| r.name().to_owned())
            .collect()
    };
    assert_eq!(
        names(&[TargetSpec::Agents(Some(State::Blocked))]),
        ["api", "web"]
    );
    assert_eq!(names(&[TargetSpec::Agents(None)]), ["api", "web", "cli"]);
    assert_eq!(names(&[TargetSpec::Named("cli".into())]), ["cli"]);
    // No spec: the focused pane, since nothing is selected.
    assert_eq!(names(&[]), ["notes"]);
    // Each once.
    assert_eq!(
        names(&[TargetSpec::Named("api".into()), TargetSpec::Agents(None)]),
        ["api", "web", "cli"]
    );
    assert_eq!(
        s.resolve(&[TargetSpec::Named("gone".into())]),
        Err("@gone names nothing here".to_owned())
    );
    assert_eq!(
        s.resolve(&[TargetSpec::Selection]),
        Err("no target: nothing selected".to_owned())
    );
}

#[test]
fn completion_shows_the_targets_a_send_acts_on_and_what_enter_does() {
    let c = complete(":send @agents:blocked \"yes\"", &ctx());
    assert!(c.acts_on);
    assert_eq!(
        c.header.as_deref(),
        Some("@agents:blocked · the agents this target sends to")
    );
    assert_eq!(c.count.as_deref(), Some("2 targets"));
    assert_eq!(
        c.preview.as_deref(),
        Some(
            "send \"yes\" to both? ⏎ sends to each after the send guard checks it is still blocked"
        )
    );
    let names: Vec<String> = c
        .cands
        .iter()
        .map(|c| match c {
            Cand::Target(r) => r.name().to_owned(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(names, ["api", "web"]);
    // An open quote is text being typed: the rows show already.
    let c = complete(":send @agents:blocked \"ye", &ctx());
    assert_eq!(c.count.as_deref(), Some("2 targets"));
}

#[test]
fn completion_lists_verbs_then_arguments() {
    let verbs =
        |t: &str| -> Vec<String> { complete(t, &ctx()).cands.iter().map(|c| c.text()).collect() };
    assert_eq!(verbs(":s"), ["send", "switch"]);
    assert_eq!(verbs(":mode a"), ["agents", "all"]);
    assert_eq!(verbs(":lens s"), ["status"]);
    // Target groups that name something, then names.
    assert_eq!(verbs(":send @a"), ["@agents:blocked", "@agents", "@api"]);
    assert_eq!(verbs(":kill @w"), ["@web"]);
    assert_eq!(
        complete(":nope", &ctx()).problem.as_deref(),
        Some("unknown command :nope")
    );
    // A verb of another surface says so.
    let mut nav = ctx();
    nav.surface = Surface::Nav;
    assert!(
        complete(":send x", &nav)
            .problem
            .is_some_and(|p| p.starts_with(":send is not a nav command"))
    );
}

#[test]
fn tab_completes_and_cycles_and_history_walks_back() {
    let c = ctx();
    let h = History::in_memory(&[":lens host", ":send @api \"no\""]);
    let mut e = LineEdit::with(":s");
    e.key(Key::Tab, &h, &c);
    assert_eq!(e.text(), ":send ");
    // Again cycles through what `:s` completed to.
    e.key(Key::Tab, &h, &c);
    assert_eq!(e.text(), ":switch ");
    let mut e = LineEdit::with(":lens s");
    e.key(Key::Tab, &h, &c);
    assert_eq!(
        e.text(),
        ":lens status ",
        "one candidate: done, with a space"
    );
    let mut e = LineEdit::with(":send @agents:b");
    e.key(Key::Tab, &h, &c);
    assert_eq!(e.text(), ":send @agents:blocked ");
    // ↑ is the newest line, ↑ again older, ↓ back, and ↓ past the newest is the draft.
    let mut e = LineEdit::with(":ke");
    e.key(Key::Up, &h, &c);
    assert_eq!(e.text(), ":send @api \"no\"");
    e.key(Key::Up, &h, &c);
    assert_eq!(e.text(), ":lens host");
    e.key(Key::Up, &h, &c);
    assert_eq!(e.text(), ":lens host", "the oldest stays");
    e.key(Key::Down, &h, &c);
    e.key(Key::Down, &h, &c);
    assert_eq!(e.text(), ":ke");
    assert_eq!(e.key(Key::Esc, &h, &c), Edit::Cancel);
    assert_eq!(
        LineEdit::with(" :keys ").key(Key::Enter, &h, &c),
        Edit::Submit(":keys".to_owned())
    );
}

#[test]
fn a_multi_byte_space_never_splits_a_char() {
    let c = ctx();
    let h = History::in_memory(&[]);
    // A no-break space (two bytes, Option+Space on macOS) and an ideographic space
    // (three bytes) are whitespace too: the word after one starts past all of it.
    for sp in ['\u{a0}', '\u{3000}'] {
        for typed in [
            format!(":lens{sp}s"),
            format!(":send{sp}@agents:b"),
            format!(":send @api{sp}"),
            format!(":send{sp}"),
        ] {
            let done = complete(&typed, &c);
            assert!(typed.is_char_boundary(done.from), "{typed:?}");
            let mut e = LineEdit::with(&typed);
            e.key(Key::Tab, &h, &c);
            e.key(Key::Tab, &h, &c);
            let mut e = LineEdit::with(&typed);
            e.key(Key::Ctrl('w'), &h, &c);
            assert!(typed.starts_with(e.text()), "{typed:?} -> {:?}", e.text());
        }
        let mut e = LineEdit::with(&format!(":lens{sp}s"));
        e.key(Key::Tab, &h, &c);
        assert_eq!(e.text(), format!(":lens{sp}status "));
        let mut e = LineEdit::with(&format!(":send @api{sp}yes"));
        e.key(Key::Ctrl('w'), &h, &c);
        assert_eq!(e.text(), format!(":send @api{sp}"));
    }
}

#[test]
fn history_is_saved_capped_and_keeps_what_another_surface_added() {
    let dir = scratch("history");
    let path = dir.join(HISTORY_FILE);
    let mut a = History::load(&path);
    assert!(a.lines().is_empty(), "a missing file is an empty history");
    a.push(":lens host").expect("saved");
    a.push(":lens host").expect("saved");
    let mut b = History::load(&path);
    b.push(":keys").expect("saved");
    // `a` read the file before `b` wrote; its next line keeps `b`'s.
    a.push(":q").expect("saved");
    assert_eq!(History::load(&path).lines(), [":lens host", ":keys", ":q"]);
    for i in 0..HISTORY_CAP + 5 {
        a.push(&format!(":send @api {i}")).expect("saved");
    }
    let kept = History::load(&path);
    assert_eq!(kept.lines().len(), HISTORY_CAP);
    assert_eq!(
        kept.lines().last().map(String::as_str),
        Some(format!(":send @api {}", HISTORY_CAP + 4).as_str())
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A scratch directory under the workspace's `target/`, not the system's temp dir.
fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/tmp"))
        .join(format!("tde-cmd-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");
    dir
}

#[test]
fn a_history_file_that_does_not_read_is_never_overwritten() {
    let dir = scratch("history-unreadable");
    let path = dir.join(HISTORY_FILE);
    // Not UTF-8: it exists, and it does not read.
    let bytes = b":keys\n\xff\xfe:lens host\n";
    std::fs::write(&path, bytes).expect("write");
    let mut h = History::load(&path);
    assert!(h.lines().is_empty());
    assert!(h.push(":q").is_err(), "the save says it did not happen");
    assert_eq!(std::fs::read(&path).expect("read"), bytes, "left as it was");
    assert_eq!(h.lines(), [":q"], "the line is in this history either way");
    // Once the file reads again, the next line is saved with the rest.
    std::fs::write(&path, ":keys\n").expect("write");
    h.push(":lens host").expect("saved");
    assert_eq!(History::load(&path).lines(), [":keys", ":lens host"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn completion_shows_six_rows_or_three_when_narrow() {
    assert_eq!(max_rows(120), 6);
    assert_eq!(max_rows(80), 6);
    assert_eq!(max_rows(50), 3);
}

/// The portal's line, on a row whose directory holds the sample's invented tree.
fn edit_ctx() -> Ctx {
    let mut c = Ctx::new(Surface::Portal, 1000);
    c.edit = Some(EditRow {
        name: "api".to_owned(),
        dir: Some(PathBuf::from("/path/to/src/api")),
    });
    c.files = files::Files::Sample;
    c
}

#[test]
fn colon_e_completes_paths_with_tab_directories_going_on() {
    let ctx = edit_ctx();
    let h = History::in_memory(&[]);
    let c = complete("e ", &ctx);
    assert_eq!(c.count.as_deref(), Some("10 matches"));
    assert!(!c.acts_on, "rows Tab completes, not targets");
    let first: Vec<String> = c.cands.iter().take(2).map(Cand::text).collect();
    assert_eq!(first, ["benches/", "docs/"], "directories first");
    let mut e = LineEdit::with("e sr");
    e.key(Key::Tab, &h, &ctx);
    // A directory: no space after it, so the next Tab lists inside it.
    assert_eq!(e.text(), "e src/");
    e.key(Key::Tab, &h, &ctx);
    assert_eq!(e.text(), "e src/parse/");
    e.key(Key::Tab, &h, &ctx);
    assert_eq!(e.text(), "e src/config.rs", "Tab again goes to the next");
    e.key(Key::BackTab, &h, &ctx);
    assert_eq!(e.text(), "e src/parse/");
    // `%/` is kept as typed.
    let mut e = LineEdit::with("e %/Cargo.t");
    e.key(Key::Tab, &h, &ctx);
    assert_eq!(e.text(), "e %/Cargo.toml");
}

#[test]
fn colon_e_completion_splits_multibyte_input_on_char_boundaries() {
    let ctx = edit_ctx();
    let h = History::in_memory(&[]);
    // A no-break space (two bytes) and an ideographic space (three) are part of the
    // path being typed: nothing is named so, and nothing panics.
    for sp in ['\u{a0}', '\u{3000}'] {
        let mut e = LineEdit::with(&format!("e notes{sp}sr"));
        e.key(Key::Tab, &h, &ctx);
        assert_eq!(e.text(), format!("e notes{sp}sr"));
    }
    // A multibyte name being typed lists nothing and does not panic.
    let c = complete("e données/é", &ctx);
    assert!(c.cands.is_empty() && c.problem.is_none(), "{c:?}");
}

#[test]
fn colon_e_completes_names_with_spaces_quotes_and_no_break_spaces() {
    let dir = scratch("e-spaces");
    // Its own repository, so the workspace's `.gitignore` (which hides `target/`) does
    // not apply.
    std::fs::create_dir_all(dir.join(".git")).expect("a repository");
    for f in [
        "my notes.md",
        "my\u{a0}plan.md",
        "it's.md",
        "my dir/inner.rs",
    ] {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().expect("a parent")).expect("its directory");
        std::fs::write(&p, "").expect("a file");
    }
    let mut ctx = Ctx::new(Surface::Portal, 1000);
    ctx.edit = Some(EditRow {
        name: "api".to_owned(),
        dir: Some(dir.clone()),
    });
    let h = History::in_memory(&[]);
    for (typed, want) in [
        // The whole rest is the path, so a space does not start a new word.
        ("e my no", "e my notes.md"),
        // A quote opened is not part of the name, and stays in the line.
        ("e \"my no", "e \"my notes.md"),
        ("e 'my no", "e 'my notes.md"),
        // A no-break space is part of a name too.
        ("e my\u{a0}pl", "e my\u{a0}plan.md"),
        // A directory with a space in it goes on.
        ("e my dir/in", "e my dir/inner.rs"),
        ("e it's", "e it's.md"),
    ] {
        let mut e = LineEdit::with(typed);
        e.key(Key::Tab, &h, &ctx);
        assert_eq!(e.text(), want, "{typed}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn colon_e_with_no_row_or_no_directory_says_so() {
    let mut ctx = edit_ctx();
    ctx.edit = Some(EditRow {
        name: "host-a".to_owned(),
        dir: None,
    });
    assert_eq!(
        complete("e Car", &ctx).problem.as_deref(),
        Some("host-a has no directory")
    );
    ctx.edit = None;
    assert!(complete("e Car", &ctx).problem.is_some());
}

#[test]
fn while_the_targets_load_the_line_spins_where_they_go_and_fills_in_after() {
    let mut c = Ctx::new(Surface::Cmd, 1000);
    c.lenses = ctx().lenses;
    let mut cmd = CmdLine::new(c, History::in_memory(&[]));
    cmd.loading = Some(std::time::Instant::now());
    cmd.edit = LineEdit::with("send @api go");
    let comp = cmd.completion_spinning("⠹");
    assert_eq!(comp.count.as_deref(), Some("sessions ⠹"));
    assert_eq!(comp.problem, None, "not \"names nothing\": not read yet");
    assert_eq!(comp.header.as_deref(), Some("⠹ reading the sessions…"));
    // A target still being typed, too.
    cmd.edit = LineEdit::with("send @api");
    let comp = cmd.completion_spinning("⠹");
    assert_eq!(comp.header.as_deref(), Some("⠹ reading the sessions…"));
    cmd.edit = LineEdit::with("send @api go");
    // The targets arrive: the rows are there, and the spinner goes.
    cmd.ctx.scope = scope();
    cmd.loading = None;
    let comp = cmd.completion_spinning("⠹");
    assert_ne!(comp.count.as_deref(), Some("sessions ⠹"));
    assert!(comp.problem.is_none());
    assert!(!comp.cands.is_empty());
}

#[test]
fn lines_saved_at_the_same_time_are_all_kept() {
    let dir = scratch("history-race");
    let path = dir.join(HISTORY_FILE);
    let workers: Vec<_> = (0..8)
        .map(|w| {
            let path = path.clone();
            std::thread::spawn(move || {
                // Each opens the history before any saves, as separate tde processes do.
                let mut h = History::load(&path);
                for i in 0..10 {
                    h.push(&format!(":send @api w{w}-{i}")).expect("saved");
                }
            })
        })
        .collect();
    for w in workers {
        w.join().expect("worker");
    }
    let kept = History::load(&path);
    for w in 0..8 {
        for i in 0..10 {
            let line = format!(":send @api w{w}-{i}");
            assert!(kept.lines().contains(&line), "{line} was lost");
        }
    }
    assert_eq!(kept.lines().len(), 80);
    let _ = std::fs::remove_dir_all(&dir);
}
