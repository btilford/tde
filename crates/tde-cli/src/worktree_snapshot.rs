//! `tde worktree snapshot`: write a summary note for a worktree or work item.
//!
//! A snapshot writes a markdown note so closing a worktree loses nothing: the turns
//! its agents finished, the sessions still in progress, what git says is left
//! (uncommitted changes, unpushed commits) and how to resume. `tde hook` runs it in
//! the background when an agent reports `done`; worktree cleanup will call it too,
//! once that command exists.
//!
//! The note links rather than copies: it names the work item, gives the
//! `git log` command for the branch's commits, and points at the event log the
//! turn counts come from.
//!
//! Sinks: vault inbox (default, for wiki ingestion), a directory, a command, or
//! off. The vault inbox is `--output`, else `$TDE_SNAPSHOT_DIR`, else
//! `worktree.snapshot_dir` from the config; with none of them set the vault sink
//! does nothing, so the hook never writes where nobody asked. Running it twice
//! updates the same note (`--force` writes a new one).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result};
use clap::Args;
use tde_adapters::git::{self, GitState};
use tde_adapters::{LocalHost, SystemRunner};
use tde_core::{Config, Profile};
use tde_store::event::utc_date;
use tde_store::{Event, EventLog, Signal, Worktree, WorktreeStore};

use crate::unix_now;

/// `tde worktree snapshot` arguments.
#[derive(Debug, Args)]
pub struct SnapshotArgs {
    /// The worktree record id, or a work item: every worktree record linked to it
    /// (one note per repo). If omitted, the record whose path holds the current
    /// directory.
    #[arg(value_name = "WORKTREE|WORK-ITEM")]
    pub target: Option<String>,

    /// Sink: `vault` (default), `directory`, `command`, or `off`.
    #[arg(long, value_enum, default_value = "vault")]
    pub sink: Sink,

    /// Destination for the sink: a directory (vault, directory) or a command to
    /// pipe the note to (command; run by `sh -c`, `cmd /C` on Windows). For `vault`
    /// it defaults to `$TDE_SNAPSHOT_DIR`, then `worktree.snapshot_dir`;
    /// `directory` and `command` require it.
    #[arg(long, value_name = "PATH|CMD")]
    pub output: Option<String>,

    /// Show what would be written without writing anything.
    #[arg(long)]
    pub dry_run: bool,

    /// Force a new note even if an existing one is found.
    #[arg(long)]
    pub force: bool,
}

/// Where the snapshot note goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Sink {
    /// Vault inbox (default), for wiki ingestion.
    Vault,
    /// A local directory.
    Directory,
    /// A shell command to pipe to.
    Command,
    /// Disable the sink: do nothing.
    Off,
}

/// Where the note is written, resolved from the sink and its settings.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Dest {
    /// `<id>.md` in this directory.
    Dir(PathBuf),
    /// The note on this command's stdin.
    Command(String),
}

/// How many days of the event log a snapshot reads. Older turns are past what a
/// note about the current work needs, and the log keeps no more than this anyway.
const EVENT_DAYS: usize = 30;

/// The most items a section of the note lists; the rest are counted.
const LIST_LIMIT: usize = 10;

pub fn run(args: &SnapshotArgs, config_path: &Path) -> Result<ExitCode> {
    // Resolve the destination before touching the store: an unconfigured vault
    // sink is a quiet no-op, which is what the `done` hook relies on.
    let Some(dest) = resolve_dest(
        args.sink,
        args.output.as_deref(),
        std::env::var_os("TDE_SNAPSHOT_DIR"),
        || {
            let config = Config::load_from(config_path)?;
            Ok(config.worktree.snapshot_dir(config_path))
        },
    )?
    else {
        return Ok(ExitCode::SUCCESS);
    };

    let store = WorktreeStore::open_default().context("worktree database")?;
    let worktrees = resolve_worktrees(&store, args.target.as_deref())?;

    let log = EventLog::new(&tde_store::state_dir()?);
    let events = log
        .read_recent(EVENT_DAYS)
        .with_context(|| format!("reading the event log in {}", log.dir().display()))?;
    let host = LocalHost::new(SystemRunner, Profile::Personal)
        .host_id()
        .map(|h| h.to_string())
        .ok();
    let now = unix_now();

    let mut failed = false;
    for wt in &worktrees {
        let mine: Vec<&Event> = events
            .iter()
            .filter(|e| in_worktree(e.cwd.as_deref(), &wt.path))
            .collect();
        let git = read_git(wt, host.as_deref());
        let note = build_note(wt, &mine, &git, log.dir(), now);
        let written = match &dest {
            Dest::Dir(dir) => write_file(&note, &note_id(wt), dir, args.force, args.dry_run),
            Dest::Command(cmd) => write_command(&note, cmd, args.dry_run),
        };
        if let Err(e) = written {
            eprintln!("tde worktree snapshot: {} ({}): {e:#}", wt.feature, wt.repo);
            failed = true;
        }
    }
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// The destination: `--output`, else (vault only) `env`, else the configured
/// directory from `config`. `None` means there is nothing to do: `--sink off`, or a
/// vault sink that nothing configures (said on stderr).
fn resolve_dest(
    sink: Sink,
    output: Option<&str>,
    env: Option<OsString>,
    config: impl FnOnce() -> Result<Option<PathBuf>>,
) -> Result<Option<Dest>> {
    Ok(Some(match (sink, output) {
        (Sink::Off, _) => return Ok(None),
        (Sink::Vault | Sink::Directory, Some(out)) => Dest::Dir(PathBuf::from(out)),
        (Sink::Command, Some(cmd)) => Dest::Command(cmd.to_owned()),
        (Sink::Vault, None) => match env.filter(|d| !d.is_empty()) {
            Some(d) => Dest::Dir(PathBuf::from(d)),
            None => match config()? {
                Some(d) => Dest::Dir(d),
                None => {
                    eprintln!(
                        "tde worktree snapshot: no vault inbox; pass --output, set \
                         TDE_SNAPSHOT_DIR or worktree.snapshot_dir"
                    );
                    return Ok(None);
                }
            },
        },
        (Sink::Directory, None) => anyhow::bail!("--output is required for --sink directory"),
        (Sink::Command, None) => anyhow::bail!("--output is required for --sink command"),
    }))
}

/// Whether an event's cwd is the worktree path or below it (path components,
/// not string prefixes: `/a/b` does not contain `/a/bc`).
fn in_worktree(cwd: Option<&str>, path: &Path) -> bool {
    cwd.is_some_and(|c| Path::new(c).starts_with(path))
}

/// Stable note id: the same worktree always maps to the same note. The host is in
/// it, so the same feature and repo on two machines are two notes.
fn note_id(worktree: &Worktree) -> String {
    format!(
        "snapshot-{}-{}-{}",
        slugify(&worktree.feature),
        slugify(&worktree.repo),
        slugify(&worktree.host)
    )
}

/// Quote for a POSIX shell: single quotes, with `'` written as `'\''`. The resume
/// block is meant to be pasted into a terminal, so a path or branch name must never
/// be read as shell syntax.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// A YAML double-quoted scalar, so a value cannot end the string or add a key.
fn yaml_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Text for a single markdown line or wikilink: control characters (newlines
/// included) and the brackets that would close a `[[link]]` become spaces.
fn one_line(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_control() || c == '[' || c == ']' {
                ' '
            } else {
                c
            }
        })
        .collect()
}

/// Inline code: [`one_line`], with backticks dropped so the span cannot end early.
fn code(s: &str) -> String {
    format!("`{}`", one_line(s).replace('`', "'"))
}

/// Lowercase, with anything but ASCII letters, digits, `-` and `_` turned into `-`,
/// so a feature, repo or host name can never put a path separator in the file name.
fn slugify(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect()
}

/// The worktrees to snapshot: the record with that id, else every record linked to
/// that work item (one per repo, on any host), else the record whose path holds the
/// current directory.
fn resolve_worktrees(store: &WorktreeStore, target: Option<&str>) -> Result<Vec<Worktree>> {
    let Some(t) = target else {
        let cwd = std::env::current_dir()?;
        return find_by_path(store, &cwd).map(|w| vec![w]);
    };
    if let Ok(id) = t.parse::<i64>()
        && let Some(wt) = store.get(id)?
    {
        return Ok(vec![wt]);
    }
    let linked = with_work_item(store.list(None)?, t);
    if linked.is_empty() {
        anyhow::bail!("no worktree found for '{t}'");
    }
    Ok(linked)
}

/// Every record linked to the work item `slug`.
fn with_work_item(all: Vec<Worktree>, slug: &str) -> Vec<Worktree> {
    all.into_iter()
        .filter(|w| w.work_item.as_deref() == Some(slug))
        .collect()
}

fn find_by_path(store: &WorktreeStore, cwd: &Path) -> Result<Worktree> {
    for w in store.list(None)? {
        if w.path.canonicalize().is_ok_and(|p| cwd.starts_with(&p)) {
            return Ok(w);
        }
    }
    anyhow::bail!(
        "no worktree found for directory '{}'; use `tde worktree snapshot <id>`",
        cwd.display()
    )
}

/// Git's state of the worktree, or why it was not read. Only a worktree on this
/// host is read; one call to `git status`.
fn read_git(wt: &Worktree, host: Option<&str>) -> Result<GitState, String> {
    if host != Some(wt.host.as_str()) {
        return Err(format!("the worktree is on {}", wt.host));
    }
    git::status(&SystemRunner, &wt.path).map_err(|e| e.to_string())
}

/// What one agent session in the worktree did, from its events (keyed by
/// [`Event::key`]).
#[derive(Debug)]
struct Session<'a> {
    /// The agent.
    agent: &'a str,
    /// Where it ran: its pane, else its session key.
    place: String,
    /// Turns it finished.
    done: usize,
    /// When it first finished one.
    first_done: Option<i64>,
    /// When it last finished one.
    last_done: Option<i64>,
    /// Its latest state, and when. Events that are not a state (viewed, todos,
    /// tool heartbeats) do not move it.
    latest: Option<(&'a Signal, i64)>,
}

impl Session<'_> {
    /// Still going: its latest state is not a finished turn, an idle prompt or a
    /// closed session.
    fn in_progress(&self) -> bool {
        self.latest
            .is_some_and(|(s, _)| !matches!(s, Signal::Done | Signal::Idle | Signal::SessionEnd))
    }
}

/// Whether a signal is a state of the session, rather than a note about it.
fn is_state(s: &Signal) -> bool {
    !matches!(
        s,
        Signal::Viewed
            | Signal::Tool
            | Signal::Todos { .. }
            | Signal::Task { .. }
            | Signal::Notice { .. }
    )
}

/// A word for a state, for the in-progress list.
fn state_word(s: &Signal) -> &'static str {
    match s {
        Signal::SessionStart => "started",
        Signal::Working | Signal::ShellCommand { .. } | Signal::Tool => "working",
        Signal::Blocked { .. } => "waiting on you",
        Signal::Unblocked { .. } => "answered",
        Signal::Failed { .. } => "failed",
        Signal::Done => "done",
        Signal::Idle => "idle",
        Signal::SessionEnd => "ended",
        Signal::Viewed | Signal::Todos { .. } | Signal::Task { .. } | Signal::Notice { .. } => {
            "seen"
        }
    }
}

/// The sessions in `events` (oldest first), ordered by when each was first seen.
fn sessions<'a>(events: &[&'a Event]) -> Vec<Session<'a>> {
    let mut by_key: BTreeMap<String, (usize, Session<'a>)> = BTreeMap::new();
    for (i, e) in events.iter().enumerate() {
        let (_, s) = by_key.entry(e.key()).or_insert_with(|| {
            (
                i,
                Session {
                    agent: &e.agent,
                    place: e.pane.key().unwrap_or_else(|| e.key()),
                    done: 0,
                    first_done: None,
                    last_done: None,
                    latest: None,
                },
            )
        });
        if e.signal == Signal::Done {
            s.done += 1;
            s.first_done.get_or_insert(e.at);
            s.last_done = Some(e.at);
        }
        if is_state(&e.signal) {
            s.latest = Some((&e.signal, e.at));
        }
    }
    let mut out: Vec<_> = by_key.into_values().collect();
    out.sort_by_key(|(first, _)| *first);
    out.into_iter().map(|(_, s)| s).collect()
}

/// `YYYY-MM-DD HH:MM` UTC.
fn utc_time(at: i64) -> String {
    let secs = at.rem_euclid(86_400);
    format!(
        "{} {:02}:{:02}",
        utc_date(at),
        secs / 3600,
        secs % 3600 / 60
    )
}

/// `n thing`, or `n things`.
fn plural(n: usize, thing: &str) -> String {
    if n == 1 {
        format!("{n} {thing}")
    } else {
        format!("{n} {thing}s")
    }
}

/// A markdown list of `items`, at most [`LIST_LIMIT`] of them and a count of the
/// rest, or `empty` in italics when there are none.
fn push_list(note: &mut String, items: &[String], empty: &str) {
    if items.is_empty() {
        note.push_str(&format!("_({empty})_\n\n"));
        return;
    }
    for item in items.iter().take(LIST_LIMIT) {
        note.push_str(&format!("- {item}\n"));
    }
    if items.len() > LIST_LIMIT {
        note.push_str(&format!("- _{} more_\n", items.len() - LIST_LIMIT));
    }
    note.push('\n');
}

/// Build the markdown summary note. `events` are the worktree's, oldest first;
/// `git` its state or why it was not read; `event_dir` where the events live.
fn build_note(
    worktree: &Worktree,
    events: &[&Event],
    git: &Result<GitState, String>,
    event_dir: &Path,
    now: i64,
) -> String {
    let mut note = String::new();
    let id = note_id(worktree);
    let sessions = sessions(events);

    // Frontmatter. Links use bare note names, not vault paths: tde does not know
    // how a vault is laid out, and Obsidian resolves `[[name]]` anywhere in it.
    note.push_str("---\n");
    note.push_str(&format!("id: {id}\n"));
    note.push_str("type: note\n");
    note.push_str("status: draft\n");
    note.push_str(&format!(
        "tags: [snapshot, {}, {}]\n",
        slugify(&worktree.feature),
        slugify(&worktree.repo)
    ));
    note.push_str("source: tde\n");
    note.push_str(&format!("host: {}\n", yaml_str(&worktree.host)));
    if let Some(ref wi) = worktree.work_item {
        note.push_str(&format!(
            "work_item: {}\n",
            yaml_str(&format!("[[{}]]", one_line(wi)))
        ));
    }
    note.push_str(&format!("updated: {}\n", utc_date(now)));
    note.push_str("---\n\n");

    note.push_str(&format!(
        "# Snapshot: {} ({} on {})\n\n",
        one_line(&worktree.feature),
        one_line(&worktree.repo),
        one_line(&worktree.host)
    ));

    // What was done: finished turns, per session.
    note.push_str("## What was done\n\n");
    let finished: Vec<&Session<'_>> = sessions.iter().filter(|s| s.done > 0).collect();
    if !finished.is_empty() {
        let turns: usize = finished.iter().map(|s| s.done).sum();
        note.push_str(&format!(
            "{} finished in {}.\n\n",
            plural(turns, "turn"),
            plural(finished.len(), "session")
        ));
    }
    let done_items: Vec<String> = finished
        .iter()
        .map(|s| {
            let span = match (s.first_done, s.last_done) {
                (Some(a), Some(b)) if a != b => format!("{} to {}", utc_time(a), utc_time(b)),
                (Some(a), _) => utc_time(a),
                _ => String::new(),
            };
            format!(
                "{} in {}: {}, {span} UTC",
                one_line(s.agent),
                code(&s.place),
                plural(s.done, "turn")
            )
        })
        .collect();
    push_list(&mut note, &done_items, "no finished turns recorded");

    // In progress: sessions whose latest state is not finished.
    note.push_str("## What is in progress\n\n");
    let open: Vec<&Session<'_>> = sessions.iter().filter(|s| s.in_progress()).collect();
    let open_items: Vec<String> = open
        .iter()
        .filter_map(|s| {
            let (signal, at) = s.latest?;
            Some(format!(
                "{} in {}: {} since {} UTC",
                one_line(s.agent),
                code(&s.place),
                state_word(signal),
                utc_time(at)
            ))
        })
        .collect();
    push_list(&mut note, &open_items, "no session in progress");

    // What is next: what the open sessions and git say is left.
    note.push_str("## What is next\n\n");
    let mut next: Vec<String> = open
        .iter()
        .map(|s| {
            format!(
                "finish the {} session in {}",
                one_line(s.agent),
                code(&s.place)
            )
        })
        .collect();
    match git {
        Ok(g) => {
            if g.dirty() {
                next.push(format!(
                    "commit or discard {}",
                    plural(g.changes as usize, "uncommitted change")
                ));
            }
            if g.upstream.is_none() {
                next.push("push the branch: it has no upstream".to_owned());
            } else if !g.upstream_exists {
                next.push("its upstream branch is gone: merged, or deleted?".to_owned());
            } else if g.ahead > 0 {
                next.push(format!(
                    "push {}",
                    plural(g.ahead as usize, "unpushed commit")
                ));
            }
        }
        Err(why) => next.push(format!("check git by hand ({})", one_line(why))),
    }
    push_list(
        &mut note,
        &next,
        "nothing left: no session in progress, the worktree is clean and pushed",
    );

    // Links.
    note.push_str("## Links\n\n");
    note.push_str(&format!("- **Worktree record:** id `{}`\n", worktree.id));
    note.push_str(&format!(
        "- **Path:** {}\n",
        code(&worktree.path.to_string_lossy())
    ));
    if let Some(ref branch) = worktree.branch {
        note.push_str(&format!("- **Branch:** {}\n", code(branch)));
        if let Some(ref base) = worktree.base {
            note.push_str(&format!("- **Base:** {}\n", code(base)));
            note.push_str(&format!(
                "- **Commits:** {}\n",
                code(&format!(
                    "git -C {} log --oneline {}",
                    sh_quote(&worktree.path.to_string_lossy()),
                    sh_quote(&format!("{base}..{branch}"))
                ))
            ));
        }
    }
    if let Some(ref wi) = worktree.work_item {
        note.push_str(&format!("- **Work item:** [[{}]]\n", one_line(wi)));
    }
    note.push_str(&format!(
        "- **Metrics:** tde's event log, {}\n",
        code(&event_dir.to_string_lossy())
    ));

    // Resume.
    note.push_str("\n## Resume\n\n");
    note.push_str("In a terminal:\n\n");
    note.push_str("```sh\n");
    note.push_str(&format!(
        "cd -- {}\n",
        sh_quote(&worktree.path.to_string_lossy())
    ));
    if let Some(ref branch) = worktree.branch {
        note.push_str(&format!("git switch -- {}\n", sh_quote(branch)));
    }
    note.push_str("```\n\n");
    note.push_str("For an agent:\n\n");
    note.push_str("```text\n");
    note.push_str(&format!(
        "Resume {} in {}: read the note {id}, then continue from its in-progress and next items.\n",
        one_line(&worktree.feature),
        one_line(&worktree.repo)
    ));
    note.push_str("```\n");

    note
}

/// Write the note as `<id>.md` in `dir`, replacing the previous snapshot of the
/// same worktree. With `force`, an existing note is kept and a new one is written
/// beside it (`<id>-1.md`, `<id>-2.md`, ...).
fn write_file(note: &str, id: &str, dir: &Path, force: bool, dry_run: bool) -> Result<()> {
    let mut path = dir.join(format!("{id}.md"));
    if force && path.exists() {
        path = (1..)
            .map(|n| dir.join(format!("{id}-{n}.md")))
            .find(|p| !p.exists())
            .unwrap_or(path);
    }

    if dry_run {
        eprintln!("would write {} ({} bytes)", path.display(), note.len());
        return Ok(());
    }

    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    // A temp file renamed over the note: a reader (or a second hook racing this
    // one) never sees half a note.
    crate::config_init::replace(&path, note, None)
        .with_context(|| format!("writing {}", path.display()))?;

    eprintln!("snapshot written to {}", path.display());
    Ok(())
}

/// Pipe the note to `cmd`, run by the platform's shell: `sh -c` (`cmd /C` on
/// Windows).
fn write_command(note: &str, cmd: &str, dry_run: bool) -> Result<()> {
    if dry_run {
        eprintln!("would run {cmd} ({} bytes on stdin)", note.len());
        return Ok(());
    }

    #[cfg(windows)]
    let mut shell = {
        let mut c = std::process::Command::new("cmd");
        c.arg("/C").arg(cmd);
        c
    };
    #[cfg(not(windows))]
    let mut shell = {
        let mut c = std::process::Command::new("sh");
        c.arg("-c").arg(cmd);
        c
    };
    let mut child = shell
        .stdin(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .spawn()
        .with_context(|| format!("running {cmd}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(note.as_bytes())
            .with_context(|| format!("writing to {cmd}"))?;
    }

    let status = child.wait().with_context(|| format!("running {cmd}"))?;
    if !status.success() {
        anyhow::bail!("{cmd} failed: {status}");
    }

    eprintln!("snapshot piped to {cmd}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tde_store::{Panes, Source};

    fn sample_worktree() -> Worktree {
        Worktree {
            id: 1,
            feature: "test-feature".to_owned(),
            repo: "test-repo".to_owned(),
            host: "my-host".to_owned(),
            path: PathBuf::from("/path/to/test-feature"),
            repo_path: Some(PathBuf::from("/path/to/test-repo")),
            branch: Some("feat/test-feature".to_owned()),
            base: Some("master".to_owned()),
            work_item: Some("tde-snapshots".to_owned()),
            created: 1_700_000_000,
            origin: tde_store::Origin::Tde,
            steps: Vec::new(),
        }
    }

    fn clean() -> Result<GitState, String> {
        Ok(GitState {
            branch: Some("feat/test-feature".to_owned()),
            upstream: Some("origin/feat/test-feature".to_owned()),
            upstream_exists: true,
            ..GitState::default()
        })
    }

    fn note(wt: &Worktree, events: &[&Event], git: &Result<GitState, String>) -> String {
        build_note(
            wt,
            events,
            git,
            Path::new("/path/to/state/events"),
            1_700_000_000,
        )
    }

    fn ev(at: i64, pane: &str, signal: Signal) -> Event {
        Event {
            at,
            agent: "claude".to_owned(),
            event: "e".to_owned(),
            session: None,
            pane: Panes {
                tmux: Some(pane.to_owned()),
                ..Panes::default()
            },
            cwd: Some("/path/to/test-feature".to_owned()),
            signal,
            source: Source::Hook,
        }
    }

    #[test]
    fn build_note_contains_frontmatter() {
        let note = note(&sample_worktree(), &[], &clean());
        assert!(note.starts_with("---"));
        assert!(note.contains("type: note"));
        assert!(note.contains("source: tde"));
        assert!(note.contains("id: snapshot-test-feature-test-repo-my-host\n"));
        assert!(note.contains("host: \"my-host\"\n"));
        assert!(!note.contains("Roadmap/"), "no vault layout baked in");
    }

    #[test]
    fn build_note_contains_resume_and_an_agent_prompt() {
        let note = note(&sample_worktree(), &[], &clean());
        assert!(note.contains("## Resume"));
        assert!(note.contains("cd -- '/path/to/test-feature'\n"));
        assert!(note.contains("git switch -- 'feat/test-feature'\n"));
        assert!(note.contains(
            "Resume test-feature in test-repo: read the note \
             snapshot-test-feature-test-repo-my-host, then continue"
        ));
    }

    #[test]
    fn hostile_names_stay_inert() {
        let mut wt = sample_worktree();
        wt.path = PathBuf::from("/p/x'; rm -rf ~; '");
        wt.branch = Some("b$(id)".to_owned());
        wt.work_item = Some("w\"\ninjected: true]]".to_owned());
        wt.feature = "f\nResume evil".to_owned();
        let note = note(&wt, &[], &clean());
        assert!(
            note.contains(r#"cd -- '/p/x'\''; rm -rf ~; '\'''"#),
            "{note}"
        );
        assert!(note.contains("git switch -- 'b$(id)'\n"), "{note}");
        assert!(!note.contains("\ninjected: true"), "{note}");
        assert!(!note.contains("\nResume evil"), "{note}");
        assert!(
            note.contains(r#"work_item: "[[w\" injected: true  ]]""#),
            "{note}"
        );
    }

    #[test]
    fn build_note_links_the_commit_range_and_the_event_log() {
        let note = note(&sample_worktree(), &[], &clean());
        assert!(note.contains("- **Work item:** [[tde-snapshots]]\n"));
        assert!(note.contains("work_item: \"[[tde-snapshots]]\"\n"));
        assert!(note.contains("- **Branch:** `feat/test-feature`\n"));
        assert!(note.contains("- **Base:** `master`\n"));
        assert!(
            note.contains(
                "- **Commits:** `git -C '/path/to/test-feature' log --oneline \
                 'master..feat/test-feature'`\n"
            ),
            "{note}"
        );
        assert!(note.contains("- **Metrics:** tde's event log, `/path/to/state/events`\n"));
        assert!(!note.contains("link from the work item"), "no placeholder");
    }

    #[test]
    fn a_session_whose_turn_finished_is_not_in_progress() {
        let e = [
            ev(100, "%1", Signal::Working),
            ev(200, "%1", Signal::Done),
            ev(250, "%1", Signal::Viewed),
            ev(300, "%2", Signal::Working),
            ev(400, "%1", Signal::Working),
            ev(500, "%1", Signal::Done),
        ];
        let refs: Vec<&Event> = e.iter().collect();
        let note = note(&sample_worktree(), &refs, &clean());
        let (done, rest) = note.split_once("## What is in progress").expect("sections");
        let (open, next) = rest.split_once("## What is next").expect("sections");
        assert!(done.contains("2 turns finished in 1 session."), "{done}");
        assert!(
            done.contains(
                "- claude in `tmux:%1`: 2 turns, 1970-01-01 00:03 to 1970-01-01 00:08 UTC\n"
            ),
            "{done}"
        );
        assert!(!open.contains("%1"), "%1 finished: {open}");
        assert!(
            open.contains("- claude in `tmux:%2`: working since 1970-01-01 00:05 UTC\n"),
            "{open}"
        );
        assert!(
            next.contains("- finish the claude session in `tmux:%2`\n"),
            "{next}"
        );
    }

    #[test]
    fn next_comes_from_git() {
        let wt = sample_worktree();
        let dirty = Ok(GitState {
            upstream: Some("origin/x".to_owned()),
            upstream_exists: true,
            ahead: 2,
            changes: 1,
            ..GitState::default()
        });
        let n = note(&wt, &[], &dirty);
        assert!(
            n.contains("- commit or discard 1 uncommitted change\n"),
            "{n}"
        );
        assert!(n.contains("- push 2 unpushed commits\n"), "{n}");
        let n = note(&wt, &[], &Ok(GitState::default()));
        assert!(n.contains("- push the branch: it has no upstream\n"), "{n}");
        let n = note(&wt, &[], &Err("the worktree is on other-host".to_owned()));
        assert!(
            n.contains("- check git by hand (the worktree is on other-host)\n"),
            "{n}"
        );
        let n = note(&wt, &[], &clean());
        assert!(n.contains("_(nothing left:"), "{n}");
    }

    #[test]
    fn long_lists_are_cut_at_the_limit() {
        let e: Vec<Event> = (0..12)
            .map(|i| ev(i, &format!("%{i}"), Signal::Working))
            .collect();
        let refs: Vec<&Event> = e.iter().collect();
        let note = note(&sample_worktree(), &refs, &clean());
        assert!(note.contains("- _2 more_\n"), "{note}");
    }

    #[test]
    fn note_id_has_the_host_and_no_separators() {
        let mut wt = sample_worktree();
        wt.feature = "Big Change/../x".to_owned();
        let id = note_id(&wt);
        assert_eq!(id, "snapshot-big-change----x-test-repo-my-host");
        assert_eq!(id, note_id(&wt));
        wt.host = "other-host".to_owned();
        assert_ne!(id, note_id(&wt), "two hosts, two notes");
    }

    #[test]
    fn a_work_item_selects_every_linked_record() {
        let a = sample_worktree();
        let mut b = sample_worktree();
        b.id = 2;
        b.repo = "other-repo".to_owned();
        let mut c = sample_worktree();
        c.id = 3;
        c.work_item = None;
        let got = with_work_item(vec![a, b, c], "tde-snapshots");
        assert_eq!(got.iter().map(|w| w.id).collect::<Vec<_>>(), [1, 2]);
    }

    #[test]
    fn dest_precedence_is_output_then_env_then_config() {
        let cfg = || Ok(Some(PathBuf::from("/path/to/config-dir")));
        let env = || Some(OsString::from("/path/to/env-dir"));
        let dir = |p: &str| Some(Dest::Dir(PathBuf::from(p)));
        assert_eq!(
            resolve_dest(Sink::Vault, Some("/path/to/out"), env(), cfg).expect("ok"),
            dir("/path/to/out")
        );
        assert_eq!(
            resolve_dest(Sink::Vault, None, env(), cfg).expect("ok"),
            dir("/path/to/env-dir")
        );
        assert_eq!(
            resolve_dest(Sink::Vault, None, Some(OsString::new()), cfg).expect("ok"),
            dir("/path/to/config-dir")
        );
        assert_eq!(
            resolve_dest(Sink::Vault, None, None, || Ok(None)).expect("ok"),
            None,
            "unconfigured: a quiet no-op"
        );
        assert_eq!(
            resolve_dest(Sink::Off, Some("/path/to/out"), env(), cfg).expect("ok"),
            None
        );
        assert_eq!(
            resolve_dest(Sink::Command, Some("cat"), None, cfg).expect("ok"),
            Some(Dest::Command("cat".to_owned()))
        );
        assert!(resolve_dest(Sink::Directory, None, env(), cfg).is_err());
        assert!(resolve_dest(Sink::Command, None, env(), cfg).is_err());
    }

    #[test]
    fn in_worktree_matches_components_not_prefixes() {
        let root = Path::new("/path/to/feat");
        assert!(in_worktree(Some("/path/to/feat"), root));
        assert!(in_worktree(Some("/path/to/feat/src"), root));
        assert!(!in_worktree(Some("/path/to/feature"), root));
        assert!(!in_worktree(None, root));
    }

    #[test]
    fn write_file_replaces_then_force_keeps_both() {
        let dir = std::env::temp_dir().join(format!("tde-snap-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write_file("one", "snap", &dir, false, false).expect("io");
        write_file("two", "snap", &dir, false, false).expect("io");
        assert_eq!(
            std::fs::read_to_string(dir.join("snap.md")).expect("io"),
            "two"
        );
        write_file("three", "snap", &dir, true, false).expect("io");
        assert_eq!(
            std::fs::read_to_string(dir.join("snap.md")).expect("io"),
            "two"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("snap-1.md")).expect("io"),
            "three"
        );
        assert_eq!(
            std::fs::read_dir(&dir).expect("io").count(),
            2,
            "no temp file left"
        );
        std::fs::remove_dir_all(&dir).expect("io");
    }
}
