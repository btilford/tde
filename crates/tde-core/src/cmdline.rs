//! The command line's verbs (decision 22, P4): one table for the portal's `:`, the
//! nav's `:` and `tde cmd`, and the one parser they share.
//!
//! Every verb maps to a CLI verb ([`Verb::cli`]): `:send @agents:blocked "yes"` is
//! `tde send @agents:blocked yes`. A test in `tde-cli` walks the clap command tree
//! for each entry, so the table cannot name a command that does not exist.
//!
//! A line is `:verb rest`. The rest is read as words, with `"…"` and `'…'` quoting
//! (no escapes, no expansion: it is never handed to a shell). `:tmux …` passes its
//! words to tmux as argv, one word per argument.

use crate::State;

/// Where a verb can be typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Surface {
    /// The portal's `:`.
    Portal,
    /// The nav's `:`.
    Nav,
    /// `tde cmd`, and `prefix :` from any pane.
    Cmd,
    /// The context sidebar's `:`.
    Context,
}

/// What a verb takes after its name, for completion and for the parser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arg {
    /// Nothing.
    None,
    /// Free text, taken as typed.
    Text,
    /// Targets (`@…` words), then the text to send.
    TargetsText,
    /// Targets (`@…` words) only.
    Targets,
    /// One target (`@…`), then a new name.
    TargetName,
    /// A portal mode: `agents`, `sessions` …
    Mode,
    /// A nav lens: its name.
    Lens,
    /// A History grouping: `day`, `project` …
    Group,
    /// A History sort: `recent`, `started`, `name`.
    Sort,
    /// A tmux command, as argv.
    Tmux,
    /// A path, relative to the row's directory (`%`), `~/…` or `/…`.
    Path,
    /// One of your actions (`actions:`): its name.
    Action,
}

impl Arg {
    /// Whether the verb's words start with targets.
    pub const fn takes_targets(self) -> bool {
        matches!(self, Self::TargetsText | Self::Targets | Self::TargetName)
    }
}

/// The CLI verb a command maps to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cli {
    /// `tde <words…>`: subcommands, then long flags (`portal --mode`).
    Tde(&'static [&'static str]),
    /// tmux itself: `:tmux <cmd>` is `tmux <cmd>`, as argv.
    Tmux,
}

impl Cli {
    /// The command as it reads in the docs: `tde send`, `tde portal --mode`, `tmux`.
    pub fn shown(self) -> String {
        match self {
            Self::Tde(w) => format!("tde {}", w.join(" ")),
            Self::Tmux => "tmux".to_owned(),
        }
    }
}

/// One verb of the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verb {
    /// Its name: `:send`.
    pub name: &'static str,
    /// Other names it answers to: `:e` for `:edit`.
    pub aliases: &'static [&'static str],
    /// What it does, as completion shows it.
    pub about: &'static str,
    /// A line that uses it.
    pub example: &'static str,
    /// The CLI verb it maps to.
    pub cli: Cli,
    /// What it takes.
    pub arg: Arg,
    /// Where it can be typed.
    pub surfaces: &'static [Surface],
    /// It needs the sessions read first: it acts on a target, or on what the
    /// multiplexer is. A line drawn before they arrive (`tde cmd`) refuses it and
    /// says why, rather than run it on what is not known yet.
    pub waits: bool,
}

impl Verb {
    /// Whether `name` is this verb or one of its aliases.
    pub fn answers(&self, name: &str) -> bool {
        self.name == name || self.aliases.contains(&name)
    }

    /// Whether it can be typed on `surface`.
    pub fn on(&self, surface: Surface) -> bool {
        self.surfaces.contains(&surface)
    }
}

use Surface::{Cmd, Context, Nav, Portal};

/// Every verb, in the order completion lists them: the decision-22 verbs first.
pub const VERBS: &[Verb] = &[
    Verb {
        name: "send",
        aliases: &[],
        about: "send text to a target",
        example: ":send @agents:blocked \"yes\"",
        cli: Cli::Tde(&["send"]),
        arg: Arg::TargetsText,
        surfaces: &[Portal, Cmd],
        waits: true,
    },
    Verb {
        name: "new",
        aliases: &[],
        about: "start a session",
        example: ":new notes",
        cli: Cli::Tde(&["new"]),
        arg: Arg::Text,
        surfaces: &[Portal, Cmd],
        waits: false,
    },
    Verb {
        name: "kill",
        aliases: &[],
        about: "kill sessions",
        example: ":kill @sessions:notes",
        cli: Cli::Tde(&["kill"]),
        arg: Arg::Targets,
        surfaces: &[Portal, Cmd],
        waits: true,
    },
    Verb {
        name: "rename",
        aliases: &[],
        about: "rename a session",
        example: ":rename @notes journal",
        cli: Cli::Tde(&["rename"]),
        arg: Arg::TargetName,
        surfaces: &[Portal, Cmd],
        waits: true,
    },
    Verb {
        name: "switch",
        aliases: &[],
        about: "switch to a session or agent",
        example: ":switch @web",
        cli: Cli::Tde(&["switch"]),
        arg: Arg::Targets,
        surfaces: &[Portal, Cmd],
        waits: true,
    },
    Verb {
        name: "mode",
        aliases: &[],
        about: "show one kind of row",
        example: ":mode agents",
        cli: Cli::Tde(&["portal", "--mode"]),
        arg: Arg::Mode,
        surfaces: &[Portal, Cmd],
        waits: false,
    },
    Verb {
        name: "lens",
        aliases: &[],
        about: "group the nav by a lens",
        example: ":lens status",
        cli: Cli::Tde(&["nav", "--lens"]),
        arg: Arg::Lens,
        surfaces: &[Nav, Cmd],
        waits: false,
    },
    Verb {
        name: "cd",
        aliases: &[],
        about: "print a feature's worktree directory",
        example: ":cd api-v2",
        cli: Cli::Tde(&["cd"]),
        arg: Arg::Text,
        surfaces: &[Cmd],
        waits: false,
    },
    Verb {
        name: "yank",
        aliases: &[],
        about: "copy the targets' paths",
        example: ":yank @web",
        cli: Cli::Tde(&["yank"]),
        arg: Arg::Targets,
        surfaces: &[Portal, Cmd],
        waits: true,
    },
    Verb {
        name: "tmux",
        aliases: &[],
        about: "run a tmux command",
        example: ":tmux display-message hello",
        cli: Cli::Tmux,
        arg: Arg::Tmux,
        surfaces: &[Cmd],
        waits: false,
    },
    Verb {
        name: "keys",
        aliases: &[],
        about: "show every key",
        example: ":keys",
        cli: Cli::Tde(&["keys", "--menu"]),
        arg: Arg::None,
        surfaces: &[Portal, Nav, Cmd],
        waits: true,
    },
    Verb {
        name: "prune",
        aliases: &[],
        about: "close every leftover of a removed worktree (prune! without asking)",
        example: ":prune",
        cli: Cli::Tde(&["nav"]),
        arg: Arg::None,
        surfaces: &[Nav],
        waits: false,
    },
    Verb {
        name: "edit",
        aliases: &["e"],
        about: "open $EDITOR in the row's directory, or on a file in it",
        example: ":e Cargo.toml",
        cli: Cli::Tde(&["portal"]),
        arg: Arg::Path,
        surfaces: &[Portal],
        waits: false,
    },
    Verb {
        name: "bookmark",
        aliases: &[],
        about: "bookmark the row on a mark",
        example: ":bookmark",
        cli: Cli::Tde(&["bookmark"]),
        arg: Arg::None,
        surfaces: &[Portal],
        waits: false,
    },
    Verb {
        name: "project",
        aliases: &[],
        about: "switch to a conversation's project",
        example: ":project",
        cli: Cli::Tde(&["switch"]),
        arg: Arg::None,
        surfaces: &[Portal],
        waits: false,
    },
    Verb {
        name: "copy-id",
        aliases: &[],
        about: "copy a conversation's id",
        example: ":copy-id",
        cli: Cli::Tde(&["conversation", "show"]),
        arg: Arg::None,
        surfaces: &[Portal],
        waits: false,
    },
    Verb {
        name: "copy-resume",
        aliases: &[],
        about: "copy a conversation's resume command",
        example: ":copy-resume",
        cli: Cli::Tde(&["conversation", "resume", "--print"]),
        arg: Arg::None,
        surfaces: &[Portal],
        waits: false,
    },
    Verb {
        name: "hide",
        aliases: &["unhide"],
        about: "hide or unhide conversations",
        example: ":hide",
        cli: Cli::Tde(&["portal"]),
        arg: Arg::None,
        surfaces: &[Portal],
        waits: false,
    },
    Verb {
        name: "pin",
        aliases: &["unpin"],
        about: "pin or unpin conversations",
        example: ":pin",
        cli: Cli::Tde(&["portal"]),
        arg: Arg::None,
        surfaces: &[Portal],
        waits: false,
    },
    Verb {
        name: "tag",
        aliases: &[],
        about: "tag conversations (-tag removes)",
        example: ":tag review",
        cli: Cli::Tde(&["portal"]),
        arg: Arg::Text,
        surfaces: &[Portal],
        waits: false,
    },
    Verb {
        name: "export",
        aliases: &[],
        about: "export a conversation as markdown",
        example: ":export notes.md",
        cli: Cli::Tde(&["portal"]),
        arg: Arg::Text,
        surfaces: &[Portal],
        waits: false,
    },
    Verb {
        name: "filter",
        aliases: &[],
        about: "filter History",
        example: ":filter agent:claude",
        cli: Cli::Tde(&["portal", "--view"]),
        arg: Arg::Text,
        surfaces: &[Portal],
        waits: false,
    },
    Verb {
        name: "group",
        aliases: &[],
        about: "group History",
        example: ":group project",
        cli: Cli::Tde(&["portal", "--view"]),
        arg: Arg::Group,
        surfaces: &[Portal],
        waits: false,
    },
    Verb {
        name: "sort",
        aliases: &[],
        about: "sort History",
        example: ":sort started",
        cli: Cli::Tde(&["portal", "--view"]),
        arg: Arg::Sort,
        surfaces: &[Portal],
        waits: false,
    },
    Verb {
        name: "link",
        aliases: &[],
        about: "link this checkout to a work item (no id: show the link)",
        example: ":link API-142",
        cli: Cli::Tde(&["link"]),
        arg: Arg::Text,
        surfaces: &[Context, Cmd],
        waits: false,
    },
    Verb {
        name: "unlink",
        aliases: &[],
        about: "remove this checkout's link",
        example: ":unlink",
        cli: Cli::Tde(&["unlink"]),
        arg: Arg::None,
        surfaces: &[Context, Cmd],
        waits: false,
    },
    Verb {
        name: "run",
        aliases: &[],
        about: "run one of your actions on the row or the pane",
        example: ":run lazygit",
        cli: Cli::Tde(&["run"]),
        arg: Arg::Action,
        surfaces: &[Portal, Nav, Cmd, Context],
        waits: true,
    },
    Verb {
        name: "q",
        aliases: &["quit", "close"],
        about: "close",
        example: ":q",
        cli: Cli::Tde(&["portal"]),
        arg: Arg::None,
        surfaces: &[Portal, Nav, Cmd, Context],
        waits: false,
    },
];

/// The verb named `name`, by its name or an alias.
pub fn find(name: &str) -> Option<&'static Verb> {
    VERBS.iter().find(|v| v.answers(name))
}

/// The verbs `surface` takes, in table order.
pub fn on(surface: Surface) -> impl Iterator<Item = &'static Verb> {
    VERBS.iter().filter(move |v| v.on(surface))
}

/// The verbs whose name starts with `typed`, for completion. An alias that
/// matches lists its verb once.
pub fn matching(surface: Surface, typed: &str) -> Vec<&'static Verb> {
    on(surface)
        .filter(|v| v.name.starts_with(typed) || v.aliases.iter().any(|a| a.starts_with(typed)))
        .collect()
}

/// Why a line does not read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    /// No verb has this name.
    #[error("unknown command :{0}")]
    Unknown(String),
    /// The verb is not one of this surface's.
    #[error(":{verb} is not a {surface} command ({known})")]
    Elsewhere {
        /// The verb.
        verb: &'static str,
        /// The surface, as a word.
        surface: &'static str,
        /// The verbs it takes, as `:a, :b`.
        known: String,
    },
    /// A quote with no closing quote.
    #[error("a {0} quote is not closed")]
    Quote(char),
}

/// A line read: its verb, the rest as typed, and the rest as words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// The verb.
    pub verb: &'static Verb,
    /// What follows the verb, trimmed, as typed.
    pub rest: String,
    /// The rest as words, quotes taken off.
    pub words: Vec<String>,
}

impl Line {
    /// The path `:e` names: the one word typed, its quotes taken off
    /// (`:e "my notes.md"`), else the rest as typed (`:e my notes.md`). A quote
    /// opened and not closed (`:e "my notes`, the line completion works on) is not
    /// part of the name. Empty for none.
    pub fn path(&self) -> String {
        if let Some(q @ ('"' | '\'')) = self.rest.chars().next()
            && !self.rest[1..].contains(q)
        {
            return self.rest[1..].to_owned();
        }
        match self.words.as_slice() {
            [one] => one.clone(),
            _ => self.rest.clone(),
        }
    }

    /// The targets and the text after them: the leading `@…` words, then the rest
    /// joined by single spaces. With no `@` word, no targets: the surface's own
    /// (the selection, the focused pane).
    pub fn targets_and_text(&self) -> (Vec<TargetSpec>, String) {
        let mut specs = Vec::new();
        let mut rest = self.words.as_slice();
        while let Some((w, more)) = rest.split_first() {
            match TargetSpec::parse(w) {
                Some(s) => specs.push(s),
                None => break,
            }
            rest = more;
        }
        (specs, rest.join(" "))
    }
}

/// The name a surface goes by in an error.
const fn surface_word(s: Surface) -> &'static str {
    match s {
        Surface::Portal => "portal",
        Surface::Nav => "nav",
        Surface::Cmd => "tde cmd",
        Surface::Context => "context",
    }
}

/// Read `line` (with or without its `:`) on `surface`. `Ok(None)` for an empty line.
///
/// # Errors
/// An unknown verb, a verb of another surface, or a quote not closed.
pub fn parse(surface: Surface, line: &str) -> Result<Option<Line>, ParseError> {
    let line = line.trim();
    let line = line.strip_prefix(':').unwrap_or(line).trim_start();
    if line.is_empty() {
        return Ok(None);
    }
    let (name, rest) = line
        .split_once(char::is_whitespace)
        .map_or((line, ""), |(v, r)| (v, r.trim()));
    let verb = find(name).ok_or_else(|| ParseError::Unknown(name.to_owned()))?;
    if !verb.on(surface) {
        let known: Vec<String> = on(surface).map(|v| format!(":{}", v.name)).collect();
        return Err(ParseError::Elsewhere {
            verb: verb.name,
            surface: surface_word(surface),
            known: known.join(", "),
        });
    }
    // A quote matters only where the words are targets, text to send or argv; the
    // other verbs take the rest as typed (`:export it's.md`).
    let words = match words(rest) {
        Ok(w) => w,
        Err(e) if verb.arg.takes_targets() || verb.arg == Arg::Tmux => return Err(e),
        Err(_) => rest.split_whitespace().map(str::to_owned).collect(),
    };
    Ok(Some(Line {
        verb,
        rest: rest.to_owned(),
        words,
    }))
}

/// `text` as words: split on whitespace, `"…"` and `'…'` keep spaces and lose their
/// quotes. Nothing else is special: no escapes, no `$`, no globs.
///
/// # Errors
/// A quote that is not closed.
pub fn words(text: &str) -> Result<Vec<String>, ParseError> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for c in text.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                started = true;
            }
            None if c.is_whitespace() => {
                if started {
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            None => {
                cur.push(c);
                started = true;
            }
        }
    }
    if let Some(q) = quote {
        return Err(ParseError::Quote(q));
    }
    if started {
        out.push(cur);
    }
    Ok(out)
}

/// Who a command acts on, written `@…`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetSpec {
    /// `@sel`: the selection, else the cursor's row (the portal's default).
    Selection,
    /// `@pane`: the pane that had focus (the default of `tde cmd`).
    Focused,
    /// `@agents`, or `@agents:<state>` (`@agents:blocked`).
    Agents(Option<State>),
    /// `@sessions`, or `@sessions:<name>`.
    Sessions(Option<String>),
    /// `@<name>`: the session or agent with that name.
    Named(String),
}

impl TargetSpec {
    /// The spec a word names, if it starts with `@`.
    pub fn parse(word: &str) -> Option<Self> {
        let w = word.strip_prefix('@')?;
        if w.is_empty() {
            return None;
        }
        let (head, tail) = w.split_once(':').map_or((w, None), |(h, t)| (h, Some(t)));
        Some(match (head, tail) {
            ("sel", None) => Self::Selection,
            ("pane", None) => Self::Focused,
            ("agents", None) => Self::Agents(None),
            // `agents:stalled` still means the silent ones: the state's old name.
            ("agents", Some(s)) => match State::ALL
                .iter()
                .find(|x| x.name() == if s == "stalled" { "silent" } else { s })
            {
                Some(st) => Self::Agents(Some(*st)),
                None => Self::Named(w.to_owned()),
            },
            ("sessions", None) => Self::Sessions(None),
            ("sessions", Some(n)) if !n.is_empty() => Self::Sessions(Some(n.to_owned())),
            _ => Self::Named(w.to_owned()),
        })
    }

    /// The spec as written.
    pub fn shown(&self) -> String {
        match self {
            Self::Selection => "@sel".to_owned(),
            Self::Focused => "@pane".to_owned(),
            Self::Agents(None) => "@agents".to_owned(),
            Self::Agents(Some(s)) => format!("@agents:{}", s.name()),
            Self::Sessions(None) => "@sessions".to_owned(),
            Self::Sessions(Some(n)) => format!("@sessions:{n}"),
            Self::Named(n) => format!("@{n}"),
        }
    }

    /// What it names, for the header over its rows.
    pub fn about(&self) -> String {
        match self {
            Self::Selection => "the selection, else the cursor's row".to_owned(),
            Self::Focused => "the pane that had focus".to_owned(),
            Self::Agents(None) => "every agent".to_owned(),
            Self::Agents(Some(s)) => format!("the agents that are {}", s.name()),
            Self::Sessions(None) => "every session".to_owned(),
            Self::Sessions(Some(n)) => format!("the session {n}"),
            Self::Named(n) => format!("the session or agent {n}"),
        }
    }
}

/// The `@…` words completion offers before any name: the groups.
pub const GROUP_SPECS: &[&str] = &["@agents:blocked", "@agents", "@sessions", "@pane", "@sel"];

/// The verb table as markdown, for `docs/command-line.md` (`tde cmd --verbs`). A
/// test keeps the committed copy current.
pub fn markdown() -> String {
    let mut out = String::from(
        "| Verb | Does | Example | CLI verb | Typed in |\n| --- | --- | --- | --- | --- |\n",
    );
    for v in VERBS {
        let names: Vec<String> = std::iter::once(v.name)
            .chain(v.aliases.iter().copied())
            .map(|n| format!("`:{n}`"))
            .collect();
        let at: Vec<&str> = v.surfaces.iter().map(|s| surface_word(*s)).collect();
        out.push_str(&format!(
            "| {} | {} | `{}` | `{}` | {} |\n",
            names.join(" "),
            v.about,
            v.example,
            v.cli.shown(),
            at.join(", ")
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `@agents:stalled` still means the silent ones: the state's old name.
    #[test]
    fn agents_stalled_is_still_read_as_agents_silent() {
        assert_eq!(
            TargetSpec::parse("@agents:silent"),
            Some(TargetSpec::Agents(Some(State::Silent)))
        );
        assert_eq!(
            TargetSpec::parse("@agents:stalled"),
            TargetSpec::parse("@agents:silent")
        );
    }

    /// The docs' list of the verbs `tde cmd` refuses while its targets load is the
    /// verb table's [`Verb::waits`], so neither can drift from the other.
    #[test]
    fn the_docs_name_the_verbs_that_wait_for_the_sessions() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/command-line.md");
        let doc = std::fs::read_to_string(path).unwrap_or_default();
        let section = doc
            .split_once("### While the targets load")
            .and_then(|(_, rest)| rest.split("\n#").next())
            .unwrap_or_default()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let sentence = section
            .split_once("acts on a target")
            .and_then(|(_, rest)| rest.split_once("says the sessions are still loading"))
            .map(|(list, _)| list)
            .unwrap_or_default();
        let mut named: Vec<&str> = sentence
            .split('`')
            .filter_map(|w| w.strip_prefix(':'))
            .collect();
        let mut want: Vec<&str> = VERBS.iter().filter(|v| v.waits).map(|v| v.name).collect();
        named.sort_unstable();
        want.sort_unstable();
        assert_eq!(
            named, want,
            "docs/command-line.md, \"While the targets load\": name the verbs whose \
             `waits` is set"
        );
    }

    #[test]
    fn the_committed_verb_table_is_current() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/command-line.md");
        let doc = std::fs::read_to_string(path).unwrap_or_default();
        let between = doc
            .split_once("<!-- verbs:start -->\n")
            .and_then(|(_, rest)| rest.split_once("<!-- verbs:end -->"))
            .map(|(table, _)| table);
        assert!(
            between == Some(markdown().as_str()),
            "docs/command-line.md's verb table is stale: replace the lines between its \
             verbs markers with the output of `tde cmd --verbs`"
        );
    }

    #[test]
    fn every_verb_has_one_name_and_its_example_reads_on_a_surface_of_its_own() {
        let mut seen = std::collections::HashSet::new();
        for v in VERBS {
            for n in std::iter::once(v.name).chain(v.aliases.iter().copied()) {
                assert!(seen.insert(n), "{n} is named twice");
            }
            assert!(!v.surfaces.is_empty(), "{} is typed nowhere", v.name);
            assert!(!v.about.is_empty() && v.example.starts_with(':'));
            let line = parse(v.surfaces[0], v.example)
                .expect("the example reads")
                .expect("not empty");
            assert_eq!(line.verb.name, v.name, "{}", v.example);
        }
    }

    #[test]
    fn a_line_is_a_verb_and_words_with_quotes_taken_off() {
        let l = parse(Surface::Cmd, ":send @agents:blocked \"yes please\"")
            .expect("reads")
            .expect("a line");
        assert_eq!(l.verb.name, "send");
        assert_eq!(l.words, ["@agents:blocked", "yes please"]);
        let (specs, text) = l.targets_and_text();
        assert_eq!(specs, [TargetSpec::Agents(Some(State::Blocked))]);
        assert_eq!(text, "yes please");
        // With no `@` word, the text is all of it and the targets are the surface's.
        let l = parse(Surface::Portal, "send go on")
            .expect("reads")
            .expect("line");
        assert_eq!(l.targets_and_text(), (vec![], "go on".to_owned()));
        assert_eq!(l.rest, "go on");
    }

    #[test]
    fn aliases_surfaces_and_unknown_verbs() {
        let e = parse(Surface::Portal, ":e").expect("reads").expect("line");
        assert_eq!(e.verb.name, "edit");
        assert_eq!(e.path(), "");
        let e = parse(Surface::Portal, ":e \"my notes.md\"")
            .expect("reads")
            .expect("line");
        assert_eq!(e.path(), "my notes.md");
        let e = parse(Surface::Portal, ":e my notes.md")
            .expect("reads")
            .expect("line");
        assert_eq!(e.path(), "my notes.md");
        // An apostrophe is part of the name, not a quote left open.
        let e = parse(Surface::Portal, ":e it's.md")
            .expect("reads")
            .expect("line");
        assert_eq!(e.path(), "it's.md");
        // A quote opened and not closed is the line being typed: not in the name.
        for (line, want) in [
            (":e \"my notes", "my notes"),
            (":e 'my notes", "my notes"),
            (":e \"my", "my"),
            (":e my it's.md", "my it's.md"),
        ] {
            let e = parse(Surface::Portal, line).expect("reads").expect("line");
            assert_eq!(e.path(), want, "{line}");
        }
        assert_eq!(parse(Surface::Portal, ":  ").expect("reads"), None);
        assert_eq!(
            parse(Surface::Portal, ":nope"),
            Err(ParseError::Unknown("nope".to_owned()))
        );
        let err = parse(Surface::Nav, ":send x").expect_err("not a nav verb");
        assert!(
            err.to_string()
                .starts_with(":send is not a nav command (:lens"),
            "{err}"
        );
        assert_eq!(
            parse(Surface::Cmd, ":send \"yes"),
            Err(ParseError::Quote('"'))
        );
    }

    #[test]
    fn words_keep_quoted_spaces_and_nothing_is_expanded() {
        assert_eq!(
            words(r#"set-option -g @x "a b" '$HOME' ''"#).expect("reads"),
            ["set-option", "-g", "@x", "a b", "$HOME", ""]
        );
        assert_eq!(words("  ").expect("reads"), Vec::<String>::new());
    }

    #[test]
    fn target_specs() {
        let p = |w: &str| TargetSpec::parse(w);
        assert_eq!(p("@agents"), Some(TargetSpec::Agents(None)));
        assert_eq!(
            p("@agents:done"),
            Some(TargetSpec::Agents(Some(State::Done)))
        );
        assert_eq!(
            p("@sessions:web"),
            Some(TargetSpec::Sessions(Some("web".into())))
        );
        assert_eq!(p("@pane"), Some(TargetSpec::Focused));
        assert_eq!(p("@web"), Some(TargetSpec::Named("web".into())));
        assert_eq!(p("web"), None);
        assert_eq!(p("@"), None);
        for w in GROUP_SPECS {
            assert_eq!(p(w).expect("a spec").shown(), *w);
        }
    }

    #[test]
    fn completion_lists_verbs_by_prefix_on_the_surface() {
        let names: Vec<&str> = matching(Surface::Cmd, "s").iter().map(|v| v.name).collect();
        assert_eq!(names, ["send", "switch"]);
        let names: Vec<&str> = matching(Surface::Nav, "").iter().map(|v| v.name).collect();
        assert_eq!(names, ["lens", "keys", "prune", "run", "q"]);
    }
}
