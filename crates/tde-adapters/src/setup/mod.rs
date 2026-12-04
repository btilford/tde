//! `tde setup <agent>`: install tde's status hooks into an agent's own config by
//! merge, never overwrite (decision 25).
//!
//! Every function here is pure, file text in and file text out, so the merges are
//! tested on fixtures and never touch a real home directory. The CLI does the reading
//! and writing. A hook is tde's when its command runs `tde hook <agent> ...` (by any
//! path to a `tde` binary); everything else in the file is someone else's and is left
//! byte-for-byte where the format allows, and value-for-value always.

pub mod claude;
pub mod hermes;
pub mod json;
pub mod plugin;

/// A config file tde will not edit.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SetupError {
    /// The file does not parse.
    #[error("not valid {format}: {message}")]
    Parse {
        /// JSON or YAML.
        format: &'static str,
        /// What is wrong.
        message: String,
    },
    /// The file parses, but its shape is not one tde can merge into safely.
    #[error("{0}")]
    Shape(String),
}

/// The words of a command line, honouring single and double quotes (no escapes
/// beyond `\"` in double quotes). Enough to recognise tde's own commands.
fn words(cmd: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    let mut chars = cmd.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some('"'), '\\') if chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '\\') => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            (None, '\'' | '"') => {
                quote = Some(c);
                started = true;
            }
            (None, c) if c.is_whitespace() => {
                if started || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                started = false;
            }
            (None, c) => cur.push(c),
        }
    }
    if started || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Whether `cmd` is a tde hook for `agent`: `<path>/tde hook <agent> ...`.
pub fn is_tde_hook(cmd: &str, agent: &str) -> bool {
    let w = words(cmd);
    let Some(program) = w.first() else {
        return false;
    };
    let base = program.rsplit(['/', '\\']).next().unwrap_or(program);
    matches!(base, "tde" | "tde.exe")
        && w.get(1).map(String::as_str) == Some("hook")
        && w.get(2).map(String::as_str) == Some(agent)
}

/// `bin` quoted for a POSIX shell when it needs it.
pub fn shell_quote(bin: &str) -> String {
    let plain = !bin.is_empty()
        && bin
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+:~@%=,".contains(c));
    if plain {
        bin.to_owned()
    } else {
        format!("'{}'", bin.replace('\'', r"'\''"))
    }
}

/// The hook command tde installs: `<bin> hook <agent> <event>`.
pub fn hook_command(bin: &str, agent: &str, event: &str) -> String {
    format!("{} hook {agent} {event}", shell_quote(bin))
}

/// What `--status` reports for one agent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// Events with a tde hook.
    pub installed: Vec<String>,
    /// Events tde wants and has no hook for.
    pub missing: Vec<String>,
    /// Hooks that belong to other tools, left alone.
    pub others: usize,
    /// The tde commands tde's hooks run (`tde`, or a full path), each once.
    pub programs: Vec<String>,
}

/// The program a tde hook command runs: its first word, unquoted.
pub fn hook_program(cmd: &str) -> Option<String> {
    words(cmd).into_iter().next()
}

impl Report {
    /// Every wanted event has a hook.
    pub fn complete(&self) -> bool {
        self.missing.is_empty() && !self.installed.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_tde_hooks_by_any_path() {
        assert!(is_tde_hook("tde hook claude Stop", "claude"));
        assert!(is_tde_hook(
            "/path/to/bin/tde hook hermes on_session_end",
            "hermes"
        ));
        assert!(is_tde_hook(
            "'/path with space/tde' hook claude Stop",
            "claude"
        ));
        assert!(!is_tde_hook("tde hook claude Stop", "hermes"));
        assert!(!is_tde_hook("atuin hook claude", "claude"));
        assert!(!is_tde_hook(
            "/path/to/tde-other hook claude Stop",
            "claude"
        ));
        assert!(!is_tde_hook("", "claude"));
    }

    #[test]
    fn quotes_only_when_needed() {
        assert_eq!(shell_quote("tde"), "tde");
        assert_eq!(shell_quote("/path/to/tde"), "/path/to/tde");
        assert_eq!(shell_quote("/path with/tde"), "'/path with/tde'");
        assert_eq!(
            hook_command("/a b/tde", "claude", "Stop"),
            "'/a b/tde' hook claude Stop"
        );
        assert!(is_tde_hook(&hook_command("/a 'b/tde", "x", "e"), "x"));
    }
}
