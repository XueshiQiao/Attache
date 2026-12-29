//! Where a message is typed: a box of a few lines that grows with the draft.
//! Enter sends; Shift+Enter, Alt+Enter and Ctrl+J add a line. The terminal
//! cursor sits where the next character goes, which is also where an input
//! method puts its candidate window.
//!
//! Up and Down move by the rows on screen, not by the lines the text holds:
//! a long paragraph is one line of text folded over several rows, and an
//! arrow that only knew the line breaks did nothing at all inside it.
//!
//! It behaves like a Mac text field rather than a shell's line (the owner,
//! 2026-12-15): a click puts the cursor where it lands, a drag or
//! Shift with a movement key selects, Cmd+A selects the whole draft, and
//! typing, pasting or deleting replaces what is selected. Cmd+A reaches
//! the TUI only when the terminal does not keep it for itself — Ghostty
//! binds it to its own select_all; see tui/README.md.

use std::cell::Cell;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::UnicodeWidthChar;

#[derive(Default)]
pub struct Composer {
    pub text: String,
    /// In characters, not bytes.
    cursor: usize,
    /// Where the selection began, in characters: what is selected runs
    /// from here to the cursor. None, or the cursor's own place, is no
    /// selection.
    anchor: Option<usize>,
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
        self.anchor = None;
    }

    /// A message that was not sent, back where it was typed: in front of
    /// whatever has been typed since.
    pub fn put_back(&mut self, text: &str) {
        let since = std::mem::take(&mut self.text);
        self.text = if since.trim().is_empty() { text.to_string() } else { format!("{text}\n{since}") };
        self.cursor = self.len();
        self.anchor = None;
    }

    fn len(&self) -> usize {
        self.text.chars().count()
    }

    fn byte_at(&self, chars: usize) -> usize {
        self.text.char_indices().nth(chars).map(|(i, _)| i).unwrap_or(self.text.len())
    }

    /// The selected characters, first to last; None when nothing is.
    pub fn selection(&self) -> Option<(usize, usize)> {
        let a = self.anchor?.min(self.len());
        let c = self.cursor.min(self.len());
        (a != c).then(|| (a.min(c), a.max(c)))
    }

    pub fn selected_text(&self) -> Option<String> {
        let (a, b) = self.selection()?;
        Some(self.text[self.byte_at(a)..self.byte_at(b)].to_string())
    }

    pub fn drop_selection(&mut self) {
        self.anchor = None;
    }

    pub fn select_all(&mut self) {
        self.anchor = Some(0);
        self.cursor = self.len();
    }

    /// Takes characters `from..to` out and leaves the cursor where they were.
    fn remove(&mut self, from: usize, to: usize) {
        let (a, b) = (self.byte_at(from), self.byte_at(to));
        self.text.replace_range(a..b, "");
        self.cursor = from;
        self.anchor = None;
    }

    /// Removes the selection, if there is one; whether there was.
    pub fn delete_selection(&mut self) -> bool {
        match self.selection() {
            Some((a, b)) => {
                self.remove(a, b);
                true
            }
            None => false,
        }
    }

    /// Typed or pasted text, in place of whatever is selected.
    pub fn insert(&mut self, s: &str) {
        let clean: String = s
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\t', "    ")
            .chars()
            .filter(|c| *c == '\n' || !c.is_control())
            .collect();
        self.delete_selection();
        self.anchor = None;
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
        let len = self.len();
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        // Cmd, which a Mac terminal passes on only under the kitty keyboard
        // protocol and only for a key it has no binding of its own for.
        let cmd = key.modifiers.contains(KeyModifiers::SUPER);
        if let Some(to) = self.motion(key, len) {
            if shift {
                self.anchor.get_or_insert(self.cursor);
                self.cursor = to;
            } else {
                // Left or Right with text selected goes to that end of it,
                // as a Mac text field does; any other move starts from the
                // cursor.
                self.cursor = match (self.selection(), key.code) {
                    (Some((a, _)), KeyCode::Left) if !alt && !cmd => a,
                    (Some((_, b)), KeyCode::Right) if !alt && !cmd => b,
                    _ => to,
                };
                self.anchor = None;
            }
            return Edit::Changed;
        }
        // With text selected, every key that deletes deletes that.
        let deletes = matches!(key.code, KeyCode::Backspace | KeyCode::Delete) || (ctrl && matches!(key.code, KeyCode::Char('u' | 'k' | 'w')));
        if deletes && self.delete_selection() {
            return Edit::Changed;
        }
        match key.code {
            KeyCode::Char('a') if cmd => self.select_all(),
            KeyCode::Char(_) if cmd => return Edit::Ignored,
            KeyCode::Enter if shift || alt => self.insert("\n"),
            KeyCode::Char('j') if ctrl => self.insert("\n"),
            KeyCode::Enter => return Edit::Send,
            KeyCode::Char('u') if ctrl => {
                let (start, _) = self.line_bounds(self.cursor);
                self.remove(start, self.cursor);
            }
            KeyCode::Char('k') if ctrl => {
                let (_, end) = self.line_bounds(self.cursor);
                self.remove(self.cursor, end);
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
                self.remove(start, self.cursor);
            }
            KeyCode::Char('c') if ctrl => self.clear(),
            KeyCode::Char(_) if alt => return Edit::Ignored,
            KeyCode::Char(c) if !ctrl => self.insert(&c.to_string()),
            // Option+Delete, which Ghostty sends as ESC DEL: the word before.
            KeyCode::Backspace if alt => self.remove(self.word_left(), self.cursor),
            KeyCode::Backspace if self.cursor > 0 => self.remove(self.cursor - 1, self.cursor),
            KeyCode::Delete if self.cursor < len => self.remove(self.cursor, self.cursor + 1),
            _ => return Edit::Ignored,
        }
        Edit::Changed
    }

    /// Where a key that moves the cursor would take it; None for any other
    /// key. Shift added to one of these selects instead of only moving.
    fn motion(&mut self, key: &KeyEvent, len: usize) -> Option<usize> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let cmd = key.modifiers.contains(KeyModifiers::SUPER);
        let (start, end) = self.line_bounds(self.cursor);
        Some(match key.code {
            KeyCode::Char('a') if ctrl => start,
            KeyCode::Char('e') if ctrl => end,
            // A Mac terminal sends Option+Left and Option+Right as ESC b and
            // ESC f (Ghostty's defaults), which arrive as Alt+b and Alt+f.
            KeyCode::Char('b') | KeyCode::Left if alt => self.word_left(),
            KeyCode::Char('f') | KeyCode::Right if alt => self.word_right(),
            KeyCode::Left if cmd => start,
            KeyCode::Right if cmd => end,
            KeyCode::Up if cmd => 0,
            KeyCode::Down if cmd => len,
            KeyCode::Left => self.cursor.saturating_sub(1),
            KeyCode::Right => (self.cursor + 1).min(len),
            KeyCode::Home => start,
            KeyCode::End => end,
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
                match (key.code, row) {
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
                }
            }
            _ => return None,
        })
    }

    /// The place a click at `row` and `col` of the drawn draft lands on —
    /// rows counted from the draft's first row, not the box's. A click
    /// past a row's end lands at that end; below the last row, at the end
    /// of the draft.
    pub fn place_at(&self, row: usize, col: usize) -> usize {
        let width = match self.width.get() {
            0 => usize::MAX / 2,
            w => w,
        };
        let (_, places) = self.fold(width);
        let chars: Vec<char> = self.text.chars().collect();
        let len = chars.len();
        let Some(i) = (0..=len).filter(|&i| places[i].0 == row && places[i].1 <= col).last() else {
            return if row > places[len].0 { len } else { (0..=len).find(|&i| places[i].0 == row).unwrap_or(len) };
        };
        // The last character of a row the draft folds at: a click to its
        // right is after it. (Its place is drawn at the start of the next
        // row, but that is where the next character typed goes.)
        match chars.get(i) {
            Some(&c) if c != '\n' && places[i + 1].0 != row && col >= places[i].1 + c.width().unwrap_or(0) => i + 1,
            _ => i,
        }
    }

    /// A press: the cursor goes to `at`, and a drag from there selects.
    /// With Shift, what lies between the cursor and `at` is selected.
    pub fn press(&mut self, at: usize, extend: bool) {
        let at = at.min(self.len());
        if extend {
            self.anchor.get_or_insert(self.cursor);
        } else {
            self.anchor = Some(at);
        }
        self.cursor = at;
        self.goal = None;
    }

    /// A drag after `press`: the selection runs from the press to `at`.
    pub fn drag_to(&mut self, at: usize) {
        self.cursor = at.min(self.len());
    }

    /// Selects the word around `at` (a double click), or the line as it was
    /// written (a triple click).
    pub fn select_around(&mut self, at: usize, line: bool) {
        let chars: Vec<char> = self.text.chars().collect();
        let at = at.min(chars.len());
        let (a, b) = if line {
            self.line_bounds(at)
        } else {
            let word = |c: char| c.is_alphanumeric() || c == '_';
            let mut a = at;
            let mut b = at;
            if chars.get(at).is_some_and(|&c| word(c)) || (at > 0 && word(chars[at - 1])) {
                while a > 0 && word(chars[a - 1]) {
                    a -= 1;
                }
                while b < chars.len() && word(chars[b]) {
                    b += 1;
                }
            } else if at < chars.len() && chars[at] != '\n' {
                b = at + 1;
            }
            (a, b)
        };
        self.anchor = Some(a);
        self.cursor = b;
        self.goal = None;
    }

    /// The cells the selection covers in the drawn draft: (row, first
    /// column, column after the last). A line break selected is one cell.
    pub fn selected_cells(&self) -> Vec<(usize, usize, usize)> {
        let Some((a, b)) = self.selection() else { return Vec::new() };
        let width = match self.width.get() {
            0 => usize::MAX / 2,
            w => w,
        };
        let (_, places) = self.fold(width);
        let mut cells: Vec<(usize, usize, usize)> = Vec::new();
        for (i, c) in self.text.chars().enumerate().skip(a).take(b - a) {
            let (row, col) = places[i];
            let w = if c == '\n' { 1 } else { c.width().unwrap_or(0) };
            match cells.last_mut() {
                Some(last) if last.0 == row && last.2 == col => last.2 = col + w,
                _ => cells.push((row, col, col + w)),
            }
        }
        cells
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
    fn a_message_put_back_goes_before_what_was_typed_since() {
        let mut c = Composer::default();
        c.put_back("a long\nmessage");
        assert_eq!((c.text.as_str(), c.cursor), ("a long\nmessage", 14));
        c.clear();
        c.insert("next");
        c.put_back("first");
        assert_eq!(c.text, "first\nnext");
        c.insert("!");
        assert_eq!(c.text, "first\nnext!");
    }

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
    fn cmd_a_selects_everything_and_backspace_or_typing_replaces_it() {
        let mut c = Composer::default();
        c.insert("first line\nsecond");
        let cmd = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::SUPER);
        c.on_key(&cmd('a'));
        assert_eq!(c.selected_text().as_deref(), Some("first line\nsecond"));
        c.on_key(&KeyEvent::from(KeyCode::Backspace));
        assert_eq!(c.text, "");
        c.insert("abc");
        c.on_key(&cmd('a'));
        c.on_key(&KeyEvent::from(KeyCode::Char('x')));
        assert_eq!(c.text, "x");
        // Any other Cmd key types nothing.
        assert!(matches!(c.on_key(&cmd('k')), Edit::Ignored));
        assert_eq!(c.text, "x");
    }

    #[test]
    fn shift_with_a_movement_selects_and_left_collapses_to_its_start() {
        let mut c = Composer::default();
        c.insert("git push --tags");
        let shift = |code| KeyEvent::new(code, KeyModifiers::SHIFT);
        c.on_key(&shift(KeyCode::Left));
        c.on_key(&shift(KeyCode::Left));
        assert_eq!(c.selected_text().as_deref(), Some("gs"));
        c.on_key(&KeyEvent::new(KeyCode::Left, KeyModifiers::SHIFT | KeyModifiers::ALT));
        assert_eq!(c.selected_text().as_deref(), Some("tags"));
        c.on_key(&KeyEvent::from(KeyCode::Left));
        assert_eq!((c.cursor, c.selection()), (11, None));
        c.on_key(&shift(KeyCode::Home));
        assert_eq!(c.selected_text().as_deref(), Some("git push --"));
        c.on_key(&KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert_eq!(c.text, "tags");
    }

    #[test]
    fn a_click_lands_where_it_points_on_folded_and_broken_rows() {
        let mut c = Composer::default();
        c.insert("abcdef\nxy");
        c.layout(4); // "abcd" / "ef" / "xy"
        assert_eq!(c.place_at(0, 1), 1);
        // Past the end of a folded row: after its last character.
        assert_eq!(c.place_at(0, 9), 4);
        // Past the end of a row the text breaks: before the break.
        assert_eq!(c.place_at(1, 9), 6);
        assert_eq!(c.place_at(2, 0), 7);
        assert_eq!(c.place_at(9, 0), 9);
        c.press(1, false);
        c.drag_to(7);
        assert_eq!(c.selected_text().as_deref(), Some("bcdef\n"));
        assert_eq!(c.selected_cells(), vec![(0, 1, 4), (1, 0, 3)]);
        c.press(8, true);
        assert_eq!(c.selected_text().as_deref(), Some("bcdef\nx"));
    }

    #[test]
    fn a_click_on_a_wide_character_lands_before_it() {
        let mut c = Composer::default();
        c.insert("一二三");
        c.layout(20);
        assert_eq!(c.place_at(0, 2), 1);
        assert_eq!(c.place_at(0, 3), 1);
        assert_eq!(c.place_at(0, 9), 3);
    }

    #[test]
    fn double_and_triple_clicks_take_the_word_and_the_line() {
        let mut c = Composer::default();
        c.insert("run cargo_test now\nnext");
        c.select_around(6, false);
        assert_eq!(c.selected_text().as_deref(), Some("cargo_test"));
        c.select_around(6, true);
        assert_eq!(c.selected_text().as_deref(), Some("run cargo_test now"));
    }

    #[test]
    fn enter_sends_and_shift_enter_breaks() {
        let mut c = Composer::default();
        assert!(matches!(c.on_key(&KeyEvent::from(KeyCode::Enter)), Edit::Send));
        c.on_key(&KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
        assert_eq!(c.text, "\n");
    }
}
