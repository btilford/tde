//! The tmux pane options tde sets on the panes it opens for itself, and what they say.
//!
//! A pane carrying one of these runs a tde surface: the nav, the context sidebar,
//! the status line or the command line. The tmux adapter reads them with every pane
//! ([`crate::Detail::Pane::chrome`]), so tde's own panes are never listed as the
//! user's work. A mark counts only while the pane still runs tde: one
//! `respawn-pane`d into a shell keeps the option and is the user's again. A pane
//! where someone ran `tde nav` by hand carries no mark and is listed like any other.
//!
//! Rex and zellij have no per-pane option to carry one, so their panes are never
//! marked.

/// A layout's pane: `<layout>/<surface>`, for example `dev/nav`.
pub const LAYOUT: &str = "@tde-layout";

/// A nav `tde nav --toggle` opened: `1`.
pub const NAV: &str = "@tde-nav";

/// A context sidebar `tde context --toggle` opened: `1`.
pub const CONTEXT: &str = "@tde-context";

/// A command line `tde cmd --open` opened: `1`.
pub const CMD: &str = "@tde-cmd";

/// What a pane's marks make it: the layout's `<layout>/<surface>`, else `nav`,
/// `context` or `cmd`; `None` for a pane tde did not mark. Empty values are unset
/// options.
pub fn chrome(layout: &str, nav: &str, context: &str, cmd: &str) -> Option<String> {
    if !layout.is_empty() {
        Some(layout.to_owned())
    } else if !nav.is_empty() {
        Some("nav".to_owned())
    } else if !context.is_empty() {
        Some("context".to_owned())
    } else if !cmd.is_empty() {
        Some("cmd".to_owned())
    } else {
        None
    }
}

/// `name` without a leading icon: one or more Nerd Font glyphs (Unicode private use
/// characters) and the spaces after them. workmux names its sessions
/// `<glyph> <worktree>`; tde shows and matches the worktree part. A name that is
/// only an icon is kept as it is.
pub fn without_icon(name: &str) -> &str {
    let rest = name.trim_start_matches(is_private_use);
    if rest.len() == name.len() {
        return name;
    }
    let rest = rest.trim_start();
    if rest.is_empty() { name } else { rest }
}

/// A character in one of Unicode's private use areas, where icon fonts put glyphs.
const fn is_private_use(c: char) -> bool {
    matches!(c, '\u{e000}'..='\u{f8ff}' | '\u{f0000}'..='\u{ffffd}' | '\u{100000}'..='\u{10fffd}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layout_mark_names_its_surface_and_wins() {
        assert_eq!(chrome("dev/nav", "", "", ""), Some("dev/nav".to_owned()));
        assert_eq!(
            chrome("dev/status", "1", "", ""),
            Some("dev/status".to_owned())
        );
        assert_eq!(chrome("", "1", "", ""), Some("nav".to_owned()));
        assert_eq!(chrome("", "", "1", ""), Some("context".to_owned()));
        assert_eq!(chrome("", "", "", "1"), Some("cmd".to_owned()));
        assert_eq!(chrome("", "", "", ""), None);
    }

    #[test]
    fn a_leading_nerd_font_glyph_is_dropped() {
        assert_eq!(without_icon("\u{f418} api-lint"), "api-lint");
        assert_eq!(without_icon("\u{f418}api-lint"), "api-lint");
        // Nerd Fonts v3's Material icons are past the BMP.
        assert_eq!(without_icon("\u{f0645}  notes"), "notes");
        assert_eq!(without_icon("api"), "api");
        assert_eq!(without_icon("api \u{f418}"), "api \u{f418}");
        // An emoji is not an icon-font glyph: the name is the user's.
        assert_eq!(without_icon("🚀 launch"), "🚀 launch");
        assert_eq!(without_icon("\u{f418}"), "\u{f418}");
        assert_eq!(without_icon("\u{f418} "), "\u{f418} ");
    }
}
