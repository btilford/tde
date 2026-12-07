//! Literal-JSON tests pin every message: the wire form is the contract, so each test
//! writes the JSON out by hand, parses it, and checks that serializing gives it back.

use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use super::*;

/// `text` parses as `T`, and `T` serializes back to the same JSON.
fn pin<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(text: &str, want: &T) {
    let got: T = serde_json::from_str(text).unwrap_or_else(|e| panic!("{text}: {e}"));
    assert_eq!(&got, want, "parsed {text}");
    let again = serde_json::to_value(want).expect("ser");
    let literal: Value = serde_json::from_str(text).expect("json");
    assert_eq!(again, literal, "serialized form of {text}");
}

fn req(id: u64, op: Op) -> Request {
    Request::new(id, op)
}

#[test]
fn version_and_limits() {
    assert_eq!(IPC_VERSION, 1);
    assert_eq!(MAX_LINE_BYTES, 262_144);
    assert!(check_version(1).is_ok());
    let err = check_version(2).expect_err("mismatch");
    assert_eq!(
        err.to_string(),
        "unsupported IPC version 2: this build speaks 1"
    );
}

#[test]
fn hello() {
    pin(
        r#"{"v":1,"id":1,"op":"hello","client":"ci-watch"}"#,
        &req(
            1,
            Op::Hello {
                client: "ci-watch".into(),
            },
        ),
    );
    pin(
        r#"{"v":1,"id":1,"ok":true,"server":"tde 0.1.0"}"#,
        &Response::hello(Some(1), "tde 0.1.0"),
    );
}

#[test]
fn a_request_may_omit_its_id() {
    let r: Request = serde_json::from_str(r#"{"op":"hello","v":1,"client":"x"}"#).expect("de");
    assert_eq!(r.id, None);
    assert_eq!(
        serde_json::to_string(&r).expect("ser"),
        r#"{"v":1,"op":"hello","client":"x"}"#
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
                },
            },
        ),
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
                what: Get::Panes { mux: None },
            },
        ),
    );
    pin(
        r#"{"v":1,"id":6,"op":"get","what":"panes","mux":"rex"}"#,
        &req(
            6,
            Op::Get {
                what: Get::Panes {
                    mux: Some(MuxKind::Rex),
                },
            },
        ),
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
    let text = r#"{"v":1,"id":7,"op":"push","source":"ci-watch","kind":"work_item","data":{"id":"ABC-1","title":"Fix it"}}"#;
    let got: Request = serde_json::from_str(text).expect("de");
    assert_eq!(got, push(None, Record::WorkItem(Box::new(ticket))));
    assert_eq!(got.op_kind(), Some(PushKind::WorkItem));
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
        r#"{"changed":"panes","seq":41}"#,
        &Changed {
            changed: Topic::Panes,
            seq: 41,
        },
    );
}

#[test]
fn changed_carries_no_payload() {
    let err = serde_json::from_str::<Changed>(r#"{"changed":"panes","seq":1,"data":{}}"#);
    assert!(err.is_err());
}

#[test]
fn responses() {
    pin(r#"{"v":1,"id":7,"ok":true}"#, &Response::ok(Some(7)));
    pin(
        r#"{"v":1,"id":7,"ok":false,"error":"unsupported IPC version 2: this build speaks 1"}"#,
        &Response::error(Some(7), "unsupported IPC version 2: this build speaks 1"),
    );
    pin(
        r#"{"v":1,"id":7,"ok":true,"result":{"type":"pushed","accepted":1}}"#,
        &Response::reply(Some(7), Reply::Pushed { accepted: 1 }),
    );
    pin(
        r#"{"v":1,"id":8,"ok":true,"result":{"type":"forgotten","removed":3}}"#,
        &Response::reply(Some(8), Reply::Forgotten { removed: 3 }),
    );
    pin(
        r#"{"v":1,"id":9,"ok":true,"result":{"type":"subscribed","topics":["panes"]}}"#,
        &Response::reply(
            Some(9),
            Reply::Subscribed {
                topics: vec![Topic::Panes],
            },
        ),
    );
    pin(
        r#"{"v":1,"id":2,"ok":true,"result":{"type":"snapshot","snapshot":{"version":1,"items":[]}}}"#,
        &Response::reply(
            Some(2),
            Reply::Snapshot {
                snapshot: crate::Snapshot::new(vec![]),
            },
        ),
    );
    pin(
        r#"{"v":1,"id":3,"ok":true,"result":{"type":"work_item"}}"#,
        &Response::reply(Some(3), Reply::WorkItem { item: None }),
    );
    pin(
        r#"{"v":1,"id":4,"ok":true,"result":{"type":"needs_you","agents":[]}}"#,
        &Response::reply(Some(4), Reply::NeedsYou { agents: vec![] }),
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
        ),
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
                sessions: vec![MuxSession {
                    mux: MuxKind::Rex,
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
                            },
                            MuxPane {
                                id: "rex:b2".into(),
                                title: "sh".into(),
                                process: None,
                                cwd: None,
                                active: false,
                                agent: None,
                            },
                        ],
                    }],
                }],
            }),
        ),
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
