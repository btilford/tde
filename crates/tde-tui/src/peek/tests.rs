use tde_core::IconSet;

use super::*;
use crate::nav::NavLine;

fn head(name: &str, answer: Answer) -> Head {
    Head {
        kind: EntityKind::Agent,
        name: name.to_owned(),
        program: None,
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
        Answer::Said("Docs are synced. Three endpoints changed their shape.".into()),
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
        Answer::Said("日本語の回答はここに長く続きますので折り返します".into()),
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
    // A label that holds another numbered word, and a table whose columns do not
    // count from 1 in turn, are no dialog's choices.
    assert!(!choice_row("1 yes  2 no 3 x"));
    assert!(!choice_row("1 alice      20 dev      3 ops"));
    assert!(!choice_row("1 build    3 test"), "numbered in turn");
    assert!(!choice_row("1 yes"), "one choice is no row of them");
    assert!(choice_row(
        "1 Yes  2 Yes, and do not ask again  3 No, tell it why"
    )); // A box's edge, a hint after the choices, a cursor on a later one, and a
    // number inside an earlier label are still a dialog's row.
    assert!(choice_row("│ 1 Yes  2 No  │"));
    assert!(choice_row("1 Yes  2 No  (esc to cancel)"));
    assert!(choice_row("1 Yes  ❯ 2 No  3 Skip"));
    assert!(choice_row("1 Retry 2 times  2 Skip"));
    assert!(!choice_row("(esc)  1 Yes  2 No"), "choices open the row");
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

fn said(first: &str, tail: Option<&str>) -> Head {
    head(
        "api-docs-sync/claude",
        Answer::Said(Words {
            head: first.to_owned(),
            tail: tail.map(str::to_owned),
        }),
    )
}

/// The answer's lines, without the guide or the blank lines under a short one.
fn answer_lines(h: &Head, w: usize) -> Vec<String> {
    let t = text(&head_lines(h, IconSet::Unicode, None, w), w);
    assert_eq!(t.len(), ANSWER_LINES + 2, "a fixed height: {t:?}");
    let mut a: Vec<String> = t[1..t.len() - 1]
        .iter()
        .map(|l| {
            assert!(l.starts_with('│'), "{t:?}");
            l.trim_start_matches('│').trim().to_owned()
        })
        .collect();
    while a.last().is_some_and(String::is_empty) {
        a.pop();
    }
    a
}

fn fits(h: &Head, w: usize) {
    // The answer's own lines against the room the guide leaves, before any cut a
    // drawn line would hide an overflow behind.
    let room = w.saturating_sub(2);
    let own = match &h.answer {
        Answer::Said(t) => said_lines(t, room).into_iter().map(|l| l.0).collect(),
        Answer::Asks(Some(q)) => asks_lines(q, room),
        _ => Vec::new(),
    };
    for l in &own {
        assert!(
            unicode_width::UnicodeWidthStr::width(l.as_str()) <= room,
            "{w}: {l:?} in {own:?}"
        );
    }
    let t = text(&head_lines(h, IconSet::Unicode, None, w), w);
    assert!(t.len() <= ANSWER_LINES + 2, "{t:?}");
    for l in &t {
        assert!(
            unicode_width::UnicodeWidthStr::width(l.as_str()) <= w,
            "{w}: {l}"
        );
    }
}

/// A long answer: its first line, then its outcome, never the preamble between.
#[test]
fn a_long_answer_shows_its_first_line_and_its_outcome() {
    let head = "Docs are synced. I started by listing every route the v2 router \
        registers and compared each one with the examples in the API guide, then \
        rewrote three of them and ran each against a local server to be sure that \
        they all still pass the way the guide says they do, with the cursor paging…";
    let tail = "examples, ran each against a local server and fixed two typos on the \
        way. Outcome: all 42 examples pass against the v2 routes, and nothing is left.";
    let h = said(head, Some(tail));
    let a = answer_lines(&h, 40);
    assert_eq!(a.len(), ANSWER_LINES, "{a:?}");
    assert!(a[0].starts_with("Docs are synced."), "{a:?}");
    assert!(!a[0].ends_with('…'), "one mark for one gap: {a:?}");
    assert!(a[1].starts_with('…'), "the gap is marked: {a:?}");
    assert!(a[1..].join(" ").ends_with("and nothing is left."), "{a:?}");
    assert!(!a.join(" ").contains("rewrote"), "{a:?}");
    for w in [8, 20, 40, 77] {
        fits(&h, w);
    }
    // The ending opens on a sentence, never the last word of one it leaves out.
    let a = answer_lines(&h, 46);
    assert!(a[1].starts_with("…Outcome:"), "{a:?}");
    for w in 12..=120 {
        let a = answer_lines(&h, w);
        let first = a[1].trim_start_matches('…');
        let word = first.split_whitespace().next().unwrap_or_default();
        assert!(!word.ends_with(['.', '!', '?']), "{w}: {a:?}");
    }
    // No tail (a store that kept it whole): the same shape from the head alone.
    let whole = format!("{head} {tail}").replace('…', "");
    let a = answer_lines(&said(&whole, None), 40);
    assert_eq!(a.len(), ANSWER_LINES, "{a:?}");
    assert!(
        a[0].starts_with("Docs are synced.") && a[2].ends_with("left."),
        "{a:?}"
    );
    assert!(!a[0].ends_with('…') && a[1].starts_with('…'), "{a:?}");
}

/// A trailing question shows whole, its last sentence, with the line before it
/// when the question takes one line.
#[test]
fn a_trailing_question_shows_its_last_sentence() {
    let head = "The flag parser now reads the profile before the subcommand, so both \
        orders agree. The old spelling still works and prints a warning once, and the \
        tests cover both orders and that warning as well as the help text, which…";
    let tail = "The changelog entry is written but not committed. Should I bump the \
        version to 0.4.0 and commit the changelog with it?";
    let a = answer_lines(&said(head, Some(tail)), 40);
    assert_eq!(a.len(), ANSWER_LINES, "{a:?}");
    assert!(a[0].starts_with("The flag parser"), "{a:?}");
    assert_eq!(
        a[1..].join(" "),
        "…Should I bump the version to 0.4.0 and commit the changelog with it?"
    );
    // A short question: the line before it too.
    let a = answer_lines(
        &said(head, Some("Tests pass and the docs are updated. Push it?")),
        40,
    );
    assert_eq!(a.len(), ANSWER_LINES, "{a:?}");
    assert_eq!(a[2], "Push it?", "{a:?}");
    assert!(a[1].starts_with('…') && a[1].ends_with("updated."), "{a:?}");
    // A question too long for two lines: its start, what is asked, and its end,
    // what to answer, the middle cut.
    let long = "Should I also rewrite every example in the guide that still uses the \
        old spelling of the flag, or leave them for the next release notes?";
    let a = answer_lines(&said(head, Some(long)), 30);
    assert!(a[1].starts_with("…Should I"), "{a:?}");
    assert!(a[1].ends_with('…'), "{a:?}");
    assert!(a[2].ends_with("release notes?"), "{a:?}");
    // A full-width question mark ends a sentence too.
    let a = answer_lines(
        &said(head, Some("変更は完了しました。プッシュしますか？")),
        40,
    );
    assert_eq!(
        a.last().map(String::as_str),
        Some("プッシュしますか？"),
        "{a:?}"
    );
}

/// A short answer shows once: nothing of it twice.
#[test]
fn a_short_answer_shows_whole_with_no_repeat() {
    let a = answer_lines(&said("All 42 examples pass. Push it?", None), 40);
    assert_eq!(a, ["All 42 examples pass. Push it?"]);
    let a = answer_lines(
        &said(
            "Docs are synced. Three endpoints changed. All 42 examples pass. Push?",
            None,
        ),
        30,
    );
    assert_eq!(
        a.join(" "),
        "Docs are synced. Three endpoints changed. All 42 examples pass. Push?"
    );
    // Four lines with no tail: line one, then the last two, line two left out.
    let four = "one one one one two two two two three three three four four four?";
    let a = answer_lines(&said(four, None), 20);
    assert_eq!(
        a,
        ["one one one one", "…three three three", "four four four?"],
        "the first line once"
    );
}

/// Multibyte text at the head/tail boundary and at the cut width: every line fits,
/// and nothing is cut inside a char (a `String` could not hold that).
#[test]
fn multibyte_head_and_tail_fit_the_width() {
    let h = said(
        "日本語の回答はここに長く続きますので折り返します。それから🎉絵文字🎉も入ります…",
        Some("🎉🎉 結論は最後にあります。全部で四十二件の例が通りました 🎉"),
    );
    for w in [6, 9, 10, 11, 16, 21, 40] {
        fits(&h, w);
    }
    let a = answer_lines(&h, 21);
    assert!(a[0].starts_with("日本語"), "{a:?}");
    assert!(
        a.last()
            .is_some_and(|l| l.ends_with('🎉') || l.ends_with('…')),
        "{a:?}"
    );
    let q = said("絵文字🎉".repeat(30).as_str(), Some("🎉 どうしますか？"));
    for w in [5, 12, 13, 30] {
        fits(&q, w);
    }
}

/// A blocked agent's header is the question it waits on, from its card: one line
/// when it fits, else its start and its end.
#[test]
fn a_blocked_header_is_its_question() {
    let mut h = head(
        "site-deploy/claude",
        Answer::Asks(Some("Allow ./scripts/deploy.sh --env staging".to_owned())),
    );
    h.state = Some(State::Blocked);
    let screen = ["Do you want to proceed?", "❯ 1. Yes", "  2. No"].map(str::to_owned);
    let t = text(&head_lines(&h, IconSet::Unicode, Some(&screen), 60), 60);
    assert_eq!(t.len(), ANSWER_LINES + 2, "name, answer, rule: {t:?}");
    assert!(
        t[1].starts_with("│ Allow ./scripts/deploy.sh --env staging"),
        "{t:?}"
    );
    assert_eq!(t[2].trim_end(), "│", "{t:?}");
    let t = text(&head_lines(&h, IconSet::Unicode, None, 20), 20);
    assert_eq!(t.len(), ANSWER_LINES + 2, "{t:?}");
    assert!(t[1].starts_with("│ Allow"), "{t:?}");
    assert!(t[2].trim_end().ends_with("--env staging"), "{t:?}");
}

/// A question that holds a newline still makes one header line: whitespace runs
/// collapse to one space before the cut.
#[test]
fn a_blocked_question_with_a_newline_is_still_one_line() {
    let mut h = head(
        "site-deploy/claude",
        Answer::Asks(Some(
            "Allow ./scripts/deploy.sh\n  --env   staging".to_owned(),
        )),
    );
    h.state = Some(State::Blocked);
    let t = text(&head_lines(&h, IconSet::Unicode, None, 60), 60);
    assert_eq!(t.len(), ANSWER_LINES + 2, "name, answer, rule: {t:?}");
    assert!(
        t[1].starts_with("│ Allow ./scripts/deploy.sh --env staging"),
        "{t:?}"
    );
}

/// A bare blocked header skips a boxed dialog's frame and the status line under
/// it, as the pane's own last lines do.
#[test]
fn a_bare_blocked_header_skips_the_harness_chrome() {
    let mut h = head("site-deploy/claude", Answer::Asks(None));
    h.state = Some(State::Blocked);
    let screen = [
        "│ Do you want to proceed? │",
        "│ ❯ 1. Yes │",
        "│   2. No │",
        "╰────╯",
        "-- INSERT -- ⏵⏵ auto mode on",
    ]
    .map(str::to_owned);
    let t = text(&head_lines(&h, IconSet::Unicode, Some(&screen), 60), 60);
    assert_eq!(t.len(), ANSWER_LINES + 2, "{t:?}");
    assert!(t[1].contains("Do you want to proceed?"), "{t:?}");
}

/// With no question named, the header is the pane's last line that is not a
/// dialog choice, and `⋯` before the mirror has read anything.
#[test]
fn a_bare_blocked_header_is_its_panes_last_said_line() {
    let mut h = head("site-deploy/claude", Answer::Asks(None));
    h.state = Some(State::Blocked);
    let screen = [
        "Edit src/main.rs",
        "Do you want to make this edit?",
        "❯ 1. Yes",
        "  2. Yes, and don't ask again",
        "  3. No",
        "",
    ]
    .map(str::to_owned);
    let t = text(&head_lines(&h, IconSet::Unicode, Some(&screen), 60), 60);
    assert_eq!(t.len(), ANSWER_LINES + 2, "{t:?}");
    assert!(
        t[1].starts_with("│ Do you want to make this edit?"),
        "{t:?}"
    );
    let t = text(&head_lines(&h, IconSet::Unicode, None, 60), 60);
    assert!(t[1].starts_with("│ ⋯"), "{t:?}");
    let inline = ["Proceed?  ", "1 yes  2 always  3 no"].map(str::to_owned);
    let t = text(&head_lines(&h, IconSet::Unicode, Some(&inline), 20), 20);
    assert!(t[1].starts_with("│ Proceed?"), "{t:?}");
}

/// A question may trail a closing bracket, a quote or an emoji after its `?`.
#[test]
fn a_question_may_trail_a_bracket_a_quote_or_an_emoji() {
    for t in [
        "Tests pass. Push it (or wait for review?)",
        "Tests pass. The reviewer asked \"push it?\"",
        "Tests pass. Push it? 🚀",
        "Tests pass. Push it?🙂",
        "Tests pass. Push it? 👍🏽",
    ] {
        let (before, q) = question(t).unwrap_or_else(|| panic!("{t}"));
        assert_eq!(before, "Tests pass.", "{t}");
        assert!(q.contains("?"), "{t}: {q}");
        assert!(asks(&Words::from(t)), "{t}");
    }
    for t in [
        "Tests pass :)",
        "Done (see the log).",
        "All set! 🎉",
        "Pushed.",
    ] {
        assert!(question(t).is_none(), "{t}");
    }
    // A `?)` ends a sentence inside a message too.
    assert_eq!(
        question("It ran (twice?) and passed. Push it?"),
        Some(("It ran (twice?) and passed.", "Push it?"))
    );
}

/// `e.g. `, `i.e. ` and a `.` after a digit end no sentence.
#[test]
fn abbreviations_and_digit_dots_end_no_sentence() {
    let t = "Bump it, e.g. to v2. Then tag it. Push?";
    let starts: Vec<&str> = sentence_starts(t).iter().map(|&i| &t[i..]).collect();
    // `v2. ` is no end, so `Then` opens no sentence of its own: the cost of a
    // version number never splitting one.
    assert_eq!(starts, [" Push?"]);
    let t = "Bump it to v3 now. Then tag it. Push?";
    let starts: Vec<&str> = sentence_starts(t).iter().map(|&i| &t[i..]).collect();
    assert_eq!(starts, [" Then tag it. Push?", " Push?"]);
    assert_eq!(
        question("Use one, i.e. the v2. form. Is that right?"),
        Some(("Use one, i.e. the v2. form.", "Is that right?"))
    );
    assert_eq!(
        question("Pick one, e.g. step 3. Which?"),
        Some(("", "Pick one, e.g. step 3. Which?"))
    );
}

/// One `…` marks one gap, and none marks no gap.
#[test]
fn one_mark_for_one_gap_and_none_for_none() {
    let marks = |a: &[String]| a.iter().map(|l| l.matches('…').count()).sum::<usize>();
    // Four lines, the second left out: one mark.
    let four = "one one one one two two two two three three three four four four?";
    let a = answer_lines(&said(four, None), 20);
    assert_eq!(marks(&a), 1, "{a:?}");
    // A tail: one mark, at the ending's start.
    let a = answer_lines(
        &said(
            "The flag parser now reads the profile before the subcommand, so…",
            Some("The changelog entry is written. Push it?"),
        ),
        30,
    );
    assert_eq!(marks(&a), 1, "{a:?}");
    assert!(a[1].starts_with('…'), "{a:?}");
    // Nothing left out: an answer that fits shows whole, unmarked, at any width.
    let t = "Alpha beta gamma. Delta epsilon zeta. Push it?";
    for w in [20, 30, 60] {
        let a = answer_lines(&said(t, None), w);
        assert_eq!(marks(&a), 0, "{w}: {a:?}");
    }
}

/// `first_len` is in the head's own bytes: runs of spaces and newlines in the head
/// count, though the wrapped line has one space between words.
#[test]
fn first_len_is_in_raw_head_bytes() {
    let head = "one  two\n\nthree   four five six seven";
    let n = first_len(head, 14);
    assert_eq!(&head[..n], "one  two\n\nthree");
    assert_eq!(first_len("", 10), 0);
    // An answer with wide gaps never repeats its first line.
    let t = "Alpha  beta  gamma.   Delta   one two three four five six. Seven eight nine \
        ten. Eleven twelve thirteen. Done?";
    let a = answer_lines(&said(t, None), 22);
    assert!(a[0].starts_with("Alpha"), "{a:?}");
    assert!(!a[1..].join(" ").contains("Alpha"), "{a:?}");
}

/// A blocked question too long for two lines keeps its start and its end: a
/// command's trailing flags survive.
#[test]
fn a_long_blocked_question_keeps_its_trailing_flags() {
    let mut h = head(
        "site-build/claude",
        Answer::Asks(Some(
            "Allow docker build --file deploy/Dockerfile --tag registry.example.com/site:dev \
             --platform linux/amd64 --no-cache"
                .to_owned(),
        )),
    );
    h.state = Some(State::Blocked);
    for w in [30, 40, 60] {
        let t = text(&head_lines(&h, IconSet::Unicode, None, w), w);
        assert_eq!(t.len(), ANSWER_LINES + 2, "{t:?}");
        assert!(t[1].starts_with("│ Allow docker build"), "{w}: {t:?}");
        assert!(t[2].trim_end().ends_with("--no-cache"), "{w}: {t:?}");
        assert!(t[2].starts_with("│ …"), "{w}: {t:?}");
        fits(&h, w);
    }
    // One that fits two lines wraps, nothing cut.
    let t = text(&head_lines(&h, IconSet::Unicode, None, 120), 120);
    assert!(t[1].trim_end().ends_with("--no-cache"), "{t:?}");
    assert_eq!(t[2].trim_end(), "│", "{t:?}");
}

/// The header is the same height whatever the answer, so the mirror under it never
/// moves as the cursor goes from a blocked row to a done one.
#[test]
fn the_header_is_one_height_for_every_answer() {
    let mut blocked = head(
        "site-deploy/claude",
        Answer::Asks(Some("Allow ls".to_owned())),
    );
    blocked.state = Some(State::Blocked);
    let long = said(&"word ".repeat(80), None);
    for h in [
        blocked,
        long,
        said("Done.", None),
        head("api/zsh", Answer::Pending),
        head("api/zsh", Answer::Nothing),
        head("api/zsh", Answer::Screen),
    ] {
        for w in [20, 60] {
            let t = text(&head_lines(&h, IconSet::Unicode, None, w), w);
            assert_eq!(t.len(), ANSWER_LINES + 2, "{w}: {t:?}");
        }
    }
}

/// A long question's start, marked at both ends, still fits its room: the review's
/// probe for a line one column too wide.
#[test]
fn a_long_questions_start_fits_its_room() {
    let head = "The flag parser now reads the profile before the subcommand, so both \
        orders agree. The old spelling still works and prints a warning once, and…";
    let long = "Should I also rewrite every example in the guide that still uses the \
        old spelling of the flag, or leave them for the next release notes?";
    let h = said(head, Some(long));
    for w in 6..=80 {
        fits(&h, w);
    }
    let q = said(
        head,
        Some(&format!("{} done?", "averyveryverylongword ".repeat(9))),
    );
    for w in 6..=80 {
        fits(&q, w);
    }
}

/// A hash that ends in a digit and a final `etc.` end their sentence; a version and
/// a list number do not; a dash, an arrow or a rule after `?` asks nothing.
#[test]
fn hashes_end_sentences_and_symbols_ask_nothing() {
    assert_eq!(
        question("Fixed in commit abc123. Push it?"),
        Some(("Fixed in commit abc123.", "Push it?"))
    );
    assert_eq!(
        question("Cleaned lint, tests, etc. Push it?"),
        Some(("Cleaned lint, tests, etc.", "Push it?"))
    );
    assert_eq!(
        question("Ships in v2.4. Then tag? "),
        Some(("", "Ships in v2.4. Then tag?"))
    );
    for t in ["Why? —", "Is it? ───", "Ready? → next"] {
        assert!(question(t).is_none(), "{t}");
    }
    assert!(question("Done? ✨").is_some());
}

/// The blocked summary's end never repeats a word its first line holds, and a tiny
/// room still fits.
#[test]
fn a_blocked_summarys_end_repeats_nothing() {
    let q = "Allow /path/to/a/very/long/project/directory/that/wraps build --fast";
    for room in 0..=30 {
        let a = asks_lines(q, room);
        for l in &a {
            assert!(
                unicode_width::UnicodeWidthStr::width(l.as_str()) <= room,
                "{room}: {a:?}"
            );
        }
        if a.len() == 2 {
            let first: Vec<&str> = a[0].trim_end_matches('…').split_whitespace().collect();
            for w in a[1].trim_start_matches('…').split_whitespace() {
                assert!(!first.contains(&w), "{room}: {a:?}");
            }
            let marks: usize = a.iter().map(|l| l.matches('…').count()).sum();
            assert_eq!(marks, 1, "{room}: {a:?}");
        }
    }
}

/// What was said is plain text under a muted guide, as legible as the mirror; a
/// placeholder stays muted.
#[test]
fn the_answer_is_plain_text_and_a_placeholder_muted() {
    let t = head_lines(&said("Docs are synced.", None), IconSet::Unicode, None, 40);
    assert_eq!(t[1].left[0].tone, Tone::Muted, "the guide");
    assert_eq!(t[1].left[1].tone, Tone::Plain, "what was said");
    let t = head_lines(
        &head("api/zsh", Answer::Nothing),
        IconSet::Unicode,
        None,
        40,
    );
    assert_eq!(t[1].left[1].tone, Tone::Muted);
}

/// A shell's last lines in the header are muted: the mirror under it shows them
/// again, at full weight. An agent's are plain.
#[test]
fn a_shells_header_lines_are_muted() {
    let screen = ["$ git status --short".to_owned()];
    let mut shell = head("infra/zsh", Answer::Screen);
    shell.kind = EntityKind::Pane;
    shell.state = None;
    let t = head_lines(&shell, IconSet::Unicode, Some(&screen), 40);
    assert_eq!(t[1].left[1].tone, Tone::Muted);
    // No state: the row starts at its kind's glyph.
    assert!(!t[0].left[0].text.starts_with(' '), "{:?}", t[0].left);
    let t = head_lines(
        &head("web/claude", Answer::Screen),
        IconSet::Unicode,
        Some(&screen),
        40,
    );
    assert_eq!(t[1].left[1].tone, Tone::Plain);
}

/// The segments of the answer's first line, as `(text, tone)`.
fn answer_segs(h: &Head, w: usize) -> Vec<Vec<(String, Tone)>> {
    let l = head_lines(h, IconSet::Unicode, None, w);
    l[1..=ANSWER_LINES]
        .iter()
        .map(|n| {
            n.left[1..]
                .iter()
                .map(|s| (s.text.clone(), s.tone))
                .collect()
        })
        .collect()
}

fn code() -> Tone {
    Tone::Syntax(crate::highlight::Class::String)
}

fn strong() -> Tone {
    Tone::Syntax(crate::highlight::Class::Strong)
}

/// Inline code and strong text in a said answer carry their syntax class, and
/// their markers are gone.
#[test]
fn inline_code_and_strong_text_carry_a_class_without_their_markers() {
    let h = said("Run `cargo test` and **commit** it.", None);
    assert_eq!(
        answer_segs(&h, 60)[0],
        [
            ("Run ".to_owned(), Tone::Plain),
            ("cargo test".to_owned(), code()),
            (" and ".to_owned(), Tone::Plain),
            ("commit".to_owned(), strong()),
            (" it.".to_owned(), Tone::Plain),
        ]
    );
    let t = text(&head_lines(&h, IconSet::Unicode, None, 60), 60);
    assert_eq!(t[1].trim_end(), "│ Run cargo test and commit it.");
}

/// An unmatched backtick or pair of asterisks, an empty span and a mark already in
/// the text stay literal; adjacent spans stay apart.
#[test]
fn unmatched_markers_stay_literal_and_adjacent_spans_stay_apart() {
    for src in [
        "it`s odd",
        "a ** b",
        "empty `` span",
        "stray `tick and `code`",
    ] {
        let segs = answer_segs(&said(src, None), 60);
        let joined: String = segs[0].iter().map(|(t, _)| t.as_str()).collect();
        if src.ends_with("`code`") {
            // Prose pairs the first two backticks; the last has no mate.
            assert_eq!(joined, "stray tick and code`");
        } else {
            assert_eq!(joined, src, "{src}");
            assert!(segs[0].iter().all(|(_, t)| *t == Tone::Plain), "{src}");
        }
    }
    let segs = answer_segs(&said("`a` `b` **c** **d**", None), 60);
    let classed: Vec<_> = segs[0].iter().filter(|(_, t)| *t != Tone::Plain).collect();
    assert_eq!(classed.len(), 4, "{segs:?}");
    assert_eq!(classed[0].0, "a");
    assert_eq!(classed[1].0, "b");
    let sneaky = answer_segs(&said("x \u{2060}y", None), 60);
    assert!(sneaky[0].iter().all(|(_, t)| *t == Tone::Plain));
}

/// Wrapping counts the width of what shows: markers take no columns, so a line that
/// fits without them is not wrapped, and a span the wrap splits keeps its class on
/// both lines.
#[test]
fn wrapping_counts_the_text_without_its_markers() {
    // "│ " plus 10 columns: fits only when the backticks are not counted.
    let h = said("`abcdefgh` ok", None);
    let t = text(&head_lines(&h, IconSet::Unicode, None, 14), 14);
    assert_eq!(t[1].trim_end(), "│ abcdefgh ok");
    assert_eq!(t[2].trim_end(), "│");
    let h = said("see `one two three` end", None);
    let segs = answer_segs(&h, 11);
    assert_eq!(
        segs[0].last().expect("a segment"),
        &("one".to_owned(), code()),
        "{segs:?}"
    );
    assert_eq!(segs[1], [("two three".to_owned(), code())]);
    assert_eq!(segs[2], [("end".to_owned(), Tone::Plain)]);
    for w in 6..40 {
        for l in text(&head_lines(&h, IconSet::Unicode, None, w), w) {
            assert!(
                unicode_width::UnicodeWidthStr::width(l.as_str()) <= w,
                "{w}: {l:?}"
            );
        }
    }
}

/// No tone on the answer's lines after the first that is a syntax class.
fn classed_after_gap(segs: &[Vec<(String, Tone)>], from: usize) -> Vec<(String, Tone)> {
    segs.iter()
        .skip(from)
        .flatten()
        .filter(|(_, t)| matches!(t, Tone::Syntax(_)))
        .cloned()
        .collect()
}

/// A span open where the answer is cut does not color what follows the `…`: the
/// ending of a long answer, and a tail after its head.
#[test]
fn a_span_cut_by_the_gap_does_not_color_the_ending() {
    let h = said(
        "Run `cargo test --workspace --all-features` first. Then a long middle that \
         is left out of the header entirely. The end is plain text now.",
        None,
    );
    let segs = answer_segs(&h, 22);
    let ending = classed_after_gap(&segs, 1);
    assert!(
        ending
            .iter()
            .all(|(t, _)| !t.contains("plain") && !t.contains("end")),
        "{segs:?}"
    );
}

/// The same for a tail: a matched span the head is cut inside does not color it.
#[test]
fn a_span_cut_by_the_gap_does_not_color_the_tail() {
    let h = said(
        "Start `one two three four five six seven` x",
        Some("plain tail"),
    );
    // A matched span the head ends inside: its first line is code, the tail's is not.
    for w in [16, 18] {
        let segs = answer_segs(&h, w);
        assert!(
            segs[0].iter().any(|(_, t)| *t == code()),
            "{w}: the span is open at the cut: {segs:?}"
        );
        let last = segs
            .iter()
            .rev()
            .find(|l| l.iter().any(|(t, _)| !t.is_empty()))
            .expect("a line");
        assert!(last.iter().all(|(_, t)| *t == Tone::Plain), "{w}: {segs:?}");
    }
    // A span that is whole, wrapped over adjacent lines, still carries.
    let segs = answer_segs(&said("see `one two three` end", None), 11);
    assert_eq!(segs[1], [("two three".to_owned(), code())]);
}

/// The stalled agent's question (the nav-float-question scene): code in its first
/// lines never colors the question at the end.
#[test]
fn the_question_after_code_is_plain() {
    let h = said(
        "The flag parser now reads `--profile` before the subcommand, so `tde \
         --profile work nav` and `tde nav --profile work` agree. The old spelling \
         `--prof` still works and prints a warning once. Tests cover both orders and \
         the warning. The changelog entry is written but not committed, since it \
         names the next version and that is still open. Should I bump the version \
         to 0.4.0 and commit the changelog with it?",
        None,
    );
    for w in [120, 80, 50] {
        let segs = answer_segs(&h, w);
        let last = segs
            .iter()
            .rev()
            .find(|l| l.iter().any(|(t, _)| !t.is_empty()))
            .expect("a line");
        assert!(last.iter().all(|(_, t)| *t == Tone::Plain), "{w}: {segs:?}");
    }
}

/// A question closed by a code or strong mark is still a question.
#[test]
fn a_question_closed_by_a_mark_is_still_asked() {
    for q in [
        "Should I **ship it?**",
        "Is it `ready?`",
        "Is it `ready`?",
        "Done. Ship **it**?",
    ] {
        assert!(asks(&Words::from(q)), "{q}");
    }
    assert!(!asks(&Words::from("Shipped `it`.")));
}

/// What resets a span is a gap said_lines reports, not a `…` in the text: a reply's
/// own `…`, at the start of a line or at the end of one, keeps the span open.
#[test]
fn a_replys_own_ellipsis_is_not_a_gap() {
    const { assert!(ANSWER_LINES >= 3, "three lines to show") };
    // Its second line opens with the reply's own `…`, inside the span.
    let segs = answer_segs(&said("see `one …two three four` end", None), 12);
    assert_eq!(segs[1], [("…two three".to_owned(), code())], "{segs:?}");
    assert_eq!(segs[2][0], ("four".to_owned(), code()), "{segs:?}");
    // Its first line ends with one, inside the span.
    let segs = answer_segs(&said("see `one… two three four` end", None), 12);
    assert_eq!(segs[1], [("two three".to_owned(), code())], "{segs:?}");
    // A reply that opens with `…` is not cut either: nothing is marked.
    let lines = said_lines(
        &Words {
            head: "…and then `x` runs".to_owned(),
            tail: None,
        },
        40,
    );
    assert_eq!(lines, [("…and then `x` runs".to_owned(), false)]);
    // A real gap still resets: the ending of a long answer follows one.
    let long = Words {
        head: "First line here. A middle that is left out of the header. The end.".to_owned(),
        tail: None,
    };
    let lines = said_lines(&long, 20);
    assert!(lines[0].0.starts_with("First"), "{lines:?}");
    assert!(
        lines.iter().skip(1).any(|l| l.1),
        "a gap is reported: {lines:?}"
    );
    assert!(!lines[0].1, "{lines:?}");
}

/// Which lines said_lines marks as following a gap: the ending after a left-out
/// middle, and the line after a question's middle cut. No other line is marked:
/// not the first, not a line the ending simply wraps onto.
#[test]
fn said_lines_marks_the_line_after_each_gap() {
    let words = |head: &str, tail: Option<&str>| Words {
        head: head.to_owned(),
        tail: tail.map(str::to_owned),
    };
    // A long answer, its middle left out: the ending's first line.
    let lines = said_lines(
        &words(
            "First line here. A middle that is left out of the header. The end.",
            None,
        ),
        20,
    );
    assert_eq!(
        lines,
        [
            ("First line here. A".to_owned(), false),
            ("…The end.".to_owned(), true),
        ]
    );
    // A question after the first line: the ending opens after a gap, and the
    // question's second line only wraps on from its first.
    let q = "Intro words. Should I bump the version to the next minor release and \
             commit the changelog with it as well today?";
    let lines = said_lines(&words(q, None), 24);
    let flags: Vec<bool> = lines.iter().map(|l| l.1).collect();
    assert_eq!(flags, [false, true, false], "{lines:?}");
    assert!(lines[1].0.starts_with('…'), "{lines:?}");
    // A question too long for the lines left, its middle cut: the line after the
    // tail's gap, and the line after the middle cut.
    let ask = "Should I bump the version to the next minor release and commit the \
               changelog with it as well today?";
    let lines = said_lines(&words("Done here.", Some(ask)), 24);
    assert_eq!(
        lines,
        [
            ("Done here.".to_owned(), false),
            ("…Should I bump the…".to_owned(), true),
            ("with it as well today?".to_owned(), true),
        ]
    );
}
