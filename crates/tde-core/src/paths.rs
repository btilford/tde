//! Where a path really lands: for checks that must not be fooled by `..` or a
//! symlink (History's export refuses targets inside an agent's own files).

use std::path::{Component, Path, PathBuf};

/// How many symlinks [`resolve`] follows before it gives up (as the kernel does).
const MAX_LINKS: usize = 40;

/// `path` as the file system would reach it: made absolute against the current
/// directory, every symlink followed (a dangling one too, to where it points), and
/// `.` and `..` applied after the links before them, as the kernel applies them.
/// Parts that do not exist yet are kept as written.
///
/// # Errors
/// What failed, said plainly: too many links (a loop), a link that cannot be read,
/// or no current directory to make a relative path absolute against.
pub fn resolve(path: &Path) -> Result<PathBuf, String> {
    let start = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| format!("no current directory: {e}"))?
            .join(path)
    };
    // Components are owned as we go, since a link's target replaces the rest.
    let mut pending: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = PathBuf::new();
    for c in start.components() {
        match c {
            Component::Prefix(_) | Component::RootDir => cur.push(c.as_os_str()),
            other => pending.push(other.as_os_str().to_owned()),
        }
    }
    pending.reverse();
    let mut links = 0;
    while let Some(part) = pending.pop() {
        if part == "." {
            continue;
        }
        if part == ".." {
            cur.pop();
            continue;
        }
        let next = cur.join(&part);
        match std::fs::symlink_metadata(&next) {
            Ok(meta) if meta.file_type().is_symlink() => {
                links += 1;
                if links > MAX_LINKS {
                    return Err(format!("too many symlinks (a loop?) at {}", next.display()));
                }
                let target = std::fs::read_link(&next)
                    .map_err(|e| format!("cannot read the link {}: {e}", next.display()))?;
                let mut parts: Vec<std::ffi::OsString> = Vec::new();
                for c in target.components() {
                    match c {
                        Component::Prefix(_) | Component::RootDir => {
                            cur = PathBuf::new();
                            cur.push(c.as_os_str());
                        }
                        other => parts.push(other.as_os_str().to_owned()),
                    }
                }
                pending.extend(parts.into_iter().rev());
            }
            _ => cur = next,
        }
    }
    Ok(cur)
}

/// `path` with `.` dropped and each `..` taking off the part before it, as written,
/// with no look at the file system (what the user typed means).
pub fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                // Above the root is the root; a relative path keeps its `..`.
                if !out.pop() && !out.has_root() {
                    out.push(c.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// tde's cache directory: `$XDG_CACHE_HOME/tde`, else the platform's cache
/// directory's `tde` (`~/.cache` on Linux, `~/Library/Caches` on macOS). What is
/// in it can be rebuilt; nothing there is the user's.
pub fn cache_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CACHE_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(dirs::cache_dir)
        .map(|d| d.join("tde"))
}

/// FNV-1a, 64-bit, of `bytes`: stable across runs and builds, unlike the standard
/// library's hasher, for names and keys kept on disk.
pub fn fnv1a(bytes: &[u8]) -> u64 {
    Fnv::default().write(bytes).finish()
}

/// FNV-1a, 64-bit, fed in parts ([`fnv1a`] for one).
#[derive(Debug, Clone, Copy)]
pub struct Fnv(u64);

impl Default for Fnv {
    fn default() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv {
    /// Feed `bytes`.
    #[must_use]
    pub fn write(self, bytes: &[u8]) -> Self {
        Self(bytes.iter().fold(self.0, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
        }))
    }

    /// The hash of what was fed.
    pub const fn finish(self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tde-paths-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).expect("dir");
        d.canonicalize().expect("real")
    }

    #[test]
    fn lexical_applies_dots_as_written() {
        let p = |s: &str| PathBuf::from(s);
        assert_eq!(lexical(&p("/a/.claude/../notes.md")), p("/a/notes.md"));
        assert_eq!(lexical(&p("/a/./b/nope/../c")), p("/a/b/c"));
        assert_eq!(lexical(&p("/..")), p("/"));
    }

    #[test]
    fn dot_dot_after_a_missing_part_is_applied() {
        let d = scratch("dots");
        std::fs::create_dir_all(d.join("store")).expect("dir");
        let got = resolve(&d.join("nope").join("..").join("store").join("new.md")).expect("ok");
        assert_eq!(got, d.join("store").join("new.md"));
        let got = resolve(&d.join("a").join("b").join("..").join("..").join("x")).expect("ok");
        assert_eq!(got, d.join("x"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn links_are_followed_even_dangling_and_in_parents() {
        let d = scratch("links");
        std::fs::create_dir_all(d.join("store")).expect("dir");
        std::os::unix::fs::symlink(d.join("store").join("planted.md"), d.join("dangle.md"))
            .expect("link");
        assert_eq!(
            resolve(&d.join("dangle.md")).expect("ok"),
            d.join("store").join("planted.md")
        );
        std::os::unix::fs::symlink("store", d.join("via")).expect("link");
        assert_eq!(
            resolve(&d.join("via").join("deep").join("x.md")).expect("ok"),
            d.join("store").join("deep").join("x.md")
        );
        // `..` after a link applies to where the link went, as the kernel does.
        std::fs::create_dir_all(d.join("store").join("inner")).expect("dir");
        std::os::unix::fs::symlink(d.join("store").join("inner"), d.join("in")).expect("link");
        assert_eq!(
            resolve(&d.join("in").join("..").join("y.md")).expect("ok"),
            d.join("store").join("y.md")
        );
        // A loop gives up.
        std::os::unix::fs::symlink(d.join("loop"), d.join("loop")).expect("link");
        let err = resolve(&d.join("loop")).expect_err("a loop");
        assert!(err.starts_with("too many symlinks"), "{err}");
        let _ = std::fs::remove_dir_all(&d);
    }
}
