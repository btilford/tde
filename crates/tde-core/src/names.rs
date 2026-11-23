//! Names that come from outside and end up in a path, a git ref or an argument.
//!
//! Three rule sets, each with its own policy on bad input:
//!
//! | Name | Function | Bad input |
//! | --- | --- | --- |
//! | A placeholder value in `worktree.path` | [`crate::worktree::path_component`] | rewritten |
//! | A branch from a template | [`sanitize_branch`] | rewritten |
//! | A branch given by the user (`--branch`) | [`branch_name`] | rejected, with git's reason |
//! | A ticket id | [`TicketId`] | rejected |

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Why a string is not a branch name. The texts follow git's own reasons from
/// `git check-ref-format`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BranchError {
    /// Nothing there.
    #[error("branch name is empty")]
    Empty,
    /// `@` alone, which git reserves for `HEAD`.
    #[error("`@` is not a branch name")]
    At,
    /// `HEAD`, which `git branch` refuses.
    #[error("`HEAD` is not a branch name")]
    Head,
    /// A leading `-` would read as an option.
    #[error("branch name `{0}` cannot start with `-`")]
    LeadingDash(String),
    /// A leading or trailing `/`, or `//`.
    #[error("branch name `{0}` has an empty path component (leading, trailing or doubled `/`)")]
    EmptyComponent(String),
    /// A component that starts with `.`.
    #[error("branch name `{0}` has a component starting with `.`")]
    HiddenComponent(String),
    /// A component that ends with `.lock`.
    #[error("branch name `{0}` has a component ending with `.lock`")]
    LockSuffix(String),
    /// A name that ends with `.`.
    #[error("branch name `{0}` cannot end with `.`")]
    TrailingDot(String),
    /// `..`.
    #[error("branch name `{0}` cannot contain `..`")]
    DoubleDot(String),
    /// `@{`.
    #[error("branch name `{0}` cannot contain `@{{`")]
    AtBrace(String),
    /// A character git refuses: space, control, `~^:?*[\`.
    #[error("branch name `{name}` cannot contain {what}")]
    BadChar {
        /// The name as given.
        name: String,
        /// The offending character, shown.
        what: String,
    },
}

fn bad_char(name: &str, c: char) -> BranchError {
    let what = if c.is_control() || c == ' ' {
        format!("a space or control character ({:?})", c)
    } else {
        format!("`{c}`")
    };
    BranchError::BadChar {
        name: name.to_owned(),
        what,
    }
}

/// Stricter than git, which accepts Unicode whitespace (NBSP, U+2003) and C1 controls
/// (U+0085) in a branch name: those are refused here too, since they are invisible.
fn is_bad_branch_char(c: char) -> bool {
    c.is_control() || c.is_whitespace() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
}

/// `name` when it is a valid branch name by the rules of
/// `git check-ref-format --branch`, else the reason it is not. Never rewrites.
pub fn branch_name(name: &str) -> Result<String, BranchError> {
    if name.is_empty() {
        return Err(BranchError::Empty);
    }
    if name == "@" {
        return Err(BranchError::At);
    }
    if name == "HEAD" {
        return Err(BranchError::Head);
    }
    if name.starts_with('-') {
        return Err(BranchError::LeadingDash(name.to_owned()));
    }
    if let Some(c) = name.chars().find(|&c| is_bad_branch_char(c)) {
        return Err(bad_char(name, c));
    }
    if name.contains("..") {
        return Err(BranchError::DoubleDot(name.to_owned()));
    }
    if name.contains("@{") {
        return Err(BranchError::AtBrace(name.to_owned()));
    }
    if name.ends_with('.') {
        return Err(BranchError::TrailingDot(name.to_owned()));
    }
    for comp in name.split('/') {
        if comp.is_empty() {
            return Err(BranchError::EmptyComponent(name.to_owned()));
        }
        if comp.starts_with('.') {
            return Err(BranchError::HiddenComponent(name.to_owned()));
        }
        if comp.ends_with(".lock") {
            return Err(BranchError::LockSuffix(name.to_owned()));
        }
    }
    Ok(name.to_owned())
}

/// A branch name built from a template: bad characters become `-`, `/` stays a
/// separator. Each `/`-separated component loses leading `.` and `-`, a trailing `.`
/// or `.lock`, and `..` shrinks to `.`; empty components are dropped. Fails only when
/// nothing usable is left (empty, `@` or `HEAD`).
pub fn sanitize_branch(raw: &str) -> Result<String, BranchError> {
    let mapped: String = raw
        .chars()
        .map(|c| if is_bad_branch_char(c) { '-' } else { c })
        .collect::<String>()
        .replace("@{", "@-");
    let mut parts: Vec<String> = Vec::new();
    for comp in mapped.split('/') {
        let mut c = comp.to_owned();
        while c.contains("..") {
            c = c.replace("..", ".");
        }
        loop {
            let t = c
                .trim_start_matches(['.', '-'])
                .trim_end_matches('.')
                .trim_end_matches(".lock");
            if t.len() == c.len() {
                break;
            }
            c = t.to_owned();
        }
        if !c.is_empty() {
            parts.push(c);
        }
    }
    branch_name(&parts.join("/"))
}

/// The longest ticket id, in bytes: the longest directory name a path placeholder
/// renders ([`crate::worktree::PATH_COMPONENT_MAX`]), so an id fits `{ticket}` whole.
pub const TICKET_ID_MAX: usize = crate::worktree::PATH_COMPONENT_MAX;

/// Why a string is not a ticket id.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TicketIdError {
    /// Nothing there.
    #[error("ticket id is empty")]
    Empty,
    /// Longer than [`TICKET_ID_MAX`].
    #[error("ticket id is {0} bytes, the limit is {TICKET_ID_MAX}")]
    TooLong(usize),
    /// The first character is not a letter or digit.
    #[error("ticket id {0:?} must start with a letter or digit")]
    BadStart(String),
    /// A character outside `[A-Za-z0-9._-]`.
    #[error("ticket id {0:?} may only contain letters, digits, `.`, `_` and `-`")]
    BadChar(String),
    /// The last character is `-` or `.`.
    #[error("ticket id {0:?} cannot end with `-` or `.`")]
    BadEnd(String),
    /// `--`, which a path placeholder would shorten to `-`.
    #[error("ticket id {0:?} cannot contain `--`")]
    DoubleDash(String),
    /// `..` or a `.lock` ending, which a branch name cannot hold.
    #[error("ticket id {0:?} cannot contain `..` or end with `.lock`")]
    NotABranchPart(String),
}

/// A ticket id, validated: ASCII letters, digits, `.`, `_` and `-`, at most
/// [`TICKET_ID_MAX`] (64) bytes, starting with a letter or digit, not ending with `-`
/// or `.` or `.lock`, and with no `--` or `..`. No whitespace, no shell or path characters, so it is safe
/// as one argv element and as part of a path. An invalid id is an error; it is never
/// rewritten.
///
/// The length, end and `--` rules make every id a fixed point of
/// [`crate::worktree::path_component`], and the `..` and `.lock` rules one of
/// [`sanitize_branch`]: a `{ticket}` placeholder renders the id unchanged in a path or
/// a branch, and `capture` gives it back.
///
/// Ids from a source command, a regex capture, a template capture or the CLI all go
/// through this type.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TicketId(String);

impl TicketId {
    /// Validate `raw`.
    pub fn new(raw: &str) -> Result<Self, TicketIdError> {
        if raw.is_empty() {
            return Err(TicketIdError::Empty);
        }
        if raw.len() > TICKET_ID_MAX {
            return Err(TicketIdError::TooLong(raw.len()));
        }
        if !raw.starts_with(|c: char| c.is_ascii_alphanumeric()) {
            return Err(TicketIdError::BadStart(raw.to_owned()));
        }
        if !raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            return Err(TicketIdError::BadChar(raw.to_owned()));
        }
        if raw.ends_with(['-', '.']) {
            return Err(TicketIdError::BadEnd(raw.to_owned()));
        }
        if raw.contains("--") {
            return Err(TicketIdError::DoubleDash(raw.to_owned()));
        }
        if raw.contains("..") || raw.ends_with(".lock") {
            return Err(TicketIdError::NotABranchPart(raw.to_owned()));
        }
        Ok(Self(raw.to_owned()))
    }

    /// The id.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for TicketId {
    type Err = TicketIdError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl AsRef<str> for TicketId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TicketId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for TicketId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for TicketId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::new(&s).map_err(serde::de::Error::custom)
    }
}

/// [`TicketId`]'s rules as an ECMA-262 regex, for the published schema. The
/// lookaheads refuse `--`, `..` and a `.lock` ending, as [`TicketId::new`] does.
pub const TICKET_ID_PATTERN: &str =
    r"^(?!.*--)(?!.*\.\.)(?!.*\.lock$)[A-Za-z0-9](?:[A-Za-z0-9._-]*[A-Za-z0-9_])?$";

impl schemars::JsonSchema for TicketId {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "TicketId".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "description": "A ticket id: ASCII letters, digits, `.`, `_` and `-`, starting with a letter or digit, not ending with `-`, `.` or `.lock`, with no `--` or `..`.",
            "type": "string",
            "minLength": 1,
            "maxLength": TICKET_ID_MAX,
            "pattern": TICKET_ID_PATTERN
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::path_component;
    use std::process::{Command, Stdio};

    /// `Some(accepted)` from real git, `None` when git is missing (and
    /// `TDE_REQUIRE_GIT` is unset).
    fn git_accepts(name: &str) -> Option<bool> {
        match Command::new("git")
            .args(["check-ref-format", "--branch", name])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
        {
            Ok(s) => Some(s.success()),
            Err(_) => {
                assert!(
                    std::env::var_os("TDE_REQUIRE_GIT").is_none(),
                    "TDE_REQUIRE_GIT is set but git is not installed"
                );
                None
            }
        }
    }

    const HOSTILE: &[&str] = &[
        "",
        "main",
        "feat/x",
        "feat/x-y_z.1",
        "my branch",
        "../x",
        "a/../x",
        "-rf",
        ".git",
        "a/.b",
        "a..b",
        "x.lock",
        "a.lock/b",
        "a/",
        "/a",
        "a//b",
        "a.",
        "@",
        "@{u}",
        "a@{u}",
        "a@b",
        "new\nline",
        "tab\there",
        "$(id)",
        "a~b",
        "a^b",
        "a:b",
        "a?b",
        "a*b",
        "a[b",
        "a\\b",
        "a\u{7f}b",
        "emoji-\u{1f680}",
        "caf\u{e9}",
        "cafe\u{301}",
        "{x}",
        "a{b",
        "HEAD",
    ];

    /// Names git accepts but tde refuses on purpose: invisible Unicode whitespace and
    /// C1 controls. The one documented exception to `branch_rules_agree_with_git`.
    const STRICTER_THAN_GIT: &[&str] = &["a\u{a0}b", "a\u{2003}b", "a\u{85}b"];

    #[test]
    fn branch_rules_agree_with_git() {
        for name in HOSTILE {
            // `--branch` expands `@` and `@{-1}` to the current branch; we reject both.
            if name.contains("@{") || *name == "@" {
                assert!(branch_name(name).is_err(), "{name:?}");
                continue;
            }
            let Some(git) = git_accepts(name) else {
                return;
            };
            assert_eq!(
                branch_name(name).is_ok(),
                git,
                "{name:?}: tde and git disagree (git accepts: {git})"
            );
        }
    }

    #[test]
    fn branch_rules_are_stricter_than_git_for_unicode_whitespace() {
        for name in STRICTER_THAN_GIT {
            assert!(branch_name(name).is_err(), "{name:?}");
            // Rewritten, not refused, when built from a template.
            let fixed = sanitize_branch(name).expect("rewritten");
            assert_eq!(fixed, "a-b", "{name:?}");
            if let Some(git) = git_accepts(name) {
                assert!(git, "{name:?}: git now refuses it; drop the exception");
            }
        }
    }

    #[test]
    fn branch_name_gives_a_reason_and_never_rewrites() {
        assert_eq!(branch_name("feat/x"), Ok("feat/x".to_owned()));
        assert_eq!(branch_name(""), Err(BranchError::Empty));
        assert_eq!(branch_name("@"), Err(BranchError::At));
        assert!(matches!(
            branch_name("-rf"),
            Err(BranchError::LeadingDash(_))
        ));
        assert!(matches!(
            branch_name("a..b"),
            Err(BranchError::DoubleDot(_))
        ));
        assert!(matches!(branch_name("a@{u}"), Err(BranchError::AtBrace(_))));
        assert!(matches!(
            branch_name("x.lock"),
            Err(BranchError::LockSuffix(_))
        ));
        assert!(matches!(
            branch_name("a."),
            Err(BranchError::TrailingDot(_))
        ));
        assert!(matches!(
            branch_name("a//b"),
            Err(BranchError::EmptyComponent(_))
        ));
        assert!(matches!(
            branch_name("a/"),
            Err(BranchError::EmptyComponent(_))
        ));
        assert!(matches!(
            branch_name("a/.b"),
            Err(BranchError::HiddenComponent(_))
        ));
        let e = branch_name("my branch").expect_err("space");
        assert!(e.to_string().contains("space or control"), "{e}");
        assert!(matches!(
            branch_name("a\nb"),
            Err(BranchError::BadChar { .. })
        ));
        assert!(matches!(
            branch_name("a~b"),
            Err(BranchError::BadChar { .. })
        ));
    }

    #[test]
    fn sanitized_branches_are_valid_and_keep_their_slashes() {
        let table = [
            ("feat/my thing", "feat/my-thing"),
            ("feat/x", "feat/x"),
            ("../x", "x"),
            ("a/../x", "a/x"),
            ("-rf", "rf"),
            (".git", "git"),
            ("a..b", "a.b"),
            ("x.lock", "x"),
            ("a.lock/b", "a/b"),
            ("a//b/", "a/b"),
            ("@{u}", "@-u}"),
            ("a\nb", "a-b"),
            ("$(id)", "$(id)"),
            ("a:b*c?d", "a-b-c-d"),
        ];
        for (raw, want) in table {
            let got = sanitize_branch(raw).unwrap_or_else(|e| panic!("{raw:?}: {e}"));
            assert_eq!(got, want, "{raw:?}");
            assert_eq!(branch_name(&got).as_deref(), Ok(want), "{raw:?} result");
            if let Some(git) = git_accepts(&got) {
                assert!(git, "git refuses {got:?} from {raw:?}");
            }
        }
        for raw in ["", "@", "HEAD", "...", "///", "-"] {
            assert!(sanitize_branch(raw).is_err(), "{raw:?}");
        }
        // Deterministic and idempotent.
        let once = sanitize_branch("feat/ x ..y.lock").expect("ok");
        assert_eq!(sanitize_branch(&once).as_deref(), Ok(once.as_str()));
    }

    #[test]
    fn ticket_ids_accept_only_the_safe_alphabet() {
        for ok in ["ABC-123", "a", "1", "PROJ_9.v2", "x_", "A.b-c_d", "a.-b"] {
            assert_eq!(TicketId::new(ok).expect(ok).as_str(), ok);
        }
        let longest = "a".repeat(TICKET_ID_MAX);
        assert!(TicketId::new(&longest).is_ok());
        let bad = [
            "",
            " ",
            "ABC 123",
            "../x",
            "-rf",
            ".git",
            "$(id)",
            "`id`",
            "a;b",
            "a/b",
            "a\\b",
            "new\nline",
            "emoji-\u{1f680}",
            "caf\u{e9}",
            "cafe\u{301}",
            "a\0b",
            "~",
            "x-",
            "x.",
            "a--b",
            "a..b",
            "x.lock",
        ];
        for b in bad {
            assert!(TicketId::new(b).is_err(), "{b:?}");
        }
        assert_eq!(
            TicketId::new(&"a".repeat(300)),
            Err(TicketIdError::TooLong(300))
        );
        assert_eq!(
            TicketId::new(&"a".repeat(TICKET_ID_MAX + 1)),
            Err(TicketIdError::TooLong(TICKET_ID_MAX + 1))
        );
        assert!(matches!(TicketId::new("x-"), Err(TicketIdError::BadEnd(_))));
        assert!(matches!(
            TicketId::new("a--b"),
            Err(TicketIdError::DoubleDash(_))
        ));
        assert_eq!(TicketId::new(""), Err(TicketIdError::Empty));
        assert!(matches!(
            TicketId::new("-rf"),
            Err(TicketIdError::BadStart(_))
        ));
        assert!("ABC-1".parse::<TicketId>().is_ok());
    }

    #[test]
    fn ticket_ids_validate_when_deserialized() {
        let ok: TicketId = serde_json::from_str("\"ABC-1\"").expect("ok");
        assert_eq!(serde_json::to_string(&ok).expect("ser"), "\"ABC-1\"");
        assert!(serde_json::from_str::<TicketId>("\"a b\"").is_err());
    }

    #[test]
    fn a_ticket_id_is_a_path_component_up_to_its_cap() {
        for id in ["ABC-123", "proj_9.v2", "a", "9", "a.-b", "x_"] {
            assert_eq!(path_component(id).as_deref(), Some(id));
        }
        let longest = format!("{}9", "A-".repeat(TICKET_ID_MAX / 2 - 1)) + "z";
        assert_eq!(longest.len(), TICKET_ID_MAX);
        assert_eq!(path_component(&longest).as_deref(), Some(longest.as_str()));
    }

    /// Every valid id is unchanged by `path_component` and `sanitize_branch`, over an exhaustive sweep of
    /// short ids from a small alphabet plus the edge cases.
    #[test]
    fn every_valid_ticket_id_is_a_fixed_point_of_path_and_branch_rules() {
        let alphabet = ['a', 'Z', '0', '.', '_', '-'];
        let mut ids: Vec<String> = vec![String::new()];
        for _ in 0..4 {
            let next: Vec<String> = ids
                .iter()
                .flat_map(|p| alphabet.iter().map(move |c| format!("{p}{c}")))
                .collect();
            ids.extend(next);
            ids.dedup();
        }
        ids.push("a".repeat(TICKET_ID_MAX));
        ids.push(format!("{}.b", "a".repeat(TICKET_ID_MAX - 2)));
        let mut valid = 0;
        for id in &ids {
            if TicketId::new(id).is_ok() {
                valid += 1;
                assert_eq!(path_component(id).as_deref(), Some(id.as_str()), "{id:?}");
                let b = format!("feat/{id}");
                assert_eq!(sanitize_branch(&b).as_deref(), Ok(b.as_str()), "{id:?}");
            }
        }
        assert!(valid > 100, "{valid}");
    }
}
