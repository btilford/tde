//! Where projects come from (decisions 18, 19, 26): the `projects:` config, and the
//! data a project's preview shows.
//!
//! Projects and directories appear in the portal with no setup: repos found under
//! `roots`, directories zoxide knows, and entries from the sesh config. This module
//! holds the config types and the pure parts: the ignore-list matcher, the sesh path,
//! the YAML `tde import sesh` prints, and [`ProjectPreview`]. Reading the disk is the
//! adapters' job.

use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The deepest `depth` accepted: a scan that goes further is almost certainly
/// walking something that is not a projects directory.
pub const MAX_DEPTH: u32 = 8;

/// Directory names the scan never enters, whatever `ignore` says. Hidden directories
/// (a leading `.`) are never entered either.
pub const BUILT_IN_IGNORE: [&str; 2] = ["node_modules", "target"];

/// `projects:` in the config: where projects come from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ProjectsConfig {
    /// Directories to scan for repos (git and jj). `~` is the home directory.
    pub roots: Vec<String>,
    /// How many directory levels below a root to look: `1` is the root's own
    /// children, `0` only the root itself. A repo is a project and is not searched
    /// inside.
    pub depth: u32,
    /// Directory names the scan skips, besides hidden directories, `node_modules`
    /// and `target`. A name matches whole, or with a `*` at the start or end
    /// (`*-old`, `scratch-*`).
    pub ignore: Vec<String>,
    /// What zoxide (`zoxide query --list --score`) adds: `repos` (the default, also
    /// `true`) makes a project of each repo it knows; `all` of any directory it
    /// knows; `false` asks it nothing. Its scores feed frecency (decision 26) either
    /// way. Skipped when zoxide is not installed.
    pub zoxide: ZoxideMode,
    /// Read the sesh config in place. tde never writes it.
    pub sesh: bool,
    /// The sesh config to read. Default: `sesh/sesh.toml` in the XDG config directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sesh_path: Option<String>,
    /// Named directories, added to what the scan finds. An entry here wins over a
    /// sesh session with the same name and directory, and names a directory the
    /// scan finds. A sesh session with another name on the same directory is a
    /// project of its own. `tde import sesh` prints entries to paste here.
    pub entries: Vec<ProjectEntry>,
}

impl Default for ProjectsConfig {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            depth: 3,
            ignore: Vec::new(),
            zoxide: ZoxideMode::Repos,
            sesh: true,
            sesh_path: None,
            entries: Vec::new(),
        }
    }
}

/// What zoxide adds to the projects: `projects.zoxide`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ZoxideMode {
    /// zoxide is not asked.
    Off,
    /// A repo zoxide knows is a project; any other directory only adds its score
    /// to the project it is inside.
    #[default]
    Repos,
    /// Any directory zoxide knows is a project, outside [`never_from_zoxide`].
    All,
}

impl ZoxideMode {
    /// Whether zoxide is asked at all.
    pub fn on(self) -> bool {
        self != Self::Off
    }
}

impl<'de> Deserialize<'de> for ZoxideMode {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Mode;
        impl serde::de::Visitor<'_> for Mode {
            type Value = ZoxideMode;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("repos, all, true (= repos) or false")
            }

            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<ZoxideMode, E> {
                Ok(if v {
                    ZoxideMode::Repos
                } else {
                    ZoxideMode::Off
                })
            }

            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<ZoxideMode, E> {
                match v {
                    "repos" | "true" | "on" => Ok(ZoxideMode::Repos),
                    "all" => Ok(ZoxideMode::All),
                    "false" | "off" => Ok(ZoxideMode::Off),
                    _ => Err(E::invalid_value(serde::de::Unexpected::Str(v), &self)),
                }
            }
        }
        d.deserialize_any(Mode)
    }
}

impl Serialize for ZoxideMode {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Off => s.serialize_bool(false),
            Self::Repos => s.serialize_str("repos"),
            Self::All => s.serialize_str("all"),
        }
    }
}

impl JsonSchema for ZoxideMode {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "ZoxideMode".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "description": "repos (the default; true and on are the same), all, or false (off).",
            "anyOf": [
                { "type": "boolean" },
                { "type": "string", "enum": ["repos", "all", "true", "on", "false", "off"] }
            ]
        })
    }
}

/// Top directories a zoxide directory is never a project under: the system's, not
/// a user's. A config entry or sesh session there is still one, and so is anything
/// under the home (root's home is `/root`).
pub const SYSTEM_DIRS: [&str; 21] = [
    "/bin", "/boot", "/dev", "/etc", "/lib", "/lib32", "/lib64", "/nix", "/opt", "/private",
    "/proc", "/root", "/run", "/sbin", "/snap", "/sys", "/tmp", "/usr", "/var", "/Library",
    "/System",
];

/// Directories right below the home a zoxide directory is never a project under:
/// macOS keeps its caches and app data in `~/Library`, not in a hidden directory.
pub const HOME_TOOL_DIRS: [&str; 1] = ["Library"];

/// Whether a directory only zoxide knows is never a project: under a system
/// directory ([`SYSTEM_DIRS`]) and not under `home`, or, below `home`, under one
/// of [`HOME_TOOL_DIRS`] or with any part of its path hidden (`.cache`,
/// `.local/share`, `.cargo`, an AUR build clone under `.cache`), `node_modules`,
/// `target`, or matched by `ignore`. Only the parts below `home` are checked, so a
/// home under a hidden or ignored name does not hide everything.
pub fn never_from_zoxide(path: &str, home: Option<&str>, ignore: &[String]) -> bool {
    let below = home
        .map(|h| h.trim_end_matches('/'))
        .and_then(|h| path.strip_prefix(h)?.strip_prefix('/'));
    let Some(rest) = below else {
        return SYSTEM_DIRS
            .iter()
            .any(|d| path == *d || path.starts_with(&format!("{d}/")));
    };
    let mut parts = rest.split('/').filter(|part| !part.is_empty()).peekable();
    parts
        .peek()
        .is_some_and(|first| HOME_TOOL_DIRS.contains(first))
        || parts.any(|part| ignored(part, ignore))
}

/// A named directory: a project that is not found by scanning, or one that needs a
/// name or a startup command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectEntry {
    /// The name shown, and the session's name.
    pub name: String,
    /// Its directory. `~` is the home directory.
    pub path: String,
    /// A command typed into the first pane when tde creates the session called
    /// `name`, never when it switches to one that exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_command: Option<String>,
}

impl ProjectEntry {
    /// The checks every entry passes, from the config or from sesh: a name a
    /// multiplexer CLI cannot misread as a flag, and a path.
    pub fn check(&self) -> Result<(), String> {
        if self.name.trim().is_empty()
            || self.name.starts_with('-')
            || self.name.chars().any(char::is_control)
        {
            return Err(format!("{:?} is not a usable name", self.name));
        }
        if self.path.trim().is_empty() {
            return Err(format!("{}: empty path", self.name));
        }
        Ok(())
    }
}

impl ProjectsConfig {
    /// The checks a schema cannot express.
    pub fn validate(&self) -> Result<(), String> {
        if self.depth > MAX_DEPTH {
            return Err(format!(
                "projects.depth: {} is more than {MAX_DEPTH}",
                self.depth
            ));
        }
        for (i, r) in self.roots.iter().enumerate() {
            if r.trim().is_empty() {
                return Err(format!("projects.roots[{i}]: empty path"));
            }
        }
        for (i, p) in self.ignore.iter().enumerate() {
            if p.trim().is_empty() || p.contains('/') {
                return Err(format!(
                    "projects.ignore[{i}]: {p:?} is not a directory name"
                ));
            }
        }
        for (i, e) in self.entries.iter().enumerate() {
            e.check()
                .map_err(|m| format!("projects.entries[{i}]: {m}"))?;
        }
        Ok(())
    }

    /// Whether the scan skips a directory called `name`.
    pub fn ignores(&self, name: &str) -> bool {
        ignored(name, &self.ignore)
    }
}

/// Whether `name` is hidden, built-in ignored, or matched by `patterns`.
pub fn ignored(name: &str, patterns: &[String]) -> bool {
    name.starts_with('.')
        || BUILT_IN_IGNORE.contains(&name)
        || patterns.iter().any(|p| matches_pattern(p, name))
}

fn matches_pattern(pattern: &str, name: &str) -> bool {
    let core = pattern.trim_matches('*');
    match (pattern.starts_with('*'), pattern.ends_with('*')) {
        (true, true) => !core.is_empty() && name.contains(core),
        (true, false) => name.ends_with(core),
        (false, true) => name.starts_with(core),
        (false, false) => pattern == name,
    }
}

/// The sesh config tde reads when `projects.sesh_path` is unset: `sesh/sesh.toml`
/// in the XDG config directory.
pub fn default_sesh_path() -> Option<PathBuf> {
    crate::config::config_dir().map(|d| d.join("sesh").join("sesh.toml"))
}

/// The YAML `tde import sesh` prints: a `projects:` block of entries to merge into
/// the config. tde never writes the config itself.
pub fn entries_yaml(entries: &[ProjectEntry]) -> Result<String, String> {
    #[derive(Serialize)]
    struct Out<'a> {
        projects: Inner<'a>,
    }
    #[derive(Serialize)]
    struct Inner<'a> {
        entries: &'a [ProjectEntry],
    }
    serde_saphyr::to_string(&Out {
        projects: Inner { entries },
    })
    .map_err(|e| e.to_string())
}

/// Which version control system a directory uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vcs {
    /// Git.
    Git,
    /// Jujutsu.
    Jj,
}

impl Vcs {
    /// The name shown.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Git => "git",
            Self::Jj => "jj",
        }
    }
}

/// The state of a project's working copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VcsSummary {
    /// Which system reported it.
    pub vcs: Vcs,
    /// The branch (git) or nearest bookmark (jj); `None` when detached or none.
    pub branch: Option<String>,
    /// Commits ahead of the upstream. `None` when there is no upstream, or the
    /// system does not say (jj).
    pub ahead: Option<u32>,
    /// Commits behind the upstream. `None` as for `ahead`.
    pub behind: Option<u32>,
    /// Changed, staged or untracked files.
    pub changes: u32,
}

impl VcsSummary {
    /// The one line the preview opens with: `main · ↑2 ↓1 · 3 changed`.
    pub fn line(&self) -> String {
        let mut parts = vec![self.branch.clone().unwrap_or_else(|| "detached".to_owned())];
        match (self.ahead, self.behind) {
            (Some(0), Some(0)) => parts.push("in sync".to_owned()),
            (Some(a), Some(b)) => parts.push(format!("↑{a} ↓{b}")),
            _ if self.vcs == Vcs::Git => parts.push("no upstream".to_owned()),
            _ => {}
        }
        parts.push(if self.changes == 0 {
            "clean".to_owned()
        } else {
            format!("{} changed", self.changes)
        });
        parts.join(" · ")
    }

    /// Whether the working copy has changes.
    pub fn dirty(&self) -> bool {
        self.changes > 0
    }
}

/// What the project preview shows: the VCS summary, then the head of the README.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectPreview {
    /// The summary, `None` for a directory under no VCS.
    pub vcs: Option<VcsSummary>,
    /// The first lines of the README, `None` when it has none.
    pub readme: Vec<String>,
    /// The README's file name (`README.md`), which says its language for
    /// highlighting; `None` when it has none.
    pub readme_name: Option<String>,
}

impl ProjectPreview {
    /// The preview as lines: the summary, a blank line, the README head. A directory
    /// with neither says so.
    pub fn lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(v) = &self.vcs {
            out.push(v.line());
        }
        if !self.readme.is_empty() {
            if !out.is_empty() {
                out.push(String::new());
            }
            out.extend(self.readme.iter().cloned());
        }
        if out.is_empty() {
            out.push("no repo, no README".to_owned());
        }
        out
    }
}

/// Resolve a path from the sesh or projects config: `~` is the home directory, and a
/// relative path is relative to `base`'s directory.
pub fn resolve(raw: &str, base: &Path) -> PathBuf {
    crate::config::resolve_config_path(raw, base)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(f: impl FnOnce(&mut ProjectsConfig)) -> ProjectsConfig {
        let mut c = ProjectsConfig::default();
        f(&mut c);
        c
    }

    #[test]
    fn defaults_scan_three_levels_and_use_zoxide_and_sesh() {
        let c = ProjectsConfig::default();
        assert_eq!((c.depth, c.zoxide, c.sesh), (3, ZoxideMode::Repos, true));
        assert!(c.roots.is_empty() && c.entries.is_empty());
        assert_eq!(c.validate(), Ok(()));
    }

    #[test]
    fn zoxide_reads_a_switch_or_a_mode() {
        let read = |v: &str| -> Result<ZoxideMode, String> {
            crate::config::parse_strict::<ProjectsConfig>(
                &format!("zoxide: {v}\n"),
                Path::new("test"),
            )
            .map(|c| c.zoxide)
            .map_err(|e| e.to_string())
        };
        assert_eq!(read("true"), Ok(ZoxideMode::Repos));
        assert_eq!(read("false"), Ok(ZoxideMode::Off));
        assert_eq!(read("repos"), Ok(ZoxideMode::Repos));
        assert_eq!(read("all"), Ok(ZoxideMode::All));
        assert_eq!(read("\"true\""), Ok(ZoxideMode::Repos));
        assert_eq!(read("on"), Ok(ZoxideMode::Repos));
        assert_eq!(read("off"), Ok(ZoxideMode::Off));
        for bad in ["some", "1", "[repos]"] {
            let e = read(bad).expect_err(bad);
            assert!(e.contains("repos, all"), "{bad}: {e}");
        }
        let c = cfg(|c| c.zoxide = ZoxideMode::All);
        let yaml = serde_saphyr::to_string(&c).expect("yaml");
        assert!(yaml.contains("zoxide: all"), "{yaml}");
    }

    #[test]
    fn system_hidden_and_ignored_directories_never_come_from_zoxide() {
        let home = Some("/path/to/user");
        let never = |p: &str| never_from_zoxide(p, home, &["archive".into()]);
        for p in [
            "/etc/ssh",
            "/etc",
            "/usr/share/doc",
            "/opt/tool",
            "/path/to/user/.cache/paru/clone/pkg",
            "/path/to/user/.asdf/installs/nodejs/24.1.0/bin",
            "/path/to/user/.local/share/app",
            "/path/to/user/src/web/node_modules/x",
            "/path/to/user/src/api/target/debug",
            "/path/to/user/archive/old",
            "/path/to/user/Library/Caches/Homebrew",
            "/private/var/folders/x",
        ] {
            assert!(never(p), "{p}");
        }
        for p in [
            "/path/to/user/src/api",
            "/path/to/user/notes",
            "/path/to/elsewhere/src",
            "/etcetera",
            "/path/to/user/src/Library",
        ] {
            assert!(!never(p), "{p}");
        }
        // Only the parts below the home count.
        assert!(!never_from_zoxide(
            "/path/.hidden/user/src",
            Some("/path/.hidden/user"),
            &[]
        ));
        assert!(!never_from_zoxide("/path/to/user/notes", None, &[]));
        // Root's home is under a system directory; its repos still count.
        assert!(!never_from_zoxide("/root/src/api", Some("/root"), &[]));
        assert!(never_from_zoxide(
            "/root/src/api",
            Some("/path/to/user"),
            &[]
        ));
    }

    #[test]
    fn hidden_and_built_in_names_are_always_ignored() {
        let c = ProjectsConfig::default();
        for n in [".git", ".cache", "node_modules", "target"] {
            assert!(c.ignores(n), "{n}");
        }
        assert!(!c.ignores("api"));
    }

    #[test]
    fn ignore_patterns_match_whole_or_at_one_end() {
        let c = cfg(|c| c.ignore = vec!["archive".into(), "*-old".into(), "tmp-*".into()]);
        assert!(c.ignores("archive"));
        assert!(!c.ignores("archive2"));
        assert!(c.ignores("api-old") && !c.ignores("api-older"));
        assert!(c.ignores("tmp-1") && !c.ignores("a-tmp-1"));
        let both = cfg(|c| c.ignore = vec!["*mid*".into()]);
        assert!(both.ignores("a-mid-b") && !both.ignores("api"));
    }

    #[test]
    fn a_lone_star_matches_nothing_rather_than_everything() {
        let c = cfg(|c| c.ignore = vec!["*".into()]);
        assert!(!c.ignores("api"));
    }

    #[test]
    fn validate_names_the_field() {
        let e = |c: &ProjectsConfig| c.validate().expect_err("invalid");
        assert!(e(&cfg(|c| c.depth = 9)).contains("projects.depth"));
        assert!(e(&cfg(|c| c.roots = vec![" ".into()])).contains("roots[0]"));
        assert!(e(&cfg(|c| c.ignore = vec!["a/b".into()])).contains("ignore[0]"));
        let entry = |name: &str, path: &str| ProjectEntry {
            name: name.into(),
            path: path.into(),
            startup_command: None,
        };
        assert!(e(&cfg(|c| c.entries = vec![entry("", "/p")])).contains("entries[0]"));
        assert!(e(&cfg(|c| c.entries = vec![entry("-x", "/p")])).contains("usable name"));
        assert!(e(&cfg(|c| c.entries = vec![entry("x", "")])).contains("empty path"));
    }

    #[test]
    fn import_yaml_is_a_projects_block() {
        let yaml = entries_yaml(&[
            ProjectEntry {
                name: "api".into(),
                path: "~/src/api".into(),
                startup_command: Some("nvim .".into()),
            },
            ProjectEntry {
                name: "notes".into(),
                path: "/path/to/notes".into(),
                startup_command: None,
            },
        ])
        .expect("yaml");
        assert!(yaml.starts_with("projects:\n  entries:\n"), "{yaml}");
        assert!(yaml.contains("startup_command: nvim ."), "{yaml}");
        assert_eq!(yaml.matches("startup_command").count(), 1, "{yaml}");
        // What it prints is what the config accepts.
        let parsed: crate::Config =
            crate::config::parse_strict(&yaml, Path::new("x")).expect("config");
        assert_eq!(parsed.projects.entries.len(), 2);
    }

    #[test]
    fn summary_line_reads_branch_sync_and_changes() {
        let s = |ahead, behind, changes| VcsSummary {
            vcs: Vcs::Git,
            branch: Some("main".into()),
            ahead,
            behind,
            changes,
        };
        assert_eq!(s(Some(2), Some(1), 3).line(), "main · ↑2 ↓1 · 3 changed");
        assert_eq!(s(Some(0), Some(0), 0).line(), "main · in sync · clean");
        assert_eq!(s(None, None, 0).line(), "main · no upstream · clean");
        let jj = VcsSummary {
            vcs: Vcs::Jj,
            branch: None,
            ahead: None,
            behind: None,
            changes: 1,
        };
        assert_eq!(jj.line(), "detached · 1 changed");
    }

    #[test]
    fn preview_lines_put_the_summary_first_then_the_readme() {
        let p = ProjectPreview {
            vcs: Some(VcsSummary {
                vcs: Vcs::Git,
                branch: Some("main".into()),
                ahead: Some(0),
                behind: Some(0),
                changes: 0,
            }),
            readme: vec!["# api".into(), "A thing.".into()],
            readme_name: None,
        };
        assert_eq!(
            p.lines(),
            ["main · in sync · clean", "", "# api", "A thing."]
        );
        assert_eq!(
            ProjectPreview::default().lines(),
            ["no repo, no README".to_owned()]
        );
    }
}
