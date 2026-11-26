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
const MARK: &str = "@tde-layout";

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
            apply(&tmux, &window, name, &layout, |s| {
                split::tde_argv(config_path, s.args())
            })?;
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
            close(&tmux, &window, name.as_deref())?;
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

/// Open each pane of `layout` that `window` does not have yet, in order, focus left
/// where it is, each at its size. Returns the ids it opened.
fn apply(
    tmux: &Tmux,
    window: &str,
    name: &str,
    layout: &Layout,
    argv: impl Fn(Surface) -> Result<Vec<String>>,
) -> Result<Vec<String>> {
    let have = open_surfaces(tmux, window, name)?;
    let mut opened = Vec::new();
    for p in &layout.panes {
        if have.iter().any(|(s, _)| *s == p.surface) {
            continue;
        }
        let at = Split {
            side: p.side,
            size: p.size(),
            detached: true,
        };
        let value = format!("{name}/{}", p.surface.name());
        let id = tmux.open(window, at, &argv(p.surface)?, MARK, &value)?;
        opened.push((id, at));
    }
    // A full-height or full-width split takes its room from every pane across the
    // window, the ones opened just before included: set each back to its size.
    for (id, at) in &opened {
        tmux.resize(id, *at)?;
    }
    Ok(opened.into_iter().map(|(id, _)| id).collect())
}

/// Close the panes a layout opened in `window`: `name`'s, or every layout's.
fn close(tmux: &Tmux, window: &str, name: Option<&str>) -> Result<()> {
    for m in tmux.marked(window, MARK, "")? {
        let layout = m.value.split_once('/').map_or("", |(l, _)| l);
        if name.is_none_or(|n| n == layout) {
            tmux.kill(&m.id)?;
        }
    }
    Ok(())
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
        apply(&tmux, &window, name, layout, |s| {
            let mut a: Vec<&str> = s.args().to_vec();
            a.push("--fake");
            split::tde_argv(config_path, &a)
        })?;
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
