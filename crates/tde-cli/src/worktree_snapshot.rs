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
//! or off. The vault inbox is `--output` or `$TDE_SNAPSHOT_DIR`; with neither
//! set the vault sink does nothing, so the hook never writes where nobody asked.
//! Running it twice updates the same note (`--force` writes a new one).

use std::io::Write as _;
use std::path::Path;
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

    /// Destination for the sink: a directory (vault, directory) or a shell
    /// command to pipe the note to (command). For `vault` it defaults to
    /// `$TDE_SNAPSHOT_DIR`; `directory` and `command` require it.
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
    match execute(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("tde worktree snapshot: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn execute(args: &SnapshotArgs) -> Result<()> {
    if args.sink == Sink::Off {
        return Ok(());
    }
    // Resolve the destination before touching the store: an unconfigured vault
    // sink is a quiet no-op, which is what the `done` hook relies on.
    let dest = match (args.sink, &args.output) {
        (_, Some(out)) => out.clone(),
        (Sink::Vault, None) => match std::env::var_os("TDE_SNAPSHOT_DIR") {
            Some(d) if !d.is_empty() => d.to_string_lossy().into_owned(),
            _ => {
                eprintln!(
                    "tde worktree snapshot: no vault inbox; pass --output or set TDE_SNAPSHOT_DIR"
                );
                return Ok(());
            }
        },
        (Sink::Directory, None) => anyhow::bail!("--output is required for --sink directory"),
        (Sink::Command, None) => anyhow::bail!("--output is required for --sink command"),
        (Sink::Off, None) => unreachable!("handled above"),
    };

    let store = WorktreeStore::open_default()?;
    let worktree = resolve_worktree(&store, &args.target)?;

    let log = EventLog::new(&tde_store::state_dir()?);
    let events = collect_events(&log, &worktree);

    let note = build_note(&worktree, &events, unix_now_secs());
    let id = note_id(&worktree);

    match args.sink {
        Sink::Vault | Sink::Directory => {
            write_file(&note, &id, Path::new(&dest), args.force, args.dry_run)
        }
        Sink::Command => write_command(&note, &dest, args.dry_run),
        Sink::Off => Ok(()),
    }
}

/// Collect events relevant to this worktree: recent events whose captured cwd
/// is the worktree's path or inside it.
fn collect_events(log: &EventLog, worktree: &tde_store::Worktree) -> Vec<tde_store::Event> {
    let events = log.read_recent(30).unwrap_or_default();
    events
        .into_iter()
        .filter(|e| in_worktree(e.cwd.as_deref(), &worktree.path))
        .collect()
}

/// Whether an event's cwd is the worktree path or below it (path components,
/// not string prefixes: `/a/b` does not contain `/a/bc`).
fn in_worktree(cwd: Option<&str>, path: &Path) -> bool {
    cwd.is_some_and(|c| Path::new(c).starts_with(path))
}

/// Stable note id: the same worktree always maps to the same note.
fn note_id(worktree: &tde_store::Worktree) -> String {
    format!(
        "snapshot-{}-{}",
        slugify(&worktree.feature),
        slugify(&worktree.repo)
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

/// Lowercase, with anything but ASCII letters, digits, `-` and `_` turned into `-`,
/// so a feature or repo name can never put a path separator in the file name.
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
fn build_note(worktree: &tde_store::Worktree, events: &[tde_store::Event], now: i64) -> String {
    let mut note = String::new();
    let today = tde_store::event::utc_date(now);

    // Frontmatter. Links use bare note names, not vault paths: tde does not know
    // how a vault is laid out, and Obsidian resolves `[[name]]` anywhere in it.
    note.push_str("---\n");
    note.push_str(&format!("id: {}\n", note_id(worktree)));
    note.push_str("type: note\n");
    note.push_str("status: draft\n");
    note.push_str(&format!(
        "tags: [snapshot, {}, {}]\n",
        slugify(&worktree.feature),
        slugify(&worktree.repo)
    ));
    note.push_str("source: tde\n");
    if let Some(ref wi) = worktree.work_item {
        note.push_str(&format!(
            "work_item: {}\n",
            yaml_str(&format!("[[{}]]", one_line(wi)))
        ));
    }
    note.push_str(&format!("updated: {today}\n"));
    note.push_str("---\n\n");

    // Title.
    note.push_str(&format!(
        "# Snapshot: {} ({})\n\n",
        one_line(&worktree.feature),
        one_line(&worktree.repo)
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
        note.push_str(&format!("- **Branch:** `{}`\n", one_line(branch)));
        if let Some(ref base) = worktree.base {
            note.push_str(&format!("- **Base:** `{}`\n", one_line(base)));
        }
    }
    if let Some(ref wi) = worktree.work_item {
        note.push_str(&format!("- **Work item:** [[{}]]\n", one_line(wi)));
    }
    note.push_str("- **Commits and MR:** link from the work item note\n");
    note.push_str("- **Metrics:** event log in tde state directory\n");

    // Resume prompt.
    note.push_str("\n## Resume\n\n");
    note.push_str("To resume work on this task:\n\n");
    note.push_str("```bash\n");
    note.push_str(&format!(
        "cd -- {}\n",
        sh_quote(&worktree.path.to_string_lossy())
    ));
    if let Some(ref branch) = worktree.branch {
        note.push_str(&format!("git switch -- {}\n", sh_quote(branch)));
    }
    note.push_str("```\n\n");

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
    // Write a temp file and rename it over the note, so a reader (or a second
    // hook racing this one) never sees half a note.
    let tmp = dir.join(format!(".{id}.md.tde-tmp-{}", std::process::id()));
    std::fs::write(&tmp, note).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, &path)
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
        .with_context(|| format!("writing {}", path.display()))?;

    eprintln!("snapshot written to {}", path.display());
    Ok(())
}

/// Pipe the note to a shell command.
fn write_command(note: &str, cmd_str: &str, dry_run: bool) -> Result<()> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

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
        let note = build_note(&wt, &[], 1_700_000_000);
        assert!(note.starts_with("---"));
        assert!(note.contains("type: note"));
        assert!(note.contains("source: tde"));
        assert!(note.contains("id: snapshot-test-feature-test-repo\n"));
        assert!(!note.contains("Roadmap/"), "no vault layout baked in");
    }

    #[test]
    fn build_note_contains_resume() {
        let wt = sample_worktree();
        let note = build_note(&wt, &[], 1_700_000_000);
        assert!(note.contains("## Resume"));
        assert!(note.contains("cd -- '/path/to/test-feature'\n"));
        assert!(note.contains("git switch -- 'feat/test-feature'\n"));
    }

    #[test]
    fn hostile_names_stay_inert() {
        let mut wt = sample_worktree();
        wt.path = PathBuf::from("/p/x'; rm -rf ~; '");
        wt.branch = Some("b$(id)".to_owned());
        wt.work_item = Some("w\"\ninjected: true]]".to_owned());
        let note = build_note(&wt, &[], 1_700_000_000);
        assert!(
            note.contains(r#"cd -- '/p/x'\''; rm -rf ~; '\'''"#),
            "{note}"
        );
        assert!(note.contains("git switch -- 'b$(id)'\n"), "{note}");
        assert!(!note.contains("\ninjected: true"), "{note}");
        assert!(
            note.contains(r#"work_item: "[[w\" injected: true  ]]""#),
            "{note}"
        );
    }

    #[test]
    fn build_note_contains_links() {
        let wt = sample_worktree();
        let note = build_note(&wt, &[], 1_700_000_000);
        assert!(note.contains("## Links"));
        assert!(note.contains("- **Work item:** [[tde-snapshots]]\n"));
        assert!(note.contains("work_item: \"[[tde-snapshots]]\"\n"));
        assert!(note.contains("- **Branch:** `feat/test-feature`\n"));
        assert!(note.contains("- **Base:** `master`\n"));
        assert!(note.contains("**Worktree record:**"));
    }

    #[test]
    fn build_note_sections() {
        let wt = sample_worktree();
        let note = build_note(&wt, &[], 1_700_000_000);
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

    #[test]
    fn note_id_is_stable_and_has_no_separators() {
        let mut wt = sample_worktree();
        wt.feature = "Big Change/../x".to_owned();
        let id = note_id(&wt);
        assert_eq!(id, "snapshot-big-change----x-test-repo");
        assert_eq!(id, note_id(&wt));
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
