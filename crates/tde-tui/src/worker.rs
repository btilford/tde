//! One read at a time on a worker thread, with a deadline: the pattern the previews
//! use ([`crate::preview`]), for reads that are not a preview (the nav's snapshots
//! and focus).
//!
//! [`Fetch::start`] starts the read unless one is in flight; [`Fetch::poll`] takes
//! its answer without waiting. A read past its deadline is [`Fetch::stalled`]: the
//! surface says so and keeps what it has. Its thread may stay blocked (a hung
//! multiplexer), and no second one is started until it answers, so a wedged
//! source costs one thread, not one per tick. The UI thread never waits.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

/// A read of `T` that runs on a worker thread.
pub struct Fetch<T> {
    read: Arc<dyn Fn() -> T + Send + Sync>,
    flight: Option<(Receiver<T>, Instant)>,
    deadline: Duration,
}

impl<T> std::fmt::Debug for Fetch<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fetch")
            .field("busy", &self.flight.is_some())
            .field("deadline", &self.deadline)
            .finish_non_exhaustive()
    }
}

impl<T: Send + 'static> Fetch<T> {
    /// A fetch that runs `read`, stalled after `deadline`.
    pub fn new(read: impl Fn() -> T + Send + Sync + 'static, deadline: Duration) -> Self {
        Self {
            read: Arc::new(read),
            flight: None,
            deadline,
        }
    }

    /// Start a read, unless one is in flight. Returns whether one started.
    pub fn start(&mut self) -> bool {
        if self.flight.is_some() {
            return false;
        }
        let (tx, rx) = mpsc::channel();
        let read = Arc::clone(&self.read);
        std::thread::spawn(move || {
            // The receiver may be gone: the surface closed. Nothing to tell then.
            let _ = tx.send(read());
        });
        self.flight = Some((rx, Instant::now()));
        true
    }

    /// The answer of the read in flight, if it has come. Never waits.
    pub fn poll(&mut self) -> Option<T> {
        let (rx, _) = self.flight.as_ref()?;
        match rx.try_recv() {
            Ok(v) => {
                self.flight = None;
                Some(v)
            }
            Err(TryRecvError::Empty) => None,
            // The worker panicked: free the slot, so the next tick reads again.
            Err(TryRecvError::Disconnected) => {
                self.flight = None;
                None
            }
        }
    }

    /// Whether a read is in flight.
    pub const fn busy(&self) -> bool {
        self.flight.is_some()
    }

    /// Whether the read in flight is past its deadline.
    pub fn stalled(&self) -> bool {
        self.flight
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() >= self.deadline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::mpsc::Sender;
    use std::sync::{Arc, Mutex};

    #[test]
    fn a_read_runs_off_the_caller_and_answers_once() {
        let mut f = Fetch::new(|| 7, Duration::from_secs(5));
        assert!(f.start());
        assert!(!f.start(), "one in flight at a time");
        let mut got = None;
        for _ in 0..200 {
            got = f.poll();
            if got.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(got, Some(7));
        assert!(!f.busy());
        assert!(f.start(), "free again once it answered");
    }

    #[test]
    fn a_hung_read_is_stalled_never_waited_on_and_never_doubled() {
        // A source that blocks until the test lets it go.
        let gate: Arc<Mutex<Option<Sender<()>>>> = Arc::new(Mutex::new(None));
        let (tx, rx) = mpsc::channel::<()>();
        let rx = Arc::new(Mutex::new(rx));
        let started = Arc::new(AtomicU32::new(0));
        let n = Arc::clone(&started);
        let mut f = Fetch::new(
            move || {
                n.fetch_add(1, Ordering::SeqCst);
                let _ = rx.lock().map(|r| r.recv());
                1
            },
            Duration::from_millis(20),
        );
        *gate.lock().expect("lock") = Some(tx);
        f.start();
        let t = Instant::now();
        assert_eq!(f.poll(), None);
        assert!(t.elapsed() < Duration::from_millis(50), "poll never waits");
        std::thread::sleep(Duration::from_millis(40));
        assert!(f.stalled());
        assert!(!f.start(), "no second thread while the first is hung");
        assert_eq!(started.load(Ordering::SeqCst), 1);
        // Let it answer: the late answer still lands.
        if let Some(tx) = gate.lock().expect("lock").take() {
            let _ = tx.send(());
        }
        let mut got = None;
        for _ in 0..200 {
            got = f.poll();
            if got.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(got, Some(1));
    }
}
