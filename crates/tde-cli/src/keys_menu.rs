//! `tde keys --menu`: every key, searchable, grouped TDE, tmux and Rex (P5, board
//! SurfKeys). `prefix a ?` opens it in a tmux popup or a Rex float.
//!
//! tmux's and Rex's keys come from the running multiplexer through its adapter
//! (`tmux list-keys`, `rex keymap`), else from the bind file `tde keys --check`
//! reads (`keys.tmux`, `keys.rex`). Enter runs a key where it can: in tmux, the
//! tmux commands that replay it are left in `--tmux-option` for the bind line to run
//! once the popup closed (a key that opens a popup could not open it over this
//! one); without the option, and in Rex, the adapter runs the binding once the menu
//! has given the terminal back.

use std::io::IsTerminal as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result};
use tde_adapters::mux::{self, Binding, KeyTable};
use tde_core::config::resolve_config_path;
use tde_core::{Config, MuxKind};
use tde_tui::bindfiles;
use tde_tui::keymenu::{self, Bind, Group, KeyMenu, Run, Source};
use tde_tui::keys::{Key, Keymap};
use tde_tui::nav::NavKeys;
use tde_tui::{Look, run_key_menu};

use crate::{
    KeysArgs, env_mux, export_keys, keys_list, terminal_glyphs, terminal_theme, tmux_set_option,
};

/// One multiplexer's keys as read: the menu's binds and the adapter's bindings
/// they came from, index for index, to run.
struct Read {
    binds: Vec<Bind>,
    bindings: Vec<Binding>,
}

/// The root and prefix tables of the running multiplexer, no mouse.
fn read_live(mux: &dyn mux::Mux) -> Result<Read, String> {
    let all = mux
        .bindings()
        .map_err(|e| format!("{} key bindings not read: {e}", mux.kind()))?;
    let bindings: Vec<Binding> = all
        .into_iter()
        .filter(|b| matches!(b.table, KeyTable::Root | KeyTable::Prefix) && !b.is_mouse())
        .collect();
    let binds = bindings
        .iter()
        .map(|b| Bind {
            prefix: b.table == KeyTable::Prefix,
            keys: b.keys.clone(),
            command: b.command.clone(),
        })
        .collect();
    Ok(Read { binds, bindings })
}

/// `tde keys --menu`.
pub fn run(config_path: &Path, config: Config, args: &KeysArgs) -> Result<ExitCode> {
    let config = if args.fake { Config::default() } else { config };
    let keymap = Keymap::from_config(&config.keys)
        .with_context(|| format!("{}: keys", config_path.display()))?;
    let nav = NavKeys::from_config(&config.keys)
        .with_context(|| format!("{}: keys.nav", config_path.display()))?;
    let option = args.tmux_option.as_deref();
    if let Some(o) = option
        && !o.starts_with('@')
    {
        eprintln!("tde keys --menu: --tmux-option {o}: a tmux user option starts with @");
        return Ok(ExitCode::FAILURE);
    }
    // Not on a terminal (piped, say): the list, for a pager.
    if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        return keys_list(config_path, &config, &keymap, &nav);
    }
    // A config the export refuses still lists the rest, and says why at the top.
    let (exports, export_error) = match export_keys(config_path, &config) {
        Ok((e, _)) => (Some(e), None),
        Err(e) => (None, Some(format!("{e:#}"))),
    };
    let mut entries = keymenu::tde_entries(&keymap, &nav, exports.as_ref());
    let mut groups = vec![Group {
        source: Source::Tde,
        from: String::new(),
    }];
    let live = if args.fake { Ok(None) } else { env_mux() };
    let live_kind = live
        .as_ref()
        .ok()
        .and_then(|m| m.as_ref().map(|m| m.kind()));
    let mut read: Vec<(Source, Read)> = Vec::new();
    for (source, kind, file, list) in [
        (
            Source::Tmux,
            MuxKind::Tmux,
            &config.keys.tmux,
            "tmux list-keys",
        ),
        (Source::Rex, MuxKind::Rex, &config.keys.rex, "rex keymap"),
    ] {
        let from = if args.fake {
            let binds = keymenu::sample_bindings(source);
            entries.extend(keymenu::live_entries(source, &binds, false));
            format!("from {list} (sample)")
        } else if live_kind == Some(kind) {
            let got = match &live {
                Ok(Some(m)) => read_live(m.as_ref()),
                _ => Err("no multiplexer".to_owned()),
            };
            match got {
                Ok(r) => {
                    entries.extend(keymenu::live_entries(source, &r.binds, true));
                    read.push((source, r));
                    format!("from {list}")
                }
                Err(e) => format!("not read: {e}"),
            }
        } else if let Some(path) = file {
            let path = resolve_config_path(path, config_path);
            match read_file(source, &path) {
                Ok(binds) => {
                    let shown = home_relative(&path);
                    entries.extend(keymenu::file_entries(source, &binds, &shown));
                    format!("from {shown}")
                }
                Err(e) => format!("not read: {e:#}"),
            }
        } else {
            let (inside, key) = match source {
                Source::Rex => ("in Rex", "keys.rex"),
                _ => ("in tmux", "keys.tmux"),
            };
            format!("not read: not {inside} and no {key}")
        };
        groups.push(Group { source, from });
    }
    // The multiplexer tde runs in comes first after TDE.
    if live_kind == Some(MuxKind::Rex) {
        groups.swap(1, 2);
    }
    let mut menu = KeyMenu::new(groups, entries);
    if let Some(e) = export_error {
        menu.say(format!("the sub-prefix keys are not listed: {e}"));
    }
    let look = Look::new(
        terminal_theme(&config, None),
        terminal_glyphs(&config, None),
    );
    let Some(i) = run_key_menu(&mut menu, &look)? else {
        return Ok(ExitCode::SUCCESS);
    };
    let entry = menu.entries()[i].clone();
    let mux = match live {
        Ok(Some(m)) => m,
        Ok(None) => {
            eprintln!("tde keys --menu: {}: not inside tmux or Rex", entry.keys);
            return Ok(ExitCode::FAILURE);
        }
        Err(e) => {
            eprintln!("tde keys --menu: {e}");
            return Ok(ExitCode::FAILURE);
        }
    };
    let tmux = mux.kind() == MuxKind::Tmux;
    let ran = match entry.run {
        Run::None => return Ok(ExitCode::SUCCESS),
        Run::Sub(k) if tmux => replay(
            mux.as_ref(),
            option,
            keymenu::tmux_replay_sub(k),
            &entry.keys,
        ),
        Run::Sub(k) => {
            let sub = exports.as_ref().and_then(bindfiles::Exports::sub_prefix);
            let found = sub.and_then(|sub| {
                let seq = rex_seq(&keymap, &[sub, k]);
                read.iter()
                    .filter(|(s, _)| *s == Source::Rex)
                    .flat_map(|(_, r)| r.bindings.iter())
                    .find(|b| b.keys == seq)
                    .cloned()
            });
            match found {
                Some(b) => mux.run_binding(&b).map_err(|e| e.to_string()),
                None => Err(format!(
                    "{} is not bound in Rex: add the lines `tde keys export rex` prints",
                    entry.keys
                )),
            }
        }
        Run::Mux(j) => {
            let Some((_, r)) = read.iter().find(|(s, _)| *s == entry.source) else {
                return Ok(ExitCode::SUCCESS);
            };
            match (r.binds.get(j), r.bindings.get(j)) {
                (Some(bind), Some(_)) if tmux && option.is_some() => replay(
                    mux.as_ref(),
                    option,
                    keymenu::tmux_replay_binding(bind),
                    &entry.keys,
                ),
                (_, Some(b)) => mux.run_binding(b).map_err(|e| e.to_string()),
                _ => Ok(()),
            }
        }
    };
    match ran {
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(e) => {
            eprintln!("tde keys --menu: {}: {e}", entry.keys);
            Ok(ExitCode::FAILURE)
        }
    }
}

/// Run a tmux replay: left in `option` for the bind line, after the popup closed,
/// or run now through the adapter when there is no option (the menu was opened in a
/// pane, not the popup).
fn replay(
    mux: &dyn mux::Mux,
    option: Option<&str>,
    commands: Option<String>,
    keys: &str,
) -> Result<(), String> {
    let Some(commands) = commands else {
        return Err(format!("{keys} cannot be replayed"));
    };
    match option {
        Some(o) if tmux_set_option(o, &commands) => Ok(()),
        Some(o) => Err(format!("tmux set-option {o} failed")),
        None => mux
            .run_binding(&Binding {
                table: KeyTable::Other(String::new()),
                keys: String::new(),
                command: commands,
                args: Vec::new(),
            })
            .map_err(|e| e.to_string()),
    }
}

/// `keys` after the multiplexer prefix as Rex writes the sequence: `ctrl+b>a>p`.
fn rex_seq(keymap: &Keymap, keys: &[Key]) -> String {
    keymap
        .prefix()
        .iter()
        .chain(keys)
        .map(|k| bindfiles::to_rex(*k))
        .collect::<Vec<_>>()
        .join(">")
}

/// A bind file as `tde keys --check` reads it.
fn read_file(source: Source, path: &PathBuf) -> Result<bindfiles::MuxBinds> {
    if source == Source::Rex {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        Ok(bindfiles::parse_rex(&text))
    } else {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        bindfiles::read_tmux(path, home.as_deref()).map_err(anyhow::Error::msg)
    }
}

/// `path` with the home directory as `~`, as the group heading shows it.
fn home_relative(path: &Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match home.as_deref().and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}
