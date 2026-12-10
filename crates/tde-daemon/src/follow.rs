//! A change feed that outlives the daemon: connect, subscribe, report each change,
//! and when the connection drops (or there was never a daemon) try again with
//! back-off.
//!
//! A surface runs one [`follow`] thread. It reports [`Event::Live`] each time a
//! subscription is up, [`Event::Changed`] for each line of the feed, and
//! [`Event::Lost`] when a subscription that was up ends: the daemon went away, the
//! connection broke, or the daemon closed it (a subscriber that fell too far behind
//! is told by a gap in `seq`, and a daemon may close one that sends anything). A
//! surface re-reads everything on all three, so a missed change never outlasts the
//! next event.
//!
//! The feed is one-way: a surface reads through its own second connection.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tde_proto::ipc::{Changed, Topic};

use crate::client::Client;

/// What the feed reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// A subscription is up: what changed before it is not known.
    Live,
    /// The daemon announced a change.
    Changed(Changed),
    /// A subscription that was up has ended. The next [`Event::Live`] comes after a
    /// back-off.
    Lost,
}

/// How long to wait between tries to reach a daemon: doubling from `first` to `max`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retry {
    /// The wait after the first failure.
    pub first: Duration,
    /// The longest wait.
    pub max: Duration,
}

impl Default for Retry {
    fn default() -> Self {
        Self {
            first: Duration::from_secs(1),
            max: Duration::from_secs(30),
        }
    }
}

/// How long a subscription must have lasted before the back-off starts over: one
/// that the daemon closes at once is not a daemon that is back.
const STABLE: Duration = Duration::from_secs(5);

/// How long a surface waits for the daemon's `hello` and `subscribed`, so a wedged
/// daemon cannot hold the feed thread.
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);

/// The waits between tries: doubling, capped, each stretched by up to a quarter so
/// the surfaces of a machine that lost the daemon together do not all come back in
/// the same instant.
#[derive(Debug)]
struct Backoff {
    retry: Retry,
    next: Duration,
}

impl Backoff {
    const fn new(retry: Retry) -> Self {
        Self {
            retry,
            next: retry.first,
        }
    }

    fn reset(&mut self) {
        self.next = self.retry.first;
    }

    /// The wait before the next try, with `noise` (any number) as the jitter.
    fn wait(&mut self, noise: u32) -> Duration {
        let base = self.next;
        self.next = (self.next * 2).min(self.retry.max);
        base + base / 4 * (noise % 1000) / 1000
    }
}

/// A number that differs between surfaces and between tries.
fn noise() -> u32 {
    static TRIES: AtomicU32 = AtomicU32::new(0);
    let t = TRIES.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    nanos ^ std::process::id().rotate_left(7) ^ t.wrapping_mul(2_654_435_761)
}

/// Follow `topics` at the socket `path` on a thread of its own, as `client`, until
/// the process ends. `on` is called from that thread for every [`Event`].
///
/// Without a daemon the thread tries the socket again after `retry`'s waits, so a
/// daemon started later is found within `retry.max`.
pub fn follow(
    path: PathBuf,
    client: &str,
    topics: Vec<Topic>,
    retry: Retry,
    on: impl Fn(Event) + Send + 'static,
) -> std::io::Result<()> {
    let client = client.to_owned();
    std::thread::Builder::new()
        .name("tde-feed".into())
        .spawn(move || run(&path, &client, &topics, retry, &on))
        .map(drop)
}

fn run(path: &std::path::Path, client: &str, topics: &[Topic], retry: Retry, on: &dyn Fn(Event)) {
    let mut backoff = Backoff::new(retry);
    loop {
        let feed = Client::connect_within(path, client, REPLY_TIMEOUT)
            .and_then(|c| c.subscribe(topics.to_vec()));
        if let Ok(feed) = feed {
            let up = Instant::now();
            on(Event::Live);
            // Ends when the daemon closes the connection or it breaks.
            for item in feed {
                match item {
                    Ok(changed) => on(Event::Changed(changed)),
                    Err(_) => break,
                }
            }
            on(Event::Lost);
            if up.elapsed() >= STABLE {
                backoff.reset();
            }
        }
        std::thread::sleep(backoff.wait(noise()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_double_to_a_cap_and_start_over() {
        let mut b = Backoff::new(Retry {
            first: Duration::from_secs(1),
            max: Duration::from_secs(8),
        });
        let waits: Vec<u64> = (0..6).map(|_| b.wait(0).as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 8, 8]);
        b.reset();
        assert_eq!(b.wait(0), Duration::from_secs(1));
    }

    #[test]
    fn jitter_stretches_a_wait_by_at_most_a_quarter() {
        let retry = Retry {
            first: Duration::from_secs(4),
            max: Duration::from_secs(4),
        };
        for n in [0, 1, 499, 999, 1000, 123_456_789, u32::MAX] {
            let w = Backoff::new(retry).wait(n);
            assert!(
                w >= Duration::from_secs(4) && w <= Duration::from_secs(5),
                "{n}: {w:?}"
            );
        }
    }
}
