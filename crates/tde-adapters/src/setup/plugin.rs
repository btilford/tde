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

impl Plugin {
    /// Classify the file at the install path.
    pub fn found(&self, existing: Option<&str>) -> Found {
        match existing {
            None => Found::Missing,
            Some(t) if t == self.content => Found::Current,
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
            assert_eq!(p.found(None), Found::Missing);
            assert_eq!(p.found(Some(p.content)), Found::Current);
            assert_eq!(p.found(Some("// tde-integration old\n")), Found::Stale);
            assert_eq!(p.found(Some("mine\n")), Found::Foreign);
            assert!(p.content.contains(&format!("\"hook\", \"{}\"", p.agent)));
        }
    }
}
