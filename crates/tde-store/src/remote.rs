//! A remote host's last snapshot: what the last ask of it found, kept so a down
//! host still shows its items, greyed, with their age (story tde-hosts-snapshot).
//!
//! Principle 7 (show, do not store): tde keeps its own discovery, the names and
//! states of a host's items, and nothing a service logged. [`scrub`] runs on every
//! save: it drops saved conversations (their last messages are the user's words)
//! and clears the message of an agent's last status and the title a program set in
//! a pane, which can hold either. What is left is the name, the state and the
//! shape of the host's work.
//!
//! One small JSON file per host in `remote/` under the state directory, named as
//! [`crate::observe::file_name`] names a host's file (a host's name is never a path),
//! owner-only (0700 and 0600) and written whole by rename. The host in the file is
//! checked on load, so a file renamed onto another host's name is an error and never
//! another host's items. Deleting the directory forgets every host.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tde_core::{Detail, Item, ItemId};
use tde_proto::Snapshot;

use crate::StoreError;

/// The directory under the state directory.
pub const DIR: &str = "remote";

/// The version of the file this tde writes and reads.
const VERSION: u32 = 1;

/// A file's contents.
#[derive(Debug, Serialize, Deserialize)]
struct Doc {
    version: u32,
    /// The host as ssh names it: checked on load.
    host: String,
    /// When the host answered, in seconds since the Unix epoch.
    at: i64,
    snapshot: Snapshot,
}

/// The file for `host` in a state directory.
pub fn path_in(state_dir: &Path, host: &str) -> PathBuf {
    state_dir
        .join(DIR)
        .join(crate::observe::file_name(Some(host)))
}

/// `snapshot` as it may be kept: no conversation, no agent message, no pane title.
/// Edges to what was dropped go with it, so what is kept never points at nothing.
#[must_use]
pub fn scrub(mut snapshot: Snapshot) -> Snapshot {
    let dropped: BTreeSet<ItemId> = snapshot
        .items
        .iter()
        .filter(|i| matches!(i.detail, Detail::Conversation { .. }))
        .map(|i| i.id.clone())
        .collect();
    snapshot.items.retain(|i| !dropped.contains(&i.id));
    for item in &mut snapshot.items {
        item.parents.retain(|p| !dropped.contains(p));
        item.links.retain(|l| !dropped.contains(&l.to));
        clear(item);
    }
    snapshot
}

/// Clear the free text of one item.
fn clear(item: &mut Item) {
    match &mut item.detail {
        Detail::Agent { message, .. } => *message = None,
        Detail::Pane { title, .. } => *title = None,
        Detail::Project {
            remote: Some(url), ..
        } => *url = without_userinfo(url),
        _ => {}
    }
}

/// `url` with the user and password of its authority left out: a remote with a user and a
/// password before its host is a credential, and nothing here needs it. A URL
/// with no scheme (`git@host:path`) is left as it is: ssh's user there is a name,
/// not a secret.
fn without_userinfo(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    format!("{scheme}://{host}{tail}")
}

/// Keep what an ask of `host` found, made at `at`. The snapshot is scrubbed first.
pub fn save(state_dir: &Path, host: &str, snapshot: &Snapshot, at: i64) -> Result<(), StoreError> {
    let path = path_in(state_dir, host);
    let io_err = |source| StoreError::Io {
        path: path.clone(),
        source,
    };
    let text = serde_json::to_string_pretty(&Doc {
        version: VERSION,
        host: host.to_owned(),
        at,
        snapshot: scrub(snapshot.clone()),
    })
    .map_err(|e| StoreError::Corrupt {
        path: path.clone(),
        message: e.to_string(),
    })?;
    if let Some(dir) = path.parent() {
        crate::private::private_dir(dir).map_err(io_err)?;
        crate::private::tighten_dir(dir).map_err(io_err)?;
    }
    crate::private::write_private(&path, (text + "\n").as_bytes()).map_err(io_err)
}

/// The last snapshot of `host`, and when it was made: `None` when there is none. A
/// file that cannot be read as one is an error. It is scrubbed again, so an edited
/// file brings no conversation back.
pub fn load(state_dir: &Path, host: &str) -> Result<Option<(Snapshot, i64)>, StoreError> {
    let path = path_in(state_dir, host);
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(StoreError::Io { path, source }),
    };
    let corrupt = |message: String| StoreError::Corrupt {
        path: path.clone(),
        message,
    };
    let doc: Doc = serde_json::from_str(&text)
        .map_err(|e| corrupt(format!("not a snapshot of a host: {e}")))?;
    if doc.version != VERSION {
        return Err(corrupt(format!(
            "version {} is not one this tde reads ({VERSION})",
            doc.version
        )));
    }
    if doc.host != host {
        return Err(corrupt(format!("holds the snapshot of {:?}", doc.host)));
    }
    Ok(Some((scrub(doc.snapshot), doc.at)))
}

/// Forget the snapshot of `host`. Nothing to forget is not an error.
pub fn forget(state_dir: &Path, host: &str) -> Result<(), StoreError> {
    let path = path_in(state_dir, host);
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(StoreError::Io { path, source }),
    }
}

#[cfg(test)]
mod tests {
    use tde_core::{EntityKind, HostId, Link, LinkKind, Profile};

    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("tde-store-remote-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn item(kind: EntityKind, key: &str, detail: Detail) -> Item {
        let host = HostId::new("my-host");
        Item::new(
            ItemId::on_host(kind, &host, key),
            key,
            host,
            Profile::Personal,
            detail,
        )
    }

    fn snapshot() -> Snapshot {
        let said = tde_core::Said {
            role: "user".to_owned(),
            text: "my private words".to_owned(),
        };
        let conversation = item(
            EntityKind::Conversation,
            "chat",
            Detail::Conversation {
                program: "claude".to_owned(),
                session: None,
                cwd: None,
                project: None,
                model: None,
                channel: None,
                messages: None,
                started_at: None,
                last: vec![said],
                resume: Vec::new(),
                pane: None,
            },
        );
        let mut pane = item(
            EntityKind::Pane,
            "%1",
            Detail::Pane {
                cwd: Some("/path/to/project".to_owned()),
                command: Some("claude".to_owned()),
                chrome: None,
                title: Some("a secret conversation title".to_owned()),
                idle: false,
                foreground_started: None,
            },
        );
        pane.links = vec![Link {
            kind: LinkKind::Tracks,
            to: conversation.id.clone(),
        }];
        pane.parents = vec![conversation.id.clone()];
        let project = item(
            EntityKind::Project,
            "app",
            Detail::Project {
                remote: Some("https://user:s3cret-token@example.com/team/app.git".to_owned()),
            },
        );
        let agent = item(
            EntityKind::Agent,
            "claude",
            Detail::Agent {
                program: "claude".to_owned(),
                message: Some("blocked on a private thing".to_owned()),
                name: None,
                name_set: false,
            },
        );
        Snapshot::new(vec![conversation, pane, agent, project])
    }

    #[test]
    fn what_is_kept_has_no_conversation_message_or_title_and_points_at_nothing_dropped() {
        let kept = scrub(snapshot());
        let json = serde_json::to_string(&kept).expect("json");
        for private in [
            "my private words",
            "secret conversation",
            "private thing",
            "s3cret-token",
        ] {
            assert!(!json.contains(private), "{private}: {json}");
        }
        assert_eq!(kept.items.len(), 3);
        let pane = &kept.items[0];
        assert!(pane.parents.is_empty() && pane.links.is_empty());
        assert!(matches!(
            &pane.detail,
            Detail::Pane { cwd: Some(c), command: Some(m), .. }
                if c == "/path/to/project" && m == "claude"
        ));
    }

    #[test]
    fn a_saved_snapshot_loads_with_its_age_and_never_holds_what_was_scrubbed() {
        let dir = scratch("roundtrip");
        save(&dir, "user@my-host:22", &snapshot(), 1_000).expect("save");
        let text = fs::read_to_string(path_in(&dir, "user@my-host:22")).expect("file");
        assert!(!text.contains("my private words") && !text.contains("secret conversation"));
        let (loaded, at) = load(&dir, "user@my-host:22").expect("load").expect("some");
        assert_eq!((loaded.items.len(), at), (3, 1_000));
        assert_eq!(load(&dir, "other").expect("load"), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_remote_url_keeps_its_host_and_path_and_loses_its_user_and_password() {
        for (url, want) in [
            (
                "https://user:tok@example.com/team/app.git",
                "https://example.com/team/app.git",
            ),
            (
                "https://tok@example.com:8443/a@b",
                "https://example.com:8443/a@b",
            ),
            (
                "ssh://git@example.com/team/app.git",
                "ssh://example.com/team/app.git",
            ),
            (
                "https://example.com/team/app.git",
                "https://example.com/team/app.git",
            ),
            (
                "git@example.com:team/app.git",
                "git@example.com:team/app.git",
            ),
            ("https://u:p@example.com?x=a@b", "https://example.com?x=a@b"),
        ] {
            assert_eq!(without_userinfo(url), want, "{url}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_directory_and_file_are_owner_only() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = scratch("modes");
        save(&dir, "my-host", &snapshot(), 1).expect("save");
        let mode = |p: &Path| fs::metadata(p).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode(&dir.join(DIR)), 0o700);
        assert_eq!(mode(&path_in(&dir, "my-host")), 0o600);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_renamed_onto_another_host_is_an_error_and_never_its_items() {
        let dir = scratch("renamed");
        save(&dir, "host-a", &snapshot(), 1).expect("save");
        fs::rename(path_in(&dir, "host-a"), path_in(&dir, "host-b")).expect("rename");
        assert!(matches!(
            load(&dir, "host-b"),
            Err(StoreError::Corrupt { .. })
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_edited_file_cannot_bring_a_conversation_back() {
        let dir = scratch("edited");
        save(&dir, "my-host", &snapshot(), 1).expect("save");
        let path = path_in(&dir, "my-host");
        let mut doc: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("json");
        let full = serde_json::to_value(snapshot()).expect("value");
        doc["snapshot"] = full;
        fs::write(&path, doc.to_string()).expect("write");
        let (loaded, _) = load(&dir, "my-host").expect("load").expect("some");
        let json = serde_json::to_string(&loaded).expect("json");
        assert!(!json.contains("my private words") && !json.contains("private thing"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_broken_file_is_an_error_and_forgetting_one_that_is_not_there_is_not() {
        let dir = scratch("broken");
        fs::create_dir_all(dir.join(DIR)).expect("dir");
        fs::write(path_in(&dir, "my-host"), "{ not json").expect("write");
        assert!(matches!(
            load(&dir, "my-host"),
            Err(StoreError::Corrupt { .. })
        ));
        forget(&dir, "my-host").expect("forget");
        forget(&dir, "my-host").expect("forget again");
        assert_eq!(load(&dir, "my-host").expect("load"), None);
        let _ = fs::remove_dir_all(&dir);
    }
}
