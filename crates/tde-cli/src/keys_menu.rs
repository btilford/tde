//! `tde keys --menu`: every key, searchable, grouped TDE and the current
//! multiplexer, tmux or Rex (P5, board SurfKeys). `prefix a ?` opens it in a tmux
//! popup or a Rex float, and so does `tde keys --menu --float` (`:keys` in `tde cmd`).
//!
//! The multiplexer's group is the one tde runs in, else the config's `default_mux`
//! (zellij and `none`: tde's keys alone). Its keys come from the running multiplexer
//! through its adapter (`tmux list-keys`, with each key's `list-keys -N` note;
//! `rex keymap`), else from the bind file `tde keys --check` reads (`keys.tmux`,
//! `keys.rex`), view only. Enter runs a key
//! where it can, always once the menu is out of the way: in tmux, the tmux commands
//! that replay it are left in `--tmux-option` for the bind line to run once the
//! popup closed (a key that opens a popup could not open it over this one); in Rex
//! the menu hides its float first, so the binding acts on the pane below; opened in
//! a plain pane, the adapter runs the binding once the menu has given the terminal
//! back.

use std::io::IsTerminal as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result};
use tde_adapters::mux::{self, Binding, Env, KeyTable};
use tde_adapters::{LocalHost, SystemRunner};
use tde_core::config::resolve_config_path;
use tde_core::{Config, MuxKind, Profile};
use tde_tui::bindfiles::{self, Exports};
use tde_tui::keymenu::{self, Bind, Entry, Group, KeyMenu, Run, Source};
use tde_tui::keys::{Key, Keymap};
use tde_tui::nav::NavKeys;
use tde_tui::section::{Load, Section};
use tde_tui::{Look, run_key_menu_fed};

use crate::{
    EnvMuxError, KeysArgs, env_mux, export_keys, keys_list, terminal_glyphs, terminal_theme,
    tmux_set_option,
};

/// The multiplexer this process runs in, by its environment: `Ok(None)` outside
/// every one (and with `--fake`); an error names the one detected but not opened.
type LiveMux = Result<Option<Box<dyn mux::Mux>>, EnvMuxError>;

/// The keys read live from one multiplexer: each as the menu shows it, beside the
/// adapter's binding it came from, to run.
struct LiveKeys {
    source: Source,
    keys: Vec<(Bind, Binding)>,
}

/// The root and prefix tables of the running multiplexer, no mouse.
fn read_live_keys(mux: &dyn mux::Mux) -> Result<Vec<(Bind, Binding)>, String> {
    let all = mux
        .bindings()
        .map_err(|e| format!("{} key bindings not read: {e}", mux.kind()))?;
    Ok(all
        .into_iter()
        .filter(|b| matches!(b.table, KeyTable::Root | KeyTable::Prefix) && !b.is_mouse())
        .map(|b| {
            let bind = Bind {
                prefix: b.table == KeyTable::Prefix,
                keys: b.keys.clone(),
                command: b.command.clone(),
                note: b.note.clone(),
                repeat: b.repeat,
            };
            (bind, b)
        })
        .collect())
}

/// What the menu is built from.
struct Sources<'a> {
    config_path: &'a Path,
    config: &'a Config,
    fake: bool,
    live: &'a LiveMux,
    /// Leave the live read to a worker: the group is drawn loading, and
    /// [`Built::deferred`] says which one to read.
    defer: bool,
    /// With `--fake-delay`, the sample's keys are read on the worker too, this late.
    delay: Option<crate::stagger::Stagger>,
}

impl Sources<'_> {
    /// The multiplexer tde runs in, by its environment, whether or not it opened.
    fn live_kind(&self) -> Option<MuxKind> {
        match self.live {
            Ok(m) => m.as_ref().map(|m| m.kind()),
            Err(e) => Some(e.kind),
        }
    }
}

/// The menu, with what it was built from that running an entry needs.
struct Built {
    menu: KeyMenu,
    read: Vec<LiveKeys>,
    exports: Option<Exports>,
    /// The group whose live keys are still to be read, and what reads them.
    deferred: Option<Deferred>,
}

/// A group whose keys a worker reads: which one, the command that lists them
/// (`tmux list-keys`), and the multiplexer that runs it.
#[derive(Debug, Clone, Copy)]
struct Deferred {
    source: Source,
    list: &'static str,
    kind: MuxKind,
}

/// How long the live read of the keys may take: a wedged multiplexer then says why
/// in the group instead of spinning for good.
const READ_BUDGET: std::time::Duration = std::time::Duration::from_secs(5);

/// What the worker read: the keys as the menu lists them and, read live, the
/// bindings to run them by.
struct Read {
    binds: Vec<Bind>,
    keys: Vec<(Bind, Binding)>,
    live: bool,
}

/// The live keys of `kind`, read on a worker of the menu's: a multiplexer handle of
/// its own, with a deadline.
fn live_reader(kind: MuxKind) -> impl Fn() -> Result<Read, String> + Send + Sync {
    move || {
        let read = tde_adapters::BoundedRunner::within(READ_BUDGET);
        let host = LocalHost::new(SystemRunner, Profile::Personal)
            .host_id()
            .map_err(|e| e.to_string())?;
        let m = mux::local_shared(kind, read, host, Profile::Personal, Env::from_process());
        let keys = read_live_keys(m.as_ref())?;
        Ok(Read {
            binds: keys.iter().map(|(b, _)| b.clone()).collect(),
            keys,
            live: true,
        })
    }
}

/// The sample's keys of `source`, `stagger` late (`--fake-delay`).
fn sample_reader(
    source: Source,
    stagger: crate::stagger::Stagger,
) -> impl Fn() -> Result<Read, String> + Send + Sync {
    move || {
        stagger.wait(0);
        Ok(Read {
            binds: keymenu::sample_bindings(source),
            keys: Vec::new(),
            live: false,
        })
    }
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
    if args.float {
        return float(config_path);
    }
    // Not on a terminal (piped, say): the list, for a pager.
    if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        let observe = tde_tui::observe::ObserveKeys::from_config(&config.keys)
            .with_context(|| format!("{}: keys.observe", config_path.display()))?;
        return keys_list(config_path, &config, &keymap, &nav, &observe);
    }
    let live = if args.fake { Ok(None) } else { env_mux() };
    let sources = Sources {
        config_path,
        config: &config,
        fake: args.fake,
        live: &live,
        defer: true,
        delay: args
            .fake
            .then(|| args.delay.stagger())
            .filter(|_| args.delay.is_set()),
    };
    let mut built = build(&sources, &keymap, &nav);
    let look = Look::new(
        terminal_theme(&config, crate::depth::init_quiet(None)),
        terminal_glyphs(&config, crate::depth::init_quiet(None)),
    )
    .with_motion(config.ui.motion);
    // TDE's group is drawn at once; the multiplexer's keys (`tmux list-keys`, `rex
    // keymap`) are read on a worker, the group spinning until they arrive.
    let mut reading = built.deferred.map(|Deferred { source, list, kind }| {
        let mut s = match sources.delay {
            Some(stagger) => Section::new(list, sample_reader(source, stagger), READ_BUDGET * 2),
            None => Section::new(list, live_reader(kind), READ_BUDGET * 2),
        };
        s.start();
        (source, list, s)
    });
    let read = &mut built.read;
    let chosen = run_key_menu_fed(&mut built.menu, &look, &mut |menu| {
        let Some((source, list, s)) = reading.as_mut() else {
            return false;
        };
        if !s.poll() {
            return false;
        }
        match s.load() {
            Load::Ready(got) | Load::Stale(got, _) => {
                let sample = if got.live { "" } else { " (sample)" };
                menu.fill(
                    *source,
                    keymenu::live_entries(*source, &got.binds, got.live),
                    format!("from {list}{sample}"),
                );
                if got.live {
                    read.push(LiveKeys {
                        source: *source,
                        keys: got.keys.clone(),
                    });
                }
            }
            Load::Failed(e) => menu.fill(*source, Vec::new(), format!("not read: {e}")),
            Load::Loading { .. } => {}
        }
        reading = None;
        true
    })?;
    let still_reading = reading.is_some();
    let Some(i) = chosen else {
        return Ok(ExitCode::SUCCESS);
    };
    let entry = built.menu.entries()[i].clone();
    // A tde key runs through the multiplexer's own binding in Rex: not known yet.
    if still_reading
        && matches!(entry.run, Run::Sub(_))
        && sources.live_kind() == Some(MuxKind::Rex)
    {
        eprintln!(
            "tde keys --menu: {}: the Rex keys were still loading; open the menu again",
            entry.keys
        );
        return Ok(ExitCode::FAILURE);
    }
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
    let ran = dispatch(mux.as_ref(), &entry, option, &keymap, &built);
    match ran {
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(e) => {
            eprintln!("tde keys --menu: {}: {e}", entry.keys);
            Ok(ExitCode::FAILURE)
        }
    }
}

/// The menu: the TDE group, then the current multiplexer's group.
fn build(sources: &Sources<'_>, keymap: &Keymap, nav: &NavKeys) -> Built {
    // A config the export refuses still lists the rest, and says why at the top.
    let (exports, export_error) = match export_keys(sources.config_path, sources.config) {
        Ok((e, _)) => (Some(e), None),
        Err(e) => (None, Some(format!("{e:#}"))),
    };
    let mut entries = keymenu::tde_entries(keymap, nav, exports.as_ref());
    let mut groups = vec![Group {
        source: Source::Tde,
        from: String::new(),
    }];
    let mut read = Vec::new();
    let mut deferred = None;
    if let Some(source) = mux_source(sources) {
        let from = mux_group(sources, source, &mut entries, &mut read, &mut deferred);
        groups.push(Group { source, from });
    }
    let mut menu = KeyMenu::new(groups, entries);
    if let Some(d) = deferred {
        menu.loading(d.source, d.list);
    }
    if let Some(e) = export_error {
        menu.say(format!("the sub-prefix keys are not listed: {e}"));
    }
    Built {
        menu,
        read,
        exports,
        deferred,
    }
}

/// Whose keys the menu lists besides tde's: the multiplexer tde runs in, else the
/// config's `default_mux`. Only the current one: the other's keys do nothing here.
/// zellij and `none` have no group (zellij's keys are not read yet).
fn mux_source(sources: &Sources<'_>) -> Option<Source> {
    let kind = sources
        .live_kind()
        .or_else(|| sources.config.default_mux.kind());
    match kind? {
        MuxKind::Tmux => Some(Source::Tmux),
        MuxKind::Rex => Some(Source::Rex),
        _ => None,
    }
}

/// One multiplexer's group: its entries added to `entries` (and, read live, its
/// keys to `read`), and where they came from or why there are none.
fn mux_group(
    sources: &Sources<'_>,
    source: Source,
    entries: &mut Vec<Entry>,
    read: &mut Vec<LiveKeys>,
    deferred: &mut Option<Deferred>,
) -> String {
    let keys = &sources.config.keys;
    let (kind, file, list, inside, key) = match source {
        Source::Rex => (MuxKind::Rex, &keys.rex, "rex keymap", "in Rex", "keys.rex"),
        _ => (
            MuxKind::Tmux,
            &keys.tmux,
            "tmux list-keys",
            "in tmux",
            "keys.tmux",
        ),
    };
    if sources.fake && sources.delay.is_some() {
        *deferred = Some(Deferred { source, list, kind });
        return String::new();
    }
    if sources.fake {
        let binds = keymenu::sample_bindings(source);
        entries.extend(keymenu::live_entries(source, &binds, false));
        return format!("from {list} (sample)");
    }
    if sources.live_kind() == Some(kind) {
        if sources.defer && matches!(sources.live, Ok(Some(_))) {
            *deferred = Some(Deferred { source, list, kind });
            return String::new();
        }
        let got = match sources.live {
            Ok(Some(m)) => read_live_keys(m.as_ref()),
            Ok(None) => Err("no multiplexer".to_owned()),
            Err(e) => Err(e.to_string()),
        };
        return match got {
            Ok(keys) => {
                let binds: Vec<Bind> = keys.iter().map(|(b, _)| b.clone()).collect();
                entries.extend(keymenu::live_entries(source, &binds, true));
                read.push(LiveKeys { source, keys });
                format!("from {list}")
            }
            Err(e) => format!("not read: {e}"),
        };
    }
    let Some(path) = file else {
        return format!("not read: not {inside} and no {key}");
    };
    let path = resolve_config_path(path, sources.config_path);
    match read_file(source, &path) {
        Ok(binds) => {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default();
            let shown = crate::worktree::tilde(&path, &home);
            entries.extend(keymenu::file_entries(source, &binds, &shown));
            // Enter cannot run them: tde is not inside that multiplexer.
            format!("from {shown} · view only, not {inside}")
        }
        Err(e) => format!("not read: {e:#}"),
    }
}

/// Run the chosen entry, once the menu is out of the way.
fn dispatch(
    mux: &dyn mux::Mux,
    entry: &Entry,
    option: Option<&str>,
    keymap: &Keymap,
    built: &Built,
) -> Result<(), String> {
    let tmux = mux.kind() == MuxKind::Tmux;
    let binding = match entry.run {
        Run::None => return Ok(()),
        Run::Sub(k) if tmux => {
            return replay(mux, option, keymenu::tmux_replay_sub(k), &entry.keys);
        }
        Run::Sub(k) => {
            let seq = built
                .exports
                .as_ref()
                .and_then(Exports::sub_prefix)
                .map(|sub| rex_seq(keymap, &[sub, k]));
            let found = built
                .read
                .iter()
                .filter(|r| r.source == Source::Rex)
                .flat_map(|r| r.keys.iter())
                .find(|(_, b)| seq.as_deref() == Some(b.keys.as_str()));
            let Some((_, b)) = found else {
                return Err(format!(
                    "{} is not bound in Rex: add the lines `tde keys export rex` prints",
                    entry.keys
                ));
            };
            b
        }
        Run::Mux(j) => {
            let Some((bind, b)) = built
                .read
                .iter()
                .find(|r| r.source == entry.source)
                .and_then(|r| r.keys.get(j))
            else {
                return Ok(());
            };
            if tmux && option.is_some() {
                return replay(mux, option, keymenu::tmux_replay_binding(bind), &entry.keys);
            }
            b
        }
    };
    // In a Rex float, hide it first: the binding then acts on the pane below, as a
    // tmux key does once the popup has closed. Outside a float there is nothing to
    // hide.
    mux.leave_float()
        .map_err(|e| format!("hiding the menu's float: {e}"))?;
    mux.run_binding(binding).map_err(|e| e.to_string())
}

/// `tde keys --menu --float`: open the menu where `prefix a ?` opens it. In tmux
/// that is the bind line's own command (a popup, and the chosen key replayed once it
/// closed); in Rex and zellij a floating layer running `tde keys --menu`.
fn float(config_path: &Path) -> Result<ExitCode> {
    let env = Env::from_process();
    let Some(kind) = mux::detect(&env, None, &SystemRunner) else {
        eprintln!(
            "tde keys --menu --float: not inside tmux, Rex or zellij \
             (none of $TMUX, $REX_SESSION, $ZELLIJ is set)"
        );
        return Ok(ExitCode::FAILURE);
    };
    let host = LocalHost::new(SystemRunner, Profile::Personal);
    let m = mux::local(kind, SystemRunner, host.host_id()?, Profile::Personal, env);
    if kind == MuxKind::Tmux {
        m.run_binding(&tmux_command(bindfiles::key_menu_action()))?;
        return Ok(ExitCode::SUCCESS);
    }
    let exe = std::env::current_exe().context("finding the tde binary")?;
    let command = vec![
        exe.display().to_string(),
        "--config".to_owned(),
        config_path.display().to_string(),
        "keys".to_owned(),
        "--menu".to_owned(),
    ];
    let cols = m.window_cols().or_else(tde_tui::terminal_cols);
    m.float(&mux::Float {
        title: "tde · keys".to_owned(),
        command,
        cwd: None,
        cols,
        ..mux::Float::default()
    })?;
    Ok(ExitCode::SUCCESS)
}

/// A tmux command line to run through the adapter, as a binding of no key.
fn tmux_command(command: String) -> Binding {
    Binding {
        table: KeyTable::Other(String::new()),
        keys: String::new(),
        command,
        args: Vec::new(),
        note: String::new(),
        repeat: false,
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
            .run_binding(&tmux_command(commands))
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

#[cfg(test)]
mod tests {
    use super::*;
    use tde_core::DefaultMux;

    fn source_for(default_mux: DefaultMux) -> Option<Source> {
        let config = Config {
            default_mux,
            ..Config::default()
        };
        let live: LiveMux = Ok(None);
        mux_source(&Sources {
            defer: false,
            delay: None,
            config_path: Path::new("config.yaml"),
            config: &config,
            fake: false,
            live: &live,
        })
    }

    #[test]
    fn outside_a_multiplexer_only_default_mux_has_a_group() {
        assert_eq!(source_for(DefaultMux::Tmux), Some(Source::Tmux));
        assert_eq!(source_for(DefaultMux::Rex), Some(Source::Rex));
        assert_eq!(source_for(DefaultMux::Zellij), None);
        assert_eq!(source_for(DefaultMux::None), None);
    }

    /// The menu's groups, each with where its keys came from, as built with `live`
    /// and `default_mux = tmux` (no real multiplexer is called: the fixture runner
    /// answers nothing).
    fn groups_with(live: &LiveMux) -> Vec<(Source, String)> {
        let config = Config {
            default_mux: DefaultMux::Tmux,
            ..Config::default()
        };
        let sources = Sources {
            defer: false,
            delay: None,
            config_path: Path::new("config.yaml"),
            config: &config,
            fake: false,
            live,
        };
        let keymap = Keymap::from_config(&config.keys).expect("keymap");
        let nav = NavKeys::from_config(&config.keys).expect("nav");
        let built = build(&sources, &keymap, &nav);
        built
            .menu
            .groups()
            .iter()
            .map(|g| (g.source, g.from.clone()))
            .collect()
    }

    fn fixture_mux(kind: MuxKind) -> LiveMux {
        Ok(Some(mux::local(
            kind,
            tde_adapters::FixtureRunner::new(),
            tde_core::HostId::new("my-host"),
            Profile::Personal,
            Env::default(),
        )))
    }

    #[test]
    fn inside_rex_only_rex_has_a_group() {
        let shown: Vec<Source> = groups_with(&fixture_mux(MuxKind::Rex))
            .into_iter()
            .map(|(s, _)| s)
            .collect();
        assert_eq!(
            shown,
            vec![Source::Tde, Source::Rex],
            "not default_mux's tmux"
        );
    }

    #[test]
    fn inside_zellij_only_tde_has_a_group() {
        let shown: Vec<Source> = groups_with(&fixture_mux(MuxKind::Zellij))
            .into_iter()
            .map(|(s, _)| s)
            .collect();
        assert_eq!(shown, vec![Source::Tde], "not default_mux's tmux");
    }

    #[test]
    fn a_detected_multiplexer_that_did_not_open_keeps_its_group() {
        let live: LiveMux = Err(EnvMuxError {
            kind: MuxKind::Rex,
            error: "no host id".to_owned(),
        });
        let groups = groups_with(&live);
        assert_eq!(groups.len(), 2, "{groups:?}");
        let (source, from) = &groups[1];
        assert_eq!(*source, Source::Rex, "not default_mux's tmux");
        assert!(from.starts_with("not read: "), "{from}");
        assert!(from.contains("no host id"), "{from}");
    }

    #[test]
    fn a_bind_file_outside_its_multiplexer_is_view_only() {
        let dir = std::env::temp_dir().join(format!("tde-keys-menu-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let file = dir.join("rex.keys");
        std::fs::write(&file, "").expect("write");
        let mut config = Config {
            default_mux: DefaultMux::Rex,
            ..Config::default()
        };
        config.keys.rex = Some(file.display().to_string());
        let live: LiveMux = Ok(None);
        let sources = Sources {
            defer: false,
            delay: None,
            config_path: Path::new("config.yaml"),
            config: &config,
            fake: false,
            live: &live,
        };
        let mut entries = Vec::new();
        let mut read = Vec::new();
        let from = mux_group(&sources, Source::Rex, &mut entries, &mut read, &mut None);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(from.ends_with("view only, not in Rex"), "{from}");
    }

    #[test]
    fn the_fake_menu_lists_tde_and_one_multiplexer() {
        let config = Config::default();
        let live: LiveMux = Ok(None);
        let sources = Sources {
            defer: false,
            delay: None,
            config_path: Path::new("config.yaml"),
            config: &config,
            fake: true,
            live: &live,
        };
        let keymap = Keymap::from_config(&config.keys).expect("keymap");
        let nav = NavKeys::from_config(&config.keys).expect("nav");
        let built = build(&sources, &keymap, &nav);
        let shown: Vec<Source> = built.menu.groups().iter().map(|g| g.source).collect();
        assert_eq!(shown, vec![Source::Tde, Source::Tmux]);
        assert!(
            built.menu.entries().iter().all(|e| e.source != Source::Rex),
            "no Rex keys outside Rex"
        );
    }
}
