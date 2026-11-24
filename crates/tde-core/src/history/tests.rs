use super::*;
use crate::daterange::FixedZone;

fn d(y: i32, m: u8, day: u8) -> Date {
    Date::new(y, m, day).expect("a real date")
}

/// Thursday 19 November 2026, the mockup's selected day.
fn today() -> Date {
    d(2026, 11, 19)
}

const H: i64 = 3600;

/// Noon UTC on `day`, plus `hours`.
fn at(day: Date, hours: i64) -> i64 {
    day.days() * 86_400 + 12 * H + hours * H
}

fn rec(name: &str, agent: &str, project: Option<&str>, last: i64) -> Record {
    Record {
        name: name.to_owned(),
        agent: agent.to_owned(),
        project: project.map(str::to_owned),
        model: None,
        channel: None,
        messages: Some(10),
        started_at: Some(last - H),
        last_active: Some(last),
        ..Record::default()
    }
}

/// Invented conversations across the mockup's week (Mon 16 to Sun 22 Nov).
fn sample() -> Vec<Record> {
    let mut v = vec![
        rec(
            "worktree store review",
            "claude",
            Some("tde"),
            at(today(), 2),
        ),
        rec(
            "grocery list",
            "hermes",
            Some(HERMES_NO_PROJECT),
            at(today(), 0),
        ),
        rec("newt pairing", "opencode", Some("homelab"), at(today(), -3)),
        rec(
            "loop plan",
            "claude",
            Some("vault"),
            at(d(2026, 11, 18), 10),
        ),
        rec("old idea", "pi", None, at(d(2026, 11, 2), 0)),
        rec(
            "yesterday fix",
            "claude",
            Some("tde"),
            at(d(2026, 11, 18), 0),
        ),
        rec("monday notes", "pi", Some("notes"), at(d(2026, 11, 16), 0)),
    ];
    v[0].model = Some("claude-opus".to_owned());
    v[0].messages = Some(38);
    v[1].channel = Some("telegram · Phone".to_owned());
    v[1].messages = Some(6);
    v[2].model = Some("gpt-codex".to_owned());
    v[3].messages = Some(91);
    v
}

fn history() -> History {
    History::new(sample(), &FixedZone(0), WeekStart::Monday)
}

fn query(filter: &Filter) -> Query<'_> {
    Query {
        filter,
        day: None,
        week: today().week_start(WeekStart::Monday),
        group: Grouping::Day,
        sort: Sort::Recent,
        text: "",
    }
}

fn labels(a: &Arranged) -> Vec<(String, usize)> {
    a.sections
        .iter()
        .map(|s| (s.label.clone(), s.rows.len()))
        .collect()
}

fn names(h: &History, a: &Arranged) -> Vec<String> {
    a.rows().map(|i| h.records()[i].name.clone()).collect()
}

#[test]
fn day_groups_read_today_yesterday_weekdays_then_dates() {
    let h = history();
    let f = Filter::default();
    let a = h.view(&query(&f), &FixedZone(0), today());
    assert_eq!(
        labels(&a),
        [
            ("Today".to_owned(), 3),
            ("Yesterday".to_owned(), 2),
            ("Monday".to_owned(), 1),
            ("Mon 2 Nov".to_owned(), 1),
        ]
    );
    assert_eq!(
        names(&h, &a)[..3],
        ["worktree store review", "grocery list", "newt pairing"]
    );
    assert_eq!(
        day_label(d(2025, 12, 30), today(), WeekStart::Monday),
        "Tue 30 Dec 2025"
    );
    // A week starting Sunday has no Monday-to-Wednesday names before Sunday.
    assert_eq!(
        day_label(d(2026, 11, 15), today(), WeekStart::Sunday),
        "Sunday"
    );
    assert_eq!(
        day_label(d(2026, 11, 15), today(), WeekStart::Monday),
        "Sun 15 Nov"
    );
}

#[test]
fn a_day_is_the_local_day_of_the_zone() {
    // 23:30 UTC on Wednesday is Thursday in UTC+1 and still Wednesday in UTC-5.
    let late = d(2026, 11, 18).days() * 86_400 + 23 * H + 1800;
    let r = vec![rec("late", "claude", None, late)];
    let east = History::new(r.clone(), &FixedZone(3600), WeekStart::Monday);
    let west = History::new(r, &FixedZone(-5 * 3600), WeekStart::Monday);
    assert_eq!(east.day(0, Sort::Recent), Some(today()));
    assert_eq!(west.day(0, Sort::Recent), Some(d(2026, 11, 18)));
}

#[test]
fn project_groups_put_no_project_last_and_count_rows() {
    let h = history();
    let f = Filter::default();
    let mut q = query(&f);
    q.group = Grouping::Project;
    let a = h.view(&q, &FixedZone(0), today());
    let l = labels(&a);
    assert_eq!(l.first(), Some(&("tde".to_owned(), 2)));
    assert_eq!(
        l.last(),
        Some(&("no project".to_owned(), 2)),
        "Hermes and none merge"
    );
    q.sort = Sort::Name;
    let a = h.view(&q, &FixedZone(0), today());
    let l: Vec<String> = labels(&a).into_iter().map(|(s, _)| s).collect();
    assert_eq!(l, ["homelab", "notes", "tde", "vault", "no project"]);
}

#[test]
fn agent_and_channel_groups() {
    let h = history();
    let f = Filter::default();
    let mut q = query(&f);
    q.group = Grouping::Agent;
    let a = h.view(&q, &FixedZone(0), today());
    assert_eq!(
        labels(&a),
        [
            ("claude".to_owned(), 3),
            ("hermes".to_owned(), 1),
            ("opencode".to_owned(), 1),
            ("pi".to_owned(), 2),
        ]
    );
    q.group = Grouping::Channel;
    let a = h.view(&q, &FixedZone(0), today());
    assert_eq!(
        labels(&a),
        [("terminal".to_owned(), 6), ("telegram".to_owned(), 1)]
    );
}

#[test]
fn origins_follow_the_hermes_channel() {
    assert_eq!(origin("claude", Some("telegram")), "terminal");
    assert_eq!(origin("hermes", None), "terminal");
    assert_eq!(origin("hermes", Some("cli")), "terminal");
    assert_eq!(origin("hermes", Some("tui")), "tui");
    assert_eq!(origin("hermes", Some("oneshot")), "oneshot");
    assert_eq!(origin("hermes", Some("telegram · Phone")), "telegram");
}

#[test]
fn sorts_cycle_and_order() {
    assert_eq!(Sort::Recent.next(), Sort::Started);
    assert_eq!(Sort::Name.next(), Sort::Recent);
    assert_eq!(Grouping::Channel.next(), Grouping::Day);
    let mut r = sample();
    // Started long ago, active just now: first by recent, last by started.
    r[4].started_at = Some(at(d(2026, 10, 1), 0));
    r[4].last_active = Some(at(today(), 5));
    let h = History::new(r, &FixedZone(0), WeekStart::Monday);
    let f = Filter::default();
    let mut q = query(&f);
    q.group = Grouping::Agent;
    q.sort = Sort::Recent;
    let a = h.view(&q, &FixedZone(0), today());
    assert_eq!(a.sections[0].label, "pi", "the newest row leads its group");
    q.group = Grouping::Day;
    q.sort = Sort::Started;
    let a = h.view(&q, &FixedZone(0), today());
    assert_eq!(names(&h, &a).last().map(String::as_str), Some("old idea"));
    assert_eq!(
        a.sections.last().map(|s| s.label.as_str()),
        Some("Thu 1 Oct")
    );
    q.sort = Sort::Name;
    let a = h.view(&q, &FixedZone(0), today());
    assert_eq!(names(&h, &a)[0], "grocery list");
}

#[test]
fn the_week_strip_counts_days_and_the_day_filters() {
    let h = history();
    let f = Filter::default();
    let mut q = query(&f);
    let a = h.view(&q, &FixedZone(0), today());
    assert_eq!(a.strip, [1, 0, 2, 3, 0, 0, 0]);
    let s = strip(a.strip, q.week, Some(today()), today());
    let bars: String = s.iter().map(|d| d.bar).collect();
    assert_eq!(bars, "▃·▆█···");
    assert!(s[3].selected && s[3].today && !s[2].selected);
    q.day = Some(d(2026, 11, 18));
    let a = h.view(&q, &FixedZone(0), today());
    assert_eq!(labels(&a), [("Yesterday".to_owned(), 2)]);
    assert_eq!(a.strip, [1, 0, 2, 3, 0, 0, 0], "the strip ignores the day");
}

#[test]
fn bars_scale_to_the_busiest_day() {
    assert_eq!(bar(0, 9), '·');
    assert_eq!(bar(1, 1000), '▁');
    assert_eq!(bar(9, 9), '█');
    assert_eq!(bar(5, 10), '▄');
}

#[test]
fn step_day_starts_on_today_and_never_passes_it() {
    let week = today().week_start(WeekStart::Monday);
    assert_eq!(step_day(None, week, -1, today()), today());
    assert_eq!(step_day(Some(today()), week, -1, today()), d(2026, 11, 18));
    assert_eq!(step_day(Some(today()), week, 1, today()), today());
    let last = week.add_days(-7);
    assert_eq!(step_day(None, last, -1, today()), d(2026, 11, 15));
    assert_eq!(step_day(None, last, 1, today()), d(2026, 11, 9));
    assert_eq!(
        step_day(Some(d(2026, 11, 2)), last, -7, today()),
        d(2026, 10, 26)
    );
}

#[test]
fn iso_weeks() {
    assert_eq!(iso_week(today()), 47);
    assert_eq!(iso_week(d(2026, 1, 1)), 1);
    assert_eq!(iso_week(d(2027, 1, 1)), 53, "2026 has 53 weeks");
    assert_eq!(iso_week(d(2021, 1, 3)), 53);
    assert_eq!(iso_week(d(2024, 12, 30)), 1);
}

fn set(f: &mut Filter, text: &str) -> Result<Key, FilterError> {
    f.set(text, today(), WeekStart::Monday)
}

#[test]
fn filters_set_from_key_value_text() {
    let mut f = Filter::default();
    assert_eq!(set(&mut f, "agent=cl,opencode"), Ok(Key::Agent));
    assert_eq!(
        f.agents.iter().map(String::as_str).collect::<Vec<_>>(),
        ["claude", "opencode"]
    );
    set(&mut f, "proj=TDE").expect("project");
    set(&mut f, "messages>=10").expect("messages");
    assert_eq!(
        f.messages,
        Some(Count {
            min: Some(10),
            max: None
        })
    );
    set(&mut f, "msgs<5").expect("messages");
    assert_eq!(
        f.messages,
        Some(Count {
            min: None,
            max: Some(4)
        })
    );
    set(&mut f, "n=10..50").expect("messages");
    assert_eq!(f.messages.map(|c| c.to_string()).as_deref(), Some("10..50"));
    set(&mut f, "via=telegram").expect("channel");
    set(&mut f, "date=last week").expect("date");
    assert_eq!(f.range, Some(Range::days(d(2026, 11, 9), d(2026, 11, 15))));
    set(&mut f, "date=all").expect("all time is no filter");
    assert_eq!(f.range, None);
    set(&mut f, "agent=").expect("empty clears");
    assert!(f.agents.is_empty());
    for bad in [
        "agent",
        "colour=red",
        "messages=lots",
        "agent>=2",
        "date=someday",
    ] {
        assert!(set(&mut f, bad).is_err(), "{bad}");
    }
}

#[test]
fn filters_keep_what_matches() {
    let h = history();
    let mut f = Filter::default();
    let count = |f: &Filter| h.view(&query(f), &FixedZone(0), today()).len();
    assert_eq!(count(&f), 7);
    f.toggle_agent("cl");
    assert_eq!(count(&f), 3);
    f.toggle_agent("claude");
    assert_eq!(count(&f), 7, "a second toggle drops it");
    f.toggle_project("no project");
    assert_eq!(count(&f), 2);
    f.clear();
    set(&mut f, "model=opus").expect("model");
    assert_eq!(count(&f), 1);
    f.clear();
    set(&mut f, "messages=30+").expect("messages");
    assert_eq!(count(&f), 2);
    f.clear();
    set(&mut f, "channel=telegram").expect("channel");
    assert_eq!(count(&f), 1);
    f.clear();
    set(&mut f, "date=yesterday").expect("date");
    assert_eq!(count(&f), 2);
    // The date filter's bounds follow the zone: Wednesday in UTC-13 runs from
    // 13:00 UTC Wednesday to 13:00 UTC Thursday.
    let west = h.view(&query(&f), &FixedZone(-13 * 3600), today()).len();
    assert_eq!(west, 3, "Thursday's 09:00 UTC row is Wednesday in UTC-13");
}

#[test]
fn the_search_text_matches_every_word() {
    let h = history();
    let f = Filter::default();
    let mut q = query(&f);
    q.text = "TDE review";
    assert_eq!(
        names(&h, &h.view(&q, &FixedZone(0), today())),
        ["worktree store review"]
    );
    q.text = "opus";
    assert_eq!(h.view(&q, &FixedZone(0), today()).len(), 1);
}

#[test]
fn chips_and_the_filter_bar_line_round_trip() {
    let mut f = Filter::default();
    f.apply_line(
        "agent=cl,op project=tde model=opus channel=telegram messages=10+",
        today(),
        WeekStart::Monday,
    )
    .expect("parses");
    set(&mut f, "date=since mon").expect("date");
    let chips: Vec<String> = f.chips(today()).into_iter().map(|c| c.text).collect();
    assert_eq!(
        chips,
        [
            "agent:cl,op",
            "proj:tde",
            "model:opus",
            "via:telegram",
            "msgs:10+",
            "date:Mon 16 – Thu 19 Nov",
        ]
    );
    let line = f.line();
    assert_eq!(
        line,
        "agent=claude,opencode project=tde model=opus channel=telegram messages=10+"
    );
    let mut g = Filter {
        range: f.range,
        ..Filter::default()
    };
    g.apply_line(&line, today(), WeekStart::Monday)
        .expect("reads back");
    assert_eq!(g, f);
    // The bar keeps the date unless it names one; a date's words may follow it.
    g.apply_line("agent=pi date=last week", today(), WeekStart::Monday)
        .expect("date words");
    assert_eq!(g.range, Some(Range::days(d(2026, 11, 9), d(2026, 11, 15))));
    assert_eq!(g.agents.len(), 1);
    let before = g.clone();
    assert!(
        g.apply_line("agent=pi bogus=1", today(), WeekStart::Monday)
            .is_err()
    );
    assert_eq!(g, before, "nothing changes on an error");
}

#[test]
fn a_large_history_groups_every_row_once() {
    let base = at(today(), 0);
    let agents = ["claude", "hermes", "opencode", "pi"];
    let records: Vec<Record> = (0..1500_i64)
        .map(|i| {
            let mut r = rec(
                &format!("task {i:04}"),
                agents[usize::try_from(i % 4).expect("small")],
                (i % 7 != 0).then(|| format!("proj-{}", i % 11)).as_deref(),
                base - i * 1700,
            );
            r.messages = u32::try_from(i % 90).ok();
            r
        })
        .collect();
    let h = History::new(records, &FixedZone(3600), WeekStart::Monday);
    let f = Filter::default();
    for group in Grouping::ALL {
        for sort in Sort::ALL {
            let mut q = query(&f);
            q.group = *group;
            q.sort = *sort;
            let a = h.view(&q, &FixedZone(3600), today());
            let mut seen: Vec<usize> = a.rows().collect();
            assert_eq!(seen.len(), 1500, "{group:?} {sort:?}");
            seen.sort_unstable();
            seen.dedup();
            assert_eq!(seen.len(), 1500, "each row once");
        }
    }
}

#[test]
fn the_window_reads_picker_text() {
    let w: HistoryWindow = "30d".parse().expect("30d");
    assert_eq!(
        w.range(today(), WeekStart::Monday),
        Some(Range::days(d(2026, 10, 21), today()))
    );
    assert_eq!(
        HistoryWindow::default().range(today(), WeekStart::Monday),
        None
    );
    assert!("someday".parse::<HistoryWindow>().is_err());
}

#[test]
fn filter_takes_several_pairs_and_merges_them() {
    let mut f = Filter::default();
    set(&mut f, "model=opus").expect("model");
    f.set_pairs("agent=cl,op messages=20+", today(), WeekStart::Monday)
        .expect("two pairs");
    assert_eq!(
        f.agents.iter().map(String::as_str).collect::<Vec<_>>(),
        ["claude", "opencode"]
    );
    assert_eq!(
        f.messages,
        Some(Count {
            min: Some(20),
            max: None
        })
    );
    assert_eq!(f.models.len(), 1, "keys not named stay");
    let before = f.clone();
    assert!(
        f.set_pairs("agent=cl messages=lots", today(), WeekStart::Monday)
            .is_err()
    );
    assert_eq!(f, before, "nothing changes on an error");
}

#[test]
fn unknown_agents_and_glued_pairs_are_errors() {
    let mut f = Filter::default();
    let e = set(&mut f, "agent=codex").expect_err("unknown agent");
    assert_eq!(e.to_string(), "agent: unknown \"codex\" (cl he op pi)");
    assert!(e.to_string().len() < 60, "fits an 80-column mode line");
    let e = f
        .set_pairs("  ", today(), WeekStart::Monday)
        .expect_err("an empty line says what to write");
    assert!(e.to_string().contains("key=value"), "{e}");
    // One pair read as text would put `op messages=20+` into the agents.
    let e = set(&mut f, "agent=cl,op messages=20+").expect_err("glued");
    assert!(e.to_string().contains("one key per pair"), "{e}");
    assert!(set(&mut f, "messages<0").is_err());
    assert!(f.is_empty());
}

#[test]
fn the_date_filter_follows_the_sort() {
    let mut r = sample();
    // Started on Monday, last active today.
    r[0].started_at = Some(at(d(2026, 11, 16), 0));
    let h = History::new(r, &FixedZone(0), WeekStart::Monday);
    let mut f = Filter::default();
    set(&mut f, "date=mon").expect("date");
    let mut q = query(&f);
    let names_of = |q: &Query<'_>| names(&h, &h.view(q, &FixedZone(0), today()));
    assert!(!names_of(&q).contains(&"worktree store review".to_owned()));
    q.sort = Sort::Started;
    assert!(names_of(&q).contains(&"worktree store review".to_owned()));
}

// ---- row actions: hidden, pinned, tags (tde-history-actions) ----

fn marked() -> History {
    let mut v = sample();
    // "old idea" is far outside a 7 day window; pin one, tag two, hide one.
    v[4].pinned = true;
    v[4].tags.insert("keep".to_owned());
    v[2].tags.insert("keep".to_owned());
    v[2].tags.insert("homelab".to_owned());
    v[5].hidden = true;
    History::new(v, &FixedZone(0), WeekStart::Monday)
}

fn pairs(f: &mut Filter, text: &str) {
    f.set_pairs(text, today(), WeekStart::Monday)
        .expect("filter parses");
}

#[test]
fn a_hidden_conversation_is_out_of_the_list_until_the_hidden_filter() {
    let h = marked();
    let mut f = Filter::default();
    let a = h.view(&query(&f), &FixedZone(0), today());
    assert!(!names(&h, &a).contains(&"yesterday fix".to_owned()));
    assert_eq!(a.len(), 6);
    pairs(&mut f, "hidden=yes");
    let a = h.view(&query(&f), &FixedZone(0), today());
    assert_eq!(names(&h, &a), ["yesterday fix"], "only the hidden show");
    pairs(&mut f, "hidden=no");
    assert!(!f.hidden, "no turns it off");
}

#[test]
fn a_pinned_row_leads_its_group() {
    let mut v = sample();
    // The oldest of Today's three is pinned: it goes first.
    v[2].pinned = true;
    let h = History::new(v, &FixedZone(0), WeekStart::Monday);
    let f = Filter::default();
    let a = h.view(&query(&f), &FixedZone(0), today());
    let today_rows: Vec<&str> = a.sections[0]
        .rows
        .iter()
        .map(|&i| h.records()[i].name.as_str())
        .collect();
    assert_eq!(today_rows[0], "newt pairing");
    assert_eq!(today_rows.len(), 3);
}

#[test]
fn a_pin_and_a_tag_outlast_the_date_range() {
    let h = marked();
    let mut f = Filter::default();
    pairs(&mut f, "date=7d");
    let a = h.view(&query(&f), &FixedZone(0), today());
    let n = names(&h, &a);
    assert!(
        n.contains(&"old idea".to_owned()),
        "pinned, 17 days old: {n:?}"
    );
    // Unpinned, the same row falls out of the window.
    let mut v = sample();
    v[4].tags.insert("keep".to_owned());
    let h = History::new(v, &FixedZone(0), WeekStart::Monday);
    let a = h.view(&query(&f), &FixedZone(0), today());
    assert!(!names(&h, &a).contains(&"old idea".to_owned()));
    // A tag filter finds it whatever its age.
    pairs(&mut f, "tag=keep");
    let a = h.view(&query(&f), &FixedZone(0), today());
    assert_eq!(names(&h, &a), ["old idea"]);
}

#[test]
fn tag_and_pinned_filters_chips_and_the_bar_line() {
    let h = marked();
    let mut f = Filter::default();
    pairs(&mut f, "tag=keep,homelab pinned=yes");
    let a = h.view(&query(&f), &FixedZone(0), today());
    assert_eq!(names(&h, &a), ["old idea"]);
    let chips: Vec<String> = f.chips(today()).into_iter().map(|c| c.text).collect();
    assert_eq!(chips, ["tag:homelab,keep", "pinned"]);
    // The bar's text reads back to the same filter.
    let mut back = Filter::default();
    back.apply_line(&f.line(), today(), WeekStart::Monday)
        .expect("reads back");
    assert_eq!(back, f);
    // Tags are matched as stored: case and spaces do not matter.
    pairs(&mut f, "tag=Keep");
    assert!(f.tags.contains("keep"));
    f.clear();
    assert!(f.is_empty());
}

#[test]
fn yes_or_no_is_checked() {
    let mut f = Filter::default();
    let err = f
        .set_pairs("pinned=maybe", today(), WeekStart::Monday)
        .expect_err("not a yes or no");
    assert!(err.to_string().contains("yes or no"), "{err}");
    assert!(f.is_empty());
}

#[test]
fn search_finds_a_conversation_by_its_tag() {
    let h = marked();
    let f = Filter::default();
    let mut q = query(&f);
    q.text = "homelab";
    let a = h.view(&q, &FixedZone(0), today());
    assert_eq!(names(&h, &a), ["newt pairing"]);
}
