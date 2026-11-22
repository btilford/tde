//! `~/.claude/settings.json`: Claude Code hooks.
//!
//! The file is shared (atuin and other tools add their own hooks to it), so tde adds
//! one matcher group per event holding its own command and never edits another
//! group. Keys keep their file order ([`Json`]).

use super::json::Json;
use super::{Report, SetupError, hook_command, is_tde_hook};

/// The events tde hooks, workmux's set plus the session bounds. `PostToolUse` leaves
/// "blocked" once a permission prompt is answered; `StopFailure` is a failed turn.
pub const EVENTS: [&str; 8] = [
    "SessionStart",
    "UserPromptSubmit",
    "PostToolUse",
    "PermissionRequest",
    "Notification",
    "Stop",
    "StopFailure",
    "SessionEnd",
];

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

/// Drop tde's hooks from one event's group list, and groups left empty by that.
fn strip(groups: &mut Vec<Json>) {
    for g in groups.iter_mut() {
        if let Json::Object(m) = g
            && let Some((_, Json::Array(hooks))) = m.iter_mut().find(|(k, _)| k == "hooks")
        {
            hooks.retain(|h| {
                !h.get("command")
                    .and_then(Json::as_str)
                    .is_some_and(|c| is_tde_hook(c, AGENT))
            });
        }
    }
    groups.retain(|g| !matches!(g.get("hooks"), Some(Json::Array(h)) if h.is_empty()));
}

/// `text` (the current file, `None` when missing) with tde's hooks for every event,
/// running `bin`. Already installed with this `bin`: the text comes back unchanged.
/// A tde hook with another `bin` is replaced.
pub fn install(text: Option<&str>, bin: &str) -> Result<String, SetupError> {
    let mut root = parse(text)?;
    let mut changed = false;
    let hooks = root
        .entry("hooks", || Json::Object(Vec::new()))
        .ok_or_else(|| shape("not an object"))?;
    if !matches!(hooks, Json::Object(_)) {
        return Err(shape("\"hooks\" is not an object"));
    }
    for event in EVENTS {
        let cmd = hook_command(bin, AGENT, event);
        let Some(Json::Array(groups)) = hooks.entry(event, || Json::Array(Vec::new())) else {
            return Err(shape(&format!("\"hooks.{event}\" is not an array")));
        };
        if groups
            .iter()
            .any(|g| group_commands(g).contains(&cmd.as_str()))
        {
            continue;
        }
        strip(groups);
        groups.push(Json::Object(vec![(
            "hooks".into(),
            Json::Array(vec![Json::object([("type", "command"), ("command", &cmd)])]),
        )]));
        changed = true;
    }
    match (changed, text) {
        (false, Some(t)) => Ok(t.to_owned()),
        _ => Ok(root.to_pretty()),
    }
}

/// `text` without tde's hooks. Events and the `hooks` object are removed only when
/// tde's removal empties them.
pub fn uninstall(text: &str) -> Result<String, SetupError> {
    let mut root = parse(Some(text))?;
    let before = root.clone();
    let mut empty_hooks = false;
    if let Some(Json::Object(events)) = root.entry("hooks", || Json::Null) {
        for (_, v) in events.iter_mut() {
            if let Json::Array(groups) = v {
                let had = !groups.is_empty();
                strip(groups);
                if had && groups.is_empty() {
                    *v = Json::Null;
                }
            }
        }
        events.retain(|(_, v)| *v != Json::Null);
        empty_hooks = events.is_empty();
    }
    if empty_hooks || root.get("hooks") == Some(&Json::Null) {
        root.remove("hooks");
    }
    if root == before {
        return Ok(text.to_owned());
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
