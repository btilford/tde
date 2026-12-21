//! `tde run <name> [--target …]`: one of your actions (`actions:` in the config) on
//! a session, an agent, or the pane you are in. `:run <name>` on the command lines
//! and `prefix a x <key>` from `tde keys export` come here too.
//!
//! The target is read like `tde cmd` reads it ([`crate::read_local`]); git is asked
//! about its directory ([`GitFacts`]); the action's variables are set in its
//! environment (and put in quoted for a `{var}`), and the command opens where its
//! `open` says ([`MuxActions::open`]). A variable with no value is refused, never
//! run empty. Outside a multiplexer the action runs in
//! this terminal, on this directory.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context as _, Result, bail};
use clap::Args;
use tde_adapters::action_facts::{LiveFacts, SampleFacts, ssh_config_path};
use tde_adapters::mux::{self, Env};
use tde_adapters::{Adapter as _, Fake, SystemRunner};
use tde_core::custom_actions::binds::{Scope, Surface};
use tde_core::custom_actions::suggest::Suggestion;
use tde_core::custom_actions::{Context, Facts, Prepared, Var, Via, find};
use tde_core::{
    Attach, Config, Detail, EntityKind, Graph, HostId, Item, ItemId, MuxActions, Profile, Switched,
};
use tde_tui::custom::{context_of, pane_context};
use tde_tui::{Entries, RecordingMux};

use crate::{nav, unix_now};

#[derive(Debug, Args)]
pub struct RunArgs {
    /// The action: its `name` in `actions:`. Without one, lists every action and
    /// whether it applies to the target.
    #[arg(value_name = "NAME", conflicts_with = "suggested")]
    name: Option<String>,
    /// Run the suggested action instead: the newest whose `on` event happened, on
    /// the row it happened on. The newest when this runs: what the status bar showed
    /// beside `!` a moment ago, unless a newer event came in since.
    #[arg(long, conflicts_with = "target")]
    suggested: bool,
    /// With `--suggested`: drop the suggestion without running it.
    #[arg(
        long,
        requires = "suggested",
        conflicts_with_all = ["print", "here", "beside", "no_focus"]
    )]
    dismiss: bool,
    /// Open it without taking focus: a split or window in the background. What an
    /// `auto: true` action opens with.
    #[arg(long)]
    no_focus: bool,
    /// The pane it opens beside, when not the pane you are in: a tmux pane id
    /// (`%3`) or a pane's id from `tde nav`. What `prefix a !` passes with
    /// `--suggested`, whose target is the suggestion's own row.
    #[arg(long, value_name = "PANE")]
    beside: Option<String>,
    /// What it runs on: `@pane`, the pane you are in (the default); a session or
    /// agent, by name (`api` or `@api`); or a tmux pane id (`%3`). Outside a
    /// multiplexer, `@pane` is this directory.
    #[arg(long, value_name = "TARGET")]
    target: Option<String>,
    /// Give a variable a value, over what the target says: `--set file=src/main.rs`.
    /// Repeat for more. The variables: worktree, repo, branch, file, mr, plan, host.
    #[arg(long = "set", value_name = "VAR=VALUE")]
    set: Vec<String>,
    /// Print the command line it would run, the variables it sets included, and open
    /// nothing.
    #[arg(long)]
    print: bool,
    /// Run it in this terminal, whatever its `open` says: how a Rex float bound to
    /// `prefix a x <key>` runs it.
    #[arg(long, conflicts_with = "print")]
    here: bool,
    /// Use the built-in sample data and a recording multiplexer.
    #[arg(long)]
    fake: bool,
}

/// `--set` values, by variable.
fn sets(set: &[String]) -> Result<BTreeMap<Var, String>> {
    set.iter()
        .map(|s| {
            let (name, value) = s
                .split_once('=')
                .with_context(|| format!("--set {s}: write VAR=VALUE"))?;
            let var = Var::from_name(name).with_context(|| {
                format!(
                    "--set {s}: {name} is not a variable (one of {})",
                    Var::ALL.map(Var::name).join(", ")
                )
            })?;
            Ok((var, value.to_owned()))
        })
        .collect()
}

/// Where an action opens: through a multiplexer, or here.
enum Opener {
    /// A multiplexer, or the recording one with `--fake`.
    Mux(Box<dyn MuxActions>),
    /// No multiplexer: in this terminal.
    Here,
}

/// What the action runs on, and through what.
struct Aim {
    cx: Context,
    /// The target as the messages name it.
    shown: String,
    opener: Opener,
    facts: Box<dyn Facts>,
    fake: bool,
}

pub fn run(config_path: &Path, args: &RunArgs) -> Result<ExitCode> {
    let config = Config::load_from(config_path)?;
    let set = sets(&args.set)?;
    let mut acting_on = None;
    let (target, name) = if args.suggested {
        let Some(s) = suggested(&config, args)? else {
            return Ok(ExitCode::FAILURE);
        };
        if args.dismiss {
            crate::emit(&format!("dismissed {} on {}\n", s.action, s.shown))?;
            return Ok(ExitCode::SUCCESS);
        }
        let picked = (s.target.as_str().to_owned(), Some(s.action.clone()));
        acting_on = Some(s);
        picked
    } else {
        let target = args.target.as_deref().unwrap_or("@pane").to_owned();
        (target, args.name.clone())
    };
    let target = target.as_str();
    let mut aim = if args.fake {
        sample(target)?
    } else {
        local(&config, target, args.beside.as_deref())?
    };
    let change = match &name {
        Some(n) => find(&config.actions, n).is_ok_and(|a| a.needs_change()),
        None => config.actions.iter().any(|a| a.needs_change()),
    };
    aim.cx.values.extend(set);
    aim.cx.probe(aim.facts.as_ref(), change);
    let Some(name) = &name else {
        return list(&config, &aim);
    };
    let def = match find(&config.actions, name) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("tde run: {e}");
            return Ok(ExitCode::FAILURE);
        }
    };
    let mut prepared = match def.prepare(&aim.cx) {
        Ok(p) => p,
        Err(why) => {
            eprintln!("tde run {name}: not for {}: {why}", aim.shown);
            return Ok(ExitCode::FAILURE);
        }
    };
    prepared.focus = !args.no_focus;
    if args.print {
        if let Some(note) = on_rex(&prepared) {
            eprintln!("{note}");
        }
        crate::emit(&format!("{}\n", prepared.line))?;
        return Ok(ExitCode::SUCCESS);
    }
    if args.here && !aim.fake {
        aim.opener = Opener::Here;
    }
    // A suggestion is acted on once it opened, or just before this process hands
    // the terminal over to it, which never returns: one that failed is offered again.
    let acting_on = acting_on.filter(|_| !aim.fake);
    open(&prepared, aim, &mut || {
        if let Some(s) = &acting_on {
            crate::suggest::mark_seen(s);
        }
    })
}

/// `--suggested`: the newest suggestion, or `None` with the reason said. With
/// `--dismiss` it is remembered as seen at once; otherwise once it opens.
fn suggested(config: &Config, args: &RunArgs) -> Result<Option<Suggestion>> {
    let newest = if args.fake {
        crate::suggest::sample(&config.actions).into_iter().next()
    } else {
        crate::suggest::newest(config)?
    };
    let Some(s) = newest else {
        eprintln!("tde run --suggested: nothing is suggested now");
        return Ok(None);
    };
    if args.dismiss && !args.fake {
        crate::suggest::mark_seen(&s);
    }
    Ok(Some(s))
}

/// Every action, and whether it applies to the target or why not.
fn list(config: &Config, aim: &Aim) -> Result<ExitCode> {
    if config.actions.is_empty() {
        crate::emit("no actions: add them under actions: in the config (docs/actions.md)\n")?;
        return Ok(ExitCode::SUCCESS);
    }
    let width = config
        .actions
        .iter()
        .map(|a| a.name.chars().count())
        .max()
        .unwrap_or(0);
    let mut out = format!("actions for {}:\n", aim.shown);
    for a in &config.actions {
        let state = match a.check(&aim.cx) {
            Ok(()) => format!("applies · {} · {}", a.open.name(), a.run.as_str()),
            Err(why) => format!("hidden · {why}"),
        };
        out.push_str(&format!("  {:width$}  {state}\n", a.name));
    }
    crate::emit(&out)?;
    Ok(ExitCode::SUCCESS)
}

/// Where an action on a Rex server runs, for `--print` to say on standard error
/// (its standard output is only the line). Each value is quoted; `None` for an
/// action that runs no such way.
fn on_rex(p: &Prepared) -> Option<String> {
    let Some(Via::Rex {
        server, session, ..
    }) = &p.via
    else {
        return None;
    };
    Some(format!(
        "tde run {}: runs through Rex on {server:?}, session {session:?}, in {:?}",
        p.name,
        p.cwd.as_deref().unwrap_or_default()
    ))
}

/// Open `p`. `opened` is called once it is open, and on the paths that run it in
/// this terminal (`--here`, a tmux popup's), which never return, just before.
fn open(p: &Prepared, aim: Aim, opened: &mut dyn FnMut()) -> Result<ExitCode> {
    // A row on another Rex server opens there, whatever opens actions here: never
    // in this terminal.
    if !aim.fake
        && let Some(done) = tde_adapters::mux::rex::open_action(&SystemRunner, p)
    {
        done.map_err(|e| anyhow::anyhow!("tde run {}: {e}", p.name))?;
        opened();
        return Ok(ExitCode::SUCCESS);
    }
    let switched = match aim.opener {
        Opener::Here => Switched::Attach(Attach::in_dir(&p.argv, p.cwd.as_deref())),
        Opener::Mux(mut m) => {
            let switched = m
                .open(p)
                .map_err(|e| anyhow::anyhow!("tde run {}: {e}", p.name))?;
            if aim.fake {
                crate::emit(&format!("{} (sample data: nothing opened)\n", recorded(p)))?;
                return Ok(ExitCode::SUCCESS);
            }
            switched
        }
    };
    hand_over(switched, opened, crate::attach::finish)
}

/// Call `opened`, then `finish` with `switched`: before, since `finish` may exec
/// the action in this process and never return.
fn hand_over(
    switched: Switched,
    opened: &mut dyn FnMut(),
    finish: impl FnOnce(Switched) -> Result<ExitCode>,
) -> Result<ExitCode> {
    opened();
    finish(switched)
}

/// What the recording multiplexer was asked, as its call reads.
fn recorded(p: &Prepared) -> String {
    let mut m = RecordingMux::default();
    let _ = m.open(p);
    m.calls.join("\n")
}

/// The sample's target: its shell pane `%4` by default, a pane `%N`, or a row by
/// name.
fn sample(target: &str) -> Result<Aim> {
    let items = Fake::sample().snapshot()?;
    let local = tde_core::HostId::new("host-a");
    let (cx, shown) = resolve(&items, &local, target, |p| {
        Some(ItemId::new(format!("pane:host-a:{}", p.unwrap_or("%4"))))
    })?;
    Ok(Aim {
        cx,
        shown,
        opener: Opener::Mux(Box::new(RecordingMux::sample())),
        facts: Box::new(SampleFacts),
        fake: true,
    })
}

/// This machine's target, read as `tde cmd` reads it. `beside` (`--beside`) is the
/// pane it opens beside when that is not the pane tde runs in.
fn local(config: &Config, target: &str, beside: Option<&str>) -> Result<Aim> {
    let mut env = Env::from_process();
    if target.starts_with('%') {
        // The pane a tmux binding names: the one it acts on, and splits beside.
        env.tmux_pane = Some(target.to_owned());
    }
    let mut warnings = Vec::new();
    let crate::LocalRead {
        mut items,
        current,
        mux: kind,
        host,
    } = crate::read_local(config, env.clone(), true, &mut |w| warnings.push(w))?;
    if let Some(pane) = beside {
        place_beside(&mut env, &host, pane);
    }
    match nav::statuses() {
        Ok(s) => {
            let s = nav::resumed(&items, &host, &s);
            nav::add_agents(&mut items, &host, &s, unix_now(), nav::timeouts(config));
        }
        Err(e) => warnings.push(format!("{e:#}")),
    }
    for w in &warnings {
        eprintln!("tde: {w}");
    }
    let cwd =
        std::env::current_dir().map_or_else(|_| String::from("."), |d| d.display().to_string());
    let m = kind.map(|k| mux::local(k, SystemRunner, host.clone(), Profile::Personal, env));
    let own = m.as_ref().and_then(|m| m.own_pane());
    let (cx, shown) = resolve_or_here(&items, &host, target, own, &cwd)?;
    let opener = match m {
        Some(m) => Opener::Mux(Box::new(
            crate::lineage::bridge(m, &items, cwd).with_current(current),
        )),
        None => Opener::Here,
    };
    Ok(Aim {
        cx,
        shown,
        opener,
        facts: Box::new(LiveFacts::new(
            tde_adapters::BoundedRunner::within(std::time::Duration::from_secs(5)),
            ssh_config_path(),
        )),
        fake: false,
    })
}

/// Point `env` at `pane`, so a split or layer opens beside it: a tmux pane id
/// (`%3`), or a pane's item id on this host `host` (`pane:<host>:tmux/%3`,
/// `pane:<host>:rex/<session>/<block>`). A pane of another host, a Rex block of a
/// session tde is not in, or any other form, leaves `env` as it is: the action
/// opens beside tde's own pane.
fn place_beside(env: &mut Env, host: &HostId, pane: &str) {
    if pane.starts_with('%') {
        env.tmux_pane = Some(pane.to_owned());
        return;
    }
    let local = format!("pane:{host}:");
    let Some(key) = pane.strip_prefix(&local) else {
        return;
    };
    if let Some(p) = key.strip_prefix("tmux/") {
        env.tmux_pane = Some(p.to_owned());
    } else if let Some((session, block)) = key.strip_prefix("rex/").and_then(|k| k.split_once('/'))
    {
        // Only a block of the Rex session tde is in: another session's is not
        // where this one draws, and outside Rex there is none to draw in.
        if env.rex_session.as_deref() == Some(session) {
            env.rex_session = Some(session.to_owned());
            env.rex_block = Some(block.to_owned());
        }
    }
}

/// [`resolve`] on this machine, where `own` is the pane tde runs in. With no pane
/// (no multiplexer, or not in one of its panes), `@pane` and a pane id are this
/// directory, `cwd`. Any other failure is an error: a pane that is there but cannot
/// be read is never quietly swapped for this directory.
fn resolve_or_here(
    items: &[Item],
    host: &tde_core::HostId,
    target: &str,
    own: Option<ItemId>,
    cwd: &str,
) -> Result<(Context, String)> {
    if own.is_none() && (target == "@pane" || target.starts_with('%')) {
        return Ok((
            Context {
                host: Some(host.to_string()),
                local: true,
                dir: Some(cwd.to_owned()),
                ..Context::default()
            },
            cwd.to_owned(),
        ));
    }
    resolve(items, host, target, |_| own.clone())
}

/// The context of `target` among `items`: `@pane` or a pane id (`%3`) through
/// `pane`, which names the pane's item; anything else a session or agent row by
/// name.
pub(crate) fn resolve(
    items: &[Item],
    local: &tde_core::HostId,
    target: &str,
    pane: impl Fn(Option<&str>) -> Option<ItemId>,
) -> Result<(Context, String)> {
    let entries = Entries::build(&Graph::build(items.to_vec())?);
    // A pane's context: the agent running in it, if one is.
    let of_pane = |item: &Item| {
        let agent = entries
            .rows
            .iter()
            .find(|e| e.pane.as_ref() == Some(&item.id) && e.kind == EntityKind::Agent);
        pane_context(item, agent, &item.host == local, &entries)
    };
    // An item id, as a surface names its row: `pane:<host>:tmux/%3`.
    if let Some(item) = items.iter().find(|i| i.id.as_str() == target) {
        if matches!(item.detail, Detail::Pane { .. }) {
            return Ok((of_pane(item), item.name.clone()));
        }
        if let Some(row) = entries.rows.iter().find(|e| e.id == item.id) {
            return Ok((context_of(row, &entries), row.name.clone()));
        }
    }
    if target == "@pane" || target.starts_with('%') {
        let raw = target.starts_with('%').then_some(target);
        let id = pane(raw).context("no pane to run on: not in a multiplexer pane")?;
        let item = items
            .iter()
            .find(|i| i.id == id || i.id.is_pane(&id))
            .with_context(|| format!("pane {id} is not in the snapshot"))?;
        if !matches!(item.detail, Detail::Pane { .. }) {
            bail!("{id} is not a pane");
        }
        let shown = raw.map_or_else(|| "the pane you are in".to_owned(), |p| format!("pane {p}"));
        return Ok((of_pane(item), shown));
    }
    let name = target.strip_prefix('@').unwrap_or(target);
    let row = entries
        .rows
        .iter()
        .filter(|e| e.name == name)
        .min_by_key(|e| match e.row {
            tde_tui::entry::RowKind::Session => 0,
            tde_tui::entry::RowKind::Agent => 1,
            _ => 2,
        })
        .with_context(|| format!("no session, agent or project named {name}"))?;
    Ok((context_of(row, &entries), name.to_owned()))
}

/// The config's actions for a surface's menu and `:run`, with git read through a
/// bounded runner, or the sample's facts with `--fake`.
/// Its menus and keys come too; a `bind:` that takes a key tde binds without
/// `override` is the error.
pub(crate) fn for_surface(config: &Config, fake: bool) -> Result<tde_tui::custom::Actions, String> {
    let facts: std::sync::Arc<dyn Facts + Send + Sync> = if fake {
        std::sync::Arc::new(SampleFacts)
    } else {
        std::sync::Arc::new(LiveFacts::new(
            tde_adapters::BoundedRunner::within(std::time::Duration::from_secs(2)),
            ssh_config_path(),
        ))
    };
    tde_tui::custom::Actions::from_config(config, facts)
}

/// The actions' names and commands, for `:run`'s completion on `surface`: those in
/// its menu (`menus:`, `menu:`) first, in that order, then the rest.
pub(crate) fn names(config: &Config, surface: Surface) -> Vec<(String, String)> {
    let first =
        tde_core::custom_actions::binds::menu_actions(surface, &config.menus, &config.actions);
    let rank = |name: &str| first.iter().position(|n| n == name).unwrap_or(usize::MAX);
    let mut out: Vec<(usize, String, String)> = config
        .actions
        .iter()
        .map(|a| (rank(&a.name), a.name.clone(), a.run.as_str().to_owned()))
        .collect();
    out.sort_by_key(|(r, _, _)| *r);
    out.into_iter().map(|(_, n, r)| (n, r)).collect()
}

/// The keys that run an action in `scope` (`keys.nav`, a `bind:` with scope nav
/// …), checked as every surface checks them.
pub(crate) fn keys_in(
    config_path: &Path,
    config: &Config,
    scope: Scope,
) -> anyhow::Result<Vec<(tde_tui::keys::Key, String)>> {
    let bound = tde_tui::custom::bindings(config)
        .map_err(|e| anyhow::anyhow!("{}: {e}", config_path.display()))?;
    Ok(bound
        .into_iter()
        .filter(|b| b.scope == scope)
        .map(|b| (b.key, b.action))
        .collect())
}

/// Run `name` on `target` from a surface: checked first with `--print`, so a
/// hidden action says why at once, then opened by a `tde run` left running, so the
/// surface goes on. What to tell the user, or the problem.
pub(crate) fn launch(
    config_path: &Path,
    name: &str,
    target: &str,
    fake: bool,
) -> Result<String, String> {
    launch_with(config_path, name, target, fake, true, None)
}

/// [`launch`], taking focus or not (`--no-focus`), beside the pane `beside`
/// (`--beside`) when given.
pub(crate) fn launch_with(
    config_path: &Path,
    name: &str,
    target: &str,
    fake: bool,
    focus: bool,
    beside: Option<&str>,
) -> Result<String, String> {
    let mut args = vec!["run", name, "--target", target];
    if !focus {
        args.push("--no-focus");
    }
    if let Some(pane) = beside {
        args.extend(["--beside", pane]);
    }
    if fake {
        args.push("--fake");
    }
    let mut check = args.clone();
    check.push("--print");
    let out = crate::split::tde_argv(config_path, &check)
        .and_then(|argv| {
            std::process::Command::new(&argv[0])
                .args(&argv[1..])
                .output()
                .with_context(|| format!("tde {}", check.join(" ")))
        })
        .map_err(|e| format!("{e:#}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(err.trim().trim_start_matches("tde ").to_owned());
    }
    if fake {
        return Ok(format!("would open {name} (sample data)"));
    }
    let argv = crate::split::tde_argv(config_path, &args).map_err(|e| format!("{e:#}"))?;
    let mut cmd = std::process::Command::new(&argv[0]);
    // What goes wrong after the check (the multiplexer refusing to open it) is
    // written to the actions log in tde's state directory: the surface has moved on.
    let log = tde_store::state_dir()
        .ok()
        .and_then(|dir| action_log(&dir, name, target))
        .map(|(file, _)| file);
    let stderr = log.map_or_else(std::process::Stdio::null, std::process::Stdio::from);
    cmd.args(&argv[1..])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(stderr);
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    cmd.spawn()
        .map(|_| format!("opening {name}"))
        .map_err(|e| format!("tde run {name}: {e}"))
}

/// Write `problem` with `name` on `target` to the actions log in `state`: where a
/// surface that opened an action on its own says what went wrong, since it has no
/// line of its own to say it on.
pub(crate) fn log_problem(state: &Path, name: &str, target: &str, problem: &str) {
    use std::io::Write as _;
    if let Some((mut file, _)) = action_log(state, name, target) {
        let _ = writeln!(file, "{problem}");
    }
}

/// The name of the actions log, in tde's state directory.
const ACTION_LOG: &str = "actions.log";

/// The actions log in `state`, opened to append, with a line naming the run that
/// follows: what a `tde run` launched from a surface writes its errors to. `None`
/// when it cannot be opened (the run's errors are then lost, not its launch).
fn action_log(
    state: &Path,
    name: &str,
    target: &str,
) -> Option<(std::fs::File, std::path::PathBuf)> {
    use std::io::Write as _;
    std::fs::create_dir_all(state).ok()?;
    let path = state.join(ACTION_LOG);
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&path).ok()?;
    writeln!(file, "{} tde run {name} --target {target}", unix_now()).ok()?;
    Some((file, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_completes_a_surfaces_menu_first_in_its_order() {
        let config = Config::parse(
            "actions:\n  - {name: a, run: x}\n  - {name: b, run: x, menu: [nav]}\n  \
             - {name: c, run: x}\nmenus:\n  nav:\n    - items: [c]\n",
            Path::new("/path/to/config.yaml"),
        )
        .expect("valid");
        let order = |s| {
            names(&config, s)
                .into_iter()
                .map(|(n, _)| n)
                .collect::<Vec<_>>()
        };
        assert_eq!(order(Surface::Nav), ["c", "b", "a"]);
        assert_eq!(
            order(Surface::Portal),
            ["a", "c", "b"],
            "b left the portal's menu"
        );
    }

    #[test]
    fn an_action_opens_beside_the_pane_it_is_told_on_this_host_only() {
        let host = HostId::new("host-a");
        let beside = |session: Option<&str>, pane: &str| {
            let mut env = Env {
                tmux_pane: Some("%1".into()),
                rex_session: session.map(str::to_owned),
                ..Env::default()
            };
            place_beside(&mut env, &host, pane);
            (env.tmux_pane, env.rex_session, env.rex_block)
        };
        assert_eq!(beside(None, "%7").0.as_deref(), Some("%7"));
        assert_eq!(beside(None, "pane:host-a:tmux/%3").0.as_deref(), Some("%3"));
        let (_, session, block) = beside(Some("s1"), "pane:host-a:rex/s1/b2");
        assert_eq!(
            (session.as_deref(), block.as_deref()),
            (Some("s1"), Some("b2"))
        );
        assert_eq!(
            beside(None, "pane:host-b:tmux/%3").0.as_deref(),
            Some("%1"),
            "another host's pane: unchanged"
        );
        let (_, session, block) = beside(None, "pane:host-a:rex/s1/b2");
        assert_eq!((session, block), (None, None), "tde in no Rex session");
        let (_, session, block) = beside(Some("s9"), "pane:host-a:rex/s1/b2");
        assert_eq!(
            (session.as_deref(), block),
            (Some("s9"), None),
            "another session"
        );
        assert_eq!(
            beside(None, "pane:host-a:zellij/4").0.as_deref(),
            Some("%1")
        );
    }

    #[test]
    fn a_suggestion_is_marked_before_this_process_hands_over_to_it() {
        let marked = std::cell::Cell::new(false);
        let code = hand_over(
            Switched::Attach(Attach::in_dir(&["tuicr".to_owned()], None)),
            &mut || marked.set(true),
            |_| {
                // `finish` execs here and never returns: the mark must be in.
                assert!(marked.get(), "marked before the exec");
                Ok(ExitCode::SUCCESS)
            },
        )
        .expect("handed over");
        assert_eq!(code, ExitCode::SUCCESS);
    }

    #[test]
    fn sets_take_known_variables_only() {
        let s = sets(&["file=src/a b.rs".to_owned(), "mr=7".to_owned()]).expect("ok");
        assert_eq!(s.get(&Var::File).map(String::as_str), Some("src/a b.rs"));
        assert!(sets(&["nope=1".to_owned()]).is_err());
        assert!(sets(&["file".to_owned()]).is_err());
    }

    #[test]
    fn with_no_pane_the_target_is_this_directory_and_an_unreadable_pane_is_an_error() {
        let items = Fake::sample().snapshot().expect("sample");
        let host = tde_core::HostId::new("host-a");
        let (cx, shown) =
            resolve_or_here(&items, &host, "@pane", None, "/path/to/here").expect("no pane");
        assert_eq!(cx.dir.as_deref(), Some("/path/to/here"));
        assert_eq!(shown, "/path/to/here");
        // In a pane the snapshot does not have: said, never run here instead.
        let gone = Some(ItemId::new("pane:host-a:%99"));
        let err = resolve_or_here(&items, &host, "@pane", gone, "/path/to/here")
            .expect_err("a pane it cannot read");
        assert!(err.to_string().contains("not in the snapshot"), "{err:#}");
        // A name that is no row is an error with or without a pane.
        assert!(resolve_or_here(&items, &host, "@nosuch", None, "/path/to/here").is_err());
    }

    #[test]
    fn the_actions_log_is_appended_to_with_a_line_per_run() {
        let dir =
            std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/tmp"))
                .join(format!("tde-action-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (_, path) = action_log(&dir, "lazygit", "%3").expect("opened");
        assert!(action_log(&dir, "review", "@pane").is_some());
        let text = std::fs::read_to_string(&path).expect("written");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert!(lines[0].ends_with(" tde run lazygit --target %3"), "{text}");
        assert!(
            lines[1].ends_with(" tde run review --target @pane"),
            "{text}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_samples_targets_resolve_to_their_rows() {
        let a = sample("@pane").expect("the shell pane");
        assert_eq!(a.cx.kind, Some(EntityKind::Pane));
        assert_eq!(a.cx.dir.as_deref(), Some("/path/to/src/infra"));
        let a = sample("%3").expect("an agent's pane");
        assert_eq!(a.cx.kind, Some(EntityKind::Agent));
        let a = sample("web").expect("a session by name");
        assert_eq!(a.cx.kind, Some(EntityKind::Session));
        assert!(a.cx.local);
        assert!(sample("@nosuch").is_err());
        let a = sample("pane:host-a:%10").expect("a pane by its id");
        assert_eq!(a.cx.kind, Some(EntityKind::Agent));
        assert_eq!(a.cx.dir.as_deref(), Some("/path/to/src/web"));
    }

    #[test]
    fn a_samples_remote_rows_run_on_their_host_with_the_snapshots_worktree() {
        let action = |yaml: &str| {
            Config::parse(yaml, Path::new("/path/to/config.yaml"))
                .expect("valid")
                .actions
                .remove(0)
        };
        let log = action("actions:\n  - {name: log, run: 'git log {branch}', open: split}\n");
        // host-b's session is in Rex, which knows host-b: through its API.
        let mut a = sample("api-refactor").expect("a Rex session on host-b");
        assert!(!a.cx.local);
        a.cx.probe(a.facts.as_ref(), true);
        let p = log.prepare(&a.cx).expect("on host-b");
        assert_eq!(
            p.via,
            Some(Via::Rex {
                server: "host-b".to_owned(),
                session: "api-refactor".to_owned(),
                block: None,
            })
        );
        assert_eq!(p.argv[..2], ["sh", "-c"]);
        assert!(p.line.ends_with("git log 'feat/api-v2'"), "{}", p.line);
        assert_eq!(p.cwd.as_deref(), Some("/path/to/worktrees/api-v2/api"));
        assert_eq!(
            recorded(&p),
            format!(
                "open split log on rex host-b api-refactor in /path/to/worktrees/api-v2/api: {}",
                p.line
            )
        );
        // host-c's session is in tmux: over ssh, into the snapshot's worktree.
        let mut a = sample("api-gateway-tests").expect("a tmux session on host-c");
        a.cx.probe(a.facts.as_ref(), true);
        let p = log.prepare(&a.cx).expect("on host-c");
        assert_eq!(p.argv[..4], ["ssh", "-t", "--", "host-c"]);
        let dir = tde_core::custom_actions::remote_word("/path/to/src/api").expect("fits");
        let dir = dir.rsplit(' ').next().expect("the encoded bytes");
        assert!(p.argv[4].contains(dir), "{}", p.argv[4]);
        assert!(p.line.starts_with("ssh -t -- host-c 'sh -c "), "{}", p.line);
        assert_eq!(p.cwd, None);
        // `{repo}` needs git there: hidden.
        let repo = action("actions:\n  - {name: repo, run: 'gh repo view {repo}'}\n");
        assert_eq!(
            repo.prepare(&a.cx),
            Err(tde_core::custom_actions::Hidden::Missing(Var::Repo))
        );
    }
}
