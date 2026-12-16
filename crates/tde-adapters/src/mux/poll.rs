//! The mux poller: what a surface reads of one multiplexer server again and again
//! (its sessions, windows and panes, and which of them are active), read by one
//! caller at a time, kept for a time to live, and backing off when the server is
//! slow or failing.
//!
//! One implementation, two hosts (ADR "IPC push contract" §7):
//!
//! - **The daemon** keeps one [`MuxPoller`] per multiplexer server and answers every
//!   surface's `get panes` from it, so N surfaces cost about one surface's reads.
//! - **A surface without a daemon** keeps one per server in-process, at the fallback
//!   interval, so its own reads in one tick (the nav's rows and its status bar) are
//!   one read.
//!
//! The poller knows nothing of how a server is read: [`MuxPoller::get`] takes the
//! read as a function, usually [`read_tree`] over a [`Mux`] adapter. The Rex
//! adapter's own reads also go through [`super::rex_poll`], which batches the block
//! reads and shares them on disk between processes; this poller sits above it.
//!
//! - **No overlap.** A read holds the poller's lock. A caller that finds a read
//!   running waits for it and takes its answer.
//! - **Time to live.** An answer stands for the poller's interval; a failed one too,
//!   so a server that is down is not asked again by every caller.
//! - **Back-off.** A failed read doubles the time to live, up to [`MAX_BACKOFF`]
//!   times; a slow one (over [`SLOW`]) up to [`SLOW_BACKOFF`] times, since its answer
//!   is good and a surface following focus should not wait long for the next. A
//!   good, quick read resets it: the poller recovers on its own.
//! - **No invalidation.** A surface's own write (a switch, a new session) shows at
//!   the next read, within the time to live. A command that acts on what it reads
//!   at once reads the multiplexer directly instead.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tde_core::{Item, ItemId};

use super::Mux;
use crate::AdapterError;

/// A read slower than this backs off.
pub const SLOW: Duration = Duration::from_millis(500);

/// The most the back-off multiplies the interval by.
pub const MAX_BACKOFF: u32 = 16;

/// The most a slow but good read multiplies the interval by.
pub const SLOW_BACKOFF: u32 = 4;

/// One read of a multiplexer server.
#[derive(Debug, Default)]
pub struct Tree {
    /// Its sessions, windows and panes, as [`crate::Adapter::snapshot`] gives them.
    pub items: Vec<Item>,
    /// The active window of each session and the active pane of each window
    /// ([`Mux::active`]); empty when not asked for.
    pub active: Vec<ItemId>,
    /// What the read skipped past ([`Mux::warnings`]).
    pub warnings: Vec<AdapterError>,
}

/// Read `mux`'s tree: its snapshot, what it skipped, and with `active` which windows
/// and panes are active. A failed active read is a warning: the tree stands.
pub fn read_tree(mux: &dyn Mux, active: bool) -> Result<Tree, AdapterError> {
    let items = mux.snapshot()?;
    let mut warnings = mux.warnings();
    let active = if active {
        mux.active().unwrap_or_else(|e| {
            warnings.push(e);
            Vec::new()
        })
    } else {
        Vec::new()
    };
    Ok(Tree {
        items,
        active,
        warnings,
    })
}

/// What a read gave: the tree, or why there is none.
pub type Answer = Result<Arc<Tree>, Arc<AdapterError>>;

/// The last read of a [`MuxPoller`].
#[derive(Debug, Clone)]
pub struct Polled {
    /// When it finished, seconds since the Unix epoch.
    pub at: i64,
    /// What it gave.
    pub answer: Answer,
    /// When it started: a read that started after a change saw it.
    started: Instant,
    /// When it finished, for its time to live.
    done: Instant,
    /// Whether this call read it, or took an answer read before.
    pub fresh: bool,
}

/// The poller of one multiplexer server. Cheap to share: callers hold it behind an
/// [`Arc`] or a `static`.
#[derive(Debug)]
pub struct MuxPoller {
    every: Duration,
    /// Held across a read, so reads never overlap.
    reading: Mutex<()>,
    /// Held only to look at or store an answer, never across a read: so
    /// [`MuxPoller::last`] and [`MuxPoller::age`] answer while a read runs.
    state: Mutex<State>,
}

#[derive(Debug)]
struct State {
    last: Option<Polled>,
    /// The time to live is `every` times this: 1, doubled per slow or failed read.
    backoff: u32,
}

impl MuxPoller {
    /// A poller whose answers stand for `every`.
    pub const fn new(every: Duration) -> Self {
        Self {
            every,
            reading: Mutex::new(()),
            state: Mutex::new(State {
                last: None,
                backoff: 1,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The last answer if it is younger than its time to live; else `read` it now.
    /// One caller reads at a time; the others wait and take its answer.
    pub fn get(&self, read: impl FnOnce() -> Result<Tree, AdapterError>) -> Polled {
        let _reading = self.reading.lock().unwrap_or_else(PoisonError::into_inner);
        // A read that ran while this caller waited is its answer.
        if let Some(last) = self.current() {
            return last;
        }
        self.read_now(read)
    }

    /// The last answer if its read started at or after `since` (a change an event
    /// source reported then), whatever its time to live; else `read` it now. One
    /// caller reads at a time, as with [`MuxPoller::get`].
    pub fn get_after(
        &self,
        since: Instant,
        read: impl FnOnce() -> Result<Tree, AdapterError>,
    ) -> Polled {
        let _reading = self.reading.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(last) = self.lock().last.as_ref().filter(|l| l.started >= since) {
            return Polled {
                fresh: false,
                ..last.clone()
            };
        }
        self.read_now(read)
    }

    /// Read now; the caller holds `reading`.
    fn read_now(&self, read: impl FnOnce() -> Result<Tree, AdapterError>) -> Polled {
        let started = Instant::now();
        let answer = read().map(Arc::new).map_err(Arc::new);
        let took = started.elapsed();
        let mut state = self.lock();
        state.backoff = if answer.is_err() {
            state.backoff.saturating_mul(2).min(MAX_BACKOFF)
        } else if took > SLOW {
            state.backoff.saturating_mul(2).min(SLOW_BACKOFF)
        } else {
            1
        };
        let polled = Polled {
            at: unix_now(),
            answer,
            started,
            done: Instant::now(),
            fresh: true,
        };
        state.last = Some(polled.clone());
        polled
    }

    /// The last answer if it is younger than its time to live.
    fn current(&self) -> Option<Polled> {
        let state = self.lock();
        let ttl = self.every.saturating_mul(state.backoff);
        state
            .last
            .as_ref()
            .filter(|last| last.done.elapsed() < ttl)
            .map(|last| Polled {
                fresh: false,
                ..last.clone()
            })
    }

    /// The last answer, however old, without reading or waiting for a read.
    pub fn last(&self) -> Option<Polled> {
        self.lock().last.clone().map(|mut p| {
            p.fresh = false;
            p
        })
    }

    /// How long ago the last read finished; `None` before the first.
    pub fn age(&self) -> Option<Duration> {
        self.lock().last.as_ref().map(|p| p.done.elapsed())
    }

    /// The back-off now: the time to live is the interval times this.
    pub fn backoff(&self) -> u32 {
        self.lock().backoff
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn failed() -> AdapterError {
        AdapterError::Failed {
            program: "tmux".into(),
            code: Some(1),
            stderr: "lost server".into(),
        }
    }

    #[test]
    fn an_answer_stands_for_the_interval() {
        let poller = MuxPoller::new(Duration::from_secs(60));
        let reads = AtomicUsize::new(0);
        let read = || {
            reads.fetch_add(1, Ordering::SeqCst);
            Ok(Tree::default())
        };
        assert!(poller.get(read).fresh);
        for _ in 0..10 {
            assert!(!poller.get(read).fresh);
        }
        assert_eq!(reads.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn an_expired_answer_is_read_again() {
        let poller = MuxPoller::new(Duration::from_millis(20));
        let reads = AtomicUsize::new(0);
        let read = || {
            reads.fetch_add(1, Ordering::SeqCst);
            Ok(Tree::default())
        };
        poller.get(read);
        std::thread::sleep(Duration::from_millis(40));
        assert!(poller.get(read).fresh);
        assert_eq!(reads.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn callers_at_once_share_one_read() {
        let poller = MuxPoller::new(Duration::from_secs(60));
        let reads = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..20 {
                s.spawn(|| {
                    poller.get(|| {
                        reads.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(50));
                        Ok(Tree::default())
                    })
                });
            }
        });
        assert_eq!(reads.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_last_answer_is_had_without_waiting_for_a_read() {
        let poller = MuxPoller::new(Duration::ZERO);
        poller.get(|| Ok(Tree::default()));
        std::thread::scope(|s| {
            s.spawn(|| {
                poller.get(|| {
                    std::thread::sleep(Duration::from_millis(500));
                    Ok(Tree::default())
                })
            });
            std::thread::sleep(Duration::from_millis(50));
            let started = Instant::now();
            assert!(poller.last().is_some());
            assert!(poller.age().is_some());
            assert!(started.elapsed() < Duration::from_millis(200));
        });
    }

    #[test]
    fn a_change_is_read_past_the_time_to_live_once() {
        let poller = MuxPoller::new(Duration::from_secs(60));
        let reads = AtomicUsize::new(0);
        let read = || {
            reads.fetch_add(1, Ordering::SeqCst);
            Ok(Tree::default())
        };
        poller.get(read);
        let changed = Instant::now();
        assert!(poller.get_after(changed, read).fresh, "read past the TTL");
        assert!(!poller.get_after(changed, read).fresh, "that read saw it");
        assert_eq!(reads.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_failing_server_backs_off_and_recovers() {
        let poller = MuxPoller::new(Duration::ZERO);
        for want in [2, 4, 8, 16, 16] {
            let p = poller.get(|| Err(failed()));
            assert!(p.answer.is_err());
            assert_eq!(poller.backoff(), want);
        }
        // The interval is zero, so every get reads: a good read resets the back-off.
        let p = poller.get(|| Ok(Tree::default()));
        assert!(p.answer.is_ok());
        assert_eq!(poller.backoff(), 1);
    }

    #[test]
    fn a_failure_is_answered_from_the_cache_until_it_expires() {
        let poller = MuxPoller::new(Duration::from_secs(60));
        let reads = AtomicUsize::new(0);
        let read = || {
            reads.fetch_add(1, Ordering::SeqCst);
            Err(failed())
        };
        for _ in 0..5 {
            let p = poller.get(read);
            assert!(
                p.answer
                    .is_err_and(|e| e.to_string().contains("lost server"))
            );
        }
        assert_eq!(reads.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_slow_read_backs_off_at_most_four_times() {
        let poller = MuxPoller::new(Duration::ZERO);
        let slow = || {
            std::thread::sleep(SLOW + Duration::from_millis(20));
            Ok(Tree::default())
        };
        for want in [2, 4, 4] {
            poller.get(slow);
            assert_eq!(poller.backoff(), want);
        }
        // After failures, a slow but good read comes back down to the slow cap.
        for _ in 0..4 {
            poller.get(|| Err(failed()));
        }
        assert_eq!(poller.backoff(), MAX_BACKOFF);
        poller.get(slow);
        assert_eq!(poller.backoff(), SLOW_BACKOFF);
    }
}
