//! DESIGN STUDY: three candidate looks for the rail, picked by
//! `ATTACHE_TUI_RAIL_LOOK` (1, 2, 3; 0 or unset is the rail as it is) while
//! the owner compares screenshots of them. They draw the same rows, so
//! every click lands where it always did; only how each row is painted
//! differs. The chosen look becomes the rail and the others go.
//!
//! 1 · Refined: the rail as it is, tidied — inset rounded bands, a brand
//!     mark, dots for states.
//! 2 · Cards: every window a soft rounded card, states as tinted pills, the
//!     host a card of its own with its picture on a tile.
//! 3 · App sidebar: each session a rounded group holding its windows, the
//!     selected window a solid accent card, a segmented control for the
//!     tools, a logo tile.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use unicode_width::UnicodeWidthStr;

use super::{
    CARD_Z, ICON_Z, SHAPE_PREFIX, age, head_truncate, kind_mark, now, picture_colour, tool_buttons, truncate_end,
};
use crate::chat::images::Placement;
use crate::model::Window;
use crate::overlay::put;
use crate::{App, Row, host};

type Rgb = (u8, u8, u8);

/// The looks by number, as the status line names them; 0 is the rail as it is.
pub const LOOK_NAMES: [&str; 4] = ["now", "50× Refined", "75× Cards", "100× App sidebar"];

/// 255 until first asked: then the environment's choice, after that
/// whatever Ctrl-] L or a restart's carried value set.
static LOOK: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(255);

/// Which look to draw; 0 is the rail as it is.
pub fn rail_look() -> u8 {
    use std::sync::atomic::Ordering;
    let look = LOOK.load(Ordering::Relaxed);
    if look != 255 {
        return look;
    }
    let first = std::env::var("ATTACHE_TUI_RAIL_LOOK").ok().and_then(|v| v.parse().ok()).filter(|n| *n < 4).unwrap_or(0);
    LOOK.store(first, Ordering::Relaxed);
    first
}

pub fn set_rail_look(look: u8) {
    LOOK.store(look % 4, std::sync::atomic::Ordering::Relaxed);
}

/// A picture drawn here: name, ink, ground, columns, rows.
pub const GLYPH_PREFIX: &str = "glyph:";

/// A small drawing on a rounded tile, made at the cell size: a laptop
/// (this machine), a server (a host over ssh), a window split in panes (the
/// badge of a window with several agents) or the brand's diamond.
/// Shapes are signed distances, so every edge is antialiased at any size.
pub fn glyph_image(name: &str, w: u32, h: u32, ink: Rgb, ground: Rgb) -> image::RgbaImage {
    let side = w.min(h) as f32;
    let (ox, oy) = ((w as f32 - side) / 2.0, (h as f32 - side) / 2.0);
    // A box's signed distance, in units of the tile's side.
    let sd_box = |px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32| {
        let qx = (px - cx).abs() - (hx - r);
        let qy = (py - cy).abs() - (hy - r);
        (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r
    };
    image::RgbaImage::from_fn(w, h, |x, y| {
        let px = (x as f32 + 0.5 - ox) / side;
        let py = (y as f32 + 0.5 - oy) / side;
        let cover = |d: f32| (0.5 - d * side).clamp(0.0, 1.0);
        let tile = cover(sd_box(px, py, 0.5, 0.5, 0.42, 0.42, 0.11));
        let stroke = |d: f32, wdt: f32| cover(d.abs() - wdt / 2.0);
        let mark = match name {
            "laptop" => {
                let screen = stroke(sd_box(px, py, 0.5, 0.44, 0.22, 0.15, 0.025), 0.045);
                let base = cover(sd_box(px, py, 0.5, 0.665, 0.3, 0.032, 0.03));
                screen.max(base)
            }
            "server" => {
                let a = stroke(sd_box(px, py, 0.5, 0.385, 0.24, 0.085, 0.035), 0.04);
                let b = stroke(sd_box(px, py, 0.5, 0.615, 0.24, 0.085, 0.035), 0.04);
                let dot = |cy: f32| cover(((px - 0.36).powi(2) + (py - cy).powi(2)).sqrt() - 0.026);
                a.max(b).max(dot(0.385)).max(dot(0.615))
            }
            "panes" => {
                // tmux's own picture of itself: a frame split down the
                // middle, its right half split across.
                let frame = stroke(sd_box(px, py, 0.5, 0.5, 0.25, 0.22, 0.04), 0.07);
                let down = cover(sd_box(px, py, 0.5, 0.5, 0.035, 0.22, 0.0));
                let across = cover(sd_box(px, py, 0.625, 0.5, 0.125, 0.035, 0.0));
                frame.max(down).max(across)
            }
            _ => cover((px - 0.5).abs() + (py - 0.5).abs() - 0.2),
        };
        let mix = |g: u8, i: u8| (g as f32 + (i as f32 - g as f32) * mark).round() as u8;
        image::Rgba([mix(ground.0, ink.0), mix(ground.1, ink.1), mix(ground.2, ink.2), (tile * 255.0).round() as u8])
    })
}

/// Below the selection card: the session groups of look 3.
const GROUP_Z: i32 = CARD_Z - 1;
/// Above the cards, with the icons: the state pills.
const PILL_Z: i32 = ICON_Z;

fn lerp(a: Rgb, b: Rgb, t: f64) -> Rgb {
    let m = |x: u8, y: u8| (x as f64 + (y as f64 - x as f64) * t).round() as u8;
    (m(a.0, b.0), m(a.1, b.1), m(a.2, b.2))
}

/// A rounded shape behind some rows: where it is, which of its rows this
/// one is, and its look.
struct Surface {
    rgb: Rgb,
    x: u16,
    cols: u16,
    from: u16,
    total: u16,
    /// In rows.
    radius: f32,
    /// In columns and rows: how far the shape stands in from its box.
    ix: f32,
    iy: f32,
    z: i32,
}

/// The colours a look is drawn in, all from the terminal's own.
struct Tones {
    bg: Rgb,
    fg: Rgb,
    accent: Rgb,
    dark: bool,
}

impl Tones {
    fn tone(&self, t: f64) -> Rgb {
        lerp(self.bg, self.fg, t)
    }
    fn tint(&self, to: Rgb, t: f64) -> Rgb {
        lerp(self.bg, to, t)
    }
    fn amber(&self) -> Rgb {
        if self.dark { (226, 176, 90) } else { (176, 112, 10) }
    }
    fn green(&self) -> Rgb {
        if self.dark { (130, 190, 120) } else { (40, 130, 50) }
    }
    fn red(&self) -> Rgb {
        if self.dark { (230, 110, 110) } else { (190, 40, 40) }
    }
    /// Text on the accent: the background on a dark scheme (the accent is
    /// light there), white on a light one.
    fn on_accent(&self) -> Rgb {
        if self.dark { self.bg } else { (255, 255, 255) }
    }
}

/// How the text of one entry is inked: on the plain rail, or on the
/// selected card.
#[derive(Clone, Copy)]
struct Ink {
    base: Style,
    text: Rgb,
    dim: Rgb,
    /// The selected card's own colour, when the entry is on it (look 3).
    on: Option<Rgb>,
}

impl App {
    fn tones(&self) -> Tones {
        let p = self.paint();
        let bg = (p.bg.r, p.bg.g, p.bg.b);
        let fg = (p.fg.r, p.fg.g, p.fg.b);
        let accent = if p.dark { (110, 160, 230) } else { (40, 100, 190) };
        Tones { bg, fg, accent, dark: p.dark }
    }

    /// Lays a slice of a rounded shape under this row (kitty), or fills the
    /// cells in its colour where pictures cannot be drawn. Returns the
    /// ground text on it is drawn with.
    fn surface(&self, buf: &mut Buffer, y: u16, s: Surface) -> Style {
        if self.cards_shown() {
            let (r, g, b) = s.rgb;
            let key = format!("{SHAPE_PREFIX}{r:02x}{g:02x}{b:02x}:{}:{}:{:.2}:{:.2}:{:.2}", s.cols, s.total, s.radius, s.ix, s.iy);
            self.add_rail_picture(Placement { key, x: s.x, y, cols: s.cols, rows: 1, from: s.from, rows_total: s.total, z: s.z });
            Style::new()
        } else {
            let ground = Style::new().bg(self.rgb(s.rgb));
            let end = s.x + s.cols;
            let mut fx = s.x;
            while fx < end {
                put(buf, &mut fx, y, end, " ", ground);
            }
            ground
        }
    }

    /// A lit tag's ground: a one-row rounded band `cols` wide, standing in
    /// from the row's top and bottom so two lit lines keep a gap between
    /// them; plain cells in the colour where pictures cannot be drawn.
    pub(super) fn chip_ground(&self, buf: &mut Buffer, x: u16, y: u16, cols: u16, rgb: Rgb) -> Style {
        self.surface(buf, y, Surface { rgb, x, cols, from: 0, total: 1, radius: 0.5, ix: 0.05, iy: 0.1, z: PILL_Z })
    }

    /// The selection's blue, which All and Untagged take when lit.
    pub(super) fn chip_accent(&self) -> Rgb {
        self.tones().accent
    }

    /// A one-row pill with `text` in it, its right edge at `edge`; returns
    /// where it starts.
    fn pill(&self, buf: &mut Buffer, y: u16, edge: u16, text: &str, fill: Rgb, ink: Rgb, bold: bool) -> u16 {
        let w = text.width() as u16 + 2;
        let x0 = edge.saturating_sub(w);
        let ground = self.surface(buf, y, Surface { rgb: fill, x: x0, cols: w, from: 0, total: 1, radius: 0.5, ix: 0.15, iy: 0.12, z: PILL_Z });
        let mut x = x0 + 1;
        let mut style = ground.fg(self.rgb(ink));
        if bold {
            style = style.add_modifier(Modifier::BOLD);
        }
        put(buf, &mut x, y, edge, text, style);
        x0
    }

    pub(super) fn draw_rail_rows_look(&self, buf: &mut Buffer, rail: Rect, look: u8) {
        let t = self.tones();
        let current_session = self.current_session();
        let current_window = self.current_window().map(|w| w.id.clone());
        let list_h = self.list_height(rail);
        let right = rail.right();
        let edge = right.saturating_sub(1);

        // Look 3: which session group each row is in, as (first row, rows).
        let mut group: Vec<Option<(usize, usize)>> = vec![None; self.rows.len()];
        if look == 3 {
            let mut i = 0;
            while i < self.rows.len() {
                if matches!(self.rows[i], Row::Session(_)) {
                    let start = i;
                    let mut j = i + 1;
                    while j < self.rows.len()
                        && !matches!(self.rows[j], Row::Session(_) | Row::Host(_) | Row::HostInfo(_) | Row::Blank | Row::Title)
                    {
                        j += 1;
                    }
                    for g in group.iter_mut().take(j).skip(start) {
                        *g = Some((start, j - start));
                    }
                    i = j;
                } else {
                    i += 1;
                }
            }
        }

        for (i, row) in self.rows.iter().enumerate().skip(self.rail_scroll as usize) {
            let y = rail.y + (i as u16 - self.rail_scroll);
            if y >= rail.y + list_h {
                break;
            }
            if self.row_hosts.get(i) != Some(&self.h.name) {
                continue;
            }
            // Look 3's group card under every row of a session.
            let mut in_group = false;
            if let Some((start, len)) = group[i] {
                in_group = true;
                let current = matches!(&self.rows[start], Row::Session(s) if current_session.as_deref() == Some(s.as_str()));
                self.surface(
                    buf,
                    y,
                    Surface {
                        rgb: t.tone(if current { 0.075 } else { 0.05 }),
                        x: rail.x,
                        cols: rail.width,
                        from: (i - start) as u16,
                        total: len as u16,
                        radius: 0.7,
                        ix: 0.35,
                        iy: 0.12,
                        z: GROUP_Z,
                    },
                );
            }
            let mut x = rail.x;
            match row {
                Row::Title => self.look_title(buf, rail, y, look, &t),
                Row::Blank => {}
                Row::Chips(line) => self.draw_chips(buf, rail, y, *line),
                Row::Host(name) | Row::HostInfo(name) => {
                    let line = if matches!(row, Row::Host(_)) { 0 } else { 1 };
                    self.look_host(buf, rail, y, name, line, look, &t);
                }
                Row::Session(id) => {
                    let Some(session) = self.h.sessions.iter().find(|s| &s.id == id) else { continue };
                    self.look_session(buf, rail, y, session, current_session.as_deref() == Some(id.as_str()), look, &t);
                }
                Row::Gap => {
                    // The selection's card reaches into the gaps around it.
                    let around = match (i.checked_sub(1).and_then(|p| self.rows.get(p)), self.rows.get(i + 1)) {
                        (_, Some(Row::Window(s, w))) if self.is_selected(s, w, &current_session, &current_window) => {
                            Some((w.clone(), false))
                        }
                        (Some(Row::Window(s, w) | Row::Detail(s, w, _) | Row::Pane(s, w, _)), _)
                            if self.is_selected(s, w, &current_session, &current_window) =>
                        {
                            Some((w.clone(), true))
                        }
                        _ => None,
                    };
                    if let Some((w, below)) = around.clone() {
                        if let Some(window) = self.window(&w) {
                            let total = self.card_rows(window);
                            self.look_card(buf, rail, y, if below { total - 1 } else { 0 }, total, look, &t, in_group);
                        }
                    }
                    // Look 2's cards hug their entry; the gaps stay between.
                    if look == 99 && around.is_none() {
                        let next = self.rows.get(i + 1);
                        let prev = i.checked_sub(1).and_then(|p| self.rows.get(p));
                        if let Some(Row::Window(_, w)) = next {
                            if let Some(window) = self.window(w) {
                                let total = self.card_rows(window);
                                self.soft_card(buf, rail, y, 0, total, &t);
                            }
                        } else if let Some(Row::Window(_, w) | Row::Detail(_, w, _) | Row::Pane(_, w, _)) = prev {
                            if let Some(window) = self.window(w) {
                                let total = self.card_rows(window);
                                self.soft_card(buf, rail, y, total - 1, total, &t);
                            }
                        }
                    }
                }
                Row::Window(session, id) | Row::Detail(session, id, _) | Row::Pane(session, id, _) => {
                    let Some(window) = self.window(id) else { continue };
                    let selected = self.is_selected(session, id, &current_session, &current_window);
                    let total = self.card_rows(window);
                    let parts = self.entry_parts(window).len() as u16;
                    let (line, from) = match row {
                        Row::Window(..) => (0usize, 1u16),
                        Row::Detail(_, _, n) => (*n as usize, *n as u16 + 1),
                        Row::Pane(_, _, pane) => {
                            let k = self.child_panes(window).iter().position(|p| p == pane).unwrap_or(0);
                            (99, 1 + parts + k as u16)
                        }
                        _ => unreachable!(),
                    };
                    let ink = if selected {
                        self.look_card(buf, rail, y, from, total, look, &t, in_group)
                    } else {
                        if look == 2 {
                            self.soft_card(buf, rail, y, from, total, &t);
                        }
                        Ink { base: Style::new(), text: t.fg, dim: t.tone(0.5), on: None }
                    };
                    if let Row::Pane(_, _, pane) = row {
                        self.look_child(buf, rail, y, window, pane, ink, look, &t);
                        continue;
                    }
                    if look == 1 && line == 0 && window.active && current_session.as_deref() != Some(session.as_str()) {
                        put(buf, &mut x, y, right, "·", ink.base.fg(self.rgb(ink.dim)));
                    }
                    let ox = rail.x + if look == 1 { 1 } else { 2 };
                    // The icon: on a picture card its own corners show the
                    // card, so it is drawn as on any row.
                    let on_card = selected && self.cards_shown();
                    let flatten = false;
                    let ground = self.draw_picture(buf, ox, y, right, window, line, ink.base, flatten, on_card);
                    if line == 1 {
                        self.draw_badge(buf, ox, y, right, window, ground);
                    }
                    self.look_entry_line(buf, ox + 5, y, edge.saturating_sub(1), window, line, ink, look, &t);
                }
                Row::Hidden(_, count) => {
                    let text = format!("     {count} hidden · show");
                    put(buf, &mut x, y, right, &text, Style::new().fg(self.rgb(t.tone(0.45))).add_modifier(Modifier::ITALIC));
                }
            }
        }
    }

    /// Look 2's resting card under an entry that is not selected: its own
    /// rows only, since the gap between two entries is shared.
    fn soft_card(&self, buf: &mut Buffer, rail: Rect, y: u16, from: u16, total: u16, t: &Tones) {
        if from == 0 || from + 1 >= total {
            return;
        }
        self.surface(
            buf,
            y,
            Surface { rgb: t.tone(0.045), x: rail.x, cols: rail.width, from: from - 1, total: total - 2, radius: 0.42, ix: 0.45, iy: 0.04, z: GROUP_Z },
        );
    }

    /// The selected entry's card, one row of it, and the ink for text on it.
    #[allow(clippy::too_many_arguments)]
    fn look_card(&self, buf: &mut Buffer, rail: Rect, y: u16, from: u16, total: u16, look: u8, t: &Tones, in_group: bool) -> Ink {
        match look {
            // The highlight as it is, the text's colour as the ground, on a
            // card a little rounder and further in.
            1 => {
                let ground = t.tone(if t.dark { 0.16 } else { 0.1 });
                let base = self.surface(
                    buf,
                    y,
                    Surface { rgb: ground, x: rail.x, cols: rail.width, from, total, radius: 0.6, ix: 0.4, iy: 0.62, z: CARD_Z },
                );
                Ink { base: base.add_modifier(Modifier::BOLD), text: t.fg, dim: lerp(ground, t.fg, 0.55), on: Some(ground) }
            }
            // An accent-tinted card with an accent edge: the entry stays
            // in its own colours, the card says it is the one.
            2 => {
                let ground = t.tint(t.accent, if t.dark { 0.28 } else { 0.16 });
                if from == 0 || from + 1 >= total {
                    return Ink { base: Style::new(), text: t.fg, dim: t.tone(0.5), on: None };
                }
                let base = self.surface(
                    buf,
                    y,
                    Surface { rgb: ground, x: rail.x, cols: rail.width, from: from - 1, total: total - 2, radius: 0.42, ix: 0.45, iy: 0.04, z: CARD_Z },
                );
                // An accent edge: one drawn bar the card's height.
                self.surface(
                    buf,
                    y,
                    Surface { rgb: t.accent, x: rail.x, cols: 1, from: from - 1, total: total - 2, radius: 0.2, ix: 0.25, iy: 0.12, z: PILL_Z },
                );
                Ink { base, text: t.fg, dim: lerp(ground, t.fg, 0.55), on: Some(ground) }
            }
            // A solid accent card, the text in the accent's own ink.
            _ => {
                let ground = t.accent;
                let ix = if in_group { 0.75 } else { 0.4 };
                let base = self.surface(
                    buf,
                    y,
                    Surface { rgb: ground, x: rail.x, cols: rail.width, from, total, radius: 0.55, ix, iy: 0.62, z: CARD_Z },
                );
                let on = t.on_accent();
                Ink { base, text: on, dim: lerp(ground, on, 0.72), on: Some(ground) }
            }
        }
    }

    fn look_title(&self, buf: &mut Buffer, rail: Rect, y: u16, look: u8, t: &Tones) {
        let right = rail.right();
        let fg = self.rgb(t.fg);
        self.draw_brand(buf, rail, y);
        let buttons = tool_buttons(rail, &self.rail_tools());
        if look == 3 {
            // One segmented control behind the three buttons.
            if let (Some(first), Some(last)) = (buttons.first(), buttons.last()) {
                let x0 = first.0;
                let x1 = last.0 + last.2.width() as u16;
                for (bx, _, _) in &buttons {
                    let _ = bx;
                }
                self.surface(
                    buf,
                    y,
                    Surface { rgb: t.tone(0.08), x: x0, cols: x1 - x0, from: 0, total: 1, radius: 0.5, ix: 0.0, iy: 0.06, z: GROUP_Z },
                );
            }
        }
        for (mut bx, tool, label) in buttons {
            let up = self.tool_button_up(tool.as_ref());
            let w = label.width() as u16;
            let style = match (look, up) {
                (1, true) => {
                    let g = self.surface(buf, y, Surface { rgb: t.tone(0.14), x: bx, cols: w, from: 0, total: 1, radius: 0.5, ix: 0.0, iy: 0.08, z: PILL_Z });
                    g.fg(fg).add_modifier(Modifier::BOLD)
                }
                (1, false) => Style::new().fg(self.rgb(t.tone(0.5))),
                (2, true) => {
                    let g = self.surface(buf, y, Surface { rgb: t.tint(t.accent, 0.2), x: bx, cols: w, from: 0, total: 1, radius: 0.5, ix: 0.1, iy: 0.08, z: PILL_Z });
                    g.fg(self.rgb(t.accent)).add_modifier(Modifier::BOLD)
                }
                (2, false) => {
                    let g = self.surface(buf, y, Surface { rgb: t.tone(0.06), x: bx, cols: w, from: 0, total: 1, radius: 0.5, ix: 0.1, iy: 0.08, z: PILL_Z });
                    g.fg(self.rgb(t.tone(0.6)))
                }
                (_, true) => {
                    let g = self.surface(buf, y, Surface { rgb: t.bg, x: bx, cols: w, from: 0, total: 1, radius: 0.5, ix: 0.12, iy: 0.14, z: PILL_Z });
                    g.fg(fg).add_modifier(Modifier::BOLD)
                }
                (_, false) => Style::new().fg(self.rgb(t.tone(0.55))),
            };
            put(buf, &mut bx, y, right, &label, style);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn look_host(&self, buf: &mut Buffer, rail: Rect, y: u16, name: &str, line: u8, look: u8, t: &Tones) {
        let right = rail.right();
        let edge = right.saturating_sub(2);
        let tint = t.tint(t.accent, if t.dark { 0.30 } else { if look == 1 { 0.22 } else { 0.14 } });
        let (ix, radius) = match look {
            1 => (0.35, 0.5),
            _ => (0.35, 0.7),
        };
        let ground = self.surface(buf, y, Surface { rgb: tint, x: rail.x, cols: rail.width, from: line as u16, total: 2, radius, ix, iy: 0.08, z: CARD_Z });
        let (label, icon) = (self.h.title(), if name == "local" { "💻" } else { "🌐" });
        let fg = self.rgb(t.fg);
        let dim = self.rgb(lerp(tint, t.fg, 0.6));
        // Looks 2 and 3: the picture on a tile two rows tall, as a window's.
        let tile = look >= 2;
        let text_x = if tile { rail.x + 7 } else { rail.x + 5 };
        if tile {
            if self.cards_shown() {
                let ink = if look == 3 { t.on_accent() } else { t.accent };
                let fill = if look == 3 { t.accent } else { t.tint(t.accent, if t.dark { 0.5 } else { 0.28 }) };
                let (a, b) = (ink, fill);
                let kind = if name == "local" { "laptop" } else { "server" };
                let key = format!("{GLYPH_PREFIX}{kind}:{:02x}{:02x}{:02x}:{:02x}{:02x}{:02x}:4:2", a.0, a.1, a.2, b.0, b.1, b.2);
                self.add_rail_picture(Placement { key, x: rail.x + 2, y, cols: 4, rows: 1, from: line as u16, rows_total: 2, z: PILL_Z });
            } else if line == 0 {
                let mut ix = rail.x + 3;
                put(buf, &mut ix, y, right, icon, ground);
            }
        }
        if line == 0 {
            if !tile {
                let mut ix = rail.x + 2;
                put(buf, &mut ix, y, right, icon, ground);
            }
            // Whether the host is folded, at the heading's right end; not on
            // a host that is down, whose click connects it.
            let edge = if matches!(self.h.link, crate::hosts::Link::Down(_)) {
                edge
            } else {
                let mut ax = right.saturating_sub(3);
                put(buf, &mut ax, y, right, if self.h.folded { "›" } else { "⌄" }, ground.fg(dim));
                right.saturating_sub(4)
            };
            let mut x = text_x;
            let name_text = if look == 1 { label.to_uppercase() } else { label };
            put(buf, &mut x, y, edge, &name_text, ground.fg(fg).add_modifier(Modifier::BOLD));
            if let crate::hosts::Link::Down(why) = &self.h.link {
                put(buf, &mut x, y, edge, " ", ground);
                let text = truncate_end(&format!("· {why}"), edge.saturating_sub(x) as usize);
                put(buf, &mut x, y, edge, &text, ground.fg(self.rgb(t.red())));
            }
            return;
        }
        let mut x = text_x;
        let windows = self.h.windows.iter().filter(|w| !self.h.hidden.contains(&w.id)).count();
        let plural = |n: usize, one: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") };
        let summary = format!("{} · {}", plural(self.h.sessions.len(), "session"), plural(windows, "window"));
        match (&self.h.link, look) {
            (crate::hosts::Link::Up, 3) => {
                let start = self.pill(buf, y, edge, "● Online", t.tint(t.green(), 0.22), t.green(), true);
                let _ = start;
                put(buf, &mut x, y, edge.saturating_sub(11), &summary, ground.fg(dim));
            }
            (crate::hosts::Link::Up, _) => {
                put(buf, &mut x, y, edge, "● ", ground.fg(self.rgb(t.green())));
                put(buf, &mut x, y, edge, &format!("online · {summary}"), ground.fg(dim));
            }
            (crate::hosts::Link::Connecting, _) => put(buf, &mut x, y, edge, "connecting…", ground.fg(self.rgb(t.amber()))),
            (crate::hosts::Link::Down(_), 3) => {
                self.pill(buf, y, edge, "Offline", t.tint(t.red(), 0.2), t.red(), true);
                put(buf, &mut x, y, edge.saturating_sub(10), "click to try again", ground.fg(dim));
            }
            (crate::hosts::Link::Down(_), _) => {
                put(buf, &mut x, y, edge, "● ", ground.fg(self.rgb(t.red())));
                put(buf, &mut x, y, edge, "not connected · click to try again", ground.fg(dim));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn look_session(&self, buf: &mut Buffer, rail: Rect, y: u16, session: &crate::model::Session, current: bool, look: u8, t: &Tones) {
        let right = rail.right();
        let edge = right.saturating_sub(2);
        let folded = self.h.collapsed.contains(&session.id);
        let windows: Vec<&Window> =
            self.h.windows.iter().filter(|w| w.session == session.id && !self.h.hidden.contains(&w.id)).collect();
        let waiting = self
            .h.chat
            .agents
            .iter()
            .filter(|a| a.phase == crate::agents::Phase::NeedsYou && windows.iter().any(|w| w.id == a.window))
            .count();
        let fg = self.rgb(t.fg);
        let count = windows.len().to_string();
        match look {
            1 => {
                let band = t.tone(if current { 0.16 } else { 0.09 });
                let ground = self.surface(buf, y, Surface { rgb: band, x: rail.x, cols: rail.width, from: 0, total: 1, radius: 0.45, ix: 0.35, iy: 0.06, z: CARD_Z });
                let mut x = rail.x + 1;
                put(buf, &mut x, y, edge, if folded { " ›  " } else { " ⌄  " }, ground.fg(self.rgb(t.tone(0.6))));
                let name = truncate_end(&session.name, edge.saturating_sub(8).saturating_sub(x) as usize);
                put(buf, &mut x, y, edge, &name, ground.fg(fg).add_modifier(Modifier::BOLD));
                let mut tx = edge.saturating_sub(count.width() as u16);
                put(buf, &mut tx, y, edge + 1, &count, ground.fg(self.rgb(t.tone(0.5))));
                if waiting > 0 {
                    let w = format!("● {waiting}");
                    let mut wx = edge.saturating_sub(count.width() as u16 + w.width() as u16 + 1);
                    put(buf, &mut wx, y, edge, &w, ground.fg(self.rgb(t.amber())));
                }
            }
            2 => {
                // The name on a chip, a hairline to the edge, the count.
                let chip_rgb = if current { t.tint(t.accent, if t.dark { 0.32 } else { 0.18 }) } else { t.tone(0.1) };
                let label = format!("{}  {}", if folded { "›" } else { "⌄" }, session.name);
                let label = truncate_end(&label, rail.width.saturating_sub(14) as usize);
                let w = label.width() as u16 + 2;
                let chip = self.surface(buf, y, Surface { rgb: chip_rgb, x: rail.x + 1, cols: w, from: 0, total: 1, radius: 0.5, ix: 0.0, iy: 0.06, z: CARD_Z });
                let mut x = rail.x + 2;
                let ink = if current { self.rgb(if t.dark { t.fg } else { lerp(t.accent, (0, 0, 0), 0.25) }) } else { fg };
                put(buf, &mut x, y, edge, &label, chip.fg(ink).add_modifier(Modifier::BOLD));
                x = rail.x + 1 + w + 1;
                let pill_w = count.width() as u16 + 2 + if waiting > 0 { format!("● {waiting}").width() as u16 + 3 } else { 0 };
                let stop = edge.saturating_sub(pill_w + 1);
                while x < stop {
                    put(buf, &mut x, y, stop, "─", Style::new().fg(self.rgb(t.tone(0.18))));
                }
                let px = self.pill(buf, y, edge + 1, &count, t.tone(0.1), t.tone(0.6), false);
                if waiting > 0 {
                    self.pill(buf, y, px.saturating_sub(1), &format!("● {waiting}"), t.tint(t.amber(), 0.2), t.amber(), true);
                }
            }
            _ => {
                // The group's header: the session's colour, its name, a
                // count pill; the group card is under it already.
                let mut x = rail.x + 2;
                let dot = picture_colour(&session.name);
                put(buf, &mut x, y, edge, if folded { "› " } else { "⌄ " }, Style::new().fg(self.rgb(t.tone(0.5))));
                put(buf, &mut x, y, edge, "● ", Style::new().fg(dot));
                let name = truncate_end(&session.name, edge.saturating_sub(10).saturating_sub(x) as usize);
                put(buf, &mut x, y, edge, &name, Style::new().fg(fg).add_modifier(Modifier::BOLD));
                let px = self.pill(buf, y, edge, &count, t.tone(0.12), t.tone(0.65), true);
                if waiting > 0 {
                    self.pill(buf, y, px.saturating_sub(1), &format!("{waiting} waiting"), t.tint(t.amber(), 0.22), t.amber(), true);
                }
            }
        }
    }

    /// A window's state at the right of its second line, as each look
    /// draws it; returns where it starts.
    fn look_state(&self, buf: &mut Buffer, y: u16, edge: u16, agent: &crate::agents::AgentRow, ink: Ink, look: u8, t: &Tones) -> u16 {
        use crate::agents::Phase;
        let (word, colour) = match agent.phase {
            Phase::NeedsYou => ("needs you", t.amber()),
            Phase::Working => ("working", t.accent),
            Phase::Done => ("done", t.green()),
            Phase::Idle if agent.unknown => ("unknown", ink.dim),
            Phase::Idle => ("idle", ink.dim),
        };
        let quiet = agent.phase == Phase::Idle;
        let start = self.look_state_ours(buf, y, edge, word, colour, quiet, ink, look, t);
        // tmux's word to the left of ours, for comparison (issue #46).
        match super::tmux_word(agent) {
            Some((word, colour)) => {
                let mut x = start.saturating_sub(word.width() as u16 + 1);
                let left = x;
                put(buf, &mut x, y, start, &word, ink.base.fg(colour).add_modifier(Modifier::ITALIC));
                left
            }
            None => start,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn look_state_ours(&self, buf: &mut Buffer, y: u16, edge: u16, word: &str, colour: Rgb, quiet: bool, ink: Ink, look: u8, t: &Tones) -> u16 {
        if look == 1 || quiet {
            let text = if quiet { word.to_string() } else { format!("● {word}") };
            let mut x = edge.saturating_sub(text.width() as u16);
            let start = x;
            if quiet {
                put(buf, &mut x, y, edge, &text, ink.base.fg(self.rgb(ink.dim)));
            } else {
                put(buf, &mut x, y, edge, "● ", ink.base.fg(self.rgb(colour)));
                put(buf, &mut x, y, edge, word, ink.base.fg(self.rgb(ink.dim)));
            }
            return start;
        }
        let (fill, text) = match ink.on {
            Some(on) if look == 3 => (lerp(on, t.on_accent(), 0.22), t.on_accent()),
            Some(on) => (lerp(on, colour, 0.25), colour),
            None => (t.tint(colour, if t.dark { 0.25 } else { 0.16 }), colour),
        };
        self.pill(buf, y, edge, word, fill, text, true)
    }

    #[allow(clippy::too_many_arguments)]
    fn look_entry_line(&self, buf: &mut Buffer, x: u16, y: u16, edge: u16, window: &Window, line: usize, ink: Ink, look: u8, t: &Tones) {
        let mut x = x;
        let children = self.child_panes(window).len();
        let agent = if children > 1 {
            self.h.chat.agents.iter().find(|a| a.window == window.id)
        } else {
            self.window_agent(&window.id)
        };
        let text = ink.base.fg(self.rgb(ink.text));
        let dim = ink.base.fg(self.rgb(ink.dim));
        if line == 0 {
            let mut tail: Vec<(String, Style)> = Vec::new();
            if let Some(a) = agent.filter(|a| a.since > 0 && children < 2) {
                tail.push((age(a.since, now()), dim));
            }
            for tag in window.tags.iter().rev().filter_map(|tg| self.h.tags.iter().find(|tag| &tag.id == tg)) {
                tail.push(("● ".into(), ink.base.fg(host::tag_color(&tag.color))));
            }
            let tail_w: u16 = tail.iter().map(|(s, _)| s.width() as u16).sum();
            let mut style = text;
            if look >= 2 || self.h.chat.agents.iter().any(|a| a.window == window.id && a.phase == crate::agents::Phase::Done) {
                style = style.add_modifier(Modifier::BOLD);
            }
            let limit = edge.saturating_sub(tail_w + 1);
            let heading = truncate_end(&self.heading(window), limit.saturating_sub(x) as usize);
            put(buf, &mut x, y, limit, &heading, style);
            let mut tx = edge.saturating_sub(tail_w);
            for (s, st) in tail.iter().rev() {
                put(buf, &mut tx, y, edge + 1, s, *st);
            }
            return;
        }
        if line != 1 {
            return;
        }
        let state_x = match agent {
            Some(a) => self.look_state(buf, y, edge, a, ink, look, t),
            None => edge,
        };
        let place = if children > 1 {
            match self.h.repos.get(&window.id) {
                Some(repo) if repo.branch != "main" && repo.branch != "master" => format!("{} · {children} agents", repo.branch),
                _ => format!("{children} agents"),
            }
        } else {
            self.place(window)
        };
        // A zoomed window shows one pane of several (rail.rs's ZOOMED_NOTE).
        let place = if self.window_zoomed(&window.id) { format!("{}{place}", crate::rail::ZOOMED_NOTE) } else { place };
        let room = state_x.saturating_sub(x + 1);
        put(buf, &mut x, y, state_x, &head_truncate(&place, room as usize), dim);
    }

    #[allow(clippy::too_many_arguments)]
    fn look_child(&self, buf: &mut Buffer, rail: Rect, y: u16, window: &Window, pane: &str, ink: Ink, look: u8, t: &Tones) {
        let Some(agent) = self.h.chat.agents.iter().find(|a| a.pane == pane) else { return };
        let children = self.child_panes(window);
        let last = children.last().map(String::as_str) == Some(pane);
        let active = window.pane == pane;
        let edge = rail.right().saturating_sub(2);
        // From the centre of the picture above (`ox` + 1), not the title's
        // column: more room for each agent's name (the owner's ask,
        // 2026-12-08).
        let mut x = rail.x + if look == 1 { 2 } else { 3 };
        let _ = t;
        put(buf, &mut x, y, edge, if last { "└ " } else { "├ " }, ink.base.fg(self.rgb(ink.dim)));
        let (mark, colour) = kind_mark(&agent.kind);
        put(buf, &mut x, y, edge, mark, colour.map_or(ink.base, |c| ink.base.fg(c)));
        put(buf, &mut x, y, edge, " ", ink.base);
        let state_x = self.look_state(buf, y, edge, agent, ink, look, t);
        let style = if active {
            ink.base.fg(self.rgb(ink.text)).add_modifier(Modifier::BOLD)
        } else {
            ink.base.fg(self.rgb(ink.dim))
        };
        let heading = truncate_end(&self.agent_heading(agent), state_x.saturating_sub(x + 1) as usize);
        put(buf, &mut x, y, state_x, &heading, style);
    }

    /// The usage block and the footer, in looks 2 and 3: the block on a
    /// card with its heading in small capitals, the prefix key as a keycap.
    pub(super) fn draw_rail_tail_look(&self, buf: &mut Buffer, rail: Rect, look: u8) {
        let t = self.tones();
        let list_h = self.list_height(rail);
        let block = self.usage_block();
        if !block.is_empty() {
            let top = rail.y + list_h;
            let rows = block.len() as u16 + 1;
            if look >= 2 {
                for r in 0..rows {
                    self.surface(
                        buf,
                        top + r,
                        Surface { rgb: t.tone(0.05), x: rail.x, cols: rail.width, from: r, total: rows, radius: 0.6, ix: 0.35, iy: 0.1, z: GROUP_Z },
                    );
                }
            }
            let mut x = rail.x + 2;
            put(buf, &mut x, top, rail.right(), "USAGE", Style::new().fg(self.rgb(t.tone(0.5))).add_modifier(Modifier::BOLD));
            for (i, line) in block.iter().enumerate() {
                self.draw_usage_line(buf, Rect { x: rail.x + 1, width: rail.width.saturating_sub(2), ..rail }, top + 1 + i as u16, line);
            }
        }
        let foot_y = rail.bottom().saturating_sub(1);
        let mut x = rail.x + 1;
        if let Some((status, error)) = &self.status {
            put(buf, &mut x, foot_y, rail.right(), &format!(" {status}"), Style::new().fg(self.rgb(if *error { t.red() } else { t.green() })));
            return;
        }
        let cap = self.surface(buf, foot_y, Surface { rgb: t.tone(0.1), x, cols: 6, from: 0, total: 1, radius: 0.35, ix: 0.1, iy: 0.1, z: PILL_Z });
        let mut cx = x + 1;
        put(buf, &mut cx, foot_y, x + 6, "⌃ ]", cap.fg(self.rgb(t.tone(0.75))).add_modifier(Modifier::BOLD));
        x += 7;
        let text = if self.prefix_pending { "press a key…" } else { "commands · right-click" };
        put(buf, &mut x, foot_y, rail.right(), text, Style::new().fg(self.rgb(t.tone(0.5))));
    }
}

#[allow(dead_code)]
fn unused(_: Color) {}
