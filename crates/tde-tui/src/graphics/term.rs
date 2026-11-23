//! The terminal side of the graphics probe: write the query, read the answer.
//! Needs raw mode (no echo, no line buffering); [`mod@crate::run`] and `tde doctor` set it.
//!
//! The probe reads standard input itself, before the event loop starts, so bytes
//! typed while it waits (at most [`TIMEOUT`], and only when the query runs) are read
//! with the reply and dropped: they cannot be handed back to the terminal's input
//! queue. A reply that comes after the timeout reaches the event loop as keys;
//! [`super::LateReply`] swallows those.

use std::io::{self, Write};
use std::time::{Duration, Instant};

use super::{Reply, query};

/// How long to wait for the device attributes reply that ends the probe. Local
/// terminals answer in a few milliseconds; ssh and tmux add a little.
pub const TIMEOUT: Duration = Duration::from_millis(400);

/// What the probe got, and whether it gave up waiting (a reply may still come).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    /// The answer.
    pub reply: Reply,
    /// The wait ended at [`TIMEOUT`], not at a complete reply.
    pub timed_out: bool,
}

/// Send the query (through tmux passthrough when `tmux`) and read the reply from
/// standard input until the device attributes reply or [`TIMEOUT`].
pub fn probe(tmux: bool) -> Probe {
    let mut out = io::stdout();
    if out.write_all(query(tmux).as_bytes()).is_err() || out.flush().is_err() {
        return Probe {
            reply: Reply::None,
            timed_out: false,
        };
    }
    read_reply(TIMEOUT)
}

#[cfg(unix)]
fn read_reply(timeout: Duration) -> Probe {
    use std::os::fd::AsFd as _;

    use super::{final_reply, parse_reply};

    use rustix::event::{PollFd, PollFlags, Timespec, poll};

    let stdin = io::stdin();
    let fd = stdin.as_fd();
    let start = Instant::now();
    let mut got = Vec::new();
    let mut buf = [0u8; 256];
    let done = |reply| Probe {
        reply,
        timed_out: false,
    };
    let gave_up = |got: &[u8]| Probe {
        reply: final_reply(got),
        timed_out: true,
    };
    loop {
        if let Some(r) = parse_reply(&got) {
            return done(r);
        }
        let Some(left) = timeout.checked_sub(start.elapsed()) else {
            return gave_up(&got);
        };
        let wait = Timespec::try_from(left).unwrap_or(Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        });
        let mut fds = [PollFd::new(&fd, PollFlags::IN)];
        match poll(&mut fds, Some(&wait)) {
            Ok(0) => return gave_up(&got),
            Ok(_) => match rustix::io::read(fd, &mut buf) {
                Ok(0) | Err(_) => return done(final_reply(&got)),
                Ok(n) => got.extend_from_slice(&buf[..n]),
            },
            Err(rustix::io::Errno::INTR) => {}
            Err(_) => return done(final_reply(&got)),
        }
    }
}

#[cfg(not(unix))]
fn read_reply(_: Duration) -> Probe {
    // No non-blocking read of the console without unsafe code: assume no reply.
    Probe {
        reply: Reply::None,
        timed_out: false,
    }
}

/// The upload sequence, kept to send again: after `$EDITOR` gives the terminal
/// back (the alternate screen is re-entered, and kitty and Ghostty drop the images
/// that belonged to it), when focus comes back, on a resize, and on the first event
/// after [`Uploads::IDLE`] without one. The last three cover a tmux client that
/// re-attaches from another terminal: tmux reports focus only with `focus-events on`
/// (`tde doctor` says when it is off), and a re-attach at the same size sends no
/// resize, so until the next key the slots may stay blank. Same ids, so the rows
/// need no redraw logic.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Uploads {
    seq: String,
    last: Option<Instant>,
}

impl Uploads {
    /// A quiet spell after which the next event re-sends: long enough that typing
    /// never pays for it.
    pub const IDLE: Duration = Duration::from_secs(10);

    /// Keep `seq` to re-send.
    pub fn new(seq: String) -> Self {
        Self { seq, last: None }
    }

    /// Send the uploads to `out`.
    pub fn send(&self, out: &mut impl Write) -> io::Result<()> {
        if self.seq.is_empty() {
            return Ok(());
        }
        out.write_all(self.seq.as_bytes())?;
        out.flush()
    }

    /// Send them again if `event`, read at `now`, can mean the terminal lost them:
    /// focus gained, a resize, or the first event after [`Self::IDLE`]. Whether it
    /// did.
    pub fn on_event(
        &mut self,
        event: &ratatui::crossterm::event::Event,
        now: Instant,
        out: &mut impl Write,
    ) -> io::Result<bool> {
        use ratatui::crossterm::event::Event;
        let idle = self
            .last
            .is_some_and(|l| now.saturating_duration_since(l) >= Self::IDLE);
        self.last = Some(now);
        if self.seq.is_empty() {
            return Ok(false);
        }
        if idle || matches!(event, Event::FocusGained | Event::Resize(..)) {
            self.send(out)?;
            return Ok(true);
        }
        Ok(false)
    }
}

/// The slot's size in pixels: two cells by one, from the terminal's reported
/// window size. 32x32 when the terminal (or tmux) does not report pixels.
pub fn slot_pixels() -> (u32, u32) {
    ratatui::crossterm::terminal::window_size()
        .ok()
        .and_then(|w| {
            let (cols, rows) = (u32::from(w.columns), u32::from(w.rows));
            let (pw, ph) = (u32::from(w.width), u32::from(w.height));
            (cols > 0 && rows > 0 && pw > 0 && ph > 0).then(|| {
                let cell_w = pw / cols;
                let cell_h = ph / rows;
                (cell_w * super::SLOT_WIDTH as u32, cell_h)
            })
        })
        .filter(|(w, h)| *w > 0 && *h > 0)
        .unwrap_or((32, 32))
}

#[cfg(test)]
mod tests {
    use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    use super::*;

    #[test]
    fn uploads_are_sent_again_on_focus_resize_and_after_a_quiet_spell() {
        let seq = b"\x1b_Ga=T;X\x1b\\";
        let mut u = Uploads::new("\x1b_Ga=T;X\x1b\\".to_owned());
        let mut out = Vec::new();
        u.send(&mut out).expect("send");
        assert_eq!(out, seq);
        let t0 = Instant::now();
        let key = Event::Key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        let at = |s: u64| t0 + Duration::from_secs(s);
        for (event, when, again) in [
            (key.clone(), at(0), false),
            (Event::FocusGained, at(1), true),
            (Event::Resize(80, 24), at(2), true),
            (Event::FocusLost, at(3), false),
            (key.clone(), at(4), false),
            // Ten quiet seconds (a detach and re-attach at the same size): the next
            // event of any kind re-sends.
            (key.clone(), at(14), true),
            (key.clone(), at(15), false),
        ] {
            let mut out = Vec::new();
            assert_eq!(
                u.on_event(&event, when, &mut out).expect("event"),
                again,
                "{event:?} at {when:?}"
            );
            let want: &[u8] = if again { seq } else { b"" };
            assert_eq!(out, want, "{event:?}");
        }
        let mut none = Uploads::default();
        let mut out = Vec::new();
        assert!(
            !none
                .on_event(&Event::FocusGained, t0, &mut out)
                .expect("event")
        );
        assert!(out.is_empty());
    }
}
