//! Presets for `actions:`: the tools `tde configure` offers when they are on the
//! PATH (tuicr, lazygit, `gh dash`, glab, lazydocker, plannotator-tui). They are
//! data, `data/action-presets.yaml`, read with the strict loader `actions:` is read
//! with; a test checks each one as a config would be.
//!
//! Nothing here looks at the machine: [`available`] is told what is on the PATH and
//! what a probe prints, so `tde configure` and the tests decide where that comes
//! from.

use std::sync::OnceLock;

use serde::Deserialize;

use super::ActionDef;

/// The presets as written.
const DATA: &str = include_str!("../../data/action-presets.yaml");

/// A command whose output says whether a preset's tool is there beyond its program:
/// `gh extension list` lists `gh-dash` when `gh dash` is installed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Probe {
    /// The program and its arguments.
    pub run: Vec<String>,
    /// Text one line of its output must contain.
    pub contains: String,
}

/// One preset.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    /// Programs that must all be on the PATH.
    pub requires: Vec<String>,
    /// More than a program: a command and what its output must contain.
    #[serde(default)]
    pub probe: Option<Probe>,
    /// The words a command line starts with when it opens this tool (`gh dash`):
    /// how a tmux bind, or an action you have, is known to run it.
    pub tool: String,
    /// What to know before adding it, said beside it when it is offered.
    #[serde(default)]
    pub note: Option<String>,
    /// The entry it adds under `actions:`.
    pub action: ActionDef,
}

impl Preset {
    /// Its action's name.
    pub fn name(&self) -> &str {
        &self.action.name
    }

    /// Whether the shell command line `line` runs this tool: one of its commands
    /// (between `;`, `&&`, `||`, `|` and `&`) starts with [`Preset::tool`]'s words,
    /// whole, after any `exec`, `env` and `NAME=value`. The first word is compared
    /// by its file name, so `/usr/bin/tuicr` and `'C:\tools\tuicr.exe'` are tuicr;
    /// `tuicr-foo`, `echo tuicr` and `gh dashboard` are not.
    pub fn runs_tool(&self, line: &str) -> bool {
        let tool: Vec<&str> = self.tool.split_whitespace().collect();
        let words = words(line);
        words
            .split(|w| matches!(w, Word::Sep))
            .any(|cmd| starts_with_tool(cmd, &tool))
    }

    /// Whether a tmux bind's command opens this tool: a `display-popup`,
    /// `new-window`, `split-window` or `run-shell` (after `\;` too) whose shell
    /// command [`Preset::runs_tool`].
    pub fn opened_by_bind(&self, command: &str) -> bool {
        // tmux's own words: an escaped `\;` and a bare `;` both end a command.
        let words: Vec<String> = words(command)
            .into_iter()
            .map(|w| match w {
                Word::Sep => ";".to_owned(),
                Word::Text(t) => t,
            })
            .collect();
        words
            .split(|w| w == ";")
            .filter_map(shell_of_tmux)
            .any(|line| self.runs_tool(&line))
    }
}

/// The shell command a tmux command runs: what follows the flags of
/// `display-popup`, `new-window`, `split-window` or `run-shell`. `None` for any
/// other command, or one with no shell command.
fn shell_of_tmux(cmd: &[String]) -> Option<String> {
    let (name, rest) = cmd.split_first()?;
    // Each command's flags that take a value (tmux(1)).
    let with_value = match name.as_str() {
        "display-popup" | "popup" => "bcdehsStTwxy",
        "new-window" | "neww" => "cenFt",
        "split-window" | "splitw" => "celFpt",
        "run-shell" | "run" => "cdt",
        _ => return None,
    };
    let mut i = 0;
    while let Some(w) = rest.get(i) {
        if w == "--" {
            i += 1;
            break;
        }
        if !w.starts_with('-') || w.len() < 2 {
            break;
        }
        i += if w.ends_with(|c| with_value.contains(c)) {
            2
        } else {
            1
        };
    }
    let line = rest.get(i..)?.join(" ");
    (!line.is_empty()).then_some(line)
}

fn starts_with_tool(cmd: &[Word], tool: &[&str]) -> bool {
    let mut words = cmd.iter().filter_map(|w| match w {
        Word::Text(t) => Some(t.as_str()),
        Word::Sep => None,
    });
    let mut first = words.next();
    // `exec tuicr`, `env A=1 tuicr`, `A=1 tuicr`.
    while let Some(w) = first {
        let assignment = w
            .split_once('=')
            .is_some_and(|(k, _)| !k.is_empty() && !k.contains('/'));
        if w == "exec" || w == "env" || assignment {
            first = words.next();
        } else {
            break;
        }
    }
    let Some(first) = first else {
        return false;
    };
    let Some((head, tail)) = tool.split_first() else {
        return false;
    };
    program_name(first) == *head && tail.iter().all(|t| words.next() == Some(*t))
}

/// A command's file name, as a tool is named: the last part of a `/` or `\` path,
/// with a `.exe` (any case) taken off, so `C:\tools\lazygit.exe` is lazygit.
fn program_name(word: &str) -> &str {
    let base = word.rsplit(['/', '\\']).next().unwrap_or(word);
    match base.len().checked_sub(4) {
        Some(i) if base.is_char_boundary(i) && base[i..].eq_ignore_ascii_case(".exe") => &base[..i],
        _ => base,
    }
}

/// A word of a command line, quotes taken off, or a separator between commands.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Word {
    Text(String),
    Sep,
}

/// `text` split as sh splits it, enough to find the commands in it: `'…'` and
/// `"…"` quote (a `\` escapes in the second and outside), and `;` `&` `|` outside
/// quotes separate. Not a shell: no expansion, no redirection.
fn words(text: &str) -> Vec<Word> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut chars = text.chars();
    let end = |out: &mut Vec<Word>, cur: &mut String, in_word: &mut bool| {
        if *in_word {
            out.push(Word::Text(std::mem::take(cur)));
            *in_word = false;
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                in_word = true;
                cur.extend(chars.by_ref().take_while(|c| *c != '\''));
            }
            '"' => {
                in_word = true;
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => cur.extend(chars.next()),
                        c => cur.push(c),
                    }
                }
            }
            '\\' => {
                in_word = true;
                cur.extend(chars.next());
            }
            ';' | '&' | '|' => {
                end(&mut out, &mut cur, &mut in_word);
                if out.last() != Some(&Word::Sep) {
                    out.push(Word::Sep);
                }
            }
            c if c.is_whitespace() => end(&mut out, &mut cur, &mut in_word),
            c => {
                in_word = true;
                cur.push(c);
            }
        }
    }
    end(&mut out, &mut cur, &mut in_word);
    out
}

/// Every preset, in the order `tde configure` offers them.
///
/// # Panics
///
/// When the data file does not load: a test loads it, so that is a bug in tde.
pub fn all() -> &'static [Preset] {
    static ALL: OnceLock<Vec<Preset>> = OnceLock::new();
    ALL.get_or_init(|| parse(DATA).unwrap_or_else(|e| panic!("action-presets.yaml: {e}")))
}

fn parse(text: &str) -> Result<Vec<Preset>, String> {
    let presets: Vec<Preset> =
        crate::config::parse_strict(text, std::path::Path::new("action-presets.yaml"))
            .map_err(|e| e.to_string())?;
    let actions: Vec<ActionDef> = presets.iter().map(|p| p.action.clone()).collect();
    super::validate(&actions).map_err(|(at, e)| format!("{at}: {e}"))?;
    Ok(presets)
}

/// The presets whose programs `found` finds and whose probe (when it has one)
/// prints its text: `probe` runs a command and gives its output, `None` when it
/// could not run or failed.
pub fn available(
    found: impl Fn(&str) -> bool,
    probe: impl Fn(&[String]) -> Option<String>,
) -> Vec<&'static Preset> {
    all()
        .iter()
        .filter(|p| p.requires.iter().all(|r| found(r)))
        .filter(|p| {
            p.probe.as_ref().is_none_or(|pr| {
                probe(&pr.run).is_some_and(|out| out.lines().any(|l| l.contains(&pr.contains)))
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custom_actions::binds::{self, Scope};
    use crate::keys::KeysConfig;

    #[test]
    fn every_preset_loads_as_a_config_would_and_validates() {
        let p = all();
        let names: Vec<&str> = p.iter().map(Preset::name).collect();
        assert_eq!(
            names,
            [
                "tuicr",
                "lazygit",
                "gh-dash",
                "glab-ci",
                "lazydocker",
                "plannotator"
            ]
        );
        // As `actions:` in a config file: the strict loader and every check.
        let yaml = serde_json::to_string(&serde_json::json!({
            "actions": p.iter().map(|p| &p.action).collect::<Vec<_>>()
        }))
        .expect("json");
        let c = crate::Config::parse(&yaml, std::path::Path::new("x")).expect("loads");
        assert_eq!(c.actions.len(), p.len());
        for p in p {
            assert!(!p.requires.is_empty(), "{}: requires", p.name());
            assert!(!p.tool.trim().is_empty(), "{}: tool", p.name());
            assert!(p.action.bind.is_empty(), "{}: no bind:", p.name());
            // Its own action runs its tool: an action added is never offered again.
            assert!(p.runs_tool(p.action.run.as_str()), "{}: run", p.name());
        }
    }

    #[test]
    fn preset_keys_take_nothing_tde_binds_or_its_menu_reads() {
        let keys = KeysConfig::default();
        let actions: Vec<ActionDef> = all().iter().map(|p| p.action.clone()).collect();
        let bound = binds::bindings(&keys, &actions).expect("bindings");
        assert!(bound.iter().all(|b| !b.override_default));
        for p in all() {
            let key = p.action.key.as_ref().expect("a key").key();
            assert_eq!(binds::held(&keys, Scope::Global, key), None);
            assert!(
                !binds::menu_reads(key),
                "{}: {key} is the actions menu's",
                p.name()
            );
        }
    }

    #[test]
    fn available_needs_every_program_and_the_probe() {
        let names = |v: Vec<&Preset>| v.iter().map(|p| p.name().to_owned()).collect::<Vec<_>>();
        let on = |list: &'static [&'static str]| move |p: &str| list.contains(&p);
        let none = |_: &[String]| None;
        assert!(available(|_| false, none).is_empty());
        assert_eq!(
            names(available(on(&["lazygit", "gh", "tuicr"]), none)),
            ["tuicr", "lazygit"]
        );
        let ext = |run: &[String]| {
            (run.join(" ") == "gh extension list")
                .then(|| "gh act\tnektos/gh-act\tv1\ngh dash\tdlvhdr/gh-dash\tv4\n".to_owned())
        };
        assert_eq!(names(available(on(&["gh"]), ext)), ["gh-dash"]);
        let other = |_: &[String]| Some("gh act\tnektos/gh-act\tv1\n".to_owned());
        assert!(available(on(&["gh"]), other).is_empty());
    }

    fn preset(name: &str) -> &'static Preset {
        all().iter().find(|p| p.name() == name).expect("preset")
    }

    #[test]
    fn a_bind_opens_a_tool_when_its_shell_command_starts_with_the_tools_words() {
        let dash = preset("gh-dash");
        let tuicr = preset("tuicr");
        let lazygit = preset("lazygit");
        // As `tmux list-keys` prints them.
        assert!(dash.opened_by_bind(
            r##"display-popup -E -d "#{pane_current_path}" -h "85%" -w "90%" "gh dash""##
        ));
        assert!(tuicr.opened_by_bind("display-popup -E tuicr"));
        assert!(tuicr.opened_by_bind("new-window -n review /usr/bin/tuicr"));
        assert!(tuicr.opened_by_bind(r"select-pane -t = \; split-window -h tuicr"));
        assert!(lazygit.opened_by_bind(r#"display-popup -E "cd /path/to/repo && exec lazygit""#));
        assert!(preset("glab-ci").opened_by_bind("display-popup -E 'glab ci view'"));
        // Whole words, at the start of a command, of a command that runs one.
        assert!(!tuicr.opened_by_bind("display-popup -E tuicr-foo"));
        assert!(!tuicr.opened_by_bind(r#"run-shell "echo tuicr""#));
        assert!(!tuicr.opened_by_bind("send-keys tuicr Enter"));
        assert!(!tuicr.opened_by_bind("display-popup -E -T tuicr lazygit"));
        assert!(!dash.opened_by_bind(r#"display-popup -E "gh dashboard""#));
        assert!(!dash.opened_by_bind(r#"display-popup -E "gh pr list""#));
        assert!(!tuicr.opened_by_bind("display-popup -E lazygit"));
    }

    #[test]
    fn an_action_runs_a_tool_by_its_first_words() {
        assert!(preset("tuicr").runs_tool("tuicr --theme dark"));
        assert!(preset("tuicr").runs_tool("A=1 exec tuicr"));
        assert!(preset("gh-dash").runs_tool("gh dash --config \"$TDE_WORKTREE/x\""));
        assert!(!preset("gh-dash").runs_tool("gh pr view"));
        assert!(!preset("tuicr").runs_tool("echo tuicr"));
    }

    #[test]
    fn a_windows_path_names_its_tool_by_file_name() {
        let tuicr = preset("tuicr");
        assert!(tuicr.runs_tool(r"'C:\tools\tuicr.exe' --theme dark"));
        assert!(tuicr.runs_tool(r"C:\\tools\\tuicr.EXE"));
        assert!(tuicr.runs_tool("C:/tools/tuicr.Exe"));
        assert!(tuicr.runs_tool(r"'C:\tools\tuicr'"));
        assert!(preset("gh-dash").runs_tool(r"'C:\gh\gh.exe' dash"));
        assert!(!tuicr.runs_tool(r"'C:\tools\tuicr.exe.bak'"));
        assert!(!tuicr.runs_tool(r"'C:\tools\tuicr-foo.exe'"));
        assert!(!tuicr.runs_tool(".exe"));
        assert_eq!(program_name("tuicr"), "tuicr");
        assert_eq!(program_name(r"a\b/c.EXE"), "c");
        assert_eq!(program_name("é.exe"), "é");
    }

    #[test]
    fn a_bad_preset_is_refused() {
        assert!(
            parse("- requires: [x]\n  tool: x\n  action: {name: a, run: x, nope: 1}\n").is_err()
        );
        assert!(
            parse("- requires: [x]\n  tool: x\n  action: {name: a, run: \"echo '{file}'\"}\n")
                .is_err()
        );
    }
}
