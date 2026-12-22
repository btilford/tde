//! Opening TDE surfaces as Rex blocks, and finding the ones tde opened: the Rex side
//! of [`split::Panes`], what `tde layout`, `tde nav --toggle` and
//! `tde context --toggle` call inside Rex.
//!
//! - A window is `<session id> <window id>`: Rex ids hold no spaces.
//! - A block opens with `session.new_split`, anchored at the top split of the
//!   window's tiled layer (or its only block), so it spans the whole edge, as tmux's
//!   `split-window -f` does. It runs tde as argv (`shell: none`), never through the
//!   user's shell.
//! - Rex has no per-block options like tmux's `@tde-…` pane options, so the marks
//!   live in the block's label, which Rex also shows as the block's title, so it
//!   reads as one: `tde · nav (dev)` for the `dev` layout's nav, `tde · nav` for a
//!   toggled one ([`marks::rex_label`]).
//! - Rex sizes splits by ratio, not cells: a size becomes the fraction of the split
//!   it is in, from the window's size and the app's padding, measured each time.
//!   A size is only where a pane starts: a pane this command opens gets its
//!   initial size, and one that was there keeps the size it had, the user's own
//!   if they resized it, after the splits and closes around it.
//! - A marked block counts only while it still runs this tde binary, as Rex's
//!   `process` reports it ([`RexPanes::marked`]).

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use serde_json::{Value, json};
use tde_adapters::mux::Env;
use tde_adapters::mux::rex::SHELL_FLAVOR;
use tde_core::layout::{Side, Surface};
use tde_core::marks;

use crate::split::{Marked, Panes, Split};

/// A ratio Rex accepts: strictly between 0 and 1, with room left on both sides.
const RATIO_MIN: f64 = 0.02;
const RATIO_MAX: f64 = 0.98;

/// The Rex server tde runs in, through the `rex` CLI, never starting one.
#[derive(Debug, Clone, Default)]
pub(crate) struct RexPanes {
    /// `$REX_BLOCK`: the block tde runs in, whose window is the user's.
    block: Option<String>,
    /// `$REX_SESSION`, or the block's session.
    session: Option<String>,
    /// Each window's size, measured once per command before it splits anything:
    /// right after a split a block can still report its old cells for a moment, so
    /// a size measured then would be too large.
    sizes: RefCell<HashMap<String, (u16, u16)>>,
    /// The last block this command opened, until the app has drawn it: the first
    /// [`Panes::resize`] after that waits for it ([`RexPanes::settle`]).
    opened: RefCell<Option<String>>,
    /// The cells the app's padding takes from a block, by window and axis (true for
    /// columns), fitted once per command ([`RexPanes::measure`]) and reused after:
    /// a size the app has not redrawn since an earlier pass would count it again.
    /// It depends on the screen, the window and the app's settings, so it is never
    /// a constant.
    pads: RefCell<HashMap<(String, bool), f64>>,
    /// Each block's terminal (columns, rows) when this command first measured its
    /// window, before it split or closed anything: a pane that was there keeps that
    /// size, the user's own if they resized it, and only a pane this command opens
    /// gets its initial size.
    before: RefCell<HashMap<String, (u64, u64)>>,
    /// The server as the seen file keys it ([`server_key`]), found once per command.
    server_key: OnceCell<String>,
}

/// How long to wait for the app to draw a block just opened, before its terminal
/// reports the size it shows. A window no app shows never gets there.
const SETTLE: Duration = Duration::from_millis(1500);

/// How often to ask while waiting.
const SETTLE_STEP: Duration = Duration::from_millis(50);

/// The most cells the app's padding and borders take from a block on one axis.
/// More than that is a size the app has not caught up with, never padding.
const CHROME_MAX: i64 = 8;

/// Which Rex server a `rex` call talks to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Server {
    /// The one `$REX_SERVER` names, or the default when it is unset.
    Env,
    /// The default one, whatever `$REX_SERVER` names.
    Default,
}

impl RexPanes {
    /// The Rex this process runs in.
    pub(crate) fn current(env: &Env) -> Self {
        Self {
            block: env.rex_block.clone(),
            session: env.rex_session.clone(),
            sizes: RefCell::default(),
            opened: RefCell::default(),
            pads: RefCell::default(),
            before: RefCell::default(),
            server_key: OnceCell::new(),
        }
    }

    /// This command's server as the seen file keys it ([`server_key`]): the
    /// default one is asked for its endpoint only when `$REX_SERVER` names one.
    /// The endpoint it gives is remembered ([`DEFAULT_FILE`]), for a later command
    /// whose `rex server status` fails: on macOS no runtime dir names the default
    /// socket, so that is how a toggle and a fill still agree there.
    fn seen_key(&self) -> &str {
        self.server_key.get_or_init(|| {
            let var = |k| std::env::var(k).ok();
            let local = tde_adapters::mux::rex_control::local_socket(
                var("REX_RUNTIME_DIR").as_deref(),
                var("XDG_RUNTIME_DIR").as_deref(),
            );
            server_key(var("REX_SERVER").as_deref(), local.as_deref(), || {
                let remembered = tde_store::state_dir().ok().map(|d| d.join(DEFAULT_FILE));
                default_endpoint(remembered.as_deref(), || {
                    // The default server, as `rex` finds it with no `$REX_SERVER`.
                    let out = self
                        .run_on(
                            &["--timeout", "3s", "server", "status", "--json"],
                            Server::Default,
                        )
                        .ok()?;
                    let v: Value = serde_json::from_str(&out).ok()?;
                    str_at(&v, &["endpoint"])
                })
            })
        })
    }

    /// Run `rex` with `args` (after `--autostart=false`) and return what it printed.
    fn run(&self, args: &[&str]) -> Result<String> {
        self.run_on(args, Server::Env)
    }

    /// [`RexPanes::run`] on `server`.
    fn run_on(&self, args: &[&str], server: Server) -> Result<String> {
        let out = tde_adapters::runner::output_of("rex", |c| {
            if server == Server::Default {
                c.env_remove("REX_SERVER");
            }
            c.arg("--autostart=false").args(args);
        })
        .context("running rex")?;
        if !out.status.success() {
            bail!(
                "rex {}: {}",
                args.first().unwrap_or(&""),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// `rex api call <method> <input>`, its answer as JSON.
    fn call(&self, method: &str, input: &Value) -> Result<Value> {
        let out = self.run(&["api", "call", method, &input.to_string()])?;
        if out.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&out).with_context(|| format!("bad JSON from rex {method}"))
    }

    /// `rex … --json`, as JSON.
    fn json(&self, args: &[&str]) -> Result<Value> {
        let out = self.run(args)?;
        serde_json::from_str(&out).with_context(|| format!("bad JSON from rex {}", args.join(" ")))
    }

    /// `session.view` of `session`.
    fn view(&self, session: &str) -> Result<Value> {
        self.call("session.view", &json!({ "session_id": session }))
    }

    /// The user's window: the one of the block tde runs in, else the active window
    /// of its session.
    pub(crate) fn window(&self) -> Result<String> {
        if let Some(block) = &self.block {
            let v = self.json(&["block", "inspect", block, "--json"])?;
            let session = str_at(&v, &["session_id"]);
            let window = v.get("block").and_then(|b| str_at(b, &["window_id"]));
            if let (Some(s), Some(w)) = (session, window) {
                return Ok(format!("{s} {w}"));
            }
        }
        let Some(session) = &self.session else {
            bail!("no Rex session: neither $REX_BLOCK nor $REX_SESSION names one");
        };
        let view = self.view(session)?;
        let window = str_at(&view, &["active_window_id"])
            .with_context(|| format!("rex gave no active window for {session}"))?;
        Ok(format!("{session} {window}"))
    }

    /// The active window of every session but `window`'s, as `"<session>
    /// <window>"`.
    pub(crate) fn other_sessions_windows(&self, window: &str) -> Result<Vec<String>> {
        let own = window.split(' ').next().unwrap_or_default();
        let list = self.json(&["ls", "--json"])?;
        let mut out = Vec::new();
        for s in list
            .get("sessions")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            let Some(session) = str_at(s, &["session_id"]).filter(|s| s != own) else {
                continue;
            };
            // A session that cannot be viewed (it just ended) is passed over.
            if let Some(w) = self
                .view(&session)
                .ok()
                .and_then(|v| str_at(&v, &["active_window_id"]))
            {
                out.push(format!("{session} {w}"));
            }
        }
        Ok(out)
    }

    /// The window `window` names, from its session's view, and that view.
    fn window_view(&self, window: &str) -> Result<(String, Value)> {
        let (session, id) = split_window(window)?;
        let view = self.view(session)?;
        let w = window_in(&view, id)
            .cloned()
            .with_context(|| format!("no window {id} in {session}"))?;
        Ok((session.to_owned(), w))
    }

    /// The program `block` runs, as Rex's `process` reports it: `None` when it runs
    /// none or the server no longer has it (no nav, whatever its label says).
    fn child(&self, block: &str) -> Result<Option<Value>> {
        let v = match self.json(&["block", "call", "-b", block, "process"]) {
            Ok(v) => v,
            Err(e) if is_gone(&e) => return Ok(None),
            Err(e) => return Err(e),
        };
        Ok(v.get("child").filter(|c| !c.is_null()).cloned())
    }

    /// Whether `block` runs `exe`, as Rex's `process` reports its program. A server
    /// that cannot say is taken at the label's word.
    fn runs(&self, block: &str, exe: &Path) -> bool {
        let child = match self.child(block) {
            Ok(Some(c)) => c,
            Ok(None) => return false,
            Err(_) => return true,
        };
        ["path", "invoked_path"]
            .iter()
            .filter_map(|k| str_at(&child, &[k]))
            .any(|p| same_file(Path::new(&p), exe))
    }

    /// The window's size in cells, measured the first time this command asks
    /// ([`RexPanes::measure`]) and the same after.
    fn size_of(&self, window: &Value) -> Result<(u16, u16)> {
        let id = str_at(window, &["window_id"]).unwrap_or_default();
        if let Some(s) = self.sizes.borrow().get(&id) {
            return Ok(*s);
        }
        let s = self.measure(window)?;
        self.sizes.borrow_mut().insert(id, s);
        Ok(s)
    }

    /// The window's size in cells, and the padding the app takes from a block on
    /// each axis when it can tell ([`RexPanes::pads`]).
    ///
    /// Rex has no window size. Along a row of blocks, each one's terminal is its
    /// share of the window less the app's padding: two or more blocks there give
    /// both ([`fit`]). A row of one block is the whole width, with no padding.
    fn measure(&self, window: &Value) -> Result<(u16, u16)> {
        let layout = tiled_layout(window).context("the window has no tiled layer")?;
        let blocks = leaves(layout);
        if blocks.is_empty() {
            bail!("the window has no blocks");
        }
        let mut shown = Vec::new();
        for (b, rect) in &blocks {
            let size = match self.json(&["block", "call", "-b", b, "size"]) {
                Ok(v) => v,
                // A block gone since the view was read has no share to measure.
                Err(e) if is_gone(&e) => continue,
                Err(e) => return Err(e),
            };
            let cols = size.get("columns").and_then(Value::as_u64);
            let rows = size.get("rows").and_then(Value::as_u64);
            match (cols, rows) {
                (Some(c), Some(r)) => {
                    self.before.borrow_mut().insert(b.clone(), (c, r));
                    shown.push((*rect, c, r));
                }
                _ => bail!("rex gave no size for {b}"),
            }
        }
        let id = str_at(window, &["window_id"]).unwrap_or_default();
        let mut whole = [0_u16; 2];
        for (axis, cols) in [(0, true), (1, false)] {
            // Rex sizes only what it shows: a session the app is not on has none.
            let (cells, pad) = axis_of(&shown, cols).ok_or_else(|| {
                anyhow::Error::new(crate::split::NotShown(id.clone()))
                    .context(format!("rex gave a size of 0 in {id}"))
            })?;
            whole[axis] = cells;
            if let Some(p) = pad {
                self.pads.borrow_mut().insert((id.clone(), cols), p);
            }
        }
        Ok((whole[0], whole[1]))
    }
}

impl Panes for RexPanes {
    fn other_sessions_windows(&self, window: &str) -> Result<Vec<String>> {
        RexPanes::other_sessions_windows(self, window)
    }

    fn all_windows(&self) -> Result<Vec<String>> {
        let list = self.json(&["ls", "--json"])?;
        let mut out = Vec::new();
        for s in list
            .get("sessions")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            let Some(session) = str_at(s, &["session_id"]) else {
                continue;
            };
            // A session that cannot be viewed fails the list: a partial one would
            // prune that session's seen windows and reopen a nav the user closed.
            let view = self.view(&session)?;
            out.extend(window_ids(&view).map(|w| format!("{session} {w}")));
        }
        Ok(out)
    }

    /// Every window and whether it was seen: one read of the seen file. Rex has
    /// no window options: the seen windows are lines of a file in the state dir
    /// ([`SEEN_FILE`]).
    fn windows_seen(&self) -> Result<Vec<(String, bool)>> {
        let windows = self.all_windows()?;
        let seen = read_seen(&seen_path()?, self.seen_key())?;
        Ok(windows
            .into_iter()
            .map(|w| {
                let s = seen.contains(&w);
                (w, s)
            })
            .collect())
    }

    fn set_seen(&self, window: &str) -> Result<()> {
        self.set_seen_many(&[window.to_owned()])
    }

    fn set_seen_many(&self, windows: &[String]) -> Result<()> {
        add_seen_many(&seen_path()?, self.seen_key(), windows)
    }

    fn prune_seen(&self, live: &[String]) -> Result<()> {
        prune_seen(&seen_path()?, self.seen_key(), live)
    }

    /// Not the status bar: the Rex app gives a block at least about 5 rows, so a
    /// 1-row bar would be a band of empty rows.
    fn keeps(&self, surface: Surface) -> bool {
        surface != Surface::Status
    }

    fn marked(&self, window: &str, mark: &str, word: &str) -> Result<Vec<Marked>> {
        let (_, w) = self.window_view(window)?;
        let exe = std::env::current_exe().context("finding the tde binary")?;
        Ok(labeled(&w, mark, word)
            .into_iter()
            .filter(|m| self.runs(&m.id, &exe))
            .collect())
    }

    fn marked_by_any(&self, window: &str, mark: &str, word: &str) -> Result<Vec<Marked>> {
        Ok(self
            .marked_many_by_any(window, &[mark], word)?
            .pop()
            .unwrap_or_default())
    }

    /// One view of the window for every mark, and each block's program asked once.
    fn marked_many_by_any(
        &self,
        window: &str,
        marks: &[&str],
        word: &str,
    ) -> Result<Vec<Vec<Marked>>> {
        let (_, w) = self.window_view(window)?;
        let mut runs: HashMap<String, bool> = HashMap::new();
        Ok(marks
            .iter()
            .map(|mark| {
                labeled(&w, mark, word)
                    .into_iter()
                    // Any program counts; a server that cannot say is taken at the
                    // label's word.
                    .filter(|m| {
                        *runs
                            .entry(m.id.clone())
                            .or_insert_with(|| !matches!(self.child(&m.id), Ok(None)))
                    })
                    .collect()
            })
            .collect())
    }

    fn window_size(&self, window: &str) -> Result<(u16, u16)> {
        let (_, w) = self.window_view(window)?;
        self.size_of(&w)
    }

    fn open(
        &self,
        window: &str,
        split: Split,
        argv: &[String],
        mark: &str,
        value: &str,
    ) -> Result<String> {
        let (session, w) = self.window_view(window)?;
        let layout = tiled_layout(&w).context("the window has no tiled layer")?;
        let anchor = top_anchor(layout).context("the window has no blocks")?;
        let (cols, rows) = self.size_of(&w)?;
        let whole = if split.side.beside() { cols } else { rows };
        let word = surface_word(argv);
        let options = block_options(
            argv,
            crate::peek::runs_tde(argv),
            std::env::current_dir().ok().as_deref(),
            |k| std::env::var(k).ok().filter(|v| !v.is_empty()),
        );
        let input = json!({
            "session_id": session,
            "anchor_id": anchor,
            "direction": direction(split.side),
            "side": if before(split.side) { "before" } else { "after" },
            "ratio": new_ratio(split.side, split.size, whole),
            "focus": !split.detached,
            "layout": { "block": {
                "flavor": SHELL_FLAVOR,
                "label": marks::rex_label(word, &[(mark.to_owned(), value.to_owned())]),
                "options": options,
            }},
        });
        let out = self.call("session.new_split", &input)?;
        let id = out
            .get("block_ids")
            .and_then(Value::as_array)
            .and_then(|b| b.first())
            .and_then(Value::as_str)
            .map(str::to_owned)
            .context("rex opened no block")?;
        self.opened.replace(Some(id.clone()));
        Ok(id)
    }

    fn resize(&self, pane: &str, split: Split) -> Result<()> {
        self.settle();
        let session = self.session_of(pane)?;
        let view = self.view(&session)?;
        let w = window_holding(&view, pane).with_context(|| format!("{pane} is in no window"))?;
        let layout = tiled_layout(w).with_context(|| format!("{pane} is not tiled"))?;
        let (cols, rows) = self.size_of(w)?;
        let whole = if split.side.beside() { cols } else { rows };
        let border = border_of(layout, pane, split.side)
            .with_context(|| format!("{pane} is not beside the {} edge", split.side.name()))?;
        // The app's padding and borders come out of the block's share: ask for that
        // much more, so its terminal gets the size.
        // A pane that was there keeps its size; one this command opened gets the
        // size it asks for.
        let cells = self
            .before
            .borrow()
            .get(pane)
            .and_then(|(c, r)| u16::try_from(if split.side.beside() { *c } else { *r }).ok())
            .unwrap_or(split.size);
        let size = f64::from(cells) + self.padding(w, split.side.beside());
        let input = json!({
            "session_id": session,
            "before_block_id": border.before_block,
            "after_block_id": border.after_block,
            "direction": direction(split.side),
            "ratio": border.ratio(split.side, size, whole),
        });
        self.call("session.resize_pane", &input).map(drop)
    }

    /// [`Panes::open`]: Rex has no per-pane dim to switch off ([`Panes::undim`]).
    fn open_undimmed(
        &self,
        window: &str,
        split: Split,
        argv: &[String],
        mark: &str,
        value: &str,
    ) -> Result<String> {
        self.open(window, split, argv, mark, value)
    }

    /// Rex fades unfocused panes by an app setting (Inactive Panes opacity), not
    /// a remap tde could switch off per pane: nothing to do.
    fn undim(&self, _: &str) -> Result<()> {
        Ok(())
    }

    fn kill(&self, pane: &str) -> Result<()> {
        match self.run(&["block", "close", pane]) {
            Ok(_) => Ok(()),
            // Already closed (by hand, or a restart): what was asked is done.
            Err(e) if is_gone(&e) => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn set_mark(&self, pane: &str, mark: &str, value: Option<&str>) -> Result<()> {
        let v = self.json(&["block", "inspect", pane, "--json"])?;
        let session =
            str_at(&v, &["session_id"]).with_context(|| format!("no session for {pane}"))?;
        let label = v
            .get("block")
            .and_then(|b| str_at(b, &["label"]))
            .unwrap_or_default();
        let (word, mut marks) = marks::rex_label_marks(&label).unwrap_or_default();
        marks.retain(|(m, _)| m != mark);
        if let Some(v) = value {
            marks.push((mark.to_owned(), v.to_owned()));
        }
        let label = marks::rex_label(&word, &marks);
        self.call(
            "session.set_block_label",
            &json!({ "session_id": session, "block_id": pane, "label": label }),
        )
        .map(drop)
    }

    fn spans(&self, pane: &str, side: Side) -> Result<bool> {
        let session = self.session_of(pane)?;
        let view = self.view(&session)?;
        let Some(layout) = window_holding(&view, pane).and_then(tiled_layout) else {
            return Ok(false);
        };
        Ok(leaves(layout)
            .into_iter()
            .find(|(b, _)| b == pane)
            .is_some_and(|(_, rect)| spans_rect(rect, side)))
    }
}

impl RexPanes {
    /// Wait, once after opening blocks, until the app has drawn the last one at its
    /// place in the layout: its terminal is the app's (it has an owner) and as wide
    /// as its share of the window, give or take the padding. Before that a block
    /// reports a new block's placeholder, or the layout before the split.
    fn settle(&self) {
        let Some(block) = self.opened.take() else {
            return;
        };
        let start = std::time::Instant::now();
        while start.elapsed() < SETTLE {
            if self.drawn(&block).unwrap_or(false) {
                return;
            }
            std::thread::sleep(SETTLE_STEP);
        }
    }

    /// Whether the app shows the window of `block` as the layout has it, every
    /// tiled block of it at its share: see [`RexPanes::settle`]. A split resizes
    /// the blocks beside the new one too.
    fn drawn(&self, block: &str) -> Result<bool> {
        let view = self.view(&self.session_of(block)?)?;
        let Some(w) = window_holding(&view, block) else {
            return Ok(false);
        };
        let (cols, _) = self.size_of(w)?;
        for (b, rect) in tiled_layout(w).map(leaves).unwrap_or_default() {
            let size = self.json(&["block", "call", "-b", &b, "size"])?;
            if size.get("owner").is_none_or(Value::is_null) {
                return Ok(false);
            }
            let shown = size.get("columns").and_then(Value::as_u64).unwrap_or(0);
            if !drawn_at(rect[2], cols, shown) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The cells the app's padding takes from a block of `window` on one axis
    /// (`cols` or rows): fitted when the window was measured, else from the window
    /// as the app shows it now, once two blocks share the axis. 0 until then.
    fn padding(&self, window: &Value, cols: bool) -> f64 {
        let id = str_at(window, &["window_id"]).unwrap_or_default();
        if let Some(p) = self.pads.borrow().get(&(id.clone(), cols)) {
            return *p;
        }
        let Some(layout) = tiled_layout(window) else {
            return 0.0;
        };
        let shown: Vec<_> = leaves(layout)
            .into_iter()
            .filter_map(|(b, rect)| {
                let size = self.json(&["block", "call", "-b", &b, "size"]).ok()?;
                Some((
                    rect,
                    size.get("columns")?.as_u64()?,
                    size.get("rows")?.as_u64()?,
                ))
            })
            .collect();
        match axis_of(&shown, cols) {
            Some((_, Some(p))) => {
                self.pads.borrow_mut().insert((id, cols), p);
                p
            }
            _ => 0.0,
        }
    }

    /// The session `pane` (a block) is in.
    fn session_of(&self, pane: &str) -> Result<String> {
        let v = self.json(&["block", "inspect", pane, "--json"])?;
        str_at(&v, &["session_id"]).with_context(|| format!("no session for {pane}"))
    }
}

/// `<session> <window>` split in two.
fn split_window(window: &str) -> Result<(&str, &str)> {
    window
        .split_once(' ')
        .with_context(|| format!("not a Rex window: {window:?}"))
}

/// The string at the first of `keys` that `v` has.
fn str_at(v: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| v.get(*k).and_then(Value::as_str))
        .map(str::to_owned)
}

/// Whether `a` and `b` are one file, comparing their real paths.
fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// The options of a terminal block that runs `argv` in `cwd`.
///
/// - `shell: none` and `login: false`: tde runs as the block's own program, never
///   through a shell or `login`, so Rex's `process` names it ([`RexPanes::runs`]).
/// - Without a login shell the block gets the server's environment, so it gets this
///   command's `PATH` (git, rex and the rest, found as here), `$REX_SERVER` (the
///   surface talks to this server), and what a tmux split gets passed on
///   ([`crate::peek::passed_on`]: the same home, state and config, and the daemon
///   when `tde` says the block runs tde); `$REX_BIN_DIR` goes in front of `PATH`,
///   for `rex`.
fn block_options(
    argv: &[String],
    tde: bool,
    cwd: Option<&Path>,
    var: impl Fn(&str) -> Option<String>,
) -> Value {
    let mut options = json!({ "shell": "none", "login": false, "command": argv });
    if let Some(cwd) = cwd {
        options["cwd"] = json!(cwd.display().to_string());
    }
    let mut env = serde_json::Map::new();
    for k in ["PATH", "REX_SERVER"]
        .into_iter()
        .chain(crate::peek::passed_on(tde))
    {
        if let Some(v) = var(k) {
            env.insert(k.to_owned(), json!(v));
        }
    }
    if !env.is_empty() {
        options["env"] = Value::Object(env);
    }
    if let Some(dir) = var("REX_BIN_DIR") {
        options["path_prepend"] = json!([PathBuf::from(dir).display().to_string()]);
    }
    options
}

/// The surface a tde argv starts: the word after `<exe> --config <path>`.
fn surface_word(argv: &[String]) -> &str {
    let rest = match argv.get(1).map(String::as_str) {
        Some("--config") => argv.get(3),
        _ => argv.get(1),
    };
    rest.map_or("", String::as_str)
}

/// Whether `err` is Rex saying the block it was asked about does not exist:
/// `block target "block:<id>" not found`.
fn is_gone(err: &anyhow::Error) -> bool {
    let text = err.to_string();
    text.contains("block target") && text.contains("not found")
}

/// The blocks of `window` (every layer) whose label carries `mark` with a value,
/// started as the surface `word` (any, when it is empty).
fn labeled(window: &Value, mark: &str, word: &str) -> Vec<Marked> {
    let layers = window.get("layers").and_then(Value::as_array);
    layers
        .into_iter()
        .flatten()
        .filter_map(|l| l.get("blocks").and_then(Value::as_array))
        .flatten()
        .filter_map(|b| {
            let id = str_at(b, &["block_id"])?;
            let (w, marks) = marks::rex_label_marks(&str_at(b, &["label"])?)?;
            if !word.is_empty() && w != word {
                return None;
            }
            let (_, value) = marks
                .into_iter()
                .find(|(m, v)| m == mark && !v.is_empty())?;
            Some(Marked { id, value })
        })
        .collect()
}

/// The ids of a session view's windows.
fn window_ids(view: &Value) -> impl Iterator<Item = String> + '_ {
    view.get("windows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|w| str_at(w, &["window_id"]))
}

/// The state file of the Rex windows `nav.every_window` has seen, one
/// `<server>\t<session id> <window id>` a line, `<server>` as `$REX_SERVER` names
/// it ([`server_key`]). A line with no tab (an older build's) is the local
/// server's.
const SEEN_FILE: &str = "nav-seen-rex";

fn seen_path() -> Result<PathBuf> {
    Ok(tde_store::state_dir()?.join(SEEN_FILE))
}

/// The state file holding the endpoint the default Rex server last gave
/// ([`default_endpoint`]).
const DEFAULT_FILE: &str = "rex-default-endpoint";

/// The default server's endpoint: what `ask` (its `rex server status`) gives, kept
/// in the file at `remembered`; or, when `ask` gives none (no server answers, or
/// it times out), what that file kept from the last time one did. A file that
/// cannot be read or written is no endpoint, never an error.
fn default_endpoint(
    remembered: Option<&Path>,
    ask: impl FnOnce() -> Option<String>,
) -> Option<String> {
    let kept = || {
        let s = std::fs::read_to_string(remembered?).ok()?;
        let s = s.trim();
        (!s.is_empty()).then(|| s.to_owned())
    };
    let Some(now) = ask() else {
        return kept();
    };
    if let Some(path) = remembered
        && kept().as_deref() != Some(now.as_str())
    {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // Through a rename, so a reader never sees it half written.
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        if std::fs::write(&tmp, format!("{now}\n")).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
    Some(now)
}

/// A Rex server as the seen file keys it, one key per server however it is
/// spelled: `raw` is `$REX_SERVER`. Unset, or naming the local server, it is the
/// empty key, as an older build's line is. The local server is the one at `local`,
/// the socket the environment names for it
/// ([`tde_adapters::mux::rex_control::local_socket`]), or the endpoint `default`
/// gives (what `rex` finds with no `$REX_SERVER`, or failing that what it found
/// last; asked only when `raw` is set and is not `local`). The first needs no
/// server to answer, so a `rex server status` that fails or times out cannot give
/// one command another key than the next. Any other is its socket path,
/// percent-decoded from a `unix://` address, or the address as given when it is
/// not a Unix socket.
fn server_key(
    raw: Option<&str>,
    local: Option<&str>,
    default: impl FnOnce() -> Option<String>,
) -> String {
    let Some(raw) = raw.filter(|s| !s.is_empty()) else {
        return String::new();
    };
    let path =
        |s: &str| tde_adapters::mux::rex_control::unix_url_path(s).unwrap_or_else(|| s.to_owned());
    let key = path(raw);
    if local == Some(key.as_str()) || default().is_some_and(|d| path(&d) == key) {
        return String::new();
    }
    // A tab or newline would break the file's lines.
    key.replace(['\t', '\n'], " ")
}

/// The lines of the seen file at `path` as (server, window).
fn read_seen_lines(path: &Path) -> Result<Vec<(String, String)>> {
    match std::fs::read_to_string(path) {
        Ok(s) => Ok(s
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| match l.split_once('\t') {
                Some((server, w)) => (server.to_owned(), w.to_owned()),
                None => (String::new(), l.to_owned()),
            })
            .collect()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// The windows of `server` the seen file at `path` holds.
fn read_seen(path: &Path, server: &str) -> Result<std::collections::HashSet<String>> {
    Ok(read_seen_lines(path)?
        .into_iter()
        .filter(|(s, _)| s == server)
        .map(|(_, w)| w)
        .collect())
}

/// The seen file at `path` locked for this process alone, until the guard is
/// dropped: a prune's read and rename, and a mark's read and append, never
/// interleave, so neither loses the other's line. The lock is on a file of its
/// own, since a prune replaces the seen file.
fn lock_seen(path: &Path) -> Result<std::fs::File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let lock = path.with_extension("lock");
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock)
        .with_context(|| format!("opening {}", lock.display()))?;
    f.lock()
        .with_context(|| format!("locking {}", lock.display()))?;
    Ok(f)
}

/// Mark `window` of `server` seen in the file at `path`, once.
#[cfg(test)]
fn add_seen(path: &Path, server: &str, window: &str) -> Result<()> {
    add_seen_many(path, server, &[window.to_owned()])
}

/// Mark each of `windows` of `server` seen in the file at `path`, once: one lock,
/// one read and one append for all of them.
fn add_seen_many(path: &Path, server: &str, windows: &[String]) -> Result<()> {
    use std::io::Write as _;
    if windows.is_empty() {
        return Ok(());
    }
    let _lock = lock_seen(path)?;
    let mut seen = read_seen(path, server)?;
    let text: String = windows
        .iter()
        .filter(|w| seen.insert((*w).clone()))
        .map(|w| format!("{server}\t{w}\n"))
        .collect();
    if text.is_empty() {
        return Ok(());
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    f.write_all(text.as_bytes())
        .with_context(|| format!("writing {}", path.display()))
}

/// Forget the windows of `server` not in `live`; every other server's lines are
/// kept as they are.
fn prune_seen(path: &Path, server: &str, live: &[String]) -> Result<()> {
    let _lock = lock_seen(path)?;
    let lines = read_seen_lines(path)?;
    let kept: Vec<&(String, String)> = lines
        .iter()
        .filter(|(s, w)| s != server || live.contains(w))
        .collect();
    if kept.len() == lines.len() {
        return Ok(());
    }
    // Through a rename, so a reader never sees it half written.
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let text: String = kept.iter().map(|(s, w)| format!("{s}\t{w}\n")).collect();
    std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))
}

/// The window `id` of a session's view.
fn window_in<'a>(view: &'a Value, id: &str) -> Option<&'a Value> {
    view.get("windows")?
        .as_array()?
        .iter()
        .find(|w| w.get("window_id").and_then(Value::as_str) == Some(id))
}

/// The window of a session's view that holds `block` in any layer.
fn window_holding<'a>(view: &'a Value, block: &str) -> Option<&'a Value> {
    view.get("windows")?.as_array()?.iter().find(|w| {
        w.get("layers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|l| l.get("blocks").and_then(Value::as_array))
            .flatten()
            .any(|b| b.get("block_id").and_then(Value::as_str) == Some(block))
    })
}

/// The layout tree of a window's tiled layer.
fn tiled_layout(window: &Value) -> Option<&Value> {
    window
        .get("layers")?
        .as_array()?
        .iter()
        .find(|l| l.get("kind").and_then(Value::as_str) == Some("tiled"))?
        .get("layout")
}

/// A layout node's rectangle, `[x, y, w, h]` as fractions of the layer.
fn rect(node: &Value) -> Option<[f64; 4]> {
    let r = node.get("rect")?.as_array()?;
    let f = |i: usize| r.get(i).and_then(Value::as_f64);
    Some([f(0)?, f(1)?, f(2)?, f(3)?])
}

/// Every block of a layout tree with its rectangle, in layout order.
fn leaves(node: &Value) -> Vec<(String, [f64; 4])> {
    let mut out = Vec::new();
    collect_leaves(node, &mut out);
    out
}

fn collect_leaves(node: &Value, out: &mut Vec<(String, [f64; 4])>) {
    if let (Some(b), Some(r)) = (node.get("block_id").and_then(Value::as_str), rect(node)) {
        out.push((b.to_owned(), r));
    } else if let Some(s) = node.get("split") {
        for side in ["before", "after"] {
            if let Some(n) = s.get(side) {
                collect_leaves(n, out);
            }
        }
    }
}

/// What a new block anchors at to span the whole layer: the top split, or the one
/// block of a layer that has no split.
fn top_anchor(layout: &Value) -> Option<String> {
    layout
        .get("split")
        .and_then(|s| str_at(s, &["split_id"]))
        .or_else(|| str_at(layout, &["block_id"]))
}

/// One axis of a window from its blocks (`rect`, columns, rows) as the app shows
/// them: its cells, and the padding the app takes from each block on it when two
/// or more blocks share it. On the columns axis the blocks of the top row tile the
/// width; on the rows axis, those of the left column the height. `None` for a
/// window that reports no cells.
fn axis_of(blocks: &[([f64; 4], u64, u64)], cols: bool) -> Option<(u16, Option<f64>)> {
    const E: f64 = 1e-6;
    let (at, len) = if cols { (1, 2) } else { (0, 3) };
    let first = blocks
        .iter()
        .map(|(r, ..)| r[at])
        .fold(f64::INFINITY, f64::min);
    #[allow(clippy::cast_precision_loss)]
    let line: Vec<(f64, f64)> = blocks
        .iter()
        .filter(|(r, ..)| (r[at] - first).abs() < E && r[len] > E)
        .map(|(r, c, rw)| (r[len], if cols { *c } else { *rw } as f64))
        .collect();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let cells = |w: f64| u16::try_from(w.round() as u64).ok().filter(|c| *c > 0);
    if let Some((whole, pad)) = fit(&line) {
        #[allow(clippy::cast_precision_loss)]
        let pad = Some(pad).filter(|p| (0.0..=CHROME_MAX as f64).contains(p));
        return Some((cells(whole)?, pad));
    }
    // One block on the axis (or all alike): its share is the whole of it.
    let (share, shown) = line.iter().copied().max_by(|a, b| a.0.total_cmp(&b.0))?;
    Some((cells(shown / share)?, None))
}

/// The window's cells and the padding per block from points (share, cells shown)
/// along one axis, where cells shown = share × window − padding: a least-squares
/// line. `None` with fewer than two different shares.
fn fit(points: &[(f64, f64)]) -> Option<(f64, f64)> {
    if points.len() < 2 {
        return None;
    }
    #[allow(clippy::cast_precision_loss)]
    let n = points.len() as f64;
    let mx = points.iter().map(|p| p.0).sum::<f64>() / n;
    let my = points.iter().map(|p| p.1).sum::<f64>() / n;
    let var: f64 = points.iter().map(|p| (p.0 - mx).powi(2)).sum();
    if var < 1e-9 {
        return None;
    }
    let cov: f64 = points.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
    let whole = cov / var;
    Some((whole, whole * mx - my))
}

/// Whether a terminal `shown` columns wide fills `share` of a `whole`-column
/// window, give or take the app's padding.
fn drawn_at(share: f64, whole: u16, shown: u64) -> bool {
    #[allow(clippy::cast_possible_truncation)]
    let cells = (share * f64::from(whole) + 1e-6).floor() as i64;
    (0..=CHROME_MAX).contains(&(cells - i64::try_from(shown).unwrap_or(i64::MAX)))
}

/// Rex's split direction for a block on `side`.
fn direction(side: Side) -> &'static str {
    if side.beside() {
        "horizontal"
    } else {
        "vertical"
    }
}

/// Whether a block on `side` is the before (left or top) part of its split.
fn before(side: Side) -> bool {
    matches!(side, Side::Left | Side::Top)
}

/// `size` cells of `whole` as a fraction Rex takes.
fn fraction(size: f64, whole: f64) -> f64 {
    if whole <= 0.0 {
        return 0.5;
    }
    (size / whole).clamp(RATIO_MIN, RATIO_MAX)
}

/// The ratio (the before part's share) of a new split at the top of the layer that
/// gives the new block `size` cells of the window's `whole`.
fn new_ratio(side: Side, size: u16, whole: u16) -> f64 {
    let f = fraction(f64::from(size), f64::from(whole));
    if before(side) { f } else { 1.0 - f }
}

/// Whether a block's rectangle spans `side`'s edge of the layer: full height along
/// the left or right edge, full width along the top or bottom.
fn spans_rect([x, y, w, h]: [f64; 4], side: Side) -> bool {
    const E: f64 = 1e-6;
    let (left, top) = (x.abs() < E, y.abs() < E);
    let (right, bottom) = ((x + w - 1.0).abs() < E, (y + h - 1.0).abs() < E);
    match side {
        Side::Left => left && top && bottom,
        Side::Right => right && top && bottom,
        Side::Top => top && left && right,
        Side::Bottom => bottom && left && right,
    }
}

/// The border that sizes a block on its side: the nearest split above it in the
/// side's direction that has the block on the side's part, a block of each part
/// (what `session.resize_pane` names a border by), and the split's extent as a
/// fraction of the layer.
#[derive(Debug, PartialEq)]
struct Border {
    before_block: String,
    after_block: String,
    /// The split's width (or height) as a fraction of the layer's.
    extent: f64,
}

impl Border {
    /// The ratio that gives the block `size` cells of the window's `whole`.
    fn ratio(&self, side: Side, size: f64, whole: u16) -> f64 {
        let f = fraction(size, f64::from(whole) * self.extent);
        if before(side) { f } else { 1.0 - f }
    }
}

/// [`Border`] of `block` on `side`, in `layout`.
fn border_of(layout: &Value, block: &str, side: Side) -> Option<Border> {
    let mut path = Vec::new();
    if !path_to(layout, block, &mut path) {
        return None;
    }
    let want_dir = direction(side);
    let want_part = if before(side) { "before" } else { "after" };
    // Innermost first.
    path.iter().rev().find_map(|(node, part)| {
        let s = node.get("split")?;
        if s.get("direction").and_then(Value::as_str) != Some(want_dir) || *part != want_part {
            return None;
        }
        let first = |p: &str| leaves(s.get(p)?).into_iter().next().map(|(b, _)| b);
        let r = rect(node)?;
        Some(Border {
            before_block: first("before")?,
            after_block: first("after")?,
            extent: if side.beside() { r[2] } else { r[3] },
        })
    })
}

/// The splits from `node` down to `block`, each with the part (`before` or
/// `after`) the path goes on through. False when `block` is not under `node`.
fn path_to<'a>(node: &'a Value, block: &str, path: &mut Vec<(&'a Value, &'static str)>) -> bool {
    if node.get("block_id").and_then(Value::as_str) == Some(block) {
        return true;
    }
    let Some(s) = node.get("split") else {
        return false;
    };
    for part in ["before", "after"] {
        if let Some(child) = s.get(part) {
            path.push((node, part));
            if path_to(child, block, path) {
                return true;
            }
            path.pop();
        }
    }
    false
}

#[cfg(test)]
mod tests {
    /// A seen file of its own, in a scratch dir removed when this is dropped.
    struct SeenFile {
        dir: std::path::PathBuf,
        path: std::path::PathBuf,
    }

    impl Drop for SeenFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn seen_file(name: &str) -> SeenFile {
        let dir = std::env::temp_dir().join(format!("tde-rex-seen-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join(super::SEEN_FILE);
        SeenFile { dir, path }
    }

    /// One server, however `$REX_SERVER` spells it, is one key: unset or the
    /// default server's endpoint is the local key, and a `unix://` address is its
    /// decoded socket path.
    #[test]
    fn a_server_has_one_key_however_it_is_spelled() {
        let default = || Some("unix:///path/to/run/rex/server.sock".to_owned());
        let none = || -> Option<String> { panic!("asked the default for an unset server") };
        assert_eq!(super::server_key(None, None, none), "");
        assert_eq!(super::server_key(Some(""), None, none), "");
        assert_eq!(
            super::server_key(Some("unix:///path/to/run/rex/server.sock"), None, default),
            ""
        );
        assert_eq!(
            super::server_key(Some("/path/to/run/rex/server.sock"), None, default),
            ""
        );
        let other = || Some("unix:///path/to/run/rex/server.sock".to_owned());
        assert_eq!(
            super::server_key(
                Some("unix:///path/to/Application%20Support/s.sock"),
                None,
                other
            ),
            "/path/to/Application Support/s.sock"
        );
        assert_eq!(
            super::server_key(
                Some("unix:///path/to/Application Support/s.sock"),
                None,
                other
            ),
            "/path/to/Application Support/s.sock"
        );
        // No default server answers: an explicit address keeps its own key.
        assert_eq!(
            super::server_key(Some("unix:///path/to/run/rex/server.sock"), None, || None),
            "/path/to/run/rex/server.sock"
        );
        // The local server's own socket is the local key even when the status
        // that would name it fails, as it does with no server answering.
        let failed = || None;
        let local = tde_adapters::mux::rex_control::local_socket(None, Some("/path/to/run/"));
        assert_eq!(
            super::server_key(
                Some("unix:///path/to/run/rex/server.sock"),
                local.as_deref(),
                failed
            ),
            ""
        );
        assert_eq!(
            super::server_key(
                Some("/path/to/run/rex/server.sock"),
                local.as_deref(),
                failed
            ),
            ""
        );
        // Another server under the same runtime dir keeps its own key.
        assert_eq!(
            super::server_key(
                Some("/path/to/run/rex/other.sock"),
                local.as_deref(),
                failed
            ),
            "/path/to/run/rex/other.sock"
        );
    }

    /// On macOS no runtime dir names the default server's socket, and Rex spells
    /// its `Application Support` folder `Application%20Support` in `$REX_SERVER`:
    /// the endpoint a status gave is remembered, so a later command whose status
    /// fails still gives the default server the local key, a toggle and a fill
    /// the same one.
    #[test]
    fn the_default_endpoint_is_remembered_for_a_status_that_fails() {
        let file = seen_file("default-endpoint");
        let remembered = file.dir.join(super::DEFAULT_FILE);
        let endpoint = "unix:///path/to/Library/Application%20Support/rex/server.sock";
        let raw = Some("unix:///path/to/Library/Application%20Support/rex/server.sock");
        let spaced = Some("/path/to/Library/Application Support/rex/server.sock");
        // No status has answered yet, and none does: no endpoint to compare.
        assert_eq!(super::default_endpoint(Some(&remembered), || None), None);
        // A status that answers gives the key, and is remembered.
        let answered = super::server_key(raw, None, || {
            super::default_endpoint(Some(&remembered), || Some(endpoint.to_owned()))
        });
        assert_eq!(answered, "");
        // Later ones fail: the same key, however `$REX_SERVER` spells the socket.
        for spelling in [raw, spaced] {
            let failed = super::server_key(spelling, None, || {
                super::default_endpoint(Some(&remembered), || None)
            });
            assert_eq!(failed, "", "{spelling:?}");
        }
        // Another server still keeps its own key.
        assert_eq!(
            super::server_key(Some("unix:///path/to/other.sock"), None, || {
                super::default_endpoint(Some(&remembered), || None)
            }),
            "/path/to/other.sock"
        );
        // A status that names another endpoint replaces the one kept.
        let moved = "unix:///path/to/moved.sock";
        assert_eq!(
            super::default_endpoint(Some(&remembered), || Some(moved.to_owned())).as_deref(),
            Some(moved)
        );
        assert_eq!(
            super::default_endpoint(Some(&remembered), || None).as_deref(),
            Some(moved)
        );
        // Nowhere to keep it: only what the status gives.
        assert_eq!(super::default_endpoint(None, || None), None);
    }

    /// Many windows are marked seen in one write, each once.
    #[test]
    fn many_windows_are_marked_seen_at_once() {
        let file = seen_file("many");
        let path = &file.path;
        super::add_seen(path, "", "$1 @1").expect("mark");
        let w = |ids: &[&str]| ids.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        super::add_seen_many(path, "", &w(&["$1 @1", "$1 @2", "$1 @2", "$1 @3"]))
            .expect("mark many");
        super::add_seen_many(path, "", &[]).expect("mark none");
        let text = std::fs::read_to_string(path).expect("read");
        assert_eq!(text, "\t$1 @1\n\t$1 @2\n\t$1 @3\n");
    }

    /// The seen file keys each window by its server: a fill on one server prunes
    /// its own windows only, and a line an older build wrote is the local
    /// server's.
    #[test]
    fn seen_windows_are_kept_per_server() {
        let file = seen_file("per-server");
        let path = &file.path;
        std::fs::write(path, "$1 @old\n").expect("an older build's line");
        let a = "unix:///path/to/a.sock";
        let b = "unix:///path/to/b.sock";
        super::add_seen(path, a, "$1 @1").expect("mark");
        super::add_seen(path, a, "$1 @1").expect("mark again");
        super::add_seen(path, b, "$1 @1").expect("mark");
        super::add_seen(path, b, "$1 @2").expect("mark");
        let read = |server| {
            let mut v: Vec<String> = super::read_seen(path, server)
                .expect("read")
                .into_iter()
                .collect();
            v.sort();
            v
        };
        assert_eq!(read(a), ["$1 @1"]);
        assert_eq!(read(b), ["$1 @1", "$1 @2"]);
        assert_eq!(read(""), ["$1 @old"]);
        // Server a now has no windows: only its line goes.
        super::prune_seen(path, a, &[]).expect("prune");
        assert!(read(a).is_empty());
        assert_eq!(read(b), ["$1 @1", "$1 @2"]);
        assert_eq!(read(""), ["$1 @old"]);
        super::prune_seen(path, b, &["$1 @2".to_owned()]).expect("prune");
        assert_eq!(read(b), ["$1 @2"]);
    }

    /// A prune and marks made at once lose no mark: the read, rewrite and rename
    /// of a prune never interleave with an append.
    #[test]
    fn a_prune_loses_no_concurrent_mark() {
        let file = seen_file("concurrent");
        let path = &file.path;
        let server = "";
        let marks: Vec<String> = (0..200).map(|n| format!("$1 @{n}")).collect();
        std::thread::scope(|s| {
            s.spawn(|| {
                for _ in 0..200 {
                    // Every mark made so far is live: a prune must keep all.
                    let live = marks.clone();
                    // A line the prune drops each time, so it rewrites the file.
                    super::add_seen(path, server, "$9 @gone").expect("mark");
                    super::prune_seen(path, server, &live).expect("prune");
                }
            });
            for chunk in marks.chunks(50) {
                s.spawn(move || {
                    for m in chunk {
                        super::add_seen(path, server, m).expect("mark");
                    }
                });
            }
        });
        let seen = super::read_seen(path, server).expect("read");
        let lost: Vec<&String> = marks.iter().filter(|m| !seen.contains(*m)).collect();
        assert!(lost.is_empty(), "lost {} marks: {lost:?}", lost.len());
    }

    #[test]
    fn a_missing_block_target_is_gone() {
        let e = anyhow::anyhow!("rex block: Error: block target \"block:01a2b3\" not found");
        assert!(super::is_gone(&e));
        assert!(!super::is_gone(&anyhow::anyhow!(
            "rex block: Error: denied"
        )));
    }

    use super::*;

    /// The window `dev` leaves in Rex: nav | main | context over a status bar, as
    /// `session.view` gives it.
    fn dev_window() -> Value {
        json!({
            "window_id": "window:w1",
            "layers": [{
                "kind": "tiled",
                "layout": { "rect": [0, 0, 1, 1], "split": {
                    "split_id": "split:top", "direction": "vertical", "ratio": 0.98,
                    "before": { "rect": [0, 0, 1, 0.98], "split": {
                        "split_id": "split:ctx", "direction": "horizontal", "ratio": 0.8,
                        "before": { "rect": [0, 0, 0.8, 0.98], "split": {
                            "split_id": "split:nav", "direction": "horizontal", "ratio": 0.18,
                            "before": { "rect": [0, 0, 0.144, 0.98], "block_id": "block:nav" },
                            "after": { "rect": [0.144, 0, 0.656, 0.98], "block_id": "block:main" }
                        }},
                        "after": { "rect": [0.8, 0, 0.2, 0.98], "block_id": "block:ctx" }
                    }},
                    "after": { "rect": [0, 0.98, 1, 0.02], "block_id": "block:status" }
                }},
                "blocks": [
                    { "block_id": "block:nav", "label": "tde nav layout=dev/nav" },
                    { "block_id": "block:main", "label": "shell" },
                    { "block_id": "block:ctx", "label": "tde · context (dev) [context=1]" },
                    { "block_id": "block:status", "label": "tde status layout=dev/status" }
                ]
            }, {
                "kind": "floating",
                "blocks": [{ "block_id": "block:float", "label": "tde nav nav=float:block:nav" }]
            }]
        })
    }

    #[test]
    fn marked_blocks_are_found_by_mark_and_word_in_every_layer() {
        let w = dev_window();
        let ids = |mark, word| {
            labeled(&w, mark, word)
                .into_iter()
                .map(|m| (m.id, m.value))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ids("@tde-layout", ""),
            [
                ("block:nav".to_owned(), "dev/nav".to_owned()),
                ("block:ctx".to_owned(), "dev/context".to_owned()),
                ("block:status".to_owned(), "dev/status".to_owned()),
            ]
        );
        assert_eq!(
            ids("@tde-context", "context"),
            [("block:ctx".to_owned(), "1".to_owned())]
        );
        // The nav's preview float is in a floating layer, and found there.
        assert_eq!(
            ids("@tde-nav", "nav"),
            [("block:float".to_owned(), "float:block:nav".to_owned())]
        );
        assert!(ids("@tde-layout", "dash").is_empty());
    }

    #[test]
    fn a_new_block_anchors_at_the_top_split_or_the_only_block() {
        let w = dev_window();
        assert_eq!(
            top_anchor(tiled_layout(&w).expect("tiled")).as_deref(),
            Some("split:top")
        );
        let one = json!({ "rect": [0, 0, 1, 1], "block_id": "block:main" });
        assert_eq!(top_anchor(&one).as_deref(), Some("block:main"));
    }

    #[test]
    fn a_new_split_gives_the_block_its_cells_on_its_side() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        // 34 columns of 200 on the left: the new block is the before part.
        assert!(close(new_ratio(Side::Left, 34, 200), 0.17));
        // 42 of 200 on the right: the old content keeps the before part.
        assert!(close(new_ratio(Side::Right, 42, 200), 0.79));
        assert!(close(new_ratio(Side::Bottom, 1, 50), 0.98));
        // Never 0 or 1, which Rex refuses.
        assert!(close(new_ratio(Side::Left, 400, 200), RATIO_MAX));
        assert!(close(new_ratio(Side::Top, 0, 200), RATIO_MIN));
        assert!(close(new_ratio(Side::Left, 34, 0), 0.5));
    }

    #[test]
    fn spanning_an_edge_means_along_the_whole_of_it() {
        let w = dev_window();
        let rects: Vec<_> = leaves(tiled_layout(&w).expect("tiled"));
        let at = |b: &str| rects.iter().find(|(id, _)| id == b).expect(b).1;
        // Over the status bar: the nav and the sidebar stop above the bottom edge.
        assert!(!spans_rect(at("block:nav"), Side::Left));
        assert!(!spans_rect(at("block:ctx"), Side::Right));
        assert!(spans_rect(at("block:status"), Side::Bottom));
        assert!(!spans_rect(at("block:status"), Side::Left));
        assert!(spans_rect([0.0, 0.0, 0.2, 1.0], Side::Left));
        assert!(spans_rect([0.8, 0.0, 0.2, 1.0], Side::Right));
        assert!(!spans_rect([0.8, 0.0, 0.2, 1.0], Side::Left));
    }

    #[test]
    fn a_block_is_sized_through_the_nearest_split_on_its_side() {
        let w = dev_window();
        let layout = tiled_layout(&w).expect("tiled");
        let nav = border_of(layout, "block:nav", Side::Left).expect("nav border");
        assert_eq!(
            (nav.before_block.as_str(), nav.after_block.as_str()),
            ("block:nav", "block:main")
        );
        assert!((nav.extent - 0.8).abs() < 1e-9);
        // 34 of 200 columns, in a split 160 columns wide.
        assert!((nav.ratio(Side::Left, 34.0, 200) - 34.0 / 160.0).abs() < 1e-9);
        let ctx = border_of(layout, "block:ctx", Side::Right).expect("ctx border");
        assert_eq!(
            (ctx.before_block.as_str(), ctx.after_block.as_str()),
            ("block:nav", "block:ctx")
        );
        assert!((ctx.ratio(Side::Right, 42.0, 200) - 0.79).abs() < 1e-9);
        let bar = border_of(layout, "block:status", Side::Bottom).expect("bar border");
        assert_eq!(bar.after_block, "block:status");
        // On the wrong side, or not there at all, it has no border to size by.
        assert_eq!(border_of(layout, "block:nav", Side::Right), None);
        assert_eq!(border_of(layout, "block:gone", Side::Left), None);
    }

    #[test]
    fn a_block_runs_tde_itself_with_this_path_and_server() {
        let argv = vec!["/path/to/tde".to_owned(), "nav".to_owned()];
        let vars = |k: &str| match k {
            "PATH" => Some("/usr/bin:/bin".to_owned()),
            "REX_SERVER" => Some("unix:///path/to/rex.sock".to_owned()),
            "REX_BIN_DIR" => Some("/path/to/Rex/bin".to_owned()),
            _ => None,
        };
        let o = block_options(&argv, true, Some(Path::new("/path/to/project")), vars);
        assert_eq!(
            o,
            json!({
                "shell": "none", "login": false, "command": ["/path/to/tde", "nav"],
                "cwd": "/path/to/project",
                "env": { "PATH": "/usr/bin:/bin", "REX_SERVER": "unix:///path/to/rex.sock" },
                "path_prepend": ["/path/to/Rex/bin"],
            })
        );
        // Nothing to pass on: no env at all, rather than an empty one.
        let bare = block_options(&argv, true, None, |_| None);
        assert_eq!(
            bare,
            json!({ "shell": "none", "login": false, "command": ["/path/to/tde", "nav"] })
        );
    }

    /// The daemon that opened a nav is passed on to a block running tde, never to
    /// one running the user's command.
    #[test]
    fn only_a_block_running_tde_gets_the_daemon() {
        let vars = |k: &str| match k {
            "TDE_SOCKET" => Some("/path/to/run/tde.sock".to_owned()),
            "TDE_STATE_DIR" => Some("/path/to/state".to_owned()),
            _ => None,
        };
        let tde = block_options(&["/path/to/tde".to_owned()], true, None, vars);
        assert_eq!(tde["env"]["TDE_SOCKET"], "/path/to/run/tde.sock");
        let cmd = block_options(&["cargo".to_owned(), "test".to_owned()], false, None, vars);
        assert_eq!(cmd["env"]["TDE_STATE_DIR"], "/path/to/state");
        assert!(cmd["env"].get("TDE_SOCKET").is_none(), "{cmd}");
    }

    #[test]
    fn the_window_and_the_padding_come_from_the_blocks_along_an_axis() {
        // What the Rex app showed: nav, main and the sidebar side by side in a
        // 241-column window, each about 3.3 columns short of its share.
        let row = |r: [f64; 4], c: u64| (r, c, 64);
        let dev = [
            row([0.0, 0.0, 0.15466, 1.0], 34),
            row([0.15466, 0.0, 0.66104, 1.0], 156),
            row([0.8157, 0.0, 0.18432, 1.0], 41),
        ];
        let (cols, pad) = axis_of(&dev, true).expect("cols");
        assert_eq!(cols, 241);
        assert!(pad.is_some_and(|p| (3.0..3.6).contains(&p)), "{pad:?}");
        // One block: the whole window, padding unknown.
        assert_eq!(
            axis_of(&[([0.0, 0.0, 1.0, 1.0], 241, 64)], true),
            Some((241, None))
        );
        // Rows: one block tall, under a bar that is another row (not on the left
        // column's line twice): the left column is nav over the bar.
        let tall = [
            ([0.0, 0.0, 0.2, 0.9], 40, 45),
            ([0.2, 0.0, 0.8, 0.9], 190, 45),
            ([0.0, 0.9, 1.0, 0.1], 241, 4),
        ];
        let (rows, _) = axis_of(&tall, false).expect("rows");
        assert!((48..=52).contains(&rows), "{rows}");
        assert_eq!(axis_of(&[([0.0, 0.0, 1.0, 1.0], 0, 0)], true), None);
    }

    #[test]
    fn a_block_is_drawn_once_it_fills_its_share_less_the_padding() {
        assert!(drawn_at(34.0 / 241.0, 241, 31));
        assert!(drawn_at(34.0 / 241.0, 241, 34));
        // A new block's 80-column placeholder, or the size before the split.
        assert!(!drawn_at(34.0 / 241.0, 241, 80));
        assert!(!drawn_at(34.0 / 241.0, 241, 241));
        assert!(!drawn_at(34.0 / 241.0, 241, 20));
    }

    #[test]
    fn the_surface_is_the_word_after_the_config() {
        let argv = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            surface_word(&argv(&[
                "/path/to/tde",
                "--config",
                "/path/to/c.yaml",
                "nav",
                "--lens",
                "x"
            ])),
            "nav"
        );
        assert_eq!(
            surface_word(&argv(&["/path/to/tde", "status", "--line"])),
            "status"
        );
        assert_eq!(surface_word(&argv(&["/path/to/tde"])), "");
    }
}
