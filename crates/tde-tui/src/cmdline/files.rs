//! `:e [path]`: where a path typed after `:e` points, and the entries `Tab` offers
//! for it.
//!
//! A path is relative to the row's directory; `%` names that directory, so
//! `:e %/Cargo.toml` and `:e Cargo.toml` are the same. `~/…` is under `$HOME` and
//! `/…` is absolute. [`resolve`] only joins: a path that does not exist is passed
//! to the editor as is, which opens it as a new file.
//!
//! Completion lists one directory, the one the path typed so far names, and matches
//! its last part fuzzily against the entries there. It only reads, at most
//! [`READ_CAP`] entries of one directory, once: [`Listings`] keeps the last
//! directory read, so the line is drawn from memory until the directory part of the
//! path changes. It honours `.gitignore` (and git's `info/exclude`, a linked
//! worktree's or submodule's too, and global excludes), hides dotfiles until the
//! part typed starts with `.`, and never goes through a symlink that leads out of
//! the tree the path started in to list what is behind it.

use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use ignore::Match;
use ignore::gitignore::{Gitignore, GitignoreBuilder};

use crate::rank::Search;

/// The most entries completion reads from one directory: a huge one cannot stall
/// the line. Every entry read counts, whether it is then shown, ignored, unreadable
/// or not UTF-8.
pub const READ_CAP: usize = 2000;

/// Where completion reads directories from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Files {
    /// The disk.
    #[default]
    Disk,
    /// The invented tree of [`SAMPLE`], under every row's directory (`--fake`):
    /// nothing on this machine is read.
    Sample,
}

/// The tree under each row's directory under `--fake`, directories ending in `/`.
/// Invented, like the rest of the sample.
pub const SAMPLE: &[&str] = &[
    ".editorconfig",
    ".gitignore",
    "CHANGELOG.md",
    "Cargo.lock",
    "Cargo.toml",
    "LICENSE",
    "README.md",
    "benches/",
    "benches/parse.rs",
    "docs/",
    "docs/guide.md",
    "docs/config.md",
    "examples/",
    "examples/hello.rs",
    "src/",
    "src/config.rs",
    "src/lib.rs",
    "src/main.rs",
    "src/parse/",
    "src/parse/mod.rs",
    "tests/",
    "tests/smoke.rs",
];

/// `$HOME`, what `~` stands for.
pub fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

/// Where a typed path starts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Anchor {
    /// The row's directory: a relative path, or one that starts `%`.
    Row,
    /// `~`.
    Home,
    /// `/`.
    Root,
}

/// The anchor of `typed`, and the rest of it after the anchor (`%/src` → `src`).
fn anchor(typed: &str) -> (Anchor, &str) {
    if typed == "%" || typed == "~" {
        let a = if typed == "%" {
            Anchor::Row
        } else {
            Anchor::Home
        };
        return (a, "");
    }
    // Slashes after the anchor change nothing: `%//x` is `%/x`, not `/x` (a joined
    // absolute path would replace the row's directory), so opening and completing
    // name the same file.
    if let Some(rest) = typed.strip_prefix("%/") {
        return (Anchor::Row, rest.trim_start_matches('/'));
    }
    if let Some(rest) = typed.strip_prefix("~/") {
        return (Anchor::Home, rest.trim_start_matches('/'));
    }
    if typed.starts_with('/') || Path::new(typed).is_absolute() {
        return (Anchor::Root, typed);
    }
    (Anchor::Row, typed)
}

/// The directory an anchor stands for.
fn base(a: Anchor, dir: &Path, home: Option<&Path>) -> Result<PathBuf, String> {
    match a {
        Anchor::Row => Ok(dir.to_owned()),
        Anchor::Home => home
            .map(Path::to_owned)
            .ok_or_else(|| "~ needs $HOME, which is not set".to_owned()),
        Anchor::Root => Ok(PathBuf::new()),
    }
}

/// The file `typed` names, for the row whose directory is `dir`: relative to `dir`,
/// `%` for `dir` itself, `~/…` under `home`, `/…` as is. Nothing is checked on
/// disk: a path that does not exist is a new file.
///
/// # Errors
/// `~` with no `$HOME`.
pub fn resolve(typed: &str, dir: &Path, home: Option<&Path>) -> Result<PathBuf, String> {
    let (a, rest) = anchor(typed);
    let b = base(a, dir, home)?;
    Ok(if rest.is_empty() { b } else { b.join(rest) })
}

/// One entry completion offers: what `Tab` puts in the line, and whether it is a
/// directory (it then ends in `/`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The path as it goes in the line: what was typed up to its last `/`, then the
    /// entry's name, then `/` for a directory.
    pub text: String,
    /// Whether it is a directory.
    pub dir: bool,
}

/// What completion found for a path being typed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    /// The entries that match, directories first, then the best matches.
    pub entries: Vec<Entry>,
    /// The directory held more entries than [`READ_CAP`]; only that many were read.
    pub capped: bool,
    /// Why nothing could be listed: a symlink that leads out of the tree, `~` with
    /// no `$HOME`.
    pub problem: Option<String>,
}

/// The entries for `word`, the path typed so far after `:e`, in the row whose
/// directory is `dir`.
pub fn complete(
    word: &str,
    dir: &Path,
    home: Option<&Path>,
    files: Files,
    cache: &Listings,
) -> Listing {
    // What is typed up to and including its last `/` names the directory; the rest
    // is matched against the entries in it. `/` is one byte: the split is on a char
    // boundary whatever comes before it.
    let (head, name) = match word.rfind('/') {
        Some(i) => word.split_at(i + 1),
        None if word == "%" || word == "~" => (word, ""),
        None => ("", word),
    };
    let head_for = if head == "%" || head == "~" {
        format!("{head}/")
    } else {
        head.to_owned()
    };
    let (a, rest) = anchor(&head_for);
    let mut out = Listing::default();
    let raw = match files {
        Files::Sample => sample(a, rest),
        Files::Disk => {
            let top = match base(a, dir, home) {
                // The root the path starts at: `/`, or a drive's on Windows.
                Ok(_) if a == Anchor::Root => Path::new(rest)
                    .ancestors()
                    .last()
                    .map_or_else(|| PathBuf::from("/"), Path::to_owned),
                Ok(b) => b,
                Err(e) => {
                    out.problem = Some(e);
                    return out;
                }
            };
            match cache.get(&top, rest) {
                Ok((entries, capped)) => {
                    out.capped = capped;
                    entries
                }
                Err(e) => {
                    out.problem = Some(e);
                    return out;
                }
            }
        }
    };
    let dots = name.starts_with('.');
    let mut search = Search::new();
    let mut scored: Vec<(bool, u32, String)> = raw
        .into_iter()
        // A `.` typed first asks for dotfiles: only they match it, and only then
        // are they shown.
        .filter(|(n, _)| dots == n.starts_with('.'))
        .filter_map(|(n, is_dir)| {
            let score = if name.is_empty() {
                0
            } else {
                search.score(name, &n)?
            };
            Some((is_dir, score, n))
        })
        .collect();
    scored.sort_by(|x, y| y.0.cmp(&x.0).then(y.1.cmp(&x.1)).then(x.2.cmp(&y.2)));
    out.entries = scored
        .into_iter()
        .map(|(is_dir, _, n)| Entry {
            text: format!("{head}{}{n}{}", sep(head), if is_dir { "/" } else { "" }),
            dir: is_dir,
        })
        .collect();
    out
}

/// The `/` that goes between a bare `%` or `~` and the entry's name.
fn sep(head: &str) -> &'static str {
    if head == "%" || head == "~" { "/" } else { "" }
}

/// The sample's entries in the directory `rest` (`src/`) of a row's tree. `~/` and
/// `/` list nothing: the sample reads nothing of this machine.
fn sample(a: Anchor, rest: &str) -> Vec<(String, bool)> {
    if a != Anchor::Row {
        return Vec::new();
    }
    SAMPLE
        .iter()
        .filter_map(|p| p.strip_prefix(rest))
        .filter_map(|p| {
            let (n, more) = p.split_once('/').unwrap_or((p, ""));
            match (n.is_empty(), more.is_empty(), p.ends_with('/')) {
                (true, _, _) => None,
                (false, true, is_dir) => Some((n.to_owned(), is_dir)),
                _ => None,
            }
        })
        .collect()
}

/// `top` joined with `rest`, the directory to list, going through each part in
/// turn: a part that is a symlink must lead to somewhere inside `top`, or nothing
/// behind it is listed.
///
/// # Errors
/// A symlink that leads out of `top`, said as the line shows it.
fn inside(top: &Path, rest: &str) -> Result<PathBuf, String> {
    let root = std::fs::canonicalize(top).unwrap_or_else(|_| top.to_owned());
    let mut at = top.to_owned();
    let mut walked = String::new();
    for part in Path::new(rest).components() {
        match part {
            Component::Normal(p) => {
                at.push(p);
                walked.push_str(&p.to_string_lossy());
                walked.push('/');
            }
            Component::ParentDir => {
                at.push("..");
                walked.push_str("../");
                continue;
            }
            _ => continue,
        }
        let link = std::fs::symlink_metadata(&at).is_ok_and(|m| m.file_type().is_symlink());
        if link {
            let to = std::fs::canonicalize(&at).ok();
            if !to.is_some_and(|t| t.starts_with(&root)) {
                return Err(format!("{walked} is a link out of this tree: not listed"));
            }
        }
    }
    Ok(at)
}

/// A directory's entries, by name with whether each is a directory, and whether
/// [`READ_CAP`] was hit.
type Raw = (Vec<(String, bool)>, bool);

/// The last directory completion read, kept so the line is not read again on every
/// frame: only a change to the directory part of the path reads the disk. Clones
/// share it. A new `:` line starts with an empty one, so it never goes stale for
/// longer than one line.
#[derive(Clone, Default)]
pub struct Listings(Arc<Mutex<Cache>>);

/// A directory: the anchor's directory and the rest of the path as typed.
type Key = (PathBuf, String);

#[derive(Default)]
struct Cache {
    /// The last directory read, and its listing or why there is none.
    last: Option<(Key, Result<Raw, String>)>,
    /// How many times the disk was read, for tests.
    reads: usize,
}

impl std::fmt::Debug for Listings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Listings")
            .field("reads", &self.reads())
            .finish_non_exhaustive()
    }
}

impl Listings {
    /// How many directories this cache has read from disk.
    pub fn reads(&self) -> usize {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).reads
    }

    /// The entries of `top` joined with `rest`, from memory when that was the last
    /// directory asked for, else read now.
    fn get(&self, top: &Path, rest: &str) -> Result<Raw, String> {
        let mut c = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let key: Key = (top.to_owned(), rest.to_owned());
        if let Some((k, listing)) = &c.last
            && *k == key
        {
            return listing.clone();
        }
        let listing = inside(top, rest).map(|at| read(&at));
        c.last = Some((key, listing.clone()));
        c.reads += 1;
        listing
    }
}

/// The ignore files that apply in `dir`, the one that wins first: each
/// `.gitignore` from `dir` up to its repository's root, then the repository's
/// `info/exclude`, then git's global excludes. Outside a git repository, none, as
/// for git.
fn ignores(dir: &Path) -> Vec<Gitignore> {
    let Some(repo) = dir.ancestors().find(|a| a.join(".git").exists()) else {
        return Vec::new();
    };
    let one = |root: &Path, file: Option<PathBuf>| -> Option<Gitignore> {
        let mut b = GitignoreBuilder::new(root);
        // A file that does not exist, or a line that does not read, adds nothing.
        let _ = b.add(file?);
        b.build().ok().filter(|g| !g.is_empty())
    };
    let mut out: Vec<Gitignore> = Vec::new();
    for a in dir.ancestors() {
        out.extend(one(a, Some(a.join(".gitignore"))));
        if a == repo {
            break;
        }
    }
    out.extend(one(repo, git_dir(repo).map(|g| g.join("info/exclude"))));
    out.extend(one(repo, ignore::gitignore::gitconfig_excludes_path()));
    out
}

/// The directory that holds `repo`'s `info/exclude`. `.git` is that directory in a
/// plain clone. In a linked worktree or a submodule `.git` is a file,
/// `gitdir: <path>`, and the directory it names may hold a `commondir` file naming
/// the shared one (a worktree's): `info/exclude` lives there. Paths in both files
/// are relative to the file that names them. Read only; `None` when it does not
/// read.
fn git_dir(repo: &Path) -> Option<PathBuf> {
    let dot_git = repo.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let gitdir = repo.join(text.trim().strip_prefix("gitdir:")?.trim());
    match std::fs::read_to_string(gitdir.join("commondir")) {
        Ok(common) => Some(gitdir.join(common.trim())),
        Err(_) => Some(gitdir),
    }
}

/// Whether the ignore files `m` leave `path` out: the first that has a rule for it,
/// or for a directory above it, decides. A file whose root is not a prefix of
/// `path` has no say: `ignore` asserts that it is, and would panic.
fn ignored(m: &[Gitignore], path: &Path, is_dir: bool) -> bool {
    for g in m {
        if path.strip_prefix(g.path()).is_err() {
            continue;
        }
        match g.matched_path_or_any_parents(path, is_dir) {
            Match::Ignore(_) => return true,
            Match::Whitelist(_) => return false,
            Match::None => {}
        }
    }
    false
}

/// The entries of `dir`, by name with whether each is a directory, without the
/// ones git ignores, and whether [`READ_CAP`] was hit. At most [`READ_CAP`] raw
/// entries are read, whatever becomes of them, so the cap bounds the disk work. A
/// directory that does not exist (a new file's, or one still being typed) or does
/// not read has nothing to offer.
fn read(dir: &Path) -> Raw {
    // Rebuilt from its parts: a `//` or a `.` in a row's directory or `$HOME` is
    // gone, so the ignore files' roots (its ancestors) are byte prefixes of every
    // entry's path, as `ignore` requires. A relative directory is made absolute
    // first: a leading `./` survives `components`, but `ignore` drops it from a
    // root, which then is no prefix, and the directory's own `.gitignore` is lost.
    let dir = std::path::absolute(dir).unwrap_or_else(|_| dir.to_owned());
    let dir: PathBuf = dir.components().collect();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return (Vec::new(), false);
    };
    let rules = ignores(&dir);
    let mut out = Vec::new();
    let mut capped = false;
    for (n, e) in entries.enumerate() {
        if n == READ_CAP {
            capped = true;
            break;
        }
        let Ok(e) = e else { continue };
        let name = e.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        // A symlink is offered by its name; whether it is a directory is its
        // target's, read without listing it.
        let path = dir.join(name);
        let is_dir = match e.file_type() {
            Ok(t) if t.is_symlink() => path.is_dir(),
            Ok(t) => t.is_dir(),
            Err(_) => false,
        };
        if !ignored(&rules, &path, is_dir) {
            out.push((name.to_owned(), is_dir));
        }
    }
    (out, capped)
}

#[cfg(test)]
mod tests;
