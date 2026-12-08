//! The agents dashboard (Ctrl-] a): every agent on every host at once, drawn
//! over the rail and the content half. The owner's design, 2026-12-08: a
//! workshop — host, then tmux session, then one card per window with an
//! agent in it — under a band of the agents that are waiting on the person,
//! beside a shelf of the ones that finished and have not been looked at, and
//! the subscriptions' usage.
//!
//! Nothing here is new knowledge. Every card is a window the rail already
//! lists and every word on it is attache-cli's (`agents --watch`, one per
//! host, already running); a click is the rail's own click on that window.
//! The one thing authored here is whether the dashboard is up, and whether
//! its shelf is — tmux has no opinion about either.
//!
//! While it is up, nothing behind it counts as looked at: `sync_chat` does
//! not tell attache-cli a finished agent was seen just because its window
//! happens to be the current one under the dashboard.

use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use unicode_width::UnicodeWidthStr;

use crate::agents::{AgentRow, Phase};
use crate::hosts::Link;
use crate::overlay::put;
use crate::rail::truncate_end;
use crate::{App, AppEvent, HostState};

const DIM: Color = Color::Indexed(244);
const AMBER: Color = Color::Indexed(214);
const BLUE: Color = Color::Indexed(74);
const GREEN: Color = Color::Indexed(71);
const CYAN: Color = Color::Indexed(73);
const BORDER: Color = Color::Indexed(240);

/// A card is this wide and tall; a session's box adds one cell each side.
const CARD_W: u16 = 27;
const CARD_H: u16 = 5;
/// The usage box and the shelf are this wide.
const SIDE_W: u16 = 42;

pub struct Dash {
    pub open: bool,
    /// The shelf of finished agents; the owner wanted to try the page with
    /// and without it (2026-12-08), so `d` turns it off and on.
    pub shelf: bool,
    /// A wake is on its way to move the pictures on one frame.
    pub tick_armed: bool,
    frame: u64,
    scroll: u16,
    /// The selected card: (host, window).
    selected: Option<(String, String)>,
    /// Where each card is on the floor, before scrolling, in floor order.
    cards: Vec<((String, String), Rect)>,
    /// What a click at each rectangle opens, as drawn this frame.
    hits: Vec<(Rect, Hit)>,
    /// The press a release must land on to count as a click.
    pressed: Option<Hit>,
}

impl Default for Dash {
    fn default() -> Dash {
        Dash {
            open: false,
            shelf: true,
            tick_armed: false,
            frame: 0,
            scroll: 0,
            selected: None,
            cards: Vec::new(),
            hits: Vec::new(),
            pressed: None,
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
enum Hit {
    Open { host: String, session: String, window: String },
    Shelf,
}

/// One window with an agent in it.
struct Card {
    host: String,
    session: String,
    window: String,
    /// The repository's folder, else the window's folder.
    project: String,
    /// The window's name by `cli/README.md`'s rule, as the rail shows it.
    heading: String,
    agent: AgentRow,
}

struct SessionGroup {
    name: String,
    cards: Vec<Card>,
}

struct HostGroup {
    name: String,
    link: Link,
    sessions: Vec<SessionGroup>,
    /// Windows with no agent in them, which get no card.
    plain: usize,
}

/// The agent that speaks for a window: the one in its active pane when it
/// has one, else the most urgent (`App::window_agent`, for any host).
fn window_agent<'a>(h: &'a HostState, window: &str) -> Option<&'a AgentRow> {
    let active = h.windows.iter().find(|w| w.id == window).map(|w| w.pane.as_str());
    let mut theirs = h.chat.agents.iter().filter(|a| a.window == window);
    let first = theirs.next()?;
    if active == Some(first.pane.as_str()) {
        return Some(first);
    }
    Some(theirs.find(|a| Some(a.pane.as_str()) == active).unwrap_or(first))
}

/// `App::agent_heading`, for any host.
fn heading(h: &HostState, agent: &AgentRow) -> String {
    if let Some(t) = h.pane_titles.get(&agent.pane).filter(|t| t.renamed && !t.title.is_empty()) {
        return t.title.clone();
    }
    agent.topic.clone().unwrap_or_else(|| agent.label().to_string())
}

fn folder(path: &str) -> String {
    path.rsplit('/').find(|s| !s.is_empty()).unwrap_or("~").to_string()
}

fn host_label(name: &str) -> String {
    if name == "local" { "This machine".into() } else { name.to_string() }
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// `42s`, `5m`, `3h`, `2d`.
fn age(since: i64) -> String {
    let s = (now() - since).max(0);
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        3600..86400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

fn ago(since: i64) -> String {
    if now() - since < 45 { "just now".into() } else { format!("{} ago", age(since)) }
}

fn phase_colour(phase: Phase) -> Color {
    match phase {
        Phase::NeedsYou => AMBER,
        Phase::Working => BLUE,
        Phase::Done => GREEN,
        Phase::Idle => DIM,
    }
}

fn kind_colour(kind: &str) -> Color {
    match kind {
        "claude" => Color::Indexed(173),
        "agy" | "gemini" => Color::Indexed(75),
        "codex" => Color::Indexed(141),
        _ => Color::Indexed(250),
    }
}

/// The worker: three rows of four cells, a picture of what the agent is
/// doing. Box-drawing and ASCII only, so every terminal draws it one cell
/// to a character.
fn sprite(agent: &AgentRow, frame: u64) -> [&'static str; 3] {
    match agent.phase {
        Phase::Working if frame % 2 == 0 => [" o ┐", "/|/ ", "/ \\▄"],
        Phase::Working => [" o  ", "/|─┘", "/ \\▄"],
        Phase::NeedsYou if (frame / 2) % 2 == 0 => ["\\o/!", " |  ", "/ \\ "],
        Phase::NeedsYou => ["\\o/ ", " |  ", "/ \\ "],
        Phase::Done => [" o  ", "/|▣ ", "/ \\ "],
        Phase::Idle if agent.unknown => [" o  ", "/|\\ ", "/ \\ "],
        Phase::Idle if (frame / 3) % 2 == 0 => [" o z", "/|\\ ", " ┴┴ "],
        Phase::Idle => [" o Z", "/|\\ ", " ┴┴ "],
    }
}

fn draw_sprite(buf: &mut Buffer, x: u16, y: u16, agent: &AgentRow, frame: u64, base: Style) {
    let colour = phase_colour(agent.phase);
    for (i, line) in sprite(agent, frame).iter().enumerate() {
        for (j, ch) in line.chars().enumerate() {
            let style = match ch {
                '▣' => base.fg(GREEN).add_modifier(Modifier::BOLD),
                '!' => base.fg(AMBER).add_modifier(Modifier::BOLD),
                '┐' | '┘' | '─' | '▄' if agent.phase == Phase::Working => base.fg(Color::Indexed(179)),
                '/' if agent.phase == Phase::Working && i == 1 && j == 2 => base.fg(Color::Indexed(179)),
                _ => base.fg(colour),
            };
            let mut cx = x + j as u16;
            put(buf, &mut cx, y + i as u16, x + 4, &ch.to_string(), style);
        }
    }
}

/// A box of light lines, filled with `fill`, a title on its top edge.
fn frame_box(buf: &mut Buffer, r: Rect, line: Style, fill: Style, title: Option<(&str, Style)>, right: Option<(&str, Style)>) {
    if r.width < 2 || r.height < 2 {
        return;
    }
    for y in r.y..r.bottom() {
        for x in r.x..r.right() {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.reset();
                cell.set_style(fill);
            }
        }
    }
    let set = |buf: &mut Buffer, x: u16, y: u16, s: &str| {
        if let Some(cell) = buf.cell_mut((x, y)) {
            cell.set_symbol(s).set_style(line);
        }
    };
    for x in r.x + 1..r.right() - 1 {
        set(buf, x, r.y, "─");
        set(buf, x, r.bottom() - 1, "─");
    }
    for y in r.y + 1..r.bottom() - 1 {
        set(buf, r.x, y, "│");
        set(buf, r.right() - 1, y, "│");
    }
    set(buf, r.x, r.y, "┌");
    set(buf, r.right() - 1, r.y, "┐");
    set(buf, r.x, r.bottom() - 1, "└");
    set(buf, r.right() - 1, r.bottom() - 1, "┘");
    if let Some((t, style)) = title {
        let mut x = r.x + 2;
        put(buf, &mut x, r.y, r.right().saturating_sub(2), &format!(" {t} "), style);
    }
    if let Some((t, style)) = right {
        let text = format!(" {t} ");
        let mut x = r.right().saturating_sub(2 + text.width() as u16).max(r.x + 2);
        put(buf, &mut x, r.y, r.right().saturating_sub(1), &text, style);
    }
}

/// Write `text` ending at column `end` (exclusive), never left of `min`.
fn put_right(buf: &mut Buffer, end: u16, min: u16, y: u16, text: &str, style: Style) {
    let mut x = end.saturating_sub(text.width() as u16).max(min);
    put(buf, &mut x, y, end, text, style);
}

impl App {
    pub fn toggle_dashboard(&mut self) {
        self.dash.open = !self.dash.open;
        self.dash.pressed = None;
        if self.dash.open {
            // Start on the window in front, so Enter at once goes nowhere new.
            self.dash.selected = self.current_window().map(|w| (self.front.clone(), w.id.clone()));
        }
    }

    /// Arms the next frame of the pictures: half a second, by a thread that
    /// sleeps and says so — no process — and only while the dashboard is up
    /// and its terminal has the focus.
    pub fn arm_dashboard_tick(&mut self) {
        if !self.dash.open || self.dash.tick_armed || !self.refresher.focused() {
            return;
        }
        self.dash.tick_armed = true;
        let events = self.events.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let _ = events.send(AppEvent::Then(Box::new(|app: &mut App| {
                app.dash.tick_armed = false;
                app.dash.frame = app.dash.frame.wrapping_add(1);
            })));
        });
    }

    fn dash_model(&self) -> Vec<HostGroup> {
        let mut out = Vec::new();
        for name in self.host_names() {
            let Some(h) = self.host_ref(&name) else { continue };
            let mut sessions = Vec::new();
            let mut plain = 0;
            for s in &h.sessions {
                let mut windows: Vec<&crate::model::Window> =
                    h.windows.iter().filter(|w| w.session == s.id && !h.hidden.contains(&w.id)).collect();
                windows.sort_by_key(|w| w.index);
                let mut cards = Vec::new();
                for w in windows {
                    let Some(agent) = window_agent(h, &w.id) else {
                        plain += 1;
                        continue;
                    };
                    let project = match h.repos.get(&w.id) {
                        Some(repo) => repo.name.clone(),
                        None => folder(agent.cwd.as_deref().unwrap_or(&w.path)),
                    };
                    cards.push(Card {
                        host: name.clone(),
                        session: s.id.clone(),
                        window: w.id.clone(),
                        project,
                        heading: heading(h, agent),
                        agent: agent.clone(),
                    });
                }
                if !cards.is_empty() {
                    sessions.push(SessionGroup { name: s.name.clone(), cards });
                }
            }
            out.push(HostGroup { name: name.clone(), link: h.link.clone(), sessions, plain });
        }
        out
    }

    /// A faint tint of the terminal's own text colour over its background,
    /// for the selected card; a fixed grey when the terminal never said.
    fn dash_tint(&self) -> Color {
        if !self.outer.answered_colours {
            return Color::Indexed(236);
        }
        let (bg, fg) = (self.outer.background, self.outer.foreground);
        let m = |a: u8, b: u8| (a as f64 + (b as f64 - a as f64) * 0.12).round() as u8;
        let (r, g, b) = (m(bg.r, fg.r), m(bg.g, fg.g), m(bg.b, fg.b));
        if self.outer.truecolor {
            Color::Rgb(r, g, b)
        } else {
            Color::Indexed(crate::embed::nearest_256(alacritty_terminal::vte::ansi::Rgb { r, g, b }))
        }
    }

    pub fn draw_dashboard(&mut self, buf: &mut Buffer, area: Rect) {
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                if let Some(cell) = buf.cell_mut((x, y)) {
                    cell.reset();
                }
            }
        }
        self.dash.hits.clear();
        if area.width < 40 || area.height < 12 {
            let mut x = area.x + 1;
            put(buf, &mut x, area.y, area.right(), "The terminal is too small for the dashboard · Esc", Style::new().fg(DIM));
            return;
        }
        let groups = self.dash_model();
        let all: Vec<&Card> = groups.iter().flat_map(|g| g.sessions.iter().flat_map(|s| s.cards.iter())).collect();
        if !self.dash.selected.as_ref().is_some_and(|(h, w)| all.iter().any(|c| &c.host == h && &c.window == w)) {
            self.dash.selected = all.first().map(|c| (c.host.clone(), c.window.clone()));
        }
        let frame = self.dash.frame;
        let tint = self.dash_tint();

        // The title row: counts across every host, and the shelf's switch.
        let count = |p: Phase| all.iter().filter(|c| c.agent.phase == p).count();
        let mut x = area.x + 1;
        put(buf, &mut x, area.y, area.right(), " Attaché · Agents ", Style::new().add_modifier(Modifier::BOLD | Modifier::REVERSED));
        x += 2;
        for (n, word, colour) in [
            (count(Phase::NeedsYou), "need you", AMBER),
            (count(Phase::Done), "done", GREEN),
            (count(Phase::Working), "working", BLUE),
            (count(Phase::Idle), "idle", DIM),
        ] {
            put(buf, &mut x, area.y, area.right(), &format!("{n} {word}"), Style::new().fg(if n > 0 { colour } else { DIM }));
            put(buf, &mut x, area.y, area.right(), "   ", Style::new());
        }
        let switch = if self.dash.shelf { " Shelf: on " } else { " Shelf: off " };
        let sx = area.right().saturating_sub(switch.width() as u16 + 1);
        let mut sxm = sx;
        put(buf, &mut sxm, area.y, area.right(), switch, Style::new().bg(Color::Indexed(238)).fg(Color::Indexed(252)));
        self.dash.hits.push((Rect { x: sx, y: area.y, width: switch.width() as u16, height: 1 }, Hit::Shelf));

        // The band: who is waiting on the person, and the usage.
        let usage = self.usage_block();
        let uw = if usage.is_empty() { 0 } else { SIDE_W.min(area.width / 2) };
        let lane_w = if uw > 0 { area.width - uw - 1 } else { area.width };
        let mut waiting: Vec<&Card> = all.iter().copied().filter(|c| c.agent.phase == Phase::NeedsYou).collect();
        waiting.sort_by_key(|c| c.agent.since);
        let cols = ((lane_w.saturating_sub(2)) / 60).max(1) as usize;
        let lane_rows = waiting.len().div_ceil(cols).min(2) as u16;
        let lane_h = if waiting.is_empty() { 3 } else { 2 + lane_rows * 4 - 1 };
        let usage_h = if uw > 0 { usage.len() as u16 + 2 } else { 0 };
        let band_h = lane_h.max(usage_h).min(area.height.saturating_sub(8));
        let band_y = area.y + 2;
        let lane = Rect { x: area.x, y: band_y, width: lane_w, height: band_h };
        let lane_line = Style::new().fg(if waiting.is_empty() { BORDER } else { AMBER });
        let title = format!("NEEDS YOU ({})", waiting.len());
        let title_style = if waiting.is_empty() { Style::new().fg(DIM) } else { Style::new().fg(AMBER).add_modifier(Modifier::BOLD) };
        frame_box(buf, lane, lane_line, Style::new(), Some((&title, title_style)), None);
        if waiting.is_empty() {
            let mut x = lane.x + 3;
            put(buf, &mut x, lane.y + 1, lane.right() - 1, "Nobody is waiting on you.", Style::new().fg(DIM));
        }
        let ew = (lane_w.saturating_sub(2)) / cols as u16;
        for (i, card) in waiting.iter().enumerate().take(cols * lane_rows as usize) {
            let ex = lane.x + 1 + (i % cols) as u16 * ew;
            let ey = lane.y + 1 + (i / cols) as u16 * 4;
            if ey + 3 > lane.bottom() {
                break;
            }
            let selected = self.dash.selected.as_ref() == Some(&(card.host.clone(), card.window.clone()));
            let base = if selected { Style::new().bg(tint) } else { Style::new() };
            let r = Rect { x: ex, y: ey, width: ew.saturating_sub(1), height: 3 };
            frame_fill(buf, r, base);
            draw_sprite(buf, ex + 1, ey, &card.agent, frame, base);
            let tx = ex + 6;
            let end = r.right().saturating_sub(1);
            let right = format!("{} · waiting {}", host_label(&card.host), age(card.agent.since));
            let room = end.saturating_sub(tx + right.width() as u16 + 2) as usize;
            let mut x = tx;
            put(buf, &mut x, ey, end, &truncate_end(&format!("{} · {}", card.project, card.heading), room), base.add_modifier(Modifier::BOLD));
            put_right(buf, end, x + 1, ey, &right, base.fg(AMBER));
            let session = groups
                .iter()
                .flat_map(|g| g.sessions.iter())
                .find(|s| s.cards.iter().any(|c| c.host == card.host && c.window == card.window))
                .map(|s| s.name.as_str())
                .unwrap_or("");
            let mut x = tx;
            put(buf, &mut x, ey + 1, end, &truncate_end(&format!("{} · session {session}", card.agent.label()), (end - tx) as usize), base.fg(kind_colour(&card.agent.kind)));
            let mut x = tx;
            put(buf, &mut x, ey + 2, end, "click or Enter to answer it", base.fg(DIM));
            self.dash.hits.push((r, open_hit(card)));
        }
        let shown = cols * lane_rows as usize;
        if waiting.len() > shown {
            put_right(buf, lane.right() - 2, lane.x + 2, lane.bottom() - 1, &format!(" +{} more ", waiting.len() - shown), Style::new().fg(AMBER));
        }
        if uw > 0 {
            let ur = Rect { x: area.right() - uw, y: band_y, width: uw, height: band_h };
            frame_box(buf, ur, Style::new().fg(BORDER), Style::new(), Some(("Usage", Style::new().fg(DIM))), None);
            let inner = Rect { x: ur.x + 1, y: ur.y + 1, width: ur.width.saturating_sub(2), height: ur.height.saturating_sub(2) };
            for (i, line) in usage.iter().enumerate().take(inner.height as usize) {
                self.draw_usage_line(buf, inner, inner.y + i as u16, line);
            }
        }

        // The floor and the shelf.
        let floor_y = band_y + band_h;
        let floor_h = area.bottom().saturating_sub(floor_y + 1);
        let shelf_on = self.dash.shelf && area.width >= 90;
        let floor_w = if shelf_on { area.width - SIDE_W - 1 } else { area.width };
        let floor = Rect { x: area.x, y: floor_y, width: floor_w, height: floor_h };
        frame_box(buf, floor, Style::new().fg(BORDER), Style::new(), Some(("WORKSHOP", Style::new().fg(DIM))), None);
        self.draw_floor(buf, floor, &groups, tint);
        if shelf_on {
            let shelf = Rect { x: area.right() - SIDE_W, y: floor_y, width: SIDE_W, height: floor_h };
            self.draw_shelf(buf, shelf, &all, tint);
        }

        // The footer.
        let fy = area.bottom() - 1;
        let mut x = area.x + 1;
        for (key, what) in [("click", "open"), ("Enter", "open"), ("arrows", "move"), ("n", "newest done"), ("d", "shelf"), ("wheel", "scroll"), ("Esc", "close")] {
            put(buf, &mut x, fy, area.right(), key, Style::new().add_modifier(Modifier::BOLD));
            put(buf, &mut x, fy, area.right(), &format!(" {what}   "), Style::new().fg(DIM));
        }
        if let Some((status, error)) = &self.status {
            put_right(buf, area.right() - 1, x, fy, status, Style::new().fg(if *error { Color::Indexed(167) } else { GREEN }));
        }
    }

    fn draw_floor(&mut self, buf: &mut Buffer, floor: Rect, groups: &[HostGroup], tint: Color) {
        let vw = floor.width.saturating_sub(2);
        let view_h = floor.height.saturating_sub(2);
        if vw < CARD_W + 4 || view_h == 0 {
            return;
        }
        let per_row = ((vw - 3) / (CARD_W + 1)).max(1);

        // Where everything goes, top to bottom, before any scrolling.
        enum Item<'a> {
            Host(&'a HostGroup),
            Note(String, Color),
            Session(&'a SessionGroup, Rect, u16),
        }
        let mut items: Vec<(u16, Item)> = Vec::new();
        let mut cards: Vec<((String, String), Rect)> = Vec::new();
        let mut y: u16 = 0;
        for g in groups {
            items.push((y, Item::Host(g)));
            y += 1;
            if g.sessions.is_empty() {
                let (text, colour) = match &g.link {
                    Link::Down(why) => (format!("not connected · {why}"), Color::Indexed(167)),
                    Link::Connecting => ("connecting…".to_string(), AMBER),
                    Link::Up => ("no agents running".to_string(), DIM),
                };
                items.push((y, Item::Note(text, colour)));
                y += 2;
                continue;
            }
            let mut x: u16 = 1;
            let mut row_h: u16 = 0;
            for s in &g.sessions {
                let n = s.cards.len() as u16;
                let cols = n.min(per_row);
                let rows = n.div_ceil(cols);
                let w = cols * (CARD_W + 1) + 1;
                let h = rows * CARD_H + 2;
                if x > 1 && x + w > vw {
                    x = 1;
                    y += row_h;
                    row_h = 0;
                }
                let r = Rect { x, y, width: w, height: h };
                for (i, c) in s.cards.iter().enumerate() {
                    let i = i as u16;
                    let cr = Rect { x: x + 1 + (i % cols) * (CARD_W + 1), y: y + 1 + (i / cols) * CARD_H, width: CARD_W, height: CARD_H };
                    cards.push(((c.host.clone(), c.window.clone()), cr));
                }
                items.push((y, Item::Session(s, r, cols)));
                x += w + 1;
                row_h = row_h.max(h);
            }
            y += row_h + 1;
        }
        let total = y;
        let max_scroll = total.saturating_sub(view_h);
        self.dash.scroll = self.dash.scroll.min(max_scroll);
        self.dash.cards = cards;

        // Drawn on a floor of its own, as tall as everything, then the part
        // in view copied over.
        let mut vbuf = Buffer::empty(Rect { x: 0, y: 0, width: vw, height: total.max(1) });
        let frame = self.dash.frame;
        for (y, item) in &items {
            match item {
                Item::Host(g) => {
                    let n: usize = g.sessions.iter().map(|s| s.cards.len()).sum();
                    let mut label = format!("── {} · {} agent{}", host_label(&g.name), n, if n == 1 { "" } else { "s" });
                    if g.plain > 0 {
                        label.push_str(&format!(" · {} other window{}", g.plain, if g.plain == 1 { "" } else { "s" }));
                    }
                    label.push(' ');
                    let rule = "─".repeat((vw as usize).saturating_sub(label.width() + 2));
                    let mut x = 1;
                    put(&mut vbuf, &mut x, *y, vw, &label, Style::new().add_modifier(Modifier::BOLD));
                    put(&mut vbuf, &mut x, *y, vw, &rule, Style::new().fg(BORDER));
                }
                Item::Note(text, colour) => {
                    let mut x = 3;
                    put(&mut vbuf, &mut x, *y, vw, &truncate_end(text, (vw - 4) as usize), Style::new().fg(*colour));
                }
                Item::Session(s, r, cols) => {
                    let title = format!("session {}", s.name);
                    frame_box(&mut vbuf, *r, Style::new().fg(BORDER), Style::new(), Some((&truncate_end(&title, (r.width as usize).saturating_sub(6)), Style::new().fg(CYAN))), None);
                    for (i, c) in s.cards.iter().enumerate() {
                        let i = i as u16;
                        let cx = r.x + 1 + (i % cols) * (CARD_W + 1);
                        let cy = r.y + 1 + (i / cols) * CARD_H;
                        let selected = self.dash.selected.as_ref() == Some(&(c.host.clone(), c.window.clone()));
                        draw_card(&mut vbuf, cx, cy, c, selected, tint, frame);
                    }
                }
            }
        }
        let scroll = self.dash.scroll;
        for vy in 0..view_h {
            let sy = vy + scroll;
            if sy >= total {
                break;
            }
            for vx in 0..vw {
                if let (Some(src), Some(dst)) = (vbuf.cell((vx, sy)).cloned(), buf.cell_mut((floor.x + 1 + vx, floor.y + 1 + vy))) {
                    *dst = src;
                }
            }
        }
        if scroll > 0 {
            put_right(buf, floor.right() - 2, floor.x + 2, floor.y, &format!(" ↑ {scroll} more "), Style::new().fg(DIM));
        }
        if total > scroll + view_h {
            put_right(buf, floor.right() - 2, floor.x + 2, floor.bottom() - 1, &format!(" ↓ {} more ", total - scroll - view_h), Style::new().fg(DIM));
        }
        // A click on a card is a click on its window, wherever it shows.
        let all: Vec<&Card> = groups.iter().flat_map(|g| g.sessions.iter().flat_map(|s| s.cards.iter())).collect();
        for ((host, window), r) in self.dash.cards.clone() {
            let top = r.y.max(scroll);
            let bottom = r.bottom().min(scroll + view_h);
            if top >= bottom {
                continue;
            }
            let Some(c) = all.iter().find(|c| c.host == host && c.window == window) else { continue };
            let screen = Rect { x: floor.x + 1 + r.x, y: floor.y + 1 + top - scroll, width: r.width, height: bottom - top };
            self.dash.hits.push((screen, open_hit(c)));
        }
    }

    fn draw_shelf(&mut self, buf: &mut Buffer, shelf: Rect, all: &[&Card], tint: Color) {
        let mut done: Vec<&Card> = all.iter().copied().filter(|c| c.agent.phase == Phase::Done).collect();
        done.sort_by(|a, b| b.agent.since.cmp(&a.agent.since));
        let line = Style::new().fg(if done.is_empty() { BORDER } else { GREEN });
        let title = format!("DELIVERY SHELF ({})", done.len());
        let title_style = if done.is_empty() { Style::new().fg(DIM) } else { Style::new().fg(GREEN).add_modifier(Modifier::BOLD) };
        frame_box(buf, shelf, line, Style::new(), Some((&title, title_style)), None);
        if done.is_empty() {
            let mut x = shelf.x + 2;
            put(buf, &mut x, shelf.y + 1, shelf.right() - 1, "Nothing finished that you have not seen.", Style::new().fg(DIM));
            return;
        }
        let per = 4u16;
        let fits = (shelf.height.saturating_sub(2) / per) as usize;
        let end = shelf.right() - 2;
        for (i, card) in done.iter().enumerate().take(fits) {
            let y = shelf.y + 1 + i as u16 * per;
            let selected = self.dash.selected.as_ref() == Some(&(card.host.clone(), card.window.clone()));
            let base = if selected { Style::new().bg(tint) } else { Style::new() };
            let r = Rect { x: shelf.x + 1, y, width: shelf.width - 2, height: 3 };
            frame_fill(buf, r, base);
            let mut x = shelf.x + 2;
            put(buf, &mut x, y, end, "▣ ", base.fg(GREEN).add_modifier(Modifier::BOLD));
            let when = ago(card.agent.since);
            let room = end.saturating_sub(x + when.width() as u16 + 1) as usize;
            put(buf, &mut x, y, end, &truncate_end(&card.project, room), base.fg(GREEN).add_modifier(Modifier::BOLD));
            put_right(buf, end, x + 1, y, &when, base.fg(DIM));
            let mut x = shelf.x + 4;
            put(buf, &mut x, y + 1, end, &truncate_end(&card.heading, (end - shelf.x - 4) as usize), base);
            let mut x = shelf.x + 4;
            let place = format!("{} · {} · {}", host_label(&card.host), card.agent.label(), card.agent.model.as_deref().unwrap_or(""));
            let place = place.trim_end_matches([' ', '·']).to_string();
            put(buf, &mut x, y + 2, end, &truncate_end(&place, (end - shelf.x - 4) as usize), base.fg(DIM));
            self.dash.hits.push((r, open_hit(card)));
        }
        if done.len() > fits {
            put_right(buf, shelf.right() - 2, shelf.x + 2, shelf.bottom() - 1, &format!(" +{} more ", done.len() - fits), Style::new().fg(GREEN));
        }
    }

    // MARK: input

    pub fn dash_key(&mut self, key: &KeyEvent) {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.toggle_dashboard(),
            KeyCode::Enter => {
                if let Some((host, window)) = self.dash.selected.clone() {
                    self.dash_open(&host, &window);
                }
            }
            KeyCode::Char('d') => self.dash.shelf = !self.dash.shelf,
            KeyCode::Char('n') => {
                let newest = self
                    .host_names()
                    .into_iter()
                    .filter_map(|name| self.host_ref(&name).map(|h| (name, h)))
                    .flat_map(|(name, h)| {
                        h.chat.agents.iter().filter(|a| a.phase == Phase::Done).map(move |a| (name.clone(), a.window.clone(), a.since)).collect::<Vec<_>>()
                    })
                    .max_by_key(|(_, _, since)| *since);
                match newest {
                    Some((host, window, _)) => self.dash_open(&host, &window),
                    None => self.status = Some(("Nothing finished that you have not seen".into(), false)),
                }
            }
            KeyCode::Left | KeyCode::Char('h') => self.dash_step(false),
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Tab => self.dash_step(true),
            KeyCode::Up | KeyCode::Char('k') => self.dash_vertical(false),
            KeyCode::Down | KeyCode::Char('j') => self.dash_vertical(true),
            KeyCode::PageUp => self.dash.scroll = self.dash.scroll.saturating_sub(10),
            KeyCode::PageDown => self.dash.scroll = self.dash.scroll.saturating_add(10),
            _ => {}
        }
    }

    fn dash_index(&self) -> Option<usize> {
        let sel = self.dash.selected.as_ref()?;
        self.dash.cards.iter().position(|(k, _)| k == sel)
    }

    fn dash_step(&mut self, forward: bool) {
        let n = self.dash.cards.len();
        if n == 0 {
            return;
        }
        let i = match self.dash_index() {
            Some(i) if forward => (i + 1) % n,
            Some(i) => (i + n - 1) % n,
            None => 0,
        };
        self.dash_select(i);
    }

    /// The nearest card in the row above or below.
    fn dash_vertical(&mut self, down: bool) {
        let Some(i) = self.dash_index() else { return self.dash_step(true) };
        let here = self.dash.cards[i].1;
        let best = self
            .dash
            .cards
            .iter()
            .enumerate()
            .filter(|(_, (_, r))| if down { r.y > here.y } else { r.y < here.y })
            .min_by_key(|(_, (_, r))| (r.y.abs_diff(here.y), r.x.abs_diff(here.x)))
            .map(|(j, _)| j);
        if let Some(j) = best {
            self.dash_select(j);
        }
    }

    /// Select a card and scroll the floor so it shows.
    fn dash_select(&mut self, i: usize) {
        let (key, r) = self.dash.cards[i].clone();
        self.dash.selected = Some(key);
        // The floor's view height is not kept; the frame clamps the scroll,
        // so here it only has to keep the card's top in view going up and
        // its bottom going down within a generous screen.
        let view = self.size.1.saturating_sub(16).max(CARD_H);
        if r.y < self.dash.scroll {
            self.dash.scroll = r.y.saturating_sub(1);
        } else if r.bottom() > self.dash.scroll + view {
            self.dash.scroll = r.bottom().saturating_sub(view);
        }
    }

    fn dash_hit(&self, at: Position) -> Option<Hit> {
        self.dash.hits.iter().rev().find(|(r, _)| r.contains(at)).map(|(_, h)| h.clone())
    }

    pub fn dash_mouse(&mut self, mouse: MouseEvent) {
        let at = Position { x: mouse.column, y: mouse.row };
        match mouse.kind {
            MouseEventKind::ScrollUp => self.dash.scroll = self.dash.scroll.saturating_sub(3),
            MouseEventKind::ScrollDown => self.dash.scroll = self.dash.scroll.saturating_add(3),
            MouseEventKind::Moved => {
                if let Some(Hit::Open { host, window, .. }) = self.dash_hit(at) {
                    self.dash.selected = Some((host, window));
                }
            }
            MouseEventKind::Down(MouseButton::Left) => self.dash.pressed = self.dash_hit(at),
            // Acted on at the release, on the thing pressed (AGENTS.md:
            // selecting on mouse down destroys the gesture).
            MouseEventKind::Up(MouseButton::Left) => {
                let pressed = self.dash.pressed.take();
                let hit = self.dash_hit(at);
                if pressed.is_none() || pressed != hit {
                    return;
                }
                match hit {
                    Some(Hit::Open { host, session, window }) => {
                        self.dash.open = false;
                        self.with_host(&host, |app| app.select(&session, Some(&window)));
                    }
                    Some(Hit::Shelf) => self.dash.shelf = !self.dash.shelf,
                    None => {}
                }
            }
            _ => {}
        }
    }

    /// Put the dashboard away and go to a window: the rail's own click.
    fn dash_open(&mut self, host: &str, window: &str) {
        let Some(session) = self.host_ref(host).and_then(|h| h.windows.iter().find(|w| w.id == window)).map(|w| w.session.clone()) else {
            return;
        };
        self.dash.open = false;
        self.with_host(host, |app| app.select(&session, Some(window)));
    }
}

fn open_hit(c: &Card) -> Hit {
    Hit::Open { host: c.host.clone(), session: c.session.clone(), window: c.window.clone() }
}

fn frame_fill(buf: &mut Buffer, r: Rect, style: Style) {
    for y in r.y..r.bottom() {
        for x in r.x..r.right() {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.reset();
                cell.set_style(style);
            }
        }
    }
}

/// One window's card: the project on its top edge, the agent's name on the
/// right of it, the worker, then the window's name, what the agent is doing
/// and for how long.
fn draw_card(buf: &mut Buffer, x: u16, y: u16, c: &Card, selected: bool, tint: Color, frame: u64) {
    let a = &c.agent;
    let colour = phase_colour(a.phase);
    let fill = if selected { Style::new().bg(tint) } else { Style::new() };
    let line = if selected { fill.fg(Color::Indexed(252)) } else { fill.fg(colour) };
    let r = Rect { x, y, width: CARD_W, height: CARD_H };
    let label = a.label().to_string();
    let title = truncate_end(&c.project, (CARD_W as usize).saturating_sub(label.width() + 8));
    frame_box(buf, r, line, fill, Some((&title, fill.add_modifier(Modifier::BOLD))), Some((&label, fill.fg(kind_colour(&a.kind)))));
    draw_sprite(buf, x + 1, y + 1, a, frame, fill);
    let tx = x + 6;
    let end = x + CARD_W - 1;
    let room = (end - tx) as usize;
    let heading_style = if a.phase == Phase::Idle { fill.fg(DIM) } else { fill };
    let mut cx = tx;
    put(buf, &mut cx, y + 1, end, &truncate_end(&c.heading, room), heading_style);
    let (state, detail): (String, (String, Color)) = match a.phase {
        Phase::Working => {
            let spin = ["◐", "◓", "◑", "◒"][(frame % 4) as usize];
            (format!("{spin} working"), (format!("for {}", age(a.since)), DIM))
        }
        Phase::NeedsYou => {
            let mark = if (frame / 2) % 2 == 0 { "!" } else { " " };
            (format!("{mark} needs you"), (format!("waiting {}", age(a.since)), AMBER))
        }
        Phase::Done => ("▣ done".into(), (ago(a.since), DIM)),
        Phase::Idle if a.unknown => ("running".into(), (String::new(), DIM)),
        Phase::Idle => ("resting".into(), (format!("idle {}", age(a.since)), DIM)),
    };
    let state_style = match a.phase {
        Phase::NeedsYou => fill.fg(AMBER).add_modifier(Modifier::BOLD),
        Phase::Idle => fill.fg(DIM),
        _ => fill.fg(colour),
    };
    let mut cx = tx;
    put(buf, &mut cx, y + 2, end, &truncate_end(&state, room), state_style);
    let mut cx = tx;
    put(buf, &mut cx, y + 3, end, &truncate_end(&detail.0, room), fill.fg(detail.1));
}
