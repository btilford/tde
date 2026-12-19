//! The conversation sources against invented stores: JSONL fixtures copied into a
//! scratch directory, SQLite stores built here, and captured-shape CLI output. No
//! test reads a real agent store.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use rusqlite::Connection;
use tde_adapters::conversations::{
    AgentKind, Cache, Claude, Conversation, ConversationSource, Conversations, HERMES_NO_PROJECT,
    Hermes, NAME_MAX, Opencode, Pi, SessionName, Stores, session_name,
};
use tde_adapters::{Adapter, CommandOutput, FixtureRunner};
use tde_core::{Detail, HostId, Profile};

static NEXT: AtomicUsize = AtomicUsize::new(0);

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/conversations");

/// A fresh scratch directory.
fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "tde-conv-{}-{}-{name}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("scratch");
    d
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("mkdir");
    for e in fs::read_dir(from).expect("read fixture dir") {
        let e = e.expect("entry");
        let target = to.join(e.file_name());
        if e.file_type().expect("type").is_dir() {
            copy_dir(&e.path(), &target);
        } else {
            fs::copy(e.path(), target).expect("copy");
        }
    }
}

fn texts(c: &Conversation) -> Vec<(&str, &str)> {
    c.preview
        .iter()
        .map(|m| (m.role.as_str(), m.text.as_str()))
        .collect()
}

#[test]
fn claude_reads_titles_previews_and_skips_noise_and_subagents() {
    let d = scratch("claude");
    copy_dir(&Path::new(FIXTURES).join("claude"), &d.join("projects"));
    let found = Claude::new(&d.join("projects"))
        .list(&Cache::none())
        .expect("list");
    assert_eq!(found.len(), 2, "{found:#?}");

    let auth = &found[0];
    assert_eq!(auth.agent, AgentKind::Claude);
    assert_eq!(auth.id, "0b5c3d1e-1111-4222-8333-444455556666");
    assert_eq!(auth.name(), "API auth middleware");
    assert_eq!(auth.cwd.as_deref(), Some("/path/to/api"));
    assert_eq!(auth.git_branch.as_deref(), Some("feature-auth"));
    assert_eq!(auth.model.as_deref(), Some("model-opus"));
    assert_eq!(auth.last_active, Some(1_795_168_920));
    assert_eq!(auth.project(), "api");
    assert_eq!(
        texts(auth),
        [
            ("user", "Add token checks to the auth middleware"),
            ("assistant", "I will read the middleware first."),
            ("assistant", "Token checks are in. Tests pass."),
        ]
    );
    assert_eq!(
        auth.resume(),
        ["claude", "--resume", "0b5c3d1e-1111-4222-8333-444455556666"]
    );

    // A custom title beats the generated summary that follows it.
    let rate = &found[1];
    assert_eq!(rate.name(), "Rate limits");
    assert_eq!(
        rate.first_prompt.as_deref(),
        Some("Why do we hit the rate limit?")
    );
}

#[test]
fn claude_reads_only_appended_lines_through_the_cache() {
    let d = scratch("claude-cache");
    copy_dir(&Path::new(FIXTURES).join("claude"), &d.join("projects"));
    let cache = Cache::open(&d.join("cache").join("meta.db")).expect("cache");
    let claude = Claude::new(&d.join("projects"));
    let before = claude.list(&cache).expect("first");
    assert_eq!(before[0].messages, 3);

    let file = d
        .join("projects")
        .join("-path-to-api")
        .join("0b5c3d1e-1111-4222-8333-444455556666.jsonl");
    let mut body = fs::read_to_string(&file).expect("read");
    body.push_str(
        r#"{"type":"user","cwd":"/path/to/api","timestamp":"2026-11-20T11:00:00.000Z","message":{"role":"user","content":"And the refresh path?"}}"#,
    );
    body.push('\n');
    fs::write(&file, body).expect("append");

    let after = claude.list(&cache).expect("second");
    assert_eq!(after[0].messages, 4);
    assert_eq!(after[0].last_active, Some(1_795_172_400));
    assert_eq!(
        after[0].preview.last().map(|m| m.text.as_str()),
        Some("And the refresh path?")
    );
    // The cache row is the file's: path, offset at the end, metadata alongside.
    let row = cache.file(&file.to_string_lossy()).expect("row");
    assert_eq!(row.offset, fs::metadata(&file).expect("stat").len());
    assert_eq!(
        row.conversation.title.as_deref(),
        Some("API auth middleware")
    );
}

#[test]
fn pi_reads_the_header_names_and_model_changes() {
    let d = scratch("pi");
    copy_dir(&Path::new(FIXTURES).join("pi"), &d.join("sessions"));
    let found = Pi::new(&d.join("sessions"))
        .list(&Cache::none())
        .expect("list");
    assert_eq!(found.len(), 1);
    let c = &found[0];
    assert_eq!(c.id, "7f1e2d3c-0000-4111-8222-933344445555");
    assert_eq!(c.cwd.as_deref(), Some("/path/to/notes"));
    assert_eq!(c.name(), "Weekly tasks");
    assert_eq!(c.model.as_deref(), Some("model-b"));
    assert_eq!(
        texts(c),
        [
            ("user", "Summarize the open tasks"),
            ("assistant", "Three tasks are open."),
        ]
    );
    let file = c.file.clone().expect("file");
    assert!(file.ends_with(".jsonl"));
    assert_eq!(c.resume(), ["pi".to_owned(), "--session".to_owned(), file]);
}

/// Story tde-agent-session-name: an agent's row shows its session's name, read
/// again on every refresh: the name `/rename` set, else the title Claude Code
/// generated (`ai-title`); a set name wins even over an `ai-title` written after it.
#[test]
fn claude_session_names_follow_a_rename() {
    let d = scratch("claude-name");
    copy_dir(&Path::new(FIXTURES).join("claude"), &d.join("projects"));
    let stores = Stores {
        claude: d.join("projects"),
        ..Stores::under(&d.join("home"), None)
    };
    let cache = Cache::open(&d.join("cache").join("meta.db")).expect("cache");
    let name = |id: &str| session_name(&stores, &cache, "claude", id);
    let set = |n: &str| {
        Some(SessionName {
            name: n.to_owned(),
            set: true,
        })
    };
    let generated = |n: &str| {
        Some(SessionName {
            name: n.to_owned(),
            set: false,
        })
    };
    let renamed = "9e8d7c6b-aaaa-4bbb-8ccc-ddddeeeeffff";
    let plain = "0b5c3d1e-1111-4222-8333-444455556666";
    assert_eq!(name(renamed), set("Rate limits"));
    // A summary is neither a name nor Claude Code's own title.
    assert_eq!(name(plain), None);

    let file = d
        .join("projects")
        .join("-path-to-api")
        .join(format!("{plain}.jsonl"));
    let mut body = fs::read_to_string(&file).expect("read");
    let mut append = |line: String| {
        body.push_str(&line);
        body.push('\n');
        fs::write(&file, &body).expect("append");
    };
    let line = |kind: &str, key: &str, v: &str| {
        format!(r#"{{"type":"{kind}","{key}":"{v}","sessionId":"{plain}"}}"#)
    };
    // Never renamed: the title Claude Code generated, newest first.
    append(line("ai-title", "aiTitle", "Auth middleware checks"));
    assert_eq!(name(plain), generated("Auth middleware checks"));
    append(line("ai-title", "aiTitle", "Auth token checks"));
    assert_eq!(name(plain), generated("Auth token checks"));
    // `/rename` appends: the next read takes the set name.
    append(line("custom-title", "customTitle", "auth review"));
    append(line("agent-name", "agentName", "auth review"));
    assert_eq!(name(plain), set("auth review"));
    // The generated title Claude Code keeps writing after a rename does not undo
    // it, neither within the tail nor once the rename is out of it.
    append(line("ai-title", "aiTitle", "Something generated"));
    assert_eq!(name(plain), set("auth review"));
    let filler = r#"{"type":"user","message":{"role":"user","content":"padding"}}"#;
    for _ in 0..(tde_adapters::conversations::TAIL as usize / filler.len() + 2) {
        append(filler.to_owned());
    }
    append(line("ai-title", "aiTitle", "Generated after a long while"));
    assert_eq!(name(plain), set("auth review"));
    append(line("custom-title", "customTitle", "auth, again"));
    assert_eq!(name(plain), set("auth, again"));
    // A subagent's line is not the session's, in the tail or past it.
    append(format!(
        r#"{{"type":"custom-title","customTitle":"subagent","isSidechain":true,"sessionId":"{plain}"}}"#
    ));
    assert_eq!(name(plain), set("auth, again"));

    // The user's text goes on one row: one line, no control characters, cut.
    append(format!(
        r#"{{"type":"custom-title","customTitle":"two\nlines\u001b[31m  red {}","sessionId":"{plain}"}}"#,
        "x".repeat(80)
    ));
    let long = name(plain).expect("a name").name;
    assert!(long.starts_with("two lines [31m red x"), "{long}");
    assert!(!long.chars().any(char::is_control), "{long:?}");
    assert_eq!(long.chars().count(), NAME_MAX + 1, "{long}");
    assert!(long.ends_with('…'), "{long}");

    assert_eq!(name("no-such-session"), None);
    assert_eq!(
        name("../-path-to-api/9e8d7c6b-aaaa-4bbb-8ccc-ddddeeeeffff"),
        None
    );
    assert_eq!(name(""), None);
    assert_eq!(session_name(&stores, &cache, "opencode", renamed), None);
    assert_eq!(session_name(&stores, &cache, "cargo", renamed), None);
}

/// With no cache to write to, the process keeps what it read: a second read of a
/// grown file reads only the appended lines, and still finds the name.
#[test]
fn claude_session_names_need_no_cache() {
    let d = scratch("claude-name-nocache");
    copy_dir(&Path::new(FIXTURES).join("claude"), &d.join("projects"));
    let stores = Stores {
        claude: d.join("projects"),
        ..Stores::under(&d.join("home"), None)
    };
    let id = "0b5c3d1e-1111-4222-8333-444455556666";
    let file = d
        .join("projects")
        .join("-path-to-api")
        .join(format!("{id}.jsonl"));
    let mut body = fs::read_to_string(&file).expect("read");
    body.push_str(&format!(
        r#"{{"type":"ai-title","aiTitle":"First","sessionId":"{id}"}}"#
    ));
    body.push('\n');
    fs::write(&file, &body).expect("write");
    let name = || session_name(&stores, &Cache::none(), "claude", id).map(|n| n.name);
    assert_eq!(name().as_deref(), Some("First"));
    body.push_str(&format!(
        r#"{{"type":"ai-title","aiTitle":"Second","sessionId":"{id}"}}"#
    ));
    body.push('\n');
    fs::write(&file, &body).expect("write");
    assert_eq!(name().as_deref(), Some("Second"));
}

#[test]
fn pi_session_names_come_from_session_info() {
    let d = scratch("pi-name");
    copy_dir(&Path::new(FIXTURES).join("pi"), &d.join("sessions"));
    let stores = Stores {
        pi: d.join("sessions"),
        ..Stores::under(&d.join("home"), None)
    };
    let id = "7f1e2d3c-0000-4111-8222-933344445555";
    let name = |id: &str| session_name(&stores, &Cache::none(), "pi", id);
    assert_eq!(
        name(id),
        Some(SessionName {
            name: "Weekly tasks".to_owned(),
            set: true
        })
    );
    // Found once, then remembered: still found while the file is there.
    assert!(name(id).is_some());
    assert_eq!(name("other"), None);
}

/// An opencode database with the tables tde reads.
fn opencode_db(path: &Path) {
    let conn = Connection::open(path).expect("db");
    conn.execute_batch(
        "CREATE TABLE session (id TEXT PRIMARY KEY, project_id TEXT NOT NULL, parent_id TEXT,
            slug TEXT NOT NULL, directory TEXT NOT NULL, title TEXT NOT NULL,
            version TEXT NOT NULL, time_created INTEGER NOT NULL,
            time_updated INTEGER NOT NULL, time_archived INTEGER);
         CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT NOT NULL,
            time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL, data TEXT NOT NULL);
         CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT NOT NULL,
            session_id TEXT NOT NULL, time_created INTEGER NOT NULL,
            time_updated INTEGER NOT NULL, data TEXT NOT NULL);
         INSERT INTO session VALUES
            ('ses_2b8f0c1a9ffeQx1', 'p', NULL, 's1', '/path/to/deploy', 'Fix flaky deploy test', '1', 1795161600000, 1795165200000, NULL),
            ('ses_child', 'p', 'ses_2b8f0c1a9ffeQx1', 's2', '/path/to/deploy', 'subtask', '1', 1795161600000, 1795165300000, NULL),
            ('ses_old', 'p', NULL, 's3', '/path/to/deploy', 'archived one', '1', 1795000000000, 1795000000000, 1795000001000),
            ('ses_other', 'q', NULL, 's4', '/path/to/web', 'Other project', '1', 1795100000000, 1795100000000, NULL);
         INSERT INTO message VALUES
            ('m1', 'ses_2b8f0c1a9ffeQx1', 1, 1, '{\"role\":\"user\"}'),
            ('m2', 'ses_2b8f0c1a9ffeQx1', 2, 2, '{\"role\":\"assistant\",\"modelID\":\"model-x\",\"providerID\":\"prov\"}');
         INSERT INTO part VALUES
            ('p1', 'm1', 'ses_2b8f0c1a9ffeQx1', 1, 1, '{\"type\":\"text\",\"text\":\"The deploy test fails one run in five\"}'),
            ('p2', 'm2', 'ses_2b8f0c1a9ffeQx1', 2, 2, '{\"type\":\"tool\",\"tool\":\"bash\"}'),
            ('p3', 'm2', 'ses_2b8f0c1a9ffeQx1', 3, 3, '{\"type\":\"text\",\"text\":\"It races the health check.\"}'),
            ('p4', 'm2', 'ses_2b8f0c1a9ffeQx1', 4, 4, '{\"type\":\"text\",\"text\":\"hidden\",\"synthetic\":true}');",
    )
    .expect("schema");
}

fn session_list() -> String {
    fs::read_to_string(
        Path::new(FIXTURES)
            .join("opencode")
            .join("session-list.json"),
    )
    .expect("fixture")
}

/// Runs `opencode session list` with the captured output of one project.
fn cli_for_one_project() -> FixtureRunner {
    FixtureRunner::new().with(
        "opencode session list --format json",
        CommandOutput::ok(session_list()),
    )
}

#[test]
fn opencode_lists_every_project_from_its_database_with_previews() {
    let d = scratch("opencode");
    let db = d.join("opencode.db");
    opencode_db(&db);
    // Later turns, so the first prompt is outside the five-message preview.
    let conn = Connection::open(&db).expect("db");
    for i in 0..4 {
        let (m, p) = (format!("m{}", 10 + i), format!("p{}", 10 + i));
        let role = if i % 2 == 0 { "user" } else { "assistant" };
        conn.execute(
            "INSERT INTO message VALUES (?1, 'ses_2b8f0c1a9ffeQx1', ?2, ?2, ?3)",
            rusqlite::params![m, 10 + i, format!("{{\"role\":\"{role}\"}}")],
        )
        .expect("message");
        conn.execute(
            "INSERT INTO part VALUES (?1, ?2, 'ses_2b8f0c1a9ffeQx1', ?3, ?3, ?4)",
            rusqlite::params![
                p,
                m,
                10 + i,
                format!("{{\"type\":\"text\",\"text\":\"turn {i}\"}}")
            ],
        )
        .expect("part");
    }
    drop(conn);
    // The CLI would list only the project of the directory it runs in; the
    // database has them all, so the CLI is not asked.
    let found = Opencode::new(cli_for_one_project(), &db)
        .list(&Cache::none())
        .expect("list");
    let ids: Vec<&str> = found.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        ids,
        ["ses_2b8f0c1a9ffeQx1", "ses_other"],
        "every project, no children, nothing archived"
    );
    let c = &found[0];
    assert_eq!(c.name(), "Fix flaky deploy test");
    assert_eq!(c.cwd.as_deref(), Some("/path/to/deploy"));
    assert_eq!(c.last_active, Some(1_795_165_200));
    assert_eq!(c.model.as_deref(), Some("model-x"));
    assert_eq!(c.messages, 6);
    assert_eq!(
        c.first_prompt.as_deref(),
        Some("The deploy test fails one run in five"),
        "the first user message, not the first one still in the preview"
    );
    assert_eq!(
        texts(c),
        [
            ("assistant", "It races the health check."),
            ("user", "turn 0"),
            ("assistant", "turn 1"),
            ("user", "turn 2"),
            ("assistant", "turn 3"),
        ]
    );
    assert_eq!(c.resume(), ["opencode", "--session", "ses_2b8f0c1a9ffeQx1"]);
    assert_eq!(found[1].cwd.as_deref(), Some("/path/to/web"));
}

#[test]
fn opencode_asks_its_cli_only_when_the_database_has_no_session_table() {
    let d = scratch("opencode-cli");
    let db = d.join("opencode.db");
    Connection::open(&db)
        .expect("db")
        .execute_batch("CREATE TABLE something_else (x INTEGER);")
        .expect("schema");
    let found = Opencode::new(cli_for_one_project(), &db)
        .list(&Cache::none())
        .expect("cli");
    let ids: Vec<&str> = found.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["ses_2b8f0c1a9ffeQx1", "ses_2b8f0c1a9ffeQx2"]);
    assert_eq!(found[0].last_active, Some(1_795_165_200));

    // Empty output is no sessions; a failing CLI is an error; no opencode at all
    // is nothing.
    let empty =
        FixtureRunner::new().with("opencode session list --format json", CommandOutput::ok(""));
    assert!(
        Opencode::new(empty, &db)
            .list(&Cache::none())
            .expect("empty")
            .is_empty()
    );
    let failing = FixtureRunner::new().with(
        "opencode session list --format json",
        CommandOutput::failed(1, "boom"),
    );
    assert!(
        Opencode::new(failing.clone(), &db)
            .list(&Cache::none())
            .is_err()
    );
    assert!(
        Opencode::new(FixtureRunner::new(), &db)
            .list(&Cache::none())
            .expect("not installed")
            .is_empty()
    );
    // No database: nothing, and opencode is not started.
    assert!(
        Opencode::new(failing, &d.join("missing.db"))
            .list(&Cache::none())
            .expect("no store")
            .is_empty()
    );
}

#[test]
fn opencode_never_caches_the_clis_one_project_list() {
    let d = scratch("opencode-cli-cache");
    let db = d.join("opencode.db");
    Connection::open(&db)
        .expect("db")
        .execute_batch("CREATE TABLE something_else (x INTEGER);")
        .expect("schema");
    let cache = Cache::open(&d.join("meta.db")).expect("cache");
    let in_project_a = Opencode::new(cli_for_one_project(), &db)
        .list(&cache)
        .expect("project a");
    assert_eq!(in_project_a.len(), 2);
    // Same store, another directory whose project has no sessions: its own answer,
    // not project A's from the cache.
    let in_project_b =
        FixtureRunner::new().with("opencode session list --format json", CommandOutput::ok(""));
    assert!(
        Opencode::new(in_project_b, &db)
            .list(&cache)
            .expect("project b")
            .is_empty()
    );
}

#[test]
fn opencode_rereads_only_when_its_database_changed() {
    let d = scratch("opencode-cache");
    let db = d.join("opencode.db");
    opencode_db(&db);
    let cache = Cache::open(&d.join("meta.db")).expect("cache");
    let opencode = Opencode::new(FixtureRunner::new(), &db);
    assert_eq!(opencode.list(&cache).expect("first").len(), 2);
    // The cached list answers while the store is unchanged, and it is the same
    // list from every directory: every project is in it.
    let cached = opencode.list(&cache).expect("cached");
    assert_eq!(cached.len(), 2);
    assert!(cached.iter().any(|c| c.id == "ses_other"));
    Connection::open(&db)
        .expect("db")
        .execute(
            "UPDATE session SET title = 'Renamed' WHERE id = 'ses_other'",
            [],
        )
        .expect("write");
    let again = opencode.list(&cache).expect("again");
    assert!(again.iter().any(|c| c.title.as_deref() == Some("Renamed")));
}

/// A Hermes `state.db` in the shape of v0.23, plus a column tde does not know.
fn hermes_db(path: &Path) -> Connection {
    let conn = Connection::open(path).expect("db");
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE sessions (id TEXT PRIMARY KEY, source TEXT, created_source TEXT,
            title TEXT, cwd TEXT, git_repo_root TEXT, git_branch TEXT, model TEXT,
            message_count INTEGER, started_at REAL, ended_at REAL, end_reason TEXT,
            last_activity_at REAL, parent_session_id TEXT, origin_json TEXT,
            archived INTEGER DEFAULT 0, hidden INTEGER DEFAULT 0, profile_name TEXT,
            transcript_revision INTEGER DEFAULT 0, some_future_column TEXT);
         CREATE TABLE messages (id INTEGER PRIMARY KEY, session_id TEXT, role TEXT,
            content TEXT, tool_name TEXT, timestamp REAL, active INTEGER DEFAULT 1);
         INSERT INTO sessions (id, source, title, cwd, git_repo_root, git_branch, model,
            message_count, started_at, last_activity_at, profile_name) VALUES
            ('local-cli', 'cli', 'Deploy notes', '/path/to/infra/sub', '/path/to/infra', 'main',
             'model-h', 2, 1795000000, 1795100000, 'default');
         INSERT INTO sessions (id, source, title, model, message_count, started_at,
            last_activity_at, origin_json, profile_name) VALUES
            ('20260101_000000_0a0b0c0d', 'telegram', '', 'model-h', 3, 1795050000, 1795150000,
             '{\"platform\":\"telegram\",\"chat_name\":\"Phone\"}', 'work');
         INSERT INTO sessions (id, source, title, started_at, end_reason) VALUES
            ('tg-compressed', 'telegram', 'old link', 1794000000, 'compression');
         INSERT INTO sessions (id, source, title, started_at) VALUES
            ('cron-1', 'cron', 'nightly', 1795160000),
            ('sub-1', 'subagent', 'helper', 1795160000);
         INSERT INTO sessions (id, source, title, started_at, archived) VALUES
            ('arch', 'cli', 'archived', 1795160000, 1);
         INSERT INTO sessions (id, source, title, started_at, hidden) VALUES
            ('hid', 'tui', 'hidden', 1795160000, 1);
         INSERT INTO messages (session_id, role, content, timestamp, active) VALUES
            ('20260101_000000_0a0b0c0d', 'user', 'https://example.com/a-link', 1795050000, 1),
            ('20260101_000000_0a0b0c0d', 'assistant', 'Saved it.', 1795050001, 1),
            ('20260101_000000_0a0b0c0d', 'tool', 'tool output', 1795050002, 1),
            ('20260101_000000_0a0b0c0d', 'user', 'a dropped turn', 1795050003, 0),
            ('20260101_000000_0a0b0c0d', 'assistant', '', 1795050004, 1),
            ('20260101_000000_0a0b0c0d', 'user', 'thanks', 1795150000, 1),
            ('local-cli', 'user', 'Where are the deploy notes?', 1795000000, 1),
            ('local-cli', 'assistant', 'In the infra repo.', 1795100000, 1);",
    )
    .expect("schema");
    conn
}

#[test]
fn hermes_lists_tips_of_the_shown_channels_with_previews() {
    let d = scratch("hermes");
    let db = d.join("state.db");
    let _writer = hermes_db(&db);
    let found = Hermes::new(&db).list(&Cache::none()).expect("list");
    let ids: Vec<&str> = found.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["20260101_000000_0a0b0c0d", "local-cli"]);

    let tg = &found[0];
    assert_eq!(
        tg.name(),
        "https://example.com/a-link",
        "untitled: first user message"
    );
    assert_eq!(
        tg.channel.as_deref(),
        Some("telegram · Phone · profile work")
    );
    assert_eq!(tg.cwd, None);
    assert_eq!(tg.project(), HERMES_NO_PROJECT);
    assert_eq!(tg.messages, 3);
    assert_eq!(
        texts(tg),
        [
            ("user", "https://example.com/a-link"),
            ("assistant", "Saved it."),
            ("user", "thanks"),
        ]
    );
    assert_eq!(
        tg.resume(),
        ["hermes", "--resume", "20260101_000000_0a0b0c0d"]
    );

    let cli = &found[1];
    assert_eq!(cli.name(), "Deploy notes");
    assert_eq!(cli.channel.as_deref(), Some("cli"));
    assert_eq!(cli.project(), "infra");
    assert_eq!(cli.git_branch.as_deref(), Some("main"));
    assert_eq!(cli.model.as_deref(), Some("model-h"));
    assert_eq!(cli.last_active, Some(1_795_100_000));

    let all = Hermes::new(&db)
        .all_sources(true)
        .list(&Cache::none())
        .expect("all");
    let ids: Vec<&str> = all.iter().map(|c| c.id.as_str()).collect();
    assert!(ids.contains(&"cron-1") && ids.contains(&"sub-1"), "{ids:?}");
    assert!(!ids.contains(&"tg-compressed") && !ids.contains(&"arch") && !ids.contains(&"hid"));
}

#[test]
fn hermes_store_is_opened_read_only() {
    let d = scratch("hermes-ro");
    let db = d.join("state.db");
    drop(hermes_db(&db));
    // A read-only file must still list: tde never asks for write access.
    let mut perms = fs::metadata(&db).expect("stat").permissions();
    perms.set_readonly(true);
    fs::set_permissions(&db, perms).expect("chmod");
    let found = Hermes::new(&db).list(&Cache::none()).expect("list");
    assert_eq!(found.len(), 2);
}

#[test]
fn hermes_tolerates_missing_columns() {
    let d = scratch("hermes-old");
    let db = d.join("state.db");
    let conn = Connection::open(&db).expect("db");
    conn.execute_batch(
        "CREATE TABLE sessions (id TEXT PRIMARY KEY, title TEXT, started_at REAL);
         CREATE TABLE messages (session_id TEXT, role TEXT, content TEXT);
         INSERT INTO sessions VALUES ('s1', NULL, 1795000000);
         INSERT INTO messages VALUES ('s1', 'user', 'hello'), ('s1', 'assistant', 'hi');",
    )
    .expect("old schema");
    let found = Hermes::new(&db).list(&Cache::none()).expect("list");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name(), "hello");
    assert_eq!(found[0].messages, 2);
    assert_eq!(found[0].last_active, Some(1_795_000_000));
    assert_eq!(found[0].channel, None);
}

#[test]
fn hermes_rereads_only_when_the_store_changed() {
    let d = scratch("hermes-cache");
    let db = d.join("state.db");
    let writer = hermes_db(&db);
    let cache = Cache::open(&d.join("meta.db")).expect("cache");
    let hermes = Hermes::new(&db);
    assert_eq!(
        hermes.list(&cache).expect("first")[1].name(),
        "Deploy notes"
    );

    // A change that moves neither activity, count nor revision is not seen: the
    // cached list answers (that is what makes the check cheap).
    writer
        .execute(
            "UPDATE sessions SET title = 'Renamed quietly' WHERE id = 'local-cli'",
            [],
        )
        .expect("quiet");
    assert_eq!(
        hermes.list(&cache).expect("cached")[1].name(),
        "Deploy notes"
    );

    // A rewritten transcript bumps the revision: read again.
    writer
        .execute_batch(
            "UPDATE sessions SET transcript_revision = 1 WHERE id = 'local-cli';
             DELETE FROM messages WHERE session_id = 'local-cli' AND role = 'assistant';
             INSERT INTO messages (session_id, role, content, timestamp) VALUES
                ('local-cli', 'assistant', 'Rewritten answer.', 1795100000);",
        )
        .expect("rewrite");
    let again = hermes.list(&cache).expect("reread");
    assert_eq!(again[1].name(), "Renamed quietly");
    assert_eq!(
        again[1].preview.last().map(|m| m.text.as_str()),
        Some("Rewritten answer.")
    );
}

#[test]
fn every_source_becomes_portal_items_and_a_missing_store_is_empty() {
    let d = scratch("all");
    let home = d.join("home");
    let stores = Stores::under(&home, None);
    copy_dir(&Path::new(FIXTURES).join("claude"), &stores.claude);
    copy_dir(&Path::new(FIXTURES).join("pi"), &stores.pi);
    fs::create_dir_all(stores.hermes_db.parent().expect("dir")).expect("mkdir");
    fs::create_dir_all(stores.opencode_db.parent().expect("dir")).expect("mkdir");
    opencode_db(&stores.opencode_db);
    let _writer = hermes_db(&stores.hermes_db);
    let runner = FixtureRunner::new().with(
        "opencode session list --format json",
        CommandOutput::ok(session_list()),
    );
    let host = HostId::new("host-a");
    let convs = Conversations::local(
        host,
        Profile::Personal,
        Cache::open(&d.join("meta.db")).expect("cache"),
        &stores,
        runner,
        false,
    );
    let items = convs.snapshot().expect("snapshot");
    assert!(convs.warnings().is_empty());
    let programs: Vec<String> = items
        .iter()
        .map(|i| match &i.detail {
            Detail::Conversation { program, .. } => program.clone(),
            other => panic!("not a conversation: {other:?}"),
        })
        .collect();
    // Newest first, across agents (an equal time goes by agent).
    assert_eq!(
        programs,
        [
            "claude", "opencode", "hermes", "opencode", "hermes", "pi", "claude"
        ]
    );
    assert!(
        items
            .iter()
            .all(|i| i.id.as_str().starts_with("conversation:host-a:"))
    );

    let empty = Conversations::local(
        HostId::new("host-a"),
        Profile::Personal,
        Cache::none(),
        &Stores::under(&d.join("nobody"), None),
        FixtureRunner::new(),
        false,
    );
    assert!(empty.snapshot().expect("empty").is_empty());
}
