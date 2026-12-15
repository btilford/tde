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
    /// Text a tmux prefix-table bind's command contains when it opens this tool.
    pub tmux: Vec<String>,
    /// The entry it adds under `actions:`.
    pub action: ActionDef,
}

impl Preset {
    /// Its action's name.
    pub fn name(&self) -> &str {
        &self.action.name
    }

    /// Whether a multiplexer bind running `command` opens this tool.
    pub fn matches_bind(&self, command: &str) -> bool {
        self.tmux.iter().any(|t| command.contains(t.as_str()))
    }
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
            assert!(!p.tmux.is_empty(), "{}: tmux", p.name());
            assert!(p.action.bind.is_empty(), "{}: no bind:", p.name());
        }
    }

    #[test]
    fn preset_keys_take_nothing_tde_binds_or_its_menu_reads() {
        let keys = KeysConfig::default();
        let actions: Vec<ActionDef> = all().iter().map(|p| p.action.clone()).collect();
        let bound = binds::bindings(&keys, &actions).expect("bindings");
        assert!(bound.iter().all(|b| !b.override_default));
        // The portal's actions menu reads these itself (tde-tui's MENU and MENU_KEYS).
        let menu = ['s', 'n', 'r', 'x', 'e', 'y', 'b', 'a', ':', 'q', 'j', 'k'];
        for p in all() {
            let key = p.action.key.as_ref().expect("a key").key();
            assert_eq!(binds::held(&keys, Scope::Global, key), None);
            assert!(
                !menu.iter().any(|c| key == crate::keys::Key::Char(*c)),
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

    #[test]
    fn a_bind_matches_by_the_text_of_its_command() {
        let p = |n: &str| all().iter().find(|p| p.name() == n).expect("preset");
        assert!(p("gh-dash").matches_bind(r#"display-popup -E -h "85%" "gh dash""#));
        assert!(p("tuicr").matches_bind("display-popup -E tuicr"));
        assert!(!p("tuicr").matches_bind("display-popup -E lazygit"));
    }

    #[test]
    fn a_bad_preset_is_refused() {
        assert!(
            parse("- requires: [x]\n  tmux: [x]\n  action: {name: a, run: x, nope: 1}\n").is_err()
        );
        assert!(
            parse("- requires: [x]\n  tmux: [x]\n  action: {name: a, run: \"echo '{file}'\"}\n")
                .is_err()
        );
    }
}
