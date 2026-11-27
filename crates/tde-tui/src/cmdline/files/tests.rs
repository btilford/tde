use std::fs;
use std::path::{Path, PathBuf};

use super::*;

/// A fresh, invented tree for one test under the workspace's `target/`, never this
/// machine's files. It is its own git repository (an empty `.git`), so its
/// `.gitignore` applies and the workspace's own does not.
fn tree(test: &str, files: &[&str]) -> PathBuf {
    let root = PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../target/test-trees"
    ))
    .join(format!("{test}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join(".git")).expect("the tree");
    for f in files {
        let p = root.join(f);
        if f.ends_with('/') {
            fs::create_dir_all(&p).expect("a directory");
        } else {
            fs::create_dir_all(p.parent().expect("a parent")).expect("its directory");
            fs::write(&p, "").expect("a file");
        }
    }
    root
}

fn texts(l: &Listing) -> Vec<&str> {
    l.entries.iter().map(|e| e.text.as_str()).collect()
}

#[test]
fn a_path_resolves_against_the_rows_directory_home_or_root() {
    let dir = Path::new("/path/to/project");
    let home = Path::new("/path/to/home");
    let r = |t: &str| resolve(t, dir, Some(home)).expect("resolves");
    assert_eq!(r("Cargo.toml"), dir.join("Cargo.toml"));
    assert_eq!(r("src/main.rs"), dir.join("src/main.rs"));
    assert_eq!(
        r("%/Cargo.toml"),
        r("Cargo.toml"),
        "% is the row's directory"
    );
    assert_eq!(r("%"), dir);
    assert_eq!(r("~/notes.md"), home.join("notes.md"));
    assert_eq!(r("~"), home);
    assert_eq!(
        r("/path/to/elsewhere/x.md"),
        Path::new("/path/to/elsewhere/x.md")
    );
    // `%` and `~` are only special as the whole first part.
    assert_eq!(r("%x"), dir.join("%x"));
    assert_eq!(r("~x"), dir.join("~x"));
    assert!(resolve("~/x", dir, None).is_err(), "~ with no $HOME");
    assert_eq!(resolve("x", dir, None).expect("no ~ needed"), dir.join("x"));
}

#[test]
fn completion_is_fuzzy_with_directories_first_ending_in_a_slash() {
    let root = tree(
        "fuzzy",
        &[
            "src/main.rs",
            "src/model.rs",
            "docs/",
            "Makefile",
            "README.md",
            "mod.rs",
        ],
    );
    let l = complete("", &root, None, Files::Disk);
    assert_eq!(
        texts(&l),
        ["docs/", "src/", "Makefile", "README.md", "mod.rs"]
    );
    let l = complete("src/mn", &root, None, Files::Disk);
    assert_eq!(texts(&l), ["src/main.rs"], "fuzzy: m…n");
    let l = complete("%/src/m", &root, None, Files::Disk);
    assert_eq!(texts(&l), ["%/src/main.rs", "%/src/model.rs"]);
    // A bare `%` lists the row's directory, as `%/`.
    let l = complete("%", &root, None, Files::Disk);
    assert_eq!(texts(&l)[0], "%/docs/");
    // A directory that does not exist yet has nothing to offer, and nothing wrong.
    let l = complete("new/", &root, None, Files::Disk);
    assert!(l.entries.is_empty() && l.problem.is_none());
}

#[test]
fn completion_lists_home_and_absolute_paths() {
    let root = tree("anchors", &["home/notes.md", "home/.profile", "row/"]);
    let home = root.join("home");
    let l = complete("~/", &root.join("row"), Some(&home), Files::Disk);
    assert_eq!(texts(&l), ["~/notes.md"]);
    let abs = format!("{}/", home.display());
    let l = complete(&abs, &root.join("row"), None, Files::Disk);
    assert_eq!(texts(&l), [format!("{abs}notes.md")]);
    let l = complete("~/", &root, None, Files::Disk);
    assert!(l.problem.is_some(), "~ with no $HOME says so");
}

#[test]
fn completion_hides_gitignored_entries() {
    let root = tree(
        "ignored",
        &[
            "target/debug/",
            "src/lib.rs",
            "notes.log",
            "keep.md",
            "sub/x.log",
            "sub/y.md",
        ],
    );
    fs::write(root.join(".gitignore"), "target/\n*.log\n").expect("gitignore");
    let l = complete("", &root, None, Files::Disk);
    assert_eq!(texts(&l), ["src/", "sub/", "keep.md"]);
    // A parent's .gitignore applies below it.
    let l = complete("sub/", &root, None, Files::Disk);
    assert_eq!(texts(&l), ["sub/y.md"]);
}

#[test]
fn dotfiles_are_hidden_until_a_dot_is_typed() {
    let root = tree("dots", &[".env.example", ".config/", "app.rs"]);
    let l = complete("", &root, None, Files::Disk);
    assert_eq!(texts(&l), ["app.rs"]);
    let l = complete(".", &root, None, Files::Disk);
    let got = texts(&l);
    assert!(
        got.contains(&".config/") && got.contains(&".env.example"),
        "{got:?}"
    );
    assert!(!got.contains(&"app.rs"));
    assert_eq!(got[0..2], [".config/", ".git/"], "directories first");
}

#[cfg(unix)]
#[test]
fn a_symlink_out_of_the_tree_is_not_listed_into() {
    let outside = tree("outside", &["secret.txt", "deep/"]);
    let root = tree("links", &["src/a.rs", "docs/"]);
    std::os::unix::fs::symlink(&outside, root.join("out")).expect("a link out");
    std::os::unix::fs::symlink(root.join("docs"), root.join("in")).expect("a link in");
    // Offered by its name, as a directory.
    let l = complete("", &root, None, Files::Disk);
    assert!(texts(&l).contains(&"out/"), "{:?}", texts(&l));
    // Never listed through.
    let l = complete("out/", &root, None, Files::Disk);
    assert!(l.entries.is_empty());
    assert_eq!(
        l.problem.as_deref(),
        Some("out/ is a link out of this tree: not listed")
    );
    let l = complete("%/out/deep/", &root, None, Files::Disk);
    assert!(l.entries.is_empty() && l.problem.is_some());
    // A link that stays in the tree lists.
    fs::write(root.join("docs/guide.md"), "").expect("a doc");
    let l = complete("in/", &root, None, Files::Disk);
    assert_eq!(texts(&l), ["in/guide.md"]);
}

#[test]
fn a_huge_directory_is_read_only_up_to_the_cap() {
    let root = tree("huge", &[]);
    for i in 0..READ_CAP + 5 {
        fs::write(root.join(format!("f{i:05}")), "").expect("a file");
    }
    let l = complete("", &root, None, Files::Disk);
    assert!(l.capped);
    // The cap counts what was read: `.git` among them, then hidden.
    assert!(l.entries.len() <= READ_CAP && l.entries.len() >= READ_CAP - 1);
}

#[test]
fn multibyte_names_split_on_char_boundaries() {
    let root = tree("utf8", &["données/été.md", "naïve.rs"]);
    let l = complete("donn\u{e9}es/\u{e9}", &root, None, Files::Disk);
    assert_eq!(texts(&l), ["données/été.md"]);
    let l = complete("na\u{ef}", &root, None, Files::Disk);
    assert_eq!(texts(&l), ["naïve.rs"]);
}

#[test]
fn the_sample_tree_is_invented_and_reads_nothing_of_this_machine() {
    let dir = Path::new("/path/to/does-not-exist");
    let l = complete("", dir, None, Files::Sample);
    assert_eq!(
        texts(&l)[0..6],
        [
            "benches/",
            "docs/",
            "examples/",
            "src/",
            "tests/",
            "CHANGELOG.md"
        ]
    );
    let l = complete("src/", dir, None, Files::Sample);
    assert_eq!(
        texts(&l),
        ["src/parse/", "src/config.rs", "src/lib.rs", "src/main.rs"]
    );
    let l = complete(".", dir, None, Files::Sample);
    assert_eq!(texts(&l), [".editorconfig", ".gitignore"]);
    assert!(
        complete("~/", dir, Some(dir), Files::Sample)
            .entries
            .is_empty()
    );
    assert!(complete("/", dir, None, Files::Sample).entries.is_empty());
}
