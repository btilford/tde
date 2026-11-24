//! Where a path really lands: for checks that must not be fooled by `..` or a
//! symlink (History's export refuses targets inside an agent's own files).

use std::path::{Component, Path, PathBuf};

/// How many symlinks [`resolve`] follows before it gives up (as the kernel does).
const MAX_LINKS: usize = 40;

/// `path` as the file system would reach it: made absolute against the current
/// directory, every symlink followed (a dangling one too, to where it points), and
/// `.` and `..` applied after the links before them, as the kernel applies them.
/// Parts that do not exist yet are kept as written. `None` after too many links.
pub fn resolve(path: &Path) -> Option<PathBuf> {
    let start = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(path)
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
                    return None;
                }
                let target = std::fs::read_link(&next).ok()?;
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
    Some(cur)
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
        assert_eq!(resolve(&d.join("loop")), None);
        let _ = std::fs::remove_dir_all(&d);
    }
}
