//! Wire types shared by the daemon, CLI, TUI and MCP server.
//!
//! [`Snapshot`] is what `tde snapshot --json` prints. A remote host runs the same
//! command and the daemon serves the same shape, so every consumer reads one type,
//! checked against one JSON Schema ([`Snapshot::schema`], committed as
//! `schema/snapshot.schema.json`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tde_core::Item;

pub mod ipc;

/// The wire format version. Bump it on any change a reader of the previous version
/// would misread. The top level is closed (`deny_unknown_fields`), so a new key
/// there is one; [`Item`] and its detail ignore unknown keys, so an optional field
/// on an item is not.
pub const SNAPSHOT_VERSION: u32 = 1;

/// Every item one tde instance can see, at one moment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    /// The wire format version, [`SNAPSHOT_VERSION`].
    pub version: u32,
    /// The items, each with its host and profile.
    pub items: Vec<Item>,
}

impl Snapshot {
    /// A snapshot of the current version.
    pub fn new(items: Vec<Item>) -> Self {
        Self {
            version: SNAPSHOT_VERSION,
            items,
        }
    }

    /// The JSON Schema of the wire format.
    pub fn schema() -> serde_json::Value {
        serde_json::Value::from(schemars::schema_for!(Snapshot))
    }
}

#[cfg(test)]
mod tests {
    use tde_core::{Detail, HostId, ItemId, Profile};

    use super::*;

    /// The committed schema is what remote hosts and other tools build against, so it
    /// must not drift from the types.
    #[test]
    fn committed_schema_is_current() {
        let want = format!(
            "{}\n",
            serde_json::to_string_pretty(&Snapshot::schema()).expect("json")
        );
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../schema/snapshot.schema.json"
        );
        let have = std::fs::read_to_string(path).unwrap_or_default();
        assert!(
            have == want,
            "schema/snapshot.schema.json is stale: run `tde snapshot --schema > schema/snapshot.schema.json`"
        );
    }

    #[test]
    fn schema_requires_host_and_profile_on_every_item() {
        let schema = Snapshot::schema();
        let item = &schema["$defs"]["Item"];
        let required: Vec<_> = item["required"]
            .as_array()
            .expect("required")
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        for key in ["id", "name", "host", "profile"] {
            assert!(required.contains(&key), "{key} not required: {required:?}");
        }
    }

    #[test]
    fn unknown_top_level_keys_are_rejected() {
        let err = serde_json::from_str::<Snapshot>(r#"{"version":1,"items":[],"extra":0}"#);
        assert!(err.is_err());
    }

    #[test]
    fn snapshot_round_trips() {
        let h = HostId::new("host-a");
        let s = Snapshot::new(vec![Item::new(
            ItemId::host(&h),
            "host-a",
            h,
            Profile::Personal,
            Detail::host(true),
        )]);
        let json = serde_json::to_string(&s).expect("ser");
        assert_eq!(serde_json::from_str::<Snapshot>(&json).expect("de"), s);
    }
}
