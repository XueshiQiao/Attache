//! Where a message is typed: a box of a few lines that grows with the draft.
//! Enter sends; Shift+Enter, Alt+Enter and Ctrl+J add a line. The terminal
//! cursor sits where the next character goes, which is also where an input
//! method puts its candidate window.
//!
//! Up and Down move by the rows on screen, not by the lines the text holds:
//! a long paragraph is one line of text folded over several rows, and an
//! arrow that only knew the line breaks did nothing at all inside it.

use std::cell::Cell;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::UnicodeWidthChar;

#[derive(Default)]
pub struct Composer {
    pub text: String,
    /// In characters, not bytes.
    cursor: usize,
    /// How wide the box was when last drawn, so Up and Down can fold the
    /// draft the way the person sees it. Zero until the first draw.
    width: Cell<usize>,
    /// The column Up and Down aim for: kept across a run of them, so passing
    /// through a short row does not pull the cursor left for good.
    goal: Option<usize>,
}

pub enum Edit {
    Send,
    Changed,
    /// Not a key the box uses.
    Ignored,
}

impl Composer {
    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    fn byte_at(&self, chars: usize) -> usize {
        self.text.char_indices().nth(chars).map(|(i, _)| i).unwrap_or(self.text.len())
    }

    pub fn insert(&mut self, s: &str) {
        let clean: String = s
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\t', "    ")
            .chars()
            .filter(|c| *c == '\n' || !c.is_control())
            .collect();
        let at = self.byte_at(self.cursor);
        self.text.insert_str(at, &clean);
        self.cursor += clean.chars().count();
    }

    /// Where the line holding character `at` starts, and ends.
    fn line_bounds(&self, at: usize) -> (usize, usize) {
        let chars: Vec<char> = self.text.chars().collect();
        let mut start = at.min(chars.len());
        while start > 0 && chars[start - 1] != '\n' {
            start -= 1;
        }
        let mut end = at.min(chars.len());
        while end < chars.len() && chars[end] != '\n' {
            end += 1;
        }
        (start, end)
    }

    /// Readline's word: back over anything that is not a letter or digit,
    /// then over the letters and digits before it.
    fn word_left(&self) -> usize {
        let chars: Vec<char> = self.text.chars().collect();
        let mut at = self.cursor.min(chars.len());
        while at > 0 && !chars[at - 1].is_alphanumeric() {
            at -= 1;
        }
        while at > 0 && chars[at - 1].is_alphanumeric() {
            at -= 1;
        }
        at
    }

    fn word_right(&self) -> usize {
        let chars: Vec<char> = self.text.chars().collect();
        let mut at = self.cursor.min(chars.len());
        while at < chars.len() && !chars[at].is_alphanumeric() {
            at += 1;
        }
        while at < chars.len() && chars[at].is_alphanumeric() {
            at += 1;
        }
        at
    }

    pub fn on_key(&mut self, key: &KeyEvent) -> Edit {
        let vertical = matches!(key.code, KeyCode::Up | KeyCode::Down);
        let edit = self.edit(key);
        if !vertical {
            self.goal = None;
        }
        edit
    }

    fn edit(&mut self, key: &KeyEvent) -> Edit {
        let len = self.text.chars().count();
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        match key.code {
            KeyCode::Enter if shift || alt => self.insert("\n"),
            KeyCode::Char('j') if ctrl => self.insert("\n"),
            KeyCode::Enter => return Edit::Send,
            KeyCode::Char('a') if ctrl => self.cursor = self.line_bounds(self.cursor).0,
            KeyCode::Char('e') if ctrl => self.cursor = self.line_bounds(self.cursor).1,
            KeyCode::Char('u') if ctrl => {
                let (start, _) = self.line_bounds(self.cursor);
                let (a, b) = (self.byte_at(start), self.byte_at(self.cursor));
                self.text.replace_range(a..b, "");
                self.cursor = start;
            }
            KeyCode::Char('k') if ctrl => {
                let (_, end) = self.line_bounds(self.cursor);
                let (a, b) = (self.byte_at(self.cursor), self.byte_at(end));
                self.text.replace_range(a..b, "");
            }
            KeyCode::Char('w') if ctrl => {
                let chars: Vec<char> = self.text.chars().collect();
                let mut start = self.cursor;
                while start > 0 && chars[start - 1] == ' ' {
                    start -= 1;
                }
                while start > 0 && !matches!(chars[start - 1], ' ' | '\n') {
                    start -= 1;
                }
                let (a, b) = (self.byte_at(start), self.byte_at(self.cursor));
                self.text.replace_range(a..b, "");
                self.cursor = start;
            }
            KeyCode::Char('c') if ctrl => self.clear(),
            // A Mac terminal sends Option+Left and Option+Right as ESC b and
            // ESC f (Ghostty's defaults), which arrive as Alt+b and Alt+f.
            KeyCode::Char('b') | KeyCode::Left if alt => self.cursor = self.word_left(),
            KeyCode::Char('f') | KeyCode::Right if alt => self.cursor = self.word_right(),
            KeyCode::Char(_) if alt => return Edit::Ignored,
            KeyCode::Char(c) if !ctrl => self.insert(&c.to_string()),
            KeyCode::Backspace if self.cursor > 0 => {
                let (a, b) = (self.byte_at(self.cursor - 1), self.byte_at(self.cursor));
                self.text.replace_range(a..b, "");
                self.cursor -= 1;
            }
            KeyCode::Delete if self.cursor < len => {
                let (a, b) = (self.byte_at(self.cursor), self.byte_at(self.cursor + 1));
                self.text.replace_range(a..b, "");
            }
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(len),
            KeyCode::Home => self.cursor = self.line_bounds(self.cursor).0,
            KeyCode::End => self.cursor = self.line_bounds(self.cursor).1,
            KeyCode::Up | KeyCode::Down => {
                let width = match self.width.get() {
                    0 => usize::MAX / 2,
                    w => w,
                };
                let (_, places) = self.fold(width);
                let (row, col) = places[self.cursor.min(len)];
                let goal = *self.goal.get_or_insert(col);
                let last_row = places[len].0;
                // Past the first or the last row the cursor goes to that
                // end of the draft, as a Mac text field does, and the goal
                // starts again from there.
                self.cursor = match (key.code, row) {
                    (KeyCode::Up, 0) => {
                        self.goal = None;
                        0
                    }
                    (KeyCode::Down, r) if r >= last_row => {
                        self.goal = None;
                        len
                    }
                    (code, r) => {
                        let target = if code == KeyCode::Up { r - 1 } else { r + 1 };
                        // The rightmost place on the target row that does not
                        // pass the goal; a row's first place is column 0.
                        (0..=len)
                            .filter(|&i| places[i].0 == target && places[i].1 <= goal)
                            .last()
                            .unwrap_or(self.cursor)
                    }
                };
            }
            _ => return Edit::Ignored,
        }
        Edit::Changed
    }

    /// The draft laid out in a box `width` cells wide: each line's text,
    /// and the cursor's row and column. Remembers the width for Up and Down.
    pub fn layout(&self, width: usize) -> (Vec<String>, (usize, usize)) {
        self.width.set(width.max(2));
        let (lines, places) = self.fold(width);
        let cursor = places[self.cursor.min(places.len() - 1)];
        (lines, cursor)
    }

    /// Each row's text, and the row and column of every place the cursor
    /// can be — one per character, and one after the last.
    fn fold(&self, width: usize) -> (Vec<String>, Vec<(usize, usize)>) {
        let width = width.max(2);
        let mut lines = vec![String::new()];
        let mut places = Vec::with_capacity(self.text.len() + 1);
        let mut col = 0;
        for c in self.text.chars() {
            if c == '\n' {
                places.push((lines.len() - 1, col));
                lines.push(String::new());
                col = 0;
                continue;
            }
            let w = c.width().unwrap_or(0);
            if col + w > width {
                lines.push(String::new());
                col = 0;
            }
            places.push((lines.len() - 1, col));
            lines.last_mut().unwrap().push(c);
            col += w;
        }
        if col >= width {
            lines.push(String::new());
            col = 0;
        }
        places.push((lines.len() - 1, col));
        (lines, places)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cursor_follows_wrapped_and_broken_lines() {
        let mut c = Composer::default();
        c.insert("abcdef\nxy");
        let (lines, cursor) = c.layout(4);
        assert_eq!(lines, vec!["abcd", "ef", "xy"]);
        assert_eq!(cursor, (2, 2));
        // One row up is the end of "ef", the folded half of the first line.
        c.on_key(&KeyEvent::from(KeyCode::Up));
        assert_eq!(c.layout(4).1, (1, 2));
        c.on_key(&KeyEvent::from(KeyCode::Up));
        assert_eq!(c.layout(4).1, (0, 2));
    }

    #[test]
    fn up_and_down_move_through_a_folded_line() {
        let mut c = Composer::default();
        c.insert("abcdefghij");
        assert_eq!(c.layout(4), (vec!["abcd".into(), "efgh".into(), "ij".into()], (2, 2)));
        c.on_key(&KeyEvent::from(KeyCode::Up));
        assert_eq!(c.cursor, 6);
        c.on_key(&KeyEvent::from(KeyCode::Up));
        assert_eq!(c.cursor, 2);
        c.on_key(&KeyEvent::from(KeyCode::Up));
        assert_eq!(c.cursor, 0);
        c.on_key(&KeyEvent::from(KeyCode::Down));
        assert_eq!(c.cursor, 4);
        c.on_key(&KeyEvent::from(KeyCode::Down));
        c.on_key(&KeyEvent::from(KeyCode::Down));
        assert_eq!(c.cursor, 10);
        c.on_key(&KeyEvent::from(KeyCode::Down));
        assert_eq!(c.cursor, 10);
    }

    #[test]
    fn wide_characters_keep_the_column_in_cells() {
        let mut c = Composer::default();
        // Two cells each: three per row of six cells.
        c.insert("一二三四五六");
        c.layout(6);
        c.cursor = 5;
        c.on_key(&KeyEvent::from(KeyCode::Up));
        assert_eq!(c.cursor, 2);
        c.insert("x");
        c.layout(6);
        assert_eq!(c.text, "一二x三四五六");
    }

    #[test]
    fn the_goal_column_survives_a_short_row() {
        let mut c = Composer::default();
        c.insert("abcdef\nx\nabcdef");
        c.layout(20);
        c.on_key(&KeyEvent::from(KeyCode::Up));
        assert_eq!(c.cursor, 8);
        c.on_key(&KeyEvent::from(KeyCode::Up));
        assert_eq!(c.cursor, 6);
        c.on_key(&KeyEvent::from(KeyCode::Left));
        c.on_key(&KeyEvent::from(KeyCode::Down));
        assert_eq!(c.cursor, 8);
    }

    #[test]
    fn option_arrows_move_by_word_and_type_nothing() {
        let mut c = Composer::default();
        c.insert("git push --tags");
        let alt = |code| KeyEvent::new(code, KeyModifiers::ALT);
        c.on_key(&alt(KeyCode::Char('b')));
        assert_eq!(c.cursor, 11);
        c.on_key(&alt(KeyCode::Left));
        assert_eq!(c.cursor, 4);
        c.on_key(&alt(KeyCode::Char('f')));
        assert_eq!(c.cursor, 8);
        c.on_key(&alt(KeyCode::Right));
        assert_eq!(c.cursor, 15);
        assert!(matches!(c.on_key(&alt(KeyCode::Char('x'))), Edit::Ignored));
        assert_eq!(c.text, "git push --tags");
    }

    #[test]
    fn enter_sends_and_shift_enter_breaks() {
        let mut c = Composer::default();
        assert!(matches!(c.on_key(&KeyEvent::from(KeyCode::Enter)), Edit::Send));
        c.on_key(&KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
        assert_eq!(c.text, "\n");
    }
}
