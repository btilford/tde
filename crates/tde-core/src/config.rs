//! The config file, `~/.config/tde/config.yaml` (decision 51).
//!
//! YAML with a JSON Schema generated from these types ([`Config::schema`], printed by
//! `tde config schema`). The loader is strict and typed: unknown keys and duplicate
//! keys are errors, booleans are YAML 1.2 only (`no` is not `false`), numbers are not
//! octal, and every error names the line and column. A missing file means the
//! defaults. tde reads this file; only `tde config init` and `tde configure` write it
//! (see [`crate::config_example`]).

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::agents::AgentsConfig;
use crate::bookmarks::BookmarkDef;
use crate::custom_actions::ActionDef;
use crate::daterange::WeekStart;
use crate::history::HistoryConfig;
use crate::icons::Icons;
use crate::keys::{KeysConfig, Mouse};
use crate::layout::Layout;
use crate::lens::{GroupDef, Lens, Lenses};
use crate::mcp::McpConfig;
use crate::mux::DefaultMux;
use crate::nav_share::NavConfig;
use crate::observe::ObserveConfig;
use crate::portal_view::PortalView;
use crate::preview::PreviewConfig;
use crate::projects::ProjectsConfig;
use crate::status::StatusConfig;
use crate::theme::ThemeConfig;
use crate::ticket::TicketsConfig;
use crate::worktree::WorktreeConfig;

/// The whole config file. Every key is optional.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[schemars(title = "tde config")]
pub struct Config {
    /// Glyph set for entity kinds and states (`icons: nerd`), or a map that also says
    /// how agent types are drawn and gives glyphs and colors of your own by kind,
    /// program and state (`icons: {set: nerd, agents: auto, kinds: …, programs: …,
    /// states: …}`).
    pub icons: Icons,
    /// Semantic color tokens. Unset tokens keep the default theme: ANSI colors and a few 256-color slots.
    pub theme: ThemeConfig,
    /// Keymap preset, key overrides and the multiplexer bind files to check.
    pub keys: KeysConfig,
    /// Mouse and touch: `true` (the default) or `false`.
    pub mouse: Mouse,
    /// The multiplexer to use outside tmux, Rex and zellij (decision 12), or `none`.
    pub default_mux: DefaultMux,
    /// Your own lenses, added to the six built-in ones (a built-in's name replaces
    /// it). A lens is a `group_by` path, a `filter` and a `layout`.
    pub lenses: Vec<Lens>,
    /// Your own groups, shown by the `group` level of a lens: matched by `path`,
    /// `repo` or `tag`, with an optional `pin` and `order`.
    pub groups: Vec<GroupDef>,
    /// Where worktrees go: the `worktree.path` template.
    pub worktree: WorktreeConfig,
    /// Your own portal views, added to the built-in `all`, `bookmarks`, `history` and `search`
    /// (a built-in's name replaces it). Open one with `tde portal --view <name>`.
    pub views: BTreeMap<String, PortalView>,
    /// Your own layouts, added to the built-in `dev` (a built-in's name replaces it):
    /// the panes `tde layout apply <name>` opens, each a `surface` (`nav`, `context`
    /// or `status`) on a `side` of the window at a `size`.
    pub layouts: BTreeMap<String, Layout>,
    /// Ticket sources: commands that print a ticket as JSON, and the patterns that
    /// find a ticket id in a branch name.
    pub tickets: TicketsConfig,
    /// Bookmarks with fixed mark letters (decision 33). Read only to tde: bookmarks
    /// made in the portal live in the per-machine state file, and
    /// `tde bookmark export` prints them as YAML for this list. A letter set here
    /// always wins over an auto letter.
    pub bookmarks: Vec<BookmarkDef>,
    /// Where projects come from: roots to scan for repos, zoxide, the sesh config,
    /// and named directories.
    pub projects: ProjectsConfig,
    /// Per-agent settings: `agents.<name>.logo` points at a PNG, SVG or `.icns` to
    /// draw as that agent's logo.
    pub agents: AgentsConfig,
    /// Display settings shared by every surface: `ui.week_start`, `ui.motion`.
    pub ui: UiConfig,
    /// The History view's defaults: `history.group`, `history.sort` and
    /// `history.window`.
    pub history: HistoryConfig,
    /// What the status machine decides from the event log: `status.silent_after`.
    pub status: StatusConfig,
    /// The portal preview: `preview.layout`, `preview.position`, `preview.show`, and
    /// a `command` override for each row kind (`preview.project.command`).
    pub preview: PreviewConfig,
    /// The nav: `nav.share`, whether the navs in every session act as one, and
    /// `nav.start`, whether it opens full or condensed.
    pub nav: NavConfig,
    /// `tde mcp`: `mcp.allow_push` and `mcp.push_kinds`, the push tools an agent's MCP
    /// client may use. Off by default.
    pub mcp: McpConfig,
    /// `tde observe`: `observe.sources`, sources of logs and metrics of your own,
    /// beside the ones adapters find.
    pub observe: ObserveConfig,
    /// Your own actions: a `name`, the command to `run` (it reads `"$TDE_WORKTREE"`,
    /// `"$TDE_BRANCH"`, `"$TDE_FILE"` …, or a simple one writes `{worktree}`), `when` it
    /// applies, where it `open`s (`popup` or `split`), and a `key` after `prefix a x`.
    /// Run one with `:run <name>` or `tde run <name>`; the actions menu offers the
    /// ones that apply to the row.
    pub actions: Vec<ActionDef>,
    /// The menus your actions and tde's show in, by surface (`portal`, `nav`,
    /// `context`): ordered sections, each a `title` and its `items`, action names
    /// (`tde:rename`, `lazygit`). A surface set here shows exactly these, then the
    /// actions whose `menu:` names it; unset, the portal shows its built-ins then your
    /// actions.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub menus: crate::custom_actions::binds::Menus,
    /// Hosts of your own, by name: how ssh reaches each (`ssh`) and a `profile` tag.
    /// This machine is implicit and never listed. `tde host list` shows them,
    /// `tde host import ssh` prints the ones `~/.ssh/config` names, and
    /// `tde observe --host <name>` reaches one.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub hosts: crate::hosts::Hosts,
    /// The daemon: `daemon.reread`, the seconds between its safety re-reads of a
    /// multiplexer it follows by events.
    pub daemon: crate::DaemonConfig,
}

/// Display settings that more than one surface reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct UiConfig {
    /// The first day of the week in the date picker and in "this week": `monday`
    /// (the default), `sunday` or `saturday`.
    pub week_start: WeekStart,
    /// Whether a section still loading turns its spinner (`true`, the default).
    /// `false` draws a still glyph instead, and the surface redraws no more often
    /// than its data changes.
    pub motion: bool,
    /// Whether tde's follow panes (the context sidebar and the `tde status --follow`
    /// bar) keep their full colors when they lose focus (`true`, the default). Inside
    /// tmux, tde sets those panes' own `window-style` and `window-active-style` to
    /// `default` (pane options, at run time; no rc file is written), so a dim
    /// inactive `window-style` leaves them alone. Every other pane keeps it.
    pub undim_sidebars: bool,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            week_start: WeekStart::default(),
            motion: true,
            undim_sidebars: true,
        }
    }
}

/// A config file that could not be read or parsed.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The file exists but could not be read. The cause is the error's `source`,
    /// not repeated in its message, so a printed chain names it once.
    #[error("{}: cannot read", path.display())]
    Io {
        /// The config path.
        path: PathBuf,
        /// The underlying error.
        source: io::Error,
    },
    /// The file is not a valid config.
    #[error("{}:{line}:{column}: {message}", path.display())]
    Parse {
        /// The config path.
        path: PathBuf,
        /// 1-based line, 0 when the parser gave no position.
        line: u64,
        /// 1-based column, 0 when the parser gave no position.
        column: u64,
        /// What is wrong.
        message: String,
    },
    /// The files each parse, but together they are not a valid config.
    #[error("{message}")]
    Merge {
        /// What is wrong.
        message: String,
    },
    /// No config directory could be determined (no home directory).
    #[error("cannot determine the config directory: no home directory")]
    NoConfigDir,
}

impl Config {
    /// The default config path: `$XDG_CONFIG_HOME/tde/config.yaml`, falling back to
    /// `~/.config/tde/config.yaml`. The same path on macOS (not `~/Library`), so
    /// dotfiles stow one layout everywhere. On Windows, the roaming app-data folder.
    pub fn default_path() -> Result<PathBuf, ConfigError> {
        config_dir()
            .map(|d| d.join("tde").join("config.yaml"))
            .ok_or(ConfigError::NoConfigDir)
    }

    /// Load the config from the default path.
    pub fn load() -> Result<Self, ConfigError> {
        Self::load_from(&Self::default_path()?)
    }

    /// Load the config from `path` plus the `config.d/*.yaml` drop-ins beside it
    /// (see [`crate::layers`]). Nothing present gives the defaults.
    pub fn load_from(path: &Path) -> Result<Self, ConfigError> {
        crate::layers::load(path).map(|l| l.config)
    }

    /// Parse config text. `path` is only used in error messages.
    pub fn parse(text: &str, path: &Path) -> Result<Self, ConfigError> {
        let config: Self = parse_strict(text, path)?;
        let origins = crate::layers::origins_of(text, path);
        config.validate_with(|k| origins.get(k), path)?;
        Ok(config)
    }

    /// The checks a schema cannot express: lens and group names, paths and keys.
    /// `path` is only used in error messages.
    pub fn validate(&self, path: &Path) -> Result<(), ConfigError> {
        self.validate_with(|_| None, path)
    }

    /// [`Config::validate`], naming the file that set the entry at fault. `origin`
    /// maps an entry (`lenses[name]`) to where it was set; `path` stands in when it
    /// knows none. An action's error names its line and column too.
    pub(crate) fn validate_with<'a>(
        &self,
        origin: impl Fn(&str) -> Option<&'a crate::layers::Origin>,
        path: &Path,
    ) -> Result<(), ConfigError> {
        crate::bookmarks::validate(&self.bookmarks).map_err(|message| ConfigError::Merge {
            message: format!("{}: {message}", path.display()),
        })?;
        self.theme
            .validate()
            .map_err(|message| ConfigError::Merge {
                message: format!("{}: {message}", path.display()),
            })?;
        self.icons
            .overrides
            .validate()
            .map_err(|message| ConfigError::Merge {
                message: format!("{}: {message}", path.display()),
            })?;
        Lenses::resolve(&self.lenses, &self.groups)
            .map(drop)
            .map_err(|e| ConfigError::Merge {
                message: format!(
                    "{}: {e}",
                    origin(&e.entry())
                        .map_or(path, |o| o.file.as_path())
                        .display()
                ),
            })?;
        crate::hosts::validate(&self.hosts).map_err(|message| ConfigError::Merge {
            message: format!("{}: {message}", path.display()),
        })?;
        crate::layout::validate(&self.layouts).map_err(|message| ConfigError::Merge {
            message: format!("{}: {message}", path.display()),
        })?;
        self.tickets.validate().map_err(|e| ConfigError::Merge {
            message: format!("{}: {e}", path.display()),
        })?;
        self.projects
            .validate()
            .map_err(|message| ConfigError::Merge {
                message: format!("{}: {message}", path.display()),
            })?;
        self.observe
            .validate()
            .map_err(|message| ConfigError::Merge {
                message: format!("{}: {message}", path.display()),
            })?;
        let at = |(entry, message): (String, String), named: bool| {
            let message = if named {
                format!("{entry}: {message}")
            } else {
                message
            };
            // The entry's own place, else the nearest enclosing one the loader
            // recorded (`actions[a].bind[1]` inside `actions[a]`).
            let mut probe = entry.as_str();
            let found = loop {
                if let Some(o) = origin(probe) {
                    break Some(o);
                }
                match probe.rfind(['.', '[']) {
                    Some(i) if i > 0 => probe = &probe[..i],
                    _ => break None,
                }
            };
            match found {
                Some(o) if o.line > 0 => ConfigError::Parse {
                    path: o.file.clone(),
                    line: o.line,
                    column: o.column,
                    message,
                },
                o => ConfigError::Merge {
                    message: format!(
                        "{}: {message}",
                        o.map_or(path, |o| o.file.as_path()).display()
                    ),
                },
            }
        };
        crate::custom_actions::validate(&self.actions).map_err(|e| at(e, false))?;
        crate::custom_actions::binds::validate(&self.menus, &self.keys, &self.actions)
            .map_err(|e| at(e, true))
    }

    /// The built-in lenses with this config's lenses and groups merged in.
    pub fn resolved_lenses(&self) -> Result<Lenses, crate::lens::LensError> {
        Lenses::resolve(&self.lenses, &self.groups)
    }

    /// The JSON Schema for the config file.
    pub fn schema() -> serde_json::Value {
        serde_json::Value::from(schemars::schema_for!(Config))
    }
}

/// Parse YAML text strictly into `T`: the one path every config text goes through,
/// one file or merged. An empty or comment-only text is `T::default()`. `path` is
/// only used in error messages.
pub(crate) fn parse_strict<T: DeserializeOwned + Default>(
    text: &str,
    path: &Path,
) -> Result<T, ConfigError> {
    if text
        .lines()
        .all(|l| l.trim().is_empty() || l.trim_start().starts_with('#'))
    {
        return Ok(T::default());
    }
    serde_saphyr::from_str_with_options(text, strict_options()).map_err(|e| {
        let (line, column) = e.location().map_or((0, 0), |l| (l.line(), l.column()));
        ConfigError::Parse {
            path: path.to_owned(),
            line,
            column,
            message: clean_message(&e.to_string()),
        }
    })
}

/// The parser options every config file is read with.
pub(crate) fn strict_options() -> serde_saphyr::Options {
    let mut options = serde_saphyr::Options::default();
    options.duplicate_keys = serde_saphyr::DuplicateKeyPolicy::Error;
    options.strict_booleans = true;
    options.legacy_octal_numbers = false;
    options.with_snippet = false;
    // tde never reads comments. With emission on, the parser buffers them and fails a
    // file with more than 96 comment lines in a row, which the documented example
    // (`tde config example`) has under a section that sets nothing.
    options.emit_comments = false;
    options
}

/// Resolve a path written in the config file: a leading `~` or `~/` is the home
/// directory, and a relative path is relative to the directory holding the config
/// file, not to wherever tde was started. Absolute paths are returned as is.
pub fn resolve_config_path(raw: &str, config_path: &Path) -> PathBuf {
    if let Some(rest) = raw.strip_prefix('~')
        && (rest.is_empty() || rest.starts_with('/'))
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest.trim_start_matches('/'));
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        return path.to_owned();
    }
    config_path
        .parent()
        .map_or_else(|| path.to_owned(), |dir| dir.join(path))
}

/// The parser's message without the parts the error already carries or that only
/// make sense to a caller of the library: the trailing ` at line L, column C` and the
/// hint to relax `DuplicateKeyPolicy`.
fn clean_message(raw: &str) -> String {
    let msg = raw.rsplit_once(" at line ").map_or(raw, |(head, _)| head);
    let msg = msg
        .split_once(", set DuplicateKeyPolicy")
        .map_or(msg, |(head, _)| head);
    msg.to_owned()
}

#[cfg(unix)]
pub(crate) fn config_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| dirs::home_dir().map(|h| h.join(".config")))
}

#[cfg(not(unix))]
pub(crate) fn config_dir() -> Option<PathBuf> {
    dirs::config_dir()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icons::{AgentIconMode, IconSet};
    use crate::theme::{Color, Theme};

    fn parse(text: &str) -> Result<Config, ConfigError> {
        Config::parse(text, Path::new("/path/to/config.yaml"))
    }

    fn parse_err(text: &str) -> (u64, u64, String) {
        match parse(text) {
            Err(ConfigError::Parse {
                line,
                column,
                message,
                ..
            }) => (line, column, message),
            other => panic!("expected a parse error, got {other:?}"),
        }
    }

    #[test]
    fn config_paths_resolve_against_the_config_dir_and_home() {
        let config = Path::new("/path/to/tde/config.yaml");
        assert_eq!(
            resolve_config_path("colors.json", config),
            PathBuf::from("/path/to/tde/colors.json")
        );
        assert_eq!(
            resolve_config_path("../wal/colors.json", config),
            PathBuf::from("/path/to/tde/../wal/colors.json")
        );
        assert_eq!(
            resolve_config_path("/abs/colors.json", config),
            PathBuf::from("/abs/colors.json")
        );
        if let Some(home) = dirs::home_dir() {
            assert_eq!(
                resolve_config_path("~/.cache/wal/colors.json", config),
                home.join(".cache/wal/colors.json")
            );
            assert_eq!(resolve_config_path("~", config), home);
        }
        // Only `~` and `~/` are the home directory; `~user` is a relative name.
        assert_eq!(
            resolve_config_path("~user/colors.json", config),
            PathBuf::from("/path/to/tde/~user/colors.json")
        );
    }

    #[test]
    fn empty_and_comment_only_files_are_defaults() {
        assert_eq!(parse("").ok(), Some(Config::default()));
        assert_eq!(parse("# nothing\n\n").ok(), Some(Config::default()));
    }

    #[test]
    fn committed_schema_is_current() {
        let want = format!(
            "{}\n",
            serde_json::to_string_pretty(&Config::schema()).expect("json")
        );
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../schema/config.schema.json"
        );
        let have = std::fs::read_to_string(path).unwrap_or_default();
        assert!(
            have == want,
            "schema/config.schema.json is stale: run `tde config schema > schema/config.schema.json`"
        );
    }

    #[test]
    fn missing_file_is_defaults() {
        let path = std::env::temp_dir().join("tde-test-no-such-dir/config.yaml");
        assert_eq!(Config::load_from(&path).ok(), Some(Config::default()));
    }

    #[test]
    fn full_config_parses() {
        let config = parse(
            "icons: ascii\n\
             theme:\n  \
               palette: /path/to/colors.json\n  \
               accent: \"#112233\"\n  \
               text:\n    muted: bright-white\n  \
               status:\n    blocked: bright-yellow\n",
        )
        .expect("valid");
        assert_eq!(config.icons, IconSet::Ascii);
        let theme = Theme::from_config(&config.theme);
        assert_eq!(theme.text_muted, Color::Ansi(15));
        assert_eq!(theme.status_blocked, Color::Ansi(11));
        assert_eq!(theme.accent.to_string(), "#112233");
    }

    #[test]
    fn keys_and_mouse_parse_with_their_defaults() {
        let d = Config::default();
        assert!(d.mouse.on(), "mouse is on by default");
        assert_eq!(d.keys.preset, crate::KeyPreset::Vi);
        assert_eq!(d.keys.prefix, "C-b");
        let config = parse(
            "mouse: false\n\
             keys:\n  \
               preset: fzf\n  \
               normal:\n    \"d d\": tde:kill\n  \
               tmux: ~/.tmux.conf\n",
        )
        .expect("valid");
        assert!(!config.mouse.on());
        assert_eq!(config.keys.preset, crate::KeyPreset::Fzf);
        assert_eq!(
            config.keys.normal.get("d d").map(String::as_str),
            Some("tde:kill")
        );
        assert!(parse("keys:\n  preset: emacs\n").is_err());
    }

    #[test]
    fn unknown_key_is_rejected_with_line_and_column() {
        let (line, column, message) = parse_err("icons: nerd\ntheme:\n  accnet: red\n");
        assert_eq!((line, column), (3, 3), "{message}");
        assert!(message.contains("accnet"), "{message}");
        assert!(
            !message.contains(" at line "),
            "location repeated: {message}"
        );
    }

    #[test]
    fn duplicate_key_is_rejected_with_line_and_column() {
        let (line, column, message) = parse_err("icons: nerd\nicons: ascii\n");
        assert_eq!((line, column), (2, 1), "{message}");
        assert_eq!(message, "duplicate mapping key: icons");
    }

    #[test]
    fn bad_enum_value_is_rejected_with_line() {
        let (line, _, message) = parse_err("theme:\n  bg:\n    selected: grey\n");
        assert_eq!(line, 3, "{message}");
    }

    #[test]
    fn error_display_has_path_line_and_column() {
        let err = parse("bogus: 1\n").expect_err("unknown key");
        assert!(
            err.to_string().starts_with("/path/to/config.yaml:1:1: "),
            "{err}"
        );
    }

    #[test]
    fn default_mux_is_tmux_and_names_rex_tmux_zellij_or_none() {
        let path = Path::new("/path/to/config.yaml");
        assert_eq!(Config::default().default_mux, DefaultMux::Tmux);
        let c = Config::parse("default_mux: rex\n", path).expect("rex");
        assert_eq!(c.default_mux, DefaultMux::Rex);
        let c = Config::parse("default_mux: none\n", path).expect("none");
        assert_eq!(c.default_mux, DefaultMux::None);
        let err = Config::parse("default_mux: screen\n", path).expect_err("unknown");
        assert!(err.to_string().contains("screen"), "{err}");
    }

    #[test]
    fn schema_names_every_top_level_key_and_forbids_others() {
        let schema = Config::schema();
        let props = schema["properties"].as_object().expect("properties");
        assert!(props.contains_key("icons") && props.contains_key("theme"));
        assert_eq!(
            schema["additionalProperties"],
            serde_json::Value::Bool(false)
        );
    }

    #[test]
    fn lenses_and_groups_parse_resolve_and_reject_unknown_keys() {
        let config = parse(
            "lenses:\n  \
               - name: mine\n    \
                 key: m\n    \
                 group_by: [group, session]\n    \
                 filter:\n      attention: [needs_you]\n    \
                 layout: cards\n\
             groups:\n  \
               - name: Work\n    \
                 path: [/path/to/work]\n    \
                 pin: true\n",
        )
        .expect("valid");
        let set = config.resolved_lenses().expect("resolves");
        assert_eq!(set.all().len(), 8, "seven built-ins and one more");
        assert_eq!(set.by_key('m').map(|l| l.name.as_str()), Some("mine"));
        assert_eq!(set.groups().len(), 1);

        assert_eq!(
            Config::default().resolved_lenses().expect("ok").all().len(),
            7
        );
        let (line, _, message) =
            parse_err("lenses:\n  - name: x\n    group_by: [host]\n    sort: age\n");
        assert_eq!(line, 4, "{message}");
        assert!(parse("lenses:\n  - name: x\n    group_by: [planet]\n").is_err());
        let err = parse("lenses:\n  - name: x\n    group_by: []\n").expect_err("empty path");
        assert!(err.to_string().contains("group_by is empty"), "{err}");
        let err = parse("groups:\n  - name: g\n").expect_err("no criteria");
        assert!(err.to_string().contains("set at least one"), "{err}");
    }

    #[test]
    fn lens_keys_take_a_character_or_an_unquoted_digit() {
        let key = |k: &str| {
            parse(&format!(
                "lenses:\n  - name: x\n    group_by: [host]\n    key: {k}\n"
            ))
            .map(|c| c.lenses[0].key)
        };
        // 1-5 are the built-ins' keys, so the test uses free ones.
        assert_eq!(key("6").ok(), Some(Some('6')), "unquoted digit");
        assert_eq!(key("0").ok(), Some(Some('0')));
        assert_eq!(key("\"7\"").ok(), Some(Some('7')), "quoted digit");
        assert_eq!(key("m").ok(), Some(Some('m')));
        assert!(key("10").is_err(), "two digits");
        assert!(key("-1").is_err());
        assert!(key("ab").is_err());
        let err = key("10").expect_err("two digits").to_string();
        assert!(err.contains("single digit"), "{err}");
    }

    #[test]
    fn icons_take_the_set_alone_or_a_map_with_agents() {
        let c = parse("icons: unicode\n").expect("short form");
        assert_eq!(c.icons.set, IconSet::Unicode);
        assert_eq!(c.icons.agents, AgentIconMode::Auto);
        let c = parse("icons:\n  set: ascii\n  agents: text\n").expect("map form");
        assert_eq!(c.icons.set, IconSet::Ascii);
        assert_eq!(c.icons.agents, AgentIconMode::Text);
        let c = parse("icons:\n  agents: image\n").expect("set defaults");
        assert_eq!(c.icons.set, IconSet::Nerd);
        assert_eq!(c.icons.agents, AgentIconMode::Image);
        let (line, _, message) = parse_err("icons:\n  set: nerd\n  agent: text\n");
        assert_eq!(line, 3, "{message}");
        assert!(message.contains("agent"), "{message}");
        assert!(parse("icons:\n  agents: logo\n").is_err());
        assert!(parse("icons: emoji\n").is_err());
        // The short form prints back while agents is at its default.
        let v = serde_json::to_value(Config::default()).expect("json");
        assert_eq!(v["icons"], "nerd");
        let c = parse("icons:\n  agents: text\n").expect("map form");
        let v = serde_json::to_value(&c).expect("json");
        assert_eq!(
            v["icons"],
            serde_json::json!({"set": "nerd", "agents": "text"})
        );
    }

    #[test]
    fn agents_take_a_logo_path_and_reject_unknown_agents() {
        let c = parse("agents:\n  opencode:\n    logo: ~/logos/opencode.svg\n").expect("valid");
        assert_eq!(
            c.agents.opencode.logo.as_deref(),
            Some("~/logos/opencode.svg")
        );
        assert_eq!(c.agents.claude.logo, None);
        let (line, _, message) = parse_err("agents:\n  codex:\n    logo: x.png\n");
        assert_eq!(line, 2, "{message}");
        assert!(parse("agents:\n  pi:\n    icon: x.png\n").is_err());
    }

    #[test]
    fn live_window_is_a_duration_or_zero() {
        assert_eq!(parse("").expect("empty").agents.live_window.secs(), 3600);
        let c = parse("agents:\n  live_window: 15m\n").expect("valid");
        assert_eq!(c.agents.live_window.secs(), 900);
        let c = parse("agents:\n  live_window: 0\n").expect("zero");
        assert_eq!(c.agents.live_window.secs(), 0);
        assert!(parse("agents:\n  live_window: soon\n").is_err());
        assert!(parse("agents:\n  live_window: 30\n").is_err());
    }

    #[test]
    fn week_start_defaults_to_monday_and_rejects_other_words() {
        use crate::daterange::WeekStart;
        assert_eq!(parse("").expect("empty").ui.week_start, WeekStart::Monday);
        let c = parse("ui:\n  week_start: sunday\n").expect("valid");
        assert_eq!(c.ui.week_start, WeekStart::Sunday);
        assert!(parse("ui:\n  week_start: friday\n").is_err());
        assert!(parse("ui:\n  weekstart: monday\n").is_err());
    }

    #[test]
    fn motion_is_on_unless_turned_off() {
        assert!(parse("").expect("empty").ui.motion);
        assert!(!parse("ui:\n  motion: false\n").expect("valid").ui.motion);
        assert!(parse("ui:\n  motion: sometimes\n").is_err());
    }

    #[test]
    fn actions_parse_and_a_bad_run_key_or_name_names_its_line_and_column() {
        let c = parse(
            "actions:\n  \
               - name: lazygit\n    \
                 run: lazygit -p {worktree}\n    \
                 when:\n      in: repo\n    \
                 key: g\n  \
               - name: review\n    \
                 run: tuicr {mr}\n    \
                 open: split\n    \
                 on: [mr.opened]\n",
        )
        .expect("valid");
        assert_eq!(c.actions.len(), 2);
        assert_eq!(c.actions[0].run.as_str(), "lazygit -p {worktree}");
        assert_eq!(c.actions[1].open, crate::custom_actions::Open::Split);
        let (line, column, message) =
            parse_err("actions:\n  - name: a\n    run: echo x\n    key: g g\n");
        assert_eq!((line, column), (4, 10), "{message}");
        assert!(message.contains("one key"), "{message}");
        let (line, column, message) =
            parse_err("actions:\n  - name: a\n    run: echo '{branch}'\n");
        assert_eq!((line, column), (3, 10), "{message}");
        assert!(
            message.contains("line 1 column 6 of run: `'` is shell syntax"),
            "{message}"
        );
        assert!(
            message.contains("\"$TDE_BRANCH\" instead of {branch}"),
            "{message}"
        );
        let (line, _, message) = parse_err("actions:\n  - name: tde:kill\n    run: x\n");
        assert_eq!(line, 2, "{message}");
        let (line, _, message) = parse_err("actions:\n  - name: a\n    rnu: x\n");
        assert_eq!(line, 3, "{message}");
        // A check across actions names the line and column of the one at fault.
        let (line, column, message) =
            parse_err("actions:\n  - name: a\n    run: x\n  - name: a\n    run: y\n");
        assert_eq!((line, column), (4, 5), "{message}");
        assert!(message.contains("defined twice"), "{message}");
        let (line, column, message) = parse_err(
            "actions:\n  - name: lazy-git\n    run: x\n  - name: b\n    run: y\n  - name: lazy_git\n    run: z\n",
        );
        assert_eq!((line, column), (6, 5), "{message}");
        assert!(message.contains("differ only in - and _"), "{message}");
    }
}
