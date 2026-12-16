//! `daemon:` in the config file: how the daemon keeps the multiplexers current.

use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `daemon:` in the config file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct DaemonConfig {
    /// Seconds between the daemon's safety re-reads of a multiplexer server it
    /// follows by events (tmux control mode, Rex's control API): a change no event
    /// announced shows within this. `60` (the default); at least `5`.
    pub reread: u64,
}

impl DaemonConfig {
    /// The default safety re-read.
    pub const DEFAULT_REREAD: Duration = Duration::from_secs(60);

    /// The shortest safety re-read taken.
    pub const MIN_REREAD: Duration = Duration::from_secs(5);

    /// `reread` as a duration, at least [`DaemonConfig::MIN_REREAD`].
    pub fn reread(&self) -> Duration {
        Duration::from_secs(self.reread).max(Self::MIN_REREAD)
    }
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            reread: Self::DEFAULT_REREAD.as_secs(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reread_defaults_to_a_minute_and_is_never_under_five_seconds() {
        assert_eq!(DaemonConfig::default().reread(), Duration::from_secs(60));
        assert_eq!(
            DaemonConfig { reread: 0 }.reread(),
            DaemonConfig::MIN_REREAD
        );
        assert_eq!(
            DaemonConfig { reread: 300 }.reread(),
            Duration::from_secs(300)
        );
    }
}
