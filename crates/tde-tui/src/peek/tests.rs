use super::*;
use crate::nav::NavLine;

fn head(name: &str, answer: Answer) -> Head {
    Head {
        kind: EntityKind::Agent,
        name: name.to_owned(),
        state: Some(State::Done),
        age: "5m".to_owned(),
        answer,
    }
}

fn spot(pane: &str) -> Spot {
    Spot {
        pane: ItemId::new(pane),
        head: head("web/claude", Answer::Screen),
    }
}

fn text(lines: &[NavLine], w: usize) -> Vec<String> {
    lines.iter().map(|l| l.text(w)).collect()
}

#[test]
fn the_header_says_the_row_its_state_and_its_last_answer() {
    let h = head(
        "web/claude",
        Answer::Said("Docs are synced. Three endpoints changed their shape.".to_owned()),
    );
    let t = text(&head_lines(&h, IconSet::Unicode, None, 30), 30);
    assert!(
        t[0].contains("web/claude") && t[0].ends_with("done 5m"),
        "{t:?}"
    );
    assert_eq!(t[1], "│ Docs are synced. Three      ");
    assert!(t[2].starts_with("│ endpoints changed their"), "{t:?}");
    assert_eq!(t.last().map(String::as_str), Some("─".repeat(30).as_str()));
    for l in &t {
        assert!(
            unicode_width::UnicodeWidthStr::width(l.as_str()) <= 30,
            "{l}"
        );
    }
}

#[test]
fn the_header_takes_a_panes_last_lines_from_the_mirror_and_waits_for_it() {
    let h = head("api/zsh", Answer::Screen);
    let screen = ["$ cargo test", "test result: ok. 12 passed", "", "$ "].map(str::to_owned);
    let t = text(&head_lines(&h, IconSet::Unicode, Some(&screen), 40), 40);
    assert!(t[1].starts_with("│ $ cargo test"), "{t:?}");
    assert!(t[2].starts_with("│ test result: ok"), "{t:?}");
    assert!(
        !t.iter().any(|l| l.trim_end() == "│ $"),
        "empty prompt dropped: {t:?}"
    );
    let t = text(&head_lines(&h, IconSet::Unicode, None, 40), 40);
    assert!(t[1].starts_with("│ ⋯"), "{t:?}");
    let t = text(
        &head_lines(&head("x", Answer::Pending), IconSet::Unicode, None, 40),
        40,
    );
    assert!(t[1].starts_with("│ ⋯"), "{t:?}");
    let t = text(
        &head_lines(&head("x", Answer::Nothing), IconSet::Unicode, None, 40),
        40,
    );
    assert!(t[1].starts_with("│ nothing said yet"), "{t:?}");
}

#[test]
fn a_multibyte_name_and_answer_are_cut_by_columns_never_inside_a_char() {
    let h = head(
        "ドキュメント同期/クロード",
        Answer::Said("日本語の回答はここに長く続きますので折り返します".to_owned()),
    );
    for w in [12, 20, 31] {
        for l in text(&head_lines(&h, IconSet::Unicode, None, w), w) {
            assert!(
                unicode_width::UnicodeWidthStr::width(l.as_str()) <= w,
                "{w}: {l}"
            );
        }
    }
    let t = text(&head_lines(&h, IconSet::Unicode, None, 20), 20);
    assert!(t[0].contains('…'), "{t:?}");
    let screen = ["絵文字 🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉".to_owned()];
    let t = text(
        &head_lines(
            &head("p", Answer::Screen),
            IconSet::Unicode,
            Some(&screen),
            16,
        ),
        16,
    );
    assert!(t[1].ends_with('…') || t[1].contains('…'), "{t:?}");
}

#[test]
fn fast_moves_tell_nothing_and_the_last_row_is_told_once_it_settles() {
    let t0 = Instant::now();
    let ms = |n: u64| t0 + Duration::from_millis(n);
    let mut d = Debounce::default();
    for (i, p) in ["%1", "%2", "%3", "%4", "%5"].iter().enumerate() {
        assert_eq!(d.next(Some(spot(p)), ms(20 * i as u64)), None);
    }
    assert!(d.settling());
    // Still on %5, not long enough since it arrived at 80 ms.
    assert_eq!(d.next(Some(spot("%5")), ms(200)), None);
    assert_eq!(d.next(Some(spot("%5")), ms(230)), Some(spot("%5")));
    assert!(!d.settling());
    // Told once: resting longer tells nothing again.
    assert_eq!(d.next(Some(spot("%5")), ms(2000)), None);
    // A header change on the same row is told at once.
    let mut changed = spot("%5");
    changed.head.state = Some(State::Working);
    assert_eq!(d.next(Some(changed.clone()), ms(2001)), Some(changed));
    // No row (a header): nothing told, the float keeps what it shows.
    assert_eq!(d.next(None, ms(2002)), None);
    assert_eq!(d.told().map(|s| s.pane.as_str()), Some("%5"));
    d.reset();
    assert!(d.told().is_none());
}

#[test]
fn the_mirror_keeps_the_screens_last_lines_without_its_blank_tail() {
    use ratatui::text::Span;
    let l = |t: &str| vec![Span::raw(t.to_owned())];
    let screen = vec![l("a"), l("b"), l("c"), l(""), l("  ")];
    let got = plain(mirror_rows(&screen, 2));
    assert_eq!(got, ["b", "c"]);
    assert!(mirror_rows(&[], 5).is_empty());
}

#[test]
fn the_header_leaves_out_every_choice_of_a_dialog() {
    let screen = [
        "Bash command",
        "  ./scripts/deploy.sh --env staging",
        "Do you want to proceed?",
        "❯ 1. Yes",
        "  2. Yes, and allow Bash commands during this session",
        "  3. No, and tell Claude what to do differently",
        "",
    ]
    .map(str::to_owned);
    let mut blocked = head("site-deploy/claude", Answer::Screen);
    blocked.state = Some(State::Blocked);
    let t = text(
        &head_lines(&blocked, IconSet::Unicode, Some(&screen), 60),
        60,
    );
    assert!(t[3].starts_with("│ Do you want to proceed?"), "{t:?}");
    for l in &t {
        assert!(
            !l.contains("Yes") && !l.contains("No,"),
            "a choice in the header: {t:?}"
        );
    }
    assert!(choice_row("10) Ten") && choice_row("› 2. Two") && choice_row("1. Yes"));
    assert!(choice_row("1 yes   2 yes, and do not ask again   3 no"));
    assert!(choice_row("  1 Yes  2 Always  3 No"));
    assert!(!choice_row("1 of 5 need you"));
    assert!(
        !choice_row("1 file changed, 2 insertions(+)"),
        "prose, single spaces"
    );
    assert!(!choice_row("1 of 2 done"));
    assert!(!choice_row("1 hour 2 minutes ago"));
    assert!(!choice_row("3 apples  4 pears"), "choices start at 1");
    assert!(!choice_row("1  2  3"), "numbers with no labels");
    assert!(
        !choice_row("12 files changed"),
        "one number is no list of choices"
    );
    assert!(!choice_row("2026. a year") && !choice_row("1.5 seconds") && !choice_row("v1. x"));
}

/// Only a blocked agent's header leaves numbered rows out: a shell's numbered list
/// is what it said.
#[test]
fn a_pane_that_is_not_blocked_keeps_its_numbered_lines() {
    let screen = ["Steps:", "1. foo", "2. bar", "1 yes  2 no"].map(str::to_owned);
    let mut h = head("api/zsh", Answer::Screen);
    h.state = None;
    let t = text(&head_lines(&h, IconSet::Unicode, Some(&screen), 40), 40);
    assert!(t[1].starts_with("│ 1. foo"), "{t:?}");
    assert!(t[2].starts_with("│ 2. bar"), "{t:?}");
    h.state = Some(State::Blocked);
    let t = text(&head_lines(&h, IconSet::Unicode, Some(&screen), 40), 40);
    assert!(t[1].starts_with("│ Steps:"), "{t:?}");
    assert!(
        !t.iter().any(|l| l.contains("foo") || l.contains("yes")),
        "{t:?}"
    );
}
