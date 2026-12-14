//! The terminal side of the graphics probe: write the query, read the answer.
//! Needs raw mode (no echo, no line buffering); [`mod@crate::run`] and `tde doctor` set it.
//!
//! The probe reads standard input itself, so bytes typed while it waits (at most
//! [`TIMEOUT`], and only when the query runs) are read with the reply. They cannot
//! be handed back to the terminal's input queue: the probe keeps them apart from
//! the reply ([`Probe::typed`]) and the surface replays them as keys
//! ([`typed_events`]). A reply that comes after the timeout reaches the event loop
//! as keys; [`super::LateReply`] swallows those.

use std::io::{self, Write};
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

use super::{Reply, final_reply, parse_reply, query};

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
    /// What was read that is not the reply: keys typed while the probe waited.
    pub typed: Vec<u8>,
}

/// Send the query (through tmux passthrough when `tmux`) and read the reply from
/// standard input until the device attributes reply or [`TIMEOUT`].
pub fn probe(tmux: bool) -> Probe {
    let mut out = io::stdout();
    if out.write_all(query(tmux).as_bytes()).is_err() || out.flush().is_err() {
        return Probe {
            reply: Reply::None,
            timed_out: false,
            typed: Vec::new(),
        };
    }
    read_reply(TIMEOUT)
}

/// One read of standard input, as [`read_with`] takes it.
#[derive(Debug)]
pub(crate) enum Read {
    /// These bytes came.
    Bytes(Vec<u8>),
    /// Nothing came in the time left.
    Quiet,
    /// The input ended, or failed: nothing more will come.
    End,
}

/// How much longer than [`TIMEOUT`] the probe reads while a bracketed paste it
/// saw start has not ended: what is left of it would otherwise reach the event
/// loop without its start marker, and a pasted newline would act as Enter.
pub const PASTE_GRACE: Duration = Duration::from_millis(300);

/// Read until a complete reply or `timeout`, with `next` reading what comes within
/// the time it is given. The bytes that are not the reply are kept as typed. While
/// a bracketed paste is open the read goes on, reply or not, until it ends or
/// [`PASTE_GRACE`] past `timeout`.
pub(crate) fn read_with(timeout: Duration, mut next: impl FnMut(Duration) -> Read) -> Probe {
    let start = Instant::now();
    let mut got = Vec::new();
    let end = |got: Vec<u8>, timed_out: bool| {
        let clean = without_pastes(&got);
        let parsed = parse_reply(&clean);
        Probe {
            timed_out: timed_out && parsed.is_none(),
            reply: parsed.unwrap_or_else(|| final_reply(&clean)),
            typed: not_reply(&got),
        }
    };
    loop {
        let open = paste_open(&got);
        if !open && let Some(r) = parse_reply(&without_pastes(&got)) {
            return Probe {
                reply: r,
                timed_out: false,
                typed: not_reply(&got),
            };
        }
        let limit = if open { timeout + PASTE_GRACE } else { timeout };
        let Some(left) = limit.checked_sub(start.elapsed()) else {
            return end(got, true);
        };
        match next(left) {
            Read::Bytes(b) => got.extend_from_slice(&b),
            Read::Quiet => return end(got, true),
            Read::End => return end(got, false),
        }
    }
}

#[cfg(unix)]
fn read_reply(timeout: Duration) -> Probe {
    use std::os::fd::AsFd as _;

    use rustix::event::{PollFd, PollFlags, Timespec, poll};

    let stdin = io::stdin();
    let fd = stdin.as_fd();
    let mut buf = [0u8; 256];
    read_with(timeout, |left| {
        let wait = Timespec::try_from(left).unwrap_or(Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        });
        loop {
            let mut fds = [PollFd::new(&fd, PollFlags::IN)];
            return match poll(&mut fds, Some(&wait)) {
                Ok(0) => Read::Quiet,
                Ok(_) => match rustix::io::read(fd, &mut buf) {
                    Ok(0) | Err(_) => Read::End,
                    Ok(n) => Read::Bytes(buf[..n].to_vec()),
                },
                Err(rustix::io::Errno::INTR) => continue,
                Err(_) => Read::End,
            };
        }
    })
}

#[cfg(not(unix))]
fn read_reply(timeout: Duration) -> Probe {
    // No non-blocking read of the console without unsafe code: assume no reply.
    read_with(timeout, |_| Read::End)
}

/// Where a bracketed paste starts and ends: the terminal wraps what is pasted in
/// these while bracketed paste is on.
const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";

/// `bytes` without its bracketed pastes, a cut-off one at the end included: what
/// the probe's reply is read from, so pasted text never passes for one.
fn without_pastes(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let rest = &bytes[i..];
        if rest.starts_with(PASTE_START) {
            i += paste_len(rest);
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// Whether `bytes` ends inside a bracketed paste: one started and has not ended.
fn paste_open(bytes: &[u8]) -> bool {
    let mut i = 0;
    while i < bytes.len() {
        let rest = &bytes[i..];
        if rest.starts_with(PASTE_START) {
            let closed = rest[PASTE_START.len()..]
                .windows(PASTE_END.len())
                .any(|w| w == PASTE_END);
            if !closed {
                return true;
            }
            i += paste_len(rest);
            continue;
        }
        i += 1;
    }
    false
}

/// How long the bracketed paste at the start of `rest` is, its end marker
/// included: all of `rest` when it is cut off.
fn paste_len(rest: &[u8]) -> usize {
    rest[PASTE_START.len()..]
        .windows(PASTE_END.len())
        .position(|w| w == PASTE_END)
        .map_or(rest.len(), |n| PASTE_START.len() + n + PASTE_END.len())
}

/// `bytes` without the probe's replies: the graphics reply (`ESC _ G … ESC \`) and
/// the device attributes (`ESC [ ? … c`), a cut-off one at the end included (the
/// rest of it comes late, as keys [`super::LateReply`] swallows). A bracketed paste
/// is kept whole, its markers included: what was pasted is never read as a reply.
fn not_reply(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let rest = &bytes[i..];
        if rest.starts_with(PASTE_START) {
            let len = paste_len(rest);
            out.extend_from_slice(&rest[..len]);
            i += len;
            continue;
        }
        if rest.starts_with(b"\x1b_G") {
            match rest.windows(2).position(|w| w == b"\x1b\\") {
                Some(end) => i += end + 2,
                None => break,
            }
            continue;
        }
        if rest.starts_with(b"\x1b[?") {
            match rest[3..].iter().position(|b| b.is_ascii_alphabetic()) {
                Some(end) => i += 3 + end + 1,
                None => break,
            }
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// Keys typed while the probe read standard input, as the event loop would have
/// read them: printable characters, Enter, Tab, Backspace, Esc, control and Alt
/// keys, and the arrows, Home, End, Delete and the page keys. A sequence it does
/// not know is dropped whole, never typed as its characters. A bracketed paste is
/// one [`Event::Paste`], as the event loop reads it with bracketed paste on, so a
/// pasted newline is never an Enter; one cut off before its end is dropped with
/// all that follows it, never typed.
pub fn typed_events(bytes: &[u8]) -> Vec<Event> {
    let key = |code, mods| Event::Key(KeyEvent::new(code, mods));
    let none = KeyModifiers::NONE;
    let text = String::from_utf8_lossy(bytes);
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        match c {
            '\x1b' if chars[i..].starts_with(&['[', '2', '0', '0', '~']) => {
                let start = i + 5;
                let end = ['\x1b', '[', '2', '0', '1', '~'];
                let Some(n) = chars[start..].windows(end.len()).position(|w| w == end) else {
                    // Cut off: the rest is pasted text, not keys.
                    break;
                };
                out.push(Event::Paste(chars[start..start + n].iter().collect()));
                i = start + n + end.len();
            }
            '\x1b' => match chars.get(i) {
                None => out.push(key(KeyCode::Esc, none)),
                Some('[' | 'O') => {
                    // CSI or SS3: parameters, then the final byte.
                    let start = i + 1;
                    let Some(end) = chars[start..]
                        .iter()
                        .position(|c| ('@'..='~').contains(c))
                        .map(|n| start + n)
                    else {
                        break;
                    };
                    let params: String = chars[start..end].iter().collect();
                    let code = match (chars[end], params.as_str()) {
                        ('A', _) => Some(KeyCode::Up),
                        ('B', _) => Some(KeyCode::Down),
                        ('C', _) => Some(KeyCode::Right),
                        ('D', _) => Some(KeyCode::Left),
                        ('H', _) | ('~', "1" | "7") => Some(KeyCode::Home),
                        ('F', _) | ('~', "4" | "8") => Some(KeyCode::End),
                        ('Z', _) => Some(KeyCode::BackTab),
                        ('~', "3") => Some(KeyCode::Delete),
                        ('~', "5") => Some(KeyCode::PageUp),
                        ('~', "6") => Some(KeyCode::PageDown),
                        _ => None,
                    };
                    let mods = if chars[end] == 'Z' {
                        KeyModifiers::SHIFT
                    } else {
                        none
                    };
                    out.extend(code.map(|c| key(c, mods)));
                    i = end + 1;
                }
                Some(&next) => {
                    // Alt and a key.
                    i += 1;
                    out.push(key(KeyCode::Char(next), KeyModifiers::ALT));
                }
            },
            '\r' | '\n' => out.push(key(KeyCode::Enter, none)),
            '\t' => out.push(key(KeyCode::Tab, none)),
            '\x7f' | '\x08' => out.push(key(KeyCode::Backspace, none)),
            '\x01'..='\x1a' => {
                let letter = char::from(b'a' - 1 + u8::try_from(c).unwrap_or(1));
                out.push(key(KeyCode::Char(letter), KeyModifiers::CONTROL));
            }
            c if c.is_control() => {}
            c => {
                let mods = if c.is_uppercase() {
                    KeyModifiers::SHIFT
                } else {
                    none
                };
                out.push(key(KeyCode::Char(c), mods));
            }
        }
    }
    out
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

    fn bytes(chunks: &[&str]) -> impl FnMut(Duration) -> Read {
        let mut chunks: std::collections::VecDeque<Vec<u8>> =
            chunks.iter().map(|c| c.as_bytes().to_vec()).collect();
        move |_| chunks.pop_front().map_or(Read::Quiet, Read::Bytes)
    }

    #[test]
    fn keys_typed_while_the_probe_reads_are_kept_apart_from_the_reply() {
        let p = read_with(
            TIMEOUT,
            bytes(&["ab", "c\x1b[A", "\x1b_Gi=31;OK\x1b\\d\x1b[?62;4c"]),
        );
        assert_eq!(p.reply, Reply::Ok);
        assert!(!p.timed_out);
        assert_eq!(p.typed, b"abc\x1b[Ad");
        let keys: Vec<KeyCode> = typed_events(&p.typed)
            .into_iter()
            .filter_map(|e| match e {
                Event::Key(k) => Some(k.code),
                _ => None,
            })
            .collect();
        assert_eq!(
            keys,
            [
                KeyCode::Char('a'),
                KeyCode::Char('b'),
                KeyCode::Char('c'),
                KeyCode::Up,
                KeyCode::Char('d')
            ]
        );
    }

    #[test]
    fn a_reply_cut_off_at_the_timeout_is_not_typed() {
        let p = read_with(TIMEOUT, bytes(&["x", "\x1b_Gi=31;O"]));
        assert!(p.timed_out);
        assert_eq!(p.typed, b"x");
        let p = read_with(TIMEOUT, bytes(&["\x1b[?62;4"]));
        assert!(p.typed.is_empty());
    }

    #[test]
    fn typed_bytes_decode_as_the_event_loop_reads_them() {
        let k = |code, m| Event::Key(KeyEvent::new(code, m));
        let none = KeyModifiers::NONE;
        assert_eq!(
            typed_events(b"\r\t\x7f\x03\x1bxA\x1b[3~\x1b[Z\x1b[99q\x1b"),
            [
                k(KeyCode::Enter, none),
                k(KeyCode::Tab, none),
                k(KeyCode::Backspace, none),
                k(KeyCode::Char('c'), KeyModifiers::CONTROL),
                k(KeyCode::Char('x'), KeyModifiers::ALT),
                k(KeyCode::Char('A'), KeyModifiers::SHIFT),
                k(KeyCode::Delete, none),
                k(KeyCode::BackTab, KeyModifiers::SHIFT),
                k(KeyCode::Esc, none),
            ]
        );
        assert_eq!(typed_events("é".as_bytes()), [k(KeyCode::Char('é'), none)]);
    }

    #[test]
    fn a_paste_typed_while_the_probe_reads_is_one_paste_never_keys() {
        let k = |code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
        // Keys before and after a paste holding a newline, a tab and a Ctrl char.
        assert_eq!(
            typed_events(b"a\x1b[200~rm -rf x\r\n\ty\x03\x1b[201~b"),
            [
                k(KeyCode::Char('a')),
                Event::Paste("rm -rf x\r\n\ty\x03".to_owned()),
                k(KeyCode::Char('b')),
            ]
        );
        // Cut off before its end: nothing of it is typed.
        assert_eq!(typed_events(b"a\x1b[200~yes\r"), [k(KeyCode::Char('a'))]);
        assert_eq!(typed_events(b"\x1b[200~"), []);
    }

    #[test]
    fn a_paste_is_kept_whole_beside_the_reply() {
        // What was pasted looks like a reply; the real reply follows it.
        let pasted = "\x1b[200~x\x1b[?1c\x1b_Gi=1;OK\x1b\\\r\x1b[201~";
        let p = read_with(
            TIMEOUT,
            bytes(&["a", pasted, "\x1b_Gi=31;OK\x1b\\b\x1b[?62;4c"]),
        );
        assert_eq!(p.reply, Reply::Ok);
        assert_eq!(p.typed, format!("a{pasted}b").into_bytes());
        assert_eq!(
            typed_events(&p.typed)
                .into_iter()
                .filter(|e| matches!(e, Event::Paste(_)))
                .count(),
            1
        );
        // The reply comes while a paste is open: the read goes on until the paste
        // ends, so none of it reaches the event loop without its start marker.
        let p = read_with(
            TIMEOUT,
            bytes(&[
                "\x1b_Gi=31;OK\x1b\\\x1b[?62;4ca\x1b[200~x\r",
                "y\r\x1b[201~b",
            ]),
        );
        assert_eq!(p.reply, Reply::Ok);
        assert!(!p.timed_out);
        let k = |c| Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        assert_eq!(
            typed_events(&p.typed),
            [k('a'), Event::Paste("x\ry\r".to_owned()), k('b')]
        );
        // A paste open at the timeout is read to its end within the grace.
        let timeout = Duration::from_millis(40);
        let mut chunks = vec![b"a\x1b[200~x\r".to_vec(), b"y\r\x1b[201~".to_vec()].into_iter();
        let mut first = true;
        let p = read_with(timeout, |left| {
            if first {
                // The paste starts after the timeout has passed: only the grace
                // lets the read go on to its end.
                std::thread::sleep(timeout + Duration::from_millis(20));
            } else {
                assert!(left > Duration::ZERO);
            }
            first = false;
            chunks.next().map_or(Read::Quiet, Read::Bytes)
        });
        assert!(p.timed_out);
        assert_eq!(
            typed_events(&p.typed),
            [k('a'), Event::Paste("x\ry\r".to_owned())]
        );
        // A paste cut off at the timeout is kept as it came, and typed as nothing.
        let p = read_with(TIMEOUT, bytes(&["a\x1b[200~x\r"]));
        assert!(p.timed_out);
        assert_eq!(
            typed_events(&p.typed),
            [Event::Key(KeyEvent::new(
                KeyCode::Char('a'),
                KeyModifiers::NONE
            ))]
        );
    }
}
