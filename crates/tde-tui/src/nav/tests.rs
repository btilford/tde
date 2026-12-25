use std::collections::{BTreeMap, HashSet};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tde_adapters::fake::{FAKE_NOW, FAKE_SILENT_AGENT};
use tde_adapters::{Adapter, Fake};
use tde_core::{EntityKind, Graph, IconSet, ItemId, KeysConfig, ProfileFilter, State, Theme};
use unicode_width::UnicodeWidthStr;

use super::*;
use crate::nav_view::{mode_line, mode_line_with, render_nav};
use crate::view::Look;

fn data() -> NavData {
    let graph = Graph::build(Fake::nav().snapshot().expect("snapshot"))
        .expect("valid model")
        .view(ProfileFilter::only(tde_core::Profile::Personal));
    NavData {
        graph,
        viewed: HashSet::new(),
        attention: BTreeMap::new(),
        problem: None,
        ..NavData::default()
    }
}

/// The bottom of a permission prompt, as an agent draws it in its pane.
fn prompt_screen() -> Vec<String> {
    [
        "Bash command",
        "  rm -rf dist/",
        "Do you want to proceed?",
        "❯ 1. Yes",
        "  2. Yes, and don't ask again for rm commands",
        "  3. No, and tell the agent what to do differently",
    ]
    .map(str::to_owned)
    .to_vec()
}

fn nav() -> Nav {
    let mut n = Nav::new(Lenses::default(), "host-project", FAKE_NOW);
    n.set_data(data());
    n.set_choices(&id(REFACTOR_AGENT), parse_choices(&prompt_screen()));
    // web's screen is read too, and shows no menu: its question takes a reply.
    n.set_choices(&id(WEB_AGENT), Vec::new());
    n
}

/// Past the least gap between the two presses of a choice that lasts.
fn gap() {
    std::thread::sleep(crate::card::REPEAT + std::time::Duration::from_millis(30));
}

fn look() -> Look {
    Look::new(Theme::default(), IconSet::Unicode)
}

/// The nav drawn at `w` x `h`, as text.
fn screen(nav: &mut Nav, w: u16, h: u16) -> String {
    screen_in(nav, &look(), w, h)
}

/// The nav drawn with motion off: a working agent shows the set's still glyph, not a
/// spinner frame of the process's clock, so two screens drawn a moment apart can be
/// compared whole.
fn still_screen(nav: &mut Nav, w: u16, h: u16) -> String {
    screen_in(nav, &look().with_motion(false), w, h)
}

fn screen_in(nav: &mut Nav, look: &Look, w: u16, h: u16) -> String {
    let area = Rect::new(0, 0, w, h);
    let mut buf = Buffer::empty(area);
    render_nav(nav, look, area, &mut buf);
    let mut out = String::new();
    for y in 0..h {
        let mut line = String::new();
        for x in 0..w {
            line.push_str(buf[(x, y)].symbol());
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

const REFACTOR: &str = "session:host-b:rex/api-refactor";
const REFACTOR_AGENT: &str = "agent:host-b:1";
const REFACTOR_PANE: &str = "pane:host-b:1";
const WEB: &str = "session:host-a:tmux/web";
const WEB_AGENT: &str = "agent:host-a:%10";
const DOCS: &str = "session:host-a:tmux/api-docs-sync";
const DOCS_AGENT: &str = "agent:host-a:%3";

fn id(s: &str) -> ItemId {
    ItemId::new(s)
}

fn on_agent(n: &mut Nav, block: &str, agent: &str) {
    n.cursor = Some(LineKey::Agent(id(block), id(agent)));
}

fn rows(text: &str) -> Vec<&str> {
    text.lines().collect()
}

#[test]
fn the_sample_groups_by_host_with_sessions_most_urgent_first() {
    let n = nav();
    let labels: Vec<&str> = n.model().groups.iter().map(|g| g.label.as_str()).collect();
    assert_eq!(labels, ["HOST-A", "HOST-B", "HOST-C", "HOST-D"]);
    let names = |g: usize| -> Vec<&str> {
        n.model().groups[g]
            .blocks
            .iter()
            .map(|b| b.name.as_str())
            .collect()
    };
    // A project's other sessions follow its own. A project's heading is not a
    // block (story tde-nav-density): host-a's lone `api` worktree is joined to it.
    // old-flags, left in a removed worktree, is under no project: last.
    assert_eq!(
        names(0),
        ["web", "api-docs-sync", "cli", "infra", "old-flags"]
    );
    // tools-lint, the linked worktree workmux named `<icon> tools-lint`, is under
    // the tools project by its own name.
    assert_eq!(names(1), ["api-refactor", "tools", "tools-lint"]);
    // Two blocked need you; one done and not seen wants a look, counted beside it.
    // The silent one is neither: it is not counted at all.
    assert_eq!(n.model().need_you, 2);
    assert_eq!(n.need_you(), 2);
    assert_eq!(n.wants_a_look(), 1);
    let cli_block = &n.model().groups[0].blocks[2];
    assert_eq!(
        cli_block.agents.len(),
        2,
        "a session block carries every agent"
    );
    assert_eq!(
        cli_block.agents[0].attention,
        Attention::Silent,
        "the silent one leads"
    );
}

#[test]
fn every_lens_builds_and_a_lens_row_of_agents_keeps_only_that_agent() {
    let mut n = nav();
    for l in Lens::builtins() {
        n.set_lens(&l.name).expect("builtin");
        assert!(!layout(&n, IconSet::Unicode, 30).is_empty(), "{}", l.name);
    }
    n.set_lens("status").expect("first word");
    let first = &n.model().groups[0];
    assert_eq!(first.label, "NEEDS YOU");
    let names: Vec<&str> = first.blocks.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(names, ["api-refactor", "web"]);
    // cli's two agents are under one status header, so one block with both.
    let silent = n
        .model()
        .groups
        .iter()
        .find(|g| g.label == "SILENT")
        .expect("silent header");
    assert_eq!(silent.blocks[0].agents.len(), 1);
}

#[test]
fn an_unknown_lens_names_the_known_ones() {
    let e = find_lens(&Lenses::default(), "nope").expect_err("unknown");
    assert!(
        e.contains("host-project") && e.contains("status-agent"),
        "{e}"
    );
    // `work-item` is a lens of its own (tde dash's cards): an exact name wins over
    // a first word, and the longer lens is still found by its full name.
    let found = |n: &str| find_lens(&Lenses::default(), n).map(|l| l.name.clone());
    assert_eq!(found("work-item").as_deref(), Ok("work-item"));
    assert_eq!(found("work_item").as_deref(), Ok("work-item"));
    assert_eq!(
        found("work-item-session").as_deref(),
        Ok("work-item-session")
    );
    assert_eq!(
        found("work_item_session").as_deref(),
        Ok("work-item-session")
    );
    // `work` starts both, so it names neither.
    assert!(found("work").is_err());
}

#[test]
fn every_line_fits_at_28_34_50_and_80_columns_in_every_form() {
    for w in [28_u16, 34, 50, 80] {
        for (dense, phone) in [(false, false), (true, false), (false, true)] {
            let mut n = nav().with_dense(dense).with_phone(phone);
            let text = screen(&mut n, w, 60);
            for (y, row) in rows(&text).iter().enumerate() {
                assert!(
                    row.width() <= usize::from(w),
                    "{w} cols dense={dense} phone={phone}, row {y} is {} wide:\n{text}",
                    row.width()
                );
            }
            // Framed: every inner row ends at the border, so nothing wrapped or
            // spilled past it.
            for row in rows(&text).iter().skip(1).take(58) {
                assert!(row.ends_with('│'), "{w}: {row:?}\n{text}");
            }
            let bw = usize::from(w) - 4;
            for l in layout(&n, IconSet::Unicode, bw) {
                assert!(l.body(bw).width() <= bw, "{w}: {:?}", l.body(bw));
            }
        }
    }
}

#[test]
fn below_28_columns_names_cut_with_an_ellipsis_and_nothing_overlaps() {
    let mut n = nav().with_dense(true);
    let text = screen(&mut n, 24, 30);
    // A project's lone worktree: the project's name gives way, then the
    // worktree's is cut.
    assert!(text.contains("· ⑂ api-gat…"), "{text}");
    // The age stays on the row, after the cut name: nothing overlaps it.
    let row = rows(&text)
        .into_iter()
        .find(|r| r.contains("api-gat"))
        .expect("row");
    assert!(row.contains("4m"), "{row}");
    let at36 = screen(&mut nav().with_dense(true), 36, 30);
    assert!(at36.contains("api-gateway-tests"), "whole at 36:\n{at36}");
}

/// In a narrow nav (a layout's ~32-column pane), a condensed row keeps its
/// session's name whole and drops the agent's program instead; where both fit,
/// both show.
#[test]
fn a_narrow_condensed_row_drops_the_agents_name_before_its_own() {
    let mut n = nav().with_dense(true);
    let text = screen(&mut n, 32, 40);
    for name in [
        "api-docs-sync",
        "api-refactor",
        "api-ios-build",
        "tools-lint",
    ] {
        let row = text
            .lines()
            .find(|l| l.contains(name))
            .unwrap_or_else(|| panic!("`{name}` cut:\n{text}"));
        assert!(!row.contains('…'), "{row}");
    }
    let docs = text
        .lines()
        .find(|l| l.contains("api-docs-sync"))
        .expect("row");
    assert!(!docs.contains("claude") && docs.contains("9m"), "{docs}");
    let wide = screen(&mut nav().with_dense(true), 50, 40);
    let docs = wide
        .lines()
        .find(|l| l.contains("api-docs-sync"))
        .expect("row");
    assert!(docs.contains("claude"), "{docs}");
}

#[test]
fn condensed_is_one_row_per_session_with_no_cards_last_lines_or_blank_rows() {
    let mut n = nav().with_dense(true);
    let lines = layout(&n, IconSet::Unicode, 30);
    let blocks: usize = n.model().groups.iter().map(|g| g.blocks.len()).sum();
    let headers = n.model().groups.len();
    // And a heading over a project's sessions (host-b's tools): a row, no block.
    let headings: HashSet<(usize, &str)> = n
        .model()
        .groups
        .iter()
        .enumerate()
        .flat_map(|(i, g)| {
            g.blocks
                .iter()
                .filter_map(move |b| Some((i, b.nest.heading()?)))
        })
        .collect();
    assert_eq!(headings.len(), 1);
    assert_eq!(lines.len(), blocks + headers + headings.len(), "{lines:#?}");
    assert!(lines.iter().all(|l| !l.left.is_empty()), "no blank rows");
    let text = screen(&mut n, 34, 24);
    assert!(!text.contains("Allow"), "no card:\n{text}");
    assert!(text.contains("lens host › project  condensed"), "{text}");
    // Premise changed (tde-rollup-needs-input-only): the row no longer names a lead
    // agent and `+N` more. cli runs two agents, neither needing you: it counts what
    // is beneath it.
    assert!(
        text.contains("2 panes") && !text.contains("pi +1") && !text.contains("+1"),
        "a count of the level beneath, never agents:\n{text}"
    );
    assert!(text.contains("z full"), "{text}");
}

#[test]
fn z_toggles_full_and_condensed_and_can_be_rebound() {
    let mut n = nav();
    assert!(!n.dense(), "starts full (decision 42)");
    n.key(Key::Char('z'));
    assert!(n.dense());
    n.key(Key::Char('z'));
    assert!(!n.dense());
    let mut cfg = KeysConfig::default();
    cfg.nav.insert("n".into(), "nav:toggle".into());
    cfg.nav.insert("z".into(), "none".into());
    let mut n = nav().with_keys(NavKeys::from_config(&cfg).expect("keys"));
    n.key(Key::Char('z'));
    assert!(!n.dense(), "z unbound");
    n.key(Key::Char('n'));
    assert!(n.dense());
    // The prefix, a sequence or an unknown action is refused.
    for (k, a) in [("C-b", "nav:toggle"), ("g g", "nav:top"), ("x", "nav:nope")] {
        let mut cfg = KeysConfig::default();
        cfg.nav.insert(k.into(), a.into());
        assert!(NavKeys::from_config(&cfg).is_err(), "{k}: {a}");
    }
}

#[test]
fn a_blocked_card_shows_its_choices_and_folds_when_its_pane_has_focus() {
    let mut n = nav();
    let text = screen(&mut n, 38, 60);
    assert!(text.contains("Allow Bash: rm -rf dist/"), "{text}");
    assert!(!text.contains("dist/?"), "no `?` after a command: {text}");
    // Too wide for one row at 34: one per row, as the agent's menu has them. (At
    // 38 they fit since story tde-nav-density joined api-refactor to its project
    // on one row, two columns further out than under a heading.)
    let narrow = screen(&mut n, 34, 60);
    for choice in ["1 Yes", "2 Always (2×)", "3 No"] {
        let row = narrow
            .lines()
            .find(|l| l.contains(choice))
            .unwrap_or_else(|| panic!("no {choice}:\n{narrow}"));
        let on_it = ["1 Yes", "2 Always", "3 No"]
            .iter()
            .filter(|c| row.contains(*c))
            .count();
        assert_eq!(on_it, 1, "one choice per row: {row}\n{narrow}");
    }
    // At 38, joined to its project, they fit on one row.
    assert!(text.contains("1 Yes  2 Always (2×)  3 No"), "{text}");
    let wide = screen(&mut nav(), 50, 40);
    assert!(wide.contains("1 Yes  2 Always (2×)  3 No"), "{wide}");
    assert!(text.contains("Which ADR number for"), "{text}");
    assert!(text.contains("r reply"), "{text}");
    n.set_focus(Some(id(REFACTOR_PANE)));
    let text = screen(&mut n, 36, 60);
    assert!(text.contains("answering in the pane →"), "{text}");
    assert!(!text.contains("Allow Bash"), "{text}");
    assert!(text.contains("◀ here"), "{text}");
}

/// The line under the docs agent's row: the next row, never text of its own.
fn under_docs(text: &str) -> String {
    let rows: Vec<&str> = text.lines().collect();
    let at = rows
        .iter()
        .position(|l| l.contains("claude") && l.contains("done"))
        .expect("the docs row");
    rows[at + 1].to_owned()
}

/// The answer the float's header shows for the cursor's row.
fn answer(n: &Nav) -> Option<crate::peek::Answer> {
    n.peek_spot().map(|s| s.head.answer)
}

#[test]
fn a_done_agent_with_a_conversation_gives_the_float_its_answer_and_no_row_text() {
    let mut n = nav();
    let mut d = data();
    (d.runs, d.talks) = crate::talk::sample(FAKE_NOW);
    n.set_data(d);
    on_agent(&mut n, DOCS, DOCS_AGENT);
    match answer(&n) {
        Some(crate::peek::Answer::Said(t)) => {
            assert!(
                t.head.starts_with("**Docs are synced.** I checked"),
                "{t:?}"
            );
            assert!(t.head.ends_with("nothing is left to do."), "{t:?}");
            // Strong text keeps its marks for the header to color.
            assert!(t.head.contains("**Docs are synced.**"), "{t:?}");
        }
        other => panic!("{other:?}"),
    }
    let spot = n.peek_spot().expect("spot");
    assert_eq!(spot.pane, id("pane:host-a:%3"), "the agent's own pane");
    assert_eq!(spot.head.name, "api-docs-sync/claude");
    // The row is its one line: no answer under it (story tde-nav-float-preview).
    let text = screen(&mut n, 38, 60);
    assert!(!text.contains("Docs are synced"), "{text}");
    assert!(under_docs(&text).contains("cli"), "{text}");
}

/// A seen done agent under the cursor gives the float its conversation's text, as
/// an unseen one does; before its conversation is looked up the header waits.
#[test]
fn a_seen_done_agent_under_the_cursor_gives_the_float_its_conversation_text() {
    let mut n = nav();
    let mut d = data();
    d.viewed.insert(id(DOCS_AGENT));
    let (runs, talks) = crate::talk::sample(FAKE_NOW);
    d.runs = runs;
    n.set_data(d.clone());
    on_agent(&mut n, DOCS, DOCS_AGENT);
    assert!(n.talk_pending(&id(DOCS_AGENT)));
    assert_eq!(answer(&n), Some(crate::peek::Answer::Pending));
    assert!(
        !screen(&mut n, 36, 60).contains("│ ⋯"),
        "no wait in the row"
    );
    assert_eq!(n.last_agent(), Some(id(DOCS_AGENT)));
    d.talks = talks;
    d.talked.insert(id(DOCS_AGENT));
    n.set_data(d);
    on_agent(&mut n, DOCS, DOCS_AGENT);
    assert!(
        matches!(answer(&n), Some(crate::peek::Answer::Said(t)) if t.head.starts_with("**Docs are synced"))
    );
}

#[test]
fn an_ambiguous_conversation_says_nothing_rather_than_the_wrong_text() {
    let mut n = nav();
    let mut d = data();
    let (mut runs, mut talks) = crate::talk::sample(FAKE_NOW);
    for r in runs.values_mut() {
        r.session = None;
    }
    let mut other = talks[0].clone();
    other.session = "ses_another".to_owned();
    other.said = Some("Another agent's answer".to_owned());
    talks.push(other);
    (d.runs, d.talks) = (runs, talks);
    n.set_data(d);
    assert_eq!(n.said(&id(DOCS_AGENT)), Some(&crate::talk::Said::Nothing));
    on_agent(&mut n, DOCS, DOCS_AGENT);
    assert_eq!(answer(&n), Some(crate::peek::Answer::Nothing));
}

#[test]
fn a_silent_agent_gives_the_float_what_it_last_said_and_its_row_what_to_do() {
    let mut n = nav();
    let mut d = data();
    let silent = id(FAKE_SILENT_AGENT);
    d.runs.insert(
        silent.clone(),
        crate::talk::Run {
            program: "pi".to_owned(),
            session: Some("pi-1".to_owned()),
            ..crate::talk::Run::default()
        },
    );
    d.talks.push(crate::talk::Talk {
        program: "pi".to_owned(),
        session: "pi-1".to_owned(),
        said: Some("Running the layout tests next.".to_owned()),
        ..crate::talk::Talk::default()
    });
    n.set_data(d);
    on_agent(&mut n, "session:host-a:tmux/cli", &silent.to_string());
    assert_eq!(
        answer(&n),
        Some(crate::peek::Answer::Said(
            "Running the layout tests next.".into()
        ))
    );
    let text = screen(&mut n, 36, 60);
    assert!(!text.contains("Running"), "{text}");
    assert!(text.contains("no output · ⏎ jump"), "{text}");
}

/// A silent agent whose last answer ends in a question: its card says it asked,
/// never the question itself, which is the float's.
#[test]
fn a_silent_agent_that_asked_says_so_on_its_card() {
    let mut n = nav();
    let mut d = data();
    let silent = id(FAKE_SILENT_AGENT);
    d.runs.insert(
        silent.clone(),
        crate::talk::Run {
            program: "pi".to_owned(),
            session: Some("pi-1".to_owned()),
            ..crate::talk::Run::default()
        },
    );
    d.talks.push(crate::talk::Talk {
        program: "pi".to_owned(),
        session: "pi-1".to_owned(),
        said: Some("The layout tests pass. Shall I run the slow ones too?".to_owned()),
        ..crate::talk::Talk::default()
    });
    n.set_data(d);
    on_agent(&mut n, "session:host-a:tmux/cli", &silent.to_string());
    // Wide: it asked, and what answers it: reply, jump, and peek to read it.
    let text = screen(&mut n, 60, 60);
    assert!(!text.contains("slow ones"), "{text}");
    assert!(
        text.contains("asked a question · r reply · ⏎ jump · p peek"),
        "{text}"
    );
    assert!(!text.contains("quiet ·"), "{text}");
    // Narrow: the short word goes first, and peek, the only way to read the
    // question, outlasts reply.
    for w in [36, 42] {
        let text = screen(&mut n, w, 60);
        assert!(text.contains("p peek"), "{w}: {text}");
        assert!(text.contains("asked"), "{w}: {text}");
    }
}

/// A blocked agent's header is the question it waits on, from its card, even when
/// its conversation is linked: what it said before it asked is not what to answer.
/// It reads nothing: the card's question is already in the snapshot.
#[test]
fn a_blocked_agent_gives_the_float_its_question_on_one_line() {
    let mut n = nav();
    let mut d = data();
    let web = id(WEB_AGENT);
    d.runs.insert(
        web.clone(),
        crate::talk::Run {
            program: "claude".to_owned(),
            session: Some("c-1".to_owned()),
            ..crate::talk::Run::default()
        },
    );
    d.talks.push(crate::talk::Talk {
        program: "claude".to_owned(),
        session: "c-1".to_owned(),
        said: Some("I read the ADR index first.".to_owned()),
        ..crate::talk::Talk::default()
    });
    n.set_data(d);
    on_agent(&mut n, WEB, WEB_AGENT);
    assert_eq!(
        answer(&n),
        Some(crate::peek::Answer::Asks(Some(
            "Which ADR number for this?".to_owned()
        )))
    );
}

/// A blocked agent whose status message names no question (its card says only
/// `Waiting on you`, `Wants approval` or `Wants a password`) gives the float no
/// question: its header falls back to the pane's last line that is not a choice.
#[test]
fn a_blocked_agent_with_a_bare_message_falls_back_to_its_pane() {
    for (bare, placeholder) in [
        ("clarify:", "Waiting on you"),
        ("", "Waiting on you"),
        ("approval", "Wants approval"),
        ("sudo", "Wants a password"),
    ] {
        let mut d = data();
        let mut items: Vec<_> = d.graph.items().cloned().collect();
        for i in &mut items {
            if i.id == id(WEB_AGENT)
                && let tde_core::Detail::Agent { message, .. } = &mut i.detail
            {
                *message = Some(bare.into());
            }
        }
        d.graph = Graph::build(items).expect("graph");
        let mut n = nav();
        n.set_data(d);
        on_agent(&mut n, WEB, WEB_AGENT);
        let agent = n.agent_at_cursor().expect("agent").1.clone();
        assert_eq!(n.card_of(&agent).question, placeholder);
        let spot = n.peek_spot().expect("spot");
        assert_eq!(spot.head.answer, crate::peek::Answer::Asks(None), "{bare}");
        let screen = [
            "Run the migration on staging first",
            "",
            "❯ 1. Yes",
            "  2. No",
        ]
        .map(str::to_owned);
        let t: Vec<String> =
            crate::peek::head_lines(&spot.head, IconSet::Unicode, Some(&screen), 60)
                .iter()
                .map(|l| l.left.iter().map(|s| s.text.as_str()).collect())
                .collect();
        assert_eq!(
            t.len(),
            crate::peek::ANSWER_LINES + 2,
            "name, answer, rule: {t:?}"
        );
        assert_eq!(t[1], "│ Run the migration on staging first", "{bare}");
    }
}

/// The sample's done agent's answer is long and its outcome is at its end: the
/// float's header shows the outcome, not only the start.
#[test]
fn the_samples_long_answer_shows_its_outcome_in_the_header() {
    let mut n = nav();
    let mut d = data();
    (d.runs, d.talks) = crate::talk::sample(FAKE_NOW);
    n.set_data(d);
    on_agent(&mut n, DOCS, DOCS_AGENT);
    let spot = n.peek_spot().expect("spot");
    let t: Vec<String> = crate::peek::head_lines(&spot.head, IconSet::Unicode, None, 78)
        .iter()
        .map(|l| l.text(78))
        .collect();
    let said = t
        .iter()
        .map(|l| l.trim_start_matches("│ ").trim_end())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(t[1].contains("Docs are synced."), "{t:?}");
    assert!(
        t[2].starts_with("│ …Outcome:"),
        "a sentence, not a fragment: {t:?}"
    );
    assert!(said.contains("nothing is left to do."), "{t:?}");
}

/// The sample's long answer shows inline code in the float's header at every width
/// the float scenes take, 80 columns included: its first line's `v2` falls in the
/// left-out middle there, so its outcome carries code of its own.
#[test]
fn the_samples_long_answer_shows_inline_code_at_80_columns() {
    let mut n = nav();
    let mut d = data();
    (d.runs, d.talks) = crate::talk::sample(FAKE_NOW);
    n.set_data(d);
    on_agent(&mut n, DOCS, DOCS_AGENT);
    let spot = n.peek_spot().expect("spot");
    for w in 30..=120 {
        let head = crate::peek::head_lines(&spot.head, IconSet::Unicode, None, w);
        let code: Vec<&str> = head
            .iter()
            .flat_map(|l| &l.left)
            .filter(|s| matches!(s.tone, Tone::Syntax(crate::highlight::Class::String)))
            .map(|s| s.text.as_str())
            .collect();
        assert!(
            code.iter().any(|c| c.contains("routes/v2")),
            "{w}: {code:?} in {:?}",
            head.iter().map(|l| l.text(w)).collect::<Vec<_>>()
        );
    }
}

/// No row shows an agent's last lines, under the cursor or not; an agent linked to
/// no conversation gives the float its pane's last lines, from the mirror's read.
#[test]
fn no_row_shows_last_lines_and_an_unlinked_agent_gives_the_float_its_screen() {
    let mut n = nav();
    on_agent(&mut n, DOCS, DOCS_AGENT);
    let spot = n.peek_spot().expect("spot");
    assert_eq!(spot.pane, id("pane:host-a:%3"));
    assert_eq!(spot.head.answer, crate::peek::Answer::Screen);
    assert_eq!(spot.head.state, Some(State::Done));
    let text = screen(&mut n, 38, 60);
    assert!(under_docs(&text).contains("cli"), "{text}");
    let mut d = data();
    d.viewed.insert(id(DOCS_AGENT));
    n.set_data(d);
    assert_eq!(
        n.model().need_you,
        2,
        "two blocked need you (a done one only wants a look)"
    );
}

#[test]
fn before_the_first_snapshot_the_nav_says_it_reads_the_hosts_with_its_spinner() {
    let mut n = Nav::new(Lenses::default(), "host-project", FAKE_NOW);
    let text = screen(&mut n, 34, 20);
    assert!(text.contains("⋯ reading the hosts…"), "{text}");
    assert!(text.contains("⋯ need you"), "no count yet, not 0: {text}");
    assert!(!text.contains("? ⋯"), "no `?`, the help key's mark: {text}");
    n.set_spin("⠹");
    let text = screen(&mut n, 34, 20);
    assert!(text.contains("⠹ reading the hosts…"), "{text}");
    assert!(text.contains("⠹ need you"), "{text}");
    n.set_data(data());
    let text = screen(&mut n, 34, 60);
    assert!(!text.contains("reading the hosts"), "{text}");
    assert!(text.contains("▾ HOST-C            ⠹ loading"), "{text}");
}

#[test]
fn a_first_snapshot_that_fails_stops_the_spinner_and_says_why() {
    let mut n = Nav::new(Lenses::default(), "host-project", FAKE_NOW);
    assert!(n.loading() && n.spinning());
    n.set_failed("tmux: no server running".to_owned());
    assert!(!n.loading(), "no longer loading");
    assert!(!n.spinning(), "its spinner stops");
    let text = screen(&mut n, 40, 20);
    assert!(
        text.contains("✗ the hosts: tmux: no server running"),
        "{text}"
    );
    assert!(!text.contains("reading the hosts"), "{text}");
    assert!(text.contains("- need you"), "no count, no spinner: {text}");
    // A later read that answers: the rows, and the failure is gone.
    n.set_data(data());
    assert_eq!(n.failed(), None);
    // A failure after rows arrived keeps them: the body says nothing of it.
    n.set_failed("timed out".to_owned());
    assert_eq!(n.failed(), None);
    assert!(!screen(&mut n, 40, 60).contains("the hosts:"));
}

#[test]
fn cached_rows_show_their_age_loading_and_down_hosts_say_so() {
    let mut n = nav();
    let text = screen(&mut n, 34, 60);
    assert!(text.contains("▾ HOST-C            ⋯ loading"), "{text}");
    assert!(text.contains("▾ HOST-D               ✗ down"), "{text}");
    // host-d's api has one worktree: joined to its project, out of room for the
    // project's name, the worktree's whole (story tde-nav-density).
    assert!(text.contains("· ⑂ api-ios-build cached 2h"), "{text}");
    let down = n
        .model()
        .groups
        .iter()
        .flat_map(|g| &g.blocks)
        .find(|b| b.name == "api-ios-build")
        .expect("cached");
    assert!(down.cached());
    assert_eq!(down.shown_state(), Some(State::Quiet));
    // A cached agent is never typed into.
    let mut n = nav();
    n.cursor = Some(LineKey::Block(id("session:host-c:tmux/api-gateway-tests")));
    n.key(Key::Char('r'));
    assert!(n.input().is_none());
    assert!(n.status().is_some_and(|s| s.contains("not reachable")));
}

#[test]
fn the_mode_line_and_count_show_at_every_height_and_width() {
    for h in 1..=8_u16 {
        for w in [20_u16, 24, 28, 34, 50, 80] {
            let mut n = nav();
            let text = screen(&mut n, w, h);
            assert!(text.contains("NOR"), "{w}x{h}:\n{text}");
            assert!(text.contains("? 2"), "{w}x{h}:\n{text}");
        }
    }
    // Typing: INS and esc cancel at every width down to 28.
    for w in [28_usize, 34, 50, 80] {
        let mut n = nav();
        n.key(Key::Char('/'));
        let l = mode_line(&n, w - 4).text(w - 4);
        assert!(
            l.contains("INS") && l.contains("esc cancel") && l.contains("? 2"),
            "{w}: {l}"
        );
    }
    let mut n = nav();
    n.key(Key::Char('/'));
    let l = mode_line(&n, 16).text(16);
    assert!(l.contains("INS") && l.contains("esc"), "{l}");
}

#[test]
fn the_lens_picker_lists_config_lenses_and_picks_by_key_or_enter() {
    let mut review = Lens::builtins().remove(1);
    review.name = "review".into();
    review.key = Some('6');
    let lenses = Lenses::resolve(&[review], &[]).expect("lenses");
    let mut n = Nav::new(lenses, "host-project", FAKE_NOW);
    n.set_data(data());
    n.key(Key::Char('L'));
    assert_eq!(n.overlay(), Some(Overlay::Lenses(0)));
    let text = screen(&mut n, 34, 30);
    assert!(text.contains("LENSES · L or :lens"), "{text}");
    assert!(text.contains("review (config)"), "{text}");
    assert!(
        text.contains("● host › project"),
        "the current lens is marked: {text}"
    );
    assert!(text.contains("1-6 pick  ⏎ apply  esc close"), "{text}");
    n.key(Key::Char('2'));
    assert_eq!(n.lens().name, "status-agent");
    assert!(n.overlay().is_none());
    // `:lens` opens it; `:lens name` applies.
    for k in ":lens".chars() {
        n.key(Key::Char(k));
    }
    n.key(Key::Enter);
    assert!(matches!(n.overlay(), Some(Overlay::Lenses(_))));
    n.key(Key::Esc);
    for k in ":lens review".chars() {
        n.key(Key::Char(k));
    }
    n.key(Key::Enter);
    assert_eq!(n.lens().name, "review");
    for k in ":lens nope".chars() {
        n.key(Key::Char(k));
    }
    n.key(Key::Enter);
    assert!(n.status().is_some_and(|s| s.contains("unknown lens")));
}

#[test]
fn the_lens_picker_leaves_out_the_dashboards_cards_lens() {
    let mut n = Nav::new(Lenses::default(), "host-project", FAKE_NOW);
    n.set_data(data());
    assert!(n.lenses().iter().all(|l| l.name != "work-item"));
    assert_eq!(n.lenses().len(), Lenses::default().all().len() - 1);
    n.key(Key::Char('L'));
    let text = screen(&mut n, 60, 30);
    assert!(text.contains("work-item-session"), "{text}");
    assert!(!text.contains("work-item ·"), "{text}");
    assert!(text.contains("1-5 pick"), "{text}");
    // The cursor walks only the rows shown, and the last one is a list lens.
    for _ in 0..10 {
        n.key(Key::Char('j'));
    }
    n.key(Key::Enter);
    assert_ne!(n.lens().name, "work-item");
    // It is still a lens: `:lens work-item` names it.
    for k in ":lens work-item".chars() {
        n.key(Key::Char(k));
    }
    n.key(Key::Enter);
    assert_eq!(n.lens().name, "work-item");
    // Opened on it, the picker's cursor starts on the first row.
    n.key(Key::Char('L'));
    assert_eq!(n.overlay(), Some(Overlay::Lenses(0)));
}

#[test]
fn clicks_and_the_wheel_never_reach_the_rows_behind_an_open_overlay() {
    let mut n = nav();
    screen(&mut n, 34, 40);
    let before = n.cursor().cloned();
    n.key(Key::Char('L'));
    screen(&mut n, 34, 40);
    // Row 6 is a block's row when the picker is shut; with it open, a lens or nothing.
    for y in 2..30 {
        let out = n.click(10, y, true);
        assert!(!matches!(out, NavOutcome::Run(_)), "row {y} reached behind");
        if n.overlay().is_none() {
            break;
        }
    }
    let mut n = nav();
    screen(&mut n, 34, 40);
    n.key(Key::Char('?'));
    n.wheel(true);
    n.wheel(true);
    assert_eq!(
        n.cursor().cloned(),
        before,
        "the wheel stays in the overlay"
    );
    assert_eq!(n.click(4, 5, true), NavOutcome::Continue);
}

#[test]
fn slash_filters_the_blocks_and_esc_clears_the_filter() {
    let mut n = nav();
    n.key(Key::Char('/'));
    for c in "cli".chars() {
        n.key(Key::Char(c));
    }
    let text = screen(&mut n, 34, 50);
    assert!(text.contains("/ cli"), "{text}");
    // The cli block shows (a block line, not the prompt), and the others do not.
    assert!(text.lines().any(|l| l.contains("▾ cli")), "{text}");
    assert!(!text.contains("tools"), "{text}");
    assert!(text.contains("INS"), "{text}");
    n.key(Key::Enter);
    assert_eq!(n.filter(), "cli");
    assert!(screen(&mut n, 34, 50).contains("NOR"));
    n.key(Key::Esc);
    assert_eq!(n.filter(), "");
    assert!(screen(&mut n, 34, 50).contains("tools"));
}

/// Story tde-agent-session-name: `/` finds an agent by its session's name, and
/// the nav's messages call it by that name.
#[test]
fn a_named_agent_is_found_and_called_by_its_name() {
    let mut n = nav();
    n.key(Key::Char('/'));
    for c in "ui-port".chars() {
        n.key(Key::Char(c));
    }
    let text = screen(&mut n, 34, 50);
    assert!(text.lines().any(|l| l.contains("▾ cli")), "{text}");
    assert!(!text.contains("tools"), "{text}");
    n.key(Key::Esc);
    n.key(Key::Esc);
    on_agent(&mut n, SILENT_BLOCK, "agent:host-a:%11");
    match n.key(Key::Enter) {
        NavOutcome::Run(NavRequest::Jump(t)) => assert_eq!(t.name, "ui-port in cli"),
        other => panic!("{other:?}"),
    }
}

/// Claude Code's own title is the name of a session never renamed, and also its
/// pane title. In the default 34-column nav the row has no room for it whole: the
/// row cuts it after a word, and the line under the row says it whole, as an
/// unnamed agent's title does. Where the row holds it, the title is not repeated.
#[test]
fn a_long_automatic_name_is_cut_on_the_row_and_whole_below_it() {
    // billing-fix is on the other profile: the lineage lens shows both.
    let mut n = lineage_nav();
    let key = layout(&n, IconSet::Unicode, 34)
        .into_iter()
        .filter_map(|l| l.key)
        .find(|k| matches!(k, LineKey::Agent(_, a) if a.as_str() == "agent:host-a:%7"))
        .expect("billing-fix's agent has a row");
    let lines = lines_of(&n, &key, 34);
    let row = text_of(&lines[0]);
    assert!(row.contains("Invoice…"), "{row}");
    assert!(!row.contains("rounding"), "{row}");
    let below = text_of(&lines[1]);
    assert!(below.contains("Invoice rounding fix"), "{below}");
    // Drawn deeper in the tree, the name is still whole under the row, wrapped.
    let text = screen(&mut n, 34, 80);
    assert!(text.contains("Invo… working"), "{text}");
    let said = |what: &str| text.lines().any(|l| l.trim_matches(['│', ' ']) == what);
    assert!(said("Invoice rounding") && said("fix"), "{text}");
    // Wide enough for it whole: the name, and no title repeating it.
    let lines = lines_of(&n, &key, 60);
    let row = text_of(&lines[0]);
    assert!(row.contains("Invoice rounding fix"), "{row}");
    assert!(!row.contains('·'), "{row}");
    assert!(
        lines.get(1).is_none_or(|l| !text_of(l).contains("Invoice")),
        "{lines:?}"
    );
}

/// A pane title repeats an agent's name when they say the same on one line, in any
/// case, past Claude Code's status glyph; a cut name repeats any title it begins.
#[test]
fn a_title_that_repeats_the_name_is_told_apart() {
    assert!(repeats_name("Routing ADR", "Routing ADR"));
    assert!(repeats_name("✳ routing   adr", "Routing ADR"));
    assert!(repeats_name("⠂ Routing ADR", "routing adr"));
    assert!(repeats_name(
        "Routing ADR for the v2 API",
        "Routing ADR for…"
    ));
    assert!(!repeats_name("Routing ADR for the v2 API", "Routing ADR"));
    assert!(!repeats_name("Fix the flaky test", "ci triage"));
    assert!(!repeats_name("anything", "…"));
}

#[test]
fn enter_jumps_to_the_agents_pane() {
    let mut n = nav();
    on_agent(&mut n, REFACTOR, REFACTOR_AGENT);
    match n.key(Key::Enter) {
        NavOutcome::Run(NavRequest::Jump(t)) => assert_eq!(t.id, id(REFACTOR_PANE)),
        other => panic!("{other:?}"),
    }
    // A pane with no agent jumps to that pane.
    n.cursor = Some(LineKey::Pane(
        id("session:host-a:tmux/infra"),
        id("pane:host-a:%4"),
    ));
    n.folds.insert(id("session:host-a:tmux/infra"), true);
    match n.key(Key::Enter) {
        NavOutcome::Run(NavRequest::Jump(t)) => assert_eq!(t.id, id("pane:host-a:%4")),
        other => panic!("{other:?}"),
    }
}

#[test]
fn r_sends_nothing_until_enter_and_esc_cancels() {
    let mut n = nav();
    on_agent(&mut n, WEB, WEB_AGENT);
    assert_eq!(n.key(Key::Char('r')), NavOutcome::Continue);
    for c in "ADR 12".chars() {
        assert_eq!(
            n.key(Key::Char(c)),
            NavOutcome::Continue,
            "nothing sent while typing"
        );
    }
    let text = screen(&mut n, 34, 30);
    // At 34 the prompt shortens to the agent, to leave room to type.
    assert!(text.contains("claude › ADR 12"), "{text}");
    assert!(screen(&mut n, 50, 30).contains("reply web/claude › ADR 12"));
    assert!(text.contains("esc cancel"), "{text}");
    match n.key(Key::Enter) {
        NavOutcome::Run(NavRequest::Send {
            target,
            text,
            enter,
            guard,
            ..
        }) => {
            assert_eq!(target.id, id("pane:host-a:%10"));
            assert_eq!(text, "ADR 12");
            assert!(enter, "a reply is a line");
            // web is blocked: the reply waits for a fresh read of the same question.
            assert_eq!(
                guard,
                Some(Guard {
                    agent: id(WEB_AGENT),
                    message: Some("clarify: Which ADR number for this?".to_owned()),
                    since: Some(FAKE_NOW - 6 * 60),
                })
            );
        }
        other => panic!("{other:?}"),
    }
    assert!(n.input().is_none());
    // Esc cancels, and an empty reply sends nothing.
    n.key(Key::Char('r'));
    n.key(Key::Char('x'));
    assert_eq!(n.key(Key::Esc), NavOutcome::Continue);
    assert!(n.input().is_none());
    n.key(Key::Char('r'));
    assert_eq!(n.key(Key::Enter), NavOutcome::Continue);
    // A long reply keeps its end in view.
    n.key(Key::Char('r'));
    for _ in 0..60 {
        n.key(Key::Char('a'));
    }
    n.key(Key::Char('Z'));
    let text = screen(&mut n, 34, 30);
    assert!(text.contains("aaZ"), "{text}");
}

#[test]
fn a_choice_digit_answers_and_always_needs_a_second_press() {
    let mut n = nav();
    on_agent(&mut n, REFACTOR, REFACTOR_AGENT);
    match n.key(Key::Char('1')) {
        NavOutcome::Run(NavRequest::Send {
            target,
            text,
            enter,
            guard,
            ..
        }) => {
            assert_eq!(target.id, id(REFACTOR_PANE));
            assert_eq!(text, "1");
            assert!(!enter, "a choice is a key: no Enter after it");
            let g = guard.expect("checked again before sending");
            assert_eq!(g.agent, id(REFACTOR_AGENT));
            assert_eq!(g.message.as_deref(), Some("approval: Bash: rm -rf dist/"));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        n.key(Key::Char('2')),
        NavOutcome::Continue,
        "always: armed only"
    );
    assert!(screen(&mut n, 36, 60).contains("2 Always · press again"));
    // A held key's repeat does not confirm.
    assert_eq!(n.key(Key::Char('2')), NavOutcome::Continue);
    gap();
    assert!(matches!(
        n.key(Key::Char('2')),
        NavOutcome::Run(NavRequest::Send { .. })
    ));
    // Another key disarms.
    n.key(Key::Char('2'));
    n.key(Key::Char('j'));
    assert!(n.armed().is_none());
    // A question has no digits; condensed has no cards.
    on_agent(&mut n, WEB, WEB_AGENT);
    assert_eq!(n.key(Key::Char('1')), NavOutcome::Continue);
}

#[test]
fn a_password_prompt_is_answered_in_the_pane_only() {
    assert_eq!(card(Some("sudo: password for user")).kind, CardKind::Secret);
    let mut d = data();
    let item = d
        .graph
        .items()
        .find(|i| i.id == id(WEB_AGENT))
        .cloned()
        .expect("agent");
    let mut item = item;
    if let tde_core::Detail::Agent { message, .. } = &mut item.detail {
        *message = Some("sudo: password for user".into());
    }
    let mut items: Vec<_> = d
        .graph
        .items()
        .filter(|i| i.id != item.id)
        .cloned()
        .collect();
    items.push(item);
    d.graph = Graph::build(items).expect("graph");
    let mut n = nav();
    n.set_data(d);
    on_agent(&mut n, WEB, WEB_AGENT);
    n.key(Key::Char('r'));
    assert!(n.input().is_none(), "never typed by tde");
}

#[test]
fn cards_take_their_kind_from_the_status_message() {
    let c = card(Some("approval: Bash: rm -rf dist/"));
    assert_eq!(c.kind, CardKind::Approval);
    assert_eq!(c.question, "Allow Bash: rm -rf dist/");
    assert!(c.choices.is_empty(), "the message carries no choices");
    let c = card(Some("clarify: Which ADR?"));
    assert_eq!(
        (c.kind, c.question.as_str()),
        (CardKind::Question, "Which ADR?")
    );
    assert!(c.choices.is_empty());
    assert_eq!(card(Some("Bash command: ls")).question, "Bash command: ls");
    assert_eq!(card(None).question, "Waiting on you");
    assert_eq!(card(Some("auth")).kind, CardKind::Secret);
}

#[test]
fn last_lines_drop_prompts_rules_and_blank_lines() {
    let s = ["one", "", "two", "───────", "│ > │", "three", "❯", "  "].map(str::to_owned);
    assert_eq!(last_lines(&s, 3), ["one", "two", "three"]);
    assert_eq!(last_lines(&s, 2), ["two", "three"]);
    assert!(last_lines(&[], 3).is_empty());
}

/// Gate review, story tde-nav-live-noise, re-pointed by tde-nav-density: a
/// worktree's session is drawn under its project, never beside it as a project of
/// its own and never under a session's row. Two or more sessions of a project sit
/// two columns in under the project's heading, the one named like it first,
/// whatever their recency; a project's lone worktree joins its name on one row.
#[test]
fn a_worktree_session_is_drawn_indented_under_its_project() {
    let mut n = nav().with_dense(true);
    let text = screen(&mut n, 42, 40);
    let lines: Vec<&str> = text.lines().collect();
    let at = |want: &str| {
        lines
            .iter()
            .position(|l| l.contains(want))
            .unwrap_or_else(|| panic!("no {want}:\n{text}"))
    };
    let col = |l: &str, word: &str| l.find(word).expect("word");
    // tools-lint (3h) is newer than tools (1d), and still comes after it: both
    // under tools' heading, not tools-lint under the tools row.
    // A session that needs nothing wears no state glyph (tde-rollup-needs-input-only).
    let (head, tools, lint) = (at("▣ tools"), at("  tools  "), at("tools-lint"));
    assert_eq!((tools, lint), (head + 1, head + 2), "{text}");
    assert!(lines[lint].contains("⑂ tools-lint"), "{}", lines[lint]);
    assert!(!lines[tools].contains('⑂'), "{}", lines[tools]);
    // Siblings: neither wears a state glyph (nothing in them needs you), so the
    // worktree mark of one sits where the name of the other starts, two columns past
    // the blank glyph column, which is two columns in from the heading's glyph.
    assert_eq!(col(lines[lint], "⑂"), col(lines[tools], "tools"), "{text}");
    assert_eq!(
        col(lines[tools], "tools"),
        col(lines[head], "▣") + 4,
        "two columns in:\n{text}"
    );
    // No session is named `api` on host-a, and it has one worktree: no heading,
    // one row that says whose it is.
    let docs = at("api-docs-sync");
    assert!(lines[docs].contains("api ⑂ api-docs-sync"), "{text}");
    assert!(!text.contains("▣ api"), "no single-child heading:\n{text}");
    let b = |name: &str| {
        n.model()
            .groups
            .iter()
            .flat_map(|g| &g.blocks)
            .find(|b| b.name == name)
            .cloned()
            .expect("block")
    };
    assert!(b("tools-lint").child() && b("tools").child());
    assert_eq!(
        b("tools-lint").nest,
        Nest::Under {
            project: "tools".to_owned(),
            worktree: true
        }
    );
    assert_eq!(
        b("api-docs-sync").nest,
        Nest::Joined {
            project: "api".to_owned()
        }
    );
    assert_eq!(
        b("web").nest,
        Nest::Top,
        "a lone session named like its project"
    );
    // The heading is not a block: the cursor steps over it, and no row's key is
    // a project's.
    let keys = n.keys_in_order();
    assert!(
        keys.iter()
            .all(|k| !k.block().as_str().starts_with("project:"))
    );
    for l in layout(&n, IconSet::Unicode, 38) {
        if l.left.iter().any(|s| s.text == "tools") && l.key.is_none() {
            assert!(l.hit.is_none() && l.spots.is_empty(), "{l:?}");
        }
    }
}

/// Story tde-nav-live-noise: the sample's infra session has the `dev` layout's
/// three tde panes beside its shell. The nav lists the shell only, and counts one.
#[test]
fn a_layouts_own_panes_are_not_rows() {
    let n = nav();
    let infra = n.model().groups[0]
        .blocks
        .iter()
        .find(|b| b.name == "infra")
        .expect("infra");
    let commands: Vec<Option<&str>> = infra.panes.iter().map(|p| p.command.as_deref()).collect();
    assert_eq!(commands, [Some("zsh")]);
    assert_eq!(infra.all_panes.len(), 1);
}

/// Claude Code's footer under a finished answer, as `capture-pane` reads it (user and
/// host invented): only the answer is left.
#[test]
fn last_lines_drop_claude_codes_footer() {
    let s = [
        "● Wrote docs/api.md (212 lines)",
        "  ✓ 14 endpoints, 3 changed",
        "  ✓ examples regenerated",
        "",
        "────────────────────────────────────────",
        "❯ ",
        "────────────────────────────────────────",
        "  user@my-host  /path/to/project  (main)",
        "  -- INSERT -- ⏵⏵ auto mode on (shift+tab to cycle)",
        "",
    ]
    .map(str::to_owned);
    assert_eq!(
        last_lines(&s, 3),
        [
            "● Wrote docs/api.md (212 lines)",
            "  ✓ 14 endpoints, 3 changed",
            "  ✓ examples regenerated",
        ]
    );
    let other = [
        "Done.",
        "  ? for shortcuts",
        "  ⏸ plan mode on (shift+tab to cycle)",
        "-- NORMAL --",
        "-- VISUAL LINE --",
        "-- VISUAL BLOCK --",
        "-- REPLACE --",
        "-- VISUAL -- ⏵⏵ auto mode on",
        "  ⏵⏵ accept edits on",
        "Context left until auto-compact: 12%",
    ]
    .map(str::to_owned);
    assert_eq!(last_lines(&other, 3), ["Done."]);
}

/// Text that only looks like a footer is the agent's: an address mid-line, a dashed
/// list item, a word in capitals.
#[test]
fn last_lines_keep_what_only_resembles_a_footer() {
    let s = [
        "Sent the report to user@example.com.",
        "react@18.2.0 is already installed",
        "alice@example.com bounced",
        "-- see the notes below --",
        "-- TODO: rename --",
        "-- END --",
        "WARNING -- disk almost full",
    ]
    .map(str::to_owned);
    assert_eq!(last_lines(&s, 7), s);
}

/// The harness chrome a live Claude Code pane drew under a done agent's answer
/// (user, host and plugin invented): each shape is dropped, and a line of the
/// agent's that only resembles it is kept.
#[test]
fn last_lines_drop_status_gauges_hints_dialogs_and_the_typed_prompt() {
    let chrome = [
        // A status line whose path is shortened.
        "user@my-host …/user/Documents…",
        "  user@my-host  …/src/api  (main)",
        // A context gauge.
        "▬▬▬▬ 22% context ▬▬▬ 77…",
        // A hint.
        "new task? /clear to save 224.1k tokens",
        // A plugin's status line.
        "[>] tea-timer · warm · steeping 2h58m left…",
        // A dialog's options.
        "1: Learn more   2: Knew this already   0: Dismiss",
        // The prompt, with what the user typed.
        "❯ check the second tent too",
        "│ ❯ and the stove │",
    ];
    for c in chrome {
        let s = ["Answer.".to_owned(), c.to_owned()];
        assert_eq!(last_lines(&s, 3), ["Answer."], "kept chrome: {c}");
    }
    let keep = [
        // An address and an ellipsis, but no path after it.
        "alice@example.com said … and left",
        // A percentage, not a gauge.
        "Raised coverage to 22% overall",
        "the context is 22% smaller",
        // Another slash command.
        "Run /clear to reset the view",
        // A checkbox, and a `[>]` with no plugin name and dot.
        "[x] tea-timer · warm",
        "[>] step one is done",
        // One numbered item, not a row of options.
        "1: the build passed",
        "Step 1: run 2 tests",
        // A prompt marker inside the agent's text.
        "Ran ❯ cargo test in the pane",
    ];
    for k in keep {
        let s = [k.to_owned()];
        assert_eq!(last_lines(&s, 3), [k], "dropped the agent's text: {k}");
    }
}

#[test]
fn phone_rows_are_two_line_tap_targets_and_clicks_match_them() {
    let mut n = nav().with_phone(true);
    let text = screen(&mut n, 50, 60);
    assert!(text.starts_with("╭─ tde ─"), "{text}");
    assert!(text.contains("? 2 need you"), "{text}");
    // Each block head has a second line with the same key: both rows hit it.
    let lines = layout(&n, IconSet::Unicode, 46);
    let key = LineKey::Block(id(WEB));
    assert_eq!(
        lines
            .iter()
            .filter(|l| l.key.as_ref() == Some(&key))
            .count(),
        2
    );
    let ys: Vec<usize> = n
        .hits
        .iter()
        .filter(|(.., h)| *h == Hit::Line(key.clone()))
        .map(|(y, ..)| *y)
        .collect();
    assert_eq!(ys.len(), 2, "{:?}", n.hits);
    assert_eq!(ys[1], ys[0] + 1);
    // A click on the second line selects, a second click jumps.
    let y = u16::try_from(ys[1]).expect("row");
    n.cursor = Some(LineKey::Block(id(REFACTOR)));
    assert_eq!(n.click(20, y, false), NavOutcome::Continue);
    assert_eq!(n.cursor(), Some(&key));
    assert!(matches!(
        n.click(20, y, false),
        NavOutcome::Run(NavRequest::Jump(_))
    ));
    // Choice buttons are click targets, and a click needs a second one to send.
    let (cy, x0, _, _) = n
        .hits
        .iter()
        .find(|(.., h)| *h == Hit::Choice(id(REFACTOR_AGENT), '1'))
        .cloned()
        .expect("choice button");
    let (cx, cy) = (u16::try_from(x0).expect("x"), u16::try_from(cy).expect("y"));
    assert_eq!(
        n.click(cx, cy, false),
        NavOutcome::Continue,
        "armed by the first tap"
    );
    screen(&mut n, 50, 60);
    gap();
    assert!(matches!(
        n.click(cx, cy, false),
        NavOutcome::Run(NavRequest::Send { .. })
    ));
}

#[test]
fn a_fold_glyph_click_folds_the_block() {
    let mut n = nav();
    screen(&mut n, 34, 40);
    let (y, x0, ..) = n
        .hits
        .iter()
        .find(|(.., h)| *h == Hit::Fold(id(WEB)))
        .cloned()
        .expect("fold");
    n.click(
        u16::try_from(x0).expect("x"),
        u16::try_from(y).expect("y"),
        false,
    );
    assert!(screen(&mut n, 34, 40).contains("▸ web"));
}

/// The fold id of the root group labelled `label`.
fn root(n: &Nav, label: &str) -> ItemId {
    let g = n
        .model()
        .groups
        .iter()
        .find(|g| g.label == label)
        .expect("root group");
    n.group_id(g).expect("a header folds")
}

#[test]
fn a_root_group_folds_and_unfolds_with_the_key() {
    let mut n = nav();
    let text = screen(&mut n, 34, 60);
    assert!(text.contains("▾ HOST-A"), "{text}");
    assert_eq!(
        n.cursor(),
        Some(&LineKey::Block(id(WEB))),
        "the cursor starts on a row, not a header"
    );
    n.key(Key::Char('k'));
    let host_a = root(&n, "HOST-A");
    assert_eq!(n.cursor(), Some(&LineKey::Group(host_a.clone())));
    n.key(Key::Char(' '));
    let text = screen(&mut n, 34, 60);
    assert!(text.contains("▸ HOST-A"), "{text}");
    // Premise changed (tde-rollup-needs-input-only): a folded header rolls up what
    // needs you (web is blocked) instead of counting what it hides.
    assert!(
        text.contains("▸ HOST-A · ") && text.contains("blocked"),
        "a folded header says what needs you: {text}"
    );
    assert!(!text.contains("5 sessions"), "{text}");
    assert!(!text.contains("web"), "folded away: {text}");
    assert!(text.contains("▾ HOST-B"), "{text}");
    assert_eq!(n.folds.get(&host_a), Some(&false), "kept in the folds");
    assert!(
        n.peek_spot().is_none(),
        "a root header has nothing to preview"
    );
    // The next row is the next group's header.
    n.key(Key::Char('j'));
    assert_eq!(n.cursor(), Some(&LineKey::Group(root(&n, "HOST-B"))));
    n.key(Key::Char('k'));
    n.key(Key::Char('l'));
    let text = screen(&mut n, 34, 60);
    assert!(text.contains("▾ HOST-A") && text.contains("web"), "{text}");
    n.key(Key::Char('h'));
    assert!(screen(&mut n, 34, 60).contains("▸ HOST-A"));
    // Each lens keeps its own folds.
    n.set_lens("status").expect("lens");
    assert!(n.model().groups.iter().all(|g| n.group_open(g)));
    n.set_lens("host-project").expect("lens");
    assert!(screen(&mut n, 34, 60).contains("▸ HOST-A"));
}

/// Only a root folds: a nested header that keys like a folded root (the same host
/// under another root) still shows its rows, and has no glyph.
#[test]
fn a_nested_header_never_folds_with_a_root_of_the_same_key() {
    let mut n = nav();
    let host_a = n.model.groups[0].clone();
    assert_eq!(host_a.label, "HOST-A");
    n.model.groups.push(Group {
        key: SectionKey::Group("wrap".to_owned()),
        label: "WRAP".to_owned(),
        attention: host_a.attention,
        host_status: None,
        groups: vec![host_a],
        blocks: Vec::new(),
    });
    n.folds.insert(root(&n, "HOST-A"), false);
    let text = screen(&mut n, 40, 80);
    assert!(text.contains("▸ HOST-A"), "{text}");
    let nested = text
        .lines()
        .skip_while(|l| !l.contains("WRAP"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        nested.contains("HOST-A") && !nested.contains("▸ HOST-A"),
        "{nested}"
    );
    assert!(
        nested.contains("web"),
        "the nested copy's rows show: {nested}"
    );
}

/// The style of the first cell of `word` on screen.
fn style_at(nav: &mut Nav, word: &str) -> ratatui::style::Style {
    let area = Rect::new(0, 0, 34, 60);
    let mut buf = Buffer::empty(area);
    render_nav(nav, &look(), area, &mut buf);
    for y in 0..60 {
        let row: String = (0..34).map(|x| buf[(x, y)].symbol().to_owned()).collect();
        if let Some(at) = row.find(word) {
            let x = u16::try_from(row[..at].chars().count()).expect("x");
            return buf[(x, y)].style();
        }
    }
    panic!("{word} not on screen");
}

/// The row of the screen that holds `word`, as text.
fn row_with(nav: &mut Nav, word: &str) -> String {
    screen(nav, 34, 60)
        .lines()
        .find(|l| l.contains(word))
        .unwrap_or_else(|| panic!("{word} not on screen"))
        .to_owned()
}

/// A root header under the cursor, open or folded, reads like any selected row: the
/// bar in the first column, its label bold in the text color, never the accent
/// (which says something needs you). Every root row keeps the bar's column, so the
/// glyph and label sit where they did before the cursor came.
#[test]
fn a_root_header_under_the_cursor_shows_its_label_selected() {
    let mut n = nav();
    screen(&mut n, 34, 60);
    let accent = look().accent().fg;
    let web = {
        n.cursor = Some(LineKey::Block(id(WEB)));
        style_at(&mut n, "web")
    };
    let col = |row: &str, word: &str| row[..row.find(word).expect("on the row")].chars().count();
    let off = row_with(&mut n, "HOST-A");
    assert!(off.starts_with("│  ▾ HOST-A"), "not selected: {off}");
    let host_a = root(&n, "HOST-A");
    for (open, glyph) in [(true, "▾"), (false, "▸")] {
        n.folds.insert(host_a.clone(), open);
        n.cursor = Some(LineKey::Block(id(WEB)));
        let before = row_with(&mut n, "HOST-A");
        n.cursor = Some(LineKey::Group(host_a.clone()));
        let row = row_with(&mut n, "HOST-A");
        assert!(row.starts_with(&format!("│ ▌{glyph} HOST-A")), "{row}");
        assert_eq!(
            col(&row, "HOST-A"),
            col(&before, "HOST-A"),
            "the label stays"
        );
        assert_eq!(col(&row, glyph), col(&before, glyph), "the glyph stays");
        let st = style_at(&mut n, "HOST-A");
        assert_ne!(st.fg, accent, "no accent on the label");
        assert_eq!(st.fg, web.fg, "the selected rows' text color");
        assert!(st.add_modifier.contains(ratatui::style::Modifier::BOLD));
        let other = row_with(&mut n, "HOST-B");
        assert!(
            other.starts_with("│  ▾ HOST-B"),
            "only the cursor's header: {other}"
        );
    }
}

/// Premise changed (story tde-rollup-needs-input-only): a folded header no longer
/// counts agents in its open header's terms. It rolls up what needs you, here the
/// blocked agents of the NEEDS YOU header.
#[test]
fn a_folded_header_rolls_up_what_needs_you() {
    let mut n = nav();
    n.set_lens("status").expect("lens");
    let needs = n
        .model()
        .groups
        .iter()
        .find(|g| g.key == SectionKey::Status(Attention::NeedsYou))
        .expect("needs you")
        .clone();
    let open = screen(&mut n, 40, 80);
    let count = needs.count();
    assert!(
        open.lines().any(|l| l.contains("NEEDS YOU")
            && l.trim_end_matches(['│', ' ']).ends_with(&count.to_string())),
        "{open}"
    );
    n.folds.insert(n.group_id(&needs).expect("id"), false);
    let text = screen(&mut n, 40, 80);
    assert!(text.contains("NEEDS YOU · "), "{text}");
    assert!(text.contains("blocked"), "{text}");
    assert!(!text.contains("agents"), "agents are not counted: {text}");
    assert_eq!(
        group_rollup(&n.model().groups[0]),
        Rollup::Needs(Attention::NeedsYou)
    );
}

/// A root of `blocks` under a header that counts.
fn counted(blocks: Vec<Block>) -> Group {
    Group {
        key: SectionKey::Group("g".to_owned()),
        label: "G".to_owned(),
        attention: Attention::Idle,
        host_status: None,
        groups: Vec::new(),
        blocks,
    }
}

/// Premise changed (story tde-rollup-needs-input-only): a folded header rolls up
/// the most urgent of what needs you under it; with nothing to roll up it counts
/// its sessions, never agents. A project's heading line is not a block (story
/// tde-nav-density), so it is in neither.
#[test]
fn a_folded_header_rolls_up_or_counts_its_sessions() {
    let n = nav();
    let mut all = Vec::new();
    visit(&n.model().groups, &mut |b| all.push(b.clone()));
    let mut quiet: Vec<Block> = all.iter().take(3).cloned().collect();
    for b in &mut quiet {
        b.attention = Attention::Working;
    }
    let g = counted(quiet.clone());
    assert_eq!(group_rollup(&g), Rollup::Count(Beneath::Sessions, 3));
    assert_eq!(group_rollup(&g).count_text().as_deref(), Some("3 sessions"));
    // Silent, working and idle never roll up, however many.
    for a in [Attention::Silent, Attention::Idle, Attention::Cached] {
        quiet[0].attention = a;
        assert_eq!(
            group_rollup(&counted(quiet.clone())),
            Rollup::Count(Beneath::Sessions, 3),
            "{a:?}"
        );
    }
    // One in error, one done and not seen: the more urgent leads.
    quiet[1].attention = Attention::DoneUnseen;
    assert_eq!(
        group_rollup(&counted(quiet.clone())),
        Rollup::Needs(Attention::DoneUnseen)
    );
    quiet[2].attention = Attention::Error;
    assert_eq!(
        group_rollup(&counted(quiet)),
        Rollup::Needs(Attention::Error)
    );
    // A header with no session says `empty`, not `0 sessions`.
    let none = group_rollup(&counted(Vec::new()));
    assert_eq!(none, Rollup::Count(Beneath::Sessions, 0));
    assert_eq!(none.count_text(), None);
    let tools: Vec<Block> = all
        .iter()
        .filter(|b| b.nest.heading() == Some("tools"))
        .cloned()
        .collect();
    assert_eq!(tools.len(), 2, "tools and tools-lint under one heading");
    assert_eq!(counted(tools).count(), 2);
}

/// Every row's label column and depth, as `(depth, column, text)`: the column
/// where its label piece starts (its name, its program's glyph, its command), from
/// the piece itself, not from where its glyph is.
fn label_columns(n: &Nav, w: usize) -> Vec<(usize, usize, String)> {
    layout(n, IconSet::Unicode, w)
        .iter()
        .filter_map(|l| {
            let (at, depth) = l.label?;
            let before: usize = l.left[..at].iter().map(|s| s.text.width()).sum();
            Some((depth, usize::from(l.key.is_some()) + before, l.body(w)))
        })
        .collect()
}

/// One indent rule, on every row: column 0 is the cursor's bar (or blank), a root's
/// glyph is in column 1 and its label in column 3, and each level under it sits
/// two columns further in. Walked in the host and status lenses at 42 and 50
/// columns, with the cursor off and on a root, roots open and folded, a session
/// folded, a pane's session open, and a header nested under another.
#[test]
fn every_rows_label_rises_with_its_depth_and_lines_up_with_its_siblings() {
    for lens in ["host-project", "status"] {
        for cols in [42_usize, 50] {
            let w = cols - 4;
            let mut cases: Vec<(&str, Nav)> = Vec::new();
            let mut n = nav();
            n.set_lens(lens).expect("lens");
            screen(&mut n, 42, 80);
            cases.push(("plain", n.clone()));
            let first = n.group_id(&n.model().groups[0]).expect("a root");
            let mut on_root = n.clone();
            on_root.cursor = Some(LineKey::Group(first.clone()));
            cases.push(("on a root", on_root));
            let mut folded = n.clone();
            folded.folds.insert(first.clone(), false);
            folded.cursor = Some(LineKey::Group(first));
            cases.push(("a root folded", folded));
            let mut session = n.clone();
            session.folds.insert(id(WEB), false);
            on_agent(&mut session, DOCS, DOCS_AGENT);
            cases.push(("a session folded", session));
            let mut panes = n.clone();
            panes.folds.insert(id("session:host-a:tmux/infra"), true);
            cases.push(("infra's panes", panes));
            let mut nested = n.clone();
            let inner = nested.model.groups[0].clone();
            nested.model.groups.push(Group {
                key: SectionKey::Group("wrap".to_owned()),
                label: "WRAP".to_owned(),
                attention: inner.attention,
                host_status: None,
                groups: vec![inner],
                blocks: Vec::new(),
            });
            cases.push(("a nested header", nested));
            for (what, case) in &cases {
                let rows = label_columns(case, w);
                assert!(
                    rows.iter().any(|r| r.0 == 0),
                    "{lens} {cols} {what}: no root"
                );
                if *what == "infra's panes" {
                    assert!(rows.iter().any(|r| r.2.contains("zsh")), "panes walked");
                }
                if *what == "a nested header" {
                    let label = &case.model().groups[0].label;
                    assert!(
                        rows.iter()
                            .any(|r| r.0 == 1 && r.2.contains(label.as_str())),
                        "{lens} {cols}: the nested header walked"
                    );
                }
                for (depth, col, text) in &rows {
                    assert_eq!(
                        *col,
                        3 + 2 * depth,
                        "{lens} {cols} {what}: depth {depth} `{text}`"
                    );
                }
                for l in layout(case, IconSet::Unicode, w) {
                    let body = l.body(w);
                    if !body.trim().is_empty() {
                        assert!(body.starts_with(' '), "{lens} {cols} {what}: `{body}`");
                    }
                }
                let text = screen(&mut case.clone(), u16::try_from(cols).expect("w"), 80);
                for row in text.lines().skip(2) {
                    let c = row.chars().nth(2).unwrap_or(' ');
                    if row.starts_with("│ ") && !row.contains("more") && !row.contains("NOR") {
                        assert!(matches!(c, ' ' | '▌'), "{lens} {cols} {what}: `{row}`");
                    }
                }
            }
        }
    }
}

#[test]
fn a_root_groups_fold_glyph_click_folds_it() {
    let mut n = nav();
    screen(&mut n, 34, 60);
    let host_b = root(&n, "HOST-B");
    let (y, x0, ..) = n
        .hits
        .iter()
        .find(|(.., h)| *h == Hit::Fold(host_b.clone()))
        .cloned()
        .expect("the header's fold glyph");
    let (x, y) = (u16::try_from(x0).expect("x"), u16::try_from(y).expect("y"));
    n.click(x, y, false);
    assert_eq!(n.cursor(), Some(&LineKey::Group(host_b.clone())));
    let text = screen(&mut n, 34, 60);
    assert!(text.contains("▸ HOST-B"), "{text}");
    assert!(!text.contains("api-refactor"), "{text}");
    n.click(x, y, false);
    assert!(screen(&mut n, 34, 60).contains("▾ HOST-B"));
}

#[test]
fn the_cycle_unfolds_a_folded_root_group_to_reach_its_agent() {
    let mut n = nav();
    screen(&mut n, 34, 60);
    let host_a = root(&n, "HOST-A");
    n.folds.insert(host_a.clone(), false);
    assert!(!screen(&mut n, 34, 60).contains("Which ADR"));
    n.key(Key::Char(']'));
    n.key(Key::Char('a'));
    assert_eq!(n.cursor(), Some(&LineKey::Agent(id(WEB), id(WEB_AGENT))));
    assert_eq!(n.folds.get(&host_a), Some(&true));
    let text = screen(&mut n, 34, 60);
    assert!(
        text.contains("▾ HOST-A") && text.contains("Which ADR"),
        "{text}"
    );
}

#[test]
fn space_folds_and_unfolds_and_the_cursor_moves_over_rows() {
    let mut n = nav();
    screen(&mut n, 34, 40);
    assert_eq!(n.cursor(), Some(&LineKey::Block(id(WEB))));
    n.key(Key::Char('j'));
    assert_eq!(n.cursor(), Some(&LineKey::Agent(id(WEB), id(WEB_AGENT))));
    n.key(Key::Char(' '));
    assert_eq!(
        n.cursor(),
        Some(&LineKey::Block(id(WEB))),
        "folding moves to the head"
    );
    assert!(screen(&mut n, 34, 40).contains("▸ web"));
    n.key(Key::Char(' '));
    assert!(screen(&mut n, 34, 40).contains("▾ web"));
    n.key(Key::Char('G'));
    assert_eq!(
        n.cursor(),
        Some(&LineKey::Block(id("session:host-d:tmux/api-ios-build")))
    );
    // A short pane scrolls to keep the cursor in view.
    let text = screen(&mut n, 34, 12);
    assert!(text.contains("api-ios-bu"), "{text}");
}

#[test]
fn a_refresh_keeps_the_cursor_on_its_row() {
    let mut n = nav();
    on_agent(&mut n, DOCS, DOCS_AGENT);
    n.set_data(data());
    assert_eq!(n.cursor(), Some(&LineKey::Agent(id(DOCS), id(DOCS_AGENT))));
}

#[test]
fn sessions_with_no_project_still_show_under_their_host() {
    // What a multiplexer reports before anything links its sessions to projects:
    // a host, a session and its pane.
    use tde_core::{Detail, EntityKind, HostId, Item, Profile};
    let h = HostId::new("host-a");
    let host = Item::new(
        ItemId::new("host:host-a"),
        "host-a",
        h.clone(),
        Profile::Personal,
        Detail::Host {
            local: true,
            profiles: [Profile::Personal].into(),
            os: None,
            distro: None,
        },
    );
    let session = Item::new(
        ItemId::on_host(EntityKind::Session, &h, "tmux/probe"),
        "probe",
        h.clone(),
        Profile::Personal,
        Detail::Session {
            mux: "tmux".into(),
            attached: true,
            key: None,
            server_started: None,
        },
    );
    let pane = Item::new(
        ItemId::on_host(EntityKind::Pane, &h, "tmux/%0"),
        "%0",
        h,
        Profile::Personal,
        Detail::pane(None, Some("zsh")),
    )
    .child_of(&session.id);
    let graph = Graph::build(vec![host, session, pane]).expect("graph");
    let mut n = Nav::new(Lenses::default(), "host-project", 0);
    n.set_data(NavData {
        graph,
        ..NavData::default()
    });
    assert_eq!(n.model().groups.len(), 1, "{:?}", n.model());
    assert_eq!(n.model().groups[0].label, "HOST-A");
    assert_eq!(n.model().groups[0].blocks[0].name, "probe");
    n.set_lens("repo").expect("lens");
    assert_eq!(n.model().groups[0].label, "NO PROJECT");
}

#[test]
fn c_c_closes_from_a_line_being_typed_and_from_an_overlay() {
    let mut n = nav();
    n.key(Key::Char('/'));
    n.key(Key::Char('a'));
    assert_eq!(n.key(Key::Ctrl('c')), NavOutcome::Quit);
    let mut n = nav();
    on_agent(&mut n, WEB, WEB_AGENT);
    n.key(Key::Char('r'));
    n.key(Key::Char('x'));
    assert_eq!(n.key(Key::Ctrl('c')), NavOutcome::Quit, "and sends nothing");
    let mut n = nav();
    n.key(Key::Char('L'));
    assert_eq!(n.key(Key::Ctrl('c')), NavOutcome::Quit);
}

#[test]
fn choices_are_read_off_the_pane_and_only_those_show() {
    let c = parse_choices(&prompt_screen());
    let got: Vec<(char, String, bool)> = c.iter().map(|c| (c.key, c.short(), c.persists)).collect();
    assert_eq!(
        got,
        [
            ('1', "Yes".to_owned(), false),
            ('2', "Always (2×)".to_owned(), true),
            ('3', "No".to_owned(), false)
        ]
    );
    // Several on one line, as some agents draw them.
    let one = [
        "Allow this command?",
        "  1 yes   2 yes, and do not ask again   3 no",
    ]
    .map(str::to_owned);
    assert_eq!(parse_choices(&one).len(), 3);
    assert!(parse_choices(&one)[1].persists);
    // A two-choice prompt shows two, not a made-up third.
    let two = ["❯ 1. Yes", "  2. No"].map(str::to_owned);
    let mut n = nav();
    n.set_choices(&id(REFACTOR_AGENT), parse_choices(&two));
    let text = screen(&mut n, 50, 40);
    assert!(
        text.contains("1 Yes  2 No") && !text.contains("3 No"),
        "{text}"
    );
    assert_eq!(n.key(Key::Char('3')), NavOutcome::Continue);
    // Numbers in prose are not choices.
    let prose = ["Ran 14 tests in 2 files", "1 failed"].map(str::to_owned);
    assert!(parse_choices(&prose).is_empty());
    // None read: the card says to answer in the pane, and digits do nothing.
    let mut n = nav();
    n.set_choices(&id(REFACTOR_AGENT), Vec::new());
    on_agent(&mut n, REFACTOR, REFACTOR_AGENT);
    assert!(screen(&mut n, 34, 40).contains("in the pane"));
    assert_eq!(n.key(Key::Char('1')), NavOutcome::Continue);
}

#[test]
fn a_paste_goes_into_the_open_line_only_and_never_becomes_keys() {
    // The review's repro: `r`, then a paste of "looks fine\r1". On a question: a
    // permission card takes no reply at all.
    let mut n = nav();
    on_agent(&mut n, WEB, WEB_AGENT);
    n.key(Key::Char('r'));
    n.paste("looks fine\r1");
    match n.input() {
        Some(Input::Reply { text, .. }) => assert_eq!(text, "looks fine 1"),
        other => panic!("{other:?}"),
    }
    // Still open: nothing was sent, and no card was answered.
    assert!(n.armed().is_none());
    match n.key(Key::Enter) {
        NavOutcome::Run(NavRequest::Send { text, enter, .. }) => {
            assert_eq!(text, "looks fine 1");
            assert!(enter);
        }
        other => panic!("{other:?}"),
    }
    // A digit right after a send is not an answer.
    assert_eq!(n.key(Key::Char('1')), NavOutcome::Continue);
    // With no line open, a paste is dropped whole.
    let mut n = nav();
    on_agent(&mut n, REFACTOR, REFACTOR_AGENT);
    n.paste("1");
    n.paste("\r2\n2");
    assert!(n.input().is_none() && n.armed().is_none());
    assert!(n.status().is_some_and(|s| s.contains("paste ignored")));
    // Control characters are taken out.
    n.key(Key::Char('/'));
    n.paste("cl\u{1b}[2~ip");
    assert_eq!(n.filter(), "cl[2~ip");
}

#[test]
fn the_footer_counts_what_the_needs_you_header_counts() {
    let mut n = nav();
    n.set_lens("status").expect("lens");
    let needs = n
        .model()
        .groups
        .iter()
        .find(|g| g.key == SectionKey::Status(Attention::NeedsYou))
        .expect("needs you");
    // Blocked and error agents need you: the status lens gives each its header, and
    // the footer counts them; silent and done-unseen have headers of their own.
    let counted: usize = n
        .model()
        .groups
        .iter()
        .filter(|g| matches!(g.key, SectionKey::Status(a) if a.needs_you()))
        .map(Group::count)
        .sum();
    // The sample has no agent in error: the needs-you header is the whole count.
    assert_eq!(needs.count(), counted);
    assert_eq!(counted, n.model().need_you);
    let text = screen(&mut n, 36, 60);
    assert!(text.contains("? 2"), "{text}");
    // Cached rows sit under CACHED, with their host's state said.
    assert!(text.contains("CACHED"), "{text}");
    // Both hosts' marks, and no `cached` word beside them (names keep their room).
    let rows: Vec<&str> = text.lines().collect();
    let down = rows
        .iter()
        .find(|l| l.contains("api-ios-build"))
        .expect("down row");
    let loading = rows
        .iter()
        .find(|l| l.contains("api-gateway"))
        .expect("loading row");
    assert!(
        down.contains("2h · ✗ host-d") && !down.contains("cached"),
        "{down}"
    );
    assert!(
        loading.contains("4m · ⋯ host-c") && !loading.contains("cached"),
        "{loading}"
    );
    // The same with the nerd glyphs: the down mark is the error glyph.
    let mut nerd = Buffer::empty(Rect::new(0, 0, 34, 60));
    render_nav(
        &mut n,
        &Look::new(Theme::default(), IconSet::Nerd),
        Rect::new(0, 0, 34, 60),
        &mut nerd,
    );
    let nerd_text: String = (0..60_u16)
        .map(|y| {
            (0..34_u16)
                .map(|x| nerd[(x, y)].symbol().to_owned())
                .collect::<String>()
                + "\n"
        })
        .collect();
    let glyph = IconSet::Nerd.state(State::Error);
    assert!(
        nerd_text.contains(&format!("{glyph} host-d")),
        "{nerd_text}"
    );
    // A session with no agent is idle, not "no status".
    assert!(
        text.contains("IDLE") && !text.contains("NO STATUS"),
        "{text}"
    );
}

#[test]
fn the_footer_fits_34_columns() {
    // 34 columns is 30 inside the frame.
    let mut n = nav();
    n.key(Key::Char('/'));
    let f = mode_line(&n, 30).text(30);
    assert_eq!(f.trim_end(), " INS  ? 2 need you  esc cancel");
    let mut n = nav();
    on_agent(&mut n, WEB, WEB_AGENT);
    n.key(Key::Char('r'));
    let f = mode_line(&n, 30).text(30);
    assert!(
        f.starts_with(" INS  ? 2 need you") && f.contains("esc"),
        "{f}"
    );
    assert!(f.width() <= 30, "{f}");
    // Narrower: the hints go to keys before the count goes short.
    let f = mode_line(&n, 26).text(26);
    assert!(f.contains("? 2 need you") && f.contains("esc ⏎"), "{f}");
}

/// Premise changed (was `condensed_takes_the_worst_agents_state_and_age_and_says_
/// silent`): a silent agent no longer leads its session's row, nor does a working
/// one. cli runs pi (silent 25m) and claude (working 1m): the row counts its panes
/// and carries the session's own age.
#[test]
fn condensed_row_with_only_silent_and_working_agents_counts_instead() {
    let mut n = nav().with_dense(true);
    let text = screen(&mut n, 34, 30);
    let row = text.lines().find(|l| l.contains("cli")).expect("row");
    assert!(row.contains("2 panes") && row.contains("1m"), "{row}");
    assert!(!row.contains("silent") && !row.contains("25m"), "{row}");
}

#[test]
fn a_long_list_says_how_much_is_below() {
    let mut n = nav().with_phone(true);
    let text = screen(&mut n, 50, 30);
    // N is the rows below the last one shown, counted from the layout.
    let lines = layout(&n, IconSet::Unicode, 46);
    let body = 30 - 2 - 1 - 1 - 1; // frame, lens line, mode line, the cue row
    // A root group's header is not a row the count counts.
    let mut below: Vec<&LineKey> = lines[body..]
        .iter()
        .filter_map(|l| l.key.as_ref())
        .filter(|k| !matches!(k, LineKey::Group(_)))
        .collect();
    below.dedup();
    assert!(text.contains(&format!("↓ {} more", below.len())), "{text}");
    n.key(Key::Char('G'));
    let text = screen(&mut n, 50, 30);
    assert!(text.contains("api-ios-build"), "{text}");
}

#[test]
fn focus_on_the_nav_itself_unfolds_the_card() {
    let mut n = nav();
    n.set_focus(Some(id(REFACTOR_PANE)));
    assert!(screen(&mut n, 34, 40).contains("answering in the pane"));
    // The multiplexer says focus is on the nav's own pane: the card opens again.
    n.set_focus(Some(id("pane:host-b:nav")));
    let text = screen(&mut n, 34, 40);
    assert!(
        !text.contains("answering in the pane") && text.contains("1 Yes"),
        "{text}"
    );
}

#[test]
fn any_choice_but_a_plain_yes_or_no_takes_two_presses_and_labels_stay_distinct() {
    // Invented shapes: an edit prompt with a session-wide option, and a project one.
    let edit = [
        "Do you want to make this edit to notes.txt?",
        "❯ 1. Yes",
        "  2. Yes, allow all edits during this session (shift+tab)",
        "  3. No, and tell the agent what to do differently (esc)",
    ]
    .map(str::to_owned);
    let c = parse_choices(&edit);
    let got: Vec<(String, bool)> = c.iter().map(|c| (c.short(), c.persists)).collect();
    assert_eq!(
        got,
        [
            ("Yes".to_owned(), false),
            ("Session (2×)".to_owned(), true),
            ("No".to_owned(), false)
        ]
    );
    let project = [
        "❯ 1. Yes",
        "  2. Yes, and allow it for this project",
        "  3. Yes, proceed with changes",
        "  4. No",
    ]
    .map(str::to_owned);
    let c = parse_choices(&project);
    assert!(!c[0].persists && c[1].persists && c[2].persists && !c[3].persists);
    // Never two the same.
    let shorts: Vec<String> = c.iter().map(Choice::short).collect();
    for (i, a) in shorts.iter().enumerate() {
        assert!(!shorts[i + 1..].contains(a), "{shorts:?}");
    }
    // One press of a session-wide answer only arms it.
    let mut n = nav();
    n.set_choices(&id(REFACTOR_AGENT), parse_choices(&edit));
    on_agent(&mut n, REFACTOR, REFACTOR_AGENT);
    assert_eq!(n.key(Key::Char('2')), NavOutcome::Continue);
    assert!(screen(&mut n, 50, 40).contains("2 Session · press again"));
    gap();
    assert!(matches!(
        n.key(Key::Char('2')),
        NavOutcome::Run(NavRequest::Send { .. })
    ));
}

#[test]
fn choices_read_for_another_message_are_not_this_cards() {
    let mut n = nav();
    on_agent(&mut n, REFACTOR, REFACTOR_AGENT);
    // A new approval arrives before the pane is read again.
    let mut d = data();
    let mut items: Vec<_> = d.graph.items().cloned().collect();
    for i in &mut items {
        if i.id == id(REFACTOR_AGENT)
            && let tde_core::Detail::Agent { message, .. } = &mut i.detail
        {
            *message = Some("approval: Bash: git push --force".into());
        }
    }
    d.graph = Graph::build(items).expect("graph");
    n.set_data(d);
    assert_eq!(n.key(Key::Char('1')), NavOutcome::Continue, "no digit acts");
    let text = screen(&mut n, 50, 40);
    assert!(text.contains("Allow Bash: git push --force"), "{text}");
    assert!(
        text.contains("in the pane") && !text.contains("1 Yes"),
        "{text}"
    );
    // Read again for the new message: its choices show.
    n.set_choices(&id(REFACTOR_AGENT), parse_choices(&prompt_screen()));
    assert!(screen(&mut n, 50, 40).contains("1 Yes"));
}

#[test]
fn the_phone_reserves_no_hint_rows_and_its_headers_take_the_rolled_up_agents_age() {
    let mut n = nav().with_phone(true);
    let lines = layout(&n, IconSet::Unicode, 46);
    let hints = lines
        .iter()
        .filter(|l| l.left.iter().any(|s| s.text.contains("⏎ jump")))
        .count();
    // The two blocked cards carry their own; no other row has a hint line (the
    // cursor is on a block head, so the silent agent is its row alone).
    assert_eq!(hints, 2, "{lines:#?}");
    // No two blank rows in a row.
    let blank = |l: &NavLine| l.left.iter().all(|s| s.text.trim().is_empty()) && l.right.is_empty();
    assert!(
        !lines.windows(2).any(|w| blank(&w[0]) && blank(&w[1])),
        "{lines:#?}"
    );
    let text = screen(&mut n, 50, 60);
    // Premise changed (tde-rollup-needs-input-only): a silent agent does not lead
    // its session's head; the head carries the session's own age.
    let cli_block = text.lines().find(|l| l.contains("cli")).expect("cli");
    assert!(
        cli_block.contains("1m") && !cli_block.contains("25m"),
        "silent pi does not lead: {cli_block}"
    );
    // On an agent row, its hints show.
    on_agent(&mut n, "session:host-a:tmux/cli", FAKE_SILENT_AGENT);
    assert!(screen(&mut n, 50, 60).contains("⏎ jump · r reply"));
}

#[test]
fn a_question_card_says_jump_and_reply() {
    let mut n = nav();
    let text = screen(&mut n, 50, 40);
    assert!(text.contains("Which ADR number for this?"), "{text}");
    assert!(text.contains("r reply · ⏎ jump"), "{text}");
}

#[test]
fn r_on_a_permission_card_opens_nothing() {
    // A line and Enter into a numbered menu picks an answer (review M1).
    let mut n = nav();
    on_agent(&mut n, REFACTOR, REFACTOR_AGENT);
    assert_eq!(n.key(Key::Char('r')), NavOutcome::Continue);
    assert!(n.input().is_none());
    assert_eq!(n.status(), Some("answer with a digit, or in the pane"));
    assert!(!screen(&mut n, 50, 40).contains("Allow Bash: rm -rf dist/  r reply"));
    // A bare message, no `approval:`, whose screen is a numbered menu: the same.
    let mut d = data();
    let mut items: Vec<_> = d.graph.items().cloned().collect();
    for i in &mut items {
        if i.id == id(WEB_AGENT)
            && let tde_core::Detail::Agent { message, .. } = &mut i.detail
        {
            *message = Some("Claude needs your permission".into());
        }
    }
    d.graph = Graph::build(items).expect("graph");
    n.set_data(d);
    n.set_choices(&id(WEB_AGENT), parse_choices(&prompt_screen()));
    on_agent(&mut n, WEB, WEB_AGENT);
    assert_eq!(n.key(Key::Char('r')), NavOutcome::Continue);
    assert!(n.input().is_none());
    // And a question not read yet: when in doubt, no free text.
    let mut fresh = Nav::new(Lenses::default(), "host-project", FAKE_NOW);
    fresh.set_data(data());
    on_agent(&mut fresh, WEB, WEB_AGENT);
    fresh.key(Key::Char('r'));
    assert!(fresh.input().is_none());
    assert!(
        fresh
            .status()
            .is_some_and(|s| s.starts_with("still reading"))
    );
}

#[test]
fn a_screen_that_did_not_read_takes_neither_a_reply_nor_a_digit() {
    // web's screen read failed or timed out: whether it is a menu is unknown.
    let mut n = Nav::new(Lenses::default(), "host-project", FAKE_NOW);
    n.set_data(data());
    n.set_unread(&id(WEB_AGENT));
    on_agent(&mut n, WEB, WEB_AGENT);
    assert!(screen(&mut n, 50, 40).contains("answer in the pane"));
    assert_eq!(n.key(Key::Char('r')), NavOutcome::Continue);
    assert!(n.input().is_none(), "no reply");
    assert_eq!(
        n.status(),
        Some("its screen did not read: answer in the pane")
    );
    assert_eq!(n.key(Key::Char('1')), NavOutcome::Continue, "no digit");
    // A good read later clears it.
    n.set_choices(&id(WEB_AGENT), Vec::new());
    n.key(Key::Char('r'));
    assert!(n.input().is_some());
}

#[test]
fn a_menu_that_shows_up_while_the_reply_is_typed_takes_no_reply() {
    let mut n = nav();
    on_agent(&mut n, WEB, WEB_AGENT);
    n.key(Key::Char('r'));
    for c in "looks fine".chars() {
        n.key(Key::Char(c));
    }
    // web's screen is read again meanwhile, and now shows a numbered menu.
    n.set_choices(&id(WEB_AGENT), parse_choices(&prompt_screen()));
    assert_eq!(n.key(Key::Enter), NavOutcome::Continue, "nothing sent");
    assert_eq!(
        n.status(),
        Some("nothing sent · answer with a digit, or in the pane")
    );
    match n.input() {
        Some(Input::Reply { text, .. }) => assert_eq!(text, "looks fine"),
        other => panic!("the line stays: {other:?}"),
    }
}

#[test]
fn a_permission_command_is_never_cut_silently() {
    let cmd = "Allow Bash: ./scripts/deploy.sh --env staging --tag v2.4.1 --migrate --no-cache";
    let rows = question_rows(cmd, 30, true);
    assert!(rows.len() > 2, "{rows:?}");
    assert!(
        rows.iter().all(|r| r.width() <= 30 && !r.contains('…')),
        "{rows:?}"
    );
    assert_eq!(rows.join(" "), cmd, "every word, in order");
    // A word longer than a row is broken, not cut.
    let rows = question_rows(
        "Allow Bash: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        16,
        true,
    );
    assert_eq!(
        rows.concat().replace(' ', ""),
        "AllowBash:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    );
    // Past six rows it says where to read the rest.
    let long = "word ".repeat(80);
    let rows = question_rows(&long, 20, true);
    assert_eq!(rows.len(), 6);
    assert_eq!(rows[5], "… ⏎ jump to read");
}

#[test]
fn the_phone_footer_offers_r_reply_only_where_r_replies() {
    let mut n = nav().with_phone(true);
    on_agent(&mut n, REFACTOR, REFACTOR_AGENT);
    let foot = crate::nav_view::mode_line(&n, 80).text(80);
    assert!(!foot.contains("r reply"), "a permission card: {foot}");
    on_agent(&mut n, WEB, WEB_AGENT);
    let foot = crate::nav_view::mode_line(&n, 80).text(80);
    assert!(foot.contains("r reply"), "a question: {foot}");
}

const SILENT_BLOCK: &str = "session:host-a:tmux/cli";

fn press(n: &mut Nav, keys: &str) {
    for c in keys.chars() {
        let _ = n.key(Key::Char(c));
    }
}

/// The agent the cursor is on.
fn at(n: &Nav) -> String {
    n.cursor_agent().map(|a| a.to_string()).unwrap_or_default()
}

#[test]
fn bracket_a_steps_through_blocked_then_done_unseen_across_hosts_and_skips_silent() {
    let mut n = nav();
    let mut seen = Vec::new();
    for _ in 0..3 {
        press(&mut n, "]a");
        seen.push(at(&n));
    }
    assert_eq!(
        seen,
        [WEB_AGENT, REFACTOR_AGENT, DOCS_AGENT],
        "blocked on host-a, blocked on host-b, then done and not seen; never silent"
    );
    // And round again: the walk wraps.
    press(&mut n, "]a");
    assert_eq!(at(&n), WEB_AGENT);
    // `[a` goes back, wrapping over the first.
    press(&mut n, "[a");
    assert_eq!(at(&n), DOCS_AGENT);
    press(&mut n, "[a");
    assert_eq!(at(&n), REFACTOR_AGENT);
    assert!(
        !n.attention_list()
            .iter()
            .any(|(a, _)| a.to_string() == FAKE_SILENT_AGENT),
        "a silent agent is on no walk"
    );
}

#[test]
fn the_cycle_unfolds_the_block_so_its_card_shows_and_says_where_it_is() {
    let mut n = nav();
    n.folds.insert(id(WEB), false);
    press(&mut n, "]a");
    assert_eq!(n.cursor(), Some(&LineKey::Agent(id(WEB), id(WEB_AGENT))));
    assert!(n.open(n.block(&id(WEB)).expect("web")), "unfolded");
    assert_eq!(n.status(), Some("1 of 2 need you · web"));
    let s = screen(&mut n, 60, 40);
    assert!(s.contains("Which ADR number for"), "the card shows\n{s}");
}

#[test]
fn a_key_after_a_bracket_that_is_not_a_chord_is_its_own() {
    let mut n = nav();
    n.cursor = None;
    n.settle();
    press(&mut n, "]");
    assert_eq!(n.status(), None, "the bracket waits for the next key");
    // `j` after `]` moves down as it always does.
    let before = n.cursor().cloned();
    press(&mut n, "j");
    assert_ne!(n.cursor().cloned(), before);
    // A lone `]` then Esc leaves nothing held: the next `a` is not a chord.
    press(&mut n, "]");
    let _ = n.key(Key::Esc);
    let at_ = n.cursor().cloned();
    press(&mut n, "a");
    assert_eq!(n.cursor().cloned(), at_);
}

#[test]
fn an_answer_moves_the_cycle_to_the_next_item_and_the_order_holds() {
    let mut n = nav();
    press(&mut n, "]a");
    assert_eq!(at(&n), WEB_AGENT);
    // web asks a question: answer it with a reply.
    press(&mut n, "r");
    press(&mut n, "ADR 12");
    let out = n.key(Key::Enter);
    let NavOutcome::Run(req @ NavRequest::Send { .. }) = out else {
        panic!("{out:?}");
    };
    n.sent(&id(WEB_AGENT));
    n.finish(&req, Ok(()));
    assert_eq!(at(&n), REFACTOR_AGENT, "on to the next one that needs you");
    let said = n.status().expect("status").to_owned();
    assert!(said.starts_with("sent to"), "{said}");
    assert!(said.contains("of 1 need you · api-refactor"), "{said}");
    // The answered agent is not waiting until it asks something else, so `[a` from
    // the first remaining one wraps to the last, never back to web.
    press(&mut n, "[a");
    assert_eq!(at(&n), DOCS_AGENT);
}

#[test]
fn an_answer_off_the_cycle_does_not_move_the_cursor() {
    let mut n = nav();
    on_agent(&mut n, REFACTOR, REFACTOR_AGENT);
    gap();
    let _ = n.key(Key::Char('1'));
    n.sent(&id(REFACTOR_AGENT));
    let req = NavRequest::Send {
        target: Target {
            id: id(REFACTOR_PANE),
            name: "x".into(),
            path: None,
        },
        text: "1".into(),
        what: "x".into(),
        enter: false,
        guard: Some(Guard {
            agent: id(REFACTOR_AGENT),
            message: None,
            since: None,
        }),
    };
    n.finish(&req, Ok(()));
    assert_eq!(at(&n), REFACTOR_AGENT, "no cycle walk was going");
}

#[test]
fn nothing_needing_you_says_so() {
    let mut n = nav();
    let mut d = data();
    let calm: Vec<_> = Fake::nav()
        .snapshot()
        .expect("snapshot")
        .into_iter()
        .map(|mut i| {
            if i.kind() == EntityKind::Agent {
                i.state = Some(State::Idle);
            }
            i
        })
        .collect();
    d.graph = Graph::build(calm).expect("valid").view(ProfileFilter::ALL);
    n.set_data(d);
    press(&mut n, "]a");
    assert_eq!(n.status(), Some("nothing needs you"));
}

/// A nav on the sample where every agent of the `cli` block is blocked: two agents
/// that need you in one block, next to each other in the walk.
fn two_waiting_in_cli(dense: bool) -> Nav {
    let cli: Vec<ItemId> = nav()
        .block(&id(SILENT_BLOCK))
        .expect("cli")
        .agents
        .iter()
        .map(|a| a.id.clone())
        .collect();
    assert!(cli.len() >= 2, "cli has two agents: {cli:?}");
    let items: Vec<_> = Fake::nav()
        .snapshot()
        .expect("snapshot")
        .into_iter()
        .map(|mut i| {
            if cli.contains(&i.id) {
                i.state = Some(State::Blocked);
            }
            i
        })
        .collect();
    let mut d = data();
    d.graph = Graph::build(items)
        .expect("valid")
        .view(ProfileFilter::only(tde_core::Profile::Personal));
    let mut n = nav();
    n.set_data(d);
    n.dense = dense;
    n.settle();
    n
}

#[test]
fn condensed_steps_through_two_waiting_agents_of_one_block_as_full_does() {
    // One round of `]a`, as (agent, what the status line says).
    let round = |dense: bool| {
        let mut n = two_waiting_in_cli(dense);
        let stops = n.attention_list().len();
        (0..stops)
            .map(|_| {
                press(&mut n, "]a");
                (at(&n), n.status().unwrap_or_default().to_owned())
            })
            .collect::<Vec<_>>()
    };
    let full = round(false);
    let dense = round(true);
    let agents: Vec<&String> = full.iter().map(|(a, _)| a).collect();
    let mut once = agents.clone();
    once.sort();
    once.dedup();
    assert_eq!(once.len(), agents.len(), "each stop once: {full:?}");
    assert_eq!(dense, full, "condensed steps as full does");
    // Both of cli's agents are stops, and the walk says where it is each time.
    let in_cli = |s: &(String, String)| s.1.ends_with("· cli");
    assert!(dense.iter().filter(|s| in_cli(s)).count() >= 2, "{dense:?}");
}

#[test]
fn condensed_answers_the_agent_the_walk_landed_on_not_the_blocks_lead() {
    let mut n = two_waiting_in_cli(true);
    let lead = n
        .block(&id(SILENT_BLOCK))
        .and_then(|b| b.lead())
        .map(|a| a.id.clone())
        .expect("lead");
    press(&mut n, "]a]a");
    let (_, agent) = n.agent_at_cursor().expect("an agent on the row");
    assert_ne!(agent.id, lead, "the second of cli's agents, not the lead");
    assert_eq!(n.status(), Some("2 of 4 need you · cli"));
    // Off the block, its row stands for its lead again.
    press(&mut n, "]a");
    assert_ne!(n.cursor(), Some(&LineKey::Block(id(SILENT_BLOCK))));
}

/// Premise changed (was `condensed_row_of_a_silent_agent_says_it_in_a_word`): the
/// silent agent is not rolled up, so the row does not say `silent`; the agent's own
/// row (the cursor lands on the block, and `]a` walks its agents) still does.
#[test]
fn condensed_row_of_a_silent_agent_does_not_roll_it_up() {
    let mut n = nav();
    n.dense = true;
    n.settle();
    // The `]a` walk never stops on a silent agent, so a filter takes the cursor there.
    press(&mut n, "/cli");
    let _ = n.key(Key::Enter);
    assert_eq!(n.cursor(), Some(&LineKey::Block(id(SILENT_BLOCK))));
    let s = screen(&mut n, 34, 30);
    assert!(!s.contains("silent") && s.contains("2 panes"), "{s}");
}

#[test]
fn the_cycle_keys_can_be_rebound_and_a_bound_bracket_is_not_held() {
    let mut keys = KeysConfig::default();
    keys.nav
        .insert("A".to_owned(), "nav:attention-next".to_owned());
    keys.nav.insert("]".to_owned(), "nav:bottom".to_owned());
    let mut n = Nav::new(Lenses::default(), "host-project", FAKE_NOW)
        .with_keys(NavKeys::from_config(&keys).expect("keys"));
    n.set_data(data());
    press(&mut n, "A");
    assert_eq!(at(&n), WEB_AGENT);
    // `]` is bound alone now, so it acts at once and `]a` is gone.
    let before = at(&n);
    press(&mut n, "]a");
    assert_ne!(at(&n), before, "] went to the bottom");
    assert_eq!(
        NavKeys::default().keys_for(NavAction::AttentionNext),
        ["] a"]
    );
    assert_eq!(
        NavKeys::default().hint(NavAction::AttentionPrev).as_deref(),
        Some("[a")
    );
}

#[test]
fn the_footer_count_is_the_length_of_the_cycle_even_under_a_filter() {
    let mut n = nav();
    let all = n.need_you();
    let mut walked = HashSet::new();
    for _ in 0..all {
        press(&mut n, "]a");
        walked.insert(at(&n));
    }
    assert_eq!(walked.len(), all, "every stop once");
    assert_eq!(n.model().need_you, all);
    // A filter hides blocks but not what needs you: the count holds, and landing on a
    // hidden one clears the filter.
    press(&mut n, "/");
    press(&mut n, "infra");
    let _ = n.key(Key::Enter);
    assert_eq!(n.need_you(), all);
    n.cycle.reset();
    press(&mut n, "]a");
    assert_eq!(n.filter(), "");
    assert_eq!(at(&n), WEB_AGENT);
}

#[test]
fn an_answered_agent_leaves_the_footer_count_at_once() {
    let mut n = nav();
    let all = n.need_you();
    press(&mut n, "]a");
    n.sent(&id(WEB_AGENT));
    assert_eq!(n.need_you(), all - 1);
    let text = screen(&mut n, 60, 40);
    assert!(text.contains(&format!("? {} need you", all - 1)), "{text}");
}

#[test]
fn an_approval_that_asks_the_same_thing_again_is_a_stop_again() {
    let mut n = nav();
    press(&mut n, "]a");
    assert_eq!(at(&n), WEB_AGENT);
    n.sent(&id(WEB_AGENT));
    // Answered and still blocked in the next snapshot: skipped.
    n.set_data(data());
    assert!(
        !n.attention_list().iter().any(|(a, _)| *a == id(WEB_AGENT)),
        "still the same ask"
    );
    // The agent worked on, and a snapshot saw it.
    let working = |state: State| {
        let mut d = data();
        let items: Vec<_> = Fake::nav()
            .snapshot()
            .expect("snapshot")
            .into_iter()
            .map(|mut i| {
                if i.id == id(WEB_AGENT) {
                    i.state = Some(state);
                }
                i
            })
            .collect();
        d.graph = Graph::build(items)
            .expect("valid")
            .view(ProfileFilter::only(tde_core::Profile::Personal));
        d
    };
    n.set_data(working(State::Working));
    // Then it asks the very same question: it is a stop again.
    n.set_data(data());
    assert!(
        n.attention_list().iter().any(|(a, _)| *a == id(WEB_AGENT)),
        "same message, new ask"
    );
    n.cycle.reset();
    press(&mut n, "]a");
    assert_eq!(at(&n), WEB_AGENT);
}

#[test]
fn an_agent_in_error_counts_in_the_footer_the_header_and_the_cycle() {
    let mut n = nav();
    let base = n.need_you();
    let walk = n.attention_list().len();
    let mut flipped = false;
    let items: Vec<_> = Fake::nav()
        .snapshot()
        .expect("snapshot")
        .into_iter()
        .map(|mut i| {
            let agent = matches!(i.detail, tde_core::Detail::Agent { .. });
            // The working agent beside cli's silent one, on a host that answers.
            if agent && i.id.as_str() == "agent:host-a:%11" {
                i.state = Some(State::Error);
                flipped = true;
            }
            i
        })
        .collect();
    assert!(flipped, "the sample has a working agent to fail");
    let mut d = data();
    d.graph = Graph::build(items)
        .expect("valid")
        .view(ProfileFilter::only(tde_core::Profile::Personal));
    n.set_data(d);
    assert_eq!(n.need_you(), base + 1);
    assert_eq!(n.model().need_you, base + 1, "the header counts it too");
    assert_eq!(
        n.attention_list().len(),
        walk + 1,
        "and the cycle visits it"
    );
    let text = screen(&mut n, 60, 40);
    assert!(text.contains(&format!("? {} need you", base + 1)), "{text}");
}

#[test]
fn a_repeated_approval_with_no_working_between_is_a_stop_again() {
    // Claude never leaves Blocked within a turn: the answer's tools are heartbeats and
    // the next approval has the same message. Only the block's `since` tells it apart.
    let mut n = nav();
    let all = n.need_you();
    press(&mut n, "]a");
    assert_eq!(at(&n), WEB_AGENT);
    n.sent(&id(WEB_AGENT));
    n.set_data(data());
    assert_eq!(n.need_you(), all - 1, "the same ask is still answered");
    let again = |dt: i64| {
        let mut d = data();
        let items: Vec<_> = Fake::nav()
            .snapshot()
            .expect("snapshot")
            .into_iter()
            .map(|mut i| {
                if i.id == id(WEB_AGENT) {
                    i.changed_at = i.changed_at.map(|t| t + dt);
                }
                i
            })
            .collect();
        d.graph = Graph::build(items)
            .expect("valid")
            .view(ProfileFilter::only(tde_core::Profile::Personal));
        d
    };
    n.set_data(again(120));
    assert_eq!(
        n.need_you(),
        all,
        "a new block of the same text counts again"
    );
    n.cycle.reset();
    press(&mut n, "]a");
    assert_eq!(at(&n), WEB_AGENT);
}

/// A pane that runs no agent shows nothing under its row; the float mirrors it,
/// and its header's last lines come from that mirror. A session's head mirrors its
/// active pane.
#[test]
fn a_plain_pane_gives_the_float_its_own_screen() {
    let mut n = nav();
    let infra = id("session:host-a:tmux/infra");
    let pane = id("pane:host-a:%4");
    n.folds.insert(infra.clone(), true);
    n.cursor = Some(LineKey::Pane(infra.clone(), pane.clone()));
    let spot = n.peek_spot().expect("spot");
    assert_eq!(spot.pane, pane);
    assert_eq!(spot.head.kind, EntityKind::Pane);
    assert_eq!(spot.head.answer, crate::peek::Answer::Screen);
    assert!(!screen(&mut n, 40, 60).contains("│ ⋯"));
    n.cursor = Some(LineKey::Block(infra.clone()));
    assert_eq!(n.peek_spot().expect("session").pane, infra);
}

#[test]
fn a_silent_agent_has_a_one_line_card_of_what_to_act_on() {
    let mut n = nav();
    assert!(
        !screen(&mut n, 50, 50).contains("no output"),
        "off the cursor, the row alone"
    );
    on_agent(&mut n, "session:host-a:tmux/cli", FAKE_SILENT_AGENT);
    for w in [34_u16, 50, 80] {
        let text = screen(&mut n, w, 50);
        assert!(text.contains("no output · ⏎"), "{w}:\n{text}");
    }
    // Nothing to answer: no choices, and the age is the silent agent's own.
    let text = screen(&mut n, 50, 50);
    let row = text.lines().find(|l| l.contains("silent")).expect("row");
    assert!(row.contains("25m"), "{row}");
}

/// Story tde-nav-live-noise, finding 4: a silent agent is one row. The line under
/// it is its action and repeats none of the row (no glyph, program or age), so it
/// never reads as a second agent in the session.
#[test]
fn a_silent_agent_is_one_row_and_its_card_repeats_none_of_it() {
    let mut n = nav();
    on_agent(&mut n, "session:host-a:tmux/cli", FAKE_SILENT_AGENT);
    let text = screen(&mut n, 50, 50);
    let lines: Vec<&str> = text.lines().collect();
    let at = lines
        .iter()
        .position(|l| l.contains("pi") && l.contains("silent"))
        .expect("the silent row");
    let card = lines[at + 1];
    assert!(card.contains("no output · ⏎ jump"), "{card}");
    for repeated in ["pi", "25m", "⌛", "⏳", "silent"] {
        assert!(!card.contains(repeated), "`{repeated}` again in `{card}`");
    }
    let rows = lines
        .iter()
        .filter(|l| l.contains(" pi ") || l.trim_end().ends_with(" pi"))
        .count();
    assert_eq!(rows, 1, "one row for the pi agent:\n{text}");
}

/// Story tde-command-line: the nav's `:` is the one verb table's, with `Tab` and the
/// history; a verb of another surface says which verbs the nav takes.
#[test]
fn the_nav_line_completes_lenses_and_refuses_other_verbs() {
    let mut n = nav().with_cmd_history(crate::cmdline::History::in_memory(&[":lens review"]));
    n.key(Key::Char(':'));
    for k in "le".chars() {
        n.key(Key::Char(k));
    }
    n.key(Key::Tab);
    assert_eq!(
        n.cmd_line().map(crate::cmdline::LineEdit::text),
        Some("lens ")
    );
    for k in "stat".chars() {
        n.key(Key::Char(k));
    }
    n.key(Key::Tab);
    n.key(Key::Enter);
    assert_eq!(n.lens().name, "status-agent");
    n.key(Key::Char(':'));
    n.key(Key::Up);
    assert!(
        n.cmd_line()
            .is_some_and(|l| l.text().contains("lens status")),
        "the line just run comes back first"
    );
    n.key(Key::Esc);
    n.key(Key::Char(':'));
    for k in "send hi".chars() {
        n.key(Key::Char(k));
    }
    n.key(Key::Enter);
    assert!(
        n.status().is_some_and(
            |s| s.starts_with(":send is not a nav command (:lens, :keys, :prune, :run, :q)")
        ),
        "{:?}",
        n.status()
    );
    n.key(Key::Char(':'));
    n.key(Key::Char('q'));
    assert_eq!(n.key(Key::Enter), NavOutcome::Quit);
}

/// The float open on the desktop: the footer says how to close it and go, and
/// keeps saying it while the cursor walks what needs you.
#[test]
fn with_the_float_open_the_footer_says_close_and_go() {
    let mut n = nav();
    n.set_peek_open(true);
    let f = mode_line(&n, 38).text(38);
    assert!(f.ends_with("p/esc close  o go"), "{f}");
    n.key(Key::Char(']'));
    n.key(Key::Char('a'));
    assert!(n.status().is_some_and(|s| s.contains(" of ")));
    let f = mode_line(&n, 38).text(38);
    assert!(f.ends_with("p/esc close  o go"), "{f}");
    // `? keys` too where there is room.
    let f = mode_line(&n, 50).text(50);
    assert!(f.ends_with("p/esc close  o go  ? keys"), "{f}");
    n.set_peek_open(false);
    assert!(!mode_line(&n, 38).text(38).contains("close"));
}

/// With the float closed the silent row's hint offers it; the phone's footer too.
#[test]
fn a_closed_float_is_offered_in_the_row_hint_and_the_phone_footer() {
    let mut n = nav();
    on_agent(&mut n, "session:host-a:tmux/cli", FAKE_SILENT_AGENT);
    let text = screen(&mut n, 42, 50);
    assert!(text.contains("no output · ⏎ jump · p peek"), "{text}");
    n.set_peek_open(true);
    let text = screen(&mut n, 42, 50);
    assert!(
        text.contains("no output · ⏎ jump") && !text.contains("p peek"),
        "{text}"
    );
    let n = nav().with_phone(true);
    let f = mode_line(&n, 46).text(46);
    assert!(f.contains("p peek"), "{f}");
}

/// A float key bound to nothing (`keys.nav`) gives no hint in the footer.
#[test]
fn an_unbound_float_key_gives_no_hint() {
    let mut cfg = KeysConfig::default();
    cfg.nav.insert("o".into(), "none".into());
    cfg.nav.insert("p".into(), "none".into());
    let mut n = nav().with_keys(NavKeys::from_config(&cfg).expect("keys"));
    n.set_peek_open(true);
    let f = mode_line(&n, 50).text(50);
    assert!(f.ends_with("esc close  ? keys"), "{f}");
    assert!(!f.contains(" go"), "{f}");
}

/// The silent card's hint on the cursor is drawn as its row is, bold, whichever
/// way the cursor came to it: a filter and `j`, or `]a` (story
/// tde-nav-float-polish: it was bold in one shot and dim in another).
#[test]
fn a_silent_hint_is_bold_on_the_cursor_however_it_got_there() {
    let bold_hint = |n: &mut Nav| -> Option<bool> {
        let area = Rect::new(0, 0, 42, 40);
        let mut buf = Buffer::empty(area);
        render_nav(n, &look(), area, &mut buf);
        (0..40).find_map(|y| {
            let line: String = (0..42u16).map(|x| buf[(x, y)].symbol()).collect();
            (line.contains("no output ·") || line.contains("asked ·")).then(|| {
                // The `j` of `jump`, the only `j` on the hint's row.
                (0..42).any(|x| {
                    buf[(x, y)].symbol() == "j"
                        && buf[(x, y)]
                            .modifier
                            .contains(ratatui::style::Modifier::BOLD)
                })
            })
        })
    };
    let mut n = nav();
    for k in "/cli".chars() {
        let _ = n.key(Key::Char(k));
    }
    let _ = n.key(Key::Enter);
    let _ = n.key(Key::Char('j'));
    assert_eq!(bold_hint(&mut n), Some(true), "filter and j");
    let mut n = nav();
    let silent = id(FAKE_SILENT_AGENT).to_string();
    let line = LineKey::Agent(id(SILENT_BLOCK), id(FAKE_SILENT_AGENT));
    for _ in 0..40 {
        if n.cursor() == Some(&line) {
            break;
        }
        press(&mut n, "j");
    }
    assert_eq!(n.cursor(), Some(&line));
    assert_eq!(at(&n), silent);
    assert_eq!(bold_hint(&mut n), Some(true), "j");
}

/// The phone's float wears the phone nav's frame: its title says which row of
/// how many it shows, and the mode line, its `NOR` badge first, is inside the frame
/// at its foot.
#[test]
fn the_phone_float_wears_the_phone_navs_frame() {
    let mut n = nav().with_phone(true);
    n.set_peek_inline(true);
    on_agent(&mut n, "session:host-a:tmux/cli", FAKE_SILENT_AGENT);
    n.set_peek_open(true);
    let (at, of) = n.cursor_place().expect("a place");
    assert!(at >= 1 && at <= of, "{at}/{of}");
    let area = Rect::new(0, 0, 50, 30);
    let mut buf = Buffer::empty(area);
    crate::nav_view::render_nav_peek(&mut n, &look(), area, &mut buf);
    let row = |y: u16| -> String { (0..50).map(|x| buf[(x, y)].symbol()).collect() };
    let top = row(0);
    assert!(top.starts_with("╭─ tde "), "{top}");
    assert!(
        top.trim_end().ends_with(&format!(" preview {at}/{of} ─╮")),
        "{top}"
    );
    let foot = row(28);
    assert!(
        foot.starts_with("│ ") && foot.trim_end().ends_with('│'),
        "{foot}"
    );
    assert!(
        foot.contains(" NOR ") && foot.contains("esc back"),
        "{foot}"
    );
    assert!(row(29).starts_with('╰'), "{}", row(29));
}

/// One rule names a lasting answer, whatever the agent calls it: how it lasts,
/// with the answer word before it only when that is not a yes.
#[test]
fn lasting_answers_are_named_by_one_rule_across_agents() {
    let short = |labels: &[&str]| -> Vec<String> {
        let mut screen = vec!["Do you want to proceed?".to_owned()];
        screen.extend(
            labels
                .iter()
                .enumerate()
                .map(|(i, l)| format!("  {}. {l}", i + 1)),
        );
        parse_choices(&screen).iter().map(|c| c.short()).collect()
    };
    // Claude Code, opencode and pi word "always" differently; tde does not.
    assert_eq!(
        short(&["Yes", "Yes, and don't ask again for this command", "No"]),
        ["Yes", "Always (2×)", "No"]
    );
    assert_eq!(
        short(&["Yes", "Always", "No"]),
        ["Yes", "Always (2×)", "No"]
    );
    assert_eq!(
        short(&["Yes", "Yes, allow for this session", "No"]),
        ["Yes", "Session (2×)", "No"]
    );
    assert_eq!(
        short(&["Allow", "Allow for this project", "Deny"]),
        // Words other than yes and no may last: two presses, as before.
        ["Allow (2×)", "Allow, project (2×)", "Deny (2×)"]
    );
    // No first word, or one that only starts the name: never a stray comma.
    assert_eq!(
        short(&["Yes", "→ Always allow", "No"]),
        ["Yes", "Always (2×)", "No"]
    );
    assert_eq!(
        short(&["Yes", "S for this session", "No"]),
        ["Yes", "S, session (2×)", "No"]
    );
    // The status line says the yes the short form leaves out.
    let c = parse_choices(&[
        "Proceed?".to_owned(),
        "  1. Yes".to_owned(),
        "  2. Yes, allow for this session".to_owned(),
        "  3. No".to_owned(),
    ]);
    assert_eq!(c[1].said(), "yes, session");
    assert_eq!(c[2].said(), "no");
    // A lasting answer tde has no name for says its first words.
    assert_eq!(
        short(&["Yes", "Yes, and remember it", "No"]),
        ["Yes", "Yes, and remember (2×)", "No"]
    );
}

/// A filter kept after ⏎ shows on the lens line, with how many that need you it
/// hides: the footer's count is of everything.
#[test]
fn a_kept_filter_says_how_many_that_need_you_it_hides() {
    let mut n = nav();
    let all = n.need_you();
    assert!(all > 1, "{all}");
    for k in "/web".chars() {
        let _ = n.key(Key::Char(k));
    }
    let _ = n.key(Key::Enter);
    let hidden = n.need_you_hidden();
    assert!(hidden > 0 && hidden < all, "{hidden} of {all}");
    let text = screen(&mut n, 42, 30);
    assert!(
        text.contains(&format!("/web · ? {hidden} hidden")),
        "{text}"
    );
    assert!(text.contains(&format!("? {all}")), "{text}");
    // A filter too long for the line: the count and the `lens ` word give way
    // first, then the filter is cut, the lens's name kept whole beside it.
    let mut n = nav();
    for k in "/refactor-the-api-client-and-its-tests".chars() {
        let _ = n.key(Key::Char(k));
    }
    let _ = n.key(Key::Enter);
    let line = crate::nav_view::lens_line(&n, 38).text(38);
    assert!(
        line.starts_with("host › project  /refactor-the-api"),
        "{line}"
    );
    assert!(line.ends_with('…'), "{line}");
    assert!(!line.contains("hidden") && !line.contains('?'), "{line}");
    assert!(line.width() <= 38, "{line}");
    // No filter: nothing hidden, the lens key as before.
    let mut n = nav();
    assert_eq!(n.need_you_hidden(), 0);
    assert!(!screen(&mut n, 42, 30).contains("hidden"));
}

/// The filter's text keeps priority on the lens line (nav-filter-parent-42): as the
/// line narrows, the `lens ` word goes first, then the hidden count shortens to
/// `? N` (bare, it reads like the footer's count, so it is the later step), then
/// the count goes, and only then is anything of the filter cut.
#[test]
fn the_kept_filter_keeps_priority_over_the_hidden_count() {
    let mut n = nav();
    for k in "/lint".chars() {
        let _ = n.key(Key::Char(k));
    }
    let _ = n.key(Key::Enter);
    let h = n.need_you_hidden();
    assert!(h > 0, "the filter hides someone who needs you");
    let at = |w: usize| crate::nav_view::lens_line(&n, w).text(w);
    let long = format!("/lint · ? {h} hidden");
    let short = format!("/lint · ? {h}");
    assert_eq!(
        at(60),
        format!(
            "lens host › project{}{long}",
            " ".repeat(60 - 19 - long.width())
        )
    );
    // The nav's body at 42 columns (the frame and a column of padding each side):
    // the word gone, the filter and the long count whole. It was
    // `lens host › project  /li… · ? 3 hidden`.
    let body = 42 - 4;
    let shown = screen(&mut n.clone(), 42, 30);
    let gap = " ".repeat(body - 14 - long.width());
    assert!(
        shown.contains(&format!("│ host › project{gap}{long} │")),
        "{shown}"
    );
    assert_eq!(at(body), format!("host › project{gap}{long}"));
    // Narrower: the count shortens, then goes.
    assert_eq!(
        at(28),
        format!(
            "host › project{}{short}",
            " ".repeat(28 - 14 - short.width())
        )
    );
    assert_eq!(
        at(22),
        format!("host › project{}/lint", " ".repeat(22 - 14 - 5))
    );
    // Narrower than the lens and the filter: the lens's name is cut, the filter
    // stays whole.
    let narrow = at(12);
    assert!(narrow.ends_with(" /lint"), "{narrow}");
    assert!(narrow.starts_with("host"), "{narrow}");
    for w in 4..80 {
        let l = at(w);
        assert!(l.width() <= w, "{w}: {l}");
        // The filter is whole wherever it and a gap fit in half the line or more.
        if w >= 12 {
            assert!(l.contains("/lint"), "{w}: {l}");
        }
        // The word goes first: with it, the count is always the long one; the
        // short count only without it.
        if l.starts_with("lens ") {
            assert!(l.ends_with(&long), "{w}: {l}");
        }
        if l.ends_with(&short) {
            assert!(!l.starts_with("lens "), "{w}: {l}");
        }
    }
}

/// Without a filter the `lens ` word gives way before the lens's name is cut
/// (layout-dev-120 showed `lens project › work…`).
#[test]
fn the_lens_word_gives_way_before_the_lens_is_cut() {
    let n = nav();
    let hint = n.keys().hint(NavAction::Lens).unwrap_or_default();
    let label = "host › project";
    let full = label.width() + 5 + 2 + hint.width();
    let at = |w: usize| crate::nav_view::lens_line(&n, w).text(w);
    assert!(at(full).starts_with("lens host › project"), "{}", at(full));
    for w in full - 5..full {
        assert!(at(w).starts_with("host › project "), "{w}: {}", at(w));
        assert!(at(w).trim_end().ends_with(&hint), "{w}: {}", at(w));
    }
    // Narrower still: the name is cut, never back to the word.
    let narrow = at(label.width());
    assert!(narrow.starts_with("host"), "{narrow}");
    assert!(narrow.contains('…'), "{narrow}");
}

const OLD: &str = "session:host-a:tmux/old-flags";

/// The line of `key` in the layout at `w` columns, as text.
fn line_of(n: &Nav, key: &LineKey, w: usize) -> NavLine {
    layout(n, IconSet::Unicode, w)
        .into_iter()
        .find(|l| l.key.as_ref() == Some(key) && l.label.is_some())
        .unwrap_or_else(|| panic!("no line {key:?}"))
}

/// Every line of `key` in the layout at `w` columns: its row, then what goes
/// under it.
fn lines_of(n: &Nav, key: &LineKey, w: usize) -> Vec<NavLine> {
    layout(n, IconSet::Unicode, w)
        .into_iter()
        .filter(|l| l.key.as_ref() == Some(key))
        .collect()
}

fn text_of(l: &NavLine) -> String {
    l.left
        .iter()
        .chain(&l.right)
        .map(|s| s.text.as_str())
        .collect()
}

/// Claude Code's pane title says what the agent works on, after the program: with
/// many sessions, every row reading `claude` says nothing.
#[test]
fn an_agent_row_carries_its_pane_title_when_it_fits() {
    let n = nav();
    let key = LineKey::Agent(id(WEB), id(WEB_AGENT));
    let wide = text_of(&line_of(&n, &key, 60));
    assert!(wide.contains("claude · Routing ADR"), "{wide}");
    // Cut to the room there is.
    let mid = text_of(&line_of(&n, &key, 40));
    assert!(mid.contains("claude · Rout"), "{mid}");
    assert!(mid.contains('…'), "{mid}");
    // Too narrow for a useful piece of it: none, and the program stays whole.
    let narrow = text_of(&line_of(&n, &key, 26));
    assert!(
        !narrow.contains('·') && !narrow.contains("claude…"),
        "{narrow}"
    );
    assert!(narrow.contains("claude"), "{narrow}");
    // An agent whose pane has no title of its own shows only the program.
    let docs = text_of(&line_of(&n, &LineKey::Agent(id(DOCS), id(DOCS_AGENT)), 60));
    assert!(!docs.contains('·'), "{docs}");
}

/// The live item shape: a session with panes that each run an agent, each pane
/// carrying the title its program gave it, as `add_agents` links them. The default
/// 34-column nav leaves a row's title no room, so it shows on a line of its own:
/// three agents of one program stay told apart. (The fake sample is only ever
/// drawn here at 40 and 60 columns, where the title fits the row.)
#[test]
fn live_agents_show_their_titles_in_the_default_width_nav() {
    use tde_core::{Detail, HostId, Item, LinkKind, Profile};

    let h = HostId::new("my-host");
    let session = Item::new(
        ItemId::on_host(EntityKind::Session, &h, "tmux/work"),
        "work",
        h.clone(),
        Profile::Personal,
        Detail::Session {
            mux: "tmux".to_owned(),
            attached: false,
            key: None,
            server_started: None,
        },
    );
    let mut items = vec![session.clone()];
    let titles = [
        Some("example-project continuous integration failures"),
        Some("Routing ADR"),
        None,
    ];
    for (i, title) in titles.into_iter().enumerate() {
        let pane = format!("tmux/%{i}");
        let agent = Item::new(
            ItemId::on_host(EntityKind::Agent, &h, &pane),
            "claude",
            h.clone(),
            Profile::Personal,
            Detail::Agent {
                program: "claude".to_owned(),
                message: None,
                name: None,
                name_set: false,
            },
        )
        .with_state(State::Working)
        .changed_at(FAKE_NOW - 60);
        items.push(
            Item::new(
                ItemId::on_host(EntityKind::Pane, &h, &pane),
                format!("%{i}"),
                h.clone(),
                Profile::Personal,
                Detail::Pane {
                    cwd: Some("/path/to/project".to_owned()),
                    command: Some("claude".to_owned()),
                    chrome: None,
                    title: title.map(str::to_owned),
                    idle: false,
                    foreground_started: None,
                },
            )
            .child_of(&session.id)
            .link(LinkKind::Runs, &agent.id),
        );
        items.push(agent);
    }
    let graph = Graph::build(items)
        .expect("valid model")
        .view(ProfileFilter::only(Profile::Personal));
    let mut n = Nav::new(Lenses::default(), "host-project", FAKE_NOW);
    n.set_data(NavData {
        graph,
        ..NavData::default()
    });
    let text = screen(&mut n, 34, 30);
    let rows: Vec<&str> = text.lines().collect();
    let at = |needle: &str| {
        rows.iter()
            .position(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("no `{needle}` in\n{text}"))
    };
    // Cut at a word to the room under the row, and under its own agent.
    let long = at("example-project");
    assert!(rows[long - 1].contains("claude"), "{text}");
    assert!(rows[long].contains('…'), "{text}");
    let short = at("Routing ADR");
    assert!(rows[short - 1].contains("claude"), "{text}");
    // An untitled agent adds no line.
    assert_eq!(
        rows.iter().filter(|l| l.contains("claude")).count(),
        3,
        "{text}"
    );
}

/// Story tde-agent-session-name: an agent row shows the name the user gave its
/// session (Claude Code's `/rename`) in place of the program, and the program only
/// when it has none. A pane title that only repeats the name is not said twice,
/// and the row follows a rename on the next data, with nothing kept.
#[test]
fn agent_rows_show_their_sessions_names_and_follow_a_rename() {
    use tde_core::{Detail, HostId, Item, LinkKind, Profile};

    let h = HostId::new("my-host");
    let session = Item::new(
        ItemId::on_host(EntityKind::Session, &h, "tmux/work"),
        "work",
        h.clone(),
        Profile::Personal,
        Detail::Session {
            mux: "tmux".to_owned(),
            attached: false,
            key: None,
            server_started: None,
        },
    );
    let data = |names: [Option<&str>; 3]| {
        let mut items = vec![session.clone()];
        let titles = [Some("Fix the flaky test"), Some("Routing ADR"), None];
        for (i, (title, name)) in titles.into_iter().zip(names).enumerate() {
            let pane = format!("tmux/%{i}");
            let agent = Item::new(
                ItemId::on_host(EntityKind::Agent, &h, &pane),
                "claude",
                h.clone(),
                Profile::Personal,
                Detail::Agent {
                    program: "claude".to_owned(),
                    message: None,
                    name: name.map(str::to_owned),
                    name_set: true,
                },
            )
            .with_state(State::Working)
            .changed_at(FAKE_NOW - 60);
            items.push(
                Item::new(
                    ItemId::on_host(EntityKind::Pane, &h, &pane),
                    format!("%{i}"),
                    h.clone(),
                    Profile::Personal,
                    Detail::Pane {
                        cwd: Some("/path/to/project".to_owned()),
                        command: Some("claude".to_owned()),
                        chrome: None,
                        title: title.map(str::to_owned),
                        idle: false,
                        foreground_started: None,
                    },
                )
                .child_of(&session.id)
                .link(LinkKind::Runs, &agent.id),
            );
            items.push(agent);
        }
        NavData {
            graph: Graph::build(items)
                .expect("valid model")
                .view(ProfileFilter::only(Profile::Personal)),
            ..NavData::default()
        }
    };
    let mut n = Nav::new(Lenses::default(), "host-project", FAKE_NOW);
    n.set_data(data([Some("ci triage"), Some("Routing ADR"), None]));
    let text = screen(&mut n, 60, 30);
    let row = |text: &str, needle: &str| -> String {
        text.lines()
            .find(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("no `{needle}` in\n{text}"))
            .to_owned()
    };
    // The name, then what the pane title says it works on.
    let named = row(&text, "ci triage");
    assert!(!named.contains("claude"), "{text}");
    assert!(named.contains("Fix the flaky test"), "{text}");
    // A title that is the name shows once.
    assert_eq!(text.matches("Routing ADR").count(), 1, "{text}");
    // No name: the program.
    assert_eq!(
        text.lines().filter(|l| l.contains("claude")).count(),
        1,
        "{text}"
    );

    // Renamed in the agent: the next data says so.
    n.set_data(data([Some("ci triage, part 2"), None, None]));
    let text = screen(&mut n, 60, 30);
    assert!(text.contains("ci triage, part 2"), "{text}");
    assert!(row(&text, "Routing ADR").contains("claude"), "{text}");

    // In the default 34-column nav the name stays on the row.
    n.set_data(data([Some("ci triage"), None, None]));
    let text = screen(&mut n, 34, 30);
    assert!(text.contains("ci triage"), "{text}");
}

/// A session left in a removed worktree reads as a leftover: dim, `worktree gone`
/// where its state would be, and the same on each of its rows.
#[test]
fn a_session_in_a_removed_worktree_reads_as_gone() {
    let mut n = nav();
    let head = line_of(&n, &LineKey::Block(id(OLD)), 60);
    assert!(
        text_of(&head).contains("worktree gone"),
        "{}",
        text_of(&head)
    );
    let name = head
        .left
        .iter()
        .find(|s| s.text.contains("old-flags"))
        .expect("name");
    assert_eq!(name.tone, Tone::Muted, "the name is dim");
    let text = screen(&mut n, 60, 80);
    let agent = text
        .lines()
        .find(|l| l.contains("Old flag parser"))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(agent.contains("worktree gone"), "{agent}");
    let shell = text
        .lines()
        .find(|l| l.contains("zsh") && l.contains("worktree gone"));
    assert!(shell.is_some(), "{text}");
    // A live session says its state as before.
    let web = text_of(&line_of(&n, &LineKey::Block(id(WEB)), 60));
    assert!(!web.contains("gone"), "{web}");
}

/// A title is cut at a word, never inside one, and left out when what would show
/// is too short to say anything.
#[test]
fn a_title_is_cut_at_a_word_or_left_out() {
    let left = [seg("12345678", Tone::Plain)];
    // 1 bar + 8 left + 3 ` · ` + room.
    let at = |room: usize, t: &str| title_in(t, &left, &[], 12 + room);
    assert_eq!(at(20, "Routing ADR").as_deref(), Some(" · Routing ADR"));
    assert_eq!(at(10, "Routing ADR").as_deref(), Some(" · Routing…"));
    assert_eq!(at(10, "Staging deploy").as_deref(), Some(" · Staging…"));
    assert_eq!(at(7, "Staging deploy"), None, "`Stagi…` is no word");
    assert_eq!(at(10, "Move v1 handlers").as_deref(), Some(" · Move v1…"));
    assert_eq!(
        at(6, "Port list view"),
        None,
        "`Port…` is too short to say it"
    );
}

/// A gone session's head keeps its name whole: `worktree gone` where it fits,
/// else `gone`. Its agent has no state glyph, and the condensed row never reads
/// `claude gone`.
#[test]
fn a_gone_heads_name_stays_whole_and_its_rows_agree() {
    let n = nav();
    let wide = text_of(&line_of(&n, &LineKey::Block(id(OLD)), 34));
    assert!(wide.contains("old-flagsworktree gone"), "{wide}");
    let narrow = text_of(&line_of(&n, &LineKey::Block(id(OLD)), 28));
    assert!(
        narrow.contains("old-flags") && !narrow.contains('…'),
        "{narrow}"
    );
    assert!(
        narrow.ends_with("gone 2h") && !narrow.contains("worktree"),
        "{narrow}"
    );
    let agent = layout(&n, IconSet::Unicode, 60)
        .into_iter()
        .find(|l| matches!(&l.key, Some(LineKey::Agent(b, _)) if b == &id(OLD)))
        .expect("agent row");
    assert_eq!(agent.left[0].text.trim(), "", "no state glyph: {agent:?}");
    let dense = text_of(&line_of(
        &nav().with_dense(true),
        &LineKey::Block(id(OLD)),
        42,
    ));
    assert!(dense.contains("worktree gone"), "{dense}");
    assert!(!dense.contains("claude"), "{dense}");
}

fn typed(n: &mut Nav, line: &str) -> NavOutcome {
    n.key(Key::Char(':'));
    for k in line.chars() {
        n.key(Key::Char(k));
    }
    n.key(Key::Enter)
}

fn closing(out: &NavOutcome) -> Vec<(String, bool)> {
    match out {
        NavOutcome::Run(NavRequest::Close(c)) => c
            .iter()
            .map(|c| (c.target.id.as_str().to_owned(), c.session))
            .collect(),
        other => panic!("not a close: {other:?}"),
    }
}

/// `x` on an agent closes its pane after `y`; any other key keeps it. `X` asks
/// nothing. The cli session runs two agents, each in its own pane.
#[test]
fn x_closes_the_agents_pane_after_asking_and_capital_x_does_not_ask() {
    let mut n = nav();
    let cli = n.block(&id(SILENT_BLOCK)).expect("cli").clone();
    let agent = cli
        .agents
        .iter()
        .find(|a| a.pane.is_some())
        .expect("an agent with a pane")
        .clone();
    let pane = agent.pane.clone().expect("pane");
    assert!(cli.all_panes.len() > 1, "{:?}", cli.all_panes);
    on_agent(&mut n, SILENT_BLOCK, agent.id.as_str());
    assert_eq!(n.key(Key::Char('x')), NavOutcome::Continue);
    assert_eq!(
        n.confirm(),
        Some(format!("close {} in cli?", agent.program).as_str())
    );
    assert_eq!(n.key(Key::Char('n')), NavOutcome::Continue);
    assert_eq!(n.confirm(), None);
    assert_eq!(n.status(), Some("nothing closed"));
    n.key(Key::Char('x'));
    let out = n.key(Key::Char('y'));
    assert_eq!(closing(&out), [(pane.as_str().to_owned(), false)]);
    on_agent(&mut n, SILENT_BLOCK, agent.id.as_str());
    let out = n.key(Key::Char('X'));
    assert_eq!(closing(&out), [(pane.as_str().to_owned(), false)]);
    // A click while it waits keeps it, and does nothing else.
    on_agent(&mut n, SILENT_BLOCK, agent.id.as_str());
    n.key(Key::Char('x'));
    assert_eq!(n.click(0, 0, true), NavOutcome::Continue);
    assert_eq!(n.confirm(), None);
}

/// An agent alone in its session's only pane: closing the pane closes the
/// session, so `x` says it closes the session.
#[test]
fn x_on_an_agent_alone_in_its_session_closes_the_session() {
    let mut n = nav();
    on_agent(&mut n, WEB, WEB_AGENT);
    n.key(Key::Char('x'));
    assert_eq!(n.confirm(), Some("close session web?"));
    let out = n.key(Key::Char('y'));
    assert_eq!(closing(&out), [(WEB.to_owned(), true)]);
}

/// A row on another host, or on a host that is down, closes nothing: it says so
/// before asking.
#[test]
fn x_on_another_hosts_row_refuses_before_asking() {
    let mut n = nav();
    on_agent(&mut n, REFACTOR, REFACTOR_AGENT);
    assert_eq!(n.key(Key::Char('x')), NavOutcome::Continue);
    assert_eq!(n.confirm(), None);
    assert!(
        n.status().is_some_and(|s| s.contains("x closes only here")),
        "{:?}",
        n.status()
    );
}

/// Only `:prune` takes `!`, and exactly one.
#[test]
fn only_prune_takes_a_bang() {
    let mut n = nav();
    assert_eq!(typed(&mut n, "lens!"), NavOutcome::Continue);
    assert!(
        n.status()
            .is_some_and(|s| s.contains("only :prune takes !")),
        "{:?}",
        n.status()
    );
    assert_eq!(typed(&mut n, "prune!!"), NavOutcome::Continue);
    assert_eq!(n.confirm(), None, "not a close");
}

/// On a session's head, `x` closes the session; one that holds tde's own panes
/// asks even with `X`, and says so.
#[test]
fn x_on_a_session_head_closes_the_session() {
    let mut n = nav();
    n.cursor = Some(LineKey::Block(id(WEB)));
    n.key(Key::Char('x'));
    assert_eq!(n.confirm(), Some("close session web?"));
    let out = n.key(Key::Char('y'));
    assert_eq!(closing(&out), [(WEB.to_owned(), true)]);
}

/// `:prune` closes every leftover of a removed worktree: the sample's old-flags
/// session goes whole. `:prune!` asks nothing.
#[test]
fn prune_closes_every_gone_leftover_and_the_bang_skips_asking() {
    let mut n = nav();
    assert_eq!(typed(&mut n, "prune"), NavOutcome::Continue);
    assert_eq!(n.confirm(), Some("close session old-flags?"));
    let out = n.key(Key::Char('y'));
    assert_eq!(closing(&out), [(OLD.to_owned(), true)]);
    let out = typed(&mut n, "prune!");
    assert_eq!(closing(&out), [(OLD.to_owned(), true)]);
}

/// With nothing gone, `:prune` says so and closes nothing.
#[test]
fn prune_with_nothing_gone_closes_nothing() {
    let mut d = data();
    let items: Vec<tde_core::Item> = Fake::nav()
        .snapshot()
        .expect("snapshot")
        .into_iter()
        .filter(|i| !i.id.as_str().contains("old-flags") && !i.id.as_str().contains("%4"))
        .collect();
    d.graph = Graph::build(items)
        .expect("valid model")
        .view(ProfileFilter::only(tde_core::Profile::Personal));
    let mut n = nav();
    n.set_data(d);
    assert_eq!(typed(&mut n, "prune"), NavOutcome::Continue);
    assert_eq!(n.status(), Some("nothing to prune: no worktree gone"));
}

/// A session that holds tde's own panes (this nav, a layout's sidebar) closes them
/// too: `X` asks anyway, and says so.
#[test]
fn closing_a_session_with_tdes_panes_always_asks() {
    let mut d = data();
    let mut items: Vec<tde_core::Item> = Fake::nav().snapshot().expect("snapshot");
    let web_pane = items
        .iter()
        .find(|p| {
            p.kind() == tde_core::EntityKind::Pane
                && (p.parents.contains(&id(WEB))
                    || items
                        .iter()
                        .any(|w| p.parents.contains(&w.id) && w.parents.contains(&id(WEB))))
        })
        .map(|p| p.id.clone())
        .expect("a pane in web");
    for i in items.iter_mut().filter(|i| i.id == web_pane) {
        if let tde_core::Detail::Pane { chrome, .. } = &mut i.detail {
            *chrome = Some("nav".to_owned());
        }
    }
    d.graph = Graph::build(items)
        .expect("valid model")
        .view(ProfileFilter::only(tde_core::Profile::Personal));
    let mut n = nav();
    n.set_data(d);
    n.cursor = Some(LineKey::Block(id(WEB)));
    assert_eq!(n.key(Key::Char('X')), NavOutcome::Continue);
    assert_eq!(n.confirm(), Some("close session web + tde's panes?"));
}

/// As a live nav sees its own session: the agent's pane, and the nav's own pane
/// beside it, kept as tde's own. Closing the agent closes its pane alone (tmux
/// keeps the session for the nav); the session's head always asks, `X` too, and
/// says tde's panes go with it.
#[test]
fn beside_the_navs_own_pane_x_closes_the_pane_and_the_session_always_asks() {
    let mut d = data();
    let mut items: Vec<tde_core::Item> = Fake::nav().snapshot().expect("snapshot");
    let agent_pane = items
        .iter()
        .find(|p| p.id.as_str() == "pane:host-a:%10")
        .cloned()
        .expect("web's agent pane");
    let mut own = agent_pane.clone();
    own.id = ItemId::new("pane:host-a:%99");
    own.name = "%99".to_owned();
    own.links.clear();
    if let tde_core::Detail::Pane {
        chrome, command, ..
    } = &mut own.detail
    {
        *chrome = Some("nav".to_owned());
        *command = Some("tde".to_owned());
    }
    items.push(own);
    // tmux gives each session its own id, as a live snapshot has it.
    for i in items.iter_mut().filter(|i| i.id == id(WEB)) {
        if let tde_core::Detail::Session { key, .. } = &mut i.detail {
            *key = Some("$1".to_owned());
        }
    }
    d.graph = Graph::build(items)
        .expect("valid model")
        .view(ProfileFilter::only(tde_core::Profile::Personal));
    let mut n = nav();
    n.set_data(d);
    on_agent(&mut n, WEB, WEB_AGENT);
    let out = n.key(Key::Char('X'));
    assert_eq!(closing(&out), [(agent_pane.id.as_str().to_owned(), false)]);
    n.cursor = Some(LineKey::Block(id(WEB)));
    assert_eq!(n.key(Key::Char('X')), NavOutcome::Continue);
    assert_eq!(n.confirm(), Some("close session web + tde's panes?"));
    // `y` closes it by the id tmux gave it when asked.
    let out = n.key(Key::Char('y'));
    assert_eq!(closing(&out), [("session:host-a:tmux/$1".to_owned(), true)]);
}

/// A session with some panes in a removed worktree and some not: `:prune` closes
/// the gone panes and leaves the session.
#[test]
fn prune_closes_only_the_gone_panes_of_a_session_that_still_has_live_ones() {
    let mut n = nav();
    let cli = n.block(&id(SILENT_BLOCK)).expect("cli").clone();
    let gone = cli
        .agents
        .iter()
        .find_map(|a| a.pane.clone())
        .expect("an agent pane");
    let mut d = data();
    let mut items: Vec<tde_core::Item> = Fake::nav().snapshot().expect("snapshot");
    for i in items.iter_mut().filter(|i| i.id == gone) {
        if let tde_core::Detail::Pane { cwd, .. } = &mut i.detail {
            *cwd = Some("/path/to/src/cli (deleted)".to_owned());
        }
    }
    d.graph = Graph::build(items)
        .expect("valid model")
        .view(ProfileFilter::only(tde_core::Profile::Personal));
    n.set_data(d);
    let out = typed(&mut n, "prune!");
    let closed = closing(&out);
    assert!(
        closed.contains(&(gone.as_str().to_owned(), false)),
        "{closed:?}"
    );
    assert!(
        !closed.iter().any(|(i, _)| i == SILENT_BLOCK),
        "the session stays: {closed:?}"
    );
}

/// The footer's count leads with the icon set's blocked glyph, as the status line's
/// does: `?` in the plain sets, the Nerd set's own mark.
#[test]
fn the_footer_count_wears_the_sets_blocked_glyph() {
    let n = nav();
    for icons in [IconSet::Unicode, IconSet::Ascii, IconSet::Nerd] {
        let mark = icons.state(State::Blocked);
        let line = mode_line_with(&n, icons, 80).text(80);
        assert!(
            line.contains(&format!("{mark} 2 need you")),
            "{icons:?}: {line}"
        );
    }
}

/// Beside `? N need you`, where every hint still fits: what wants a look, never in
/// the count. A narrow footer keeps its hints and drops these first.
#[test]
fn the_footer_says_what_wants_a_look_beside_the_count_when_there_is_room() {
    let n = nav();
    let wide = mode_line(&n, 80).text(80);
    assert!(wide.contains("? 2 need you · 1 done"), "{wide}");
    assert!(
        !wide.contains("silent"),
        "a silent agent is not counted: {wide}"
    );
    // Narrower, the extra goes to a glyph beside the long count, in each icon set.
    for icons in [IconSet::Unicode, IconSet::Ascii, IconSet::Nerd] {
        let mid = mode_line_with(&n, icons, 40).text(40);
        let done = icons.state(State::Done);
        let blocked = icons.state(State::Blocked);
        assert!(
            mid.contains(&format!("{blocked} 2 need you {done}1")),
            "{icons:?}: {mid}"
        );
        assert!(mid.contains("? keys") && mid.contains("]a next"), "{mid}");
    }
    // The sidebar (42 columns, 38 inside) has room for the glyph and every hint.
    let side = mode_line(&n, 38).text(38);
    assert!(side.contains("? 2 need you ✓1"), "{side}");
    assert!(
        side.contains("? keys") && side.contains("]a next"),
        "{side}"
    );
    // A little narrower, the long count alone beats glyphs beside the short one, and
    // every hint is kept.
    let snug = mode_line(&n, 36).text(36);
    assert!(
        snug.contains("? 2 need you") && !snug.contains('✓'),
        "{snug}"
    );
    assert!(
        snug.contains("? keys") && snug.contains("]a next"),
        "{snug}"
    );
    // Only where the long count would cost a hint does the short one take the glyph.
    let tight = mode_line(&n, 32).text(32);
    assert!(tight.contains("? 2 ✓1"), "{tight}");
    assert!(tight.contains("]a next"), "{tight}");
    // Too narrow for those: the hints stay, the extras go.
    let narrow = mode_line(&n, 26).text(26);
    assert!(!narrow.contains('✓'), "{narrow}");
    assert!(narrow.contains("keys"), "the hint stays: {narrow}");
}

/// The status line (`nav.status_line`) sits just above the footer: the focused
/// pane's work item and stack, without the bar's own need-you count, which the
/// footer already shows. A bar with nothing but that count draws no row.
#[test]
fn the_status_line_sits_above_the_footer_without_its_own_count() {
    let mut n = nav();
    let without = still_screen(&mut n, 42, 20);
    n.set_bar(Some(crate::status_bar::Bar {
        need_you: 2,
        ..crate::status_bar::Bar::default()
    }));
    assert_eq!(
        still_screen(&mut n, 42, 20),
        without,
        "only a count: no row"
    );

    n.set_bar(Some(crate::status_bar::Bar {
        work: Some("Routing ADR".to_owned()),
        stack: Some((2, 3)),
        need_you: 2,
        ..crate::status_bar::Bar::default()
    }));
    let with = screen(&mut n, 42, 20);
    let lines: Vec<&str> = with.lines().collect();
    let footer = lines
        .iter()
        .position(|l| l.contains("NOR"))
        .expect("the footer");
    let bar = lines[footer - 1];
    assert!(bar.contains("Routing ADR"), "{with}");
    assert!(bar.contains("2/3"), "{with}");
    assert!(!bar.contains('?'), "no count of its own: {with}");
    assert_eq!(with.matches("need you").count(), 1, "{with}");
    // The frame stays whole around it.
    assert!(bar.starts_with('│') && bar.ends_with('│'), "{bar:?}");
    // Too short for a body beside it: no row.
    let mut short = nav();
    short.set_bar(n.bar().cloned());
    assert!(!screen(&mut short, 42, 5).contains("Routing"));
}

/// A conversation History tagged carries its tags to the agent running it and to
/// that agent's session, so a `tag:` group holds the session wherever the
/// conversation was resumed.
#[test]
fn history_tags_reach_the_running_agent_and_its_session() {
    use tde_core::history_state::Change;
    use tde_core::lens::GroupDef;

    let mut d = data();
    (d.runs, d.talks) = crate::talk::sample(FAKE_NOW);
    let docs = "conversation:host-a:opencode/ses_3c9d0e1fdocsQx2";
    d.marks
        .apply(
            None,
            &[Change::AddTag {
                id: docs,
                tag: "docs",
            }],
        )
        .expect("in memory");

    let inputs = inputs(&d.graph, &d);
    for tagged in [DOCS_AGENT, DOCS] {
        assert_eq!(
            inputs
                .tags
                .get(&id(tagged))
                .map(|t| t.iter().collect::<Vec<_>>()),
            Some(vec![&"docs".to_owned()]),
            "{tagged}"
        );
    }
    assert_eq!(
        inputs.tags.len(),
        2,
        "nothing else is tagged: {:?}",
        inputs.tags
    );

    let group = GroupDef {
        name: "Docs".to_owned(),
        path: Vec::new(),
        repo: Vec::new(),
        tag: vec!["docs".to_owned()],
        pin: false,
        order: None,
    };
    let lenses = Lenses::resolve(&[], &[group]).expect("valid");
    let view = lenses
        .apply("group-session", &d.graph, &inputs)
        .expect("lens");
    let docs_group = view
        .sections
        .iter()
        .find(|s| s.label == "Docs")
        .expect("the tag group has members");
    let rows: Vec<&str> = docs_group.rows.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(rows, [DOCS]);
}

/// No marks, no tags: an untagged History costs nothing and changes nothing.
#[test]
fn no_history_marks_means_no_tags() {
    let mut d = data();
    (d.runs, d.talks) = crate::talk::sample(FAKE_NOW);
    assert!(inputs(&d.graph, &d).tags.is_empty());
}

#[test]
fn a_plain_pane_says_its_shell_and_what_it_runs_or_last_ran() {
    let pane = |command: Option<&str>| PaneInfo {
        id: id("pane:host-a:%4"),
        window: None,
        command: command.map(str::to_owned),
        name: None,
        state: None,
        agent: None,
        gone: false,
    };
    let fish = |program: Option<&str>| PaneShell {
        shell: "fish".to_owned(),
        program: program.map(str::to_owned),
    };
    // Idle in its shell: what it last ran.
    assert_eq!(
        pane_words(&pane(Some("fish")), Some(&fish(Some("mise")))),
        "fish mise"
    );
    // macOS Rex names the login in front of the shell: the same.
    assert_eq!(
        pane_words(&pane(Some("login")), Some(&fish(Some("mise")))),
        "fish mise"
    );
    // Running something: that, whatever ran before.
    assert_eq!(
        pane_words(&pane(Some("nvim")), Some(&fish(Some("mise")))),
        "fish nvim"
    );
    // Nothing run yet, or no program the shell could name: the shell alone.
    assert_eq!(pane_words(&pane(Some("fish")), Some(&fish(None))), "fish");
    // No hooks: its foreground program, as before.
    assert_eq!(pane_words(&pane(Some("zsh")), None), "zsh");
    assert_eq!(pane_words(&pane(None), None), "pane");

    // The glyph is the shell's in the Nerd set, a pane's in the plain ones.
    assert_eq!(
        pane_glyph(IconSet::Nerd.into(), &pane(Some("nvim")), Some(&fish(None))),
        "\u{f023a}"
    );
    assert_eq!(
        pane_glyph(IconSet::Nerd.into(), &pane(Some("zsh")), None),
        "\u{e6b9}"
    );
    assert_eq!(
        pane_glyph(IconSet::Nerd.into(), &pane(Some("nvim")), None),
        IconSet::Nerd.kind(EntityKind::Pane)
    );
    assert_eq!(
        pane_glyph(
            IconSet::Unicode.into(),
            &pane(Some("zsh")),
            Some(&fish(None))
        ),
        IconSet::Unicode.kind(EntityKind::Pane)
    );
}

#[test]
fn the_nav_draws_a_hooked_shells_last_command_on_its_pane_row() {
    let mut n = nav();
    let before = screen(&mut n, 38, 60);
    assert!(!before.contains("zsh mise"), "{before}");
    // old-flags' pane is drawn open in the sample (infra's session is folded).
    let mut d = data();
    d.shells.insert(
        id("pane:host-a:%41"),
        PaneShell {
            shell: "zsh".to_owned(),
            program: Some("mise".to_owned()),
        },
    );
    n.set_data(d);
    let after = screen(&mut n, 38, 60);
    assert!(after.contains("zsh mise"), "{after}");
}

#[test]
fn a_shell_hooks_own_status_reads_as_its_shell_and_program() {
    // old-flags' pane %41 runs a status of the shell hooks (a command running),
    // which the snapshot lists as an agent named `shell`.
    let mut items = Fake::nav().snapshot().expect("snapshot");
    let agent = id("agent:host-a:tmux:%41");
    for i in &mut items {
        if i.id.as_str() == "pane:host-a:%41" {
            i.links.push(tde_core::Link {
                kind: tde_core::LinkKind::Runs,
                to: agent.clone(),
            });
        }
    }
    items.push(
        tde_core::Item::new(
            agent,
            "shell",
            tde_core::HostId::new("host-a"),
            tde_core::Profile::Personal,
            tde_core::Detail::Agent {
                program: "shell".to_owned(),
                message: None,
                name: None,
                name_set: false,
            },
        )
        .with_state(State::Working),
    );
    let graph = Graph::build(items)
        .expect("valid model")
        .view(ProfileFilter::only(tde_core::Profile::Personal));
    let mut d = NavData { graph, ..data() };
    d.shells.insert(
        id("pane:host-a:%41"),
        PaneShell {
            shell: "zsh".to_owned(),
            program: Some("mise".to_owned()),
        },
    );
    let mut n = nav();
    n.set_data(d);
    // Wide enough that the row is not cut beside `worktree gone`.
    let text = screen(&mut n, 50, 60);
    assert!(text.contains("zsh mise"), "{text}");
    assert!(!text.contains(" shell "), "{text}");
}

/// The sample's hosts with `host-a` on CachyOS and `host-b` on macOS.
fn data_with_os() -> NavData {
    let mut items = Fake::nav().snapshot().expect("snapshot");
    for i in &mut items {
        if let tde_core::Detail::Host { os, distro, .. } = &mut i.detail {
            match i.host.as_str() {
                "host-a" => {
                    *os = Some("linux".to_owned());
                    *distro = Some("cachyos".to_owned());
                }
                "host-b" => *os = Some("macos".to_owned()),
                _ => {}
            }
        }
    }
    let graph = Graph::build(items)
        .expect("valid model")
        .view(ProfileFilter::only(tde_core::Profile::Personal));
    NavData { graph, ..data() }
}

#[test]
fn a_host_header_leads_with_its_os_glyph_in_the_nerd_set_only() {
    let mut n = nav();
    n.set_data(data_with_os());
    let nerd = Look::new(Theme::default(), IconSet::Nerd);
    let area = Rect::new(0, 0, 38, 60);
    let mut buf = Buffer::empty(area);
    render_nav(&mut n, &nerd, area, &mut buf);
    let text: String = (0..60)
        .map(|y| (0..38).map(|x| buf[(x, y)].symbol()).collect::<String>() + "\n")
        .collect();
    assert!(text.contains("\u{f385} HOST-A"), "{text}");
    assert!(text.contains("\u{f179} HOST-B"), "{text}");
    // The plain sets draw the header as before.
    let plain = screen(&mut n, 38, 60);
    assert!(plain.contains("▾ HOST-A"), "{plain}");

    assert_eq!(IconSet::Nerd.os("linux", Some("ubuntu")), Some("\u{f31b}"));
    assert_eq!(
        IconSet::Nerd.os("linux", Some("gentoo")),
        Some("\u{f17c}"),
        "Tux"
    );
    assert_eq!(IconSet::Nerd.os("plan9", None), None);
    assert_eq!(IconSet::Unicode.os("macos", None), None);
}

/// A session whose panes are in two groups shows under both, with the same row
/// keys. `j` walks every row down to the last and `k` back up to the first, never
/// back into the copy it came from; the view marks one row, the cursor's copy.
#[test]
fn rows_of_a_session_in_two_groups_step_through_without_looping() {
    use tde_core::lens::GroupDef;
    // A sample session with two panes, its panes moved into two directories.
    let mut items = Fake::nav().snapshot().expect("snapshot");
    let g = Graph::build(items.clone()).expect("valid model");
    let panes_of = |s: &ItemId| -> Vec<ItemId> {
        g.children(s)
            .into_iter()
            .flat_map(|w| std::iter::once(w.clone()).chain(g.children(&w.id).into_iter().cloned()))
            .filter(|p| p.kind() == EntityKind::Pane)
            .map(|p| p.id.clone())
            .collect()
    };
    let (session, panes) = g
        .items()
        .filter(|i| i.kind() == EntityKind::Session && i.profile == tde_core::Profile::Personal)
        .map(|s| (s.id.clone(), panes_of(&s.id)))
        .find(|(_, p)| p.len() >= 2)
        .expect("the sample has a session with two panes");
    let dirs = ["/path/to/one".to_owned(), "/path/to/two".to_owned()];
    for item in &mut items {
        let Some(i) = panes.iter().position(|p| *p == item.id) else {
            continue;
        };
        if let tde_core::Detail::Pane { cwd, .. } = &mut item.detail {
            *cwd = Some(dirs[i.min(1)].clone());
        }
    }
    let d = NavData {
        graph: Graph::build(items)
            .expect("valid model")
            .view(ProfileFilter::only(tde_core::Profile::Personal)),
        ..NavData::default()
    };
    let group = |name: &str, dir: &str| GroupDef {
        name: name.to_owned(),
        path: vec![dir.to_owned()],
        repo: Vec::new(),
        tag: Vec::new(),
        pin: false,
        order: None,
    };
    let lenses =
        Lenses::resolve(&[], &[group("One", &dirs[0]), group("Two", &dirs[1])]).expect("lenses");
    let mut n = Nav::new(lenses, "group-session", FAKE_NOW);
    n.set_data(d);
    let keys = n.keys_in_order();
    let copies = keys
        .iter()
        .filter(|k| **k == LineKey::Block(session.clone()))
        .count();
    assert_eq!(copies, 2, "the session shows under both groups: {keys:?}");

    // Down from the top: one row further each time, to the last.
    while n.key(Key::Char('k')) == NavOutcome::Continue && n.cursor_place_any() > 0 {}
    let mut at = n.cursor_place_any();
    assert_eq!(at, 0, "at the top");
    for _ in 1..keys.len() {
        n.key(Key::Char('j'));
        let now = n.cursor_place_any();
        assert_eq!(now, at + 1, "j from row {at} went to {now}: {keys:?}");
        at = now;
    }
    n.key(Key::Char('j'));
    assert_eq!(n.cursor_place_any(), keys.len() - 1, "stays on the last");
    // One row marked: the copy the cursor is on.
    let shown = screen(&mut n, 42, 60);
    assert_eq!(shown.matches('▌').count(), 1, "{shown}");
    // And back up to the first.
    for _ in 1..keys.len() {
        n.key(Key::Char('k'));
        let now = n.cursor_place_any();
        assert_eq!(now + 1, at, "k from row {at} went to {now}");
        at = now;
    }
    assert_eq!(at, 0);
}

/// The config's glyphs and colors reach the nav's rows: an agent's program glyph
/// in its color, else the agent kind's; a project heading in its kind's color.
#[test]
fn icon_overrides_reach_the_nav_rows() {
    use tde_core::icons::{IconStyle, Overrides};
    let mut over = Overrides::default();
    over.programs.insert(
        "claude".to_owned(),
        IconStyle {
            glyph: Some("C".to_owned()),
            color: Some(tde_core::Color::Ansi(1)),
        },
    );
    over.kinds.insert(
        EntityKind::Agent,
        IconStyle {
            glyph: Some("A".to_owned()),
            color: None,
        },
    );
    let g = tde_core::Glyphs::new(IconSet::Unicode, &over);
    let n = nav();
    let lines = layout(&n, g, 60);
    let agent_segs: Vec<&Seg> = lines
        .iter()
        .filter(|l| matches!(l.key, Some(LineKey::Agent(..))))
        .flat_map(|l| l.left.iter())
        .collect();
    let claude = agent_segs
        .iter()
        .position(|s| s.text == "claude")
        .expect("a claude row");
    assert_eq!(agent_segs[claude - 1].text, "C ");
    assert_eq!(
        agent_segs[claude - 1].tone,
        Tone::Color(tde_core::Color::Ansi(1))
    );
    // Another agent: the agent kind's glyph, muted (no color given).
    let other = agent_segs
        .iter()
        .position(|s| s.text != "claude" && ["opencode", "pi", "hermes"].contains(&s.text.as_str()))
        .expect("another agent");
    assert_eq!(agent_segs[other - 1].text, "A ");
    assert_eq!(agent_segs[other - 1].tone, Tone::Muted);
}

/// Story tde-nav-density: the cursor's line, and how many lines its row takes.
fn cursor_lines(n: &Nav, lines: &[NavLine]) -> (usize, usize) {
    let key = n.cursor().cloned();
    let at = lines
        .iter()
        .position(|l| l.key == key)
        .expect("the cursor's line");
    let tall = lines.iter().filter(|l| l.key == key).count();
    (at, tall)
}

/// Story tde-nav-density, single-child folders: a project with one worktree's
/// session and none of its own name has no heading row; the session says whose it
/// is on its own row, in both forms.
#[test]
fn a_projects_lone_worktree_joins_its_name_on_one_row() {
    for dense in [true, false] {
        let mut n = nav().with_dense(dense);
        let text = screen(&mut n, 50, 60);
        for name in [
            "api-docs-sync",
            "api-refactor",
            "api-gateway-tests",
            "api-ios-build",
        ] {
            assert!(
                text.contains(&format!("api ⑂ {name}")),
                "{name}, dense {dense}:\n{text}"
            );
        }
        assert!(!text.contains("▣ api"), "dense {dense}:\n{text}");
    }
}

/// A joined row's `project ⑂` is parent context, muted like the headers above it;
/// the session's own name keeps the row's tone, in both forms. Where the project
/// gives way (`⑂ api-docs-sync`), the name is still the row's.
#[test]
fn a_joined_rows_project_is_muted_and_its_name_is_not() {
    for dense in [true, false] {
        let n = nav().with_dense(dense);
        let row = line_of(&n, &LineKey::Block(ItemId::new(DOCS)), 50);
        let tones: Vec<(&str, Tone)> = row.left.iter().map(|s| (s.text.as_str(), s.tone)).collect();
        assert!(
            tones.contains(&("api ⑂ ", Tone::Muted)),
            "dense {dense}: {tones:?}"
        );
        assert!(
            tones.contains(&("api-docs-sync", Tone::Plain)),
            "dense {dense}: {tones:?}"
        );
        let row = line_of(&n, &LineKey::Block(ItemId::new(DOCS)), 22);
        assert!(
            row.left
                .iter()
                .any(|s| s.text == "⑂ api-docs-sync" && s.tone == Tone::Plain),
            "dense {dense}: {:?}",
            row.left
        );
    }
}

/// Story tde-nav-density, alignment: a project's heading starts its name in the
/// column its sibling sessions' names start in, in both forms; its sessions sit
/// one level (two columns) further in.
#[test]
fn a_headings_name_lines_up_with_its_sibling_sessions_names() {
    for dense in [true, false] {
        let n = nav().with_dense(dense);
        let w = 38;
        let lines = layout(&n, IconSet::Unicode, w);
        let body = |want: &str| {
            lines
                .iter()
                .map(|l| l.body(w))
                .find(|b| b.contains(want))
                .unwrap_or_else(|| panic!("no {want}"))
        };
        // Columns, not bytes: the glyphs are wider in UTF-8 than on screen.
        let col = |line: &str, word: &str| line[..line.find(word).expect("word")].width();
        let heading = body("▣ tools");
        let tools = col(&heading, "tools");
        // A sibling of the heading under host-b: api-refactor's row, joined.
        let joined = body("api ⑂ api-refactor");
        assert_eq!(
            col(&joined, "api ⑂"),
            tools,
            "dense {dense}:\n{heading}\n{joined}"
        );
        // web under host-a: the same depth, the same column.
        let web = body(" web ");
        assert_eq!(col(&web, "web"), tools, "dense {dense}");
        let child = body("⑂ tools-lint");
        assert_eq!(
            col(&child, "⑂ tools-lint"),
            tools + 2,
            "dense {dense}:\n{heading}\n{child}"
        );
    }
}

/// Story tde-nav-density, headings are not items: whatever the lens, every block
/// the walk meets is a cursor stop, and a heading line has no key, click target or
/// fold glyph.
#[test]
fn a_heading_is_never_an_item() {
    for lens in Lens::builtins().into_iter().map(|l| l.name) {
        let mut n = nav().with_dense(true);
        if n.set_lens(&lens).is_err() {
            continue;
        }
        let mut walked = 0;
        n.visit_open(&mut |_| walked += 1);
        let stops = n
            .keys_in_order()
            .iter()
            .filter(|k| matches!(k, LineKey::Block(_)))
            .count();
        assert_eq!(walked, stops, "{lens}");
        for l in layout(&n, IconSet::Unicode, 38) {
            if l.left.iter().any(|s| s.text == "▣ ") {
                assert!(
                    l.key.is_none() && l.hit.is_none() && l.spots.is_empty(),
                    "{lens}: {l:?}"
                );
                assert!(!l.body(38).contains('▾') && !l.body(38).contains('▸'));
            }
        }
    }
    // The heading's name is no block's: tools' blocks are its two sessions.
    let n = nav();
    let mut under = Vec::new();
    visit(&n.model().groups, &mut |b| {
        if b.nest.heading() == Some("tools") {
            under.push((b.name.clone(), b.session));
        }
    });
    assert_eq!(
        under,
        [("tools".to_owned(), true), ("tools-lint".to_owned(), true)]
    );
}

/// Story tde-nav-density, filter keeps parents: a match on a worktree's session
/// shows its project's heading over it, a label the cursor never lands on; a
/// match on the project's name shows its sessions.
#[test]
fn a_filter_keeps_the_heading_of_a_matched_worktree() {
    let mut n = nav();
    n.key(Key::Char('/'));
    for c in "lint".chars() {
        n.key(Key::Char(c));
    }
    n.key(Key::Enter);
    let lines = layout(&n, IconSet::Unicode, 38);
    let text: Vec<String> = lines.iter().map(|l| l.body(38)).collect();
    let lint = text
        .iter()
        .position(|l| l.contains("⑂ tools-lint"))
        .expect("the match");
    assert!(text[lint - 1].contains("▣ tools"), "{text:#?}");
    assert!(lines[lint - 1].key.is_none(), "a label");
    assert!(text[lint - 2].contains("HOST-B"), "{text:#?}");
    assert!(!text.iter().any(|l| l.contains("  tools  ")), "{text:#?}");
    assert_eq!(
        n.keys_in_order()
            .iter()
            .filter(|k| !matches!(k, LineKey::Group(_)))
            .count(),
        1,
        "the match is the only row"
    );
    // The project's own name: both its sessions, under its heading.
    let mut n = nav().with_dense(true);
    n.key(Key::Char('/'));
    for c in "tools".chars() {
        n.key(Key::Char(c));
    }
    n.key(Key::Enter);
    let text = screen(&mut n, 38, 20);
    assert!(text.contains("▣ tools"), "{text}");
    assert!(
        text.contains("  tools  ") && text.contains("⑂ tools-lint"),
        "{text}"
    );
}

/// Story tde-nav-density, layout width: in a layout's narrow nav (the project
/// lens, condensed) a session's name keeps its room; what is beside it gives way
/// first: the agent's program, then the host's name after its sign (to its end,
/// `⋯ …t-c`), then the sign.
#[test]
fn a_layouts_narrow_nav_keeps_the_session_names_whole() {
    let mut n = nav().with_dense(true);
    n.set_lens("repo-worktree").expect("lens");
    let text = screen(&mut n, 32, 40);
    for name in [
        "api-refactor",
        "api-docs-sync",
        "api-gateway-tests",
        "api-ios-build",
    ] {
        let row = text
            .lines()
            .find(|l| l.contains(name))
            .unwrap_or_else(|| panic!("`{name}` cut:\n{text}"));
        // Whole: a host's shortened hint may carry a `…`, the name never does.
        assert!(row.contains(&format!("{name} ")), "{row}\n{text}");
    }
    // Wide enough, the host says where a cached row is.
    let wide = screen(&mut n, 50, 40);
    assert!(wide.contains("⋯ host-c"), "{wide}");
    assert!(wide.contains("✗ host-d"), "{wide}");
    // Never a lone sign where `…` and one character fit (layout-dev-120 showed
    // a lone `⋯`): narrower, the host keeps its end in one form, always led by
    // `…`, which tells host-c from host-d.
    let row = |w: usize, name: &str| {
        layout(&n, IconSet::Unicode, w)
            .iter()
            .map(|l| l.body(w))
            .find(|b| b.contains(name))
            .expect("the row")
    };
    for (w, gateway, ios) in [
        (35, "⋯ …st-c ", "✗ host-d "),
        (33, "⋯ …-c ", "✗ host-d "),
        (32, "  ⋯ …c ", "✗ host-d "),
        // Where it is needed, the space before the sign gives way.
        (31, "tests ⋯ …c ", "✗ …st-d "),
        // The layout's nav (layout-dev-120): no room for `…c` beside the longest
        // name, so the last resort, its host's last character against the sign.
        (30, "tests  ⋯c ", "✗ …t-d "),
        (29, "tests ⋯c ", "✗ …-d "),
        // The name whole and no room for a sign: the mark goes, never the name.
        (27, "tests   4m", "build ✗ …d "),
    ] {
        assert!(
            row(w, "api-gateway-tests").contains(gateway),
            "{w}: {}",
            row(w, "gateway")
        );
        assert!(
            row(w, "api-ios-build").contains(ios),
            "{w}: {}",
            row(w, "ios-build")
        );
    }
    // Narrower still, the shorter name keeps `✗d` beside it.
    assert!(
        row(25, "api-ios-build").contains("build ✗d "),
        "{}",
        row(25, "ios-build")
    );
}

/// No condensed row ends in a lone loading or down sign (story criterion 3): at
/// the layout nav's width (layout-dev-120 and -180 draw it 30 columns wide) and at
/// every width where the sign shows, the host's hint is beside it.
#[test]
fn no_condensed_row_shows_a_lone_host_sign() {
    let mut n = nav().with_dense(true);
    n.set_lens("repo-worktree").expect("lens");
    let mut signs = 0;
    for w in 20..60 {
        for l in layout(&n, IconSet::Unicode, w) {
            for s in &l.right {
                let t = s.text.trim();
                for sign in ["⋯", "✗"] {
                    if let Some(rest) = t.strip_prefix(sign) {
                        signs += usize::from(w == 30);
                        assert!(!rest.trim().is_empty(), "{w}: a lone {sign}: {}", l.body(w));
                    }
                }
            }
        }
    }
    assert_eq!(
        signs, 2,
        "both cached rows carry a sign at the layout's width"
    );
}

/// A host's hint in the columns a row has left: its whole first label, else its
/// longest end that fits after a `…`, else nothing; the row then sets the host's
/// last character against its sign.
#[test]
fn a_hosts_hint_keeps_its_end() {
    use super::host_hint;
    assert_eq!(host_hint("my-host.example", 10).as_deref(), Some("my-host"));
    assert_eq!(host_hint("host-c", 6).as_deref(), Some("host-c"));
    assert_eq!(host_hint("host-c", 4).as_deref(), Some("…t-c"));
    assert_eq!(host_hint("host-c", 2).as_deref(), Some("…c"));
    assert_eq!(host_hint("build-01", 4).as_deref(), Some("…-01"));
    assert_eq!(host_hint("devbox", 3).as_deref(), Some("…ox"));
    // One form: never a bare end, which reads as a key.
    assert_eq!(host_hint("host-c", 1), None);
    assert_eq!(host_hint("host-c", 0), None);
    // Under that, the ladder's last resort: the last character, set against the
    // sign (`⋯c`).
    assert_eq!(super::host_end("host-c").as_deref(), Some("c"));
    assert_eq!(super::host_end("my-host.example").as_deref(), Some("t"));
}

/// Story tde-nav-density, sticky context: every line knows the rows it is under,
/// and the breadcrumb shows them when the list is scrolled past them.
#[test]
fn every_line_knows_its_parents_for_the_breadcrumb() {
    let n = nav();
    let lines = layout(&n, IconSet::Unicode, 38);
    let find = |pred: &dyn Fn(&NavLine) -> bool| lines.iter().position(pred).expect("a line");
    let agent =
        find(&|l: &NavLine| l.key == Some(LineKey::Agent(id(REFACTOR), id(REFACTOR_AGENT))));
    assert_eq!(lines[agent].parents, ["HOST-B", "api", "api-refactor"]);
    // The card under it: its agent too, so a breadcrumb over a card says whose.
    assert_eq!(
        lines[agent + 1].parents,
        ["HOST-B", "api", "api-refactor", "claude"]
    );
    // A session named like its project: the session once, then the agent.
    let web_card = find(&|l: &NavLine| {
        l.key == Some(LineKey::Agent(id(WEB), id(WEB_AGENT))) && l.label.is_none()
    });
    assert_eq!(lines[web_card].parents, ["HOST-A", "web", "claude"]);
    // The block's own head: its host and project, not itself.
    let head = find(&|l: &NavLine| l.key == Some(LineKey::Block(id(REFACTOR))));
    assert_eq!(lines[head].parents, ["HOST-B", "api"]);
    // Under a heading: the heading's project.
    let lint = find(&|l: &NavLine| l.body(38).contains("⑂ tools-lint"));
    assert_eq!(lines[lint].parents, ["HOST-B", "tools"]);
    assert_eq!(lines[lint - 2].parents, ["HOST-B"], "the heading's");
    // A root's own header has none: nothing to pin over it.
    let root = find(&|l: &NavLine| l.body(38).contains("HOST-B"));
    assert!(lines[root].parents.is_empty());
    assert_eq!(crumb(&lines, root), None);
    assert_eq!(
        crumb(&lines, 0),
        None,
        "at the top, nothing is scrolled off"
    );
    assert_eq!(
        crumb(&lines, agent),
        Some(
            ["HOST-B", "api", "api-refactor"]
                .map(str::to_owned)
                .as_slice()
        )
    );
    // Led by `↑`, so it does not read as the lens line; cut from the left: the
    // nearest parent stays whole.
    let c = crumb_line(&lines[agent].parents, 16).text(16);
    assert!(c.starts_with("↑ …") && c.ends_with("api-refactor"), "{c}");
    assert!(c.width() <= 16, "{c}");
    assert_eq!(
        crumb_line(&lines[agent].parents, 40).text(40).trim_end(),
        "↑ HOST-B › api › api-refactor"
    );
}

/// Story tde-nav-density, sticky context: the breadcrumb takes the body's first
/// row and nothing more. The cursor's row stays on screen under it, the scroll is
/// clamped to the rows left, and paging steps by the rows that show lines.
#[test]
fn the_breadcrumb_takes_one_row_and_keeps_the_cursor_in_view() {
    let mut n = nav();
    on_agent(&mut n, REFACTOR, REFACTOR_AGENT);
    let mut lines = layout(&n, IconSet::Unicode, 38);
    lines.insert(0, NavLine::default());
    let (at, tall) = cursor_lines(&n, &lines);
    // Not scrolled: no breadcrumb, every row shows lines.
    let mut top = n.clone();
    top.cursor = None;
    assert_eq!(top.window(&lines, None, 1, 10), (None, 10));
    assert_eq!(top.scroll(), 0);
    // Scrolled to the agent: when the first line's parents are scrolled off, they
    // go on top and one row fewer shows lines, the agent's row (and its card)
    // whole among them. When the first line is a root's header or the blank over
    // it, nothing is pinned and every row shows lines.
    let mut pinned = 0;
    for rows in 5..16 {
        let mut plain = n.clone();
        plain.follow(Some(at), tall, rows);
        plain.clamp_scroll(lines.len(), rows);
        let mut m = n.clone();
        let (c, shown) = m.window(&lines, Some(at), tall, rows);
        let s = m.scroll();
        assert_eq!(c.as_deref(), crumb(&lines, s), "{rows}");
        if c.is_some() {
            pinned += 1;
            assert_eq!(shown, rows - 1, "{rows}");
        } else {
            assert_eq!(shown, rows, "{rows}");
        }
        assert!(
            at >= s && at + tall <= s + shown,
            "{rows}: {at}+{tall} in {s}..+{shown}"
        );
        // The scroll moves by at most the one row the breadcrumb took.
        assert!(s - plain.scroll() <= 1, "{rows}: {s} vs {}", plain.scroll());
    }
    assert!(pinned > 3, "{pinned}");
    // Scrolled to the bottom: clamped to what the rows under the breadcrumb hold.
    let mut m = n.clone();
    let last = lines.len() - 1;
    let (c, shown) = m.window(&lines, Some(last), 1, 8);
    assert!(c.is_some());
    assert_eq!(
        m.scroll() + shown,
        lines.len(),
        "the last line on the last row"
    );
    // Too short to give a row away.
    let mut m = n.clone();
    assert_eq!(m.window(&lines, Some(at), 1, 1).0, None);
}

/// Story tde-nav-density, sticky context as drawn: scrolled into host-b's
/// blocked agent, the body's first row is the breadcrumb, dim and no cursor stop;
/// the cursor's row shows under it, and paging uses the rows that show lines.
#[test]
fn a_scrolled_nav_pins_the_breadcrumb_on_its_first_body_row() {
    let mut n = nav();
    on_agent(&mut n, REFACTOR, REFACTOR_AGENT);
    let h = 16_u16;
    let text = screen(&mut n, 42, h);
    let rows: Vec<&str> = text.lines().collect();
    // Row 0 is the frame, row 1 the lens line: row 2 is the breadcrumb.
    assert!(rows[2].contains(" › "), "{text}");
    assert!(rows[2].starts_with("│ ↑ HOST-"), "{text}");
    assert!(!rows[2].contains('▌'), "not a cursor stop:\n{text}");
    assert!(
        rows.iter()
            .skip(3)
            .any(|r| r.contains('▌') && r.contains("claude")),
        "the cursor's row under it:\n{text}"
    );
    // A click on the breadcrumb's row hits nothing.
    assert!(n.hits.iter().all(|(y, ..)| *y != 2), "{:?}", n.hits);
    // Paging steps by the rows of lines: the body less the mode line, the lens
    // line, the frame, the `↓ more` row and the breadcrumb.
    let body = usize::from(h) - 2 - 1 - 1;
    assert_eq!(n.rows, body - 2, "{text}");
    // The breadcrumb names the first line's parents, as the model says.
    let mut lines = layout(&n, IconSet::Unicode, 38);
    lines.insert(0, NavLine::default());
    let parents = crumb(&lines, n.scroll()).expect("scrolled off").join(" › ");
    assert!(rows[2].contains(&parents), "{parents}\n{text}");
}

/// Story tde-nav-density, gate review: wherever the cursor is and however tall
/// the body, the window never shows past the list's last line, and the cursor's
/// row shows. Where the second pass lands on a line with nothing to pin, the
/// scroll is clamped to every row: no blank row under the last line.
#[test]
fn the_window_never_leaves_a_blank_row_under_the_last_line() {
    let mut n = nav();
    on_agent(&mut n, REFACTOR, REFACTOR_AGENT);
    let mut lines = layout(&n, IconSet::Unicode, 38);
    lines.insert(0, NavLine::default());
    let len = lines.len();
    let mut unpinned_at_end = 0;
    for at in 0..len {
        for rows in 2..len {
            let mut m = n.clone();
            let (c, shown) = m.window(&lines, Some(at), 1, rows);
            let s = m.scroll();
            assert_eq!(shown, rows - usize::from(c.is_some()), "{at} {rows}");
            assert!(s + shown <= len, "{at} {rows}: past the end");
            assert!(at >= s && at < s + shown, "{at} {rows}: cursor off");
            // A pinned breadcrumb is the top line's parents. (Re-clamped at the
            // list's end, the top line may be the last of the group over a root's
            // header with nothing pinned: the list fills every row instead.)
            if c.is_some() {
                assert_eq!(c.as_deref(), crumb(&lines, s), "{at} {rows}");
            }
            if at == len - 1 && c.is_none() && s > 0 {
                unpinned_at_end += 1;
                assert_eq!(s + shown, len, "{rows}: a blank last row");
            }
        }
    }
    assert!(unpinned_at_end > 0, "a case with nothing to pin at the end");
}

/// The float's header draws an agent's glyph as the nav's row does: its program's
/// glyph in its program's color (claude's orange), not every agent's grey.
#[test]
fn the_peek_headers_agent_glyph_is_the_nav_rows() {
    let mut n = nav();
    on_agent(&mut n, DOCS, DOCS_AGENT);
    let row = line_of(
        &n,
        &LineKey::Agent(ItemId::new(DOCS), ItemId::new(DOCS_AGENT)),
        42,
    );
    let program = n.agent_at_cursor().expect("agent").1.program.clone();
    let (glyph, color) = Glyphs::from(IconSet::Unicode).named_agent_mark(&program);
    assert!(color.is_some(), "{program} has a color of its own");
    let mark = |segs: &[Seg]| {
        segs.iter()
            .find(|s| s.text.trim() == glyph)
            .map(|s| s.tone)
            .unwrap_or_else(|| panic!("{glyph} in {segs:?}"))
    };
    let want = mark(&row.left);
    assert_eq!(want, crate::nav::mark_tone(color));
    let spot = n.peek_spot().expect("spot");
    let head = crate::peek::head_lines(&spot.head, IconSet::Unicode, None, 60);
    assert_eq!(mark(&head[0].left), want, "{:?}", head[0].left);
}

/// The lineage lens on the sample's spawns: both profiles, so billing-fix shows.
fn lineage_nav() -> Nav {
    let graph = Graph::build(Fake::nav().snapshot().expect("snapshot")).expect("valid model");
    let spawned_by = tde_core::spawn::resolve(
        &graph,
        &tde_core::HostId::new("host-a"),
        &tde_adapters::fake::sample_spawns(),
        &BTreeMap::new(),
        &BTreeMap::new(),
    );
    let mut n = Nav::new(Lenses::default(), "lineage", FAKE_NOW);
    n.set_data(NavData {
        graph,
        spawned_by,
        ..NavData::default()
    });
    n
}

fn shown_names(n: &Nav) -> Vec<String> {
    layout(n, IconSet::Unicode, 60)
        .iter()
        .map(|l| l.text(60))
        .collect()
}

/// A block with a spawn chain under it opens by default so the chain shows, and
/// folding it hides the whole chain below it: its lines and its cursor stops.
#[test]
fn folding_a_lineage_node_hides_what_it_spawned() {
    let mut n = lineage_nav();
    let has = |n: &Nav, name: &str| {
        shown_names(n)
            .iter()
            .any(|l| l.split_whitespace().any(|w| w == name))
    };
    let infra = n
        .model
        .groups
        .iter()
        .flat_map(|g| &g.blocks)
        .find(|b| b.name == "infra")
        .expect("infra")
        .clone();
    assert!(infra.spawned, "billing-fix follows it");
    assert!(n.open(&infra), "open by default, though it runs no agent");
    assert!(has(&n, "billing-fix"));
    let stop = LineKey::Block(infra.id.clone());
    assert!(n.keys_in_order().contains(&stop));
    let bill_stops = |n: &Nav| {
        n.keys_in_order()
            .iter()
            .filter(|k| matches!(k, LineKey::Block(id) if id.as_str().ends_with("/billing-fix")))
            .count()
    };
    assert_eq!(bill_stops(&n), 1);

    n.cursor = Some(stop);
    n.key(Key::Char('h'));
    assert!(!n.open(&infra), "folded");
    assert!(has(&n, "infra"), "the folded node itself stays");
    assert!(!has(&n, "billing-fix"), "{:#?}", shown_names(&n));
    assert_eq!(bill_stops(&n), 0, "no cursor stop under a fold");
    // Unfolded again, the chain is back.
    n.key(Key::Char('l'));
    assert!(has(&n, "billing-fix"));
}

/// A long inferred name is cut before its `~`: the mark survives at the
/// sidebar's 42 columns, at every depth of the tree.
#[test]
fn an_inferred_mark_survives_a_cut_name() {
    let mut n = lineage_nav();
    let long = "a-very-long-session-name-that-cannot-fit-the-sidebar";
    for g in &mut n.model.groups {
        for b in &mut g.blocks {
            if b.name == "cli" {
                assert!(b.inferred, "the sample infers cli");
                b.name = long.to_owned();
            }
        }
    }
    for w in [42, 34, 28] {
        let lines = layout(&n, IconSet::Unicode, w);
        let line = lines
            .iter()
            .find(|l| l.left.iter().any(|s| s.text.starts_with("a-very")))
            .unwrap_or_else(|| panic!("no row at {w}"));
        let text = line.text(w);
        assert!(text.width() <= w, "{text}");
        assert!(text.trim_end().ends_with(" ~"), "at {w}: {text:?}");
        assert!(!text.contains(long), "cut at {w}: {text:?}");
        let mark = line.left.last().expect("segments");
        assert_eq!((mark.text.as_str(), mark.tone), (" ~", Tone::Muted));
    }
}

#[test]
fn run_on_the_command_line_asks_for_the_action_on_the_cursors_row() {
    let mut n = nav().with_actions(vec![("lazygit".to_owned(), "lazygit".to_owned())]);
    assert!(
        n.cmd_ctx()
            .actions
            .iter()
            .any(|(name, _)| name == "lazygit"),
        "completes the actions"
    );
    for k in ":run lazygit".chars() {
        n.key(Key::Char(k));
    }
    match n.key(Key::Enter) {
        NavOutcome::Run(NavRequest::Run { name, target }) => {
            assert_eq!(name, "lazygit");
            assert!(!target.id.as_str().is_empty());
        }
        other => panic!("{other:?}"),
    }
    for k in ":run".chars() {
        n.key(Key::Char(k));
    }
    assert!(matches!(n.key(Key::Enter), NavOutcome::Continue));
    assert!(n.status().is_some_and(|s| s.contains("which action")));
}

#[test]
fn a_nav_key_of_yours_runs_the_action_on_the_row_before_the_nav_keys() {
    let config = tde_core::Config::parse(
        "actions:\n  - name: lazygit\n    run: lazygit\nkeys:\n  nav:\n    j: lazygit\n    M-g: lazygit\n",
        std::path::Path::new("/path/to/config.yaml"),
    )
    .expect("valid");
    let keys = NavKeys::from_config(&config.keys)
        .expect("keys")
        .with_actions(vec![(Key::Char('j'), "lazygit".to_owned())]);
    // keys.nav names it, so j is no longer the nav's down.
    assert_eq!(keys.action(Key::Char('j')), None);
    assert_eq!(keys.action(Key::Down), Some(NavAction::Down));
    let mut n = nav().with_keys(keys);
    match n.key(Key::Char('j')) {
        NavOutcome::Run(NavRequest::Run { name, target }) => {
            assert_eq!(name, "lazygit");
            assert!(!target.id.as_str().is_empty());
        }
        other => panic!("{other:?}"),
    }
    let help: Vec<String> = crate::nav_view::help_lines(&n)
        .iter()
        .map(|l| l.text(60))
        .collect();
    assert!(
        help.iter()
            .any(|l| l.contains("j") && l.contains("run lazygit")),
        "{help:?}"
    );
}

#[test]
fn a_nav_bind_on_a_nav_key_needs_an_override() {
    // Refused when the config loads, with its line and column.
    let parse = |extra: &str| {
        tde_core::Config::parse(
            &format!(
                "actions:\n  - name: lazygit\n    run: lazygit\n    bind: [{{key: o, scope: nav{extra}}}]\n"
            ),
            std::path::Path::new("/path/to/config.yaml"),
        )
    };
    let err = parse("").expect_err("o is nav:go").to_string();
    assert!(
        err.contains("config.yaml:4:") && err.contains("nav:go"),
        "{err}"
    );
    let c = parse(", override: true").expect("an override takes it");
    assert!(crate::custom::bindings(&c).is_ok());
    // `]` starts `]a`.
    let err = tde_core::Config::parse(
        "actions:\n  - name: lazygit\n    run: lazygit\n    bind: [{key: ']', scope: nav}]\n",
        std::path::Path::new("/path/to/config.yaml"),
    )
    .expect_err("]a")
    .to_string();
    assert!(err.contains("]a"), "{err}");
}

/// The nav's default keys and tde-core's copy, which the config is checked against
/// when it loads, hold the same keys for the same actions.
#[test]
fn the_nav_s_default_keys_are_the_ones_tde_core_checks_binds_against() {
    use tde_core::custom_actions::binds::defaults::{NAV, NAV_CHORDS};
    let one = |spec: &str| match tde_core::keys::parse_keys(spec).as_deref() {
        Ok([k]) => *k,
        other => panic!("{spec}: {other:?}"),
    };
    let keys = NavKeys::default();
    for k in crate::keys::every_key() {
        let core = NAV.iter().find(|(spec, _)| one(spec) == k).map(|(_, n)| *n);
        assert_eq!(keys.action(k).map(NavAction::name), core, "{k}");
    }
    let chords: Vec<(Key, Key, &str)> = keys
        .chords
        .iter()
        .map(|(f, s, a)| (*f, *s, a.name()))
        .collect();
    let core: Vec<(Key, Key, &str)> = NAV_CHORDS
        .iter()
        .map(|(f, s, n)| (one(f), one(s), *n))
        .collect();
    assert_eq!(chords, core);
}

fn review_on_docs() -> Suggestion {
    Suggestion {
        action: "review".to_owned(),
        event: tde_core::custom_actions::Event::AgentDone,
        at: FAKE_NOW - 60,
        key: "tmux:%3".to_owned(),
        target: ItemId::new(DOCS_AGENT),
        shown: "api-docs-sync".to_owned(),
        auto: false,
    }
}

#[test]
fn bang_runs_the_suggested_action_on_its_own_row_and_the_cursor_stays() {
    let mut n = nav();
    assert!(matches!(n.key(Key::Char('!')), NavOutcome::Continue));
    assert_eq!(n.status(), Some("nothing suggested"));
    let mut d = data();
    d.suggestions = vec![review_on_docs()];
    n.set_data(d);
    on_agent(&mut n, WEB, WEB_AGENT);
    let before = n.cursor.clone();
    let NavOutcome::Run(req) = n.key(Key::Char('!')) else {
        panic!("runs the suggestion");
    };
    let NavRequest::Suggested(s) = &req else {
        panic!("{req:?}");
    };
    assert_eq!(
        s.target.as_str(),
        DOCS_AGENT,
        "its own row, not the cursor's"
    );
    assert_eq!(n.cursor, before, "no focus change");
    n.finish(&req, Ok(()));
    assert_eq!(n.status(), Some("opening review on api-docs-sync"));
    assert!(n.suggestion().is_none(), "acted on: gone at once");
}

#[test]
fn the_footer_offers_the_suggestion_first() {
    let mut n = nav();
    let mut d = data();
    d.suggestions = vec![review_on_docs()];
    n.set_data(d);
    let line = mode_line(&n, 60);
    let text: String = line.right.iter().map(|s| s.text.as_str()).collect();
    assert!(text.starts_with("! review api-docs-sync"), "{text:?}");
}

fn type_in(n: &mut Nav, text: &str) {
    for c in text.chars() {
        assert_eq!(
            n.key(Key::Char(c)),
            NavOutcome::Continue,
            "nothing runs while typing"
        );
    }
}

/// `R` opens a line filled with the session's name, renamed on `⏎` and never
/// before; `esc` renames nothing, and an empty name is refused with the line kept.
#[test]
fn capital_r_renames_a_session_in_place_and_esc_or_an_empty_name_renames_nothing() {
    let mut n = nav();
    n.cursor = Some(LineKey::Block(id(WEB)));
    assert_eq!(n.key(Key::Char('R')), NavOutcome::Continue);
    assert!(
        matches!(n.input(), Some(Input::Rename { text, of: Renaming::Session, .. }) if text == "web"),
        "{:?}",
        n.input()
    );
    let text = screen(&mut n, 50, 30);
    assert!(text.contains("rename session › web"), "{text}");
    assert!(text.contains("⏎ rename"), "{text}");
    type_in(&mut n, "-v2");
    match n.key(Key::Enter) {
        NavOutcome::Run(NavRequest::Rename { target, of, name }) => {
            assert_eq!(target.id, id(WEB));
            assert_eq!(of, Renaming::Session);
            assert_eq!(name, "web-v2");
        }
        other => panic!("{other:?}"),
    }
    assert!(n.input().is_none());
    // Esc: nothing renamed.
    n.key(Key::Char('R'));
    type_in(&mut n, "x");
    assert_eq!(n.key(Key::Esc), NavOutcome::Continue);
    assert!(n.input().is_none());
    assert_eq!(n.status(), Some("rename cancelled: nothing renamed"));
    // Empty, or only spaces: refused, and the line stays open to type a name.
    n.key(Key::Char('R'));
    n.key(Key::Ctrl('u'));
    type_in(&mut n, "  ");
    assert_eq!(n.key(Key::Enter), NavOutcome::Continue);
    assert!(
        n.status().is_some_and(|s| s.contains("cannot be empty")),
        "{:?}",
        n.status()
    );
    assert!(matches!(n.input(), Some(Input::Rename { .. })));
    // A pasted name is one line: its newline never renames or sends.
    n.paste(" new\nname");
    match n.key(Key::Enter) {
        NavOutcome::Run(NavRequest::Rename { name, .. }) => assert_eq!(name, "new name"),
        other => panic!("{other:?}"),
    }
}

/// A pane row renames the pane where its name lives (a Rex block, a tmux window),
/// begun from the name the multiplexer gives it, which the row shows.
#[test]
fn a_pane_row_renames_its_window_or_block_and_shows_the_name_it_has() {
    let infra = id("session:host-a:tmux/infra");
    let pane = id("pane:host-a:%4");
    let mut items = Fake::nav().snapshot().expect("snapshot");
    for i in items.iter_mut().filter(|i| i.id == pane) {
        i.name = "deploy logs".to_owned();
    }
    let mut n = Nav::new(Lenses::default(), "host-project", FAKE_NOW);
    n.set_data(NavData {
        graph: Graph::build(items)
            .expect("valid model")
            .view(ProfileFilter::only(tde_core::Profile::Personal)),
        ..NavData::default()
    });
    n.folds.insert(infra.clone(), true);
    n.cursor = Some(LineKey::Pane(infra.clone(), pane.clone()));
    let row = lines_of(&n, &LineKey::Pane(infra, pane.clone()), 50);
    let row = text_of(&row[0]);
    assert!(row.contains("deploy logs · "), "{row}");
    n.key(Key::Char('R'));
    assert!(
        matches!(n.input(), Some(Input::Rename { text, of: Renaming::Pane { lives: PaneName::Window(1) }, .. }) if text == "deploy logs"),
        "{:?}",
        n.input()
    );
    n.key(Key::Ctrl('u'));
    type_in(&mut n, "a;b $(x)");
    match n.key(Key::Enter) {
        NavOutcome::Run(NavRequest::Rename { target, of, name }) => {
            assert_eq!(target.id, pane);
            assert_eq!(of.noun(), "window", "tmux names the window, not the pane");
            assert_eq!(name, "a;b $(x)", "passed on as typed: one argument");
        }
        other => panic!("{other:?}"),
    }
}

/// A pane's name shows only when it says more than what the pane runs: a tmux
/// window follows its program's name until someone names it.
#[test]
fn a_panes_name_shows_only_when_it_is_not_its_program() {
    let pane = |name: Option<&str>| PaneInfo {
        id: id("pane:host-a:%4"),
        window: None,
        command: Some("nvim".to_owned()),
        name: name.map(str::to_owned),
        state: None,
        agent: None,
        gone: false,
    };
    assert_eq!(pane_name(&pane(Some("nvim")), "fish nvim"), None);
    assert_eq!(pane_name(&pane(Some("Fish")), "fish nvim"), None);
    assert_eq!(pane_name(&pane(Some(" ")), "nvim"), None);
    assert_eq!(pane_name(&pane(None), "nvim"), None);
    assert_eq!(pane_name(&pane(Some("notes")), "fish nvim"), Some("notes"));
}

/// Claude Code's row is renamed in the agent, as `/rename`, only while it is idle
/// at its prompt: a busy or asking agent says why and opens no line. Other agents,
/// headings and unreachable hosts say why too.
#[test]
fn an_agent_is_renamed_only_when_idle_and_other_rows_say_why_not() {
    let mut n = nav();
    // api-docs-sync's claude is done with its turn: at its prompt.
    on_agent(&mut n, DOCS, DOCS_AGENT);
    n.key(Key::Char('R'));
    assert!(
        matches!(
            n.input(),
            Some(Input::Rename {
                of: Renaming::Agent { .. },
                ..
            })
        ),
        "{:?}",
        n.input()
    );
    // Where the name goes, drawn over the line while it is open, whatever is
    // typed: the status line clears on every key, this does not.
    assert_eq!(
        n.renaming_to(),
        Some("types /rename into claude in api-docs-sync")
    );
    assert!(screen(&mut n, 50, 30).contains("types /rename into claude in api-docs-sync"));
    // Which agent, where there is room; the verb from 40 columns; the noun alone
    // in the default 34-column nav.
    assert!(screen(&mut n, 80, 30).contains("rename claude in api-docs-sync › "));
    assert!(screen(&mut n, 50, 30).contains("rename claude › "));
    assert!(
        input_text(&n, 38).starts_with("rename claude › "),
        "{}",
        input_text(&n, 38)
    );
    assert!(
        input_text(&n, 30).starts_with("claude › "),
        "{}",
        input_text(&n, 30)
    );
    type_in(&mut n, "docs sync");
    match n.key(Key::Enter) {
        NavOutcome::Run(NavRequest::Rename { target, of, name }) => {
            assert_eq!(target.id, id("pane:host-a:%3"), "typed into its pane");
            assert_eq!(
                of,
                Renaming::Agent {
                    agent: id(DOCS_AGENT),
                    program: "claude".to_owned(),
                    session: "api-docs-sync".to_owned(),
                }
            );
            assert_eq!(name, "docs sync");
        }
        other => panic!("{other:?}"),
    }
    // Blocked on a question: no line, and why.
    on_agent(&mut n, WEB, WEB_AGENT);
    n.key(Key::Char('R'));
    assert!(n.input().is_none());
    assert!(
        n.status().is_some_and(|s| s.contains("asking something")),
        "{:?}",
        n.status()
    );
    // Working: busy, try later.
    on_agent(&mut n, SILENT_BLOCK, "agent:host-a:%11");
    n.key(Key::Char('R'));
    assert!(n.input().is_none());
    assert!(
        n.status().is_some_and(|s| s.contains("try later")),
        "{:?}",
        n.status()
    );
    // A heading has no name of its own here.
    let heading = layout(&n, IconSet::Unicode, 50)
        .into_iter()
        .filter_map(|l| l.key)
        .find(|k| matches!(k, LineKey::Group(_)))
        .expect("a heading");
    n.cursor = Some(heading);
    n.key(Key::Char('R'));
    assert!(n.input().is_none());
    assert!(
        n.status().is_some_and(|s| s.contains("heading")),
        "{:?}",
        n.status()
    );
}

/// The agent went busy while its new name was typed: `⏎` renames nothing.
#[test]
fn an_agent_that_turned_busy_while_its_name_was_typed_is_not_typed_into() {
    let mut n = nav();
    on_agent(&mut n, DOCS, DOCS_AGENT);
    n.key(Key::Char('R'));
    type_in(&mut n, "docs");
    let mut d = data();
    let docs = id(DOCS_AGENT);
    let items: Vec<tde_core::Item> = d
        .graph
        .items()
        .map(|i| {
            let mut i = i.clone();
            if i.id == docs {
                i.state = Some(State::Working);
            }
            i
        })
        .collect();
    d.graph = Graph::build(items)
        .expect("valid model")
        .view(ProfileFilter::only(tde_core::Profile::Personal));
    n.set_data(d);
    assert_eq!(n.key(Key::Enter), NavOutcome::Continue);
    assert!(
        n.status().is_some_and(|s| s.contains("nothing renamed")),
        "{:?}",
        n.status()
    );
}

/// A name that does not fit even its `…` is no name, never one column too many.
#[test]
fn a_name_in_no_room_is_empty() {
    assert_eq!(cut_name("Invoice rounding fix", 0), "");
    assert_eq!(cut_name("Invoice rounding fix", 1), "…");
    assert_eq!(cut_name("Invoice rounding fix", 8), "Invoice…");
}

/// A name set with `/rename` that differs from the pane's title is cut on the row,
/// then said whole under it, the title after it.
#[test]
fn a_long_set_name_is_whole_under_its_row_with_the_title_after_it() {
    let docs = id(DOCS_AGENT);
    let mut items = Fake::nav().snapshot().expect("snapshot");
    for i in items.iter_mut() {
        if i.id == docs
            && let tde_core::Detail::Agent { name, name_set, .. } = &mut i.detail
        {
            *name = Some("Routing ADR for the public v2 gateway".to_owned());
            *name_set = true;
        }
        if i.id.as_str() == "pane:host-a:%3"
            && let tde_core::Detail::Pane { title, .. } = &mut i.detail
        {
            *title = Some("Fix the flaky test".to_owned());
        }
    }
    let mut n = Nav::new(Lenses::default(), "host-project", FAKE_NOW);
    n.set_data(NavData {
        graph: Graph::build(items)
            .expect("valid model")
            .view(ProfileFilter::only(tde_core::Profile::Personal)),
        ..NavData::default()
    });
    let key = LineKey::Agent(id(DOCS), docs);
    let lines = lines_of(&n, &key, 34);
    let all: Vec<String> = lines.iter().map(text_of).collect();
    assert!(all[0].contains('…'), "{all:?}");
    // Wrapped over the lines under the row, every word of it.
    let under: Vec<&str> = all[1..].iter().flat_map(|l| l.split_whitespace()).collect();
    assert!(
        under
            .join(" ")
            .contains("Routing ADR for the public v2 gateway"),
        "{all:?}"
    );
    let name_at = all
        .iter()
        .position(|l| l.contains("Routing"))
        .expect("name");
    let title_at = all
        .iter()
        .position(|l| l.contains("Fix the flaky"))
        .expect("title");
    assert!(name_at < title_at, "the name, then the title: {all:?}");
}

/// A pane row on tmux renames the window every pane in it shares, and says so as
/// the line opens; a Rex row renames the block's label.
#[test]
fn the_rename_line_says_where_the_name_goes() {
    let infra = id("session:host-a:tmux/infra");
    let (p4, p5) = (id("pane:host-a:%4"), id("pane:host-a:%5"));
    let window = id("window:host-a:@1");
    let mut items = Fake::nav().snapshot().expect("snapshot");
    let host = items.iter().find(|i| i.id == p4).expect("%4").host.clone();
    let mut second = items.iter().find(|i| i.id == p4).expect("%4").clone();
    second.id = p5.clone();
    second.name = "%5".to_owned();
    items.push(second);
    items.push(
        tde_core::Item::new(
            window.clone(),
            "logs",
            host,
            tde_core::Profile::Personal,
            tde_core::Detail::Window { index: 0 },
        )
        .child_of(&infra),
    );
    for i in items.iter_mut().filter(|i| i.id == p4 || i.id == p5) {
        i.parents = vec![window.clone()];
    }
    let mut n = Nav::new(Lenses::default(), "host-project", FAKE_NOW);
    n.set_data(NavData {
        graph: Graph::build(items)
            .expect("valid model")
            .view(ProfileFilter::only(tde_core::Profile::Personal)),
        ..NavData::default()
    });
    n.folds.insert(infra.clone(), true);
    n.cursor = Some(LineKey::Pane(infra.clone(), p4));
    n.key(Key::Char('R'));
    assert_eq!(n.status(), None, "said over the line, not in the status");
    let text = screen(&mut n, 42, 30);
    assert!(text.contains("tmux window · shared by 2 panes"), "{text}");
    assert!(
        matches!(n.input(), Some(Input::Rename { text, of: Renaming::Pane { lives: PaneName::Window(2) }, .. }) if text == "logs"),
        "{:?}",
        n.input()
    );
    let text = screen(&mut n, 50, 30);
    assert!(text.contains("rename window › logs"), "{text}");
    // The commit key stays when the footer is narrow; ^u clear where it fits.
    let text = screen(&mut n, 42, 30);
    assert!(text.contains("⏎ rename"), "{text}");
    assert!(screen(&mut n, 80, 30).contains("^u clear"));
    assert!(
        input_text(&n, 30).starts_with("window › logs"),
        "{}",
        input_text(&n, 30)
    );
    // Typing keeps it there.
    n.key(Key::Char('2'));
    assert!(screen(&mut n, 42, 30).contains("tmux window · shared by 2 panes"));
    n.key(Key::Esc);
    assert!(
        !screen(&mut n, 42, 30).contains("tmux window"),
        "gone with the line"
    );
    // The session row: its multiplexer's session.
    n.cursor = Some(LineKey::Block(infra));
    n.key(Key::Char('R'));
    assert_eq!(n.renaming_to(), Some("tmux session"));
}

fn input_text(n: &Nav, w: usize) -> String {
    let (l, _) = crate::nav_view::input_line(n, w).expect("a line open");
    text_of(&l)
}

/// While a rename line is open the footer shows the short need-you count, so
/// `⏎ rename` and `esc cancel` both fit at 42; a refusal is drawn in the
/// attention tone, not dim.
#[test]
fn a_rename_lines_footer_keeps_its_keys_and_a_refusal_stands_out() {
    let mut n = nav();
    n.cursor = Some(LineKey::Block(id(WEB)));
    n.key(Key::Char('R'));
    let text = screen(&mut n, 42, 30);
    let foot = text
        .lines()
        .rev()
        .find(|l| l.contains("INS"))
        .expect("mode line");
    assert!(
        foot.contains("⏎ rename") && foot.contains("esc cancel"),
        "{foot}"
    );
    assert!(!foot.contains("need you"), "the short count: {foot}");
    n.key(Key::Esc);
    // Busy: refused, in the warning tone.
    on_agent(&mut n, SILENT_BLOCK, "agent:host-a:%11");
    n.key(Key::Char('R'));
    assert!(n.warned());
    let busy = n.status().expect("why").to_owned();
    assert!(busy.contains("busy:"), "{busy}");
    // "busy:" is only in the message: the agent's row says `working`.
    let style = style_at(&mut n, "busy:");
    assert_eq!(
        style.fg,
        look().warn().fg,
        "a refusal is drawn in the attention tone: {busy}"
    );
    assert_ne!(style.fg, style_at_muted(), "not dim: {busy}");
    // The next key clears it, as any status.
    n.key(Key::Char('j'));
    assert!(!n.warned());
}

fn style_at_muted() -> Option<ratatui::style::Color> {
    look().muted().fg
}

/// What Claude Code's prompt would read as more than a name stays in the line, and
/// says why: a trailing `\` (a new line), an `@` (the file picker).
#[test]
fn an_agent_name_that_claude_would_misread_keeps_the_line_open() {
    let mut n = nav();
    on_agent(&mut n, DOCS, DOCS_AGENT);
    for (name, why) in [("docs\\", "cannot end in"), ("see @docs", "file picker")] {
        n.key(Key::Char('R'));
        n.key(Key::Ctrl('u'));
        type_in(&mut n, name);
        assert_eq!(n.key(Key::Enter), NavOutcome::Continue, "{name}");
        assert!(
            n.status().is_some_and(|s| s.contains(why)),
            "{name}: {:?}",
            n.status()
        );
        assert!(matches!(n.input(), Some(Input::Rename { .. })), "kept open");
        n.key(Key::Esc);
    }
    // Another agent's refusal fits the default 34-column nav.
    on_agent(&mut n, SILENT_BLOCK, "agent:host-a:%12");
    n.key(Key::Char('R'));
    assert!(n.input().is_none());
    let why = n.status().unwrap_or_default().to_owned();
    assert_eq!(why, "pi: rename it in pi itself");
    assert!(why.width() <= 34, "{why}");
}

/// On Rex a pane row renames its block's label: the 34-column prompt is the noun
/// alone, `block › `.
#[test]
fn a_rex_pane_row_renames_its_block_and_says_block() {
    let infra = id("session:host-a:tmux/infra");
    let pane = id("pane:host-a:%4");
    let mut items = Fake::nav().snapshot().expect("snapshot");
    for i in items.iter_mut().filter(|i| i.id == infra) {
        if let tde_core::Detail::Session { mux, .. } = &mut i.detail {
            *mux = "rex".to_owned();
        }
    }
    let mut n = Nav::new(Lenses::default(), "host-project", FAKE_NOW);
    n.set_data(NavData {
        graph: Graph::build(items)
            .expect("valid model")
            .view(ProfileFilter::only(tde_core::Profile::Personal)),
        ..NavData::default()
    });
    n.folds.insert(infra.clone(), true);
    n.cursor = Some(LineKey::Pane(infra, pane));
    n.key(Key::Char('R'));
    assert_eq!(n.renaming_to(), Some("rex block label"));
    assert!(
        input_text(&n, 30).starts_with("block › "),
        "{}",
        input_text(&n, 30)
    );
    assert!(
        input_text(&n, 38).starts_with("rename block › "),
        "{}",
        input_text(&n, 38)
    );
}

/// A dimmed span (`status.quiet`, or any token set to `dim`) on the cursor's row
/// stays dim and is never bolded, while the rest of that row is.
#[test]
fn a_dim_span_under_the_cursor_is_never_bold_and_the_rest_of_the_row_is() {
    use ratatui::style::Modifier;
    let theme = tde_core::Theme {
        text_muted: tde_core::Color::Dim,
        ..tde_core::Theme::default()
    };
    let dim = Look::new(theme, IconSet::Unicode);
    let mut n = nav();
    on_agent(&mut n, SILENT_BLOCK, FAKE_SILENT_AGENT);
    let area = Rect::new(0, 0, 42, 40);
    let mut buf = Buffer::empty(area);
    render_nav(&mut n, &dim, area, &mut buf);
    let (_, y) = (0..40u16)
        .flat_map(|y| (0..36u16).map(move |x| (x, y)))
        .find(|&(x, y)| {
            (0..6u16)
                .map(|d| buf[(x + d, y)].symbol())
                .collect::<String>()
                == "silent"
        })
        .expect("the word silent on screen");
    let row: Vec<_> = (0..42u16).map(|x| &buf[(x, y)]).collect();
    let dimmed = row
        .iter()
        .filter(|c| c.modifier.contains(Modifier::DIM) && c.symbol() != " ")
        .count();
    assert!(dimmed > 0, "the cursor row has muted text drawn dim");
    assert!(
        row.iter()
            .all(|c| !(c.modifier.contains(Modifier::DIM) && c.modifier.contains(Modifier::BOLD))),
        "no cell is dim and bold"
    );
    assert!(
        row.iter()
            .any(|c| c.modifier.contains(Modifier::BOLD) && c.symbol() != " "),
        "the rest of the cursor row is bold"
    );
}

/// The nav over the sample with `edit` applied to every item.
fn nav_edited(edit: impl Fn(&mut tde_core::Item)) -> Nav {
    let mut items = Fake::nav().snapshot().expect("snapshot");
    for i in &mut items {
        edit(i);
    }
    let graph = Graph::build(items)
        .expect("graph")
        .view(ProfileFilter::only(tde_core::Profile::Personal));
    let mut n = Nav::new(Lenses::default(), "host-project", FAKE_NOW).with_dense(true);
    n.set_data(NavData {
        graph,
        viewed: HashSet::new(),
        attention: BTreeMap::new(),
        problem: None,
        ..NavData::default()
    });
    n
}

fn web_working() -> Nav {
    nav_edited(|i| {
        if i.id.as_str() == WEB_AGENT {
            i.state = Some(State::Working);
        }
    })
}

/// The condensed nav keeps the agent after the count (`1 pane · claude`), and when the
/// row is too narrow the count goes first and the agent stays, then the agent too.
#[test]
fn a_condensed_row_keeps_its_agent_after_the_count_and_sheds_the_count_first() {
    let mut n = web_working();
    let row = |n: &mut Nav, w: u16| {
        screen(n, w, 20)
            .lines()
            .find(|l| l.contains("web") && !l.contains("HOST"))
            .unwrap_or_default()
            .to_owned()
    };
    let wide = row(&mut n, 42);
    assert!(wide.contains("1 pane · claude"), "{wide}");
    let mut stepped = Vec::new();
    for w in (16..=42).rev() {
        stepped.push((w, row(&mut n, w)));
    }
    let only_agent = stepped
        .iter()
        .find(|(_, r)| r.contains("claude") && !r.contains("1 pane"))
        .unwrap_or_else(|| panic!("no width keeps the agent alone: {stepped:#?}"));
    let none = stepped
        .iter()
        .find(|(_, r)| r.contains("web") && !r.contains("claude"))
        .unwrap_or_else(|| panic!("no width drops the agent: {stepped:#?}"));
    // Wider rows have the count, then only the agent, then neither.
    assert!(none.0 < only_agent.0, "{only_agent:?} {none:?}");
    assert!(
        stepped
            .iter()
            .filter(|(w, _)| *w > only_agent.0)
            .all(|(_, r)| r.contains("1 pane")),
        "{stepped:#?}"
    );
    // The nav's committed width (34 columns) shows the agent.
    assert!(row(&mut n, 34).contains("claude"), "{}", row(&mut n, 34));
}

/// A folded header with no session says `empty`; one over caches counts them rather
/// than saying `cached` (a down host says so itself).
#[test]
fn a_folded_header_says_empty_or_counts_its_caches() {
    let mut n = nav();
    let mut empty = counted(Vec::new());
    // A host that answers and has no session still has its header.
    empty.label = "HOST-Z".to_owned();
    empty.key = SectionKey::Host(HostId::new("host-z"));
    empty.host_status = Some(HostStatus::Up);
    n.model.groups.push(empty.clone());
    n.folds.insert(n.group_id(&empty).expect("id"), false);
    let text = screen(&mut n, 40, 60);
    assert!(text.contains("HOST-Z · empty"), "{text}");
    // host-d is down: its folded header counts its session, and says no `cached`.
    let host_d = root(&n, "HOST-D");
    n.folds.insert(host_d, false);
    let text = screen(&mut n, 40, 60);
    let line = text.lines().find(|l| l.contains("HOST-D")).expect("host-d");
    assert!(
        line.contains("1 session") && !line.contains("cached"),
        "{line}"
    );
}

#[test]
fn on_a_tint_the_cursors_rows_wear_the_selected_fill_and_keep_their_colors() {
    use tde_core::{Background, ColorDepth};
    let theme = Theme::tde(Background::Dark, ColorDepth::TrueColor);
    let (fill, accent) = (
        crate::view::tui_color(theme.bg_selected),
        crate::view::tui_color(theme.accent),
    );
    let look = Look::new(theme, IconSet::Unicode);
    let mut n = nav();
    let area = Rect::new(0, 0, 60, 30);
    let mut buf = Buffer::empty(area);
    render_nav(&mut n, &look, area, &mut buf);
    let row = |y: u16| -> String { (0..60).map(|x| buf[(x, y)].symbol()).collect() };
    let bars: Vec<u16> = (0..30).filter(|y| row(*y).contains('▌')).collect();
    assert!(!bars.is_empty());
    for y in &bars {
        let x = (0..60)
            .find(|x| buf[(*x, *y)].symbol() == "▌")
            .expect("bar");
        assert_eq!(
            (buf[(x, *y)].fg, buf[(x, *y)].bg),
            (accent, fill),
            "{}",
            row(*y)
        );
        // The fill runs to the frame.
        assert_eq!(buf[(57, *y)].bg, fill, "{}", row(*y));
    }
    // A row off the cursor is not filled.
    let other = (0..30)
        .find(|y| row(*y).contains("api-docs-sync"))
        .expect("a row");
    assert_ne!(buf[(10, other)].bg, fill);
    // Every cell of the body is on the fill, not only the text.
    for y in &bars {
        assert!((2..58).all(|x| buf[(x, *y)].bg == fill), "{}", row(*y));
    }
}

#[test]
fn an_agent_that_needs_you_and_its_card_are_on_the_wash() {
    use tde_core::{Background, ColorDepth};
    for bg in [Background::Dark, Background::Light] {
        let theme = Theme::tde(bg, ColorDepth::TrueColor);
        let (wash, fill) = (
            crate::view::tui_color(theme.bg_attention),
            crate::view::tui_color(theme.bg_selected),
        );
        let blocked = crate::view::tui_color(theme.status_blocked);
        let look = Look::new(theme, IconSet::Unicode);
        let mut n = nav();
        let area = Rect::new(0, 0, 60, 30);
        let mut buf = Buffer::empty(area);
        render_nav(&mut n, &look, area, &mut buf);
        let row = |y: u16| -> String { (0..60).map(|x| buf[(x, y)].symbol()).collect() };
        let at = |needle: &str| (0..30).find(|y| row(*y).contains(needle)).expect(needle);
        // The blocked agent's row and the question under it, to the frame; the state
        // word keeps its color on the wash.
        for needle in ["Routing ADR", "Which ADR number"] {
            let y = at(needle);
            assert!((2..58).all(|x| buf[(x, y)].bg == wash), "{bg:?} {}", row(y));
        }
        let x = u16::try_from(row(at("Routing ADR")).find("blocked").expect("word")).expect("col");
        assert_eq!(buf[(x, at("Routing ADR"))].fg, blocked);
        // The session head above it is expanded, and the cursor's fill is its own.
        let head = at("▾ web");
        assert!(
            (2..58).all(|x| buf[(x, head)].bg == fill),
            "{bg:?} {}",
            row(head)
        );
        // What does not need you is on neither.
        for needle in ["claude                           done", "ui-port"] {
            let y = (0..30)
                .find(|y| row(*y).contains(needle.trim_start_matches("claude")))
                .expect(needle);
            assert!(
                (2..58).all(|x| buf[(x, y)].bg != wash && buf[(x, y)].bg != fill),
                "{bg:?} {}",
                row(y)
            );
        }
    }
}

#[test]
fn the_nav_row_of_a_working_agent_spins_and_the_timer_runs_only_while_one_moves() {
    use tde_core::{Detail, IconSet};
    let area = Rect::new(0, 0, 70, 40);
    let draw = |look: &Look| {
        let mut n = nav();
        let mut buf = Buffer::empty(area);
        render_nav(&mut n, look, area, &mut buf);
        (0..area.height)
            .map(|y| {
                (0..area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let moving = draw(&Look::new(Theme::default(), IconSet::Unicode));
    let resting = draw(&Look::new(Theme::default(), IconSet::Unicode).with_motion(false));
    assert!(resting.contains("◔"), "{resting}");
    assert!(!crate::section::shows_spinner(&resting), "{resting}");
    assert!(crate::section::shows_spinner(&moving), "{moving}");
    assert!(!moving.contains("◔"), "{moving}");

    // The sample has agents that work and ask: the timer runs. With every agent idle
    // it has nothing to turn.
    let mut n = nav();
    assert!(n.animating());
    let items: Vec<_> = Fake::nav()
        .snapshot()
        .expect("snapshot")
        .into_iter()
        .map(|mut i| {
            if matches!(i.detail, Detail::Agent { .. }) {
                i.state = Some(State::Idle);
            }
            i
        })
        .collect();
    let mut d = data();
    d.graph = Graph::build(items)
        .expect("valid")
        .view(ProfileFilter::only(tde_core::Profile::Personal));
    n.set_data(d);
    assert!(!n.animating(), "every agent idle: no timer");
}

/// The nav's badges come from the one mode table: `NOR` the focus border's, `INS`
/// the accent, and the close question the error colour.
#[test]
fn the_navs_mode_badges_come_from_the_one_table() {
    use crate::view::ModeBadge::{Confirm, Insert, Normal};
    let mut n = nav();
    let badge = |n: &Nav| mode_line(n, 80).left.first().map(|s| s.tone);
    assert_eq!(badge(&n), Some(Tone::Mode(Normal)));
    n.key(Key::Char('/'));
    assert_eq!(badge(&n), Some(Tone::Mode(Insert)));
    n.key(Key::Esc);
    let agent = n
        .block(&id(SILENT_BLOCK))
        .expect("cli")
        .agents
        .iter()
        .find(|a| a.pane.is_some())
        .expect("an agent with a pane")
        .id
        .as_str()
        .to_owned();
    on_agent(&mut n, SILENT_BLOCK, &agent);
    n.key(Key::Char('x'));
    assert!(n.confirm().is_some(), "x asks before it closes");
    assert_eq!(badge(&n), Some(Tone::Mode(Confirm)));
}
