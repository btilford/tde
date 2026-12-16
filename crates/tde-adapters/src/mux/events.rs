//! What an event source of a multiplexer server tells its owner (the daemon): that
//! the server's tree may have changed, or that the source is gone.
//!
//! A source never says *what* changed. Its owner re-reads the server's tree once
//! (debounced) and announces `changed: panes` only when the tree differs, so a
//! notification that changes nothing costs one read and no announcement. Two
//! sources implement it:
//!
//! - tmux: a control-mode client per server ([`super::tmux_control`]);
//! - Rex: the control API's `session.attach_all` stream, or `rex events` before it
//!   ([`super::rex_control`]).
//!
//! zellij has none and keeps the poller.

use std::sync::mpsc::Sender;

/// One thing an event source reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    /// The tree may have changed: a session, window or pane came or went, was
    /// renamed, or focus moved. What the notification was, for logs and tests.
    Changed(String),
    /// The source is gone (the server stopped, the connection dropped, tde's own
    /// session was killed), and why. Nothing follows it.
    Gone(String),
}

/// Where a source sends its [`Note`]s. A send to a dropped receiver is ignored: the
/// owner stopped listening.
pub type Sink = Sender<Note>;

/// A running event source. Dropping it stops the source and whatever it started.
pub trait Source: Send {
    /// What the source is, for `tde daemon status`: `tmux control mode`,
    /// `rex control api`, `rex events`.
    fn describe(&self) -> &str;
}
