//! `tde config init`: write the documented default config (story tde-config-init).
//!
//! This and `tde configure` are the only commands that write `config.yaml`. Both read
//! and write that one file: `config.d/` is never read here, written or deleted
//! (decision 56).
//!
//! - No file: write the example, creating the folder.
//! - A file: refuse, unless `--preserve` (the file's own keys kept, the rest added at
//!   their defaults) or `--force` (replaced by the example).
//! - Every overwrite first saves `config.yaml.bak-<time>`, shows a diff and asks.
//!   `--yes` skips the question and `--dry-run` stops after the diff.
//! - A symlink (stow, decision 44) is written through, never replaced: the link stays.
//!   Where it points is said first and the answer asked.

use std::fs;
use std::io::{self, BufRead as _, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::Args;
use tde_core::{Config, Date};

use crate::setup::{link_target, shown, with_suffix, write_new};

#[derive(Debug, Args)]
pub struct InitArgs {
    /// Keep every key the file sets, add the missing ones at their defaults, and
    /// re-render with the doc comments. Reads `config.yaml` alone, never `config.d/`.
    #[arg(long, conflicts_with = "force")]
    preserve: bool,
    /// Replace the file with the example.
    #[arg(long)]
    force: bool,
    /// Do not ask before writing.
    #[arg(long, short = 'y')]
    yes: bool,
    /// Show the diff and stop: nothing is written, no backup either.
    #[arg(long)]
    dry_run: bool,
}

/// What to do when the file exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Existing {
    Preserve,
    Force,
    /// Refuse, saying why: `tde config init` with no flag.
    Refuse,
    /// Leave it alone and succeed: the first-install step of `tde setup`.
    Skip,
}

pub fn run(args: &InitArgs, path: &Path) -> Result<ExitCode> {
    let existing = if args.preserve {
        Existing::Preserve
    } else if args.force {
        Existing::Force
    } else {
        Existing::Refuse
    };
    init(path, existing, args.yes, args.dry_run)
}

/// The first-install step of `tde setup`: write the example when there is no file, and
/// say so and change nothing when there is one.
pub fn first_install(path: &Path) -> Result<ExitCode> {
    init(path, Existing::Skip, false, false)
}

/// Where the config really lives when a link is in the way.
pub(crate) struct Through {
    /// What to tell the user, one line.
    pub(crate) note: String,
    /// Where the write lands.
    pub(crate) write_to: PathBuf,
    /// A symlinked folder holds the file (stow folds a whole directory when nothing
    /// conflicts), so the backup must not be written beside it.
    folded: bool,
}

#[cfg(test)]
impl Through {
    /// A link to `write_to`, for tests.
    pub(crate) fn for_test(write_to: &str) -> Self {
        Self {
            note: format!("a link to {write_to}"),
            write_to: PathBuf::from(write_to),
            folded: false,
        }
    }
}

/// The nearest symlinked ancestor of `path` and what it resolves to. Looks no higher
/// than the home directory (a symlinked `/home` is not a stow link); outside home, at
/// the parent only.
fn folded_ancestor(path: &Path) -> Option<(PathBuf, Result<PathBuf, PathBuf>)> {
    let home = dirs::home_dir().filter(|h| path.starts_with(h));
    for (n, anc) in path.ancestors().skip(1).enumerate() {
        if anc.as_os_str().is_empty() || home.as_deref() == Some(anc) {
            break;
        }
        if home.is_none() && n > 0 {
            break;
        }
        if fs::symlink_metadata(anc).is_ok_and(|m| m.file_type().is_symlink()) {
            // A link whose target is gone does not resolve: name where it points.
            let resolved = fs::canonicalize(anc)
                .map_err(|_| fs::read_link(anc).unwrap_or_else(|_| PathBuf::from("?")));
            return Some((anc.to_owned(), resolved));
        }
    }
    None
}

/// What [`locate`] found at the config path.
pub(crate) enum Located {
    /// The file can be read (or is absent and can be created). `through` is set when a
    /// link is in the way; `old` is the file's text, `None` when there is no file.
    Found {
        through: Option<Through>,
        old: Option<String>,
    },
    /// A link to nothing: the message to print. Nothing can be written.
    Dangling(String),
}

/// Resolve the links around `path` and read it. Shared by `tde config init` and
/// `tde configure`, so both say the same thing about stow links.
pub(crate) fn locate(path: &Path) -> Result<Located> {
    let mut through: Option<Through> = None;
    let mut real = path.to_owned();
    if let Some((anc, resolved)) = folded_ancestor(path) {
        let resolved = match resolved {
            Ok(r) => r,
            Err(target) => {
                return Ok(Located::Dangling(format!(
                    "tde: {} is a symlink to {}, which does not exist (a stow package not \
                     installed?), so {} cannot be written. Fix or remove the link, then run \
                     again, or print the YAML with `tde config example`.",
                    shown(&anc),
                    shown(&target),
                    shown(path)
                )));
            }
        };
        real = resolved.join(path.strip_prefix(&anc).unwrap_or(path));
        through = Some(Through {
            note: format!(
                "{} is a symlink to {}: {} is written at {}",
                shown(&anc),
                shown(&resolved),
                shown(path),
                shown(&real)
            ),
            write_to: real.clone(),
            folded: true,
        });
    }
    let is_link = fs::symlink_metadata(&real).is_ok_and(|m| m.file_type().is_symlink());
    if is_link {
        let t = link_target(&real).with_context(|| format!("reading the link {}", shown(path)))?;
        through = Some(Through {
            note: format!("{} is a symlink to {}", shown(path), shown(&t)),
            write_to: t,
            folded: through.is_some_and(|t| t.folded),
        });
    }

    let old = match fs::read_to_string(path) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == io::ErrorKind::NotFound && !is_link => None,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let t = through.as_ref().map_or(path, |t| t.write_to.as_path());
            return Ok(Located::Dangling(format!(
                "tde: {} is a symlink to {}, which does not exist (a stow package not \
                 installed?). Fix or remove the link, then run again, or print the YAML \
                 with `tde config example`.",
                shown(path),
                shown(t)
            )));
        }
        Err(e) => return Err(e).with_context(|| format!("reading {}", shown(path))),
    };
    Ok(Located::Found { through, old })
}

/// Write `new` to the config at `path`, through `through` when a link is in the way.
/// `old` is the file as it was read (`None`: there was none). If the file on disk is
/// no longer that, someone edited it meanwhile: nothing is written, and the error says
/// to run again. Otherwise the file as it is now is first saved as
/// `config.yaml.bak-<time>` (beside the link, or in the state directory when a
/// symlinked folder holds the file); with no file, the folder is created. The write
/// goes through a temp file and a rename.
pub(crate) fn save(
    path: &Path,
    through: Option<&Through>,
    old: Option<&str>,
    new: &str,
) -> Result<()> {
    let write_to = through.map_or(path, |t| t.write_to.as_path());
    let ctx = || format!("writing {}", shown(write_to));
    let now = match fs::read_to_string(path) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).with_context(|| format!("reading {}", shown(path))),
    };
    if now.as_deref() != old {
        bail!(
            "{} changed on disk since tde read it, so it was not written (your edits are \
             kept). Run the command again to start from the file as it is now.",
            shown(path)
        );
    }
    let Some(old) = now.as_deref() else {
        if let Some(dir) = write_to.parent() {
            fs::create_dir_all(dir).with_context(ctx)?;
        }
        replace(write_to, new, None).with_context(ctx)?;
        println!("wrote {}", shown(write_to));
        return Ok(());
    };
    let perms = fs::metadata(write_to).ok().map(|m| m.permissions());
    let backup = if through.is_some_and(|t| t.folded) {
        // Beside the file would be inside the linked tree (a dotfiles repo).
        let dir = tde_store::state_dir()?.join("config-backups");
        fs::create_dir_all(&dir).with_context(ctx)?;
        backup_path(&dir.join("config.yaml"))
    } else {
        backup_path(path)
    };
    write_new(&backup, old, perms.as_ref()).with_context(ctx)?;
    println!("saved the previous file as {}", shown(&backup));
    replace(write_to, new, perms.as_ref()).with_context(ctx)?;
    println!("wrote {}", shown(write_to));
    Ok(())
}

fn init(path: &Path, existing: Existing, yes: bool, dry_run: bool) -> Result<ExitCode> {
    let lenient = existing == Existing::Skip;
    let (through, old) = match locate(path)? {
        Located::Found { through, old } => (through, old),
        Located::Dangling(message) => {
            eprintln!("{message}");
            // The first-install step must not abort `mise run install`.
            return Ok(if lenient {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            });
        }
    };

    let Some(old) = old else {
        let example = Config::example();
        let Some(through) = &through else {
            return write_fresh(path, &example, dry_run);
        };
        println!("{}", through.note);
        if dry_run {
            return write_fresh(&through.write_to, &example, true);
        }
        if let Some(stop) = ask(yes, lenient, "Create it there?") {
            return Ok(stop);
        }
        return write_fresh(&through.write_to, &example, false);
    };

    match existing {
        Existing::Skip => {
            println!("{} exists: left alone", shown(path));
            return Ok(ExitCode::SUCCESS);
        }
        Existing::Refuse => {
            eprintln!(
                "tde: {} already exists, so init will not overwrite it.\n\
                 \x20 --preserve  keep what you set, add new settings at their defaults\n\
                 \x20 --force     replace it with the documented defaults\n\
                 Add --dry-run to see the diff first, and --yes to skip the question.",
                shown(path)
            );
            return Ok(ExitCode::FAILURE);
        }
        Existing::Preserve | Existing::Force => {}
    }

    let new = if existing == Existing::Preserve {
        match Config::example_preserving(&old, path) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("tde: not changing the file: {e}");
                return Ok(ExitCode::FAILURE);
            }
        }
    } else {
        Config::example()
    };

    if new == old {
        println!("{}: already up to date", shown(path));
        return Ok(ExitCode::SUCCESS);
    }

    if let Some(t) = &through {
        println!("{}", t.note);
    }
    print!("{}", unified_diff(&old, &new, &shown(path)));
    if dry_run {
        println!("dry run: nothing written");
        return Ok(ExitCode::SUCCESS);
    }
    match &through {
        Some(t) => {
            if let Some(stop) = ask(yes, lenient, &format!("Write {}?", shown(&t.write_to))) {
                return Ok(stop);
            }
        }
        None if !yes => match confirm(&format!("Overwrite {}?", shown(path))) {
            Answer::Yes => {}
            Answer::No => {
                println!("not written");
                return Ok(ExitCode::FAILURE);
            }
            Answer::NoTerminal => {
                eprintln!(
                    "tde: not a terminal, so there is nobody to ask. Pass --yes to write, or \
                     --dry-run to only see the diff."
                );
                return Ok(ExitCode::FAILURE);
            }
        },
        None => {}
    }

    save(path, through.as_ref(), Some(&old), &new)?;
    Ok(ExitCode::SUCCESS)
}

/// Ask before writing through a link. `Some` is an early exit.
fn ask(yes: bool, lenient: bool, question: &str) -> Option<ExitCode> {
    if yes {
        return None;
    }
    match confirm(question) {
        Answer::Yes => None,
        Answer::No => {
            println!(
                "not written. To keep the link as it is, print the YAML with `tde config example`."
            );
            Some(if lenient {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        Answer::NoTerminal => {
            eprintln!(
                "tde: not a terminal, so there is nobody to ask: nothing written. Pass \
                 --yes to write through the link, or print the YAML with \
                 `tde config example` and put it there yourself."
            );
            Some(if lenient {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
    }
}

/// No file yet: create the folder and the file. Nothing is overwritten, so nothing is
/// asked and nothing backed up.
fn write_fresh(path: &Path, text: &str, dry_run: bool) -> Result<ExitCode> {
    if dry_run {
        print!("{}", unified_diff("", text, &shown(path)));
        println!("dry run: nothing written");
        return Ok(ExitCode::SUCCESS);
    }
    let ctx = || format!("writing {}", shown(path));
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(ctx)?;
    }
    replace(path, text, None).with_context(ctx)?;
    println!("wrote {}", shown(path));
    Ok(ExitCode::SUCCESS)
}

/// Write `text` to a temp file beside `path`, then rename it over `path`, so an
/// interrupted write never leaves half a config. `perms` is the old file's mode.
pub(crate) fn replace(path: &Path, text: &str, perms: Option<&fs::Permissions>) -> io::Result<()> {
    // Unique per process and call, so two inits at once cannot trip over each other.
    static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = with_suffix(path, &format!(".tde-tmp-{}-{n}", std::process::id()));
    write_new(&tmp, text, perms)?;
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// `config.yaml.bak-YYYYMMDDTHHMMSSZ` (UTC, sorts by time), with `-<n>` added when that
/// name is taken, so two runs in one second never collide.
fn backup_path(path: &Path) -> PathBuf {
    backup_path_at(path, crate::unix_now())
}

fn backup_path_at(path: &Path, now: i64) -> PathBuf {
    let date = Date::from_days(now.div_euclid(86_400));
    let secs = now.rem_euclid(86_400);
    let base = with_suffix(
        path,
        &format!(
            ".bak-{:04}{:02}{:02}T{:02}{:02}{:02}Z",
            date.year(),
            date.month(),
            date.day(),
            secs / 3600,
            secs % 3600 / 60,
            secs % 60
        ),
    );
    if fs::symlink_metadata(&base).is_err() {
        return base;
    }
    (1..)
        .map(|n| with_suffix(&base, &format!("-{n}")))
        .find(|p| fs::symlink_metadata(p).is_err())
        .unwrap_or(base)
}

enum Answer {
    Yes,
    No,
    NoTerminal,
}

fn confirm(question: &str) -> Answer {
    if !io::stdin().is_terminal() {
        return Answer::NoTerminal;
    }
    print!("{question} [y/N] ");
    let _ = io::stdout().flush();
    let mut line = String::new();
    if io::stdin().lock().read_line(&mut line).is_err() {
        return Answer::No;
    }
    if matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        Answer::Yes
    } else {
        Answer::No
    }
}

/// A unified diff of `old` to `new` with three lines of context, or nothing when they
/// are equal. A plain longest-common-subsequence over lines: configs are small.
pub fn unified_diff(old: &str, new: &str, name: &str) -> String {
    #[derive(Clone, Copy, PartialEq)]
    enum Op {
        Keep,
        Del,
        Add,
    }
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    if a == b {
        return String::new();
    }
    let (n, m) = (a.len(), b.len());
    let mut lcs = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if a[i] == b[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let mut ops: Vec<(Op, &str)> = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if i < n && j < m && a[i] == b[j] {
            ops.push((Op::Keep, a[i]));
            i += 1;
            j += 1;
        } else if i < n && (j == m || lcs[i + 1][j] >= lcs[i][j + 1]) {
            ops.push((Op::Del, a[i]));
            i += 1;
        } else {
            ops.push((Op::Add, b[j]));
            j += 1;
        }
    }

    const CONTEXT: usize = 3;
    let mut out = format!("--- {name}\n+++ {name} (new)\n");
    let changed: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter(|(_, (op, _))| *op != Op::Keep)
        .map(|(k, _)| k)
        .collect();
    let mut idx = 0;
    while idx < changed.len() {
        let start = changed[idx].saturating_sub(CONTEXT);
        let mut end = changed[idx];
        while idx + 1 < changed.len() && changed[idx + 1] <= end + 2 * CONTEXT + 1 {
            idx += 1;
            end = changed[idx];
        }
        idx += 1;
        let end = (end + CONTEXT + 1).min(ops.len());
        let before = ops[..start].iter().filter(|(o, _)| *o != Op::Add).count();
        let after = ops[..start].iter().filter(|(o, _)| *o != Op::Del).count();
        let old_len = ops[start..end]
            .iter()
            .filter(|(o, _)| *o != Op::Add)
            .count();
        let new_len = ops[start..end]
            .iter()
            .filter(|(o, _)| *o != Op::Del)
            .count();
        out.push_str(&format!(
            "@@ -{},{old_len} +{},{new_len} @@\n",
            if old_len == 0 { before } else { before + 1 },
            if new_len == 0 { after } else { after + 1 },
        ));
        for (op, line) in &ops[start..end] {
            let sign = match op {
                Op::Keep => ' ',
                Op::Del => '-',
                Op::Add => '+',
            };
            out.push(sign);
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_of_equal_texts_is_empty() {
        assert_eq!(unified_diff("a\nb\n", "a\nb\n", "f"), "");
    }

    #[test]
    fn diff_shows_changes_with_context() {
        let old = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";
        let new = "1\n2\n3\n4\nfive\n6\n7\n8\n9\n";
        let d = unified_diff(old, new, "f");
        assert!(d.contains("@@ -2,7 +2,7 @@\n"), "{d}");
        assert!(d.contains("-5\n+five\n"), "{d}");
        assert!(!d.contains(" 1\n"), "context is three lines: {d}");
    }

    #[test]
    fn diff_of_a_new_file_is_all_additions() {
        let d = unified_diff("", "a\nb\n", "f");
        assert!(d.contains("@@ -0,0 +1,2 @@\n+a\n+b\n"), "{d}");
    }

    #[test]
    fn backups_sort_by_time_and_never_collide() {
        let dir = std::env::temp_dir().join(format!("tde-init-backup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("config.yaml");
        let a = backup_path_at(&path, 1_700_000_000);
        assert!(
            a.to_string_lossy()
                .ends_with("config.yaml.bak-20231114T221320Z"),
            "{a:?}"
        );
        fs::write(&a, "x").expect("write");
        let b = backup_path_at(&path, 1_700_000_000);
        assert_ne!(a, b);
        assert!(b.to_string_lossy().ends_with("Z-1"), "{b:?}");
        let later = backup_path_at(&path, 1_700_000_001);
        assert!(later > a, "later backups sort after");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_refuses_a_file_that_changed_since_it_was_read() {
        let dir = std::env::temp_dir().join(format!("tde-init-stale-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("config.yaml");
        fs::write(&path, "mouse: true\n").expect("write");
        // Read as `mouse: false`, then edited on disk: nothing written, no backup.
        let e = save(&path, None, Some("mouse: false\n"), "icons: ascii\n").expect_err("stale");
        assert!(e.to_string().contains("changed on disk"), "{e}");
        assert_eq!(fs::read_to_string(&path).expect("read"), "mouse: true\n");
        // Created since it was found missing: the same.
        assert!(save(&path, None, None, "icons: ascii\n").is_err());
        assert_eq!(fs::read_dir(&dir).expect("dir").count(), 1);
        // Unchanged: written, the backup holding the file as it was.
        save(&path, None, Some("mouse: true\n"), "icons: ascii\n").expect("save");
        assert_eq!(fs::read_to_string(&path).expect("read"), "icons: ascii\n");
        let backups: Vec<String> = fs::read_dir(&dir)
            .expect("dir")
            .map(|e| e.expect("entry").path())
            .filter(|p| p != &path)
            .map(|p| fs::read_to_string(p).expect("backup"))
            .collect();
        assert_eq!(backups, ["mouse: true\n"]);
        let _ = fs::remove_dir_all(&dir);
    }
}
