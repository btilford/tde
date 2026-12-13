//! Where worktrees go: the `worktree.path` template (decision 9).
//!
//! A template is a path with placeholders: `{feature}`, `{repo}`, `{branch}`,
//! `{host}` and `{ticket}`. The default, `~/worktrees/{feature}/{repo}`, makes a feature one
//! directory with one worktree per repo inside it. A leading `~` is the home
//! directory. Unknown placeholders and unbalanced braces are config errors.
//!
//! [`PathTemplate::capture`] runs the template backwards: given a path, it recovers
//! the values that rendered it, which is how `tde worktree adopt` names the feature
//! of a worktree that already exists, and how a pane's ticket id is inferred from its
//! worktree path (`{ticket}`).
//!
//! `{ticket}` must be a whole directory name (`~/wt/{ticket}/{repo}`) or a whole
//! branch component (`feat/{ticket}`); anything else is a config error. Capture takes
//! the shortest value for each placeholder first and ids often contain `-`, so a
//! shared name such as `{repo}-{ticket}` would split `my-api-ABC-1` as repo `my`,
//! ticket `api-ABC-1`.
//!
//! `worktree.branch` is the same kind of template for the branch name
//! ([`BranchTemplate`]); its result goes through [`crate::names::sanitize_branch`].

use std::borrow::Cow;
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The `worktree:` section of the config.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct WorktreeConfig {
    /// Where a feature's worktrees go. Placeholders: `{feature}`, `{repo}`,
    /// `{branch}`, `{host}`, `{ticket}`. Default `~/worktrees/{feature}/{repo}`.
    pub path: PathTemplate,
    /// The branch a new worktree gets, for example `feat/{ticket}`. Same
    /// placeholders as `path` except `{branch}`; the result is made a valid branch
    /// name. Unset: `tde worktree new` names the branch `{feature}`, and ticket ids
    /// are inferred from branches by `tickets.id_patterns` only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<BranchTemplate>,
    /// Where `tde worktree snapshot` writes its notes for the default `vault` sink,
    /// for example a vault's inbox folder. A leading `~` is the home directory; a
    /// relative path is relative to this file. `--output` and `$TDE_SNAPSHOT_DIR`
    /// win over it. Unset: the vault sink writes nothing and `tde hook` starts no
    /// snapshot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_dir: Option<String>,
}

impl WorktreeConfig {
    /// `snapshot_dir`, resolved against the config file at `config_path`. `None` when
    /// unset or empty.
    pub fn snapshot_dir(&self, config_path: &Path) -> Option<PathBuf> {
        self.snapshot_dir
            .as_deref()
            .filter(|d| !d.is_empty())
            .map(|d| crate::config::resolve_config_path(d, config_path))
    }
}

/// The default path template.
pub const DEFAULT_PATH_TEMPLATE: &str = "~/worktrees/{feature}/{repo}";

/// One placeholder of a [`PathTemplate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Var {
    /// `{feature}`.
    Feature,
    /// `{repo}`.
    Repo,
    /// `{branch}`.
    Branch,
    /// `{host}`.
    Host,
    /// `{ticket}`: a ticket id ([`crate::names::TicketId`]).
    Ticket,
}

impl Var {
    const ALL: [Self; 5] = [
        Self::Feature,
        Self::Repo,
        Self::Branch,
        Self::Host,
        Self::Ticket,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Feature => "feature",
            Self::Repo => "repo",
            Self::Branch => "branch",
            Self::Host => "host",
            Self::Ticket => "ticket",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Seg {
    Lit(String),
    Var(Var),
}

/// A parsed `worktree.path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathTemplate {
    raw: String,
    segs: Vec<Seg>,
}

/// The values a template is rendered with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Vars<'a> {
    /// The feature (work item) name.
    pub feature: &'a str,
    /// The repo name.
    pub repo: &'a str,
    /// The branch.
    pub branch: &'a str,
    /// The host.
    pub host: &'a str,
    /// The ticket id. Only a template with `{ticket}` needs it.
    pub ticket: &'a str,
}

impl Vars<'_> {
    fn get(&self, v: Var) -> &str {
        match v {
            Var::Feature => self.feature,
            Var::Repo => self.repo,
            Var::Branch => self.branch,
            Var::Host => self.host,
            Var::Ticket => self.ticket,
        }
    }
}

/// What [`PathTemplate::capture`] recovered from a path. A placeholder the template
/// does not use is `None`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Captured {
    /// `{feature}`.
    pub feature: Option<String>,
    /// `{repo}`.
    pub repo: Option<String>,
    /// `{branch}`, as it appears in the path (`/` turned into `-`).
    pub branch: Option<String>,
    /// `{host}`.
    pub host: Option<String>,
    /// `{ticket}`, unchecked: pass it through [`crate::names::TicketId`].
    pub ticket: Option<String>,
}

impl Captured {
    fn slot(&mut self, v: Var) -> &mut Option<String> {
        match v {
            Var::Feature => &mut self.feature,
            Var::Repo => &mut self.repo,
            Var::Branch => &mut self.branch,
            Var::Host => &mut self.host,
            Var::Ticket => &mut self.ticket,
        }
    }
}

/// A `worktree.path` that is not a valid template.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TemplateError {
    /// `{name}` where name is not a known placeholder.
    #[error(
        "unknown placeholder `{{{0}}}` in `{1}`: expected {{feature}}, {{repo}}, {{branch}}, {{host}} or {{ticket}}"
    )]
    Unknown(String, String),
    /// A `{` with no `}`, or a `}` with no `{`.
    #[error("unbalanced brace in `{0}`")]
    Unbalanced(String),
    /// The template is empty.
    #[error("worktree.path is empty")]
    Empty,
    /// `{ticket}` shares a directory name or branch component with something else.
    #[error(
        "`{{ticket}}` must be a whole directory name or branch component in `{0}`, like `~/worktrees/{{ticket}}/{{repo}}` or `feat/{{ticket}}`"
    )]
    TicketNotAlone(String),
    /// A value with nothing usable in it for a directory name: empty, only
    /// punctuation, `.` or `..`. It would render a path outside the template's
    /// root, or none at all.
    #[error("{{{0}}} = `{1}` is not a directory name: nothing usable is left in it")]
    BadValue(&'static str, String),
}

impl FromStr for PathTemplate {
    type Err = TemplateError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        if raw.trim().is_empty() {
            return Err(TemplateError::Empty);
        }
        let mut segs = Vec::new();
        let mut lit = String::new();
        let mut rest = raw;
        while let Some(c) = rest.chars().next() {
            match c {
                '{' => {
                    let close = rest
                        .find('}')
                        .ok_or_else(|| TemplateError::Unbalanced(raw.to_owned()))?;
                    let name = &rest[1..close];
                    if name.contains('{') {
                        return Err(TemplateError::Unbalanced(raw.to_owned()));
                    }
                    let var = Var::ALL
                        .into_iter()
                        .find(|v| v.name() == name)
                        .ok_or_else(|| TemplateError::Unknown(name.to_owned(), raw.to_owned()))?;
                    if !lit.is_empty() {
                        segs.push(Seg::Lit(std::mem::take(&mut lit)));
                    }
                    segs.push(Seg::Var(var));
                    rest = &rest[close + 1..];
                }
                '}' => return Err(TemplateError::Unbalanced(raw.to_owned())),
                _ => {
                    lit.push(c);
                    rest = &rest[c.len_utf8()..];
                }
            }
        }
        if !lit.is_empty() {
            segs.push(Seg::Lit(lit));
        }
        // `{ticket}` alone between separators: see the module docs.
        for (i, s) in segs.iter().enumerate() {
            if *s != Seg::Var(Var::Ticket) {
                continue;
            }
            let before_ok = i == 0 || matches!(&segs[i - 1], Seg::Lit(l) if l.ends_with('/'));
            let after_ok = segs
                .get(i + 1)
                .is_none_or(|n| matches!(n, Seg::Lit(l) if l.starts_with('/')));
            if !(before_ok && after_ok) {
                return Err(TemplateError::TicketNotAlone(raw.to_owned()));
            }
        }
        Ok(Self {
            raw: raw.to_owned(),
            segs,
        })
    }
}

impl Default for PathTemplate {
    fn default() -> Self {
        // The default is a valid template; a test pins that.
        DEFAULT_PATH_TEMPLATE.parse().unwrap_or_else(|_| Self {
            raw: DEFAULT_PATH_TEMPLATE.to_owned(),
            segs: vec![Seg::Lit(DEFAULT_PATH_TEMPLATE.to_owned())],
        })
    }
}

impl fmt::Display for PathTemplate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.raw)
    }
}

/// The longest a rendered placeholder value may be, in bytes.
pub const PATH_COMPONENT_MAX: usize = 64;

/// A value as it goes into a path: one directory name that is safe to show, type and
/// pass to a tool.
///
/// The value is NFC-normalized. Letters and digits (any script), `.`, `_` and `-`
/// are kept; every other character (whitespace, control characters, `/`, `\`, `~`,
/// `:`, `*?[]`, quotes, `$`, backtick, ...) becomes `-`. Runs of `-` collapse and
/// leading and trailing `-` and `.` are trimmed, so the name is never hidden and never
/// reads as an option. The result is cut to [`PATH_COMPONENT_MAX`] bytes on a char
/// boundary. `None` when nothing is left. The same input always gives the same output.
pub fn path_component(value: &str) -> Option<String> {
    use unicode_normalization::UnicodeNormalization;

    let mut out = String::with_capacity(value.len().min(PATH_COMPONENT_MAX + 4));
    for c in value.nfc() {
        let keep = c.is_alphanumeric() || matches!(c, '.' | '_');
        if keep {
            out.push(c);
        } else if !out.ends_with('-') {
            // `-` itself and everything not kept: one `-` per run.
            out.push('-');
        }
    }
    let trimmed = out.trim_matches(['-', '.']);
    let mut end = trimmed.len().min(PATH_COMPONENT_MAX);
    while !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    // A cut can leave a trailing `-` or `.`.
    let c = trimmed[..end].trim_end_matches(['-', '.']);
    (!c.is_empty()).then(|| c.to_owned())
}

/// `raw` with a leading `~` or `~/` replaced by `home`.
fn expand_home(raw: &str, home: &Path) -> PathBuf {
    match raw.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            home.join(rest.trim_start_matches('/'))
        }
        _ => PathBuf::from(raw),
    }
}

impl PathTemplate {
    /// The template as written.
    pub fn as_str(&self) -> &str {
        &self.raw
    }

    /// The path for `vars`, with `~` expanded against `home`. Each value becomes one
    /// directory name ([`path_component`]), so the branch `feat/x` renders `feat-x`.
    /// A value with nothing usable in it (empty, `.`, `..`, only punctuation) is an
    /// error: it would leave the template's root.
    pub fn render(&self, vars: &Vars<'_>, home: &Path) -> Result<PathBuf, TemplateError> {
        Ok(expand_home(&self.render_text(vars)?, home))
    }

    /// The values that render `path`, or `None` when the template cannot produce it.
    /// Each placeholder matches one directory name that [`path_component`] would produce
    /// unchanged (so not a hidden or oddly spelled one), and a
    /// placeholder used twice must match the same value both times.
    pub fn capture(&self, path: &Path, home: &Path) -> Option<Captured> {
        // Expand `~` in the literal prefix only, by rendering the template's first
        // literal; placeholders never hold a `~` of their own.
        let mut segs = self.segs.clone();
        if let Some(Seg::Lit(first)) = segs.first_mut() {
            *first = expand_home(first, home).to_str()?.to_owned();
        }
        let path = path.to_str()?;
        let mut caps = Captured::default();
        capture(&segs, path, &mut caps).then_some(caps)
    }

    /// Whether the template uses `{ticket}`.
    pub fn has_ticket(&self) -> bool {
        self.segs.contains(&Seg::Var(Var::Ticket))
    }

    /// The template rendered as plain text, no `~` expansion: each value becomes one
    /// [`path_component`], as in [`PathTemplate::render`].
    fn render_text(&self, vars: &Vars<'_>) -> Result<String, TemplateError> {
        let mut out = String::new();
        for s in &self.segs {
            match s {
                Seg::Lit(l) => out.push_str(l),
                Seg::Var(v) => {
                    let raw = vars.get(*v);
                    let c = path_component(raw)
                        .ok_or_else(|| TemplateError::BadValue(v.name(), raw.to_owned()))?;
                    out.push_str(&c);
                }
            }
        }
        Ok(out)
    }

    /// [`PathTemplate::capture`] of plain text, no `~` expansion.
    fn capture_text(&self, text: &str) -> Option<Captured> {
        let mut caps = Captured::default();
        capture(&self.segs, text, &mut caps).then_some(caps)
    }
}

/// The `worktree.branch` template: placeholders as in [`PathTemplate`], rendered into
/// a branch name. Each value is one [`path_component`] (so `{ticket}` is the id
/// unchanged), and the whole goes through [`crate::names::sanitize_branch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchTemplate(PathTemplate);

impl FromStr for BranchTemplate {
    type Err = TemplateError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        raw.parse().map(Self)
    }
}

impl fmt::Display for BranchTemplate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A branch template that rendered no valid branch.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BranchTemplateError {
    /// A value with nothing usable in it.
    #[error(transparent)]
    Value(#[from] TemplateError),
    /// Nothing usable was left as a branch name.
    #[error(transparent)]
    Branch(#[from] crate::names::BranchError),
}

impl BranchTemplate {
    /// The template as written.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// Whether the template uses `{ticket}`.
    pub fn has_ticket(&self) -> bool {
        self.0.has_ticket()
    }

    /// The branch for `vars`, made valid by [`crate::names::sanitize_branch`].
    pub fn render(&self, vars: &Vars<'_>) -> Result<String, BranchTemplateError> {
        let text = self.0.render_text(vars)?;
        Ok(crate::names::sanitize_branch(&text)?)
    }

    /// The values that render `branch`, or `None` when the template cannot produce it.
    pub fn capture(&self, branch: &str) -> Option<Captured> {
        self.0.capture_text(branch)
    }
}

impl Serialize for BranchTemplate {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for BranchTemplate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        PathTemplate::deserialize(deserializer).map(Self)
    }
}

impl JsonSchema for BranchTemplate {
    fn schema_name() -> Cow<'static, str> {
        "BranchTemplate".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "A branch name with the placeholders {feature}, {repo}, {branch}, {host} and {ticket}, for example feat/{ticket}. The result is made a valid branch name.",
            "type": "string",
            "minLength": 1
        })
    }
}

fn capture(segs: &[Seg], s: &str, caps: &mut Captured) -> bool {
    let Some((first, rest)) = segs.split_first() else {
        return s.is_empty();
    };
    match first {
        Seg::Lit(l) => s
            .strip_prefix(l.as_str())
            .is_some_and(|t| capture(rest, t, caps)),
        Seg::Var(v) => {
            // Every non-empty prefix of `s` that stays inside one directory name.
            let ends = s.char_indices().skip(1).map(|(i, _)| i).chain([s.len()]);
            for i in ends.filter(|&i| i > 0) {
                let head = &s[..i];
                if head.contains('/') {
                    break;
                }
                // A component `path_component` would not produce is not a match.
                if path_component(head).as_deref() != Some(head) {
                    continue;
                }
                let before = caps.slot(*v).clone();
                if before.as_deref().is_some_and(|b| b != head) {
                    continue;
                }
                *caps.slot(*v) = Some(head.to_owned());
                if capture(rest, &s[i..], caps) {
                    return true;
                }
                *caps.slot(*v) = before;
            }
            false
        }
    }
}

impl Serialize for PathTemplate {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.raw)
    }
}

impl<'de> Deserialize<'de> for PathTemplate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

impl JsonSchema for PathTemplate {
    fn schema_name() -> Cow<'static, str> {
        "PathTemplate".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "A path with the placeholders {feature}, {repo}, {branch}, {host} and {ticket}. A leading ~ is the home directory.",
            "type": "string",
            "minLength": 1,
            "default": DEFAULT_PATH_TEMPLATE
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(raw: &str) -> PathTemplate {
        raw.parse().expect("valid template")
    }

    const HOME: &str = "/home/user";

    fn vars() -> Vars<'static> {
        Vars {
            feature: "api-refactor",
            repo: "api",
            branch: "feat/api-refactor",
            host: "my-host",
            ticket: "ABC-123",
        }
    }

    #[test]
    fn default_is_valid_and_renders_feature_then_repo() {
        let d = PathTemplate::default();
        assert_eq!(d.as_str(), DEFAULT_PATH_TEMPLATE);
        assert_eq!(d, t(DEFAULT_PATH_TEMPLATE));
        assert_eq!(
            d.render(&vars(), Path::new(HOME)).expect("render"),
            PathBuf::from("/home/user/worktrees/api-refactor/api")
        );
    }

    #[test]
    fn several_repos_of_one_feature_share_its_directory() {
        let d = PathTemplate::default();
        let home = Path::new(HOME);
        let api = d.render(&vars(), home).expect("render");
        let web = d
            .render(
                &Vars {
                    repo: "web",
                    ..vars()
                },
                home,
            )
            .expect("render");
        assert_eq!(api.parent(), web.parent());
        assert_ne!(api, web);
    }

    #[test]
    fn every_placeholder_renders_and_branch_slashes_flatten() {
        let tpl = t("/srv/{host}/{repo}@{branch}/{feature}");
        assert_eq!(
            tpl.render(&vars(), Path::new(HOME)).expect("render"),
            PathBuf::from("/srv/my-host/api@feat-api-refactor/api-refactor")
        );
    }

    #[test]
    fn bad_templates_are_errors() {
        assert!(matches!(
            "~/w/{nope}".parse::<PathTemplate>(),
            Err(TemplateError::Unknown(n, _)) if n == "nope"
        ));
        assert!(matches!(
            "~/w/{repo".parse::<PathTemplate>(),
            Err(TemplateError::Unbalanced(_))
        ));
        assert!(matches!(
            "~/w/repo}".parse::<PathTemplate>(),
            Err(TemplateError::Unbalanced(_))
        ));
        assert!(matches!(
            "~/w/{{repo}".parse::<PathTemplate>(),
            Err(TemplateError::Unbalanced(_))
        ));
        assert_eq!("  ".parse::<PathTemplate>(), Err(TemplateError::Empty));
    }

    #[test]
    fn capture_runs_the_template_backwards() {
        let d = PathTemplate::default();
        let home = Path::new(HOME);
        let caps = d
            .capture(Path::new("/home/user/worktrees/api-refactor/api"), home)
            .expect("matches");
        assert_eq!(caps.feature.as_deref(), Some("api-refactor"));
        assert_eq!(caps.repo.as_deref(), Some("api"));
        assert_eq!(caps.branch, None);
        assert_eq!(d.capture(Path::new("/elsewhere/api"), home), None);
        assert_eq!(
            d.capture(Path::new("/home/user/worktrees/a/b/c"), home),
            None,
            "a placeholder is one directory name"
        );
    }

    #[test]
    fn capture_splits_placeholders_inside_one_component() {
        let tpl = t("/w/{repo}-{feature}");
        let caps = tpl
            .capture(Path::new("/w/api-big-change"), Path::new(HOME))
            .expect("matches");
        assert_eq!(caps.repo.as_deref(), Some("api"));
        assert_eq!(caps.feature.as_deref(), Some("big-change"));
    }

    #[test]
    fn a_repeated_placeholder_must_match_the_same_value() {
        let tpl = t("/w/{repo}/{repo}-x");
        let home = Path::new(HOME);
        assert!(tpl.capture(Path::new("/w/api/api-x"), home).is_some());
        assert_eq!(tpl.capture(Path::new("/w/api/web-x"), home), None);
    }

    #[test]
    fn render_then_capture_round_trips() {
        let tpl = t("~/wt/{feature}/{host}/{repo}");
        let home = Path::new(HOME);
        let path = tpl.render(&vars(), home).expect("render");
        let caps = tpl.capture(&path, home).expect("round trip");
        assert_eq!(caps.feature.as_deref(), Some("api-refactor"));
        assert_eq!(caps.host.as_deref(), Some("my-host"));
        assert_eq!(caps.repo.as_deref(), Some("api"));
    }

    #[test]
    fn dot_values_never_leave_the_root() {
        let d = PathTemplate::default();
        let home = Path::new(HOME);
        for bad in ["..", ".", ""] {
            let err = d
                .render(
                    &Vars {
                        feature: bad,
                        ..vars()
                    },
                    home,
                )
                .expect_err("rejected");
            assert_eq!(err, TemplateError::BadValue("feature", bad.to_owned()));
            assert!(
                d.render(
                    &Vars {
                        repo: bad,
                        ..vars()
                    },
                    home
                )
                .is_err(),
                "repo {bad:?}"
            );
        }
        assert!(err_text().contains("not a directory name"));
        // Flattened slashes cannot smuggle a `..` in either.
        let p = d
            .render(
                &Vars {
                    feature: "a/..",
                    ..vars()
                },
                home,
            )
            .expect("one name");
        assert_eq!(p, PathBuf::from("/home/user/worktrees/a/api"));
        assert_eq!(path_component("../x").as_deref(), Some("x"));
        // Nor does capture name `..` a feature.
        assert_eq!(
            d.capture(Path::new("/home/user/worktrees/../api"), home),
            None
        );
    }

    #[test]
    fn path_component_table() {
        let long = "x".repeat(300);
        let cut = "é".repeat(100); // 2 bytes each
        let table: &[(&str, Option<&str>)] = &[
            ("api", Some("api")),
            ("feat/x", Some("feat-x")),
            ("my feature", Some("my-feature")),
            ("a  \t b", Some("a-b")),
            ("../x", Some("x")),
            ("..", None),
            (".", None),
            ("", None),
            ("---", None),
            ("-rf", Some("rf")),
            (".git", Some("git")),
            ("a..b", Some("a..b")),
            ("x.lock", Some("x.lock")),
            ("@{u}", Some("u")),
            ("new\nline", Some("new-line")),
            ("$(id)", Some("id")),
            ("`id`", Some("id")),
            ("~/x", Some("x")),
            ("a:b*c?d[e]f", Some("a-b-c-d-e-f")),
            ("it's \"q\"", Some("it-s-q")),
            ("a_b.c-d", Some("a_b.c-d")),
            ("go\u{1f680}now", Some("go-now")),
            ("日本語", Some("日本語")),
            ("trail.", Some("trail")),
            // NFD `e` + combining acute becomes NFC `é`.
            ("cafe\u{301}", Some("caf\u{e9}")),
        ];
        for (raw, want) in table {
            assert_eq!(path_component(raw).as_deref(), *want, "{raw:?}");
        }
        assert_eq!(path_component(&long).map(|c| c.len()), Some(64));
        let c = path_component(&cut).expect("kept");
        assert_eq!(c.len(), 64, "cut on a char boundary");
        assert!(c.chars().all(|ch| ch == 'é'));
        // A cut that lands on a separator does not leave it behind.
        let edge = format!("{}-tail", "a".repeat(63));
        assert_eq!(path_component(&edge), Some("a".repeat(63)));
    }

    #[test]
    fn path_component_is_deterministic_and_idempotent() {
        for raw in ["a b/c", "cafe\u{301}", "--x--", &"é.".repeat(50)] {
            let once = path_component(raw).expect("kept");
            assert_eq!(path_component(raw).as_deref(), Some(once.as_str()));
            assert_eq!(
                path_component(&once).as_deref(),
                Some(once.as_str()),
                "{raw:?}"
            );
        }
    }

    #[test]
    fn render_rewrites_hostile_values_and_rejects_empty_ones() {
        let d = PathTemplate::default();
        let home = Path::new(HOME);
        let p = d
            .render(
                &Vars {
                    feature: "my thing/../x",
                    ..vars()
                },
                home,
            )
            .expect("rewritten");
        assert_eq!(p, PathBuf::from("/home/user/worktrees/my-thing-..-x/api"));
        for bad in ["...", "///", "~", "$()"] {
            let err = d
                .render(
                    &Vars {
                        feature: bad,
                        ..vars()
                    },
                    home,
                )
                .expect_err("nothing usable");
            assert_eq!(err, TemplateError::BadValue("feature", bad.to_owned()));
            let text = err.to_string();
            assert!(text.contains("feature") && text.contains(bad), "{text}");
        }
    }

    #[test]
    fn capture_only_matches_what_render_would_produce() {
        let d = PathTemplate::default();
        let home = Path::new(HOME);
        for odd in [
            "/home/user/worktrees/my feature/api",
            "/home/user/worktrees/.hidden/api",
            "/home/user/worktrees/-rf/api",
            "/home/user/worktrees/a--b/api",
            "/home/user/worktrees/trail-/api",
        ] {
            assert_eq!(d.capture(Path::new(odd), home), None, "{odd}");
        }
        let long = format!("/home/user/worktrees/{}/api", "x".repeat(65));
        assert_eq!(d.capture(Path::new(&long), home), None);
    }

    /// Every valid ticket id round-trips through `{ticket}` in a path template and
    /// in a branch template, including the longest ids and ids ending in `_`.
    #[test]
    fn a_ticket_placeholder_round_trips_through_render_and_capture() {
        let home = Path::new(HOME);
        let path = t("~/wt/{ticket}/{repo}");
        let branch: BranchTemplate = "feat/{ticket}".parse().expect("valid");
        assert!(path.has_ticket() && branch.has_ticket());
        assert!(!PathTemplate::default().has_ticket());
        let longest = "A".repeat(crate::names::TICKET_ID_MAX);
        let mut ids = vec![
            "ABC-123",
            "proj_9.v2",
            "7",
            "x_",
            "a.-b",
            "a.lockb",
            longest.as_str(),
        ];
        let edge = format!("{}.9", "b".repeat(crate::names::TICKET_ID_MAX - 2));
        ids.push(&edge);
        for id in ids {
            let ticket = crate::names::TicketId::new(id).expect("valid");
            let vars = Vars {
                ticket: ticket.as_str(),
                ..vars()
            };
            let p = path.render(&vars, home).expect("render");
            let caps = path.capture(&p, home).expect("capture");
            assert_eq!(caps.ticket.as_deref(), Some(id), "path {id:?}");
            assert_eq!(caps.repo.as_deref(), Some("api"));
            let b = branch.render(&vars).expect("branch");
            assert_eq!(b, format!("feat/{id}"));
            let caps = branch.capture(&b).expect("capture branch");
            assert_eq!(caps.ticket.as_deref(), Some(id), "branch {id:?}");
        }
    }

    #[test]
    fn a_branch_template_is_sanitized_and_captures_only_its_shape() {
        let b: BranchTemplate = "feat/{feature}".parse().expect("valid");
        let got = b
            .render(&Vars {
                feature: "my thing",
                ..vars()
            })
            .expect("rendered");
        assert_eq!(got, "feat/my-thing");
        assert!(crate::names::branch_name(&got).is_ok());
        assert!(b.capture("fix/x").is_none());
        assert!(b.capture("feat/a/b").is_none(), "one component per value");
        assert!(matches!(
            b.render(&Vars {
                feature: "..",
                ..vars()
            }),
            Err(BranchTemplateError::Value(_))
        ));
        assert!("feat/{nope}".parse::<BranchTemplate>().is_err());
    }

    #[test]
    fn ticket_must_be_a_whole_component() {
        for ok in [
            "~/wt/{ticket}/{repo}",
            "/w/{repo}/{ticket}",
            "{ticket}/x",
            "{ticket}",
        ] {
            assert!(ok.parse::<PathTemplate>().is_ok(), "{ok}");
        }
        for bad in [
            "~/wt/{repo}-{ticket}",
            "~/wt/{ticket}-{repo}",
            "~/wt/t{ticket}/x",
            "~/wt/{ticket}.d",
            "~/wt/{feature}{ticket}",
        ] {
            assert!(
                matches!(
                    bad.parse::<PathTemplate>(),
                    Err(TemplateError::TicketNotAlone(_))
                ),
                "{bad}"
            );
        }
        assert!("feat/{ticket}".parse::<BranchTemplate>().is_ok());
        let e = "feat/{ticket}-wip"
            .parse::<BranchTemplate>()
            .expect_err("shared");
        assert!(
            e.to_string()
                .contains("whole directory name or branch component"),
            "{e}"
        );
    }

    fn err_text() -> String {
        TemplateError::BadValue("feature", "..".to_owned()).to_string()
    }
}
