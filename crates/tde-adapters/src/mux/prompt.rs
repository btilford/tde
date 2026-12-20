//! Whether an agent's input line, as its pane shows it, holds a draft: text the user
//! typed and has not sent. tde types a reply or a `/rename` and Enter into an idle
//! agent; over a draft, the two would go out together as one message.
//!
//! Read from a capture of the pane with its colors ([`super::Multiplexer::capture`]).
//! Claude Code draws its input line between two rules of `─`, starting with `❯`; a
//! hint it shows there (a suggestion, a tip) is grey or dim, and what the user typed
//! is not. Any other character in that box counts as a draft: a false "draft" only
//! stops a send, a missed one sends it.

/// Whether the input line on `screen` holds a draft. `None` when the screen shows no
/// input line this reads (another agent, a question in place of the prompt).
pub fn has_draft(screen: &str) -> Option<bool> {
    let lines: Vec<Vec<Cell>> = screen.lines().map(cells).collect();
    let is_rule = |l: &[Cell]| {
        let mut seen = false;
        for c in l {
            match c.ch {
                '─' => seen = true,
                c if c.is_whitespace() => {}
                _ => return false,
            }
        }
        seen
    };
    // The last input line on screen: a `❯` line right under a rule, with a rule
    // below it somewhere.
    let at = (1..lines.len()).rev().find(|&i| {
        is_rule(&lines[i - 1])
            && lines[i]
                .iter()
                .find(|c| !c.ch.is_whitespace())
                .is_some_and(|c| c.ch == '❯')
    })?;
    let end = (at + 1..lines.len()).find(|&j| is_rule(&lines[j]))?;
    let mut text = lines[at]
        .iter()
        .skip_while(|c| c.ch != '❯')
        .skip(1)
        .chain(lines[at + 1..end].iter().flatten());
    Some(text.any(|c| !c.ch.is_whitespace() && !c.hint))
}

/// One character on screen, and whether it was drawn as a hint (dim or grey).
#[derive(Debug, Clone, Copy)]
struct Cell {
    ch: char,
    hint: bool,
}

/// The characters of one captured line, its escape sequences read for the style they
/// set and otherwise dropped. A cursor move right stands for that many spaces, as
/// Rex's capture writes them.
fn cells(line: &str) -> Vec<Cell> {
    let mut out = Vec::new();
    let mut style = Style::default();
    let mut it = line.chars().peekable();
    while let Some(ch) = it.next() {
        if ch != '\u{1b}' {
            if ch != '\r' {
                out.push(Cell {
                    ch,
                    hint: style.hint(),
                });
            }
            continue;
        }
        match it.next() {
            Some('[') => {
                let mut params = String::new();
                let mut fin = None;
                for c in it.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&c) {
                        fin = Some(c);
                        break;
                    }
                    params.push(c);
                }
                match fin {
                    Some('m') => style.apply(&params),
                    Some('C') => {
                        let n = params.parse::<usize>().unwrap_or(1).clamp(1, 1000);
                        out.extend(std::iter::repeat_n(
                            Cell {
                                ch: ' ',
                                hint: false,
                            },
                            n,
                        ));
                    }
                    _ => {}
                }
            }
            // A string (OSC, DCS ...) runs to BEL or ESC \.
            Some(']' | 'P' | '_' | '^') => {
                while let Some(c) = it.next() {
                    if c == '\u{7}' || (c == '\u{1b}' && it.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// The part of the graphic rendition that says "hint".
#[derive(Debug, Default, Clone, Copy)]
struct Style {
    dim: bool,
    grey: bool,
}

impl Style {
    fn hint(self) -> bool {
        self.dim || self.grey
    }

    /// Apply one SGR sequence's parameters (`1;38;2;153;153;153`).
    fn apply(&mut self, params: &str) {
        let p: Vec<u16> = params
            .split([';', ':'])
            .map(|s| s.parse().unwrap_or(0))
            .collect();
        let mut i = 0;
        while i < p.len().max(1) {
            match p.get(i).copied().unwrap_or(0) {
                0 => *self = Self::default(),
                2 => self.dim = true,
                22 => self.dim = false,
                39 => self.grey = false,
                90 => self.grey = true,
                30..=37 | 91..=97 => self.grey = false,
                38 => match p.get(i + 1) {
                    Some(5) => {
                        let n = p.get(i + 2).copied().unwrap_or(0);
                        self.grey = n == 8 || (232..=255).contains(&n);
                        i += 2;
                    }
                    Some(2) => {
                        let rgb = [i + 2, i + 3, i + 4].map(|k| p.get(k).copied().unwrap_or(0));
                        self.grey = grey(rgb);
                        i += 4;
                    }
                    _ => {}
                },
                // A background's own parameters, skipped whole.
                48 | 58 => match p.get(i + 1) {
                    Some(5) => i += 2,
                    Some(2) => i += 4,
                    _ => {}
                },
                _ => {}
            }
            i += 1;
        }
    }
}

/// A true color with no hue to speak of, between dark and light: the grey a hint is
/// drawn in.
fn grey([r, g, b]: [u16; 3]) -> bool {
    let (lo, hi) = (r.min(g).min(b), r.max(g).max(b));
    hi - lo <= 16 && (64..=200).contains(&hi)
}

#[cfg(test)]
mod tests {
    use super::has_draft;

    /// Claude Code's prompt as Rex captures it (`--format vt`): rules in grey, the
    /// `❯` in grey followed by a no-break space, spaces as cursor moves.
    fn claude(input: &str) -> String {
        let rule = format!("\u{1b}[0m\u{1b}[38;2;136;136;136m{}\r", "─".repeat(40));
        format!(
            "\u{1b}[0m\u{1b}[38;2;255;255;255m⏺\u{1b}[1C\u{1b}[0mDone.\r\n\
             {rule}\n\
             \u{1b}[0m\u{1b}[38;2;153;153;153m❯\u{a0}\u{1b}[0m{input}\r\n\
             {rule}\n  \u{1b}[0m\u{1b}[38;2;153;153;153m-- INSERT --\u{1b}[0m\r\n"
        )
    }

    #[test]
    fn an_empty_input_line_has_no_draft() {
        assert_eq!(has_draft(&claude("")), Some(false));
        assert_eq!(has_draft(&claude("\u{1b}[3C")), Some(false));
    }

    #[test]
    fn typed_text_is_a_draft_and_a_grey_or_dim_hint_is_not() {
        assert_eq!(
            has_draft(&claude("fix\u{1b}[1Cthe\u{1b}[1Ctests")),
            Some(true)
        );
        // Colored text the user typed (a command, a pasted block) is still theirs.
        assert_eq!(
            has_draft(&claude("\u{1b}[38;2;177;185;249m/rename\u{1b}[0m")),
            Some(true)
        );
        assert_eq!(
            has_draft(&claude(
                "\u{1b}[38;2;153;153;153mTry \"fix lint errors\"\u{1b}[0m"
            )),
            Some(false)
        );
        assert_eq!(
            has_draft(&claude("\u{1b}[2mPress up to edit\u{1b}[22m")),
            Some(false)
        );
        assert_eq!(
            has_draft(&claude("\u{1b}[38;5;245mhint\u{1b}[39m")),
            Some(false)
        );
        // A hint, then typed text after a reset.
        assert_eq!(has_draft(&claude("\u{1b}[2mhint\u{1b}[0m x")), Some(true));
    }

    #[test]
    fn a_draft_on_a_second_line_counts() {
        let rule = "─".repeat(20);
        let screen = format!("{rule}\n❯ \n  more text\n{rule}\n");
        assert_eq!(has_draft(&screen), Some(true));
        let screen = format!("{rule}\n❯ \n\n{rule}\n");
        assert_eq!(has_draft(&screen), Some(false));
    }

    #[test]
    fn a_plain_capture_counts_any_text_as_a_draft() {
        let rule = "─".repeat(20);
        assert_eq!(has_draft(&format!("{rule}\n❯ hello\n{rule}\n")), Some(true));
        assert_eq!(
            has_draft(&format!("{rule}\n❯\u{a0}\n{rule}\n")),
            Some(false)
        );
    }

    #[test]
    fn a_screen_with_no_input_line_is_not_read() {
        assert_eq!(has_draft(""), None);
        assert_eq!(has_draft("$ ls\nfile\n$ "), None);
        // A question in place of the prompt: no rule-❯-rule box.
        assert_eq!(
            has_draft("Do you want to proceed?\n❯ 1. Yes\n  2. No\n"),
            None
        );
        // A `❯` with no rule above, or none below.
        let rule = "─".repeat(20);
        assert_eq!(has_draft(&format!("❯ text\n{rule}\n")), None);
        assert_eq!(has_draft(&format!("{rule}\n❯ text\n")), None);
    }

    #[test]
    fn osc_strings_and_other_sequences_are_not_text() {
        let rule = "─".repeat(20);
        let s = format!(
            "{rule}\n❯ \u{1b}]8;;https://example.com\u{7}\u{1b}[K\u{1b}]0;t\u{1b}\\\n{rule}\n"
        );
        assert_eq!(has_draft(&s), Some(false));
    }
}
