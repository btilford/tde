//! Append-only JSONL conversation files, read incrementally (decision 29): `stat`
//! each file, skip it when its size and mtime match the cache, and otherwise read
//! only the bytes after the offset the last read stopped at.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use serde_json::Value;

use super::cache::{Cache, FileRow};
use super::{AgentKind, Conversation};
use crate::AdapterError;

/// How many leading bytes identify a file.
const HEAD: usize = 64;

/// Folds one parsed line into a conversation.
pub(crate) type Fold = fn(&mut Conversation, &Value);

/// The conversation in the file at `path`, from the cache where it is current, and
/// otherwise from the cached state plus the lines appended since. `init` makes the
/// starting state of a file read from its first byte.
pub(crate) fn read(
    path: &Path,
    cache: &Cache,
    init: &dyn Fn(&Path) -> Conversation,
    fold: Fold,
) -> io::Result<Conversation> {
    let key = path.to_string_lossy().into_owned();
    let meta = fs::metadata(path)?;
    let size = meta.len();
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0);
    let cached = cache.file(&key);
    if let Some(row) = cached
        .as_ref()
        .filter(|r| r.mtime == mtime && r.size == size)
    {
        return Ok(row.conversation.clone());
    }

    let mut f = File::open(path)?;
    let mut head = Vec::with_capacity(HEAD);
    (&mut f).take(HEAD as u64).read_to_end(&mut head)?;
    // Continue from the cache only if the file still starts the same way and has
    // not shrunk: otherwise it was rewritten, so read it all again.
    let (mut conv, mut offset) = match cached {
        Some(r) if size >= r.offset && head.starts_with(&r.head) => (r.conversation, r.offset),
        _ => (init(path), 0),
    };
    f.seek(SeekFrom::Start(offset))?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    // Only whole lines: a line still being written is read next time.
    let end = buf.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    for line in buf[..end].split(|b| *b == b'\n') {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if let Ok(v) = serde_json::from_slice::<Value>(line) {
            fold(&mut conv, &v);
        }
    }
    offset += end as u64;
    cache.put_file(
        &key,
        &FileRow {
            mtime,
            size,
            offset,
            head,
            conversation: conv.clone(),
        },
    );
    Ok(conv)
}

/// Every `*.jsonl` file one directory below `root` that `keep` accepts. A missing
/// root has none.
pub(crate) fn files(root: &Path, keep: impl Fn(&str) -> bool) -> io::Result<Vec<PathBuf>> {
    let dirs = match fs::read_dir(root) {
        Ok(d) => d,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut out = Vec::new();
    for dir in dirs.flatten() {
        if !dir.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let Ok(entries) = fs::read_dir(dir.path()) else {
            continue;
        };
        for e in entries.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if name.ends_with(".jsonl") && keep(&name) && e.file_type().is_ok_and(|t| t.is_file()) {
                out.push(e.path());
            }
        }
    }
    out.sort();
    Ok(out)
}

/// The file under `root` (one directory down) whose stem `is`.
pub(crate) fn find(root: &Path, is: impl Fn(&str) -> bool) -> Option<PathBuf> {
    files(root, |_| true)
        .ok()?
        .into_iter()
        .find(|p| p.file_stem().is_some_and(|s| is(&s.to_string_lossy())))
}

/// The file `<id>.jsonl` one directory down `root`, looked up in each directory by
/// name, without listing them, and remembered, so a refresh is one `stat` and not
/// one for each directory. `None` for an id that could name a path (`/`, `\\`,
/// `..`): ids come from hook payloads.
pub(crate) fn find_named(root: &Path, id: &str) -> Option<PathBuf> {
    static FOUND: Mutex<BTreeMap<(PathBuf, String), PathBuf>> = Mutex::new(BTreeMap::new());
    if id.is_empty() || id.contains(['/', '\\']) || id.contains("..") {
        return None;
    }
    let key = (root.to_owned(), id.to_owned());
    let mut found = FOUND
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(p) = found.get(&key).filter(|p| p.is_file()) {
        return Some(p.clone());
    }
    let path = fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|d| d.path().join(format!("{id}.jsonl")))
        .find(|p| p.is_file());
    match &path {
        Some(p) => found.insert(key, p.clone()),
        None => found.remove(&key),
    };
    path
}

/// Read every file of one agent, keeping those that have at least one message,
/// newest first, and drop cache rows of files that are gone.
pub(crate) fn list(
    agent: AgentKind,
    root: &Path,
    cache: &Cache,
    keep: impl Fn(&str) -> bool,
    init: &dyn Fn(&Path) -> Conversation,
    fold: Fold,
) -> Result<Vec<Conversation>, AdapterError> {
    let io_err = |e: io::Error| AdapterError::Parse {
        adapter: agent.name().to_owned(),
        message: format!("{}: {e}", root.display()),
    };
    let paths = files(root, keep).map_err(io_err)?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for p in paths {
        seen.insert(p.to_string_lossy().into_owned());
        // A file that vanished or cannot be read between the listing and the read
        // is skipped; the others still report.
        if let Ok(c) = read(&p, cache, init, fold)
            && c.messages > 0
        {
            out.push(c);
        }
    }
    cache.forget_files(agent, &seen);
    out.sort_by_key(|c| std::cmp::Reverse(c.last_active));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    fn init(p: &Path) -> Conversation {
        let mut c = Conversation::new(AgentKind::Claude, "x");
        c.file = Some(p.to_string_lossy().into_owned());
        c
    }

    fn fold(c: &mut Conversation, v: &Value) {
        if let Some(t) = v.get("t").and_then(Value::as_str) {
            c.push("user", t, None);
        }
    }

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tde-jsonl-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).expect("dir");
        d
    }

    fn append(p: &Path, s: &str) {
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)
            .expect("open");
        f.write_all(s.as_bytes()).expect("write");
    }

    #[test]
    fn reads_only_what_was_appended_and_waits_for_whole_lines() {
        let d = dir("append");
        let cache = Cache::open(&d.join("meta.db")).expect("cache");
        let p = d.join("s.jsonl");
        append(&p, "{\"t\":\"one\"}\n{\"t\":\"tw");
        let c = read(&p, &cache, &init, fold).expect("read");
        assert_eq!(c.messages, 1);
        let row = cache.file(&p.to_string_lossy()).expect("row");
        assert_eq!(row.offset, 12);

        append(&p, "o\"}\nnot json\n{\"t\":\"three\"}\n");
        let c = read(&p, &cache, &init, fold).expect("read");
        assert_eq!(c.messages, 3);
        let texts: Vec<&str> = c.preview.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, ["one", "two", "three"]);

        // The cached state is the only memory of earlier lines: prove the second
        // read did not start over by editing the cached state.
        let mut row = cache.file(&p.to_string_lossy()).expect("row");
        row.conversation.title = Some("from the cache".into());
        row.mtime -= 1;
        cache.put_file(&p.to_string_lossy(), &row);
        append(&p, "{\"t\":\"four\"}\n");
        let c = read(&p, &cache, &init, fold).expect("read");
        assert_eq!(c.title.as_deref(), Some("from the cache"));
        assert_eq!(c.messages, 4);
    }

    #[test]
    fn a_rewritten_file_is_read_from_the_start() {
        let d = dir("rewrite");
        let cache = Cache::open(&d.join("meta.db")).expect("cache");
        let p = d.join("s.jsonl");
        append(&p, "{\"t\":\"one\"}\n{\"t\":\"two\"}\n");
        assert_eq!(read(&p, &cache, &init, fold).expect("read").messages, 2);
        fs::write(&p, "{\"t\":\"new\"}\n").expect("rewrite");
        let c = read(&p, &cache, &init, fold).expect("read");
        assert_eq!(c.messages, 1);
        assert_eq!(c.first_prompt.as_deref(), Some("new"));
    }

    #[test]
    fn lists_one_level_down_and_forgets_deleted_files() {
        let d = dir("list");
        let root = d.join("projects");
        fs::create_dir_all(root.join("a")).expect("a");
        fs::create_dir_all(root.join("b")).expect("b");
        append(&root.join("a").join("1.jsonl"), "{\"t\":\"x\"}\n");
        append(&root.join("b").join("2.jsonl"), "{\"t\":\"y\"}\n");
        append(&root.join("b").join("skip-me.jsonl"), "{\"t\":\"z\"}\n");
        append(&root.join("b").join("empty.jsonl"), "{}\n");
        let cache = Cache::open(&d.join("meta.db")).expect("cache");
        let keep = |n: &str| !n.starts_with("skip-");
        let found = list(AgentKind::Claude, &root, &cache, keep, &init, fold).expect("list");
        assert_eq!(found.len(), 2);
        fs::remove_file(root.join("a").join("1.jsonl")).expect("rm");
        let found = list(AgentKind::Claude, &root, &cache, keep, &init, fold).expect("list");
        assert_eq!(found.len(), 1);
        assert!(
            cache
                .file(&root.join("a").join("1.jsonl").to_string_lossy())
                .is_none()
        );
        assert!(
            list(
                AgentKind::Claude,
                &d.join("missing"),
                &cache,
                keep,
                &init,
                fold
            )
            .expect("missing")
            .is_empty()
        );
    }
}
