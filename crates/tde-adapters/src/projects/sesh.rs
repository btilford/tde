//! The sesh config, read in place and never written (it lives in dotfiles, behind a
//! symbolic link). Only what tde uses: each `[[session]]`'s `name`, `path` and
//! `startup_command`, and `[default_session]`'s `startup_command`.

use std::io;
use std::path::Path;

use serde::Deserialize;
use tde_core::ProjectEntry;

use crate::{AdapterError, Runner};

#[derive(Debug, Default, Deserialize)]
struct File {
    #[serde(default)]
    default_session: Defaults,
    #[serde(default)]
    session: Vec<Session>,
}

#[derive(Debug, Default, Deserialize)]
struct Defaults {
    startup_command: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Session {
    name: Option<String>,
    path: Option<String>,
    startup_command: Option<String>,
}

/// What a sesh config holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sesh {
    /// Its sessions, paths as written (`~` and all). A session with no command of
    /// its own gets the default session's.
    pub entries: Vec<ProjectEntry>,
    /// Sessions with no name or no path, which tde cannot show as a project.
    pub skipped: usize,
    /// Sessions the config would refuse as entries (a name starting with `-`), each
    /// as a message. They are left out.
    pub rejected: Vec<String>,
}

/// Read the sesh config at `path`. A file that is not there is `None`.
pub fn read(runner: &dyn Runner, path: &Path) -> Result<Option<Sesh>, AdapterError> {
    let Some(p) = path.to_str() else {
        return Ok(None);
    };
    let text = match runner.read(p) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(AdapterError::Spawn {
                program: format!("read {}", path.display()),
                source,
            });
        }
    };
    parse(&text)
        .map(Some)
        .map_err(|message| AdapterError::Parse {
            adapter: "sesh".to_owned(),
            message: format!("{}: {message}", path.display()),
        })
}

/// Parse sesh config text.
pub fn parse(text: &str) -> Result<Sesh, String> {
    let file: File = toml::from_str(text).map_err(|e| e.message().to_owned())?;
    let mut sesh = Sesh::default();
    for s in file.session {
        let (Some(name), Some(path)) = (
            s.name.filter(|n| !n.trim().is_empty()),
            s.path.filter(|p| !p.trim().is_empty()),
        ) else {
            sesh.skipped += 1;
            continue;
        };
        let entry = ProjectEntry {
            name,
            path,
            startup_command: s
                .startup_command
                .or_else(|| file.default_session.startup_command.clone())
                .filter(|c| !c.trim().is_empty()),
        };
        match entry.check() {
            Ok(()) => sesh.entries.push(entry),
            Err(m) => sesh.rejected.push(m),
        }
    }
    Ok(sesh)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FixtureRunner;

    const TEXT: &str = r#"
[default_session]
startup_command = "ls"
preview_command = "eza --all"

[[session]]
name = "api"
path = "~/src/api"
startup_command = "nvim ."

[[session]]
name = "notes"
path = "/path/to/notes"

[[session]]
name = "no path"

[[window]]
name = "git"
startup_script = "git status"
"#;

    #[test]
    fn reads_name_path_and_startup_command() {
        let sesh = parse(TEXT).expect("parse");
        assert_eq!(sesh.skipped, 1);
        assert_eq!(sesh.entries.len(), 2);
        assert_eq!(sesh.entries[0].name, "api");
        assert_eq!(sesh.entries[0].path, "~/src/api");
        assert_eq!(sesh.entries[0].startup_command.as_deref(), Some("nvim ."));
    }

    #[test]
    fn a_session_the_config_would_refuse_is_rejected_not_accepted() {
        let sesh = parse("[[session]]\nname = \"-dash\"\npath = \"/p\"\n[[session]]\nname = \"ok\"\npath = \"/p\"\n")
            .expect("parse");
        assert_eq!(sesh.entries.len(), 1);
        assert_eq!(sesh.rejected.len(), 1);
        assert!(sesh.rejected[0].contains("-dash"), "{:?}", sesh.rejected);
    }

    #[test]
    fn default_session_fills_in_a_missing_startup_command() {
        let sesh = parse(TEXT).expect("parse");
        assert_eq!(sesh.entries[1].startup_command.as_deref(), Some("ls"));
        let none = parse("[[session]]\nname = \"a\"\npath = \"/p\"\n").expect("parse");
        assert_eq!(none.entries[0].startup_command, None);
    }

    #[test]
    fn unknown_keys_are_ignored_because_sesh_owns_the_format() {
        assert!(parse("[[session]]\nname=\"a\"\npath=\"/p\"\nwindows=[\"x\"]\nfuture=1\n").is_ok());
    }

    #[test]
    fn broken_toml_is_an_error_naming_the_file() {
        let r = FixtureRunner::new().with_file("/path/to/sesh.toml", "[[session\nname =");
        let err = read(&r, Path::new("/path/to/sesh.toml")).expect_err("invalid");
        assert!(err.to_string().contains("/path/to/sesh.toml"), "{err}");
    }

    #[test]
    fn a_missing_file_is_none() {
        let r = FixtureRunner::new();
        assert_eq!(read(&r, Path::new("/path/to/none.toml")).expect("ok"), None);
    }

    #[test]
    fn reads_through_the_runner_and_never_writes() {
        let r = FixtureRunner::new().with_file("/path/to/sesh.toml", TEXT);
        let sesh = read(&r, Path::new("/path/to/sesh.toml"))
            .expect("ok")
            .expect("some");
        assert_eq!(sesh.entries.len(), 2);
    }
}
