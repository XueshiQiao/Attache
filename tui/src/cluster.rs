//! Grapheme clusters, laid out the way tmux lays them out.
//!
//! alacritty_terminal places every code point on its own: `👍🏽` becomes two
//! emoji (four columns), `👨‍👩‍👧` three (six), `❤️` stays one column. tmux 3.6
//! treats each of those as one character two columns wide — measured
//! 2026-11-29 by printing each after an `X` and reading `#{cursor_x}`:
//!
//!   skin tone 👍🏽 👋🏻, ZWJ 👨‍👩‍👧 👨‍💻 🏳️‍🌈, flag 🇸🇬, VS16 ❤️ ☺️, keycap 1️⃣   → 2
//!   single regional indicator 🇸, é (e + combining accent)        → 1
//!   a ZWJ b (letters)                                           → 2 (not joined)
//!
//! tmux sends the code points and moves on two columns, so a disagreement
//! leaves the rest of the line two or four columns off, and a click or a
//! selection (which tmux redraws cell by cell) shows a different picture —
//! three avatars becoming five, as reported. This sits between the parser
//! and the emulator and folds each cluster into the one cell tmux gave it;
//! every other call goes straight through and ends any cluster in progress.

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Point};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{self, Handler};
use unicode_width::UnicodeWidthChar;

/// What the previous `input` left behind, and where.
#[derive(Default, Clone, Copy)]
pub enum Last {
    #[default]
    Nothing,
    /// A two-column character at this cell.
    Wide(Point),
    /// A one-column character: a VS16 after it makes it two columns.
    Narrow(Point),
    /// A single regional indicator: a second one makes it a flag.
    Indicator(Point),
    /// A two-column character followed by ZWJ: the next emoji joins it.
    Joiner(Point),
}

#[derive(Default)]
pub struct ClusterState {
    pub last: Last,
}

impl ClusterState {
    fn reset(&mut self) {
        self.last = Last::Nothing;
    }
}

pub struct Clustering<'a, T: EventListener> {
    pub term: &'a mut Term<T>,
    pub state: &'a mut ClusterState,
}

const ZWJ: char = '\u{200d}';
const VS16: char = '\u{fe0f}';

fn is_skin_tone(c: char) -> bool {
    ('\u{1f3fb}'..='\u{1f3ff}').contains(&c)
}

fn is_indicator(c: char) -> bool {
    ('\u{1f1e6}'..='\u{1f1ff}').contains(&c)
}

impl<T: EventListener> Clustering<'_, T> {
    fn attach(&mut self, at: Point, c: char) {
        self.term.grid_mut()[at.line][at.column].push_zerowidth(c);
    }

    /// Make the one-column character at `at` two columns wide: tmux has
    /// already moved its cursor on by two.
    fn widen(&mut self, at: Point, c: char) {
        let columns = self.term.columns();
        let cursor = self.term.grid().cursor.point;
        // Only when the cursor sits right after it with room for the second
        // half; at the right edge the character stays narrow.
        if cursor.line != at.line || cursor.column != at.column + 1 || at.column.0 + 1 >= columns {
            self.attach(at, c);
            return;
        }
        {
            let cell = &mut self.term.grid_mut()[at.line][at.column];
            cell.push_zerowidth(c);
            cell.flags.insert(Flags::WIDE_CHAR);
        }
        // The spacer is written through the emulator so the cursor, its wrap
        // state and the cell's colours all come out as they would for any
        // wide character.
        let template = &mut self.term.grid_mut().cursor.template.flags;
        template.insert(Flags::WIDE_CHAR_SPACER);
        self.term.input(' ');
        self.term.grid_mut().cursor.template.flags.remove(Flags::WIDE_CHAR_SPACER);
    }
}

impl<T: EventListener> Handler for Clustering<'_, T> {
    fn input(&mut self, c: char) {
        let wide = c.width() == Some(2);
        match self.state.last {
            Last::Joiner(at) if wide => {
                self.attach(at, c);
                self.state.last = Last::Wide(at);
                return;
            }
            Last::Wide(at) if is_skin_tone(c) => {
                self.attach(at, c);
                return;
            }
            Last::Wide(at) if c == ZWJ => {
                self.attach(at, c);
                self.state.last = Last::Joiner(at);
                return;
            }
            Last::Indicator(at) if is_indicator(c) => {
                self.widen(at, c);
                self.state.last = Last::Wide(at);
                return;
            }
            Last::Narrow(at) if c == VS16 => {
                self.widen(at, c);
                self.state.last = Last::Wide(at);
                return;
            }
            _ => {}
        }
        let width = c.width().unwrap_or(0);
        self.term.input(c);
        if width == 0 {
            // A combining mark or a VS16 on a wide character: alacritty puts
            // it on the previous cell already, and the cluster goes on.
            return;
        }
        // Where the character landed: alacritty leaves the cursor after it,
        // or on its last column with a pending wrap at the right edge.
        let grid = self.term.grid();
        let cursor = grid.cursor.point;
        let back = if grid.cursor.input_needs_wrap { width - 1 } else { width };
        let at = Point { line: cursor.line, column: Column(cursor.column.0.saturating_sub(back)) };
        self.state.last = if is_indicator(c) {
            Last::Indicator(at)
        } else if width == 2 {
            Last::Wide(at)
        } else {
            Last::Narrow(at)
        };
    }

    fn set_title(&mut self, a0: Option<String>) {
        self.state.reset();
        self.term.set_title(a0);
    }
    fn set_cursor_style(&mut self, a0: Option<ansi::CursorStyle>) {
        self.state.reset();
        self.term.set_cursor_style(a0);
    }
    fn set_cursor_shape(&mut self, a0: ansi::CursorShape) {
        self.state.reset();
        self.term.set_cursor_shape(a0);
    }
    fn goto(&mut self, a0: i32, a1: usize) {
        self.state.reset();
        self.term.goto(a0, a1);
    }
    fn goto_line(&mut self, a0: i32) {
        self.state.reset();
        self.term.goto_line(a0);
    }
    fn goto_col(&mut self, a0: usize) {
        self.state.reset();
        self.term.goto_col(a0);
    }
    fn insert_blank(&mut self, a0: usize) {
        self.state.reset();
        self.term.insert_blank(a0);
    }
    fn move_up(&mut self, a0: usize) {
        self.state.reset();
        self.term.move_up(a0);
    }
    fn move_down(&mut self, a0: usize) {
        self.state.reset();
        self.term.move_down(a0);
    }
    fn identify_terminal(&mut self, a0: Option<char>) {
        self.state.reset();
        self.term.identify_terminal(a0);
    }
    fn device_status(&mut self, a0: usize) {
        self.state.reset();
        self.term.device_status(a0);
    }
    fn move_forward(&mut self, a0: usize) {
        self.state.reset();
        self.term.move_forward(a0);
    }
    fn move_backward(&mut self, a0: usize) {
        self.state.reset();
        self.term.move_backward(a0);
    }
    fn move_down_and_cr(&mut self, a0: usize) {
        self.state.reset();
        self.term.move_down_and_cr(a0);
    }
    fn move_up_and_cr(&mut self, a0: usize) {
        self.state.reset();
        self.term.move_up_and_cr(a0);
    }
    fn put_tab(&mut self, a0: u16) {
        self.state.reset();
        self.term.put_tab(a0);
    }
    fn backspace(&mut self) {
        self.state.reset();
        self.term.backspace();
    }
    fn carriage_return(&mut self) {
        self.state.reset();
        self.term.carriage_return();
    }
    fn linefeed(&mut self) {
        self.state.reset();
        self.term.linefeed();
    }
    fn bell(&mut self) {
        self.state.reset();
        self.term.bell();
    }
    fn substitute(&mut self) {
        self.state.reset();
        self.term.substitute();
    }
    fn newline(&mut self) {
        self.state.reset();
        self.term.newline();
    }
    fn set_horizontal_tabstop(&mut self) {
        self.state.reset();
        self.term.set_horizontal_tabstop();
    }
    fn scroll_up(&mut self, a0: usize) {
        self.state.reset();
        self.term.scroll_up(a0);
    }
    fn scroll_down(&mut self, a0: usize) {
        self.state.reset();
        self.term.scroll_down(a0);
    }
    fn insert_blank_lines(&mut self, a0: usize) {
        self.state.reset();
        self.term.insert_blank_lines(a0);
    }
    fn delete_lines(&mut self, a0: usize) {
        self.state.reset();
        self.term.delete_lines(a0);
    }
    fn erase_chars(&mut self, a0: usize) {
        self.state.reset();
        self.term.erase_chars(a0);
    }
    fn delete_chars(&mut self, a0: usize) {
        self.state.reset();
        self.term.delete_chars(a0);
    }
    fn move_backward_tabs(&mut self, a0: u16) {
        self.state.reset();
        self.term.move_backward_tabs(a0);
    }
    fn move_forward_tabs(&mut self, a0: u16) {
        self.state.reset();
        self.term.move_forward_tabs(a0);
    }
    fn save_cursor_position(&mut self) {
        self.state.reset();
        self.term.save_cursor_position();
    }
    fn restore_cursor_position(&mut self) {
        self.state.reset();
        self.term.restore_cursor_position();
    }
    fn clear_line(&mut self, a0: ansi::LineClearMode) {
        self.state.reset();
        self.term.clear_line(a0);
    }
    fn clear_screen(&mut self, a0: ansi::ClearMode) {
        self.state.reset();
        self.term.clear_screen(a0);
    }
    fn clear_tabs(&mut self, a0: ansi::TabulationClearMode) {
        self.state.reset();
        self.term.clear_tabs(a0);
    }
    fn set_tabs(&mut self, a0: u16) {
        self.state.reset();
        self.term.set_tabs(a0);
    }
    fn reset_state(&mut self) {
        self.state.reset();
        self.term.reset_state();
    }
    fn reverse_index(&mut self) {
        self.state.reset();
        self.term.reverse_index();
    }
    fn terminal_attribute(&mut self, a0: ansi::Attr) {
        self.state.reset();
        self.term.terminal_attribute(a0);
    }
    fn set_mode(&mut self, a0: ansi::Mode) {
        self.state.reset();
        self.term.set_mode(a0);
    }
    fn unset_mode(&mut self, a0: ansi::Mode) {
        self.state.reset();
        self.term.unset_mode(a0);
    }
    fn report_mode(&mut self, a0: ansi::Mode) {
        self.state.reset();
        self.term.report_mode(a0);
    }
    fn set_private_mode(&mut self, a0: ansi::PrivateMode) {
        self.state.reset();
        self.term.set_private_mode(a0);
    }
    fn unset_private_mode(&mut self, a0: ansi::PrivateMode) {
        self.state.reset();
        self.term.unset_private_mode(a0);
    }
    fn report_private_mode(&mut self, a0: ansi::PrivateMode) {
        self.state.reset();
        self.term.report_private_mode(a0);
    }
    fn set_scrolling_region(&mut self, a0: usize, a1: Option<usize>) {
        self.state.reset();
        self.term.set_scrolling_region(a0, a1);
    }
    fn set_keypad_application_mode(&mut self) {
        self.state.reset();
        self.term.set_keypad_application_mode();
    }
    fn unset_keypad_application_mode(&mut self) {
        self.state.reset();
        self.term.unset_keypad_application_mode();
    }
    fn set_active_charset(&mut self, a0: ansi::CharsetIndex) {
        self.state.reset();
        self.term.set_active_charset(a0);
    }
    fn configure_charset(&mut self, a0: ansi::CharsetIndex, a1: ansi::StandardCharset) {
        self.state.reset();
        self.term.configure_charset(a0, a1);
    }
    fn set_color(&mut self, a0: usize, a1: ansi::Rgb) {
        self.state.reset();
        self.term.set_color(a0, a1);
    }
    fn dynamic_color_sequence(&mut self, a0: String, a1: usize, a2: &str) {
        self.state.reset();
        self.term.dynamic_color_sequence(a0, a1, a2);
    }
    fn reset_color(&mut self, a0: usize) {
        self.state.reset();
        self.term.reset_color(a0);
    }
    fn clipboard_store(&mut self, a0: u8, a1: &[u8]) {
        self.state.reset();
        self.term.clipboard_store(a0, a1);
    }
    fn clipboard_load(&mut self, a0: u8, a1: &str) {
        self.state.reset();
        self.term.clipboard_load(a0, a1);
    }
    fn decaln(&mut self) {
        self.state.reset();
        self.term.decaln();
    }
    fn push_title(&mut self) {
        self.state.reset();
        self.term.push_title();
    }
    fn pop_title(&mut self) {
        self.state.reset();
        self.term.pop_title();
    }
    fn text_area_size_pixels(&mut self) {
        self.state.reset();
        self.term.text_area_size_pixels();
    }
    fn text_area_size_chars(&mut self) {
        self.state.reset();
        self.term.text_area_size_chars();
    }
    fn set_hyperlink(&mut self, a0: Option<ansi::Hyperlink>) {
        self.state.reset();
        self.term.set_hyperlink(a0);
    }
    // set_mouse_cursor_icon is left to the default: the pointer shape is the
    // outer terminal's business, and its type is not exported.
    fn report_keyboard_mode(&mut self) {
        self.state.reset();
        self.term.report_keyboard_mode();
    }
    fn push_keyboard_mode(&mut self, a0: ansi::KeyboardModes) {
        self.state.reset();
        self.term.push_keyboard_mode(a0);
    }
    fn pop_keyboard_modes(&mut self, a0: u16) {
        self.state.reset();
        self.term.pop_keyboard_modes(a0);
    }
    fn set_keyboard_mode(&mut self, a0: ansi::KeyboardModes, a1: ansi::KeyboardModesApplyBehavior) {
        self.state.reset();
        self.term.set_keyboard_mode(a0, a1);
    }
    fn set_modify_other_keys(&mut self, a0: ansi::ModifyOtherKeys) {
        self.state.reset();
        self.term.set_modify_other_keys(a0);
    }
    fn report_modify_other_keys(&mut self) {
        self.state.reset();
        self.term.report_modify_other_keys();
    }
    fn set_scp(&mut self, a0: ansi::ScpCharPath, a1: ansi::ScpUpdateMode) {
        self.state.reset();
        self.term.set_scp(a0, a1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::index::Line;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

    struct Size;
    impl Dimensions for Size {
        fn total_lines(&self) -> usize {
            5
        }
        fn screen_lines(&self) -> usize {
            5
        }
        fn columns(&self) -> usize {
            20
        }
    }

    /// Feed `X<seq>|` and return the column `|` landed in. tmux puts it at
    /// 1 + the width it gave the cluster.
    fn column_after(seq: &str, clustering: bool) -> usize {
        let mut term = Term::new(Config::default(), &Size, VoidListener);
        let mut parser: Processor<StdSyncHandler> = Processor::new();
        let bytes = format!("X{seq}|");
        if clustering {
            let mut state = ClusterState::default();
            parser.advance(&mut Clustering { term: &mut term, state: &mut state }, bytes.as_bytes());
        } else {
            parser.advance(&mut term, bytes.as_bytes());
        }
        let row = &term.grid()[Line(0)];
        (0..20).find(|c| row[Column(*c)].c == '|').expect("| was written")
    }

    /// Measured on tmux 3.6a, 2026-11-29: each printed after `X`, width read
    /// from `#{cursor_x}`.
    const TMUX: &[(&str, &str, usize)] = &[
        ("skin tone", "👍🏽", 2),
        ("ZWJ family", "👨‍👩‍👧", 2),
        ("ZWJ coder", "👨‍💻", 2),
        ("flag", "🇸🇬", 2),
        ("VS16 heart", "❤️", 2),
        ("VS16 smile", "☺️", 2),
        ("keycap", "1️⃣", 2),
        ("rainbow flag", "🏳️‍🌈", 2),
        ("skin tone wave", "👋🏻", 2),
        ("combining accent", "e\u{301}", 1),
        ("CJK", "中", 2),
        ("plain emoji", "🚀", 2),
        ("one indicator", "🇸", 1),
        ("ZWJ between letters", "a\u{200d}b", 2),
    ];

    #[test]
    fn clusters_take_the_columns_tmux_gives_them() {
        let mut wrong = Vec::new();
        for (name, seq, width) in TMUX {
            let got = column_after(seq, true) - 1;
            if got != *width {
                wrong.push(format!("{name}: tmux {width}, emulator {got}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// The layer has to be what makes the difference: without it, the
    /// emulator disagrees with tmux on these (if it ever stops disagreeing,
    /// this test says the layer can go).
    #[test]
    fn without_the_layer_they_disagree() {
        for (name, seq, width) in TMUX {
            let plain = column_after(seq, false) - 1;
            println!("{name:22} tmux {width}  plain alacritty {plain}");
        }
        assert_ne!(column_after("👨‍👩‍👧", false) - 1, 2);
        assert_ne!(column_after("👍🏽", false) - 1, 2);
    }

    #[test]
    fn a_cluster_keeps_its_parts_in_one_cell() {
        let mut term = Term::new(Config::default(), &Size, VoidListener);
        let mut parser: Processor<StdSyncHandler> = Processor::new();
        let mut state = ClusterState::default();
        parser.advance(&mut Clustering { term: &mut term, state: &mut state }, "👨‍👩‍👧".as_bytes());
        let cell = &term.grid()[Line(0)][Column(0)];
        let mut text = String::from(cell.c);
        text.extend(cell.zerowidth().unwrap_or(&[]));
        assert_eq!(text, "👨‍👩‍👧");
        assert!(cell.flags.contains(Flags::WIDE_CHAR));
        assert!(term.grid()[Line(0)][Column(1)].flags.contains(Flags::WIDE_CHAR_SPACER));
    }

    /// Any other call in between ends the cluster: an emoji after a cursor
    /// move is a new character, not part of the one before.
    #[test]
    fn a_cursor_move_ends_a_cluster() {
        assert_eq!(column_after("👍\x1b[C🏽", true), 1 + 2 + 1 + 2);
    }
}

#[cfg(test)]
mod drawing {
    use unicode_width::UnicodeWidthStr;

    /// ratatui decides how many cells after a symbol to skip from the
    /// symbol's string width. A cluster that the emulator puts in two cells
    /// must also measure two here, or the text after it is not drawn.
    #[test]
    fn ratatui_measures_each_cluster_as_two() {
        let wrong: Vec<String> = ["👍🏽", "👨‍👩‍👧", "👨‍💻", "🇸🇬", "❤️", "☺️", "1️⃣", "🏳️‍🌈", "👋🏻"]
            .iter()
            .filter(|s| s.width() != 2)
            .map(|s| format!("{s} measures {}", s.width()))
            .collect();
        assert!(wrong.is_empty(), "{}", wrong.join(", "));
    }
}
