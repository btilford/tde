//! `tde worktree snapshot`: write a summary note for a worktree or work item.
//!
//! At `done` (from the hooks) or before every cleanup, a snapshot writes a
//! markdown summary note so closing a worktree loses nothing: what was done,
//! what is in progress and how to resume are recorded first.
//!
//! The note links to the handoff or plan, the commits and the MR. It does not
//! copy them. Metrics stay in the database; the note links to them instead.
//!
//! Sinks: vault inbox (default, for wiki ingestion), a directory, a command,
//! or off. Running it twice updates the same note.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::Args;
use tde_store::{EventLog, Signal, WorktreeStore};

/// `tde worktree snapshot` arguments.
#[derive(Debug, Args)]
pub struct SnapshotArgs {
    /// The worktree record id or work-item slug to snapshot. If omitted,
    /// infers from the current directory or `$TMUX_PANE` / `$REX_BLOCK`.
    #[arg(value_name = "WORKTREE|WORK-ITEM")]
    pub target: Option<String>,

    /// Sink: `vault` (default), `directory`, `command`, or `off`.
    #[arg(long, value_enum, default_value = "vault")]
    pub sink: Sink,

    /// Destination for the sink: a vault inbox path (vault/directory), or a
    /// shell command to pipe to (command). Interpreted as `VAULT_DIR/inbox`
    /// when omitted for vault and directory sinks.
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

pub fn run(args: &SnapshotArgs) -> ExitCode {
    if let Err(e) = execute(args) {
        eprintln!("tde worktree snapshot: {e:#}");
    }
    ExitCode::SUCCESS
}

fn execute(args: &SnapshotArgs) -> Result<()> {
    let store = WorktreeStore::open_default()?;
    let worktree = resolve_worktree(&store, &args.target)?;

    let log = EventLog::new(&tde_store::state_dir()?);
    let events = collect_events(&log, &worktree);

    let note = build_note(&worktree, &events);

    match args.sink {
        Sink::Vault => write_vault(&note, &args.output, args.dry_run)?,
        Sink::Directory => write_directory(&note, &args.output, args.dry_run)?,
        Sink::Command => write_command(&note, &args.output, args.dry_run)?,
        Sink::Off => {}
    }

    Ok(())
}

/// Collect events relevant to this worktree: recent events whose pane or session
/// matches the worktree's path (via the hook's captured cwd/pane).
fn collect_events(log: &EventLog, worktree: &tde_store::Worktree) -> Vec<tde_store::Event> {
    let events = log.read_recent(30).unwrap_or_default();
    let path = worktree.path.to_string_lossy();
    events
        .into_iter()
        .filter(|e| {
            // Match by the worktree's path appearing in the session key,
            // or the event's cwd matching the worktree's path.
            e.cwd.as_deref() == Some(path.as_ref())
                || e.key().contains(path.split('/').next_back().unwrap_or(""))
        })
        .collect()
}

/// Resolve the target worktree from id, work-item, or current directory.
fn resolve_worktree(store: &WorktreeStore, target: &Option<String>) -> Result<tde_store::Worktree> {
    if let Some(t) = target {
        // Try as integer id first.
        if let Ok(id) = t.parse::<i64>()
            && let Some(wt) = store.get(id)?
        {
            return Ok(wt);
        }
        // Try as work-item slug.
        if let Some(wt) = find_by_work_item(store, t)? {
            return Ok(wt);
        }
        anyhow::bail!("no worktree found for '{}'", t);
    }

    // Infer from current directory: find the worktree whose path contains cwd.
    let cwd = std::env::current_dir()?;
    find_by_path(store, &cwd)
}

fn find_by_work_item(store: &WorktreeStore, slug: &str) -> Result<Option<tde_store::Worktree>> {
    let works: Vec<_> = store.list(None)?;
    Ok(works
        .into_iter()
        .find(|w| Some(slug) == w.work_item.as_deref()))
}

fn find_by_path(store: &WorktreeStore, cwd: &Path) -> Result<tde_store::Worktree> {
    let works: Vec<_> = store.list(None)?;
    for w in works {
        if w.path.canonicalize().is_ok_and(|p| cwd.starts_with(&p)) {
            return Ok(w);
        }
    }
    anyhow::bail!(
        "no worktree found for directory '{}'; use `tde worktree snapshot <id>`",
        cwd.display()
    )
}

/// Build the markdown summary note.
fn build_note(worktree: &tde_store::Worktree, events: &[tde_store::Event]) -> String {
    let mut note = String::new();

    // Frontmatter.
    note.push_str("---\n");
    let slug = worktree.feature.replace(' ', "-").to_lowercase();
    note.push_str(&format!(
        "id: snapshot-{}-{}\n",
        slug,
        tde_store::event::utc_date(unix_now_secs())
    ));
    note.push_str("type: note\n");
    note.push_str("status: draft\n");
    note.push_str(&format!("tags: [snapshot, {}, {}]\n", slug, worktree.repo));
    note.push_str("project: [[Projects/tde/README]]\n");
    note.push_str("source: tde\n");
    if let Some(ref wi) = worktree.work_item {
        note.push_str(&format!("work_item: [[Roadmap/Stories/{}]]\n", wi));
    }
    note.push_str(&format!(
        "created: {}\n",
        tde_store::event::utc_date(unix_now_secs())
    ));
    note.push_str(&format!(
        "updated: {}\n",
        tde_store::event::utc_date(unix_now_secs())
    ));
    note.push_str("---\n\n");

    // Title.
    note.push_str(&format!(
        "# Snapshot: {} ({})\n\n",
        worktree.feature, worktree.repo
    ));

    // What was done.
    note.push_str("## What was done\n\n");
    let done_events: Vec<_> = events.iter().filter(|e| e.signal == Signal::Done).collect();
    let done_count = done_events.len();
    if done_count == 0 {
        note.push_str("_(no completed turns recorded)_\n\n");
    } else {
        note.push_str(&format!(
            "{} turn{} completed during this work session.\n\n",
            done_count,
            if done_count == 1 { "" } else { "s" }
        ));
        for e in done_events.iter().take(10) {
            note.push_str(&format!(
                "- `{}` at {}\n",
                e.event,
                tde_store::event::utc_date(e.at)
            ));
        }
        if done_count > 10 {
            note.push_str(&format!("- *{} more…*\n", done_count - 10));
        }
        note.push('\n');
    }

    // In progress.
    note.push_str("## What is in progress\n\n");
    let working_events: Vec<_> = events
        .iter()
        .filter(|e| e.signal == Signal::Working)
        .collect();
    if working_events.is_empty() {
        note.push_str("_(nothing actively in progress — session ended cleanly)_\n\n");
    } else {
        note.push_str(&format!(
            "{} turn{} in progress when the session ended.\n\n",
            working_events.len(),
            if working_events.len() == 1 { "" } else { "s" }
        ));
        for e in working_events.iter().take(10) {
            note.push_str(&format!(
                "- `{}` at {}\n",
                e.event,
                tde_store::event::utc_date(e.at)
            ));
        }
        if working_events.len() > 10 {
            note.push_str(&format!("- *{} more…*\n", working_events.len() - 10));
        }
        note.push('\n');
    }

    // What is next.
    note.push_str("## What is next\n\n");
    note.push_str("_(review the in-progress items above to determine next steps)_\n\n");

    // Links.
    note.push_str("## Links\n\n");
    note.push_str(&format!("- **Worktree record:** id `{}`\n", worktree.id));
    note.push_str(&format!("- **Path:** `{}`\n", worktree.path.display()));
    if let Some(ref branch) = worktree.branch {
        note.push_str(&format!("- **Branch:** `{}\n", branch));
        if let Some(ref base) = worktree.base {
            note.push_str(&format!("- **Base:** `{}\n", base));
        }
    }
    if let Some(ref wi) = worktree.work_item {
        note.push_str(&format!("- **Work item:** [[Roadmap/Stories/{}]]\n", wi));
    }
    note.push_str("- **Commits and MR:** link from the work item note\n");
    note.push_str("- **Metrics:** event log in tde state directory\n");

    // Resume prompt.
    note.push_str("\n## Resume\n\n");
    note.push_str("To resume work on this task:\n\n");
    note.push_str("```bash\n");
    note.push_str(&format!("cd {}\n", worktree.path.display()));
    if let Some(ref branch) = worktree.branch {
        note.push_str(&format!("git checkout {}\n", branch));
    }
    note.push_str("```\n\n");

    note
}

/// Write the note to the vault inbox.
fn write_vault(note: &str, output: &Option<String>, dry_run: bool) -> Result<()> {
    let dir = output
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(vault_inbox_dir);

    if dry_run {
        eprintln!("Would write to: {}", dir.display());
        eprintln!("Content length: {} bytes", note.len());
        return Ok(());
    }

    std::fs::create_dir_all(&dir)?;
    let id = note
        .lines()
        .find(|l| l.starts_with("id:"))
        .and_then(|l| l.strip_prefix("id:").map(|s| s.trim()))
        .unwrap_or("snapshot-unknown");
    let path = dir.join(format!("{}.md", id));

    let mut file = std::fs::File::create(&path)?;
    file.write_all(note.as_bytes())?;
    file.flush()?;

    eprintln!("Snapshot written to: {}", path.display());
    Ok(())
}

/// Write the note to a local directory.
fn write_directory(note: &str, output: &Option<String>, dry_run: bool) -> Result<()> {
    let dir = output
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("./snapshots"));

    if dry_run {
        eprintln!("Would write to: {}", dir.display());
        eprintln!("Content length: {} bytes", note.len());
        return Ok(());
    }

    std::fs::create_dir_all(&dir)?;
    let id = note
        .lines()
        .find(|l| l.starts_with("id:"))
        .and_then(|l| l.strip_prefix("id:").map(|s| s.trim()))
        .unwrap_or("snapshot-unknown");
    let path = dir.join(format!("{}.md", id));

    let mut file = std::fs::File::create(&path)?;
    file.write_all(note.as_bytes())?;
    file.flush()?;

    eprintln!("Snapshot written to: {}", path.display());
    Ok(())
}

/// Pipe the note to a shell command.
fn write_command(note: &str, output: &Option<String>, dry_run: bool) -> Result<()> {
    let cmd_str = output
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("--output required for --sink command"))?;

    if dry_run {
        eprintln!("Would run: {}", cmd_str);
        eprintln!("Content length: {} bytes", note.len());
        return Ok(());
    }

    let mut child = std::process::Command::new("sh")
        .arg("-c")
        .arg(cmd_str)
        .stdin(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .spawn()
        .with_context(|| format!("failed to spawn command: {}", cmd_str))?;

    if let Some(ref mut stdin) = child.stdin {
        stdin.write_all(note.as_bytes())?;
    }

    let status = child.wait()?;
    if !status.success() {
        anyhow::bail!("command exited with status: {}", status);
    }

    eprintln!("Snapshot piped to command successfully.");
    Ok(())
}

fn unix_now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn vault_inbox_dir() -> PathBuf {
    // Default vault inbox: configurable via VAULT_DIR env var.
    std::env::var("VAULT_DIR")
        .ok()
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            // Fallback: a placeholder path that users override via VAULT_DIR.
            let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
            home.join("vault/notes/Inbox")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_worktree() -> tde_store::Worktree {
        tde_store::Worktree {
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

    #[test]
    fn build_note_contains_frontmatter() {
        let wt = sample_worktree();
        let note = build_note(&wt, &[]);
        assert!(note.starts_with("---"));
        assert!(note.contains("type: note"));
        assert!(note.contains("source: tde"));
        assert!(note.contains("snapshot-test-feature"));
    }

    #[test]
    fn build_note_contains_resume() {
        let wt = sample_worktree();
        let note = build_note(&wt, &[]);
        assert!(note.contains("## Resume"));
        assert!(note.contains("cd /path/to/test-feature"));
        assert!(note.contains("git checkout feat/test-feature"));
    }

    #[test]
    fn build_note_contains_links() {
        let wt = sample_worktree();
        let note = build_note(&wt, &[]);
        assert!(note.contains("## Links"));
        assert!(note.contains("[[Roadmap/Stories/tde-snapshots]]"));
        assert!(note.contains("**Worktree record:**"));
    }

    #[test]
    fn build_note_sections() {
        let wt = sample_worktree();
        let note = build_note(&wt, &[]);
        assert!(note.contains("## What was done"));
        assert!(note.contains("## What is in progress"));
        assert!(note.contains("## What is next"));
    }

    #[test]
    fn utc_date_produces_iso_format() {
        let date = tde_store::event::utc_date(unix_now_secs());
        let parts: Vec<&str> = date.split('-').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0].len(), 4);
        assert_eq!(parts[1].len(), 2);
        assert_eq!(parts[2].len(), 2);
    }
}
