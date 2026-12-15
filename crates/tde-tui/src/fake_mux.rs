//! Stand-in multiplexers: one that records what it was asked, for `--fake` and the
//! tests, and one for when there is none. The real ones are the mux adapters (Rex,
//! tmux, zellij) behind `tde_adapters::mux::MuxBridge`.

use tde_core::{Attach, MuxActions, MuxError, MuxKey, Switched, Target};

/// Records each call as a line, `kill api-refactor`, and binds a few sample keys.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordingMux {
    /// Every call, in order.
    pub calls: Vec<String>,
    /// What [`MuxActions::keys`] returns.
    pub keys: Vec<MuxKey>,
    /// Stand outside the multiplexer: a switch answers this attach, with the
    /// target's name in place of `{}`, rather than [`Switched::Done`].
    pub outside: Option<Attach>,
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
            outside: None,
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

    /// The same recorder, outside the multiplexer: a switch answers `attach`, each
    /// `{}` in its argv the target's name.
    #[must_use]
    pub fn outside(mut self, attach: Attach) -> Self {
        self.outside = Some(attach);
        self
    }

    fn record(&mut self, s: String) -> Result<(), MuxError> {
        self.calls.push(s);
        Ok(())
    }

    fn switched(&self, name: &str) -> Switched {
        self.outside.as_ref().map_or(Switched::Done, |a| {
            let mut a = a.clone();
            for arg in &mut a.argv {
                *arg = arg.replace("{}", name);
            }
            Switched::Attach(a)
        })
    }
}

impl MuxActions for RecordingMux {
    fn switch(&mut self, t: &Target) -> Result<Switched, MuxError> {
        self.record(format!("switch {}", t.name))?;
        Ok(self.switched(&t.name))
    }

    fn new_session(&mut self, t: &Target, name: &str) -> Result<Switched, MuxError> {
        self.record(format!("new {name} in {}", t.name))?;
        Ok(self.switched(name))
    }

    fn rename(&mut self, t: &Target, name: &str) -> Result<(), MuxError> {
        self.record(format!("rename {} {name}", t.name))
    }

    fn kill(&mut self, t: &Target) -> Result<(), MuxError> {
        self.record(format!("kill {}", t.name))
    }

    fn close_pane(&mut self, t: &Target) -> Result<(), MuxError> {
        self.record(format!("close-pane {}", t.name))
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

    fn open(&mut self, action: &tde_core::custom_actions::Prepared) -> Result<Switched, MuxError> {
        let on = match &action.via {
            Some(tde_core::custom_actions::Via::Rex {
                server, session, ..
            }) => format!(" on rex {server} {session}"),
            Some(tde_core::custom_actions::Via::Ssh { host }) => format!(" on ssh {host}"),
            None => String::new(),
        };
        // An action opened without focus (`auto`) says so.
        let quiet = if action.focus { "" } else { " (focus off)" };
        self.record(format!(
            "open {} {}{on}{quiet} in {}: {}",
            action.open.name(),
            action.name,
            action.cwd.as_deref().unwrap_or("."),
            action.line
        ))?;
        Ok(Switched::Done)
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
    fn switch(&mut self, _: &Target) -> Result<Switched, MuxError> {
        Err(MuxError::NoMux)
    }

    fn new_session(&mut self, _: &Target, _: &str) -> Result<Switched, MuxError> {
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

    fn open(&mut self, _: &tde_core::custom_actions::Prepared) -> Result<Switched, MuxError> {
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
