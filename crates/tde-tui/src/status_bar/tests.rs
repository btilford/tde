use super::*;
use tde_core::{EntityKind, Reference};

fn full() -> Bar {
    Bar {
        work: Some("Move v1 handlers to v2 routes".into()),
        code: Some(Code {
            change: Some(("MR".into(), "!42".into())),
            ok: Some(true),
            pipeline: true,
        }),
        stack: Some((2, 3)),
        envs: vec![
            EnvLink {
                text: "local :3000".into(),
            },
            EnvLink {
                text: "stage ↗".into(),
            },
        ],
        health: Some(Health {
            ok: true,
            label: "health".into(),
        }),
        quota: Some(Quota {
            percent: 62,
            resets_in: Some(4 * 3600 + 12 * 60),
        }),
        need_you: 2,
        blocked_today: None,
        suggestion: None,
    }
}

fn line(bar: &Bar, w: usize) -> String {
    let got = plain(&fit(bar, w, IconSet::Unicode));
    assert!(got.width() <= w, "{got:?}");
    got
}

/// The line with runs of spaces squeezed, to compare content, not padding.
fn squeezed(bar: &Bar, w: usize) -> String {
    line(bar, w)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn every_width_is_filled_exactly() {
    let bar = full();
    for w in 9..=200 {
        let got = plain(&fit(&bar, w, IconSet::Unicode));
        assert_eq!(got.width(), w, "width {w}: {got:?}");
        assert!(got.trim_end().ends_with("? 2 need you") || got.trim_end().ends_with("? 2"));
    }
    // Clamped, not allocated as asked.
    assert_eq!(
        plain(&fit(&bar, usize::MAX, IconSet::Unicode)).width(),
        MAX_WIDTH
    );
}

#[test]
fn wide_shows_every_segment_with_long_labels() {
    assert_eq!(
        squeezed(&full(), 160),
        "▤ Move v1 handlers to v2 routes │ MR !42 ✓ pipeline │ stack 2/3 │ local :3000 · stage ↗ │ ✓ health quota █████░░░ 62% ↻4h12m │ ? 2 need you"
    );
}

#[test]
fn labels_shorten_before_any_segment_drops() {
    // Inside the first drop level: long, then medium, then short labels, all with
    // the title whole and the env links shown.
    assert_eq!(
        squeezed(&full(), 140),
        "▤ Move v1 handlers to v2 routes │ MR !42 ✓ │ stack 2/3 │ local :3000 · stage ↗ │ ✓ health quota █████░░░ 62% ↻4h12m │ ? 2 need you"
    );
    assert_eq!(
        squeezed(&full(), 125),
        "▤ Move v1 handlers to v2 routes │ !42 ✓ │ 2/3 │ local :3000 · stage ↗ │ ✓ health ◔ █████░░░ 62% ↻4h12m │ ? 2 need you"
    );
}

#[test]
fn at_120_the_env_links_give_way_to_the_whole_title() {
    // The mockup's 120 row: env links gone, labels long again, title whole.
    assert_eq!(
        squeezed(&full(), 120),
        "▤ Move v1 handlers to v2 routes │ MR !42 ✓ pipeline │ stack 2/3 │ ✓ health quota █████░░░ 62% ↻4h12m │ ? 2 need you"
    );
    // Right-aligned: the chip ends one column from the edge.
    assert!(line(&full(), 120).ends_with(" ? 2 need you  "));
}

#[test]
fn the_title_is_never_cut_while_env_links_show() {
    for w in 9..=200 {
        let l = line(&full(), w);
        if l.contains("stage") {
            assert!(l.contains("Move v1 handlers to v2 routes"), "{w}: {l}");
        }
    }
}

#[test]
fn where_the_whole_title_fits_once_env_links_drop_it_is_not_cut() {
    // The narrowest width that still shows health: the level after the env links.
    let bar = full();
    let narrowest = (9..=200)
        .find(|&w| line(&bar, w).contains("health"))
        .expect("health shows somewhere");
    let whole = (narrowest..=200)
        .find(|&w| line(&bar, w).contains("v2 routes") && line(&bar, w).contains("health"))
        .expect("the whole title fits with health");
    for w in whole..=200 {
        let l = line(&bar, w);
        if l.contains("health") && !l.contains("stage") {
            assert!(!l.contains('…'), "{w}: {l}");
        }
    }
    // Below that, labels are short before the title is cut.
    for w in narrowest..whole {
        let l = line(&bar, w);
        if l.contains('…') {
            assert!(
                !l.contains("MR !42") && !l.contains("stack 2/3"),
                "{w}: {l}"
            );
        }
    }
}

#[test]
fn at_80_env_links_and_health_have_dropped_and_the_stack_stays() {
    assert_eq!(
        squeezed(&full(), 80),
        "▤ Move v1 handlers to v… │ !42 ✓ │ 2/3 ◔ █████░░░ 62% ↻4h12m │ ? 2 need you"
    );
}

#[test]
fn at_50_the_quota_bar_is_gone_and_its_percent_stays_labelled() {
    assert_eq!(
        squeezed(&full(), 50),
        "▤ Move v1 handl… │ !42 ✓ ◔ 62% │ ? 2 need you"
    );
}

#[test]
fn below_50_the_title_goes_with_its_glyph_then_quota_then_mr() {
    assert_eq!(
        squeezed(&full(), 45),
        "▤ Move v1… │ !42 ✓ ◔ 62% │ ? 2 need you"
    );
    // No lone glyph: the title and its glyph go together, and the MR stays.
    assert_eq!(squeezed(&full(), 40), "!42 ✓ ◔ 62% │ ? 2 need you");
    assert_eq!(squeezed(&full(), 30), "!42 ✓ ? 2 need you");
    assert_eq!(squeezed(&full(), 25), "!42 ✓ ? 2 need you");
    assert_eq!(squeezed(&full(), 21), "? 2 need you");
    assert_eq!(squeezed(&full(), 12), "? 2");
    assert_eq!(line(&full(), 2), "?");
    for w in 9..=60 {
        let l = line(&full(), w);
        let glyph = l.contains('▤');
        assert_eq!(glyph, l.contains("Move"), "{w}: {l}");
    }
}

#[test]
fn the_drop_order_is_the_storys() {
    // Each step, at the width where it first takes effect, loses one more segment.
    let bar = full();
    let shows = |w: usize| {
        let l = line(&bar, w);
        (
            l.contains("stage"),
            l.contains("health"),
            l.contains("2/3"),
            l.contains('█'),
            l.contains("62%"),
        )
    };
    let mut seen = Vec::new();
    for w in (9..=200).rev() {
        let s = shows(w);
        if seen.last() != Some(&s) {
            seen.push(s);
        }
    }
    assert_eq!(
        seen,
        [
            (true, true, true, true, true),
            (false, true, true, true, true),
            (false, false, true, true, true),
            (false, false, false, true, true),
            (false, false, false, false, true),
            (false, false, false, false, false),
        ]
    );
}

#[test]
fn an_absent_segment_leaves_no_separator() {
    let bar = Bar {
        stack: None,
        envs: Vec::new(),
        health: None,
        ..full()
    };
    assert_eq!(
        squeezed(&bar, 160),
        "▤ Move v1 handlers to v2 routes │ MR !42 ✓ pipeline quota █████░░░ 62% ↻4h12m │ ? 2 need you"
    );
    let only_mr = Bar {
        work: None,
        quota: None,
        need_you: 0,
        ..bar
    };
    assert_eq!(squeezed(&only_mr, 80), "MR !42 ✓ pipeline ? 0 need you");
    assert!(!line(&only_mr, 80).contains('│'));
}

#[test]
fn with_nothing_focused_the_count_still_prints_far_right() {
    let bar = Bar::default();
    let got = line(&bar, 50);
    assert_eq!(got.trim(), "? 0 need you");
    assert!(got.ends_with("? 0 need you "));
    assert_eq!(
        fit(&bar, 50, IconSet::Unicode)
            .iter()
            .find(|s| s.text.contains('?'))
            .map(|s| s.tone),
        Some(Tone::Muted)
    );
    let busy = Bar { need_you: 3, ..bar };
    let spans = fit(&busy, 50, IconSet::Unicode);
    let count = spans.iter().find(|s| s.text.contains('?')).expect("count");
    assert_eq!(count.tone, Tone::Chip);
    assert_eq!(count.text, " ? 3 need you ", "a padded chip");
}

#[test]
fn ascii_draws_no_unicode() {
    for w in [160, 120, 80, 50, 30] {
        let got = plain(&fit(&full(), w, IconSet::Ascii));
        assert!(got.is_ascii(), "{w}: {got}");
    }
}

#[test]
fn a_work_items_links_give_the_mr_pipeline_stack_and_envs() {
    let work = WorkItem {
        title: "t".into(),
        links: vec![
            Reference::new(RefGroup::Code, "MR !42 feat/api-v2")
                .detail("2h")
                .ok(true),
            Reference::new(RefGroup::Code, "pipeline #881").ok(false),
            Reference::new(RefGroup::Code, "stack api-v2 › routes").detail("2/3"),
            Reference::new(RefGroup::Environments, "local")
                .detail("localhost:3000")
                .ok(true),
            Reference::new(RefGroup::Environments, "stage").detail("stage ↗"),
            Reference::new(RefGroup::Environments, "prod")
                .detail("not deployed")
                .ok(false),
            Reference::new(RefGroup::Notes, "MR !7 not code"),
        ],
        ..WorkItem::default()
    };
    let bar = Bar::from_work(&work);
    assert_eq!(
        bar.code,
        Some(Code {
            change: Some(("MR".into(), "!42".into())),
            ok: Some(false),
            pipeline: true,
        })
    );
    assert_eq!(bar.stack, Some((2, 3)));
    let envs: Vec<_> = bar.envs.iter().map(|e| e.text.as_str()).collect();
    assert_eq!(envs, ["local :3000", "stage ↗"]);
    // No links: only the title.
    let bare = Bar::from_work(&WorkItem {
        title: "t".into(),
        ..WorkItem::default()
    });
    assert_eq!(
        bare,
        Bar {
            work: Some("t".into()),
            ..Bar::default()
        }
    );
}

#[test]
fn durations_read_short() {
    assert_eq!(duration(15_120), "4h12m");
    assert_eq!(duration(300), "5m");
    assert_eq!(duration(3 * 86_400 + 7_200), "3d2h");
    assert_eq!(duration(-5), "0m");
}

#[test]
fn ascii_and_unicode_draw_their_sets_glyphs() {
    let a = plain(&fit(&full(), 160, IconSet::Ascii));
    assert!(a.starts_with(" I Move"), "{a}");
    assert!(a.contains("local :3000, stage ^"), "{a}");
    let a = plain(&fit(&full(), 120, IconSet::Ascii));
    assert!(a.contains("#####--- 62% ~4h12m"), "{a}");
    let n = plain(&fit(&full(), 160, IconSet::Nerd));
    assert!(n.starts_with(&format!(
        " {} Move",
        IconSet::Nerd.kind(EntityKind::WorkItem)
    )));
}

#[test]
fn a_blank_title_is_no_title_and_never_panics() {
    for t in ["", "   ", "\n\t"] {
        let bar = Bar {
            work: Some(t.into()),
            ..full()
        };
        for w in 0..=200 {
            let got = plain(&fit(&bar, w, IconSet::Unicode));
            assert!(got.width() <= w.max(1), "{w}: {got:?}");
            assert!(!got.contains('▤'), "{w}: {got:?}");
        }
    }
    let work = WorkItem {
        title: String::new(),
        ..WorkItem::default()
    };
    assert_eq!(Bar::from_work(&work).work, None);
}

#[test]
fn control_characters_become_spaces() {
    let bar = Bar {
        work: Some("Fix\nthe thing\x1b[2J\x1b]52;c;aGk=\x07".into()),
        envs: vec![EnvLink {
            text: "local\r\x1b[31m".into(),
        }],
        health: Some(Health {
            ok: true,
            label: "ok\x1b".into(),
        }),
        code: Some(Code {
            change: Some(("MR".into(), "!4\n2".into())),
            ok: None,
            pipeline: false,
        }),
        ..Bar::default()
    };
    for w in [200, 80, 40] {
        let got = plain(&fit(&bar, w, IconSet::Unicode));
        assert!(!got.chars().any(char::is_control), "{w}: {got:?}");
        assert_eq!(got.width(), w, "{got:?}");
    }
    let got = plain(&fit(&bar, 200, IconSet::Unicode));
    assert!(got.contains("Fix the thing [2J ]52;c;aGk="), "{got:?}");
}

#[test]
fn the_quota_bar_warns_as_it_fills() {
    let at = |percent: u8| {
        let bar = Bar {
            quota: Some(Quota {
                percent,
                resets_in: None,
            }),
            ..Bar::default()
        };
        fit(&bar, 80, IconSet::Unicode)
            .into_iter()
            .find(|s| s.text.contains('░') || s.text.contains('█'))
            .map(|s| s.tone)
    };
    // The fill is the accent, neither a state nor grey, until it warns.
    assert_eq!(at(10), Some(Tone::Accent));
    assert_eq!(at(74), Some(Tone::Accent));
    assert_eq!(at(75), Some(Tone::Warn));
    assert_eq!(at(89), Some(Tone::Warn));
    assert_eq!(at(90), Some(Tone::Bad));
}

#[test]
fn the_quota_warning_outlives_the_bar() {
    // At 30 columns there is no bar: the percent carries the warning alone.
    let pct = |percent: u8| {
        let bar = Bar {
            quota: Some(Quota {
                percent,
                resets_in: None,
            }),
            ..Bar::default()
        };
        let spans = fit(&bar, 30, IconSet::Unicode);
        assert!(!plain(&spans).contains('█'), "{}", plain(&spans));
        spans
            .into_iter()
            .find(|s| s.text.ends_with('%'))
            .map(|s| s.tone)
    };
    assert_eq!(pct(74), Some(Tone::Plain));
    assert_eq!(pct(75), Some(Tone::Warn));
    assert_eq!(pct(89), Some(Tone::Warn));
    assert_eq!(pct(90), Some(Tone::Bad));
}

#[test]
fn bidi_controls_become_spaces() {
    let bar = Bar {
        work: Some("a\u{202e}b\u{2066}c\u{2069}d\u{202a}e".into()),
        ..Bar::default()
    };
    let got = plain(&fit(&bar, 80, IconSet::Unicode));
    assert!(got.contains("a b c d e"), "{got:?}");
    assert_eq!(got.width(), 80);
}

#[test]
fn git_spices_change_fills_a_missing_mr_only() {
    let mut bar = Bar {
        code: Some(Code {
            change: None,
            ok: Some(true),
            pipeline: true,
        }),
        ..Bar::default()
    };
    bar.or_change("!36");
    assert_eq!(
        bar.code.as_ref().and_then(|c| c.change.clone()),
        Some(("MR".into(), "!36".into()))
    );
    bar.or_change("#9");
    assert_eq!(
        bar.code.and_then(|c| c.change),
        Some(("MR".into(), "!36".into())),
        "a link's MR wins"
    );
    let mut none = Bar::default();
    none.or_change("#12");
    assert_eq!(
        none.code.and_then(|c| c.change),
        Some(("PR".into(), "#12".into()))
    );
}

#[test]
fn a_suggestion_sits_beside_the_count_and_shortens_before_it_goes() {
    use tde_core::custom_actions::{Event, suggest::Suggestion};
    let bar = Bar {
        suggestion: Some(Suggestion {
            action: "review".into(),
            event: Event::AgentDone,
            at: 0,
            key: "tmux:%1".into(),
            target: tde_core::ItemId::new("pane:host-a:tmux/%1"),
            shown: "api\u{1b}".into(),
            auto: false,
        }),
        need_you: 1,
        ..Bar::default()
    };
    let wide = squeezed(&bar, 80);
    assert!(
        wide.contains("! review · agent.done · api │ ? 1 need you"),
        "{wide:?}"
    );
    assert!(!wide.contains('\u{1b}'), "the row's name is cleaned");
    let narrow = squeezed(&bar, 6);
    assert!(!narrow.contains("review"), "{narrow:?}");
    let mut long = bar.clone();
    if let Some(s) = &mut long.suggestion {
        s.action = "review-the-whole-change-request".into();
    }
    let wide = squeezed(&long, 80);
    assert!(wide.contains("! review-the-whol… · agent.done"), "{wide:?}");
    assert!(wide.ends_with("? 1 need you"), "{wide:?}");
}

/// The separators between segments are decoration (`text.faint`); the labels they
/// separate are information and stay `text.muted`.
#[test]
fn the_separators_are_faint_and_the_labels_muted() {
    let bar = Bar {
        need_you: 0,
        quota: Some(Quota {
            percent: 10,
            resets_in: None,
        }),
        ..Bar::default()
    };
    let spans = fit(&bar, 80, IconSet::Unicode);
    let tone_of = |needle: &str| {
        spans
            .iter()
            .find(|s| s.text.contains(needle))
            .map(|s| s.tone)
    };
    assert_eq!(tone_of("│"), Some(Tone::Faint), "{spans:?}");
    assert_eq!(tone_of("quota"), Some(Tone::Muted), "{spans:?}");
}

/// `? N need you` leads with the icon set's blocked glyph, as the agents it counts
/// do: `?` in the plain sets, the Nerd set's own mark.
#[test]
fn the_need_you_count_wears_the_sets_blocked_glyph() {
    for set in [IconSet::Unicode, IconSet::Ascii, IconSet::Nerd] {
        let mark = set.state(tde_core::State::Blocked);
        let got = plain(&fit(&full(), 120, set));
        assert!(
            got.trim_end().ends_with(&format!("{mark} 2 need you")),
            "{set:?}: {got:?}"
        );
        // Too narrow for the chip: as much of `<mark> N` as fits, still the set's mark.
        let tiny = plain(&fit(&full(), 4, set));
        assert!(tiny.trim_start().starts_with(mark), "{set:?}: {tiny:?}");
        // Short or long, at every width, the count leads with the mark.
        for w in 9..=200 {
            let got = plain(&fit(&full(), w, set));
            let t = got.trim_end();
            assert!(
                t.ends_with(&format!("{mark} 2 need you")) || t.ends_with(&format!("{mark} 2")),
                "{set:?} {w}: {got:?}"
            );
        }
    }
}
