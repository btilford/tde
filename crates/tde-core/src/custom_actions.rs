//! Custom actions, `actions:` in the config file (decisions 53 and 53a): your own
//! tools (tuicr, lazygit, `gh dash`, lazydocker …) opened in the context of the row
//! you picked or the pane you are in.
//!
//! An action is a `name`, a `run` template, a `when` that says where it applies,
//! where it `open`s (a popup or a split), an optional `key` after `prefix a x`, and
//! the events it is suggested on (`on`, `auto`).
//!
//! The rules that keep a template safe ([`RunTemplate`]):
//!
//! - Every variable the template uses reaches the command as an environment
//!   variable: `{file}` as `TDE_FILE`, `{worktree}` as `TDE_WORKTREE` ([`Var::env`]).
//!   tde writes the line `sh -c` runs as `TDE_FILE='…'; export TDE_FILE;`, a
//!   newline, then the template. That prefix is tde's alone: the names are its own
//!   and every value is single-quoted ([`shell_quote`]). A template with shell
//!   syntax reads the value as `"$TDE_FILE"`, which the shell never reads as code.
//! - `{file}` and the other placeholders are for simple command lines only. In a
//!   template with one, every other character must be a letter, a digit, a blank
//!   or one of `- _ . / : = , @ % + ; & | < >`, and `<<` is refused: no quote, `$`,
//!   backslash, bracket, brace or `#` that would make the shell read a value
//!   placed there as anything but one word. A placeholder is replaced by its
//!   single-quoted value. Any other template is refused when the config loads,
//!   with its line and column, and told to use `"$TDE_…"` instead.
//! - A variable is needed when the template names it as `{file}` or mentions
//!   `TDE_FILE`. One with no value hides the action: it is never run with an empty
//!   one ([`ActionDef::prepare`]).
//!
//! tde does not read the shell's grammar: the line `sh -c` runs is the prefix plus
//! the template, as written.
//!
//! What a surface knows of its row is a [`Context`]; what git knows of the row's
//! directory comes from a [`Facts`], which the adapters implement by running git,
//! so nothing here starts a process.
//!
//! ## Remote rows
//!
//! A row on another host runs there ([`Via`]): through Rex's API on that server
//! (`rex -S <host>`) when the row is in a Rex session and Rex knows the host, else
//! through `ssh -t -- <host>` when the ssh config names it as a `Host`. Any other
//! host hides the action. Over ssh, the script `sh -c` runs is `cd -- '<dir>' ||
//! exit 1`, a newline, then the line above, unchanged; the remote login shell reads
//! it as one word quoted with [`crate::observe::sh_quote`], which reads the same in
//! sh and in fish. Nothing is read with git on the far side: `{worktree}` and
//! `{branch}` come from the snapshot, and `{repo}`, `{mr}`, `in`, `remote` and
//! `files` hide the action.
//!
//! ## References to actions
//!
//! `menus:` and `keys:` name actions ([`binds`]). Their names are checked with
//! [`find`], from [`crate::Config::validate_with`], which knows the file each entry
//! came from; the layered loader's positions ([`crate::layers::Layered::origin`])
//! name its line and column. An action's own `key` and `bind:` keys are checked by
//! the key grammar ([`crate::keys::parse_keys`]) as the file is parsed.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::keys::{Key, parse_keys};
use crate::observe::{check_word, sh_quote};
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

    /// The environment variable the action's command reads it from: `TDE_FILE`.
    pub fn env(self) -> String {
        format!("TDE_{}", self.name().to_ascii_uppercase())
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
    /// Every variable it needs: a placeholder, or its `TDE_` name in the text.
    vars: BTreeSet<Var>,
}

/// Whether `c` may stand beside a placeholder: no character the shell reads as
/// quoting, expansion, a glob, a comment or a grouping.
fn plain(c: char) -> bool {
    c.is_ascii_alphanumeric() || " \t\n-_./:=,@%+;&|<>".contains(c)
}

impl RunTemplate {
    /// Parse `text`. An error says what is wrong, for the config's message.
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.trim().is_empty() {
            return Err("run is empty".to_owned());
        }
        let chars: Vec<char> = text.chars().collect();
        let mut parts = Vec::new();
        let mut lit = String::new();
        // The characters outside placeholders, each with its line and column, for
        // the check a template with a placeholder gets.
        let mut outside: Vec<(char, usize, usize)> = Vec::new();
        let (mut line, mut col) = (1, 1);
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            let next = chars.get(i + 1).copied();
            let width = if (c == '{' || c == '}') && next == Some(c) {
                // `{{` and `}}` are literal braces wherever they are.
                lit.push(c);
                outside.push((c, line, col));
                2
            } else if let Some(var) = placeholder(&chars, i)? {
                if !lit.is_empty() {
                    parts.push(Part::Lit(std::mem::take(&mut lit)));
                }
                parts.push(Part::Var(var));
                var.name().len() + 2
            } else {
                lit.push(c);
                outside.push((c, line, col));
                1
            };
            for &c in &chars[i..i + width] {
                if c == '\n' {
                    (line, col) = (line + 1, 1);
                } else {
                    col += 1;
                }
            }
            i += width;
        }
        if !lit.is_empty() {
            parts.push(Part::Lit(lit));
        }
        let placed: BTreeSet<Var> = parts
            .iter()
            .filter_map(|p| match p {
                Part::Var(v) => Some(*v),
                Part::Lit(_) => None,
            })
            .collect();
        if !placed.is_empty() {
            let bad = outside.iter().enumerate().find(|(k, (c, ..))| {
                !plain(*c) || (*c == '<' && outside.get(k + 1).is_some_and(|n| n.0 == '<'))
            });
            if let Some((_, &(c, line, col))) = bad {
                let what = if c == '<' {
                    "`<<`".to_owned()
                } else if c.is_ascii_graphic() {
                    format!("`{c}`")
                } else {
                    format!("{c:?}")
                };
                let instead = placed
                    .iter()
                    .map(|v| format!("\"${}\" instead of {v}", v.env()))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(format!(
                    "line {line} column {col} of run: {what} is shell syntax, and {{…}} \
                     placeholders are only for simple command lines (letters, digits, \
                     blanks and - _ . / : = , @ % + ; & | < >). Use {instead}: tde sets \
                     it in the environment"
                ));
            }
        }
        let vars = Var::ALL
            .into_iter()
            .filter(|v| placed.contains(v) || text.contains(&v.env()))
            .collect();
        Ok(Self {
            text: text.to_owned(),
            parts,
            vars,
        })
    }

    /// The template as written.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The variables it needs, each once, in the order [`Var::ALL`] lists them: the
    /// placeholders it has and the `TDE_` names it mentions.
    pub fn vars(&self) -> BTreeSet<Var> {
        self.vars.clone()
    }

    /// The command line `sh -c` runs: every variable it needs set and exported as
    /// `TDE_…='value'`, a newline, then the template with each placeholder replaced
    /// by its quoted value. `Err` names the first variable that has no value (or
    /// one that holds a NUL, which no argument can).
    pub fn expand(&self, value: impl Fn(Var) -> Option<String>) -> Result<String, Var> {
        let mut values = BTreeMap::new();
        for v in &self.vars {
            let val = value(*v).filter(|s| !s.is_empty() && !s.contains('\0'));
            values.insert(*v, val.ok_or(*v)?);
        }
        let mut out = String::new();
        if !values.is_empty() {
            for (v, val) in &values {
                out.push_str(&format!("{}={}; ", v.env(), shell_quote(val)));
            }
            let names: Vec<String> = values.keys().map(|v| v.env()).collect();
            out.push_str(&format!("export {};\n", names.join(" ")));
        }
        for p in &self.parts {
            match p {
                Part::Lit(l) => out.push_str(l),
                Part::Var(v) => out.push_str(&shell_quote(&values[v])),
            }
        }
        Ok(out)
    }
}

/// The variable a placeholder at `i` names: `{name}`, lowercase letters, not after
/// a `$` (`${HOME}` is the shell's own). `Err` for a name tde has no variable for.
fn placeholder(chars: &[char], i: usize) -> Result<Option<Var>, String> {
    if chars[i] != '{' || (i > 0 && chars[i - 1] == '$') {
        return Ok(None);
    }
    let Some(len) = chars[i + 1..].iter().position(|&c| c == '}') else {
        return Ok(None);
    };
    let name: String = chars[i + 1..i + 1 + len].iter().collect();
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_lowercase()) {
        return Ok(None);
    }
    Var::from_name(&name).map(Some).ok_or_else(|| {
        format!(
            "unknown variable {{{name}}}: the variables are {} (write {{{{ and }}}} for a \
             literal brace)",
            Var::ALL.map(|v| v.to_string()).join(" ")
        )
    })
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

/// [`Event`] and its names from one list: each variant's serde name is the one
/// [`Event::name`] gives, so the config, the log and the messages never disagree.
macro_rules! events {
    ($($(#[doc = $doc:literal])* $variant:ident = $name:literal,)*) => {
        /// An event an action is suggested on (`on:`), as the hook event log records it
        /// (decision 25): `agent.done` is an agent's finished turn, the others come from
        /// `tde hook tde <event>`.
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
            JsonSchema,
        )]
        pub enum Event {
            $($(#[doc = $doc])* #[serde(rename = $name)] $variant,)*
        }

        impl Event {
            /// Every event, in the order the docs list them.
            pub const ALL: &'static [Self] = &[$(Self::$variant,)*];

            /// The name the config and the log write: `agent.done`.
            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }
        }
    };
}

events! {
    /// An agent finished.
    AgentDone = "agent.done",
    /// A change request was opened.
    MrOpened = "mr.opened",
    /// A pipeline failed.
    PipelineFailed = "pipeline.failed",
    /// A plan changed.
    PlanChanged = "plan.changed",
}

impl Event {
    /// The event named `name`, `None` for any other word.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|e| e.name() == name)
    }

    /// Whether `tde hook tde` writes it: every event but an agent's finished turn,
    /// which its own hooks report.
    pub const fn is_notice(self) -> bool {
        !matches!(self, Self::AgentDone)
    }
}

impl fmt::Display for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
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
    /// The command, run by `sh -c` in the row's checkout (or its directory). Each
    /// variable it uses is in the environment as `TDE_WORKTREE` `TDE_REPO`
    /// `TDE_BRANCH` `TDE_FILE` `TDE_MR` `TDE_PLAN` `TDE_HOST`: read it as
    /// `"$TDE_FILE"`. A simple command line may write `{file}` instead, put in
    /// quoted; one with shell syntax (quotes, `$`, brackets …) may not. A variable
    /// with no value hides the action.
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
    /// `plan.changed`. The nav and the status bar offer it on one key (`!`, and
    /// `prefix a !`) when one happens in a pane it applies to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on: Vec<Event>,
    /// Open on its `on` events without asking, once, beside the event's pane and
    /// without taking focus; at most once per row every five minutes. In zellij,
    /// which cannot open a pane without focus, it is only suggested. Needs `on`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto: bool,
    /// The menus it is in, after what `menus:` lists: `[portal, nav, context]`.
    /// Unset: the portal's, when `menus.portal` is unset. `[]`: none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub menu: Option<Vec<binds::Surface>>,
    /// More keys that run it, after `keys:`: `g` (after `prefix a x`, like `key`)
    /// or `{key: G, scope: nav}`, the scope `global`, `root`, `portal`, `nav` or
    /// `context`. A key tde binds there by default needs `override: true`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bind: Vec<binds::Bind>,
}

fn action_name<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let name = String::deserialize(d)?;
    check_name(&name).map_err(serde::de::Error::custom)?;
    Ok(name)
}

/// Whether `name` is an action name: letters, digits, `-` and `_`, starting with a
/// letter or digit. A `:` is kept for tde's own (`tde:kill`).
fn check_name(name: &str) -> Result<(), String> {
    if name == "none" {
        return Err(
            "action name \"none\": none unbinds a key under keys:, so it cannot name an action"
                .to_owned(),
        );
    }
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
    /// The row is on another host and the action cannot run there: why.
    Remote(String),
}

impl fmt::Display for Hidden {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::When(why) => write!(f, "{why}"),
            Self::Missing(v) => write!(f, "{v} has no value here"),
            Self::Remote(why) => write!(f, "{why}"),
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
    /// The command line `sh -c` runs: the variables set and exported, each value
    /// quoted, then the template. Over ssh, the whole `ssh -t -- <host> '…'` line,
    /// as a POSIX shell or fish would read it.
    pub line: String,
    /// The program and its arguments: `sh -c <line>`, or `ssh -t -- <host> <word>`
    /// on a remote row reached by ssh. Never read by a shell here.
    pub argv: Vec<String>,
    /// Where it runs: `{worktree}` (the checkout's top directory, or what `--set
    /// worktree=…` gives), else the row's directory. On a Rex server, a directory
    /// there; over ssh, `None` (the script changes to it on the host).
    pub cwd: Option<String>,
    /// Where it opens.
    pub open: Open,
    /// How it reaches the row's host; `None` on this machine.
    pub via: Option<Via>,
    /// Whether it takes focus when it opens. `false` for an `auto` action opened on
    /// its event: a tmux split or window opened with `-d`, a Rex block with focus
    /// off. A tmux popup always takes the client, so a popup opens as a window.
    pub focus: bool,
}

impl Default for Prepared {
    /// Nothing to run yet, opening as a popup that takes focus: what a literal
    /// fills in with `..Prepared::default()`.
    fn default() -> Self {
        Self {
            name: String::new(),
            title: String::new(),
            line: String::new(),
            argv: Vec::new(),
            cwd: None,
            open: Open::default(),
            via: None,
            focus: true,
        }
    }
}

/// How a remote row's action reaches its host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Via {
    /// `ssh -t -- <host> …`: a `Host` the ssh config names.
    Ssh {
        /// The host, as the ssh config names it.
        host: String,
    },
    /// Rex's API on another server (`rex -S <server>`): a floating layer in
    /// `session`, or a split beside `block`.
    Rex {
        /// The server, a host label `rex hosts` lists.
        server: String,
        /// The Rex session the row is in, its id there.
        session: String,
        /// The block the row is, when it is one: what a split opens beside.
        block: Option<String>,
    },
}

/// What tde knows of the ways to a host ([`Facts::reach`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Reach {
    /// Rex knows it: a host label `rex hosts` lists.
    pub rex: bool,
    /// The ssh config names it as a `Host`.
    pub ssh: bool,
}

/// The Rex session (and block) a row is in, read from its item ids.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RexAt {
    /// The host the ids name: a row's action runs through Rex only when it is the
    /// row's own.
    pub host: String,
    /// The session's id on its server.
    pub session: String,
    /// The block's id, when the row is a pane.
    pub block: Option<String>,
}

impl RexAt {
    /// The Rex session of a session item id (`session:<host>:rex/<session>`), with
    /// the block of a pane item id (`pane:<host>:rex/<session>/<block>`) in it.
    /// With both, the session is the session id's whole key (it may hold a `/`)
    /// and the pane id must be on the same host and in that session; with only a
    /// pane id, the block is what follows its last `/`. `None` when neither is a
    /// Rex item.
    pub fn of_ids(session: Option<&str>, pane: Option<&str>) -> Option<Self> {
        /// `<kind>:<host>:rex/<rest>` as its host and rest.
        fn split<'a>(id: &'a str, kind: &str) -> Option<(&'a str, &'a str)> {
            let rest = id.strip_prefix(kind)?.strip_prefix(':')?;
            let (host, rest) = rest.split_once(":rex/")?;
            (!host.is_empty() && !rest.is_empty()).then_some((host, rest))
        }
        let at = |host: &str, session: &str, block: Option<&str>| Self {
            host: host.to_owned(),
            session: session.to_owned(),
            block: block.filter(|b| !b.is_empty()).map(str::to_owned),
        };
        let pane = pane.and_then(|p| split(p, "pane"));
        match (session.and_then(|s| split(s, "session")), pane) {
            (Some((host, s)), Some((pane_host, rest))) if pane_host == host => {
                let block = rest.strip_prefix(s).and_then(|r| r.strip_prefix('/'));
                Some(at(host, s, block))
            }
            (Some((host, s)), _) => Some(at(host, s, None)),
            (None, Some((host, rest))) => {
                let (s, b) = rest.rsplit_once('/')?;
                (!s.is_empty()).then(|| at(host, s, Some(b)))
            }
            (None, None) => None,
        }
    }
}

/// The word ssh hands the login shell on the host for `script`, a POSIX `sh`
/// script. That shell may be sh, bash, zsh, fish, csh or tcsh, and they disagree
/// on quoting: csh takes no newline inside quotes, expands `!` in them, and fish
/// reads a backslash inside single quotes. So the script never appears in the word
/// as text. Each byte is a printf octal escape (`\\101`, the backslash doubled
/// outside quotes, which every one of them reads as one backslash), and a fixed
/// decoder in single quotes, with no `!`, backslash, quote or newline in it, has
/// `printf` turn them back into the exact bytes and `sh -c` run them. POSIX
/// printf is on every host; base64 is not, and its decode flag differs.
///
/// `None` for a script no word can carry whole: one with a NUL (which `sh` would
/// cut it at), or one whose word is longer than [`REMOTE_WORD_MAX`]. Never a word
/// that drops a byte.
pub fn remote_word(script: &str) -> Option<String> {
    if script.contains('\0') {
        return None;
    }
    let mut word = String::from(r#"sh -c 'exec sh -c "$(printf "$1")" sh' sh "#);
    for b in script.bytes() {
        word.push_str(&format!(r"\\{b:03o}"));
    }
    (word.len() <= REMOTE_WORD_MAX).then_some(word)
}

/// The longest ssh command word tde builds: Linux takes one argument of at most
/// 128 KiB, and each byte of the script takes five here.
pub const REMOTE_WORD_MAX: usize = 100 * 1024;

impl ActionDef {
    /// Whether it is offered for `cx`: `Err` says why not.
    pub fn check(&self, cx: &Context) -> Result<(), Hidden> {
        if !cx.local {
            self.remote(cx)?;
        }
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
        // `{worktree}`'s value, so `--set worktree=…` moves both together.
        let cwd = cx
            .value(Var::Worktree)
            .or_else(|| cx.dir.clone().filter(|d| !d.is_empty()));
        let mut p = Prepared {
            name: self.name.clone(),
            title: format!("tde · {}", self.name),
            argv: vec!["sh".to_owned(), "-c".to_owned(), line.clone()],
            line,
            cwd,
            open: self.open,
            via: None,
            ..Prepared::default()
        };
        if cx.local {
            return Ok(p);
        }
        match cx.via.clone() {
            Some(Via::Ssh { host }) => {
                // The script `sh -c` runs on the host: into the directory (which
                // [`ActionDef::remote`] made sure of), then the line as it runs
                // here. Its values are already quoted for that `sh`
                // ([`shell_quote`]); [`remote_word`] carries it through whatever
                // login shell ssh hands it to, and [`sh_quote`] quotes the ssh line
                // `--print` shows for a shell here.
                let dir = p.cwd.take().unwrap_or_default();
                let script = format!("cd -- {} || exit 1\n{}", shell_quote(&dir), p.line);
                let Some(word) = remote_word(&script) else {
                    if dir.contains('\0') {
                        return Err(Hidden::Missing(Var::Worktree));
                    }
                    return Err(Hidden::Remote(format!(
                        "its command is {} bytes, too long to send over ssh (at most \
                         about {} KiB)",
                        script.len(),
                        REMOTE_WORD_MAX / 5 / 1024
                    )));
                };
                p.line = format!("ssh -t -- {} {}", sh_quote(&host), sh_quote(&word));
                p.argv = ["ssh", "-t", "--", host.as_str(), word.as_str()]
                    .map(str::to_owned)
                    .into();
                p.via = Some(Via::Ssh { host });
            }
            Some(via @ Via::Rex { .. }) => p.via = Some(via),
            None => return Err(self.remote(cx).err().unwrap_or_else(|| unreachable(cx))),
        }
        Ok(p)
    }

    /// Why it cannot run on `cx`, a row on another host: no host, a host that is no
    /// plain name, a `when` or variable that needs git there, or no way to reach it.
    fn remote(&self, cx: &Context) -> Result<(), Hidden> {
        let Some(host) = cx.host.as_deref().filter(|h| !h.is_empty()) else {
            return Err(Hidden::Missing(Var::Host));
        };
        check_word("host", host)
            .map_err(|e| Hidden::Remote(format!("{e}, so tde does not run on it")))?;
        let w = &self.when;
        if w.inside.is_some() || !w.remote.is_empty() || !w.files.is_empty() {
            return Err(Hidden::Remote(format!(
                "its when reads git or files, which tde does not do on {host}"
            )));
        }
        if let Some(at) = cx.rex.as_ref().filter(|at| at.host != host) {
            return Err(Hidden::Remote(format!(
                "its Rex ids name the host {:?}, not {host}",
                at.host
            )));
        }
        // A remote command runs in the row's directory or not at all: with none it
        // would run wherever the login lands.
        if cx.value(Var::Worktree).is_none() && cx.dir.as_deref().is_none_or(str::is_empty) {
            return Err(Hidden::Missing(Var::Worktree));
        }
        if cx.via.is_none() {
            return Err(unreachable(cx));
        }
        Ok(())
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

/// Why a remote row's host cannot be reached.
fn unreachable(cx: &Context) -> Hidden {
    Hidden::Remote(format!(
        "{} is neither a Rex host nor a Host in the ssh config",
        cx.host.as_deref().unwrap_or("its host")
    ))
}

/// Whether any action is `on` an event: without one there is nothing to suggest,
/// and no surface reads the log or git for suggestions.
pub fn suggests(actions: &[ActionDef]) -> bool {
    actions.iter().any(|a| !a.on.is_empty())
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

/// The action named `name`: what `:run`, `tde run`, `menus:` and `keys:` resolve a
/// name with.
pub fn find<'a>(actions: &'a [ActionDef], name: &str) -> Result<&'a ActionDef, UnknownAction> {
    actions
        .iter()
        .find(|a| a.name == name)
        .ok_or_else(|| UnknownAction {
            name: name.to_owned(),
            known: actions.iter().map(|a| a.name.clone()).collect(),
        })
}

/// An action's name as Rex reads it, `-` written `_`: two names the same here are
/// one Rex action (`tde_run_<name>`).
pub fn rex_name(name: &str) -> String {
    name.replace('-', "_")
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
            .find(|o| o.name != a.name && rex_name(&o.name) == rex_name(&a.name))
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
pub fn glob_match(pattern: &str, name: &str) -> bool {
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
    /// The ways to `host`, a remote row's: whether Rex knows it as a server, and
    /// whether the ssh config names it. None by default.
    fn reach(&self, host: &str) -> Reach {
        let _ = host;
        Reach::default()
    }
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

/// What an action is run on: the row picked, or the pane you are in. The default
/// is a row on this machine that says nothing of itself.
#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// and any other variable. On a remote row, the surface puts `{worktree}` and
    /// `{branch}` here from the snapshot.
    pub values: BTreeMap<Var, String>,
    /// The Rex session and block the row is in, when it is a Rex item.
    pub rex: Option<RexAt>,
    /// How a remote row is reached, once [`Context::probe`] has asked.
    pub via: Option<Via>,
}

impl Default for Context {
    fn default() -> Self {
        Self {
            kind: None,
            state: None,
            host: None,
            local: true,
            dir: None,
            checkout: None,
            values: BTreeMap::new(),
            rex: None,
            via: None,
        }
    }
}

impl Context {
    /// Read what git knows of the row's directory, on a local row: its checkout,
    /// and its change request when `change` says an action needs it. On a remote
    /// row, git is not asked: only how its host is reached ([`Via`]).
    pub fn probe(&mut self, facts: &dyn Facts, change: bool) {
        if !self.local {
            self.via = self.reach(facts);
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

    /// How this remote row's host is reached: Rex when the row is in a Rex session
    /// and Rex knows the host, else ssh when the ssh config names it. A host that is
    /// no plain name is never asked about.
    fn reach(&self, facts: &dyn Facts) -> Option<Via> {
        let host = self.host.as_deref()?;
        check_word("host", host).ok()?;
        let reach = facts.reach(host);
        match &self.rex {
            Some(at) if at.host != host => None,
            Some(at) if reach.rex => Some(Via::Rex {
                server: host.to_owned(),
                session: at.session.clone(),
                block: at.block.clone(),
            }),
            _ if reach.ssh => Some(Via::Ssh {
                host: host.to_owned(),
            }),
            _ => None,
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

pub mod binds;
pub mod presets;
pub mod suggest;

#[cfg(test)]
mod tests;
