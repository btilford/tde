//! `~/.claude/settings.json`: Claude Code hooks.
//!
//! The file is shared (atuin and other tools add their own hooks to it), so tde adds
//! one matcher group per event holding its own command and never edits another
//! group. Keys keep their file order ([`Json`]).

use super::json::Json;
use super::{Report, SetupError, hook_command, is_tde_hook};

/// The events tde hooks: the story's set, plus `StopFailure` for a failed turn, plus
/// `PostToolUse` for the todo and task tools that feed the context sidebar's Checks
/// (decision 43a), plus `PreToolUse` on every tool as a payload-free heartbeat, so a
/// long working turn is not taken for a stalled one.
pub const EVENTS: [&str; 9] = [
    "SessionStart",
    "UserPromptSubmit",
    "PermissionRequest",
    "Notification",
    "Stop",
    "StopFailure",
    "SessionEnd",
    "PostToolUse",
    "PreToolUse",
];

/// The matcher tde's group carries, per event. `PostToolUse` fires on every tool
/// call and pipes the tool's whole output, so tde's group matches only the tools
/// that carry a todo list: `TodoWrite`, and the task tools newer Claude Code builds
/// use instead. `PreToolUse` matches every tool (`*`): tde reads none of its payload
/// ([`tde_store::Signal::Tool`]), it only notes that a tool ran.
pub fn matcher(event: &str) -> Option<&'static str> {
    match event {
        "PostToolUse" => Some("TodoWrite|TaskCreate|TaskUpdate"),
        "PreToolUse" => Some("*"),
        _ => None,
    }
}

const AGENT: &str = "claude";

fn parse(text: Option<&str>) -> Result<Json, SetupError> {
    let text = text.unwrap_or("").trim();
    if text.is_empty() {
        return Ok(Json::Object(Vec::new()));
    }
    let v = Json::parse(text).map_err(|e| SetupError::Parse {
        format: "JSON",
        message: e.to_string(),
    })?;
    if !matches!(v, Json::Object(_)) {
        return Err(SetupError::Shape(
            "settings.json is not a JSON object".into(),
        ));
    }
    Ok(v)
}

fn shape(what: &str) -> SetupError {
    SetupError::Shape(format!("settings.json: {what}; edit it by hand"))
}

/// Whether a matcher group holds a tde hook.
fn group_commands(group: &Json) -> Vec<&str> {
    match group.get("hooks") {
        Some(Json::Array(hooks)) => hooks
            .iter()
            .filter_map(|h| h.get("command").and_then(Json::as_str))
            .collect(),
        _ => Vec::new(),
    }
}

fn is_tde(hook: &Json) -> bool {
    hook.get("command")
        .and_then(Json::as_str)
        .is_some_and(|c| is_tde_hook(c, AGENT))
}

/// Drop tde's hooks from one event's groups, and the groups tde's removal emptied.
/// A group that was empty before stays. Whether anything was removed.
fn strip(groups: &mut Vec<Json>) -> bool {
    let mut emptied = vec![false; groups.len()];
    let mut removed = false;
    for (g, emptied) in groups.iter_mut().zip(emptied.iter_mut()) {
        if let Some(Json::Array(hooks)) = g.get_mut("hooks") {
            let n = hooks.len();
            hooks.retain(|h| !is_tde(h));
            if hooks.len() < n {
                removed = true;
                *emptied = hooks.is_empty();
            }
        }
    }
    let mut it = emptied.into_iter();
    groups.retain(|_| !it.next().unwrap_or(false));
    removed
}

/// Strip every event except those in `keep`, and drop the events tde's removal
/// emptied (an event that was `[]` or `null` before stays). Whether anything changed.
fn strip_events(events: &mut Vec<(String, Json)>, keep: &[&str]) -> bool {
    let mut drop = Vec::new();
    let mut changed = false;
    for (name, v) in events.iter_mut() {
        if keep.contains(&name.as_str()) {
            continue;
        }
        if let Json::Array(groups) = v
            && strip(groups)
        {
            changed = true;
            if groups.is_empty() {
                drop.push(name.clone());
            }
        }
    }
    events.retain(|(k, _)| !drop.contains(k));
    changed
}

/// `text` (the current file, `None` when missing) with tde's hooks for every event,
/// running `bin`. Already installed with this `bin`: the text comes back unchanged.
/// A tde hook with another `bin`, or on an event tde no longer hooks, is removed.
pub fn install(text: Option<&str>, bin: &str) -> Result<String, SetupError> {
    let mut root = parse(text)?;
    let hooks = root
        .entry("hooks", || Json::Object(Vec::new()))
        .ok_or_else(|| shape("not an object"))?;
    let Json::Object(events) = hooks else {
        return Err(shape("\"hooks\" is not an object"));
    };
    let mut changed = strip_events(events, &EVENTS);
    for event in EVENTS {
        let cmd = hook_command(bin, AGENT, event);
        let Some(Json::Array(groups)) = hooks.entry(event, || Json::Array(Vec::new())) else {
            return Err(shape(&format!("\"hooks.{event}\" is not an array")));
        };
        let want = matcher(event);
        let current = groups
            .iter()
            .flat_map(|g| {
                let m = g.get("matcher").and_then(Json::as_str);
                group_commands(g).into_iter().map(move |c| (m, c))
            })
            .filter(|(_, c)| is_tde_hook(c, AGENT))
            .collect::<Vec<_>>();
        if current == [(want, cmd.as_str())] {
            continue;
        }
        strip(groups);
        let mut group = Vec::new();
        if let Some(m) = want {
            group.push(("matcher".into(), Json::String(m.into())));
        }
        group.push((
            "hooks".into(),
            Json::Array(vec![Json::object([("type", "command"), ("command", &cmd)])]),
        ));
        groups.push(Json::Object(group));
        changed = true;
    }
    match (changed, text) {
        (false, Some(t)) => Ok(t.to_owned()),
        _ => Ok(root.to_pretty()),
    }
}

/// `text` without tde's hooks. An event, and the `hooks` object, are removed only
/// when tde's removal empties them; anything already empty stays as it was.
pub fn uninstall(text: &str) -> Result<String, SetupError> {
    let mut root = parse(Some(text))?;
    let Some(Json::Object(events)) = root.get_mut("hooks") else {
        return Ok(text.to_owned());
    };
    if !strip_events(events, &[]) {
        return Ok(text.to_owned());
    }
    if events.is_empty() {
        root.remove("hooks");
    }
    Ok(root.to_pretty())
}

/// What is installed.
pub fn status(text: Option<&str>) -> Result<Report, SetupError> {
    let root = parse(text)?;
    let mut r = Report::default();
    let events = match root.get("hooks") {
        Some(Json::Object(m)) => m.as_slice(),
        _ => &[],
    };
    for (event, groups) in events {
        let Json::Array(groups) = groups else {
            continue;
        };
        for c in groups.iter().flat_map(group_commands) {
            if is_tde_hook(c, AGENT) {
                if !r.installed.contains(event) {
                    r.installed.push(event.clone());
                }
                if let Some(p) = super::hook_program(c)
                    && !r.programs.contains(&p)
                {
                    r.programs.push(p);
                }
            } else {
                r.others += 1;
            }
        }
    }
    r.missing = EVENTS
        .iter()
        .filter(|e| !r.installed.iter().any(|i| i == *e))
        .map(|e| (*e).to_owned())
        .collect();
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file that already holds other tools' hooks (atuin's shape) and settings.
    const SHARED: &str = r#"{
  "model": "opus",
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Bash",
        "hooks": [
          {
            "type": "command",
            "command": "atuin hook claude-code"
          }
        ]
      }
    ],
    "Stop": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "/path/to/notify.sh",
            "timeout": 5
          }
        ]
      }
    ]
  },
  "permissions": {
    "allow": []
  }
}
"#;

    fn json(t: &str) -> Json {
        Json::parse(t).expect("json")
    }

    #[test]
    fn install_into_a_shared_file_keeps_every_other_hook_and_key() {
        let out = install(Some(SHARED), "tde").expect("install");
        let v = json(&out);
        // Other tools' hooks are untouched, in place.
        let stop = v.get("hooks").and_then(|h| h.get("Stop")).expect("Stop");
        let Json::Array(groups) = stop else {
            panic!("array")
        };
        assert_eq!(groups.len(), 2);
        assert_eq!(group_commands(&groups[0]), ["/path/to/notify.sh"]);
        assert_eq!(group_commands(&groups[1]), ["tde hook claude Stop"]);
        assert!(out.contains("atuin hook claude-code"));
        // Top-level keys keep their order.
        let Json::Object(top) = &v else { panic!() };
        let keys: Vec<_> = top.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["model", "hooks", "permissions"]);
        let r = status(Some(&out)).expect("status");
        assert!(r.complete(), "{r:?}");
        assert_eq!(r.others, 2);
    }

    #[test]
    fn install_is_idempotent_and_replaces_an_old_binary_path() {
        let once = install(Some(SHARED), "tde").expect("once");
        assert_eq!(install(Some(&once), "tde").expect("twice"), once);
        let moved = install(Some(&once), "/path/to/tde").expect("moved");
        assert!(!moved.contains("\"tde hook claude Stop\""));
        assert!(moved.contains("/path/to/tde hook claude Stop"));
        assert_eq!(moved.matches("hook claude Stop\"").count(), 1);
    }

    #[test]
    fn install_into_a_missing_or_empty_file() {
        for text in [None, Some(""), Some("{}")] {
            let out = install(text, "tde").expect("install");
            assert!(status(Some(&out)).expect("status").complete());
        }
    }

    #[test]
    fn uninstall_restores_the_shared_file() {
        let out = install(Some(SHARED), "tde").expect("install");
        assert_eq!(uninstall(&out).expect("uninstall"), SHARED);
        let r = status(Some(SHARED)).expect("status");
        assert!(r.installed.is_empty());
        assert_eq!(r.missing.len(), EVENTS.len());
        let fresh = install(None, "tde").expect("install");
        assert_eq!(uninstall(&fresh).expect("uninstall"), "{}\n");
    }

    #[test]
    fn empty_groups_and_events_of_other_tools_survive() {
        let text = "{\n  \"hooks\": {\n    \"Stop\": [\n      {\n        \"matcher\": \"\",\n        \"hooks\": []\n      }\n    ],\n    \"SubagentStop\": [],\n    \"PreCompact\": null\n  }\n}\n";
        let out = install(Some(text), "tde").expect("install");
        assert!(out.contains("\"matcher\": \"\""), "empty group kept: {out}");
        assert!(out.contains("\"SubagentStop\": []") && out.contains("\"PreCompact\": null"));
        assert_eq!(uninstall(&out).expect("uninstall"), text);
        let empty = "{\n  \"hooks\": {}\n}\n";
        assert_eq!(uninstall(empty).expect("uninstall"), empty);
    }

    #[test]
    fn install_removes_tde_hooks_from_events_it_no_longer_uses() {
        let old = r#"{"hooks": {"PreCompact": [{"hooks": [{"type": "command", "command": "tde hook claude PreCompact"}]}]}}"#;
        let out = install(Some(old), "tde").expect("install");
        assert!(!out.contains("PreCompact"), "{out}");
        assert!(status(Some(&out)).expect("status").complete());
    }

    #[test]
    fn pre_tool_use_is_a_heartbeat_on_every_tool_beside_other_tools_hooks() {
        let out = install(Some(SHARED), "tde").expect("install");
        let v = json(&out);
        let Some(Json::Array(groups)) = v.get("hooks").and_then(|h| h.get("PreToolUse")) else {
            panic!("PreToolUse")
        };
        // atuin's group stays first and untouched; tde adds its own with `*`.
        assert_eq!(groups.len(), 2);
        assert_eq!(group_commands(&groups[0]), ["atuin hook claude-code"]);
        assert_eq!(groups[1].get("matcher").and_then(Json::as_str), Some("*"));
        assert_eq!(group_commands(&groups[1]), ["tde hook claude PreToolUse"]);
        // An install made before the heartbeat is incomplete until setup runs again.
        let old = out.replace("tde hook claude PreToolUse", "true");
        let r = status(Some(&old)).expect("status");
        assert_eq!(r.missing, ["PreToolUse"]);
    }

    #[test]
    fn post_tool_use_matches_only_the_todo_and_task_tools() {
        let out = install(Some(SHARED), "tde").expect("install");
        let v = json(&out);
        let Some(Json::Array(groups)) = v.get("hooks").and_then(|h| h.get("PostToolUse")) else {
            panic!("PostToolUse")
        };
        assert_eq!(groups.len(), 1);
        assert_eq!(
            groups[0].get("matcher").and_then(Json::as_str),
            Some("TodoWrite|TaskCreate|TaskUpdate")
        );
        assert_eq!(group_commands(&groups[0]), ["tde hook claude PostToolUse"]);
        // Other events carry no matcher: they match everything.
        let Some(Json::Array(stop)) = v.get("hooks").and_then(|h| h.get("Stop")) else {
            panic!("Stop")
        };
        assert!(stop[1].get("matcher").is_none());
        // An install from before the matcher (every tool) is narrowed in place.
        let wide = out.replace("\"matcher\": \"TodoWrite|TaskCreate|TaskUpdate\",\n", "");
        assert_ne!(wide, out);
        assert_eq!(install(Some(&wide), "tde").expect("narrow"), out);
    }

    #[test]
    fn refuses_files_it_cannot_merge_safely() {
        assert!(matches!(
            install(Some("[1]"), "tde"),
            Err(SetupError::Shape(_))
        ));
        assert!(matches!(
            install(Some(r#"{"hooks": []}"#), "tde"),
            Err(SetupError::Shape(_))
        ));
        assert!(matches!(
            install(Some(r#"{"hooks": {"Stop": {}}}"#), "tde"),
            Err(SetupError::Shape(_))
        ));
        assert!(matches!(
            install(Some("{ not json"), "tde"),
            Err(SetupError::Parse { .. })
        ));
    }
}
