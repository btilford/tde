use tde_adapters::{Adapter, Fake};
use tde_core::{Attention, Graph, ItemId, KeyPreset, Profile, ProfileFilter, State};

use super::*;
use crate::keys::Keymap;

fn portal() -> Portal {
    let g = Graph::build(Fake::mockup().snapshot().expect("snapshot")).expect("graph");
    Portal::new(
        Entries::build(&g.view(ProfileFilter::only(Profile::Personal))),
        tde_adapters::fake::FAKE_NOW,
    )
}

fn typed(p: &mut Portal, s: &str) {
    for c in s.chars() {
        p.handle(Key::Char(c));
    }
}

fn names(targets: &[Target]) -> Vec<&str> {
    targets.iter().map(|t| t.name.as_str()).collect()
}

fn cursor_name(p: &Portal) -> String {
    p.visible()
        .nth(p.cursor())
        .map(|e| e.name.clone())
        .unwrap_or_default()
}

#[test]
fn opens_in_search_and_typing_filters() {
    let mut p = portal();
    assert_eq!(p.input(), InputMode::Insert);
    assert_eq!(p.mode(), Mode::All);
    let all = p.shown();
    typed(&mut p, "dotf");
    assert_eq!(p.query(), "dotf");
    assert!(p.shown() < all);
    assert!(p.visible().all(|e| e.haystack().contains("dotf")));
    p.handle(Key::Backspace);
    assert_eq!(p.query(), "dot");
    p.handle(Key::Ctrl('u'));
    assert_eq!(p.query(), "");
    assert_eq!(p.shown(), all);
}

#[test]
fn brackets_are_typed_in_insert_and_tabs_step_with_gt_in_normal() {
    let mut p = portal();
    p.handle(Key::Char(']'));
    assert_eq!(p.mode(), Mode::All);
    assert_eq!(p.query(), "]");
    p.handle(Key::Ctrl('u'));

    p.handle(Key::Esc);
    assert_eq!(p.input(), InputMode::Normal);
    typed(&mut p, "gt");
    assert_eq!(p.mode(), Mode::Sessions);
    typed(&mut p, "]t");
    assert_eq!(p.mode(), Mode::Sessions, "]t is no tab key");
    typed(&mut p, "gt");
    assert_eq!(p.mode(), Mode::Agents);
    typed(&mut p, "gTgTgT");
    assert_eq!(p.mode(), Mode::History);
    // History groups on `gn`, so `gT` steps the tab there as everywhere.
    typed(&mut p, "gT");
    assert_eq!(p.mode(), Mode::Bookmarks);
    assert!(p.visible().all(|e| e.pinned));
    assert_eq!(p.query(), "", "normal-mode keys never reach the query");
    // A lone bracket is only a prefix: it waits, and a key that starts
    // nothing says what it would have started.
    p.handle(Key::Char(']'));
    assert_eq!(p.mode(), Mode::Bookmarks);
    p.handle(Key::Char('z'));
    assert_eq!(p.mode(), Mode::Bookmarks);
    assert!(
        p.flash().is_some_and(|f| f.contains("]a")),
        "{:?}",
        p.flash()
    );
    // Esc only lets go of a held bracket: no hint.
    p.handle(Key::Char('['));
    p.handle(Key::Esc);
    assert_eq!(p.flash(), None);

    p.handle(Key::Char('/'));
    assert_eq!(p.input(), InputMode::Insert);
    typed(&mut p, "q");
    assert_eq!(p.query(), "q", "q is typed in insert, not quit");
}

#[test]
fn mode_change_keeps_the_query() {
    let mut p = portal();
    typed(&mut p, "api");
    p.handle(Key::Esc);
    typed(&mut p, "gt");
    assert_eq!(p.query(), "api");
    assert!(p.visible().all(|e| e.in_mode(Mode::Sessions)));
}

#[test]
fn quits_on_ctrl_c_anywhere_q_in_normal_and_esc_when_nothing_is_left() {
    let mut p = portal();
    assert_eq!(p.handle(Key::Ctrl('c')), Outcome::Quit);
    p.handle(Key::Esc);
    assert_eq!(p.handle(Key::Char('q')), Outcome::Quit);
    // Esc in normal backs out of visual, then the selection, then closes.
    p.handle(Key::Char(' '));
    p.handle(Key::Char('v'));
    assert_eq!(p.handle(Key::Esc), Outcome::Continue);
    assert_eq!(p.input(), InputMode::Normal);
    assert_eq!(p.handle(Key::Esc), Outcome::Continue);
    assert_eq!(p.selection_len(), 0);
    assert_eq!(p.handle(Key::Esc), Outcome::Quit);
}

#[test]
fn empty_query_puts_bookmarks_then_the_blocked_agent_first() {
    let p = portal();
    let first: Vec<_> = p
        .visible()
        .take(5)
        .map(|e| (e.name.as_str(), e.pinned))
        .collect();
    // The four bookmarks (api-refactor is blocked and bookmarked), then the done
    // agent's session.
    assert!(first[..4].iter().all(|(_, pinned)| *pinned), "{first:?}");
    assert_eq!(first[4].0, "api-docs-sync");
    assert_eq!(p.need_you(), 1);
}

#[test]
fn a_viewed_agent_no_longer_needs_you_on_its_session_row() {
    let p = portal();
    let done = p
        .entries()
        .rows
        .iter()
        .find(|r| r.row == crate::entry::RowKind::Agent && r.state == Some(State::Done))
        .and_then(|r| r.agent.clone())
        .expect("the mockup has a done agent");
    let p = portal().with_viewed(HashSet::from([done]));
    assert_eq!(p.need_you(), 1, "only the blocked one is left");
    let first: Vec<_> = p.visible().take(5).map(|e| e.name.as_str()).collect();
    assert_eq!(first.len(), 5, "{first:?}");
    assert_ne!(
        first.get(4),
        Some(&"api-docs-sync"),
        "the session row dropped out of tier 2"
    );
}

#[test]
fn row_style_follows_the_preview_flag() {
    let mut p = portal();
    assert_eq!(p.row_style(), RowStyle::Rich);
    p.preview = true;
    assert_eq!(p.row_style(), RowStyle::Slim);
}

#[test]
fn j_k_gg_and_g_move_the_cursor_and_typing_resets_it() {
    let mut p = portal();
    p.handle(Key::Esc);
    p.handle(Key::Char('j'));
    p.handle(Key::Char('j'));
    assert_eq!(p.cursor(), 2);
    p.handle(Key::Char('k'));
    assert_eq!(p.cursor(), 1);
    p.handle(Key::Char('G'));
    assert_eq!(p.cursor(), p.shown() - 1);
    p.handle(Key::Char('g'));
    assert_eq!(
        p.continuations(),
        vec![
            ("g".to_owned(), Action::Top),
            ("t".to_owned(), Action::NextMode),
            ("T".to_owned(), Action::PrevMode),
        ],
        "which-key"
    );
    p.handle(Key::Char('g'));
    assert_eq!(p.cursor(), 0);
    assert!(p.continuations().is_empty());
    p.handle(Key::Down);
    p.handle(Key::Char('/'));
    typed(&mut p, "a");
    assert_eq!(p.cursor(), 0, "a new query selects the best match");
}

#[test]
fn enter_switches_to_the_cursor_row() {
    let mut p = portal();
    p.handle(Key::Down);
    let name = cursor_name(&p);
    match p.handle(Key::Enter) {
        Outcome::Run(Request::Switch(t)) => assert_eq!(t.name, name),
        other => panic!("{other:?}"),
    }
}

#[test]
fn visual_range_and_space_build_a_selection_for_multi() {
    let mut p = portal().with_multi(true);
    p.handle(Key::Esc);
    p.handle(Key::Char('v'));
    assert_eq!(p.input(), InputMode::Visual);
    p.handle(Key::Char('j'));
    assert_eq!(p.selection_len(), 2);
    p.handle(Key::Char(' '));
    assert_eq!(p.input(), InputMode::Normal, "space keeps the range");
    p.handle(Key::Char('j'));
    p.handle(Key::Char('j'));
    p.handle(Key::Char(' '));
    assert_eq!(p.selection_len(), 3);
    let want: Vec<String> = p
        .visible()
        .enumerate()
        .filter(|(i, _)| [0, 1, 3].contains(i))
        .map(|(_, e)| e.name.clone())
        .collect();
    match p.handle(Key::Enter) {
        Outcome::Run(Request::Accept(t)) => assert_eq!(names(&t), want),
        other => panic!("{other:?}"),
    }
    // space again unselects.
    p.handle(Key::Char(' '));
    assert_eq!(p.selection_len(), 2);
}

#[test]
fn fzf_preset_tab_toggles_and_ctrl_keys_pick_modes() {
    let mut p = portal().with_keymap(Keymap::preset(KeyPreset::Fzf));
    p.handle(Key::Tab);
    p.handle(Key::Tab);
    assert_eq!(p.selection_len(), 2);
    assert_eq!(p.cursor(), 2);
    p.handle(Key::BackTab);
    assert_eq!(p.selection_len(), 3);
    p.handle(Key::Ctrl('x'));
    assert_eq!(p.mode(), Mode::Projects);
    p.handle(Key::Ctrl(']'));
    assert_eq!(p.mode(), Mode::Bookmarks);
    assert_eq!(p.query(), "");
}

#[test]
fn tab_opens_the_menu_and_each_item_runs() {
    let mut p = portal();
    p.handle(Key::Tab);
    assert_eq!(p.overlay(), Some(&Overlay::Actions { cursor: 0 }));
    p.handle(Key::Char('j'));
    assert_eq!(p.overlay(), Some(&Overlay::Actions { cursor: 1 }));
    p.handle(Key::Esc);
    assert_eq!(p.overlay(), None);
    // Every item does something: a request, a prompt, a card or a message.
    for (i, (k, _, _)) in MENU.iter().enumerate() {
        let mut p = portal();
        p.handle(Key::Tab);
        let out = p.handle(Key::Char(*k));
        let did = matches!(out, Outcome::Run(_)) || p.overlay().is_some() || p.flash().is_some();
        assert!(did, "menu item {i} ({k}) did nothing");
    }
}

#[test]
fn kill_asks_first_and_applies_to_the_selection() {
    let mut p = portal();
    p.handle(Key::Esc);
    p.handle(Key::Char('j'));
    p.handle(Key::Char('j'));
    p.handle(Key::Char('j'));
    p.handle(Key::Char('j'));
    let name = cursor_name(&p);
    assert_eq!(name, "api-docs-sync");
    p.handle(Key::Char('x'));
    let Some(Overlay::Confirm(t)) = p.overlay().cloned() else {
        panic!("no confirm card");
    };
    assert_eq!(names(&t), vec![name.as_str()]);
    assert_eq!(p.handle(Key::Char('n')), Outcome::Continue);
    assert_eq!(p.overlay(), None);
    p.handle(Key::Char('x'));
    let out = p.handle(Key::Char('y'));
    let Outcome::Run(req @ Request::Kill(_)) = out else {
        panic!("{out:?}");
    };
    let before = p.entries().rows.len();
    p.finish(&req, Ok("killed api-docs-sync".to_owned()));
    assert!(p.entries().rows.len() < before);
    assert!(p.visible().all(|e| e.name != name));
    assert_eq!(p.flash(), Some("killed api-docs-sync"));
}

#[test]
fn rename_prompts_with_the_name_and_returns_the_new_one() {
    let mut p = portal();
    p.handle(Key::Esc);
    while p
        .visible()
        .nth(p.cursor())
        // On a blocked agent's row `r` replies (story tde-blocked-card).
        .is_some_and(|e| e.row != RowKind::Session || e.state == Some(State::Blocked))
    {
        p.handle(Key::Char('j'));
    }
    let old = cursor_name(&p);
    // Rename is `R` (P14): `r` is reply wherever an agent's card is open.
    p.handle(Key::Char('R'));
    let Some(Overlay::Prompt {
        kind: PromptKind::Rename,
        text,
        ..
    }) = p.overlay().cloned()
    else {
        panic!("no prompt");
    };
    assert_eq!(text, old);
    p.handle(Key::Ctrl('u'));
    typed(&mut p, "renamed");
    let out = p.handle(Key::Enter);
    let Outcome::Run(req @ Request::Rename { .. }) = out else {
        panic!("{out:?}");
    };
    p.finish(&req, Ok(String::new()));
    assert!(p.visible().any(|e| e.name == "renamed"));
}

#[test]
fn bookmarks_take_the_next_free_letter_and_jump() {
    let mut p = portal();
    p.handle(Key::Esc);
    p.handle(Key::Char('G'));
    let name = cursor_name(&p);
    p.handle(Key::Char('b'));
    let e = p.visible().find(|e| e.name == name).expect("row");
    assert!(e.pinned);
    let letter = e.mark.expect("a letter");
    assert!(p.flash().is_some_and(|f| f.contains(&name)));
    // Jump before `m z`: the cursor may still be on this row, and `m z` would then
    // move its bookmark to z.
    p.handle(Key::Char('\''));
    match p.handle(Key::Char(letter)) {
        Outcome::Run(Request::Switch(t)) => assert_eq!(t.name, name),
        other => panic!("{other:?}"),
    }
    p.handle(Key::Char('m'));
    assert_eq!(p.pending().1, Some(Action::MarkAs));
    p.handle(Key::Char('z'));
    assert!(p.visible().any(|e| e.mark == Some('z')));
}

#[test]
fn help_lists_tde_and_mux_keys_and_filters() {
    let mux = vec![MuxKey {
        mux: "tmux".to_owned(),
        keys: "C-b c".to_owned(),
        action: "new-window".to_owned(),
    }];
    let mut p = portal().with_mux_keys(mux.clone());
    p.handle(Key::Esc);
    p.handle(Key::Char('?'));
    let all = p.help_shown();
    assert!(
        all.iter()
            .any(|h| h.what.contains("actions menu") && h.keys == "a  tab")
    );
    assert!(all.iter().any(|h| h.group == "tmux"));
    assert!(all.iter().any(|h| h.keys.contains("m {letter}")));
    typed(&mut p, "new-win");
    assert_eq!(p.help_shown().len(), 1);
    assert_eq!(
        p.handle(Key::Enter),
        Outcome::Run(Request::MuxKey(mux[0].clone()))
    );
    assert_eq!(p.overlay(), None);
    // A tde entry runs its action.
    p.handle(Key::Char('?'));
    typed(&mut p, "last row");
    p.handle(Key::Enter);
    assert_eq!(p.cursor(), p.shown() - 1);
}

#[test]
fn command_line_runs_portal_verbs() {
    let mut p = portal();
    p.handle(Key::Esc);
    p.handle(Key::Char(':'));
    typed(&mut p, "mode projects");
    p.handle(Key::Enter);
    assert_eq!(p.mode(), Mode::Projects);
    p.handle(Key::Char(':'));
    typed(&mut p, "bogus");
    p.handle(Key::Enter);
    assert_eq!(p.flash(), Some("unknown command :bogus"));
    assert_eq!(p.command("q"), Outcome::Quit);
}

#[test]
fn clicks_select_then_open_and_tabs_change_mode() {
    let mut p = portal();
    p.hits = vec![
        (Rect::new(0, 5, 40, 1), Hit::Row(0)),
        (Rect::new(0, 6, 40, 1), Hit::Row(1)),
        (Rect::new(10, 1, 8, 1), Hit::Tab(Mode::Projects)),
    ];
    assert_eq!(p.click(3, 6, false), Outcome::Continue);
    assert_eq!(p.cursor(), 1);
    assert!(matches!(
        p.click(3, 6, false),
        Outcome::Run(Request::Switch(_))
    ));
    assert!(
        matches!(p.click(3, 5, true), Outcome::Run(Request::Switch(_))),
        "double click"
    );
    p.click(12, 1, false);
    assert_eq!(p.mode(), Mode::Projects);
    p.wheel(true);
    // A wheel notch moves three rows, stopping at the last.
    assert_eq!(p.cursor(), 3.min(p.shown() - 1));
    assert_eq!(
        p.click(79, 30, false),
        Outcome::Continue,
        "a miss does nothing"
    );
}

#[test]
fn kill_targets_the_session_once_for_a_session_and_its_agent_row() {
    let mut p = portal();
    let session = p
        .entries()
        .rows
        .iter()
        .find(|e| e.row == RowKind::Session && e.program.is_some())
        .cloned()
        .expect("a session running an agent");
    let sid = session.session.clone().expect("session id");
    // Select the session row and its agent row (the agent row is in Agents mode).
    p.handle(Key::Esc);
    while p
        .visible()
        .nth(p.cursor())
        .is_some_and(|e| e.id != session.id)
    {
        p.handle(Key::Char('j'));
    }
    p.handle(Key::Char(' '));
    typed(&mut p, "gtgt");
    assert_eq!(p.mode(), Mode::Agents);
    while p
        .visible()
        .nth(p.cursor())
        .is_some_and(|e| !(e.row == RowKind::Agent && e.session.as_ref() == Some(&sid)))
    {
        let before = p.cursor();
        p.handle(Key::Char('j'));
        assert_ne!(before, p.cursor(), "the agent row is listed");
    }
    p.handle(Key::Char(' '));
    assert_eq!(p.selection_len(), 2);
    p.handle(Key::Char('x'));
    let Some(Overlay::Confirm(t)) = p.overlay().cloned() else {
        panic!("no confirm card");
    };
    assert_eq!(t.len(), 1, "{t:?}");
    assert_eq!(t[0].id, sid, "the session's id, not the agent's");
    assert_eq!(t[0].name, session.name);
}

#[test]
fn an_agent_row_renames_its_session() {
    let mut p = portal();
    p.handle(Key::Esc);
    typed(&mut p, "gtgt");
    assert_eq!(p.mode(), Mode::Agents);
    while p.visible().nth(p.cursor()).is_some_and(|e| {
        e.row != RowKind::Agent || e.session.is_none() || e.state == Some(State::Blocked)
    }) {
        let before = p.cursor();
        p.handle(Key::Char('j'));
        assert_ne!(
            before,
            p.cursor(),
            "an agent row that is not blocked is listed"
        );
    }
    let sid = p
        .visible()
        .nth(p.cursor())
        .and_then(|e| e.session.clone())
        .expect("session");
    p.handle(Key::Char('R'));
    p.handle(Key::Ctrl('u'));
    typed(&mut p, "new-name");
    match p.handle(Key::Enter) {
        Outcome::Run(Request::Rename { target, name }) => {
            assert_eq!(target.id, sid);
            assert_eq!(name, "new-name");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_users_bare_bracket_replaces_the_bracket_chords_so_it_acts_alone() {
    // A binding never shares its keys with a longer one in the same context:
    // binding `]` drops `] t` and `] a`, so `]` acts at once and starts nothing.
    let cfg = tde_core::keys::KeysConfig {
        normal: [("]".to_owned(), "tde:next-mode".to_owned())].into(),
        ..Default::default()
    };
    let mut p = portal().with_keymap(Keymap::from_config(&cfg).expect("keymap"));
    p.handle(Key::Esc);
    p.handle(Key::Char(']'));
    assert_eq!(p.mode(), Mode::Sessions);
    assert!(p.pending().0.is_empty());
    p.handle(Key::Char('a'));
    assert_eq!(
        p.mode(),
        Mode::Sessions,
        "`a` is the actions key, not a chord"
    );
}

#[test]
fn a_rebound_modified_actions_key_also_closes_the_menu() {
    let cfg = tde_core::keys::KeysConfig {
        insert: [("M-a".to_owned(), "tde:actions".to_owned())].into(),
        ..Default::default()
    };
    let keymap = Keymap::from_config(&cfg).expect("keymap");
    let mut p = portal().with_keymap(keymap);
    p.handle(Key::Alt('a'));
    assert!(p.overlay().is_some());
    p.handle(Key::Alt('a'));
    assert_eq!(p.overlay(), None);
}

#[test]
fn a_normal_start_takes_motion_keys_at_once() {
    let mut p = portal().with_normal_start();
    assert_eq!(p.input(), InputMode::Normal);
    let first = cursor_name(&p);
    p.handle(Key::Char('j'));
    assert_ne!(cursor_name(&p), first);
    assert_eq!(p.query(), "", "j moves, it is not typed");
}

#[test]
fn esc_in_normal_mode_and_q_close_the_portal() {
    let mut p = portal();
    // In search, Esc leaves for normal mode: it does not close.
    assert_eq!(p.handle(Key::Esc), Outcome::Continue);
    assert_eq!(p.input(), InputMode::Normal);
    assert_eq!(p.handle(Key::Esc), Outcome::Quit);
    let mut p = portal().with_normal_start();
    assert_eq!(p.handle(Key::Char('q')), Outcome::Quit);
}

#[test]
fn a_selection_closes_the_portal() {
    let mut p = portal();
    assert!(matches!(
        p.handle(Key::Enter),
        Outcome::Run(Request::Switch(_))
    ));
}

fn scratch_state(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tde-portal-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir.join("bookmarks.yaml")
}

#[test]
fn a_bookmark_made_in_the_portal_is_saved_and_survives_a_restart() {
    let path = scratch_state("saved");
    let mut p = portal().with_marks(Marks::default(), Some(path.clone()), &[]);
    p.handle(Key::Esc);
    p.handle(Key::Char('G'));
    let name = cursor_name(&p);
    // The sample data's own marks are not carried: this portal started with none.
    p.handle(Key::Char('m'));
    p.handle(Key::Char('q'));
    let (back, notices) = Marks::load(&[], &path).expect("state file");
    assert!(notices.is_empty());
    let saved = back.holder('q').expect("a bookmark on 'q");
    assert_eq!(saved.name, name);
    // The same bookmark, a new portal: the row carries the letter again.
    let mut again = portal().with_marks(back, Some(path.clone()), &[]);
    again.handle(Key::Esc);
    assert!(
        again
            .visible()
            .any(|e| e.name == name && e.mark == Some('q'))
    );
    // `b` on a bookmarked row takes it off and rewrites the file.
    // Bookmarked rows rank first, so the only one is on top.
    again.handle(Key::Char('g'));
    again.handle(Key::Char('g'));
    assert_eq!(cursor_name(&again), name);
    again.handle(Key::Char('b'));
    let (gone, _) = Marks::load(&[], &path).expect("state file");
    assert!(gone.holder('q').is_none());
    let _ = std::fs::remove_dir_all(path.parent().expect("dir"));
}

#[test]
fn a_letter_set_in_config_is_refused_and_its_row_cannot_be_unbookmarked() {
    let cfg = [tde_core::BookmarkDef {
        name: "x".to_owned(),
        target: "no:such:item".to_owned(),
        key: Some('k'),
    }];
    let mut p = portal().with_marks(Marks::from_config(&cfg), None, &[]);
    p.handle(Key::Esc);
    p.handle(Key::Char('m'));
    p.handle(Key::Char('k'));
    assert!(
        p.flash().is_some_and(|f| f.contains("set in the config")),
        "{:?}",
        p.flash()
    );
    assert!(p.visible().all(|e| e.mark != Some('k')));
}

#[test]
fn a_notice_from_loading_shows_on_the_first_screen_and_goes_on_a_key() {
    let notices = ["'a now belongs to another bookmark: api moved to 'b".to_owned()];
    let mut p = portal().with_marks(Marks::default(), None, &notices);
    assert_eq!(p.flash(), Some(notices[0].as_str()));
    p.handle(Key::Esc);
    assert_eq!(p.flash(), None);
}

#[test]
fn jumping_to_a_bookmark_whose_target_is_gone_says_so() {
    let (marks, _) = Marks::new(
        &[],
        vec![tde_core::StateMark {
            name: "old-session".to_owned(),
            target: "session:host-a:tmux/$99".to_owned(),
            key: Some('o'),
            auto: false,
        }],
    );
    let mut p = portal().with_marks(marks, None, &[]);
    p.handle(Key::Esc);
    p.handle(Key::Char('\''));
    assert_eq!(p.handle(Key::Char('o')), Outcome::Continue);
    assert!(
        p.flash().is_some_and(|f| f.contains("old-session")),
        "{:?}",
        p.flash()
    );
}

#[test]
fn removing_says_why_when_nothing_was_removed() {
    let path = scratch_state("removed");
    let mut p = portal().with_marks(Marks::default(), Some(path.clone()), &[]);
    p.handle(Key::Esc);
    p.handle(Key::Char('G'));
    p.handle(Key::Char('m'));
    p.handle(Key::Char('q'));
    // Another portal takes it off the file first.
    let (mut other, _) = Marks::load(&[], &path).expect("state file");
    let target = other.holder('q').expect("q").target;
    other
        .apply(
            Some(&path),
            &tde_core::bookmarks::Change::Remove { target: &target },
        )
        .expect("removed");
    p.handle(Key::Char('g'));
    p.handle(Key::Char('g'));
    p.handle(Key::Char('b'));
    assert!(
        p.flash().is_some_and(|f| f.contains("was not bookmarked")),
        "{:?}",
        p.flash()
    );
    let _ = std::fs::remove_dir_all(path.parent().expect("dir"));
}

#[test]
fn taking_a_config_bookmark_off_says_it_lives_in_the_config() {
    let mut p = portal();
    p.handle(Key::Esc);
    p.handle(Key::Char('G'));
    let id = p.visible().nth(p.cursor()).expect("row").id.to_string();
    let cfg = [tde_core::BookmarkDef {
        name: "x".to_owned(),
        target: id,
        key: Some('k'),
    }];
    let mut p = p.with_marks(Marks::from_config(&cfg), None, &[]);
    p.handle(Key::Char('g'));
    p.handle(Key::Char('g'));
    assert!(p.visible().next().is_some_and(|e| e.mark == Some('k')));
    p.handle(Key::Char('b'));
    assert!(
        p.flash().is_some_and(|f| f.contains("in the config")),
        "{:?}",
        p.flash()
    );
}

/// Frecency that tells the test what it was asked to record.
#[derive(Debug, Clone, Default)]
struct Recording(std::rc::Rc<std::cell::RefCell<Vec<(String, i64)>>>);

impl Frecency for Recording {
    fn score(&self, _: &ItemId, _: i64) -> f64 {
        0.0
    }
    fn visit(&mut self, id: &ItemId, at: i64) {
        self.0.borrow_mut().push((id.to_string(), at));
    }
}

fn target_of(name: &str) -> Target {
    Target {
        id: ItemId::new(format!("session:host-a:tmux/{name}")),
        name: name.to_owned(),
        path: None,
    }
}

#[test]
fn opening_a_row_records_a_visit_and_nothing_else_does() {
    let rec = Recording::default();
    let mut p = portal().with_frecency(rec.clone());
    p.record_visits(&Request::Switch(target_of("api")), 100);
    p.record_visits(
        &Request::New {
            target: target_of("web"),
            name: "w2".to_owned(),
        },
        200,
    );
    p.record_visits(&Request::Accept(vec![target_of("a"), target_of("b")]), 300);
    p.record_visits(&Request::Kill(vec![target_of("gone")]), 400);
    p.record_visits(&Request::CopyPath(vec![target_of("c")]), 500);
    let seen = rec.0.borrow();
    let ids: Vec<(&str, i64)> = seen.iter().map(|(i, t)| (i.as_str(), *t)).collect();
    assert_eq!(
        ids,
        [
            ("session:host-a:tmux/api", 100),
            ("session:host-a:tmux/web", 200),
            ("session:host-a:tmux/a", 300),
            ("session:host-a:tmux/b", 300),
        ]
    );
}

#[test]
fn a_visit_moves_the_row_up_the_empty_query_ranking() {
    let mut p = portal().with_frecency(MemoryFrecency::new());
    let before: Vec<String> = p.visible().map(|e| e.id.to_string()).collect();
    let last = before.last().cloned().expect("a row");
    p.record_visits(
        &Request::Switch(Target {
            id: ItemId::new(last.clone()),
            name: "x".to_owned(),
            path: None,
        }),
        tde_adapters::fake::FAKE_NOW,
    );
    p.handle(Key::Ctrl('u'));
    let after: Vec<String> = p.visible().map(|e| e.id.to_string()).collect();
    let rank_of = |v: &[String]| v.iter().position(|i| *i == last);
    assert!(
        rank_of(&after) <= rank_of(&before),
        "{before:?} -> {after:?}"
    );
}

/// Move the cursor to the first row named `name`.
fn on(p: &mut Portal, name: &str) {
    let i = p.visible().position(|e| e.name == name).expect("row");
    while p.cursor() < i {
        p.act(Action::Down);
    }
    while p.cursor() > i {
        p.act(Action::Up);
    }
}

#[test]
fn each_row_kind_asks_for_its_own_preview() {
    let mut p = portal();
    p.handle(Key::Esc);
    let s = p.preview_subject().expect("a row");
    assert_eq!(
        (s.entry.name.as_str(), s.kind),
        ("api-refactor", PreviewKind::Session)
    );
    assert!(
        matches!(&s.want, Some(Want::Screen(id)) if id.as_str().starts_with("session:")),
        "{s:?}"
    );
    on(&mut p, "api");
    let s = p.preview_subject().expect("a row");
    assert_eq!(s.kind, PreviewKind::Project);
    assert!(matches!(&s.want, Some(Want::Project(path)) if path == "/path/to/src/api"));
    // An agent: its own pane's screen.
    let mut p = portal().with_mode(Mode::Agents);
    p.handle(Key::Esc);
    let s = p.preview_subject().expect("a row");
    assert_eq!(s.kind, PreviewKind::Agent);
    assert!(matches!(&s.want, Some(Want::Screen(id)) if id.as_str().starts_with("pane:")));
    // A saved conversation: History's preview, nothing to read.
    on(&mut p, "api auth middleware");
    let s = p.preview_subject().expect("a row");
    assert_eq!((s.kind, s.want), (PreviewKind::Conversation, None));
}

#[test]
fn a_cached_row_reads_nothing_live() {
    let mut p = portal();
    typed(&mut p, "ios");
    let s = p.preview_subject().expect("a row");
    assert!(s.entry.cached());
    assert_eq!(s.want, None);
}

#[test]
fn a_command_override_fills_its_placeholders_one_argument_each() {
    let config = PreviewConfig {
        project: tde_core::KindPreview {
            command: Some(vec![
                "git".to_owned(),
                "-C".to_owned(),
                "{path}".to_owned(),
                "log {name}; rm x".to_owned(),
            ]),
        },
        ..PreviewConfig::default()
    };
    let mut p = portal().with_preview_config(config);
    p.handle(Key::Esc);
    on(&mut p, "api");
    let s = p.preview_subject().expect("a row");
    assert_eq!(
        s.want,
        Some(Want::Command {
            argv: vec![
                "git".to_owned(),
                "-C".to_owned(),
                "/path/to/src/api".to_owned(),
                "log api; rm x".to_owned(),
            ],
            // A project's command is read once, not on every tick.
            live: false,
        })
    );
    // Other kinds keep theirs.
    on(&mut p, "api-refactor");
    assert!(matches!(
        p.preview_subject().expect("row").want,
        Some(Want::Screen(_))
    ));
}

#[test]
fn the_preview_key_flips_the_preview_and_says_so() {
    let mut p = portal().with_preview_config(PreviewConfig::default());
    assert!(p.preview);
    p.handle(Key::Ctrl('/'));
    assert!(!p.preview);
    assert_eq!(p.flash(), Some("preview hidden"));
    // In History too, and from normal mode.
    p.handle(Key::Esc);
    p.act(Action::ModeHistory);
    p.handle(Key::Ctrl('/'));
    assert!(p.preview);
}

#[test]
fn the_snapshot_tick_marks_live_previews_stale() {
    let mut p = portal()
        .with_previews(crate::preview::SamplePreviews)
        .with_clock(|| tde_adapters::fake::FAKE_NOW + 60);
    p.handle(Key::Esc);
    let want = p.preview_subject().and_then(|s| s.want).expect("a screen");
    for _ in 0..200 {
        p.preview_tick();
        if matches!(p.preview_of(&want), Some(Preview::Ready(_))) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(
        p.preview_due()
            .is_some_and(|d| d > std::time::Duration::ZERO)
    );
    assert!(p.tick());
    assert_eq!(p.preview_due(), Some(std::time::Duration::ZERO));
}

#[test]
fn the_key_menu_lists_the_keys_of_the_tab_it_is_opened_on() {
    let keys_of = |p: &Portal, what: &str| -> String {
        p.help_items()
            .into_iter()
            .find(|h| h.what == what)
            .map(|h| h.keys)
            .unwrap_or_default()
    };
    let mut p = portal();
    p.handle(Key::Esc);
    // Outside History, A is the Agents tab only, and the modes read in tab order.
    assert_eq!(keys_of(&p, "Agents"), "A");
    assert_eq!(keys_of(&p, "keep only this agent, or stop"), "");
    let modes: Vec<String> = p
        .help_items()
        .into_iter()
        .filter(|h| h.group == "tde · tabs" && h.what != "next tab" && h.what != "previous tab")
        .map(|h| h.what)
        .collect();
    assert_eq!(
        modes,
        [
            "Sessions",
            "Agents",
            "Projects",
            "Bookmarks",
            "History",
            "All"
        ]
    );
    // In History, A, P and H are its own: the tab entries no longer claim them.
    p.handle(Key::Char('H'));
    assert_eq!(p.mode(), Mode::History);
    assert_eq!(keys_of(&p, "Agents"), "");
    assert_eq!(keys_of(&p, "Projects"), "");
    assert_eq!(keys_of(&p, "Sessions"), "S");
    assert_eq!(keys_of(&p, "All"), "*");
    assert!(keys_of(&p, "keep only this agent, or stop").starts_with('A'));
    // History's own group leads the menu there.
    assert_eq!(
        p.help_items().first().map(|h| h.group.clone()).as_deref(),
        Some("tde · history")
    );
}

/// A portal on the sample data with one pane bookmark, `%7`, saved on `stored`, and
/// the cursor on that bookmark's own row. With `pane:host-a:%99` it was made on an
/// id the pane no longer has (tmux restarted), and the name finds it again.
fn portal_with_a_pane_mark(path: &std::path::Path, stored: &str) -> Portal {
    let host = tde_core::HostId::new("host-a");
    let mut items: Vec<_> = Fake::mockup()
        .snapshot()
        .expect("snapshot")
        .into_iter()
        .filter(|i| i.kind() != EntityKind::Bookmark)
        .collect();
    let state = vec![tde_core::StateMark {
        name: "%7".to_owned(),
        target: stored.to_owned(),
        key: Some('w'),
        auto: false,
    }];
    std::fs::create_dir_all(path.parent().expect("dir")).expect("dir");
    std::fs::write(
        path,
        format!("bookmarks:\n- {{name: \"%7\", target: \"{stored}\", key: w}}\n"),
    )
    .expect("state file");
    let (mut marks, _) = Marks::new(&[], state);
    marks.resolve(&items);
    let made = marks.items(&items, &host);
    items.extend(made);
    let g = Graph::build(items).expect("graph");
    let p = Portal::new(
        Entries::build(&g.view(ProfileFilter::only(Profile::Work))),
        tde_adapters::fake::FAKE_NOW,
    );
    let mut p = p.with_marks(marks, Some(path.to_owned()), &[]);
    p.handle(Key::Esc);
    p.handle(Key::Char('g'));
    p.handle(Key::Char('g'));
    while p.visible().nth(p.cursor()).expect("row").row != RowKind::Bookmark {
        let at = p.cursor();
        p.handle(Key::Char('j'));
        assert_ne!(p.cursor(), at, "no bookmark row");
    }
    p
}

#[test]
fn a_bookmark_row_whose_target_moved_ids_can_be_taken_off() {
    let path = scratch_state("moved-off");
    let mut p = portal_with_a_pane_mark(&path, "pane:host-a:%99");
    p.handle(Key::Char('b'));
    assert!(
        p.flash()
            .is_some_and(|f| f.contains("removed the bookmark")),
        "{:?}",
        p.flash()
    );
    let (back, _) = Marks::load(&[], &path).expect("state file");
    assert!(back.all().is_empty());
    let _ = std::fs::remove_dir_all(path.parent().expect("dir"));
}

#[test]
fn a_bookmark_row_whose_target_moved_ids_takes_a_letter_without_a_second_mark() {
    let path = scratch_state("moved-letter");
    let mut p = portal_with_a_pane_mark(&path, "pane:host-a:%99");
    p.handle(Key::Char('m'));
    p.handle(Key::Char('x'));
    let (back, _) = Marks::load(&[], &path).expect("state file");
    let all = back.all();
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!(
        (all[0].key, all[0].target.as_str()),
        (Some('x'), "pane:host-a:%7")
    );
    let _ = std::fs::remove_dir_all(path.parent().expect("dir"));
}

#[test]
fn taking_a_bookmark_off_its_own_row_drops_the_row() {
    let path = scratch_state("own-row-off");
    let mut p = portal_with_a_pane_mark(&path, "pane:host-a:%7");
    p.handle(Key::Char('b'));
    assert!(
        p.flash()
            .is_some_and(|f| f.contains("removed the bookmark")),
        "{:?}",
        p.flash()
    );
    assert!(p.visible().all(|e| e.row != RowKind::Bookmark));
    let _ = std::fs::remove_dir_all(path.parent().expect("dir"));
}

/// Story tde-command-line: the portal's `:` is the one verb table's. Every verb it
/// lists for the portal is one the portal runs.
#[test]
fn every_portal_verb_of_the_table_runs_in_the_portal() {
    for v in tde_core::cmdline::on(tde_core::cmdline::Surface::Portal) {
        let mut p = portal();
        p.handle(Key::Esc);
        let _ = p.command(&format!(":{}", v.name));
        let said = p.flash().unwrap_or_default().to_owned();
        assert!(
            !said.contains("not a portal command") && !said.starts_with("unknown command"),
            ":{} says {said}",
            v.name
        );
    }
    let mut p = portal();
    let _ = p.command(":lens host");
    assert!(
        p.flash()
            .is_some_and(|f| f.starts_with(":lens is not a portal command (:send")),
        "{:?}",
        p.flash()
    );
}

#[test]
fn send_to_blocked_agents_carries_the_ask_each_one_answers() {
    let mut p = portal();
    let blocked: Vec<Entry> = cmdline::rows_of(&p.entries().rows)
        .into_iter()
        .filter(|r| r.guard.is_some())
        .filter_map(|r| {
            p.entries()
                .rows
                .iter()
                .find(|e| e.id == r.target.id)
                .cloned()
        })
        .collect();
    assert!(!blocked.is_empty(), "the sample has blocked agents");
    let Outcome::Run(Request::Send {
        targets,
        text,
        guards,
    }) = p.command(":send @agents:blocked \"yes please\"")
    else {
        panic!("a send: {:?}", p.flash());
    };
    assert_eq!(text, "yes please");
    assert_eq!(targets.len(), blocked.len());
    for (e, g) in blocked.iter().zip(&guards) {
        let Some(crate::card::Expect::Blocked(g)) = g else {
            panic!("a blocked agent is guarded: {g:?}");
        };
        assert_eq!(Some(&g.agent), e.agent.as_ref());
        assert_eq!(g.message, e.message);
        assert_eq!(g.since, e.agent_since);
    }
    // A target that names nothing says so and sends nothing.
    assert_eq!(p.command(":send @nobody hi"), Outcome::Continue);
    assert_eq!(p.flash(), Some("@nobody names nothing here"));
}

#[test]
fn the_command_prompt_completes_with_tab_and_walks_its_history() {
    let mut p = portal().with_cmd_history(cmdline::History::in_memory(&[":mode agents"]));
    p.handle(Key::Esc);
    p.handle(Key::Char(':'));
    typed(&mut p, "mo");
    p.handle(Key::Tab);
    assert_eq!(p.cmd_line().map(cmdline::LineEdit::text), Some("mode "));
    typed(&mut p, "pro");
    p.handle(Key::Tab);
    assert_eq!(
        p.cmd_line().map(cmdline::LineEdit::text),
        Some("mode projects ")
    );
    p.handle(Key::Enter);
    assert_eq!(p.mode(), Mode::Projects);
    // The line just run is the newest; `↑` brings it back, `↑` again the older.
    p.handle(Key::Char(':'));
    p.handle(Key::Up);
    assert_eq!(
        p.cmd_line().map(cmdline::LineEdit::text),
        Some("mode projects")
    );
    // A line `tde cmd` saved with its `:` comes back without it: the prompt has one.
    p.handle(Key::Up);
    assert_eq!(
        p.cmd_line().map(cmdline::LineEdit::text),
        Some("mode agents")
    );
    p.handle(Key::Esc);
    assert!(p.cmd_line().is_none(), "Esc closes the line");
}

/// Put the cursor on the first visible row that `pick` takes, in normal mode.
fn cursor_to(p: &mut Portal, pick: impl Fn(&Entry) -> bool) -> String {
    if p.input() != InputMode::Normal {
        p.handle(Key::Esc);
    }
    let at = p
        .visible()
        .position(&pick)
        .expect("a row to put the cursor on");
    while p.cursor() > at {
        p.handle(Key::Char('k'));
    }
    while p.cursor() < at {
        p.handle(Key::Char('j'));
    }
    cursor_name(p)
}

fn edit_of(o: Outcome) -> (Target, Option<std::path::PathBuf>) {
    match o {
        Outcome::Run(Request::Edit { target, file }) => (target, file),
        other => panic!("an edit: {other:?}"),
    }
}

#[test]
fn colon_e_with_no_path_opens_the_rows_directory() {
    let mut p = portal();
    let name = cursor_to(&mut p, |e| e.path.is_some());
    let (t, file) = edit_of(p.command(":e"));
    assert_eq!(t.name, name);
    assert_eq!(
        file, None,
        "the editor opens on the directory, as tde:edit does"
    );
}

#[test]
fn colon_e_resolves_a_path_against_the_cursor_rows_directory() {
    let mut p = portal();
    cursor_to(&mut p, |e| e.path.is_some());
    let dir = std::path::PathBuf::from(
        p.visible()
            .nth(p.cursor())
            .and_then(|e| e.path.clone())
            .expect("a directory"),
    );
    let (_, rel) = edit_of(p.command(":e Cargo.toml"));
    let (_, pct) = edit_of(p.command(":e %/Cargo.toml"));
    assert_eq!(rel, Some(dir.join("Cargo.toml")));
    assert_eq!(rel, pct, "% is the row's directory");
    let (_, abs) = edit_of(p.command(":e /path/to/elsewhere/notes.md"));
    assert_eq!(abs, Some("/path/to/elsewhere/notes.md".into()));
    // A file that does not exist goes to the editor as is: it opens a new file.
    let (_, new) = edit_of(p.command(":e src/not-yet.rs"));
    assert_eq!(new, Some(dir.join("src/not-yet.rs")));
    assert!(!dir.join("src/not-yet.rs").exists());
}

#[test]
fn colon_e_with_several_rows_marked_uses_the_cursor_row() {
    let mut p = portal().with_multi(true);
    let first = cursor_to(&mut p, |e| e.path.is_some());
    p.handle(Key::Char(' '));
    let dirs: Vec<String> = p.visible().filter_map(|e| e.path.clone()).collect();
    let second_dir = dirs
        .iter()
        .find(|d| {
            p.visible()
                .find(|e| e.name == first)
                .and_then(|e| e.path.as_ref())
                != Some(d)
        })
        .cloned()
        .expect("two rows in different directories");
    let second = cursor_to(&mut p, |e| e.path.as_ref() == Some(&second_dir));
    p.handle(Key::Char(' '));
    assert!(p.selection_len() >= 2, "both rows marked");
    let (t, file) = edit_of(p.command(":e README.md"));
    assert_eq!(t.name, second, "the cursor's row, not the first marked");
    assert_eq!(
        file,
        Some(std::path::Path::new(&second_dir).join("README.md"))
    );
}

#[test]
fn colon_e_on_a_row_with_no_directory_says_so_and_opens_nothing() {
    let mut p = portal();
    let name = cursor_to(&mut p, |e| e.path.is_none());
    for line in [":e", ":e Cargo.toml", ":e /path/to/notes.md"] {
        assert_eq!(p.command(line), Outcome::Continue, "{line}");
        assert_eq!(p.flash(), Some(format!("{name} has no directory").as_str()));
    }
    // The line's completion says the same before ⏎.
    let mut ctx = p.cmd_ctx();
    ctx.files = cmdline::files::Files::Sample;
    let c = cmdline::complete("e Car", &ctx);
    assert_eq!(c.problem, Some(format!("{name} has no directory")));
}

#[test]
fn colon_e_completes_from_the_samples_tree_under_fake() {
    let mut p = portal().with_sample_files();
    cursor_to(&mut p, |e| e.path.is_some());
    p.handle(Key::Char(':'));
    typed(&mut p, "e sr");
    p.handle(Key::Tab);
    assert_eq!(p.cmd_line().map(cmdline::LineEdit::text), Some("e src/"));
    typed(&mut p, "ma");
    p.handle(Key::Tab);
    assert_eq!(
        p.cmd_line().map(cmdline::LineEdit::text),
        Some("e src/main.rs")
    );
    let (_, file) = edit_of(p.handle(Key::Enter));
    assert!(file.is_some_and(|f| f.ends_with("src/main.rs")));
}

#[test]
fn send_to_agent_is_listed_as_the_a_a_chord_in_the_key_menu() {
    // Decision 57, amended: the menu opens on `a` and sends on `a`, so `a a` is a
    // deliberate chord, listed in `?` (send has no key of its own).
    let p = portal();
    let send = p
        .help_items()
        .into_iter()
        .find(|h| h.what == Action::Send.what())
        .expect("send in the key menu");
    assert_eq!(send.keys, "a a");
    assert_eq!(p.menu_chord(Action::Send).as_deref(), Some("a a"));
    // Rename keeps its own key, `R`, and is not listed as a chord.
    let rename = p
        .help_items()
        .into_iter()
        .find(|h| h.what == Action::Rename.what())
        .expect("rename");
    assert_eq!(rename.keys, "R");
}

/// Story tde-key-menu-case-filter: `A` finds the capital key, first; `a` matches
/// regardless of case. Outside History `A` is the Agents tab, in History its filter.
#[test]
fn the_key_menu_finds_a_capital_key_by_typing_it() {
    let mut p = portal();
    p.handle(Key::Esc);
    p.handle(Key::Char('?'));
    typed(&mut p, "a");
    let lower = p.help_shown().len();
    p.handle(Key::Backspace);
    typed(&mut p, "A");
    let upper = p.help_shown();
    assert!(upper.len() < lower, "{} of {lower}", upper.len());
    assert_eq!(
        upper.first().map(|h| (h.keys.as_str(), h.what.as_str())),
        Some(("A", "Agents"))
    );
    // Every match holds a capital A: case-sensitive.
    assert!(
        upper
            .iter()
            .all(|h| format!("{} {} {}", h.group, h.keys, h.what).contains('A'))
    );
    p.handle(Key::Esc);
    p.handle(Key::Char('H'));
    assert_eq!(p.mode(), Mode::History);
    p.handle(Key::Char('?'));
    typed(&mut p, "A");
    let in_history_upper = p.help_shown();
    let first = in_history_upper.first().expect("a match");
    assert!(first.keys.starts_with('A'), "{first:?}");
    assert_eq!(first.what, "keep only this agent, or stop");
    // `a` in History matches regardless of case: the capital `A` filter too, and
    // more besides, with History's own `A` kept in the list.
    p.handle(Key::Backspace);
    typed(&mut p, "a");
    let in_history_lower = p.help_shown();
    assert!(
        in_history_lower.len() > in_history_upper.len(),
        "{} of {}",
        in_history_lower.len(),
        in_history_upper.len()
    );
    assert!(
        in_history_lower
            .iter()
            .any(|h| h.keys.starts_with('A') && h.what == "keep only this agent, or stop"),
        "{in_history_lower:?}"
    );
    assert!(
        in_history_lower
            .iter()
            .any(|h| !format!("{} {} {}", h.group, h.keys, h.what).contains('A')),
        "lowercase-only matches too: {in_history_lower:?}"
    );
}

#[test]
fn rows_that_arrive_re_rank_around_the_query_and_keep_the_cursor_on_its_row() {
    let full = portal();
    let all = full.entries().clone();
    // The sessions first: every row but the projects and conversations.
    let mut first = all.clone();
    first
        .rows
        .retain(|r| !matches!(r.row, RowKind::Project | RowKind::Conversation));
    let mut p = Portal::new(Entries::default(), tde_adapters::fake::FAKE_NOW);
    assert_eq!(p.shown(), 0, "the first frame has no rows, and takes keys");
    typed(&mut p, "a");
    p.set_entries(first);
    assert_eq!(p.query(), "a");
    p.handle(Key::Down);
    let on = cursor_name(&p);
    assert!(!on.is_empty());
    let before = p.shown();
    p.set_entries(all);
    assert_eq!(p.query(), "a", "the query stays");
    assert_eq!(cursor_name(&p), on, "the cursor stays on its row");
    assert!(p.shown() > before, "the new rows are ranked in");
}

#[test]
fn parts_loading_show_until_every_one_is_in() {
    use crate::portal_feed::Source;
    use crate::section::Load;
    let mut p = portal();
    assert!(!p.loading());
    p.set_parts(vec![
        Part::new(Source::Sessions, Load::Ready(())),
        Part::new(Source::History, Load::loading()),
    ]);
    assert!(p.loading());
    p.set_parts(vec![Part::new(
        Source::History,
        Load::Failed("no store".into()),
    )]);
    assert!(!p.loading());
}

/// A portal with `yaml`'s actions and `facts`, its cursor on a row on this machine
/// in a sample checkout (a remote row is never probed).
fn with_actions_of(
    p: Portal,
    yaml: &str,
    facts: std::sync::Arc<dyn tde_core::custom_actions::Facts + Send + Sync>,
) -> Portal {
    let config =
        tde_core::Config::parse(yaml, std::path::Path::new("/path/to/config.yaml")).expect("valid");
    let mut p = p.with_actions(crate::custom::Actions::from_config(&config, facts).expect("binds"));
    let at = p
        .visible()
        .position(|e| {
            e.host_status == crate::HostStatus::Local
                && e.path
                    .as_deref()
                    .is_some_and(|d| d.starts_with("/path/to/src/"))
        })
        .expect("a local row in a checkout");
    for _ in 0..at {
        p.handle(Key::Down);
    }
    p
}

const LAZYGIT_AND_NOTES: &str = "actions:\n  - name: lazygit\n    run: lazygit -p {worktree}\n    when: {in: repo}\n    key: g\n  - name: notes\n    run: nvim {file}\n";

fn with_actions(p: Portal) -> Portal {
    with_actions_of(
        p,
        LAZYGIT_AND_NOTES,
        std::sync::Arc::new(tde_adapters::action_facts::SampleFacts),
    )
}

/// Let git's answers in, as the loop's frames do, until none is out.
fn settle(p: &mut Portal) {
    for _ in 0..400 {
        p.preview_tick();
        if !p.prober.busy() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("git never answered");
}

/// Sample facts that wait until the test lets them answer.
struct Gated {
    gate: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}

impl tde_core::custom_actions::Facts for Gated {
    fn checkout(&self, dir: &str) -> Option<tde_core::custom_actions::Checkout> {
        let _ = self.gate.lock().map(|r| r.recv());
        tde_adapters::action_facts::SampleFacts.checkout(dir)
    }
    fn change(&self, dir: &str) -> Option<String> {
        tde_adapters::action_facts::SampleFacts.change(dir)
    }
}

#[test]
fn the_actions_menu_offers_your_actions_that_apply_and_runs_one_by_its_key() {
    let mut p = with_actions(portal());
    p.handle(Key::Tab);
    settle(&mut p);
    assert_eq!(p.overlay(), Some(&Overlay::Actions { cursor: 0 }));
    let items = p.menu_items();
    assert_eq!(items.len(), MENU.len() + 1, "notes has no file: {items:?}");
    assert_eq!(items.last(), Some(&(Some('g'), "lazygit".to_owned())));
    let row = cursor_name(&p);
    match p.handle(Key::Char('g')) {
        Outcome::Run(Request::Open(prep)) => {
            assert_eq!(prep.name, "lazygit");
            assert!(
                prep.line.starts_with("TDE_WORKTREE='/path/to/")
                    && prep.line.contains(";\nlazygit -p '/path/to/"),
                "{row}: {}",
                prep.line
            );
        }
        other => panic!("{row}: {other:?}"),
    }
    assert_eq!(p.overlay(), None);
}

#[test]
fn the_actions_menu_opens_before_git_answers_and_runs_the_action_once_it_has() {
    let (tx, rx) = std::sync::mpsc::channel();
    let gated = Gated {
        gate: std::sync::Mutex::new(rx),
    };
    let yaml = "actions:\n  - name: lazygit\n    run: lazygit -p {worktree}\n    when: {in: repo}\n    key: g\n  - name: top\n    run: top\n  - name: notes\n    run: nvim {file}\n";
    let mut p = with_actions_of(portal(), yaml, std::sync::Arc::new(gated));
    let t = std::time::Instant::now();
    p.handle(Key::Tab);
    p.preview_tick();
    assert!(
        t.elapsed() < std::time::Duration::from_millis(500),
        "the menu never waits on git"
    );
    let items = p.menu_items();
    assert_eq!(
        &items[MENU.len()..],
        [
            (Some('g'), "lazygit (reading git…)".to_owned()),
            (Some('1'), "top".to_owned()),
        ],
        "top needs no git; notes has no file"
    );
    // Its key, pressed before git has answered, waits for it.
    assert_eq!(p.handle(Key::Char('g')), Outcome::Continue);
    assert!(p.flash().is_some_and(|f| f.contains("reading git")));
    assert_eq!(p.ready_action(), None);
    tx.send(()).expect("let git answer");
    let mut got = None;
    for _ in 0..400 {
        p.preview_tick();
        got = p.ready_action();
        if got.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    match got {
        Some(Request::Open(prep)) => assert_eq!(prep.name, "lazygit"),
        other => panic!("{other:?}"),
    }
    // Read once per directory: the menu opens on what git said.
    p.handle(Key::Tab);
    assert_eq!(
        p.menu_items().get(MENU.len()),
        Some(&(Some('g'), "lazygit".to_owned()))
    );
}

/// A portal whose actions read git through facts held until `gate` is let go, and
/// whose prober gives up after `deadline`.
fn with_gated_actions(deadline: std::time::Duration) -> (Portal, std::sync::mpsc::Sender<()>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let gated = Gated {
        gate: std::sync::Mutex::new(rx),
    };
    let mut p = with_actions_of(portal(), LAZYGIT_AND_NOTES, std::sync::Arc::new(gated));
    p.prober = crate::custom::Prober::with_deadline(p.prober.actions().clone(), deadline);
    (p, tx)
}

#[test]
fn an_action_waiting_on_a_hung_git_is_dropped_at_the_deadline_and_says_so() {
    let (mut p, tx) = with_gated_actions(std::time::Duration::from_millis(30));
    assert_eq!(p.command(":run lazygit"), Outcome::Continue);
    assert!(p.preview_busy(), "waiting on git");
    std::thread::sleep(std::time::Duration::from_millis(60));
    p.preview_tick();
    assert_eq!(p.ready_action(), None);
    let flash = p.flash().unwrap_or_default().to_owned();
    assert!(flash.contains("git didn't answer"), "{flash}");
    assert!(flash.contains("action not run"), "{flash}");
    assert!(
        !p.preview_busy(),
        "a hung git does not keep the portal waking"
    );
    // Git answers late: the dropped action still does not open.
    tx.send(()).expect("let git answer");
    for _ in 0..100 {
        p.preview_tick();
        assert_eq!(p.ready_action(), None);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[test]
fn esc_cancels_an_action_waiting_on_git() {
    let (mut p, tx) = with_gated_actions(std::time::Duration::from_secs(30));
    // With nothing open, Esc only cancels.
    assert_eq!(p.command(":run lazygit"), Outcome::Continue);
    assert_eq!(p.handle(Key::Esc), Outcome::Continue);
    assert!(p.flash().is_some_and(|f| f.contains("lazygit: cancelled")));
    assert!(p.pending_run.is_none());
    // Run from the menu, then the menu opened again and closed with Esc.
    p.handle(Key::Tab);
    assert_eq!(p.handle(Key::Char('g')), Outcome::Continue);
    assert!(p.flash().is_some_and(|f| f.contains("reading git")));
    p.handle(Key::Tab);
    assert_eq!(p.handle(Key::Esc), Outcome::Continue);
    assert_eq!(p.overlay(), None);
    assert!(p.flash().is_some_and(|f| f.contains("cancelled")));
    assert!(p.pending_run.is_none());
    tx.send(()).expect("let git answer");
    settle(&mut p);
    assert_eq!(p.ready_action(), None, "cancelled, so never opened");
}

#[test]
fn an_action_keyed_like_the_menus_own_keys_gets_a_digit() {
    let yaml = "actions:\n  - name: kk\n    run: top\n    key: k\n  - name: qq\n    run: htop\n    key: q\n";
    let mut p = with_actions_of(
        portal(),
        yaml,
        std::sync::Arc::new(tde_adapters::action_facts::SampleFacts),
    );
    p.handle(Key::Tab);
    settle(&mut p);
    let items = p.menu_items();
    assert_eq!(
        &items[MENU.len()..],
        [(Some('1'), "kk".to_owned()), (Some('2'), "qq".to_owned())]
    );
    // k still moves up and q still closes.
    p.handle(Key::Char('k'));
    assert_eq!(
        p.overlay(),
        Some(&Overlay::Actions {
            cursor: items.len() - 1
        })
    );
    assert_eq!(p.handle(Key::Char('q')), Outcome::Continue);
    assert_eq!(p.overlay(), None);
    p.handle(Key::Tab);
    settle(&mut p);
    assert!(matches!(
        p.handle(Key::Char('1')),
        Outcome::Run(Request::Open(o)) if o.name == "kk"
    ));
}

#[test]
fn run_on_the_command_line_opens_an_action_or_says_why_it_is_hidden() {
    let mut p = with_actions(portal());
    // Git has not answered for the row yet: it opens once git has.
    assert_eq!(p.command(":run lazygit"), Outcome::Continue);
    settle(&mut p);
    assert!(matches!(p.ready_action(), Some(Request::Open(_))));
    assert!(matches!(
        p.command(":run lazygit"),
        Outcome::Run(Request::Open(_))
    ));
    assert_eq!(p.command(":run notes"), Outcome::Continue);
    let flash = p.flash().unwrap_or_default().to_owned();
    assert!(flash.contains("notes: not for"), "{flash}");
    assert!(flash.contains("{file} has no value here"), "{flash}");
    assert_eq!(p.command(":run nosuch"), Outcome::Continue);
    assert!(p.flash().is_some_and(|f| f.contains("nosuch")));
    // Without actions the menu is the built-in one.
    let mut plain = portal();
    plain.handle(Key::Esc);
    plain.handle(Key::Tab);
    assert_eq!(plain.menu_items().len(), MENU.len());
}

#[test]
fn the_built_in_menu_items_are_the_ones_the_config_names() {
    let names: Vec<&str> = MENU.iter().map(|(_, a, _)| a.name()).collect();
    assert_eq!(
        names,
        tde_core::custom_actions::binds::PORTAL_MENU,
        "menus.portal checks built-in names against this list"
    );
    let letters: Vec<char> = MENU.iter().map(|(k, _, _)| *k).collect();
    assert_eq!(
        letters,
        tde_core::custom_actions::binds::PORTAL_MENU_LETTERS,
        "presets and configure keep off these letters"
    );
}

#[test]
fn menus_portal_reorders_hides_and_heads_the_actions_menu() {
    let yaml = format!(
        "{LAZYGIT_AND_NOTES}menus:\n  portal:\n    - items: [lazygit, tde:rename]\n    \
         - title: session\n      items: [tde:kill, tde:switch]\n"
    );
    let mut p = with_actions_of(
        portal(),
        &yaml,
        std::sync::Arc::new(tde_adapters::action_facts::SampleFacts),
    );
    p.handle(Key::Tab);
    settle(&mut p);
    let items = p.menu_items();
    assert_eq!(
        items,
        vec![
            (Some('g'), "lazygit".to_owned()),
            (Some('r'), "rename".to_owned()),
            (Some('x'), "kill".to_owned()),
            (Some('s'), "switch".to_owned()),
        ],
        "new, $EDITOR, copy path … hidden; rename moved first"
    );
    let heads: Vec<Option<String>> = p.menu_entries().into_iter().map(|e| e.heading).collect();
    assert_eq!(heads, [None, None, Some("session".to_owned()), None]);
    // A hidden built-in is no chord either: `a a` (send) is gone with it.
    assert_eq!(p.menu_chord(Action::Send), None);
    // A hidden item's letter runs nothing: the menu stays open.
    assert_eq!(p.handle(Key::Char('n')), Outcome::Continue);
    assert_eq!(p.overlay(), Some(&Overlay::Actions { cursor: 0 }));
}

#[test]
fn a_portal_key_of_yours_runs_the_action_on_the_cursors_row_in_normal_mode() {
    let yaml = format!("{LAZYGIT_AND_NOTES}keys:\n  normal:\n    G: lazygit\n");
    let mut p = with_actions_of(
        portal(),
        &yaml,
        std::sync::Arc::new(tde_adapters::action_facts::SampleFacts),
    );
    // Typed in search, as any letter.
    let mut typed = portal();
    typed.handle(Key::Char('G'));
    assert_eq!(typed.query(), "G");
    p.handle(Key::Esc);
    let mut out = p.handle(Key::Char('G'));
    if matches!(out, Outcome::Continue) {
        settle(&mut p);
        out = p.ready_action().map_or(Outcome::Continue, Outcome::Run);
    }
    match out {
        Outcome::Run(Request::Open(prep)) => assert_eq!(prep.name, "lazygit"),
        other => panic!("{other:?}"),
    }
    // `G` was the last row: the key is yours now, and `?` says so.
    assert!(
        p.help_items()
            .iter()
            .any(|h| h.keys == "G" && h.what == "run lazygit on the row")
    );
}

#[test]
fn a_bind_on_a_default_portal_key_is_refused_unless_it_overrides() {
    // Refused when the config loads.
    let config = |extra: &str| {
        tde_core::Config::parse(
            &format!("{LAZYGIT_AND_NOTES}    bind: [{{key: j, scope: portal{extra}}}]\n"),
            std::path::Path::new("/path/to/config.yaml"),
        )
    };
    let err = config("").expect_err("j is tde:down").to_string();
    assert!(
        err.contains("actions[notes].bind[0]")
            && err.contains("tde:down")
            && err.contains("override: true"),
        "{err}"
    );
    let b =
        crate::custom::bindings(&config(", override: true").expect("override")).expect("override");
    assert!(
        b.iter()
            .any(|b| b.key == Key::Char('j') && b.action == "notes")
    );
    // `g` starts `gg`, `gt`: a prefix of tde's own is taken too.
    let err = tde_core::Config::parse(
        &format!("{LAZYGIT_AND_NOTES}    bind: [{{key: g, scope: portal}}]\n"),
        std::path::Path::new("/path/to/config.yaml"),
    )
    .expect_err("g starts gg")
    .to_string();
    assert!(err.contains("the start of a portal key"), "{err}");
    // A free key needs nothing.
    let c = tde_core::Config::parse(
        &format!("{LAZYGIT_AND_NOTES}    bind: [{{key: M-n, scope: portal}}]\n"),
        std::path::Path::new("/path/to/config.yaml"),
    )
    .expect("valid");
    assert!(crate::custom::bindings(&c).is_ok());
}

/// Portal over the card sample with cli's two agents set to `a` (claude, %11) and `b`
/// (pi, %12), the done result of `seen` already viewed.
fn cli_portal(a: State, b: State, seen: &[&str]) -> Portal {
    let items: Vec<_> = Fake::card()
        .snapshot()
        .expect("snapshot")
        .into_iter()
        .map(|mut i| {
            match i.id.as_str() {
                "agent:host-a:%11" => i.state = Some(a),
                "agent:host-a:%12" => i.state = Some(b),
                _ => {}
            }
            i
        })
        .collect();
    let g = Graph::build(items).expect("graph");
    Portal::new(
        Entries::build(&g.view(ProfileFilter::only(Profile::Personal))),
        tde_adapters::fake::FAKE_NOW,
    )
    .with_viewed(seen.iter().map(|s| ItemId::new(*s)).collect())
}

fn cli_attention(p: &Portal) -> Option<Attention> {
    let row = p
        .entries()
        .rows
        .iter()
        .find(|e| e.row == RowKind::Session && e.name == "cli")
        .expect("cli");
    p.attention_of(row)
}

/// Lead order (story tde-rollup-needs-input-only): blocked, error, done-unseen. A
/// session with an error agent and a done agent leads with the error, so `]a` says
/// error whether or not the done result was seen. (Master led with the done agent,
/// and a done result already seen hid the error from the cycle.)
#[test]
fn a_session_with_an_error_and_a_done_agent_cycles_as_error() {
    let p = cli_portal(State::Done, State::Error, &[]);
    assert_eq!(cli_attention(&p), Some(Attention::Error));
    assert!(p.can_cycle());
    // The done result seen: the error is not hidden by it.
    let p = cli_portal(State::Done, State::Error, &["agent:host-a:%11"]);
    assert_eq!(cli_attention(&p), Some(Attention::Error));
    let p = cli_portal(State::Error, State::Done, &["agent:host-a:%12"]);
    assert_eq!(cli_attention(&p), Some(Attention::Error));
}

#[test]
fn a_done_agent_cycles_until_it_is_seen() {
    let p = cli_portal(State::Done, State::Working, &[]);
    assert_eq!(cli_attention(&p), Some(Attention::DoneUnseen));
    let p = cli_portal(State::Done, State::Working, &["agent:host-a:%11"]);
    assert_eq!(cli_attention(&p), None);
}

/// Two done agents in cli, the one that would lead by state already seen: the row
/// leads with the agent not seen, so what the row says, `]a` and `⏎` agree
/// (review round 2: the row said `done` while `]a` skipped it).
#[test]
fn a_seen_done_agent_does_not_lead_over_one_not_seen() {
    let p = cli_portal(State::Done, State::Done, &["agent:host-a:%11"]);
    let row = p
        .entries()
        .rows
        .iter()
        .find(|e| e.row == RowKind::Session && e.name == "cli")
        .expect("cli");
    assert_eq!(
        row.agent.as_ref().map(ItemId::as_str),
        Some("agent:host-a:%12")
    );
    assert_eq!(
        row.rollup(&HashSet::from([ItemId::new("agent:host-a:%11")])),
        tde_core::rollup::Rollup::Needs(Attention::DoneUnseen)
    );
    assert_eq!(
        cli_attention(&p),
        Some(Attention::DoneUnseen),
        "]a stops here"
    );
    assert!(p.can_cycle());
    assert!(
        row.pane
            .as_ref()
            .is_some_and(|pane| pane.as_str().contains("%12")),
        "⏎ jumps to the unseen agent's pane: {:?}",
        row.pane
    );
}

/// Under a search every tab counts the rows of its mode the query matches, so the
/// tab you are on agrees with the list under it, and no tab reads more than it held
/// before the search (the counts used to jump to every saved conversation).
#[test]
fn a_search_counts_each_tab_by_the_rows_it_matches() {
    let mut p = portal();
    let before: Vec<(Mode, usize)> = Mode::ALL.into_iter().map(|m| (m, p.count(m))).collect();
    typed(&mut p, "dotf");
    for m in Mode::ALL.into_iter().filter(|m| *m != Mode::History) {
        p.set_mode(m);
        assert_eq!(p.count(m), p.shown(), "{m:?}: the tab and its list agree");
    }
    let held = |m: Mode| before.iter().find(|(x, _)| *x == m).map_or(0, |&(_, n)| n);
    assert!(
        Mode::ALL
            .into_iter()
            .filter(|m| *m != Mode::History)
            .any(|m| p.count(m) < held(m)),
        "a search narrows at least one tab: {before:?}"
    );
    // Clearing the search puts the counts back.
    for _ in 0..4 {
        p.handle(Key::Backspace);
    }
    let after: Vec<(Mode, usize)> = Mode::ALL.into_iter().map(|m| (m, p.count(m))).collect();
    assert_eq!(before, after);
}

/// The search line's `n of total` still reads against what the search goes through
/// (every row of the mode), while the tab counts the matches.
#[test]
fn the_total_a_search_goes_through_is_the_whole_mode() {
    let mut p = portal();
    typed(&mut p, "dotf");
    assert!(p.total(Mode::All) >= p.shown());
    assert_eq!(p.total(Mode::All), p.entries().count(Mode::All));
    assert!(p.count(Mode::All) <= p.total(Mode::All));
}

/// The name of a row on this machine, one a search finds first.
fn local_row(p: &Portal) -> String {
    p.entries()
        .rows
        .iter()
        .find(|e| e.host == HostId::new("host-a") && e.row == RowKind::Session)
        .map(|e| e.name.clone())
        .expect("the sample has a session on this machine")
}

/// `C-r` in normal mode asks the host the cursor is on again when it is a remote
/// one, else every host that is down; with none to ask it says so, and the portal
/// stays open.
#[test]
fn c_r_asks_the_host_under_the_cursor_again_or_every_host_that_is_down() {
    let mut p = portal();
    let down: Vec<HostId> = p
        .entries()
        .hosts_with(HostStatus::Down)
        .map(|h| h.id.clone())
        .collect();
    assert_eq!(
        down,
        [HostId::new("host-d")],
        "the sample has one down host"
    );
    // On a row of the down host.
    typed(&mut p, "api-ios-build");
    p.handle(Key::Esc);
    assert_eq!(p.input(), InputMode::Normal);
    assert_eq!(
        p.handle(Key::Ctrl('r')),
        Outcome::Run(Request::RetryHosts(vec![HostId::new("host-d")]))
    );
    // A remote host that answered is asked again too, on the first row.
    let mut p = portal();
    p.handle(Key::Esc);
    let first = p.cursor_entry().map(|e| e.host.clone()).expect("a row");
    assert_eq!(first, HostId::new("host-b"));
    assert_eq!(
        p.handle(Key::Ctrl('r')),
        Outcome::Run(Request::RetryHosts(vec![first]))
    );
    // On a row of this machine: every host that is down.
    let mut p = portal();
    let mine = local_row(&p);
    typed(&mut p, &mine);
    p.handle(Key::Esc);
    let on = p.cursor_entry().map(|e| e.host.clone()).expect("a row");
    assert_eq!(on, HostId::new("host-a"), "{mine} is on this machine");
    assert_eq!(
        p.handle(Key::Ctrl('r')),
        Outcome::Run(Request::RetryHosts(down))
    );
    // Nothing down and a local row: nothing to ask, and it says so.
    let mut p = portal();
    p.entries.hosts.retain(|h| h.status != HostStatus::Down);
    typed(&mut p, &mine);
    p.handle(Key::Esc);
    assert_eq!(p.handle(Key::Ctrl('r')), Outcome::Continue);
    assert_eq!(p.flash(), Some("no host to ask again"));
}

/// In insert mode `C-r` is not this: fzf's History tab keeps it.
#[test]
fn c_r_in_insert_mode_does_not_ask_hosts() {
    let mut p = portal();
    assert_eq!(p.input(), InputMode::Insert);
    let out = p.handle(Key::Ctrl('r'));
    assert!(
        !matches!(out, Outcome::Run(Request::RetryHosts(_))),
        "{out:?}"
    );
}
