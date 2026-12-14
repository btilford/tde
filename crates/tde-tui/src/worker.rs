//! One read at a time on a worker thread, with a deadline: the pattern the previews
//! use ([`crate::preview`]), for reads that are not a preview (the nav's snapshots
//! and focus).
//!
//! Each fetch keeps one worker thread for all its reads, so a read every half second
//! costs no thread each time. [`Fetch::start`] starts the read unless one is in flight; [`Fetch::poll`] takes
//! its answer without waiting. A read past its deadline is [`Fetch::stalled`]: the
//! surface says so and keeps what it has. Its thread may stay blocked (a hung
//! multiplexer), and no second one is started until it answers, so a wedged
//! source costs one thread, not one per tick. The UI thread never waits.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

/// A read of `T` that runs on a worker thread of its own, kept for every read. A
/// fetch with an argument `A` hands each read what it is for
/// ([`Fetch::with_arg`], [`Fetch::start_with`]): the branch of one checkout, one
/// `:` line.
pub struct Fetch<T, A = ()> {
    read: Arc<dyn Fn(A) -> T + Send + Sync>,
    /// The worker: where to ask, and where it answers. Started on the first read,
    /// and again if it died.
    worker: Option<(Sender<A>, Receiver<T>)>,
    started: Option<Instant>,
    deadline: Duration,
}

impl<T, A> std::fmt::Debug for Fetch<T, A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fetch")
            .field("busy", &self.started.is_some())
            .field("deadline", &self.deadline)
            .finish_non_exhaustive()
    }
}

impl<T: Send + 'static> Fetch<T> {
    /// A fetch that runs `read`, stalled after `deadline`.
    pub fn new(read: impl Fn() -> T + Send + Sync + 'static, deadline: Duration) -> Self {
        Self::with_arg(move |()| read(), deadline)
    }

    /// Start a read, unless one is in flight. Returns whether one started.
    pub fn start(&mut self) -> bool {
        self.start_with(())
    }
}

impl<T: Send + 'static, A: Send + 'static> Fetch<T, A> {
    /// A fetch that runs `read` on what each [`Fetch::start_with`] hands it,
    /// stalled after `deadline`.
    pub fn with_arg(read: impl Fn(A) -> T + Send + Sync + 'static, deadline: Duration) -> Self {
        Self {
            read: Arc::new(read),
            worker: None,
            started: None,
            deadline,
        }
    }

    fn spawn(&mut self) {
        let (ask_tx, ask_rx) = mpsc::channel::<A>();
        let (tx, rx) = mpsc::channel();
        let read = Arc::clone(&self.read);
        std::thread::spawn(move || {
            // Ends when the fetch is dropped (its sender goes) or the surface stops
            // listening.
            while let Ok(a) = ask_rx.recv() {
                if tx.send(read(a)).is_err() {
                    break;
                }
            }
        });
        self.worker = Some((ask_tx, rx));
    }

    /// Start a read of `arg`, unless one is in flight. Returns whether one started.
    pub fn start_with(&mut self, arg: A) -> bool {
        if self.started.is_some() {
            return false;
        }
        if self.worker.is_none() {
            self.spawn();
        }
        let sent = match self.worker.as_ref() {
            Some((ask, _)) => ask.send(arg),
            None => return false,
        };
        if let Err(mpsc::SendError(arg)) = sent {
            // The worker died (a read panicked): a new one takes the read.
            self.spawn();
            if !self
                .worker
                .as_ref()
                .is_some_and(|(ask, _)| ask.send(arg).is_ok())
            {
                return false;
            }
        }
        self.started = Some(Instant::now());
        true
    }

    /// The answer of the read in flight, if it has come. Never waits.
    pub fn poll(&mut self) -> Option<T> {
        self.started?;
        let (_, rx) = self.worker.as_ref()?;
        match rx.try_recv() {
            Ok(v) => {
                self.started = None;
                Some(v)
            }
            Err(TryRecvError::Empty) => None,
            // The worker panicked: free the slot, so the next tick reads again.
            Err(TryRecvError::Disconnected) => {
                self.started = None;
                self.worker = None;
                None
            }
        }
    }

    /// Whether a read is in flight.
    pub const fn busy(&self) -> bool {
        self.started.is_some()
    }

    /// Whether the read in flight is past its deadline.
    pub fn stalled(&self) -> bool {
        self.started.is_some_and(|at| at.elapsed() >= self.deadline)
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

    #[test]
    fn every_read_runs_on_the_same_worker_thread() {
        let mut f = Fetch::new(|| std::thread::current().id(), Duration::from_secs(5));
        let mut ids = Vec::new();
        for _ in 0..3 {
            assert!(f.start());
            let mut got = None;
            for _ in 0..200 {
                got = f.poll();
                if got.is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            ids.push(got.expect("answer"));
        }
        assert!(ids.windows(2).all(|w| w[0] == w[1]), "{ids:?}");
        assert_ne!(ids[0], std::thread::current().id());
    }

    #[test]
    fn a_read_with_an_argument_answers_for_what_it_was_asked() {
        let mut f = Fetch::with_arg(|n: u32| n * 2, Duration::from_secs(5));
        for n in [3, 5] {
            assert!(f.start_with(n));
            assert!(!f.start_with(9), "one in flight at a time");
            let mut got = None;
            for _ in 0..200 {
                got = f.poll();
                if got.is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(got, Some(n * 2));
        }
    }
}
