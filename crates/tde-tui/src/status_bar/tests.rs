use super::*;
use tde_core::Reference;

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
}

#[test]
fn wide_shows_every_segment_with_long_labels() {
    assert_eq!(
        squeezed(&full(), 160),
        "◆ Move v1 handlers to v2 routes │ MR !42 ✓ pipeline │ stack 2/3 │ local :3000 stage ↗ │ ✓ health quota ████▓░░░ 62% resets 4h12m │ ? 2 need you"
            .replace('▓', "█")
    );
}

#[test]
fn at_120_the_environment_links_drop_first_and_the_title_stays_whole() {
    assert_eq!(
        squeezed(&full(), 120),
        "◆ Move v1 handlers to v2 routes │ MR !42 ✓ │ stack 2/3 │ ✓ health quota █████░░░ 62% 4h12m │ ? 2 need you"
    );
    // Right-aligned: the count ends one column from the edge.
    assert!(line(&full(), 120).ends_with("? 2 need you "));
}

#[test]
fn at_80_health_and_stack_have_dropped_and_the_title_is_shortened() {
    let got = line(&full(), 80);
    assert_eq!(
        squeezed(&full(), 80),
        "◆ Move v1 handlers to v2… │ MR !42 ✓ quota █████░░░ 62% 4h12m │ ? 2 need you"
    );
    assert!(!got.contains("health") && !got.contains("2/3"));
}

#[test]
fn at_50_the_quota_bar_is_gone_and_its_percent_stays() {
    assert_eq!(
        squeezed(&full(), 50),
        "◆ Move v1 handlers… │ !42 ✓ 62% │ ? 2 need you"
    );
}

#[test]
fn below_50_the_title_then_quota_then_mr_go_and_need_you_stays() {
    assert_eq!(
        squeezed(&full(), 40),
        "◆ Move v1… │ !42 ✓ 62% │ ? 2 need you"
    );
    assert_eq!(squeezed(&full(), 30), "◆ │ !42 ✓ ? 2 need you");
    assert_eq!(squeezed(&full(), 20), "? 2 need you");
    assert_eq!(squeezed(&full(), 6), "? 2");
    assert_eq!(line(&full(), 2), "?");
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
fn the_title_shortens_before_anything_drops() {
    let bar = full();
    let whole = (9..=200)
        .find(|&w| line(&bar, w).contains("stage"))
        .expect("fits somewhere");
    // At the narrowest width that keeps the env links, the title has given way.
    let got = line(&bar, whole);
    assert!(got.contains('…'), "{got}");
    assert!(!line(&bar, whole - 1).contains("stage"));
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
        "◆ Move v1 handlers to v2 routes │ MR !42 ✓ pipeline quota █████░░░ 62% resets 4h12m │ ? 2 need you"
    );
    let only_mr = Bar {
        work: None,
        quota: None,
        ..bar
    };
    assert_eq!(squeezed(&only_mr, 80), "MR !42 ✓ pipeline ? 2 need you");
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
    assert_eq!(count.tone, Tone::Attention);
}

#[test]
fn ascii_draws_no_unicode() {
    for w in [160, 120, 80, 50, 30] {
        let got = plain(&fit(&full(), w, IconSet::Ascii));
        // The env links are the fixture's own text, so only check the bar's glyphs.
        let mine: String = got.replace("stage ↗", "");
        assert!(mine.is_ascii(), "{w}: {got}");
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
