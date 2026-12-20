//! Literal-JSON tests pin every message: the wire form is the contract, so each test
//! writes the JSON out by hand, parses it, and checks that serializing gives it back.

use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use schemars::JsonSchema;

use super::*;

/// `text` parses as `T`, `T` serializes back to the same JSON, and the committed
/// schema of `T` accepts it.
fn pin<T>(text: &str, want: &T)
where
    T: Serialize + DeserializeOwned + JsonSchema + PartialEq + std::fmt::Debug,
{
    let got: T = serde_json::from_str(text).unwrap_or_else(|e| panic!("{text}: {e}"));
    assert_eq!(&got, want, "parsed {text}");
    let again = serde_json::to_value(want).expect("ser");
    let literal: Value = serde_json::from_str(text).expect("json");
    assert_eq!(again, literal, "serialized form of {text}");
    let stems: &[&str] = match &*T::schema_name() {
        "Request" => &["request"],
        "Response" => &["response", "envelope"],
        "changed" => &["changed"],
        other => panic!("no committed schema for {other}"),
    };
    for stem in stems {
        if let Err(e) = committed(stem).validate(&literal) {
            panic!("schema/ipc/{stem}.schema.json refuses {text}: {e}");
        }
    }
}

/// A validator for the committed `schema/ipc/<stem>.schema.json`.
fn committed(stem: &str) -> jsonschema::Validator {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../../schema/ipc/{stem}.schema.json"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{stem}: {e}"));
    let schema: Value = serde_json::from_str(&text).expect("schema json");
    jsonschema::validator_for(&schema).unwrap_or_else(|e| panic!("{stem}: {e}"))
}

/// A response of version 1: the pins below are of the version 1 wire, which a
/// version 2 build still reads and writes.
trait V1 {
    fn v1(self) -> Self;
}

impl V1 for Response {
    fn v1(mut self) -> Self {
        self.v = 1;
        self
    }
}

/// A request of version 1, as [`V1`].
fn req(id: u64, op: Op) -> Request {
    Request {
        v: 1,
        ..Request::new(id, op)
    }
}

#[test]
fn version_and_limits() {
    assert_eq!(IPC_VERSION, 6);
    assert_eq!(SUPPORTED, VersionRange::new(1, 6));
    assert_eq!(MAX_LINE_BYTES, 262_144);
    assert_eq!(MAX_SAFE_INTEGER, 9_007_199_254_740_991);
    assert!(check_version(1).is_ok());
    assert!(check_version(2).is_ok());
    assert!(check_version(3).is_ok());
    assert!(check_version(4).is_ok());
    assert!(check_version(5).is_ok());
    assert!(check_version(6).is_ok());
    let err = check_version(7).expect_err("mismatch");
    assert_eq!(
        err.to_string(),
        "unsupported IPC version 7: this build speaks 1..=6"
    );
}

#[test]
fn version_ranges_negotiate_to_the_newest_in_common() {
    let r = VersionRange::new;
    assert_eq!(r(1, 3).common(r(2, 5)), Some(3));
    assert_eq!(r(2, 5).common(r(1, 3)), Some(3));
    assert_eq!(r(1, 1).common(r(1, 4)), Some(1));
    assert_eq!(r(4, 4).common(r(1, 4)), Some(4));
    assert_eq!(r(1, 2).common(r(3, 4)), None);
    assert_eq!(
        r(3, 1).common(r(1, 4)),
        None,
        "an empty range overlaps nothing"
    );

    assert_eq!(
        negotiate(r(1, 1)),
        Ok(1),
        "an older client is met at its version"
    );
    assert_eq!(negotiate(r(1, 9)), Ok(6), "a newer client steps down");
    assert_eq!(negotiate(r(0, 1)), Ok(1));
    assert_eq!(negotiate(r(1, 2)), Ok(2), "a version 2 client is met at 2");
    assert_eq!(negotiate(r(1, 3)), Ok(3), "a version 3 client is met at 3");
    assert_eq!(negotiate(r(1, 4)), Ok(4), "a version 4 client is met at 4");
    assert_eq!(negotiate(r(1, 5)), Ok(5), "a version 5 client is met at 5");
    let err = negotiate(r(7, 8)).expect_err("too new");
    assert_eq!(err.theirs, r(7, 8));
    assert_eq!(
        err.to_string(),
        "unsupported IPC version 7..=8: this build speaks 1..=6"
    );
    let f = Failure::from(err);
    assert_eq!(f.code, ErrorCode::VersionMismatch);
}

#[test]
fn hello() {
    pin(
        r#"{"v":1,"id":1,"op":"hello","client":"ci-watch","ipc":{"min":1,"max":6}}"#,
        &req(1, Op::hello("ci-watch")),
    );
    pin(
        r#"{"v":1,"id":1,"ok":true,"result":{"type":"hello","server":"tde 0.1.0","ipc":1}}"#,
        &Response::hello(Some(1), "tde 0.1.0", 1),
    );
    pin(
        r#"{"v":1,"id":1,"ok":false,"code":"version_mismatch","error":"unsupported IPC version 2..=3: this build speaks 1"}"#,
        &Response::error(
            Some(1),
            ErrorCode::VersionMismatch,
            "unsupported IPC version 2..=3: this build speaks 1",
        )
        .v1(),
    );
}

#[test]
fn a_request_may_omit_its_id() {
    let r: Request =
        serde_json::from_str(r#"{"op":"hello","v":1,"client":"x","ipc":{"min":1,"max":1}}"#)
            .expect("de");
    assert_eq!(r.id, None);
    assert_eq!(
        serde_json::to_string(&r).expect("ser"),
        r#"{"v":1,"op":"hello","client":"x","ipc":{"min":1,"max":1}}"#
    );
}

#[test]
fn get_every_what() {
    pin(
        r#"{"v":1,"id":2,"op":"get","what":"snapshot"}"#,
        &req(
            2,
            Op::Get {
                what: Get::Snapshot,
            },
        ),
    );
    pin(
        r#"{"v":1,"id":3,"op":"get","what":"work_item","ticket":"ABC-1"}"#,
        &req(
            3,
            Op::Get {
                what: Get::WorkItem {
                    ticket: "ABC-1".into(),
                    cwd: None,
                },
            },
        ),
    );
    // Version 2: the surface's directory, for the ticket sources.
    pin(
        r#"{"v":2,"id":3,"op":"get","what":"work_item","ticket":"ABC-1","cwd":"/path/to/project"}"#,
        &Request {
            v: 2,
            ..req(
                3,
                Op::Get {
                    what: Get::WorkItem {
                        ticket: "ABC-1".into(),
                        cwd: Some("/path/to/project".into()),
                    },
                },
            )
        },
    );
    // A version 1 request has no `cwd`: unknown there, so refused, never dropped.
    let err = serde_json::from_str::<Request>(
        r#"{"v":1,"id":3,"op":"get","what":"work_item","ticket":"ABC-1","cwd":"/path/to/project"}"#,
    )
    .expect_err("cwd in version 1");
    assert!(
        err.to_string().contains("unknown field `cwd` in version 1"),
        "{err}"
    );
    pin(
        r#"{"v":1,"id":4,"op":"get","what":"needs_you"}"#,
        &req(
            4,
            Op::Get {
                what: Get::NeedsYou,
            },
        ),
    );
    pin(
        r#"{"v":1,"id":5,"op":"get","what":"context","pane":"tmux:%3"}"#,
        &req(
            5,
            Op::Get {
                what: Get::Context {
                    pane: "tmux:%3".into(),
                },
            },
        ),
    );
}

#[test]
fn get_panes() {
    pin(
        r#"{"v":1,"id":6,"op":"get","what":"panes"}"#,
        &req(
            6,
            Op::Get {
                what: Get::Panes {
                    mux: None,
                    server: None,
                    default_server: false,
                },
            },
        ),
    );
    pin(
        r#"{"v":1,"id":6,"op":"get","what":"panes","mux":"rex"}"#,
        &req(
            6,
            Op::Get {
                what: Get::Panes {
                    mux: Some(Mux::Rex),
                    server: None,
                    default_server: false,
                },
            },
        ),
    );
    // Version 3: the server the surface is on.
    pin(
        r#"{"v":3,"id":6,"op":"get","what":"panes","mux":"tmux","server":"/path/to/tmux-1000/x"}"#,
        &Request {
            v: 3,
            ..req(
                6,
                Op::Get {
                    what: Get::Panes {
                        mux: Some(Mux::Tmux),
                        server: Some("/path/to/tmux-1000/x".into()),
                        default_server: false,
                    },
                },
            )
        },
    );
    // Before version 3 there is no `server`: refused, never dropped.
    for v in [1, 2] {
        let err = serde_json::from_str::<Request>(&format!(
            r#"{{"v":{v},"id":6,"op":"get","what":"panes","mux":"rex","server":"my-host"}}"#
        ))
        .expect_err("server before version 3");
        assert!(
            err.to_string()
                .contains(&format!("unknown field `server` in version {v}")),
            "{err}"
        );
    }
    // The schema has it, typed.
    let schema = committed("request");
    assert!(
        schema.is_valid(&json!({"v":3,"op":"get","what":"panes","mux":"rex","server":"my-host"}))
    );
    assert!(!schema.is_valid(&json!({"v":3,"op":"get","what":"panes","mux":"rex","server":7})));
}

#[test]
fn get_panes_of_the_default_server() {
    // Version 5: the surface's environment names no server; it wants the default.
    pin(
        r#"{"v":5,"id":8,"op":"get","what":"panes","mux":"rex","default_server":true}"#,
        &Request {
            v: 5,
            ..req(
                8,
                Op::Get {
                    what: Get::Panes {
                        mux: Some(Mux::Rex),
                        server: None,
                        default_server: true,
                    },
                },
            )
        },
    );
    // Before version 5 there is no `default_server`: refused, never dropped.
    for v in [1, 2, 3, 4] {
        let err = serde_json::from_str::<Request>(&format!(
            r#"{{"v":{v},"id":8,"op":"get","what":"panes","mux":"rex","default_server":true}}"#
        ))
        .expect_err("default_server before version 5");
        assert!(
            err.to_string()
                .contains(&format!("unknown field `default_server` in version {v}")),
            "{err}"
        );
    }
    let schema = committed("request");
    assert!(
        schema
            .is_valid(&json!({"v":5,"op":"get","what":"panes","mux":"rex","default_server":true}))
    );
    assert!(
        !schema
            .is_valid(&json!({"v":5,"op":"get","what":"panes","mux":"rex","default_server":"yes"}))
    );
    // The reply to `get pollers` says what the daemon could not serve.
    pin(
        r#"{"v":5,"id":9,"ok":true,"result":{"type":"panes","at":0,"sessions":[],"unserved":[{"mux":"rex","why":"not the default one","asked":2,"count":14}]}}"#,
        &Response {
            v: 5,
            ..Response::reply(
                Some(9),
                Reply::Panes(PanesReply {
                    at: 0,
                    sessions: Vec::new(),
                    warnings: Vec::new(),
                    pollers: Vec::new(),
                    unserved: vec![UnservedRecord {
                        mux: Mux::Rex,
                        server: None,
                        why: "not the default one".into(),
                        asked: 2,
                        count: 14,
                    }],
                }),
            )
        },
    );
}

#[test]
fn get_work_items() {
    // Version 6: every source's list.
    pin(
        r#"{"v":6,"id":8,"op":"get","what":"work_items"}"#,
        &Request {
            v: 6,
            ..req(
                8,
                Op::Get {
                    what: Get::WorkItems,
                },
            )
        },
    );
    for v in 1..6 {
        let err = serde_json::from_str::<Request>(&format!(
            r#"{{"v":{v},"id":8,"op":"get","what":"work_items"}}"#
        ))
        .expect_err("work_items before version 6");
        assert!(
            err.to_string().contains(&format!(
                "unknown value `work_items` in `what` in version {v} (it is in version 6)"
            )),
            "{err}"
        );
    }
    let ticket: tde_core::ticket::ListedTicket = serde_json::from_value(json!({
        "ticket": {"id": "DEMO-7", "title": "Paint", "type": "story"},
        "size": "M",
        "plans": [{"name": "Plans/paint.md", "kind": "plan", "tasks": ["primer"]}],
        "anchors": {"branches": ["feat/paint"]}
    }))
    .expect("listed ticket");
    let mut reply = Response::reply(
        Some(8),
        Reply::WorkItems {
            items: vec![ListedItem {
                source: "notes".into(),
                item: ticket,
            }],
            lists: true,
            failed: [("notes".to_owned(), "exited with 3".to_owned())].into(),
            warnings: vec!["notes: entry 2 is skipped: expected a JSON object".into()],
            pending: true,
        },
    );
    reply.v = 6;
    pin(
        r#"{"v":6,"id":8,"ok":true,"result":{"type":"work_items","items":[{"source":"notes","item":{"ticket":{"id":"DEMO-7","title":"Paint","type":"story"},"size":"M","plans":[{"name":"Plans/paint.md","kind":"plan","tasks":["primer"]}],"anchors":{"branches":["feat/paint"]}}}],"lists":true,"failed":{"notes":"exited with 3"},"warnings":["notes: entry 2 is skipped: expected a JSON object"],"pending":true}}"#,
        &reply,
    );
    // A later daemon may add an optional key to the reply and to every record in
    // it: this version still reads it.
    let newer: Response = serde_json::from_str(
        r#"{"v":6,"id":8,"ok":true,"result":{"type":"work_items","later":1,"items":[{"source":"notes","later":1,"item":{"ticket":{"id":"DEMO-7"},"later":1,"plans":[{"name":"p","later":1}],"anchors":{"branches":["b"],"later":1}}}],"lists":true}}"#,
    )
    .expect("a reply with extra keys");
    let Ok(Some(Reply::WorkItems { items, .. })) = newer.result else {
        panic!("not work_items");
    };
    assert_eq!(items[0].item.anchors.branches, ["b"]);
}

#[test]
fn get_pollers() {
    // Version 4: what the pollers hold, without asking.
    pin(
        r#"{"v":4,"id":7,"op":"get","what":"pollers"}"#,
        &Request {
            v: 4,
            ..req(7, Op::Get { what: Get::Pollers })
        },
    );
    // Before version 4 there is no `pollers`: refused, never read as `panes`.
    for v in [1, 2, 3] {
        let err = serde_json::from_str::<Request>(&format!(
            r#"{{"v":{v},"id":7,"op":"get","what":"pollers"}}"#
        ))
        .expect_err("pollers before version 4");
        assert!(
            err.to_string().contains(&format!(
                "unknown value `pollers` in `what` in version {v} (it is in version 4)"
            )),
            "{err}"
        );
    }
    // It takes nothing else.
    assert!(
        serde_json::from_str::<Request>(r#"{"v":4,"op":"get","what":"pollers","mux":"tmux"}"#)
            .is_err()
    );
    let schema = committed("request");
    assert!(schema.is_valid(&json!({"v":4,"op":"get","what":"pollers"})));
    assert!(!schema.is_valid(&json!({"v":4,"op":"get","what":"pollers","mux":"tmux"})));
    // Its answer is a `panes` reply, which every version reads.
    pin(
        r#"{"v":4,"id":7,"ok":true,"result":{"type":"panes","at":0,"sessions":[],"pollers":[{"mux":"tmux","server":"/path/to/tmux-1000/default","age":40,"read":1,"asked":12,"every_ms":1000}]}}"#,
        &Response {
            v: 4,
            ..Response::reply(
                Some(7),
                Reply::Panes(PanesReply {
                    at: 0,
                    unserved: Vec::new(),
                    sessions: Vec::new(),
                    warnings: Vec::new(),
                    pollers: vec![PollerRecord {
                        mux: Mux::Tmux,
                        server: Some("/path/to/tmux-1000/default".into()),
                        age: 40,
                        read: Some(1),
                        asked: Some(12),
                        every_ms: 1000,
                        events: None,
                        down: None,
                        missed: 0,
                    }],
                }),
            )
        },
    );
}

#[test]
fn panes_reply_lists_pollers() {
    let text = r#"{"at":5,"sessions":[],"pollers":[{"mux":"tmux","server":"/path/to/tmux-1000/default","age":40,"read":1,"asked":0,"every_ms":1000,"events":"tmux control mode","missed":2},{"mux":"zellij","age":3,"every_ms":2000,"down":"no tmux server running"}]}"#;
    let got: PanesReply = serde_json::from_str(text).expect("de");
    assert_eq!(
        got.pollers,
        vec![
            PollerRecord {
                mux: Mux::Tmux,
                server: Some("/path/to/tmux-1000/default".into()),
                age: 40,
                read: Some(1),
                asked: Some(0),
                every_ms: 1000,
                events: Some("tmux control mode".into()),
                down: None,
                missed: 2,
            },
            PollerRecord {
                mux: Mux::Zellij,
                server: None,
                age: 3,
                read: None,
                asked: None,
                every_ms: 2000,
                events: None,
                down: Some("no tmux server running".into()),
                missed: 0,
            },
        ]
    );
    assert_eq!(serde_json::to_string(&got).expect("ser"), text);
    assert!(committed("panes").is_valid(&serde_json::from_str::<Value>(text).expect("json")));
    // Absent when empty: what a version 2 reader saw stays the same.
    let empty = PanesReply {
        at: 5,
        unserved: Vec::new(),
        sessions: Vec::new(),
        warnings: Vec::new(),
        pollers: Vec::new(),
    };
    assert_eq!(
        serde_json::to_string(&empty).expect("ser"),
        r#"{"at":5,"sessions":[]}"#
    );
}

fn push(ttl: Option<u64>, record: Record) -> Request {
    req(
        7,
        Op::Push {
            source: "ci-watch".into(),
            ttl,
            record,
        },
    )
}

#[test]
fn push_work_item() {
    let ticket: Ticket = serde_json::from_value(json!({"id":"ABC-1","title":"Fix it"})).expect("t");
    let want = push(Some(300), Record::WorkItem(Box::new(ticket)));
    pin(
        r#"{"v":1,"id":7,"op":"push","source":"ci-watch","ttl":300,"kind":"work_item","data":{"id":"ABC-1","title":"Fix it"}}"#,
        &want,
    );
    assert_eq!(want.push_kind(), Some(PushKind::WorkItem));
    assert_eq!(req(1, Op::hello("x")).push_kind(), None);
}

#[test]
fn push_check_with_ttl() {
    pin(
        r#"{"v":1,"id":7,"op":"push","source":"ci-watch","ttl":600,"kind":"check","data":{"name":"build","state":"failed","branch":"feat-x","change":"12","url":"https://example.com/ci/1","at":1700000000}}"#,
        &push(
            Some(600),
            Record::Check(CheckRecord {
                name: "build".into(),
                state: CheckStatus::Failed,
                branch: Some("feat-x".into()),
                change: Some("12".into()),
                url: Some("https://example.com/ci/1".into()),
                at: 1_700_000_000,
            }),
        ),
    );
}

#[test]
fn push_link() {
    pin(
        r#"{"v":1,"id":7,"op":"push","source":"ci-watch","kind":"link","data":{"target":{"type":"ticket","id":"ABC-1"},"url":"https://example.com/x","label":"design"}}"#,
        &push(
            None,
            Record::Link(LinkRecord {
                target: Target::Ticket { id: "ABC-1".into() },
                url: "https://example.com/x".into(),
                label: Some("design".into()),
            }),
        ),
    );
}

#[test]
fn push_agent_status() {
    pin(
        r#"{"v":1,"id":7,"op":"push","source":"ci-watch","kind":"agent_status","data":{"agent":"claude","phase":"blocked","message":"approve?","pane":"tmux:%3","at":1700000000}}"#,
        &push(
            None,
            Record::AgentStatus(AgentStatusRecord {
                agent: "claude".into(),
                phase: AgentPhase::Blocked,
                message: Some("approve?".into()),
                session: None,
                pane: Some("tmux:%3".into()),
                cwd: None,
                at: 1_700_000_000,
            }),
        ),
    );
}

#[test]
fn push_note() {
    pin(
        r#"{"v":1,"id":7,"op":"push","source":"ci-watch","ttl":60,"kind":"note","data":{"text":"deploy at 5","target":{"type":"branch","name":"main"}}}"#,
        &push(
            Some(60),
            Record::Note(NoteRecord {
                text: "deploy at 5".into(),
                target: Some(Target::Branch {
                    name: "main".into(),
                }),
            }),
        ),
    );
    pin(
        r#"{"v":1,"id":7,"op":"push","source":"ci-watch","kind":"note","data":{"text":"hi"}}"#,
        &push(
            None,
            Record::Note(NoteRecord {
                text: "hi".into(),
                target: None,
            }),
        ),
    );
}

#[test]
fn every_kind_names_its_record() {
    for (kind, name) in [
        (PushKind::WorkItem, "work_item"),
        (PushKind::Check, "check"),
        (PushKind::Link, "link"),
        (PushKind::AgentStatus, "agent_status"),
        (PushKind::Note, "note"),
    ] {
        assert_eq!(serde_json::to_value(kind).expect("ser"), json!(name));
    }
}

#[test]
fn forget() {
    pin(
        r#"{"v":1,"id":8,"op":"forget","source":"ci-watch"}"#,
        &req(
            8,
            Op::Forget {
                source: "ci-watch".into(),
                kind: None,
            },
        ),
    );
    pin(
        r#"{"v":1,"id":8,"op":"forget","source":"ci-watch","kind":"check"}"#,
        &req(
            8,
            Op::Forget {
                source: "ci-watch".into(),
                kind: Some(PushKind::Check),
            },
        ),
    );
}

#[test]
fn subscribe_and_changed() {
    pin(
        r#"{"v":1,"id":9,"op":"subscribe","topics":["work_items","agents","checks","panes"]}"#,
        &req(
            9,
            Op::Subscribe {
                topics: vec![Topic::WorkItems, Topic::Agents, Topic::Checks, Topic::Panes],
            },
        ),
    );
    pin(
        r#"{"type":"changed","changed":"panes","seq":41}"#,
        &Changed {
            changed: Topic::Panes,
            seq: 41,
        },
    );
}

#[test]
fn changed_is_lenient_but_typed() {
    let got: Changed =
        serde_json::from_str(r#"{"type":"changed","changed":"layouts","seq":1,"data":{}}"#)
            .expect("newer daemon");
    assert_eq!(got.changed, Topic::Unknown);
}

#[test]
fn responses() {
    pin(r#"{"v":1,"id":7,"ok":true}"#, &Response::ok(Some(7)).v1());
    pin(
        r#"{"v":1,"id":7,"ok":false,"code":"not_found","error":"no pane tmux:%9"}"#,
        &Response::error(Some(7), ErrorCode::NotFound, "no pane tmux:%9").v1(),
    );
    pin(
        r#"{"v":1,"id":7,"ok":true,"result":{"type":"pushed","accepted":1}}"#,
        &Response::reply(Some(7), Reply::Pushed { accepted: 1 }).v1(),
    );
    pin(
        r#"{"v":1,"id":8,"ok":true,"result":{"type":"forgotten","removed":3}}"#,
        &Response::reply(Some(8), Reply::Forgotten { removed: 3 }).v1(),
    );
    pin(
        r#"{"v":1,"id":9,"ok":true,"result":{"type":"subscribed","topics":["panes"]}}"#,
        &Response::reply(
            Some(9),
            Reply::Subscribed {
                topics: vec![Topic::Panes],
            },
        )
        .v1(),
    );
    pin(
        r#"{"v":1,"id":2,"ok":true,"result":{"type":"snapshot","snapshot":{"version":1,"items":[]}}}"#,
        &Response::reply(
            Some(2),
            Reply::Snapshot {
                snapshot: crate::Snapshot::new(vec![]),
            },
        )
        .v1(),
    );
    pin(
        r#"{"v":1,"id":3,"ok":true,"result":{"type":"work_item"}}"#,
        &Response::reply(
            Some(3),
            Reply::WorkItem {
                item: None,
                stale: None,
                pending: false,
            },
        )
        .v1(),
    );
    pin(
        r#"{"v":1,"id":5,"ok":true,"result":{"type":"work_item","stale":"jira: exited with 3","pending":true}}"#,
        &Response::reply(
            Some(5),
            Reply::WorkItem {
                item: None,
                stale: Some("jira: exited with 3".into()),
                pending: true,
            },
        )
        .v1(),
    );
    pin(
        r#"{"v":1,"id":4,"ok":true,"result":{"type":"needs_you","agents":[]}}"#,
        &Response::reply(Some(4), Reply::NeedsYou { agents: vec![] }).v1(),
    );
}

#[test]
fn context_reply() {
    pin(
        r#"{"v":1,"id":5,"ok":true,"result":{"type":"context","pane":"tmux:%3","checks":[{"name":"build","state":"passed","at":1}],"notes":[{"text":"hi"}]}}"#,
        &Response::reply(
            Some(5),
            Reply::Context(Box::new(ContextReply {
                pane: "tmux:%3".into(),
                work_item: None,
                agent: None,
                checks: vec![CheckRecord {
                    name: "build".into(),
                    state: CheckStatus::Passed,
                    branch: None,
                    change: None,
                    url: None,
                    at: 1,
                }],
                links: vec![],
                notes: vec![NoteRecord {
                    text: "hi".into(),
                    target: None,
                }],
            })),
        )
        .v1(),
    );
}

#[test]
fn panes_reply() {
    let text = r#"{"v":1,"id":6,"ok":true,"result":{"type":"panes","at":1700000000,"sessions":[{"mux":"rex","id":"s1","name":"work","windows":[{"id":"w1","name":"main","active":true,"panes":[{"id":"rex:b1","title":"nav","process":"tde","cwd":"/path/to/project","active":true,"agent":{"agent":"claude","phase":"working","at":1700000000}},{"id":"rex:b2","title":"sh","active":false}]}]}]}}"#;
    pin(
        text,
        &Response::reply(
            Some(6),
            Reply::Panes(PanesReply {
                at: 1_700_000_000,
                unserved: Vec::new(),
                sessions: vec![MuxSession {
                    mux: Mux::Rex,
                    id: "s1".into(),
                    name: "work".into(),
                    windows: vec![MuxWindow {
                        id: "w1".into(),
                        name: "main".into(),
                        active: true,
                        panes: vec![
                            MuxPane {
                                id: "rex:b1".into(),
                                title: "nav".into(),
                                process: Some("tde".into()),
                                cwd: Some("/path/to/project".into()),
                                active: true,
                                agent: Some(AgentStatusRecord {
                                    agent: "claude".into(),
                                    phase: AgentPhase::Working,
                                    message: None,
                                    session: None,
                                    pane: None,
                                    cwd: None,
                                    at: 1_700_000_000,
                                }),
                                ..MuxPane::default()
                            },
                            MuxPane {
                                id: "rex:b2".into(),
                                title: "sh".into(),
                                ..MuxPane::default()
                            },
                        ],
                        item: None,
                        index: None,
                    }],
                    item: None,
                    server: None,
                    attached: false,
                    server_started: None,
                    changed_at: None,
                }],
                warnings: vec![],
                pollers: vec![],
            }),
        )
        .v1(),
    );
}

/// The fields a surface rebuilds its items from: optional, so a reply without them
/// (above) still reads.
#[test]
fn panes_reply_with_item_fields() {
    let text = r#"{"v":1,"id":7,"ok":true,"result":{"type":"panes","at":1700000000,"sessions":[{"mux":"tmux","id":"$1","name":"api","windows":[{"id":"@2","name":"edit","active":true,"panes":[{"id":"tmux:%3","title":"","process":"tde","cwd":"/path/to/project","active":true,"item":"pane:host-a:tmux/%3","name":"%3","chrome":"nav"},{"id":"tmux:%4","title":"","process":"zsh","active":false,"item":"pane:host-a:tmux/%4","name":"%4","idle":true}],"item":"window:host-a:tmux/@2","index":0}],"item":"session:host-a:tmux/api","server":"/path/to/tmux-sock","attached":true,"server_started":1699990000,"changed_at":1700000000}],"warnings":["rex: a session could not be listed"]}}"#;
    pin(
        text,
        &Response::reply(
            Some(7),
            Reply::Panes(PanesReply {
                at: 1_700_000_000,
                unserved: Vec::new(),
                sessions: vec![MuxSession {
                    mux: Mux::Tmux,
                    id: "$1".into(),
                    name: "api".into(),
                    windows: vec![MuxWindow {
                        id: "@2".into(),
                        name: "edit".into(),
                        active: true,
                        panes: vec![
                            MuxPane {
                                id: "tmux:%3".into(),
                                process: Some("tde".into()),
                                cwd: Some("/path/to/project".into()),
                                active: true,
                                item: Some("pane:host-a:tmux/%3".into()),
                                name: Some("%3".into()),
                                chrome: Some("nav".into()),
                                ..MuxPane::default()
                            },
                            MuxPane {
                                id: "tmux:%4".into(),
                                process: Some("zsh".into()),
                                item: Some("pane:host-a:tmux/%4".into()),
                                name: Some("%4".into()),
                                idle: true,
                                ..MuxPane::default()
                            },
                        ],
                        item: Some("window:host-a:tmux/@2".into()),
                        index: Some(0),
                    }],
                    item: Some("session:host-a:tmux/api".into()),
                    server: Some("/path/to/tmux-sock".into()),
                    attached: true,
                    server_started: Some(1_699_990_000),
                    changed_at: Some(1_700_000_000),
                }],
                warnings: vec!["rex: a session could not be listed".into()],
                pollers: vec![],
            }),
        )
        .v1(),
    );
}

#[test]
fn unknown_records_and_ops_are_rejected() {
    for bad in [
        r#"{"v":1,"op":"explode"}"#,
        r#"{"v":1,"op":"push","source":"x","kind":"bogus","data":{}}"#,
        r#"{"v":1,"op":"push","source":"x","kind":"check","data":{"name":"b","state":"failed","at":1,"extra":0}}"#,
        r#"{"v":1,"op":"get","what":"nothing"}"#,
        r#"{"v":1,"op":"subscribe","topics":["links"]}"#,
    ] {
        assert!(serde_json::from_str::<Request>(bad).is_err(), "{bad}");
    }
}

#[test]
fn request_typos_are_rejected() {
    let request_schema = committed("request");
    for (bad, why) in [
        (
            r#"{"v":1,"op":"push","source":"x","ttll":60,"kind":"note","data":{"text":"hi"}}"#,
            "unknown field `ttll`",
        ),
        (
            r#"{"v":1,"idd":3,"op":"get","what":"snapshot"}"#,
            "unknown field `idd`",
        ),
        (
            r#"{"v":1,"op":"get","what":"panes","muxx":"rex"}"#,
            "unknown field `muxx`",
        ),
        (
            r#"{"v":1,"op":"get","what":"snapshot","ticket":"ABC-1"}"#,
            "unknown field `ticket`",
        ),
        (
            r#"{"v":1,"op":"hello","client":"x","ipc":{"min":1,"max":1},"caps":[]}"#,
            "unknown field `caps`",
        ),
        (
            r#"{"v":1,"op":"push","source":"x","kind":"note","data":{"text":"hi","targt":null,"tags":[]}}"#,
            "unknown field `data.tags`",
        ),
        (
            r#"{"v":1,"op":"push","source":"x","kind":"link","data":{"target":{"type":"ticket","id":"A-1","rev":2},"url":"https://example.com"}}"#,
            "unknown field `data.target.rev`",
        ),
        (
            r#"{"v":1,"op":"push","source":"x","kind":"check","data":{"name":"b","state":"exploded","at":1}}"#,
            "unknown value in `data.state`",
        ),
        (
            r#"{"v":1,"op":"push","source":"x","kind":"check","data":{"name":"b","state":"unknown","at":1}}"#,
            "unknown value in `data.state`",
        ),
        (
            r#"{"v":1,"op":"push","source":"x","kind":"agent_status","data":{"agent":"a","phase":"unknown","at":1}}"#,
            "unknown value in `data.phase`",
        ),
        (
            r#"{"v":1,"op":"push","source":"x","kind":"note","data":{"text":"hi","target":{"type":"unknown"}}}"#,
            "unknown value in `data.target`",
        ),
        (
            r#"{"v":1,"op":"get","what":"panes","mux":"screen"}"#,
            "unknown value in `mux`",
        ),
        (
            r#"{"v":1,"op":"subscribe","topics":["panes","unknown"]}"#,
            "unknown value in `topics`",
        ),
        (
            r#"{"v":1,"op":"push","source":"x","kind":"work_item","data":{"id":"A-1","titel":"x"}}"#,
            "unknown field `titel`",
        ),
    ] {
        let err = serde_json::from_str::<Request>(bad).expect_err(bad);
        assert!(err.to_string().contains(why), "{bad}: {err}");
        let literal: Value = serde_json::from_str(bad).expect("json");
        assert!(
            !request_schema.is_valid(&literal),
            "the request schema accepts {bad}"
        );
    }
}

#[test]
fn an_explicit_null_is_an_absent_field() {
    let got: Request = serde_json::from_str(
        r#"{"v":1,"id":null,"op":"push","source":"x","ttl":null,"kind":"note","data":{"text":"hi","target":null}}"#,
    )
    .expect("de");
    assert_eq!(got.id, None);
    assert_eq!(
        got.op,
        Op::Push {
            source: "x".into(),
            ttl: None,
            record: Record::Note(NoteRecord {
                text: "hi".into(),
                target: None,
            }),
        }
    );
}

#[test]
fn the_envelope_is_typed() {
    for bad in [
        r#"{"v":"1","op":"get","what":"snapshot"}"#,
        r#"{"v":1.5,"op":"get","what":"snapshot"}"#,
        r#"{"op":"get","what":"snapshot"}"#,
        r#"{"v":1,"id":"7","op":"get","what":"snapshot"}"#,
        r#"{"v":1,"id":-1,"op":"get","what":"snapshot"}"#,
        r#"[1,"get"]"#,
    ] {
        assert!(serde_json::from_str::<Request>(bad).is_err(), "{bad}");
    }
    for bad in [
        r#"{"v":"1","ok":true}"#,
        r#"{"v":1,"id":"7","ok":true}"#,
        r#"{"v":1,"ok":"true"}"#,
    ] {
        assert!(serde_json::from_str::<Response>(bad).is_err(), "{bad}");
        assert!(serde_json::from_str::<Envelope>(bad).is_err(), "{bad}");
    }
}

#[test]
fn ok_decides_between_result_and_error() {
    for (bad, why) in [
        (
            r#"{"v":1,"ok":true,"error":"boom"}"#,
            "ok response with `code` or `error`",
        ),
        (
            r#"{"v":1,"ok":true,"code":"internal"}"#,
            "ok response with `code` or `error`",
        ),
        (
            r#"{"v":1,"ok":false,"code":"internal","error":"boom","result":{"type":"pushed","accepted":1}}"#,
            "failed response with `result`",
        ),
        (
            r#"{"v":1,"ok":false,"error":"boom"}"#,
            "failed response without `code` and `error`",
        ),
        (
            r#"{"v":1,"ok":false,"code":"internal"}"#,
            "failed response without `code` and `error`",
        ),
        (r#"{"v":1,"ok":false}"#, "failed response without"),
    ] {
        let err = serde_json::from_str::<Response>(bad).expect_err(bad);
        assert!(err.to_string().contains(why), "{bad}: {err}");
    }
    // An explicit null is an absent key here too.
    let r: Response =
        serde_json::from_str(r#"{"v":1,"ok":false,"result":null,"code":"invalid","error":"x"}"#)
            .expect("de");
    assert_eq!(r.result, Err(Failure::new(ErrorCode::Invalid, "x")));
}

#[test]
fn responses_ignore_unknown_fields() {
    let r: Response = serde_json::from_str(
        r#"{"v":1,"id":7,"ok":true,"took_ms":3,"result":{"type":"pushed","accepted":1,"merged":0}}"#,
    )
    .expect("de");
    assert_eq!(
        r,
        Response::reply(Some(7), Reply::Pushed { accepted: 1 }).v1()
    );

    let r: Response = serde_json::from_str(
        r#"{"v":1,"id":7,"ok":false,"code":"refused","error":"no","hint":"try again"}"#,
    )
    .expect("de");
    assert_eq!(r, Response::error(Some(7), ErrorCode::Refused, "no").v1());

    let r: Response = serde_json::from_str(
        r#"{"v":1,"id":5,"ok":true,"result":{"type":"context","pane":"tmux:%3","ci":{},"links":[{"target":{"type":"branch","name":"main","remote":"origin"},"url":"https://example.com","icon":"x"}]}}"#,
    )
    .expect("de");
    let Ok(Some(Reply::Context(c))) = r.result else {
        panic!("{r:?}")
    };
    assert_eq!(
        c.links[0].target,
        Target::Branch {
            name: "main".into()
        }
    );
}

#[test]
fn responses_read_unknown_values_as_unknown() {
    let r: Response = serde_json::from_str(
        r#"{"v":1,"id":7,"ok":true,"result":{"type":"layouts","layouts":[]}}"#,
    )
    .expect("de");
    assert_eq!(r, Response::reply(Some(7), Reply::Unknown).v1());

    let r: Response =
        serde_json::from_str(r#"{"v":1,"id":7,"ok":false,"code":"rate_limited","error":"slow"}"#)
            .expect("de");
    assert_eq!(r, Response::error(Some(7), ErrorCode::Unknown, "slow").v1());

    let r: Response = serde_json::from_str(
        r#"{"v":1,"ok":true,"result":{"type":"subscribed","topics":["panes","layouts"]}}"#,
    )
    .expect("de");
    assert_eq!(
        r.result,
        Ok(Some(Reply::Subscribed {
            topics: vec![Topic::Panes, Topic::Unknown]
        }))
    );

    let r: Response = serde_json::from_str(
        r#"{"v":1,"ok":true,"result":{"type":"context","pane":"p","checks":[{"name":"b","state":"flaky","at":1}],"notes":[{"text":"hi","target":{"type":"host","name":"h"}}]}}"#,
    )
    .expect("de");
    let Ok(Some(Reply::Context(c))) = r.result else {
        panic!("{r:?}")
    };
    assert_eq!(c.checks[0].state, CheckStatus::Unknown);
    assert_eq!(c.notes[0].target, Some(Target::Unknown));
}

#[test]
fn panes_reply_is_lenient() {
    let text = r#"{"at":1,"server":"x","sessions":[{"mux":"screen","id":"s","name":"n","attached":true,"windows":[{"id":"w","name":"m","active":true,"layout":"tiled","panes":[{"id":"p","title":"t","active":true,"pid":42,"agent":{"agent":"claude","phase":"thinking","at":1,"tokens":9}}]}]}]}"#;
    let got: PanesReply = serde_json::from_str(text).expect("de");
    let mut known = serde_json::from_str::<Value>(text).expect("json");
    known["sessions"][0]["mux"] = json!("rex");
    known["sessions"][0]["windows"][0]["panes"][0]["agent"]["phase"] = json!("working");
    assert!(
        committed("panes").is_valid(&known),
        "the panes schema is open to new keys"
    );
    let s = &got.sessions[0];
    assert_eq!(s.mux, Mux::Unknown);
    assert_eq!(s.mux.kind(), None);
    let pane = &s.windows[0].panes[0];
    assert_eq!(pane.id, "p");
    let agent = pane.agent.as_ref().expect("agent");
    assert_eq!(agent.phase, AgentPhase::Unknown);
    assert_eq!(agent.phase.state(), tde_core::State::Quiet);
}

#[test]
fn the_envelope_reads_every_response() {
    for (text, want) in [
        (
            r#"{"v":1,"id":7,"ok":true,"result":{"type":"pushed","accepted":1}}"#,
            Envelope {
                v: 1,
                id: Some(7),
                ok: true,
                code: None,
                error: None,
            },
        ),
        (
            // A response from a far newer daemon: nothing but the envelope is readable.
            r#"{"v":9,"id":1,"ok":false,"code":"version_mismatch","error":"too old","result":"?","extra":[1]}"#,
            Envelope {
                v: 9,
                id: Some(1),
                ok: false,
                code: Some(ErrorCode::VersionMismatch),
                error: Some("too old".into()),
            },
        ),
    ] {
        assert_eq!(serde_json::from_str::<Envelope>(text).expect(text), want);
    }
}

#[test]
fn agent_phase_maps_to_state() {
    use tde_core::State;
    for (phase, state) in [
        (AgentPhase::Working, State::Working),
        (AgentPhase::Blocked, State::Blocked),
        (AgentPhase::Idle, State::Idle),
        (AgentPhase::Done, State::Done),
        (AgentPhase::Error, State::Error),
        (AgentPhase::Ended, State::Quiet),
        (AgentPhase::Unknown, State::Quiet),
    ] {
        assert_eq!(phase.state(), state, "{phase:?}");
        if phase != AgentPhase::Ended && phase != AgentPhase::Unknown {
            assert_eq!(
                serde_json::to_value(phase).expect("ser"),
                json!(state.name()),
                "same name as the state"
            );
        }
    }
}

#[test]
fn mux_names_match_mux_kind() {
    for k in MuxKind::ALL {
        let m = Mux::from(k);
        assert_eq!(m.kind(), Some(k));
        assert_eq!(serde_json::to_value(m).expect("ser"), json!(k.name()));
    }
}

/// The committed schemas are what other-language producers build against, so they
/// must not drift from the types. Regenerate with `TDE_UPDATE_SCHEMAS=1 cargo test -p
/// tde-proto`.
#[test]
fn committed_schemas_are_current() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schema/ipc");
    let update = std::env::var_os("TDE_UPDATE_SCHEMAS").is_some();
    let mut stale = Vec::new();
    for (stem, schema) in schemas() {
        let want = format!("{}\n", serde_json::to_string_pretty(&schema).expect("json"));
        let path = dir.join(format!("{stem}.schema.json"));
        if update {
            std::fs::create_dir_all(&dir).expect("mkdir");
            std::fs::write(&path, &want).expect("write");
        } else if std::fs::read_to_string(&path).unwrap_or_default() != want {
            stale.push(format!("schema/ipc/{stem}.schema.json"));
        }
    }
    assert!(
        stale.is_empty(),
        "stale: {stale:?}; run `TDE_UPDATE_SCHEMAS=1 cargo test -p tde-proto`"
    );
}

#[test]
fn no_stray_schema_files() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schema/ipc");
    let known: Vec<String> = schemas()
        .iter()
        .map(|(s, _)| format!("{s}.schema.json"))
        .collect();
    for entry in std::fs::read_dir(dir).expect("dir") {
        let name = entry
            .expect("entry")
            .file_name()
            .to_string_lossy()
            .into_owned();
        assert!(known.contains(&name), "{name} has no type");
    }
}
