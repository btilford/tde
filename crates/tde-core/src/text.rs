//! Text from outside (a command's stderr, a status source, a remote host) made safe
//! to print on one line of a terminal.

/// `s` with every control character (newlines, ESC, DEL, C1) and every bidi
/// embedding, override and isolate (U+202A to U+202E, U+2066 to U+2069) made a
/// space, so a source can neither move the cursor, color the terminal, nor reorder
/// what the line shows.
pub fn clean_line(s: &str) -> String {
    s.chars()
        .map(|c| if is_unsafe(c) { ' ' } else { c })
        .collect()
}

/// Whether `s` holds nothing [`clean_line`] would replace: no control character
/// and no bidi mark. For names from outside (a remote host's units and
/// containers) that end up inside a command tde prints.
pub fn is_clean(s: &str) -> bool {
    !s.chars().any(is_unsafe)
}

fn is_unsafe(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_newlines_and_bidi_marks_become_spaces() {
        assert_eq!(clean_line("a\u{1b}[31mb\nc\u{202e}d\u{7f}"), "a [31mb c d ");
        assert_eq!(clean_line("plain · text"), "plain · text");
    }

    #[test]
    fn is_clean_refuses_what_clean_line_would_change() {
        assert!(is_clean("api-1.service · ok"));
        assert!(!is_clean("api\u{1b}]0;x\u{7}.service"));
        assert!(!is_clean("api\u{202e}.service"));
    }
}
