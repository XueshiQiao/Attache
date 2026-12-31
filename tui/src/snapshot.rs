//! DESIGN STUDY: the frame as data, for pictures of the rail made with no
//! display. With `ATTACHE_TUI_SNAPSHOT=<dir>` every frame writes
//! `<dir>/frame.json` — each cell's text, colours and attributes, and every
//! picture placed with where it is — and each picture once as a PNG beside
//! it; with `ATTACHE_TUI_SNAPSHOT_ALL` too, each frame is kept as
//! `frame-<n>.json`. A renderer outside the program draws that with real fonts.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;

use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};
use serde_json::{Value, json};

use crate::chat::images::{Images, Placement};

pub fn dir() -> Option<PathBuf> {
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| std::env::var_os("ATTACHE_TUI_SNAPSHOT").map(PathBuf::from)).clone()
}

fn colour(c: Color) -> Value {
    let named = |n: usize| {
        let c = crate::embed::xterm_palette(n);
        json!([c.r, c.g, c.b])
    };
    match c {
        Color::Reset => Value::Null,
        Color::Rgb(r, g, b) => json!([r, g, b]),
        Color::Indexed(n) => named(n as usize),
        Color::Black => named(0),
        Color::Red => named(1),
        Color::Green => named(2),
        Color::Yellow => named(3),
        Color::Blue => named(4),
        Color::Magenta => named(5),
        Color::Cyan => named(6),
        Color::Gray => named(7),
        Color::DarkGray => named(8),
        Color::LightRed => named(9),
        Color::LightGreen => named(10),
        Color::LightYellow => named(11),
        Color::LightBlue => named(12),
        Color::LightMagenta => named(13),
        Color::LightCyan => named(14),
        Color::White => named(15),
    }
}

pub fn write(dir: &std::path::Path, buf: &Buffer, placed: &[Placement], images: &Images, fg: (u8, u8, u8), bg: (u8, u8, u8)) {
    let _ = std::fs::create_dir_all(dir);
    let area = buf.area;
    let mut cells = Vec::new();
    for y in area.y..area.bottom() {
        let mut row = Vec::new();
        for x in area.x..area.right() {
            let Some(cell) = buf.cell((x, y)) else { continue };
            let m = cell.modifier;
            row.push(json!([
                cell.symbol(),
                colour(cell.fg),
                colour(cell.bg),
                m.contains(Modifier::BOLD),
                m.contains(Modifier::DIM),
                m.contains(Modifier::ITALIC),
                m.contains(Modifier::UNDERLINED),
                m.contains(Modifier::REVERSED),
            ]));
        }
        cells.push(row);
    }
    let mut pictures = Vec::new();
    for p in placed {
        let Some(ready) = images.ready(&p.key) else { continue };
        let mut h = DefaultHasher::new();
        p.key.hash(&mut h);
        let file = format!("img-{:016x}.png", h.finish());
        let path = dir.join(&file);
        if !path.exists() {
            let _ = std::fs::write(&path, ready.png.as_slice());
        }
        pictures.push(json!({"file": file, "x": p.x, "y": p.y, "cols": p.cols, "rows": p.rows, "from": p.from, "total": p.rows_total, "z": p.z}));
    }
    let frame = json!({"cols": area.width, "rows": area.height, "fg": [fg.0, fg.1, fg.2], "bg": [bg.0, bg.1, bg.2], "cells": cells, "pictures": pictures});
    // Every frame, for a look at what is on the screen for only one of them.
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    if std::env::var_os("ATTACHE_TUI_SNAPSHOT_ALL").is_some() {
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let _ = std::fs::write(dir.join(format!("frame-{n:05}.json")), frame.to_string());
    }
    let tmp = dir.join("frame.json.tmp");
    if std::fs::write(&tmp, frame.to_string()).is_ok() {
        let _ = std::fs::rename(tmp, dir.join("frame.json"));
    }
}
