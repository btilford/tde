//! The Rex poller: what tde reads of a Rex server again and again (its listings,
//! and each terminal block's process and title), batched, cached on disk for every
//! tde process on this machine to share, never two reads of the blocks at once, a
//! bounded number of `rex` processes, and backing off when Rex is slow.
//!
//! [`RexPoller`] is the whole API: [`RexPoller::listing`], [`RexPoller::blocks`]
//! and [`RexPoller::changed`], each given the function that runs `rex` with some
//! arguments (with `-S` added for another server). It knows nothing of who shows
//! what it reads, so the nav, the status line and a daemon can all host it.
//!
//! Each nav pane, status line and portal reads the whole server again on its own
//! timer: `rex ls`, `rex window ls` per session, and each terminal block's process
//! and title. With several navs open that is several times the same reads, every
//! one a short-lived `rex` process, and a busy Rex server (and, on macOS, `trustd`
//! checking each new process's signature) falls behind. The cache keeps:
//!
//! - the listings (`ls`, `window ls`) for [`LISTING_TTL`];
//! - each terminal block's process and title for [`BLOCK_TTL`], the focused block's
//!   for [`FOCUSED_TTL`]; a block is read again only when it is new or its entry
//!   expired;
//! - a lock, so that while one process reads the blocks the others keep what is
//!   cached instead of reading the same blocks at the same time;
//! - a back-off: a block read that was slow ([`SLOW`]) or failed doubles every time
//!   to live, up to [`MAX_BACKOFF`] times; a quick one sets it back.
//!
//! So N navs cost about what one does. The files are written whole to a temporary
//! name and renamed, so a reader never sees half of one. Every read and write is
//! best effort: a cache that cannot be read or written reads Rex, as before.
//!
//! Only reads go through the cache. What changes the server (a new session, a
//! rename, a switch) forgets the listings, so the next read sees the change.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::AdapterError;

/// How long `rex ls` and `rex window ls` stand.
pub const LISTING_TTL: Duration = Duration::from_secs(1);

/// How long a terminal block's process and title stand.
pub const BLOCK_TTL: Duration = Duration::from_secs(10);

/// How long the focused block's stand: the block the user is typing in changes
/// program and title more often than the others.
pub const FOCUSED_TTL: Duration = Duration::from_secs(2);

/// A block read that takes longer than this backs off.
pub const SLOW: Duration = Duration::from_millis(500);

/// The most the back-off multiplies a time to live by.
pub const MAX_BACKOFF: u32 = 16;

/// How long a lock stands before it is taken for one its process left behind.
const LOCK_STALE: Duration = Duration::from_secs(10);

/// The blocks file.
const BLOCKS: &str = "blocks.json";

/// The lock file of a block read.
const LOCK: &str = "blocks.lock";

/// The listings' directory.
const LISTINGS: &str = "listings";

/// The time now, in milliseconds since the Unix epoch.
type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

fn system_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn ms(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// tde's cache directory for Rex: `$XDG_CACHE_HOME/tde/rex`, else
/// `~/.cache/tde/rex`. The same layout on macOS, as tde's state directory.
pub fn default_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".cache")))?;
    Some(base.join("tde").join("rex"))
}

/// One block's entry: what Rex's `process` and `title` answered, and when.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    at: u64,
    #[serde(default)]
    process: Option<Value>,
    #[serde(default)]
    title: Option<Value>,
}

/// The blocks file: each block's entry, and the back-off.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Blocks {
    #[serde(default)]
    blocks: HashMap<String, Entry>,
    #[serde(default)]
    backoff: u32,
}

/// A listing: the text `rex` printed, and when.
#[derive(Debug, Serialize, Deserialize)]
struct Listing {
    at: u64,
    out: String,
}

/// What one block read answered for one block: Rex's `process` and `title` results,
/// either missing when the block could not say.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BlockInfo {
    /// `process`'s result.
    pub process: Option<Value>,
    /// `title`'s result.
    pub title: Option<Value>,
}

/// The cache of one Rex server's reads, in its own directory.
#[derive(Clone)]
pub struct RexCache {
    dir: PathBuf,
    clock: Clock,
}

impl std::fmt::Debug for RexCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RexCache")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

impl PartialEq for RexCache {
    fn eq(&self, other: &Self) -> bool {
        self.dir == other.dir
    }
}

impl Eq for RexCache {}

/// A name for `server` safe in a path: `local` for this machine's server (with
/// `$REX_SERVER`, which picks another one, folded in), else a hash of its label or
/// address.
fn server_key(server: Option<&str>) -> String {
    let named = std::env::var("REX_SERVER").ok().filter(|s| !s.is_empty());
    match (server, named) {
        (None, None) => "local".to_owned(),
        (Some(s), _) => format!("s{:016x}", fnv(s.as_bytes())),
        (None, Some(s)) => format!("s{:016x}", fnv(s.as_bytes())),
    }
}

/// FNV-1a, 64-bit: stable across builds, unlike the standard library's hasher.
fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// A file name for a listing's arguments, when they are plain enough to be one:
/// Rex ids and flags only.
fn listing_name(args: &[&str]) -> Option<String> {
    let joined = args.join(" ");
    joined
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || " -_:=.".contains(c))
        .then(|| format!("{:016x}.json", fnv(joined.as_bytes())))
}

/// Write `bytes` to `path` whole: to a temporary file beside it, then renamed.
fn write_whole(path: &Path, bytes: &[u8]) {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let Some(dir) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = dir.join(format!(".tmp-{}-{seq}", std::process::id()));
    if std::fs::write(&tmp, bytes).is_ok() && std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// A held block-read lock, released on drop.
#[derive(Debug)]
pub struct Lock(PathBuf);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// What [`RexCache::blocks`] found: the blocks to show from the cache, and those to
/// read now.
#[derive(Debug, Default)]
pub struct Plan {
    /// Cached answers, by block id.
    pub cached: HashMap<String, BlockInfo>,
    /// The blocks to read, in the order given.
    pub read: Vec<String>,
    /// The lock this process holds while it reads them, if it took one.
    pub lock: Option<Lock>,
}

impl RexCache {
    /// The cache under `base` for `server` (`None`: this machine's own).
    pub fn new(base: &Path, server: Option<&str>) -> Self {
        Self {
            dir: base.join(server_key(server)),
            clock: Arc::new(system_now),
        }
    }

    /// The same cache, read by `clock` (milliseconds) instead of the system's, for
    /// tests.
    #[must_use]
    pub fn with_clock(mut self, clock: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }

    /// The cache of another server under the same base.
    #[must_use]
    pub fn for_server(&self, server: &str) -> Self {
        let base = self.dir.parent().unwrap_or(&self.dir);
        Self {
            dir: base.join(server_key(Some(server))),
            clock: Arc::clone(&self.clock),
        }
    }

    fn now(&self) -> u64 {
        (self.clock)()
    }

    fn load_blocks(&self) -> Blocks {
        std::fs::read(self.dir.join(BLOCKS))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// How many times every time to live is multiplied, for the back-off.
    fn factor(blocks: &Blocks) -> u64 {
        u64::from(blocks.backoff.clamp(1, MAX_BACKOFF))
    }

    /// The listing `rex <args>` printed, if it was read within [`LISTING_TTL`] (times
    /// the back-off).
    pub fn listing(&self, args: &[&str]) -> Option<String> {
        let path = self.dir.join(LISTINGS).join(listing_name(args)?);
        let l: Listing = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        let ttl = ms(LISTING_TTL) * Self::factor(&self.load_blocks());
        (self.now().saturating_sub(l.at) < ttl).then_some(l.out)
    }

    /// Keep what `rex <args>` printed.
    pub fn keep_listing(&self, args: &[&str], out: &str) {
        let Some(name) = listing_name(args) else {
            return;
        };
        let l = Listing {
            at: self.now(),
            out: out.to_owned(),
        };
        if let Ok(bytes) = serde_json::to_vec(&l) {
            write_whole(&self.dir.join(LISTINGS).join(name), &bytes);
        }
    }

    /// Forget every listing: the server changed.
    pub fn forget_listings(&self) {
        let _ = std::fs::remove_dir_all(self.dir.join(LISTINGS));
    }

    /// Which of `blocks` to read now, and the cached answers for the rest. A block
    /// is read when it has no entry, or its entry is older than [`BLOCK_TTL`]
    /// ([`FOCUSED_TTL`] for one in `focused`), times the back-off. While another
    /// process holds the lock, an expired entry stands and only new blocks are read.
    pub fn blocks(&self, blocks: &[String], focused: &[String]) -> Plan {
        let file = self.load_blocks();
        let now = self.now();
        let factor = Self::factor(&file);
        let mut plan = Plan::default();
        let mut stale = Vec::new();
        for b in blocks {
            match file.blocks.get(b) {
                None => plan.read.push(b.clone()),
                Some(e) => {
                    let ttl = if focused.contains(b) {
                        FOCUSED_TTL
                    } else {
                        BLOCK_TTL
                    };
                    let info = BlockInfo {
                        process: e.process.clone(),
                        title: e.title.clone(),
                    };
                    if now.saturating_sub(e.at) >= ms(ttl) * factor {
                        stale.push((b.clone(), info));
                    } else {
                        plan.cached.insert(b.clone(), info);
                    }
                }
            }
        }
        if plan.read.is_empty() && stale.is_empty() {
            return plan;
        }
        plan.lock = self.lock();
        if plan.lock.is_some() {
            plan.read.extend(stale.into_iter().map(|(b, _)| b));
        } else {
            // Another process is reading: its answers land soon. Keep these.
            plan.cached.extend(stale);
        }
        plan
    }

    /// Take the block-read lock, unless another process holds a fresh one.
    fn lock(&self) -> Option<Lock> {
        let path = self.dir.join(LOCK);
        if std::fs::create_dir_all(&self.dir).is_err() {
            // No cache to share: read as if alone.
            return Some(Lock(path));
        }
        for _ in 0..2 {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(_) => return Some(Lock(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let old = std::fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_none_or(|age| age >= LOCK_STALE);
                    if !old {
                        return None;
                    }
                    // Left behind by a process that died: take it over.
                    let _ = std::fs::remove_file(&path);
                }
                Err(_) => return Some(Lock(path)),
            }
        }
        None
    }

    /// Keep what a block read answered, and how it went: a read that took `took`
    /// and `failed` or not sets the back-off.
    pub fn keep_blocks(&self, read: &HashMap<String, BlockInfo>, took: Duration, failed: bool) {
        let mut file = self.load_blocks();
        let now = self.now();
        for (b, info) in read {
            file.blocks.insert(
                b.clone(),
                Entry {
                    at: now,
                    process: info.process.clone(),
                    title: info.title.clone(),
                },
            );
        }
        // Blocks long gone (closed, or in a session that ended) are dropped.
        let keep = ms(BLOCK_TTL) * u64::from(MAX_BACKOFF) * 2;
        file.blocks.retain(|_, e| now.saturating_sub(e.at) < keep);
        file.backoff = if failed || took >= SLOW {
            (file.backoff.max(1) * 2).min(MAX_BACKOFF)
        } else {
            1
        };
        if let Ok(bytes) = serde_json::to_vec(&file) {
            write_whole(&self.dir.join(BLOCKS), &bytes);
        }
    }

    /// The back-off now: 1 when Rex answers quickly.
    pub fn backoff(&self) -> u32 {
        self.load_blocks().backoff.max(1)
    }
}

/// How many `rex block call` processes run at once, where Rex cannot run
/// [`BATCH`].
pub const PARALLEL: usize = 2;

/// One `rex do -e` script for every block's `process` and `title`: `blocks` is a
/// comma-separated list of `<session> <block>` pairs. It prints an object keyed by
/// block id, each with `process` and `title` (Rex's answers) or `error`. A script
/// talks to a session only once attached to it.
pub const BATCH: &str = r#"local t = "com.superlogical.terminal"
local out, attached = {}, {}
for pair in string.gmatch(rex.args.blocks or "", "[^,]+") do
  local s, b = string.match(pair, "^(%S+) (%S+)$")
  if s and attached[s] == nil then
    local _, err = rex.session.attach{ session_id = s }
    attached[s] = err or true
  end
  if s then
    local r = {}
    if attached[s] ~= true then
      r.error = attached[s]
    else
      local a = { session_id = s, block_id = b, args = {} }
      r.process, r.error = rex.call(t .. ".process", a)
      if r.process then r.title = rex.call(t .. ".title", a) end
    end
    out[b] = r
  end
end
return out"#;

/// Runs `rex` with these arguments and returns what it printed.
pub type Call<'a> = &'a (dyn Fn(&[&str]) -> Result<String, AdapterError> + Sync);

/// Whether `id` can go in [`BATCH`]'s list: no separator, space or slash (a first
/// argument with a slash is taken for a script file).
fn batchable(id: &str) -> bool {
    !id.is_empty() && !id.contains([',', '/', '\\']) && !id.chars().any(char::is_whitespace)
}

/// The poller of one Rex server. Without a cache it reads every time, still
/// batched and bounded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RexPoller {
    cache: Option<RexCache>,
}

impl RexPoller {
    /// A poller sharing its reads through `cache`.
    pub const fn new(cache: Option<RexCache>) -> Self {
        Self { cache }
    }

    /// The poller of another server, with a cache of its own.
    #[must_use]
    pub fn for_server(&self, server: &str) -> Self {
        Self {
            cache: self.cache.as_ref().map(|c| c.for_server(server)),
        }
    }

    /// `rex <args>`, a listing that only reads: from the cache while it is fresh
    /// ([`LISTING_TTL`]), else run with `rex` and kept.
    pub fn listing(
        &self,
        rex: &dyn Fn(&[&str]) -> Result<String, AdapterError>,
        args: &[&str],
    ) -> Result<String, AdapterError> {
        if let Some(out) = self.cache.as_ref().and_then(|c| c.listing(args)) {
            return Ok(out);
        }
        let out = rex(args)?;
        if let Some(c) = &self.cache {
            c.keep_listing(args, &out);
        }
        Ok(out)
    }

    /// The server changed (a new session, a rename, a switch): the listings are out
    /// of date.
    pub fn changed(&self) {
        if let Some(c) = &self.cache {
            c.forget_listings();
        }
    }

    /// Rex's `process` and `title` answers for each (session, block), by block id.
    /// Blocks with a fresh cached answer are not read (`focused` ones expire
    /// sooner); the rest are read in one [`BATCH`] script, or, where Rex cannot run
    /// it, with one `rex block call` per block, [`PARALLEL`] at a time. A block Rex
    /// could not answer for has an empty [`BlockInfo`].
    pub fn blocks(
        &self,
        rex: Call<'_>,
        blocks: &[(String, String)],
        focused: &[String],
    ) -> HashMap<String, BlockInfo> {
        let ids: Vec<String> = blocks.iter().map(|(_, b)| b.clone()).collect();
        let plan = match &self.cache {
            Some(c) => c.blocks(&ids, focused),
            None => Plan {
                read: ids,
                ..Plan::default()
            },
        };
        let mut infos = plan.cached;
        if !plan.read.is_empty() {
            let wanted: Vec<(&str, &str)> = blocks
                .iter()
                .filter(|(_, b)| plan.read.contains(b))
                .map(|(s, b)| (s.as_str(), b.as_str()))
                .collect();
            let started = std::time::Instant::now();
            let (read, failed) = read_blocks(rex, &wanted);
            if let Some(c) = &self.cache {
                c.keep_blocks(&read, started.elapsed(), failed);
            }
            infos.extend(read);
        }
        drop(plan.lock);
        infos
    }
}

/// Read `blocks`: one [`BATCH`] for them all, else one call per block. Also whether
/// Rex failed outright, for the back-off.
fn read_blocks(rex: Call<'_>, blocks: &[(&str, &str)]) -> (HashMap<String, BlockInfo>, bool) {
    let (batch, mut rest): (Vec<_>, Vec<_>) = blocks
        .iter()
        .partition(|(s, b)| batchable(s) && batchable(b));
    let mut read = HashMap::with_capacity(blocks.len());
    if !batch.is_empty() {
        match run_batch(rex, &batch) {
            Some(got) => read.extend(got),
            None => rest.extend(batch),
        }
    }
    let mut failed = false;
    if !rest.is_empty() {
        let mut answered = false;
        for chunk in rest.chunks(PARALLEL) {
            let got = std::thread::scope(|s| {
                let handles: Vec<_> = chunk
                    .iter()
                    .map(|(session, block)| {
                        s.spawn(move || ((*block).to_owned(), block_calls(rex, session, block)))
                    })
                    .collect();
                handles
                    .into_iter()
                    .filter_map(|h| h.join().ok())
                    .collect::<Vec<_>>()
            });
            answered |= got.iter().any(|(_, i)| i.process.is_some());
            read.extend(got);
        }
        failed = !answered;
    }
    (read, failed)
}

/// [`BATCH`] over `blocks`; `None` when Rex could not run it.
fn run_batch(rex: Call<'_>, blocks: &[&(&str, &str)]) -> Option<HashMap<String, BlockInfo>> {
    let list: Vec<String> = blocks.iter().map(|(s, b)| format!("{s} {b}")).collect();
    let arg = format!("blocks={}", list.join(","));
    let out = rex(&["do", "-e", BATCH, &arg]).ok()?;
    let v: Value = serde_json::from_str(&out).ok()?;
    let v = v.as_object()?;
    let object = |x: Option<&Value>| x.filter(|x| x.is_object()).cloned();
    Some(
        blocks
            .iter()
            .map(|(_, b)| {
                let entry = v.get(*b);
                let info = BlockInfo {
                    process: object(entry.and_then(|e| e.get("process"))),
                    title: object(entry.and_then(|e| e.get("title"))),
                };
                ((*b).to_owned(), info)
            })
            .collect(),
    )
}

/// `rex block call` `process`, then `title`, for one block. A block that cannot say
/// (it just exited) has neither.
fn block_calls(rex: Call<'_>, session: &str, block: &str) -> BlockInfo {
    let json = |m: &str| {
        rex(&["block", "call", "-s", session, "-b", block, m])
            .ok()
            .and_then(|o| serde_json::from_str::<Value>(&o).ok())
    };
    let Some(process) = json("process") else {
        return BlockInfo::default();
    };
    BlockInfo {
        process: Some(process),
        title: json("title"),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tde-rexcache-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn info(title: &str) -> BlockInfo {
        BlockInfo {
            process: Some(serde_json::json!({"foreground": {"name": "sh"}})),
            title: Some(serde_json::json!({ "title": title })),
        }
    }

    #[test]
    fn a_block_is_read_when_new_or_expired_and_not_before() {
        let dir = temp("ttl");
        let now = Arc::new(AtomicU64::new(1_000_000));
        let t = Arc::clone(&now);
        let c = RexCache::new(&dir, None).with_clock(move || t.load(Ordering::SeqCst));
        let all = vec!["block:a".to_owned(), "block:b".to_owned()];
        let plan = c.blocks(&all, &[]);
        assert_eq!(plan.read, all, "new blocks are read");
        let read: HashMap<_, _> = all.iter().map(|b| (b.clone(), info(b))).collect();
        c.keep_blocks(&read, Duration::from_millis(20), false);
        drop(plan);

        now.fetch_add(ms(FOCUSED_TTL) + 1, Ordering::SeqCst);
        let plan = c.blocks(&all, &["block:b".to_owned()]);
        assert_eq!(plan.read, ["block:b"], "only the focused block expired");
        assert_eq!(plan.cached.get("block:a"), Some(&info("block:a")));
        drop(plan);

        now.fetch_add(ms(BLOCK_TTL), Ordering::SeqCst);
        assert_eq!(c.blocks(&all, &[]).read, all, "both expired");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn while_another_process_reads_expired_entries_stand() {
        let dir = temp("lock");
        let now = Arc::new(AtomicU64::new(1_000_000));
        let t = Arc::clone(&now);
        let c = RexCache::new(&dir, None).with_clock(move || t.load(Ordering::SeqCst));
        let a = vec!["block:a".to_owned()];
        drop(c.blocks(&a, &[]));
        c.keep_blocks(
            &HashMap::from([("block:a".to_owned(), info("x"))]),
            Duration::ZERO,
            false,
        );
        now.fetch_add(ms(BLOCK_TTL) + 1, Ordering::SeqCst);
        let first = c.blocks(&a, &[]);
        assert_eq!(first.read, a);
        assert!(first.lock.is_some());
        // A second nav while the first one reads: nothing to read, the old answer.
        let mut both = a.clone();
        both.push("block:new".to_owned());
        let second = c.blocks(&both, &[]);
        assert_eq!(
            second.read,
            ["block:new"],
            "a new block is read all the same"
        );
        assert!(second.lock.is_none());
        assert_eq!(second.cached.get("block:a"), Some(&info("x")));
        drop(first);
        assert!(c.blocks(&a, &[]).lock.is_some(), "released on drop");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_slow_or_failed_read_backs_off_and_a_quick_one_resets() {
        let dir = temp("backoff");
        let now = Arc::new(AtomicU64::new(1_000_000));
        let t = Arc::clone(&now);
        let c = RexCache::new(&dir, None).with_clock(move || t.load(Ordering::SeqCst));
        let none = HashMap::new();
        c.keep_blocks(&none, SLOW, false);
        assert_eq!(c.backoff(), 2);
        c.keep_blocks(&none, Duration::ZERO, true);
        assert_eq!(c.backoff(), 4);
        for _ in 0..10 {
            c.keep_blocks(&none, SLOW * 4, false);
        }
        assert_eq!(c.backoff(), MAX_BACKOFF, "capped");
        // Backed off: an entry stands past its plain time to live.
        c.keep_blocks(
            &HashMap::from([("block:a".to_owned(), info("x"))]),
            SLOW,
            false,
        );
        now.fetch_add(ms(BLOCK_TTL) * 2, Ordering::SeqCst);
        assert!(c.blocks(&["block:a".to_owned()], &[]).read.is_empty());
        c.keep_blocks(&none, Duration::from_millis(10), false);
        assert_eq!(c.backoff(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_listing_stands_for_its_ttl_and_is_forgotten_on_a_change() {
        let dir = temp("listing");
        let now = Arc::new(AtomicU64::new(1_000_000));
        let t = Arc::clone(&now);
        let c = RexCache::new(&dir, None).with_clock(move || t.load(Ordering::SeqCst));
        let args = [
            "window",
            "ls",
            "-s",
            "session:01",
            "--json",
            "--short=false",
        ];
        assert_eq!(c.listing(&args), None);
        c.keep_listing(&args, "{}");
        assert_eq!(c.listing(&args).as_deref(), Some("{}"));
        c.forget_listings();
        assert_eq!(c.listing(&args), None);
        c.keep_listing(&args, "{}");
        now.fetch_add(ms(LISTING_TTL), Ordering::SeqCst);
        assert_eq!(c.listing(&args), None, "expired");
        // Arguments that are not plain ids are never cached.
        c.keep_listing(&["ls", "a/b"], "{}");
        assert_eq!(c.listing(&["ls", "a/b"]), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_server_has_its_own_cache() {
        let base = temp("servers");
        let local = RexCache::new(&base, None);
        let other = local.for_server("devbox");
        assert_ne!(local.dir, other.dir);
        assert_eq!(other, RexCache::new(&base, Some("devbox")));
    }
}
