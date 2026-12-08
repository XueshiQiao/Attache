//! What a window whose folder has no icon chosen gets on the rail: a
//! rounded tile in a pale shade of a hue worked out from the name, with the
//! repository's first letter centred on it in a deep shade of the same hue
//! — on a dark scheme a dark shade with a light letter — and a folder on a
//! neutral tile for a folder in no repository. The owner chose this from
//! two candidates tried live on the rail (2026-12-08); before it, the
//! initials were written in cells over a tile, which can only sit on the
//! tile's top or bottom row and so were never centred, and a folder in no
//! repository got an empty outline.
//!
//! The letter is drawn into the picture, so it needs a font: the system's
//! own, read once by a thread at start (`warm`) — nothing ships one. Where
//! none is found the rail draws the old cells; where the font has no glyph
//! for the letter (a name that starts in Chinese), the tile has no letter.

use std::sync::OnceLock;

use ab_glyph::{Font, FontVec, PxScale, VariableFont, point};
use image::RgbaImage;

/// What every one of these pictures' keys starts with.
pub const PREFIX: &str = "avatar:";

static FONT: OnceLock<Option<FontVec>> = OnceLock::new();

/// Read the font on a thread of its own, once, and say so when it is in:
/// the main thread never waits on the disk (`~/AGENTS.md` §12), it draws
/// today's picture until the font is there.
pub fn warm(then: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        FONT.get_or_init(load_font);
        then();
    });
}

/// The font is in (or known to be missing), so a picture can be made.
pub fn ready() -> bool {
    FONT.get().is_some()
}

fn load_font() -> Option<FontVec> {
    // SF Rounded is a variable font whose default is Regular; bold is asked
    // for by its weight axis. The others are fixed bold faces.
    const CANDIDATES: [&str; 3] = [
        "/System/Library/Fonts/SFNSRounded.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
    ];
    for path in CANDIDATES {
        let Ok(bytes) = std::fs::read(path) else { continue };
        let Ok(mut font) = FontVec::try_from_vec(bytes) else { continue };
        font.set_variation(b"wght", 700.0);
        return Some(font);
    }
    None
}

/// A name's hue, by the same hash `rail::picture_colour` uses, from a set
/// that reads well as a pale ground under a deep letter.
fn hue(name: &str) -> f32 {
    const HUES: [f32; 10] = [212.0, 262.0, 330.0, 18.0, 38.0, 150.0, 178.0, 196.0, 286.0, 0.0];
    let hash = name.to_lowercase().bytes().fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
    HUES[hash as usize % HUES.len()]
}

/// The key of the picture for a window: the scheme's darkness, the hue
/// (none for a folder in no repository) and the letter, as its code point —
/// a key never carries the name's own text.
pub fn key(dark: bool, name: &str, letter: Option<char>, cols: u16, rows: u16) -> String {
    let (h, c) = match letter {
        Some(c) => (hue(name) as u32, c as u32),
        None => (999, 0),
    };
    format!("{PREFIX}{}:{h}:{c}:{cols}:{rows}", dark as u8)
}

fn hsl(h: f32, s: f32, l: f32) -> [f32; 3] {
    let a = s * l.min(1.0 - l);
    let f = |n: f32| {
        let k = (n + h / 30.0) % 12.0;
        l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    [f(0.0), f(8.0), f(4.0)]
}

/// The picture a key names, `w` by `h` pixels: a rounded tile in an app
/// icon's proportions (824 of 1024), centred, and the letter or the
/// folder on it.
pub fn image(key: &str, w: u32, h: u32) -> Option<RgbaImage> {
    let f: Vec<&str> = key.strip_prefix(PREFIX)?.split(':').collect();
    let [dark, hue, letter, _, _] = f[..] else { return None };
    let (dark, hue, letter): (bool, u32, u32) = (dark == "1", hue.parse().ok()?, letter.parse().ok()?);
    let folder = hue == 999;
    let hue = hue as f32;
    // The tile's colour and the ink; a folder's are a warm grey.
    let (ground, ink) = match (folder, dark) {
        (false, false) => (hsl(hue, 0.70, 0.90), hsl(hue, 0.55, 0.38)),
        (true, false) => (hsl(40.0, 0.18, 0.88), hsl(40.0, 0.10, 0.50)),
        (false, true) => (hsl(hue, 0.30, 0.24), hsl(hue, 0.70, 0.75)),
        (true, true) => (hsl(40.0, 0.06, 0.26), hsl(40.0, 0.08, 0.62)),
    };
    let side = w.min(h) as f32 * 0.805;
    let (x0, y0) = ((w as f32 - side) / 2.0, (h as f32 - side) / 2.0);
    let radius = side * 0.225;
    // A box's signed distance, in pixels.
    let sd_box = |px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32| {
        let qx = (px - cx).abs() - (hx - r);
        let qy = (py - cy).abs() - (hy - r);
        (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r
    };
    let (cx, cy) = (x0 + side / 2.0, y0 + side / 2.0);

    // The mark's coverage, pixel by pixel.
    let mut mark = vec![0f32; (w * h) as usize];
    if folder {
        // A folder: a body and the tab on its upper left.
        let u = side / 24.0;
        for y in 0..h {
            for x in 0..w {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let body = sd_box(px, py, cx, cy + 1.2 * u, 7.6 * u, 5.4 * u, 1.6 * u);
                let tab = sd_box(px, py, cx - 3.6 * u, cy - 4.4 * u, 4.0 * u, 1.6 * u, 1.2 * u);
                mark[(y * w + x) as usize] = (0.5 - body.min(tab)).clamp(0.0, 1.0);
            }
        }
    } else if let (Some(Some(font)), Some(c)) = (FONT.get(), char::from_u32(letter)) {
        let id = font.glyph_id(c);
        if id.0 != 0 {
            // Measured at one size, then drawn at the size that makes the
            // letter 46% of the tile tall (and no wider than 62%).
            let probe = 100.0;
            if let Some(o) = font.outline_glyph(id.with_scale_and_position(PxScale::from(probe), point(0.0, 0.0))) {
                let b = o.px_bounds();
                let scale = (0.46 * side / b.height().max(1.0)).min(0.62 * side / b.width().max(1.0));
                let glyph = id.with_scale_and_position(PxScale::from(probe * scale), point(0.0, 0.0));
                if let Some(o) = font.outline_glyph(glyph) {
                    let b = o.px_bounds();
                    let (ox, oy) = (cx - b.width() / 2.0, cy - b.height() / 2.0);
                    o.draw(|gx, gy, cover| {
                        let (x, y) = ((ox + gx as f32).round() as i64, (oy + gy as f32).round() as i64);
                        if x >= 0 && y >= 0 && (x as u32) < w && (y as u32) < h {
                            let at = (y as u32 * w + x as u32) as usize;
                            mark[at] = mark[at].max(cover.clamp(0.0, 1.0));
                        }
                    });
                }
            }
        }
    }

    Some(RgbaImage::from_fn(w, h, |x, y| {
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        let tile = (0.5 - sd_box(px, py, cx, cy, side / 2.0, side / 2.0, radius)).clamp(0.0, 1.0);
        let m = mark[(y * w + x) as usize];
        let channel = |i: usize| ((ground[i] + (ink[i] - ground[i]) * m) * 255.0).round() as u8;
        image::Rgba([channel(0), channel(1), channel(2), (tile * 255.0).round() as u8])
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tile_is_rounded_and_carries_its_letter_or_folder() {
        let _ = FONT.get_or_init(load_font);
        for dark in [false, true] {
            for (letter, name) in [(Some('F'), "FunnyDogHub"), (None, "Code")] {
                let img = image(&key(dark, name, letter, 4, 2), 80, 80).unwrap();
                // Corners are clear, the middle is solid.
                assert_eq!(img.get_pixel(0, 0)[3], 0);
                assert_eq!(img.get_pixel(40, 10)[3], 255);
                // Something other than the ground is drawn in the middle:
                // the letter, when a font was found, or the folder.
                let ground = *img.get_pixel(14, 40);
                let marked = (30..50).any(|x| (30..50).any(|y| {
                    let p = img.get_pixel(x, y);
                    (0..3).any(|i| (p[i] as i32 - ground[i] as i32).abs() > 60)
                }));
                if letter.is_none() || FONT.get().is_some_and(Option::is_some) {
                    assert!(marked, "dark {dark}, {name}: nothing drawn on the tile");
                }
            }
        }
    }

    #[test]
    fn keys_hold_no_text_of_the_name() {
        let k = key(true, "my:repo", Some('M'), 4, 2);
        assert_eq!(k.matches(':').count(), 5);
        assert!(!k.contains("repo"));
    }
}
