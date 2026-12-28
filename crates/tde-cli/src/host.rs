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
use tde_adapters::{LocalHost, SystemRunner};
use tde_core::Config;
use tde_core::hosts::{Hosts, ssh_target};
use tde_core::model::Profile;

#[derive(Debug, Subcommand)]
pub enum HostCommand {
    /// List this machine and the hosts in the config.
    List(ListArgs),
    /// Print `hosts:` YAML for hosts found elsewhere. tde never writes the config.
    #[command(subcommand)]
    Import(ImportCommand),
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
}
