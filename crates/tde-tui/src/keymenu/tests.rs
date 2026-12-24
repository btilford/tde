use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tde_core::keys::KeysConfig;
use tde_core::{IconSet, Theme};
use unicode_width::UnicodeWidthStr;

use super::*;
use crate::keys::parse_keys;

fn exports() -> Exports {
    let k = |s: &str| parse_keys(s).expect("keys");
    Exports {
        launch: vec![k("C-s")],
        jump: vec![k("'")],
        nav_toggle: k("a n"),
        attention: k("a a"),
        dash: k("a d"),
        context_toggle: k("a c"),
        command: k(":"),
        ..Exports::default()
    }
}

fn menu() -> KeyMenu {
    let keys = KeysConfig::default();
    let keymap = Keymap::from_config(&keys).expect("keymap");
    let nav = NavKeys::from_config(&keys).expect("nav keys");
    let mut entries = tde_entries(&keymap, &nav, Some(&exports()));
    entries.extend(live_entries(
        Source::Tmux,
        &sample_bindings(Source::Tmux),
        true,
    ));
    entries.extend(live_entries(
        Source::Rex,
        &sample_bindings(Source::Rex),
        true,
    ));
    let g = |source, from: &str| Group {
        source,
        from: from.to_owned(),
    };
    KeyMenu::new(
        vec![
            g(Source::Tde, ""),
            g(Source::Tmux, "from tmux list-keys"),
            g(Source::Rex, "from rex keymap"),
        ],
        entries,
    )
}

fn typed(m: &mut KeyMenu, s: &str) {
    for c in s.chars() {
        m.key(Key::Char(c));
    }
}

fn screen(m: &KeyMenu, cols: u16, rows: u16) -> String {
    let area = Rect::new(0, 0, cols, rows);
    let mut buf = Buffer::empty(area);
    render_key_menu(
        m,
        &Look::new(Theme::default(), IconSet::Unicode),
        area,
        &mut buf,
    );
    (0..rows)
        .map(|y| {
            (0..cols)
                .map(|x| buf[(x, y)].symbol().to_owned())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn smart_case_matches_a_capital_exactly_and_lowercase_either_way() {
    assert!(matches("A Agents", "A"));
    assert!(!matches("a archive", "A"));
    assert!(matches("A Agents", "a"));
    assert!(matches("a archive", "a"));
    assert!(matches("prefix % split-window -h", "split h"));
    assert!(!matches("prefix % split-window -h", "split v"));
}

#[test]
fn one_key_queries_find_the_keys_bound_to_it() {
    assert!(bound_to("A", "A"));
    assert!(bound_to("prefix A", "A"));
    assert!(bound_to("j  down", "down"));
    assert!(bound_to("m {letter}", "m"));
    assert!(!bound_to("prefix A", "a"));
    assert!(!bound_to("Agents", "Agents"), "a word, not a key");
    assert!(bound_to("C-s  enter", "C-s"));
    let items = vec![("x", "g A"), ("y", "a"), ("y", "A"), ("z", "b")];
    let ordered = order(items, |i| i.0.to_owned(), |i| i.1.to_owned(), "A");
    // Both groups hold an `A`, so they keep their order; inside each, `A` leads.
    assert_eq!(ordered, [("x", "g A"), ("y", "A"), ("y", "a"), ("z", "b")]);
    let items = vec![("x", "b"), ("y", "a"), ("y", "A")];
    let ordered = order(items, |i| i.0.to_owned(), |i| i.1.to_owned(), "A");
    assert_eq!(ordered, [("y", "A"), ("y", "a"), ("x", "b")]);
}

#[test]
fn split_finds_the_mux_keys_and_says_tde_has_none() {
    let mut m = menu();
    let total = m.entries().len();
    typed(&mut m, "split");
    let shown: Vec<(Source, String)> = m
        .shown()
        .iter()
        .map(|e| (e.source, e.keys.clone()))
        .collect();
    assert_eq!(
        shown,
        [
            (Source::Tmux, "prefix %".to_owned()),
            (Source::Tmux, "prefix \"".to_owned()),
            (Source::Rex, "prefix |".to_owned()),
            (Source::Rex, "prefix -".to_owned()),
        ]
    );
    let s = screen(&m, 120, 24);
    assert!(s.contains(&format!("4 of {total}")), "{s}");
    assert!(s.contains("TMUX · from tmux list-keys"), "{s}");
    assert!(s.contains("no match in TDE keys"), "{s}");
    let tmux = s.find("TMUX").expect("tmux");
    let tde = s.find("\u{2502} TDE").expect("tde heading");
    assert!(tmux < tde, "TDE with no match goes last:\n{s}");
    assert!(s.contains("split-window -h"), "{s}");
    assert!(s.contains("C-y copy the binding"), "{s}");
}

#[test]
fn the_tde_group_has_the_sub_prefix_the_portal_and_the_nav() {
    let m = menu();
    let tde: Vec<&Entry> = m
        .entries()
        .iter()
        .filter(|e| e.source == Source::Tde)
        .collect();
    let find = |keys: &str| tde.iter().find(|e| e.keys == keys).copied();
    let portal = find("prefix a p").expect("prefix a p");
    assert_eq!(portal.what, "portal");
    assert_eq!(portal.run, Run::Sub(Key::Char('p')));
    assert_eq!(
        find("prefix a o").map(|e| e.run),
        Some(Run::Sub(Key::Char('o'))),
        "observe is live"
    );
    // The send-to-agent chord (decision 57 as amended).
    assert!(tde.iter().any(|e| e.keys == "a a"), "{tde:?}");
    assert!(tde.iter().any(|e| e.detail.starts_with("nav:")), "{tde:?}");
    assert!(tde.iter().any(|e| e.detail == "tde:keys"), "{tde:?}");
}

#[test]
fn enter_runs_what_runs_and_says_what_the_rest_does() {
    let mut m = menu();
    typed(&mut m, "prefix a p");
    assert_eq!(m.current().map(|e| e.keys.as_str()), Some("prefix a p"));
    let Outcome::Run(i) = m.key(Key::Enter) else {
        panic!("prefix a p runs");
    };
    assert_eq!(m.entries()[i].run, Run::Sub(Key::Char('p')));

    let mut m = menu();
    typed(&mut m, "tde:keys");
    assert_eq!(m.key(Key::Enter), Outcome::Continue);
    let s = screen(&m, 120, 24);
    assert!(s.contains("(in the portal)"), "{s}");
}

#[test]
fn esc_closes_at_once_with_nothing_typed_else_goes_to_normal_mode() {
    let mut m = menu();
    assert_eq!(m.key(Key::Esc), Outcome::Close);
    let mut m = menu();
    typed(&mut m, "sp");
    assert!(screen(&m, 120, 24).contains("esc normal"));
    assert_eq!(m.key(Key::Esc), Outcome::Continue);
    assert!(!m.insert());
    assert!(screen(&m, 120, 24).contains("NOR"));
    // j moves in normal mode rather than typing.
    m.key(Key::Char('j'));
    assert_eq!(m.query(), "sp");
    assert_eq!(m.key(Key::Char('q')), Outcome::Close);
    let mut m = menu();
    typed(&mut m, "sp");
    m.key(Key::Esc);
    assert_eq!(m.key(Key::Esc), Outcome::Close);
}

#[test]
fn c_y_copies_the_bind_line() {
    let mut m = menu();
    typed(&mut m, "split-window -h");
    assert_eq!(
        m.key(Key::Ctrl('y')),
        Outcome::Copy("bind-key -T prefix % split-window -h".to_owned())
    );
    // Said once the run loop wrote it, as the portal says its copies.
    assert!(!screen(&m, 120, 24).contains("copied"));
    m.copied(Ok(()));
    assert!(
        screen(&m, 120, 24).contains("copied the binding of prefix %"),
        "{}",
        screen(&m, 120, 24)
    );
    m.copied(Err("broken pipe".to_owned()));
    assert!(screen(&m, 120, 24).contains("could not copy: broken pipe"));
}

/// The copied line is one `.tmux.conf` takes back: keys tmux reads as syntax are
/// quoted, `-r` and the table are kept.
#[test]
fn the_copied_tmux_line_quotes_its_key_and_keeps_r_and_the_table() {
    let b = |prefix, keys: &str, command: &str, repeat| Bind {
        prefix,
        keys: keys.to_owned(),
        command: command.to_owned(),
        note: String::new(),
        repeat,
    };
    let line = |bind: Bind| live_entries(Source::Tmux, &[bind], true)[0].copy.clone();
    assert_eq!(
        line(b(true, "C-b ;", "last-pane", false)),
        "bind-key -T prefix \"\\;\" last-pane"
    );
    assert_eq!(
        line(b(true, "C-b #", "list-buffers", false)),
        "bind-key -T prefix \"#\" list-buffers"
    );
    assert_eq!(
        line(b(true, "C-b \"", "split-window -v", false)),
        "bind-key -T prefix '\"' split-window -v"
    );
    assert_eq!(
        line(b(true, "C-b '", "command-prompt", false)),
        "bind-key -T prefix \"'\" command-prompt"
    );
    assert_eq!(
        line(b(true, "C-b \\", "send-prefix", false)),
        "bind-key -T prefix '\\' send-prefix"
    );
    assert_eq!(
        line(b(true, "C-b Up", "select-pane -U", true)),
        "bind-key -r -T prefix Up select-pane -U"
    );
    assert_eq!(
        line(b(false, "M-Up", "resize-pane -U", true)),
        "bind-key -r -T root M-Up resize-pane -U"
    );
}

/// Board SurfKeys: a tmux key reads as what it does, its command on the right.
#[test]
fn a_noted_key_reads_as_its_note_with_the_command_on_the_right() {
    let mut m = menu();
    typed(&mut m, "split");
    let e = m.shown()[0].clone();
    assert_eq!(
        (e.keys.as_str(), e.what.as_str(), e.detail.as_str()),
        ("prefix %", "split pane left/right", "split-window -h")
    );
    let s = screen(&m, 120, 24);
    let row = s
        .lines()
        .find(|l| l.contains("prefix %"))
        .expect("the % row");
    assert!(
        row.contains("split pane left/right") && row.trim_end().ends_with("split-window -h   │"),
        "{row}"
    );
    // A key with no note keeps its command as the description.
    let bare = live_entries(
        Source::Tmux,
        &[Bind {
            prefix: true,
            keys: "C-b c".to_owned(),
            command: "new-window".to_owned(),
            ..Bind::default()
        }],
        true,
    );
    assert_eq!(
        (bare[0].what.as_str(), bare[0].detail.as_str()),
        ("new-window", "")
    );
}

/// The "starts with" ranking uses the filter's smart case: `New` puts what starts
/// with a capital `New` first, not `new-window`.
#[test]
fn starts_with_ranks_by_the_same_case_rule_as_the_filter() {
    assert!(starts_with("new-window", "new"));
    assert!(starts_with("New window", "new"));
    assert!(!starts_with("new-window", "New"));
    assert!(starts_with("New window", "New"));
    let e = |what: &str| Entry {
        source: Source::Tmux,
        keys: "x".to_owned(),
        what: what.to_owned(),
        detail: String::new(),
        run: Run::None,
        copy: String::new(),
        note: String::new(),
    };
    let mut m = KeyMenu::new(
        vec![Group {
            source: Source::Tmux,
            from: String::new(),
        }],
        vec![e("make a new-window"), e("new-window"), e("New window")],
    );
    typed(&mut m, "New");
    let shown: Vec<&str> = m.shown().iter().map(|e| e.what.as_str()).collect();
    assert_eq!(shown, ["New window"]);
    m.key(Key::Ctrl('u'));
    typed(&mut m, "new");
    let shown: Vec<&str> = m.shown().iter().map(|e| e.what.as_str()).collect();
    assert_eq!(shown, ["new-window", "New window", "make a new-window"]);
}

#[test]
fn a_capital_query_finds_the_capital_key_first() {
    let mut m = menu();
    typed(&mut m, "a");
    let lower = m.shown().len();
    m.key(Key::Backspace);
    typed(&mut m, "A");
    let shown = m.shown();
    assert!(shown.len() < lower, "{} of {lower}", shown.len());
    assert!(bound_to(&shown[0].keys, "A"), "{:?}", shown[0]);
}

#[test]
fn nothing_matching_every_word_falls_back_to_fuzzy() {
    let mut m = menu();
    typed(&mut m, "splitwin");
    assert!(
        m.shown().iter().any(|e| e.detail == "split-window -h"),
        "{:?}",
        m.shown()
    );
}

#[test]
fn narrow_drops_the_command_column_and_the_group_notes() {
    let mut m = menu();
    typed(&mut m, "split");
    let s = screen(&m, 48, 20);
    assert!(s.lines().all(|l| l.width() <= 48), "{s}");
    assert!(s.contains("─ tde ─"), "{s}");
    assert!(s.contains("keys ─╮"), "{s}");
    assert!(
        s.contains("TMUX") && !s.contains("from tmux list-keys"),
        "{s}"
    );
    assert!(!s.contains("C-y"), "{s}");
    assert!(s.contains("⏎ run"), "{s}");
    let wide = screen(&m, 120, 24);
    assert!(wide.lines().all(|l| l.width() <= 120), "{wide}");
}

#[test]
fn a_group_with_no_keys_read_says_so() {
    let keys = KeysConfig::default();
    let keymap = Keymap::from_config(&keys).expect("keymap");
    let nav = NavKeys::from_config(&keys).expect("nav keys");
    let mut m = KeyMenu::new(
        vec![
            Group {
                source: Source::Tde,
                from: String::new(),
            },
            Group {
                source: Source::Rex,
                from: "not read: not in Rex and no keys.rex".to_owned(),
            },
        ],
        tde_entries(&keymap, &nav, None),
    );
    typed(&mut m, "Agents");
    let s = screen(&m, 120, 30);
    assert!(
        s.contains("REX · not read: not in Rex and no keys.rex"),
        "{s}"
    );
    assert!(s.contains("no Rex keys read"), "{s}");
}

#[test]
fn a_mux_key_replays_in_its_table_once_the_popup_closed() {
    let b = |prefix, keys: &str| Bind {
        prefix,
        keys: keys.to_owned(),
        ..Bind::default()
    };
    assert_eq!(
        tmux_replay_binding(&b(true, "C-b %")).as_deref(),
        Some("switch-client -T prefix ; send-keys -K -H 25")
    );
    assert_eq!(
        tmux_replay_binding(&b(false, "C-h")).as_deref(),
        Some("send-keys -K 'C-h'")
    );
    assert_eq!(
        tmux_replay_binding(&b(true, "C-b S-Up")).as_deref(),
        Some("switch-client -T prefix ; send-keys -K 'S-Up'")
    );
    assert_eq!(
        tmux_replay_sub(Key::Char('p')).as_deref(),
        Some("switch-client -T tde-nav ; send-keys -K -H 70")
    );
}

#[test]
fn a_bind_file_lists_its_prefix_table_and_root_keys() {
    let binds =
        crate::bindfiles::parse_tmux("bind | split-window -h\nbind -n C-h select-pane -L\n");
    let e = file_entries(Source::Tmux, &binds, "tmux.conf");
    let split = e.iter().find(|e| e.keys == "prefix |").expect("prefix |");
    assert_eq!(split.detail, "tmux.conf:1");
    assert!(split.what.contains("split-window -h"));
    assert_eq!(split.run, Run::None);
    // tmux's defaults, with tmux's own note.
    assert!(
        e.iter()
            .any(|e| e.keys == "prefix c" && e.detail == "tmux default")
    );
    assert!(e.iter().any(|e| e.keys == "C-h"));
    let rex = crate::bindfiles::parse_rex("rex.bind(\"ctrl+b>|\", \"block.split\")\n");
    let e = file_entries(Source::Rex, &rex, "keys.lua");
    assert!(e.iter().any(|e| e.keys == "prefix |"), "{e:?}");
}

#[test]
fn the_multiplexer_group_spins_until_its_keys_arrive_and_the_query_stays() {
    let keys = KeysConfig::default();
    let keymap = Keymap::from_config(&keys).expect("keymap");
    let nav = NavKeys::from_config(&keys).expect("nav keys");
    let entries = tde_entries(&keymap, &nav, Some(&exports()));
    let g = |source| Group {
        source,
        from: String::new(),
    };
    let mut m = KeyMenu::new(vec![g(Source::Tde), g(Source::Tmux)], entries);
    m.loading(Source::Tmux, "tmux list-keys");
    assert!(m.is_loading());
    // The first frame: tde's keys, and a spinner where tmux's go.
    let s = screen(&m, 100, 40);
    assert!(s.contains("tmux ⠋ · ") || s.contains("tmux ⠙ · "), "{s}");
    // Its place in the list, below tde's keys.
    let s = screen(&m, 100, 200);
    assert!(s.contains("reading tmux list-keys"), "{s}");
    typed(&mut m, "s");
    m.key(Key::Down);
    let on = m.current().map(|e| e.keys.clone());
    assert!(on.is_some());
    m.fill(
        Source::Tmux,
        live_entries(Source::Tmux, &sample_bindings(Source::Tmux), true),
        "from tmux list-keys",
    );
    assert!(!m.is_loading());
    assert_eq!(m.query(), "s");
    assert_eq!(m.current().map(|e| e.keys.clone()), on, "the cursor stays");
    let s = screen(&m, 100, 200);
    assert!(s.contains("from tmux list-keys"), "{s}");
    assert!(!s.contains("reading tmux"), "{s}");
}

#[test]
fn a_read_that_failed_says_why_in_its_group() {
    let keys = KeysConfig::default();
    let keymap = Keymap::from_config(&keys).expect("keymap");
    let nav = NavKeys::from_config(&keys).expect("nav keys");
    let g = |source| Group {
        source,
        from: String::new(),
    };
    let mut m = KeyMenu::new(
        vec![g(Source::Tde), g(Source::Rex)],
        tde_entries(&keymap, &nav, Some(&exports())),
    );
    m.loading(Source::Rex, "rex keymap");
    m.fill(Source::Rex, Vec::new(), "not read: timed out");
    let s = screen(&m, 120, 200);
    assert!(
        s.contains("no rex keys read") || s.contains("no Rex keys read"),
        "{s}"
    );
    assert!(s.contains("not read: timed out"), "{s}");
}

#[test]
fn keys_that_land_take_their_groups_place_and_nothing_above_moves() {
    let keys = KeysConfig::default();
    let keymap = Keymap::from_config(&keys).expect("keymap");
    let nav = NavKeys::from_config(&keys).expect("nav keys");
    let g = |source| Group {
        source,
        from: String::new(),
    };
    let tmux = || live_entries(Source::Tmux, &sample_bindings(Source::Tmux), true);
    let tde = || tde_entries(&keymap, &nav, Some(&exports()));
    // A one-key query that, with every key there at once, ranks tmux's group first
    // (a tmux key is bound to it) while tde's still has matches.
    let query = ["[", "c", "z", "s"]
        .into_iter()
        .find(|q| {
            let mut whole = KeyMenu::new(vec![g(Source::Tde), g(Source::Tmux)], {
                let mut e = tde();
                e.extend(tmux());
                e
            });
            typed(&mut whole, q);
            let shown = whole.shown();
            shown.first().is_some_and(|e| e.source == Source::Tmux)
                && shown.iter().any(|e| e.source == Source::Tde)
        })
        .expect("a query tmux's group ranks first for");
    let mut m = KeyMenu::new(vec![g(Source::Tde), g(Source::Tmux)], tde());
    m.loading(Source::Tmux, "tmux list-keys");
    typed(&mut m, query);
    m.key(Key::Down);
    let on = m.current().map(|e| e.keys.clone());
    let before = screen(&m, 100, 200);
    let tde_rows: Vec<&str> = before
        .lines()
        .take_while(|l| !l.contains("TMUX") && !l.contains("tmux ·"))
        .collect();
    assert!(before.contains("reading tmux list-keys"), "{before}");
    m.fill(Source::Tmux, tmux(), "from tmux list-keys");
    let after = screen(&m, 100, 200);
    let lines: Vec<&str> = after.lines().collect();
    // The search line's count changes, and the key column may widen; every tde
    // row above the tmux group stays on its line.
    let words = |l: &str| l.split_whitespace().collect::<Vec<_>>().join(" ");
    for (i, l) in tde_rows.iter().enumerate().skip(2) {
        assert_eq!(words(lines[i]), words(l), "line {i} moved:\n{after}");
    }
    assert_eq!(m.current().map(|e| e.keys.clone()), on, "the cursor stays");
    assert_eq!(m.shown().first().map(|e| e.source), Some(Source::Tde));
    // The next key orders afresh: tmux's bound key first.
    m.key(Key::Backspace);
    typed(&mut m, query);
    assert_eq!(m.shown().first().map(|e| e.source), Some(Source::Tmux));
}

#[test]
fn your_actions_keys_and_the_nav_menu_are_in_the_tde_group() {
    use tde_core::custom_actions::binds::{Bound, Scope, Surface};
    let keys = KeysConfig::default();
    let keymap = Keymap::from_config(&keys).expect("keymap");
    let nav = NavKeys::from_config(&keys).expect("nav keys");
    let e = Exports {
        actions: vec![("lazygit".to_owned(), Key::Char('g'))],
        root: vec![(
            "lazygit".to_owned(),
            Key::Alt('g'),
            "keys.root.M-g".to_owned(),
        )],
        inside: vec![Bound {
            scope: Scope::Nav,
            key: Key::Char('G'),
            action: "review".to_owned(),
            override_default: true,
            entry: "keys.nav.G".to_owned(),
        }],
        menu_only: vec![(Surface::Context, "notes".to_owned())],
        ..exports()
    };
    let got: Vec<(String, String)> = tde_entries(&keymap, &nav, Some(&e))
        .into_iter()
        .map(|x| (x.keys, x.what))
        .collect();
    for want in [
        ("prefix a x g", "run lazygit"),
        ("M-g", "run lazygit"),
        ("G", "run review"),
        (":run notes", "run notes"),
    ] {
        assert!(
            got.iter().any(|(k, w)| k == want.0 && w == want.1),
            "{want:?} in {got:?}"
        );
    }
}

/// The menu's `NOR` is the focus border's colour and its `INS` the accent's, the
/// same table the portal's badges use.
#[test]
fn the_menus_mode_badge_comes_from_the_one_table() {
    use ratatui::style::Color as TuiColor;
    let theme = tde_core::Theme {
        accent: tde_core::Color::Indexed(201),
        border_focus: tde_core::Color::Indexed(33),
        ..tde_core::Theme::default()
    };
    let look = Look::new(theme, tde_core::IconSet::Unicode);
    let mut m = menu();
    let fg = |m: &KeyMenu| m.footer(&look, 80, false)[1].style.fg;
    // Typing first, so the first Esc leaves insert instead of closing.
    m.key(Key::Char('s'));
    m.key(Key::Esc);
    assert_eq!(
        fg(&m),
        Some(TuiColor::Indexed(33)),
        "{:?}",
        m.footer(&look, 80, false)
    );
    m.key(Key::Char('/'));
    assert_eq!(
        fg(&m),
        Some(TuiColor::Indexed(201)),
        "{:?}",
        m.footer(&look, 80, false)
    );
}
