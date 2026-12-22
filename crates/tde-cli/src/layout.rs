//! `tde layout`: open a named layout's surfaces around the panes of a window
//! (surface P9).
//!
//! `apply` splits one tmux pane per surface the layout names, each across the whole
//! edge of the window, in the layout's order, with focus left where it was. Each pane
//! is marked `@tde-layout` = `<layout>/<surface>`, so applying again opens only what
//! is missing and `close` removes only panes a layout opened. In Rex each pane is a
//! block, its mark in the block's label and its size a ratio set when it opens
//! ([`crate::rex_panes`]); zellij has no split with a size yet, so there it says so
//! and fails.
//!
//! It never sets the user's tmux or Rex status line (decision 45): the status bar is
//! a pane of its own, `tde status --line --follow`.
//!
//! `--fake` shows the layout with the sample data in a private tmux server of its
//! own (`tmux -L`), attached in this terminal, for the screenshots: never the user's
//! server, and the server is gone when it ends.

use std::collections::BTreeMap;
use std::io::{self, IsTerminal as _};
use std::path::Path;
use std::process::{Command, ExitCode};

use anyhow::{Context as _, Result};
use clap::{Args, Subcommand};
use tde_adapters::mux::Env;
use tde_core::Config;
use tde_core::layout::{self, Layout, Surface};

use crate::split::{self, Panes, Split, Tmux};

/// The tmux pane option that marks a pane a layout opened: `<layout>/<surface>`.
pub(crate) const MARK: &str = tde_core::marks::LAYOUT;

#[derive(Debug, Args)]
pub struct LayoutArgs {
    #[command(subcommand)]
    command: LayoutCommand,
    /// With apply: show the layout with the built-in sample data, in a private tmux
    /// server of its own in this terminal. C-c in the middle pane ends it.
    #[arg(long, global = true)]
    fake: bool,
}

#[derive(Debug, Subcommand)]
enum LayoutCommand {
    /// Open the panes of a layout in the current tmux window, around the panes
    /// already there. Panes it opened before are left as they are, not doubled.
    Apply {
        /// The layout: `dev` (built in), or one from `layouts:` in the config.
        name: String,
        /// The tmux client that pressed the key (`#{client_name}`), for a key bind.
        #[arg(long, value_name = "NAME")]
        client: Option<String>,
    },
    /// Close the panes a layout opened in the current tmux window: those of `name`,
    /// or of every layout. Panes it did not open are never closed.
    Close {
        /// The layout whose panes to close. Default: every layout's.
        name: Option<String>,
        /// The tmux client that pressed the key (`#{client_name}`), for a key bind.
        #[arg(long, value_name = "NAME")]
        client: Option<String>,
    },
    /// List the layouts: the built-in ones and those in the config.
    List,
}

pub fn run(config_path: &Path, args: &LayoutArgs) -> Result<ExitCode> {
    let config = Config::load_from(config_path)?;
    match &args.command {
        LayoutCommand::List => {
            if args.fake {
                eprintln!("tde layout list: --fake is for apply");
                return Ok(ExitCode::from(2));
            }
            crate::emit(&list(&config))?;
            Ok(ExitCode::SUCCESS)
        }
        LayoutCommand::Apply { name, client } => {
            let layout = match layout::resolve(name, &config.layouts) {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("tde layout apply: {e}");
                    return Ok(ExitCode::FAILURE);
                }
            };
            if args.fake {
                return sample(config_path, name, &layout);
            }
            let env = Env::from_process();
            let (panes, window) = match split::here("tde layout apply", &env, client.as_deref())? {
                Ok(h) => h,
                Err(code) => return Ok(code),
            };
            let code = apply_here(
                "tde layout apply",
                &panes,
                &window,
                name,
                &layout,
                config_path,
                config.ui.undim_sidebars,
            )?;
            // Rex keeps a split's ratio: the panes that were there get their own size
            // back after the splits (RexPanes keeps what each one had).
            if code == ExitCode::SUCCESS {
                for w in
                    rex_settle_sizes(&panes, &window, std::slice::from_ref(name), &config.layouts)?
                {
                    eprintln!("tde layout apply: {w}");
                }
                // Said, never silent: the bar this multiplexer has no room for.
                if layout.panes.iter().any(|p| p.surface == Surface::Status)
                    && !panes.keeps(Surface::Status)
                {
                    eprintln!("tde layout apply: {}", status_note(config.nav.status_line));
                }
            }
            Ok(code)
        }
        LayoutCommand::Close { name, client } => {
            if args.fake {
                eprintln!("tde layout close: --fake is for apply");
                return Ok(ExitCode::from(2));
            }
            let env = Env::from_process();
            let (panes, window) = match split::here("tde layout close", &env, client.as_deref())? {
                Ok(h) => h,
                Err(code) => return Ok(code),
            };
            if close(&panes, &window, name.as_deref())? == 0 {
                match name {
                    Some(n) => eprintln!("tde layout close: no panes of {n} here, nothing closed"),
                    None => eprintln!("tde layout close: no layout panes here, nothing closed"),
                }
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// [`apply`] `layout` to `window` for the command `what`, and report it: what went
/// wrong after the splits on stderr, and a window too small as a failure.
/// What `apply` says where the multiplexer has no room for the status bar's pane
/// (Rex, whose blocks are at least about 5 rows): where the status line is instead.
fn status_note(line: tde_core::nav_share::StatusLine) -> &'static str {
    use tde_core::nav_share::StatusLine;
    match line {
        StatusLine::Auto | StatusLine::Always => {
            "no status bar pane here (a block is too tall for one row): \
             the nav shows the status line above its footer"
        }
        StatusLine::Never => {
            "no status bar pane here (a block is too tall for one row), and \
             nav.status_line is never: no status line is shown"
        }
    }
}

pub(crate) fn apply_here(
    what: &str,
    tmux: &impl Panes,
    window: &str,
    name: &str,
    layout: &Layout,
    config_path: &Path,
    undim: bool,
) -> Result<ExitCode> {
    Ok(
        match try_apply(what, tmux, window, name, layout, config_path, undim)? {
            Ok(()) => ExitCode::SUCCESS,
            Err(why) => {
                eprintln!("{what}: {why}");
                ExitCode::FAILURE
            }
        },
    )
}

/// [`apply`] `layout` to `window`, what went wrong after the splits on stderr as
/// `what`. `Err` with the reason when the window is too small and nothing opened.
/// `undim` is `ui.undim_sidebars`: the layout's follow panes keep their colors
/// unfocused.
pub(crate) fn try_apply(
    what: &str,
    tmux: &impl Panes,
    window: &str,
    name: &str,
    layout: &Layout,
    config_path: &Path,
    undim: bool,
) -> Result<Result<(), String>> {
    Ok(
        match apply(tmux, window, name, layout, undim, |s| {
            split::tde_argv(config_path, s.args())
        })? {
            Applied::NoRoom(why) => Err(why),
            Applied::Opened { warnings, .. } => {
                for w in warnings {
                    eprintln!("{what}: {w}");
                }
                Ok(())
            }
        },
    )
}

/// The layouts with a pane open in `window`, each once, in the order tmux lists
/// their panes.
pub(crate) fn layouts_here(tmux: &impl Panes, window: &str) -> Result<Vec<String>> {
    let mut names: Vec<String> = Vec::new();
    for m in tmux.marked(window, MARK, "")? {
        if let Some((l, _)) = m.value.split_once('/')
            && !names.iter().any(|n| n == l)
        {
            names.push(l.to_owned());
        }
    }
    Ok(names)
}

/// The first of `names` (from [`layouts_here`]) that is a layout with a nav, for
/// `tde nav --toggle` to open the nav in that layout's slot.
pub(crate) fn with_nav(
    names: &[String],
    configured: &BTreeMap<String, Layout>,
) -> Option<(String, Layout)> {
    with_surface(names, configured, Surface::Nav)
}

/// The first of `names` (from [`layouts_here`]) that is a layout with `surface`.
pub(crate) fn with_surface(
    names: &[String],
    configured: &BTreeMap<String, Layout>,
    surface: Surface,
) -> Option<(String, Layout)> {
    names.iter().find_map(|n| {
        layout::resolve(n, configured)
            .ok()
            .filter(|l| l.panes.iter().any(|p| p.surface == surface))
            .map(|l| (n.clone(), l))
    })
}

/// Set each pane of the layouts `names` in `window` back to its size, after a split
/// that is not theirs took room from them. What could not be sized, for stderr.
pub(crate) fn restore_sizes(
    tmux: &impl Panes,
    window: &str,
    names: &[String],
    configured: &BTreeMap<String, Layout>,
) -> Result<Vec<String>> {
    let mut warnings = Vec::new();
    for name in names {
        let Ok(layout) = layout::resolve(name, configured) else {
            continue;
        };
        for (surface, id) in open_surfaces(tmux, window, name)? {
            let Some(p) = layout.panes.iter().find(|p| p.surface == surface) else {
                continue;
            };
            let at = Split {
                side: p.side,
                size: p.size(),
                detached: true,
            };
            if let Err(e) = tmux.resize(&id, at) {
                warnings.push(format!("could not size {} ({id}): {e:#}", surface.name()));
            }
        }
    }
    Ok(warnings)
}

/// Rex only: set the panes of the layouts `names` in `window`, and the sidebars a
/// `--toggle` opened, to their sizes: the initial size for a pane this command
/// opened, the size it had before for one that was there ([`crate::rex_panes`]).
/// Rex keeps a split's ratio, so a split or a close changes the cells each pane has. A ratio is a share of
/// the split a pane is in, which an outer pane's resize changes: the second pass
/// sizes the inner panes in the outer ones' final room. What could not be sized,
/// for stderr. Nothing in tmux, where sizes are cells.
pub(crate) fn rex_settle_sizes(
    panes: &split::Here,
    window: &str,
    names: &[String],
    configured: &BTreeMap<String, Layout>,
) -> Result<Vec<String>> {
    if !matches!(panes, split::Here::Rex(_)) {
        return Ok(Vec::new());
    }
    let _ = restore_sizes(panes, window, names, configured)?;
    let _ = restore_toggled(panes, window)?;
    let mut warnings = restore_sizes(panes, window, names, configured)?;
    warnings.extend(restore_toggled(panes, window)?);
    Ok(warnings)
}

/// Set each surface a `--toggle` opened in `window` (not a layout's) back to its
/// default size, on the edge it spans. Rex keeps a split's ratio, so a sidebar
/// opened beside a toggled nav takes its share from it. What could not be sized,
/// for stderr.
pub(crate) fn restore_toggled(tmux: &impl Panes, window: &str) -> Result<Vec<String>> {
    let mut warnings = Vec::new();
    for (surface, mark, word) in TOGGLED {
        for m in tmux.marked(window, mark, word)? {
            // A nav's preview float is not the nav.
            if m.value.starts_with("float:") {
                continue;
            }
            let fallback = if surface == Surface::Nav {
                layout::Side::Left
            } else {
                layout::Side::Right
            };
            let side = [layout::Side::Left, layout::Side::Right]
                .into_iter()
                .find(|s| tmux.spans(&m.id, *s).unwrap_or(false))
                .unwrap_or(fallback);
            let at = Split {
                side,
                size: surface.default_size(),
                detached: true,
            };
            if let Err(e) = tmux.resize(&m.id, at) {
                warnings.push(format!(
                    "could not size {} ({}): {e:#}",
                    surface.name(),
                    m.id
                ));
            }
        }
    }
    Ok(warnings)
}

/// `tde layout list`: one line per layout, its panes in order.
fn list(config: &Config) -> String {
    let built = layout::built_in();
    layout::all(&config.layouts)
        .iter()
        .map(|(name, l)| {
            let panes: Vec<String> = l
                .panes
                .iter()
                .map(|p| format!("{} {} {}", p.surface.name(), p.side.name(), p.size()))
                .collect();
            let from = if config.layouts.contains_key(name) {
                "config"
            } else if built.contains_key(name) {
                "built in"
            } else {
                ""
            };
            format!("{name}\t{}\t({from})\n", panes.join(", "))
        })
        .collect()
}

/// The surfaces of `name` already open in `window`: panes it marked that still run
/// the tde that opened them.
fn open_surfaces(tmux: &impl Panes, window: &str, name: &str) -> Result<Vec<(Surface, String)>> {
    Ok(tmux
        .marked(window, MARK, "")?
        .into_iter()
        .filter_map(|m| {
            let (layout, surface) = m.value.split_once('/')?;
            (layout == name).then_some((Surface::parse(surface)?, m.id))
        })
        .collect())
}

/// The narrowest the panes a layout goes around may get: 40 columns, so `dev`
/// (34 + 42 and two borders) still fits the 120-column board of decision P15 and
/// leaves 42 there. Below 40 an agent's own prompt and its answers wrap on almost
/// every line.
pub(crate) const MIN_MIDDLE_COLS: u16 = 40;

/// The fewest rows the panes a layout goes around may get.
pub(crate) const MIN_MIDDLE_ROWS: u16 = 5;

/// The window size `layout` needs, columns then rows: its panes on each axis, one
/// border beside each, and [`MIN_MIDDLE_COLS`] by [`MIN_MIDDLE_ROWS`] for the panes
/// it goes around.
pub(crate) fn needs(layout: &Layout) -> (u16, u16) {
    layout
        .panes
        .iter()
        .fold((MIN_MIDDLE_COLS, MIN_MIDDLE_ROWS), |(c, r), p| {
            if p.side.beside() {
                (c.saturating_add(p.size()).saturating_add(1), r)
            } else {
                (c, r.saturating_add(p.size()).saturating_add(1))
            }
        })
}

/// Why `layout` does not fit a `cols` x `rows` window, or `None` when it does.
///
/// `reopened` are the panes (indexes into the layout) that open again while their
/// old pane is still up: [`apply`] closes the old one only once every split is
/// done, so for a moment the window holds both. That moment needs each old pane's
/// room on top of the layout's, with the panes it goes around squeezed to a row or
/// a column each (tmux's least): a re-open at dev's minimum, 7 rows, fits; a tall bar
/// of your own opened again at its minimum may not, and is refused here rather
/// than failing part-way.
fn no_room(
    name: &str,
    layout: &Layout,
    cols: u16,
    rows: u16,
    reopened: &[usize],
) -> Option<String> {
    let (need_c, need_r) = needs(layout);
    if cols < need_c || rows < need_r {
        return Some(format!(
            "the window is {cols}x{rows}, and {name} needs at least {need_c}x{need_r} \
             (its panes, and {MIN_MIDDLE_COLS}x{MIN_MIDDLE_ROWS} for yours): nothing opened"
        ));
    }
    let (old_c, old_r) =
        reopened
            .iter()
            .map(|&i| &layout.panes[i])
            .fold((0_u16, 0_u16), |(c, r), p| {
                let room = p.size().saturating_add(1);
                if p.side.beside() {
                    (c.saturating_add(room), r)
                } else {
                    (c, r.saturating_add(room))
                }
            });
    // Never less than the layout itself needs, so the size it names is the window's.
    let want_c = (need_c - (MIN_MIDDLE_COLS - 1))
        .saturating_add(old_c)
        .max(need_c);
    let want_r = (need_r - (MIN_MIDDLE_ROWS - 1))
        .saturating_add(old_r)
        .max(need_r);
    (cols < want_c || rows < want_r).then(|| {
        let names: Vec<&str> = reopened
            .iter()
            .map(|&i| layout.panes[i].surface.name())
            .collect();
        format!(
            "the window is {cols}x{rows}, and {name} needs at least {want_c}x{want_r} to \
             open {} again while the old pane is still up: nothing opened",
            names.join(" and ")
        )
    })
}

/// What [`apply`] did.
#[derive(Debug, PartialEq, Eq)]
enum Applied {
    /// It opened these panes (none when the layout was already whole). Once every
    /// split was up, what still went wrong (closing an old pane, sizing one) is a
    /// warning: the panes stay.
    Opened {
        /// The panes it opened.
        ids: Vec<String>,
        /// What went wrong after the splits, for stderr.
        warnings: Vec<String>,
    },
    /// The window is too small: nothing was opened, and this says why.
    NoRoom(String),
}

/// The surfaces a `--toggle` opens outside any layout: the mark it sets and the word
/// its panes are started with. A layout takes such a pane for its own.
const TOGGLED: [(Surface, &str, &str); 2] = [
    (Surface::Nav, crate::nav::MARK, "nav"),
    (Surface::Context, crate::context::MARK, "context"),
];

/// Open each pane of `layout` that `window` does not have yet, in order, focus left
/// where it is, and set every pane of the layout to its size.
///
/// Each pane spans the whole edge it goes on, so order matters across the axes: a
/// bar listed after the nav runs under it. When an earlier pane opens again (the nav
/// was closed), a later pane on the other axis (the bar) is opened again after it,
/// so it still spans it. A later pane on the same axis is left as it is.
///
/// A nav `tde nav --toggle` opened (`@tde-nav`) stands in for a missing nav, and a
/// sidebar `tde context --toggle` opened (`@tde-context`) for a missing sidebar: one
/// that spans the layout pane's edge is re-marked as the layout's and sized with the
/// rest; one on another edge is replaced like an old pane. Either way the window
/// ends with one nav and one sidebar.
///
/// Nothing opens unless the whole layout fits the window ([`needs`]); a window size
/// tmux does not answer with is an error. A split that fails part-way closes the
/// panes this call opened and leaves the ones that were there, and the error is
/// returned. A pane opened again closes its old one only after every split is up,
/// and past that point a failure is a warning: nothing this call opened is closed.
///
/// With `undim` (`ui.undim_sidebars`), each follow pane of the layout (the context
/// sidebar and the status bar, [`Surface::follows`]) keeps its colors when it loses
/// focus ([`Panes::undim`]), opened now or there already; a failure is a warning.
fn apply(
    tmux: &impl Panes,
    window: &str,
    name: &str,
    layout: &Layout,
    undim: bool,
    argv: impl Fn(Surface) -> Result<Vec<String>>,
) -> Result<Applied> {
    let have = open_surfaces(tmux, window, name)?;
    // The surfaces this multiplexer declines (Rex: the 1-row status bar) are left
    // out, and a pane of one an earlier apply opened is closed below.
    let declined: Vec<String> = have
        .iter()
        .filter(|(s, _)| !tmux.keeps(*s))
        .map(|(_, id)| id.clone())
        .collect();
    let kept = Layout {
        panes: layout
            .panes
            .iter()
            .filter(|p| tmux.keeps(p.surface))
            .cloned()
            .collect(),
    };
    let layout = &kept;
    let id_of = |s: Surface| have.iter().find(|(h, _)| *h == s).map(|(_, id)| id.clone());
    let mut ids: Vec<Option<String>> = layout.panes.iter().map(|p| id_of(p.surface)).collect();
    // A nav `tde nav --toggle` opened is this layout's nav, never a second one, and
    // a sidebar `tde context --toggle` opened its sidebar: each is taken over where
    // it already spans its surface's edge, and otherwise replaced like an old pane,
    // closed once the layout's own is up.
    let mut adopt = Vec::new();
    let mut stale = Vec::new();
    for (surface, mark, word) in TOGGLED {
        if let Some(i) = layout.panes.iter().position(|p| p.surface == surface)
            && ids[i].is_none()
            && let Some(m) = tmux
                .marked(window, mark, word)?
                .into_iter()
                // A nav's preview float carries the nav mark too (`float:<nav>`):
                // it is never the nav.
                .find(|m| !m.value.starts_with("float:"))
        {
            if tmux.spans(&m.id, layout.panes[i].side)? {
                adopt.push(i);
            } else {
                stale.push(i);
            }
            ids[i] = Some(m.id);
        }
    }
    let missing: Vec<usize> = (0..layout.panes.len())
        .filter(|&i| ids[i].is_none() || stale.contains(&i))
        .collect();
    if missing.is_empty() && adopt.is_empty() {
        let mut warnings = Vec::new();
        close_declined(tmux, &declined, &mut warnings);
        undim_follows(tmux, layout, &ids, undim, &mut warnings);
        return Ok(Applied::Opened {
            ids: Vec::new(),
            warnings,
        });
    }
    // The panes to open: the missing ones, and each later one on the other axis. A
    // nav taken over counts as a pane that came back: it spans the whole edge, a bar
    // there now stops beside it, and opening the bar again runs it under the nav.
    let reopen = |i: usize| {
        missing
            .iter()
            .chain(&adopt)
            .any(|&m| m < i && layout.panes[m].side.beside() != layout.panes[i].side.beside())
    };
    let todo: Vec<usize> = (0..layout.panes.len())
        .filter(|&i| missing.contains(&i) || reopen(i))
        .collect();
    let reopened: Vec<usize> = todo.iter().copied().filter(|&i| ids[i].is_some()).collect();
    let (cols, rows) = tmux.window_size(window)?;
    if let Some(why) = no_room(name, layout, cols, rows, &reopened) {
        return Ok(Applied::NoRoom(why));
    }
    for &i in &adopt {
        if let Some(id) = &ids[i] {
            let surface = layout.panes[i].surface;
            let value = format!("{name}/{}", surface.name());
            tmux.set_mark(id, MARK, Some(&value))?;
            if let Some((_, mark, _)) = TOGGLED.iter().find(|(s, ..)| *s == surface) {
                tmux.set_mark(id, mark, None)?;
            }
        }
    }
    let mut opened = Vec::new();
    let mut replaced = Vec::new();
    let result = (|| -> Result<()> {
        for &i in &todo {
            let p = &layout.panes[i];
            let at = Split {
                side: p.side,
                size: p.size(),
                detached: true,
            };
            let value = format!("{name}/{}", p.surface.name());
            // A follow pane this apply keeps undimmed (below) is opened marked so,
            // and no other: its process leaves undimming to us.
            let id = if undim && p.surface.follows() {
                tmux.open_undimmed(window, at, &argv(p.surface)?, MARK, &value)?
            } else {
                tmux.open(window, at, &argv(p.surface)?, MARK, &value)?
            };
            opened.push(id.clone());
            replaced.extend(ids[i].replace(id));
        }
        Ok(())
    })();
    if let Err(e) = result {
        for id in &opened {
            let _ = tmux.kill(id);
        }
        return Err(e);
    }
    // Every split is up: from here nothing this call opened is closed again, so a
    // failure can never leave the window without the panes it had. What goes
    // wrong now is a warning. The panes opened again replace their old ones.
    let mut warnings = Vec::new();
    close_declined(tmux, &declined, &mut warnings);
    for old in &replaced {
        if let Err(e) = tmux.kill(old) {
            warnings.push(format!("could not close the old pane {old}: {e:#}"));
        }
    }
    // A full-height or full-width split takes its room from every pane across the
    // window, the layout's own included: set each back to its size.
    for (p, id) in layout.panes.iter().zip(&ids) {
        if let Some(id) = id {
            let at = Split {
                side: p.side,
                size: p.size(),
                detached: true,
            };
            if let Err(e) = tmux.resize(id, at) {
                warnings.push(format!("could not size {} ({id}): {e:#}", p.surface.name()));
            }
        }
    }
    undim_follows(tmux, layout, &ids, undim, &mut warnings);
    Ok(Applied::Opened {
        ids: opened,
        warnings,
    })
}

/// With `undim`, keep the colors of each follow pane in `ids` (the layout's panes, in
/// order) when it loses focus. A failure is a warning: the pane is up either way.
fn undim_follows(
    tmux: &impl Panes,
    layout: &Layout,
    ids: &[Option<String>],
    undim: bool,
    warnings: &mut Vec<String>,
) {
    if !undim {
        return;
    }
    for (p, id) in layout.panes.iter().zip(ids) {
        if let Some(id) = id
            && p.surface.follows()
            && let Err(e) = tmux.undim(id)
        {
            warnings.push(format!(
                "could not keep {} ({id}) undimmed: {e:#}",
                p.surface.name()
            ));
        }
    }
}

/// Close the panes of surfaces the multiplexer declines, a failure a warning.
fn close_declined(tmux: &impl Panes, ids: &[String], warnings: &mut Vec<String>) {
    for id in ids {
        if let Err(e) = tmux.kill(id) {
            warnings.push(format!("could not close {id}: {e:#}"));
        }
    }
}

/// Close the panes a layout opened in `window`: `name`'s, or every layout's.
/// Returns how many it closed.
fn close(tmux: &impl Panes, window: &str, name: Option<&str>) -> Result<usize> {
    let mut n = 0;
    for m in tmux.marked(window, MARK, "")? {
        let layout = m.value.split_once('/').map_or("", |(l, _)| l);
        if name.is_none_or(|n| n == layout) {
            tmux.kill(&m.id)?;
            n += 1;
        }
    }
    Ok(n)
}

/// What the middle pane of the sample shows: the agent of the SurfWorkspace board,
/// invented text, short enough for the middle of a 120-column window.
const SAMPLE_AGENT: &[&str] = &[
    "> move the v1 handlers to routes/v2",
    "",
    "● Read 14 files in routes/ and tests/.",
    "● Edited 3 files (+212 −187).",
    "● Ran the suite: 14 pass, 0 fail.",
    "",
    "● Moved the v1 handlers into routes/v2",
    "  and updated the tests.",
];

/// `--fake`: the layout with the sample data, in a private tmux server attached
/// here. The middle pane prints the sample agent and waits; C-c there stops the
/// server, and with it the attach. The server is killed and its socket removed
/// however the attach ends.
fn sample(config_path: &Path, name: &str, layout: &Layout) -> Result<ExitCode> {
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        eprintln!("tde layout apply --fake: needs a terminal (stdin and stdout must be a tty)");
        return Ok(ExitCode::FAILURE);
    }
    let tmux = Tmux::private(&format!("tde-sample-{}", std::process::id()));
    // Inside the pane, $TMUX names the private server, so `tmux kill-server` there
    // can reach no other. Argv, never the user's shell.
    let mut main: Vec<String> = [
        "sh",
        "-c",
        "printf '%s\\n' \"$@\"; trap 'tmux kill-server' INT; cat >/dev/null",
        "sh",
    ]
    .map(str::to_owned)
    .into();
    main.extend(SAMPLE_AGENT.iter().map(|l| (*l).to_owned()));
    // At this terminal's size from the start: panes split at another size would be
    // stretched out of their columns when the attach resizes the window.
    let (cols, rows) = tde_tui::terminal_size().unwrap_or((120, 40));
    let (cols, rows) = (cols.to_string(), rows.to_string());
    let mut new = vec!["-f", "/dev/null", "new-session", "-d", "-s", "sample"];
    new.extend(["-x", &cols, "-y", &rows]);
    new.extend(main.iter().map(String::as_str));
    tmux.run(&new)?;
    let socket = tmux
        .run(&["display-message", "-p", "#{socket_path}"])
        .map(|s| s.trim().to_owned())
        .ok();
    let shown = (|| -> Result<()> {
        // This server is tde's own and lives only for the sample: its status line is
        // turned off so the picture is the layout's alone. A server tde did not start
        // is never touched (decision 45).
        tmux.run(&["set-option", "-g", "status", "off"])?;
        let window = tmux.window(None, Some("sample:"))?;
        let done = apply(&tmux, &window, name, layout, true, |s| {
            let mut a: Vec<&str> = s.args().to_vec();
            a.push("--fake");
            // The sample's nav opens condensed: one row per session fits the window,
            // where the full nav would cut a blocked card off mid-list.
            if s == Surface::Nav {
                a.push("--dense");
            }
            split::tde_argv(config_path, &a)
        })?;
        if let Applied::NoRoom(why) = done {
            anyhow::bail!("{why}");
        }
        let mut attach = Command::new("tmux");
        for v in split::MUX_VARS {
            attach.env_remove(v);
        }
        attach
            .args([
                "-L",
                tmux.socket().unwrap_or_default(),
                "attach",
                "-t",
                "sample",
            ])
            .status()
            .context("attaching to the sample")?;
        Ok(())
    })();
    let _ = tmux.run(&["kill-server"]);
    let mine = format!("/{}", tmux.socket().unwrap_or_default());
    if let Some(p) = socket.filter(|p| p.ends_with(&mine)) {
        let _ = std::fs::remove_file(p);
    }
    shown?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::cell::RefCell;

    use crate::split::Marked;

    /// A window of panes in memory: what is open (the mark's name, id and value),
    /// every call in order, and the call that fails, if any.
    struct FakePanes {
        panes: RefCell<Vec<(&'static str, Marked)>>,
        calls: RefCell<Vec<String>>,
        fail_open: Option<usize>,
        fail_kill: Option<&'static str>,
        fail_resize: bool,
        size: Option<(u16, u16)>,
        /// Whether a pane spans the edge [`Panes::spans`] asks about.
        spans: bool,
        /// A surface this multiplexer declines, as Rex the status bar.
        declines: Option<Surface>,
        next: RefCell<usize>,
    }

    impl FakePanes {
        fn with(marks: &[(&str, &str)]) -> Self {
            Self {
                panes: RefCell::new(
                    marks
                        .iter()
                        .map(|(id, v)| {
                            (
                                MARK,
                                Marked {
                                    id: (*id).to_owned(),
                                    value: (*v).to_owned(),
                                },
                            )
                        })
                        .collect(),
                ),
                calls: RefCell::new(Vec::new()),
                fail_open: None,
                fail_kill: None,
                fail_resize: false,
                size: Some((180, 48)),
                spans: true,
                declines: None,
                next: RefCell::new(10),
            }
        }

        /// Add a nav that `tde nav --toggle` opened, as pane `id`.
        fn toggled(self, id: &str) -> Self {
            self.toggled_as(crate::nav::MARK, id)
        }

        /// Add a sidebar that `tde context --toggle` opened, as pane `id`.
        fn toggled_context(self, id: &str) -> Self {
            self.toggled_as(crate::context::MARK, id)
        }

        fn toggled_as(self, mark: &'static str, id: &str) -> Self {
            self.panes.borrow_mut().push((
                mark,
                Marked {
                    id: id.to_owned(),
                    value: "1".to_owned(),
                },
            ));
            self
        }

        fn marks(&self) -> Vec<String> {
            self.panes
                .borrow()
                .iter()
                .map(|(mark, m)| match *mark {
                    MARK => format!("{} {}", m.id, m.value),
                    other => format!("{} {other}={}", m.id, m.value),
                })
                .collect()
        }
    }

    impl Panes for FakePanes {
        fn marked(&self, _: &str, mark: &str, _: &str) -> Result<Vec<Marked>> {
            Ok(self
                .panes
                .borrow()
                .iter()
                .filter(|(m, _)| *m == mark)
                .map(|(_, p)| p.clone())
                .collect())
        }

        fn window_size(&self, _: &str) -> Result<(u16, u16)> {
            self.size
                .ok_or_else(|| anyhow::anyhow!("tmux gave \"\" for the size"))
        }

        fn open(&self, _: &str, _: Split, _: &[String], _: &str, value: &str) -> Result<String> {
            let n = self
                .calls
                .borrow()
                .iter()
                .filter(|c| c.starts_with("open"))
                .count();
            self.calls.borrow_mut().push(format!("open {value}"));
            if self.fail_open == Some(n) {
                anyhow::bail!("split-window: no space for new pane");
            }
            let mut next = self.next.borrow_mut();
            let id = format!("%{next}");
            *next += 1;
            self.panes.borrow_mut().push((
                MARK,
                Marked {
                    id: id.clone(),
                    value: value.to_owned(),
                },
            ));
            Ok(id)
        }

        fn open_undimmed(
            &self,
            window: &str,
            at: Split,
            argv: &[String],
            mark: &str,
            value: &str,
        ) -> Result<String> {
            let id = self.open(window, at, argv, mark, value)?;
            self.calls.borrow_mut().push(format!("mark-env {id}"));
            Ok(id)
        }

        fn keeps(&self, surface: Surface) -> bool {
            self.declines != Some(surface)
        }

        fn undim(&self, pane: &str) -> Result<()> {
            self.calls.borrow_mut().push(format!("undim {pane}"));
            Ok(())
        }

        fn resize(&self, pane: &str, _: Split) -> Result<()> {
            self.calls.borrow_mut().push(format!("resize {pane}"));
            if self.fail_resize {
                anyhow::bail!("resize-pane: no such pane");
            }
            Ok(())
        }

        fn kill(&self, pane: &str) -> Result<()> {
            self.calls.borrow_mut().push(format!("kill {pane}"));
            if self.fail_kill == Some(pane) {
                anyhow::bail!("kill-pane: can't find pane {pane}");
            }
            self.panes.borrow_mut().retain(|(_, m)| m.id != pane);
            Ok(())
        }

        fn set_mark(&self, pane: &str, mark: &str, value: Option<&str>) -> Result<()> {
            self.calls
                .borrow_mut()
                .push(format!("mark {pane} {mark}={}", value.unwrap_or("")));
            let mut panes = self.panes.borrow_mut();
            let at = panes.iter().position(|(m, p)| *m == mark && p.id == pane);
            match (value, at) {
                (Some(v), Some(i)) => v.clone_into(&mut panes[i].1.value),
                (Some(v), None) => {
                    let mark = [MARK, crate::nav::MARK, crate::context::MARK]
                        .into_iter()
                        .find(|m| *m == mark)
                        .expect("a mark tde sets");
                    panes.push((
                        mark,
                        Marked {
                            id: pane.to_owned(),
                            value: v.to_owned(),
                        },
                    ));
                }
                (None, Some(i)) => {
                    panes.remove(i);
                }
                (None, None) => {}
            }
            Ok(())
        }

        fn spans(&self, _: &str, _: tde_core::layout::Side) -> Result<bool> {
            Ok(self.spans)
        }
    }

    fn dev() -> Layout {
        layout::resolve("dev", &std::collections::BTreeMap::new()).expect("dev")
    }

    fn argv(_: Surface) -> Result<Vec<String>> {
        Ok(vec!["tde".to_owned()])
    }

    /// `ui.undim_sidebars`: the context sidebar and the status bar, opened now or
    /// there already, keep their colors unfocused; the nav does not.
    #[test]
    fn undim_reaches_the_follow_panes_only_and_off_reaches_none() {
        let undims = |f: &FakePanes| -> Vec<String> {
            f.calls
                .borrow()
                .iter()
                .filter(|c| c.starts_with("undim"))
                .cloned()
                .collect()
        };
        let f = FakePanes::with(&[]);
        apply(&f, "@1", "dev", &dev(), true, argv).expect("applies");
        assert_eq!(
            f.marks(),
            ["%10 dev/nav", "%11 dev/context", "%12 dev/status"]
        );
        assert_eq!(undims(&f), ["undim %11", "undim %12"]);
        // Only the panes undimmed here carry the mark in their environment.
        let marked = |f: &FakePanes| -> Vec<String> {
            f.calls
                .borrow()
                .iter()
                .filter(|c| c.starts_with("mark-env"))
                .cloned()
                .collect()
        };
        assert_eq!(marked(&f), ["mark-env %11", "mark-env %12"]);
        // Already whole: still kept undimmed (an older tde opened them).
        let f = FakePanes::with(&[
            ("%1", "dev/nav"),
            ("%2", "dev/context"),
            ("%3", "dev/status"),
        ]);
        apply(&f, "@1", "dev", &dev(), true, argv).expect("applies");
        assert_eq!(undims(&f), ["undim %2", "undim %3"]);
        let f = FakePanes::with(&[]);
        apply(&f, "@1", "dev", &dev(), false, argv).expect("applies");
        assert!(undims(&f).is_empty());
        // Off: nobody undims them, so their processes may: no mark.
        assert!(marked(&f).is_empty());
    }

    #[test]
    fn a_split_that_fails_part_way_closes_only_what_this_apply_opened() {
        let mut f = FakePanes::with(&[]);
        f.fail_open = Some(1);
        let err = apply(&f, "@1", "dev", &dev(), false, argv).expect_err("fails");
        assert!(err.to_string().contains("no space"), "{err}");
        assert!(f.marks().is_empty(), "{:?}", f.marks());
        assert_eq!(
            *f.calls.borrow(),
            ["open dev/nav", "open dev/context", "kill %10"]
        );
    }

    #[test]
    fn a_bar_opened_again_replaces_the_old_one_only_once_every_split_is_up() {
        // The nav was closed: it comes back, and the bar opens again after it.
        let f = FakePanes::with(&[("%2", "dev/context"), ("%3", "dev/status")]);
        let done = apply(&f, "@1", "dev", &dev(), false, argv).expect("applies");
        assert_eq!(
            done,
            Applied::Opened {
                ids: vec!["%10".to_owned(), "%11".to_owned()],
                warnings: Vec::new(),
            }
        );
        let calls = f.calls.borrow();
        assert_eq!(&calls[..3], ["open dev/nav", "open dev/status", "kill %3"]);
        assert_eq!(
            f.marks(),
            ["%2 dev/context", "%10 dev/nav", "%11 dev/status"]
        );
    }

    #[test]
    fn a_bar_that_cannot_open_again_leaves_the_old_bar() {
        let mut f = FakePanes::with(&[("%2", "dev/context"), ("%3", "dev/status")]);
        f.fail_open = Some(1);
        apply(&f, "@1", "dev", &dev(), false, argv).expect_err("fails");
        assert_eq!(
            f.marks(),
            ["%2 dev/context", "%3 dev/status"],
            "the bar stays"
        );
        assert_eq!(
            *f.calls.borrow(),
            ["open dev/nav", "open dev/status", "kill %10"]
        );
    }

    #[test]
    fn past_the_splits_a_failure_is_a_warning_and_the_new_bar_stays() {
        // The nav comes back and the bar opens again after it; then the old bar
        // will not close and no pane can be sized.
        let mut f = FakePanes::with(&[("%2", "dev/context"), ("%3", "dev/status")]);
        f.fail_kill = Some("%3");
        f.fail_resize = true;
        let done = apply(&f, "@1", "dev", &dev(), false, argv).expect("applies");
        let Applied::Opened { ids, warnings } = done else {
            panic!("refused");
        };
        assert_eq!(ids, ["%10", "%11"]);
        assert_eq!(warnings.len(), 4, "one kill and three sizes: {warnings:?}");
        assert!(
            warnings[0].contains("could not close the old pane %3"),
            "{warnings:?}"
        );
        // Nothing this call opened was closed: the new nav and bar are there.
        let marks = f.marks();
        assert!(marks.contains(&"%10 dev/nav".to_owned()), "{marks:?}");
        assert!(marks.contains(&"%11 dev/status".to_owned()), "{marks:?}");
        assert!(
            !f.calls
                .borrow()
                .iter()
                .any(|c| c == "kill %10" || c == "kill %11")
        );
    }

    #[test]
    fn a_window_size_tmux_did_not_give_is_an_error_not_a_skipped_check() {
        let mut f = FakePanes::with(&[]);
        f.size = None;
        assert!(apply(&f, "@1", "dev", &dev(), false, argv).is_err());
        assert!(f.calls.borrow().is_empty(), "nothing opened");
    }

    #[test]
    fn a_surface_the_multiplexer_declines_is_left_out_and_an_old_one_closed() {
        // Rex: no 1-row bar. dev opens the nav and the sidebar only.
        let mut f = FakePanes::with(&[]);
        f.declines = Some(Surface::Status);
        let done = apply(&f, "@1", "dev", &dev(), false, argv).expect("applies");
        assert_eq!(
            done,
            Applied::Opened {
                ids: vec!["%10".to_owned(), "%11".to_owned()],
                warnings: Vec::new(),
            }
        );
        assert_eq!(f.marks(), ["%10 dev/nav", "%11 dev/context"]);
        // A bar an earlier apply opened goes, even with nothing else to open.
        let mut f = FakePanes::with(&[
            ("%1", "dev/nav"),
            ("%2", "dev/context"),
            ("%3", "dev/status"),
        ]);
        f.declines = Some(Surface::Status);
        apply(&f, "@1", "dev", &dev(), false, argv).expect("applies");
        assert_eq!(*f.calls.borrow(), ["kill %3"]);
        assert_eq!(f.marks(), ["%1 dev/nav", "%2 dev/context"]);
    }

    #[test]
    fn a_whole_layout_opens_nothing() {
        let f = FakePanes::with(&[
            ("%1", "dev/nav"),
            ("%2", "dev/context"),
            ("%3", "dev/status"),
        ]);
        assert_eq!(
            apply(&f, "@1", "dev", &dev(), false, argv).expect("applies"),
            Applied::Opened {
                ids: Vec::new(),
                warnings: Vec::new(),
            }
        );
        assert!(f.calls.borrow().is_empty());
    }

    #[test]
    fn a_navs_preview_float_is_never_taken_for_the_nav() {
        let f = FakePanes::with(&[]);
        f.panes.borrow_mut().push((
            crate::nav::MARK,
            Marked {
                id: "%4".to_owned(),
                value: "float:%5".to_owned(),
            },
        ));
        let f = f.toggled("%5");
        apply(&f, "@1", "dev", &dev(), false, argv).expect("applies");
        let calls = f.calls.borrow();
        assert_eq!(calls[0], "mark %5 @tde-layout=dev/nav", "{calls:?}");
        assert!(
            !calls.iter().any(|c| c.starts_with("mark %4")),
            "the float was adopted: {calls:?}"
        );
    }

    #[test]
    fn a_toggled_nav_on_the_navs_edge_becomes_the_layouts_nav() {
        let f = FakePanes::with(&[]).toggled("%5");
        let done = apply(&f, "@1", "dev", &dev(), false, argv).expect("applies");
        assert_eq!(
            done,
            Applied::Opened {
                ids: vec!["%10".to_owned(), "%11".to_owned()],
                warnings: Vec::new(),
            }
        );
        // Re-marked before any split, never opened twice, and sized with the rest.
        let calls = f.calls.borrow();
        assert_eq!(
            &calls[..4],
            [
                "mark %5 @tde-layout=dev/nav",
                "mark %5 @tde-nav=",
                "open dev/context",
                "open dev/status",
            ]
        );
        assert!(calls.contains(&"resize %5".to_owned()), "{calls:?}");
        assert!(!calls.iter().any(|c| c.starts_with("kill")), "{calls:?}");
        assert_eq!(
            f.marks(),
            ["%5 dev/nav", "%10 dev/context", "%11 dev/status"]
        );
    }

    #[test]
    fn a_toggled_sidebar_on_the_right_becomes_the_layouts_sidebar() {
        let f = FakePanes::with(&[]).toggled_context("%6");
        let done = apply(&f, "@1", "dev", &dev(), false, argv).expect("applies");
        assert_eq!(
            done,
            Applied::Opened {
                ids: vec!["%10".to_owned(), "%11".to_owned()],
                warnings: Vec::new(),
            }
        );
        let calls = f.calls.borrow();
        assert_eq!(
            &calls[..4],
            [
                "mark %6 @tde-layout=dev/context",
                "mark %6 @tde-context=",
                "open dev/nav",
                "open dev/status",
            ]
        );
        assert!(calls.contains(&"resize %6".to_owned()), "{calls:?}");
        assert!(!calls.iter().any(|c| c.starts_with("kill")), "{calls:?}");
        assert_eq!(
            f.marks(),
            ["%6 dev/context", "%10 dev/nav", "%11 dev/status"]
        );
    }

    #[test]
    fn a_toggled_nav_and_sidebar_are_both_taken_over() {
        let f = FakePanes::with(&[]).toggled("%5").toggled_context("%6");
        let done = apply(&f, "@1", "dev", &dev(), false, argv).expect("applies");
        assert_eq!(
            done,
            Applied::Opened {
                ids: vec!["%10".to_owned()],
                warnings: Vec::new(),
            }
        );
        assert_eq!(
            f.marks(),
            ["%5 dev/nav", "%6 dev/context", "%10 dev/status"]
        );
    }

    #[test]
    fn a_toggled_sidebar_on_another_edge_is_replaced() {
        let mut f =
            FakePanes::with(&[("%1", "dev/nav"), ("%3", "dev/status")]).toggled_context("%6");
        f.spans = false;
        apply(&f, "@1", "dev", &dev(), false, argv).expect("applies");
        let calls = f.calls.borrow();
        assert!(calls.contains(&"open dev/context".to_owned()), "{calls:?}");
        assert!(calls.contains(&"kill %6".to_owned()), "{calls:?}");
        assert!(!calls.iter().any(|c| c.starts_with("mark %6")), "{calls:?}");
    }

    #[test]
    fn a_toggled_nav_alone_missing_is_taken_over_and_the_bar_opened_again_under_it() {
        let f = FakePanes::with(&[("%2", "dev/context"), ("%3", "dev/status")]).toggled("%5");
        let done = apply(&f, "@1", "dev", &dev(), false, argv).expect("applies");
        // The nav is never split again; the bar it cut short is, to run under it.
        assert_eq!(
            done,
            Applied::Opened {
                ids: vec!["%10".to_owned()],
                warnings: Vec::new(),
            }
        );
        let calls = f.calls.borrow();
        assert_eq!(
            &calls[..4],
            [
                "mark %5 @tde-layout=dev/nav",
                "mark %5 @tde-nav=",
                "open dev/status",
                "kill %3",
            ]
        );
        assert_eq!(
            f.marks(),
            ["%2 dev/context", "%5 dev/nav", "%10 dev/status"]
        );
    }

    #[test]
    fn a_toggled_nav_on_another_edge_is_replaced_once_the_layouts_is_up() {
        let mut f = FakePanes::with(&[]).toggled("%5");
        f.spans = false;
        apply(&f, "@1", "dev", &dev(), false, argv).expect("applies");
        let calls = f.calls.borrow();
        assert_eq!(
            &calls[..4],
            [
                "open dev/nav",
                "open dev/context",
                "open dev/status",
                "kill %5"
            ]
        );
        assert_eq!(
            f.marks(),
            ["%10 dev/nav", "%11 dev/context", "%12 dev/status"],
            "one nav"
        );
    }

    #[test]
    fn a_toggled_nav_is_left_alone_when_the_window_is_too_small() {
        let mut f = FakePanes::with(&[]).toggled("%5");
        f.size = Some((100, 48));
        let done = apply(&f, "@1", "dev", &dev(), false, argv).expect("applies");
        assert!(matches!(done, Applied::NoRoom(_)), "{done:?}");
        assert!(f.calls.borrow().is_empty(), "{:?}", f.calls.borrow());
        assert_eq!(f.marks(), ["%5 @tde-nav=1"]);
    }

    #[test]
    fn a_reopen_counts_the_old_pane_still_up() {
        let dev = dev();
        // dev's nav back at its minimum, 7 rows: the old bar (a row and a border)
        // fits beside the new one once the middle gives up its spare rows.
        assert_eq!(no_room("dev", &dev, 118, 7, &[2]), None);
        // A bar of 4 rows (and its border): needs 5 + 5 = 10, and 1 + 5 + 5 = 11 while
        // both bars are up.
        let tall = Config::parse(
            "layouts:\n  t:\n    panes:\n      - {surface: nav, side: left}\n      \
             - {surface: status, side: bottom, size: 4}\n",
            Path::new("/path/to/config.yaml"),
        )
        .expect("parses")
        .layouts
        .remove("t")
        .expect("t");
        assert_eq!(needs(&tall).1, 10);
        assert_eq!(no_room("t", &tall, 180, 10, &[]), None, "first apply");
        assert_eq!(no_room("t", &tall, 180, 11, &[1]), None);
        assert_eq!(
            no_room("t", &tall, 180, 10, &[1]).expect("refused"),
            "the window is 180x10, and t needs at least 75x11 to open status again \
             while the old pane is still up: nothing opened"
        );
    }

    #[test]
    fn a_reopen_at_the_minimum_is_refused_before_any_split() {
        let tall = Config::parse(
            "layouts:\n  t:\n    panes:\n      - {surface: nav, side: left}\n      \
             - {surface: status, side: bottom, size: 4}\n",
            Path::new("/path/to/config.yaml"),
        )
        .expect("parses")
        .layouts
        .remove("t")
        .expect("t");
        let mut f = FakePanes::with(&[("%3", "t/status")]);
        f.size = Some((180, 10));
        let done = apply(&f, "@1", "t", &tall, false, argv).expect("applies");
        assert!(matches!(done, Applied::NoRoom(_)), "{done:?}");
        assert!(f.calls.borrow().is_empty(), "{:?}", f.calls.borrow());
    }

    #[test]
    fn dev_needs_its_panes_and_forty_columns_for_yours() {
        let dev = layout::resolve("dev", &std::collections::BTreeMap::new()).expect("dev");
        // 34 + 42 + 40, a border beside each side pane; one row and its border.
        assert_eq!(needs(&dev), (118, 7));
        assert_eq!(no_room("dev", &dev, 120, 40, &[]), None);
        assert_eq!(no_room("dev", &dev, 118, 7, &[]), None);
        let why = no_room("dev", &dev, 70, 12, &[]).expect("too narrow");
        assert_eq!(
            why,
            "the window is 70x12, and dev needs at least 118x7 (its panes, and 40x5 \
             for yours): nothing opened"
        );
        assert!(no_room("dev", &dev, 180, 6, &[]).is_some(), "too short");
    }

    #[test]
    fn list_names_each_layouts_panes_and_where_it_comes_from() {
        let c = Config::parse(
            "layouts:\n  bar:\n    panes:\n      - {surface: status, side: top}\n",
            Path::new("/path/to/config.yaml"),
        )
        .expect("parses");
        assert_eq!(
            list(&c),
            "bar\tstatus top 1\t(config)\n\
             dev\tnav left 34, context right 42, status bottom 1\t(built in)\n"
        );
    }
}
