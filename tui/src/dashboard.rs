//! The agents dashboard (Ctrl-] a): every agent on every host at once, drawn
//! over the rail and the content half. The owner's design, 2026-12-08: a
//! workshop — host, then tag, then one card per window with an agent in
//! it — under a band of the agents that are waiting on the person,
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
//!
//! Windows are grouped by their tags, never by tmux session: the owner is
//! moving to one session per host with tags telling windows apart
//! (2026-12-08), so a session's name says nothing and is not shown. A
//! window with several tags is under the first of them in the host's tag
//! order, once, with a dot for each of its tags; one with none is under
//! Untagged, last. The tmux session id is still carried, only to select the
//! window.
//!
//! How it looks (the owner's second pass, same day: "ten times better", and
//! an agent is its icon, never its name, with no square behind it): on a
//! terminal that speaks kitty's picture protocol every card, panel, pill and
//! bar is a rounded picture laid under the text, made here at the cell size
//! (`make_dash_picture`); anywhere else the same shapes are cells filled in
//! their colour. Claude is Claude Code's own pixel crab, drawn here, and it
//! walks while it works, waves when it needs the person and sleeps when it
//! is idle; the other agents are their marks with the chip taken off
//! (`assets/agents/marks/`).

use image::RgbaImage;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use unicode_width::UnicodeWidthStr;

use crate::agents::{AgentRow, Phase};
use crate::chat::images::{Placement, UNDER_GROUNDED_CELLS};
use crate::hosts::Link;
use crate::outer::Graphics;
use crate::overlay::put;
use crate::rail::{UsageLine, truncate_end};
use crate::{App, AppEvent, HostState};

type Rgb = (u8, u8, u8);

/// Every picture here sits below any cell with a background of its own (a
/// menu over the dashboard covers it); among them, higher is drawn over.
const PANEL_Z: i32 = UNDER_GROUNDED_CELLS - 8;
const CARD_Z: i32 = UNDER_GROUNDED_CELLS - 7;
const PILL_Z: i32 = UNDER_GROUNDED_CELLS - 6;
const MARK_Z: i32 = UNDER_GROUNDED_CELLS - 5;

/// The pictures made here (`make_dash_picture`).
pub const DASH_PREFIX: &str = "dash:";
/// The agents' marks as read, before they are fitted to a box.
const MARK_BASE: &str = "dashmark:";

/// A card, its 1-column gap included (the shape stands half a column in
/// from each side); five rows, of which the shape covers the middle three
/// and a little of the two around them, so cards stack with no blank row.
const CARD_W: u16 = 34;
const CARD_H: u16 = 5;
/// The agent's picture on a card: five columns by two rows.
const ICON_W: u16 = 5;
/// The usage panel and the shelf.
const SIDE_W: u16 = 44;
/// The narrowest card in the band of agents waiting on the person.
const LANE_MIN: u16 = 44;

/// Claude Code's own colour for its crab.
const CLAUDE: Rgb = (217, 119, 87);

/// The agents' marks with no chip behind them (`assets/agents/README.md`);
/// Codex's is its own cloud, which has no square either. Claude's is drawn.
const MARKS: [(&str, &[u8]); 4] = [
    ("agy", include_bytes!("../assets/agents/marks/agy.png")),
    ("gemini", include_bytes!("../assets/agents/marks/gemini.png")),
    ("grok", include_bytes!("../assets/agents/marks/grok.png")),
    ("codex", include_bytes!("../assets/agents/codex.png")),
];

/// Claude Code's crab, one character per pixel, as its welcome screen draws
/// it with quadrant blocks: nine cells by three rows, two pixels a cell, so
/// a pixel is half a cell wide and half a row tall. The gaps on the second
/// row are its eyes.
fn crab(variant: &str) -> [&'static str; 5] {
    match variant {
        // Legs apart: the other half of a step.
        "step" => [
            "...############...",
            "...##.######.##...",
            ".################.",
            "...############...",
            "...#.#......#.#...",
        ],
        // Both claws up.
        "wave" => [
            ".#.############.#.",
            ".####.######.####.",
            "...############...",
            "...############...",
            "....#.#....#.#....",
        ],
        // Eyes shut.
        "sleep" => [
            "...############...",
            "...############...",
            ".################.",
            "...############...",
            "....#.#....#.#....",
        ],
        _ => [
            "...############...",
            "...##.######.##...",
            ".################.",
            "...############...",
            "....#.#....#.#....",
        ],
    }
}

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
    Close,
}

/// One window with an agent in it.
struct Card {
    host: String,
    /// The tmux session's id, to select the window by; never shown.
    session: String,
    window: String,
    /// The window's tags, by name and colour, in the host's tag order.
    tags: Vec<(String, Rgb)>,
    /// The repository's folder, else the window's folder.
    project: String,
    /// The window's name by `cli/README.md`'s rule, as the rail shows it.
    heading: String,
    agent: AgentRow,
}

/// The cards under one tag, or under none (`colour` None: Untagged).
struct TagGroup {
    name: String,
    colour: Option<Rgb>,
    cards: Vec<Card>,
}

struct HostGroup {
    name: String,
    link: Link,
    tags: Vec<TagGroup>,
    /// Windows with no agent in them, which get no card.
    plain: usize,
}

/// What the bottom-right of a card says.
#[derive(Clone, Copy, PartialEq)]
enum Corner {
    /// The model, and a dot for each tag, on the floor, where the tag and
    /// the host are around the card.
    Model,
    /// The tag and the host, in the band and on the shelf.
    Place,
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

/// A tag's colour name as the rail draws it (`host::tag_color`), as RGB.
fn tag_rgb(name: &str) -> Rgb {
    match crate::host::tag_color(name) {
        ratatui::style::Color::Indexed(n) => {
            let c = crate::embed::xterm_palette(n as usize);
            (c.r, c.g, c.b)
        }
        _ => (150, 150, 150),
    }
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

/// `claude-opus-5-5` → `Opus 5.5`, `gemini-4` → `Gemini 4`, `gpt-6` →
/// `GPT 6`: the model as a person says it, for a card's corner.
fn short_model(model: &str) -> String {
    let rest = model.strip_prefix("claude-").unwrap_or(model);
    let mut words = rest.split('-');
    let Some(first) = words.next() else { return String::new() };
    let name = match first {
        "gpt" => "GPT".to_string(),
        w => {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
        }
    };
    let numbers: Vec<&str> = words.take_while(|w| w.chars().all(|c| c.is_ascii_digit())).collect();
    if numbers.is_empty() { name } else { format!("{name} {}", numbers.join(".")) }
}

fn lerp(a: Rgb, b: Rgb, t: f64) -> Rgb {
    let m = |x: u8, y: u8| (x as f64 + (y as f64 - x as f64) * t).round().clamp(0.0, 255.0) as u8;
    (m(a.0, b.0), m(a.1, b.1), m(a.2, b.2))
}

fn hex((r, g, b): Rgb) -> String {
    format!("{r:02x}{g:02x}{b:02x}")
}

fn unhex(s: &str) -> Option<Rgb> {
    let v = u32::from_str_radix(s, 16).ok()?;
    Some(((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

/// The colours the dashboard is drawn in, all from the terminal's own text
/// and background but the four states'.
#[derive(Clone, Copy)]
struct Pal {
    bg: Rgb,
    fg: Rgb,
    dark: bool,
}

impl Pal {
    /// From the background toward the text by `t`.
    fn tone(&self, t: f64) -> Rgb {
        lerp(self.bg, self.fg, t)
    }
    /// From the background toward `c` by `t`.
    fn tint(&self, c: Rgb, t: f64) -> Rgb {
        lerp(self.bg, c, t)
    }
    fn amber(&self) -> Rgb {
        if self.dark { (236, 178, 80) } else { (176, 106, 0) }
    }
    fn green(&self) -> Rgb {
        if self.dark { (120, 200, 128) } else { (30, 130, 56) }
    }
    fn blue(&self) -> Rgb {
        if self.dark { (112, 168, 244) } else { (34, 100, 200) }
    }
    fn red(&self) -> Rgb {
        if self.dark { (238, 116, 108) } else { (190, 44, 40) }
    }
    fn dim(&self) -> Rgb {
        self.tone(0.56)
    }
    fn faint(&self) -> Rgb {
        self.tone(0.36)
    }
    fn phase(&self, p: Phase) -> Rgb {
        match p {
            Phase::NeedsYou => self.amber(),
            Phase::Working => self.blue(),
            Phase::Done => self.green(),
            Phase::Idle => self.tone(0.42),
        }
    }
    /// A panel: the tag groups, the usage, the shelf.
    fn panel(&self) -> Rgb {
        self.tone(if self.dark { 0.045 } else { 0.035 })
    }
    /// A card on a panel.
    fn card(&self) -> Rgb {
        self.tone(if self.dark { 0.10 } else { 0.075 })
    }
    /// A pill's ground in `c`.
    fn pill(&self, c: Rgb) -> Rgb {
        self.tint(c, if self.dark { 0.24 } else { 0.16 })
    }
}

/// A rounded shape behind some cells: its colour, its corner radius in
/// rows, how far it stands in from its box in columns and rows, a band of
/// colour down its left edge, and a ring just inside its edge.
#[derive(Clone, Copy)]
struct Shape {
    fill: Rgb,
    radius: f32,
    ix: f32,
    iy: f32,
    stripe: Option<Rgb>,
    ring: Option<Rgb>,
    z: i32,
}

impl Shape {
    fn new(fill: Rgb, radius: f32, ix: f32, iy: f32, z: i32) -> Shape {
        Shape { fill, radius, ix, iy, stripe: None, ring: None, z }
    }
}

/// The signed distance from a rounded box, negative inside.
fn sd_round_box(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let r = r.min(hx).min(hy).max(0.0);
    let qx = (px - cx).abs() - (hx - r);
    let qy = (py - cy).abs() - (hy - r);
    (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r
}

fn shape_image(w: u32, h: u32, ix: f32, iy: f32, radius: f32, fill: Rgb, stripe: Option<(Rgb, f32)>, ring: Option<(Rgb, f32)>) -> RgbaImage {
    let (hx, hy) = ((w as f32 - 2.0 * ix) / 2.0, (h as f32 - 2.0 * iy) / 2.0);
    let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
    RgbaImage::from_fn(w, h, |x, y| {
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        let d = sd_round_box(px, py, cx, cy, hx, hy, radius);
        let a = (0.5 - d).clamp(0.0, 1.0);
        if a <= 0.0 {
            return image::Rgba([0, 0, 0, 0]);
        }
        let mut c = fill;
        if let Some((s, sw)) = stripe {
            let t = (ix + sw - px + 0.5).clamp(0.0, 1.0);
            c = lerp(c, s, t as f64);
        }
        if let Some((r, rw)) = ring {
            let t = (d + rw + 0.5).clamp(0.0, 1.0);
            c = lerp(c, r, t as f64);
        }
        image::Rgba([c.0, c.1, c.2, (a * 255.0).round() as u8])
    })
}

/// The crab in a `w` × `h` picture: as large as fits with its pixels half
/// a cell by half a row, as the terminal draws it, each an exact block of
/// picture pixels so its edges stay sharp.
fn crab_image(variant: &str, w: u32, h: u32, cw: u32, ch: u32) -> RgbaImage {
    let art = crab(variant);
    let (aw, ah) = (art[0].len() as f32, art.len() as f32);
    // Room for a sixth row, so the crab does not touch the box.
    let s = (w as f32 / (aw * cw as f32 / 2.0)).min(h as f32 / ((ah + 1.0) * ch as f32 / 2.0));
    let pw = ((s * cw as f32 / 2.0).floor() as u32).max(1);
    let ph = ((s * ch as f32 / 2.0).floor() as u32).max(1);
    let (ox, oy) = ((w.saturating_sub(pw * aw as u32)) / 2, (h.saturating_sub(ph * ah as u32)) / 2);
    RgbaImage::from_fn(w, h, |x, y| {
        if x < ox || y < oy {
            return image::Rgba([0, 0, 0, 0]);
        }
        let (col, row) = (((x - ox) / pw) as usize, ((y - oy) / ph) as usize);
        let on = art.get(row).and_then(|r| r.as_bytes().get(col)) == Some(&b'#');
        if on { image::Rgba([CLAUDE.0, CLAUDE.1, CLAUDE.2, 255]) } else { image::Rgba([0, 0, 0, 0]) }
    })
}

/// A usage bar in a `w` × `h` picture: a rounded track, the used part
/// filled from the left in half cells, rounded at both ends.
fn bar_image(w: u32, h: u32, cw: u32, halves: u32, fill: Rgb, track: Rgb) -> RgbaImage {
    let bh = (h as f32 * 0.34).round().max(2.0);
    let left = cw as f32 * 0.2;
    let tw = w as f32 - 2.0 * left;
    let cy = h as f32 / 2.0;
    let fw = if halves == 0 { 0.0 } else { (halves as f32 * cw as f32 / 2.0).clamp(bh, tw) };
    RgbaImage::from_fn(w, h, |x, y| {
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        let t = (0.5 - sd_round_box(px, py, left + tw / 2.0, cy, tw / 2.0, bh / 2.0, bh / 2.0)).clamp(0.0, 1.0);
        let f = if fw > 0.0 { (0.5 - sd_round_box(px, py, left + fw / 2.0, cy, fw / 2.0, bh / 2.0, bh / 2.0)).clamp(0.0, 1.0) } else { 0.0 };
        let a = t.max(f);
        if a <= 0.0 {
            return image::Rgba([0, 0, 0, 0]);
        }
        let c = lerp(track, fill, (f / a) as f64);
        image::Rgba([c.0, c.1, c.2, (a * 255.0).round() as u8])
    })
}

/// Write `text` ending at column `end` (exclusive), never left of `min`.
fn put_right(buf: &mut Buffer, end: u16, min: u16, y: u16, text: &str, style: Style) {
    let mut x = end.saturating_sub(text.width() as u16).max(min);
    put(buf, &mut x, y, end, text, style);
}

fn clear(buf: &mut Buffer, r: Rect) {
    for y in r.y..r.bottom() {
        for x in r.x..r.right() {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.reset();
            }
        }
    }
}

/// Where a picture drawn on a floor of its own lands once the floor is
/// scrolled by `scroll` and shown `view` rows tall at (`dx`, `dy`): the part
/// in view, or nothing.
fn crop(p: &Placement, scroll: u16, view: u16, dx: u16, dy: u16) -> Option<Placement> {
    let top = p.y.max(scroll);
    let bottom = (p.y + p.rows).min(scroll + view);
    if top >= bottom {
        return None;
    }
    Some(Placement {
        key: p.key.clone(),
        x: p.x + dx,
        y: dy + (top - scroll),
        cols: p.cols,
        rows: bottom - top,
        from: p.from + (top - p.y),
        rows_total: p.rows_total,
        z: p.z,
    })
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

    /// Arms the next frame of the pictures: a third of a second, by a thread
    /// that sleeps and says so — no process — and only while the dashboard
    /// is up and its terminal has the focus.
    pub fn arm_dashboard_tick(&mut self) {
        if !self.dash.open || self.dash.tick_armed || !self.refresher.focused() {
            return;
        }
        self.dash.tick_armed = true;
        let events = self.events.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(330));
            let _ = events.send(AppEvent::Then(Box::new(|app: &mut App| {
                app.dash.tick_armed = false;
                app.dash.frame = app.dash.frame.wrapping_add(1);
            })));
        });
    }

    /// Put the agents' marks among the pictures, once, at start.
    pub fn load_dash_marks(&mut self) {
        for (kind, bytes) in MARKS {
            let result = image::load_from_memory(bytes).map(|i| (i.to_rgba8(), bytes.to_vec())).map_err(|e| e.to_string());
            self.chat.images.arrived(format!("{MARK_BASE}{kind}"), result);
        }
    }

    /// Make one of the dashboard's pictures (`dash:…`), when it is not made
    /// yet; its key says everything it is made from.
    pub fn make_dash_picture(&mut self, key: &str, cw: u32, ch: u32) {
        let Some(rest) = key.strip_prefix(DASH_PREFIX) else { return };
        let f: Vec<&str> = rest.split(':').collect();
        let num = |s: &str| s.parse::<u32>().ok();
        let flt = |s: &str| s.parse::<f32>().ok();
        match f[..] {
            ["shape", fill, cols, rows, radius, ix, iy, stripe, ring] => {
                let (Some(fill), Some(cols), Some(rows), Some(radius), Some(ix), Some(iy)) =
                    (unhex(fill), num(cols), num(rows), flt(radius), flt(ix), flt(iy))
                else {
                    return;
                };
                let stripe = unhex(stripe).map(|c| (c, cw as f32 * 0.32));
                let ring = unhex(ring).map(|c| (c, (ch as f32 / 16.0).max(1.5)));
                let image = shape_image(cols * cw, rows * ch, ix * cw as f32, iy * ch as f32, radius * ch as f32, fill, stripe, ring);
                self.chat.images.made(key.to_string(), image);
            }
            ["crab", variant, cols, rows] => {
                let (Some(cols), Some(rows)) = (num(cols), num(rows)) else { return };
                self.chat.images.made(key.to_string(), crab_image(variant, cols * cw, rows * ch, cw, ch));
            }
            ["mark", kind, cols, rows] => {
                let (Some(cols), Some(rows)) = (num(cols), num(rows)) else { return };
                let (w, h) = (cols * cw, rows * ch);
                self.chat.images.derive(&format!("{MARK_BASE}{kind}"), key.to_string(), |base| {
                    let side = (w.min(h) as f32 * 0.88) as u32;
                    let small = image::imageops::resize(base, side.max(1), side.max(1), image::imageops::FilterType::Lanczos3);
                    let mut out = RgbaImage::new(w, h);
                    image::imageops::overlay(&mut out, &small, ((w - side) / 2) as i64, ((h - side) / 2) as i64);
                    out
                });
            }
            ["bar", cols, halves, fill, track] => {
                let (Some(cols), Some(halves), Some(fill), Some(track)) = (num(cols), num(halves), unhex(fill), unhex(track)) else {
                    return;
                };
                self.chat.images.made(key.to_string(), bar_image(cols * cw, ch, cw, halves, fill, track));
            }
            _ => {}
        }
    }

    /// The rail's button for the dashboard (`Row::Agents`): a band across
    /// the rail, "◆ Agents" and a count in each state's colour for the
    /// states anyone is in — waiting on the person first. The whole row is
    /// the button.
    pub(crate) fn draw_agents_button(&self, buf: &mut Buffer, rail: Rect, y: u16) {
        let pal = self.dash_pal();
        let (x0, x1) = (rail.x + 1, rail.right().saturating_sub(1));
        let ground = Style::new().bg(self.rgb(pal.tone(if pal.dark { 0.10 } else { 0.07 })));
        for x in x0..x1 {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.reset();
                cell.set_style(ground);
            }
        }
        let mut x = x0 + 1;
        put(buf, &mut x, y, x1, "◆ ", self.ink(ground, pal.blue()));
        put(buf, &mut x, y, x1, "Agents", self.ink(ground, pal.fg).add_modifier(Modifier::BOLD));
        let mut counts = [0usize; 4];
        for name in self.host_names() {
            let Some(h) = self.host_ref(&name) else { continue };
            for w in h.windows.iter().filter(|w| !h.hidden.contains(&w.id)) {
                if let Some(a) = window_agent(h, &w.id) {
                    counts[a.phase as usize] += 1;
                }
            }
        }
        let mut parts: Vec<(String, Rgb)> = Vec::new();
        for p in [Phase::NeedsYou, Phase::Done, Phase::Working] {
            let n = counts[p as usize];
            if n > 0 {
                parts.push((format!("● {n}"), pal.phase(p)));
            }
        }
        let width: u16 = parts.iter().map(|(t, _)| t.width() as u16 + 1).sum();
        let mut cx = x1.saturating_sub(width).max(x + 1);
        for (text, colour) in parts {
            put(buf, &mut cx, y, x1, &text, self.ink(ground, colour).add_modifier(Modifier::BOLD));
            cx += 1;
        }
    }

    fn dash_model(&self) -> Vec<HostGroup> {
        let mut out = Vec::new();
        for name in self.host_names() {
            let Some(h) = self.host_ref(&name) else { continue };
            let mut groups: Vec<TagGroup> =
                h.tags.iter().map(|t| TagGroup { name: t.name.clone(), colour: Some(tag_rgb(&t.color)), cards: Vec::new() }).collect();
            let mut untagged = TagGroup { name: "Untagged".into(), colour: None, cards: Vec::new() };
            let mut plain = 0;
            // Windows in the order the rail lists them.
            for s in &h.sessions {
                let mut windows: Vec<&crate::model::Window> =
                    h.windows.iter().filter(|w| w.session == s.id && !h.hidden.contains(&w.id)).collect();
                windows.sort_by_key(|w| w.index);
                for w in windows {
                    let Some(agent) = window_agent(h, &w.id) else {
                        plain += 1;
                        continue;
                    };
                    let project = match h.repos.get(&w.id) {
                        Some(repo) => repo.name.clone(),
                        None => folder(agent.cwd.as_deref().unwrap_or(&w.path)),
                    };
                    // Tags the host's list knows, in its order; an id it does
                    // not know (a tag removed elsewhere) is left out.
                    let known: Vec<usize> = h.tags.iter().enumerate().filter(|(_, t)| w.tags.contains(&t.id)).map(|(i, _)| i).collect();
                    let card = Card {
                        host: name.clone(),
                        session: s.id.clone(),
                        window: w.id.clone(),
                        tags: known.iter().map(|&i| (h.tags[i].name.clone(), tag_rgb(&h.tags[i].color))).collect(),
                        project,
                        heading: heading(h, agent),
                        agent: agent.clone(),
                    };
                    match known.first() {
                        Some(&i) => groups[i].cards.push(card),
                        None => untagged.cards.push(card),
                    }
                }
            }
            groups.retain(|g| !g.cards.is_empty());
            if !untagged.cards.is_empty() {
                groups.push(untagged);
            }
            out.push(HostGroup { name: name.clone(), link: h.link.clone(), tags: groups, plain });
        }
        out
    }

    fn dash_pal(&self) -> Pal {
        let p = self.paint();
        Pal { bg: (p.bg.r, p.bg.g, p.bg.b), fg: (p.fg.r, p.fg.g, p.fg.b), dark: p.dark }
    }

    /// Shapes are pictures under the text: kitty's protocol, with nothing
    /// over the dashboard that hides pictures.
    fn dash_shapes(&self) -> bool {
        self.outer.graphics == Graphics::Kitty && !self.pictures_hidden()
    }

    /// Marks are pictures in blank cells: kitty's protocol or iTerm2's.
    fn dash_marks(&self) -> bool {
        self.outer.graphics != Graphics::Blocks && !self.pictures_hidden()
    }

    fn ink(&self, ground: Style, c: Rgb) -> Style {
        ground.fg(self.rgb(c))
    }

    /// Lays a rounded shape under `r` (kitty), or fills its cells in the
    /// shape's colour. Returns the ground text on it is drawn with.
    fn shape(&self, buf: &mut Buffer, pics: &mut Vec<Placement>, r: Rect, s: Shape) -> Style {
        if r.width == 0 || r.height == 0 {
            return Style::new();
        }
        if self.dash_shapes() {
            clear(buf, r);
            let opt = |c: Option<Rgb>| c.map(hex).unwrap_or_else(|| "-".into());
            let key = format!(
                "{DASH_PREFIX}shape:{}:{}:{}:{:.2}:{:.2}:{:.2}:{}:{}",
                hex(s.fill),
                r.width,
                r.height,
                s.radius,
                s.ix,
                s.iy,
                opt(s.stripe),
                opt(s.ring)
            );
            pics.push(Placement { key, x: r.x, y: r.y, cols: r.width, rows: r.height, from: 0, rows_total: r.height, z: s.z });
            return Style::new();
        }
        // Cells: a shape that stands well in from its box leaves the edge
        // rows and columns to whatever is around it.
        let ground = Style::new().bg(self.rgb(s.fill));
        let (y0, y1) = if s.iy >= 0.4 && r.height > 2 { (r.y + 1, r.bottom() - 1) } else { (r.y, r.bottom()) };
        let (x0, x1) = if s.ix >= 0.4 && r.width > 2 { (r.x + 1, r.right() - 1) } else { (r.x, r.right()) };
        for y in y0..y1 {
            for x in x0..x1 {
                if let Some(cell) = buf.cell_mut((x, y)) {
                    cell.reset();
                    cell.set_style(ground);
                }
            }
        }
        if let Some(stripe) = s.stripe {
            for y in y0..y1 {
                if let Some(cell) = buf.cell_mut((x0, y)) {
                    cell.set_symbol("▌").set_style(ground.fg(self.rgb(stripe)));
                }
            }
        }
        ground
    }

    /// A one-row pill with `text` in it from `x`; returns where it ends.
    #[allow(clippy::too_many_arguments)]
    fn dash_pill(&self, buf: &mut Buffer, pics: &mut Vec<Placement>, x: u16, y: u16, limit: u16, text: &str, fill: Rgb, ink: Rgb, bold: bool) -> u16 {
        let w = (text.width() as u16 + 2).min(limit.saturating_sub(x));
        if w < 3 {
            return x;
        }
        let ground = self.shape(buf, pics, Rect { x, y, width: w, height: 1 }, Shape::new(fill, 0.5, 0.12, 0.1, PILL_Z));
        let mut style = self.ink(ground, ink);
        if bold {
            style = style.add_modifier(Modifier::BOLD);
        }
        let mut tx = x + 1;
        put(buf, &mut tx, y, x + w - 1, text, style);
        x + w
    }

    /// The agent's picture in a `cols` × `rows` box: the crab, posed for
    /// what it is doing, or the agent's mark; a coloured sign where the
    /// terminal shows no pictures.
    #[allow(clippy::too_many_arguments)]
    fn agent_mark(&self, buf: &mut Buffer, pics: &mut Vec<Placement>, x: u16, y: u16, cols: u16, rows: u16, kind: &str, pose: &str, ground: Style, pal: &Pal) {
        let key = if kind == "claude" {
            Some(format!("{DASH_PREFIX}crab:{pose}:{cols}:{rows}"))
        } else if self.chat.images.ready(&format!("{MARK_BASE}{kind}")).is_some() {
            Some(format!("{DASH_PREFIX}mark:{kind}:{cols}:{rows}"))
        } else {
            None
        };
        if let Some(key) = key.filter(|_| self.dash_marks()) {
            // Cells with no background, which kitty draws the picture under.
            clear(buf, Rect { x, y, width: cols, height: rows });
            pics.push(Placement { key, x, y, cols, rows, from: 0, rows_total: rows, z: MARK_Z });
            return;
        }
        let (sign, colour) = match kind {
            "claude" => ("✻", CLAUDE),
            "agy" => ("▲", (66, 133, 244)),
            "gemini" => ("✦", (79, 139, 245)),
            "codex" => ("❯", (130, 120, 240)),
            "grok" => ("⊘", pal.dim()),
            _ => ("●", pal.dim()),
        };
        let mut sx = x + cols.saturating_sub(1) / 2;
        put(buf, &mut sx, y + rows.saturating_sub(1) / 2, x + cols, sign, self.ink(ground, colour).add_modifier(Modifier::BOLD));
    }

    pub fn draw_dashboard(&mut self, buf: &mut Buffer, area: Rect) {
        // The rail under the dashboard laid its own pictures this frame.
        self.rail_pictures.borrow_mut().clear();
        clear(buf, area);
        self.dash.hits.clear();
        let pal = self.dash_pal();
        if area.width < 50 || area.height < 14 {
            let mut x = area.x + 1;
            put(buf, &mut x, area.y, area.right(), "The terminal is too small for the dashboard · Esc", self.ink(Style::new(), pal.dim()));
            return;
        }
        let mut pics = Vec::new();
        let groups = self.dash_model();
        let all: Vec<&Card> = groups.iter().flat_map(|g| g.tags.iter().flat_map(|t| t.cards.iter())).collect();
        if !self.dash.selected.as_ref().is_some_and(|(h, w)| all.iter().any(|c| &c.host == h && &c.window == w)) {
            self.dash.selected = all.first().map(|c| (c.host.clone(), c.window.clone()));
        }
        let left = area.x + 1;
        let right = area.right().saturating_sub(1);

        self.draw_dash_header(buf, &mut pics, Rect { x: left, y: area.y, width: right - left, height: 1 }, &all, &pal);

        // Two columns when the shelf is up: on the left who is waiting on
        // the person, then the floor; on the right the usage, then the
        // shelf. With the shelf off the usage sits beside the waiting band.
        let usage = self.usage_block();
        let usage_rows = self.dash_usage_rows(&usage);
        let usage_h = if usage.is_empty() { 0 } else { 1 + usage_rows.len() as u16 + 2 };
        let top = area.y + 2;
        let bottom = area.bottom().saturating_sub(2);
        let shelf_on = self.dash.shelf && right - left >= 100;
        let side_w = SIDE_W.min((right - left) / 2);
        let side = shelf_on || usage_h > 0;
        let main_w = if side { right - left - side_w - 2 } else { right - left };
        let side_x = right - side_w;

        let mut waiting: Vec<&Card> = all.iter().copied().filter(|c| c.agent.phase == Phase::NeedsYou).collect();
        waiting.sort_by_key(|c| c.agent.since);
        let lane_w = main_w;
        let cols = (lane_w / LANE_MIN).max(1);
        let lane_rows = (waiting.len() as u16).div_ceil(cols).min(2);
        let lane_h = 1 + if waiting.is_empty() { 3 } else { lane_rows * CARD_H };
        let band_h = if shelf_on { lane_h } else { lane_h.max(usage_h) };
        let band_h = band_h.min(bottom.saturating_sub(top + 8));
        self.draw_lane(buf, &mut pics, Rect { x: left, y: top, width: lane_w, height: band_h }, &waiting, cols, &pal);
        if usage_h > 0 {
            let h = if shelf_on { usage_h.min(bottom.saturating_sub(top + 6)) } else { band_h };
            self.draw_usage(buf, &mut pics, Rect { x: side_x, y: top, width: side_w, height: h }, &usage_rows, &pal);
        }

        let floor_y = top + band_h + 1;
        let floor_h = bottom.saturating_sub(floor_y);
        let floor_w = if shelf_on { main_w } else { right - left };
        self.draw_floor(buf, &mut pics, Rect { x: left, y: floor_y, width: floor_w, height: floor_h }, &groups, &pal);
        if shelf_on {
            let shelf_y = if usage_h > 0 { top + usage_h + 1 } else { top };
            let shelf_h = bottom.saturating_sub(shelf_y);
            self.draw_shelf(buf, &mut pics, Rect { x: side_x, y: shelf_y, width: side_w, height: shelf_h }, &all, &pal);
        }

        self.draw_dash_footer(buf, &mut pics, Rect { x: left, y: area.bottom() - 1, width: right - left, height: 1 }, &pal);
        self.rail_pictures.borrow_mut().extend(pics);
    }

    fn draw_dash_header(&mut self, buf: &mut Buffer, pics: &mut Vec<Placement>, r: Rect, all: &[&Card], pal: &Pal) {
        let y = r.y;
        let mut x = r.x;
        if self.dash_shapes() {
            let key = format!("{}brand:{}:{}:2:1", crate::rail::look::GLYPH_PREFIX, hex(pal.bg), hex(pal.blue()));
            pics.push(Placement { key, x, y, cols: 2, rows: 1, from: 0, rows_total: 1, z: MARK_Z });
        } else {
            let mut bx = x;
            put(buf, &mut bx, y, r.right(), "◆", self.ink(Style::new(), pal.blue()));
        }
        x += 3;
        put(buf, &mut x, y, r.right(), "Agents", self.ink(Style::new(), pal.fg).add_modifier(Modifier::BOLD));
        x += 3;
        let count = |p: Phase| all.iter().filter(|c| c.agent.phase == p).count();
        for (p, word) in [(Phase::NeedsYou, "need you"), (Phase::Done, "done"), (Phase::Working, "working"), (Phase::Idle, "idle")] {
            let n = count(p);
            let text = format!("● {n} {word}");
            let (fill, ink) = if n > 0 { (pal.pill(pal.phase(p)), pal.phase(p)) } else { (pal.tone(0.06), pal.faint()) };
            x = self.dash_pill(buf, pics, x, y, r.right(), &text, fill, ink, n > 0 && p == Phase::NeedsYou) + 1;
        }
        // The two buttons on the right: the shelf's switch, and close.
        let close = "Esc  Close";
        let shelf = if self.dash.shelf { "▣  Shelf on" } else { "▢  Shelf off" };
        let cw = close.width() as u16 + 2;
        let sw = shelf.width() as u16 + 2;
        let cx = r.right().saturating_sub(cw);
        let sx = cx.saturating_sub(sw + 1);
        if sx > x {
            let on = if self.dash.shelf { (pal.pill(pal.green()), pal.green()) } else { (pal.tone(0.08), pal.dim()) };
            self.dash_pill(buf, pics, sx, y, r.right(), shelf, on.0, on.1, false);
            self.dash.hits.push((Rect { x: sx, y, width: sw, height: 1 }, Hit::Shelf));
            self.dash_pill(buf, pics, cx, y, r.right(), close, pal.tone(0.08), pal.dim(), false);
            self.dash.hits.push((Rect { x: cx, y, width: cw, height: 1 }, Hit::Close));
        }
    }

    /// A section's title: its name, and a count in a pill of its colour.
    #[allow(clippy::too_many_arguments)]
    fn section_title(&self, buf: &mut Buffer, pics: &mut Vec<Placement>, x: u16, y: u16, limit: u16, name: &str, count: Option<usize>, colour: Rgb, pal: &Pal) -> u16 {
        let mut tx = x;
        put(buf, &mut tx, y, limit, name, self.ink(Style::new(), pal.fg).add_modifier(Modifier::BOLD));
        if let Some(n) = count {
            let (fill, ink) = if n > 0 { (pal.pill(colour), colour) } else { (pal.tone(0.07), pal.faint()) };
            tx = self.dash_pill(buf, pics, tx + 1, y, limit, &n.to_string(), fill, ink, true);
        }
        tx
    }

    fn draw_lane(&mut self, buf: &mut Buffer, pics: &mut Vec<Placement>, r: Rect, waiting: &[&Card], cols: u16, pal: &Pal) {
        let end = self.section_title(buf, pics, r.x, r.y, r.right(), "Needs you", Some(waiting.len()), pal.amber(), pal);
        if waiting.is_empty() {
            let box_ = Rect { x: r.x, y: r.y + 1, width: r.width.min(48), height: 3 };
            let ground = self.shape(buf, pics, box_, Shape::new(pal.panel(), 0.5, 0.0, 0.3, CARD_Z));
            let mut x = box_.x + 2;
            put(buf, &mut x, box_.y + 1, box_.right(), "✓  ", self.ink(ground, pal.green()).add_modifier(Modifier::BOLD));
            put(buf, &mut x, box_.y + 1, box_.right() - 1, "Nobody is waiting on you", self.ink(ground, pal.dim()));
            return;
        }
        let rows = (r.height.saturating_sub(1) / CARD_H).max(1);
        let shown = (cols * rows) as usize;
        let w = r.width / cols;
        for (i, card) in waiting.iter().enumerate().take(shown) {
            let (cx, cy) = (r.x + (i as u16 % cols) * w, r.y + 1 + (i as u16 / cols) * CARD_H);
            let cr = Rect { x: cx, y: cy, width: w, height: CARD_H };
            let selected = self.dash_is_selected(card);
            self.draw_card(buf, pics, cr, card, selected, Corner::Place, pal);
            self.dash.hits.push((cr, open_hit(card)));
        }
        if waiting.len() > shown {
            put_right(buf, r.right(), end + 2, r.y, &format!("+{} more", waiting.len() - shown), self.ink(Style::new(), pal.amber()));
        }
    }

    /// The usage as rows: a provider's name above its bars.
    fn dash_usage_rows(&self, usage: &[UsageLine]) -> Vec<UsageLine> {
        let mut rows = Vec::new();
        for line in usage {
            match line {
                UsageLine::Bar { label, provider, .. } if !label.is_empty() => {
                    rows.push(UsageLine::Text(vec![(label.clone(), Style::new())], Some(provider.clone())));
                    rows.push(line.clone());
                }
                other => rows.push(other.clone()),
            }
        }
        rows
    }

    fn draw_usage(&mut self, buf: &mut Buffer, pics: &mut Vec<Placement>, r: Rect, rows: &[UsageLine], pal: &Pal) {
        self.section_title(buf, pics, r.x, r.y, r.right(), "Usage", None, pal.blue(), pal);
        let panel = Rect { x: r.x, y: r.y + 1, width: r.width, height: (rows.len() as u16 + 2).min(r.height.saturating_sub(1)) };
        let ground = self.shape(buf, pics, panel, Shape::new(pal.panel(), 0.6, 0.0, 0.3, PANEL_Z));
        let inner_l = panel.x + 2;
        let inner_r = panel.right().saturating_sub(2);
        for (i, line) in rows.iter().enumerate() {
            let y = panel.y + 1 + i as u16;
            if y + 1 >= panel.bottom() {
                break;
            }
            match line {
                UsageLine::Text(spans, about) => {
                    let mut x = inner_l;
                    if let Some(provider) = about {
                        let kind = match provider.as_str() {
                            "antigravity" => "agy",
                            other => other,
                        };
                        self.agent_mark(buf, pics, x, y, 2, 1, kind, "base", ground, pal);
                        x += 3;
                    }
                    for (n, (t, _)) in spans.iter().enumerate() {
                        let style = if n == 0 { self.ink(ground, pal.fg).add_modifier(Modifier::BOLD) } else { self.ink(ground, pal.dim()) };
                        put(buf, &mut x, y, inner_r, t.trim(), style);
                        x += 1;
                    }
                }
                UsageLine::Bar { short, used, elapsed, provider, .. } => {
                    let mut x = inner_l + 3;
                    put(buf, &mut x, y, inner_r, &format!("{short:<3}"), self.ink(ground, pal.dim()));
                    let pct = format!("{used:>3.0}%");
                    let bar_l = x + 1;
                    let bar_r = inner_r.saturating_sub(pct.width() as u16 + 1);
                    let width = bar_r.saturating_sub(bar_l);
                    let brand = match provider.as_str() {
                        "claude" => CLAUDE,
                        "antigravity" => (71, 150, 227),
                        _ => pal.tone(0.7),
                    };
                    let track = pal.tone(if pal.dark { 0.14 } else { 0.1 });
                    let fill = used.clamp(0.0, 100.0) / 100.0;
                    if self.dash_shapes() && width > 2 {
                        let halves = (fill * width as f64 * 2.0).round() as u32;
                        let halves = if *used > 0.0 { halves.max(1) } else { 0 };
                        let key = format!("{DASH_PREFIX}bar:{width}:{halves}:{}:{}", hex(brand), hex(track));
                        clear(buf, Rect { x: bar_l, y, width, height: 1 });
                        pics.push(Placement { key, x: bar_l, y, cols: width, rows: 1, from: 0, rows_total: 1, z: PILL_Z });
                    } else {
                        let full = if *used > 0.0 { ((fill * width as f64).round() as u16).max(1) } else { 0 };
                        for i in 0..width {
                            let mut cx = bar_l + i;
                            let (s, c) = if i < full { ("━", brand) } else { ("─", track) };
                            put(buf, &mut cx, y, bar_r, s, self.ink(ground, c));
                        }
                    }
                    // Where the window's time has got to: a tick over the bar.
                    if let Some(e) = elapsed.filter(|_| width > 2) {
                        let mut mx = bar_l + ((e * width as f64) as u16).min(width - 1);
                        put(buf, &mut mx, y, bar_r, "╏", self.ink(ground, pal.fg).add_modifier(Modifier::BOLD));
                    }
                    // The number's colour says whether the pace is a problem:
                    // amber when the fill is ahead of the time, red from 90%.
                    let pace = if *used >= 90.0 {
                        pal.red()
                    } else if elapsed.is_some_and(|e| used / 100.0 > e + 0.02) {
                        pal.amber()
                    } else {
                        pal.fg
                    };
                    put_right(buf, inner_r, bar_r, y, &pct, self.ink(ground, pace).add_modifier(Modifier::BOLD));
                }
            }
        }
    }

    fn dash_is_selected(&self, c: &Card) -> bool {
        self.dash.selected.as_ref().is_some_and(|(h, w)| *h == c.host && *w == c.window)
    }

    fn draw_floor(&mut self, buf: &mut Buffer, pics: &mut Vec<Placement>, floor: Rect, groups: &[HostGroup], pal: &Pal) {
        let n: usize = groups.iter().map(|g| g.tags.iter().map(|t| t.cards.len()).sum::<usize>()).sum();
        let tags: usize = groups.iter().map(|g| g.tags.iter().filter(|t| t.colour.is_some()).count()).sum();
        let end = self.section_title(buf, pics, floor.x, floor.y, floor.right(), "Workshop", None, pal.blue(), pal);
        let mut x = end + 2;
        let summary = format!(
            "{n} agent{} · {tags} tag{} · {} host{}",
            if n == 1 { "" } else { "s" },
            if tags == 1 { "" } else { "s" },
            groups.len(),
            if groups.len() == 1 { "" } else { "s" }
        );
        put(buf, &mut x, floor.y, floor.right(), &summary, self.ink(Style::new(), pal.faint()));

        let vw = floor.width;
        let view_y = floor.y + 1;
        let view_h = floor.height.saturating_sub(1);
        if vw < CARD_W + 4 || view_h == 0 {
            return;
        }
        let per_row = ((vw - 2) / CARD_W).max(1);

        // Where everything goes, top to bottom, before any scrolling.
        enum Item<'a> {
            Host(&'a HostGroup),
            Note(String, Rgb),
            Group(&'a TagGroup, Rect, u16),
        }
        let mut items: Vec<(u16, Item)> = Vec::new();
        let mut cards: Vec<((String, String), Rect)> = Vec::new();
        let mut y: u16 = 0;
        for g in groups {
            items.push((y, Item::Host(g)));
            y += 2;
            if g.tags.is_empty() {
                let (text, colour) = match &g.link {
                    Link::Down(why) => (format!("Not connected · {why}"), pal.red()),
                    Link::Connecting => ("Connecting…".to_string(), pal.amber()),
                    Link::Up => ("No agents running".to_string(), pal.faint()),
                };
                items.push((y, Item::Note(text, colour)));
                y += 2;
                continue;
            }
            let mut x: u16 = 0;
            let mut row_h: u16 = 0;
            for s in &g.tags {
                let count = s.cards.len() as u16;
                let cols = count.min(per_row);
                let rows = count.div_ceil(cols);
                let w = cols * CARD_W + 2;
                let h = 1 + rows * CARD_H;
                if x > 0 && x + w > vw {
                    x = 0;
                    y += row_h + 1;
                    row_h = 0;
                }
                let r = Rect { x, y, width: w, height: h };
                for (i, c) in s.cards.iter().enumerate() {
                    let i = i as u16;
                    let cr = Rect { x: x + 1 + (i % cols) * CARD_W, y: y + 1 + (i / cols) * CARD_H, width: CARD_W, height: CARD_H };
                    cards.push(((c.host.clone(), c.window.clone()), cr));
                }
                items.push((y, Item::Group(s, r, cols)));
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
        // in view copied over, pictures cut to it.
        let mut vbuf = Buffer::empty(Rect { x: 0, y: 0, width: vw, height: total.max(1) });
        let mut vpics: Vec<Placement> = Vec::new();
        for (y, item) in &items {
            match item {
                Item::Host(g) => self.dash_host_heading(&mut vbuf, &mut vpics, *y, vw, g, pal),
                Item::Note(text, colour) => {
                    let mut x = 3;
                    put(&mut vbuf, &mut x, *y, vw, &truncate_end(text, (vw - 4) as usize), self.ink(Style::new(), *colour));
                }
                Item::Group(s, r, cols) => {
                    let ground = self.shape(&mut vbuf, &mut vpics, *r, Shape::new(pal.panel(), 0.7, 0.25, 0.0, PANEL_Z));
                    let mut tx = r.x + 2;
                    let name = truncate_end(&s.name, (r.width as usize).saturating_sub(12));
                    match s.colour {
                        Some(c) => {
                            put(&mut vbuf, &mut tx, r.y, r.right() - 2, "● ", self.ink(ground, c));
                            put(&mut vbuf, &mut tx, r.y, r.right() - 2, &name, self.ink(ground, pal.fg).add_modifier(Modifier::BOLD));
                        }
                        None => put(&mut vbuf, &mut tx, r.y, r.right() - 2, &name, self.ink(ground, pal.dim()).add_modifier(Modifier::BOLD)),
                    }
                    put(&mut vbuf, &mut tx, r.y, r.right() - 2, &format!("  {}", s.cards.len()), self.ink(ground, pal.faint()));
                    for (i, c) in s.cards.iter().enumerate() {
                        let i = i as u16;
                        let cr = Rect { x: r.x + 1 + (i % cols) * CARD_W, y: r.y + 1 + (i / cols) * CARD_H, width: CARD_W, height: CARD_H };
                        let selected = self.dash_is_selected(c);
                        self.draw_card(&mut vbuf, &mut vpics, cr, c, selected, Corner::Model, pal);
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
                if let (Some(src), Some(dst)) = (vbuf.cell((vx, sy)).cloned(), buf.cell_mut((floor.x + vx, view_y + vy))) {
                    *dst = src;
                }
            }
        }
        pics.extend(vpics.iter().filter_map(|p| crop(p, scroll, view_h, floor.x, view_y)));
        if scroll > 0 {
            put_right(buf, floor.right(), floor.x + 2, floor.y, &format!("↑ {scroll} more"), self.ink(Style::new(), pal.faint()));
        }
        if total > scroll + view_h {
            put_right(buf, floor.right(), floor.x + 2, floor.bottom(), &format!("↓ {} more", total - scroll - view_h), self.ink(Style::new(), pal.faint()));
        }
        // A click on a card is a click on its window, wherever it shows.
        let all: Vec<&Card> = groups.iter().flat_map(|g| g.tags.iter().flat_map(|t| t.cards.iter())).collect();
        for ((host, window), r) in self.dash.cards.clone() {
            let top = r.y.max(scroll);
            let bottom = r.bottom().min(scroll + view_h);
            if top >= bottom {
                continue;
            }
            let Some(c) = all.iter().find(|c| c.host == host && c.window == window) else { continue };
            let screen = Rect { x: floor.x + r.x, y: view_y + top - scroll, width: r.width, height: bottom - top };
            self.dash.hits.push((screen, open_hit(c)));
        }
    }

    /// A host's heading on the floor: its picture, its name, what it holds,
    /// and whether it is reachable.
    fn dash_host_heading(&self, buf: &mut Buffer, pics: &mut Vec<Placement>, y: u16, vw: u16, g: &HostGroup, pal: &Pal) {
        let mut x = 0;
        let glyph = if g.name == "local" { "laptop" } else { "server" };
        if self.dash_shapes() {
            let key = format!("{}{glyph}:{}:{}:2:1", crate::rail::look::GLYPH_PREFIX, hex(pal.tone(0.85)), hex(pal.tone(0.16)));
            pics.push(Placement { key, x, y, cols: 2, rows: 1, from: 0, rows_total: 1, z: MARK_Z });
        } else {
            let mut gx = x;
            put(buf, &mut gx, y, vw, if g.name == "local" { "▭" } else { "▤" }, self.ink(Style::new(), pal.dim()));
        }
        x += 3;
        put(buf, &mut x, y, vw, &host_label(&g.name), self.ink(Style::new(), pal.fg).add_modifier(Modifier::BOLD));
        let (state, colour) = match &g.link {
            Link::Up => ("Online", pal.green()),
            Link::Connecting => ("Connecting", pal.amber()),
            Link::Down(_) => ("Offline", pal.red()),
        };
        x = self.dash_pill(buf, pics, x + 2, y, vw, &format!("● {state}"), pal.pill(colour), colour, false);
        let n: usize = g.tags.iter().map(|t| t.cards.len()).sum();
        let mut about = format!("  {n} agent{}", if n == 1 { "" } else { "s" });
        if g.plain > 0 {
            about.push_str(&format!(" · {} other window{}", g.plain, if g.plain == 1 { "" } else { "s" }));
        }
        put(buf, &mut x, y, vw, &about, self.ink(Style::new(), pal.faint()));
    }

    /// One agent's card in the five rows of `r`: its picture, the project
    /// and how long, the window's name, what it is doing in a pill, and the
    /// model or where it is in the corner.
    #[allow(clippy::too_many_arguments)]
    fn draw_card(&self, buf: &mut Buffer, pics: &mut Vec<Placement>, r: Rect, c: &Card, selected: bool, corner: Corner, pal: &Pal) {
        let a = &c.agent;
        let frame = self.dash.frame;
        let colour = pal.phase(a.phase);
        let fill = if selected { lerp(pal.card(), pal.blue(), if pal.dark { 0.16 } else { 0.10 }) } else { pal.card() };
        let shape = Shape { fill, radius: 0.55, ix: 0.5, iy: 0.4, stripe: Some(colour), ring: selected.then(|| pal.blue()), z: CARD_Z };
        let ground = self.shape(buf, pics, r, shape);
        let pose = match a.phase {
            Phase::Working if frame % 2 == 1 => "step",
            Phase::NeedsYou if (frame / 2) % 2 == 0 => "wave",
            Phase::Idle if !a.unknown => "sleep",
            _ => "base",
        };
        self.agent_mark(buf, pics, r.x + 2, r.y + 1, ICON_W, 2, &a.kind, pose, ground, pal);
        let tx = r.x + 3 + ICON_W;
        let end = r.right().saturating_sub(2);

        // The first line: the project, and how long it has been in this state.
        let (when, when_colour) = match a.phase {
            Phase::NeedsYou => (format!("waiting {}", age(a.since)), pal.amber()),
            Phase::Working => (age(a.since), pal.dim()),
            Phase::Done => (ago(a.since), pal.dim()),
            Phase::Idle if a.unknown => (String::new(), pal.dim()),
            Phase::Idle => (age(a.since), pal.faint()),
        };
        let room = end.saturating_sub(tx + when.width() as u16 + 1) as usize;
        let mut x = tx;
        let project_ink = if a.phase == Phase::Idle { pal.tone(0.8) } else { pal.fg };
        put(buf, &mut x, r.y + 1, end, &truncate_end(&c.project, room), self.ink(ground, project_ink).add_modifier(Modifier::BOLD));
        put_right(buf, end, x + 1, r.y + 1, &when, self.ink(ground, when_colour));

        // The second line: the window's name.
        let mut x = tx;
        let heading_ink = if a.phase == Phase::Idle { pal.dim() } else { pal.tone(0.82) };
        put(buf, &mut x, r.y + 2, end, &truncate_end(&c.heading, end.saturating_sub(tx) as usize), self.ink(ground, heading_ink));

        // The third line: the state's pill, then the corner.
        let (text, pill_fill, pill_ink) = match a.phase {
            Phase::Working => {
                let spin = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"][(frame % 10) as usize];
                (format!("{spin} Working"), pal.pill(colour), colour)
            }
            Phase::NeedsYou => {
                let strong = (frame / 2) % 2 == 0;
                ("! Needs you".to_string(), pal.tint(colour, if strong { 0.36 } else { 0.2 }), colour)
            }
            Phase::Done => ("✓ Done".to_string(), pal.pill(colour), colour),
            Phase::Idle if a.unknown => ("Running".to_string(), pal.tone(0.12), pal.dim()),
            Phase::Idle => ("z Idle".to_string(), pal.tone(0.12), pal.dim()),
        };
        let px = self.dash_pill(buf, pics, r.x + 2, r.y + 3, end, &text, pill_fill, pill_ink, a.phase == Phase::NeedsYou);
        let corner_text = match corner {
            _ if selected && corner == Corner::Place => "↵ open".to_string(),
            Corner::Model => a.model.as_deref().map(short_model).unwrap_or_default(),
            Corner::Place => match c.tags.first() {
                Some((tag, _)) => format!("{tag} · {}", host_label(&c.host)),
                None => host_label(&c.host),
            },
        };
        let corner_ink = if selected && corner == Corner::Place { pal.blue() } else { pal.faint() };
        let text = truncate_end(&corner_text, end.saturating_sub(px + 1) as usize);
        put_right(buf, end, px + 1, r.y + 3, &text, self.ink(ground, corner_ink));
        // On the floor, a dot in each of the window's tags' colours before
        // the model, so a window under one tag shows the others it carries.
        if corner == Corner::Model && !c.tags.is_empty() {
            let dots = c.tags.len() as u16;
            let start = end.saturating_sub(text.width() as u16 + if text.is_empty() { 0 } else { 1 } + dots);
            if start > px {
                let mut dx = start;
                for (_, colour) in &c.tags {
                    put(buf, &mut dx, r.y + 3, end, "●", self.ink(ground, *colour));
                }
            }
        }
    }

    fn draw_shelf(&mut self, buf: &mut Buffer, pics: &mut Vec<Placement>, shelf: Rect, all: &[&Card], pal: &Pal) {
        let mut done: Vec<&Card> = all.iter().copied().filter(|c| c.agent.phase == Phase::Done).collect();
        done.sort_by(|a, b| b.agent.since.cmp(&a.agent.since));
        let end = self.section_title(buf, pics, shelf.x, shelf.y, shelf.right(), "Delivered", Some(done.len()), pal.green(), pal);
        let room = shelf.height.saturating_sub(1);
        let wanted = if done.is_empty() { 4 } else { done.len() as u16 * CARD_H };
        let panel = Rect { x: shelf.x, y: shelf.y + 1, width: shelf.width, height: wanted.min(room) };
        let ground = self.shape(buf, pics, panel, Shape::new(pal.panel(), 0.7, 0.0, 0.0, PANEL_Z));
        if done.is_empty() {
            let mut x = panel.x + 2;
            put(buf, &mut x, panel.y + 1, panel.right() - 1, "Nothing finished that you have", self.ink(ground, pal.faint()));
            let mut x = panel.x + 2;
            put(buf, &mut x, panel.y + 2, panel.right() - 1, "not looked at yet.", self.ink(ground, pal.faint()));
            return;
        }
        let fits = (panel.height / CARD_H) as usize;
        for (i, card) in done.iter().enumerate().take(fits) {
            let r = Rect { x: panel.x + 1, y: panel.y + i as u16 * CARD_H, width: panel.width - 2, height: CARD_H };
            let selected = self.dash_is_selected(card);
            self.draw_card(buf, pics, r, card, selected, Corner::Place, pal);
            self.dash.hits.push((r, open_hit(card)));
        }
        if done.len() > fits {
            put_right(buf, shelf.right(), end + 2, shelf.y, &format!("+{} more", done.len() - fits), self.ink(Style::new(), pal.green()));
        }
    }

    fn draw_dash_footer(&mut self, buf: &mut Buffer, pics: &mut Vec<Placement>, r: Rect, pal: &Pal) {
        let mut x = r.x;
        for (key, what) in [("↵", "open"), ("←↑↓→", "move"), ("n", "newest done"), ("d", "shelf"), ("Esc", "close")] {
            x = self.dash_pill(buf, pics, x, r.y, r.right(), key, pal.tone(0.12), pal.fg, true);
            put(buf, &mut x, r.y, r.right(), &format!(" {what}"), self.ink(Style::new(), pal.faint()));
            x += 3;
        }
        if let Some((status, error)) = &self.status {
            put_right(buf, r.right(), x, r.y, status, self.ink(Style::new(), if *error { pal.red() } else { pal.green() }));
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
                    Some(Hit::Close) => self.toggle_dashboard(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_read_as_a_person_says_them() {
        assert_eq!(short_model("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(short_model("claude-sonnet-5-5"), "Sonnet 5.5");
        assert_eq!(short_model("gemini-4"), "Gemini 4");
        assert_eq!(short_model("gpt-6"), "GPT 6");
        assert_eq!(short_model("claude-haiku-5-5-20261201"), "Haiku 5.5.20261201");
    }

    #[test]
    fn every_pose_of_the_crab_is_the_same_size() {
        for pose in ["base", "step", "wave", "sleep"] {
            let art = crab(pose);
            assert!(art.iter().all(|row| row.len() == 18), "{pose}");
        }
        // Pixels are whole blocks: every one is pw x ph picture pixels.
        let image = crab_image("base", 100, 40, 20, 40);
        assert_eq!((image.width(), image.height()), (100, 40));
        assert!(image.pixels().any(|p| p.0 == [CLAUDE.0, CLAUDE.1, CLAUDE.2, 255]));
    }
}
