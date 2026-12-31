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

use super::{Page, Transcript};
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
    /// down to its last row. `on` is whether it has the
    /// keyboard. Returns where the cursor goes when it has.
    pub fn draw_tile_page(&mut self, buf: &mut Buffer, area: Rect, pane: &str, on: bool) -> Option<Position> {
        let paint = self.paint();
        let focused = on && self.focus == crate::Focus::Tmux && self.overlay.is_none() && !self.prefix_pending;
        let cell = self.cell_px;
        let cwd = self.page_window(pane).map(|w| w.path.clone());
        let graphics = self.outer.graphics;
        let chat = &mut self.chat;
        let here = &mut self.h.chat;
        let hover = chat.hover.clone().filter(|_| self.hover.is_some_and(|at| area.contains(at)));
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
        let status_y = area.bottom() - 1;
        let input_y = status_y - 1;

        // What it asks for, over the draft's row.
        let room = (input_y - area.y) as usize;
        let asking = page.approval().is_some() || page.question().is_some();
        if asking {
            page.close_cards();
        }
        let most = if asking || page.has_card() { room.saturating_sub(3).max(room / 2) } else { room / 2 };
        let mut dock = Vec::new();
        if let Some(n) = &page.notice {
            dock = wrap(&g.apply(plain(n, Style::new().fg(paint.amber()))), width, &[], &[]);
            dock.truncate(3);
        }
        let instant = std::time::Instant::now();
        let notice_rows = dock.len() as u16;
        match page.card_lines(width, most.saturating_sub(dock.len()), &mut g, instant) {
            Some(card_lines) => dock.extend(card_lines),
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

        let body = (dock_top - area.y) as usize - usize::from(!dock.is_empty()).min((dock_top - area.y) as usize);
        let told = tell(page, &mut g, width, body, false, page.can_stop().then_some("Stop"), images_version);
        chat.tick |= told.ticking;
        let (all, origins, source) = (told.lines, told.origins, told.source);

        let sel = page.selection.map(|(a, b)| if a <= b { (a, b) } else { (b, a) });
        let mut placements = Vec::new();
        paint_lines(buf, &all, 0, x, area.y, right, sel, paint.selection(), &mut hits, &mut placements);
        page.view = Some((area.y, x, 0, all.len() as u16));
        page.rendered = all;
        page.origins = origins;
        page.sources = source.into_iter().collect();
        page.fork_cuts = Vec::new();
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
                let mark = Style::new().fg(if can_type && !page.has_card() { paint.accent() } else { paint.faint() });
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
                        _ if page.is_asking() => "Answer above first".into(),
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
            if let Some(resume_card) = page.resume_card.as_ref().filter(|_| focused) {
                let caret_place = resume_card.caret_place(width);
                cursor = caret_place.map(|(caret_column, caret_row)| Position { x: x + caret_column, y: dock_top + notice_rows + caret_row });
            }

            // The model, how full the context is and the cost, under it.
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
                draw_line(buf, x, status_y, right, &Line::of(cut(facts, width)), &mut hits);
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

    /// A card beside the window that is open (`grid.rs`): `card` is all of it
    /// under its heading, `area` where its text goes. It writes nothing of what the page
    /// itself keeps — where it is scrolled, what is selected, where its lines
    /// are — since the same page may be drawn in the middle in this frame.
    ///
    /// What the window asks is answered on the card when all of it fits
    /// there, over the conversation if need be. When it does not, the card says so and a click opens the window:
    /// an answer is never offered with part of the question out of sight.
    pub fn draw_card_page(&mut self, buf: &mut Buffer, card: Rect, area: Rect, pane: &str, low: bool) {
        let paint = self.paint();
        let cell = self.cell_px;
        let cwd = self.page_window(pane).map(|w| w.path.clone());
        let graphics = self.outer.graphics;
        let hover = self.chat.hover.clone().filter(|_| self.hover.is_some_and(|at| card.contains(at)));
        let chat = &mut self.chat;
        let here = &mut self.h.chat;
        let Some(page) = here.pages.get_mut(pane) else { return };
        if area.height == 0 || area.width < 10 {
            return;
        }
        let mut hits = Vec::new();
        let mut g = Ctx::new(&here.values, paint);
        g.images = Some(&chat.images);
        g.cwd = page.agent.as_ref().and_then(|a| a.cwd.clone()).or(cwd);
        g.cell = if cell.0 > 0 && cell.1 > 0 { cell } else { (8, 16) };
        g.blocks = graphics == crate::outer::Graphics::Blocks;
        let (x, right, width, room) = (area.x, area.right(), area.width as usize, area.height as usize);

        let mut placements = Vec::new();
        let mut dock = Vec::new();
        if page.is_asking() {
            dock = dock_lines(page, width, &mut g, hover.as_ref(), false, "Stop");
            if dock.len() > card.height as usize {
                let (asks, about) = match (page.approval(), page.question()) {
                    // What it is and what it would run, on the one row.
                    (Some(a), _) => (a.question.as_str(), Some(a.subject.join(" · ")).filter(|s| !s.is_empty())),
                    (_, Some(q)) => (q.question.as_str(), None),
                    _ => ("Waiting for you", None),
                };
                let one = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
                let accent = Style::new().fg(paint.accent());
                dock = vec![Line::of(cut(g.apply(plain(&one(asks), bold(Style::new().fg(paint.amber())))), width))];
                dock.extend(about.map(|s| Line::of(cut(g.apply(plain(&format!("  {}", one(&s)), Style::new())), width))));
                dock.truncate(room.saturating_sub(1).max(1));
                if room > 1 {
                    dock.push(Line::of(vec![Run::decor("Click to answer", accent)]));
                }
            }
        }
        // Asking takes all of a low card, and of a whole one what it needs.
        let whole = !dock.is_empty() && (low || dock.len() + 2 > room);
        let body = if whole { 0 } else { room - dock.len() - usize::from(!dock.is_empty()) };
        if body > 0 {
            let told = tell(page, &mut g, width, body, low, None, chat.images.version);
            chat.tick |= told.ticking;
            // A click on a card opens it, whatever word it lands on.
            let mut elsewhere = Vec::new();
            paint_lines(buf, &told.lines, 0, x, area.y, right, None, paint.selection(), &mut elsewhere, &mut placements);
        }
        let rows = dock.len() as u16;
        let top = if whole { card.y + u16::from(rows < card.height && !low) } else { area.bottom() - rows };
        let ground = if whole { card } else { Rect { y: top, height: rows, ..card } };
        for y in ground.top()..ground.bottom() {
            for cx in ground.left()..ground.right() {
                if let Some(cell) = buf.cell_mut((cx, y)) {
                    cell.set_bg(paint.asking());
                }
            }
        }
        for (i, line) in dock.iter().enumerate() {
            let y = top + i as u16;
            draw_line(buf, x, y, right, line, &mut hits);
            for cx in x..right {
                if let Some(cell) = buf.cell_mut((cx, y)).filter(|c| c.bg == paint.card()) {
                    cell.set_bg(paint.asking());
                }
            }
        }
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
    }

    /// The wheel over a tile or a card, or PageUp and PageDown on it: from the answer's
    /// beginning when it is finished, from its end while it is at work.
    pub fn scroll_tile(&mut self, pane: &str, up: bool, by: usize) {
        let pointed_at = self.hover.and_then(|pointer_place| self.chat_hit(pointer_place));
        if self.scroll_card(pane, pointed_at.as_ref(), if up { -1 } else { 1 }) {
            return;
        }
        if let Some(page) = self.h.chat.pages.get_mut(pane) {
            page.selection = None;
            let away = up == page.tile_of.1;
            page.tile_scroll = if away { page.tile_scroll + by } else { page.tile_scroll.saturating_sub(by) };
        }
    }
}

/// What a window says at a glance, and what its page keeps of that.
#[derive(Default)]
struct Told {
    lines: Vec<Line>,
    origins: Vec<Option<usize>>,
    /// The answer as it was written, for Copy.
    source: Option<String>,
    /// A clock in it is running.
    ticking: bool,
}

/// `body` rows of it. `low`: for a card with only a few, one row of the
/// question and no blank ones. `stop`: the word that stops the agent, where
/// it can be clicked. The lines it wraps are kept apart from the
/// page's own (`Page::brief`): the window open in the middle has a card too,
/// and each would throw away what the other keeps, every frame.
fn tell(page: &mut Page, g: &mut Ctx, width: usize, body: usize, low: bool, stop: Option<&'static str>, images_version: u64) -> Told {
    // The conversation: the last question, then the answer to it.
    let paint = g.paint;
    let dim = Style::new().fg(paint.dim());
    let accent = Style::new().fg(paint.accent());
    let phase = page.phase();
    let working = phase == Some(Phase::Working);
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
        let most = if low { 1 } else { QUESTION };
        if lines.len() > most {
            lines.truncate(most);
            if let Some(last) = lines.last_mut() {
                // Said to go on, whether or not this row was full.
                last.runs = cut(std::mem::take(&mut last.runs), width - 1);
                if last.runs.last().is_none_or(|r| !r.text.ends_with('…')) {
                    last.runs.push(Run::decor("…", style));
                }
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
        text = match page.brief.get(&key, h) {
            Some(lines) => lines,
            None => {
                let lines = element_lines(&el, width, g, &page.open);
                page.brief.put(key.clone(), h, lines.clone());
                lines
            }
        };
        keep.insert(key);
    }
    page.brief.keep(&keep);
    if low {
        text.retain(|l| l.runs.iter().any(|r| !r.text.trim().is_empty()));
    }
    if head.is_empty() && text.is_empty() && !working {
        let words = match page.transcript {
            Transcript::Loading => "Reading the conversation…",
            _ => "Nothing said yet.",
        };
        text.push(Line::of(vec![Run::new(words, dim)]));
    }

    // At work: the step it is on, and its own line about itself — where
    // there is a row for it beside the question.
    let mut told = Told::default();
    let mut live: Vec<Line> = Vec::new();
    if working && body > 1 {
        let step = elements[after..].iter().rev().find_map(|e| match e {
            Element::Fold(f) | Element::Reply(_, f) if f.live => Some(f),
            _ => None,
        });
        if !low {
            live.extend(step.map(|f| fold_line(f, width, g)));
        }
        let (_, footers, ticking) =
            frames(&elements, working, page.activity(), stop, page.status.as_ref(), unix_now(), paint, g.values);
        told.ticking = ticking;
        if let Some(f) = footers.into_values().find(|f| f.running) {
            let stop = f.stop.map(|s| vec![Run::decor(" · ", dim), Run::decor(s, bold(accent)).on(Target::Stop)]).unwrap_or_default();
            let mut said: Vec<Run> = f.took.iter().map(|(t, st)| Run::decor(t.clone(), *st)).collect();
            said.extend(f.live.iter().map(|t| Run::decor(format!(" · {t}"), dim)));
            let mut line = cut(said, width.saturating_sub(stop.iter().map(Run::width).sum()));
            line.extend(stop);
            live.push(Line::of(line));
        }
    }

    let gap = |lines: &Vec<Line>| usize::from(!low && !lines.is_empty());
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
    if more > 0 && !low {
        if let Some(last) = said.last_mut() {
            *last = Line::of(vec![Run::decor(format!("↓ {} more lines", more + 1), dim)]);
        }
    }
    let mut all = head;
    let mut origins: Vec<Option<usize>> = vec![None; all.len()];
    if !low && !all.is_empty() {
        all.push(Line::blank());
        origins.push(None);
    }
    origins.extend(said.iter().map(|_| source.as_ref().map(|_| 0)));
    let spoke = !said.is_empty();
    all.extend(said);
    if !low && spoke && !live.is_empty() {
        all.push(Line::blank());
    }
    all.extend(live);
    all.truncate(body);
    origins.resize(all.len(), None);
    told.lines = all;
    told.origins = origins;
    told.source = source;
    told
}

/// Whether a colour is light enough for dark text.
pub fn is_light(colour: Color) -> bool {
    crate::rail::colour_rgb(colour).is_some_and(|(r, g, b)| r as u32 * 299 + g as u32 * 587 + b as u32 * 114 > 150_000)
}
