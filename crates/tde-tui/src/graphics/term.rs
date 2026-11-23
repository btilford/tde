//! The terminal side of the graphics probe: write the query, read the answer.
//! Needs raw mode (no echo, no line buffering); [`mod@crate::run`] and `tde doctor` set it.

use std::io::{self, Write as _};
use std::time::Duration;

use super::{Reply, query};

/// How long to wait for the device attributes reply that ends the probe. Local
/// terminals answer in a few milliseconds; ssh and tmux add a little.
pub const TIMEOUT: Duration = Duration::from_millis(400);

/// Send the query (through tmux passthrough when `tmux`) and read the reply from
/// standard input until the device attributes reply or [`TIMEOUT`].
pub fn probe(tmux: bool) -> Reply {
    let mut out = io::stdout();
    if out.write_all(query(tmux).as_bytes()).is_err() || out.flush().is_err() {
        return Reply::None;
    }
    read_reply(TIMEOUT)
}

#[cfg(unix)]
fn read_reply(timeout: Duration) -> Reply {
    use std::os::fd::AsFd as _;
    use std::time::Instant;

    use super::{final_reply, parse_reply};

    use rustix::event::{PollFd, PollFlags, Timespec, poll};

    let stdin = io::stdin();
    let fd = stdin.as_fd();
    let start = Instant::now();
    let mut got = Vec::new();
    let mut buf = [0u8; 256];
    loop {
        if let Some(r) = parse_reply(&got) {
            return r;
        }
        let Some(left) = timeout.checked_sub(start.elapsed()) else {
            return final_reply(&got);
        };
        let wait = Timespec::try_from(left).unwrap_or(Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        });
        let mut fds = [PollFd::new(&fd, PollFlags::IN)];
        match poll(&mut fds, Some(&wait)) {
            Ok(0) => return final_reply(&got),
            Ok(_) => match rustix::io::read(fd, &mut buf) {
                Ok(0) | Err(_) => return final_reply(&got),
                Ok(n) => got.extend_from_slice(&buf[..n]),
            },
            Err(rustix::io::Errno::INTR) => {}
            Err(_) => return final_reply(&got),
        }
    }
}

#[cfg(not(unix))]
fn read_reply(_: Duration) -> Reply {
    // No non-blocking read of the console without unsafe code: assume no reply.
    Reply::None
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
