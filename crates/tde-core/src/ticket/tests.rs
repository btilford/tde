use std::path::{Path, PathBuf};

use super::*;
use crate::Config;

fn id(s: &str) -> TicketId {
    TicketId::new(s).expect("valid id")
}

fn source() -> SourceConfig {
    SourceConfig::new("notes", "show-ticket")
}

fn read(json: &str) -> Result<Ticket, TicketError> {
    Ticket::from_source(json, &id("DEMO-7"), &source())
}

fn err(json: &str) -> String {
    read(json).expect_err("rejected").to_string()
}

const FULL: &str = r#"{
  "id": "DEMO-7",
  "title": "Paint the bikeshed",
  "status": "in-progress",
  "type": "story",
  "priority": "high",
  "assignee": "sam",
  "description": "Pick a **colour** and paint it.",
  "acceptance": ["primer on", {"text": "two coats", "done": true}],
  "relationships": {
    "parent": {"id": "DEMO-1", "title": "Garden refresh"},
    "children": [{"id": "DEMO-8"}],
    "blocks": [{"id": "DEMO-9", "status": "open"}],
    "blocked_by": [{"id": "DEMO-3", "title": "Buy paint", "status": "done"}],
    "depends_on": [{"id": "DEMO-4"}],
    "related": [{"id": "OTHER-2"}]
  },
  "links": [
    {"url": "https://example.com/mr/5", "label": "MR !5", "kind": "mr"},
    {"url": "https://example.com/docs/paint", "kind": "doc"},
    {"url": "https://example.com/x"}
  ],
  "comments": [{"author": "lee", "time": "2026-01-02T09:30:00Z", "body": "Green?"}],
  "activity": [{"time": "2026-01-01", "actor": "sam", "text": "moved to in-progress"}],
  "fields": [
    {"name": "due", "type": "date", "position": 3, "label": "Due", "value": "2026-02-01"},
    {"name": "points", "type": "int", "position": 1, "label": "Points", "value": 3},
    {"name": "colour", "type": "enum", "position": 2, "label": "Colour", "value": "green",
     "options": ["green", "blue"], "group": "paint"},
    {"name": "tags", "type": "list", "position": 4, "label": "Tags", "value": ["garden", "diy"]},
    {"name": "notes", "type": "markdown", "position": 5, "label": "Notes", "value": "*soon*"},
    {"name": "spec", "type": "url", "position": 6, "label": "Spec", "value": "https://example.com/spec"},
    {"name": "owner", "type": "string", "position": 0, "label": "Owner", "value": "sam"}
  ]
}"#;

#[test]
fn every_core_section_reads() {
    let t = read(FULL).expect("valid");
    assert_eq!(t.title.as_deref(), Some("Paint the bikeshed"));
    assert_eq!(t.kind.as_deref(), Some("story"));
    assert_eq!(t.acceptance.len(), 2);
    assert!(!t.acceptance[0].done() && t.acceptance[1].done());
    assert_eq!(t.acceptance[1].text(), "two coats");
    let r = &t.relationships;
    assert_eq!(r.parent.as_ref().map(|p| p.id.as_str()), Some("DEMO-1"));
    for (label, list) in r.lists() {
        assert_eq!(list.len(), 1, "{label}");
    }
    assert_eq!(r.blocked_by[0].status.as_deref(), Some("done"));
    assert_eq!(t.links[0].kind, LinkKind::Mr);
    assert_eq!(t.links[2].kind, LinkKind::Url);
    assert_eq!(t.comments[0].time.date(), "2026-01-02");
    assert_eq!(t.activity[0].actor, "sam");
}

#[test]
fn every_section_is_optional() {
    let t = read("{}").expect("an empty ticket is valid");
    assert_eq!(t.id.as_str(), "DEMO-7", "the id is filled in");
    let w = t.to_work_item();
    assert_eq!(w.title, "DEMO-7");
    assert!(w.meta.is_empty() && w.acceptance.is_empty() && w.links.is_empty());
}

#[test]
fn custom_fields_come_out_in_position_order_with_their_values() {
    let t = read(FULL).expect("valid");
    let names: Vec<_> = t.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(
        names,
        ["owner", "points", "colour", "due", "tags", "notes", "spec"]
    );
    let by = |n: &str| t.fields.iter().find(|f| f.name == n).expect(n);
    assert_eq!(by("points").value, FieldValue::Int(3));
    assert_eq!(by("tags").value.display(), "garden, diy");
    assert_eq!(by("colour").group.as_deref(), Some("paint"));
    assert_eq!(by("colour").options, ["green", "blue"]);
    // Serializes back to the same shape.
    let again: Ticket =
        serde_json::from_value(serde_json::to_value(&t).expect("ser")).expect("round trip");
    assert_eq!(again, t);
}

#[test]
fn field_types_are_checked() {
    let field = |body: &str| err(&format!(r#"{{"fields": [{body}]}}"#));
    let base = r#""name": "f", "position": 1, "label": "F""#;
    let e = field(&format!(r#"{{{base}, "type": "colour", "value": "x"}}"#));
    assert!(
        e.contains("unknown variant `colour`") && e.contains("`enum`"),
        "{e}"
    );
    let e = field(&format!(r#"{{{base}, "type": "int", "value": "3"}}"#));
    assert!(e.contains("field `f`: type int needs an integer"), "{e}");
    let e = field(&format!(
        r#"{{{base}, "type": "date", "value": "tomorrow"}}"#
    ));
    assert!(e.contains("not an ISO 8601"), "{e}");
    let e = field(&format!(
        r#"{{{base}, "type": "date", "value": "2026-13-01"}}"#
    ));
    assert!(e.contains("not an ISO 8601"), "{e}");
    let e = field(&format!(
        r#"{{{base}, "type": "url", "value": "not a url"}}"#
    ));
    assert!(e.contains("is not a URL"), "{e}");
    let e = field(&format!(r#"{{{base}, "type": "list", "value": [1]}}"#));
    assert!(e.contains("a list of strings"), "{e}");
    let e = field(&format!(
        r#"{{{base}, "type": "enum", "value": "red", "options": ["green"]}}"#
    ));
    assert!(e.contains("`red` is not one of its options (green)"), "{e}");
    let e = field(&format!(r#"{{{base}, "type": "enum", "value": "red"}}"#));
    assert!(e.contains("an enum needs `options`"), "{e}");
    let e = field(&format!(
        r#"{{{base}, "type": "string", "value": "x", "options": ["x"]}}"#
    ));
    assert!(e.contains("only an enum takes `options`"), "{e}");
    let e = field(&format!(
        r#"{{{base}, "type": "string", "value": "x", "colour": 1}}"#
    ));
    assert!(e.contains("unknown field `colour`"), "{e}");
    let e = field(&format!(
        r#"{{{base}, "type": "int", "value": 1}}, {{{base}, "type": "int", "value": 2}}"#
    ));
    assert!(e.contains("two fields are named `f`"), "{e}");
}

#[test]
fn bad_output_is_reported() {
    assert!(err("not json").starts_with("not a valid ticket:"));
    assert!(err("[1]").contains("expected a JSON object"));
    assert!(err(r#"{"title": 3}"#).contains("invalid type"));
    assert!(err(r#"{"summary": "x"}"#).contains("unknown field `summary`"));
    assert!(err(r#"{"id": "a b"}"#).contains("ticket id"));
    assert!(err(r#"{"relationships": {"parent": {"id": "../x"}}}"#).contains("ticket id"));
    assert_eq!(
        read(r#"{"id": "DEMO-8"}"#),
        Err(TicketError::WrongId {
            asked: id("DEMO-7"),
            got: id("DEMO-8")
        })
    );
    assert!(err(r#"{"comments": [{"author": "a", "time": "x", "body": "b"}]}"#).contains("ISO"));
}

#[test]
fn map_renames_and_hide_drops_before_validation() {
    let mut s = source();
    s.map.insert("summary".into(), "title".into());
    s.map.insert("state".into(), "status".into());
    s.hide = vec!["internal".into(), "fields.secret".into()];
    let json = r#"{"summary": "From summary", "state": "open", "internal": 1,
        "fields": [{"name": "secret", "type": "colour", "position": 0, "label": "S", "value": 1},
                   {"name": "kept", "type": "int", "position": 1, "label": "K", "value": 1}]}"#;
    let t = Ticket::from_source(json, &id("DEMO-7"), &s).expect("mapped");
    assert_eq!(t.title.as_deref(), Some("From summary"));
    assert_eq!(t.status.as_deref(), Some("open"));
    assert_eq!(t.fields.len(), 1);
    // Hiding a core key hides it from the sidebar too.
    s.hide = vec!["assignee".into()];
    let t = Ticket::from_source(r#"{"assignee": "sam"}"#, &id("DEMO-7"), &s).expect("ok");
    assert_eq!(t.assignee, None);
}

#[test]
fn a_ticket_becomes_a_work_item() {
    let w = read(FULL).expect("valid").to_work_item();
    assert_eq!(w.title, "Paint the bikeshed");
    assert_eq!(w.meta, ["story", "in-progress", "high", "sam"]);
    assert_eq!(w.parent.as_deref(), Some("Garden refresh"));
    assert_eq!(w.acceptance.len(), 2);
    assert_eq!(w.acceptance[1].state, CheckState::Done);
    assert_eq!(w.acceptance[0].source, CheckSource::Ticket);
    let groups: Vec<_> = w.links.iter().map(|l| l.group).collect();
    assert_eq!(
        groups,
        [RefGroup::Code, RefGroup::Notes, RefGroup::Elsewhere]
    );
    assert_eq!(w.links[0].label, "MR !5");
    assert_eq!(
        w.links[0].detail.as_deref(),
        Some("https://example.com/mr/5")
    );
    assert_eq!(w.links[2].label, "https://example.com/x");
    assert_eq!(w.id.as_deref(), Some("DEMO-7"));
    assert!(w.ticket.is_some());
}

#[test]
fn the_schema_names_every_section_and_field_type() {
    let schema = Ticket::schema();
    let text = schema.to_string();
    for key in CORE_KEYS {
        assert!(schema["properties"].get(key).is_some(), "{key}");
    }
    for t in FieldType::ALL {
        assert!(text.contains(&format!("\"{}\"", t.name())), "{}", t.name());
    }
    assert_eq!(schema["required"], serde_json::json!(["id"]));
    assert_eq!(schema["additionalProperties"], Value::Bool(false));
    assert!(text.contains("blocked_by") && text.contains("depends_on"));
}

#[test]
fn spans_parse_and_print() {
    for (raw, d) in [
        ("500ms", Duration::from_millis(500)),
        ("10s", Duration::from_secs(10)),
        ("5m", Duration::from_secs(300)),
        ("1h", Duration::from_secs(3600)),
    ] {
        let s: Span = raw.parse().expect(raw);
        assert_eq!(s.0, d);
        assert_eq!(s.to_string(), raw);
    }
    for bad in ["", "5", "m", "5 m", "1d", "-1s", "1.5s"] {
        assert!(bad.parse::<Span>().is_err(), "{bad:?}");
    }
}

fn config(yaml: &str) -> Result<Config, crate::ConfigError> {
    Config::parse(yaml, Path::new("/path/to/config.yaml"))
}

#[test]
fn the_tickets_section_parses_with_defaults() {
    let c = config(
        "tickets:\n  sources:\n    - name: notes\n      command: show-ticket\n      args: [--dir, notes]\n  id_patterns: ['(?P<id>[A-Z]+-\\d+)']\n",
    )
    .expect("valid");
    let s = &c.tickets.sources[0];
    assert_eq!(s.cache_ttl.0, Duration::from_secs(300));
    assert_eq!(s.timeout.0, Duration::from_secs(10));
    assert_eq!(
        c.tickets.id_patterns[0].find("feat/ABC-12-x"),
        Some("ABC-12")
    );
    assert!(c.tickets.source("notes").is_some());
}

#[test]
fn bad_tickets_config_is_an_error() {
    let src =
        |extra: &str| format!("tickets:\n  sources:\n    - name: a\n      command: x\n{extra}");
    let msg = |yaml: &str| config(yaml).expect_err("rejected").to_string();
    assert!(msg(&src("      args: ['--id={id}']\n")).contains("whole argument"));
    assert!(msg(&src("      map: {summary: headline}\n")).contains("not a core ticket key"));
    assert!(msg(&src("      timeout: 10\n")).contains("not a duration"));
    assert!(msg(&src("      list: [x, '{id}']\n")).contains("runs for no id"));
    assert!(msg(&src("      list: ['', --open]\n")).contains("program, cannot be empty"));
    config(&src("      list: [/path/to/list-tickets, --open]\n")).expect("a list is fine");
    assert!(msg(&src("    - name: a\n      command: y\n")).contains("two sources are named `a`"));
    assert!(
        msg("tickets:\n  id_patterns: ['[A-Z]+']\n").contains("no named `id` group"),
        "{}",
        msg("tickets:\n  id_patterns: ['[A-Z]+']\n")
    );
    assert!(msg("tickets:\n  id_patterns: ['(?P<id>']\n").contains("id pattern"));
    assert!(
        msg("tickets:\n  sources:\n    - name: a\n      command: ''\n").contains("cannot be empty")
    );
}

#[test]
fn the_id_is_one_whole_argument() {
    let mut s = source();
    s.args = vec!["--dir".into(), "notes".into()];
    assert_eq!(s.argv(&id("A-1")), ["--dir", "notes", "A-1"]);
    s.args = vec!["get".into(), ID_ARG.into(), "--json".into()];
    assert_eq!(s.argv(&id("A-1")), ["get", "A-1", "--json"]);
}

// ── Inference ──

const HOME: &str = "/home/user";

struct Setup {
    path: PathTemplate,
    branch: Option<BranchTemplate>,
    patterns: Vec<IdPattern>,
}

impl Setup {
    fn new(path: &str, branch: Option<&str>, patterns: &[&str]) -> Self {
        Self {
            path: path.parse().expect("path"),
            branch: branch.map(|b| b.parse().expect("branch")),
            patterns: patterns
                .iter()
                .map(|p| IdPattern::new(p).expect("pattern"))
                .collect(),
        }
    }

    fn inference(&self) -> Inference<'_> {
        Inference {
            path: &self.path,
            branch: self.branch.as_ref(),
            patterns: &self.patterns,
            home: Path::new(HOME),
        }
    }

    fn infer(&self, clues: &Clues<'_>) -> Option<(String, IdOrigin)> {
        self.inference()
            .infer(clues)
            .expect("no bad argument")
            .map(|(id, o)| (id.as_str().to_owned(), o))
    }
}

fn setup() -> Setup {
    Setup::new(
        "~/wt/{ticket}/{repo}",
        Some("feat/{ticket}"),
        &[r"(?P<id>[A-Z]+-\d+)"],
    )
}

#[test]
fn inference_tries_argument_link_branch_then_worktree() {
    let s = setup();
    let wt = PathBuf::from("/home/user/wt/WT-4/api");
    let all = Clues {
        argument: Some("ARG-1"),
        link: Some("LINK-2"),
        branch: Some("feat/BR-3"),
        worktree: Some(&wt),
    };
    let got = |c: &Clues<'_>| s.infer(c);
    assert_eq!(got(&all), Some(("ARG-1".into(), IdOrigin::Argument)));
    let c = Clues {
        argument: None,
        ..all
    };
    assert_eq!(got(&c), Some(("LINK-2".into(), IdOrigin::Link)));
    let c = Clues { link: None, ..c };
    assert_eq!(got(&c), Some(("BR-3".into(), IdOrigin::Branch)));
    let c = Clues { branch: None, ..c };
    assert_eq!(got(&c), Some(("WT-4".into(), IdOrigin::Worktree)));
    let c = Clues {
        worktree: None,
        ..c
    };
    assert_eq!(got(&c), None);
}

#[test]
fn a_link_that_is_not_an_id_falls_through() {
    let s = setup();
    let c = Clues {
        link: Some("notes/x.md"),
        branch: Some("feat/BR-3"),
        ..Clues::default()
    };
    assert_eq!(s.infer(&c), Some(("BR-3".into(), IdOrigin::Branch)));
}

#[test]
fn a_bad_argument_is_an_error_never_rewritten() {
    let s = setup();
    let c = Clues {
        argument: Some("../etc"),
        ..Clues::default()
    };
    assert!(s.inference().infer(&c).is_err());
}

#[test]
fn branches_use_the_template_then_the_patterns_in_order() {
    let s = Setup::new(
        "~/wt/{feature}/{repo}",
        Some("work/{ticket}"),
        &[r"^fix/(?P<id>\d+)", r"(?P<id>[A-Z]+-\d+)"],
    );
    let i = s.inference();
    let b = |br: &str| i.from_branch(br).map(|t| t.as_str().to_owned());
    // No pattern takes `lower-case.id` whole, so the template capture is not trusted.
    assert_eq!(b("work/lower-case.id"), None);
    assert_eq!(b("work/123"), None, "`^fix/` does not take `123` alone");
    assert_eq!(b("fix/123-ABC-9"), Some("123".into()), "first pattern wins");
    assert_eq!(b("feature/ABC-9-thing"), Some("ABC-9".into()));
    assert_eq!(b("main"), None, "no match");
    assert_eq!(b("feature/nothing-here"), None);
    // A path template without `{ticket}` never infers.
    let wt = PathBuf::from("/home/user/wt/ABC-1/api");
    let c = Clues {
        worktree: Some(&wt),
        ..Clues::default()
    };
    assert_eq!(s.infer(&c), None);
}

#[test]
fn a_pattern_capture_that_is_not_a_valid_id_is_skipped() {
    let s = Setup::new(
        "~/wt/{feature}/{repo}",
        None,
        &[r"^x/(?P<id>.+)$", r"(?P<id>[A-Z]+-\d+)"],
    );
    let i = s.inference();
    assert_eq!(
        i.from_branch("x/AB--CD-1").map(|t| t.as_str().to_owned()),
        Some("CD-1".to_owned())
    );
}

#[test]
fn a_worktree_made_from_a_ticket_maps_back_to_it() {
    // No id patterns: every template capture counts.
    let s = Setup::new("~/wt/{ticket}/{repo}", Some("feat/{ticket}"), &[]);
    let home = Path::new(HOME);
    for t in ["ABC-123", "x_", "a.-b", &"Z".repeat(64)] {
        let ticket = id(t);
        let vars = crate::worktree::Vars {
            ticket: ticket.as_str(),
            repo: "api",
            ..Default::default()
        };
        let path = s.path.render(&vars, home).expect("render");
        let branch = s.branch.as_ref().expect("branch").render(&vars).expect("b");
        let by_path = Clues {
            worktree: Some(&path),
            ..Clues::default()
        };
        assert_eq!(s.infer(&by_path), Some((t.to_owned(), IdOrigin::Worktree)));
        let by_branch = Clues {
            branch: Some(&branch),
            ..Clues::default()
        };
        assert_eq!(s.infer(&by_branch), Some((t.to_owned(), IdOrigin::Branch)));
    }
}

#[test]
fn a_branch_tde_did_not_name_falls_through_to_the_patterns() {
    let s = setup();
    let i = s.inference();
    let b = |br: &str| i.from_branch(br).map(|t| t.as_str().to_owned());
    // `feat/{ticket}` captures `ABC-1-slug`, which no pattern takes whole.
    assert_eq!(b("feat/ABC-1-slug"), Some("ABC-1".into()));
    assert_eq!(b("feat/DEMO-7-paint"), Some("DEMO-7".into()));
    assert_eq!(
        b("feat/ABC-1"),
        Some("ABC-1".into()),
        "a whole id from the template"
    );
    // Without patterns the template capture stands.
    let bare = Setup::new("~/wt/{ticket}/{repo}", Some("feat/{ticket}"), &[]);
    assert_eq!(
        bare.inference()
            .from_branch("feat/ABC-1-slug")
            .map(|t| t.as_str().to_owned()),
        Some("ABC-1-slug".into())
    );
}

#[test]
fn a_whole_id_match_needs_the_id_group_to_be_everything() {
    let p = IdPattern::new(r"(?P<id>[A-Z]+-\d+)").expect("pattern");
    assert!(p.is_whole_id("ABC-1"));
    assert!(!p.is_whole_id("ABC-1-slug"));
    assert!(!p.is_whole_id("x/ABC-1"));
    let prefixed = IdPattern::new(r"T(?P<id>\d+)").expect("pattern");
    assert!(
        !prefixed.is_whole_id("T12"),
        "the match is whole, the id is not"
    );
}

// ── Layout groups (story tde-ticket-layout) ───────────────────────────────────

/// A ticket with two cards, a custom tab, a field in an unknown group and sections
/// placed in groups. Invented.
const GROUPED: &str = r#"{
  "id": "DEMO-7",
  "acceptance": ["primer on"],
  "comments": [{"author": "lee", "time": "2026-01-02", "body": "Green?"}],
  "groups": [
    {"name": "schedule", "kind": "card", "label": "Schedule", "position": 2},
    {"name": "sizing", "label": "Sizing", "position": 1},
    {"name": "review", "kind": "tab", "label": "Review", "position": 1, "sections": ["comments"]},
    {"name": "gates", "kind": "card", "tab": "review", "position": 1, "sections": ["acceptance"]},
    {"name": "empty", "kind": "card", "position": 3}
  ],
  "fields": [
    {"name": "due", "type": "date", "position": 1, "label": "Due", "value": "2026-02-01", "group": "schedule"},
    {"name": "points", "type": "int", "position": 2, "label": "Points", "value": 3, "group": "sizing"},
    {"name": "owner", "type": "string", "position": 3, "label": "Owner", "value": "sam"},
    {"name": "risk", "type": "string", "position": 4, "label": "Risk", "value": "low", "group": "nope"},
    {"name": "reviewer", "type": "string", "position": 5, "label": "Reviewer", "value": "lee", "group": "review"}
  ]
}"#;

fn names(fields: &[&Field]) -> Vec<String> {
    fields.iter().map(|f| f.name.clone()).collect()
}

#[test]
fn cards_come_in_position_order_with_their_fields() {
    let t = read(GROUPED).expect("valid");
    let l = t.layout();
    let cards: Vec<&str> = l.main.cards.iter().map(|c| c.group.name.as_str()).collect();
    assert_eq!(
        cards,
        ["sizing", "schedule"],
        "by position; `empty` is not drawn"
    );
    assert_eq!(names(&l.main.cards[0].fields), ["points"]);
    assert_eq!(names(&l.main.cards[1].fields), ["due"]);
    assert_eq!(l.main.cards[0].group.title(), "Sizing");
    assert_eq!(
        l.main.cards[0].group.kind,
        GroupKind::Card,
        "the default kind"
    );
}

#[test]
fn a_tab_group_is_a_tab_with_its_fields_cards_and_sections() {
    let t = read(GROUPED).expect("valid");
    let l = t.layout();
    assert_eq!(l.tabs.len(), 1);
    let (g, page) = &l.tabs[0];
    assert_eq!((g.name.as_str(), g.title()), ("review", "Review"));
    assert_eq!(names(&page.fields), ["reviewer"]);
    assert_eq!(page.sections, [Section::Comments]);
    assert_eq!(page.cards.len(), 1);
    assert_eq!(page.cards[0].group.name, "gates");
    assert_eq!(page.cards[0].sections, [Section::Acceptance]);
    assert!(l.placed.contains(&Section::Comments) && l.placed.contains(&Section::Acceptance));
    assert!(
        l.tab("review").is_some() && l.tab("REVIEW").is_none(),
        "exact name only"
    );
}

#[test]
fn an_unknown_group_is_a_warning_and_the_field_stays_in_the_default_list() {
    let t = read(GROUPED).expect("valid");
    let l = t.layout();
    assert_eq!(names(&l.main.fields), ["owner", "risk"]);
    assert_eq!(l.warnings.len(), 1, "{:?}", l.warnings);
    assert!(l.warnings[0].contains("`risk`") && l.warnings[0].contains("`nope`"));
}

#[test]
fn a_group_nothing_is_in_is_not_drawn_and_an_empty_tab_is_not_shown() {
    let t = read(
        r#"{"id": "DEMO-7",
            "groups": [{"name": "t", "kind": "tab"}, {"name": "c", "sections": ["links"]}],
            "fields": []}"#,
    )
    .expect("valid");
    let l = t.layout();
    assert!(l.tabs.is_empty() && l.main.is_empty());
}

#[test]
fn a_hidden_group_hides_what_is_in_it() {
    let mut s = source();
    s.layout.groups.push(GroupChange::named("review").hidden());
    s.layout.groups.push(GroupChange::named("sizing").hidden());
    let t = Ticket::from_source(GROUPED, &id("DEMO-7"), &s).expect("valid");
    let l = t.layout();
    assert!(
        l.tabs.is_empty(),
        "the review tab, its cards, its fields and sections"
    );
    let cards: Vec<&str> = l.main.cards.iter().map(|c| c.group.name.as_str()).collect();
    assert_eq!(cards, ["schedule"]);
    assert!(!names(&l.main.fields).contains(&"points".to_owned()));
    assert!(
        l.warnings.len() == 1,
        "hiding is not an unknown group: {:?}",
        l.warnings
    );
}

#[test]
fn config_adds_renames_reorders_and_moves_fields() {
    let mut s = source();
    s.layout.groups = vec![
        GroupChange {
            label: Some("When".to_owned()),
            position: Some(0),
            ..GroupChange::named("schedule")
        },
        GroupChange {
            kind: Some(GroupKind::Tab),
            ..GroupChange::named("extra")
        },
    ];
    s.layout
        .fields
        .insert("owner".to_owned(), Some("extra".to_owned()));
    s.layout.fields.insert("points".to_owned(), None);
    s.layout
        .fields
        .insert("risk".to_owned(), Some("schedule".to_owned()));
    let t = Ticket::from_source(GROUPED, &id("DEMO-7"), &s).expect("valid");
    let l = t.layout();
    let cards: Vec<(&str, &str)> = l
        .main
        .cards
        .iter()
        .map(|c| (c.group.name.as_str(), c.group.title()))
        .collect();
    assert_eq!(
        cards,
        [("schedule", "When")],
        "renamed, first; sizing has no field left"
    );
    assert_eq!(
        names(&l.main.cards[0].fields),
        ["due", "risk"],
        "risk moved in"
    );
    assert_eq!(
        names(&l.main.fields),
        ["points"],
        "points moved out of its group"
    );
    let tabs: Vec<&str> = l.tabs.iter().map(|(g, _)| g.name.as_str()).collect();
    assert_eq!(tabs, ["extra", "review"], "both position 0 and 1");
    assert_eq!(names(&l.tabs[0].1.fields), ["owner"]);
    assert!(l.warnings.is_empty(), "{:?}", l.warnings);
}

#[test]
fn config_wins_over_the_source_but_only_for_the_keys_it_sets() {
    let mut s = source();
    s.layout.groups = vec![GroupChange {
        sections: Some(vec![Section::Activity]),
        ..GroupChange::named("gates")
    }];
    let t = Ticket::from_source(GROUPED, &id("DEMO-7"), &s).expect("valid");
    let g = t.groups.iter().find(|g| g.name == "gates").expect("kept");
    assert_eq!(g.sections, [Section::Activity], "replaced");
    assert_eq!((g.position, g.tab.as_deref()), (1, Some("review")), "kept");
}

#[test]
fn malformed_groups_are_refused() {
    let unknown = r#"{"id":"DEMO-7","groups":[{"name":"a","colour":"red"}]}"#;
    assert!(err(unknown).contains("colour"), "{}", err(unknown));
    let section = r#"{"id":"DEMO-7","groups":[{"name":"a","sections":["fields"]}]}"#;
    assert!(err(section).contains("fields"), "{}", err(section));
}

#[test]
fn a_bad_source_group_is_dropped_with_a_warning_not_the_ticket() {
    let t = read(
        r#"{"id":"DEMO-7","groups":[
            {"name":"a","position":1},{"name":"a","kind":"tab"},{"name":"A"},
            {"name":"Checks","kind":"tab"},{"name":"links","kind":"tab"},
            {"name":"t","kind":"tab","label":"Ticket"},{"name":" "},{"name":"ok","kind":"tab"}],
            "fields":[{"name":"x","type":"int","position":1,"label":"X","value":1,"group":"ok"}]}"#,
    )
    .expect("the ticket is kept");
    let names: Vec<&str> = t.groups.iter().map(|g| g.name.as_str()).collect();
    assert_eq!(names, ["a", "ok"], "first duplicate wins");
    assert_eq!(t.groups[0].kind, GroupKind::Card);
    let l = t.layout();
    assert_eq!(l.warnings.len(), 6, "{:?}", l.warnings);
    assert!(
        l.warnings
            .iter()
            .any(|w| w.contains("two groups are named `A`"))
    );
    assert!(
        l.warnings
            .iter()
            .any(|w| w.contains("`links`") && w.contains("built-in"))
    );
    assert_eq!(l.tabs.len(), 1, "the good tab still works");
}

#[test]
fn config_hide_cannot_be_blocked_by_a_bad_source_group_and_the_merged_check_is_strict() {
    let mut s = source();
    s.layout.groups.push(GroupChange::named("links").hidden());
    let json = r#"{"id":"DEMO-7","groups":[{"name":"links","kind":"tab"}]}"#;
    let t = Ticket::from_source(json, &id("DEMO-7"), &s).expect("valid");
    assert!(
        t.groups.iter().all(|g| g.hide),
        "only the hidden one is left"
    );
    // A config that makes a duplicate or a reserved tab of a visible group is refused.
    let mut s = source();
    s.layout.groups.push(GroupChange {
        kind: Some(GroupKind::Tab),
        ..GroupChange::named("a")
    });
    s.layout.groups.push(GroupChange {
        label: Some("Plan".into()),
        ..GroupChange::named("b")
    });
    let json = r#"{"id":"DEMO-7","groups":[{"name":"b","kind":"tab"}]}"#;
    let e = Ticket::from_source(json, &id("DEMO-7"), &s).expect_err("refused");
    assert!(e.to_string().contains("built-in tab"), "{e}");
    // ... unless it is hidden.
    s.layout.groups[1].hide = Some(true);
    Ticket::from_source(json, &id("DEMO-7"), &s).expect("hidden is not checked");
    // A config can show what the source hid.
    let mut s = source();
    s.layout.groups.push(GroupChange {
        hide: Some(false),
        ..GroupChange::named("a")
    });
    let t = Ticket::from_source(
        r#"{"id":"DEMO-7","groups":[{"name":"a","hide":true}]}"#,
        &id("DEMO-7"),
        &s,
    )
    .expect("valid");
    assert!(!t.groups[0].hide);
}

#[test]
fn names_that_differ_only_in_case_and_reserved_labels_are_refused_in_config() {
    let bad = |yaml: &str| config(yaml).expect_err("rejected").to_string();
    let m = bad(
        "tickets:\n  sources:\n    - name: a\n      command: x\n      layout:\n        groups: [{name: Dup}, {name: dup}]\n",
    );
    assert!(m.contains("two groups are named"), "{m}");
    let m = bad(
        "tickets:\n  sources:\n    - name: a\n      command: x\n      layout:\n        groups: [{name: t, kind: tab, label: Ticket}]\n",
    );
    assert!(m.contains("built-in tab"), "{m}");
}

#[test]
fn tabs_resolve_by_exact_name_whatever_the_labels() {
    let t = read(
        r#"{"id":"DEMO-7","groups":[{"name":"a","kind":"tab","label":"b","position":0},
                                     {"name":"b","kind":"tab","position":1}],
            "fields":[{"name":"x","type":"int","position":1,"label":"X","value":1,"group":"a"},
                      {"name":"y","type":"int","position":2,"label":"Y","value":2,"group":"b"}]}"#,
    )
    .expect("valid");
    let l = t.layout();
    assert_eq!(names(&l.tab("a").expect("a").fields), ["x"]);
    assert_eq!(names(&l.tab("b").expect("b").fields), ["y"]);
    assert!(l.tab("A").is_none(), "exact");
}

#[test]
fn control_characters_in_a_source_name_do_not_reach_a_warning() {
    let t = read(
        r#"{"id":"DEMO-7","fields":[{"name":"x","type":"int","position":1,"label":"X","value":1,
            "group":"\u001b[31mred\u0007"}]}"#,
    )
    .expect("valid");
    let w = t.layout().warnings.join("\n");
    assert!(
        w.contains("[31mred") && !w.contains('\u{1b}') && !w.contains('\u{7}'),
        "{w:?}"
    );
}

#[test]
fn a_section_in_two_groups_goes_to_the_first() {
    let t = read(
        r#"{"id":"DEMO-7","links":[{"url":"https://example.com/x"}],
            "groups":[{"name":"a","position":2,"sections":["links"]},
                      {"name":"b","position":1,"sections":["links"]}]}"#,
    )
    .expect("valid");
    let l = t.layout();
    assert_eq!(l.main.cards.len(), 1);
    assert_eq!(l.main.cards[0].group.name, "b");
    assert_eq!(l.warnings.len(), 1);
}

#[test]
fn a_card_in_a_group_that_is_not_a_tab_falls_back_to_the_ticket_tab() {
    let t = read(
        r#"{"id":"DEMO-7","groups":[{"name":"a"},{"name":"b","tab":"a"},{"name":"c","tab":"zzz"}],
            "fields":[{"name":"x","type":"int","position":1,"label":"X","value":1,"group":"b"},
                      {"name":"y","type":"int","position":2,"label":"Y","value":2,"group":"c"}]}"#,
    )
    .expect("valid");
    let l = t.layout();
    assert_eq!(l.main.cards.len(), 2);
    assert_eq!(l.warnings.len(), 2, "{:?}", l.warnings);
}

#[test]
fn layout_config_is_checked() {
    let bad = |yaml: &str| config(yaml).expect_err("rejected").to_string();
    let m = bad(
        "tickets:\n  sources:\n    - name: a\n      command: x\n      layout:\n        groups:\n          - {name: t, kind: tab}\n          - {name: t}\n",
    );
    assert!(
        m.contains("layout") && m.contains("two groups are named `t`"),
        "{m}"
    );
    let m = bad(
        "tickets:\n  sources:\n    - name: a\n      command: x\n      layout:\n        groups: [{name: Plan, kind: tab}]\n",
    );
    assert!(m.contains("built-in tab"), "{m}");
    let ok = config(
        "tickets:\n  sources:\n    - name: a\n      command: x\n      layout:\n        groups: [{name: g, label: G, position: 2, hide: true}]\n        fields: {points: g, due: null}\n",
    )
    .expect("valid");
    let l = &ok.tickets.sources[0].layout;
    assert_eq!(l.groups[0].label.as_deref(), Some("G"));
    assert_eq!(l.fields["points"].as_deref(), Some("g"));
    assert_eq!(l.fields["due"], None);
}

#[test]
fn groups_survive_a_round_trip() {
    let t = read(GROUPED).expect("valid");
    let back: Ticket =
        serde_json::from_str(&serde_json::to_string(&t).expect("json")).expect("back");
    assert_eq!(back, t);
}

#[test]
fn config_matches_a_source_group_ignoring_case() {
    let mut s = source();
    s.layout.groups.push(GroupChange {
        label: Some("X".into()),
        ..GroupChange::named("Review")
    });
    let t = Ticket::from_source(GROUPED, &id("DEMO-7"), &s).expect("not a second group");
    let review: Vec<_> = t
        .groups
        .iter()
        .filter(|g| g.name.eq_ignore_ascii_case("review"))
        .collect();
    assert_eq!(review.len(), 1);
    assert_eq!(
        (review[0].name.as_str(), review[0].title()),
        ("review", "X")
    );
}

#[test]
fn hiding_a_bad_source_group_by_name_silences_its_warning() {
    let json =
        r#"{"id":"DEMO-7","groups":[{"name":"links","kind":"tab"},{"name":"Plan","kind":"tab"}]}"#;
    let mut s = source();
    s.layout.groups.push(GroupChange::named("LINKS").hidden());
    let t = Ticket::from_source(json, &id("DEMO-7"), &s).expect("valid");
    let w = t.layout().warnings;
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(w[0].contains("`Plan`"), "{w:?}");
}

#[test]
fn config_validation_skips_hidden_entries() {
    let ok = config(
        "tickets:\n  sources:\n    - name: a\n      command: x\n      layout:\n        groups: [{name: Plan, kind: tab, hide: true}, {name: plan, hide: true}, {name: ok}]\n",
    );
    assert!(ok.is_ok(), "{:?}", ok.err());
    let bad = config(
        "tickets:\n  sources:\n    - name: a\n      command: x\n      layout:\n        groups: [{name: Plan, kind: tab}]\n",
    );
    assert!(bad.is_err());
}

#[test]
fn an_mr_or_pr_link_is_named_by_its_kind_and_number() {
    let t = read(
        r#"{"links": [
            {"url": "https://gitlab.example.com/g/api/-/merge_requests/36", "kind": "mr"},
            {"url": "https://github.com/o/api/pull/12/files", "kind": "pr", "label": "routes"},
            {"url": "https://gitlab.example.com/g/api/-/merge_requests/7", "kind": "mr", "label": "MR !7 keep"},
            {"url": "https://example.com/review/9", "kind": "mr"},
            {"url": "https://gitlab.example.com/g/api/-/merge_requests/40", "kind": "url"}
        ]}"#,
    )
    .expect("valid");
    let w = t.to_work_item();
    let labels: Vec<_> = w.links.iter().map(|r| r.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "MR !36",
            "PR #12 routes",
            "MR !7 keep",
            "https://example.com/review/9",
            "https://gitlab.example.com/g/api/-/merge_requests/40",
        ]
    );
    assert_eq!(
        w.links[0].detail.as_deref(),
        Some("https://gitlab.example.com/g/api/-/merge_requests/36")
    );
}

#[test]
fn an_mr_label_that_already_names_the_change_is_not_named_twice() {
    let mr = "https://gitlab.example.com/g/api/-/merge_requests/36";
    let label_of = |label: &str| {
        let json = format!(r#"{{"links": [{{"url": "{mr}", "kind": "mr", "label": {label}}}]}}"#);
        read(&json).expect("valid").to_work_item().links[0]
            .label
            .clone()
    };
    assert_eq!(label_of(r#""""#), "MR !36");
    assert_eq!(label_of(r#""   ""#), "MR !36");
    assert_eq!(label_of(r#""mr !36""#), "MR !36");
    assert_eq!(label_of(r#""!36""#), "MR !36");
    assert_eq!(label_of(r#""MR !36 routes""#), "MR !36 routes");
    assert_eq!(label_of(r#""fix !36 now""#), "MR !36 fix now");
    assert_eq!(label_of(r#""routes""#), "MR !36 routes");
    // Another change's id leads: kept as the source wrote it.
    assert_eq!(label_of(r#""MR !7 keep""#), "MR !7 keep");
}

#[test]
fn change_labels_come_from_the_url_path_only() {
    assert_eq!(
        change_label("https://gitlab.example.com/a/b/-/merge_requests/36?tab=diffs#x"),
        Some("MR !36".to_owned())
    );
    assert_eq!(
        change_label("https://github.com/o/r/pulls/3/"),
        Some("PR #3".to_owned())
    );
    assert_eq!(change_label("https://github.com/o/r/pull/abc"), None);
    assert_eq!(change_label("https://example.com/"), None);
}

#[test]
fn a_bad_activity_entry_is_skipped_with_a_warning() {
    let t = read(
        r#"{"activity": [
          {"time": "2026-01-01", "actor": "sam", "text": "opened"},
          {"time": "2026-13-45", "actor": "note", "text": "x"},
          {"time": "2026-01-02T09:30Z", "actor": "note", "text": "primed"},
          {"time": "2026-01-03:", "actor": "note", "text": "stray colon"}
        ]}"#,
    )
    .expect("the ticket still loads");
    let times: Vec<&str> = t.activity.iter().map(|a| a.time.as_str()).collect();
    assert_eq!(times, ["2026-01-01", "2026-01-02T09:30Z"]);
    assert_eq!(t.warnings.len(), 2, "{:?}", t.warnings);
    assert!(t.warnings[0].contains("`2026-13-45`"), "{:?}", t.warnings);
    assert!(t.warnings[1].contains("`2026-01-03:`"), "{:?}", t.warnings);
    // The sidebar and `tde ticket show` read them from the layout.
    assert_eq!(t.layout().warnings, t.warnings);
}

#[test]
fn a_ticket_with_only_bad_activity_still_loads() {
    let t = read(r#"{"title": "t", "activity": [{"time": "soon", "actor": "a", "text": "b"}]}"#)
        .expect("loads");
    assert!(t.activity.is_empty());
    assert_eq!(t.warnings.len(), 1);
}

#[test]
fn only_activity_is_lenient() {
    // A comment's time, a date field and a non-list activity are still refused.
    let e = err(r#"{"comments": [{"author": "a", "time": "2026-13-45", "body": "b"}]}"#);
    assert!(e.contains("not an ISO 8601"), "{e}");
    let e = err(r#"{"activity": "2026-01-01 opened"}"#);
    assert!(e.contains("not a valid ticket"), "{e}");
    assert!(read(r#"{"activity": []}"#).expect("ok").warnings.is_empty());
}

/// What a source's output makes tde print, a skipped entry's warning and the
/// "not a valid ticket" error, is cleared of control characters first: a source
/// controls that text, and an escape sequence in it would drive the terminal.
#[test]
fn text_a_source_controls_is_printed_without_control_characters() {
    // An unknown field name carrying an escape sequence: serde quotes it in the error.
    let t = read(
        "{\"title\": \"t\", \"activity\": [{\"time\": \"2026-01-01\", \"actor\": \"a\", \
                  \"text\": \"b\", \"bad\\u001b[31mkey\": 1}]}",
    )
    .expect("the ticket loads");
    assert!(t.activity.is_empty());
    let w = t.warnings.join("\n");
    assert!(w.contains("badkey") || w.contains("bad[31mkey"), "{w:?}");
    assert!(!w.chars().any(char::is_control), "{w:?}");
    // The error for output that is not a ticket.
    let e = err("{\"title\": 1, \"bad\\u001b[31mkey\": 1}");
    assert!(!e.chars().any(char::is_control), "{e:?}");
}

fn tickets_with_settings(settings: serde_json::Value) -> TicketsConfig {
    serde_json::from_value(serde_json::json!({
        "sources": [{"name": "s", "command": "show-ticket", "settings": settings}]
    }))
    .expect("the config parses")
}

#[test]
fn settings_become_environment_variables_and_one_json_map() {
    let t = tickets_with_settings(serde_json::json!(
        {"team": "core", "project": 12345, "dry_run": false}
    ));
    t.validate().expect("valid");
    let env = t.sources[0].env();
    let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    assert_eq!(get("TDE_SETTING_TEAM"), Some("core"));
    assert_eq!(get("TDE_SETTING_PROJECT"), Some("12345"));
    assert_eq!(get("TDE_SETTING_DRY_RUN"), Some("false"));
    assert_eq!(
        get("TDE_SETTINGS"),
        Some(r#"{"dry_run":false,"project":12345,"team":"core"}"#)
    );
    // None set: the run's environment is untouched.
    assert!(SourceConfig::new("s", "show-ticket").env().is_empty());
}

#[test]
fn a_setting_that_is_a_list_or_a_map_is_a_config_error() {
    for bad in [
        serde_json::json!({"team": ["a"]}),
        serde_json::json!({"team": {"a": 1}}),
    ] {
        let r: Result<TicketsConfig, _> = serde_json::from_value(serde_json::json!({
            "sources": [{"name": "s", "command": "c", "settings": bad}]
        }));
        assert!(r.is_err(), "a non-scalar setting is refused");
    }
}

#[test]
fn a_setting_key_must_be_lowercase_and_not_name_a_secret() {
    let err = |settings| {
        tickets_with_settings(settings)
            .validate()
            .expect_err("refused")
            .to_string()
    };
    let e = err(serde_json::json!({"Team": "core"}));
    assert!(e.contains("`Team` is not a valid key"));
    let e = err(serde_json::json!({"1team": "core"}));
    assert!(e.contains("`1team` is not a valid key"));
    for k in ["token", "api_token", "client_secret", "password", "api_key"] {
        let e = err(serde_json::json!({ k: "x" }));
        assert!(e.contains("looks like a secret"), "{k} was not refused");
    }
    // A word that only contains one is fine.
    tickets_with_settings(serde_json::json!({"keyboard": "us", "monkey": "x"}))
        .validate()
        .expect("only whole words count");
}

#[test]
fn a_write_command_is_checked_like_a_list_command() {
    let with = |write: serde_json::Value| -> Result<(), TicketsConfigError> {
        let t: TicketsConfig = serde_json::from_value(serde_json::json!({
            "sources": [{"name": "s", "command": "show-ticket", "write": write}]
        }))
        .expect("the config parses");
        t.validate()
    };
    with(serde_json::json!(["write-ticket", "--json"])).expect("valid");
    assert!(matches!(
        with(serde_json::json!([" "])),
        Err(TicketsConfigError::EmptyWrite(_))
    ));
    assert!(matches!(
        with(serde_json::json!(["write-ticket", "{id}"])),
        Err(TicketsConfigError::WriteId(..))
    ));
}

#[test]
fn a_write_request_is_one_json_object_with_its_op() {
    let state = WriteRequest::State {
        id: "ABC-1".to_owned(),
        state: "Done".to_owned(),
    };
    assert_eq!(
        serde_json::to_string(&state).expect("json"),
        r#"{"op":"state","id":"ABC-1","state":"Done"}"#
    );
    let back: WriteRequest =
        serde_json::from_str(r#"{"op":"comment","id":"ABC-1","body":"hi"}"#).expect("parses");
    assert_eq!(back.id(), "ABC-1");
}
