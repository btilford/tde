//! One connection's protocol, without the socket: what to answer to each line.

use std::time::{Duration, Instant};

use serde_json::Value;
use tde_proto::ipc::{
    ErrorCode, Failure, IPC_VERSION, Op, Reply, Request, Response, Topic, negotiate,
};

use crate::push::Pushes;
use crate::server::Provider;

/// The most `push` and `forget` requests one connection may send in a second. Past
/// it each is refused until the second is over: a producer that loops too fast is
/// told to slow down rather than flooding every surface with changes.
pub const MAX_PUSHES_PER_SECOND: u32 = 50;

/// What to do after a line.
#[derive(Debug, PartialEq)]
pub(crate) enum Step {
    /// Send this and read the next line.
    Reply(Response),
    /// Send this, then close the connection.
    Close(Response),
    /// Send this, then turn the connection into a feed of these topics.
    Subscribe(Response, Vec<Topic>),
}

/// The state of one connection.
#[derive(Debug, Default)]
pub(crate) struct Session {
    /// The version chosen in `hello`; `None` until then.
    ipc: Option<u32>,
    /// Its pushes in the current second.
    rate: Rate,
}

/// Pushes counted per one-second window.
#[derive(Debug, Default)]
struct Rate {
    since: Option<Instant>,
    count: u32,
}

impl Rate {
    /// Count one more at `now`; false when it is over [`MAX_PUSHES_PER_SECOND`].
    fn allow(&mut self, now: Instant) -> bool {
        if self
            .since
            .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(1))
        {
            self.since = Some(now);
            self.count = 0;
        }
        self.count += 1;
        self.count <= MAX_PUSHES_PER_SECOND
    }
}

impl Session {
    /// The answer to one line.
    pub(crate) fn on_line(
        &mut self,
        line: &[u8],
        provider: &dyn Provider,
        pushes: &Pushes,
    ) -> Step {
        let value: Value = match serde_json::from_slice(line) {
            Ok(v) => v,
            Err(e) => return self.invalid(None, format!("not JSON: {e}")),
        };
        // Read before the strict parse, so a refused request still gets its id back.
        let id = value.get("id").and_then(Value::as_u64);
        let req: Request = match serde_json::from_value(value) {
            Ok(r) => r,
            Err(e) => return self.invalid(id, e.to_string()),
        };
        let Some(ipc) = self.ipc else {
            return self.hello(req);
        };
        if req.v != ipc {
            return Step::Reply(self.error(
                id,
                ErrorCode::VersionMismatch,
                format!("v {} on a connection that chose version {ipc}", req.v),
            ));
        }
        match req.op {
            Op::Hello { .. } => Step::Reply(self.error(
                id,
                ErrorCode::Invalid,
                "hello was already sent on this connection",
            )),
            Op::Get { what } => Step::Reply(match provider.get(&what) {
                Ok(reply) => self.versioned(Response::reply(id, reply)),
                Err(f) => self.error(id, f.code, f.message),
            }),
            Op::Push { .. } | Op::Forget { .. } if !self.rate.allow(Instant::now()) => {
                Step::Reply(self.error(
                    id,
                    ErrorCode::Refused,
                    format!(
                        "more than {MAX_PUSHES_PER_SECOND} pushes a second on this \
                         connection: slow down"
                    ),
                ))
            }
            Op::Push {
                source,
                ttl,
                record,
            } => Step::Reply(match pushes.push(&source, ttl, record) {
                Ok(accepted) => self.versioned(Response::reply(id, Reply::Pushed { accepted })),
                Err(f) => self.error(id, f.code, f.message),
            }),
            Op::Forget { source, kind } => Step::Reply(match pushes.forget(&source, kind) {
                Ok(removed) => self.versioned(Response::reply(id, Reply::Forgotten { removed })),
                Err(f) => self.error(id, f.code, f.message),
            }),
            Op::Subscribe { mut topics } => {
                topics.sort();
                topics.dedup();
                if topics.is_empty() {
                    return Step::Reply(self.error(
                        id,
                        ErrorCode::Invalid,
                        "subscribe needs at least one topic",
                    ));
                }
                let reply = Reply::Subscribed {
                    topics: topics.clone(),
                };
                Step::Subscribe(self.versioned(Response::reply(id, reply)), topics)
            }
        }
    }

    /// The first request: it must be `hello`, in a version both sides speak.
    fn hello(&mut self, req: Request) -> Step {
        let Op::Hello { ipc, .. } = req.op else {
            return Step::Close(self.error(
                req.id,
                ErrorCode::Invalid,
                "the first message must be hello",
            ));
        };
        match negotiate(ipc) {
            Ok(v) => {
                self.ipc = Some(v);
                Step::Reply(Response::hello(req.id, crate::server_name(), v))
            }
            Err(e) => {
                let f = Failure::from(e);
                Step::Close(self.error(req.id, f.code, f.message))
            }
        }
    }

    /// A line that is not a request. Before `hello` the connection is closed.
    fn invalid(&self, id: Option<u64>, message: String) -> Step {
        let r = self.error(id, ErrorCode::Invalid, message);
        if self.ipc.is_some() {
            Step::Reply(r)
        } else {
            Step::Close(r)
        }
    }

    /// A failure, in the connection's version.
    pub(crate) fn error(
        &self,
        id: Option<u64>,
        code: ErrorCode,
        message: impl Into<String>,
    ) -> Response {
        self.versioned(Response::error(id, code, message))
    }

    /// `r` in the chosen version; before `hello`, [`IPC_VERSION`].
    fn versioned(&self, mut r: Response) -> Response {
        r.v = self.ipc.unwrap_or(IPC_VERSION);
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::Hub;
    use tde_proto::ipc::Get;

    struct Fixed;

    impl Provider for Fixed {
        fn get(&self, what: &Get) -> Result<Reply, Failure> {
            match what {
                Get::NeedsYou => Ok(Reply::NeedsYou { agents: vec![] }),
                _ => Err(Failure::new(ErrorCode::NotFound, "nothing here")),
            }
        }
    }

    fn step(s: &mut Session, line: &str) -> Step {
        s.on_line(line.as_bytes(), &Fixed, &Pushes::new(Hub::new()))
    }

    fn step_with(s: &mut Session, line: &str, pushes: &Pushes) -> Step {
        s.on_line(line.as_bytes(), &Fixed, pushes)
    }

    fn result(step: Step) -> Reply {
        match step {
            Step::Reply(Response {
                result: Ok(Some(r)),
                ..
            }) => r,
            other => panic!("{other:?}"),
        }
    }

    fn hello(s: &mut Session) {
        let got = step(
            s,
            r#"{"v":1,"id":1,"op":"hello","client":"t","ipc":{"min":1,"max":1}}"#,
        );
        assert!(matches!(got, Step::Reply(ref r) if r.is_ok()), "{got:?}");
    }

    fn code(step: &Step) -> Option<ErrorCode> {
        match step {
            Step::Reply(r) | Step::Close(r) | Step::Subscribe(r, _) => {
                r.result.as_ref().err().map(|f| f.code)
            }
        }
    }

    #[test]
    fn hello_first_or_the_connection_closes() {
        let mut s = Session::default();
        let got = step(&mut s, r#"{"v":1,"id":3,"op":"get","what":"needs_you"}"#);
        assert!(matches!(got, Step::Close(_)), "{got:?}");
        assert_eq!(code(&got), Some(ErrorCode::Invalid));

        let mut s = Session::default();
        let got = step(&mut s, "not json");
        assert!(matches!(got, Step::Close(_)));
    }

    #[test]
    fn hello_chooses_a_common_version_or_closes() {
        let mut s = Session::default();
        let got = step(
            &mut s,
            r#"{"v":9,"id":1,"op":"hello","client":"t","ipc":{"min":7,"max":9}}"#,
        );
        assert!(matches!(got, Step::Close(_)), "{got:?}");
        assert_eq!(code(&got), Some(ErrorCode::VersionMismatch));

        let mut s = Session::default();
        let got = step(
            &mut s,
            r#"{"v":5,"id":1,"op":"hello","client":"t","ipc":{"min":1,"max":5}}"#,
        );
        let Step::Reply(r) = got else {
            panic!("{got:?}")
        };
        // The newest both speak: this build's newest.
        assert_eq!(r.v, 3);
        assert!(matches!(r.result, Ok(Some(Reply::Hello { ipc: 3, .. }))));
    }

    #[test]
    fn after_hello_requests_are_answered_with_their_id() {
        let mut s = Session::default();
        hello(&mut s);
        let got = step(&mut s, r#"{"v":1,"id":7,"op":"get","what":"needs_you"}"#);
        let Step::Reply(r) = got else {
            panic!("{got:?}")
        };
        assert_eq!(r.id, Some(7));
        assert_eq!(r.result, Ok(Some(Reply::NeedsYou { agents: vec![] })));

        let got = step(&mut s, r#"{"v":1,"id":8,"op":"get","what":"snapshot"}"#);
        assert_eq!(code(&got), Some(ErrorCode::NotFound));
    }

    #[test]
    fn a_bad_request_after_hello_is_answered_and_the_connection_kept() {
        let mut s = Session::default();
        hello(&mut s);
        let got = step(
            &mut s,
            r#"{"v":1,"id":9,"op":"get","what":"snapshot","x":1}"#,
        );
        assert!(matches!(got, Step::Reply(_)), "{got:?}");
        assert_eq!(code(&got), Some(ErrorCode::Invalid));
        let Step::Reply(r) = got else { return };
        assert_eq!(r.id, Some(9), "the id is echoed even for a refused request");

        let got = step(&mut s, r#"{"v":2,"id":10,"op":"get","what":"snapshot"}"#);
        assert_eq!(code(&got), Some(ErrorCode::VersionMismatch));

        let got = step(
            &mut s,
            r#"{"v":1,"id":11,"op":"hello","client":"t","ipc":{"min":1,"max":1}}"#,
        );
        assert_eq!(code(&got), Some(ErrorCode::Invalid));
    }

    #[test]
    fn push_and_forget_are_kept_per_source() {
        let pushes = Pushes::new(Hub::new());
        let mut s = Session::default();
        hello(&mut s);
        let push = r#"{"v":1,"id":2,"op":"push","source":"ci","ttl":60,"kind":"note","data":{"text":"deploying"}}"#;
        assert_eq!(
            result(step_with(&mut s, push, &pushes)),
            Reply::Pushed { accepted: 1 }
        );
        assert_eq!(pushes.live().len(), 1);
        let got = step_with(
            &mut s,
            r#"{"v":1,"id":3,"op":"forget","source":"other"}"#,
            &pushes,
        );
        assert_eq!(result(got), Reply::Forgotten { removed: 0 });
        let got = step_with(
            &mut s,
            r#"{"v":1,"id":4,"op":"forget","source":"ci","kind":"note"}"#,
            &pushes,
        );
        assert_eq!(result(got), Reply::Forgotten { removed: 1 });
        assert!(pushes.live().is_empty());
    }

    #[test]
    fn a_push_the_daemon_will_not_keep_is_refused_with_its_reason() {
        let pushes = Pushes::new(Hub::new());
        let mut s = Session::default();
        hello(&mut s);
        let got = step_with(
            &mut s,
            r#"{"v":1,"id":2,"op":"push","source":"ci","kind":"link","data":{"target":{"type":"branch","name":"main"},"url":"file:///etc/passwd"}}"#,
            &pushes,
        );
        assert_eq!(code(&got), Some(ErrorCode::Refused));
        assert!(matches!(got, Step::Reply(ref r) if r.id == Some(2)));
        assert!(pushes.live().is_empty());
    }

    #[test]
    fn pushes_past_the_rate_are_refused_until_the_second_is_over() {
        let mut rate = Rate::default();
        let t = Instant::now();
        for _ in 0..MAX_PUSHES_PER_SECOND {
            assert!(rate.allow(t));
        }
        assert!(!rate.allow(t + Duration::from_millis(900)));
        assert!(rate.allow(t + Duration::from_secs(1)), "a new second");

        let pushes = Pushes::new(Hub::new());
        let mut s = Session::default();
        hello(&mut s);
        let forget = r#"{"v":1,"id":5,"op":"forget","source":"ci"}"#;
        for _ in 0..MAX_PUSHES_PER_SECOND {
            assert!(matches!(step_with(&mut s, forget, &pushes), Step::Reply(ref r) if r.is_ok()));
        }
        let got = step_with(&mut s, forget, &pushes);
        assert_eq!(code(&got), Some(ErrorCode::Refused));
        let Step::Reply(r) = got else { return };
        assert!(
            r.result.expect_err("refused").message.contains("slow down"),
            "a clear reason"
        );
        // A get is never rate limited.
        let got = step_with(
            &mut s,
            r#"{"v":1,"id":6,"op":"get","what":"needs_you"}"#,
            &pushes,
        );
        assert!(matches!(got, Step::Reply(ref r) if r.is_ok()));
    }

    #[test]
    fn subscribe_needs_a_topic_and_dedups() {
        let mut s = Session::default();
        hello(&mut s);
        let got = step(&mut s, r#"{"v":1,"id":2,"op":"subscribe","topics":[]}"#);
        assert_eq!(code(&got), Some(ErrorCode::Invalid));
        let got = step(
            &mut s,
            r#"{"v":1,"id":3,"op":"subscribe","topics":["panes","agents","panes"]}"#,
        );
        let Step::Subscribe(r, topics) = got else {
            panic!("{got:?}")
        };
        assert!(r.is_ok());
        assert_eq!(topics, [Topic::Agents, Topic::Panes]);
    }
}
