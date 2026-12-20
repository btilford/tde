//! Agent logos drawn with the kitty graphics protocol, in a two-cell slot.
//!
//! Each logo is uploaded once per run, as PNG, with a virtual placement two cells wide
//! and one row tall (`a=T,U=1,c=2,r=1`). Every row that shows the agent then draws
//! two Unicode placeholder cells (U+10EEEE with row and column diacritics) whose
//! foreground color and third diacritic name the image id. Placeholders are text to
//! tmux, so they survive scrolling, pane moves and redraws, and the image is never
//! sent again for a redraw. Inside tmux every graphics sequence is wrapped in tmux
//! passthrough (`allow-passthrough on`).
//!
//! The slot is [`SLOT_WIDTH`] cells for a logo and for the four known agents'
//! two-letter labels ([`tde_core::agents::label`]), so columns never shift between
//! them. A program tde has no label for keeps its whole name.
//!
//! Whether logos are drawn is decided once at startup ([`decide`]): `icons.agents`,
//! then, inside tmux, `allow-passthrough` and the client terminal's name; outside
//! tmux, a kitty graphics query (`a=q`) the terminal must answer. tmux is never
//! queried: it hands the outer terminal's reply to its active pane, which need not be
//! tde's, so the reply would land as typed text in another program (an agent's prompt). The terminal I/O of the query lives in [`mod@crate::run`]; everything here is
//! pure, so tests check the bytes exactly.

use std::time::{Duration, Instant};

use ratatui::style::{Color as TuiColor, Style};
use ratatui::text::Span;
use tde_core::AgentIconMode;
use tde_core::agents::{SLOT_WIDTH, label};

/// The placeholder character of the kitty graphics protocol.
pub const PLACEHOLDER: char = '\u{10EEEE}';

/// The first 32 row/column diacritics of the kitty graphics protocol
/// (`rowcolumn-diacritics.txt`): index `n` encodes the number `n`.
pub const DIACRITICS: [char; 32] = [
    '\u{305}', '\u{30D}', '\u{30E}', '\u{310}', '\u{312}', '\u{33D}', '\u{33E}', '\u{33F}',
    '\u{346}', '\u{34A}', '\u{34B}', '\u{34C}', '\u{350}', '\u{351}', '\u{352}', '\u{357}',
    '\u{35B}', '\u{363}', '\u{364}', '\u{365}', '\u{366}', '\u{367}', '\u{368}', '\u{369}',
    '\u{36A}', '\u{36B}', '\u{36C}', '\u{36D}', '\u{36E}', '\u{36F}', '\u{483}', '\u{484}',
];

/// The image id the startup query uses. A query stores nothing.
pub const QUERY_ID: u32 = 31;

/// Base64 characters per chunk: the protocol's limit, and small enough for tmux's
/// passthrough buffer.
pub const CHUNK: usize = 4096;

/// Wrap one escape sequence for the terminal outside tmux: `ESC P tmux;`, the
/// sequence with every ESC doubled, `ESC \`. Unchanged outside tmux.
pub fn passthrough(seq: &str, tmux: bool) -> String {
    if tmux {
        format!("\x1bPtmux;{}\x1b\\", seq.replace('\x1b', "\x1b\x1b"))
    } else {
        seq.to_owned()
    }
}

/// The startup probe: a kitty graphics query for a 1x1 RGB image, then a primary
/// device attributes request (`ESC [ c`). Every terminal answers the second, in
/// order, so it ends the wait: a graphics reply before it means kitty graphics work.
/// Inside tmux both go through passthrough in one wrapper: tmux would answer a bare
/// `ESC [ c` itself, at once, before the outer terminal's graphics reply came back.
pub fn query(tmux: bool) -> String {
    passthrough(
        &format!("\x1b_Gi={QUERY_ID},s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[c"),
        tmux,
    )
}

/// Upload a PNG as image `id`, with the virtual placement the placeholders use:
/// [`SLOT_WIDTH`] columns, one row. `q=2` keeps the terminal from answering.
/// Chunked at [`CHUNK`] base64 characters, each chunk its own (wrapped) sequence.
pub fn upload(id: u32, png: &[u8], tmux: bool) -> String {
    let data = crate::run::base64(png);
    let chunks: Vec<&str> = if data.is_empty() {
        vec![""]
    } else {
        // Base64 is ASCII, so byte offsets are char boundaries.
        data.as_bytes()
            .chunks(CHUNK)
            .map(|c| std::str::from_utf8(c).unwrap_or_default())
            .collect()
    };
    let last = chunks.len() - 1;
    let mut out = String::new();
    for (i, chunk) in chunks.iter().enumerate() {
        let more = u8::from(i < last);
        let keys = if i == 0 {
            format!("a=T,U=1,f=100,t=d,i={id},c={SLOT_WIDTH},r=1,q=2,m={more}")
        } else {
            format!("q=2,m={more}")
        };
        out.push_str(&passthrough(&format!("\x1b_G{keys};{chunk}\x1b\\"), tmux));
    }
    out
}

/// An image id for a logo: the high byte from 1 to 31 (a third diacritic), the low
/// byte a 256-color index, both from a hash of the image, so the same logo gets the
/// same id in every tde (two portals in two tmux panes share the outer terminal) and
/// small ids other programs pick are left alone.
pub fn image_id(png: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in png {
        h ^= u32::from(*b);
        h = h.wrapping_mul(0x0100_0193);
    }
    let high = 1 + (h >> 8) % 31;
    (high << 24) | (h & 0xff)
}

/// The two placeholder cells of image `id`, each with its row, column and the id's
/// high byte spelled out, so no cell depends on its neighbor.
pub fn placeholder_cells(id: u32) -> [String; SLOT_WIDTH] {
    let high = DIACRITICS[((id >> 24) as usize).min(DIACRITICS.len() - 1)];
    std::array::from_fn(|col| {
        [PLACEHOLDER, DIACRITICS[0], DIACRITICS[col], high]
            .into_iter()
            .collect()
    })
}

/// The cell foreground that names image `id`: its low byte as a 256-color index
/// (tmux keeps those without truecolor).
pub fn id_color(id: u32) -> TuiColor {
    TuiColor::Indexed((id & 0xff) as u8)
}

/// The images uploaded this run: agent program to image id. Empty draws text
/// labels everywhere.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Slots {
    ids: Vec<(String, u32)>,
}

impl Slots {
    /// No logos: text labels everywhere.
    pub const EMPTY: Self = Self { ids: Vec::new() };

    /// Slots with these uploaded images.
    pub fn new(ids: Vec<(String, u32)>) -> Self {
        Self { ids }
    }

    /// The image id for an agent program, if its logo is uploaded.
    pub fn id(&self, program: &str) -> Option<u32> {
        self.ids.iter().find(|(p, _)| p == program).map(|(_, i)| *i)
    }

    /// The agent's slot: two placeholder cells naming its logo, or its label in
    /// `text` style ([`SLOT_WIDTH`] cells, or an unknown program's whole name).
    pub fn spans(&self, program: &str, text: Style) -> Vec<Span<'static>> {
        match self.id(program) {
            Some(id) => placeholder_cells(id)
                .into_iter()
                .map(|c| Span::styled(c, Style::new().fg(id_color(id))))
                .collect(),
            None => vec![Span::styled(label(program), text)],
        }
    }
}

/// The parts of the environment the decision reads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Env {
    /// Inside tmux (`TMUX` set).
    pub tmux: bool,
    /// tmux's `allow-passthrough` for this pane (`on`, `all`, `off`), when known.
    pub passthrough: Option<String>,
    /// Inside tmux, the terminal of the client tmux draws to
    /// (`#{client_termname}`, for example `xterm-ghostty`), when known.
    pub client_term: Option<String>,
    /// Inside tmux, its `focus-events` option (`1` on, `0` off), when known. Without
    /// it a client that re-attaches sends no focus event to re-upload on.
    pub focus_events: Option<String>,
    /// Standard input and output are a terminal.
    pub tty: bool,
}

impl Env {
    /// Read from the process environment. `passthrough` and `client_term` are
    /// left for the caller, which asks tmux.
    pub fn from_process() -> Self {
        use std::io::IsTerminal as _;
        let set = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
        Self {
            tmux: set("TMUX"),
            passthrough: None,
            client_term: None,
            focus_events: None,
            tty: std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
        }
    }
}

/// What the startup query got back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// The terminal answered `OK`.
    Ok,
    /// The terminal answered with an error, for example `ENOTSUPPORTED`.
    Error(String),
    /// Only the device attributes came back, or nothing before the timeout.
    None,
}

/// Read a probe's answer from the bytes so far: `None` while it is incomplete. A
/// graphics reply for [`QUERY_ID`] counts if it comes before the device attributes
/// reply (`ESC [ ? ... c`), which ends it.
pub fn parse_reply(bytes: &[u8]) -> Option<Reply> {
    let text = String::from_utf8_lossy(bytes);
    let tag = format!("\x1b_Gi={QUERY_ID};");
    let graphics = text.find(&tag).and_then(|at| {
        let body = &text[at + tag.len()..];
        body.find("\x1b\\").map(|end| (at, body[..end].to_owned()))
    });
    let da = text.find("\x1b[?").and_then(|at| {
        text[at..]
            .find(|c: char| c.is_ascii_alphabetic())
            .filter(|i| text[at + i..].starts_with('c'))
            .map(|_| at)
    });
    match (graphics, da) {
        (Some((g, body)), Some(d)) if g < d => Some(if body == "OK" {
            Reply::Ok
        } else {
            Reply::Error(body)
        }),
        (_, Some(_)) => Some(Reply::None),
        (Some((_, body)), None) if body == "OK" => Some(Reply::Ok),
        _ => None,
    }
}

/// The answer once the wait is over: a graphics reply without the device
/// attributes that should follow it still counts (tmux may keep those for itself).
pub fn final_reply(bytes: &[u8]) -> Reply {
    if let Some(r) = parse_reply(bytes) {
        return r;
    }
    let mut ended = bytes.to_vec();
    ended.extend_from_slice(b"\x1b[?0c");
    parse_reply(&ended).unwrap_or(Reply::None)
}

/// Text or logos, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// Logos are drawn.
    pub image: bool,
    /// Why, in words for `tde doctor`.
    pub reason: String,
}

impl Decision {
    fn text(reason: impl Into<String>) -> Self {
        Self {
            image: false,
            reason: reason.into(),
        }
    }

    fn image(reason: impl Into<String>) -> Self {
        Self {
            image: true,
            reason: reason.into(),
        }
    }
}

/// Decide without asking the terminal, where that is possible: `Some` when the
/// config or the environment settles it, `None` when the query must decide.
pub fn decide_early(mode: AgentIconMode, env: &Env) -> Option<Decision> {
    match mode {
        AgentIconMode::Text => return Some(Decision::text("icons.agents is text")),
        AgentIconMode::Image => {
            return Some(Decision::image("icons.agents is image (not checked)"));
        }
        AgentIconMode::Auto => {}
    }
    if env.tmux {
        match env.passthrough.as_deref() {
            Some("on" | "all") => {}
            Some(_) => {
                return Some(Decision::text(
                    "tmux allow-passthrough is off (set -g allow-passthrough on)",
                ));
            }
            None => {
                return Some(Decision::text(
                    "inside tmux, and its allow-passthrough could not be read",
                ));
            }
        }
        // No query inside tmux: the outer terminal's reply comes back as client input,
        // and tmux delivers that to the active pane, which need not be this one. A
        // nav started beside an agent, or a focus change during the wait, would type
        // `Gi=31;OK` and `?62;22;52c` into the agent's prompt. The client terminal's
        // name decides instead.
        match env.client_term.as_deref().filter(|t| !t.is_empty()) {
            Some(t) if kitty_terminal(t) => {
                return Some(Decision::image(format!(
                    "tmux's client terminal {t} draws kitty graphics (not queried)"
                )));
            }
            Some(t) => {
                return Some(Decision::text(format!(
                    "tmux's client terminal {t} is not one known to draw kitty graphics ({})",
                    KITTY_TERMINALS.join(", ")
                )));
            }
            None => {
                return Some(Decision::text(
                    "inside tmux, and its client terminal could not be read",
                ));
            }
        }
    }
    if !env.tty {
        return Some(Decision::text("not a terminal"));
    }
    None
}

/// Terminals known to implement kitty graphics with Unicode placeholders, matched
/// as a part of tmux's `client_termname` (`xterm-ghostty`, `xterm-kitty`).
/// `icons.agents: image` skips the check. Rex and WezTerm set `TERM=xterm-256color`
/// unless their own terminfo is installed, so inside tmux they can look like any
/// other terminal and fall back to text; `icons.agents: image` forces logos there.
pub const KITTY_TERMINALS: [&str; 4] = ["ghostty", "kitty", "rex", "wezterm"];

/// Whether a terminal name is one of [`KITTY_TERMINALS`].
pub fn kitty_terminal(term: &str) -> bool {
    let t = term.to_ascii_lowercase();
    KITTY_TERMINALS.iter().any(|k| t.contains(k))
}

/// Swallows a graphics reply that arrived after the probe stopped waiting (a slow
/// ssh link): the terminal input parser reads `ESC _ G ... ESC \` as Alt+`_`, the
/// reply's characters, then Alt+`\`. Armed only after a probe timed out, and only
/// briefly: it disarms after [`LateReply::WINDOW`], on the first key that does not
/// start a reply, and after one reply. So Alt+`_` is an ordinary key otherwise. A
/// device attributes reply needs nothing: the input parser keeps it out of the key
/// events.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LateReply {
    armed_at: Option<Instant>,
    inside: bool,
    eaten: usize,
}

impl LateReply {
    /// The longest reply swallowed before giving the keys back.
    const MAX: usize = 256;

    /// How long after the probe a late reply is still expected.
    pub const WINDOW: Duration = Duration::from_secs(3);

    /// A filter that swallows one late reply arriving within [`Self::WINDOW`] of
    /// `now`.
    pub const fn armed(now: Instant) -> Self {
        Self {
            armed_at: Some(now),
            inside: false,
            eaten: 0,
        }
    }

    /// Whether the key (`c`, with or without Alt), read at `now`, is part of a late
    /// reply and must not reach the surface.
    pub fn swallow(&mut self, c: char, alt: bool, now: Instant) -> bool {
        let Some(at) = self.armed_at else {
            return false;
        };
        if !self.inside {
            let in_window = now.saturating_duration_since(at) <= Self::WINDOW;
            if in_window && alt && c == '_' {
                self.inside = true;
                self.eaten = 0;
                return true;
            }
            // Too late, or a key of the user's: no reply is coming through here.
            *self = Self::default();
            return false;
        }
        if alt && c == '\\' {
            // One reply per probe: disarm, so a later Alt+_ is a key again.
            *self = Self::default();
            return true;
        }
        self.eaten += 1;
        if self.eaten > Self::MAX {
            *self = Self::default();
        }
        true
    }
}

/// The whole decision: [`decide_early`], else the query's reply (`probe` runs only
/// when it is needed).
pub fn decide(mode: AgentIconMode, env: &Env, probe: impl FnOnce() -> Reply) -> Decision {
    if let Some(d) = decide_early(mode, env) {
        return d;
    }
    match probe() {
        Reply::Ok => Decision::image("the terminal answered the kitty graphics query"),
        Reply::Error(e) => Decision::text(format!(
            "the terminal refused the kitty graphics query: {e}"
        )),
        Reply::None => Decision::text("no reply to the kitty graphics query"),
    }
}

/// What the portal needs to draw logos: the config's mode, the environment and
/// each found logo as PNG. Built by the caller (which finds the logos), carried out
/// by [`mod@crate::run`] once the terminal is in raw mode.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    /// `icons.agents`.
    pub mode: AgentIconMode,
    /// The environment.
    pub env: Env,
    /// Agent program and its logo as PNG bytes.
    pub logos: Vec<(String, Vec<u8>)>,
}

impl Plan {
    /// The image ids for the logos, unique among them.
    pub fn ids(&self) -> Vec<(String, u32)> {
        let mut out: Vec<(String, u32)> = Vec::new();
        for (program, png) in &self.logos {
            let mut id = image_id(png);
            while out.iter().any(|(_, i)| *i == id) {
                id = (id & 0xff00_0000) | ((id + 1) & 0xff);
            }
            out.push((program.clone(), id));
        }
        out
    }

    /// The bytes that upload every logo, and the slots that then draw them.
    pub fn uploads(&self) -> (String, Slots) {
        let ids = self.ids();
        let mut seq = String::new();
        for ((_, png), (_, id)) in self.logos.iter().zip(&ids) {
            seq.push_str(&upload(*id, png, self.env.tmux));
        }
        (seq, Slots::new(ids))
    }
}

pub mod term;

#[cfg(test)]
mod tests;
