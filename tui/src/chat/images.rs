//! Pictures in the chat page: a reply's `![alt](…)` images and its
//! ```` ```mermaid ```` diagrams.
//!
//! Where a picture comes from: a file on this machine (the agent runs here,
//! so its paths are ours; a relative one is taken from the agent's folder),
//! a `data:image/…` address, a web address (fetched once by `/usr/bin/curl`,
//! started because a reply named it, never on a timer), or — for a diagram
//! — `attache-host mermaid`, which draws the PNG itself: no web view, here or
//! anywhere (AGENTS.md).
//!
//! How it is shown depends on the outer terminal (`outer::Graphics`): the
//! kitty graphics protocol (Ghostty, kitty, WezTerm) sends each picture once
//! and places the visible part of it on every frame; iTerm2's inline images
//! are sent again, cut to what is visible, when the place changes; anything
//! else gets half-block characters, two pixels to a cell, drawn into the
//! buffer like text — every terminal can show those, Terminal.app included.

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

use image::RgbaImage;

use crate::AppEvent;
use crate::host::Cli;

/// Larger pictures are scaled down when read: a terminal cell is many
/// pixels, and every byte crosses the ssh connection when there is one.
const MAX_SIDE: u32 = 1600;
/// The most rows a picture may take on the page.
pub const MAX_ROWS: u16 = 22;

#[derive(Clone, Debug)]
pub enum Source {
    File(PathBuf),
    Data(String),
    Web(String),
    Mermaid { source: String, dark: bool },
}

pub struct Ready {
    pub image: Arc<RgbaImage>,
    /// The picture as PNG, for the protocols that take a file.
    pub png: Arc<Vec<u8>>,
    pub kitty_id: u32,
    pub sent: bool,
    /// Half-block renderings by size.
    blocks: HashMap<(u16, u16), Arc<RgbaImage>>,
    /// iTerm2 cut-outs by (first row, rows, total rows).
    cuts: HashMap<(u16, u16, u16), Arc<String>>,
}

pub enum State {
    Loading,
    Failed(String),
    Ready(Ready),
}

/// Where a visible picture goes this frame, in screen cells.
#[derive(Clone, PartialEq, Debug)]
pub struct Placement {
    pub key: String,
    pub x: u16,
    pub y: u16,
    pub cols: u16,
    /// Rows of the picture on screen, starting at `from` of `rows_total`.
    pub rows: u16,
    pub from: u16,
    pub rows_total: u16,
    /// The kitty z-index. Every value here but `MENU_Z` is below
    /// `UNDER_GROUNDED_CELLS`, so a cell with a background of its own — a
    /// menu, a tooltip — covers the picture; among pictures a higher one is
    /// drawn over a lower one.
    pub z: i32,
}

/// kitty draws a picture below cells that have a background colour only
/// when its z-index is below -1,073,741,824.
pub const UNDER_GROUNDED_CELLS: i32 = -1_073_741_824;
/// The chat page's pictures.
pub const PAGE_Z: i32 = UNDER_GROUNDED_CELLS - 1;
/// A menu's pictures (a project's icon, an agent's badge): above every
/// cell's background — the menu's own included — and under the text.
pub const MENU_Z: i32 = -1;

#[derive(Default)]
pub struct Images {
    pub states: HashMap<String, State>,
    /// Bumped when any picture arrives or fails, so the rows that show it
    /// are laid out again.
    pub version: u64,
    next_id: u32,
    /// What was placed on screen last frame (kitty and iTerm2).
    pub placed: Vec<Placement>,
}

/// The key a picture is known by, and where to get it — or None for an
/// address that is not a picture this page can read.
pub fn resolve(dest: &str, cwd: Option<&str>) -> Option<(String, Source)> {
    let dest = dest.trim();
    let lower = dest.to_ascii_lowercase();
    if lower.starts_with("data:image/") {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        dest.hash(&mut h);
        return Some((format!("data:{:x}", h.finish()), Source::Data(dest.to_string())));
    }
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some((format!("web:{dest}"), Source::Web(dest.to_string())));
    }
    let raw = dest.strip_prefix("file://").unwrap_or(dest);
    let path = if let Some(rest) = raw.strip_prefix("~/") {
        PathBuf::from(std::env::var_os("HOME")?).join(rest)
    } else if raw.starts_with('/') {
        PathBuf::from(raw)
    } else {
        PathBuf::from(cwd?).join(raw)
    };
    Some((format!("file:{}", path.display()), Source::File(path)))
}

pub fn mermaid_key(source: &str, dark: bool) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    source.hash(&mut h);
    format!("mermaid:{:x}:{dark}", h.finish())
}

impl Images {
    /// Start reading every picture asked for that is not known yet.
    pub fn want(&mut self, wanted: Vec<(String, Source)>, cli: Option<&Cli>, events: &std::sync::mpsc::Sender<AppEvent>) {
        for (key, source) in wanted {
            if self.states.contains_key(&key) {
                continue;
            }
            // A file a reply names is on the agent's host; on a remote one
            // it is not this machine's to read.
            if matches!(source, Source::File(_)) && cli.is_some_and(|c| c.ssh.is_some()) {
                self.states.insert(key, State::Failed("the picture is on the remote host".into()));
                continue;
            }
            if matches!(source, Source::Mermaid { .. }) && cli.is_none() {
                self.states.insert(key, State::Failed("attache-host is not installed".into()));
                continue;
            }
            self.states.insert(key.clone(), State::Loading);
            let cli = cli.cloned();
            let events = events.clone();
            std::thread::spawn(move || {
                let result = load(&source, cli.as_ref());
                let _ = events.send(AppEvent::Image(key, result));
            });
        }
    }

    pub fn arrived(&mut self, key: String, result: Result<(RgbaImage, Vec<u8>), String>) {
        let state = match result {
            Ok((image, png)) => {
                self.next_id += 1;
                State::Ready(Ready {
                    image: Arc::new(image),
                    png: Arc::new(png),
                    kitty_id: 7000 + self.next_id,
                    sent: false,
                    blocks: HashMap::new(),
                    cuts: HashMap::new(),
                })
            }
            Err(why) => State::Failed(why),
        };
        self.states.insert(key, state);
        self.version += 1;
    }

    /// A picture made from one already read — `to` from `from` through `f`
    /// — known by its own key and sent to the terminal as its own image.
    pub fn derive(&mut self, from: &str, to: String, f: impl FnOnce(&RgbaImage) -> RgbaImage) {
        let Some(State::Ready(r)) = self.states.get(from) else { return };
        let image = f(&r.image);
        let png = encode_png(&image);
        self.arrived(to, Ok((image, png)));
    }

    /// A picture drawn here rather than read, known by its own key.
    pub fn made(&mut self, key: String, image: RgbaImage) {
        let png = encode_png(&image);
        self.arrived(key, Ok((image, png)));
    }

    pub fn ready(&self, key: &str) -> Option<&Ready> {
        match self.states.get(key) {
            Some(State::Ready(r)) => Some(r),
            _ => None,
        }
    }

    /// The picture as half-blocks `cols` wide and `rows` tall: an image of
    /// `cols` × `rows * 2` pixels, one pixel for each half of a cell.
    pub fn blocks(&mut self, key: &str, cols: u16, rows: u16) -> Option<Arc<RgbaImage>> {
        let Some(State::Ready(r)) = self.states.get_mut(key) else { return None };
        if let Some(b) = r.blocks.get(&(cols, rows)) {
            return Some(b.clone());
        }
        let small = image::imageops::resize(&*r.image, cols.max(1) as u32, (rows.max(1) * 2) as u32, image::imageops::FilterType::Triangle);
        let small = Arc::new(small);
        r.blocks.insert((cols, rows), small.clone());
        Some(small)
    }

    /// Write this frame's pictures to the outer terminal, after the frame's
    /// text: delete last frame's placements and place this frame's (kitty),
    /// or send the cut-outs again (iTerm2). Nothing is written when nothing
    /// moved. Returns true when iTerm2 needs the screen cleared first,
    /// because its pictures live in the cells and the old ones would stay.
    pub fn emit(&mut self, graphics: crate::outer::Graphics, now: Vec<Placement>, out: &mut Vec<u8>) -> bool {
        use crate::outer::Graphics;
        if now == self.placed {
            return false;
        }
        match graphics {
            Graphics::Blocks => {}
            Graphics::Kitty => {
                for p in &self.placed {
                    if let Some(r) = self.ready(&p.key) {
                        let _ = write!(out, "\x1b_Ga=d,d=i,i={},q=2\x1b\\", r.kitty_id);
                    }
                }
                for (n, p) in now.iter().enumerate() {
                    let Some(State::Ready(r)) = self.states.get_mut(&p.key) else { continue };
                    if !r.sent {
                        kitty_send(out, r.kitty_id, &r.png);
                        r.sent = true;
                    }
                    let (w, h) = r.image.dimensions();
                    let per_row = h as f64 / p.rows_total.max(1) as f64;
                    let y = (p.from as f64 * per_row).round() as u32;
                    let ch = ((p.rows as f64 * per_row).round() as u32).clamp(1, h - y.min(h - 1));
                    // Saved and restored around it: the frame's own cursor
                    // must not move. C=1 keeps the cursor where it is, q=2
                    // keeps the terminal from answering on our stdin, and
                    // the z-index puts the picture below every cell with a
                    // background colour, so a tooltip or a menu — filled
                    // with the terminal's own background — covers it. Each
                    // placement has its own number: one picture can be in
                    // several places at once (the rail's project icons), and
                    // a second placement under the same number moves the
                    // first.
                    let _ = write!(
                        out,
                        "\x1b7\x1b[{};{}H\x1b_Ga=p,i={},p={},c={},r={},x=0,y={y},w={w},h={ch},C=1,z={},q=2\x1b\\\x1b8",
                        p.y + 1,
                        p.x + 1,
                        r.kitty_id,
                        n + 1,
                        p.cols,
                        p.rows,
                        p.z
                    );
                }
            }
            Graphics::Iterm => {
                let clear = !self.placed.is_empty();
                for p in &now {
                    let Some(State::Ready(r)) = self.states.get_mut(&p.key) else { continue };
                    let cut = r
                        .cuts
                        .entry((p.from, p.rows, p.rows_total))
                        .or_insert_with(|| Arc::new(iterm_cut(&r.image, p.from, p.rows, p.rows_total)))
                        .clone();
                    // `size=` is optional to iTerm2 but required by xterm.js's
                    // image addon, which drops a picture without it and says
                    // nothing (attache-web; measured 2026-12-01).
                    let _ = write!(
                        out,
                        "\x1b7\x1b[{};{}H\x1b]1337;File=inline=1;size={};width={};height={};preserveAspectRatio=0:{}\x07\x1b8",
                        p.y + 1,
                        p.x + 1,
                        base64_decoded_len(&cut),
                        p.cols,
                        p.rows,
                        cut
                    );
                }
                self.placed = now;
                return clear;
            }
        }
        self.placed = now;
        false
    }

    /// The screen was cleared — a resize does that, and clearing the screen
    /// takes every picture off it, in Ghostty its data too. Everything is
    /// sent and placed again on the next frame; without this the pictures
    /// vanished at the first resize and never came back, because nothing
    /// had moved as far as this list knew (reported 2026-11-29).
    pub fn screen_cleared(&mut self) {
        self.placed.clear();
        for state in self.states.values_mut() {
            if let State::Ready(r) = state {
                r.sent = false;
            }
        }
    }

    /// Every kitty placement off the screen, at exit.
    pub fn clear(&self, out: &mut Vec<u8>) {
        for p in &self.placed {
            if let Some(r) = self.ready(&p.key) {
                let _ = write!(out, "\x1b_Ga=d,d=I,i={},q=2\x1b\\", r.kitty_id);
            }
        }
    }
}

fn kitty_send(out: &mut Vec<u8>, id: u32, png: &[u8]) {
    let data = crate::outer::base64(png);
    let chunks: Vec<&[u8]> = data.as_bytes().chunks(4096).collect();
    for (i, chunk) in chunks.iter().enumerate() {
        let more = if i + 1 < chunks.len() { 1 } else { 0 };
        if i == 0 {
            let _ = write!(out, "\x1b_Ga=t,f=100,i={id},q=2,m={more};");
        } else {
            let _ = write!(out, "\x1b_Gm={more},q=2;");
        }
        out.extend_from_slice(chunk);
        out.extend_from_slice(b"\x1b\\");
    }
}

fn iterm_cut(image: &RgbaImage, from: u16, rows: u16, total: u16) -> String {
    let (w, h) = image.dimensions();
    let per_row = h as f64 / total.max(1) as f64;
    let y = ((from as f64 * per_row).round() as u32).min(h.saturating_sub(1));
    let ch = ((rows as f64 * per_row).round() as u32).clamp(1, h - y);
    let part = image::imageops::crop_imm(image, 0, y, w, ch).to_image();
    crate::outer::base64(&encode_png(&part))
}

/// The byte count a padded base64 string decodes to.
fn base64_decoded_len(b64: &str) -> usize {
    let pad = b64.bytes().rev().take_while(|&b| b == b'=').count();
    (b64.len() / 4 * 3).saturating_sub(pad)
}

fn encode_png(image: &RgbaImage) -> Vec<u8> {
    let mut png = Vec::new();
    let _ = image.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png);
    png
}

/// Read and decode one picture, scaled to fit `MAX_SIDE`. On a thread of
/// its own.
fn load(source: &Source, cli: Option<&Cli>) -> Result<(RgbaImage, Vec<u8>), String> {
    let bytes = match source {
        Source::File(path) => {
            let meta = std::fs::metadata(path).map_err(|e| format!("{e}"))?;
            if meta.len() > 40 * 1024 * 1024 {
                return Err("larger than 40 MB".into());
            }
            std::fs::read(path).map_err(|e| format!("{e}"))?
        }
        Source::Data(uri) => {
            let (head, data) = uri.split_once(',').ok_or("not a data address")?;
            if !head.ends_with(";base64") {
                return Err("not base64".into());
            }
            crate::outer::base64_decode(data).ok_or("not base64")?
        }
        Source::Web(url) => {
            let out = std::process::Command::new("/usr/bin/curl")
                .args(["-sfL", "--max-time", "20", "--max-filesize", "41943040", "--proto", "=http,https", "--", url])
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .output()
                .map_err(|e| format!("curl: {e}"))?;
            if !out.status.success() {
                return Err("could not be fetched".into());
            }
            out.stdout
        }
        Source::Mermaid { source, dark } => {
            let mut args = vec!["mermaid".to_string(), "--source".into(), crate::host::b64(source), "--inline".into()];
            if *dark {
                args.push("--dark".into());
            }
            let line = cli.ok_or("attache-host is not installed")?.output(&args).ok_or("attache-host did not answer")?;
            let o = crate::agents::object(line.lines().find(|l| l.contains("mermaid")).unwrap_or(""))
                .ok_or("attache-host did not answer")?;
            if o.get("mermaid").and_then(|v| v.as_bool()) != Some(true) {
                return Err(crate::agents::text(&o, "why"));
            }
            crate::outer::base64_decode(&crate::agents::text(&o, "png")).ok_or("not base64")?
        }
    };
    let decoded = image::load_from_memory(&bytes).map_err(|e| format!("{e}"))?;
    let decoded = if decoded.width().max(decoded.height()) > MAX_SIDE {
        decoded.resize(MAX_SIDE, MAX_SIDE, image::imageops::FilterType::Triangle)
    } else {
        decoded
    };
    let rgba = decoded.to_rgba8();
    let png = encode_png(&rgba);
    Ok((rgba, png))
}

/// How many cells a picture of `w` × `h` pixels takes in a column `width`
/// cells wide: its own size in cells, no wider than the column and no
/// taller than `MAX_ROWS`.
pub fn cells(w: u32, h: u32, width: u16, cell: (u16, u16)) -> (u16, u16) {
    let (cw, ch) = (cell.0.max(1) as f64, cell.1.max(1) as f64);
    let (w, h) = (w.max(1) as f64, h.max(1) as f64);
    let mut cols = (w / cw).ceil().min(width.max(1) as f64);
    let mut rows = (cols * cw * h / w / ch).ceil();
    if rows > MAX_ROWS as f64 {
        rows = MAX_ROWS as f64;
        cols = (rows * ch * w / h / cw).floor().max(1.0);
    }
    (cols as u16, rows.max(1.0) as u16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outer::Graphics;

    fn one() -> Images {
        let mut images = Images::default();
        let img = RgbaImage::from_pixel(40, 100, image::Rgba([1, 2, 3, 255]));
        let png = encode_png(&img);
        images.arrived("k".into(), Ok((img, png)));
        images
    }

    fn at(from: u16, rows: u16) -> Placement {
        Placement { key: "k".into(), x: 4, y: 2, cols: 5, rows, from, rows_total: 10, z: PAGE_Z }
    }

    #[test]
    fn base64_decoded_len_matches_the_bytes() {
        for n in 0..10usize {
            let bytes = vec![7u8; n];
            assert_eq!(base64_decoded_len(&crate::outer::base64(&bytes)), n, "length {n}");
        }
    }

    #[test]
    fn kitty_sends_once_and_places_only_the_visible_rows() {
        let mut images = one();
        let mut out = Vec::new();
        assert!(!images.emit(Graphics::Kitty, vec![at(0, 10)], &mut out));
        let first = String::from_utf8_lossy(&out).into_owned();
        assert!(first.contains("a=t,f=100,i=7001,q=2"));
        assert!(first.contains("\x1b[3;5H\x1b_Ga=p,i=7001,p=1,c=5,r=10,x=0,y=0,w=40,h=100,C=1,z=-1073741825,q=2"));
        // Nothing moved: nothing written.
        out.clear();
        images.emit(Graphics::Kitty, vec![at(0, 10)], &mut out);
        assert!(out.is_empty());
        // Scrolled so its top four rows are above the view: placed again,
        // cut, not sent again.
        images.emit(Graphics::Kitty, vec![at(4, 6)], &mut out);
        let moved = String::from_utf8_lossy(&out).into_owned();
        assert!(!moved.contains("a=t"));
        assert!(moved.starts_with("\x1b_Ga=d,d=i,i=7001,q=2"));
        assert!(moved.contains("r=6,x=0,y=40,w=40,h=60"));
    }

    #[test]
    fn a_picture_fits_the_column_and_the_row_limit() {
        assert_eq!(cells(320, 160, 100, (8, 16)), (40, 10));
        assert_eq!(cells(3200, 160, 100, (8, 16)), (100, 3));
        assert_eq!(cells(100, 2000, 100, (8, 16)), (2, MAX_ROWS));
    }
}
