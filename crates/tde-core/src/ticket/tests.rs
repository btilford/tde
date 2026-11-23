use std::path::{Path, PathBuf};

use super::*;
use crate::Config;

fn id(s: &str) -> TicketId {
    TicketId::new(s).expect("valid id")
}

fn source() -> SourceConfig {
    SourceConfig {
        name: "notes".to_owned(),
        command: "show-ticket".to_owned(),
        args: Vec::new(),
        cache_ttl: default_ttl(),
        timeout: default_timeout(),
        map: BTreeMap::new(),
        hide: Vec::new(),
    }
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
