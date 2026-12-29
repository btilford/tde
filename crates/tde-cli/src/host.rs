//! `tde host`: the hosts of the config (story tde-hosts-config).
//!
//! `list` shows this machine and the configured hosts. `import ssh` prints the
//! `hosts:` YAML for the names `~/.ssh/config` has and the config does not. Like
//! `tde bookmark export`, it prints and never writes the config.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Args, Subcommand};
use serde_json::json;
use tde_adapters::action_facts::ssh_config_hosts_at;
use tde_adapters::remote::{self, Fetched, Via};
use tde_adapters::runner::Runner;
use tde_adapters::{BoundedRunner, LocalHost, SystemRunner};
use tde_core::Config;
use tde_core::hosts::{Hosts, ssh_target};
use tde_core::model::Profile;
use tde_core::observe::ago;
use tde_store::remote as kept;

use crate::host_install as install;

#[derive(Debug, Subcommand)]
pub enum HostCommand {
    /// List this machine and the hosts in the config.
    List(ListArgs),
    /// Print `hosts:` YAML for hosts found elsewhere. tde never writes the config.
    #[command(subcommand)]
    Import(ImportCommand),
    /// Ask hosts over ssh for their items and keep the answer. A host that does not
    /// answer in 2 s is reported down, with the age of its last answer.
    Refresh(RefreshArgs),
    /// Put this `tde` on a host over ssh, in `~/.local/bin`, or upgrade the one
    /// there. Only a host of the same system and architecture as this machine has a
    /// build to install; there is no release pipeline yet.
    Install(InstallArgs),
}

#[derive(Debug, Args)]
pub struct InstallArgs {
    /// The host to install on, by the name `tde host list` shows. A name the config
    /// lacks is handed to ssh as it is.
    #[arg(value_name = "HOST")]
    host: String,
}

#[derive(Debug, Args)]
pub struct RefreshArgs {
    /// The hosts to ask, by the name `tde host list` shows. Default: every host in
    /// the config. A name the config lacks is handed to ssh as it is.
    #[arg(value_name = "HOST")]
    hosts: Vec<String>,
    /// Print JSON instead of the table.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
pub struct ListArgs {
    /// Print JSON instead of the table.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Subcommand)]
pub enum ImportCommand {
    /// The `Host` names of `~/.ssh/config` (and the files it includes) that the
    /// config does not have yet. Patterns such as `*` are left out.
    Ssh(ImportSshArgs),
}

#[derive(Debug, Args)]
pub struct ImportSshArgs {
    /// Read this ssh config instead of `~/.ssh/config`.
    #[arg(long, value_name = "FILE")]
    file: Option<PathBuf>,
}

pub fn run(cmd: &HostCommand, config: &Config) -> Result<ExitCode> {
    match cmd {
        HostCommand::List(args) => {
            let local = LocalHost::new(SystemRunner, Profile::Personal)
                .host_id()
                .map_or_else(|_| "this machine".to_owned(), |id| id.to_string());
            crate::emit(&list_text(&local, &config.hosts, args.json))?;
            Ok(ExitCode::SUCCESS)
        }
        HostCommand::Refresh(args) => refresh_cmd(args, config),
        HostCommand::Install(args) => install_cmd(args, config),
        HostCommand::Import(ImportCommand::Ssh(args)) => {
            let home = dirs::home_dir();
            let file = match (&args.file, &home) {
                (Some(f), _) => f.clone(),
                (None, Some(h)) => h.join(".ssh").join("config"),
                (None, None) => anyhow::bail!("no home directory: pass --file"),
            };
            if !file.is_file() {
                return Err(anyhow::anyhow!("{} is not a file", file.display()))
                    .context("tde host import ssh");
            }
            let found = ssh_config_hosts_at(&file, home.as_deref());
            let (yaml, skipped) = import_yaml(&found, &config.hosts);
            if skipped > 0 {
                eprintln!(
                    "tde host import ssh: left out {skipped} name(s) with a character a host \
                     name does not take"
                );
            }
            if yaml.is_empty() {
                eprintln!("tde host import ssh: nothing new in {}", display(&file));
                return Ok(ExitCode::SUCCESS);
            }
            crate::emit(&yaml)?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// `tde host install`: put this binary on a host, and say what came of it.
fn install_cmd(args: &InstallArgs, config: &Config) -> Result<ExitCode> {
    let name = args.host.as_str();
    let target = ssh_target(&config.hosts, name);
    // A configured target was checked when the config was read; one handed over as
    // typed is checked here, since scp reads `host:path` and ssh reads a leading `-`.
    if target.is_empty()
        || target.starts_with('-')
        || target.contains(|c: char| c.is_whitespace() || c.is_control() || c == ':')
    {
        anyhow::bail!("tde host install: `{name}` is not a host name ssh can be handed");
    }
    let Some(here) = install::Target::here() else {
        anyhow::bail!("tde host install: there is no build to install for this system");
    };
    let exe = std::env::current_exe().context("tde host install: cannot find this binary")?;
    let version = format!("tde {}", env!("CARGO_PKG_VERSION"));
    let state = tde_store::state_dir()?;
    let reuse = remote::reuse_dir(&state);
    let runner = BoundedRunner::within(std::time::Duration::from_secs(120));
    match install::install(&runner, target, &exe, &here, &version, reuse.as_deref()) {
        Ok(done) => {
            crate::emit(&install::report(name, &done))?;
            Ok(ExitCode::SUCCESS)
        }
        Err(why) => {
            eprintln!("tde host install: {why}");
            Ok(ExitCode::FAILURE)
        }
    }
}

/// `tde host refresh`: ask, keep, and say what came of each host.
fn refresh_cmd(args: &RefreshArgs, config: &Config) -> Result<ExitCode> {
    let names: Vec<String> = if args.hosts.is_empty() {
        config.hosts.keys().cloned().collect()
    } else {
        args.hosts.clone()
    };
    if names.is_empty() {
        eprintln!("tde host refresh: no hosts in the config (see `tde host import ssh`)");
        return Ok(ExitCode::SUCCESS);
    }
    let state = tde_store::state_dir()?;
    let reuse = remote::reuse_dir(&state);
    let rows = refresh(
        &BoundedRunner::new(remote::BUDGET),
        &state,
        reuse.as_deref(),
        &config.hosts,
        &names,
        crate::unix_now(),
    );
    crate::emit(&refresh_text(&rows, args.json))?;
    Ok(ExitCode::SUCCESS)
}

/// What asking one host came to.
#[derive(Debug, PartialEq, Eq)]
struct Row {
    name: String,
    state: Outcome,
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    /// It answered: how, and how many items.
    Up { via: Via, items: usize },
    /// It did not: why, and its last answer as (seconds ago, items), when kept.
    Down {
        why: String,
        last: Option<(i64, usize)>,
    },
}

/// Ask every host in `names` at once (each gets the runner's own budget, so the
/// whole takes one budget and not one per host), keep what answered, and say what
/// each came to, in the order of `names`.
fn refresh<R: Runner + Sync>(
    runner: &R,
    state_dir: &Path,
    reuse: Option<&Path>,
    hosts: &Hosts,
    names: &[String],
    now: i64,
) -> Vec<Row> {
    std::thread::scope(|scope| {
        let asked: Vec<_> = names
            .iter()
            .map(|name| {
                let target = ssh_target(hosts, name);
                scope.spawn(
                    move || match remote::fetch(runner, target, Profile::Personal, reuse) {
                        Fetched::Up { snapshot, via } => {
                            let items = snapshot.items.len();
                            match kept::save(state_dir, target, &snapshot, now) {
                                Ok(()) => Outcome::Up { via, items },
                                Err(e) => Outcome::Down {
                                    why: format!("answered, but could not be kept: {e}"),
                                    last: None,
                                },
                            }
                        }
                        Fetched::Down(why) => Outcome::Down {
                            why,
                            last: kept::load(state_dir, target)
                                .ok()
                                .flatten()
                                .map(|(s, at)| (now.saturating_sub(at).max(0), s.items.len())),
                        },
                    },
                )
            })
            .collect();
        names
            .iter()
            .zip(asked)
            .map(|(name, handle)| Row {
                name: name.clone(),
                state: handle.join().unwrap_or_else(|_| Outcome::Down {
                    why: "the ask failed".to_owned(),
                    last: None,
                }),
            })
            .collect()
    })
}

/// The rows as a table, or as JSON.
fn refresh_text(rows: &[Row], json: bool) -> String {
    let via = |v: Via| match v {
        Via::Tde => "tde",
        Via::Tmux => "tmux",
    };
    if json {
        let rows: Vec<_> = rows
            .iter()
            .map(|r| match &r.state {
                Outcome::Up { via: v, items } => {
                    json!({"name": r.name, "up": true, "via": via(*v), "items": items})
                }
                Outcome::Down { why, last } => json!({
                    "name": r.name,
                    "up": false,
                    "why": why,
                    "last_items": last.map(|(_, n)| n),
                    "last_age_secs": last.map(|(age, _)| age),
                }),
            })
            .collect();
        return format!("{}\n", json!({ "hosts": rows }));
    }
    let width = rows.iter().map(|r| r.name.len()).max().unwrap_or(0);
    let mut out = String::new();
    for r in rows {
        let name = &r.name;
        match &r.state {
            Outcome::Up { via: v, items } => {
                out.push_str(&format!(
                    "{name:<width$}  up    {items} items via {}\n",
                    via(*v)
                ));
            }
            Outcome::Down { why, last } => {
                let kept = last.map_or(String::new(), |(age, n)| {
                    format!(" (last answer {}, {n} items)", ago(age))
                });
                out.push_str(&format!("{name:<width$}  down  {why}{kept}\n"));
            }
        }
    }
    out
}

fn display(p: &Path) -> String {
    p.display().to_string()
}

/// The list: this machine first, then the configured hosts by name.
fn list_text(local: &str, hosts: &Hosts, json: bool) -> String {
    if json {
        let mut rows = vec![json!({"name": local, "local": true})];
        rows.extend(hosts.iter().map(|(name, h)| {
            json!({
                "name": name,
                "local": false,
                "ssh": ssh_target(hosts, name),
                "profile": h.profile,
            })
        }));
        return format!("{}\n", json!({ "hosts": rows }));
    }
    let width = hosts
        .keys()
        .map(String::len)
        .chain([local.len()])
        .max()
        .unwrap_or(0);
    let mut out = format!("{local:<width$}  this machine\n");
    for (name, h) in hosts {
        let profile = h
            .profile
            .as_deref()
            .map_or(String::new(), |p| format!("  [{p}]"));
        out.push_str(&format!(
            "{name:<width$}  ssh {}{profile}\n",
            ssh_target(hosts, name)
        ));
    }
    out
}

/// The `hosts:` YAML for the names in `found` that `hosts` does not have, and how
/// many names were left out for a character that would need quoting in ssh, YAML or
/// both. Names are quoted, so `yes` and `1.5` stay strings.
fn import_yaml(found: &BTreeSet<String>, hosts: &Hosts) -> (String, usize) {
    let ok = |n: &str| {
        !n.starts_with('-')
            && n.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    };
    let skipped = found.iter().filter(|n| !ok(n)).count();
    let new: Vec<&String> = found
        .iter()
        .filter(|n| ok(n) && !hosts.contains_key(*n))
        .collect();
    if new.is_empty() {
        return (String::new(), skipped);
    }
    let mut out = String::from("hosts:\n");
    for n in new {
        out.push_str(&format!("  '{n}': {{}}\n"));
    }
    (out, skipped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tde_core::hosts::HostDef;

    fn hosts() -> Hosts {
        let mut h = Hosts::new();
        h.insert(
            "vps".to_owned(),
            HostDef {
                ssh: Some("me@vps.example.com".to_owned()),
                profile: Some("vps".to_owned()),
            },
        );
        h.insert("nas".to_owned(), HostDef::default());
        h
    }

    #[test]
    fn the_list_names_this_machine_first_then_each_host_with_how_ssh_reaches_it() {
        let text = list_text("laptop", &hosts(), false);
        assert_eq!(
            text,
            "laptop  this machine\nnas     ssh nas\nvps     ssh me@vps.example.com  [vps]\n"
        );
    }

    #[test]
    fn the_json_list_marks_the_local_machine() {
        let v: serde_json::Value =
            serde_json::from_str(&list_text("laptop", &hosts(), true)).expect("json");
        let rows = v["hosts"].as_array().expect("rows");
        assert_eq!(rows[0]["name"], "laptop");
        assert_eq!(rows[0]["local"], true);
        assert_eq!(rows[2]["ssh"], "me@vps.example.com");
        assert_eq!(rows[2]["profile"], "vps");
        assert!(rows[1]["profile"].is_null());
    }

    #[test]
    fn import_prints_only_names_the_config_lacks_quoted_and_skips_odd_ones() {
        let found: BTreeSet<String> = ["nas", "yes", "build.box", "-oBad", "a:b"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let (yaml, skipped) = import_yaml(&found, &hosts());
        assert_eq!(yaml, "hosts:\n  'build.box': {}\n  'yes': {}\n");
        assert_eq!(skipped, 2);
        // The output parses back as the config's `hosts:` section.
        let parsed = Config::parse(&yaml, Path::new("config.yaml")).expect("parses");
        assert!(parsed.hosts.contains_key("yes"));
        // Nothing new: nothing printed.
        let all: BTreeSet<String> = ["nas", "vps"].into_iter().map(str::to_owned).collect();
        assert_eq!(import_yaml(&all, &hosts()), (String::new(), 0));
    }

    fn ssh_key(host: &str, remote: &str) -> String {
        format!("ssh -o BatchMode=yes -o ConnectTimeout=2 -- {host} {remote}")
    }

    const SNAP: &str = r#"{"version":1,"items":[{"id":"host:vps","name":"vps","host":"vps","profile":"personal","kind":"host","local":false}]}"#;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tde-host-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn refresh_asks_the_ssh_target_keeps_the_answer_and_names_how_it_was_got() {
        use tde_adapters::runner::{CommandOutput, FixtureRunner};
        let dir = scratch("refresh-up");
        let runner = FixtureRunner::default().with(
            &ssh_key("me@vps.example.com", "tde snapshot --json"),
            CommandOutput::ok(SNAP),
        );
        let rows = refresh(&runner, &dir, None, &hosts(), &["vps".to_owned()], 5_000);
        assert_eq!(
            rows,
            [Row {
                name: "vps".to_owned(),
                state: Outcome::Up {
                    via: Via::Tde,
                    items: 1
                }
            }]
        );
        let (kept, at) = kept::load(&dir, "me@vps.example.com")
            .expect("load")
            .expect("kept");
        assert_eq!((kept.items.len(), at), (1, 5_000));
        assert_eq!(refresh_text(&rows, false), "vps  up    1 items via tde\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_host_that_is_down_says_why_and_shows_the_age_of_its_last_answer() {
        use tde_adapters::runner::{CommandOutput, FixtureRunner};
        let dir = scratch("refresh-down");
        let snap = tde_adapters::remote::fetch(
            &FixtureRunner::default().with(
                &ssh_key("me@vps.example.com", "tde snapshot --json"),
                CommandOutput::ok(SNAP),
            ),
            "me@vps.example.com",
            Profile::Personal,
            None,
        );
        let Fetched::Up { snapshot, .. } = snap else {
            panic!("up");
        };
        kept::save(&dir, "me@vps.example.com", &snapshot, 1_000).expect("save");
        let mut out = CommandOutput::failed(255, "");
        out.stderr = "ssh: connect to host vps port 22: No route to host\n".to_owned();
        let runner = FixtureRunner::default()
            .with(&ssh_key("me@vps.example.com", "tde snapshot --json"), out);
        let rows = refresh(
            &runner,
            &dir,
            None,
            &hosts(),
            &["vps".to_owned()],
            1_000 + 7_300,
        );
        assert_eq!(
            refresh_text(&rows, false),
            "vps  down  ssh: connect to host vps port 22: No route to host (last answer 2h ago, 1 items)\n"
        );
        let v: serde_json::Value = serde_json::from_str(&refresh_text(&rows, true)).expect("json");
        assert_eq!(v["hosts"][0]["up"], false);
        assert_eq!(v["hosts"][0]["last_items"], 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_host_down_does_not_hide_another_and_rows_keep_the_order_asked() {
        use tde_adapters::runner::{CommandOutput, FixtureRunner};
        let dir = scratch("refresh-two");
        // `nas` has no fixture: the runner cannot start it, which is down.
        let runner = FixtureRunner::default().with(
            &ssh_key("me@vps.example.com", "tde snapshot --json"),
            CommandOutput::ok(SNAP),
        );
        let names = ["nas".to_owned(), "vps".to_owned()];
        let rows = refresh(&runner, &dir, None, &hosts(), &names, 1);
        assert_eq!(rows[0].name, "nas");
        assert!(matches!(rows[0].state, Outcome::Down { last: None, .. }));
        assert!(matches!(rows[1].state, Outcome::Up { .. }));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
