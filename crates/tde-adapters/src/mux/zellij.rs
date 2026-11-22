//! zellij, through `zellij list-sessions` and `zellij --session <s> action ...`.
//!
//! Sessions are keyed by name, tabs by `<session>/<tab position>` and terminal panes
//! by `<session>/terminal_<n>`, the spelling `--pane-id` takes. Plugin panes (the tab
//! and status bars) are not reported. Exited sessions (kept for resurrection) are not
//! live and are skipped.

use std::collections::BTreeSet;

use tde_core::{Detail, EntityKind, HostId, Item, ItemId, MuxKind, Profile};

use super::{Env, Ids, Mux, NewSession, json_bool, json_list, json_str, json_u64};
use crate::{Adapter, AdapterError, Runner};

/// zellij on one host.
#[derive(Debug)]
pub struct Zellij<R> {
    runner: R,
    ids: Ids,
    profile: Profile,
    env: Env,
}

impl<R: Runner> Zellij<R> {
    /// zellij on `host`, reported under `profile`.
    pub fn new(runner: R, host: HostId, profile: Profile, env: Env) -> Self {
        Self {
            runner,
            ids: Ids::new(host, MuxKind::Zellij),
            profile,
            env,
        }
    }

    fn zellij(&self, args: &[&str]) -> Result<String, AdapterError> {
        self.runner.stdout("zellij", args)
    }

    fn item(&self, kind: EntityKind, key: &str, name: &str, detail: Detail) -> Item {
        Item::new(
            self.ids.id(kind, key),
            name,
            self.ids.host().clone(),
            self.profile,
            detail,
        )
    }

    /// Live session names, and which one this client is in.
    fn sessions(&self) -> Result<Vec<(String, bool)>, AdapterError> {
        let out = match self.zellij(&["list-sessions", "--no-formatting"]) {
            Err(AdapterError::Failed { stderr, .. })
                if stderr
                    .to_ascii_lowercase()
                    .contains("no active zellij sessions") =>
            {
                return Ok(Vec::new());
            }
            other => other?,
        };
        Ok(out
            .lines()
            .filter(|l| !l.contains("EXITED"))
            .filter_map(|l| {
                let name = l.split_whitespace().next()?;
                Some((name.to_owned(), l.trim_end().ends_with("(current)")))
            })
            .collect())
    }

    fn panes(&self, session: &str, items: &mut Vec<Item>) -> Result<(), AdapterError> {
        let out = self.zellij(&["--session", session, "action", "list-panes", "--json"])?;
        let session_id = self.ids.id(EntityKind::Session, session);
        let mut tabs = BTreeSet::new();
        for p in json_list(&out, &["panes"], &self.ids)? {
            if json_bool(&p, &["is_plugin"]).unwrap_or(false) {
                continue;
            }
            let id =
                json_str(&p, &["id"]).ok_or_else(|| self.ids.parse_error("pane without an id"))?;
            let tab = json_u64(&p, &["tab_position"])
                .and_then(|t| u32::try_from(t).ok())
                .ok_or_else(|| {
                    self.ids
                        .parse_error(format!("pane {id} has no tab_position"))
                })?;
            let tab_key = format!("{session}/{tab}");
            if tabs.insert(tab) {
                let name = json_str(&p, &["tab_name"]).unwrap_or_else(|| tab.to_string());
                items.push(
                    self.item(
                        EntityKind::Window,
                        &tab_key,
                        &name,
                        Detail::Window { index: tab },
                    )
                    .child_of(&session_id),
                );
            }
            let name = json_str(&p, &["title"]).unwrap_or_else(|| format!("terminal_{id}"));
            items.push(
                self.item(
                    EntityKind::Pane,
                    &format!("{session}/terminal_{id}"),
                    &name,
                    Detail::Pane {
                        cwd: json_str(&p, &["pane_cwd", "cwd"]),
                        command: json_str(&p, &["pane_command", "terminal_command"]),
                    },
                )
                .child_of(&self.ids.id(EntityKind::Window, &tab_key)),
            );
        }
        Ok(())
    }
}

impl<R: Runner> Adapter for Zellij<R> {
    fn name(&self) -> &str {
        MuxKind::Zellij.name()
    }

    fn snapshot(&self) -> Result<Vec<Item>, AdapterError> {
        let sessions = self.sessions()?;
        let mut items: Vec<Item> = sessions
            .iter()
            .map(|(name, current)| {
                self.item(
                    EntityKind::Session,
                    name,
                    name,
                    Detail::Session {
                        mux: MuxKind::Zellij.name().to_owned(),
                        attached: *current,
                    },
                )
            })
            .collect();
        for (name, _) in &sessions {
            self.panes(name, &mut items)?;
        }
        Ok(items)
    }
}

impl<R: Runner> Mux for Zellij<R> {
    fn kind(&self) -> MuxKind {
        MuxKind::Zellij
    }

    fn current(&self) -> Result<Option<ItemId>, AdapterError> {
        Ok(self
            .env
            .zellij_session
            .as_deref()
            .map(|s| self.ids.id(EntityKind::Session, s)))
    }

    fn switch(&self, target: &ItemId) -> Result<(), AdapterError> {
        let (kind, key) = self.ids.parse(target)?;
        let mut args = vec!["action", "switch-session"];
        match kind {
            EntityKind::Session => args.push(key),
            _ => {
                let (session, inner) = key
                    .rsplit_once('/')
                    .ok_or_else(|| self.ids.foreign(target))?;
                args.push(session);
                args.push(if kind == EntityKind::Window {
                    "--tab-position"
                } else {
                    "--pane-id"
                });
                args.push(inner);
            }
        }
        if self.env.zellij.is_none() && self.env.zellij_session.is_none() {
            return Err(AdapterError::Unsupported {
                adapter: MuxKind::Zellij.name().to_owned(),
                operation: "switch outside a zellij client",
            });
        }
        self.zellij(&args).map(drop)
    }

    fn create(&self, new: &NewSession) -> Result<ItemId, AdapterError> {
        self.zellij(&[
            "attach",
            "--create-background",
            &new.name,
            "options",
            "--default-cwd",
            &new.cwd,
        ])?;
        if let Some(cmd) = &new.command {
            self.zellij(&[
                "--session",
                &new.name,
                "action",
                "new-pane",
                "--in-place",
                "--close-replaced-pane",
                "--cwd",
                &new.cwd,
                "--",
                "sh",
                "-c",
                cmd,
            ])?;
        }
        Ok(self.ids.id(EntityKind::Session, &new.name))
    }

    fn rename(&self, session: &ItemId, name: &str) -> Result<ItemId, AdapterError> {
        let old = self.ids.session(session)?;
        self.zellij(&["--session", old, "action", "rename-session", name])?;
        Ok(self.ids.id(EntityKind::Session, name))
    }

    fn kill(&self, session: &ItemId) -> Result<(), AdapterError> {
        let name = self.ids.session(session)?;
        self.zellij(&["kill-session", name]).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use tde_core::Graph;

    use super::*;
    use crate::{CommandOutput, FixtureRunner};

    const SESSIONS: &str = "\
api [Created 2h 3m ago] (current)
notes [Created 10m ago]
old [Created 3days ago] (EXITED - attach to resurrect)
";

    const API_PANES: &str = r#"[
      {"id": 0, "is_plugin": true, "title": "tab-bar", "tab_position": 0, "tab_name": "edit"},
      {"id": 1, "is_plugin": false, "title": "nvim", "tab_id": 0, "tab_position": 0, "tab_name": "edit",
       "pane_command": "nvim", "pane_cwd": "/path/to/api"},
      {"id": 2, "is_plugin": false, "title": "shell", "tab_id": 3, "tab_position": 1, "tab_name": "run",
       "terminal_command": null, "pane_cwd": "/path/to/api/src"}
    ]"#;

    fn listing() -> FixtureRunner {
        FixtureRunner::new()
            .with(
                "zellij list-sessions --no-formatting",
                CommandOutput::ok(SESSIONS),
            )
            .with(
                "zellij --session api action list-panes --json",
                CommandOutput::ok(API_PANES),
            )
            .with(
                "zellij --session notes action list-panes --json",
                CommandOutput::ok("[]"),
            )
    }

    fn zellij(r: FixtureRunner, env: Env) -> Zellij<FixtureRunner> {
        Zellij::new(r, HostId::new("host-a"), Profile::Personal, env)
    }

    fn inside(session: &str) -> Env {
        Env {
            zellij: Some("0".to_owned()),
            zellij_session: Some(session.to_owned()),
            zellij_pane: Some("1".to_owned()),
            ..Env::default()
        }
    }

    #[test]
    fn lists_live_sessions_tabs_and_terminal_panes_with_their_cwd() {
        let items = zellij(listing(), Env::default())
            .snapshot()
            .expect("snapshot");
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "session:host-a:zellij/api",
                "session:host-a:zellij/notes",
                "window:host-a:zellij/api/0",
                "pane:host-a:zellij/api/terminal_1",
                "window:host-a:zellij/api/1",
                "pane:host-a:zellij/api/terminal_2",
            ]
        );
        assert_eq!(
            items[0].detail,
            Detail::Session {
                mux: "zellij".to_owned(),
                attached: true
            }
        );
        assert_eq!(items[4].name, "run");
        assert_eq!(
            items[5].detail,
            Detail::Pane {
                cwd: Some("/path/to/api/src".to_owned()),
                command: None
            }
        );
        Graph::build(items).expect("a valid graph");
    }

    #[test]
    fn no_sessions_is_an_empty_snapshot() {
        let r = FixtureRunner::new().with(
            "zellij list-sessions --no-formatting",
            CommandOutput::failed(1, "No active zellij sessions found.\n"),
        );
        assert!(
            zellij(r, Env::default())
                .snapshot()
                .expect("empty")
                .is_empty()
        );
    }

    #[test]
    fn current_session_is_zellij_session_name() {
        let cur = zellij(FixtureRunner::new(), inside("notes"))
            .current()
            .expect("ok");
        assert_eq!(cur, Some(ItemId::new("session:host-a:zellij/notes")));
    }

    #[test]
    fn switch_goes_to_the_session_tab_or_pane() {
        let r = FixtureRunner::new()
            .with("zellij action switch-session notes", CommandOutput::ok(""))
            .with(
                "zellij action switch-session api --tab-position 1",
                CommandOutput::ok(""),
            )
            .with(
                "zellij action switch-session api --pane-id terminal_2",
                CommandOutput::ok(""),
            );
        let z = zellij(r, inside("api"));
        z.switch(&ItemId::new("session:host-a:zellij/notes"))
            .expect("session");
        z.switch(&ItemId::new("window:host-a:zellij/api/1"))
            .expect("tab");
        z.switch(&ItemId::new("pane:host-a:zellij/api/terminal_2"))
            .expect("pane");
    }

    #[test]
    fn switch_outside_zellij_is_unsupported() {
        let err = zellij(FixtureRunner::new(), Env::default())
            .switch(&ItemId::new("session:host-a:zellij/api"))
            .expect_err("outside");
        assert!(matches!(err, AdapterError::Unsupported { .. }), "{err}");
    }

    #[test]
    fn create_rename_and_kill() {
        let r = FixtureRunner::new()
            .with(
                "zellij attach --create-background web options --default-cwd /path/to/web",
                CommandOutput::ok(""),
            )
            .with(
                "zellij --session web action new-pane --in-place --close-replaced-pane --cwd /path/to/web -- sh -c claude",
                CommandOutput::ok("terminal_1\n"),
            )
            .with(
                "zellij --session web action rename-session site",
                CommandOutput::ok(""),
            )
            .with("zellij kill-session site", CommandOutput::ok(""));
        let z = zellij(r, Env::default());
        let id = z
            .create(&NewSession {
                name: "web".to_owned(),
                cwd: "/path/to/web".to_owned(),
                command: Some("claude".to_owned()),
            })
            .expect("create");
        assert_eq!(id.as_str(), "session:host-a:zellij/web");
        let id = z.rename(&id, "site").expect("rename");
        assert_eq!(id.as_str(), "session:host-a:zellij/site");
        z.kill(&id).expect("kill");
    }

    #[test]
    fn never_acts_on_another_multiplexer() {
        let err = zellij(FixtureRunner::new(), inside("api"))
            .switch(&ItemId::new("session:host-a:tmux/api"))
            .expect_err("foreign");
        assert!(matches!(err, AdapterError::Foreign { .. }), "{err}");
    }
}
