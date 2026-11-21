//! The machine tde runs on.

use tde_core::{Detail, HostId, Item, ItemId, Profile};

use crate::{Adapter, AdapterError, Runner};

/// Reports the local host, named by `hostname`.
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

    /// The host's name as `hostname` prints it, without any domain.
    pub fn host_id(&self) -> Result<HostId, AdapterError> {
        let out = self.runner.stdout("hostname", &[])?;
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
            Detail::Host { local: true },
        )])
    }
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
        assert_eq!(h.detail, Detail::Host { local: true });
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
}
