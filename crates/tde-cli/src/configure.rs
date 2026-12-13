//! `tde configure [section]`: a few questions that fill in `config.yaml` (decision 44).
//!
//! - It starts from the file as it is, or from what `tde config init` writes when there
//!   is none (decision 55), and edits only the keys a section owns, line by line, so
//!   your comments and every other key stay as they were ([`crate::yaml_edit`]). Each
//!   edit is loaded back with the strict loader and must change that key and nothing
//!   else, or it is not made.
//! - It shows the diff and writes only after you confirm (`--yes` skips the question,
//!   `--dry-run` stops after the diff). With no terminal there is nobody to answer, so
//!   it refuses unless one of those is given, and then every question takes its default.
//! - A symlinked `config.yaml` (stow) is never replaced: it says where the link points
//!   and offers to write through it, print the YAML, or skip.
//! - It writes `config.yaml` only, never `config.d/` (decision 56).
//! - Agent hooks go through `tde setup <agent>`, which merges and never overwrites.
//! - First install: `tde setup` (what `mise run install` runs) writes the default file
//!   and then runs every section when it has a terminal. An update finds the file and
//!   asks nothing. `tde configure <section>` re-runs one section on demand.

use std::io::{self, BufRead, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Result;
use clap::{Args, ValueEnum};
use serde_json::{Map, Value};
use tde_core::Config;
use tde_core::config_example::SCHEMA_URL;

use crate::config_init::{Located, Through, locate, save, unified_diff};
use crate::setup::{self, Agent, SetupArgs, shown};
use crate::yaml_edit::{self, EditError};

/// The questions, in the order a first install asks them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Section {
    /// `default_mux`: the multiplexer tde uses outside tmux, Rex and zellij.
    #[value(alias = "mux")]
    Multiplexer,
    /// Remote hosts. Nothing to set yet: tde reads no hosts from the config.
    Hosts,
    /// The `dev` layout's context sidebar, the nav's status line, the preview layout.
    Layout,
    /// Agent status hooks, installed with `tde setup <agent>`.
    #[value(alias = "agent-hooks", alias = "agents")]
    Hooks,
    /// The key preset, the multiplexer prefix and tde's sub-prefix.
    Keys,
    /// The icon set.
    Theme,
    /// Your groups (`groups:`), matched by directory.
    Groups,
    /// Filling idle capacity. Nothing to set yet.
    Dispatch,
}

impl Section {
    const ALL: [Self; 8] = [
        Self::Multiplexer,
        Self::Hosts,
        Self::Layout,
        Self::Hooks,
        Self::Keys,
        Self::Theme,
        Self::Groups,
        Self::Dispatch,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::Multiplexer => "multiplexer",
            Self::Hosts => "hosts",
            Self::Layout => "layout",
            Self::Hooks => "agent hooks",
            Self::Keys => "keys",
            Self::Theme => "theme",
            Self::Groups => "groups",
            Self::Dispatch => "dispatch",
        }
    }
}

#[derive(Debug, Args)]
pub struct ConfigureArgs {
    /// Ask about one section only. Without one, every section, in order.
    #[arg(value_enum)]
    section: Option<Section>,
    /// Do not ask before writing (and write through a symlink). With no terminal,
    /// every question takes its default.
    #[arg(long, short = 'y')]
    yes: bool,
    /// Show the diff and stop: nothing is written and no hooks are installed. With no
    /// terminal, every question takes its default.
    #[arg(long)]
    dry_run: bool,
}

pub fn run(args: &ConfigureArgs, path: &Path) -> Result<ExitCode> {
    configure(path, args.section, args.yes, args.dry_run, None)
}

/// Every section, from `tde setup [--home DIR]` on a first install (it checks for a
/// terminal). Agent hooks then go under `home` too.
pub fn first_install(path: &Path, home: Option<&Path>) -> Result<ExitCode> {
    configure(path, None, false, false, home)
}

/// The agents `tde setup` knows: the agent, its name, its program, where hooks go.
const AGENTS: [(Agent, &str, &str, &str); 4] = [
    (
        Agent::Claude,
        "claude",
        "claude",
        "merge hooks into ~/.claude/settings.json",
    ),
    (
        Agent::Opencode,
        "opencode",
        "opencode",
        "a plugin in ~/.config/opencode/plugins/",
    ),
    (
        Agent::Pi,
        "pi",
        "pi",
        "an extension in ~/.pi/agent/extensions/",
    ),
    (
        Agent::Hermes,
        "hermes",
        "hermes",
        "a hooks: block in ~/.hermes/config.yaml",
    ),
];

fn configure(
    path: &Path,
    section: Option<Section>,
    yes: bool,
    dry_run: bool,
    home: Option<&Path>,
) -> Result<ExitCode> {
    let (through, old) = match locate(path)? {
        Located::Found { through, old } => (through, old),
        Located::Dangling(message) => {
            eprintln!("{message}");
            return Ok(ExitCode::FAILURE);
        }
    };
    let terminal = io::stdin().is_terminal();
    if !terminal && !yes && !dry_run {
        eprintln!(
            "tde: configure asks questions, and stdin is not a terminal, so there is nobody \
             to answer them: nothing written. Run it in a terminal, or pass --dry-run to see \
             what the defaults would write, or --yes to write them."
        );
        return Ok(ExitCode::FAILURE);
    }
    let base = old.clone().unwrap_or_else(Config::example);
    let mut draft = match Draft::new(base, path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!(
                "tde: {e}\ntde: configure edits a config that loads; fix it first \
                 (`tde config check`). Nothing written."
            );
            return Ok(ExitCode::FAILURE);
        }
    };
    let first_run = old.as_deref().is_none_or(|t| t == Config::example());
    let input: Option<Box<dyn BufRead>> = if terminal {
        Some(Box::new(io::stdin().lock()))
    } else {
        None
    };
    let mut wiz = Wizard {
        draft: &mut draft,
        ask: Ask { input },
        first_run,
        hooks: Vec::new(),
    };
    let sections: Vec<Section> = section.map_or_else(|| Section::ALL.to_vec(), |s| vec![s]);
    println!(
        "tde configure: {}. Enter keeps the answer in brackets; q at a choice, or Ctrl-D, \
         quits with nothing written.",
        shown(path)
    );
    for (n, s) in sections.iter().enumerate() {
        println!("\n── {}/{} {} ──", n + 1, sections.len(), s.name());
        if wiz.section(*s).is_err() {
            println!("quit: nothing written");
            return Ok(ExitCode::SUCCESS);
        }
    }
    let hooks = wiz.hooks;
    let mut ask = wiz.ask;
    let new = draft.finished();
    let changed = old.as_deref() != Some(new.as_str());

    if !changed && hooks.is_empty() {
        println!("\n{}: nothing to change", shown(path));
        return Ok(ExitCode::SUCCESS);
    }
    if changed {
        println!();
        if let Some(t) = &through {
            println!("{}", t.note);
        }
        print!(
            "{}",
            unified_diff(old.as_deref().unwrap_or(""), &new, &shown(path))
        );
    }
    if dry_run {
        for (_, name, _, _) in AGENTS.iter().filter(|a| hooks.contains(&a.0)) {
            println!("would run `tde setup {name}`");
        }
        println!("dry run: nothing written");
        return Ok(ExitCode::SUCCESS);
    }
    if changed {
        match decide(&mut ask, through.as_ref(), path, yes) {
            Ok(Decision::Write) => save(path, through.as_ref(), old.as_deref(), &new)?,
            Ok(Decision::Print) => print!("{new}"),
            Ok(Decision::Skip) => println!("{}: not written", shown(path)),
            Err(Quit) => {
                println!("quit: nothing written");
                return Ok(ExitCode::SUCCESS);
            }
        }
    }
    let mut code = ExitCode::SUCCESS;
    for (agent, name, _, _) in AGENTS.iter().filter(|a| hooks.contains(&a.0)) {
        println!("\ntde setup {name}");
        match setup::run(&SetupArgs::install(*agent, home.map(Path::to_owned)), None) {
            Ok(c) if c == ExitCode::SUCCESS => {}
            Ok(c) => code = c,
            Err(e) => {
                eprintln!("tde: tde setup {name}: {e:#}");
                code = ExitCode::FAILURE;
            }
        }
    }
    Ok(code)
}

enum Decision {
    Write,
    Print,
    Skip,
}

fn decide(
    ask: &mut Ask,
    through: Option<&Through>,
    path: &Path,
    yes: bool,
) -> Result<Decision, Quit> {
    if yes {
        return Ok(Decision::Write);
    }
    if let Some(t) = through {
        println!("It is a link, so writing goes into {}.", shown(&t.write_to));
        let a = ask.choose(
            "w write through the link, p print the YAML, n skip",
            &["w", "p", "n"],
            "n",
        )?;
        return Ok(match a.as_str() {
            "w" => Decision::Write,
            "p" => Decision::Print,
            _ => Decision::Skip,
        });
    }
    Ok(if ask.yes_no(&format!("Write {}?", shown(path)), false)? {
        Decision::Write
    } else {
        Decision::Skip
    })
}

/// The user quit: nothing is written.
#[derive(Debug)]
struct Quit;

/// Questions on stdin, or (`input` is `None`, no terminal) every default.
struct Ask {
    input: Option<Box<dyn BufRead>>,
}

impl Ask {
    fn text(&mut self, prompt: &str, default: &str) -> Result<String, Quit> {
        let Some(input) = self.input.as_mut() else {
            println!("{prompt} {default}  (no terminal: the default)");
            return Ok(default.to_owned());
        };
        if default.is_empty() {
            print!("{prompt} ");
        } else {
            print!("{prompt} [{default}] ");
        }
        let _ = io::stdout().flush();
        let mut line = String::new();
        match input.read_line(&mut line) {
            Ok(0) | Err(_) => {
                println!();
                Err(Quit)
            }
            Ok(_) => {
                let t = line.trim();
                Ok(if t.is_empty() { default } else { t }.to_owned())
            }
        }
    }

    /// One of `options` (a unique start of one will do); `q` quits.
    fn choose(&mut self, prompt: &str, options: &[&str], default: &str) -> Result<String, Quit> {
        let prompt = format!("{prompt} ({})", options.join(", "));
        loop {
            let a = self.text(&prompt, default)?;
            if a == "q" {
                return Err(Quit);
            }
            let hits: Vec<&&str> = options.iter().filter(|o| o.starts_with(&a)).collect();
            if let Some(exact) = options.iter().find(|o| **o == a) {
                return Ok((*exact).to_owned());
            }
            if let [one] = hits.as_slice() {
                return Ok((**one).to_owned());
            }
            println!("  one of: {}", options.join(", "));
        }
    }

    fn yes_no(&mut self, prompt: &str, default: bool) -> Result<bool, Quit> {
        loop {
            let a = self.text(&format!("{prompt} (y/n)"), if default { "y" } else { "n" })?;
            match a.to_ascii_lowercase().as_str() {
                "y" | "yes" => return Ok(true),
                "n" | "no" => return Ok(false),
                "q" => return Err(Quit),
                _ => println!("  y or n"),
            }
        }
    }
}

/// The config text being edited, and what it loads to.
struct Draft {
    text: String,
    path: PathBuf,
    /// The config the text loads to, as JSON.
    json: Value,
}

impl Draft {
    fn new(text: String, path: &Path) -> Result<Self> {
        let json = serde_json::to_value(Config::parse(&text, path)?)?;
        Ok(Self {
            text,
            path: path.to_owned(),
            json,
        })
    }

    fn get(&self, segs: &[&str]) -> Option<&Value> {
        segs.iter().try_fold(&self.json, |v, s| v.get(s))
    }

    /// `expected` as the loader would give it back: defaults filled in.
    fn normalize(expected: Value) -> Result<Value, String> {
        let c: Config = serde_json::from_value(expected).map_err(|e| e.to_string())?;
        serde_json::to_value(c).map_err(|e| e.to_string())
    }

    /// Take `text` if it loads to `expected` and nothing else.
    fn accept(&mut self, text: String, expected: Value, what: &str) -> Result<bool, String> {
        let expected = Self::normalize(expected)?;
        let got = Config::parse(&text, &self.path).map_err(|e| e.to_string())?;
        let got = serde_json::to_value(got).map_err(|e| e.to_string())?;
        if got != expected {
            return Err(format!(
                "editing {what} in place would change other settings; set it by hand"
            ));
        }
        self.text = text;
        self.json = got;
        Ok(true)
    }

    /// Set the key at `segs`. `Ok(false)`: it already had that value.
    fn set(&mut self, segs: &[&str], v: Value) -> Result<bool, String> {
        if self.get(segs) == Some(&v) {
            return Ok(false);
        }
        let mut expected = self.json.clone();
        put(&mut expected, segs, v.clone());
        let what = segs.join(".");
        let text = match yaml_edit::set(&self.text, segs, &inline(&v)) {
            Ok(t) => t,
            // A flow mapping on the way: write that whole mapping on its line.
            Err(EditError::Inline { depth }) => {
                let sub = &segs[..=depth];
                let whole = sub
                    .iter()
                    .try_fold(&expected, |v, s| v.get(s))
                    .cloned()
                    .unwrap_or(Value::Null);
                yaml_edit::set(&self.text, sub, &inline(&whole))
                    .map_err(|_| format!("{what} cannot be edited in place; set it by hand"))?
            }
        };
        self.accept(text, expected, &what)
    }

    /// Add `items` (maps) to the list at `segs`.
    fn append(&mut self, segs: &[&str], items: &[Value]) -> Result<bool, String> {
        let mut expected = self.json.clone();
        let mut list = self
            .get(segs)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        list.extend(items.iter().cloned());
        put(&mut expected, segs, Value::Array(list.clone()));
        let lines: Vec<Vec<String>> = items.iter().map(block_item).collect();
        let what = segs.join(".");
        let text = match yaml_edit::append(&self.text, segs, &lines) {
            Ok(t) => t,
            Err(EditError::Inline { .. }) => {
                yaml_edit::set(&self.text, segs, &inline(&Value::Array(list)))
                    .map_err(|_| format!("{what} cannot be edited in place; set it by hand"))?
            }
        };
        self.accept(text, expected, &what)
    }

    /// The text to write: with the schema modeline on its first line.
    fn finished(&self) -> String {
        const MODELINE: &str = "# yaml-language-server: $schema=";
        if self.text.starts_with(MODELINE) {
            return self.text.clone();
        }
        let rest: Vec<&str> = self
            .text
            .lines()
            .filter(|l| !l.starts_with(MODELINE))
            .collect();
        let mut out = format!("{MODELINE}{SCHEMA_URL}\n");
        out.push_str(&rest.join("\n"));
        if !rest.is_empty() {
            out.push('\n');
        }
        out
    }
}

/// Set `v` at `segs` in `root`, making maps on the way.
fn put(root: &mut Value, segs: &[&str], v: Value) {
    let Some((last, parents)) = segs.split_last() else {
        *root = v;
        return;
    };
    let mut at = root;
    for s in parents {
        if !at.is_object() {
            *at = Value::Object(Map::new());
        }
        let Value::Object(m) = at else { return };
        at = m
            .entry((*s).to_owned())
            .or_insert(Value::Object(Map::new()));
    }
    if !at.is_object() {
        *at = Value::Object(Map::new());
    }
    if let Value::Object(m) = at {
        m.insert((*last).to_owned(), v);
    }
}

/// A value on one line: strings double-quoted (decision 51), lists and maps in flow
/// style.
fn inline(v: &Value) -> String {
    match v {
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(inline).collect();
            format!("[{}]", items.join(", "))
        }
        Value::Object(m) if m.is_empty() => "{}".to_owned(),
        Value::Object(m) => {
            let pairs: Vec<String> = leading(m)
                .map(|(k, v)| format!("{}: {}", yaml_edit::key_text(k), inline(v)))
                .collect();
            format!("{{{}}}", pairs.join(", "))
        }
        other => other.to_string(),
    }
}

/// A map's entries with the one that names it (`name`, `surface`) first.
fn leading(m: &Map<String, Value>) -> impl Iterator<Item = (&String, &Value)> {
    const FIRST: [&str; 2] = ["name", "surface"];
    FIRST
        .iter()
        .filter_map(|k| m.get_key_value(*k))
        .chain(m.iter().filter(|(k, _)| !FIRST.contains(&k.as_str())))
}

/// A list item's lines, `name` first.
fn block_item(v: &Value) -> Vec<String> {
    let Value::Object(m) = v else {
        return vec![inline(v)];
    };
    leading(m)
        .map(|(k, v)| format!("{}: {}", yaml_edit::key_text(k), inline(v)))
        .collect()
}

/// Whether `name` is a file in a `PATH` directory.
fn on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|d| {
        d.join(name).is_file() || (cfg!(windows) && d.join(format!("{name}.exe")).is_file())
    })
}

struct Wizard<'a> {
    draft: &'a mut Draft,
    ask: Ask,
    /// No file yet, or the untouched default file: detected values become defaults.
    first_run: bool,
    /// The agents to run `tde setup` for after the write.
    hooks: Vec<Agent>,
}

impl Wizard<'_> {
    fn section(&mut self, s: Section) -> Result<(), Quit> {
        match s {
            Section::Multiplexer => self.multiplexer(),
            Section::Hosts => {
                println!(
                    "tde reads no hosts from the config yet: remote hosts arrive with \
                     `tde host`. Nothing to set here."
                );
                Ok(())
            }
            Section::Layout => self.layout(),
            Section::Hooks => self.hooks(),
            Section::Keys => self.keys(),
            Section::Theme => self.theme(),
            Section::Groups => self.groups(),
            Section::Dispatch => {
                println!(
                    "Filling idle capacity (ask before each launch, decision 48) is not a \
                     setting yet: it arrives with the dashboard's Dispatch tab. Nothing to \
                     set here."
                );
                Ok(())
            }
        }
    }

    /// Set a key and say what happened.
    fn apply(&mut self, segs: &[&str], v: Value) {
        let what = segs.join(".");
        match self.draft.set(segs, v) {
            Ok(true) => println!("  {what}: changed"),
            Ok(false) => {}
            Err(m) => println!("  {what}: not changed: {m}"),
        }
    }

    fn current(&self, segs: &[&str]) -> String {
        self.draft
            .get(segs)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    }

    fn multiplexer(&mut self) -> Result<(), Quit> {
        let found: Vec<&str> = ["tmux", "rex", "zellij"]
            .into_iter()
            .filter(|m| on_path(m))
            .collect();
        println!(
            "Inside tmux, Rex or zellij, tde uses that one. Outside, it uses `default_mux`. \
             Found on PATH: {}.",
            if found.is_empty() {
                "none of them".to_owned()
            } else {
                found.join(", ")
            }
        );
        let cur = self.current(&["default_mux"]);
        let default = match found.first() {
            Some(f) if self.first_run && !found.contains(&cur.as_str()) => (*f).to_owned(),
            _ => cur,
        };
        let a = self
            .ask
            .choose("multiplexer", &["tmux", "rex", "zellij", "none"], &default)?;
        self.apply(&["default_mux"], Value::String(a));
        Ok(())
    }

    fn layout(&mut self) -> Result<(), Quit> {
        let panes: Vec<Value> = match self.draft.get(&["layouts", "dev", "panes"]) {
            Some(Value::Array(p)) => p.clone(),
            _ => tde_core::layout::built_in()
                .get("dev")
                .and_then(|l| serde_json::to_value(l).ok())
                .and_then(|v| v.get("panes").and_then(Value::as_array).cloned())
                .unwrap_or_default(),
        };
        let surface = |p: &Value| p.get("surface").and_then(Value::as_str).map(str::to_owned);
        let has_ctx = panes
            .iter()
            .any(|p| surface(p).as_deref() == Some("context"));
        let shape: Vec<String> = panes
            .iter()
            .map(|p| {
                format!(
                    "{} {}",
                    surface(p).unwrap_or_default(),
                    p.get("side").and_then(Value::as_str).unwrap_or("")
                )
            })
            .collect();
        println!(
            "`tde layout apply dev` opens: {}.",
            if shape.is_empty() {
                "nothing".to_owned()
            } else {
                shape.join(", ")
            }
        );
        let want = self
            .ask
            .yes_no("Open the context sidebar in the dev layout?", has_ctx)?;
        if want != has_ctx {
            let mut new: Vec<Value> = panes
                .iter()
                .filter(|p| surface(p).as_deref() != Some("context"))
                .cloned()
                .collect();
            if want {
                let ctx = serde_json::json!({"surface": "context", "side": "right"});
                let at = new
                    .iter()
                    .position(|p| surface(p).as_deref() == Some("status"))
                    .unwrap_or(new.len());
                new.insert(at, ctx);
            }
            self.apply(&["layouts", "dev", "panes"], Value::Array(new));
        }
        let cur = self.current(&["nav", "status_line"]);
        let a = self.ask.choose(
            "The nav's last row shows the status line",
            &["auto", "always", "never"],
            &cur,
        )?;
        self.apply(&["nav", "status_line"], Value::String(a));
        let cur = self.current(&["preview", "layout"]);
        let a = self.ask.choose(
            "The portal preview sits beside the list (columns), under it (rows), or by width",
            &["auto", "columns", "rows"],
            &cur,
        )?;
        self.apply(&["preview", "layout"], Value::String(a));
        Ok(())
    }

    fn hooks(&mut self) -> Result<(), Quit> {
        println!(
            "tde reads agent state from hooks, never the screen. `tde setup <agent>` merges \
             them in and keeps every other tool's hooks; `tde setup <agent> --uninstall` \
             takes them out again. Nothing here goes into config.yaml."
        );
        if self.ask.input.is_none() {
            println!(
                "No terminal: none installed. Run `tde setup <agent>` for the agents you use."
            );
            return Ok(());
        }
        for (agent, name, program, place) in AGENTS {
            let found = on_path(program);
            let note = if found { "" } else { ", not found on PATH" };
            if self
                .ask
                .yes_no(&format!("{name} ({place}{note}): install?"), found)?
                && !self.hooks.contains(&agent)
            {
                self.hooks.push(agent);
            }
        }
        Ok(())
    }

    fn keys(&mut self) -> Result<(), Quit> {
        let cur = self.current(&["keys", "preset"]);
        let a = self
            .ask
            .choose("Keymap to start from", &["vi", "fzf"], &cur)?;
        self.apply(&["keys", "preset"], Value::String(a));

        let cur = self.current(&["keys", "prefix"]);
        let a = self.ask.text(
            "Your multiplexer's prefix, which tde never binds (C-b, C-a, M-space)",
            &cur,
        )?;
        if a.split_whitespace().count() == 1 {
            self.apply(&["keys", "prefix"], Value::String(a));
        } else {
            println!("  keys.prefix: not changed: one key, no spaces");
        }

        // The sub-prefix: the first of the two keys after the prefix for the nav,
        // attention, context and dash toggles, when they share one.
        const SUB: [&str; 4] = ["nav_toggle", "attention", "context_toggle", "dash"];
        let lists: Vec<Vec<String>> = SUB
            .iter()
            .map(|f| {
                self.draft
                    .get(&["keys", f])
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default()
            })
            .collect();
        let firsts: Vec<&str> = lists
            .iter()
            .flatten()
            .filter_map(|k| {
                let mut w = k.split_whitespace();
                let (first, _, none) = (w.next(), w.next()?, w.next());
                none.is_none().then_some(first).flatten()
            })
            .collect();
        let Some(sub) = firsts.first().filter(|f| firsts.iter().all(|g| g == *f)) else {
            println!(
                "  The nav, attention, context and dash keys share no sub-prefix; set them \
                 under `keys:` by hand."
            );
            return Ok(());
        };
        let sub = (*sub).to_owned();
        let a = self.ask.text(
            "tde's sub-prefix: the key after the prefix for the nav, attention, context and dash",
            &sub,
        )?;
        if a.split_whitespace().count() != 1 {
            println!("  sub-prefix: not changed: one key, no spaces");
            return Ok(());
        }
        if a != sub {
            for (field, list) in SUB.iter().zip(&lists) {
                let new: Vec<Value> = list
                    .iter()
                    .map(|k| {
                        let w: Vec<&str> = k.split_whitespace().collect();
                        Value::String(match w.as_slice() {
                            [first, second] if *first == sub => format!("{a} {second}"),
                            _ => k.clone(),
                        })
                    })
                    .collect();
                self.apply(&["keys", field], Value::Array(new));
            }
        }
        Ok(())
    }

    fn theme(&mut self) -> Result<(), Quit> {
        // `icons: nerd`, or a map whose `set` is the glyph set.
        let segs: &[&str] = if self.draft.get(&["icons"]).is_some_and(Value::is_object) {
            &["icons", "set"]
        } else {
            &["icons"]
        };
        let cur = self.current(segs);
        println!(
            "Glyphs: nerd needs a Nerd Font, unicode any modern font, ascii works everywhere."
        );
        let a = self
            .ask
            .choose("Icon set", &["nerd", "unicode", "ascii"], &cur)?;
        self.apply(segs, Value::String(a));
        println!(
            "Colors: unset `theme:` tokens keep the 16 ANSI colors. Set them in config.yaml \
             and check them with `tde theme --check`."
        );
        Ok(())
    }

    fn groups(&mut self) -> Result<(), Quit> {
        let names: Vec<String> = self
            .draft
            .get(&["groups"])
            .and_then(Value::as_array)
            .map(|g| {
                g.iter()
                    .filter_map(|g| g.get("name").and_then(Value::as_str).map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        println!(
            "Groups head the `group` level of a lens. Yours: {}. Matching by `repo:` or \
             `tag:` is set by hand.",
            if names.is_empty() {
                "none".to_owned()
            } else {
                names.join(", ")
            }
        );
        loop {
            let name = self.ask.text("New group's name (Enter when done)", "")?;
            if name.is_empty() {
                return Ok(());
            }
            let exists = self
                .draft
                .get(&["groups"])
                .and_then(Value::as_array)
                .is_some_and(|g| {
                    g.iter()
                        .any(|g| g.get("name") == Some(&Value::String(name.clone())))
                });
            if exists {
                println!("  {name}: already a group");
                continue;
            }
            let dirs = self.ask.text(
                "  Its directories, comma-separated (for example ~/work)",
                "",
            )?;
            let dirs: Vec<Value> = dirs
                .split(',')
                .map(str::trim)
                .filter(|d| !d.is_empty())
                .map(|d| Value::String(d.to_owned()))
                .collect();
            if dirs.is_empty() {
                println!("  {name}: not added: a group here needs a directory");
                continue;
            }
            let item = serde_json::json!({"name": name, "path": dirs});
            match self.draft.append(&["groups"], &[item]) {
                Ok(_) => println!("  groups: added {name}"),
                Err(m) => println!("  groups: not changed: {m}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wizard_on(text: &str, answers: &str) -> (Draft, Result<Vec<Agent>, Quit>) {
        let mut draft =
            Draft::new(text.to_owned(), Path::new("/path/to/config.yaml")).expect("loads");
        let input: Box<dyn BufRead> = Box::new(io::Cursor::new(answers.to_owned()));
        let mut wiz = Wizard {
            draft: &mut draft,
            ask: Ask { input: Some(input) },
            first_run: false,
            hooks: Vec::new(),
        };
        let r = Section::ALL
            .iter()
            .try_for_each(|s| wiz.section(*s))
            .map(|()| wiz.hooks.clone());
        (draft, r)
    }

    /// Answers for every section: multiplexer, layout (3), hooks (4), keys (3),
    /// theme, groups (name, dirs, done).
    const ANSWERS: &str =
        "zellij\nn\nnever\nrows\nn\nn\nn\nn\nfzf\nC-a\ng\nascii\nwork\n~/work, ~/clients\n\n";

    #[test]
    fn every_answer_lands_on_its_key_and_the_rest_of_the_file_stays() {
        let example = Config::example();
        let (draft, r) = wizard_on(&example, ANSWERS);
        assert!(r.expect("no quit").is_empty());
        let c = Config::parse(&draft.text, Path::new("x")).expect("loads");
        assert_eq!(c.default_mux, tde_core::DefaultMux::Zellij);
        assert_eq!(c.keys.preset, tde_core::KeyPreset::Fzf);
        assert_eq!(c.keys.prefix, "C-a");
        assert_eq!(c.keys.nav_toggle, ["g n"]);
        assert_eq!(c.keys.dash, ["g d"]);
        assert_eq!(c.icons.set, tde_core::IconSet::Ascii);
        assert_eq!(c.groups.len(), 1);
        assert_eq!(c.groups[0].path, ["~/work", "~/clients"]);
        let dev = &c.layouts["dev"].panes;
        assert!(
            dev.iter()
                .all(|p| p.surface != tde_core::layout::Surface::Context)
        );
        // Every comment line of the example is still there.
        for l in example.lines().filter(|l| l.trim_start().starts_with('#')) {
            assert!(draft.text.contains(l), "lost {l:?}");
        }
        // Only the keys the answers changed differ.
        let changed = unified_diff(&example, &draft.text, "f")
            .lines()
            .filter(|l| l.starts_with('-') && !l.starts_with("---"))
            .count();
        assert_eq!(changed, 12, "{}", unified_diff(&example, &draft.text, "f"));
    }

    #[test]
    fn enter_everywhere_changes_nothing() {
        let example = Config::example();
        let (draft, r) = wizard_on(&example, &"\n".repeat(20));
        assert!(r.is_ok());
        assert_eq!(draft.text, example);
    }

    #[test]
    fn end_of_input_quits() {
        let (_, r) = wizard_on(&Config::example(), "zellij\n");
        assert!(r.is_err());
    }

    #[test]
    fn a_users_own_file_keeps_its_comments_and_keys() {
        let text = "# my tde config\nicons: unicode   # fonts are hard\nmouse: false\n";
        let (draft, _) = wizard_on(
            text,
            "tmux\ny\nauto\nauto\nn\nn\nn\nn\nvi\nC-b\na\nascii\n\n",
        );
        assert!(
            draft.text.starts_with(
                "# my tde config\nicons: \"ascii\"   # fonts are hard\nmouse: false\n"
            ),
            "{}",
            draft.text
        );
        let out = draft.finished();
        assert!(
            out.starts_with(&format!(
                "# yaml-language-server: $schema={SCHEMA_URL}\n# my tde config\n"
            )),
            "{out}"
        );
    }

    #[test]
    fn a_flow_mapping_is_rewritten_whole() {
        let text = "icons: {set: nerd, agents: text}\n";
        let mut d = Draft::new(text.to_owned(), Path::new("x")).expect("loads");
        assert_eq!(
            d.set(&["icons", "set"], Value::String("ascii".into())),
            Ok(true)
        );
        let c = Config::parse(&d.text, Path::new("x")).expect("loads");
        assert_eq!(c.icons.set, tde_core::IconSet::Ascii);
        assert_eq!(c.icons.agents, tde_core::AgentIconMode::Text);
    }

    #[test]
    fn an_invalid_value_is_refused_and_the_text_kept() {
        let text = Config::example();
        let mut d = Draft::new(text.clone(), Path::new("x")).expect("loads");
        assert!(
            d.set(&["default_mux"], Value::String("screen".into()))
                .is_err()
        );
        assert_eq!(d.text, text);
    }

    #[test]
    fn an_existing_group_name_is_not_added_twice() {
        let text = "groups:\n  - name: work\n    path: [~/work]\n";
        let (draft, _) = wizard_on(text, "\n\n\n\nn\nn\nn\nn\n\n\n\n\nwork\n\n");
        assert_eq!(
            Config::parse(&draft.text, Path::new("x"))
                .expect("loads")
                .groups
                .len(),
            1
        );
    }
}
