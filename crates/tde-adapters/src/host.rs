//! The machine tde runs on.

use tde_core::{Detail, HostId, Item, ItemId, Profile};

use crate::{Adapter, AdapterError, Runner};

/// Files that hold the host name, read in order before falling back to `hostname`.
const HOSTNAME_FILES: [&str; 2] = ["/proc/sys/kernel/hostname", "/etc/hostname"];

/// Reports the local host. Its name comes from the kernel (`/proc/sys/kernel/hostname`),
/// then `/etc/hostname`, then the runner's [`Runner::hostname`]: `gethostname(3)` on
/// Unix (macOS has neither file), so no `hostname` program on `PATH` is needed, and
/// the program on Windows.
///
/// The host carries the profile of the source that reports it. A machine holds data
/// of both profiles without joining them, because items reach their host through
/// their `host` field rather than an edge.
#[derive(Debug)]
pub struct LocalHost<R> {
    runner: R,
    profile: Profile,
}

impl<R: Runner> LocalHost<R> {
    /// The local host, reported under `profile`.
    pub fn new(runner: R, profile: Profile) -> Self {
        Self { runner, profile }
    }

    /// The host's short name, without any domain.
    pub fn host_id(&self) -> Result<HostId, AdapterError> {
        let from_file = HOSTNAME_FILES
            .iter()
            .filter_map(|p| self.runner.read(p).ok())
            .find(|s| !s.trim().is_empty());
        let out = match from_file {
            Some(s) => s,
            None => self.runner.hostname()?,
        };
        let name = out.trim();
        let name = name.split_once('.').map_or(name, |(short, _)| short);
        if name.is_empty() {
            return Err(AdapterError::Parse {
                adapter: self.name().to_owned(),
                message: "hostname printed nothing".to_owned(),
            });
        }
        Ok(HostId::new(name))
    }
}

impl<R: Runner> Adapter for LocalHost<R> {
    fn name(&self) -> &str {
        "host"
    }

    fn snapshot(&self) -> Result<Vec<Item>, AdapterError> {
        let host = self.host_id()?;
        Ok(vec![Item::new(
            ItemId::host(&host),
            host.to_string(),
            host,
            self.profile,
            Detail::Host {
                local: true,
                profiles: Profile::all(),
                os: Some(std::env::consts::OS.to_owned()),
                distro: self.distro(),
            },
        )])
    }
}

impl<R: Runner> LocalHost<R> {
    /// The Linux distribution's `ID` from `/etc/os-release` (else
    /// `/usr/lib/os-release`), lowercased. `None` elsewhere, or when it says none.
    fn distro(&self) -> Option<String> {
        if std::env::consts::OS != "linux" {
            return None;
        }
        ["/etc/os-release", "/usr/lib/os-release"]
            .iter()
            .find_map(|p| self.runner.read(p).ok())
            .and_then(|text| os_release_id(&text))
    }
}

/// The `ID=` of an os-release file, unquoted and lowercased: name characters only.
fn os_release_id(text: &str) -> Option<String> {
    let id = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("ID="))?
        .trim()
        .trim_matches(['"', '\''])
        .to_ascii_lowercase();
    let ok = !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    ok.then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CommandOutput, FixtureRunner};

    #[test]
    fn reports_one_local_host_with_its_short_name() {
        let r = FixtureRunner::new().with("hostname", CommandOutput::ok("host-a.example.com\n"));
        let items = LocalHost::new(r, Profile::Personal)
            .snapshot()
            .expect("snapshot");
        assert_eq!(items.len(), 1);
        let h = &items[0];
        assert_eq!(h.id.as_str(), "host:host-a");
        assert_eq!(h.host.as_str(), "host-a");
        assert_eq!(h.profile, Profile::Personal);
        // Its OS as this build runs on; no distribution, since the fixture has no
        // os-release file.
        assert_eq!(
            h.detail,
            Detail::Host {
                local: true,
                profiles: Profile::all(),
                os: Some(std::env::consts::OS.to_owned()),
                distro: None,
            }
        );
    }

    #[test]
    fn kernel_hostname_wins_and_needs_no_binary() {
        let r = FixtureRunner::new()
            .with_file("/proc/sys/kernel/hostname", "host-b\n")
            .with_file("/etc/hostname", "host-c\n");
        let id = LocalHost::new(r, Profile::Personal).host_id().expect("id");
        assert_eq!(id.as_str(), "host-b");
    }

    #[test]
    fn etc_hostname_is_next_and_blank_files_are_skipped() {
        let r = FixtureRunner::new()
            .with_file("/proc/sys/kernel/hostname", "\n")
            .with_file("/etc/hostname", "host-c.example.com\n");
        let id = LocalHost::new(r, Profile::Personal).host_id().expect("id");
        assert_eq!(id.as_str(), "host-c");
    }

    #[test]
    fn empty_hostname_is_a_parse_error() {
        let r = FixtureRunner::new().with("hostname", CommandOutput::ok("\n"));
        let err = LocalHost::new(r, Profile::Personal)
            .snapshot()
            .expect_err("empty");
        assert!(matches!(err, AdapterError::Parse { .. }), "{err}");
    }

    #[test]
    fn subscribe_is_declared_but_unsupported() {
        let a = LocalHost::new(FixtureRunner::new(), Profile::Personal);
        let err = a.subscribe().expect_err("unsupported");
        assert!(matches!(err, AdapterError::Unsupported { .. }), "{err}");
    }

    #[test]
    fn os_release_ids_are_read_unquoted_and_checked() {
        assert_eq!(
            os_release_id("NAME=\"CachyOS Linux\"\nID=cachyos\nID_LIKE=arch\n").as_deref(),
            Some("cachyos")
        );
        assert_eq!(os_release_id("ID=\"ubuntu\"").as_deref(), Some("ubuntu"));
        assert_eq!(os_release_id("ID='Fedora'").as_deref(), Some("fedora"));
        // ID_LIKE is not ID, and a value that is not a name is no answer.
        assert_eq!(os_release_id("ID_LIKE=arch\n"), None);
        assert_eq!(os_release_id("ID=\"a b\""), None);
        assert_eq!(os_release_id(""), None);
    }
}
