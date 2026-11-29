//! The rail: sessions and their windows, the usage block under them and the
//! footer. Everything it lists is what tmux or attache-cli last said; the only
//! things it keeps of its own are which sessions are folded and which windows
//! are hidden.

use std::time::{Duration, Instant};

use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use unicode_width::UnicodeWidthStr;

use crate::overlay::{Menu, put};
use crate::{Action, App, Drag, Layout, MenuFor, Overlay, Row, host};

pub const KEYS_HELP: &str = "Ctrl-] then:\n\
    \x20 n / p    next / previous window      1-9   that window of this session\n\
    \x20 s / S    next / previous session     c     new window\n\
    \x20 r        rename this window          h     hide it from the rail\n\
    \x20 x        kill this window (asks)     m     this window's menu\n\
    \x20 g        the Git tool on the right   Tab   move the keyboard between tmux and the tool\n\
    \x20 b        hide / show the rail        q     quit (tmux and everything in it keep running)\n\
    \x20 Ctrl-]   a literal Ctrl-]\n\n\
    Mouse: click a window to open it, double-click to rename it, drag it to reorder,\n\
    right-click a window or a session for everything else. Drag a divider to resize.";

const DIM: Color = Color::Indexed(244);
const GIT_BUTTON: &str = " Git ";

/// Where a dragged window would land: the window it would go in front of
/// (None for the end of its session), and the row to underline.
struct DropPlan {
    anchor: Option<String>,
    line_row: usize,
}

fn percent_color(p: f64) -> Color {
    if p >= 80.0 {
        Color::Indexed(167)
    } else if p >= 50.0 {
        Color::Indexed(178)
    } else {
        Color::Indexed(71)
    }
}

impl App {
    /// The rail's rows, in order, with nothing scrolled away.
    pub fn build_rows(&self) -> Vec<(Row, Line<'static>)> {
        let mut rows = vec![(Row::Title, Line::default()), (Row::Blank, Line::default())];
        for session in &self.sessions {
            rows.push((Row::Session(session.id.clone()), Line::default()));
            if self.collapsed.contains(&session.id) {
                continue;
            }
            let mut hidden = 0;
            for window in self.windows.iter().filter(|w| w.session == session.id) {
                if self.hidden.contains(&window.id) {
                    hidden += 1;
                } else {
                    rows.push((Row::Window(session.id.clone(), window.id.clone()), Line::default()));
                }
            }
            if hidden > 0 {
                rows.push((Row::Hidden(session.id.clone(), hidden), Line::default()));
            }
        }
        rows
    }

    fn list_height(&self, rail: Rect) -> u16 {
        let usage = self.usage_block().len() as u16;
        rail.height.saturating_sub(1 + if usage > 0 { usage + 1 } else { 0 })
    }

    pub fn draw_rail(&self, buf: &mut Buffer, rail: Rect) {
        let current_session = self.current_session();
        let current_window = self.current_window().map(|w| w.id.clone());
        let list_h = self.list_height(rail);
        let drop = match &self.drag {
            Drag::Window { session, window, over: Some(over), moved: true, .. } => {
                self.drop_plan(session, window, *over).map(|p| p.line_row)
            }
            _ => None,
        };
        let dragged = match &self.drag {
            Drag::Window { window, moved: true, .. } => Some(window.clone()),
            _ => None,
        };
        for (i, row) in self.rows.iter().enumerate().skip(self.rail_scroll as usize) {
            let y = rail.y + (i as u16 - self.rail_scroll);
            if y >= rail.y + list_h {
                break;
            }
            let right = rail.right();
            let mut x = rail.x;
            let underline = if drop == Some(i) { Modifier::UNDERLINED } else { Modifier::empty() };
            match row {
                Row::Title => {
                    put(buf, &mut x, y, right, " Attaché", Style::new().add_modifier(Modifier::BOLD));
                    let mut bx = right.saturating_sub(GIT_BUTTON.width() as u16 + 1);
                    let style = if self.side_open {
                        Style::new().add_modifier(Modifier::REVERSED)
                    } else {
                        Style::new().fg(DIM)
                    };
                    put(buf, &mut bx, y, right, GIT_BUTTON, style);
                }
                Row::Blank => {}
                Row::Session(id) => {
                    let Some(session) = self.sessions.iter().find(|s| &s.id == id) else { continue };
                    let arrow = if self.collapsed.contains(id) { " ▸ " } else { " ▾ " };
                    put(buf, &mut x, y, right, arrow, Style::new().fg(DIM));
                    let mut style = Style::new().add_modifier(Modifier::BOLD | underline);
                    if current_session.as_deref() != Some(id.as_str()) {
                        style = style.fg(DIM);
                    }
                    put(buf, &mut x, y, right, &session.name, style);
                    // The underline of a drop line runs to the edge.
                    if !underline.is_empty() {
                        while x < right {
                            put(buf, &mut x, y, right, " ", Style::new().add_modifier(underline));
                        }
                    }
                }
                Row::Window(session, id) => {
                    let Some(window) = self.window(id) else { continue };
                    let is_current = current_session.as_deref() == Some(session.as_str());
                    let selected = is_current && current_window.as_deref() == Some(id.as_str());
                    let mut style = Style::new().add_modifier(underline);
                    if selected {
                        style = style.add_modifier(Modifier::REVERSED);
                    }
                    if dragged.as_deref() == Some(id.as_str()) {
                        style = style.add_modifier(Modifier::DIM);
                    }
                    // Fill first so the highlight runs to the rail's edge.
                    let mut fx = rail.x;
                    while fx < right {
                        put(buf, &mut fx, y, right, " ", style);
                    }
                    let marker = if window.active && !is_current { "·" } else { " " };
                    put(buf, &mut x, y, right, &format!("  {marker}{:>2} ", window.index), style);
                    let dots: Vec<Color> = window
                        .tags
                        .iter()
                        .filter_map(|t| self.tags.iter().find(|tag| &tag.id == t))
                        .map(|t| host::tag_color(&t.color))
                        .collect();
                    let name_limit = right.saturating_sub(if dots.is_empty() { 1 } else { dots.len() as u16 + 2 });
                    put(buf, &mut x, y, name_limit, &window.name, style);
                    if !dots.is_empty() {
                        let mut dx = right.saturating_sub(dots.len() as u16 + 1);
                        for color in dots {
                            put(buf, &mut dx, y, right, "●", style.fg(color));
                        }
                    }
                }
                Row::Hidden(_, count) => {
                    let text = format!("      {count} hidden · show");
                    put(buf, &mut x, y, right, &text, Style::new().fg(DIM).add_modifier(Modifier::ITALIC | underline));
                }
            }
        }

        // The usage block, above the footer.
        let block = self.usage_block();
        if !block.is_empty() {
            let top = rail.y + list_h;
            let mut x = rail.x;
            let rule: String = format!(" Usage {}", "─".repeat(rail.width as usize));
            put(buf, &mut x, top, rail.right(), &rule, Style::new().fg(DIM));
            for (i, (spans, _)) in block.iter().enumerate() {
                let mut x = rail.x;
                for (text, style) in spans {
                    put(buf, &mut x, top + 1 + i as u16, rail.right(), text, *style);
                }
            }
        }

        let foot_y = rail.bottom().saturating_sub(1);
        let mut x = rail.x;
        let (text, style) = if self.prefix_pending {
            (" ^] n p s c r h x m g Tab b q".to_string(), Style::new().add_modifier(Modifier::REVERSED))
        } else if let Some((status, error)) = &self.status {
            (format!(" {status}"), Style::new().fg(if *error { Color::Indexed(167) } else { Color::Indexed(71) }))
        } else {
            (" ^] keys · right-click menus".to_string(), Style::new().fg(DIM))
        };
        put(buf, &mut x, foot_y, rail.right(), &text, style);
    }

    /// The usage block's lines, each with the provider it is about (for its
    /// tooltip). Empty when there is no attache-cli to ask.
    fn usage_block(&self) -> Vec<(Vec<(String, Style)>, Option<String>)> {
        if self.cli.is_none() {
            return Vec::new();
        }
        let dim = Style::new().fg(DIM);
        match self.usage.desktop.as_ref().map(|(s, w)| (s.as_str(), w.as_str())) {
            Some(("not_running", _)) if self.usage.providers.is_empty() => {
                return vec![(vec![(" The Mac app is not running".into(), dim)], None)];
            }
            Some(("failed", _)) if self.usage.providers.is_empty() => {
                return vec![(vec![(" Could not read usage".into(), Style::new().fg(Color::Indexed(167)))], Some("!".into()))];
            }
            Some(("unsupported", _)) => return Vec::new(),
            None if self.usage.providers.is_empty() => return vec![(vec![(" …".into(), dim)], None)],
            _ => {}
        }
        let mut out = Vec::new();
        // Claude first, as in the Mac app's usage cards; the rest after.
        let rank = |p: &str| match p {
            "claude" => 0,
            "antigravity" => 1,
            "grok" => 2,
            _ => 3,
        };
        let mut providers: Vec<&host::ProviderUsage> = self.usage.providers.values().collect();
        providers.sort_by_key(|p| (rank(&p.provider), p.provider.clone()));
        for p in providers {
            // The provider's own windows, or its first group's when it has
            // only groups (Antigravity: Gemini, Claude/GPT).
            let group = if p.windows.iter().any(|w| w.group.is_none()) {
                None
            } else {
                p.windows.first().and_then(|w| w.group.clone())
            };
            let mine: Vec<&host::UsageWindow> = p.windows.iter().filter(|w| w.group == group).collect();
            let label = group.clone().unwrap_or_else(|| host::provider_label(&p.provider).to_string());
            // " Claude 5h  10% wk  26%" — 23 cells, the narrowest rail.
            let mut spans = vec![(format!(" {:<6} ", truncate(&label, 6)), Style::new())];
            if mine.is_empty() {
                let text = if p.error.is_some() { "unavailable" } else { "—" };
                spans.push((text.into(), dim));
            }
            for (kind, short) in [("session", "5h"), ("weekly", "wk")] {
                if let Some(w) = mine.iter().find(|w| w.kind == kind) {
                    spans.push((short.to_string(), dim));
                    spans.push((format!("{:>4.0}% ", w.used), Style::new().fg(percent_color(w.used))));
                }
            }
            out.push((spans, Some(p.provider.clone())));
        }
        out
    }

    /// What the pointer is resting on, spelled out: a usage row's every
    /// window and when it resets.
    pub fn tooltip_at(&self, at: Position, layout: &Layout) -> Vec<(String, Style)> {
        let Some(rail) = layout.rail.filter(|r| r.contains(at)) else { return Vec::new() };
        let block = self.usage_block();
        let top = rail.y + self.list_height(rail) + 1;
        let Some(i) = at.y.checked_sub(top).map(usize::from) else { return Vec::new() };
        let Some((_, Some(provider))) = block.get(i) else { return Vec::new() };
        if provider == "!" {
            let why = self.usage.desktop.as_ref().map(|(_, w)| w.clone()).unwrap_or_default();
            return vec![(why, Style::new())];
        }
        let Some(p) = self.usage.providers.get(provider) else { return Vec::new() };
        let mut lines = vec![(
            format!("{}{}", host::provider_label(&p.provider), p.plan.as_ref().map(|s| format!(" · {s}")).unwrap_or_default()),
            Style::new().add_modifier(Modifier::BOLD),
        )];
        for w in &p.windows {
            let reset = host::until(w.resets_at);
            let reset = if reset.is_empty() { String::new() } else { format!(" · resets in {reset}") };
            lines.push((format!("{}: {:.0}%{reset}", w.title, w.used), Style::new().fg(percent_color(w.used))));
        }
        if let Some(error) = &p.error {
            lines.push((error.clone(), Style::new().fg(Color::Indexed(167))));
        }
        lines
    }

    // MARK: mouse

    pub fn rail_mouse(&mut self, mouse: MouseEvent, layout: &Layout) {
        let Some(rail) = layout.rail else { return };
        let list_h = self.list_height(rail);
        let in_list = mouse.row < rail.y + list_h;
        let row = (mouse.row.saturating_sub(rail.y) + self.rail_scroll) as usize;
        let at = Position { x: mouse.column, y: mouse.row };
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) if in_list => {
                self.drag = match self.rows.get(row) {
                    Some(Row::Window(session, window)) => Drag::Window {
                        session: session.clone(),
                        window: window.clone(),
                        start: row,
                        over: None,
                        moved: false,
                    },
                    _ => Drag::None,
                };
                if !matches!(self.drag, Drag::Window { .. }) {
                    self.click_row(row, mouse.column - rail.x, rail);
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Drag::Window { start, over, moved, .. } = &mut self.drag {
                    if row != *start {
                        *moved = true;
                    }
                    *over = Some(row);
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if let Drag::Window { session, window, start, over, moved } = std::mem::replace(&mut self.drag, Drag::None) {
                    if moved {
                        if let Some(plan) = over.and_then(|o| self.drop_plan(&session, &window, o)) {
                            self.move_window(&session, &window, plan.anchor);
                        }
                    } else if start == row {
                        self.click_row(row, mouse.column - rail.x, rail);
                    }
                }
            }
            MouseEventKind::Down(MouseButton::Right) if in_list => {
                let target = match self.rows.get(row) {
                    Some(Row::Window(session, window)) => {
                        Some(MenuFor::Window { session: session.clone(), window: window.clone() })
                    }
                    Some(Row::Session(session)) => Some(MenuFor::Session { session: session.clone() }),
                    _ => None,
                };
                if let Some(target) = target {
                    if let MenuFor::Session { .. } = target {
                        self.reload_projects();
                    }
                    self.overlay = Some(Overlay::Menu(Menu::new(at), target, Some(at)));
                }
            }
            MouseEventKind::ScrollUp => self.rail_scroll = self.rail_scroll.saturating_sub(1),
            MouseEventKind::ScrollDown => {
                let max = (self.rows.len() as u16).saturating_sub(list_h);
                self.rail_scroll = (self.rail_scroll + 1).min(max);
            }
            _ => {}
        }
    }

    fn click_row(&mut self, row: usize, column: u16, rail: Rect) {
        let Some(clicked) = self.rows.get(row).cloned() else { return };
        // A double-click is two releases on the same row within 400 ms; the
        // first has already done the single click's work.
        let double = self
            .last_click
            .as_ref()
            .is_some_and(|(r, t)| *r == clicked && t.elapsed() < Duration::from_millis(400));
        self.last_click = if double { None } else { Some((clicked.clone(), Instant::now())) };
        match clicked {
            Row::Title => {
                if column + GIT_BUTTON.width() as u16 + 1 >= rail.width {
                    self.toggle_side();
                }
            }
            Row::Session(id) => {
                if column < 3 {
                    if !self.collapsed.remove(&id) {
                        self.collapsed.insert(id);
                    }
                } else if double {
                    self.run_action(Action::RenameSession { session: id });
                } else {
                    self.select(&id, None);
                }
            }
            Row::Window(session, window) => {
                if double {
                    self.run_action(Action::RenameWindow { window });
                } else {
                    self.select(&session, Some(&window));
                }
            }
            Row::Hidden(session, _) => {
                let ids: Vec<String> =
                    self.windows.iter().filter(|w| w.session == session).map(|w| w.id.clone()).collect();
                for id in ids {
                    self.hidden.remove(&id);
                }
            }
            Row::Blank => {}
        }
    }

    /// Dropping on a row of the same session puts the window there: in front
    /// of the row when dragging up, after it when dragging down; on the
    /// session's own row, first. Anywhere else, nowhere.
    fn drop_plan(&self, session: &str, window: &str, over: usize) -> Option<DropPlan> {
        let visible: Vec<&str> = self
            .windows
            .iter()
            .filter(|w| w.session == session && !self.hidden.contains(&w.id))
            .map(|w| w.id.as_str())
            .collect();
        let from = visible.iter().position(|w| *w == window)?;
        let plan = match self.rows.get(over)? {
            Row::Session(s) if s == session => DropPlan { anchor: visible.first().map(|s| s.to_string()), line_row: over },
            Row::Window(s, t) if s == session => {
                let to = visible.iter().position(|w| w == t)?;
                if to > from {
                    DropPlan { anchor: visible.get(to + 1).map(|s| s.to_string()), line_row: over }
                } else if to < from {
                    DropPlan { anchor: Some(t.clone()), line_row: over.checked_sub(1)? }
                } else {
                    return None;
                }
            }
            _ => return None,
        };
        // Landing where it already is.
        let next = visible.get(from + 1).map(|s| s.to_string());
        if plan.anchor.as_deref() == Some(window) || plan.anchor == next {
            return None;
        }
        Some(plan)
    }

    // MARK: keyboard navigation

    pub fn step_window(&mut self, forward: bool) {
        let order: Vec<(String, String)> =
            self.window_order().iter().map(|w| (w.session.clone(), w.id.clone())).collect();
        if order.is_empty() {
            return;
        }
        let current = self.current_window().map(|w| (w.session.clone(), w.id.clone()));
        let at = current.and_then(|c| order.iter().position(|o| *o == c)).unwrap_or(0);
        let next = if forward { (at + 1) % order.len() } else { (at + order.len() - 1) % order.len() };
        let (s, w) = order[next].clone();
        self.select(&s, Some(&w));
    }

    pub fn step_session(&mut self, forward: bool) {
        let ids: Vec<String> = self.sessions.iter().map(|s| s.id.clone()).collect();
        if ids.is_empty() {
            return;
        }
        let at = self.current_session().and_then(|c| ids.iter().position(|i| *i == c)).unwrap_or(0);
        let next = if forward { (at + 1) % ids.len() } else { (at + ids.len() - 1) % ids.len() };
        let id = ids[next].clone();
        self.select(&id, None);
    }

    pub fn nth_window(&mut self, n: usize) {
        let Some(session) = self.current_session() else { return };
        let target = self
            .windows
            .iter()
            .filter(|w| w.session == session && !self.hidden.contains(&w.id))
            .nth(n)
            .map(|w| w.id.clone());
        if let Some(window) = target {
            self.select(&session, Some(&window));
        }
    }

    /// After every fresh read of the lists: forget hidden windows that are
    /// gone, show again a hidden window tmux made current (unless it is the
    /// one being hidden right now), and keep the Git tool on the current
    /// window's folder.
    pub fn after_lists_changed(&mut self) {
        let existing: std::collections::HashSet<String> = self.windows.iter().map(|w| w.id.clone()).collect();
        self.hidden.retain(|id| existing.contains(id));
        let current = self.current_window().map(|w| w.id.clone());
        match (&current, &self.hiding_active) {
            (Some(c), Some(h)) if c == h => {}
            (Some(c), _) => {
                self.hiding_active = None;
                self.hidden.remove(c);
            }
            _ => {}
        }
        self.follow_window();
    }
}

fn truncate(s: &str, width: usize) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if (out.clone() + &c.to_string()).width() > width {
            break;
        }
        out.push(c);
    }
    out
}
