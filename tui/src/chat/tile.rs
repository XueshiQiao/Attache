//! A conversation in a tile of the grid (`grid.rs`): not the page made
//! small, but what tells one window from another at a glance — the last
//! thing the person asked, and the answer from its beginning. The owner's
//! choice on the real windows, 2026-12-30: nine tails of conversations say
//! nothing of what any of them is about.
//!
//! Frames, times, figures and Copy are left to the page itself, a double
//! click away. An agent at work, or waiting on the person, shows the end of
//! what it says instead: there the news is last.
//!
//! The last two rows are the draft's and the status line's whether or not
//! the tile has the keyboard. Without it they are blank, so giving a tile
//! the keyboard moves nothing on it — the owner's one objection to the
//! mockup, where the text jumped as the draft came in.

use std::collections::HashSet;

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};

use super::Transcript;
use super::rows::{self, Element, Row};
use super::text::{Ctx, Line, Run, Target, bold, str_width, wrap};
use super::view::{cut, dock_lines, draw_line, element_lines, fold_line, frames, hash_of, light_hover, paint_lines, plain, source_text, unix_now};
use crate::App;
use crate::agents::Phase;
use crate::overlay::put;

/// How many rows of the question are shown.
const QUESTION: usize = 2;
/// How far the draft grows, over the text above it.
const DRAFT: usize = 4;

impl App {
    /// `area` is the tile's text: under its heading, inside its margins,
    /// down to the row of its bottom edge. `on` is whether it has the
    /// keyboard. Returns where the cursor goes when it has.
    pub fn draw_tile_page(&mut self, buf: &mut Buffer, area: Rect, pane: &str, on: bool) -> Option<Position> {
        let paint = self.paint();
        let focused = on && self.focus == crate::Focus::Tmux && self.overlay.is_none() && !self.prefix_pending;
        let cell = self.cell_px;
        let cwd = self.page_window(pane).map(|w| w.path.clone());
        let graphics = self.outer.graphics;
        let chat = &mut self.chat;
        let here = &mut self.h.chat;
        let hover = chat.hover.clone();
        let page = here.pages.get_mut(pane)?;
        if area.height < 6 || area.width < 20 {
            return None;
        }
        let mut hits = Vec::new();
        let mut g = Ctx::new(&here.values, paint);
        g.images = Some(&chat.images);
        g.cwd = page.agent.as_ref().and_then(|a| a.cwd.clone()).or(cwd);
        g.cell = if cell.0 > 0 && cell.1 > 0 { cell } else { (8, 16) };
        g.blocks = graphics == crate::outer::Graphics::Blocks;
        let images_version = chat.images.version;
        let (x, right, width) = (area.x, area.right(), area.width as usize);
        let dim = Style::new().fg(paint.dim());
        let accent = Style::new().fg(paint.accent());
        let phase = page.phase();
        let working = phase == Some(Phase::Working);
        let status_y = area.bottom() - 1;
        let input_y = status_y - 1;

        // What it asks for, over the draft's row.
        let room = (input_y - area.y) as usize;
        let asking = page.approval().is_some() || page.question().is_some();
        if asking {
            page.tuner = None;
        }
        let most = if asking || page.tuner.is_some() { room.saturating_sub(3).max(room / 2) } else { room / 2 };
        let mut dock = Vec::new();
        if let Some(n) = &page.notice {
            dock = wrap(&g.apply(plain(n, Style::new().fg(paint.amber()))), width, &[], &[]);
            dock.truncate(3);
        }
        let instant = std::time::Instant::now();
        match &page.tuner {
            Some(t) => dock.extend(t.lines(width, most.saturating_sub(dock.len()), paint, instant)),
            None => dock.extend(dock_lines(page, width, &mut g, hover.as_ref(), false, "Stop")),
        }
        dock.truncate(most);
        let dock_top = input_y - dock.len() as u16;
        for (i, line) in dock.iter().enumerate() {
            let y = dock_top + i as u16;
            if asking {
                // The whole width of the tile, or what its edge leaves of it.
                let beside = if on { 1 } else { 2 };
                for cx in x.saturating_sub(beside)..right + beside {
                    if let Some(cell) = buf.cell_mut((cx, y)) {
                        cell.set_bg(paint.asking());
                    }
                }
            }
            draw_line(buf, x, y, right, line, &mut hits);
            if asking {
                for cx in x..right {
                    if let Some(cell) = buf.cell_mut((cx, y)).filter(|c| c.bg == paint.card()) {
                        cell.set_bg(paint.asking());
                    }
                }
            }
        }

        // The conversation: the last question, then the answer to it.
        let elements = rows::elements(&page.rows, &page.pending, working, &page.open);
        let asked = elements.iter().rposition(|e| matches!(e, Element::Row(Row::User { .. }) | Element::Pending(_)));
        let mut head: Vec<Line> = Vec::new();
        if let Some(i) = asked {
            let (text, style, note) = match &elements[i] {
                Element::Row(Row::User { text, .. }) => (text, accent, None),
                Element::Pending(p) => (&p.text, dim, Some(if p.unconfirmed { " not confirmed yet" } else { " sending…" })),
                _ => unreachable!("found as one of the two"),
            };
            let one = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let lead = [Run::decor("› ", bold(style))];
            let mut lines = wrap(&g.apply(plain(&one, style)), width, &lead, &[Run::decor("  ", style)]);
            if lines.len() > QUESTION {
                lines.truncate(QUESTION);
                if let Some(last) = lines.last_mut() {
                    // Said to go on, whether or not this row was full.
                    last.runs.push(Run::decor("……", style));
                    last.runs = cut(std::mem::take(&mut last.runs), width);
                }
            }
            if let (Some(note), Some(last)) = (note, lines.last_mut()) {
                last.runs.push(Run::decor(note, dim.add_modifier(Modifier::ITALIC)));
                last.runs = cut(std::mem::take(&mut last.runs), width);
            }
            head = lines;
        }
        let after = asked.map_or(0, |i| i + 1);
        let answer = elements[after..].iter().rev().find_map(|e| match e {
            Element::Row(r @ (Row::Agent { .. } | Row::Narration { .. })) | Element::Reply(r @ (Row::Agent { .. } | Row::Narration { .. }), _) => Some(r.clone()),
            _ => None,
        });
        let mut text: Vec<Line> = Vec::new();
        let mut source = None;
        let mut keep = HashSet::new();
        if let Some(row) = answer {
            source = source_text(&row).map(|t| super::text::reveal(&t, g.values));
            let el = Element::Row(row);
            let key = format!("tile:{}", el.key());
            let h = hash_of(&el, width, g.values.len() as u64 ^ (images_version << 20), paint.dark, &page.open);
            text = match page.cache.get(&key, h) {
                Some(lines) => lines,
                None => {
                    let lines = element_lines(&el, width, &mut g, &page.open);
                    page.cache.put(key.clone(), h, lines.clone());
                    lines
                }
            };
            keep.insert(key);
        }
        page.cache.keep(&keep);
        if head.is_empty() && text.is_empty() && !working {
            let words = match page.transcript {
                Transcript::Loading => "Reading the conversation…",
                _ => "Nothing said yet.",
            };
            text.push(Line::of(vec![Run::new(words, dim)]));
        }

        // At work: the step it is on, and its own line about itself.
        let mut live: Vec<Line> = Vec::new();
        if working {
            let step = elements[after..].iter().rev().find_map(|e| match e {
                Element::Fold(f) | Element::Reply(_, f) if f.live => Some(f),
                _ => None,
            });
            live.extend(step.map(|f| fold_line(f, width, &mut g)));
            let (_, footers, ticking) =
                frames(&elements, working, page.activity(), page.can_stop().then_some("Stop"), page.status.as_ref(), unix_now(), paint, g.values);
            chat.tick |= ticking;
            if let Some(f) = footers.into_values().find(|f| f.running) {
                let stop = f.stop.map(|s| vec![Run::decor(" · ", dim), Run::decor(s, bold(accent)).on(Target::Stop)]).unwrap_or_default();
                let mut said: Vec<Run> = f.took.iter().map(|(t, st)| Run::decor(t.clone(), *st)).collect();
                said.extend(f.live.iter().map(|t| Run::decor(format!(" · {t}"), dim)));
                let mut line = cut(said, width.saturating_sub(stop.iter().map(Run::width).sum()));
                line.extend(stop);
                live.push(Line::of(line));
            }
        }

        let gap = |lines: &Vec<Line>| usize::from(!lines.is_empty());
        let body = (dock_top - area.y) as usize - gap(&dock).min((dock_top - area.y) as usize);
        let (above, below) = (head.len() + gap(&head), live.len() + if text.is_empty() { 0 } else { gap(&live) });
        let h = body.saturating_sub(above + below);
        // Finished, an answer starts with its point. At work or waiting, what
        // was said last is why.
        let tail = working || phase == Some(Phase::NeedsYou);
        let of = (asked.map(|i| elements[i].key()).unwrap_or_default(), tail);
        if page.tile_of != of {
            page.tile_of = of;
            page.tile_scroll = 0;
        }
        page.tile_scroll = page.tile_scroll.min(text.len().saturating_sub(h));
        let from = if tail { text.len().saturating_sub(h + page.tile_scroll) } else { page.tile_scroll };
        let more = text.len().saturating_sub(from + h);
        let mut said: Vec<Line> = text.into_iter().skip(from).take(h).collect();
        if more > 0 {
            if let Some(last) = said.last_mut() {
                *last = Line::of(vec![Run::decor(format!("↓ {} more lines", more + 1), dim)]);
            }
        }
        let mut all = head;
        let mut origins: Vec<Option<usize>> = vec![None; all.len()];
        if !all.is_empty() {
            all.push(Line::blank());
            origins.push(None);
        }
        origins.extend(said.iter().map(|_| source.as_ref().map(|_| 0)));
        let spoke = !said.is_empty();
        all.extend(said);
        if spoke && !live.is_empty() {
            all.push(Line::blank());
        }
        all.extend(live);
        all.truncate(body);
        origins.resize(all.len(), None);

        let sel = page.selection.map(|(a, b)| if a <= b { (a, b) } else { (b, a) });
        let mut placements = Vec::new();
        paint_lines(buf, &all, 0, x, area.y, right, sel, paint.selection(), &mut hits, &mut placements);
        page.view = Some((area.y, x, 0, all.len() as u16));
        page.rendered = all;
        page.origins = origins;
        page.sources = source.into_iter().collect();
        page.prompts = Vec::new();

        // The draft, in the rows kept for it. Longer than one row it lies
        // over the text rather than pushing it up.
        let can_type = page.can_type();
        let mut cursor = None;
        page.composer_area = None;
        if on {
            let (lines, (row, col)) = page.composer.layout(width - 2);
            let shown = lines.len().clamp(1, DRAFT.min(room));
            let first = row.saturating_sub(shown - 1).min(lines.len().saturating_sub(shown));
            let top = status_y - shown as u16;
            for r in 0..shown {
                let y = top + r as u16;
                for cx in x.saturating_sub(1)..=right {
                    if let Some(cell) = buf.cell_mut((cx, y)) {
                        cell.reset();
                        cell.set_bg(paint.card());
                    }
                }
                let mut cx = x;
                let mark = Style::new().fg(if can_type { paint.accent() } else { paint.faint() });
                put(buf, &mut cx, y, right, if r == 0 { "› " } else { "  " }, bold(mark));
                let faint = Style::new().fg(paint.faint());
                if !page.composer.text.is_empty() {
                    put(buf, &mut cx, y, right, lines.get(first + r).map_or("", |l| l), Style::new());
                } else if let Some(offer) = page.suggestion() {
                    let take = "  Tab / → to use";
                    put(buf, &mut cx, y, right.saturating_sub(str_width(take) as u16), offer, faint.add_modifier(Modifier::ITALIC));
                    put(buf, &mut cx, y, right, take, faint);
                } else {
                    let name = page.agent.as_ref().map_or("the agent", |a| a.label());
                    let hint = match () {
                        _ if can_type => format!("Message {name}…"),
                        _ if phase == Some(Phase::NeedsYou) => "Answer above first".into(),
                        _ if page.panel().is_some() => "A panel is open over the agent's input box".into(),
                        _ => "The agent is not there to take a message".into(),
                    };
                    put(buf, &mut cx, y, right, &hint, faint);
                }
            }
            let text_area = Rect { x: x + 2, y: top, width: area.width - 2, height: shown as u16 };
            page.composer_area = Some((text_area, first));
            for (row, from, to) in page.composer.selected_cells() {
                let Some(r) = row.checked_sub(first).filter(|r| *r < shown) else { continue };
                for c in (from..to).filter(|c| (*c as u16) < text_area.width) {
                    if let Some(cell) = buf.cell_mut((text_area.x + c as u16, top + r as u16)) {
                        cell.set_bg(paint.selection());
                    }
                }
            }
            if can_type && focused {
                cursor = Some(Position { x: x + 2 + col as u16, y: top + (row - first) as u16 }).filter(|p| p.x <= right);
            }

            // The model, how full the context is and the cost, on the edge.
            let mut facts: Vec<Run> = Vec::new();
            let (model, effort) = page.model_now();
            if let Some(m) = &model {
                facts.extend(super::tuner::chip(m, effort.as_deref(), page.picked.as_ref().map(|p| p.at), paint, instant));
            }
            if let Some(s) = &page.status {
                let said = [s.context_percent.map(|c| format!("context {c}%")), s.cost_usd.map(|c| format!("${c:.2}"))];
                for t in said.into_iter().flatten() {
                    facts.push(Run::decor(format!("{}{t}", if facts.is_empty() { "" } else { " · " }), dim));
                }
            }
            if !facts.is_empty() {
                let mut line = vec![Run::decor(" ", dim)];
                line.extend(cut(facts, width.saturating_sub(2)));
                line.push(Run::decor(" ", dim));
                draw_line(buf, x, status_y, right, &Line::of(line), &mut hits);
            }
        } else if !page.composer.text.trim().is_empty() {
            // Not sent, and not forgotten: where it will be typed on.
            let one = page.composer.text.split_whitespace().collect::<Vec<_>>().join(" ");
            let line = Line::of(cut(vec![Run::decor("› ", dim), Run::decor(one, dim)], width));
            draw_line(buf, x, input_y, right, &line, &mut hits);
        }
        chat.moving |= page.animating(instant);

        light_hover(buf, &hits, hover.as_ref(), paint.hover());
        let (wanted, want_images) = (g.wanted, g.want_images);
        chat.hits.extend(hits);
        chat.wanted.extend(wanted);
        chat.want_images.extend(want_images);
        if graphics == crate::outer::Graphics::Blocks {
            for p in &placements {
                super::view::draw_blocks(buf, &mut chat.images, p, paint);
            }
        } else {
            chat.placements.extend(placements);
        }
        cursor
    }

    /// The wheel over a tile, or PageUp and PageDown on it: from the answer's
    /// beginning when it is finished, from its end while it is at work.
    pub fn scroll_tile(&mut self, pane: &str, up: bool, by: usize) {
        if let Some(page) = self.h.chat.pages.get_mut(pane) {
            page.selection = None;
            let away = up == page.tile_of.1;
            page.tile_scroll = if away { page.tile_scroll + by } else { page.tile_scroll.saturating_sub(by) };
        }
    }
}

/// Whether a colour is light enough for dark text.
pub fn is_light(colour: Color) -> bool {
    crate::rail::colour_rgb(colour).is_some_and(|(r, g, b)| r as u32 * 299 + g as u32 * 587 + b as u32 * 114 > 150_000)
}
