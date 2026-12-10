//! What wakes a surface's loop besides a key and its own timers: the daemon's
//! `changed` lines.
//!
//! A surface process runs one feed thread (in `tde-cli`) that follows the daemon.
//! Each change it hears, and each time the feed comes up or drops, it calls
//! [`Wake::notify`]. A surface's loop holds a [`Listener`]: it waits for a key in
//! short slices ([`Listener::poll`]) so a notification ends the wait at once, and
//! it re-reads what it shows when [`Listener::woke`] says so.
//!
//! The notification carries no data: the surface re-reads through the paths it
//! always had (the daemon's `get`, or its own in-process reads). While the feed is
//! up ([`Wake::live`]) the surface's own re-read timers become a slow safety net
//! ([`SAFETY`]) so a change that was never announced still shows; with no feed
//! they run at their own pace, as they did before the feed existed.

use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use ratatui::crossterm::event;

/// How long a surface follows the daemon without re-reading on its own timer: the
/// longest it can show a stale screen when a change was never announced.
pub const SAFETY: Duration = Duration::from_secs(10);

/// How often a waiting loop looks at its [`Listener`]: the most a notification
/// waits before the loop acts on it.
pub const SLICE: Duration = Duration::from_millis(50);

/// Notifications and whether a feed is up. Shared between the feed thread and every
/// loop of the process.
#[derive(Debug, Default)]
pub struct Wake {
    generation: AtomicU64,
    live: AtomicBool,
}

impl Wake {
    /// A wake with no feed and no notification.
    pub const fn new() -> Self {
        Self {
            generation: AtomicU64::new(0),
            live: AtomicBool::new(false),
        }
    }

    /// This process's wake: the one its feed thread notifies and its loops listen to.
    pub fn process() -> Arc<Self> {
        static PROCESS: OnceLock<Arc<Wake>> = OnceLock::new();
        Arc::clone(PROCESS.get_or_init(|| Arc::new(Self::new())))
    }

    /// Something changed: every listener re-reads.
    pub fn notify(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    /// The feed came up (`true`) or went away (`false`). Either way everything is
    /// re-read: a feed that just came up missed what changed before it, and one that
    /// dropped may have missed the change that dropped it.
    pub fn set_live(&self, live: bool) {
        self.live.store(live, Ordering::SeqCst);
        self.notify();
    }

    /// Whether a feed is up now.
    pub fn live(&self) -> bool {
        self.live.load(Ordering::SeqCst)
    }

    /// How many notifications there have been.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// `timer`, the pace a surface re-reads at on its own, or [`SAFETY`] while a feed
    /// is up, when that is slower.
    pub fn every(&self, timer: Duration) -> Duration {
        if self.live() {
            timer.max(SAFETY)
        } else {
            timer
        }
    }
}

/// One loop's view of a [`Wake`]: what it has already acted on.
#[derive(Debug, Clone)]
pub struct Listener {
    wake: Arc<Wake>,
    seen: u64,
}

impl Listener {
    /// A listener on `wake`, with nothing yet acted on.
    pub fn new(wake: Arc<Wake>) -> Self {
        Self { wake, seen: 0 }
    }

    /// A listener on this process's wake ([`Wake::process`]).
    pub fn process() -> Self {
        Self::new(Wake::process())
    }

    /// Whether there was a notification since the last call, and take it in.
    pub fn woke(&mut self) -> bool {
        let now = self.wake.generation();
        std::mem::replace(&mut self.seen, now) != now
    }

    /// [`Wake::every`].
    pub fn every(&self, timer: Duration) -> Duration {
        self.wake.every(timer)
    }

    /// [`Wake::live`].
    pub fn live(&self) -> bool {
        self.wake.live()
    }

    /// Wait up to `wait` for a terminal event: `true` when one is ready, `false` at
    /// the end of `wait` or at once on a notification not yet taken in
    /// ([`Listener::woke`]). Waits in slices of [`SLICE`] so a notification is seen
    /// at most that late.
    pub fn poll(&self, wait: Duration) -> io::Result<bool> {
        let end = Instant::now() + wait;
        loop {
            if self.wake.generation() != self.seen {
                return Ok(false);
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(false);
            }
            if event::poll(left.min(SLICE))? {
                return Ok(true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listener_takes_in_each_notification_once() {
        let wake = Arc::new(Wake::new());
        let mut a = Listener::new(Arc::clone(&wake));
        let mut b = Listener::new(Arc::clone(&wake));
        assert!(!a.woke(), "nothing yet");
        wake.notify();
        assert!(a.woke());
        assert!(!a.woke(), "taken in");
        assert!(b.woke(), "each listener has its own");
        wake.notify();
        wake.notify();
        assert!(a.woke(), "two notifications are one wake");
        assert!(!a.woke());
    }

    #[test]
    fn a_feed_coming_up_or_dropping_wakes_everyone() {
        let wake = Arc::new(Wake::new());
        let mut l = Listener::new(Arc::clone(&wake));
        wake.set_live(true);
        assert!(l.live() && l.woke());
        wake.set_live(false);
        assert!(!l.live() && l.woke());
    }

    #[test]
    fn the_timer_is_slow_only_while_a_feed_is_up() {
        let wake = Wake::new();
        let fast = Duration::from_millis(500);
        let slow = Duration::from_secs(60);
        assert_eq!(wake.every(fast), fast, "no feed: the timer as it was");
        wake.set_live(true);
        assert_eq!(wake.every(fast), SAFETY, "a feed: the safety net");
        assert_eq!(wake.every(slow), slow, "never faster than the timer says");
        wake.set_live(false);
        assert_eq!(
            wake.every(fast),
            fast,
            "the feed dropped: back to the timer"
        );
    }

    #[test]
    fn a_wait_ends_at_once_on_a_notification_not_yet_taken_in() {
        let wake = Arc::new(Wake::new());
        let mut l = Listener::new(Arc::clone(&wake));
        wake.notify();
        let started = Instant::now();
        assert!(!l.poll(Duration::from_secs(30)).expect("poll"));
        assert!(started.elapsed() < Duration::from_secs(5));
        // Taken in, the next wait would run its course; not asserted here, it reads
        // the terminal.
        assert!(l.woke());
    }
}
