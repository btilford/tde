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
    // Extra slashes after the anchor change nothing: they do not make the path
    // absolute (a joined `/x` would replace the row's directory).
    assert_eq!(r("%//x"), dir.join("x"));
    assert_eq!(r("%///a/b"), dir.join("a/b"));
    assert_eq!(r("~//x"), home.join("x"));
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
    let l = complete("", &root, None, Files::Disk, &Listings::default());
    assert_eq!(
        texts(&l),
        ["docs/", "src/", "Makefile", "README.md", "mod.rs"]
    );
    let l = complete("src/mn", &root, None, Files::Disk, &Listings::default());
    assert_eq!(texts(&l), ["src/main.rs"], "fuzzy: m…n");
    let l = complete("%/src/m", &root, None, Files::Disk, &Listings::default());
    assert_eq!(texts(&l), ["%/src/main.rs", "%/src/model.rs"]);
    // A bare `%` lists the row's directory, as `%/`.
    let l = complete("%", &root, None, Files::Disk, &Listings::default());
    assert_eq!(texts(&l)[0], "%/docs/");
    // A directory that does not exist yet has nothing to offer, and nothing wrong.
    let l = complete("new/", &root, None, Files::Disk, &Listings::default());
    assert!(l.entries.is_empty() && l.problem.is_none());
}

#[test]
fn completion_lists_home_and_absolute_paths() {
    let root = tree("anchors", &["home/notes.md", "home/.profile", "row/"]);
    let home = root.join("home");
    let l = complete(
        "~/",
        &root.join("row"),
        Some(&home),
        Files::Disk,
        &Listings::default(),
    );
    assert_eq!(texts(&l), ["~/notes.md"]);
    let abs = format!("{}/", home.display());
    let l = complete(
        &abs,
        &root.join("row"),
        None,
        Files::Disk,
        &Listings::default(),
    );
    assert_eq!(texts(&l), [format!("{abs}notes.md")]);
    let l = complete("~/", &root, None, Files::Disk, &Listings::default());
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
    let l = complete("", &root, None, Files::Disk, &Listings::default());
    assert_eq!(texts(&l), ["src/", "sub/", "keep.md"]);
    // A parent's .gitignore applies below it.
    let l = complete("sub/", &root, None, Files::Disk, &Listings::default());
    assert_eq!(texts(&l), ["sub/y.md"]);
}

#[test]
fn dotfiles_are_hidden_until_a_dot_is_typed() {
    let root = tree("dots", &[".env.example", ".config/", "app.rs"]);
    let l = complete("", &root, None, Files::Disk, &Listings::default());
    assert_eq!(texts(&l), ["app.rs"]);
    let l = complete(".", &root, None, Files::Disk, &Listings::default());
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
    let l = complete("", &root, None, Files::Disk, &Listings::default());
    assert!(texts(&l).contains(&"out/"), "{:?}", texts(&l));
    // Never listed through.
    let l = complete("out/", &root, None, Files::Disk, &Listings::default());
    assert!(l.entries.is_empty());
    assert_eq!(
        l.problem.as_deref(),
        Some("out/ is a link out of this tree: not listed")
    );
    let l = complete(
        "%/out/deep/",
        &root,
        None,
        Files::Disk,
        &Listings::default(),
    );
    assert!(l.entries.is_empty() && l.problem.is_some());
    // A link that stays in the tree lists.
    fs::write(root.join("docs/guide.md"), "").expect("a doc");
    let l = complete("in/", &root, None, Files::Disk, &Listings::default());
    assert_eq!(texts(&l), ["in/guide.md"]);
}

#[test]
fn a_huge_directory_is_read_only_up_to_the_cap() {
    let root = tree("huge", &[]);
    for i in 0..READ_CAP + 5 {
        fs::write(root.join(format!("f{i:05}")), "").expect("a file");
    }
    let l = complete("", &root, None, Files::Disk, &Listings::default());
    assert!(l.capped);
    // The cap counts what was read: `.git` among them, then hidden.
    assert!(l.entries.len() <= READ_CAP && l.entries.len() >= READ_CAP - 1);
}

#[test]
fn multibyte_names_split_on_char_boundaries() {
    let root = tree("utf8", &["données/été.md", "naïve.rs"]);
    let l = complete(
        "donn\u{e9}es/\u{e9}",
        &root,
        None,
        Files::Disk,
        &Listings::default(),
    );
    assert_eq!(texts(&l), ["données/été.md"]);
    let l = complete("na\u{ef}", &root, None, Files::Disk, &Listings::default());
    assert_eq!(texts(&l), ["naïve.rs"]);
}

#[test]
fn the_sample_tree_is_invented_and_reads_nothing_of_this_machine() {
    let dir = Path::new("/path/to/does-not-exist");
    let l = complete("", dir, None, Files::Sample, &Listings::default());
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
    let l = complete("src/", dir, None, Files::Sample, &Listings::default());
    assert_eq!(
        texts(&l),
        ["src/parse/", "src/config.rs", "src/lib.rs", "src/main.rs"]
    );
    let l = complete(".", dir, None, Files::Sample, &Listings::default());
    assert_eq!(texts(&l), [".editorconfig", ".gitignore"]);
    assert!(
        complete("~/", dir, Some(dir), Files::Sample, &Listings::default())
            .entries
            .is_empty()
    );
    assert!(
        complete("/", dir, None, Files::Sample, &Listings::default())
            .entries
            .is_empty()
    );
}

#[test]
fn the_cap_counts_every_entry_read_ignored_ones_too() {
    let root = tree("ignored-huge", &["keep.md"]);
    fs::write(root.join(".gitignore"), "*.o\n").expect("gitignore");
    for i in 0..READ_CAP + 50 {
        fs::write(root.join(format!("f{i:05}.o")), "").expect("an object file");
    }
    let l = complete("", &root, None, Files::Disk, &Listings::default());
    assert!(
        l.capped,
        "the read stopped at the cap, though nearly all were ignored"
    );
    // Only the real file can survive the rules, if it was among those read.
    assert!(texts(&l).iter().all(|t| *t == "keep.md"), "{:?}", texts(&l));
    // Under the cap, nothing is lost: the one real file is offered.
    let small = tree("ignored-small", &["keep.md"]);
    fs::write(small.join(".gitignore"), "*.o\n").expect("gitignore");
    for i in 0..50 {
        fs::write(small.join(format!("f{i:02}.o")), "").expect("an object file");
    }
    let l = complete("", &small, None, Files::Disk, &Listings::default());
    assert!(!l.capped);
    assert_eq!(texts(&l), ["keep.md"]);
}

#[test]
fn info_exclude_is_honoured_and_a_negation_wins_over_a_parents_rule() {
    let root = tree("exclude", &["a.tmp", "b.md", "sub/c.log", "sub/d.log"]);
    fs::create_dir_all(root.join(".git/info")).expect("info");
    fs::write(root.join(".git/info/exclude"), "*.tmp\n").expect("exclude");
    fs::write(root.join(".gitignore"), "*.log\n").expect("gitignore");
    fs::write(root.join("sub/.gitignore"), "!d.log\n").expect("negation");
    let l = complete("", &root, None, Files::Disk, &Listings::default());
    assert_eq!(texts(&l), ["sub/", "b.md"]);
    let l = complete("sub/", &root, None, Files::Disk, &Listings::default());
    assert_eq!(texts(&l), ["sub/d.log"]);
}

#[test]
fn the_same_directory_is_read_from_disk_once() {
    let root = tree("cached", &["src/main.rs", "src/model.rs", "docs/guide.md"]);
    let cache = Listings::default();
    // The frames of one line: the same directory, the name part changing.
    for word in ["src/", "src/m", "src/ma", "src/m", "%/src/"] {
        let _ = complete(word, &root, None, Files::Disk, &cache);
    }
    assert_eq!(
        cache.reads(),
        1,
        "src/ and %/src/ are the one directory, read once"
    );
    let l = complete("%/src/mo", &root, None, Files::Disk, &cache);
    assert_eq!(texts(&l), ["%/src/model.rs"], "filtered from memory");
    assert_eq!(cache.reads(), 1);
    // Another directory reads the disk again; the cache holds only the last one.
    let _ = complete("docs/", &root, None, Files::Disk, &cache);
    let _ = complete("docs/g", &root, None, Files::Disk, &cache);
    assert_eq!(cache.reads(), 2);
    let _ = complete("src/", &root, None, Files::Disk, &cache);
    assert_eq!(cache.reads(), 3);
    let _ = complete("docs/", &root, None, Files::Disk, &cache);
    // A file added meanwhile is seen by the next line's fresh cache, not this one.
    fs::write(root.join("docs/new.md"), "").expect("a new doc");
    assert_eq!(
        complete("docs/", &root, None, Files::Disk, &cache)
            .entries
            .len(),
        1
    );
    let fresh = Listings::default();
    assert_eq!(
        complete("docs/", &root, None, Files::Disk, &fresh)
            .entries
            .len(),
        2
    );
    // A clone shares the cache: the portal hands one to each frame's context.
    let shared = fresh.clone();
    let _ = complete("docs/", &root, None, Files::Disk, &shared);
    assert_eq!(fresh.reads(), 1);
}

#[test]
fn a_doubled_slash_in_the_rows_directory_neither_panics_nor_loses_the_rules() {
    // `ignore` asserts that a path is under its ignore file's root, by byte
    // prefix; `//` in the row's directory used to break that and panic the
    // portal's frame loop.
    let root = tree("double-slash", &["sub/x.o", "sub/y.md"]);
    fs::write(root.join(".gitignore"), "*.o\n").expect("gitignore");
    let row = PathBuf::from(format!("{}//sub", root.display()));
    assert!(
        row.to_string_lossy().contains("//"),
        "the premise: a `//` row"
    );
    let l = complete("", &row, None, Files::Disk, &Listings::default());
    assert_eq!(texts(&l), ["y.md"], "listed, and x.o still ignored");
    // `%/` and a `.` part rebuild the same way.
    let row = PathBuf::from(format!("{}/./sub", root.display()));
    let l = complete("%/", &row, None, Files::Disk, &Listings::default());
    assert_eq!(texts(&l), ["%/y.md"]);
}

#[test]
fn a_relative_rows_directory_keeps_its_own_gitignore() {
    // `./sub`: `ignore` stores a root without its leading `./`, which then is no
    // prefix of the entries' paths, and the directory's own rules were skipped.
    let root = tree("relative-row", &["sub/x.o", "sub/y.md"]);
    fs::write(root.join("sub/.gitignore"), "*.o\n").expect("gitignore");
    let cwd = std::env::current_dir().expect("cwd");
    let rel = pathdiff(&root.join("sub"), &cwd);
    for row in [
        Path::new(".").join(&rel),
        PathBuf::from(format!("./{}//", rel.display())),
    ] {
        assert!(
            row.starts_with("."),
            "the premise: a `./` row, {}",
            row.display()
        );
        let l = complete("", &row, None, Files::Disk, &Listings::default());
        assert_eq!(texts(&l), ["y.md"], "{}: x.o is ignored", row.display());
    }
}

/// `to` relative to `from`, both absolute and normalised, with `..` for each step up.
fn pathdiff(to: &Path, from: &Path) -> PathBuf {
    let to: Vec<_> = to.components().collect();
    let from: Vec<_> = from.components().collect();
    let common = to.iter().zip(&from).take_while(|(a, b)| a == b).count();
    let mut out = PathBuf::new();
    for _ in common..from.len() {
        out.push("..");
    }
    for c in &to[common..] {
        out.push(c);
    }
    out
}

#[test]
fn info_exclude_is_found_through_a_linked_worktrees_or_submodules_git_file() {
    // A linked worktree: `.git` is a file naming its gitdir, whose `commondir`
    // names the shared directory that holds `info/exclude`.
    let root = tree("worktree-git-file", &["a.tmp", "b.md"]);
    let common = root.with_extension("common");
    let _ = fs::remove_dir_all(&common);
    let gitdir = common.join("worktrees/wt");
    fs::create_dir_all(&gitdir).expect("gitdir");
    fs::create_dir_all(common.join("info")).expect("info");
    fs::write(common.join("info/exclude"), "*.tmp\n").expect("exclude");
    fs::write(gitdir.join("commondir"), "../..\n").expect("commondir");
    fs::remove_dir_all(root.join(".git")).expect("no .git directory");
    fs::write(root.join(".git"), format!("gitdir: {}\n", gitdir.display())).expect(".git");
    assert!(root.join(".git").is_file(), "the premise: `.git` is a file");
    let l = complete("", &root, None, Files::Disk, &Listings::default());
    assert_eq!(texts(&l), ["b.md"], "the common info/exclude applies");

    // A submodule: a relative gitdir with no `commondir`; `info/exclude` is in it.
    let root = tree("submodule-git-file", &["a.tmp", "b.md", "mods/m/"]);
    fs::create_dir_all(root.join("mods/m/info")).expect("info");
    fs::write(root.join("mods/m/info/exclude"), "*.tmp\n").expect("exclude");
    fs::remove_dir_all(root.join(".git")).expect("no .git directory");
    fs::write(root.join(".git"), "gitdir: mods/m\n").expect(".git");
    let l = complete("", &root, None, Files::Disk, &Listings::default());
    assert_eq!(texts(&l), ["mods/", "b.md"]);
    let _ = fs::remove_dir_all(&common);
}

#[test]
fn a_path_opens_what_completion_lists_after_extra_slashes() {
    let root = tree("slashes", &["src/main.rs", "home/notes.md"]);
    let home = root.join("home");
    let row = root.clone();
    for (typed, listed) in [("%//src/m", "%//src/main.rs"), ("~//n", "~//notes.md")] {
        let l = complete(typed, &row, Some(&home), Files::Disk, &Listings::default());
        assert_eq!(texts(&l), [listed], "{typed}");
        let opened = resolve(listed, &row, Some(&home)).expect("resolves");
        assert!(opened.is_file(), "{listed} opens {}", opened.display());
    }
}
