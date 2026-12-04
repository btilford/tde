//! The tmux pane options tde sets on the panes it opens for itself, and what they say.
//!
//! A pane carrying one of these runs a tde surface: the nav, the context sidebar,
//! the status line or the command line. The tmux adapter reads them with every pane
//! ([`crate::Detail::Pane::chrome`]), so tde's own panes are never listed as the
//! user's work. A mark counts only while the pane still runs tde: one
//! `respawn-pane`d into a shell keeps the option and is the user's again. A pane
//! where someone ran `tde nav` by hand carries no mark and is listed like any other.
//!
//! Rex has no per-block option, so tde writes the marks into the label of each
//! block it opens there ([`rex_label`]); the Rex adapter reads them back from it
//! ([`rex_chrome`]). zellij has neither, so its panes are never marked.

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

/// The word every Rex label tde writes starts with.
const REX_LABEL_WORD: &str = "tde";

/// The prefix the marks share, left out of a Rex label.
const MARK_PREFIX: &str = "@tde-";

/// The mark a `--toggle` sets on the surface it opens (`tde nav --toggle` marks its
/// nav `@tde-nav` = `1`), implied by a label that names no layout.
fn toggle_mark(surface: &str) -> Option<&'static str> {
    match surface {
        "nav" => Some(NAV),
        "context" => Some(CONTEXT),
        "cmd" => Some(CMD),
        _ => None,
    }
}

/// The label of a Rex block tde opened, which Rex shows as the block's title, so it
/// reads as one: `tde · <surface>`, then ` (<layout>)` for a layout's pane, then
/// any other mark as ` [<mark>=<value> …]` (each without its `@tde-`). A toggled
/// sidebar is plain `tde · nav`: its toggle mark (`@tde-nav` = `1`) is implied
/// when no layout is named. An empty surface is `tde`.
///
/// `tde · nav (dev)` is the `dev` layout's nav; `tde · context` a toggled
/// sidebar; `tde · nav [nav=float:block:b1]` the nav's preview float.
pub fn rex_label(surface: &str, marks: &[(String, String)]) -> String {
    let mut label = REX_LABEL_WORD.to_owned();
    if !surface.is_empty() {
        label.push_str(" · ");
        label.push_str(surface);
    }
    let layout = marks.iter().find_map(|(m, v)| {
        (m == LAYOUT)
            .then(|| v.strip_suffix(&format!("/{surface}")))
            .flatten()
            .filter(|l| !l.is_empty() && !l.contains([' ', '(', ')', '[', ']']))
    });
    if let Some(l) = layout {
        label.push_str(&format!(" ({l})"));
    }
    let toggle = toggle_mark(surface);
    let rest: Vec<String> = marks
        .iter()
        .filter(|(m, v)| {
            let shown = layout.is_some() && m == LAYOUT;
            let implied = layout.is_none() && Some(m.as_str()) == toggle && v == "1";
            !shown && !implied
        })
        .map(|(m, v)| format!("{}={v}", m.strip_prefix(MARK_PREFIX).unwrap_or(m)))
        .collect();
    if !rest.is_empty() {
        label.push_str(&format!(" [{}]", rest.join(" ")));
    }
    label
}

/// The surface and marks of a label [`rex_label`] wrote, the marks with their
/// `@tde-` back, or `None` for any other label: a block tde did not open. Labels
/// from before the titled form (`tde nav layout=dev/nav`) still read.
pub fn rex_label_marks(label: &str) -> Option<(String, Vec<(String, String)>)> {
    let pairs = |text: &str| -> Option<Vec<(String, String)>> {
        text.split(' ')
            .filter(|w| !w.is_empty())
            .map(|w| {
                let (m, v) = w.split_once('=')?;
                Some((format!("{MARK_PREFIX}{m}"), v.to_owned()))
            })
            .collect()
    };
    if label == REX_LABEL_WORD {
        return Some((String::new(), Vec::new()));
    }
    let Some(rest) = label.strip_prefix("tde · ") else {
        // The form before titles: `tde <surface> <mark>=<value> …`.
        let mut words = label.splitn(3, ' ');
        if words.next()? != REX_LABEL_WORD {
            return None;
        }
        let surface = match words.next()? {
            "-" => String::new(),
            w if w.contains('=') => return None,
            w => w.to_owned(),
        };
        return Some((surface, pairs(words.next().unwrap_or(""))?));
    };
    let (head, extra) = match rest.split_once(" [") {
        Some((h, e)) => (h, Some(e.strip_suffix(']')?)),
        None => (rest, None),
    };
    let (surface, layout) = match head.split_once(" (") {
        Some((s, l)) => (s, Some(l.strip_suffix(')')?)),
        None => (head, None),
    };
    if surface.is_empty() || surface.contains(' ') {
        return None;
    }
    let mut marks = Vec::new();
    if let Some(l) = layout {
        marks.push((LAYOUT.to_owned(), format!("{l}/{surface}")));
    }
    marks.extend(pairs(extra.unwrap_or(""))?);
    if layout.is_none()
        && let Some(t) = toggle_mark(surface)
        && !marks.iter().any(|(m, _)| m == t)
    {
        marks.push((t.to_owned(), "1".to_owned()));
    }
    Some((surface.to_owned(), marks))
}

/// What a Rex block's label makes it, as [`chrome`] says for a tmux pane's marks.
pub fn rex_chrome(label: &str) -> Option<String> {
    let (_, marks) = rex_label_marks(label)?;
    let get = |m: &str| {
        marks
            .iter()
            .find(|(k, _)| k == m)
            .map_or("", |(_, v)| v.as_str())
    };
    chrome(get(LAYOUT), get(NAV), get(CONTEXT), get(CMD))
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
    fn rex_labels_read_as_titles_and_carry_the_marks() {
        let m = |k: &str, v: &str| (k.to_owned(), v.to_owned());
        for (surface, marks, label) in [
            ("nav", vec![m(LAYOUT, "dev/nav")], "tde · nav (dev)"),
            ("context", vec![m(CONTEXT, "1")], "tde · context"),
            (
                "status",
                vec![m(LAYOUT, "dev/status")],
                "tde · status (dev)",
            ),
            (
                "nav",
                vec![m(NAV, "float:block:b1")],
                "tde · nav [nav=float:block:b1]",
            ),
            // A layout's nav that a toggle also marked: both kept.
            (
                "nav",
                vec![m(LAYOUT, "dev/nav"), m(NAV, "1")],
                "tde · nav (dev) [nav=1]",
            ),
            ("", vec![], "tde"),
        ] {
            assert_eq!(rex_label(surface, &marks), label);
            assert_eq!(
                rex_label_marks(label),
                Some((surface.to_owned(), marks.clone())),
                "{label}"
            );
        }
        // The form before titles still reads.
        assert_eq!(
            rex_label_marks("tde nav layout=dev/nav"),
            Some(("nav".to_owned(), vec![m(LAYOUT, "dev/nav")]))
        );
        assert_eq!(rex_label_marks("tde -"), Some((String::new(), Vec::new())));
        // Labels tde did not write are no one's.
        for other in [
            "shell",
            "",
            "tde nav oops",
            "tdex nav",
            "tde · nav (dev",
            "tde · two words",
        ] {
            assert_eq!(rex_label_marks(other), None, "{other:?}");
        }
    }

    #[test]
    fn a_rex_label_is_chrome_as_tmux_marks_are() {
        assert_eq!(
            rex_chrome("tde nav layout=dev/nav nav=1").as_deref(),
            Some("dev/nav")
        );
        assert_eq!(
            rex_chrome("tde context context=1").as_deref(),
            Some("context")
        );
        assert_eq!(rex_chrome("tde -"), None);
        assert_eq!(rex_chrome("shell"), None);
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
