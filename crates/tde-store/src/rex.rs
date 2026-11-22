//! `rex events --json` lines (decision 25: in Rex, read `rex events` first and use
//! hooks only for the gaps).
//!
//! A terminal event arrives wrapped twice: a `session_event` around a `block_event`
//! that names the block. Two block events matter:
//!
//! - `child_exited`: the program in the block exited, idle on 0 and error otherwise.
//! - an agent status a block emits through OSC 7501: any block event whose payload
//!   carries `state` set to one of tde's state names.
//!
//! Every other line is ignored, as Rex asks of clients ("ignore fields you don't
//! recognize"). The precedence itself lives in [`crate::Statuses::fold`].

use serde_json::Value;

use crate::event::{Event, Panes, Source};
use crate::signal::{BlockKind, Signal};

/// The event in one `rex events --json` line, or `None` for one tde ignores.
pub fn parse_line(line: &str, at: i64) -> Option<Event> {
    let v: Value = serde_json::from_str(line).ok()?;
    if v.get("type")?.as_str()? != "session_event" {
        return None;
    }
    let outer = v.get("payload")?;
    let session = outer.get("session_id").and_then(Value::as_str);
    let inner = outer.get("event")?;
    if inner.get("type")?.as_str()? != "block_event" {
        return None;
    }
    let block = inner.pointer("/payload/block_id")?.as_str()?;
    let name = inner.pointer("/payload/name")?.as_str()?;
    let payload = inner.pointer("/payload/payload").unwrap_or(&Value::Null);
    let signal = if name == "child_exited" {
        match payload.get("exit_code").and_then(Value::as_i64) {
            Some(0) | None => Signal::Idle,
            Some(code) => Signal::Failed {
                message: Some(format!("exit {code}")),
            },
        }
    } else {
        let message = payload
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_owned);
        match payload.get("state").and_then(Value::as_str)? {
            "working" => Signal::Working,
            "blocked" => Signal::Blocked {
                kind: BlockKind::Input,
                message,
            },
            "idle" => Signal::Idle,
            "done" => Signal::Done,
            "error" => Signal::Failed { message },
            _ => return None,
        }
    };
    Some(Event {
        at,
        agent: "rex".into(),
        event: name.to_owned(),
        session: session.map(str::to_owned),
        pane: Panes {
            rex: Some(block.to_owned()),
            ..Panes::default()
        },
        cwd: None,
        signal,
        source: Source::Rex,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(name: &str, payload: &str) -> String {
        format!(
            r#"{{"type":"session_event","payload":{{"session_id":"session:01","event":{{"type":"block_event","payload":{{"block_id":"block:01","creator_name":"com.superlogical.terminal","name":"{name}","payload":{payload}}}}}}}}}"#
        )
    }

    #[test]
    fn child_exit_and_custom_status() {
        let e = parse_line(&line("child_exited", r#"{"exit_code":2}"#), 7).expect("event");
        assert_eq!(e.key(), "rex:block:01");
        assert_eq!(e.source, Source::Rex);
        assert!(matches!(e.signal, Signal::Failed { .. }));
        let e = parse_line(&line("agent", r#"{"state":"done"}"#), 7).expect("event");
        assert_eq!(e.signal, Signal::Done);
    }

    #[test]
    fn other_lines_are_ignored() {
        assert_eq!(parse_line(&line("bell", "{}"), 0), None);
        assert_eq!(
            parse_line(r#"{"type":"session_created","payload":{}}"#, 0),
            None
        );
        assert_eq!(parse_line("not json", 0), None);
    }
}
