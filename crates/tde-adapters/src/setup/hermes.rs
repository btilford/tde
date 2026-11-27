//! `~/.hermes/config.yaml` and `~/.hermes/shell-hooks-allowlist.json`: Hermes shell
//! hooks (v0.23.1).
//!
//! `config.yaml` holds every Hermes setting and other tools' hooks (a notes indexer's among
//! them), so tde edits it as text: it adds or removes only its own one-line list items
//! under `hooks:`, keeping comments and layout. A YAML round trip would drop both. As
//! a guard, every edit is re-parsed and compared with the original: if anything other
//! than tde's entries differs, the edit is refused and the file is left alone.
//!
//! The gateway never prompts for consent, so each hook also needs an allowlist entry,
//! keyed on the exact command string. The gateway re-reads both within about 30 s.

use serde_json::Value;

use super::json::Json;
use super::{Report, SetupError, hook_command, is_tde_hook};

/// The events tde hooks. Not `pre_llm_call`: its payload carries the whole
/// conversation history every turn. `pre_tool_call` is a payload-free heartbeat.
pub const EVENTS: [&str; 9] = [
    "on_session_open",
    "on_session_start",
    "on_stream_start",
    "pre_tool_call",
    "on_human_input_request",
    "on_human_input_resolved",
    "on_session_end",
    "agent_loop_stopped",
    "on_session_finalize",
];

const AGENT: &str = "hermes";

/// The hook commands for `bin`, by event.
pub fn commands(bin: &str) -> Vec<(&'static str, String)> {
    EVENTS
        .iter()
        .map(|e| (*e, hook_command(bin, AGENT, e)))
        .collect()
}

fn parse_yaml(text: &str) -> Result<Value, SetupError> {
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_saphyr::from_str::<Value>(text).map_err(|e| SetupError::Parse {
        format: "YAML",
        message: e.to_string(),
    })
}

/// `hooks:` as a map from event to its entries, with tde's entries and empty events
/// dropped, plus every other top-level key: what must not change.
fn foreign(v: &Value) -> Result<(Value, Value), SetupError> {
    let mut top = match v {
        Value::Null => serde_json::Map::new(),
        Value::Object(m) => m.clone(),
        _ => return Err(SetupError::Shape("config.yaml is not a mapping".into())),
    };
    let mut hooks = match top.remove("hooks") {
        None | Some(Value::Null) => serde_json::Map::new(),
        Some(Value::Object(m)) => m,
        Some(_) => {
            return Err(SetupError::Shape(
                "config.yaml: hooks is not a mapping".into(),
            ));
        }
    };
    for entries in hooks.values_mut() {
        if let Value::Array(a) = entries {
            a.retain(|e| {
                !e.get("command")
                    .and_then(Value::as_str)
                    .is_some_and(|c| is_tde_hook(c, AGENT))
            });
        }
    }
    hooks.retain(|_, e| !matches!(e, Value::Null) && !matches!(e, Value::Array(a) if a.is_empty()));
    Ok((Value::Object(top), Value::Object(hooks)))
}

/// tde's `(event, command)` hooks in the parsed config.
fn ours(v: &Value) -> Vec<(String, String)> {
    let Some(Value::Object(hooks)) = v.get("hooks") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (event, entries) in hooks {
        let Value::Array(a) = entries else { continue };
        for c in a
            .iter()
            .filter_map(|e| e.get("command").and_then(Value::as_str))
        {
            if is_tde_hook(c, AGENT) {
                out.push((event.clone(), c.to_owned()));
            }
        }
    }
    out
}

/// Refuse `after` unless it differs from `before` only in tde's entries.
fn guard(before: &str, after: &str) -> Result<(), SetupError> {
    let a = foreign(&parse_yaml(before)?)?;
    let b = foreign(&parse_yaml(after).map_err(|_| {
        SetupError::Shape("config.yaml: the merged file would not parse; edit it by hand".into())
    })?)?;
    if a == b {
        Ok(())
    } else {
        Err(SetupError::Shape(
            "config.yaml: merging would change settings other than tde's hooks; edit it by hand"
                .into(),
        ))
    }
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// Blank or comment only: does not end a block.
fn is_filler(line: &str) -> bool {
    let t = line.trim();
    t.is_empty() || t.starts_with('#')
}

/// `key:` with nothing after it but a comment.
fn bare_key<'a>(line: &'a str, key: Option<&str>) -> Option<&'a str> {
    let t = line.trim_start();
    let (k, rest) = t.split_once(':')?;
    let rest = rest.trim();
    if !(rest.is_empty() || rest.starts_with('#')) || k.is_empty() || k.contains(' ') {
        return None;
    }
    key.is_none_or(|want| want == k).then_some(k)
}

/// The value of a `- command: <scalar>` line.
fn item_command(line: &str) -> Option<String> {
    let rest = line.trim_start().strip_prefix('-')?.trim_start();
    let value = rest.strip_prefix("command:")?;
    serde_saphyr::from_str::<String>(value.trim()).ok()
}

fn yaml_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', r"\\").replace('"', "\\\""))
}

/// Where the top-level `hooks:` block is: its key line and one past its last line.
fn hooks_block(lines: &[String]) -> Result<Option<(usize, usize)>, SetupError> {
    let Some(start) = lines
        .iter()
        .position(|l| l.starts_with("hooks:") || l.starts_with("hooks :"))
    else {
        return Ok(None);
    };
    if bare_key(&lines[start], Some("hooks")).is_none() {
        return Err(SetupError::Shape(
            "config.yaml: `hooks:` is not a block mapping (flow style or inline); edit it by hand"
                .into(),
        ));
    }
    let mut end = start + 1;
    for (i, l) in lines.iter().enumerate().skip(start + 1) {
        if is_filler(l) {
            continue;
        }
        if indent(l) == 0 {
            break;
        }
        end = i + 1;
    }
    Ok(Some((start, end)))
}

fn split_lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_owned).collect()
}

fn join_lines(lines: &[String]) -> String {
    let mut s = lines.join("\n");
    s.push('\n');
    s
}

/// `text` with tde's hooks for every event, running `bin`. Already installed with
/// this `bin`: unchanged. tde hooks with another `bin` are replaced.
pub fn install_config(text: &str, bin: &str) -> Result<String, SetupError> {
    let before = parse_yaml(text)?;
    foreign(&before)?;
    let want = commands(bin);
    let have = ours(&before);
    if want
        .iter()
        .all(|(e, c)| have.iter().any(|(he, hc)| he == e && hc == c))
        && have.len() == want.len()
    {
        return Ok(text.to_owned());
    }
    let stripped = uninstall_config(text)?;
    let mut lines = split_lines(&stripped);
    if text.trim().is_empty() {
        lines.clear();
    }

    let (start, mut end) = match hooks_block(&lines)? {
        Some(b) => b,
        None => {
            while lines.last().is_some_and(|l| l.trim().is_empty()) {
                lines.pop();
            }
            lines.push("hooks:".into());
            (lines.len() - 1, lines.len())
        }
    };
    let child = lines[start + 1..end]
        .iter()
        .find(|l| !is_filler(l))
        .map_or(2, |l| indent(l));

    for (event, cmd) in &want {
        let item = |ind: usize| format!("{}- command: {}", " ".repeat(ind), yaml_quote(cmd));
        let key_at = (start + 1..end)
            .find(|&i| indent(&lines[i]) == child && bare_key(&lines[i], Some(event)).is_some());
        if let Some(k) = key_at {
            // The event's own block: up to the next line at or above the key's indent.
            let mut last = k;
            let mut item_indent = None;
            for (i, l) in lines.iter().enumerate().take(end).skip(k + 1) {
                if is_filler(l) {
                    continue;
                }
                if indent(l) < child || (indent(l) == child && !l.trim_start().starts_with('-')) {
                    break;
                }
                item_indent.get_or_insert(indent(l));
                last = i;
            }
            lines.insert(last + 1, item(item_indent.unwrap_or(child + 2)));
        } else if lines[start + 1..end]
            .iter()
            .any(|l| indent(l) == child && l.trim_start().starts_with(&format!("{event}:")))
        {
            return Err(SetupError::Shape(format!(
                "config.yaml: hooks.{event} is not a block list; edit it by hand"
            )));
        } else {
            lines.insert(end, format!("{}{event}:", " ".repeat(child)));
            lines.insert(end + 1, item(child + 2));
            end += 1;
        }
        end += 1;
    }
    let out = join_lines(&lines);
    guard(text, &out)?;
    Ok(out)
}

/// `text` without tde's hooks. An event key, and `hooks:` itself, go only when tde's
/// removal empties them.
pub fn uninstall_config(text: &str) -> Result<String, SetupError> {
    let before = parse_yaml(text)?;
    if ours(&before).is_empty() {
        return Ok(text.to_owned());
    }
    let mut lines = split_lines(text);
    let Some((start, mut end)) = hooks_block(&lines)? else {
        return Ok(text.to_owned());
    };
    // tde's items are single lines it wrote itself.
    let mut i = start + 1;
    while i < end {
        if item_command(&lines[i]).is_some_and(|c| is_tde_hook(&c, AGENT)) {
            lines.remove(i);
            end -= 1;
        } else {
            i += 1;
        }
    }
    // Event keys left with no entries.
    let child = lines[start + 1..end]
        .iter()
        .find(|l| !is_filler(l))
        .map(|l| indent(l));
    if let Some(child) = child {
        let mut i = start + 1;
        while i < end {
            let is_key = indent(&lines[i]) == child && bare_key(&lines[i], None).is_some();
            let empty = is_key
                && lines[i + 1..end]
                    .iter()
                    .find(|l| !is_filler(l))
                    .is_none_or(|l| {
                        indent(l) < child
                            || (indent(l) == child && !l.trim_start().starts_with('-'))
                    });
            if empty {
                lines.remove(i);
                end -= 1;
            } else {
                i += 1;
            }
        }
    }
    if lines[start + 1..end].iter().all(|l| is_filler(l)) {
        lines.drain(start..end);
    }
    let out = join_lines(&lines);
    guard(text, &out)?;
    if !ours(&parse_yaml(&out)?).is_empty() {
        return Err(SetupError::Shape(
            "config.yaml: a tde hook is not on one line; remove it by hand".into(),
        ));
    }
    Ok(out)
}

/// tde's `(event, command)` hooks in `config.yaml`.
pub fn installed(text: &str) -> Result<Vec<(String, String)>, SetupError> {
    Ok(ours(&parse_yaml(text)?))
}

/// What `config.yaml` holds.
pub fn status_config(text: &str) -> Result<Report, SetupError> {
    let v = parse_yaml(text)?;
    let have = ours(&v);
    let (_, others) = foreign(&v)?;
    let mut r = Report {
        others: others.as_object().map_or(0, |m| {
            m.values().filter_map(Value::as_array).map(Vec::len).sum()
        }),
        ..Report::default()
    };
    for e in EVENTS {
        if have.iter().any(|(he, _)| he == e) {
            r.installed.push(e.to_owned());
        } else {
            r.missing.push(e.to_owned());
        }
    }
    Ok(r)
}

fn parse_allowlist(text: Option<&str>) -> Result<Json, SetupError> {
    let text = text.unwrap_or("").trim();
    let v = if text.is_empty() {
        Json::Object(Vec::new())
    } else {
        Json::parse(text).map_err(|e| SetupError::Parse {
            format: "JSON",
            message: e.to_string(),
        })?
    };
    match v.get("approvals") {
        None | Some(Json::Array(_)) if matches!(v, Json::Object(_)) => Ok(v),
        _ => Err(SetupError::Shape(
            "shell-hooks-allowlist.json: expected {\"approvals\": [...]}; edit it by hand".into(),
        )),
    }
}

fn approval_command(a: &Json) -> Option<(&str, &str)> {
    Some((a.get("event")?.as_str()?, a.get("command")?.as_str()?))
}

/// The allowlist with an approval for each of tde's `commands`, and none for a tde
/// hook that is no longer configured.
pub fn install_allowlist(
    text: Option<&str>,
    commands: &[(&str, String)],
) -> Result<String, SetupError> {
    let mut root = parse_allowlist(text)?;
    let before = root.clone();
    let Some(Json::Array(approvals)) = root.entry("approvals", || Json::Array(Vec::new())) else {
        return Err(SetupError::Shape("approvals".into()));
    };
    approvals.retain(|a| {
        approval_command(a).is_none_or(|(e, c)| {
            !is_tde_hook(c, AGENT) || commands.iter().any(|(we, wc)| we == &e && wc == c)
        })
    });
    for (event, cmd) in commands {
        if !approvals
            .iter()
            .any(|a| approval_command(a) == Some((event, cmd.as_str())))
        {
            approvals.push(Json::object([("event", event), ("command", cmd)]));
        }
    }
    match text {
        Some(t) if root == before => Ok(t.to_owned()),
        _ => Ok(root.to_pretty()),
    }
}

/// The allowlist without tde's approvals.
pub fn uninstall_allowlist(text: &str) -> Result<String, SetupError> {
    install_allowlist(Some(text), &[])
}

/// tde's approvals in the allowlist.
pub fn approved(text: Option<&str>) -> Result<Vec<(String, String)>, SetupError> {
    let root = parse_allowlist(text)?;
    let Some(Json::Array(a)) = root.get("approvals") else {
        return Ok(Vec::new());
    };
    Ok(a.iter()
        .filter_map(approval_command)
        .filter(|(_, c)| is_tde_hook(c, AGENT))
        .map(|(e, c)| (e.to_owned(), c.to_owned()))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A config that already holds other tools' hooks, comments and settings.
    const SHARED: &str = "\
# Hermes config
model:
  default: some/model   # keep this comment

hooks:
  pre_tool_call:
    - command: \"/path/to/other-tool/hook.sh\"
      matcher: \"terminal\"
    - command: \"/path/to/other.sh\"
  subagent_stop:
    - command: /path/to/stop.sh

terminal:
  cwd: .
";

    const BIN: &str = "/path/to/tde";

    #[test]
    fn install_keeps_other_hooks_comments_and_settings() {
        let out = install_config(SHARED, BIN).expect("install");
        for keep in [
            "# Hermes config",
            "# keep this comment",
            "/path/to/other-tool/hook.sh",
            "      matcher: \"terminal\"",
            "    - command: /path/to/stop.sh",
            "terminal:\n  cwd: .",
        ] {
            assert!(out.contains(keep), "lost {keep:?}:\n{out}");
        }
        let r = status_config(&out).expect("status");
        assert!(r.complete(), "{r:?}\n{out}");
        assert_eq!(r.others, 3);
        assert!(out.contains(
            "  on_stream_start:\n    - command: \"/path/to/tde hook hermes on_stream_start\""
        ));
        assert!(!out.contains("pre_llm_call"));
        // The block stays where it was: `terminal:` still follows it.
        assert!(out.find("on_session_finalize").expect("x") < out.find("terminal:").expect("y"));
    }

    #[test]
    fn install_appends_to_an_event_other_tools_already_use() {
        let text = "hooks:\n  on_session_end:\n  - command: /path/to/mine.sh\n";
        let out = install_config(text, BIN).expect("install");
        assert!(
            out.starts_with(
                "hooks:\n  on_session_end:\n  - command: /path/to/mine.sh\n  - command: \"/path/to/tde hook hermes on_session_end\"\n"
            ),
            "{out}"
        );
        assert_eq!(uninstall_config(&out).expect("uninstall"), text);
    }

    #[test]
    fn install_is_idempotent_and_uninstall_restores_the_file() {
        let once = install_config(SHARED, BIN).expect("once");
        assert_eq!(install_config(&once, BIN).expect("twice"), once);
        assert_eq!(uninstall_config(&once).expect("uninstall"), SHARED);
        let moved = install_config(&once, "/path/to/new/tde").expect("moved");
        assert_eq!(moved.matches("hook hermes on_stream_start").count(), 1);
        assert!(moved.contains("/path/to/new/tde"));
    }

    #[test]
    fn install_into_a_config_with_no_hooks_block() {
        let text = "model:\n  default: x\n";
        let out = install_config(text, BIN).expect("install");
        assert!(out.starts_with("model:\n  default: x\nhooks:\n  on_session_open:\n"));
        assert_eq!(uninstall_config(&out).expect("uninstall"), text);
        let empty = install_config("", BIN).expect("empty");
        assert!(status_config(&empty).expect("status").complete());
    }

    #[test]
    fn refuses_layouts_it_cannot_edit_as_text() {
        assert!(install_config("hooks: {pre_tool_call: [{command: x}]}\n", BIN).is_err());
        assert!(install_config("hooks:\n  on_session_end: []\n", BIN).is_err());
        assert!(install_config("- a list\n", BIN).is_err());
        assert!(matches!(
            install_config("hooks: [\n", BIN),
            Err(SetupError::Parse { .. })
        ));
    }

    #[test]
    fn allowlist_adds_and_removes_only_tde_approvals() {
        let text = r#"{
  "approvals": [
    {
      "approved_at": "2026-11-01T00:00:00Z",
      "command": "/path/to/other-tool/hook.sh",
      "event": "pre_tool_call"
    }
  ]
}
"#;
        let cmds = commands(BIN);
        let out = install_allowlist(Some(text), &cmds).expect("install");
        assert_eq!(approved(Some(&out)).expect("approved").len(), EVENTS.len());
        assert!(out.contains("\"approved_at\": \"2026-11-01T00:00:00Z\""));
        assert_eq!(install_allowlist(Some(&out), &cmds).expect("again"), out);
        assert_eq!(uninstall_allowlist(&out).expect("uninstall"), text);
        let fresh = install_allowlist(None, &cmds).expect("fresh");
        assert_eq!(
            approved(Some(&fresh)).expect("approved").len(),
            EVENTS.len()
        );
        assert!(install_allowlist(Some("[]"), &cmds).is_err());
    }
}
