use std::path::PathBuf;

use super::*;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tde-transcript-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    dir
}

fn stores(root: &Path) -> Stores {
    Stores {
        claude: root.join("claude"),
        pi: root.join("pi"),
        opencode_db: root.join("opencode.db"),
        hermes_db: root.join("hermes.db"),
    }
}

const CLAUDE: &str = r#"{"type":"custom-title","customTitle":"api auth"}
{"type":"user","timestamp":"2026-11-20T10:00:00Z","message":{"role":"user","content":"add token checks\nto the middleware"}}
{"type":"user","isMeta":true,"message":{"role":"user","content":"meta noise"}}
{"type":"user","message":{"role":"user","content":"<system-reminder>skip me</system-reminder>"}}
{"type":"assistant","isSidechain":true,"message":{"role":"assistant","content":"a subagent"}}
{"type":"assistant","timestamp":"2026-11-20T10:00:05Z","message":{"role":"assistant","content":[{"type":"text","text":"Done."},{"type":"tool_use","id":"t","name":"Edit","input":{}}]}}
not json
"#;

#[test]
fn claude_transcripts_keep_every_message_whole_and_skip_the_plumbing() {
    let root = scratch("claude");
    let s = stores(&root);
    let dir = s.claude.join("-path-to-api");
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::write(dir.join("0b5c3d1e.jsonl"), CLAUDE).expect("write");
    let turns = read(&s, AgentKind::Claude, "0b5c3d1e", None).expect("read");
    assert_eq!(turns.len(), 2, "{turns:?}");
    assert_eq!(turns[0].role, "user");
    assert_eq!(turns[0].text, "add token checks\nto the middleware");
    assert!(turns[0].at.is_some());
    assert_eq!(
        (turns[1].role.as_str(), turns[1].text.as_str()),
        ("assistant", "Done.")
    );
    let missing = read(&s, AgentKind::Claude, "nope", None).expect_err("missing");
    assert!(missing.to_string().contains("nope"), "{missing}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn pi_transcripts_are_found_by_the_id_in_the_file_name() {
    let root = scratch("pi");
    let s = stores(&root);
    let dir = s.pi.join("--path-to-api--");
    std::fs::create_dir_all(&dir).expect("dir");
    let text = concat!(
        r#"{"type":"session","id":"abc","cwd":"/path/to/api"}"#,
        "\n",
        r#"{"type":"message","message":{"role":"user","content":"hello"}}"#,
        "\n",
        r#"{"type":"message","message":{"role":"toolResult","content":"x"}}"#,
        "\n",
        r#"{"type":"message","message":{"role":"assistant","content":[{"type":"text","text":"hi"}]}}"#,
        "\n",
    );
    std::fs::write(dir.join("2026-11-20T10-00-00_abc.jsonl"), text).expect("write");
    let turns = read(&s, AgentKind::Pi, "abc", None).expect("read");
    let said: Vec<(&str, &str)> = turns
        .iter()
        .map(|t| (t.role.as_str(), t.text.as_str()))
        .collect();
    assert_eq!(said, [("user", "hello"), ("assistant", "hi")]);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn hermes_transcripts_come_from_the_store_read_only() {
    let root = scratch("hermes");
    let s = stores(&root);
    {
        let conn = rusqlite::Connection::open(&s.hermes_db).expect("db");
        conn.execute_batch(
            "CREATE TABLE messages (session_id TEXT, role TEXT, content TEXT, timestamp REAL, active INTEGER);
             INSERT INTO messages VALUES ('s1','user','first',1.0,1);
             INSERT INTO messages VALUES ('s1','assistant','second',2.0,1);
             INSERT INTO messages VALUES ('s1','assistant','dropped',3.0,0);
             INSERT INTO messages VALUES ('s1','tool','tool out',4.0,1);
             INSERT INTO messages VALUES ('s2','user','other session',1.0,1);",
        )
        .expect("rows");
    }
    let before = std::fs::read(&s.hermes_db).expect("bytes");
    let turns = read(&s, AgentKind::Hermes, "s1", None).expect("read");
    let said: Vec<&str> = turns.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(said, ["first", "second"]);
    assert_eq!(turns[1].at, Some(2));
    assert_eq!(
        std::fs::read(&s.hermes_db).expect("bytes"),
        before,
        "never written"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn markdown_has_a_header_then_each_turn_under_its_role() {
    let h = Header {
        name: "api\nauth".into(),
        agent: "claude".into(),
        id: "0b5c".into(),
        project: Some("api".into()),
        model: Some("claude-sonnet".into()),
        directory: Some("/path/to/api".into()),
        tags: vec!["keep".into(), "review".into()],
        started: Some("Thu 19 Nov 13:10".into()),
    };
    let turns = vec![
        Turn {
            role: "user".into(),
            text: "# not a heading\nplain".into(),
            at: None,
        },
        Turn {
            role: "assistant".into(),
            text: "ok".into(),
            at: None,
        },
    ];
    let md = markdown(&h, &turns);
    assert!(
        md.starts_with("# api auth\n\n- agent: claude\n- id: `0b5c`\n"),
        "{md}"
    );
    assert!(md.contains("- tags: keep, review\n- messages: 2\n"), "{md}");
    assert!(
        md.contains("\n## user\n\n\\# not a heading\nplain\n"),
        "{md}"
    );
    assert!(md.contains("\n## assistant\n\nok\n"), "{md}");
}

fn said(text: &str) -> String {
    let turns = [Turn {
        role: "assistant".into(),
        text: text.into(),
        at: None,
    }];
    markdown(&Header::default(), &turns)
}

#[test]
fn a_hash_line_inside_a_fence_is_code_and_stays_as_written() {
    let md = said("see:\n```rust\n#[derive(Debug)]\n# comment\n```\n# a heading");
    assert!(md.contains("\n#[derive(Debug)]\n# comment\n```\n"), "{md}");
    // Outside the fence a heading is still escaped.
    assert!(md.contains("\n\\# a heading\n"), "{md}");
}

#[test]
fn tilde_fences_and_longer_fences_work_the_same() {
    let md = said("~~~sh\n#!/bin/sh\n~~~\n````\n```\n# still code\n````\n# out");
    assert!(md.contains("\n#!/bin/sh\n"), "{md}");
    assert!(
        md.contains("\n# still code\n"),
        "a shorter fence does not close: {md}"
    );
    assert!(md.contains("\n\\# out\n"), "{md}");
}

#[test]
fn a_fence_left_open_ends_with_its_message() {
    let turns = [
        Turn {
            role: "assistant".into(),
            text: "```\n# never closed".into(),
            at: None,
        },
        Turn {
            role: "user".into(),
            text: "# next message".into(),
            at: None,
        },
    ];
    let md = markdown(&Header::default(), &turns);
    // Closed in the output with the same fence, before the next message.
    assert!(
        md.contains("\n```\n# never closed\n```\n\n## user\n\n\\# next message\n"),
        "{md}"
    );
    // A longer tilde fence is closed with the same length and character.
    let md = said("~~~~\ncode");
    assert!(md.ends_with("\n~~~~\ncode\n~~~~\n"), "{md}");
}

#[test]
fn a_backtick_in_the_info_string_is_not_a_fence() {
    let md = said("```foo`\n# a heading");
    assert!(md.contains("\n\\# a heading\n"), "{md}");
    assert!(!md.ends_with("```\n"), "nothing to close: {md}");
}
