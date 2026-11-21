//! The terminal loop: draw, read a key, hand it to the portal.

use std::io;

use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::Position;

use crate::portal::{Key, Outcome, Portal};
use crate::view::{Look, render};

/// Decode a crossterm key into the portal's own [`Key`].
pub fn decode(k: KeyEvent) -> Key {
    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
    match k.code {
        KeyCode::Char('c') if ctrl => Key::CtrlC,
        KeyCode::Char('u') if ctrl => Key::CtrlU,
        KeyCode::Char(_) if ctrl => Key::Other,
        KeyCode::Char(c) => Key::Char(c),
        KeyCode::Esc => Key::Esc,
        KeyCode::Backspace => Key::Backspace,
        _ => Key::Other,
    }
}

/// Run the portal full screen until it closes. The terminal is restored on every
/// path out, panics included (ratatui's panic hook).
pub fn run(mut portal: Portal, look: &Look) -> io::Result<()> {
    let mut terminal = ratatui::try_init()?;
    let result = (|| -> io::Result<()> {
        loop {
            terminal.draw(|f| {
                let area = f.area();
                if let Some((x, y)) = render(&mut portal, look, area, f.buffer_mut()) {
                    f.set_cursor_position(Position::new(x, y));
                }
            })?;
            if let Event::Key(k) = event::read()?
                && k.kind == KeyEventKind::Press
                && portal.handle(decode(k)) == Outcome::Quit
            {
                return Ok(());
            }
        }
    })();
    ratatui::try_restore()?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_the_keys_this_story_handles() {
        let k = |code, m| decode(KeyEvent::new(code, m));
        assert_eq!(k(KeyCode::Char('c'), KeyModifiers::CONTROL), Key::CtrlC);
        assert_eq!(k(KeyCode::Char('u'), KeyModifiers::CONTROL), Key::CtrlU);
        assert_eq!(k(KeyCode::Char('k'), KeyModifiers::CONTROL), Key::Other);
        assert_eq!(k(KeyCode::Char(']'), KeyModifiers::NONE), Key::Char(']'));
        assert_eq!(k(KeyCode::Char('A'), KeyModifiers::SHIFT), Key::Char('A'));
        assert_eq!(k(KeyCode::Esc, KeyModifiers::NONE), Key::Esc);
        assert_eq!(k(KeyCode::Backspace, KeyModifiers::NONE), Key::Backspace);
        assert_eq!(k(KeyCode::Enter, KeyModifiers::NONE), Key::Other);
    }
}
