//! Hosts of your own: `hosts:` in the config, `tde host list` (story tde-hosts-config).
//!
//! A host is a name and how ssh reaches it. This machine is never listed: it is
//! implicit, and the commands say which one it is. Nothing here opens a connection;
//! the snapshot and the portal read hosts in later stories.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One configured host.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct HostDef {
    /// What `ssh` is given: an alias from `~/.ssh/config`, or `user@host`. Default:
    /// the host's name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh: Option<String>,
    /// A tag for the host's kind (`homelab`, `vps`, `laptop`), free text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

/// The `hosts:` map: a name to its [`HostDef`].
pub type Hosts = BTreeMap<String, HostDef>;

/// The ssh target for `name`: the configured `ssh`, else the host's own name. A name
/// that is not configured is passed through, so a bare ssh alias keeps working.
pub fn ssh_target<'a>(hosts: &'a Hosts, name: &'a str) -> &'a str {
    hosts
        .get(name)
        .and_then(|h| h.ssh.as_deref())
        .unwrap_or(name)
}

/// Whether `s` can name a host or an ssh target: not empty, no space or control
/// character, and no leading `-`, which ssh would read as an option.
fn plain(s: &str) -> bool {
    !s.is_empty() && !s.starts_with('-') && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// The checks a schema cannot express. The error names the entry at fault.
pub fn validate(hosts: &Hosts) -> Result<(), String> {
    for (name, h) in hosts {
        if !plain(name) {
            return Err(format!(
                "hosts[{name:?}]: a host name has no space or control character and does not start with `-`"
            ));
        }
        if let Some(t) = &h.ssh
            && !plain(t)
        {
            return Err(format!(
                "hosts[{name}].ssh {t:?}: an ssh target has no space or control character and does not start with `-`"
            ));
        }
        if h.profile.as_deref().is_some_and(|p| p.trim().is_empty()) {
            return Err(format!("hosts[{name}].profile is empty: leave it out"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hosts(yaml: &str) -> Hosts {
        serde_saphyr::from_str(yaml).expect("parse")
    }

    #[test]
    fn a_host_reaches_ssh_as_its_ssh_key_or_its_own_name() {
        let h = hosts("vps: {ssh: 'me@vps.example.com', profile: vps}\nnas: {}\n");
        assert_eq!(ssh_target(&h, "vps"), "me@vps.example.com");
        assert_eq!(ssh_target(&h, "nas"), "nas");
        // A name that is not configured passes through as an ssh alias.
        assert_eq!(ssh_target(&h, "other"), "other");
    }

    #[test]
    fn a_name_or_target_that_ssh_would_read_as_an_option_is_refused() {
        assert!(validate(&hosts("ok: {ssh: me@host}\n")).is_ok());
        for bad in [
            "\"-oProxyCommand=x\": {}\n",
            "\"a b\": {}\n",
            "ok: {ssh: '-oProxyCommand=x'}\n",
            "ok: {ssh: 'a b'}\n",
            "ok: {ssh: ''}\n",
            "ok: {profile: ' '}\n",
        ] {
            assert!(validate(&hosts(bad)).is_err(), "{bad}");
        }
        let e = validate(&hosts("ok: {ssh: '-x'}\n")).expect_err("refused");
        assert!(e.contains("hosts[ok].ssh"), "{e}");
    }
}
