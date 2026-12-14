//! Text from outside (a command's stderr, a status source, a remote host) made safe
//! to print on one line of a terminal.

/// `s` with every control character (newlines, ESC, DEL, C1) and every bidi
/// embedding, override and isolate (U+202A to U+202E, U+2066 to U+2069) made a
/// space, so a source can neither move the cursor, color the terminal, nor reorder
/// what the line shows.
pub fn clean_line(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_newlines_and_bidi_marks_become_spaces() {
        assert_eq!(clean_line("a\u{1b}[31mb\nc\u{202e}d\u{7f}"), "a [31mb c d ");
        assert_eq!(clean_line("plain · text"), "plain · text");
    }
}
