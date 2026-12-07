//! The poller's disk cache: what a Rex server last answered, shared by every tde
//! process on this machine, with times to live, a back-off, and locks so that one
//! process reads what the others then share.
//!
//! In its directory (one per server, `0700`; files `0600`, since they hold cwds and
//! titles):
//!
//! - `listings/<hash>.json`: what a listing (`ls`, `window ls`) printed, and when;
//! - `blocks.json`: each terminal block's `process` and `title` answers, and when;
//! - `health.json`: the back-off, and the last failure;
//! - `listings.lock`, `blocks.lock`: advisory locks ([`tde_core::lock`]). The
//!   kernel drops them when their process ends, crash included, so none goes stale
//!   and none is ever deleted.
//!
//! Every read and write is best effort: a cache that cannot be read or written
//! reads Rex, as with no cache.

use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

const BLOCKS: &str = "blocks.json";
const HEALTH: &str = "health.json";
const LISTINGS: &str = "listings";
const BLOCKS_LOCK: &str = "blocks.lock";
const LISTINGS_LOCK: &str = "listings.lock";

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
}

impl Entry {
    fn info(&self) -> BlockInfo {
        BlockInfo {
            process: self.process.clone(),
            title: self.title.clone(),
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Blocks {
    #[serde(default)]
    blocks: HashMap<String, Entry>,
}

/// How Rex has been answering: the back-off, and the last failure.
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

#[derive(Debug, Serialize, Deserialize)]
struct Listing {
    at: u64,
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
/// beside it, then renamed.
fn write_whole(path: &Path, bytes: &[u8]) {
    use std::io::Write as _;
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let Some(dir) = path.parent() else {
        return;
    };
    if private_dir(dir).is_err() {
        return;
    }
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = dir.join(format!(".tmp-{}-{seq}", std::process::id()));
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    let written = open.open(&tmp).and_then(|mut f| f.write_all(bytes));
    if written.is_err() || std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

fn read_json<T: serde::de::DeserializeOwned + Default>(path: &Path) -> T {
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

    fn health(&self) -> Health {
        read_json(&self.dir.join(HEALTH))
    }

    /// The back-off now: 1 when Rex answers quickly.
    #[cfg(test)]
    pub(crate) fn backoff(&self) -> u32 {
        self.health().backoff.max(1)
    }

    /// Record how a read of Rex went: one that took `took` and `failed` (with
    /// `error`) or not sets the back-off. A quick success resets it.
    pub(crate) fn record(&self, took: Duration, error: Option<String>) {
        let mut h = self.health();
        if error.is_some() || took >= SLOW {
            h.backoff = (h.backoff.max(1) * 2).min(MAX_BACKOFF);
        } else {
            h.backoff = 1;
        }
        if error.is_some() {
            h.failed_at = Some(self.now());
            h.error = error;
        } else {
            h.failed_at = None;
            h.error = None;
        }
        write_json(&self.dir.join(HEALTH), &h);
    }

    /// Rex's last error, while Rex is left alone after it: for `ttl` times the
    /// back-off (at most `cap`) since the failure. Nothing is read meanwhile.
    pub(crate) fn quiet(&self, ttl: Duration, cap: u32) -> Option<String> {
        let h = self.health();
        let at = h.failed_at?;
        (self.now().saturating_sub(at) < ms(ttl) * h.factor(cap))
            .then(|| h.error.unwrap_or_else(|| "rex failed".to_owned()))
    }

    /// The listing `rex <args>` printed: [`Cached::Fresh`] within [`LISTING_TTL`]
    /// times the back-off (at most `cap`).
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
        let ttl = ms(LISTING_TTL) * self.health().factor(cap);
        if self.now().saturating_sub(l.at) < ttl {
            Cached::Fresh(l.out)
        } else {
            Cached::Stale(Some(l.out))
        }
    }

    /// Keep what `rex <args>` printed.
    pub(crate) fn keep_listing(&self, args: &[&str], out: &str) {
        let Some(name) = listing_name(args) else {
            return;
        };
        let l = Listing {
            at: self.now(),
            out: out.to_owned(),
        };
        write_json(&self.dir.join(LISTINGS).join(name), &l);
    }

    /// Forget every listing: the server changed.
    pub(crate) fn forget_listings(&self) {
        let _ = std::fs::remove_dir_all(self.dir.join(LISTINGS));
    }

    /// Which of `blocks` have a fresh answer, an expired one, or none. An answer
    /// stands for [`BLOCK_TTL`] ([`FOCUSED_TTL`] for one in `focused`), times the
    /// back-off.
    pub(crate) fn plan(&self, blocks: &[String], focused: &[String]) -> Plan {
        let file: Blocks = read_json(&self.dir.join(BLOCKS));
        let now = self.now();
        let factor = self.health().factor(MAX_BACKOFF);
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
            if now.saturating_sub(e.at) < ms(ttl) * factor {
                plan.fresh.insert(b.clone(), e.info());
            } else {
                plan.stale.insert(b.clone(), e.info());
            }
        }
        plan
    }

    /// Keep what a block read answered.
    pub(crate) fn keep_blocks(&self, read: &HashMap<String, BlockInfo>) {
        let path = self.dir.join(BLOCKS);
        let mut file: Blocks = read_json(&path);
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
        write_json(&path, &file);
    }

    fn lock(&self, name: &str, wait: Duration) -> Result<Lock, ()> {
        if private_dir(&self.dir).is_err() {
            return Ok(Lock { _held: None });
        }
        match tde_core::lock::take_at(&self.dir.join(name), wait) {
            Ok(f) => Ok(Lock { _held: Some(f) }),
            Err(LockError::Busy) => Err(()),
            // No lock to share: read as if alone.
            Err(LockError::Io(_)) => Ok(Lock { _held: None }),
        }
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

    #[cfg(test)]
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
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
        }
    }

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
        c.record(SLOW, None);
        assert_eq!(c.backoff(), 2);
        assert_eq!(
            c.quiet(LISTING_TTL, MAX_BACKOFF),
            None,
            "slow is not failed"
        );
        c.record(Duration::ZERO, Some("rex: no server".to_owned()));
        assert_eq!(c.backoff(), 4);
        assert_eq!(
            c.quiet(LISTING_TTL, MAX_BACKOFF).as_deref(),
            Some("rex: no server")
        );
        now.fetch_add(ms(LISTING_TTL) * 4, Ordering::SeqCst);
        assert_eq!(c.quiet(LISTING_TTL, MAX_BACKOFF), None, "quiet for 4x");
        for _ in 0..10 {
            c.record(SLOW * 4, None);
        }
        assert_eq!(c.backoff(), MAX_BACKOFF, "capped");
        // Backed off: an entry stands past its plain time to live.
        c.keep_blocks(&HashMap::from([("block:a".to_owned(), info("x"))]));
        now.fetch_add(ms(BLOCK_TTL) * 2, Ordering::SeqCst);
        assert!(c.plan(&["block:a".to_owned()], &[]).done());
        c.record(Duration::from_millis(10), None);
        assert_eq!(c.backoff(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_listing_is_fresh_for_its_ttl_and_forgotten_on_a_change() {
        let dir = temp("listing");
        let (c, now) = clocked(&dir);
        let args = [
            "window",
            "ls",
            "-s",
            "session:01",
            "--json",
            "--short=false",
        ];
        assert_eq!(c.listing(&args, MAX_BACKOFF), Cached::Stale(None));
        c.keep_listing(&args, "{}");
        assert_eq!(
            c.listing(&args, MAX_BACKOFF),
            Cached::Fresh("{}".to_owned())
        );
        c.forget_listings();
        assert_eq!(c.listing(&args, MAX_BACKOFF), Cached::Stale(None));
        c.keep_listing(&args, "{}");
        now.fetch_add(ms(LISTING_TTL), Ordering::SeqCst);
        assert_eq!(
            c.listing(&args, MAX_BACKOFF),
            Cached::Stale(Some("{}".to_owned()))
        );
        // Arguments that are not plain ids are never cached.
        c.keep_listing(&["ls", "a/b"], "{}");
        assert_eq!(c.listing(&["ls", "a/b"], MAX_BACKOFF), Cached::Stale(None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_focus_read_caps_the_back_off() {
        let dir = temp("focus");
        let (c, now) = clocked(&dir);
        for _ in 0..5 {
            c.record(SLOW, None);
        }
        assert_eq!(c.backoff(), MAX_BACKOFF);
        let args = [
            "window",
            "ls",
            "-s",
            "session:01",
            "--json",
            "--short=false",
        ];
        c.keep_listing(&args, "{}");
        now.fetch_add(ms(LISTING_TTL) * u64::from(FOCUS_BACKOFF), Ordering::SeqCst);
        assert!(matches!(c.listing(&args, MAX_BACKOFF), Cached::Fresh(_)));
        assert!(matches!(c.listing(&args, FOCUS_BACKOFF), Cached::Stale(_)));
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
