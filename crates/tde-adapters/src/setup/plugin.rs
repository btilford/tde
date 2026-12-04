//! The opencode plugin and the pi extension: whole files tde owns, dropped into the
//! agent's plugin directory (sources in the repo's `integrations/`).

/// The marker on the first line of every file tde installs.
pub const MARKER: &str = "tde-integration";

/// One installable file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plugin {
    /// The agent.
    pub agent: &'static str,
    /// Where it goes, relative to the home directory.
    pub path: &'static str,
    /// Its content.
    pub content: &'static str,
}

/// The opencode plugin.
pub const OPENCODE: Plugin = Plugin {
    agent: "opencode",
    path: ".config/opencode/plugins/tde.js",
    content: include_str!("../../../../integrations/opencode/tde.js"),
};

/// The pi extension.
pub const PI: Plugin = Plugin {
    agent: "pi",
    path: ".pi/agent/extensions/tde.ts",
    content: include_str!("../../../../integrations/pi/tde.ts"),
};

/// What is at the install path now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// Nothing.
    Missing,
    /// This tde's file.
    Current,
    /// A tde file from another version.
    Stale,
    /// Someone else's file: never overwritten or removed.
    Foreign,
}

/// The line of each plugin that names the tde it runs, before [`Plugin::render`]
/// puts a path in it.
const TDE_LINE: &str = "process.env.TDE_BIN || \"tde\"";

impl Plugin {
    /// The file to install, running `bin`: its full path, so the plugin finds tde
    /// whatever PATH the agent was started with. `$TDE_BIN` still wins.
    pub fn render(&self, bin: &str) -> String {
        let quoted = serde_json::to_string(bin).unwrap_or_else(|_| "\"tde\"".to_owned());
        self.content
            .replacen(TDE_LINE, &format!("process.env.TDE_BIN || {quoted}"), 1)
    }

    /// The tde an installed file runs: the string after `process.env.TDE_BIN ||`.
    pub fn program(existing: &str) -> Option<String> {
        let at = existing.find("process.env.TDE_BIN ||")?;
        let rest = existing[at + "process.env.TDE_BIN ||".len()..].trim_start();
        let end = rest.find(';').unwrap_or(rest.len());
        serde_json::from_str(rest[..end].trim()).ok()
    }

    /// Classify the file at the install path, against the file for `bin`.
    pub fn found(&self, existing: Option<&str>, bin: &str) -> Found {
        match existing {
            None => Found::Missing,
            Some(t) if t == self.render(bin) => Found::Current,
            Some(t) if t.lines().next().is_some_and(|l| l.contains(MARKER)) => Found::Stale,
            Some(_) => Found::Foreign,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_carry_the_marker_and_classify() {
        for p in [OPENCODE, PI] {
            assert!(p.content.lines().next().expect("line").contains(MARKER));
            let bin = "/path/to/bin/tde";
            assert_eq!(p.found(None, bin), Found::Missing);
            let file = p.render(bin);
            assert_eq!(p.found(Some(&file), bin), Found::Current);
            assert_eq!(Plugin::program(&file).as_deref(), Some(bin));
            // Written for another tde: run setup again.
            assert_eq!(p.found(Some(&file), "/path/to/other/tde"), Found::Stale);
            assert_eq!(
                p.found(Some(p.content), bin),
                Found::Stale,
                "the bare `tde` of old"
            );
            assert_eq!(Plugin::program(p.content).as_deref(), Some("tde"));
            assert_eq!(p.found(Some("// tde-integration old\n"), bin), Found::Stale);
            assert_eq!(p.found(Some("mine\n"), bin), Found::Foreign);
            // A path that needs escaping in the JS string still reads back.
            let odd = "/path/to/a \"dir\"/tde";
            assert_eq!(Plugin::program(&p.render(odd)).as_deref(), Some(odd));
            assert!(p.content.contains(&format!("\"hook\", \"{}\"", p.agent)));
        }
    }
}
