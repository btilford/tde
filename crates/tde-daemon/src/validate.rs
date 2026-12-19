//! What a pushed record must be before the daemon keeps it: one check shared by the
//! daemon and `tde push`, which runs it before it sends.
//!
//! Names that tde acts on are checked by the rules tde already has, and a bad one
//! is refused, never rewritten: a ticket id ([`TicketId`]), a branch
//! ([`branch_name`]), a pane id (`<mux>:<id>`), a working directory (absolute), a URL
//! (`http` or `https` only). Free text (a note, a label, a message, a ticket's
//! description) is kept, with terminal control characters and bidirectional
//! overrides stripped, so nothing pushed can move the cursor, clear a screen or
//! reorder what a surface shows. A ticket keeps its newlines and tabs (its
//! description is markdown); every other string is one line.
//!
//! A pushed value is data, never a command: none of it is executed, opened or passed
//! to a shell. A URL is shown, and opened only when the user presses a key for it.

use std::path::Path;
use std::time::Duration;

use tde_core::mux::MuxKind;
use tde_core::names::{TicketId, branch_name};
use tde_core::ticket::{FieldType, FieldValue, Ticket};
use tde_proto::ipc::{
    AgentStatusRecord, CheckRecord, ErrorCode, Failure, LinkRecord, NoteRecord, Record, Target,
};

/// The longest time to live a push may ask for: 7 days. A longer one is lowered to
/// it, as the contract says; a record with no `ttl` stays until its source forgets
/// it or the daemon stops.
pub const MAX_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// The longest source name, in bytes.
pub const MAX_SOURCE_BYTES: usize = 64;

/// The longest one-line text (a note, a check's name, a label, a message), in
/// characters, after stripping.
pub const MAX_TEXT_CHARS: usize = 512;

/// The longest URL, in bytes.
pub const MAX_URL_BYTES: usize = 2048;

/// A push, checked: its time to live (capped) and its record, stripped.
#[derive(Debug, Clone, PartialEq)]
pub struct Checked {
    /// How long to keep it; `None` keeps it until its source forgets it.
    pub ttl: Option<Duration>,
    /// The record, with control characters stripped from its text.
    pub record: Record,
}

/// Check a push from `source` with `ttl` seconds: refuse what tde would act on
/// wrongly, strip what it would only show.
pub fn check_push(source: &str, ttl: Option<u64>, record: Record) -> Result<Checked, Failure> {
    check_source(source)?;
    let ttl = match ttl {
        Some(0) => return Err(refused("ttl must be at least 1 second")),
        Some(s) => Some(Duration::from_secs(s).min(MAX_TTL)),
        None => None,
    };
    let record = match record {
        Record::WorkItem(t) => Record::WorkItem(Box::new(ticket(*t)?)),
        Record::Check(c) => Record::Check(check(c)?),
        Record::Link(l) => Record::Link(link(l)?),
        Record::AgentStatus(a) => Record::AgentStatus(agent(a)?),
        Record::Note(n) => Record::Note(note(n)?),
    };
    Ok(Checked { ttl, record })
}

/// A source name: 1 to [`MAX_SOURCE_BYTES`] bytes of ASCII letters, digits and
/// `. _ - : / @ %`, starting with a letter or digit. Enough for `ci-watch` and
/// `mcp:claude/tmux:%3`, and nothing a terminal or a shell reads specially.
pub fn check_source(source: &str) -> Result<(), Failure> {
    let ok = !source.is_empty()
        && source.len() <= MAX_SOURCE_BYTES
        && source.starts_with(|c: char| c.is_ascii_alphanumeric())
        && source.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':' | '/' | '@' | '%')
        });
    if ok {
        Ok(())
    } else {
        Err(refused(format!(
            "source {source:?} is not a source name: 1 to {MAX_SOURCE_BYTES} letters, digits \
             or `._-:/@%`, starting with a letter or digit"
        )))
    }
}

/// Whether `pane` names a pane as the wire does: `<mux>:<id>`, with a multiplexer
/// tde knows and an id with no control characters.
pub fn is_pane_id(pane: &str) -> bool {
    pane.split_once(':').is_some_and(|(mux, id)| {
        MuxKind::ALL.iter().any(|k| k.name() == mux) && !id.is_empty() && !id.chars().any(is_unsafe)
    })
}

/// The longest multiplexer server a client may name, in bytes: a tmux socket path
/// (the kernel's own limit for one is near 100) or a Rex server.
pub const MAX_SERVER_BYTES: usize = 1024;

/// A multiplexer server a client asks the daemon to read (`get panes`'s `server`),
/// which the daemon passes to the multiplexer as one argument, never to a shell:
///
/// - tmux: an absolute socket path (`tmux -S`);
/// - Rex: a server as `rex -S` takes it: a Unix socket (an absolute path, or
///   `unix:` and one), which may hold spaces as a tmux socket path may (macOS keeps
///   them under `Application Support`); else a host label or an address, with no
///   whitespace. Never starting with `-`;
/// - zellij has no server to name.
///
/// Each at most [`MAX_SERVER_BYTES`], with no control or invisible formatting
/// character. Refused, never rewritten.
pub fn check_mux_server(kind: MuxKind, server: &str) -> Result<(), Failure> {
    let plain =
        !server.is_empty() && server.len() <= MAX_SERVER_BYTES && !server.chars().any(is_unsafe);
    let (ok, what) = match kind {
        MuxKind::Tmux => (
            plain && server.starts_with('/'),
            "an absolute tmux socket path",
        ),
        MuxKind::Rex => (
            plain
                && !server.starts_with('-')
                && (is_rex_socket(server) || !server.chars().any(char::is_whitespace)),
            "a Rex server: a Unix socket path, or a host label or address with no \
             whitespace, not starting with `-`",
        ),
        MuxKind::Zellij => return Err(refused("zellij has no server to name")),
    };
    if ok {
        Ok(())
    } else {
        Err(refused(format!(
            "server {server:?} is not {what}, of at most {MAX_SERVER_BYTES} bytes without \
             control or invisible formatting characters"
        )))
    }
}

/// Whether a Rex server names a Unix socket: an absolute path, or `unix:` and one.
fn is_rex_socket(server: &str) -> bool {
    let path = server
        .strip_prefix("unix://")
        .or_else(|| server.strip_prefix("unix:"))
        .unwrap_or(server);
    path.starts_with('/')
}

/// A character no pushed name or URL may hold, and that is stripped from text: a
/// control character (C0, DEL, C1), or an invisible one that reorders or breaks a
/// line (see [`is_invisible`]).
pub fn is_unsafe(c: char) -> bool {
    c.is_control() || is_invisible(c)
}

/// The bidirectional embeddings, overrides and isolates (U+202A to U+202E, U+2066
/// to U+2069), the directional marks (U+200E, U+200F, U+061C), and the line and
/// paragraph separators (U+2028, U+2029): format characters a terminal does not
/// show, which can reorder what it does or break a line.
pub const fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{061c}'
            | '\u{2028}'
            | '\u{2029}'
    )
}

/// `s` without the characters of [`is_unsafe`]. With `lines`, newlines and tabs
/// stay.
pub fn strip(s: &str, lines: bool) -> String {
    s.chars()
        .filter(|&c| !is_unsafe(c) || (lines && matches!(c, '\n' | '\t')))
        .collect()
}

fn refused(message: impl Into<String>) -> Failure {
    Failure::new(ErrorCode::Refused, message)
}

/// One line of text, stripped, non-empty and at most [`MAX_TEXT_CHARS`].
fn text(what: &str, s: &str) -> Result<String, Failure> {
    let s = strip(s, false);
    let n = s.chars().count();
    if s.trim().is_empty() {
        return Err(refused(format!("{what} is empty")));
    }
    if n > MAX_TEXT_CHARS {
        return Err(refused(format!(
            "{what} is {n} characters, the limit is {MAX_TEXT_CHARS}"
        )));
    }
    Ok(s)
}

fn optional_text(what: &str, s: Option<String>) -> Result<Option<String>, Failure> {
    s.map(|s| text(what, &s)).transpose()
}

/// An `http` or `https` URL, refused otherwise: the only kind a surface opens.
pub fn check_url(url: &str) -> Result<(), Failure> {
    let lower = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    let http = lower.starts_with("http://") || lower.starts_with("https://");
    let rest = url.split_once("://").map_or("", |(_, r)| r);
    if !http || rest.is_empty() {
        return Err(refused(format!(
            "url {url:?} is not an http or https URL: only those are shown and opened"
        )));
    }
    if url.len() > MAX_URL_BYTES {
        return Err(refused(format!(
            "url is {} bytes, the limit is {MAX_URL_BYTES}",
            url.len()
        )));
    }
    if url.chars().any(|c| is_unsafe(c) || c.is_whitespace()) {
        return Err(refused(format!(
            "url {url:?} has a space, control or invisible formatting character"
        )));
    }
    Ok(())
}

fn branch(name: &str) -> Result<(), Failure> {
    // `branch_name` refuses controls and whitespace; the invisible format
    // characters are refused here too.
    if name.chars().any(is_invisible) {
        return Err(refused(format!(
            "branch name {name:?} has an invisible formatting character"
        )));
    }
    branch_name(name)
        .map(drop)
        .map_err(|e| refused(e.to_string()))
}

fn ticket_id(id: &str) -> Result<(), Failure> {
    TicketId::new(id)
        .map(drop)
        .map_err(|e| refused(e.to_string()))
}

fn pane(id: &str) -> Result<(), Failure> {
    if is_pane_id(id) {
        Ok(())
    } else {
        Err(refused(format!(
            "pane {id:?} is not a pane id: expected rex:, tmux: or zellij:<id>"
        )))
    }
}

fn target(t: &Target) -> Result<(), Failure> {
    match t {
        Target::Ticket { id } => ticket_id(id),
        Target::Branch { name } => branch(name),
        Target::Pane { id } => pane(id),
        _ => Err(refused("a target type this daemon does not know")),
    }
}

/// A ticket: its id is checked by its type, and its URLs (links and `url` fields)
/// as every pushed URL is, before anything is stripped; its text is stripped,
/// keeping newlines, and the result checked again by the type.
fn ticket(t: Ticket) -> Result<Ticket, Failure> {
    // Stricter than a ticket source, whose URLs may use any scheme: a pushed
    // ticket's are http(s) only, like every other pushed URL.
    for l in &t.links {
        check_url(l.url.as_str())?;
    }
    for f in t.fields.iter().filter(|f| f.kind == FieldType::Url) {
        match &f.value {
            FieldValue::Text(u) => check_url(u)?,
            FieldValue::List(us) => us.iter().try_for_each(|u| check_url(u))?,
            FieldValue::Int(_) => {}
        }
    }
    fn walk(v: &mut serde_json::Value) {
        match v {
            serde_json::Value::String(s) => *s = strip(s, true),
            serde_json::Value::Array(a) => a.iter_mut().for_each(walk),
            serde_json::Value::Object(o) => o.values_mut().for_each(walk),
            _ => {}
        }
    }
    let mut v = serde_json::to_value(&t).map_err(|e| refused(e.to_string()))?;
    walk(&mut v);
    let stripped: Ticket = serde_json::from_value(v)
        .map_err(|e| refused(format!("not a valid ticket once stripped: {e}")))?;
    Ok(stripped)
}

fn check(c: CheckRecord) -> Result<CheckRecord, Failure> {
    if let Some(b) = &c.branch {
        branch(b)?;
    }
    if let Some(u) = &c.url {
        check_url(u)?;
    }
    Ok(CheckRecord {
        name: text("check name", &c.name)?,
        change: optional_text("change", c.change)?,
        ..c
    })
}

fn link(l: LinkRecord) -> Result<LinkRecord, Failure> {
    target(&l.target)?;
    check_url(&l.url)?;
    Ok(LinkRecord {
        label: optional_text("label", l.label)?,
        ..l
    })
}

fn agent(a: AgentStatusRecord) -> Result<AgentStatusRecord, Failure> {
    if let Some(p) = &a.pane {
        pane(p)?;
    }
    if let Some(cwd) = &a.cwd
        && (!Path::new(cwd).is_absolute() || cwd.chars().any(is_unsafe))
    {
        return Err(refused(format!(
            "cwd {cwd:?} is not an absolute path without control or invisible \
             formatting characters"
        )));
    }
    Ok(AgentStatusRecord {
        agent: text("agent", &a.agent)?,
        message: optional_text("message", a.message)?,
        session: optional_text("session", a.session)?,
        ..a
    })
}

fn note(n: NoteRecord) -> Result<NoteRecord, Failure> {
    if let Some(t) = &n.target {
        target(t)?;
    }
    Ok(NoteRecord {
        text: text("note text", &n.text)?,
        ..n
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tde_proto::ipc::{AgentPhase, CheckStatus};

    fn refused_by(r: Result<Checked, Failure>) -> String {
        match r {
            Err(f) => {
                assert_eq!(f.code, ErrorCode::Refused);
                f.message
            }
            Ok(c) => panic!("taken: {c:?}"),
        }
    }

    fn note_on(target: Target) -> Record {
        Record::Note(NoteRecord {
            text: "hi".into(),
            target: Some(target),
        })
    }

    fn a_check() -> CheckRecord {
        CheckRecord {
            name: "build".into(),
            state: CheckStatus::Passed,
            branch: Some("feature/x".into()),
            change: None,
            url: Some("https://example.com/ci/1".into()),
            at: 1,
        }
    }

    #[test]
    fn sources_are_names() {
        for ok in ["ci-watch", "mcp:claude/tmux:%3", "sync@my-host", "a"] {
            check_source(ok).expect("ok");
        }
        for bad in ["", "-x", "has space", "a\u{1b}[2J", "a;rm", &"x".repeat(65)] {
            assert!(check_source(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn ttl_is_capped_and_never_zero() {
        let n = || {
            note_on(Target::Branch {
                name: "main".into(),
            })
        };
        let c = check_push("s", Some(10 * MAX_TTL.as_secs()), n()).expect("ok");
        assert_eq!(c.ttl, Some(MAX_TTL));
        assert_eq!(
            check_push("s", Some(5), n()).expect("ok").ttl,
            Some(Duration::from_secs(5))
        );
        assert_eq!(check_push("s", None, n()).expect("ok").ttl, None);
        refused_by(check_push("s", Some(0), n()));
    }

    #[test]
    fn names_tde_acts_on_are_refused_never_rewritten() {
        let m = refused_by(check_push(
            "s",
            None,
            note_on(Target::Ticket {
                id: "bad id".into(),
            }),
        ));
        assert!(m.contains("ticket id"), "{m}");
        let m = refused_by(check_push(
            "s",
            None,
            note_on(Target::Branch {
                name: "a..b".into(),
            }),
        ));
        assert!(m.contains("branch"), "{m}");
        refused_by(check_push(
            "s",
            None,
            note_on(Target::Pane {
                id: "screen:1".into(),
            }),
        ));
        let bad_branch = CheckRecord {
            branch: Some("x\u{1b}y".into()),
            ..a_check()
        };
        refused_by(check_push("s", None, Record::Check(bad_branch)));
        let relative = AgentStatusRecord {
            agent: "claude".into(),
            phase: AgentPhase::Working,
            message: None,
            session: None,
            pane: Some("tmux:%3".into()),
            cwd: Some("path/to/project".into()),
            at: 1,
        };
        refused_by(check_push("s", None, Record::AgentStatus(relative)));
    }

    #[test]
    fn only_http_urls_are_taken() {
        for bad in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "ssh://my-host",
            "https://",
            "https://example.com/a b",
        ] {
            let c = CheckRecord {
                url: Some(bad.into()),
                ..a_check()
            };
            refused_by(check_push("s", None, Record::Check(c)));
            let l = Record::Link(LinkRecord {
                target: Target::Branch {
                    name: "main".into(),
                },
                url: bad.into(),
                label: None,
            });
            refused_by(check_push("s", None, l));
        }
        check_push("s", None, Record::Check(a_check())).expect("ok");
    }

    #[test]
    fn control_characters_are_stripped_from_text() {
        let n = Record::Note(NoteRecord {
            text: "\u{1b}deploy\u{7}\n done\u{202e}!\u{9b}".into(),
            target: None,
        });
        let c = check_push("s", None, n).expect("ok");
        assert_eq!(
            c.record,
            Record::Note(NoteRecord {
                text: "deploy done!".into(),
                target: None
            })
        );
        // Nothing left: refused.
        let n = Record::Note(NoteRecord {
            text: "\u{1b}\u{7}".into(),
            target: None,
        });
        refused_by(check_push("s", None, n));
    }

    #[test]
    fn a_ticket_keeps_its_lines_and_loses_its_escapes() {
        let t: Ticket = serde_json::from_value(serde_json::json!({
            "id": "ABC-1",
            "title": "fix \u{1b}[31mit",
            "description": "line one\nline\ttwo\u{1b}]8;;x\u{7}",
        }))
        .expect("ok");
        let c = check_push("s", None, Record::WorkItem(Box::new(t))).expect("ok");
        let Record::WorkItem(t) = c.record else {
            panic!("not a ticket")
        };
        assert_eq!(t.title.as_deref(), Some("fix [31mit"));
        assert_eq!(t.description.as_deref(), Some("line one\nline\ttwo]8;;x"));
    }

    /// Every invisible format character, escaped: none is let into a name or a URL.
    const INVISIBLE: [char; 13] = [
        '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{200e}', '\u{200f}', '\u{061c}', '\u{2028}',
    ];

    #[test]
    fn invisible_formatting_is_refused_in_names_and_urls() {
        for c in INVISIBLE.into_iter().chain(['\u{2029}']) {
            let url = format!("https://example.com/{c}fdp.exe");
            let link = Record::Link(LinkRecord {
                target: Target::Branch {
                    name: "main".into(),
                },
                url,
                label: None,
            });
            refused_by(check_push("s", None, link));
            refused_by(check_push(
                "s",
                None,
                note_on(Target::Pane {
                    id: format!("tmux:%3{c}"),
                }),
            ));
            refused_by(check_push(
                "s",
                None,
                note_on(Target::Branch {
                    name: format!("feature/{c}x"),
                }),
            ));
            let cwd = AgentStatusRecord {
                agent: "claude".into(),
                phase: AgentPhase::Working,
                message: None,
                session: None,
                pane: None,
                cwd: Some(format!("/path/to/{c}project")),
                at: 1,
            };
            refused_by(check_push("s", None, Record::AgentStatus(cwd)));
            assert!(!is_pane_id(&format!("rex:{c}1")));
        }
    }

    #[test]
    fn a_mux_server_is_a_socket_path_or_a_rex_server() {
        let ok = |k, s: &str| check_mux_server(k, s).is_ok();
        assert!(ok(MuxKind::Tmux, "/path/to/tmux-1000/default"));
        assert!(ok(MuxKind::Rex, "my-host"));
        assert!(ok(MuxKind::Rex, "192.0.2.7:7070"));
        assert!(ok(MuxKind::Rex, "/path/to/rex.sock"));
        // A socket path may hold a space, as on macOS; it is one argument.
        assert!(ok(MuxKind::Rex, "/path/to/Application Support/rex.sock"));
        assert!(ok(
            MuxKind::Rex,
            "unix:///path/to/Application Support/rex.sock"
        ));
        let long = format!("/{}", "a".repeat(MAX_SERVER_BYTES));
        for (k, s) in [
            (MuxKind::Tmux, ""),
            (MuxKind::Tmux, "default"),
            (MuxKind::Tmux, "-L x"),
            (MuxKind::Tmux, "/path/to/a\nb"),
            (MuxKind::Tmux, "/path/to/\u{1b}[2J"),
            (MuxKind::Tmux, "/path/\u{202e}x"),
            (MuxKind::Tmux, long.as_str()),
            (MuxKind::Rex, ""),
            (MuxKind::Rex, "-S"),
            (MuxKind::Rex, "--autostart=true"),
            (MuxKind::Rex, "my host"),
            (MuxKind::Rex, "unix:relative path"),
            (MuxKind::Rex, "/path/to/a\nb"),
            (MuxKind::Rex, "my-host\t"),
            (MuxKind::Rex, "my\u{7f}host"),
            (MuxKind::Zellij, "x"),
        ] {
            let f = check_mux_server(k, s).expect_err(s);
            assert_eq!(f.code, ErrorCode::Refused, "{s:?}");
        }
        assert!(ok(MuxKind::Tmux, &long[..MAX_SERVER_BYTES]));
    }

    #[test]
    fn every_known_mux_names_a_pane_and_no_other_does() {
        for k in MuxKind::ALL {
            assert!(is_pane_id(&format!("{k}:1")), "{k}");
        }
        assert!(!is_pane_id("screen:1"));
        assert!(!is_pane_id("rex:"));
    }

    #[test]
    fn invisible_formatting_is_stripped_from_text() {
        for c in INVISIBLE.into_iter().chain(['\u{2029}']) {
            let n = Record::Note(NoteRecord {
                text: format!("ab{c}cd"),
                target: None,
            });
            let got = check_push("s", None, n).expect("taken");
            assert_eq!(
                got.record,
                Record::Note(NoteRecord {
                    text: "abcd".into(),
                    target: None
                }),
                "{c:?}"
            );
            assert_eq!(strip(&format!("a\n{c}b"), true), "a\nb");
        }
    }

    #[test]
    fn a_tickets_url_fields_are_http_only() {
        let with_field = |url: &str| -> Ticket {
            serde_json::from_value(serde_json::json!({
                "id": "ABC-1",
                "fields": [{"name": "doc", "type": "url", "position": 1, "label": "Doc", "value": url}],
            }))
            .expect("ticket")
        };
        for bad in ["javascript:alert(1)", "https://example.com/\u{202e}x"] {
            let m = refused_by(check_push(
                "s",
                None,
                Record::WorkItem(Box::new(with_field(bad))),
            ));
            assert!(m.contains("url"), "{m}");
        }
        check_push(
            "s",
            None,
            Record::WorkItem(Box::new(with_field("https://example.com/doc"))),
        )
        .expect("an https field is taken");
        let link: Ticket = serde_json::from_value(serde_json::json!({
            "id": "ABC-1",
            "links": [{"url": "obsidian://open?vault=x"}],
        }))
        .expect("ticket");
        refused_by(check_push("s", None, Record::WorkItem(Box::new(link))));
    }

    #[test]
    fn long_text_is_refused() {
        let n = Record::Note(NoteRecord {
            text: "x".repeat(MAX_TEXT_CHARS + 1),
            target: None,
        });
        refused_by(check_push("s", None, n));
    }
}
