//! `tde push <kind>`: hand one record to the daemon, from a shell script.
//!
//! Reads the record (the `data` of a push) as JSON on stdin, checks it the way the
//! daemon will ([`tde_daemon::validate`]), and sends it on the socket, starting a
//! daemon first if none answers. With `--no-daemon` it queues the push in the event
//! log instead ([`EventLog::queue_push`]); the daemon takes the queue when it runs,
//! counting each record's time to live from when it was queued.

use std::io::{self, IsTerminal as _, Read as _};
use std::process::ExitCode;
#[cfg(unix)]
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use clap::{Args, ValueEnum};
use serde_json::{Value, json};
use tde_core::ticket::Span;
use tde_proto::ipc::{IPC_VERSION, MAX_LINE_BYTES, Op, PushKind, Request};
use tde_store::EventLog;

/// The text after `tde push --help`'s options.
const AFTER_HELP: &str = "\
Kinds and their record (the JSON Schemas are in schema/ipc/):
  work_item     a ticket, as a ticket source prints it ({\"id\":\"ABC-1\",\"title\":...})
  check         {\"name\",\"state\",\"at\"} plus branch, change, url
  link          {\"target\":{\"type\":\"branch\",\"name\":\"main\"},\"url\"} plus label
  agent_status  {\"agent\",\"phase\",\"at\"} plus message, session, pane, cwd
  note          {\"text\"} plus target

A pushed value is data, never a command: tde never executes it, opens it, or
passes it to a shell. A URL is shown, and opened only when you press a key for
it, and only an http or https one: any other URL is refused.

A source re-pushing the same record (a ticket by id, a check by name and branch,
a note by target...) replaces its own, never another source's. Exit status 1
when the record is refused, with the reason on stderr.

Example:
  echo '{\"name\":\"build\",\"state\":\"failed\",\"branch\":\"main\",\"at\":1767225600}' \\
    | tde push check --source ci-watch --ttl 1h";

/// `tde push`.
#[derive(Debug, Args)]
#[command(after_help = AFTER_HELP)]
pub struct PushArgs {
    /// What the record on stdin is.
    kind: Kind,
    /// Who pushes it: a re-push from the same source replaces its own record.
    /// Letters, digits and `._-:/@%`, at most 64 bytes.
    #[arg(long, value_name = "NAME", default_value = "tde-push")]
    source: String,
    /// Drop the record after this long (`30s`, `10m`, `2h`; at most 7 days). Without
    /// it the record stays until the source forgets it or the daemon stops.
    #[arg(long, value_name = "D")]
    ttl: Option<Span>,
    /// Do not talk to a daemon: queue the push in the event log, for the daemon to
    /// take when it starts.
    #[arg(long)]
    no_daemon: bool,
}

/// The kinds, as the command line names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Kind {
    #[value(name = "work_item", alias = "work-item")]
    WorkItem,
    #[value(name = "check")]
    Check,
    #[value(name = "link")]
    Link,
    #[value(name = "agent_status", alias = "agent-status")]
    AgentStatus,
    #[value(name = "note")]
    Note,
}

impl Kind {
    const fn wire(self) -> PushKind {
        match self {
            Self::WorkItem => PushKind::WorkItem,
            Self::Check => PushKind::Check,
            Self::Link => PushKind::Link,
            Self::AgentStatus => PushKind::AgentStatus,
            Self::Note => PushKind::Note,
        }
    }
}

/// `tde push <kind> [--source NAME] [--ttl D] [--no-daemon] < record.json`.
pub fn run(config_path: &std::path::Path, args: &PushArgs) -> Result<ExitCode> {
    if io::stdin().is_terminal() {
        bail!("pipe the record to push on stdin, for example `tde push note < note.json`");
    }
    let text = read_record(io::stdin().lock())?;
    let ttl = args.ttl.map(|s| ttl_secs(s.0));
    let req = match request(&args.source, ttl, args.kind.wire(), &text) {
        Ok(r) => r,
        Err(why) => return refused(&why),
    };
    let Op::Push {
        source,
        ttl,
        record,
    } = req.op
    else {
        bail!("not a push");
    };
    // The daemon checks again; checking here names the problem without one.
    let checked = match tde_daemon::validate::check_push(&source, ttl, record) {
        Ok(c) => c,
        Err(f) => return refused(&f.message),
    };
    let what = format!("{} from {source}", kind_name(args.kind));
    let until = args.ttl.map(|s| format!(", for {s}")).unwrap_or_default();
    let op = Op::Push {
        source: source.clone(),
        ttl,
        record: checked.record,
    };
    if args.no_daemon {
        queue(op)?;
        crate::emit(&format!(
            "queued {what}{until} in the event log (applied when the daemon reads it)\n"
        ))?;
        return Ok(ExitCode::SUCCESS);
    }
    send(config_path, op, &what, &until)
}

/// Queue `op` in the event log, for the daemon to take when it runs.
pub(crate) fn queue(op: Op) -> Result<()> {
    let log = EventLog::new(&tde_store::state_dir()?);
    log.queue_push(&queued(crate::unix_now(), &Request::new(1, op))?)?;
    Ok(())
}

#[cfg(unix)]
fn send(config_path: &std::path::Path, op: Op, what: &str, until: &str) -> Result<ExitCode> {
    use tde_daemon::DaemonError;
    use tde_proto::ipc::Reply;
    let mut client = crate::daemon::ensure(config_path, "tde push")?;
    match client.call(op) {
        Ok(Reply::Pushed { .. }) => {
            crate::emit(&format!("pushed {what}{until}\n"))?;
            Ok(ExitCode::SUCCESS)
        }
        Ok(other) => bail!("unexpected reply to push: {other:?}"),
        Err(DaemonError::Failed(f)) => refused(&f.message),
        Err(e) => Err(e.into()),
    }
}

#[cfg(not(unix))]
fn send(_config_path: &std::path::Path, _op: Op, _what: &str, _until: &str) -> Result<ExitCode> {
    bail!("tde has no daemon on Windows yet; use --no-daemon to queue the push")
}

fn refused(why: &str) -> Result<ExitCode> {
    eprintln!("tde push: refused: {why}");
    Ok(ExitCode::FAILURE)
}

const fn kind_name(k: Kind) -> &'static str {
    match k {
        Kind::WorkItem => "work_item",
        Kind::Check => "check",
        Kind::Link => "link",
        Kind::AgentStatus => "agent_status",
        Kind::Note => "note",
    }
}

/// Whole seconds, rounded up, so `500ms` keeps the record a second, not zero.
fn ttl_secs(d: std::time::Duration) -> u64 {
    d.as_secs() + u64::from(d.subsec_nanos() > 0)
}

/// The record on stdin, at most one line's worth ([`MAX_LINE_BYTES`]).
fn read_record(r: impl io::Read) -> Result<String> {
    let mut buf = Vec::new();
    r.take(MAX_LINE_BYTES as u64 + 1)
        .read_to_end(&mut buf)
        .context("reading the record on stdin")?;
    if buf.len() > MAX_LINE_BYTES {
        bail!("the record is over {MAX_LINE_BYTES} bytes, the most a push carries");
    }
    String::from_utf8(buf).context("the record on stdin is not UTF-8")
}

/// The push request for `text`, read as strictly as the daemon reads it: an unknown
/// key or value is an error, never dropped.
fn request(source: &str, ttl: Option<u64>, kind: PushKind, text: &str) -> Result<Request, String> {
    let data: Value =
        serde_json::from_str(text).map_err(|e| format!("the record on stdin is not JSON: {e}"))?;
    let mut v = json!({
        "v": IPC_VERSION,
        "id": 1,
        "op": "push",
        "source": source,
        "kind": kind,
        "data": data,
    });
    if let Some(t) = ttl {
        v["ttl"] = t.into();
    }
    serde_json::from_value(v).map_err(|e| format!("not a {}: {e}", kind_label(kind)))
}

fn kind_label(k: PushKind) -> String {
    serde_json::to_value(k)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// One line of the queue: when it was queued, and the push.
fn queued(at: i64, req: &Request) -> Result<String> {
    Ok(serde_json::to_string(&json!({ "at": at, "push": req }))?)
}

/// Take the pushes queued in `log` into `pushes`, each with its time to live counted
/// from when it was queued. A line that does not read, or a push the daemon refuses,
/// is reported in the daemon's log and dropped.
#[cfg(unix)]
pub(crate) fn take_queued(log: &EventLog, pushes: &tde_daemon::Pushes, now: i64) {
    let lines = match log.take_pushes() {
        Ok(l) => l,
        Err(e) => {
            eprintln!("tde daemon: taking queued pushes: {e}");
            return;
        }
    };
    for line in lines {
        match read_queued(&line) {
            Ok((at, source, ttl, record)) => {
                let age = Duration::from_secs(u64::try_from(now - at).unwrap_or(0));
                if let Err(f) = pushes.push_aged(&source, ttl, record, age) {
                    eprintln!("tde daemon: a queued push from {source} is refused: {f}");
                }
            }
            Err(why) => eprintln!("tde daemon: a queued push is dropped: {why}"),
        }
    }
}

#[cfg(unix)]
type QueuedPush = (i64, String, Option<u64>, tde_proto::ipc::Record);

#[cfg(unix)]
fn read_queued(line: &str) -> Result<QueuedPush, String> {
    let mut v: Value = serde_json::from_str(line).map_err(|e| e.to_string())?;
    let at = v.get("at").and_then(Value::as_i64).ok_or("no `at`")?;
    let req: Request = serde_json::from_value(v["push"].take()).map_err(|e| e.to_string())?;
    match req.op {
        Op::Push {
            source,
            ttl,
            record,
        } => Ok((at, source, ttl, record)),
        _ => Err("not a push".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tde_proto::ipc::{NoteRecord, Record};

    #[test]
    fn a_record_is_read_as_strictly_as_the_daemon_reads_it() {
        let r = request("ci", Some(60), PushKind::Note, r#"{"text":"hi"}"#).expect("ok");
        assert_eq!(
            r.op,
            Op::Push {
                source: "ci".into(),
                ttl: Some(60),
                record: Record::Note(NoteRecord {
                    text: "hi".into(),
                    target: None
                }),
            }
        );
        let e = request("ci", None, PushKind::Note, r#"{"text":"hi","colour":1}"#)
            .expect_err("refused");
        assert!(e.contains("colour"), "{e}");
        let e = request("ci", None, PushKind::Check, r#"{"name":"b"}"#).expect_err("refused");
        assert!(e.starts_with("not a check"), "{e}");
        assert!(request("ci", None, PushKind::Note, "not json").is_err());
    }

    #[test]
    fn ttl_rounds_up_to_a_second() {
        assert_eq!(ttl_secs(std::time::Duration::from_millis(500)), 1);
        assert_eq!(ttl_secs(std::time::Duration::from_secs(600)), 600);
    }

    #[test]
    fn a_record_over_a_line_is_refused() {
        let big = vec![b' '; MAX_LINE_BYTES + 1];
        assert!(read_record(&big[..]).is_err());
        assert_eq!(read_record(&b"{}"[..]).expect("ok"), "{}");
    }

    #[cfg(unix)]
    #[test]
    fn a_queued_push_reads_back() {
        let req = request("ci", Some(60), PushKind::Note, r#"{"text":"hi"}"#).expect("ok");
        let line = queued(100, &req).expect("ok");
        let (at, source, ttl, record) = read_queued(&line).expect("ok");
        assert_eq!((at, source.as_str(), ttl), (100, "ci", Some(60)));
        assert_eq!(record.kind(), PushKind::Note);
        assert!(read_queued(r#"{"at":1,"push":{"v":1,"op":"forget","source":"ci"}}"#).is_err());
    }
}
