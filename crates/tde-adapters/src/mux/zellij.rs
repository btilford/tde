//! zellij, through `zellij list-sessions` and `zellij --session <s> action ...`.
//!
//! Sessions are keyed by name, tabs by `<session>/<tab position>` and terminal panes
//! by `<session>/terminal_<n>`, the spelling `--pane-id` takes. Plugin panes (the tab
//! and status bars) are not reported. Exited sessions (kept for resurrection) are not
//! live and are skipped.

use std::collections::BTreeSet;

use tde_core::{Attach, Detail, EntityKind, HostId, Item, ItemId, MuxKind, Profile, Switched};

use super::{
    Env, Float, Ids, Mux, NewSession, Warnings, check_name, json_bool, json_list, json_str,
    json_u64, place,
};
use crate::{Adapter, AdapterError, Runner};

/// zellij on one host.
#[derive(Debug)]
pub struct Zellij<R> {
    runner: R,
    ids: Ids,
    profile: Profile,
    env: Env,
    warnings: Warnings,
}

impl<R: Runner> Zellij<R> {
    /// zellij on `host`, reported under `profile`.
    pub fn new(runner: R, host: HostId, profile: Profile, env: Env) -> Self {
        Self {
            runner,
            ids: Ids::new(host, MuxKind::Zellij),
            profile,
            env,
            warnings: Warnings::default(),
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
        Ok(out.lines().filter_map(parse_session).collect())
    }

    fn panes(&self, session: &str, items: &mut Vec<Item>) -> Result<(), AdapterError> {
        let out = self.zellij(&[&session_flag(session), "action", "list-panes", "--json"])?;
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
                        chrome: None,
                        title: None,
                        idle: false,
                        foreground_started: None,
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
                    tde_core::marks::without_icon(name),
                    Detail::Session {
                        mux: MuxKind::Zellij.name().to_owned(),
                        attached: *current,
                        key: None,
                        server_started: None,
                    },
                )
            })
            .collect();
        for (name, _) in &sessions {
            // A session that cannot be listed (it ended between the two calls) keeps
            // its row without tabs rather than failing the whole snapshot; the
            // error goes to `warnings`.
            let mut found = Vec::new();
            match self.panes(name, &mut found) {
                Ok(()) => items.append(&mut found),
                Err(e) => self.warnings.push(e),
            }
        }
        Ok(items)
    }
}

impl<R: Runner> Mux for Zellij<R> {
    fn window_cols(&self) -> Option<u16> {
        let session = self.env.zellij_session.as_deref()?;
        let out = self
            .zellij(&[&session_flag(session), "action", "list-panes", "--json"])
            .ok()?;
        place::zellij_window_cols(&serde_json::from_str(&out).ok()?)
    }

    fn float(&self, float: &Float) -> Result<(), AdapterError> {
        unfocused(float)?;
        let args = place::zellij_pane(float);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.zellij(&args).map(drop)
    }

    fn split(&self, split: &Float) -> Result<(), AdapterError> {
        unfocused(split)?;
        let args = place::zellij_split(split);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.zellij(&args).map(drop)
    }

    fn kind(&self) -> MuxKind {
        MuxKind::Zellij
    }

    fn warnings(&self) -> Vec<AdapterError> {
        self.warnings.take()
    }

    fn spawn_parent(&self) -> tde_core::spawn::SpawnParent {
        self.env.spawn_parent()
    }

    fn current(&self) -> Result<Option<ItemId>, AdapterError> {
        Ok(self
            .env
            .zellij_session
            .as_deref()
            .map(|s| self.ids.id(EntityKind::Session, s)))
    }

    fn switch(&self, target: &ItemId) -> Result<Switched, AdapterError> {
        let (kind, key) = self.ids.parse(target)?;
        let mut args = vec!["action", "switch-session"];
        let session = match kind {
            EntityKind::Session => key,
            _ => {
                let (session, inner) = key
                    .rsplit_once('/')
                    .ok_or_else(|| self.ids.foreign(target))?;
                args.push(if kind == EntityKind::Window {
                    "--tab-position"
                } else {
                    "--pane-id"
                });
                args.push(inner);
                session
            }
        };
        if self.env.zellij.is_none() && self.env.zellij_session.is_none() {
            // Outside zellij: attach to the session. Focus is a client's in zellij,
            // and a terminal outside has none yet, so a tab or pane cannot be picked
            // before attaching; the user is told.
            check_name(MuxKind::Zellij, session)?;
            let attach = Attach::new(["zellij", "attach", session]);
            return Ok(Switched::Attach(if kind == EntityKind::Session {
                attach
            } else {
                let what = if kind == EntityKind::Window {
                    "tab"
                } else {
                    "pane"
                };
                attach.with_note(format!(
                    "zellij attaches to session {session} as a whole: pick the {what} there"
                ))
            }));
        }
        // After `--`, a session name is never read as a flag.
        args.extend(["--", session]);
        self.zellij(&args)?;
        Ok(Switched::Done)
    }

    fn create(&self, new: &NewSession) -> Result<ItemId, AdapterError> {
        check_name(MuxKind::Zellij, &new.name)?;
        // A new session's server is started by this client and inherits its
        // environment: what it was spawned from goes there.
        let parent = self.env.spawn_parent();
        let parent = (!parent.is_empty()).then(|| parent.to_json());
        let env: Vec<(&str, &str)> = parent
            .iter()
            .map(|j| (tde_core::spawn::SPAWN_PARENT_ENV, j.as_str()))
            .collect();
        self.runner.stdout_env(
            "zellij",
            &[
                "attach",
                "--create-background",
                &new.name,
                "options",
                "--default-cwd",
                &new.cwd,
            ],
            &env,
        )?;
        if let Some(argv) = new.command.as_ref().filter(|a| !a.is_empty()) {
            // The program and its arguments as they are: no shell reads them.
            let flag = session_flag(&new.name);
            let mut args = vec![
                flag.as_str(),
                "action",
                "new-pane",
                "--in-place",
                "--close-replaced-pane",
                "--cwd",
                &new.cwd,
                "--",
            ];
            args.extend(argv.iter().map(String::as_str));
            self.zellij(&args)?;
        }
        Ok(self.ids.id(EntityKind::Session, &new.name))
    }

    fn rename(&self, session: &ItemId, name: &str) -> Result<ItemId, AdapterError> {
        let old = self.ids.session(session)?;
        check_name(MuxKind::Zellij, name)?;
        self.zellij(&[&session_flag(old), "action", "rename-session", name])?;
        Ok(self.ids.id(EntityKind::Session, name))
    }

    fn kill(&self, session: &ItemId) -> Result<(), AdapterError> {
        let name = self.ids.session(session)?;
        self.zellij(&["kill-session", "--", name]).map(drop)
    }

    fn replies(&self) -> bool {
        false
    }

    fn send(&self, target: &ItemId, text: &str) -> Result<(), AdapterError> {
        let (session, pane) = match self.ids.parse(target)? {
            // The session's focused pane.
            (EntityKind::Session, session) => (session, None),
            (EntityKind::Pane, key) => {
                let (session, pane) = key
                    .rsplit_once('/')
                    .ok_or_else(|| self.ids.foreign(target))?;
                (session, Some(pane))
            }
            _ => return Err(self.ids.foreign(target)),
        };
        let flag = session_flag(session);
        let call = |verb: &str, value: &str, sep: bool| {
            let mut args = vec![flag.as_str(), "action", verb];
            if let Some(p) = pane {
                args.extend(["--pane-id", p]);
            }
            if sep {
                args.push("--");
            }
            args.push(value);
            self.zellij(&args).map(drop)
        };
        call("write-chars", text, true)?;
        call("send-keys", "Enter", false)
    }
}

/// `--session=<name>`: one argument, so a name starting with `-` stays a value.
fn session_flag(name: &str) -> String {
    format!("--session={name}")
}

/// One `list-sessions --no-formatting` line, `<name> [Created <age> ago] <notes>`,
/// as the name and whether it is this client's session. Exited sessions (kept for
/// resurrection) are not live and give `None`. The name is everything before the
/// last ` [Created `, so a name with spaces or the word `EXITED` in it survives.
fn parse_session(line: &str) -> Option<(String, bool)> {
    let line = line.trim_end();
    let (name, rest) = line.rsplit_once(" [Created ").unwrap_or((line, ""));
    if name.is_empty() || rest.contains("(EXITED") {
        return None;
    }
    Some((name.to_owned(), rest.ends_with("(current)")))
}

/// zellij has no way to open a pane without focus: one asked to is refused, not
/// opened over what the user is doing. An `auto` action stays a suggestion there.
fn unfocused(f: &Float) -> Result<(), AdapterError> {
    if f.focus {
        return Ok(());
    }
    Err(AdapterError::Unsupported {
        adapter: MuxKind::Zellij.name().to_owned(),
        operation: "a pane opened without focus",
    })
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
                "zellij --session=api action list-panes --json",
                CommandOutput::ok(API_PANES),
            )
            .with(
                "zellij --session=notes action list-panes --json",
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
                attached: true,
                key: None,
                server_started: None,
            }
        );
        assert_eq!(items[4].name, "run");
        assert_eq!(
            items[5].detail,
            Detail::Pane {
                cwd: Some("/path/to/api/src".to_owned()),
                command: None,
                chrome: None,
                title: None,
                idle: false,
                foreground_started: None,
            }
        );
        Graph::build(items).expect("a valid graph");
    }

    #[test]
    fn session_names_may_hold_spaces_and_the_word_exited() {
        assert_eq!(
            parse_session("my EXITED work [Created 2h ago] (current)"),
            Some(("my EXITED work".to_owned(), true))
        );
        assert_eq!(
            parse_session("notes [Created 10m ago]"),
            Some(("notes".to_owned(), false))
        );
        assert_eq!(
            parse_session("old [Created 3days ago] (EXITED - attach to resurrect)"),
            None
        );
        assert_eq!(parse_session("bare"), Some(("bare".to_owned(), false)));
        assert_eq!(parse_session(""), None);
    }

    #[test]
    fn a_session_that_cannot_be_listed_keeps_its_row() {
        let r = FixtureRunner::new()
            .with(
                "zellij list-sessions --no-formatting",
                CommandOutput::ok(SESSIONS),
            )
            .with(
                "zellij --session=api action list-panes --json",
                CommandOutput::failed(1, "Session api not found\n"),
            )
            .with(
                "zellij --session=notes action list-panes --json",
                CommandOutput::ok("[]"),
            );
        let z = zellij(r, Env::default());
        let items = z.snapshot().expect("snapshot");
        assert_eq!(items.len(), 2, "both sessions, no tabs");
        let warnings = z.warnings();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].to_string().contains("api not found"),
            "{}",
            warnings[0]
        );
    }

    #[test]
    fn flag_like_names_are_refused() {
        let z = zellij(FixtureRunner::new(), Env::default());
        let new = NewSession {
            name: "-x".to_owned(),
            cwd: "/path/to/web".to_owned(),
            command: None,
        };
        let err = z.create(&new).expect_err("flag");
        assert!(matches!(err, AdapterError::BadName { .. }), "{err}");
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
            .with(
                "zellij action switch-session -- notes",
                CommandOutput::ok(""),
            )
            .with(
                "zellij action switch-session --tab-position 1 -- api",
                CommandOutput::ok(""),
            )
            .with(
                "zellij action switch-session --pane-id terminal_2 -- api",
                CommandOutput::ok(""),
            );
        let z = zellij(r, inside("api"));
        assert_eq!(
            z.switch(&ItemId::new("session:host-a:zellij/notes"))
                .expect("session"),
            Switched::Done
        );
        assert_eq!(
            z.switch(&ItemId::new("window:host-a:zellij/api/1"))
                .expect("tab"),
            Switched::Done
        );
        assert_eq!(
            z.switch(&ItemId::new("pane:host-a:zellij/api/terminal_2"))
                .expect("pane"),
            Switched::Done
        );
    }

    #[test]
    fn switch_outside_zellij_attaches_to_the_session() {
        // Nothing runs: no fixture, so any command would fail the switch.
        let z = zellij(FixtureRunner::new(), Env::default());
        let s = z
            .switch(&ItemId::new("session:host-a:zellij/api"))
            .expect("attach");
        assert_eq!(
            s,
            Switched::Attach(Attach::new(["zellij", "attach", "api"]))
        );
        // A tab or pane cannot be focused before a client is attached: the session
        // is, and the user is told so.
        for (id, what) in [
            ("window:host-a:zellij/api/1", "tab"),
            ("pane:host-a:zellij/api/terminal_2", "pane"),
        ] {
            let Switched::Attach(a) = z.switch(&ItemId::new(id)).expect(id) else {
                panic!("{id}: outside zellij it attaches");
            };
            assert_eq!(a.argv, ["zellij", "attach", "api"]);
            let note = a.note.expect("says what it could not do");
            assert!(note.contains(what) && note.contains("api"), "{note}");
        }
        let err = z
            .switch(&ItemId::new("session:host-a:zellij/-x"))
            .expect_err("flag-like");
        assert!(matches!(err, AdapterError::BadName { .. }), "{err}");
    }

    #[test]
    fn create_rename_and_kill() {
        let r = FixtureRunner::new()
            .with(
                "zellij attach --create-background web options --default-cwd /path/to/web",
                CommandOutput::ok(""),
            )
            .with(
                "zellij --session=web action new-pane --in-place --close-replaced-pane --cwd /path/to/web -- claude",
                CommandOutput::ok("terminal_1\n"),
            )
            .with(
                "zellij --session=web action rename-session site",
                CommandOutput::ok(""),
            )
            .with("zellij kill-session -- site", CommandOutput::ok(""));
        let z = zellij(r, Env::default());
        let id = z
            .create(&NewSession {
                name: "web".to_owned(),
                cwd: "/path/to/web".to_owned(),
                command: Some(vec!["claude".to_owned()]),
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

    #[test]
    fn send_writes_chars_to_a_pane_or_the_focused_one_then_enter() {
        let r = FixtureRunner::new()
            .with(
                "zellij --session=api action write-chars --pane-id terminal_2 -- -n fix it",
                CommandOutput::ok(""),
            )
            .with(
                "zellij --session=api action send-keys --pane-id terminal_2 Enter",
                CommandOutput::ok(""),
            )
            .with(
                "zellij --session=notes action write-chars -- hi",
                CommandOutput::ok(""),
            )
            .with(
                "zellij --session=notes action send-keys Enter",
                CommandOutput::ok(""),
            );
        let z = zellij(r, Env::default());
        z.send(
            &ItemId::new("pane:host-a:zellij/api/terminal_2"),
            "-n fix it",
        )
        .expect("pane");
        z.send(&ItemId::new("session:host-a:zellij/notes"), "hi")
            .expect("session");
        let err = z
            .send(&ItemId::new("window:host-a:zellij/api/0"), "hi")
            .expect_err("a tab has no one pane");
        assert!(matches!(err, AdapterError::Foreign { .. }), "{err}");
    }

    #[test]
    fn a_card_neither_types_nor_replies_in_zellij() {
        // No tested way to type a key into a pane that is not focused: the card says
        // "answer in the pane", and nothing runs.
        let z = zellij(FixtureRunner::new(), Env::default());
        assert!(!z.types_keys());
        // Nor a reply, until `--pane-id` is verified on a throwaway zellij.
        assert!(!z.replies());
        let err = z
            .type_text(&ItemId::new("pane:host-a:zellij/api/terminal_2"), "1")
            .expect_err("unsupported");
        assert!(matches!(err, AdapterError::Unsupported { .. }), "{err}");
    }

    #[test]
    fn zellij_reports_no_bindings() {
        let z = zellij(FixtureRunner::new(), Env::default());
        assert!(z.bindings().expect("empty").is_empty());
        assert!(z.root_keys().expect("empty").is_empty());
    }

    #[test]
    fn split_opens_a_tiled_pane_to_the_right() {
        let f = Float {
            title: "tde · lazygit".to_owned(),
            command: ["sh", "-c", "lazygit"].map(str::to_owned).into(),
            cwd: Some("/path/to/api".to_owned()),
            cols: None,
            ..Float::default()
        };
        let r = FixtureRunner::new().with(
            "zellij action new-pane --direction right --close-on-exit --name tde · lazygit \
             --cwd /path/to/api -- sh -c lazygit",
            CommandOutput::ok(""),
        );
        zellij(r, Env::default()).split(&f).expect("pane");
    }

    #[test]
    fn a_pane_without_focus_is_refused_and_nothing_runs() {
        let f = Float {
            title: "tde · ci".to_owned(),
            command: ["sh", "-c", "gh run view"].map(str::to_owned).into(),
            focus: false,
            ..Float::default()
        };
        let z = zellij(FixtureRunner::new(), Env::default());
        for e in [z.split(&f), z.float(&f)] {
            assert!(matches!(e, Err(AdapterError::Unsupported { .. })), "{e:?}");
        }
    }

    #[test]
    fn float_opens_a_floating_pane() {
        let f = Float {
            title: "tde · portal".to_owned(),
            command: ["tde", "portal"].map(str::to_owned).into(),
            cwd: None,
            cols: Some(120),
            ..Float::default()
        };
        let r = FixtureRunner::new().with(
            "zellij action new-pane --floating --close-on-exit --name tde · portal \
             --width 80% --height 70% --x 10% --y 15% -- tde portal",
            CommandOutput::ok(""),
        );
        zellij(r, Env::default()).float(&f).expect("pane");
    }

    #[test]
    fn window_cols_comes_from_the_focused_tabs_panes() {
        let r = FixtureRunner::new().with(
            "zellij --session=api action list-panes --json",
            CommandOutput::ok(
                r#"[{"tab_position":0,"is_focused":true,"pane_x":0,"pane_columns":45}]"#,
            ),
        );
        let z = zellij(r, inside("api"));
        assert_eq!(z.window_cols(), Some(45));
        assert_eq!(
            zellij(FixtureRunner::new(), Env::default()).window_cols(),
            None
        );
    }
}
