//! Stand-in multiplexers: one that records what it was asked, for `--fake` and the
//! tests, and one for when there is none. The real ones are the mux adapters (Rex,
//! tmux, zellij) behind `tde_adapters::mux::MuxBridge`.

use tde_core::{MuxActions, MuxError, MuxKey, Target};

/// Records each call as a line, `kill api-refactor`, and binds a few sample keys.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordingMux {
    /// Every call, in order.
    pub calls: Vec<String>,
    /// What [`MuxActions::keys`] returns.
    pub keys: Vec<MuxKey>,
}

impl RecordingMux {
    /// A recorder with tmux's default keys, as `tmux list-keys` would report them.
    pub fn sample() -> Self {
        let k = |keys: &str, action: &str| MuxKey {
            mux: "tmux".to_owned(),
            keys: keys.to_owned(),
            action: action.to_owned(),
        };
        Self {
            calls: Vec::new(),
            keys: vec![
                k("C-b c", "new-window"),
                k("C-b n", "next-window"),
                k("C-b p", "previous-window"),
                k("C-b %", "split-window -h"),
                k("C-b \"", "split-window -v"),
                k("C-b z", "resize-pane -Z"),
                k("C-b d", "detach-client"),
                k("C-b s", "choose-tree -s"),
                k("C-b $", "rename-session"),
                k("C-b [", "copy-mode"),
            ],
        }
    }

    fn record(&mut self, s: String) -> Result<(), MuxError> {
        self.calls.push(s);
        Ok(())
    }
}

impl MuxActions for RecordingMux {
    fn switch(&mut self, t: &Target) -> Result<(), MuxError> {
        self.record(format!("switch {}", t.name))
    }

    fn new_session(&mut self, t: &Target, name: &str) -> Result<(), MuxError> {
        self.record(format!("new {name} in {}", t.name))
    }

    fn rename(&mut self, t: &Target, name: &str) -> Result<(), MuxError> {
        self.record(format!("rename {} {name}", t.name))
    }

    fn kill(&mut self, t: &Target) -> Result<(), MuxError> {
        self.record(format!("kill {}", t.name))
    }

    fn send(&mut self, t: &Target, text: &str) -> Result<(), MuxError> {
        self.record(format!("send {} {text}", t.name))
    }

    fn types_keys(&self) -> bool {
        true
    }

    fn type_keys(&mut self, t: &Target, text: &str) -> Result<(), MuxError> {
        self.record(format!("type {} {text}", t.name))
    }

    fn keys(&mut self) -> Vec<MuxKey> {
        self.keys.clone()
    }

    fn run_key(&mut self, key: &MuxKey) -> Result<(), MuxError> {
        self.record(format!("run {}", key.action))
    }
}

/// No multiplexer: every action says so. Used outside every multiplexer with
/// `default_mux: none`, and when the configured one is not installed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NoMux;

impl MuxActions for NoMux {
    fn switch(&mut self, _: &Target) -> Result<(), MuxError> {
        Err(MuxError::NoMux)
    }

    fn new_session(&mut self, _: &Target, _: &str) -> Result<(), MuxError> {
        Err(MuxError::NoMux)
    }

    fn rename(&mut self, _: &Target, _: &str) -> Result<(), MuxError> {
        Err(MuxError::NoMux)
    }

    fn kill(&mut self, _: &Target) -> Result<(), MuxError> {
        Err(MuxError::NoMux)
    }

    fn send(&mut self, _: &Target, _: &str) -> Result<(), MuxError> {
        Err(MuxError::NoMux)
    }

    fn sends(&self) -> bool {
        false
    }

    fn keys(&mut self) -> Vec<MuxKey> {
        Vec::new()
    }

    fn run_key(&mut self, _: &MuxKey) -> Result<(), MuxError> {
        Err(MuxError::NoMux)
    }
}
