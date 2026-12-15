//! Custom actions, `actions:` in the config file (decisions 53 and 53a): your own
//! tools (tuicr, lazygit, `gh dash`, lazydocker …) opened in the context of the row
//! you picked or the pane you are in.
//!
//! An action is a `name`, a `run` template, a `when` that says where it applies,
//! where it `open`s (a popup or a split), an optional `key` after `prefix a x`, and
//! the events it is suggested on (`on`, `auto`).
//!
//! The rules that keep a template safe:
//!
//! - `run` names variables as `{worktree}`, `{repo}`, `{branch}`, `{file}`, `{mr}`,
//!   `{plan}` and `{host}` ([`Var`]). `{{` and `}}` are literal braces, and a `{`
//!   after `$` is the shell's own (`${HOME}`).
//! - Every value is single-quoted when it is put in ([`shell_quote`]), and the line
//!   is run by `sh -c` as one argument, never by the user's shell (which may be
//!   fish). A variable may therefore only stand where a quoted word means the value
//!   and nothing else: bare, outside quotes, here-documents and `#` comments (a
//!   newline in a value would end the comment and run what follows), and before
//!   any `$(`, `${`, backtick, `$[`, `((`, `<(` or `>(`. Those open contexts the
//!   shell reads by rules of their own (quotes nest in them; arithmetic expands a
//!   value again), so this check does not follow them: a value used there is
//!   assigned first (`f={file}; echo "$(wc -l < "$f")"`). A template that puts
//!   one anywhere else is refused when the config loads, with its line and column
//!   ([`RunTemplate::parse`]).
//! - A variable with no value hides the action: it is never run with an empty one
//!   ([`ActionDef::prepare`]).
//!
//! What a surface knows of its row is a [`Context`]; what git knows of the row's
//! directory comes from a [`Facts`], which the adapters implement by running git,
//! so nothing here starts a process.
//!
//! ## References to actions (slice B)
//!
//! `menus:` and `keys:` will name actions. Their names are checked with [`find`],
//! from [`crate::Config::validate_with`], which knows the file each entry came
//! from; the layered loader's positions ([`crate::layers::Layered::origin`]) name
//! its line and column. Today the only reference is an action's own `key`, checked
//! by the key grammar ([`crate::keys::parse_keys`]) as the file is parsed.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::keys::{Key, parse_keys};
use crate::{EntityKind, State};

/// A variable a `run` template can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Var {
    /// The checkout's top directory.
    Worktree,
    /// The repository as its forge names it: `team/api`, from `origin`.
    Repo,
    /// The branch checked out.
    Branch,
    /// A file: the one a surface has picked, or `--set file=…`.
    File,
    /// The branch's change request number: `36` for `!36` or `#36`.
    Mr,
    /// The plan of the row's work item, or `--set plan=…`.
    Plan,
    /// The host the row is on, as tde names it.
    Host,
}

impl Var {
    /// Every variable, in the order the docs list them.
    pub const ALL: [Self; 7] = [
        Self::Worktree,
        Self::Repo,
        Self::Branch,
        Self::File,
        Self::Mr,
        Self::Plan,
        Self::Host,
    ];

    /// Its name, as a template writes it between braces.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Worktree => "worktree",
            Self::Repo => "repo",
            Self::Branch => "branch",
            Self::File => "file",
            Self::Mr => "mr",
            Self::Plan => "plan",
            Self::Host => "host",
        }
    }

    /// The variable named `name`.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.name() == name)
    }
}

impl fmt::Display for Var {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{{{}}}", self.name())
    }
}

/// One piece of a template.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    /// Shell text, as written.
    Lit(String),
    /// A variable, put in quoted.
    Var(Var),
}

/// A `run` template, parsed and checked: see the module docs for its rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunTemplate {
    text: String,
    parts: Vec<Part>,
}

/// Where a template's scan is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Quote {
    None,
    Single,
    Double,
    Backtick,
}

impl RunTemplate {
    /// Parse `text`. An error says what is wrong, for the config's message.
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.trim().is_empty() {
            return Err("run is empty".to_owned());
        }
        // sh's blanks are space, tab and newline only. Any other control character
        // or Unicode space would read as a word break here and not to sh (or the
        // other way round), and so move where a comment or a quote starts.
        if let Some(c) = text.chars().find(|&c| {
            (c.is_control() && c != '\t' && c != '\n') || (!c.is_ascii() && c.is_whitespace())
        }) {
            return Err(format!(
                "run has the character {c:?}: use spaces, tabs and newlines only"
            ));
        }
        let chars: Vec<char> = text.chars().collect();
        let mut parts = Vec::new();
        let mut lit = String::new();
        let mut quote = Quote::None;
        let mut heredoc = false;
        // In a `#` comment, to the end of its line: the shell reads nothing there,
        // and a newline in a value would end the comment and run what follows.
        let mut comment = false;
        // Whether the next character starts a word: only there does `#` start a
        // comment (`a#b` is one word, `$#` a parameter).
        let mut word_start = true;
        // The first opener of a context the shell reads on its own terms (`$(`,
        // `${`, a backtick, `$[`, `((`, `<(`, `>(`), outside a comment. Past one, no
        // variable is allowed: this scan does not follow such contexts (quotes nest
        // in them, arithmetic expands a quoted value again), so it cannot tell
        // where one ends. A variable before it is fine: nothing opening later
        // encloses it.
        let mut nested: Option<&'static str> = None;
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            let next = chars.get(i + 1).copied();
            // `{{` and `}}` are literal braces wherever they are.
            if (c == '{' || c == '}') && next == Some(c) {
                lit.push(c);
                word_start = false;
                i += 2;
                continue;
            }
            if c == '{'
                && (i == 0 || chars[i - 1] != '$')
                && let Some(len) = chars[i + 1..].iter().position(|&c| c == '}')
            {
                let name: String = chars[i + 1..i + 1 + len].iter().collect();
                if !name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase()) {
                    let known = Var::from_name(&name);
                    match known {
                        Some(var) if comment => {
                            return Err(format!(
                                "{var} is in a shell comment (after #): the shell would not \
                                 read it, and a newline in its value would end the comment"
                            ));
                        }
                        // An unknown name in a comment is only words.
                        None if comment => {}
                        None => {
                            return Err(format!(
                                "unknown variable {{{name}}}: the variables are {}",
                                Var::ALL.map(|v| v.to_string()).join(" ")
                            ));
                        }
                        Some(var) => {
                            if let Some(opener) = nested {
                                return Err(format!(
                                    "{var} comes after {opener}, which opens a context the \
                                     shell reads by its own rules, where tde's quoting of \
                                     the value may not hold: put the value in a shell \
                                     variable first and use that, e.g. \
                                     `f={var}; echo \"$(wc -l < \"$f\")\"`"
                                ));
                            }
                            match quote {
                                Quote::None if heredoc => {
                                    return Err(format!(
                                        "{var} is after a here-document (`<<`), where the \
                                         shell would expand what is in its value"
                                    ));
                                }
                                Quote::None => {}
                                Quote::Single | Quote::Double => {
                                    return Err(format!(
                                        "{var} is inside quotes: write it bare, tde quotes its value"
                                    ));
                                }
                                // Refused above already: a backtick is an opener.
                                Quote::Backtick => {
                                    return Err(format!("{var} is inside backticks"));
                                }
                            }
                            if !lit.is_empty() {
                                parts.push(Part::Lit(std::mem::take(&mut lit)));
                            }
                            parts.push(Part::Var(var));
                            word_start = false;
                            i += len + 2;
                            continue;
                        }
                    }
                }
            }
            if !comment && nested.is_none() {
                nested = match (c, next) {
                    ('$', Some('(')) => Some("`$(`"),
                    ('$', Some('{')) => Some("`${`"),
                    ('$', Some('[')) => Some("`$[`"),
                    ('`', _) => Some("a backtick"),
                    ('(', Some('(')) => Some("`((`"),
                    ('<', Some('(')) => Some("`<(`"),
                    ('>', Some('(')) => Some("`>(`"),
                    _ => None,
                };
            }
            lit.push(c);
            if comment {
                // Quotes and backslashes mean nothing here; only a newline ends it.
                if c == '\n' {
                    comment = false;
                    word_start = true;
                }
                i += 1;
                continue;
            }
            match (quote, c) {
                (Quote::None | Quote::Double | Quote::Backtick, '\\') => {
                    if let Some(n) = next {
                        lit.push(n);
                        i += 1;
                        // `\` then a newline joins the lines: the word goes on as
                        // it was.
                        if n != '\n' {
                            word_start = false;
                        }
                    }
                    i += 1;
                    continue;
                }
                (Quote::None, '#') if word_start => comment = true,
                (Quote::None, '\'') => quote = Quote::Single,
                (Quote::None, '"') => quote = Quote::Double,
                (Quote::None, '`') => quote = Quote::Backtick,
                (Quote::None, '<') if next == Some('<') => heredoc = true,
                (Quote::Single, '\'') | (Quote::Double, '"') | (Quote::Backtick, '`') => {
                    quote = Quote::None;
                }
                _ => {}
            }
            word_start = quote == Quote::None
                && !comment
                && matches!(
                    c,
                    ' ' | '\t' | '\n' | ';' | '&' | '|' | '(' | ')' | '<' | '>'
                );
            i += 1;
        }
        if quote != Quote::None {
            return Err("run has an unclosed quote or backtick".to_owned());
        }
        if !lit.is_empty() {
            parts.push(Part::Lit(lit));
        }
        Ok(Self {
            text: text.to_owned(),
            parts,
        })
    }

    /// The template as written.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The variables it names, each once, in the order [`Var::ALL`] lists them.
    pub fn vars(&self) -> BTreeSet<Var> {
        self.parts
            .iter()
            .filter_map(|p| match p {
                Part::Var(v) => Some(*v),
                Part::Lit(_) => None,
            })
            .collect()
    }

    /// The command line with every variable put in, quoted. `Err` names the first
    /// variable that has no value (or one that holds a NUL, which no argument can).
    pub fn expand(&self, value: impl Fn(Var) -> Option<String>) -> Result<String, Var> {
        let mut out = String::new();
        for p in &self.parts {
            match p {
                Part::Lit(l) => out.push_str(l),
                Part::Var(v) => {
                    let val = value(*v).filter(|s| !s.is_empty() && !s.contains('\0'));
                    out.push_str(&shell_quote(&val.ok_or(*v)?));
                }
            }
        }
        Ok(out)
    }
}

/// `value` as one POSIX `sh` word that means exactly `value`: single-quoted, with
/// each `'` written `'\''`. Nothing inside single quotes is special to `sh`, not
/// `$`, backticks, `\`, `;` or a newline.
pub fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

impl Serialize for RunTemplate {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.text)
    }
}

impl<'de> Deserialize<'de> for RunTemplate {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

/// An action's `key`: one key, pressed after `prefix a x`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionKey {
    text: String,
    key: Key,
}

impl ActionKey {
    /// Parse one key as tde writes keys: `g`, `G`, `C-g`, `f5`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let keys = parse_keys(text).map_err(|e| format!("key: {e}"))?;
        match keys.as_slice() {
            [key] if *key != Key::Other => Ok(Self {
                text: text.to_owned(),
                key: *key,
            }),
            _ => Err(format!(
                "key: {text:?} is {} keys; an action's key is one key, pressed after prefix a x",
                keys.len()
            )),
        }
    }

    /// The key.
    pub const fn key(&self) -> Key {
        self.key
    }

    /// The key as written.
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

impl Serialize for ActionKey {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.text)
    }
}

impl<'de> Deserialize<'de> for ActionKey {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

/// Where an action opens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Open {
    /// Over the window, closing when the command ends: tmux `display-popup`, a Rex
    /// floating layer, a zellij floating pane.
    #[default]
    Popup,
    /// Beside the pane you are in: tmux `split-window`, a Rex split, a zellij pane.
    Split,
}

impl Open {
    /// The word the config writes.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Popup => "popup",
            Self::Split => "split",
        }
    }
}

/// An event an action is suggested on (`on:`). Read and checked now; the
/// suggestion it drives comes with the hook event log's surfaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub enum Event {
    /// An agent finished.
    #[serde(rename = "agent.done")]
    AgentDone,
    /// A change request was opened.
    #[serde(rename = "mr.opened")]
    MrOpened,
    /// A pipeline failed.
    #[serde(rename = "pipeline.failed")]
    PipelineFailed,
    /// A plan changed.
    #[serde(rename = "plan.changed")]
    PlanChanged,
}

/// `when.in`: where the row's directory must be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Inside {
    /// Any git checkout: a clone or a linked worktree.
    Repo,
    /// A linked worktree (`git worktree add`), not the main clone.
    Worktree,
}

/// A forge, from the `origin` remote's host: `github` when it names GitHub,
/// `gitlab` when it names GitLab, or the forge git-spice is told is at that host
/// (`spice.forge.gitlab.url`, [`Checkout::forge`]) for a self-hosted one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Forge {
    /// GitHub.
    Github,
    /// GitLab, gitlab.com or a host whose name says gitlab.
    Gitlab,
}

impl Forge {
    /// The forge `origin`'s URL is on, `None` for one tde cannot tell.
    pub fn of_remote(url: &str) -> Option<Self> {
        let key = crate::model::remote_key(url)?;
        let host = key.split('/').next()?;
        if host.contains("github") {
            Some(Self::Github)
        } else if host.contains("gitlab") {
            Some(Self::Gitlab)
        } else {
            None
        }
    }

    /// The forge of `remote` among git-spice's forge URLs (`spice.forge.gitlab.url
    /// https://git.example.com`, as `git config --get-regexp` lists them): the one
    /// whose host is `remote`'s. `None` when none is.
    pub fn of_spice_config(remote: &str, config: &str) -> Option<Self> {
        let key = crate::model::remote_key(remote)?;
        let host = key.split('/').next()?;
        config.lines().find_map(|line| {
            let (name, url) = line.trim().split_once(char::is_whitespace)?;
            let forge = match name.strip_prefix("spice.forge.")?.strip_suffix(".url")? {
                "github" => Self::Github,
                "gitlab" => Self::Gitlab,
                _ => return None,
            };
            let url = url.trim();
            let authority = url.split_once("://").map_or(url, |(_, rest)| rest);
            let authority = authority.split('/').next()?;
            let theirs = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
            let theirs = theirs.split_once(':').map_or(theirs, |(h, _)| h);
            theirs.eq_ignore_ascii_case(host).then_some(forge)
        })
    }
}

/// `when.kind`: what the row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A multiplexer session.
    Session,
    /// A coding agent.
    Agent,
    /// A row whose branch has a change request (`{mr}` is known).
    Mr,
    /// A project.
    Project,
    /// A worktree.
    Worktree,
    /// A pane.
    Pane,
    /// A saved conversation.
    Conversation,
    /// A work item: a story, issue or plan.
    WorkItem,
    /// A host.
    Host,
}

/// `when:` — every condition set must hold; a list holds when any entry does.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct When {
    /// The row's directory is in a git checkout (`repo`) or a linked worktree
    /// (`worktree`).
    #[serde(rename = "in", skip_serializing_if = "Option::is_none")]
    pub inside: Option<Inside>,
    /// The forge of the checkout's `origin`: `[github]`, `[gitlab]`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub remote: Vec<Forge>,
    /// Files that must be at the top of the checkout: names or globs with `*` and
    /// `?`, relative, `/` between directories (`Cargo.toml`, `*.go`,
    /// `.github/workflows/*.yml`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// What the row is: `session`, `agent`, `mr`, `project`, `worktree`, `pane`,
    /// `conversation`, `work_item`, `host`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub kind: Vec<Kind>,
    /// The row's state: `done`, `blocked`, `error` and the other states.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub state: Vec<State>,
}

impl When {
    /// Whether nothing is set: the action applies everywhere.
    pub fn is_always(&self) -> bool {
        *self == Self::default()
    }

    /// Why `cx` is not a place for the action, or `Ok` when it is.
    pub fn check(&self, cx: &Context) -> Result<(), String> {
        if let Some(inside) = self.inside {
            let ok = cx.checkout.as_ref().is_some_and(|c| match inside {
                Inside::Repo => true,
                Inside::Worktree => c.is_linked(),
            });
            if !ok {
                return Err(match inside {
                    Inside::Repo => "not in a git checkout".to_owned(),
                    Inside::Worktree => "not in a linked worktree".to_owned(),
                });
            }
        }
        if !self.remote.is_empty() && !cx.forge().is_some_and(|f| self.remote.contains(&f)) {
            return Err("origin is not on a forge it names".to_owned());
        }
        if !self.files.is_empty() {
            let Some(top) = cx.checkout.as_ref().map(|c| c.worktree.as_str()) else {
                return Err("no checkout to look for files in".to_owned());
            };
            if let Some(missing) = self
                .files
                .iter()
                .find(|g| !files_present(Path::new(top), g))
            {
                return Err(format!("no {missing} in the checkout"));
            }
        }
        if !self.kind.is_empty() && !self.kind.iter().any(|k| cx.is(*k)) {
            return Err("not a kind of row it names".to_owned());
        }
        if !self.state.is_empty() && !cx.state.is_some_and(|s| self.state.contains(&s)) {
            return Err("not in a state it names".to_owned());
        }
        Ok(())
    }

    fn validate(&self) -> Result<(), String> {
        for g in &self.files {
            check_glob(g)?;
        }
        Ok(())
    }
}

/// One custom action, an entry of `actions:`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ActionDef {
    /// Its name: letters, digits, `-` and `_`. `:run <name>` and `tde run <name>`
    /// run it; a drop-in with the same name replaces it.
    #[serde(deserialize_with = "action_name")]
    pub name: String,
    /// The command, run by `sh -c` in the row's checkout (or its directory), with
    /// `{worktree}` `{repo}` `{branch}` `{file}` `{mr}` `{plan}` `{host}` put in
    /// quoted. Write a variable bare, never inside quotes. A variable with no value
    /// hides the action.
    #[schemars(with = "String")]
    pub run: RunTemplate,
    /// Where it applies: `in`, `remote`, `files`, `kind`, `state`. Unset: everywhere
    /// its variables have values.
    #[serde(default, skip_serializing_if = "When::is_always")]
    pub when: When,
    /// Where it opens: `popup` (the default) or `split`.
    #[serde(default)]
    pub open: Open,
    /// One key after `prefix a x` that runs it on the pane you are in, for
    /// `tde keys export`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<String>")]
    pub key: Option<ActionKey>,
    /// Events it is suggested on: `agent.done`, `mr.opened`, `pipeline.failed`,
    /// `plan.changed`. Read and checked; the suggestions come in a later release.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on: Vec<Event>,
    /// Open on its `on` events without asking. Needs `on`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto: bool,
}

fn action_name<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let name = String::deserialize(d)?;
    check_name(&name).map_err(serde::de::Error::custom)?;
    Ok(name)
}

/// Whether `name` is an action name: letters, digits, `-` and `_`, starting with a
/// letter or digit. A `:` is kept for tde's own (`tde:kill`).
fn check_name(name: &str) -> Result<(), String> {
    let ok = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if ok {
        Ok(())
    } else {
        Err(format!(
            "action name {name:?}: use letters, digits, - and _ (a : is kept for tde's own)"
        ))
    }
}

/// Why an action is not offered for a row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hidden {
    /// Its `when` does not hold.
    When(String),
    /// A variable it names has no value here.
    Missing(Var),
}

impl fmt::Display for Hidden {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::When(why) => write!(f, "{why}"),
            Self::Missing(v) => write!(f, "{v} has no value here"),
        }
    }
}

/// An action ready to open: what [`crate::MuxActions::open`] takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    /// The action's name.
    pub name: String,
    /// The title its popup or pane shows: `tde · <name>`.
    pub title: String,
    /// The command line, every value quoted: what `sh -c` runs.
    pub line: String,
    /// The program and its arguments: `sh -c <line>`. Never read by another shell.
    pub argv: Vec<String>,
    /// Where it runs: `{worktree}` (the checkout's top directory, or what `--set
    /// worktree=…` gives), else the row's directory.
    pub cwd: Option<String>,
    /// Where it opens.
    pub open: Open,
}

impl ActionDef {
    /// Whether it is offered for `cx`: `Err` says why not.
    pub fn check(&self, cx: &Context) -> Result<(), Hidden> {
        self.when.check(cx).map_err(Hidden::When)?;
        if let Some(v) = self.run.vars().into_iter().find(|v| cx.value(*v).is_none()) {
            return Err(Hidden::Missing(v));
        }
        Ok(())
    }

    /// The command to open for `cx`, or why it is not offered there. A variable
    /// with no value is [`Hidden::Missing`]: never an empty argument.
    pub fn prepare(&self, cx: &Context) -> Result<Prepared, Hidden> {
        self.check(cx)?;
        let line = self.run.expand(|v| cx.value(v)).map_err(Hidden::Missing)?;
        Ok(Prepared {
            name: self.name.clone(),
            title: format!("tde · {}", self.name),
            argv: vec!["sh".to_owned(), "-c".to_owned(), line.clone()],
            line,
            // `{worktree}`'s value, so `--set worktree=…` moves both together.
            cwd: cx.value(Var::Worktree).or_else(|| cx.dir.clone()),
            open: self.open,
        })
    }

    /// Whether it needs the change request read: its template or `when` names it.
    pub fn needs_change(&self) -> bool {
        self.run.vars().contains(&Var::Mr) || self.when.kind.contains(&Kind::Mr)
    }

    /// Whether it applies, or what it runs, depends on what git says of the
    /// row's directory ([`Context::probe`]): a `when` on the checkout, or a variable
    /// read from it. A surface can offer one that does not at once, before git
    /// answers.
    pub fn needs_facts(&self) -> bool {
        let w = &self.when;
        w.inside.is_some()
            || !w.remote.is_empty()
            || !w.files.is_empty()
            || self.needs_change()
            || self
                .run
                .vars()
                .iter()
                .any(|v| matches!(v, Var::Worktree | Var::Repo | Var::Branch))
    }
}

/// The actions offered for `cx`, in config order.
pub fn matching<'a>(actions: &'a [ActionDef], cx: &Context) -> Vec<&'a ActionDef> {
    actions.iter().filter(|a| a.check(cx).is_ok()).collect()
}

/// An action name that names no action.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("no action named {name:?}{}", known_list(.known))]
pub struct UnknownAction {
    /// The name.
    pub name: String,
    /// The names there are.
    pub known: Vec<String>,
}

fn known_list(known: &[String]) -> String {
    if known.is_empty() {
        " (actions: in the config has none)".to_owned()
    } else {
        format!(" (there are: {})", known.join(", "))
    }
}

/// The action named `name`: what `:run`, `tde run`, and later `menus:` and `keys:`,
/// resolve a name with.
pub fn find<'a>(actions: &'a [ActionDef], name: &str) -> Result<&'a ActionDef, UnknownAction> {
    actions
        .iter()
        .find(|a| a.name == name)
        .ok_or_else(|| UnknownAction {
            name: name.to_owned(),
            known: actions.iter().map(|a| a.name.clone()).collect(),
        })
}

/// The checks on `actions:` a parse cannot make: names are unique (also with `-`
/// read as `_`, as Rex names them), `auto` has events, `files` are relative globs,
/// and no two actions share a key.
pub fn validate(actions: &[ActionDef]) -> Result<(), (String, String)> {
    let mut names = BTreeSet::new();
    let mut keys: BTreeMap<Key, &str> = BTreeMap::new();
    for a in actions {
        let at = format!("actions[{}]", a.name);
        if !names.insert(a.name.as_str()) {
            return Err((at, format!("action {:?} is defined twice", a.name)));
        }
        // Rex action names cannot hold `-`: `tde keys export rex` writes `_` for it,
        // so two names that differ only there would bind one Rex action.
        if let Some(other) = actions
            .iter()
            .take_while(|o| !std::ptr::eq(*o, a))
            .find(|o| o.name != a.name && o.name.replace('-', "_") == a.name.replace('-', "_"))
        {
            return Err((
                at,
                format!(
                    "actions {:?} and {:?} differ only in - and _, which name the same \
                     Rex action; rename one",
                    other.name, a.name
                ),
            ));
        }
        if a.auto && a.on.is_empty() {
            return Err((
                at,
                format!("action {:?}: auto opens it on its events; set on", a.name),
            ));
        }
        a.when
            .validate()
            .map_err(|e| (at.clone(), format!("action {:?}: {e}", a.name)))?;
        if let Some(k) = &a.key
            && let Some(other) = keys.insert(k.key(), &a.name)
        {
            return Err((
                at,
                format!(
                    "action {:?}: key {} is also {other:?}'s",
                    a.name,
                    k.as_str()
                ),
            ));
        }
    }
    Ok(())
}

/// A `files` glob: relative, no `..`, no empty part.
fn check_glob(glob: &str) -> Result<(), String> {
    let bad = glob.is_empty()
        || glob.starts_with('/')
        || glob.starts_with('~')
        || glob.split('/').any(|p| p.is_empty() || p == "..");
    if bad {
        Err(format!(
            "files: {glob:?} must be a relative path or glob in the checkout"
        ))
    } else {
        Ok(())
    }
}

/// Whether `glob` (parts split by `/`, each with `*` and `?`) names something under
/// `top`. A `*` or `?` does not match a leading `.` unless the part starts with one.
pub fn files_present(top: &Path, glob: &str) -> bool {
    fn walk(dir: &Path, parts: &[&str]) -> bool {
        let Some((first, rest)) = parts.split_first() else {
            return true;
        };
        if !first.contains(['*', '?']) {
            let p = dir.join(first);
            return if rest.is_empty() {
                p.exists()
            } else {
                p.is_dir() && walk(&p, rest)
            };
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return false;
        };
        entries.flatten().any(|e| {
            let name = e.file_name();
            let Some(name) = name.to_str() else {
                return false;
            };
            glob_match(first, name)
                && (rest.is_empty() || (e.path().is_dir() && walk(&e.path(), rest)))
        })
    }
    let parts: Vec<&str> = glob.split('/').collect();
    walk(top, &parts)
}

/// Whether one path part `name` matches `pattern`: `*` any run, `?` any one
/// character, everything else itself.
fn glob_match(pattern: &str, name: &str) -> bool {
    if name.starts_with('.') && !pattern.starts_with('.') {
        return false;
    }
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    // The classic two-pointer match with a single backtrack point.
    let (mut pi, mut ni) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ni));
            pi += 1;
        } else if let Some((sp, sn)) = star {
            pi = sp + 1;
            ni = sn + 1;
            star = Some((sp, sn + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// A git checkout, as [`Facts::checkout`] reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Checkout {
    /// Its top directory.
    pub worktree: String,
    /// The main clone's directory: the same as `worktree` unless this is a linked
    /// worktree.
    pub main: String,
    /// The branch checked out; `None` when detached.
    pub branch: Option<String>,
    /// `origin`'s URL.
    pub remote: Option<String>,
    /// The forge `origin` is on when its host name does not say
    /// ([`Forge::of_spice_config`]): a self-hosted GitLab.
    pub forge: Option<Forge>,
}

impl Checkout {
    /// Whether it is a linked worktree rather than the main clone.
    pub fn is_linked(&self) -> bool {
        self.worktree != self.main
    }
}

/// What git knows of a directory. The adapters implement it by running git; tests
/// and `--fake` answer from fixtures.
pub trait Facts {
    /// The checkout `dir` is in, `None` when it is in none.
    fn checkout(&self, dir: &str) -> Option<Checkout>;
    /// The number of the change request of the branch checked out at `dir`: `36`
    /// for `!36` or `#36`. `None` when it has none or it cannot be read.
    fn change(&self, dir: &str) -> Option<String>;
}

/// Facts that know nothing: no row is in a checkout.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoFacts;

impl Facts for NoFacts {
    fn checkout(&self, _: &str) -> Option<Checkout> {
        None
    }
    fn change(&self, _: &str) -> Option<String> {
        None
    }
}

/// What an action is run on: the row picked, or the pane you are in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Context {
    /// What the row is.
    pub kind: Option<EntityKind>,
    /// Its state.
    pub state: Option<State>,
    /// The host it is on.
    pub host: Option<String>,
    /// Whether that host is this machine: only then is git asked about `dir`.
    pub local: bool,
    /// Its directory: a pane's cwd, a session's first pane's, a clone's.
    pub dir: Option<String>,
    /// The checkout `dir` is in, once [`Context::probe`] has read it.
    pub checkout: Option<Checkout>,
    /// Values a surface or `--set` gives, over what the row says: `file`, `plan`,
    /// and any other variable.
    pub values: BTreeMap<Var, String>,
}

impl Context {
    /// Read what git knows of the row's directory, on a local row: its checkout,
    /// and its change request when `change` says an action needs it.
    pub fn probe(&mut self, facts: &dyn Facts, change: bool) {
        if !self.local {
            return;
        }
        let Some(dir) = self.dir.as_deref() else {
            return;
        };
        self.checkout = facts.checkout(dir);
        if change
            && !self.values.contains_key(&Var::Mr)
            && let Some(top) = self.checkout.as_ref().map(|c| c.worktree.clone())
            && let Some(n) = facts.change(&top)
        {
            self.values.insert(Var::Mr, n);
        }
    }

    /// The value of `var` here, `None` when it has none. An empty value is none, set
    /// or not: `--set mr=` hides an action that needs `{mr}`, here as in
    /// [`ActionDef::prepare`].
    pub fn value(&self, var: Var) -> Option<String> {
        if let Some(v) = self.values.get(&var) {
            return Some(v.clone()).filter(|v| !v.is_empty());
        }
        let checkout = self.checkout.as_ref();
        match var {
            Var::Worktree => checkout.map(|c| c.worktree.clone()),
            Var::Branch => checkout.and_then(|c| c.branch.clone()),
            Var::Repo => checkout
                .and_then(|c| c.remote.as_deref())
                .and_then(crate::model::remote_key)
                .and_then(|k| k.split_once('/').map(|(_, path)| path.to_owned())),
            Var::Host => self.host.clone(),
            Var::File | Var::Mr | Var::Plan => None,
        }
        .filter(|v| !v.is_empty())
    }

    /// The forge of the checkout's `origin`.
    pub fn forge(&self) -> Option<Forge> {
        let c = self.checkout.as_ref()?;
        Forge::of_remote(c.remote.as_deref()?).or(c.forge)
    }

    /// Whether the row is of `kind`.
    pub fn is(&self, kind: Kind) -> bool {
        use EntityKind as E;
        match kind {
            Kind::Mr => self.value(Var::Mr).is_some(),
            Kind::Session => self.kind == Some(E::Session),
            Kind::Agent => self.kind == Some(E::Agent),
            Kind::Project => self.kind == Some(E::Project),
            Kind::Worktree => self.kind == Some(E::Worktree),
            Kind::Pane => self.kind == Some(E::Pane),
            Kind::Conversation => self.kind == Some(E::Conversation),
            Kind::WorkItem => self.kind == Some(E::WorkItem),
            Kind::Host => self.kind == Some(E::Host),
        }
    }
}

#[cfg(test)]
mod tests;
