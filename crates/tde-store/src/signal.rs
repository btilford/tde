//! What a hook event means, per agent.
//!
//! Every source maps onto the same few [`Signal`]s, so one state machine
//! ([`crate::Status`]) serves them all. An event a source fires that tde does not
//! care about maps to `None` and is never written.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What the agent is blocked on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockKind {
    /// A tool or command needs approval.
    Approval,
    /// The agent asked a question.
    Clarify,
    /// A sudo password prompt.
    Sudo,
    /// A login, token or credential (OSC 7501 `kind=auth`).
    Auth,
    /// Waiting on input of another kind.
    Input,
}

impl BlockKind {
    /// The name tde shows.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Approval => "approval",
            Self::Clarify => "clarify",
            Self::Sudo => "sudo",
            Self::Auth => "auth",
            Self::Input => "input",
        }
    }
}

/// One step of the state machine.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Signal {
    /// A session opened.
    SessionStart,
    /// A turn is running.
    Working,
    /// A shell started a command: [`Signal::Working`] to the state machine, and
    /// which shell and which program, for the pane's row (`fish mise`). Only names:
    /// the hooks cut the command line to its program before it leaves the shell, and
    /// [`from_hook`] checks both again.
    ShellCommand {
        /// The shell: `fish`, `zsh`, `bash`.
        shell: String,
        /// The program the command line runs, when the shell could tell.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        program: Option<String>,
    },
    /// Waiting on the user.
    Blocked {
        /// On what.
        kind: BlockKind,
        /// The agent's text, for example the tool it wants to run.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// The user answered, or the request timed out (`denied`).
    Unblocked {
        /// Timed out or refused.
        #[serde(default)]
        denied: bool,
    },
    /// A turn finished.
    Done,
    /// A turn failed.
    Failed {
        /// Why, when the agent said.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// Alive, waiting for a prompt (interrupted, or a shell command that succeeded).
    Idle,
    /// The session closed.
    SessionEnd,
    /// The user looked at the agent's result.
    Viewed,
    /// The agent ran a tool: a heartbeat that says it is alive and working, and
    /// nothing else. It carries no payload on purpose: the tool's input and output
    /// are never read or stored. It only resets the stalled clock.
    Tool,
    /// The agent's todo list, whole: each event replaces the last (decision 43a).
    /// Not a state change.
    Todos {
        /// The items, in the agent's order.
        items: Vec<Todo>,
    },
    /// One task of the agent's list changed: Claude Code's task tools, which add
    /// and update one task at a time instead of writing the list whole.
    Task {
        /// The agent's task id.
        id: String,
        /// Its text, when this event names it (`TaskCreate`, or a renaming update).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<String>,
        /// Its status; `None` when this event does not change it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<TodoStatus>,
        /// The task was deleted.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        deleted: bool,
    },
    /// Something happened in the pane that an action may be suggested on
    /// (`tde hook tde mr.opened`): `mr.opened`, `pipeline.failed` or
    /// `plan.changed`. Not a state of any agent: the state machine skips it, and a
    /// build without it skips the line.
    Notice {
        /// The event's name, as `on:` writes it.
        event: String,
    },
}

/// How far an agent's todo is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    /// Not started.
    Pending,
    /// Being worked on.
    InProgress,
    /// Done.
    Completed,
}

/// One item of an agent's todo list.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Todo {
    /// What to do.
    pub content: String,
    /// How far it is.
    pub status: TodoStatus,
}

/// The most todos one event keeps: a list longer than this is an agent's whole
/// backlog, not a checklist.
pub const TODOS_MAX: usize = 50;

/// The todos under `list`, each with a `content` and a `status`. Items without
/// text, and statuses tde does not know (`cancelled`), are dropped.
fn todos(list: Option<&Value>) -> Vec<Todo> {
    list.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|t| {
            Some(Todo {
                status: todo_status(t.get("status")?)?,
                content: text(t, &["content"])?,
            })
        })
        .take(TODOS_MAX)
        .collect()
}

fn todo_status(v: &Value) -> Option<TodoStatus> {
    Some(match v.as_str()? {
        "pending" => TodoStatus::Pending,
        "in_progress" => TodoStatus::InProgress,
        "completed" => TodoStatus::Completed,
        _ => return None,
    })
}

/// Claude Code's `TaskCreate` and `TaskUpdate` (`PostToolUse`). The new task's id
/// is in the tool's output, `tool_response.task.id`.
fn claude_task(tool: &str, p: &Value) -> Option<Signal> {
    let input = p.get("tool_input")?;
    match tool {
        "TaskCreate" => Some(Signal::Task {
            id: text(p, &["tool_response", "task", "id"])?,
            content: text(input, &["subject"]),
            status: Some(TodoStatus::Pending),
            deleted: false,
        }),
        "TaskUpdate" => {
            let status = input.get("status");
            Some(Signal::Task {
                id: text(input, &["taskId"])?,
                content: text(input, &["subject"]),
                status: status.and_then(todo_status),
                deleted: status.and_then(Value::as_str) == Some("deleted"),
            })
        }
        _ => None,
    }
}

/// A hook event, decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hooked {
    /// Its signal.
    pub signal: Signal,
    /// The agent's session id.
    pub session: Option<String>,
    /// The agent's working directory.
    pub cwd: Option<String>,
}

/// Messages are shown on one row: keep them short.
const MESSAGE_MAX: usize = 200;

fn text(v: &Value, path: &[&str]) -> Option<String> {
    let mut cur = v;
    for k in path {
        cur = cur.get(k)?;
    }
    let s = cur.as_str()?.trim();
    if s.is_empty() {
        return None;
    }
    let mut out: String = s.chars().take(MESSAGE_MAX).collect();
    if s.chars().count() > MESSAGE_MAX {
        out.push('…');
    }
    Some(out)
}

/// The longest program or shell name kept.
const NAME_MAX: usize = 32;

/// `p[key]` when it is a program's name: name characters only (letters, digits,
/// `.`, `_`, `+`, `-`), at most [`NAME_MAX`] of them. Anything else is dropped
/// whole, never cut down to a name: what the hooks send is already a name, so
/// anything that is not one came from somewhere else.
fn name(p: &Value, key: &str) -> Option<String> {
    let s = p.get(key)?.as_str()?;
    let ok = !s.is_empty()
        && s.len() <= NAME_MAX
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'));
    ok.then(|| s.to_owned())
}

/// The one name tde shows for an agent program, whichever source reported it. Hooks
/// say `claude`; Rex reports the OSC 7501 `app`, which Claude Code sets to
/// `claude-code`. Unknown names pass through, lowercased.
pub fn agent_name(name: &str) -> String {
    let n = name.trim().to_ascii_lowercase();
    match n.as_str() {
        "claude-code" | "claude_code" | "claudecode" => "claude".to_owned(),
        "opencode-ai" | "open-code" => "opencode".to_owned(),
        "pi-coding-agent" | "pi-agent" => "pi".to_owned(),
        "hermes-agent" => "hermes".to_owned(),
        _ => n,
    }
}

/// The agent name of `tde shell init`'s hooks (`tde hook shell <event>`): a status
/// of the commands a shell ran.
pub const SHELL_AGENT: &str = "shell";

/// Decode `tde hook <agent> <event>` with `payload` on stdin. `None` for an event tde
/// ignores. The agent and event names are matched exactly as the integrations send
/// them; `viewed` works for every agent.
pub fn from_hook(agent: &str, event: &str, payload: &Value) -> Option<Hooked> {
    let signal = if event == "viewed" {
        Some(Signal::Viewed)
    } else {
        match agent {
            "claude" => claude(event, payload),
            "hermes" => hermes(event, payload),
            "opencode" => opencode(event, payload),
            "pi" => pi(event),
            SHELL_AGENT => shell(event, payload),
            _ => None,
        }
    }?;
    let session = match agent {
        "opencode" => text(payload, &["properties", "sessionID"])
            .or_else(|| text(payload, &["properties", "part", "sessionID"]))
            .or_else(|| text(payload, &["properties", "info", "id"])),
        _ => text(payload, &["session_id"]).or_else(|| text(payload, &["sessionId"])),
    };
    // Hermes hooks run in the gateway: the payload cwd is the gateway's, not the
    // session's (decision 25).
    let cwd = if agent == "hermes" {
        None
    } else {
        text(payload, &["cwd"])
    };
    Some(Hooked {
        signal,
        session,
        cwd,
    })
}

/// Claude Code hooks: the set `tde setup claude` installs.
fn claude(event: &str, p: &Value) -> Option<Signal> {
    Some(match event {
        // `source` is `startup`, `resume` or `fork` where a program has just
        // started, and `clear` or `compact` inside one that goes on running: that
        // one is only a sign of life, so it never resets the phase.
        "SessionStart" => match p.get("source").and_then(Value::as_str) {
            Some("clear" | "compact") => Signal::Tool,
            _ => Signal::SessionStart,
        },
        // Not PostToolUse for status: it fires on every tool call with the tool's
        // full output, so tde hooks it only for the todo tools (below). An answered
        // permission prompt therefore shows blocked until the turn ends.
        "UserPromptSubmit" => Signal::Working,
        // Every tool call, installed with matcher `*`: a payload-free heartbeat, so a
        // long turn of Bash and Edit is not taken for a stalled one. Nothing of the
        // payload is read.
        "PreToolUse" => Signal::Tool,
        "PermissionRequest" => Signal::Blocked {
            kind: BlockKind::Approval,
            message: text(p, &["tool_name"]).or_else(|| text(p, &["message"])),
        },
        "Notification" => {
            let kind = match p.get("notification_type").and_then(Value::as_str) {
                // Fires a minute after Stop: the turn is already done, not blocked.
                Some("idle_prompt" | "auth_success") => return None,
                Some("permission_prompt") => BlockKind::Approval,
                Some("elicitation_dialog") => BlockKind::Clarify,
                _ => BlockKind::Input,
            };
            Signal::Blocked {
                kind,
                message: text(p, &["message"]),
            }
        }
        "Stop" => Signal::Done,
        "StopFailure" => Signal::Failed {
            message: text(p, &["error"]).or_else(|| text(p, &["message"])),
        },
        "SessionEnd" => Signal::SessionEnd,
        // Installed with a matcher for the todo and task tools only, so no other
        // tool's output reaches tde; any other tool is ignored all the same.
        "PostToolUse" => match p.get("tool_name").and_then(Value::as_str)? {
            "TodoWrite" => Signal::Todos {
                items: todos(p.pointer("/tool_input/todos")),
            },
            tool => return claude_task(tool, p),
        },
        _ => return None,
    })
}

/// Hermes shell hooks (v0.23.1). Event kwargs are under `extra`. `pre_llm_call` is
/// deliberately absent: its payload carries the whole conversation every turn.
fn hermes(event: &str, p: &Value) -> Option<Signal> {
    let extra = p.get("extra").unwrap_or(&Value::Null);
    let flag = |k: &str| extra.get(k).and_then(Value::as_bool).unwrap_or(false);
    Some(match event {
        "on_session_open" | "on_session_start" => Signal::SessionStart,
        "on_stream_start" => Signal::Working,
        // Each tool call: a payload-free heartbeat.
        "pre_tool_call" => Signal::Tool,
        "on_human_input_request" => Signal::Blocked {
            kind: match extra.get("kind").and_then(Value::as_str) {
                Some("approval") => BlockKind::Approval,
                Some("clarify") => BlockKind::Clarify,
                Some("sudo") => BlockKind::Sudo,
                _ => BlockKind::Input,
            },
            message: text(extra, &["prompt"]),
        },
        "on_human_input_resolved" => Signal::Unblocked {
            // The default approvals.timeout is 300 s, then the request is denied.
            denied: matches!(
                extra.get("outcome").and_then(Value::as_str),
                Some("timed out" | "timed_out" | "timeout" | "withdrawn" | "failed")
            ),
        },
        // Fires once per turn, despite the name.
        "on_session_end" if flag("failed") => Signal::Failed {
            message: text(extra, &["turn_exit_reason"]),
        },
        "on_session_end" => Signal::Done,
        "agent_loop_stopped" => Signal::Idle,
        "on_session_finalize" => Signal::SessionEnd,
        _ => return None,
    })
}

/// The opencode plugin in `integrations/opencode/` forwards bus events by type.
fn opencode(event: &str, p: &Value) -> Option<Signal> {
    Some(match event {
        // A task tool's child session opens in the program that already runs in this
        // pane (the plugin forwards every `session.created`): a sign of life only,
        // so a sibling blocked on a permission keeps its question.
        "session.created" => {
            if p.pointer("/properties/info/parentID")
                .is_some_and(|v| v.as_str().is_some_and(|s| !s.is_empty()))
            {
                Signal::Tool
            } else {
                Signal::SessionStart
            }
        }
        "session.status" => {
            match p
                .pointer("/properties/status/type")
                .and_then(Value::as_str)?
            {
                "busy" | "retry" => Signal::Working,
                "idle" => return None, // session.idle follows and means done
                _ => return None,
            }
        }
        "session.idle" => Signal::Done,
        "session.error" => Signal::Failed {
            message: text(p, &["properties", "error", "name"]),
        },
        "permission.asked" | "permission.updated" => Signal::Blocked {
            kind: BlockKind::Approval,
            message: text(p, &["properties", "title"])
                .or_else(|| text(p, &["properties", "permission"])),
        },
        "permission.replied" => Signal::Unblocked {
            denied: p
                .pointer("/properties/response")
                .or_else(|| p.pointer("/properties/reply"))
                .and_then(Value::as_str)
                == Some("reject"),
        },
        "session.deleted" => Signal::SessionEnd,
        // A message part changed: a tool ran or the model streamed. A heartbeat; the
        // plugin sends only the session id.
        "message.part.updated" => Signal::Tool,
        // The whole list after every `todowrite` (opencode v1.19 schema).
        "todo.updated" => Signal::Todos {
            items: todos(p.pointer("/properties/todos")),
        },
        _ => return None,
    })
}

/// The pi extension in `integrations/pi/` forwards its lifecycle events.
fn pi(event: &str) -> Option<Signal> {
    Some(match event {
        "session_start" => Signal::SessionStart,
        "agent_start" => Signal::Working,
        "agent_end" => Signal::Done,
        // A tool call or its result: a heartbeat.
        "tool_call" | "tool_result" => Signal::Tool,
        "session_shutdown" => Signal::SessionEnd,
        _ => return None,
    })
}

/// `tde shell init`: a command started, or ended with `exit_code`.
fn shell(event: &str, p: &Value) -> Option<Signal> {
    Some(match event {
        "start" => match name(p, "shell") {
            Some(shell) => Signal::ShellCommand {
                shell,
                program: name(p, "command"),
            },
            // An earlier version's hook, which sends no payload.
            None => Signal::Working,
        },
        "end" => match p.get("exit_code").and_then(Value::as_i64) {
            Some(0) | None => Signal::Idle,
            Some(code) => Signal::Failed {
                message: Some(format!("exit {code}")),
            },
        },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn sig(agent: &str, event: &str, p: &Value) -> Option<Signal> {
        from_hook(agent, event, p).map(|h| h.signal)
    }

    /// Claude sends `SessionStart` on `--resume` too (source `resume`), and again
    /// on `/clear` and after a compaction in a program that goes on running: only a
    /// start of the program itself resets the phase.
    #[test]
    fn session_start_resets_only_where_the_program_has_just_started() {
        let at = |source: Option<&str>| {
            let p = source.map_or_else(
                || json!({"session_id": "abc"}),
                |s| json!({"session_id": "abc", "source": s}),
            );
            sig("claude", "SessionStart", &p)
        };
        for source in [None, Some("startup"), Some("resume"), Some("fork")] {
            assert_eq!(at(source), Some(Signal::SessionStart), "{source:?}");
        }
        for source in ["clear", "compact"] {
            assert_eq!(at(Some(source)), Some(Signal::Tool), "{source}");
        }
    }

    /// opencode's child sessions (a task tool's subagent) open inside the running
    /// program: only a top-level `session.created` is a start.
    #[test]
    fn an_opencode_child_session_is_no_start() {
        let top = json!({"properties": {"info": {"id": "ses_a"}}});
        let child = json!({"properties": {"info": {"id": "ses_b", "parentID": "ses_a"}}});
        assert_eq!(
            sig("opencode", "session.created", &top),
            Some(Signal::SessionStart)
        );
        assert_eq!(
            sig("opencode", "session.created", &child),
            Some(Signal::Tool)
        );
    }

    #[test]
    fn tool_calls_are_payload_free_heartbeats_for_every_agent() {
        // Whatever the payload holds is never read: not the tool, not its input.
        let secret = json!({
            "session_id": "abc",
            "tool_name": "Bash",
            "tool_input": {"command": "echo hunter2"},
            "tool_response": "hunter2"
        });
        let h = from_hook("claude", "PreToolUse", &secret).expect("mapped");
        assert_eq!(h.signal, Signal::Tool);
        assert!(!format!("{h:?}").contains("hunter2"), "{h:?}");
        assert_eq!(
            sig("hermes", "pre_tool_call", &json!({"extra": {"args": "x"}})),
            Some(Signal::Tool)
        );
        assert_eq!(
            sig(
                "opencode",
                "message.part.updated",
                &json!({"properties": {"part": {"text": "x"}}})
            ),
            Some(Signal::Tool)
        );
        let o = from_hook(
            "opencode",
            "message.part.updated",
            &json!({"properties": {"sessionID": "s9"}}),
        )
        .expect("mapped");
        assert_eq!(o.session.as_deref(), Some("s9"));
        assert_eq!(sig("pi", "tool_call", &json!({})), Some(Signal::Tool));
        assert_eq!(sig("pi", "tool_result", &json!({})), Some(Signal::Tool));
    }

    #[test]
    fn claude_events() {
        let p = json!({"session_id": "abc", "cwd": "/path/to/project"});
        let h = from_hook("claude", "UserPromptSubmit", &p).expect("mapped");
        assert_eq!(h.signal, Signal::Working);
        assert_eq!(h.session.as_deref(), Some("abc"));
        assert_eq!(h.cwd.as_deref(), Some("/path/to/project"));
        assert_eq!(sig("claude", "Stop", &p), Some(Signal::Done));
        assert_eq!(
            sig("claude", "PermissionRequest", &json!({"tool_name": "Bash"})),
            Some(Signal::Blocked {
                kind: BlockKind::Approval,
                message: Some("Bash".into())
            })
        );
        assert_eq!(
            sig(
                "claude",
                "Notification",
                &json!({"notification_type": "idle_prompt", "message": "waiting"})
            ),
            None,
            "the idle reminder after Stop is not a block"
        );
        assert!(matches!(
            sig(
                "claude",
                "Notification",
                &json!({"message": "needs permission"})
            ),
            Some(Signal::Blocked {
                kind: BlockKind::Input,
                ..
            })
        ));
        assert_eq!(sig("claude", "PreCompact", &p), None);
        assert_eq!(sig("claude", "PostToolUse", &p), None, "only TodoWrite");
    }

    /// A Claude Code `PostToolUse` payload for `TodoWrite`, trimmed to the fields
    /// the hook reference documents (placeholders only).
    const TODO_WRITE: &str = r#"{
      "session_id": "abc",
      "cwd": "/path/to/project",
      "hook_event_name": "PostToolUse",
      "tool_name": "TodoWrite",
      "tool_input": {"todos": [
        {"content": "Move the handlers", "status": "completed", "activeForm": "Moving the handlers"},
        {"content": "Run the suite", "status": "in_progress", "activeForm": "Running the suite"},
        {"content": "Rerun the bundle check", "status": "pending", "activeForm": "Rerunning"},
        {"content": "Dropped", "status": "cancelled"},
        {"status": "pending"}
      ]},
      "tool_response": {"oldTodos": [], "newTodos": []}
    }"#;

    #[test]
    fn claude_todo_write_carries_the_list() {
        let p: Value = serde_json::from_str(TODO_WRITE).expect("fixture");
        let h = from_hook("claude", "PostToolUse", &p).expect("mapped");
        assert_eq!(h.session.as_deref(), Some("abc"));
        let Signal::Todos { items } = h.signal else {
            panic!("todos")
        };
        let got: Vec<_> = items
            .iter()
            .map(|t| (t.content.as_str(), t.status))
            .collect();
        assert_eq!(
            got,
            [
                ("Move the handlers", TodoStatus::Completed),
                ("Run the suite", TodoStatus::InProgress),
                ("Rerun the bundle check", TodoStatus::Pending),
            ]
        );
        let other = json!({"tool_name": "Bash", "tool_input": {"command": "ls"}});
        assert_eq!(sig("claude", "PostToolUse", &other), None);
    }

    #[test]
    fn claude_task_tools_add_and_update_one_task() {
        // Shapes from the Agent SDK tool input and output types.
        let create = json!({
            "tool_name": "TaskCreate",
            "tool_input": {"subject": "Rerun the bundle check", "description": "after cleanup", "activeForm": "Rerunning"},
            "tool_response": {"task": {"id": "3", "subject": "Rerun the bundle check"}}
        });
        assert_eq!(
            sig("claude", "PostToolUse", &create),
            Some(Signal::Task {
                id: "3".into(),
                content: Some("Rerun the bundle check".into()),
                status: Some(TodoStatus::Pending),
                deleted: false
            })
        );
        let update = json!({
            "tool_name": "TaskUpdate",
            "tool_input": {"taskId": "3", "status": "completed"},
            "tool_response": {"success": true, "taskId": "3", "updatedFields": ["status"]}
        });
        assert_eq!(
            sig("claude", "PostToolUse", &update),
            Some(Signal::Task {
                id: "3".into(),
                content: None,
                status: Some(TodoStatus::Completed),
                deleted: false
            })
        );
        let delete =
            json!({"tool_name": "TaskUpdate", "tool_input": {"taskId": "3", "status": "deleted"}});
        assert!(matches!(
            sig("claude", "PostToolUse", &delete),
            Some(Signal::Task { deleted: true, .. })
        ));
        let no_id = json!({"tool_name": "TaskCreate", "tool_input": {"subject": "x"}});
        assert_eq!(sig("claude", "PostToolUse", &no_id), None);
    }

    #[test]
    fn opencode_todo_updated_carries_the_list() {
        let p = json!({"type": "todo.updated", "properties": {"sessionID": "ses_1", "todos": [
            {"content": "Write the docs", "status": "in_progress", "priority": "high"},
            {"content": "Skip", "status": "cancelled", "priority": "low"}
        ]}});
        let h = from_hook("opencode", "todo.updated", &p).expect("mapped");
        assert_eq!(h.session.as_deref(), Some("ses_1"));
        assert_eq!(
            h.signal,
            Signal::Todos {
                items: vec![Todo {
                    content: "Write the docs".into(),
                    status: TodoStatus::InProgress
                }]
            }
        );
    }

    #[test]
    fn todo_lists_are_capped() {
        let many: Vec<Value> = (0..80)
            .map(|i| json!({"content": format!("t{i}"), "status": "pending"}))
            .collect();
        let p = json!({"tool_name": "TodoWrite", "tool_input": {"todos": many}});
        let Some(Signal::Todos { items }) = sig("claude", "PostToolUse", &p) else {
            panic!("todos")
        };
        assert_eq!(items.len(), TODOS_MAX);
    }

    #[test]
    fn hermes_events_follow_the_story_map() {
        let p = |extra: Value| json!({"session_id": "local-1", "cwd": "/gateway", "extra": extra});
        let h = from_hook("hermes", "on_stream_start", &p(json!({}))).expect("mapped");
        assert_eq!(h.signal, Signal::Working);
        assert_eq!(h.session.as_deref(), Some("local-1"));
        assert_eq!(h.cwd, None, "the payload cwd is the gateway's");
        assert_eq!(
            sig(
                "hermes",
                "on_human_input_request",
                &p(json!({"kind": "sudo", "prompt": "password"}))
            ),
            Some(Signal::Blocked {
                kind: BlockKind::Sudo,
                message: Some("password".into())
            })
        );
        assert_eq!(
            sig(
                "hermes",
                "on_human_input_resolved",
                &p(json!({"outcome": "timed out"}))
            ),
            Some(Signal::Unblocked { denied: true })
        );
        assert_eq!(
            sig(
                "hermes",
                "on_session_end",
                &p(json!({"completed": true, "failed": false}))
            ),
            Some(Signal::Done)
        );
        assert!(matches!(
            sig("hermes", "on_session_end", &p(json!({"failed": true}))),
            Some(Signal::Failed { .. })
        ));
        assert_eq!(
            sig("hermes", "agent_loop_stopped", &p(json!({}))),
            Some(Signal::Idle)
        );
        assert_eq!(
            sig("hermes", "on_session_finalize", &p(json!({}))),
            Some(Signal::SessionEnd)
        );
        assert_eq!(sig("hermes", "pre_llm_call", &p(json!({}))), None);
    }

    #[test]
    fn opencode_pi_and_shell_events() {
        let perm = json!({"type": "permission.asked", "properties": {"sessionID": "ses_1", "title": "Run ls"}});
        let h = from_hook("opencode", "permission.asked", &perm).expect("mapped");
        assert_eq!(h.session.as_deref(), Some("ses_1"));
        assert!(matches!(h.signal, Signal::Blocked { .. }));
        assert_eq!(
            sig("opencode", "session.idle", &json!({})),
            Some(Signal::Done)
        );
        assert_eq!(
            sig(
                "opencode",
                "session.status",
                &json!({"properties": {"status": {"type": "busy"}}})
            ),
            Some(Signal::Working)
        );
        assert_eq!(sig("pi", "agent_end", &json!({})), Some(Signal::Done));
        assert_eq!(
            sig("shell", "end", &json!({"exit_code": 0})),
            Some(Signal::Idle)
        );
        assert_eq!(
            sig("shell", "end", &json!({"exit_code": 2})),
            Some(Signal::Failed {
                message: Some("exit 2".into())
            })
        );
        assert_eq!(sig("anything", "viewed", &json!({})), Some(Signal::Viewed));
        assert_eq!(sig("unknown-agent", "Stop", &json!({})), None);
    }

    #[test]
    fn agent_names_are_one_per_program() {
        assert_eq!(agent_name("claude-code"), "claude");
        assert_eq!(agent_name("Claude"), "claude");
        assert_eq!(agent_name("pi-coding-agent"), "pi");
        assert_eq!(agent_name("cargo"), "cargo");
    }

    #[test]
    fn long_messages_are_cut() {
        let long = "x".repeat(500);
        let Some(Signal::Blocked { message, .. }) =
            sig("claude", "Notification", &json!({ "message": long }))
        else {
            panic!("blocked");
        };
        assert_eq!(message.expect("message").chars().count(), MESSAGE_MAX + 1);
    }

    #[test]
    fn a_shell_start_carries_the_shell_and_program_names_only() {
        assert_eq!(
            sig(
                "shell",
                "start",
                &json!({"shell": "fish", "command": "mise"})
            ),
            Some(Signal::ShellCommand {
                shell: "fish".into(),
                program: Some("mise".into()),
            })
        );
        // No program (history off in bash, an empty line): the shell alone.
        assert_eq!(
            sig("shell", "start", &json!({"shell": "bash", "command": ""})),
            Some(Signal::ShellCommand {
                shell: "bash".into(),
                program: None,
            })
        );
        // Anything that is not a name is dropped whole, never cut down to one.
        for bad in [
            "mise run build",
            "FOO=secret",
            "a/b",
            "x\"y",
            &"m".repeat(33),
        ] {
            assert_eq!(
                sig("shell", "start", &json!({"shell": "zsh", "command": bad})),
                Some(Signal::ShellCommand {
                    shell: "zsh".into(),
                    program: None,
                }),
                "{bad}"
            );
        }
        // An earlier hook sends nothing: still a working shell.
        assert_eq!(sig("shell", "start", &Value::Null), Some(Signal::Working));
        assert_eq!(
            sig("shell", "start", &json!({"shell": "fish shell"})),
            Some(Signal::Working)
        );
    }
}
