use super::*;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tde-hstate-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir.join("state").join(FILE)
}

fn clean(path: &Path) {
    let _ = std::fs::remove_dir_all(path.parent().and_then(Path::parent).expect("dir"));
}

const A: &str = "conversation:host-a:claude/aaa";
const B: &str = "conversation:host-a:pi/bbb";

#[test]
fn tags_are_lowercase_words_joined_by_dashes() {
    assert_eq!(tag("  #Review Later "), Some("review-later".to_owned()));
    assert_eq!(tag("a,b"), Some("a-b".to_owned()));
    assert_eq!(tag("  "), None);
    assert_eq!(tag("#"), None);
}

#[test]
fn a_tag_prompt_adds_and_a_dash_removes() {
    let (add, rm) = parse_tags("Review, later -old  -OLD review");
    assert_eq!(add, ["review", "later"]);
    assert_eq!(rm, ["old"]);
    assert_eq!(parse_tags(""), (Vec::new(), Vec::new()));
}

#[test]
fn a_missing_file_is_no_marks() {
    let path = scratch("missing");
    let m = HistoryMarks::load(&path).expect("ok");
    assert!(m.get(A).is_none());
    assert!(!m.hidden(A) && !m.pinned(A));
    assert!(m.all_tags().is_empty());
}

#[test]
fn marks_round_trip_through_the_file_and_empty_ones_are_dropped() {
    let path = scratch("round");
    let mut m = HistoryMarks::default();
    m.apply(
        Some(&path),
        &[
            Change::Hide {
                id: A,
                hidden: true,
            },
            Change::Pin {
                id: B,
                pinned: true,
            },
            Change::AddTag { id: B, tag: "keep" },
            Change::AddTag { id: B, tag: "api" },
        ],
    )
    .expect("applied");
    let back = HistoryMarks::load(&path).expect("loaded");
    assert_eq!(back, m);
    assert!(back.hidden(A) && !back.pinned(A));
    assert!(back.pinned(B));
    assert_eq!(
        back.all_tags().into_iter().collect::<Vec<_>>(),
        ["api", "keep"]
    );
    // Undoing everything on a conversation leaves nothing of it in the file.
    let mut m = back;
    m.apply(
        Some(&path),
        &[
            Change::Hide {
                id: A,
                hidden: false,
            },
            Change::Pin {
                id: B,
                pinned: false,
            },
            Change::RemoveTag { id: B, tag: "keep" },
            Change::RemoveTag { id: B, tag: "api" },
        ],
    )
    .expect("applied");
    assert!(m.get(A).is_none() && m.get(B).is_none());
    let text = std::fs::read_to_string(&path).expect("file");
    assert!(!text.contains("conversation:"), "{text}");
    clean(&path);
}

#[test]
fn a_bad_file_names_its_path() {
    let path = scratch("bad");
    std::fs::create_dir_all(path.parent().expect("dir")).expect("dir");
    std::fs::write(&path, "conversations: [not, a, map]\n").expect("write");
    let err = HistoryMarks::load(&path).expect_err("bad");
    assert!(err.to_string().contains(FILE), "{err}");
    clean(&path);
}

#[test]
fn the_state_file_never_names_an_agent_file() {
    // Hide is tde-side: the only file written is the state file and its lock.
    let path = scratch("only");
    let mut m = HistoryMarks::default();
    m.apply(
        Some(&path),
        &[Change::Hide {
            id: A,
            hidden: true,
        }],
    )
    .expect("applied");
    let mut files: Vec<String> = std::fs::read_dir(path.parent().expect("dir"))
        .expect("dir")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    files.sort();
    assert_eq!(files, ["history.yaml", "history.yaml.lock"]);
    clean(&path);
}

#[test]
fn two_portals_started_from_one_file_keep_each_others_changes() {
    let path = scratch("two");
    // Both started from the same (empty) file.
    let mut a = HistoryMarks::load(&path).expect("load");
    let mut b = HistoryMarks::load(&path).expect("load");
    a.apply(
        Some(&path),
        &[Change::Pin {
            id: A,
            pinned: true,
        }],
    )
    .expect("a");
    b.apply(
        Some(&path),
        &[
            Change::Hide {
                id: B,
                hidden: true,
            },
            Change::AddTag { id: B, tag: "x" },
        ],
    )
    .expect("b");
    let back = HistoryMarks::load(&path).expect("load");
    assert!(back.pinned(A), "the first portal's pin survived");
    assert!(back.hidden(B), "the second portal's hide is there");
    // And the second portal now sees the first one's pin too.
    assert!(b.pinned(A));
    clean(&path);
}

#[test]
fn many_portals_writing_at_once_lose_nothing() {
    let path = scratch("many");
    let handles: Vec<_> = (0..8)
        .map(|i| {
            let path = path.clone();
            std::thread::spawn(move || {
                let mut m = HistoryMarks::load(&path).expect("load");
                let id = format!("conversation:host-a:claude/{i}");
                m.apply(
                    Some(&path),
                    &[
                        Change::Pin {
                            id: &id,
                            pinned: true,
                        },
                        Change::AddTag {
                            id: &id,
                            tag: &format!("t{i}"),
                        },
                    ],
                )
                .expect("applied");
            })
        })
        .collect();
    for h in handles {
        h.join().expect("thread");
    }
    let back = HistoryMarks::load(&path).expect("load");
    for i in 0..8 {
        let id = format!("conversation:host-a:claude/{i}");
        assert!(back.pinned(&id), "{id} kept its pin");
        assert!(back.get(&id).expect("mark").tags.contains(&format!("t{i}")));
    }
    clean(&path);
}

#[test]
fn a_held_lock_times_out_with_a_clear_error() {
    let path = scratch("held");
    let held = lock::take(&path, lock::WAIT).expect("first");
    let mut m = HistoryMarks::default();
    // The wait is the shared five seconds; take the lock directly for the quick form.
    let err = lock::take(&path, std::time::Duration::from_millis(50)).expect_err("busy");
    assert!(matches!(err, LockError::Busy));
    drop(held);
    m.apply(
        Some(&path),
        &[Change::Pin {
            id: A,
            pinned: true,
        }],
    )
    .expect("free again");
    clean(&path);
}

#[test]
fn with_no_path_changes_stay_in_memory() {
    let mut m = HistoryMarks::default();
    m.apply(
        None,
        &[Change::Pin {
            id: A,
            pinned: true,
        }],
    )
    .expect("ok");
    assert!(m.pinned(A));
}

#[test]
fn a_failed_rename_leaves_no_temp_file_behind() {
    let path = scratch("rename");
    // The state path is a directory, so the rename onto it fails.
    std::fs::create_dir_all(&path).expect("dir");
    let err = HistoryMarks::default()
        .save(&path)
        .expect_err("cannot replace a dir");
    assert!(matches!(err, StateError::Io { .. }));
    let left: Vec<String> = std::fs::read_dir(path.parent().expect("dir"))
        .expect("dir")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, [FILE], "{left:?}");
    clean(&path);
}
