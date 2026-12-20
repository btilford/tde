//! The poller's disk cache: what a Rex server last answered, shared by every tde
//! process on this machine, with times to live, a back-off, and locks so that one
//! process reads what the others then share.
//!
//! In its directory (one per server, `0700`; files `0600`, since they hold cwds and
//! titles):
//!
//! - `listings/<hash>.json`: what a listing (`ls`, `window ls`) printed, when its
//!   read started, and the change it was read after;
//! - `blocks.json`: each terminal block's `process` and `title` answers, and when;
//! - `health-listings.json`, `health-blocks.json`: the back-off and the last failure
//!   of each kind of read. They are kept apart, so a block that cannot answer never
//!   fails a listing, and a slow block read never stretches the listings;
//! - `changes.json`: a counter [`RexCache::changed`] bumps. A listing read that
//!   started before a change is not kept;
//! - `listings.lock`, `blocks.lock`: held while a read runs, so one process reads;
//! - `<file>.lock`: held while that file is read, changed and rewritten, so
//!   processes do not lose each other's updates.
//!
//! The locks are advisory ([`tde_core::lock`]): the kernel drops them when their
//! process ends, crash included, so none goes stale and none is ever deleted.
//!
//! Every read and write is best effort: a cache that cannot be read or written
//! reads Rex, as with no cache. An answer stamped later than now (the clock went
//! back) counts as expired.

use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tde_core::lock::LockError;
use tde_core::paths::fnv1a;

use super::BlockInfo;

/// How long a listing (`rex ls`, `rex window ls`) stands.
pub(crate) const LISTING_TTL: Duration = Duration::from_secs(1);

/// How long a terminal block's process and title stand.
pub(crate) const BLOCK_TTL: Duration = Duration::from_secs(10);

/// How long the focused block's stand: the block the user is typing in changes
/// program and title more often than the others.
pub(crate) const FOCUSED_TTL: Duration = Duration::from_secs(2);

/// A read that takes longer than this backs off.
pub(crate) const SLOW: Duration = Duration::from_millis(500);

/// The most the back-off multiplies a time to live by.
pub(crate) const MAX_BACKOFF: u32 = 16;

/// The most it multiplies the focus read's by: focus moving in the Rex app must
/// show within a few seconds, slow Rex or not.
pub(crate) const FOCUS_BACKOFF: u32 = 2;

/// How long a process with nothing cached waits for another one's read, before
/// it reads for itself.
pub(crate) const LOCK_WAIT: Duration = Duration::from_secs(3);

/// How long an update of a cache file waits for another process's. Updates take
/// milliseconds, so one held this long belongs to a stuck process.
const UPDATE_WAIT: Duration = Duration::from_secs(1);

const BLOCKS: &str = "blocks.json";
const CHANGES: &str = "changes.json";
const LISTINGS: &str = "listings";
const BLOCKS_LOCK: &str = "blocks.lock";
const LISTINGS_LOCK: &str = "listings.lock";
/// The prefix of a forgotten listings directory, until it is removed.
const GONE: &str = ".gone-";

/// The time now, in milliseconds since the Unix epoch.
type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

fn system_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

pub(crate) fn ms(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// Whether something stamped `at` is younger than `ttl` milliseconds at `now`. A
/// stamp later than now (the clock went back) is not: its age is unknown.
const fn within(now: u64, at: u64, ttl: u64) -> bool {
    at <= now && now - at < ttl
}

/// A name no other process or thread picks: std seeds [`RandomState`] from the
/// operating system's randomness.
///
/// [`RandomState`]: std::collections::hash_map::RandomState
fn unique() -> String {
    use std::hash::BuildHasher as _;
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let r = std::collections::hash_map::RandomState::new().hash_one(seq);
    format!("{r:016x}")
}

/// tde's cache directory for Rex ([`tde_core::paths::cache_dir`]`/rex`).
pub(crate) fn default_dir() -> Option<PathBuf> {
    tde_core::paths::cache_dir().map(|d| d.join("rex"))
}

/// One block's entry: what Rex's `process` and `title` answered, and when.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    at: u64,
    #[serde(default)]
    process: Option<serde_json::Value>,
    #[serde(default)]
    title: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    started: Option<i64>,
}

impl Entry {
    fn info(&self) -> BlockInfo {
        BlockInfo {
            process: self.process.clone(),
            title: self.title.clone(),
            started: self.started,
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Blocks {
    #[serde(default)]
    blocks: HashMap<String, Entry>,
}

/// Which kind of read a back-off is for. Each has its own, so neither fails nor
/// stretches the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reads {
    /// `rex ls`, `rex window ls`.
    Listings,
    /// Terminal blocks' `process` and `title`.
    Blocks,
}

impl Reads {
    const fn file(self) -> &'static str {
        match self {
            Self::Listings => "health-listings.json",
            Self::Blocks => "health-blocks.json",
        }
    }
}

/// How Rex has been answering one kind of read: the back-off, and the last
/// failure.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Health {
    #[serde(default)]
    backoff: u32,
    #[serde(default)]
    failed_at: Option<u64>,
    #[serde(default)]
    error: Option<String>,
}

impl Health {
    /// How many times a time to live is multiplied, at most `cap`.
    fn factor(&self, cap: u32) -> u64 {
        u64::from(self.backoff.clamp(1, cap.max(1)))
    }
}

/// How many times the server changed.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Changes {
    #[serde(default)]
    generation: u64,
}

#[derive(Debug, Serialize, Deserialize)]
struct Listing {
    /// When its read started.
    at: u64,
    /// The change it was read after: a listing of an earlier one is gone.
    #[serde(default)]
    generation: u64,
    out: String,
}

/// A listing as the cache has it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Cached {
    /// Within its time to live.
    Fresh(String),
    /// Expired, or none (`None`).
    Stale(Option<String>),
}

/// When a listing read started, and after which change: taken by
/// [`RexCache::since`] before `rex` runs, given to [`RexCache::keep_listing`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Since {
    at: u64,
    generation: u64,
}

/// A lock this process holds while it reads; released on drop. `None` inside: the
/// lock file could not be opened, so this process reads as if alone.
#[derive(Debug)]
pub(crate) struct Lock {
    _held: Option<File>,
}

/// What [`RexCache::plan`] found of some blocks.
#[derive(Debug, Default)]
pub(crate) struct Plan {
    /// Answers within their time to live, by block id.
    pub(crate) fresh: HashMap<String, BlockInfo>,
    /// Expired answers, by block id: shown while another process reads them.
    pub(crate) stale: HashMap<String, BlockInfo>,
    /// Blocks with no answer yet, in the order given.
    pub(crate) new: Vec<String>,
}

impl Plan {
    /// Whether nothing needs reading.
    pub(crate) fn done(&self) -> bool {
        self.stale.is_empty() && self.new.is_empty()
    }
}

/// The cache of one Rex server's reads, in its own directory.
#[derive(Clone)]
pub struct RexCache {
    dir: PathBuf,
    clock: Clock,
    /// Why a lock could not be had at all, since [`RexCache::take_unshared`] last
    /// asked: this process then reads without sharing.
    unshared: Arc<std::sync::Mutex<Option<String>>>,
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

/// A name for `server` safe in a path: `local` for this machine's server, unless
/// `$REX_SERVER` picks another, else a hash of its label or address.
fn server_key(server: Option<&str>) -> String {
    let named = std::env::var("REX_SERVER").ok().filter(|s| !s.is_empty());
    match server.map(str::to_owned).or(named) {
        None => "local".to_owned(),
        Some(s) => format!("s{:016x}", fnv1a(s.as_bytes())),
    }
}

/// A file name for a listing's arguments, when they are plain enough to be one:
/// Rex ids and flags only.
fn listing_name(args: &[&str]) -> Option<String> {
    let joined = args.join(" ");
    joined
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || " -_:=.".contains(c))
        .then(|| format!("{:016x}.json", fnv1a(joined.as_bytes())))
}

/// Create `dir` and its parents, private to this user.
fn private_dir(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
}

/// Write `bytes` to `path` whole, private to this user: to a temporary file
/// beside it with a random name, then renamed.
fn write_whole(path: &Path, bytes: &[u8]) {
    use std::io::Write as _;
    let Some(dir) = path.parent() else {
        return;
    };
    if private_dir(dir).is_err() {
        return;
    }
    let tmp = dir.join(format!(".tmp-{}", unique()));
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    let written = open.open(&tmp).and_then(|mut f| f.write_all(bytes));
    if written.is_err() || std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

fn read_json<T: DeserializeOwned + Default>(path: &Path) -> T {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn write_json<T: Serialize>(path: &Path, value: &T) {
    if let Ok(bytes) = serde_json::to_vec(value) {
        write_whole(path, &bytes);
    }
}

impl RexCache {
    /// The cache under `base` for `server` (`None`: this machine's own).
    pub fn new(base: &Path, server: Option<&str>) -> Self {
        Self {
            dir: base.join(server_key(server)),
            clock: Arc::new(system_now),
            unshared: Arc::default(),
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
            unshared: Arc::default(),
        }
    }

    fn now(&self) -> u64 {
        (self.clock)()
    }

    fn health(&self, reads: Reads) -> Health {
        read_json(&self.dir.join(reads.file()))
    }

    fn generation(&self) -> u64 {
        read_json::<Changes>(&self.dir.join(CHANGES)).generation
    }

    /// Read, change and rewrite the JSON file `name` under its own lock, so that
    /// processes updating it at once do not lose each other's updates. `false`:
    /// another process held the lock for all of [`UPDATE_WAIT`], and nothing was
    /// changed.
    fn update<T>(&self, name: &str, change: impl FnOnce(&mut T)) -> bool
    where
        T: DeserializeOwned + Default + Serialize,
    {
        let Ok(_lock) = self.lock(&format!("{name}.lock"), UPDATE_WAIT) else {
            return false;
        };
        let path = self.dir.join(name);
        let mut value: T = read_json(&path);
        change(&mut value);
        write_json(&path, &value);
        true
    }

    /// The back-off of `reads` now: 1 when Rex answers them quickly.
    #[cfg(test)]
    pub(crate) fn backoff(&self, reads: Reads) -> u32 {
        self.health(reads).backoff.max(1)
    }

    /// Record how a read of `reads` went: one that took `took` and `failed` (with
    /// `error`) or not sets their back-off. A quick success resets it.
    pub(crate) fn record(&self, reads: Reads, took: Duration, error: Option<String>) {
        let now = self.now();
        self.update(reads.file(), |h: &mut Health| {
            if error.is_some() || took >= SLOW {
                h.backoff = (h.backoff.max(1) * 2).min(MAX_BACKOFF);
            } else {
                h.backoff = 1;
            }
            if error.is_some() {
                h.failed_at = Some(now);
                h.error = error;
            } else {
                h.failed_at = None;
                h.error = None;
            }
        });
    }

    /// Rex's last error at `reads`, while they are left alone after it: for `ttl`
    /// times their back-off (at most `cap`) since the failure. Nothing is read
    /// meanwhile.
    pub(crate) fn quiet(&self, reads: Reads, ttl: Duration, cap: u32) -> Option<String> {
        let h = self.health(reads);
        let at = h.failed_at?;
        within(self.now(), at, ms(ttl) * h.factor(cap))
            .then(|| h.error.unwrap_or_else(|| "rex failed".to_owned()))
    }

    /// The listing `rex <args>` printed: [`Cached::Fresh`] within [`LISTING_TTL`]
    /// times the listings' back-off (at most `cap`). One read before the last
    /// change is none.
    pub(crate) fn listing(&self, args: &[&str], cap: u32) -> Cached {
        let Some(name) = listing_name(args) else {
            return Cached::Stale(None);
        };
        let Ok(bytes) = std::fs::read(self.dir.join(LISTINGS).join(name)) else {
            return Cached::Stale(None);
        };
        let Ok(l) = serde_json::from_slice::<Listing>(&bytes) else {
            return Cached::Stale(None);
        };
        if l.generation != self.generation() {
            return Cached::Stale(None);
        }
        let ttl = ms(LISTING_TTL) * self.health(Reads::Listings).factor(cap);
        if within(self.now(), l.at, ttl) {
            Cached::Fresh(l.out)
        } else {
            Cached::Stale(Some(l.out))
        }
    }

    /// Taken just before a listing read runs, for [`RexCache::keep_listing`].
    pub(crate) fn since(&self) -> Since {
        Since {
            at: self.now(),
            generation: self.generation(),
        }
    }

    /// Keep what `rex <args>` printed, in a read that started at `since`: stamped
    /// with when it started, and dropped if the server changed meanwhile.
    pub(crate) fn keep_listing(&self, args: &[&str], out: &str, since: Since) {
        let Some(name) = listing_name(args) else {
            return;
        };
        // Under the changes lock, so a change cannot land between the check and
        // the write.
        let _ = self.update(CHANGES, |c: &mut Changes| {
            if c.generation != since.generation {
                return;
            }
            let l = Listing {
                at: since.at,
                generation: since.generation,
                out: out.to_owned(),
            };
            write_json(&self.dir.join(LISTINGS).join(&name), &l);
        });
    }

    /// The server changed: every listing is out of date, and so is every listing
    /// read now running.
    pub(crate) fn changed(&self) {
        let bump = |c: &mut Changes| c.generation = c.generation.wrapping_add(1);
        if !self.update(CHANGES, bump) {
            // Held by a stuck process: a change must not be missed.
            let path = self.dir.join(CHANGES);
            let mut c: Changes = read_json(&path);
            bump(&mut c);
            write_json(&path, &c);
        }
        self.forget_listings();
    }

    /// Remove the listings, which [`RexCache::changed`] has already made stale.
    /// The directory is renamed away first, so a listing kept meanwhile starts a
    /// new one rather than racing the removal; what cannot be removed now is
    /// removed on a later change.
    fn forget_listings(&self) {
        let gone = self.dir.join(format!("{GONE}{}", unique()));
        let _ = std::fs::rename(self.dir.join(LISTINGS), &gone);
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for e in entries.flatten() {
            if e.file_name().to_string_lossy().starts_with(GONE) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }

    /// Which of `blocks` have a fresh answer, an expired one, or none. An answer
    /// stands for [`BLOCK_TTL`] ([`FOCUSED_TTL`] for one in `focused`), times the
    /// block reads' back-off.
    pub(crate) fn plan(&self, blocks: &[String], focused: &[String]) -> Plan {
        let file: Blocks = read_json(&self.dir.join(BLOCKS));
        let now = self.now();
        let factor = self.health(Reads::Blocks).factor(MAX_BACKOFF);
        let mut plan = Plan::default();
        for b in blocks {
            let Some(e) = file.blocks.get(b) else {
                plan.new.push(b.clone());
                continue;
            };
            let ttl = if focused.contains(b) {
                FOCUSED_TTL
            } else {
                BLOCK_TTL
            };
            if within(now, e.at, ms(ttl) * factor) {
                plan.fresh.insert(b.clone(), e.info());
            } else {
                plan.stale.insert(b.clone(), e.info());
            }
        }
        plan
    }

    /// Drop the answers of `ids`, whose process, title or directory changed: the
    /// next read asks Rex for them again.
    pub(crate) fn forget_blocks(&self, ids: &[&str]) {
        let forget = |file: &mut Blocks| {
            for id in ids {
                file.blocks.remove(*id);
            }
        };
        if !self.update(BLOCKS, |f: &mut Blocks| forget(f)) {
            // Held by a stuck process: a change must not be missed.
            let path = self.dir.join(BLOCKS);
            let mut file: Blocks = read_json(&path);
            forget(&mut file);
            write_json(&path, &file);
        }
    }

    /// Keep what a block read answered.
    pub(crate) fn keep_blocks(&self, read: &HashMap<String, BlockInfo>) {
        let now = self.now();
        let _ = self.update(BLOCKS, |file: &mut Blocks| {
            for (b, info) in read {
                file.blocks.insert(
                    b.clone(),
                    Entry {
                        at: now,
                        process: info.process.clone(),
                        title: info.title.clone(),
                        started: info.started,
                    },
                );
            }
            // Blocks long gone (closed, or in a session that ended) are dropped.
            let keep = ms(BLOCK_TTL) * u64::from(MAX_BACKOFF) * 2;
            file.blocks.retain(|_, e| within(now, e.at, keep));
        });
    }

    /// The lock in the file `name`, waiting up to `wait`. `Err`: another process
    /// held it all along. A lock that cannot be had at all (the directory cannot
    /// be written) is an empty one, and noted for [`RexCache::take_unshared`].
    fn lock(&self, name: &str, wait: Duration) -> Result<Lock, ()> {
        let failed = match private_dir(&self.dir) {
            Err(e) => e,
            Ok(()) => match tde_core::lock::take_at(&self.dir.join(name), wait) {
                Ok(f) => return Ok(Lock { _held: Some(f) }),
                Err(LockError::Busy) => return Err(()),
                Err(LockError::Io(e)) => e,
            },
        };
        self.unshared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_or_insert_with(|| failed.to_string());
        Ok(Lock { _held: None })
    }

    /// The block-read lock, waiting up to `wait`; `None` while another process
    /// holds it.
    pub(crate) fn lock_blocks(&self, wait: Duration) -> Option<Lock> {
        self.lock(BLOCKS_LOCK, wait).ok()
    }

    /// The listing-read lock, waiting up to `wait`; `None` while another process
    /// holds it.
    pub(crate) fn lock_listings(&self, wait: Duration) -> Option<Lock> {
        self.lock(LISTINGS_LOCK, wait).ok()
    }

    /// Why this process has read without sharing since it was last asked, if it
    /// has: a lock that could not be had at all.
    pub(crate) fn take_unshared(&self) -> Option<String> {
        self.unshared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    #[cfg(test)]
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tde-rexcache-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn clocked(dir: &Path) -> (RexCache, Arc<AtomicU64>) {
        let now = Arc::new(AtomicU64::new(1_000_000));
        let t = Arc::clone(&now);
        let c = RexCache::new(dir, None).with_clock(move || t.load(Ordering::SeqCst));
        (c, now)
    }

    fn info(title: &str) -> BlockInfo {
        BlockInfo {
            process: Some(serde_json::json!({"foreground": {"name": "sh"}})),
            title: Some(serde_json::json!({ "title": title })),
            started: None,
        }
    }

    const ARGS: [&str; 6] = [
        "window",
        "ls",
        "-s",
        "session:01",
        "--json",
        "--short=false",
    ];

    #[test]
    fn a_block_is_fresh_until_its_ttl_and_the_focused_one_sooner() {
        let dir = temp("ttl");
        let (c, now) = clocked(&dir);
        let all = vec!["block:a".to_owned(), "block:b".to_owned()];
        assert_eq!(c.plan(&all, &[]).new, all, "nothing cached yet");
        c.keep_blocks(&all.iter().map(|b| (b.clone(), info(b))).collect());
        assert!(c.plan(&all, &[]).done());
        now.fetch_add(ms(FOCUSED_TTL), Ordering::SeqCst);
        let plan = c.plan(&all, &["block:b".to_owned()]);
        assert_eq!(plan.stale.keys().collect::<Vec<_>>(), ["block:b"]);
        assert_eq!(plan.fresh.get("block:a"), Some(&info("block:a")));
        now.fetch_add(ms(BLOCK_TTL), Ordering::SeqCst);
        assert_eq!(c.plan(&all, &[]).stale.len(), 2, "both expired");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_slow_or_failed_read_backs_off_and_a_quick_one_resets() {
        let dir = temp("backoff");
        let (c, now) = clocked(&dir);
        let r = Reads::Blocks;
        c.record(r, SLOW, None);
        assert_eq!(c.backoff(r), 2);
        assert_eq!(
            c.quiet(r, FOCUSED_TTL, MAX_BACKOFF),
            None,
            "slow is not failed"
        );
        c.record(r, Duration::ZERO, Some("rex: no server".to_owned()));
        assert_eq!(c.backoff(r), 4);
        assert_eq!(
            c.quiet(r, FOCUSED_TTL, MAX_BACKOFF).as_deref(),
            Some("rex: no server")
        );
        now.fetch_add(ms(FOCUSED_TTL) * 4, Ordering::SeqCst);
        assert_eq!(c.quiet(r, FOCUSED_TTL, MAX_BACKOFF), None, "quiet for 4x");
        for _ in 0..10 {
            c.record(r, SLOW * 4, None);
        }
        assert_eq!(c.backoff(r), MAX_BACKOFF, "capped");
        // Backed off: an entry stands past its plain time to live.
        c.keep_blocks(&HashMap::from([("block:a".to_owned(), info("x"))]));
        now.fetch_add(ms(BLOCK_TTL) * 2, Ordering::SeqCst);
        assert!(c.plan(&["block:a".to_owned()], &[]).done());
        c.record(r, Duration::from_millis(10), None);
        assert_eq!(c.backoff(r), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn listings_and_block_reads_back_off_apart() {
        let dir = temp("apart");
        let (c, now) = clocked(&dir);
        // A slow block read, then a quick listing: the block reads stay backed
        // off, the listings do not.
        c.record(Reads::Blocks, SLOW, None);
        c.record(Reads::Listings, Duration::ZERO, None);
        assert_eq!(c.backoff(Reads::Blocks), 2);
        assert_eq!(c.backoff(Reads::Listings), 1);
        c.keep_blocks(&HashMap::from([("block:a".to_owned(), info("x"))]));
        c.keep_listing(&ARGS, "{}", c.since());
        now.fetch_add(ms(BLOCK_TTL) * 3 / 2, Ordering::SeqCst);
        assert!(
            c.plan(&["block:a".to_owned()], &[]).done(),
            "the block's time to live is doubled"
        );
        assert!(
            matches!(c.listing(&ARGS, MAX_BACKOFF), Cached::Stale(Some(_))),
            "the listing's is not"
        );
        // A failed block read leaves the listings alone, and the other way round.
        c.record(Reads::Blocks, Duration::ZERO, Some("no block".to_owned()));
        assert!(c.quiet(Reads::Listings, LISTING_TTL, MAX_BACKOFF).is_none());
        assert!(c.quiet(Reads::Blocks, FOCUSED_TTL, MAX_BACKOFF).is_some());
        c.record(
            Reads::Listings,
            Duration::ZERO,
            Some("no server".to_owned()),
        );
        c.record(Reads::Blocks, Duration::ZERO, None);
        assert!(c.quiet(Reads::Listings, LISTING_TTL, MAX_BACKOFF).is_some());
        assert!(c.quiet(Reads::Blocks, FOCUSED_TTL, MAX_BACKOFF).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_listing_is_fresh_for_its_ttl_and_forgotten_on_a_change() {
        let dir = temp("listing");
        let (c, now) = clocked(&dir);
        assert_eq!(c.listing(&ARGS, MAX_BACKOFF), Cached::Stale(None));
        c.keep_listing(&ARGS, "{}", c.since());
        assert_eq!(
            c.listing(&ARGS, MAX_BACKOFF),
            Cached::Fresh("{}".to_owned())
        );
        c.changed();
        assert_eq!(c.listing(&ARGS, MAX_BACKOFF), Cached::Stale(None));
        c.keep_listing(&ARGS, "{}", c.since());
        now.fetch_add(ms(LISTING_TTL), Ordering::SeqCst);
        assert_eq!(
            c.listing(&ARGS, MAX_BACKOFF),
            Cached::Stale(Some("{}".to_owned()))
        );
        // Arguments that are not plain ids are never cached.
        c.keep_listing(&["ls", "a/b"], "{}", c.since());
        assert_eq!(c.listing(&["ls", "a/b"], MAX_BACKOFF), Cached::Stale(None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_listing_read_that_started_before_a_change_is_not_kept() {
        let dir = temp("before");
        let (c, now) = clocked(&dir);
        // The read starts, the change happens whole (before and after), then the
        // read finishes.
        let since = c.since();
        c.changed();
        c.changed();
        now.fetch_add(10, Ordering::SeqCst);
        c.keep_listing(&ARGS, "{}", since);
        assert_eq!(c.listing(&ARGS, MAX_BACKOFF), Cached::Stale(None));
        // A listing kept before a change is gone after it, even where its file
        // could not be removed.
        c.keep_listing(&ARGS, "{}", c.since());
        let kept = std::fs::read_dir(c.dir().join(LISTINGS))
            .expect("listings")
            .flatten()
            .next()
            .expect("one listing")
            .path();
        let bytes = std::fs::read(&kept).expect("listing");
        c.changed();
        std::fs::create_dir_all(kept.parent().expect("dir")).expect("dir");
        std::fs::write(&kept, bytes).expect("put back");
        assert_eq!(c.listing(&ARGS, MAX_BACKOFF), Cached::Stale(None));
        assert!(
            !std::fs::read_dir(c.dir())
                .expect("dir")
                .flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with(GONE)),
            "the forgotten listings are removed"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_listing_stands_from_when_its_read_started() {
        let dir = temp("started");
        let (c, now) = clocked(&dir);
        let since = c.since();
        now.fetch_add(ms(LISTING_TTL), Ordering::SeqCst);
        c.keep_listing(&ARGS, "{}", since);
        assert_eq!(
            c.listing(&ARGS, MAX_BACKOFF),
            Cached::Stale(Some("{}".to_owned()))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_answer_from_the_future_is_stale() {
        let dir = temp("future");
        let (c, now) = clocked(&dir);
        c.keep_listing(&ARGS, "{}", c.since());
        c.keep_blocks(&HashMap::from([("block:a".to_owned(), info("x"))]));
        c.record(
            Reads::Listings,
            Duration::ZERO,
            Some("no server".to_owned()),
        );
        // The clock goes back a second.
        now.fetch_sub(1_000, Ordering::SeqCst);
        assert_eq!(
            c.listing(&ARGS, MAX_BACKOFF),
            Cached::Stale(Some("{}".to_owned()))
        );
        assert_eq!(
            c.plan(&["block:a".to_owned()], &[]).stale.len(),
            1,
            "the block is read again"
        );
        assert_eq!(
            c.quiet(Reads::Listings, LISTING_TTL, MAX_BACKOFF),
            None,
            "Rex is asked again"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_focus_read_caps_the_back_off() {
        let dir = temp("focus");
        let (c, now) = clocked(&dir);
        for _ in 0..5 {
            c.record(Reads::Listings, SLOW, None);
        }
        assert_eq!(c.backoff(Reads::Listings), MAX_BACKOFF);
        c.keep_listing(&ARGS, "{}", c.since());
        now.fetch_add(ms(LISTING_TTL) * u64::from(FOCUS_BACKOFF), Ordering::SeqCst);
        assert!(matches!(c.listing(&ARGS, MAX_BACKOFF), Cached::Fresh(_)));
        assert!(matches!(c.listing(&ARGS, FOCUS_BACKOFF), Cached::Stale(_)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn updates_from_many_writers_are_all_kept() {
        let dir = temp("updates");
        let c = RexCache::new(&dir, None).with_clock(|| 1_000_000);
        let writers: Vec<_> = (0..8)
            .map(|w| {
                let c = c.clone();
                std::thread::spawn(move || {
                    for i in 0..10 {
                        let b = format!("block:{w}-{i}");
                        c.keep_blocks(&HashMap::from([(b, info("x"))]));
                        c.changed();
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().expect("writer");
        }
        let file: Blocks = read_json(&c.dir().join(BLOCKS));
        assert_eq!(file.blocks.len(), 80, "no update lost");
        assert_eq!(c.generation(), 80, "no change lost");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_lock_is_one_holders_and_freed_with_it() {
        let dir = temp("lock");
        let c = RexCache::new(&dir, None);
        let held = c.lock_blocks(Duration::ZERO).expect("free");
        assert!(c.lock_blocks(Duration::ZERO).is_none(), "held");
        assert!(c.lock_listings(Duration::ZERO).is_some(), "another lock");
        drop(held);
        assert!(c.lock_blocks(Duration::ZERO).is_some(), "released on drop");
        assert!(
            dir.join("local").join(BLOCKS_LOCK).exists(),
            "never deleted"
        );
        assert_eq!(c.take_unshared(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_lock_that_cannot_be_had_is_noted_once() {
        let dir = temp("unlockable");
        std::fs::create_dir_all(&dir).expect("dir");
        // The cache's base is a file: nothing under it can be created.
        let base = dir.join("file");
        std::fs::write(&base, "").expect("file");
        let c = RexCache::new(&base, None);
        assert!(c.lock_blocks(Duration::ZERO).is_some(), "reads as if alone");
        assert!(c.lock_listings(Duration::ZERO).is_some());
        assert!(c.take_unshared().is_some());
        assert_eq!(c.take_unshared(), None, "taken");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn the_cache_is_private_to_its_user() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = temp("private");
        let c = RexCache::new(&dir, None);
        c.keep_blocks(&HashMap::from([("block:a".to_owned(), info("x"))]));
        let mode = |p: &Path| {
            std::fs::metadata(p)
                .map(|m| m.permissions().mode() & 0o777)
                .ok()
        };
        assert_eq!(mode(c.dir()), Some(0o700));
        assert_eq!(mode(&c.dir().join(BLOCKS)), Some(0o600));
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
