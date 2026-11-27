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
//! [`READ_CAP`] entries of one directory; it honours `.gitignore` (and the rest of
//! git's excludes), hides dotfiles until the part typed starts with `.`, and never
//! goes through a symlink that leads out of the tree the path started in to list
//! what is behind it.

use std::path::{Component, Path, PathBuf};

use crate::rank::Search;

/// The most entries completion reads from one directory: a huge one cannot stall
/// the line.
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
    if let Some(rest) = typed.strip_prefix("%/") {
        return (Anchor::Row, rest);
    }
    if let Some(rest) = typed.strip_prefix("~/") {
        return (Anchor::Home, rest);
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
pub fn complete(word: &str, dir: &Path, home: Option<&Path>, files: Files) -> Listing {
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
            match inside(&top, rest) {
                Ok(at) => {
                    let (entries, capped) = read(&at);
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

/// The entries of `dir`, by name with whether each is a directory, at most
/// [`READ_CAP`] of them, without the ones git ignores, and whether the cap was
/// hit. A directory that does not exist (a new file's, or one still being typed)
/// or does not read has nothing to offer.
fn read(dir: &Path) -> (Vec<(String, bool)>, bool) {
    if !dir.is_dir() {
        return (Vec::new(), false);
    }
    let walk = ignore::WalkBuilder::new(dir)
        .max_depth(Some(1))
        // Dotfiles are hidden by the line, until a `.` is typed.
        .hidden(false)
        .follow_links(false)
        .build();
    let mut out = Vec::new();
    let mut capped = false;
    for e in walk {
        let Ok(e) = e else { continue };
        if e.depth() == 0 {
            continue;
        }
        if out.len() == READ_CAP {
            capped = true;
            break;
        }
        let Some(name) = e.file_name().to_str() else {
            continue;
        };
        // A symlink is offered by its name; whether it is a directory is its
        // target's, read without listing it.
        let is_dir = match e.file_type() {
            Some(t) if t.is_symlink() => e.path().is_dir(),
            Some(t) => t.is_dir(),
            None => false,
        };
        out.push((name.to_owned(), is_dir));
    }
    (out, capped)
}

#[cfg(test)]
mod tests;
