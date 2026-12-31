//! What is drawn over everything else: a context menu with submenus, a
//! confirmation, a form, a tooltip. All of it is cells this program paints;
//! none of it is tmux's, so none of it is sent anywhere until the person
//! chooses something.

use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::Action;

const BORDER: Color = Color::Indexed(244);

/// How a highlighted row is painted when it carries coloured marks.
///
/// Reverse video swaps every colour in the cell, the marks' included: a
/// tag's ● on the selected rail row came out as a dark dot in a block of the
/// tag's colour (seen in Ghostty, 2026-11-29). With the outer terminal's own
/// colours known, the highlight is painted with them instead — the same
/// picture reverse video gives — and a mark keeps its colour on top. Not
/// known (the terminal did not answer OSC 10/11): reverse video, and the
/// mark's cell is left out of it.
#[derive(Clone, Copy)]
pub struct Highlight(pub Option<(Color, Color)>);

impl Highlight {
    pub fn base(&self, style: Style) -> Style {
        match self.0 {
            Some((fg, bg)) => style.fg(fg).bg(bg),
            None => style.add_modifier(Modifier::REVERSED),
        }
    }

    pub fn mark(&self, style: Style, color: Color) -> Style {
        style.remove_modifier(Modifier::REVERSED).fg(color)
    }
}

// MARK: menu

#[derive(Clone, Default)]
pub struct MenuItem {
    pub label: String,
    /// Coloured dots after the label (a window's tags).
    pub dots: Vec<Color>,
    /// A ● in this colour before the label (a tag in a list of tags).
    pub swatch: Option<Color>,
    /// Some(true) draws a tick; Some(false) leaves the room for one.
    pub check: Option<bool>,
    pub enabled: bool,
    pub action: Option<Action>,
    pub sub: Vec<MenuItem>,
    pub separator: bool,
    /// Dim text after the label.
    pub hint: Option<String>,
    /// Keys that do the same thing, drawn in brackets after the label.
    pub keys: Option<String>,
    /// A picture before the label (a project's icon). It takes the place of
    /// the symbol.
    pub icon: Option<MenuPic>,
    /// The symbol before the label when the row has no `icon`. Rows with an
    /// action take their symbol from the action (`Action::symbol`); this is
    /// for submenus and rows with nothing to do.
    pub glyph: Option<&'static str>,
    /// A picture at the row's right end (the agent a project starts).
    pub badge: Option<MenuPic>,
    /// The row ends or removes something: its label and symbol are drawn in
    /// red, the same red as a dialog's destructive button.
    pub danger: bool,
}

/// Clears the symbol of every row in `items` and of their submenus. A list
/// left with none gives up the room for them too (`has_slot`).
pub fn without_symbols(items: &mut [MenuItem]) {
    for item in items {
        item.glyph = Some("");
        without_symbols(&mut item.sub);
    }
}

/// The colour of a destructive row, the same one a dialog's destructive
/// button uses.
const DANGER: Color = Color::Indexed(1);

/// What a menu row shows in a picture's place. Which one is chosen when
/// the menu is made, by whether pictures can be shown over a menu at all
/// (`App::menu_pictures`), so a row's width never depends on the terminal.
#[derive(Clone, Debug, PartialEq)]
pub enum MenuPic {
    /// A picture by its key among the pictures, two cells wide — about a
    /// square — on one row.
    Picture(String),
    /// Text in its own style, for where pictures cannot be drawn: letters
    /// on a colour, an emoji, an agent's name.
    Text(String, Style),
}

impl MenuPic {
    fn width(&self) -> usize {
        match self {
            MenuPic::Picture(_) => 2,
            MenuPic::Text(text, _) => text.width(),
        }
    }
}

/// A picture a menu row asks for: its key and its cell, two cells wide.
#[derive(Clone, Debug, PartialEq)]
pub struct MenuPlacement {
    pub key: String,
    pub x: u16,
    pub y: u16,
}

impl MenuItem {
    pub fn action(label: impl Into<String>, action: Action) -> Self {
        let danger = action.destructive();
        MenuItem { label: label.into(), enabled: true, danger, action: Some(action), ..Default::default() }
    }
    pub fn submenu(label: impl Into<String>, sub: Vec<MenuItem>) -> Self {
        MenuItem { label: label.into(), enabled: true, sub, ..Default::default() }
    }
    pub fn disabled(label: impl Into<String>) -> Self {
        MenuItem { label: label.into(), enabled: false, ..Default::default() }
    }
    pub fn with_glyph(mut self, glyph: &'static str) -> Self {
        self.glyph = Some(glyph);
        self
    }
    /// The symbol drawn before the label: the picture's place is taken by
    /// `icon` instead. A row with neither (a disabled note) shows a dot, so
    /// every row still has one.
    fn symbol(&self) -> &'static str {
        self.glyph.or(self.action.as_ref().map(Action::symbol)).unwrap_or("·")
    }
    pub fn separator() -> Self {
        MenuItem { separator: true, ..Default::default() }
    }
    fn selectable(&self) -> bool {
        !self.separator && self.enabled
    }
}

pub enum Outcome {
    Nothing,
    Close,
    Run(Action),
}

/// An open menu: where it was opened, which submenus are open along the way,
/// and which item is under the pointer or the arrow keys in each. The items
/// themselves are built afresh from current data on every frame, so a list
/// that arrives while the menu is open (projects, tags) shows up in it.
pub struct Menu {
    pub anchor: Position,
    /// The index of the open submenu's item at each level.
    open: Vec<usize>,
    /// The highlighted item at each level, `open.len() + 1` long.
    hover: Vec<Option<usize>>,
}

struct MenuBox {
    rect: Rect,
    level: usize,
}

impl Menu {
    pub fn new(anchor: Position) -> Menu {
        Menu { anchor, open: Vec::new(), hover: vec![None] }
    }

    /// The items of each open level, root first.
    fn levels<'a>(&self, root: &'a [MenuItem]) -> Vec<&'a [MenuItem]> {
        let mut out = vec![root];
        let mut current = root;
        for &i in &self.open {
            match current.get(i) {
                Some(item) if !item.sub.is_empty() => {
                    current = &item.sub;
                    out.push(current);
                }
                _ => break,
            }
        }
        out
    }

    fn layout(&self, root: &[MenuItem], screen: Rect) -> Vec<MenuBox> {
        let mut boxes = Vec::new();
        let levels = self.levels(root);
        let mut x = self.anchor.x;
        let mut y = self.anchor.y;
        for (level, items) in levels.iter().enumerate() {
            let width = (items.iter().map(|i| item_width(i, has_slot(items))).max().unwrap_or(10) + 2).min(screen.width);
            let height = (items.len() as u16 + 2).min(screen.height);
            if level > 0 {
                let parent: &MenuBox = &boxes[level - 1];
                let row = self.open[level - 1] as u16;
                // To the right of the parent, or to its left when there is
                // no room.
                x = if parent.rect.right() + width <= screen.right() {
                    parent.rect.right()
                } else {
                    parent.rect.x.saturating_sub(width)
                };
                y = parent.rect.y + row;
            }
            let x0 = x.min(screen.right().saturating_sub(width));
            let y0 = y.min(screen.bottom().saturating_sub(height));
            boxes.push(MenuBox { rect: Rect { x: x0, y: y0, width, height }, level });
        }
        boxes
    }

    /// Draws the open levels and returns the pictures their rows ask for,
    /// leaving out any a deeper level is drawn over.
    pub fn draw(&self, root: &[MenuItem], buf: &mut Buffer, screen: Rect, hl: Highlight) -> Vec<MenuPlacement> {
        let levels = self.levels(root);
        let boxes = self.layout(root, screen);
        let mut pictures: Vec<(usize, MenuPlacement)> = Vec::new();
        for b in &boxes {
            draw_frame(buf, b.rect, None);
            let items = levels[b.level];
            for (i, item) in items.iter().enumerate() {
                let y = b.rect.y + 1 + i as u16;
                if y >= b.rect.bottom() - 1 {
                    break;
                }
                let inner = Rect { x: b.rect.x + 1, y, width: b.rect.width.saturating_sub(2), height: 1 };
                if item.separator {
                    for x in b.rect.x..b.rect.right() {
                        let sym = if x == b.rect.x { "├" } else if x + 1 == b.rect.right() { "┤" } else { "─" };
                        set(buf, x, y, sym, Style::new().fg(BORDER));
                    }
                    continue;
                }
                let lit = self.hover.get(b.level).copied().flatten() == Some(i)
                    || self.open.get(b.level) == Some(&i);
                let mut style = Style::new();
                if !item.enabled {
                    style = style.add_modifier(Modifier::DIM);
                }
                if lit && item.enabled {
                    style = hl.base(style);
                }
                // A destructive row is red text, and when it is lit a red
                // bar with white text, so the label stays readable on the
                // highlight; the highlight's own colours would put red text
                // on a dark bar. White is given as RGB: ANSI white is whatever
                // the person's terminal palette makes it, and in a light
                // theme that came out dark.
                if lit && item.danger && item.enabled {
                    style = Style::new().fg(Color::Rgb(255, 255, 255)).bg(DANGER);
                }
                let label_style = if item.danger && item.enabled && !lit { style.fg(DANGER) } else { style };
                fill(buf, inner, style);
                let mut x = inner.x + 1;
                // Every row has a two-cell slot before its label: the picture
                // or the symbol. Labels therefore start in one column whichever
                // row they are on. A list where no row has either has no slot.
                let slot = x;
                let picture = |pic: &MenuPic, x: &mut u16, buf: &mut Buffer, pictures: &mut Vec<(usize, MenuPlacement)>| match pic {
                    MenuPic::Picture(key) => {
                        if *x + 2 <= inner.right() {
                            pictures.push((b.level, MenuPlacement { key: key.clone(), x: *x, y }));
                        }
                        put(buf, x, y, inner.right(), "  ", style);
                    }
                    // Its own colours on the lit row too, as a swatch keeps
                    // its colour there.
                    MenuPic::Text(text, own) => {
                        let mark = if lit && item.enabled { style.remove_modifier(Modifier::REVERSED).patch(*own) } else { style.patch(*own) };
                        put(buf, x, y, inner.right(), text, mark);
                    }
                };
                if has_slot(items) {
                    match &item.icon {
                        Some(icon) => picture(icon, &mut x, buf, &mut pictures),
                        None => put(buf, &mut x, y, inner.right(), item.symbol(), label_style),
                    }
                    x = x.max(slot + 2);
                }
                if let Some(checked) = item.check {
                    put(buf, &mut x, y, inner.right(), if checked { "✓ " } else { "  " }, style);
                }
                if let Some(color) = item.swatch {
                    put(buf, &mut x, y, inner.right(), "● ", hl.mark(style, color));
                }
                put(buf, &mut x, y, inner.right(), &item.label, label_style);
                if !item.dots.is_empty() {
                    put(buf, &mut x, y, inner.right(), " ", style);
                    for color in &item.dots {
                        put(buf, &mut x, y, inner.right(), "●", hl.mark(style, *color));
                    }
                }
                if let Some(hint) = &item.hint {
                    put(buf, &mut x, y, inner.right(), &format!("  {hint}"), style.add_modifier(Modifier::DIM));
                }
                if let Some(keys) = &item.keys {
                    put(buf, &mut x, y, inner.right(), &format!("  [{keys}]"), style.add_modifier(Modifier::DIM));
                }
                // At the row's right end, before a submenu's ▸, so the
                // badges of a list stand in one column.
                if let Some(badge) = &item.badge {
                    let end = inner.right().saturating_sub(if item.sub.is_empty() { 1 } else { 3 });
                    let mut bx = end.saturating_sub(badge.width() as u16).max(x + 1);
                    picture(badge, &mut bx, buf, &mut pictures);
                }
                if !item.sub.is_empty() && inner.width >= 2 {
                    set(buf, inner.right() - 2, y, "▸", style);
                }
            }
        }
        pictures
            .into_iter()
            .filter(|(level, p)| {
                let cells = Rect { x: p.x, y: p.y, width: 2, height: 1 };
                !boxes.iter().any(|b| b.level > *level && b.rect.intersects(cells))
            })
            .map(|(_, p)| p)
            .collect()
    }

    fn hit(&self, root: &[MenuItem], screen: Rect, at: Position) -> Option<(usize, usize)> {
        let levels = self.levels(root);
        // Deepest first: a submenu drawn over its parent wins.
        for b in self.layout(root, screen).iter().rev() {
            if b.rect.contains(at) {
                let row = at.y.checked_sub(b.rect.y + 1)? as usize;
                return (row < levels[b.level].len()).then_some((b.level, row));
            }
        }
        None
    }

    pub fn contains(&self, root: &[MenuItem], screen: Rect, at: Position) -> bool {
        self.layout(root, screen).iter().any(|b| b.rect.contains(at))
    }

    pub fn on_move(&mut self, root: &[MenuItem], screen: Rect, at: Position) {
        let Some((level, index)) = self.hit(root, screen, at) else { return };
        let item = &self.levels(root)[level][index];
        self.open.truncate(level);
        self.hover.truncate(level + 1);
        self.hover[level] = Some(index);
        if item.enabled && !item.sub.is_empty() {
            self.open.push(index);
            self.hover.push(None);
        }
    }

    pub fn on_click(&mut self, root: &[MenuItem], screen: Rect, at: Position) -> Outcome {
        let Some((level, index)) = self.hit(root, screen, at) else { return Outcome::Close };
        let item = self.levels(root)[level][index].clone();
        if !item.selectable() {
            return Outcome::Nothing;
        }
        if let Some(action) = item.action {
            return Outcome::Run(action);
        }
        self.on_move(root, screen, at);
        Outcome::Nothing
    }

    pub fn on_key(&mut self, root: &[MenuItem], key: &KeyEvent) -> Outcome {
        let levels = self.levels(root);
        let level = levels.len() - 1;
        let items = levels[level];
        let step = |from: Option<usize>, forward: bool| -> Option<usize> {
            let n = items.len();
            if n == 0 {
                return None;
            }
            let mut i = from.unwrap_or(if forward { n - 1 } else { 0 });
            for _ in 0..n {
                i = if forward { (i + 1) % n } else { (i + n - 1) % n };
                if items[i].selectable() {
                    return Some(i);
                }
            }
            None
        };
        match key.code {
            KeyCode::Esc => return Outcome::Close,
            KeyCode::Down => self.hover[level] = step(self.hover[level], true),
            KeyCode::Up => self.hover[level] = step(self.hover[level], false),
            KeyCode::Left if level > 0 => {
                self.open.pop();
                self.hover.pop();
            }
            KeyCode::Right | KeyCode::Enter => {
                if let Some(i) = self.hover[level] {
                    let item = &items[i];
                    if !item.selectable() {
                        return Outcome::Nothing;
                    }
                    if let Some(action) = item.action.clone() {
                        if key.code == KeyCode::Enter || item.sub.is_empty() {
                            return Outcome::Run(action);
                        }
                    }
                    if !item.sub.is_empty() {
                        self.open.push(i);
                        let first = item.sub.iter().position(MenuItem::selectable);
                        self.hover.push(first);
                    }
                }
            }
            _ => {}
        }
        Outcome::Nothing
    }
}

/// Whether any row of one list has a picture or a symbol, and so whether its
/// rows leave room for one.
fn has_slot(items: &[MenuItem]) -> bool {
    items.iter().any(|i| !i.separator && (i.icon.is_some() || !i.symbol().is_empty()))
}

fn item_width(item: &MenuItem, slot: bool) -> u16 {
    if item.separator {
        return 4;
    }
    // Padding, the two-cell slot before the label, then the label itself.
    let mut w = 2 + if slot { 2 } else { 0 } + item.label.width();
    if let Some(icon) = &item.icon {
        w += icon.width().saturating_sub(2);
    }
    if item.check.is_some() {
        w += 2;
    }
    if item.swatch.is_some() {
        w += 2;
    }
    if let Some(badge) = &item.badge {
        w += 2 + badge.width();
    }
    if !item.dots.is_empty() {
        w += 1 + item.dots.len();
    }
    if let Some(hint) = &item.hint {
        w += 2 + hint.width();
    }
    if let Some(keys) = &item.keys {
        w += 4 + keys.width();
    }
    if !item.sub.is_empty() {
        w += 3;
    }
    w as u16
}

// MARK: dialogs

pub struct Field {
    pub label: String,
    pub text: String,
    /// In characters, not bytes.
    cursor: usize,
    /// Texts Up and Down (or a click on ▴ ▾) put in it, in a ring. Typing
    /// anything else stays possible.
    pub offers: Vec<String>,
}

impl Field {
    pub fn new(label: impl Into<String>, text: impl Into<String>) -> Field {
        let text = text.into();
        let cursor = text.chars().count();
        Field { label: label.into(), text, cursor, offers: Vec::new() }
    }

    /// The next offer, or the one before. What was typed joins the ring, so
    /// looking through the offers does not lose it.
    fn step(&mut self, back: bool) {
        let n = self.offers.len();
        let next = match self.offers.iter().position(|o| *o == self.text) {
            Some(i) => (i + if back { n - 1 } else { 1 }) % n,
            None => {
                if !self.text.trim().is_empty() {
                    self.offers.push(self.text.clone());
                }
                if back { n - 1 } else { 0 }
            }
        };
        self.text = self.offers[next].clone();
        self.cursor = self.text.chars().count();
    }

    fn byte_at(&self, chars: usize) -> usize {
        self.text.char_indices().nth(chars).map(|(i, _)| i).unwrap_or(self.text.len())
    }

    fn insert(&mut self, s: &str) {
        let clean: String = s.chars().filter(|c| !c.is_control()).collect();
        let at = self.byte_at(self.cursor);
        self.text.insert_str(at, &clean);
        self.cursor += clean.chars().count();
    }

    fn edit(&mut self, key: &KeyEvent) -> bool {
        let len = self.text.chars().count();
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('a') if ctrl => self.cursor = 0,
            KeyCode::Char('e') if ctrl => self.cursor = len,
            KeyCode::Char('u') if ctrl => {
                let at = self.byte_at(self.cursor);
                self.text.replace_range(..at, "");
                self.cursor = 0;
            }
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
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = len,
            _ => return false,
        }
        true
    }

    /// The visible slice for a box `width` cells wide, and where the cursor
    /// falls in it: the text scrolls so the cursor is always in view.
    fn view(&self, width: usize) -> (String, usize) {
        let chars: Vec<char> = self.text.chars().collect();
        let w = |c: &char| c.width().unwrap_or(0);
        let mut start = 0;
        loop {
            let before: usize = chars[start..self.cursor].iter().map(w).sum();
            if before < width || start >= self.cursor {
                break;
            }
            start += 1;
        }
        let mut shown = String::new();
        let mut used = 0;
        for c in &chars[start..] {
            if used + w(c) > width {
                break;
            }
            used += w(c);
            shown.push(*c);
        }
        let cursor = chars[start..self.cursor].iter().map(w).sum();
        (shown, cursor)
    }
}

/// The cells ▴ ▾ take at the end of a field with offers, the gap included.
const OFFER_ARROWS: u16 = 4;

pub struct Choice {
    pub label: String,
    pub names: Vec<String>,
    pub selected: usize,
    pub colors: Vec<Color>,
}

pub enum DialogOutcome {
    Nothing,
    Cancel,
    Submit,
}

/// A modal box: a title, some lines, optional text fields and one choice,
/// and two buttons — the action, named as what it does, and Cancel.
pub struct Dialog {
    pub title: String,
    pub message: Vec<String>,
    pub fields: Vec<Field>,
    pub choice: Option<Choice>,
    /// A line under the fields that follows what is in them.
    pub note: Option<fn(&Dialog) -> String>,
    /// Confirmed, and waiting for the host's answer: it stays as it is, so
    /// a refusal is said in it without it going and coming back, and takes
    /// nothing but Cancel.
    pub busy: bool,
    pub confirm: String,
    /// A destructive action: the first focus is Cancel, so Return alone
    /// never does it, and the button is drawn in red.
    pub destructive: bool,
    pub error: Option<String>,
    pub purpose: crate::Purpose,
    /// The click that asked, for a question answered where the pointer
    /// already is; none puts the dialog in the middle.
    at: Option<Position>,
    focus: usize,
}

struct DialogLayout {
    rect: Rect,
    fields: Vec<Rect>,
    choice: Option<Rect>,
    confirm: Rect,
    cancel: Rect,
}

impl Dialog {
    pub fn new(title: impl Into<String>, purpose: crate::Purpose) -> Dialog {
        Dialog {
            title: title.into(),
            message: Vec::new(),
            fields: Vec::new(),
            choice: None,
            note: None,
            busy: false,
            confirm: "OK".into(),
            destructive: false,
            error: None,
            purpose,
            at: None,
            focus: 0,
        }
    }

    /// Called with the click that opened it. A question — nothing to fill
    /// in, something to lose — is asked at the pointer, so neither the hand
    /// nor the eyes cross the screen for a yes or no. A form is typed into,
    /// and stays in the middle.
    pub fn opened_by_click(&mut self, at: Position) {
        if self.destructive && self.fields.is_empty() && self.choice.is_none() {
            self.at = Some(at);
        }
    }

    /// Call after filling it in: puts the focus where it should start.
    pub fn ready(mut self) -> Dialog {
        self.focus = if self.destructive || (self.fields.is_empty() && self.choice.is_none()) {
            self.cancel_index()
        } else {
            0
        };
        self
    }

    fn choice_index(&self) -> Option<usize> {
        self.choice.as_ref().map(|_| self.fields.len())
    }
    fn confirm_index(&self) -> usize {
        self.fields.len() + self.choice.is_some() as usize
    }
    fn cancel_index(&self) -> usize {
        self.confirm_index() + 1
    }

    fn layout(&self, screen: Rect) -> DialogLayout {
        let label_w = self.fields.iter().map(|f| f.label.width()).chain(self.choice.iter().map(|c| c.label.width())).max().unwrap_or(0);
        let text_w = self.message.iter().map(|m| m.width()).max().unwrap_or(0);
        let width = (text_w.max(self.title.width()).max(label_w + 34) + 6).max(44).min(screen.width as usize) as u16;
        let rows = 1 + 1 + self.message.len() + if self.message.is_empty() { 0 } else { 1 }
            + self.fields.len() + self.choice.is_some() as usize
            + if self.note.is_some() { 2 } else { 0 } + self.error.is_some() as usize + 2;
        let height = (rows as u16 + 2).min(screen.height);
        let cancel_w = 10;
        let confirm_w = self.confirm.width() as u16 + 4;
        // How far into the box Cancel starts: at its right end.
        let inset = width.saturating_sub(3 + cancel_w);
        let (x, y, cancel_x) = match self.at {
            None => {
                let x = screen.x + (screen.width.saturating_sub(width)) / 2;
                (x, screen.y + (screen.height.saturating_sub(height)) / 3, x + inset)
            }
            // The pointer ends up in the middle of Cancel, so a click made
            // without looking, or the second one of a double click, loses
            // nothing.
            Some(at) => {
                let cancel_x = at.x.saturating_sub(cancel_w / 2);
                let x = cancel_x.saturating_sub(inset).max(screen.x).min(screen.right().saturating_sub(width));
                let y = (at.y + 2).saturating_sub(height).max(screen.y).min(screen.bottom().saturating_sub(height));
                // Against the screen's left edge, where the rail is, the box
                // cannot go far enough left, so the buttons do.
                (x, y, cancel_x.min(x + inset).max(x + inset.min(3)))
            }
        };
        // Left of Cancel; with no room there, right of it, never under the
        // pointer.
        let confirm_x = if cancel_x >= x + 3 + confirm_w + 2 || self.at.is_none() {
            cancel_x.saturating_sub(confirm_w + 2)
        } else {
            cancel_x + cancel_w + 2
        };
        let rect = Rect { x, y, width, height };
        let mut y = rect.y + 3 + self.message.len() as u16 + if self.message.is_empty() { 0 } else { 1 };
        let field_x = rect.x + 3 + label_w as u16 + 2;
        let field_w = rect.right().saturating_sub(field_x + 3);
        let mut fields = Vec::new();
        for field in &self.fields {
            let width = if field.offers.is_empty() { field_w } else { field_w.saturating_sub(OFFER_ARROWS) };
            fields.push(Rect { x: field_x, y, width, height: 1 });
            y += 1;
        }
        let choice = self.choice.as_ref().map(|_| {
            let r = Rect { x: field_x, y, width: field_w, height: 1 };
            y += 1;
            r
        });
        let buttons_y = rect.bottom().saturating_sub(2);
        let confirm = Rect { x: confirm_x, y: buttons_y, width: confirm_w, height: 1 };
        let cancel = Rect { x: cancel_x, y: buttons_y, width: cancel_w, height: 1 };
        DialogLayout { rect, fields, choice, confirm, cancel }
    }

    /// Draws the dialog; returns where the text cursor goes when a field has
    /// the focus — the input method draws its candidates there.
    pub fn draw(&self, buf: &mut Buffer, screen: Rect) -> Option<Position> {
        let l = self.layout(screen);
        draw_frame(buf, l.rect, Some(&self.title));
        let mut y = l.rect.y + 2;
        for line in &self.message {
            let mut x = l.rect.x + 3;
            put(buf, &mut x, y, l.rect.right() - 2, line, Style::new());
            y += 1;
        }
        let mut cursor = None;
        for (i, (field, r)) in self.fields.iter().zip(&l.fields).enumerate() {
            let mut x = l.rect.x + 3;
            put(buf, &mut x, r.y, r.x, &field.label, Style::new().add_modifier(Modifier::DIM));
            let focused = self.focus == i;
            let style = Style::new().add_modifier(Modifier::UNDERLINED);
            fill(buf, *r, style);
            let (shown, at) = field.view(r.width.saturating_sub(1) as usize);
            let mut x = r.x;
            put(buf, &mut x, r.y, r.right(), &shown, style);
            if focused {
                cursor = Some(Position { x: r.x + at as u16, y: r.y });
            }
            if !field.offers.is_empty() {
                let mut x = r.right() + 1;
                put(buf, &mut x, r.y, r.right() + OFFER_ARROWS, "▴ ▾", Style::new());
            }
        }
        if let (Some(choice), Some(r)) = (&self.choice, l.choice) {
            let mut x = l.rect.x + 3;
            put(buf, &mut x, r.y, r.x, &choice.label, Style::new().add_modifier(Modifier::DIM));
            let focused = Some(self.focus) == self.choice_index();
            let mut x = r.x;
            let arrows = if focused { Style::new().add_modifier(Modifier::REVERSED) } else { Style::new() };
            put(buf, &mut x, r.y, r.right(), "‹", arrows);
            put(buf, &mut x, r.y, r.right(), " ", Style::new());
            // A dot only for a choice of colours.
            if let Some(color) = choice.colors.get(choice.selected).copied() {
                put(buf, &mut x, r.y, r.right(), "● ", Style::new().fg(color));
            }
            put(buf, &mut x, r.y, r.right(), &choice.names[choice.selected], Style::new());
            put(buf, &mut x, r.y, r.right(), " ", Style::new());
            put(buf, &mut x, r.y, r.right(), "›", arrows);
        }
        if let Some(note) = self.note {
            let mut x = l.rect.x + 3;
            let ny = l.cancel.y.saturating_sub(2 + self.error.is_some() as u16);
            put(buf, &mut x, ny, l.rect.right() - 2, &note(self), Style::new().add_modifier(Modifier::DIM));
        }
        if let Some(error) = &self.error {
            let mut x = l.rect.x + 3;
            let ey = l.cancel.y.saturating_sub(2);
            put(buf, &mut x, ey, l.rect.right() - 2, error, Style::new().fg(Color::Indexed(1)));
        }
        let button = |buf: &mut Buffer, r: Rect, label: &str, focused: bool, danger: bool| {
            let mut style = Style::new();
            if danger {
                style = style.fg(Color::Indexed(1));
            }
            if focused {
                style = style.add_modifier(Modifier::REVERSED);
            }
            let mut x = r.x;
            put(buf, &mut x, r.y, r.right(), &format!("[ {label} ]"), style);
        };
        button(buf, l.confirm, &self.confirm, self.focus == self.confirm_index(), self.destructive);
        button(buf, l.cancel, "Cancel", self.focus == self.cancel_index(), false);
        cursor
    }

    pub fn on_key(&mut self, key: &KeyEvent) -> DialogOutcome {
        let count = self.cancel_index() + 1;
        match key.code {
            KeyCode::Esc => return DialogOutcome::Cancel,
            _ if self.busy => {}
            KeyCode::Enter => {
                return if self.focus == self.cancel_index() {
                    DialogOutcome::Cancel
                } else {
                    DialogOutcome::Submit
                };
            }
            KeyCode::Up | KeyCode::Down if self.fields.get(self.focus).is_some_and(|f| !f.offers.is_empty()) => {
                self.fields[self.focus].step(key.code == KeyCode::Up);
                self.error = None;
            }
            KeyCode::Tab | KeyCode::Down => self.focus = (self.focus + 1) % count,
            KeyCode::BackTab | KeyCode::Up => self.focus = (self.focus + count - 1) % count,
            _ => {
                if self.focus < self.fields.len() {
                    if self.fields[self.focus].edit(key) {
                        self.error = None;
                    }
                } else if Some(self.focus) == self.choice_index() {
                    let choice = self.choice.as_mut().unwrap();
                    let n = choice.names.len();
                    match key.code {
                        KeyCode::Left => choice.selected = (choice.selected + n - 1) % n,
                        KeyCode::Right | KeyCode::Char(' ') => choice.selected = (choice.selected + 1) % n,
                        _ => {}
                    }
                } else if matches!(key.code, KeyCode::Left | KeyCode::Right) {
                    self.focus = if self.focus == self.confirm_index() { self.cancel_index() } else { self.confirm_index() };
                }
            }
        }
        DialogOutcome::Nothing
    }

    pub fn on_paste(&mut self, text: &str) {
        if self.busy {
            return;
        }
        if let Some(field) = self.fields.get_mut(self.focus) {
            field.insert(&text.replace(['\r', '\n'], " "));
        }
    }

    pub fn on_click(&mut self, screen: Rect, at: Position) -> DialogOutcome {
        let l = self.layout(screen);
        if l.cancel.contains(at) {
            return DialogOutcome::Cancel;
        }
        if self.busy {
            return DialogOutcome::Nothing;
        }
        if l.confirm.contains(at) {
            return DialogOutcome::Submit;
        }
        for (i, r) in l.fields.iter().enumerate() {
            if at.y == r.y && !self.fields[i].offers.is_empty() && (r.right()..r.right() + OFFER_ARROWS).contains(&at.x) {
                self.focus = i;
                self.fields[i].step(at.x < r.right() + 2);
                self.error = None;
            }
            if r.contains(at) {
                self.focus = i;
                let field = &mut self.fields[i];
                let (_, _) = field.view(r.width as usize);
                // Put the cursor at the clicked cell, counting widths.
                let mut cells = 0;
                let mut idx = 0;
                for c in field.text.chars() {
                    if r.x + cells as u16 >= at.x {
                        break;
                    }
                    cells += c.width().unwrap_or(0);
                    idx += 1;
                }
                field.cursor = idx;
            }
        }
        if let (Some(r), Some(i)) = (l.choice, self.choice_index()) {
            if r.contains(at) {
                self.focus = i;
                let choice = self.choice.as_mut().unwrap();
                let n = choice.names.len();
                choice.selected = if at.x <= r.x + 1 { (choice.selected + n - 1) % n } else { (choice.selected + 1) % n };
            }
        }
        DialogOutcome::Nothing
    }

    pub fn field(&self, i: usize) -> &str {
        self.fields.get(i).map(|f| f.text.trim()).unwrap_or("")
    }

    pub fn chosen(&self) -> Option<&str> {
        self.choice.as_ref().map(|c| c.names[c.selected].as_str())
    }
}

// MARK: the command-key panel

/// What each key does after Ctrl-], as the panel lists them: the key's
/// label, what it does, and the key itself for a click on the row.
pub const COMMAND_KEYS: &[(&str, &str, KeyCode)] = &[
    ("a", "agents dashboard", KeyCode::Char('a')),
    ("w", "the lit tags' windows at once / back / close", KeyCode::Char('w')),
    ("n", "next window", KeyCode::Char('n')),
    ("p", "previous window", KeyCode::Char('p')),
    ("s", "next session", KeyCode::Char('s')),
    ("S", "previous session", KeyCode::Char('S')),
    ("1-9", "that window of this session", KeyCode::Char('1')),
    ("c", "new window", KeyCode::Char('c')),
    ("r", "rename this window", KeyCode::Char('r')),
    ("h", "hide it from the rail", KeyCode::Char('h')),
    ("x", "kill this window (asks)", KeyCode::Char('x')),
    ("m", "this window's menu", KeyCode::Char('m')),
    ("t", "chat / terminal of this window (or pane)", KeyCode::Char('t')),
    ("e", "this agent's model and effort", KeyCode::Char('e')),
    ("%", "split right: the same agent on a chat page, else a shell", KeyCode::Char('%')),
    ("\"", "split down", KeyCode::Char('"')),
    ("z", "zoom this pane / all panes back", KeyCode::Char('z')),
    ("X", "close this pane (asks)", KeyCode::Char('X')),
    ("g", "Git tool on the right", KeyCode::Char('g')),
    ("P", "pull requests on the right", KeyCode::Char('P')),
    ("i", "issues on the right", KeyCode::Char('i')),
    ("T", "every tool, and Add Tool…", KeyCode::Char('T')),
    ("Tab", "keyboard to tmux / the tool", KeyCode::Tab),
    ("b", "hide / show the rail", KeyCode::Char('b')),
    ("L", "next rail style (design study)", KeyCode::Char('L')),
    ("q", "quit (tmux keeps running)", KeyCode::Char('q')),
    ("Ctrl-]", "send Ctrl-] to the program", KeyCode::Null),
    ("Esc", "never mind", KeyCode::Esc),
];

/// The panel shown while Ctrl-] waits for its second key: every key and
/// what it does, two columns, centred. Returns each row's rectangle and key
/// so a click can choose one.
pub fn draw_command_keys(buf: &mut Buffer, screen: Rect) -> Vec<(Rect, KeyCode)> {
    let key_w = COMMAND_KEYS.iter().map(|(k, _, _)| k.width()).max().unwrap_or(1) as u16;
    let text_w = COMMAND_KEYS.iter().map(|(_, t, _)| t.width()).max().unwrap_or(1) as u16;
    let col_w = key_w + 2 + text_w + 2;
    let rows = COMMAND_KEYS.len().div_ceil(2) as u16;
    let width = (col_w * 2 + 4).min(screen.width);
    let height = (rows + 4).min(screen.height);
    let rect = Rect {
        x: screen.x + screen.width.saturating_sub(width) / 2,
        y: screen.y + screen.height.saturating_sub(height) / 2,
        width,
        height,
    };
    draw_frame(buf, rect, Some("Ctrl-]  then a key"));
    let mut hits = Vec::new();
    for (i, (key, text, code)) in COMMAND_KEYS.iter().enumerate() {
        let col = (i as u16) / rows;
        let row = (i as u16) % rows;
        let x0 = rect.x + 2 + col * col_w;
        let y = rect.y + 2 + row;
        if y >= rect.bottom() - 1 {
            continue;
        }
        let mut x = x0;
        put(buf, &mut x, y, rect.right() - 1, &format!("{key:>w$}", w = key_w as usize), Style::new().add_modifier(Modifier::BOLD).fg(Color::Indexed(110)));
        x = x0 + key_w + 2;
        put(buf, &mut x, y, rect.right() - 1, text, Style::new());
        hits.push((Rect { x: x0, y, width: col_w, height: 1 }, *code));
    }
    hits
}

// MARK: tooltip

pub fn draw_tooltip(buf: &mut Buffer, screen: Rect, at: Position, lines: &[(String, Style)]) {
    let width = (lines.iter().map(|(t, _)| t.width()).max().unwrap_or(0) as u16 + 4).min(screen.width);
    let height = (lines.len() as u16 + 2).min(screen.height);
    let x = (at.x + 2).min(screen.right().saturating_sub(width));
    let y = if at.y + 1 + height <= screen.bottom() { at.y + 1 } else { at.y.saturating_sub(height) };
    let rect = Rect { x, y, width, height };
    draw_frame(buf, rect, None);
    for (i, (text, style)) in lines.iter().enumerate() {
        let row = rect.y + 1 + i as u16;
        if row >= rect.bottom() - 1 {
            break;
        }
        let mut cx = rect.x + 2;
        put(buf, &mut cx, row, rect.right() - 1, text, *style);
    }
}

// MARK: drawing helpers

fn set(buf: &mut Buffer, x: u16, y: u16, symbol: &str, style: Style) {
    if let Some(cell) = buf.cell_mut((x, y)) {
        cell.set_symbol(symbol).set_style(style);
    }
}

/// The ground every box is filled with: the outer terminal's own
/// background, set once at startup when it said what that is. It looks the
/// same as no colour at all, and is not the same to a terminal showing
/// pictures: the chat page places kitty pictures below every cell that has
/// a background colour, so a box filled with this one covers a picture —
/// a tooltip over a picture used to be drawn behind it (reported
/// 2026-11-29). Unset, boxes have no ground and the pictures are hidden
/// while a menu or dialog is open instead.
static GROUND: std::sync::OnceLock<Color> = std::sync::OnceLock::new();

pub fn set_ground(color: Color) {
    let _ = GROUND.set(color);
}

pub fn has_ground() -> bool {
    GROUND.get().is_some()
}

fn fill(buf: &mut Buffer, r: Rect, style: Style) {
    let style = match (style.bg, GROUND.get()) {
        (None, Some(ground)) => style.bg(*ground),
        _ => style,
    };
    for y in r.y..r.bottom() {
        for x in r.x..r.right() {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.reset();
                cell.set_style(style);
            }
        }
    }
}

fn draw_frame(buf: &mut Buffer, r: Rect, title: Option<&str>) {
    if r.width < 2 || r.height < 2 {
        return;
    }
    // A wide character just left of the box (CJK in a rail row) would be
    // drawn two cells wide by the terminal and cover the box's left edge,
    // which ratatui then skips as that character's second half: the border
    // went missing on exactly those rows. Blank it.
    if r.x > 0 {
        for y in r.y..r.bottom() {
            if let Some(cell) = buf.cell_mut((r.x - 1, y)) {
                if cell.symbol().width() > 1 {
                    cell.set_symbol(" ");
                }
            }
        }
    }
    fill(buf, r, Style::new());
    let b = Style::new().fg(BORDER);
    for x in r.x..r.right() {
        set(buf, x, r.y, "─", b);
        set(buf, x, r.bottom() - 1, "─", b);
    }
    for y in r.y..r.bottom() {
        set(buf, r.x, y, "│", b);
        set(buf, r.right() - 1, y, "│", b);
    }
    set(buf, r.x, r.y, "╭", b);
    set(buf, r.right() - 1, r.y, "╮", b);
    set(buf, r.x, r.bottom() - 1, "╰", b);
    set(buf, r.right() - 1, r.bottom() - 1, "╯", b);
    if let Some(title) = title {
        let mut x = r.x + 2;
        put(buf, &mut x, r.y, r.right() - 2, &format!(" {title} "), Style::new().add_modifier(Modifier::BOLD));
    }
}

const VISIBLE_ON_BLANK: Modifier = Modifier::REVERSED
    .union(Modifier::UNDERLINED)
    .union(Modifier::SLOW_BLINK)
    .union(Modifier::RAPID_BLINK)
    .union(Modifier::CROSSED_OUT);

fn set_trailing(buf: &mut Buffer, x: u16, y: u16, style: Style) {
    if let Some(cell) = buf.cell_mut((x, y)) {
        cell.reset();
        if let Some(bg) = style.bg {
            cell.set_bg(bg);
        }
        let vis = style.add_modifier & VISIBLE_ON_BLANK;
        if !vis.is_empty() {
            cell.set_style(Style::new().add_modifier(vis));
        }
    }
}

/// Write `text` on row `y` from `*x`, stopping before `limit`, and move
/// `*x` past it. Zero-width characters, VS16, ZWJ sequences, and skin-tone
/// modifiers fold into the preceding cell; wide cells stamp their trailing
/// columns with the background so `ratatui` diffs and VT terminals agree.
pub fn put(buf: &mut Buffer, x: &mut u16, y: u16, limit: u16, text: &str, style: Style) {
    if *x > 0 && *x < limit && !text.is_empty() {
        if buf.cell((*x - 1, y)).is_some_and(|cell| cell.symbol().width() > 1) {
            if let Some(cell) = buf.cell_mut((*x - 1, y)) {
                cell.set_symbol(" ");
            }
        }
    }
    let mut last: Option<(u16, u16)> = None;
    for c in text.chars() {
        if c.is_control() {
            continue;
        }
        let w = c.width().unwrap_or(0) as u16;
        if w == 0 {
            let target = last.or_else(|| {
                (*x > 0).then(|| {
                    if *x >= 2 && buf.cell((*x - 2, y)).is_some_and(|cell| cell.symbol().width() > 1) {
                        (*x - 2, 2)
                    } else {
                        (*x - 1, 1)
                    }
                })
            });
            let Some((cx, old_w)) = target else { continue };
            let Some(s) = buf.cell((cx, y)).map(|cell| format!("{}{c}", cell.symbol())) else {
                continue;
            };
            let new_w = s.width().max(1) as u16;
            if new_w > old_w {
                if cx + new_w <= limit {
                    if let Some(cell) = buf.cell_mut((cx, y)) {
                        cell.set_symbol(&s);
                    }
                    for dx in old_w..new_w {
                        set_trailing(buf, cx + dx, y, style);
                    }
                    *x = cx + new_w;
                    last = Some((cx, new_w));
                }
            } else if let Some(cell) = buf.cell_mut((cx, y)) {
                cell.set_symbol(&s);
            }
            continue;
        }
        if let Some((cx, old_w)) = last {
            let joins = ('\u{1F3FB}'..='\u{1F3FF}').contains(&c)
                || buf.cell((cx, y)).is_some_and(|cell| cell.symbol().ends_with('\u{200D}'));
            if joins {
                if let Some(s) = buf.cell((cx, y)).map(|cell| format!("{}{c}", cell.symbol())) {
                    if s.width() as u16 <= old_w {
                        if let Some(cell) = buf.cell_mut((cx, y)) {
                            cell.set_symbol(&s);
                        }
                        continue;
                    }
                }
            }
        }
        if *x + w > limit {
            break;
        }
        if let Some(cell) = buf.cell_mut((*x, y)) {
            cell.set_symbol(c.encode_utf8(&mut [0u8; 4])).set_style(style);
        }
        for dx in 1..w {
            set_trailing(buf, *x + dx, y, style);
        }
        last = Some((*x, w));
        *x += w;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::index::{Column, Line};
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::Term;
    use alacritty_terminal::vte::ansi::{Color as AnsiColor, NamedColor, Processor, StdSyncHandler};

    #[test]
    fn a_menu_row_asks_for_its_pictures_unless_a_deeper_level_covers_them() {
        let mut row = MenuItem::submenu("Attache", vec![MenuItem::disabled("Open"), MenuItem::disabled("Edit…")]);
        row.icon = Some(MenuPic::Picture("icon:a".into()));
        row.badge = Some(MenuPic::Picture("badge:claude".into()));
        let mut plain = MenuItem::disabled("Shell");
        plain.icon = Some(MenuPic::Text("SH".into(), Style::new()));
        let root = vec![row, plain];
        let screen = Rect::new(0, 0, 80, 20);
        let mut buf = Buffer::empty(screen);
        let menu = Menu::new(Position::new(2, 2));
        let placed = menu.draw(&root, &mut buf, screen, Highlight(None));
        assert_eq!(placed.len(), 2);
        // The icon before the label, the badge at the right end before ▸,
        // and the text stand-in drawn in cells.
        assert_eq!((placed[0].key.as_str(), placed[0].x, placed[0].y), ("icon:a", 4, 3));
        assert_eq!(placed[1].key, "badge:claude");
        let right = 2 + item_width(&root[0], true).max(item_width(&root[1], true)) + 2;
        assert_eq!(placed[1].x, right - 1 - 3 - 2);
        assert_eq!(buf[(4, 4)].symbol(), "S");
        // A submenu with no room to the right opens to the left, over the
        // row's icon, and takes that picture off; the badge stays.
        let narrow = Rect::new(0, 0, right + 5, 20);
        let mut buf = Buffer::empty(narrow);
        let mut menu = Menu::new(Position::new(2, 2));
        menu.open = vec![0];
        let placed = menu.draw(&root, &mut buf, narrow, Highlight(None));
        let keys: Vec<&str> = placed.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(keys, ["badge:claude"]);
    }
    #[test]
    fn a_question_opened_by_a_click_has_cancel_under_it_and_the_loss_well_away() {
        let question = || {
            let mut d = Dialog::new("Kill window 1:zsh?", crate::Purpose::KillWindow { window: "@1".into() });
            d.message = vec!["Every process in the window ends, including any AI agent mid-run.".into(), "Hide it instead.".into()];
            d.confirm = "Kill".into();
            d.destructive = true;
            d.ready()
        };
        let screen = Rect::new(0, 0, 150, 45);
        let middle = question().layout(screen);
        for y in 0..screen.height {
            for x in 0..screen.width {
                let at = Position::new(x, y);
                let mut d = question();
                d.opened_by_click(at);
                let l = d.layout(screen);
                assert_eq!(l.rect.intersection(screen), l.rect, "off the screen at {at}");
                assert_eq!((l.rect.width, l.rect.height), (middle.rect.width, middle.rect.height));
                assert!(l.rect.contains(at), "not at the pointer {at}");
                for b in [l.confirm, l.cancel] {
                    assert!(b.x >= l.rect.x + 3 && b.right() <= l.rect.right() - 3, "a button outside the box at {at}");
                }
                assert!(!l.confirm.intersects(l.cancel));
                // Whatever the row, the button that loses something is
                // columns away from the pointer.
                let away = if l.confirm.x > x { l.confirm.x - x } else { (x + 1).saturating_sub(l.confirm.right()) };
                assert!(away >= 6, "{away} columns from the button at {at}");
                // Cancel is under the pointer, but where the box or its
                // border is stopped by the edge of the screen.
                let edge = y < l.rect.height - 2 || y == screen.height - 1 || x < 3 || x >= screen.width - 3;
                assert!(edge || l.cancel.contains(at), "Cancel is not under {at}");
                let again = d.on_click(screen, at);
                assert!(!matches!(again, DialogOutcome::Submit), "done by the click that asked at {at}");
                assert!(edge || matches!(again, DialogOutcome::Cancel));
            }
        }
        // A form is typed into: it stays in the middle.
        let mut form = Dialog::new("Rename tag", crate::Purpose::RenameTag { tag: "t".into() });
        form.fields.push(Field::new("Name", "x"));
        let mut form = form.ready();
        let before = form.layout(screen).rect;
        form.opened_by_click(Position::new(3, 40));
        assert_eq!(form.layout(screen).rect, before);
    }
    #[test]
    fn every_row_has_a_symbol_and_its_label_starts_in_one_column() {
        // A row with an action takes that action's symbol, a row with none a
        // dot; the label starts two cells after the symbol on every row, and
        // a destructive row's label and symbol are red.
        let root = vec![
            MenuItem::action("Rename…", Action::RenameWindow { window: "@1".into(), pane: None }),
            MenuItem::action("Kill This tmux Window…", Action::Kill { window: "@1".into() }),
            MenuItem::disabled("Note"),
        ];
        let screen = Rect::new(0, 0, 60, 10);
        let mut buf = Buffer::empty(screen);
        Menu::new(Position::new(2, 2)).draw(&root, &mut buf, screen, Highlight(None));
        // The frame is at x = 2, y = 2, so the rows are at y = 3, 4, 5 and
        // the slot is at x = 4..6.
        assert_eq!(buf[(4, 3)].symbol(), "✎");
        assert_eq!(buf[(6, 3)].symbol(), "R");
        assert_eq!(buf[(4, 4)].symbol(), "⚠");
        assert_eq!(buf[(6, 4)].symbol(), "K");
        assert_eq!(buf[(4, 5)].symbol(), "·");
        assert_eq!(buf[(6, 5)].symbol(), "N");
        assert_eq!(buf[(6, 4)].fg, DANGER);
        assert_eq!(buf[(4, 4)].fg, DANGER);
        assert_eq!(buf[(6, 3)].fg, Color::Reset);
        // Lit, the destructive row is a red bar with white text instead.
        let mut buf = Buffer::empty(screen);
        let mut menu = Menu::new(Position::new(2, 2));
        menu.hover = vec![Some(1)];
        menu.draw(&root, &mut buf, screen, Highlight(None));
        assert_eq!((buf[(6, 4)].fg, buf[(6, 4)].bg), (Color::Rgb(255, 255, 255), DANGER));
        assert_eq!(buf[(6, 3)].bg, Color::Reset);
    }

    #[test]
    fn a_list_without_symbols_leaves_no_room_for_them() {
        let mut root = vec![
            MenuItem::action("New Tag…", Action::NewTag { window: None }),
            MenuItem::separator(),
            MenuItem::submenu("Edit Tags", vec![MenuItem::action("Rename…", Action::RenameTag { tag: "t".into() })]),
        ];
        let with = item_width(&root[0], has_slot(&root));
        without_symbols(&mut root);
        assert!(!has_slot(&root) && !has_slot(&root[2].sub));
        assert_eq!(item_width(&root[0], has_slot(&root)), with - 2);
        let screen = Rect::new(0, 0, 60, 10);
        let mut buf = Buffer::empty(screen);
        Menu::new(Position::new(2, 2)).draw(&root, &mut buf, screen, Highlight(None));
        assert_eq!(buf[(4, 3)].symbol(), "N");
        assert_eq!(buf[(4, 5)].symbol(), "E");
    }

    #[test]
    fn every_symbol_is_one_cell_wide() {
        use unicode_width::UnicodeWidthStr;
        for symbol in [
            "✎", "↺", "◆", "+", "◉", "✕", "⌂", "⎘", "✦", "⊟", "⚠", "▤", "◌", "⊡", "⌨", "▾", "↗", "⇄", "↻", "⊕", "⊞", "⤢", "⊗", "·",
        ] {
            assert_eq!(symbol.width(), 1, "{symbol} must be one cell");
        }
    }

    use ratatui::backend::{Backend, CrosstermBackend};

    struct TermSize {
        cols: usize,
        rows: usize,
    }
    impl Dimensions for TermSize {
        fn total_lines(&self) -> usize {
            self.rows
        }
        fn screen_lines(&self) -> usize {
            self.rows
        }
        fn columns(&self) -> usize {
            self.cols
        }
    }

    #[test]
    fn wide_char_trailing_cell_clears_on_overlapping_wide_overwrite() {
        let area = Rect::new(0, 0, 10, 1);
        let card = Style::new().bg(Color::Rgb(56, 59, 65));

        let mut buf1 = Buffer::empty(area);
        let mut x1 = 0;
        put(&mut buf1, &mut x1, 0, 10, "a中文", card);
        assert_eq!(buf1[(2, 0)].bg, Color::Rgb(56, 59, 65));

        let mut buf2 = Buffer::empty(area);
        let mut x2 = 0;
        put(&mut buf2, &mut x2, 0, 10, "字", Style::new());

        let diff = buf1.diff(&buf2);
        assert!(
            diff.iter().any(|&(dx, dy, cell)| dx == 2 && dy == 0 && cell.bg == Color::Reset),
            "expected diff to clear (2, 0) bg to Reset, got: {diff:?}"
        );
    }

    #[test]
    fn wide_char_and_vs16_leave_no_stale_bg_in_terminal() {
        let area = Rect::new(0, 0, 20, 1);
        let card = Style::new().bg(Color::Rgb(56, 59, 65));

        let buf0 = Buffer::empty(area);
        let mut buf1 = Buffer::empty(area);
        let mut x1 = 0;
        put(&mut buf1, &mut x1, 0, 20, "a中 ⚠\u{FE0F}   ", card);

        let mut buf2 = Buffer::empty(area);
        let mut x2 = 0;
        put(&mut buf2, &mut x2, 0, 20, "字", Style::new());

        let buf3 = Buffer::empty(area);

        let mut term = Term::new(Config::default(), &TermSize { cols: 20, rows: 1 }, VoidListener);
        let mut parser: Processor<StdSyncHandler> = Processor::new();

        for (prev, next) in [(&buf0, &buf1), (&buf1, &buf2), (&buf2, &buf3)] {
            let mut bytes = Vec::new();
            let mut backend = CrosstermBackend::new(&mut bytes);
            backend.draw(prev.diff_iter(next)).unwrap();
            backend.flush().unwrap();
            parser.advance(&mut term, &bytes);
        }

        let row = &term.grid()[Line(0)];
        for col in 0..20 {
            assert_eq!(
                row[Column(col)].bg,
                AnsiColor::Named(NamedColor::Background),
                "stale bg at col {col}: {:?}",
                row[Column(col)]
            );
        }
    }

    #[test]
    fn put_handles_vs16_zwj_combining_and_controls() {
        let area = Rect::new(0, 0, 20, 1);
        let card = Style::new().bg(Color::Rgb(56, 59, 65));

        let mut buf = Buffer::empty(area);
        let mut x = 0;
        put(&mut buf, &mut x, 0, 20, "⚠\u{FE0F} ok", card);
        assert_eq!(x, 5);
        assert_eq!(buf[(0, 0)].symbol(), "⚠\u{FE0F}");
        assert_eq!(buf[(1, 0)].bg, Color::Rgb(56, 59, 65));
        assert_eq!(buf[(3, 0)].symbol(), "o");
        assert_eq!(crate::chat::text::str_width("⚠\u{FE0F} ok"), 5);

        let mut buf = Buffer::empty(area);
        let mut x = 0;
        put(&mut buf, &mut x, 0, 20, "中\u{0301}a", Style::new());
        assert_eq!(buf[(0, 0)].symbol(), "中\u{0301}");
        assert_eq!(buf[(1, 0)].symbol(), " ");
        assert_eq!(buf[(2, 0)].symbol(), "a");

        let mut buf = Buffer::empty(area);
        let mut x = 0;
        put(&mut buf, &mut x, 0, 20, "👨‍💻a", Style::new());
        assert_eq!(buf[(0, 0)].symbol(), "👨‍💻");
        assert_eq!(buf[(2, 0)].symbol(), "a");

        let mut buf = Buffer::empty(area);
        let mut x = 0;
        put(&mut buf, &mut x, 0, 20, "a\rb", Style::new());
        assert_eq!(buf[(0, 0)].symbol(), "a");
        assert_eq!(buf[(1, 0)].symbol(), "b");
    }
}
