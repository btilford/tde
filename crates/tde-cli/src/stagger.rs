//! `--fake-delay`: the sample's parts arrive one after another instead of at once,
//! so tests and screenshots can see what a surface draws while it loads. Hidden:
//! it is for the loading states, not for use.
//!
//! The first part arrives `delay` after the surface starts, and each later one half
//! a `delay` after the one before. Only the first reads wait: a part read again
//! after its time comes at once, as the sample always does.

use std::time::{Duration, Instant};

/// `--fake-delay MS`, flattened into each surface's arguments: one flag, one help
/// text, for the nav, the dashboard and the context sidebar.
#[derive(Debug, Clone, Copy, Default, clap::Args)]
pub(crate) struct FakeDelay {
    /// With --fake: the sample's parts arrive this many milliseconds apart, to see
    /// the surface load.
    #[arg(long = "fake-delay", value_name = "MS", requires = "fake", hide = true)]
    fake_delay: Option<u64>,
}

impl FakeDelay {
    /// When each part arrives, from now.
    pub(crate) fn stagger(self) -> Stagger {
        Stagger::new(self.fake_delay)
    }

    /// Whether `--fake-delay` was given.
    pub(crate) const fn is_set(self) -> bool {
        self.fake_delay.is_some()
    }
}

/// When each part of the sample arrives.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Stagger {
    start: Instant,
    delay: Duration,
}

impl Default for Stagger {
    /// No delay: the sample comes at once.
    fn default() -> Self {
        Self::new(None)
    }
}

impl Stagger {
    /// Parts `delay_ms` apart, from now. `None` or zero: no wait at all.
    pub(crate) fn new(delay_ms: Option<u64>) -> Self {
        Self {
            start: Instant::now(),
            delay: Duration::from_millis(delay_ms.unwrap_or(0)),
        }
    }

    /// When part `n` (0 first) arrives, from the start.
    fn at(&self, n: u32) -> Duration {
        self.delay + self.delay / 2 * n
    }

    /// Wait until part `n` is due: at once when there is no delay or it is past.
    pub(crate) fn wait(&self, n: u32) {
        if self.delay.is_zero() {
            return;
        }
        let left = self.at(n).saturating_sub(self.start.elapsed());
        if !left.is_zero() {
            std::thread::sleep(left);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_come_half_a_delay_apart_and_only_once() {
        let s = Stagger::new(Some(200));
        assert_eq!(s.at(0), Duration::from_millis(200));
        assert_eq!(s.at(2), Duration::from_millis(400));
        let t = Instant::now();
        s.wait(1);
        assert!(
            t.elapsed() >= Duration::from_millis(290),
            "{:?}",
            t.elapsed()
        );
        let t = Instant::now();
        s.wait(1);
        s.wait(0);
        assert!(t.elapsed() < Duration::from_millis(50), "past: no wait");
        let none = Stagger::new(None);
        let t = Instant::now();
        none.wait(3);
        assert!(t.elapsed() < Duration::from_millis(50));
    }
}
