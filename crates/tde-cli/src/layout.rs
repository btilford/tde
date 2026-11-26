//! `tde layout`: open a named layout's surfaces around the panes of a window
//! (surface P9).
//!
//! `apply` splits one tmux pane per surface the layout names, each across the whole
//! edge of the window, in the layout's order, with focus left where it was. Each pane
//! is marked `@tde-layout` = `<layout>/<surface>`, so applying again opens only what
//! is missing and `close` removes only panes a layout opened. tmux only: the Rex and
//! zellij adapters have no split with a size yet, so there it says so and fails.
//!
//! It never sets the user's tmux or Rex status line (decision 45): the status bar is
//! a pane of its own, `tde status --line --follow`.
//!
//! `--fake` shows the layout with the sample data in a private tmux server of its
//! own (`tmux -L`), attached in this terminal, for the screenshots: never the user's
//! server, and the server is gone when it ends.

use std::io::{self, IsTerminal as _};
use std::path::Path;
use std::process::{Command, ExitCode};

use anyhow::{Context as _, Result};
use clap::{Args, Subcommand};
use tde_adapters::mux::Env;
use tde_core::Config;
use tde_core::layout::{self, Layout, Surface};

use crate::split::{self, Split, Tmux};

/// The tmux pane option that marks a pane a layout opened: `<layout>/<surface>`.
pub(crate) const MARK: &str = "@tde-layout";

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
            if let Err(code) = split::require_tmux("tde layout apply", &env) {
                return Ok(code);
            }
            let tmux = Tmux::current();
            let window = tmux.window(client.as_deref(), env.tmux_pane.as_deref())?;
            let done = apply(&tmux, &window, name, &layout, |s| {
                split::tde_argv(config_path, s.args())
            })?;
            if let Applied::NoRoom(why) = done {
                eprintln!("tde layout apply: {why}");
                return Ok(ExitCode::FAILURE);
            }
            Ok(ExitCode::SUCCESS)
        }
        LayoutCommand::Close { name, client } => {
            if args.fake {
                eprintln!("tde layout close: --fake is for apply");
                return Ok(ExitCode::from(2));
            }
            let env = Env::from_process();
            if let Err(code) = split::require_tmux("tde layout close", &env) {
                return Ok(code);
            }
            let tmux = Tmux::current();
            let window = tmux.window(client.as_deref(), env.tmux_pane.as_deref())?;
            if close(&tmux, &window, name.as_deref())? == 0 {
                match name {
                    Some(n) => eprintln!("tde layout close: no panes of {n} here, nothing closed"),
                    None => eprintln!("tde layout close: no layout panes here, nothing closed"),
                }
            }
            Ok(ExitCode::SUCCESS)
        }
    }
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
fn open_surfaces(tmux: &Tmux, window: &str, name: &str) -> Result<Vec<(Surface, String)>> {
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
fn no_room(name: &str, layout: &Layout, cols: u16, rows: u16) -> Option<String> {
    let (need_c, need_r) = needs(layout);
    (cols < need_c || rows < need_r).then(|| {
        format!(
            "the window is {cols}x{rows}, and {name} needs at least {need_c}x{need_r} \
             (its panes, and {MIN_MIDDLE_COLS}x{MIN_MIDDLE_ROWS} for yours): nothing opened"
        )
    })
}

/// What [`apply`] did.
#[derive(Debug, PartialEq, Eq)]
enum Applied {
    /// It opened these panes (none when the layout was already whole).
    Opened(Vec<String>),
    /// The window is too small: nothing was opened, and this says why.
    NoRoom(String),
}

/// Open each pane of `layout` that `window` does not have yet, in order, focus left
/// where it is, and set every pane of the layout to its size.
///
/// Each pane spans the whole edge it goes on, so order matters across the axes: a
/// bar listed after the nav runs under it. When an earlier pane opens again (the nav
/// was closed), a later pane on the other axis (the bar) is opened again after it,
/// so it still spans it. A later pane on the same axis is left as it is.
///
/// Nothing opens unless the whole layout fits the window ([`needs`]). A split that
/// fails part-way closes the panes this call opened, and the error is returned.
fn apply(
    tmux: &Tmux,
    window: &str,
    name: &str,
    layout: &Layout,
    argv: impl Fn(Surface) -> Result<Vec<String>>,
) -> Result<Applied> {
    let have = open_surfaces(tmux, window, name)?;
    let id_of = |s: Surface| have.iter().find(|(h, _)| *h == s).map(|(_, id)| id.clone());
    let missing: Vec<usize> = (0..layout.panes.len())
        .filter(|&i| id_of(layout.panes[i].surface).is_none())
        .collect();
    if missing.is_empty() {
        return Ok(Applied::Opened(Vec::new()));
    }
    let size = tmux.run(&[
        "display-message",
        "-p",
        "-t",
        window,
        "#{window_width} #{window_height}",
    ])?;
    let mut dims = size.split_whitespace().map(str::parse::<u16>);
    if let (Some(Ok(cols)), Some(Ok(rows))) = (dims.next(), dims.next())
        && let Some(why) = no_room(name, layout, cols, rows)
    {
        return Ok(Applied::NoRoom(why));
    }
    // The panes to open: the missing ones, and each later one on the other axis.
    let reopen = |i: usize| {
        missing
            .iter()
            .any(|&m| m < i && layout.panes[m].side.beside() != layout.panes[i].side.beside())
    };
    let todo: Vec<usize> = (0..layout.panes.len())
        .filter(|&i| missing.contains(&i) || reopen(i))
        .collect();
    let mut ids: Vec<Option<String>> = layout.panes.iter().map(|p| id_of(p.surface)).collect();
    let mut opened = Vec::new();
    let result = (|| -> Result<()> {
        for &i in &todo {
            let p = &layout.panes[i];
            if let Some(old) = ids[i].take() {
                tmux.kill(&old)?;
            }
            let at = Split {
                side: p.side,
                size: p.size(),
                detached: true,
            };
            let value = format!("{name}/{}", p.surface.name());
            let id = tmux.open(window, at, &argv(p.surface)?, MARK, &value)?;
            opened.push(id.clone());
            ids[i] = Some(id);
        }
        // A full-height or full-width split takes its room from every pane across
        // the window, the layout's own included: set each back to its size.
        for (p, id) in layout.panes.iter().zip(&ids) {
            if let Some(id) = id {
                let at = Split {
                    side: p.side,
                    size: p.size(),
                    detached: true,
                };
                tmux.resize(id, at)?;
            }
        }
        Ok(())
    })();
    if let Err(e) = result {
        for id in &opened {
            let _ = tmux.kill(id);
        }
        return Err(e);
    }
    Ok(Applied::Opened(opened))
}

/// Close the panes a layout opened in `window`: `name`'s, or every layout's.
/// Returns how many it closed.
fn close(tmux: &Tmux, window: &str, name: Option<&str>) -> Result<usize> {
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
        let done = apply(&tmux, &window, name, layout, |s| {
            let mut a: Vec<&str> = s.args().to_vec();
            a.push("--fake");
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

    #[test]
    fn dev_needs_its_panes_and_forty_columns_for_yours() {
        let dev = layout::resolve("dev", &std::collections::BTreeMap::new()).expect("dev");
        // 34 + 42 + 40, a border beside each side pane; one row and its border.
        assert_eq!(needs(&dev), (118, 7));
        assert_eq!(no_room("dev", &dev, 120, 40), None);
        assert_eq!(no_room("dev", &dev, 118, 7), None);
        let why = no_room("dev", &dev, 70, 12).expect("too narrow");
        assert_eq!(
            why,
            "the window is 70x12, and dev needs at least 118x7 (its panes, and 40x5 \
             for yours): nothing opened"
        );
        assert!(no_room("dev", &dev, 180, 6).is_some(), "too short");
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
