//! The grid (Ctrl-] w, or ▦ on a tag's chip): every window of a tag at
//! once in the content half, each a tile with its conversation, its answers
//! and a draft of its own. The owner's design, 2026-12-30, settled on a
//! mockup first (`docs/tui-grid.md`, `docs/mockups/tui-grid.html`).
//!
//! It has two shapes. Where the terminal is wide enough one window is open in
//! the middle, as it is without a grid, and every window of the tag is a card
//! at its right (`Stage`): a reply is at most 100 columns wide, so a page
//! over the whole of a wide terminal was more than half empty (the owner,
//! 2026-12-31). Elsewhere, or when asked for, they are up to nine tiles.
//!
//! The windows are only *drawn* together. tmux's windows are not joined,
//! moved or resized: a chat page is wrapped by this program to whatever
//! width it is given, so nine of them need nothing of tmux. The tile with
//! the keyboard is tmux's current window — a click on another is the same
//! `select-window` a click on the rail is — so every command that acts on
//! the current window (its menu, the model, the tools on the right) acts on
//! that tile without knowing about the grid.
//!
//! What is authored here is only that the grid is up and which chips it
//! was opened with; which windows those are, and in what order, is the
//! rail's. It never scrolls: the windows that have no tile are names on one
//! row at the bottom, and nothing takes a tile by itself, whatever an
//! agent's state becomes.
//!
//! A window with no conversation shows its terminal, to look at only. Its
//! screen is read with `capture-pane` through the control client, which
//! starts no process, when tmux says the window had output.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use unicode_width::UnicodeWidthStr;

use crate::agents::{AgentRow, Phase};
use crate::chat::Later;
use crate::chat::text::Paint;
use crate::control::Tag;
use crate::overlay::{Menu, put};
use crate::rail::{Corner, CornerOf, age, colour_rgb, kind_mark, truncate_end};
use crate::tag_filter::TagFilter;
use crate::{App, Drag, Focus, MenuFor, Overlay, embed, tmux};

/// The smallest tile worth reading, and the most of them each way: nine at
/// most, however big the terminal (the owner's limit).
const LEAST_W: u16 = 60;
const LEAST_H: u16 = 18;
const MOST: u16 = 3;
/// Between two tiles, and beside the outer ones: the tiles are cards on a
/// darker ground, and a border each side by side read as one double line.
const GAP_W: u16 = 2;
const GAP_H: u16 = 1;
/// A tile's heading — the rail's picture is two rows — and the blank row
/// under it.
const HEAD: u16 = 2;

/// Beside the cards the middle keeps at least this much, which leaves a
/// reply four fifths of its widest; past `MIDDLE_FULL` it is no wider for it
/// (`reply_width`), and the cards take what is left.
const MIDDLE_W: u16 = 104;
const MIDDLE_FULL: u16 = 131;
/// A card's width, at least and at most.
const CARD_W: u16 = 54;
const CARD_MOST_W: u16 = 70;
/// A card's height at most, so that two windows are not two towers.
const CARD_MOST_H: u16 = 24;
/// From this height a card has its question in two rows, blank rows round
/// it, and what it asks of the person to be answered on it; a lower one is
/// `low`: a row of the question, and of the answer what rows are left.
const CARD_WHOLE_H: u16 = 10;

/// tmux's name for the one subscription that says which windows had output.
const ACTIVITY: &str = "attache_grid";

/// How the windows are shown.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum View {
    /// One open in the middle, all of them cards at its right.
    Cards,
    /// Up to nine tiles.
    #[default]
    Tiles,
    /// One of the tiles' windows large, with a way back to them.
    Large,
}

#[derive(Default)]
pub struct Grid {
    /// The chips it was opened with.
    pub which: TagFilter,
    pub view: View,
    /// The tile that had the keyboard last, to come back to.
    last: Option<String>,
    /// A press on a tile, for the second one that makes a double click.
    press: Option<(Instant, String)>,
    hits: Vec<(Rect, Hit)>,
    /// The terminals on it, as `capture-pane` last gave them, by pane.
    screens: HashMap<String, Vec<String>>,
    /// When tmux last saw output in each window (`#{window_activity}`).
    activity: HashMap<String, String>,
    subscribed: bool,
}

impl Grid {
    pub fn new(which: TagFilter, view: View) -> Grid {
        Grid { which, view, ..Grid::default() }
    }
}

#[derive(Clone, PartialEq)]
enum Hit {
    Back,
    Close,
    /// "Cards" or "Grid", beside Close.
    Show(View),
    /// The heading over the window in the middle.
    Heading,
    /// A window with no tile.
    Rest(String),
}

/// The content half with one window open in the middle and cards beside it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Stage {
    /// All of the content half.
    pub half: Rect,
    /// The window in the middle, its heading and its edge included.
    pub frame: Rect,
    /// What is left of that for the window itself: the content half for
    /// everything that draws a window or is told its size.
    pub page: Rect,
    /// The columns of cards, none where there is no room for one: the middle
    /// is what stays.
    pub columns: u16,
    pub side: Rect,
}

/// None where even the middle would be too small for a frame.
pub fn stage(half: Rect) -> Option<Stage> {
    if half.width < 30 || half.height < 10 {
        return None;
    }
    let inner = half.width - GAP_W;
    let spare = inner.saturating_sub(MIDDLE_W + GAP_W);
    let (columns, card) = match () {
        _ if spare >= 2 * CARD_W + GAP_W => (2, (inner.saturating_sub(MIDDLE_FULL + 2 * GAP_W) / 2).clamp(CARD_W, CARD_MOST_W)),
        _ if spare >= CARD_W => (1, spare.min(CARD_MOST_W)),
        _ => (0, 0),
    };
    // A row over them for the heading, one under them for the edge.
    let (y, height) = (half.y + 1, half.height - 2);
    let side = columns * (card + GAP_W);
    let frame = Rect { x: half.x + GAP_W / 2, y, width: inner - side, height };
    let page = Rect { x: frame.x + 1, y: y + HEAD, width: frame.width - 2, height: height - HEAD };
    Some(Stage { half, frame, page, columns, side: Rect { x: frame.right() + GAP_W, y, width: side.saturating_sub(GAP_W), height } })
}

/// Where `n` windows' cards go: row by row in the rail's order, all of one
/// height, lower the more there are, with the rows left over going to the
/// first ones. None is left out until they would be no more than headings.
pub fn cards(n: usize, stage: &Stage) -> Vec<Rect> {
    let columns = stage.columns as usize;
    let height = (stage.side.height + GAP_H) as usize;
    let shown = n.min(columns * (height / (HEAD + GAP_H) as usize));
    if shown == 0 {
        return Vec::new();
    }
    let rows = shown.div_ceil(columns);
    let tall = height.min(rows * (CARD_MOST_H + GAP_H) as usize);
    let (each, over) = (tall / rows, tall % rows);
    let width = (stage.side.width + GAP_W) / stage.columns;
    (0..shown)
        .map(|i| {
            let (row, column) = (i / columns, (i % columns) as u16);
            Rect {
                x: stage.side.x + column * width,
                y: stage.side.y + (row * each + row.min(over)) as u16,
                width: width - GAP_W,
                height: (each + usize::from(row < over)) as u16 - GAP_H,
            }
        })
        .collect()
}

/// One tile: whose, where, and the pane it shows — a conversation's page,
/// or the active pane's terminal.
#[derive(Clone, Debug)]
pub struct Spot {
    pub window: String,
    pub rect: Rect,
    pub pane: String,
    pub page: bool,
}

/// Where `n` windows go in the content half, under the heading: the tiles,
/// as many as stay readable. As square as it comes out, a column more
/// before a row more — terminals are wide — and a last row that is not full
/// shares its whole width.
pub fn arrange(n: usize, content: Rect) -> Vec<Rect> {
    let across = (content.width / (LEAST_W + GAP_W)).clamp(1, MOST) as usize;
    // Without the heading and the row of names, whether or not it is needed,
    // so that one window more never costs a row of tiles.
    let down = (content.height.saturating_sub(2) / (LEAST_H + GAP_H)).clamp(1, MOST) as usize;
    let shown = n.min(across * down);
    if shown == 0 || content.height < 4 {
        return Vec::new();
    }
    let square = (1..).find(|c| c * c >= shown).unwrap_or(1);
    let columns = square.max(shown.div_ceil(down)).min(across);
    let rows = shown.div_ceil(columns);
    // Each tile with the gap after it, so the gaps are even. The bottom row
    // has one too: the edge of the tile with the keyboard is drawn in it.
    let (width, height) = (content.width as usize, (content.height - 1 - u16::from(n > shown)) as usize);
    let cut = |whole: usize, i: usize, of: usize| (whole * i / of) as u16;
    (0..shown)
        .map(|i| {
            let (row, column) = (i / columns, i % columns);
            let here = if row + 1 == rows { shown - columns * (rows - 1) } else { columns };
            let (x0, x1) = (cut(width, column, here), cut(width, column + 1, here));
            let (y0, y1) = (cut(height, row, rows), cut(height, row + 1, rows));
            Rect {
                x: content.x + GAP_W / 2 + x0,
                y: content.y + 1 + y0,
                width: (x1 - x0).saturating_sub(GAP_W),
                height: (y1 - y0).saturating_sub(GAP_H),
            }
        })
        .collect()
}

impl App {
    /// Whether the tiles are what the content half shows.
    pub fn grid_up(&self) -> bool {
        self.grid_here().is_some_and(|g| g.view == View::Tiles)
    }

    /// Whether a window is open in the middle with the cards beside it — or
    /// would be, were there room for them.
    pub fn cards_up(&self) -> bool {
        self.grid_here().is_some_and(|g| g.view == View::Cards)
    }

    /// Whether the content half, all of it, is wide enough for cards.
    fn cards_fit(&self) -> bool {
        stage(self.content_half()).is_some_and(|s| s.columns > 0)
    }

    /// Whether one of its windows is shown large, with the grid to go back to.
    pub fn grid_behind(&self) -> bool {
        self.grid_here().is_some_and(|g| g.view == View::Large)
    }

    /// The grid is the front host's; for any other `self.h` there is none.
    fn grid_here(&self) -> Option<&Grid> {
        self.grid.as_ref().filter(|_| self.in_front() && self.split != crate::Split::Rail)
    }

    /// The tiles or the cards, and the windows that have none, in the rail's
    /// order.
    pub fn grid_layout(&self) -> Option<(Vec<Spot>, Vec<String>)> {
        let grid = self.grid_here()?;
        let windows: Vec<_> = self.window_order().into_iter().filter(|w| grid.which.shows(&w.tags)).collect();
        let rects = match grid.view {
            View::Cards => stage(self.content_half()).map(|s| cards(windows.len(), &s)).unwrap_or_default(),
            _ => arrange(windows.len(), self.content_half()),
        };
        let rest = windows.iter().skip(rects.len()).map(|w| w.id.clone()).collect();
        let spots = windows
            .iter()
            .zip(rects)
            .map(|(w, rect)| {
                let page = self.grid_agent(&w.id).filter(|a| a.is_followed()).map(|a| a.pane.clone());
                Spot { window: w.id.clone(), rect, page: page.is_some(), pane: page.unwrap_or_else(|| w.pane.clone()) }
            })
            .collect();
        Some((spots, rest))
    }

    /// The agent a window is shown by. Of several in one window a card shows
    /// the one that needs the person, whichever pane was used last: the others
    /// are not in sight anywhere to say so. A tile does not, since it may have
    /// the keyboard, and would turn to another agent under it.
    fn grid_agent(&self, window: &str) -> Option<&AgentRow> {
        let asks = self.cards_up().then(|| self.window_agents(window).into_iter().find(|a| a.phase == Phase::NeedsYou)).flatten();
        asks.or_else(|| self.window_agent(window))
    }

    /// The cards while they are at the side.
    pub fn card_spots(&self) -> Vec<Spot> {
        if self.cards_up() { self.grid_layout().map(|(spots, _)| spots).unwrap_or_default() } else { Vec::new() }
    }

    /// The tiles or the cards that are terminals.
    fn grid_terminals(&self) -> Vec<Spot> {
        self.grid_layout().filter(|_| !self.grid_behind()).map(|(spots, _)| spots).unwrap_or_default().into_iter().filter(|s| !s.page).collect()
    }

    /// The tiles while they are in front.
    pub fn grid_spots(&self) -> Option<Vec<Spot>> {
        self.grid_layout().filter(|_| self.grid_up()).map(|(spots, _)| spots)
    }

    /// The tile with the keyboard: tmux's current window's, when it has one.
    pub fn grid_focus(&self) -> Option<Spot> {
        let current = self.current_window()?.id.clone();
        self.grid_spots()?.into_iter().find(|s| s.window == current)
    }

    /// Ctrl-] w: the lit chips' windows, or back to the grid, or away.
    pub fn toggle_grid(&mut self) {
        match &self.grid {
            Some(g) if g.view == View::Large => self.grid_back(),
            Some(_) => self.close_grid(),
            None => self.open_grid(self.h.tag_filter.clone()),
        }
    }

    pub fn open_grid(&mut self, which: TagFilter) {
        if self.h.tmux.is_remote() || !self.in_front() {
            self.status = Some(("The grid shows this machine's windows only, for now".into(), true));
            return;
        }
        if self.split == crate::Split::Rail {
            self.status = Some(("The grid needs the content half beside the rail".into(), true));
            return;
        }
        let view = if self.cards_fit() { View::Cards } else { View::Tiles };
        if self.grid.as_ref().is_some_and(|g| g.which == which) {
            return self.grid_show(view);
        }
        self.close_grid();
        self.grid = Some(Grid::new(which, view));
        if self.grid_layout().is_none_or(|(spots, _)| spots.is_empty()) {
            self.grid = None;
            self.status = Some(("No windows to show there".into(), true));
            return;
        }
        self.grid_show(view);
    }

    pub fn close_grid(&mut self) {
        self.stop_activity();
        let staged = self.cards_up();
        self.grid = None;
        self.cursor_style = None;
        if staged {
            self.relayout();
        }
    }

    /// The tiles in front again, with the keyboard on one.
    pub fn grid_back(&mut self) {
        self.grid_show(View::Tiles);
    }

    /// One shape or the other, with one of its windows in front.
    pub fn grid_show(&mut self, view: View) {
        let Some(grid) = self.grid.as_mut() else { return };
        grid.view = view;
        grid.press = None;
        // Read again: nothing followed them meanwhile.
        grid.screens.clear();
        let last = grid.last.clone();
        self.focus = Focus::Tmux;
        self.cursor_style = None;
        // The middle is smaller than the content half, and tmux's drawing of
        // the window in it is the middle's size, as beside a tool.
        self.relayout();
        let (spots, rest) = self.grid_layout().unwrap_or_default();
        let mut there: Vec<String> = spots.into_iter().map(|s| s.window).collect();
        if view == View::Cards {
            there.extend(rest);
        }
        if self.current_window().is_none_or(|w| !there.contains(&w.id)) {
            let to = there.iter().find(|w| Some(*w) == last.as_ref()).or(there.first());
            if let Some(w) = to.and_then(|id| self.window(id)).cloned() {
                self.select(&w.session, Some(&w.id));
            }
        }
    }

    /// The window in front by itself: in the middle beside the cards where
    /// they fit, else large with the tiles behind it.
    pub fn grid_enlarge(&mut self) {
        let view = if self.cards_fit() { View::Cards } else { View::Large };
        if let Some(grid) = self.grid.as_mut() {
            grid.view = view;
            grid.press = None;
        }
        self.cursor_style = None;
        self.relayout();
    }

    /// Before a window is selected: one with no tile is shown by itself.
    pub fn grid_before_select(&mut self, window: Option<&str>) {
        if let Some(spots) = self.grid_spots() {
            if !spots.iter().any(|s| Some(s.window.as_str()) == window) {
                self.grid_enlarge();
            }
        }
    }

    // MARK: the terminals on it

    /// Run with every pass of the main loop: asks tmux to say which windows
    /// have output while a terminal is on the grid, and reads one that has
    /// not been read yet.
    pub fn sync_grid(&mut self) {
        let terminals = self.grid_terminals();
        if terminals.is_empty() {
            return self.stop_activity();
        }
        let subscribe = self.h.subscriptions && self.grid.as_ref().is_some_and(|g| !g.subscribed);
        if let (true, Some(control)) = (subscribe, self.h.control.as_mut()) {
            // One format over every session's windows: a subscription to a
            // window is told only about the control client's own session
            // (measured on next-3.9, as is that output moves the figure).
            control.send(
                &format!("refresh-client -B '{ACTIVITY}::#{{S:#{{W:#{{window_id}}=#{{window_activity}} }}}}'"),
                Tag::Ignore,
            );
            if let Some(g) = self.grid.as_mut() {
                g.subscribed = true;
            }
        }
        for s in terminals {
            if self.grid.as_ref().is_some_and(|g| !g.screens.contains_key(&s.pane)) {
                self.capture(&s.pane);
            }
        }
    }

    fn stop_activity(&mut self) {
        let Some(grid) = self.grid.as_mut().filter(|g| g.subscribed) else { return };
        grid.subscribed = false;
        grid.activity.clear();
        if let Some(control) = self.h.control.as_mut() {
            control.send(&format!("refresh-client -B {ACTIVITY}"), Tag::Ignore);
        }
    }

    /// The control client was started again: what it was told is forgotten.
    pub fn grid_control_restarted(&mut self) {
        if self.in_front() {
            if let Some(g) = self.grid.as_mut() {
                g.subscribed = false;
            }
        }
    }

    fn capture(&mut self, pane: &str) {
        if !tmux::is_id(pane, '%') {
            return;
        }
        let tag = Tag::Screen(pane.to_string());
        if let Some(control) = self.h.control.as_mut().filter(|c| !c.in_flight(tag.clone())) {
            control.send(&format!("capture-pane -e -p -t {pane}"), tag);
        }
    }

    pub fn captured(&mut self, pane: String, lines: Vec<String>) {
        if let Some(g) = self.grid.as_mut() {
            g.screens.insert(pane, lines);
        }
    }

    /// `%subscription-changed` for the grid's own subscription; true when
    /// the line was that, and so says nothing about the lists.
    pub fn on_activity(&mut self, line: &str) -> bool {
        let Some(rest) = line.strip_prefix("%subscription-changed ").and_then(|r| r.strip_prefix(ACTIVITY)) else { return false };
        let Some((_, values)) = rest.split_once(" : ") else { return true };
        let now: HashMap<String, String> =
            values.split(' ').filter_map(|p| p.split_once('=')).map(|(w, at)| (w.to_string(), at.to_string())).collect();
        let terminals = self.grid_terminals();
        let Some(grid) = self.grid.as_mut() else { return true };
        let was = std::mem::replace(&mut grid.activity, now);
        let moved: Vec<String> =
            terminals.iter().filter(|s| was.get(&s.window) != grid.activity.get(&s.window)).map(|s| s.pane.clone()).collect();
        for pane in moved {
            self.capture(&pane);
            // tmux counts output in whole seconds: what came later in the
            // same second changes nothing it would tell of. One more read
            // once that second is over has it.
            self.later(Duration::from_millis(1200), Later::Screen { pane });
        }
        true
    }

    pub fn capture_again(&mut self, pane: &str) {
        if self.grid_terminals().iter().any(|s| s.pane == pane) {
            self.capture(pane);
        }
    }

    // MARK: input

    /// True when the key was the grid's. Esc on a window shown large goes
    /// back; it never stops an agent while there is a grid, where the same
    /// key pressed once more than meant would — Stop is a click.
    pub fn grid_key(&mut self, key: &KeyEvent) -> bool {
        let esc = key.code == KeyCode::Esc && key.modifiers.is_empty();
        if self.grid_behind() {
            let Some(pane) = self.chat_pane().filter(|_| esc) else { return false };
            // A card or a panel over the draft is what Esc closes first.
            let open = self.h.chat.pages.get(&pane).is_some_and(|p| p.tuner.is_some() || p.panel().is_some());
            if !open {
                self.grid_back();
            }
            return !open;
        }
        if !self.grid_up() {
            return false;
        }
        if let (KeyCode::PageUp | KeyCode::PageDown, Some(pane)) = (key.code, self.chat_pane()) {
            self.scroll_tile(&pane, key.code == KeyCode::PageUp, 10);
            return true;
        }
        match self.chat_pane() {
            Some(pane) => esc && self.h.chat.pages.get(&pane).is_some_and(|p| p.can_stop() && p.tuner.is_none()),
            None => {
                let why = if self.grid_focus().is_some() { "Double-click a terminal to use it" } else { "Click a tile first" };
                self.status = Some((why.into(), false));
                true
            }
        }
    }

    fn grid_hit(&self, at: Position) -> Option<Hit> {
        self.grid_here()?.hits.iter().find(|(r, _)| r.contains(at)).map(|(_, h)| h.clone())
    }

    /// A click on "back to the grid" over a window shown large.
    pub fn grid_back_click(&mut self, mouse: &MouseEvent) -> bool {
        let at = Position { x: mouse.column, y: mouse.row };
        if !self.grid_behind() || self.grid_hit(at) != Some(Hit::Back) {
            return false;
        }
        if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
            self.grid_back();
            self.drag = Drag::Done;
        }
        true
    }

    /// The mouse on anything of the content half but the window in the
    /// middle. A press on a card opens its window there; one on an answer it
    /// asks for answers it, and the middle stays as it is.
    pub fn stage_mouse(&mut self, mouse: MouseEvent) {
        let at = Position { x: mouse.column, y: mouse.row };
        if self.grid_hit(at).is_some() {
            return self.grid_mouse(mouse);
        }
        self.chat.hover = None;
        let Some(spot) = self.card_spots().into_iter().find(|s| s.rect.contains(at)) else { return };
        match mouse.kind {
            MouseEventKind::Moved => self.chat.hover = self.chat_hit(at),
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown if spot.page => {
                self.scroll_tile(&spot.pane, mouse.kind == MouseEventKind::ScrollUp, 3);
            }
            MouseEventKind::Down(MouseButton::Left) => {
                self.drag = Drag::Done;
                if let Some(target) = self.chat_hit(at) {
                    return self.act(&spot.pane, target);
                }
                self.focus = Focus::Tmux;
                let Some(w) = self.window(&spot.window).cloned() else { return };
                // To the agent that asks, when the card shows that one and
                // not the pane used last.
                let asks = self.grid_agent(&w.id).is_some_and(|a| a.phase == Phase::NeedsYou);
                if asks && w.pane != spot.pane {
                    self.select_pane(&w.session, &w.id, &spot.pane);
                } else if self.current_window().is_none_or(|c| c.id != w.id) {
                    self.select(&w.session, Some(&w.id));
                }
            }
            MouseEventKind::Down(MouseButton::Right) => {
                self.drag = Drag::Done;
                self.grid_menu(&spot.window, at);
            }
            _ => {}
        }
    }

    pub fn grid_mouse(&mut self, mouse: MouseEvent) {
        let at = Position { x: mouse.column, y: mouse.row };
        if let Some(hit) = self.grid_hit(at) {
            self.chat.hover = None;
            match (mouse.kind, hit) {
                (MouseEventKind::Down(MouseButton::Left), Hit::Close) => self.close_grid(),
                (MouseEventKind::Down(MouseButton::Left), Hit::Show(view)) => self.grid_show(view),
                (MouseEventKind::Down(MouseButton::Left), Hit::Heading) => self.focus = Focus::Tmux,
                (MouseEventKind::Down(MouseButton::Right), Hit::Heading) => {
                    if let Some(id) = self.current_window().map(|w| w.id.clone()) {
                        self.grid_menu(&id, at);
                    }
                }
                (MouseEventKind::Down(MouseButton::Left), Hit::Rest(id)) => {
                    if let Some(w) = self.window(&id).cloned() {
                        self.focus = Focus::Tmux;
                        self.select(&w.session, Some(&w.id));
                    }
                }
                (MouseEventKind::Down(MouseButton::Right), Hit::Rest(id)) => self.grid_menu(&id, at),
                _ => return,
            }
            self.drag = Drag::Done;
            return;
        }
        let Some(spot) = self.grid_spots().unwrap_or_default().into_iter().find(|s| s.rect.contains(at)) else {
            self.chat.hover = None;
            return;
        };
        if let MouseEventKind::Down(button) = mouse.kind {
            self.focus = Focus::Tmux;
            if self.current_window().is_none_or(|w| w.id != spot.window) {
                if let Some(w) = self.window(&spot.window).cloned() {
                    self.select(&w.session, Some(&w.id));
                }
            }
            if button == MouseButton::Left {
                // Twice on a tile shows it large, wherever it was pressed
                // but on something a click already does, or in the draft,
                // where a double click takes a word.
                let taken = spot.page
                    && (self.chat_hit(at).is_some()
                        || self.h.chat.pages.get(&spot.pane).and_then(|p| p.composer_area).is_some_and(|(r, _)| r.contains(at)));
                let grid = self.grid.as_mut().expect("a tile has a grid");
                let again = grid
                    .press
                    .take()
                    .is_some_and(|(when, window)| window == spot.window && when.elapsed() < Duration::from_millis(400));
                if again && !taken {
                    if let Some(page) = self.h.chat.pages.get_mut(&spot.pane) {
                        page.selection = None;
                        page.selecting = false;
                    }
                    self.grid_enlarge();
                    self.drag = Drag::Done;
                    return;
                }
                grid.press = (!taken).then(|| (Instant::now(), spot.window.clone()));
                self.drag = if spot.page { Drag::Chat(spot.pane.clone()) } else { Drag::Done };
            }
        }
        if spot.page && matches!(mouse.kind, MouseEventKind::ScrollUp | MouseEventKind::ScrollDown) {
            self.scroll_tile(&spot.pane, mouse.kind == MouseEventKind::ScrollUp, 3);
        } else if spot.page {
            self.chat_mouse(&spot.pane, mouse, spot.rect);
        } else if mouse.kind == MouseEventKind::Down(MouseButton::Right) {
            self.grid_menu(&spot.window, at);
        } else {
            self.chat.hover = None;
        }
    }

    fn grid_menu(&mut self, window: &str, at: Position) {
        let Some(w) = self.window(window) else { return };
        let target = MenuFor::Window { session: w.session.clone(), window: w.id.clone(), pane: None };
        self.reload_projects();
        self.overlay = Some(Overlay::Menu(Menu::new(at), target, Some(at)));
    }

    // MARK: drawing

    fn grid_name(&self) -> String {
        match self.grid.as_ref().map(|g| &g.which) {
            Some(TagFilter::Tags(ids)) => {
                let names: Vec<&str> = self.h.tags.iter().filter(|t| ids.contains(&t.id)).map(|t| t.name.as_str()).collect();
                names.join(" + ")
            }
            Some(TagFilter::Untagged) => "Untagged".into(),
            _ => "All".into(),
        }
    }

    /// A window's state in a word, and its colour: attache-host's word for
    /// its agent, or that it is a terminal.
    fn grid_state(&self, agent: Option<&AgentRow>, paint: Paint) -> (&'static str, Color, Option<Phase>) {
        match agent {
            Some(a) => match a.phase {
                Phase::NeedsYou => ("needs you", paint.amber(), Some(Phase::NeedsYou)),
                Phase::Working => ("working", paint.accent(), Some(Phase::Working)),
                Phase::Done => ("done", paint.green(), Some(Phase::Done)),
                Phase::Idle => ("idle", paint.dim(), Some(Phase::Idle)),
            },
            None => ("terminal", paint.dim(), None),
        }
    }

    pub fn draw_grid(&mut self, buf: &mut Buffer, content: Rect) -> Option<Position> {
        let (spots, rest) = self.grid_layout()?;
        let paint = self.paint();
        fill(buf, content, Some(paint.desk()));
        let mut hits = Vec::new();
        self.draw_grid_top(buf, content, &spots, &rest, paint, &mut hits);

        let focus = self.grid_focus().map(|s| s.window);
        let mut cursor = None;
        for spot in &spots {
            let on = focus.as_ref() == Some(&spot.window);
            let at = self.draw_grid_tile(buf, spot, on, paint);
            if on && self.focus == Focus::Tmux {
                cursor = at;
            }
        }
        if !rest.is_empty() {
            self.draw_grid_rest(buf, content, &rest, paint, &mut hits);
        }
        self.grid_drawn(hits, focus, &spots);
        cursor
    }

    /// What a frame leaves for the events after it.
    fn grid_drawn(&mut self, hits: Vec<(Rect, Hit)>, focus: Option<String>, spots: &[Spot]) {
        if let Some(g) = self.grid.as_mut() {
            g.hits = hits;
            if focus.is_some() {
                g.last = focus;
            }
            let panes: HashSet<&String> = spots.iter().map(|s| &s.pane).collect();
            g.screens.retain(|p, _| panes.contains(p));
        }
    }

    /// The row over them: which windows, how many, what they are doing, and
    /// the ways to the other shape and out.
    fn draw_grid_top(&self, buf: &mut Buffer, content: Rect, spots: &[Spot], rest: &[String], paint: Paint, hits: &mut Vec<(Rect, Hit)>) {
        let dim = Style::new().fg(paint.dim());
        let bold = Style::new().add_modifier(Modifier::BOLD);
        let link = Style::new().fg(paint.accent());
        let right = content.right();
        let view = self.grid.as_ref().map(|g| g.view);
        let mut ways = vec![(" Close ", Hit::Close, link)];
        if view == Some(View::Cards) || self.cards_fit() {
            for (word, to) in [(" Grid ", View::Tiles), (" Cards ", View::Cards)] {
                ways.push((word, Hit::Show(to), if view == Some(to) { bold } else { link }));
            }
        }
        let mut close_x = right.saturating_sub(1);
        for (word, hit, style) in ways {
            close_x = close_x.saturating_sub(word.width() as u16);
            let mut x = close_x;
            put(buf, &mut x, content.y, right, word, style);
            hits.push((Rect { x: close_x, y: content.y, width: x - close_x, height: 1 }, hit));
        }
        let mut x = content.x + 1;
        put(buf, &mut x, content.y, close_x, &format!("▦ {}", self.grid_name()), bold);
        let n = spots.len() + rest.len();
        // With no room for a card none is shown, and the row still counts
        // them: it is what says that one needs the person.
        let shown = if rest.is_empty() || spots.is_empty() { String::new() } else { format!(", {} shown", spots.len()) };
        put(buf, &mut x, content.y, close_x, &format!("  {n} window{}{shown}   ", if n == 1 { "" } else { "s" }), dim);
        let states: Vec<_> =
            spots.iter().map(|s| &s.window).chain(rest).map(|w| self.grid_state(self.grid_agent(w), paint)).collect();
        for (phase, label) in [(Phase::NeedsYou, "need you"), (Phase::Working, "working"), (Phase::Done, "done")] {
            let these: Vec<_> = states.iter().filter(|s| s.2 == Some(phase)).collect();
            if let Some(first) = these.first() {
                put(buf, &mut x, content.y, close_x, &format!(" ● {} {label}  ", these.len()), Style::new().fg(first.1));
            }
        }
    }

    /// Everything of the content half but the window in the middle: the
    /// ground, the heading and the edge round that window, and the cards. The
    /// window is drawn after it, in `Stage::page`, by what always draws it.
    pub fn draw_stage(&mut self, buf: &mut Buffer, stage: &Stage) {
        let Some((spots, rest)) = self.grid_layout() else { return };
        let paint = self.paint();
        fill(buf, stage.half, Some(paint.desk()));
        fill(buf, stage.frame, None);
        let mut hits = Vec::new();
        self.draw_grid_top(buf, stage.half, &spots, &rest, paint, &mut hits);
        let open = self.current_window().map(|w| w.id.clone());
        // Over the page it is the agent on it; its card tells of the others.
        let agent = open.as_deref().and_then(|id| self.window_agent(id));
        let ground = self.draw_heading(buf, stage.frame, open.as_deref(), agent, true, paint);
        self.draw_edge(buf, stage.frame, ground, paint);
        self.round_tile(buf, stage.frame, true, ground, paint);
        hits.push((Rect { height: HEAD, ..stage.frame }, Hit::Heading));
        for spot in &spots {
            self.draw_side_card(buf, spot, open.as_ref() == Some(&spot.window), paint);
        }
        if stage.columns > 0 && !rest.is_empty() {
            let row = Rect { x: stage.side.x - 1, width: stage.half.right() - stage.side.x + 1, ..stage.half };
            self.draw_grid_rest(buf, row, &rest, paint, &mut hits);
        }
        let last = open.filter(|id| spots.iter().any(|s| s.window == *id) || rest.contains(id));
        self.grid_drawn(hits, last, &spots);
    }

    /// A window as a card beside the open one: enough to tell which it is
    /// and how it is doing. It never has the keyboard, so it has no draft,
    /// and the open window's card is told by its heading alone.
    fn draw_side_card(&mut self, buf: &mut Buffer, spot: &Spot, on: bool, paint: Paint) {
        let r = spot.rect;
        fill(buf, r, None);
        let low = r.height < CARD_WHOLE_H;
        // A whole card has a blank row under its heading and at its foot.
        let blank = u16::from(!low);
        let text = Rect { x: r.x + 2, y: r.y + HEAD + blank, width: r.width.saturating_sub(4), height: r.height.saturating_sub(HEAD + 2 * blank) };
        if spot.page && self.h.chat.pages.contains_key(&spot.pane) {
            let under = Rect { y: r.y + HEAD, height: r.height.saturating_sub(HEAD), ..r };
            self.draw_card_page(buf, under, text, &spot.pane, low);
        } else if !spot.page {
            if let Some(lines) = self.grid.as_ref().and_then(|g| g.screens.get(&spot.pane)) {
                let cols = self.h.pane_titles.get(&spot.pane).map_or(0, |t| t.place.width);
                embed::draw_captured(lines, cols, buf, text, self.outer.truecolor);
            }
        }
        let ground = self.draw_heading(buf, r, Some(&spot.window), self.grid_agent(&spot.window), on, paint);
        self.round_tile(buf, r, false, ground, paint);
    }

    /// One window as a card. Its heading is its entry on the rail — the same
    /// picture, name and place — so the two are found by the same look; its
    /// ground is a tint of the picture's colour, the rail's highlight on the
    /// tile with the keyboard, and amber on one that needs the person.
    fn draw_grid_tile(&mut self, buf: &mut Buffer, spot: &Spot, on: bool, paint: Paint) -> Option<Position> {
        let r = spot.rect;
        fill(buf, r, None);
        let text = Rect { x: r.x + 2, y: r.y + HEAD + 1, width: r.width.saturating_sub(4), height: r.height.saturating_sub(HEAD + 1) };
        let mut cursor = None;
        if spot.page && self.h.chat.pages.contains_key(&spot.pane) {
            cursor = self.draw_tile_page(buf, text, &spot.pane, on);
        } else if !spot.page {
            let screen = Rect { height: text.height.saturating_sub(1), ..text };
            if let Some(lines) = self.grid.as_ref().and_then(|g| g.screens.get(&spot.pane)) {
                let cols = self.h.pane_titles.get(&spot.pane).map_or(0, |t| t.place.width);
                embed::draw_captured(lines, cols, buf, screen, self.outer.truecolor);
            }
            let mut x = text.x;
            put(buf, &mut x, r.bottom() - 1, r.right() - 2, "view only — double-click to use it", Style::new().fg(paint.dim()));
        }

        let ground = self.draw_heading(buf, r, Some(&spot.window), self.grid_agent(&spot.window), on, paint);
        if on {
            self.draw_edge(buf, r, ground, paint);
        }
        self.round_tile(buf, r, on, ground, paint);
        cursor
    }

    /// The two rows over a tile, a card or the window in the middle: its
    /// entry on the rail, and what `agent` in it is doing. Returns their
    /// ground. `on`: it is the window in front.
    fn draw_heading(&self, buf: &mut Buffer, r: Rect, id: Option<&str>, agent: Option<&AgentRow>, on: bool, paint: Paint) -> Color {
        let accent = self.rail_highlight().0.map_or(paint.accent(), |(_, ground)| ground);
        let Some(window) = id.and_then(|id| self.window(id)).cloned() else {
            fill(buf, Rect { height: HEAD.min(r.height), ..r }, Some(accent));
            return accent;
        };
        let (word, colour, phase) = self.grid_state(agent, paint);
        let asks = phase == Some(Phase::NeedsYou);
        let ground = match () {
            _ if on => accent,
            _ if asks => self.rgb(if paint.dark { (138, 90, 16) } else { (217, 138, 16) }),
            _ => self.window_tint(&window, if paint.dark { 0.34 } else { 0.18 }),
        };
        let loud = on || asks;
        let ink = match () {
            _ if !loud => paint.mix(1.0),
            _ if crate::chat::tile::is_light(ground) && on => paint.rgb(paint.bg.r, paint.bg.g, paint.bg.b),
            _ => self.rgb((255, 255, 255)),
        };
        let base = Style::new().bg(ground).fg(ink);
        let quiet = if loud { base } else { base.fg(paint.dim()) };
        for y in r.y..r.y + HEAD {
            let mut x = r.x;
            put(buf, &mut x, y, r.right(), &" ".repeat(r.width as usize), base);
        }
        self.draw_picture_on(buf, r.x + 1, r.y, r.right(), &window, ground);
        let since = agent.filter(|a| a.since > 0).map(|a| age(a.since, crate::rail::now()));
        // An idle window says only for how long; the others say what.
        let state = match (phase, since) {
            (Some(Phase::Idle), since) => since.unwrap_or_default(),
            (Some(_), Some(t)) if t != "now" => format!("● {word} {t}"),
            (Some(_), _) => format!("● {word}"),
            (None, _) => word.to_string(),
        };
        let state_x = r.right().saturating_sub(2 + state.width() as u16);
        let mut x = r.x + 6;
        let room = state_x.saturating_sub(x + 2) as usize;
        put(buf, &mut x, r.y, state_x, &truncate_end(&self.heading(&window), room), base.add_modifier(Modifier::BOLD));
        let mut sx = state_x.max(x);
        let stressed = if loud { base } else { base.fg(colour) };
        put(buf, &mut sx, r.y, r.right(), &state, if phase == Some(Phase::Idle) || phase.is_none() { stressed } else { stressed.add_modifier(Modifier::BOLD) });
        let agents = self.window_agents(&window.id).len();
        let mut place = self.place(&window);
        if agents > 1 {
            place.push_str(&format!(" · {agents} agents"));
        }
        let mut x = r.x + 6;
        put(buf, &mut x, r.y + 1, r.right() - 1, &truncate_end(&place, r.width.saturating_sub(8) as usize), quiet);
        ground
    }

    fn draw_edge(&self, buf: &mut Buffer, r: Rect, ground: Color, paint: Paint) {
        // The edge of the tile with the keyboard, flush with its heading:
        // blocks against the outside of the card, since a box-drawing line
        // runs down the middle of its cell and stood half a column inside
        // the heading above it (the owner's screenshot, 2026-12-30). The
        // right one is a left block reversed, there being no right quarter
        // in the common set. What lies across the card, as the draft does,
        // reaches the edge; the bottom is in the gap, under the card.
        let edge = Style::new().fg(ground);
        for y in r.y + HEAD..r.bottom() {
            for (x, beside, block, style) in [(r.x, r.x + 1, "▎", edge), (r.right() - 1, r.right() - 2, "▊", edge.add_modifier(Modifier::REVERSED))] {
                let under = buf.cell((beside, y)).map_or(Color::Reset, |c| c.bg);
                let mut x = x;
                put(buf, &mut x, y, r.right(), block, style.bg(under));
            }
        }
        let mut x = r.x;
        put(buf, &mut x, r.bottom(), r.right(), &"▔".repeat(r.width as usize), edge.bg(paint.desk()));
    }

    /// The card's corners, as round as the rail's selection (the owner's ask,
    /// 2026-12-31): a small picture in each corner cell, none of which has
    /// text in it. Where pictures cannot lie among the cells the card stays
    /// square; no character is a filled corner this small.
    fn round_tile(&self, buf: &mut Buffer, r: Rect, on: bool, ground: Color, paint: Paint) {
        let (true, Some(desk), Some(colour)) = (self.cards_shown(), colour_rgb(paint.desk()), colour_rgb(ground)) else { return };
        for (x, right) in [(r.x, false), (r.right() - 1, true)] {
            // A low card's last row can have a ground of its own — what the
            // window asks, or the heading — and then so has its corner.
            let beside = if right { x - 1 } else { x + 1 };
            let floor = buf.cell((beside, r.bottom() - 1)).and_then(|c| colour_rgb(c.bg));
            let foot = match floor {
                _ if on => (CornerOf::Edge, colour),
                Some(floor) => (CornerOf::Floor, floor),
                None => (CornerOf::Foot, colour),
            };
            for (y, (of, colour)) in [(r.y, (CornerOf::Head, colour)), (r.bottom() - 1, foot)] {
                let corner = Corner { of, right, desk, colour };
                for y in y..y + corner.rows() {
                    // With no background of its own: the picture is under
                    // any cell that has one.
                    if let Some(cell) = buf.cell_mut((x, y)) {
                        cell.reset();
                    }
                }
                self.add_rail_picture(corner.placement(x, y));
            }
        }
    }

    /// The windows with no tile, one row at the bottom. One that needs you
    /// comes first, so it is never the one there was no room to name.
    fn draw_grid_rest(&self, buf: &mut Buffer, content: Rect, rest: &[String], paint: Paint, hits: &mut Vec<(Rect, Hit)>) {
        let (y, right) = (content.bottom() - 1, content.right());
        let card = Style::new().bg(paint.desk());
        let mut x = content.x;
        put(buf, &mut x, y, right, &" ".repeat(content.width as usize), card);
        let mut order: Vec<(&String, (&str, Color, Option<Phase>))> = rest.iter().map(|id| (id, self.grid_state(self.grid_agent(id), paint))).collect();
        order.sort_by_key(|(_, s)| s.2 != Some(Phase::NeedsYou));
        x = content.x + 1;
        put(buf, &mut x, y, right, &format!("+{} ", rest.len()), card.fg(paint.dim()).add_modifier(Modifier::BOLD));
        for (i, (id, (word, colour, phase))) in order.iter().enumerate() {
            let Some(window) = self.window(id) else { continue };
            let name = truncate_end(&self.heading(window), 24);
            let width = (name.width() + word.width() + 5) as u16;
            if x + width + 5 > right {
                put(buf, &mut x, y, right, &format!(" +{}", order.len() - i), card.fg(paint.dim()));
                break;
            }
            let rect = Rect { x, y, width, height: 1 };
            let asks = *phase == Some(Phase::NeedsYou);
            let ground = if self.hover.is_some_and(|at| rect.contains(at)) {
                paint.hover()
            } else if asks {
                paint.asking()
            } else {
                paint.desk()
            };
            let base = Style::new().bg(ground);
            let weight = if asks { base.add_modifier(Modifier::BOLD) } else { base };
            let (mark, mark_colour) = self.window_agent(id).map_or(("❯", None), |a| kind_mark(&a.kind));
            put(buf, &mut x, y, right, " ", base);
            put(buf, &mut x, y, right, mark, base.fg(mark_colour.unwrap_or(paint.dim())));
            put(buf, &mut x, y, right, " ", base);
            put(buf, &mut x, y, right, &format!("{name} "), weight);
            put(buf, &mut x, y, right, word, weight.fg(*colour));
            put(buf, &mut x, y, right, " ", base);
            hits.push((rect, Hit::Rest(id.to_string())));
            x += 1;
        }
    }

    /// The part of the content half a page shown large is drawn in: under
    /// the way back to the grid, when there is one. A page can give up a
    /// row; tmux's own drawing cannot without being resized, so over a
    /// terminal the way back is a tag in the corner. Beside the cards the row
    /// is blank, between the page and its heading.
    pub fn page_area(&self, content: Rect) -> Rect {
        if (self.grid_behind() || self.cards_up()) && self.tiles().is_none() && self.chat_pane().is_some() && content.height > 1 {
            Rect { y: content.y + 1, height: content.height - 1, ..content }
        } else {
            content
        }
    }

    pub fn draw_grid_back(&mut self, buf: &mut Buffer, content: Rect) {
        if !self.grid_behind() {
            return;
        }
        let paint = self.paint();
        let text = format!(" ← ▦ {} ", self.grid_name());
        let key = if self.chat_pane().is_some() { "Esc " } else { "Ctrl-] w " };
        let width = (text.width() + key.width()) as u16;
        let row = self.page_area(content) != content;
        let start = if row { content.x + 1 } else { content.right().saturating_sub(width).max(content.x) };
        let mut x = start;
        let base = Style::new().bg(paint.card());
        put(buf, &mut x, content.y, content.right(), &text, base.fg(paint.accent()).add_modifier(Modifier::BOLD));
        put(buf, &mut x, content.y, content.right(), key, base.fg(paint.dim()));
        if let Some(g) = self.grid.as_mut() {
            g.hits = vec![(Rect { x: start, y: content.y, width: x - start, height: 1 }, Hit::Back)];
        }
    }
}

/// Every cell of `r` blank, on `ground` or on none of its own.
fn fill(buf: &mut Buffer, r: Rect, ground: Option<Color>) {
    for y in r.top()..r.bottom() {
        for x in r.left()..r.right() {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.reset();
                if let Some(ground) = ground {
                    cell.set_bg(ground);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn half(width: u16, height: u16) -> Rect {
        Rect { x: 44, y: 0, width, height }
    }

    #[test]
    fn the_cards_give_way_before_the_middle_does() {
        let at = |w| stage(half(w, 68)).map(|s| (s.columns, s.frame.width, cards(1, &s).first().map_or(0, |c| c.width))).unwrap();
        // The owner's terminal, and the widths the shape changes at.
        assert_eq!(at(243), (2, 129, 54));
        assert_eq!((at(218), at(217)), ((2, 104, 54), (1, 143, 70)));
        assert_eq!((at(162), at(161)), ((1, 104, 54), (0, 159, 0)));
        // Wider than a reply needs, the cards have the rest, then the middle.
        assert_eq!((at(261), at(400)), ((2, 131, 62), (2, 254, 70)));
        assert!(stage(half(29, 68)).is_none() && stage(half(200, 9)).is_none());
    }

    #[test]
    fn many_cards_get_lower_and_none_is_left_out() {
        let s = stage(half(243, 68)).unwrap();
        let heights = |n| cards(n, &s).iter().step_by(2).map(|c| c.height).collect::<Vec<_>>();
        assert_eq!(heights(2), [24]);
        assert_eq!(heights(6), [22, 21, 21]);
        assert_eq!(heights(12), [11, 10, 10, 10, 10, 10]);
        assert_eq!(heights(29), [vec![4; 7], vec![3; 8]].concat());
        assert_eq!((cards(44, &s).len(), cards(50, &s).len()), (44, 44));
        for width in [162, 200, 218, 243, 300] {
            for height in [20, 48, 68, 90] {
                let s = stage(half(width, height)).unwrap();
                assert!(s.frame.right() < s.side.x && s.side.right() < s.half.right() && s.side.bottom() < s.half.bottom());
                for n in 1..60 {
                    let all = cards(n, &s);
                    for (i, a) in all.iter().enumerate() {
                        assert!(a.height >= HEAD && s.side.intersection(*a) == *a, "{n} in {width}x{height}");
                        let near = Rect { x: a.x - 1, y: a.y, width: a.width + 2, height: a.height + 1 };
                        assert!(all[i + 1..].iter().all(|b| near.intersection(*b).is_empty()));
                    }
                    // Down to the middle's last row, unless they are as tall
                    // as a card gets.
                    let last = all[all.len() - 1];
                    assert!(last.bottom() == s.side.bottom() || last.height == CARD_MOST_H);
                }
            }
        }
    }

    const BIG: Rect = Rect { x: 35, y: 0, width: 225, height: 62 };

    /// Rows of tiles, each as how many it has.
    fn rows(rects: &[Rect]) -> Vec<usize> {
        let mut out: Vec<(u16, usize)> = Vec::new();
        for r in rects {
            match out.last_mut() {
                Some((y, n)) if *y == r.y => *n += 1,
                _ => out.push((r.y, 1)),
            }
        }
        out.into_iter().map(|(_, n)| n).collect()
    }

    #[test]
    fn the_shape_follows_how_many_there_are() {
        let shapes: Vec<Vec<usize>> = (1..=9).map(|n| rows(&arrange(n, BIG))).collect();
        assert_eq!(
            shapes,
            [vec![1], vec![2], vec![2, 1], vec![2, 2], vec![3, 2], vec![3, 3], vec![3, 3, 1], vec![3, 3, 2], vec![3, 3, 3]]
        );
    }

    #[test]
    fn tiles_fill_the_half_with_even_gaps() {
        for (content, most) in [(BIG, 9), (Rect { width: 155, height: 48, ..BIG }, 4), (Rect { width: 400, height: 120, ..BIG }, 9), (Rect { width: 50, height: 20, ..BIG }, 1)] {
            for n in 1..=14 {
                let rects = arrange(n, content);
                assert_eq!(rects.len(), n.min(most), "{n} in {content:?}");
                let names = u16::from(n > most);
                for (i, a) in rects.iter().enumerate() {
                    assert!(a.y > content.y && a.x > content.x && a.right() < content.right() && a.bottom() < content.bottom() - names);
                    // One column and one row more all round, and still apart.
                    let near = Rect { x: a.x - 1, y: a.y, width: a.width + 2, height: a.height + 1 };
                    assert!(rects[i + 1..].iter().all(|b| near.intersection(*b).is_empty()));
                }
                // Every row runs from edge to edge, and the last to the row
                // kept under it.
                for y in rects.iter().map(|r| r.y).collect::<HashSet<_>>() {
                    let row: Vec<_> = rects.iter().filter(|r| r.y == y).collect();
                    assert_eq!(row[0].x, content.x + 1);
                    assert_eq!(row[row.len() - 1].right(), content.right() - 1);
                }
                assert_eq!(rects[rects.len() - 1].bottom(), content.bottom() - names - 1);
            }
        }
    }

    #[test]
    fn no_tile_is_smaller_than_can_be_read_where_there_is_room() {
        for n in 1..=12 {
            assert!(arrange(n, BIG).iter().all(|r| r.width >= LEAST_W && r.height >= LEAST_H), "{n}");
        }
        assert!(arrange(0, BIG).is_empty());
    }
}
