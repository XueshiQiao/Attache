//! The chat page on screen: a header naming the agent and what its status
//! line says, the conversation, the docks (a permission menu, a question,
//! a panel, the working line) and the composer. Each element's lines are
//! kept between frames and laid out again only when it, the width or the
//! guard's values changed.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};

use super::composer::Edit;
use super::markdown;
use super::rows::{self, Element, Fold, Row};
use super::text::{Ctx, Line, Paint, Run, Target, bold, hard_wrap, str_width, wrap};
use super::{Page, Transcript};
use crate::agents::Phase;
use crate::overlay::Menu;
use crate::{App, MenuFor, Overlay};

#[derive(Default)]
pub struct Cache {
    entries: HashMap<String, (u64, Vec<Line>)>,
}

const SHUT_LINES: usize = 12;

fn hash_of(el: &Element, width: usize, values: u64, dark: bool, open: &HashSet<String>) -> u64 {
    let mut h = DefaultHasher::new();
    el.hash(&mut h);
    // A row opened or shut is drawn again; a fold carries that itself.
    if let Element::Row(row) = el {
        let k = row.key();
        (open.contains(k), open.contains(&format!("{k}#result"))).hash(&mut h);
    }
    (width, values, dark).hash(&mut h);
    h.finish()
}

/// A line cut to `width` with an ellipsis.
fn cut(runs: Vec<Run>, width: usize) -> Vec<Run> {
    let mut out = Vec::new();
    let mut used = 0;
    let total: usize = runs.iter().map(Run::width).sum();
    if total <= width {
        return runs;
    }
    let room = width.saturating_sub(1);
    for run in runs {
        let mut text = String::new();
        for c in run.text.chars() {
            let w = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
            if used + w > room {
                break;
            }
            used += w;
            text.push(c);
        }
        let style = run.style;
        out.push(Run { text, ..run });
        if used >= room {
            out.push(Run::new("…", style));
            break;
        }
    }
    out
}

fn plain(text: &str, style: Style) -> Vec<Run> {
    vec![Run::new(text.to_string(), style)]
}

/// Preformatted text — a command, its output — as at most `max` lines
/// unless `open`, with a line to open or shut it when it is longer.
fn pre(text: &str, width: usize, style: Style, indent: &str, max: usize, open: bool, key: &str, g: &mut Ctx) -> Vec<Line> {
    let mut lines = Vec::new();
    let source: Vec<&str> = text.trim_end_matches('\n').split('\n').collect();
    let mut all = Vec::new();
    for src in &source {
        let runs = g.apply(plain(&src.replace('\t', "    "), style));
        for (i, piece) in hard_wrap(&runs, width.saturating_sub(str_width(indent))).into_iter().enumerate() {
            all.push((piece, (i > 0).then_some("")));
        }
    }
    let total = all.len();
    let shown = if open || total <= max + 2 { total } else { max };
    for (piece, join) in all.into_iter().take(shown) {
        let mut line = vec![Run::decor(indent, Style::new())];
        line.extend(piece);
        let mut line = Line::of(line);
        line.join = join;
        lines.push(line);
    }
    if total > shown {
        lines.push(Line::of(vec![
            Run::decor(indent, Style::new()),
            Run::decor(format!("▸ {} more lines", total - shown), Style::new().fg(g.paint.accent())).on(Target::Row(key.into())),
        ]));
    } else if open && total > max + 2 {
        lines.push(Line::of(vec![
            Run::decor(indent, Style::new()),
            Run::decor("▴ show less", Style::new().fg(g.paint.accent())).on(Target::Row(key.into())),
        ]));
    }
    lines
}

/// What the person said, on the right on a tint.
fn bubble(text: &str, width: usize, g: &mut Ctx, dim: bool, label: Option<&str>) -> Vec<Line> {
    let bg = g.paint.user_bg();
    let fg = if dim { Style::new().fg(g.paint.dim()).bg(bg) } else { Style::new().bg(bg) };
    let inner = (width * 4 / 5).clamp(8, width.saturating_sub(2).max(8));
    let runs = g.apply(plain(text.trim(), fg));
    let lines = wrap(&runs, inner, &[], &[]);
    let bw = lines.iter().map(Line::width).max().unwrap_or(0).max(1);
    let pad = width.saturating_sub(bw + 2);
    let mut out: Vec<Line> = lines
        .into_iter()
        .map(|l| {
            let mut runs = vec![Run::decor(" ".repeat(pad), Style::new()), Run::decor(" ", fg)];
            let w = l.width();
            let join = l.join;
            runs.extend(l.runs);
            runs.push(Run::decor(" ".repeat(bw - w.min(bw) + 1), fg));
            let mut line = Line::of(runs);
            line.join = join;
            line
        })
        .collect();
    if let Some(label) = label {
        let w = str_width(label);
        out.push(Line::of(vec![
            Run::decor(" ".repeat(width.saturating_sub(w)), Style::new()),
            Run::decor(label, Style::new().fg(g.paint.dim()).add_modifier(Modifier::ITALIC)),
        ]));
    }
    out
}

fn fold_line(f: &Fold, width: usize, g: &mut Ctx) -> Line {
    let dim = Style::new().fg(g.paint.dim());
    let mut parts = Vec::new();
    if f.thoughts > 0 {
        parts.push(if f.thoughts > 1 { format!("Thought {}×", f.thoughts) } else { "Thought".into() });
    }
    if f.steps > 0 {
        parts.push(format!("{} step{}", f.steps, if f.steps == 1 { "" } else { "s" }));
    }
    let mut runs = vec![Run::new(if f.open { "▾ " } else { "▸ " }, dim), Run::new(parts.join(" · "), dim)];
    if f.failed > 0 {
        runs.push(Run::new(" · ", dim));
        runs.push(Run::new(format!("{} failed", f.failed), Style::new().fg(g.paint.red())));
    }
    if f.live {
        runs.insert(0, Run::new("● ", Style::new().fg(g.paint.amber())));
        if let Some(now) = f.running.as_ref().or(f.progress.as_ref()) {
            runs.push(Run::new("  ", dim));
            runs.extend(g.apply(plain(now, Style::new().fg(g.paint.faint()))));
        }
    }
    let runs = cut(runs, width).into_iter().map(|r| r.on(Target::Fold(f.key.clone()))).collect();
    Line::of(runs)
}

fn tool_lines(row: &Row, width: usize, g: &mut Ctx, open: &HashSet<String>) -> Vec<Line> {
    let Row::Tool { key, name, summary, detail, result, error, diff } = row else { return Vec::new() };
    let is_open = open.contains(key);
    let (mark, color) = match (result, error) {
        (_, true) => ("✗", g.paint.red()),
        (Some(_), false) => ("✓", g.paint.green()),
        (None, false) => ("…", g.paint.amber()),
    };
    let mut head = vec![
        Run::new("  ", Style::new()),
        Run::new(mark, Style::new().fg(color)),
        Run::new(" ", Style::new()),
        Run::new(name.clone(), bold(Style::new().fg(g.paint.accent()))),
        Run::new("  ", Style::new()),
    ];
    head.extend(g.apply(plain(&summary.replace('\n', " "), Style::new().fg(g.paint.dim()))));
    let head = cut(head, width).into_iter().map(|r| r.on(Target::Row(key.clone()))).collect();
    let mut out = vec![Line::of(head)];
    if !is_open {
        return out;
    }
    let dim = Style::new().fg(g.paint.dim());
    if !detail.trim().is_empty() {
        out.extend(pre(detail, width, dim, "    ", 40, true, key, g));
    }
    for d in diff {
        let (style, mark) = match d.mark {
            '+' => (Style::new().bg(g.paint.added_bg()), "+"),
            '-' => (Style::new().bg(g.paint.removed_bg()), "-"),
            '…' => (dim, "…"),
            _ => (Style::new(), " "),
        };
        let runs = g.apply(plain(&format!("{mark} {}", d.text.replace('\t', "    ")), style));
        for piece in hard_wrap(&runs, width.saturating_sub(4)) {
            let mut line = vec![Run::decor("    ", Style::new())];
            line.extend(piece);
            out.push(Line::of(line).fill(width, style));
        }
    }
    if let Some(result) = result.as_ref().filter(|r| !r.trim().is_empty()) {
        let style = if *error { Style::new().fg(g.paint.red()) } else { Style::new().fg(g.paint.mix(0.75)) };
        out.extend(pre(result, width, style, "    ", 30, open.contains(&format!("{key}#result")), &format!("{key}#result"), g));
    }
    out
}

fn element_lines(el: &Element, width: usize, g: &mut Ctx, open: &HashSet<String>) -> Vec<Line> {
    match el {
        Element::Row(Row::User { text, queued, .. }) => bubble(text, width, g, false, queued.then_some("queued")),
        Element::Pending(p) => bubble(&p.text, width, g, true, Some(if p.unconfirmed { "not confirmed yet" } else { "sending…" })),
        Element::Row(Row::Agent { text, .. }) => markdown::render(text, width, Style::new(), g),
        Element::Row(Row::Narration { text, .. }) => {
            let bar = Style::new().fg(g.paint.faint());
            markdown::render(text, width.saturating_sub(2), Style::new(), g)
                .into_iter()
                .map(|l| {
                    let mut runs = vec![Run::decor("▎ ", bar)];
                    let join = l.join;
                    runs.extend(l.runs);
                    Line { join, ..Line::of(runs) }
                })
                .collect()
        }
        Element::Reply(row, fold) => {
            let mut lines = element_lines(&Element::Row(row.clone()), width, g, open);
            lines.push(fold_line(fold, width, g));
            lines
        }
        Element::Fold(fold) => vec![fold_line(fold, width, g)],
        Element::Row(Row::Thinking { key, text }) => {
            let bar = Style::new().fg(g.paint.faint());
            let body = Style::new().fg(g.paint.dim()).add_modifier(Modifier::ITALIC);
            let mut lines: Vec<Line> = markdown::render(text, width.saturating_sub(4), body, g)
                .into_iter()
                .map(|l| {
                    let mut runs = vec![Run::decor("  │ ", bar)];
                    let join = l.join;
                    runs.extend(l.runs);
                    Line { join, ..Line::of(runs) }
                })
                .collect();
            if !open.contains(key) && lines.len() > 6 {
                let more = lines.len() - 4;
                lines.truncate(4);
                lines.push(Line::of(vec![
                    Run::new("  │ ", bar),
                    Run::new(format!("▸ {more} more lines"), Style::new().fg(g.paint.accent())).on(Target::Row(key.clone())),
                ]));
            }
            lines
        }
        Element::Row(row @ Row::Tool { .. }) => tool_lines(row, width, g, open),
        Element::Row(Row::Output { key, text, error }) => {
            let card = Style::new().bg(g.paint.card());
            let style = if *error { card.fg(g.paint.red()) } else { card };
            pre(text, width, style, " ", SHUT_LINES, open.contains(key), key, g).into_iter().map(|l| l.fill(width, card)).collect()
        }
        Element::Row(Row::Note { text, .. }) => {
            let style = Style::new().fg(g.paint.dim()).add_modifier(Modifier::ITALIC);
            let t = format!("— {} —", text.trim());
            let pad = width.saturating_sub(str_width(&t)) / 2;
            vec![Line::of(vec![Run::decor(" ".repeat(pad), Style::new()), Run::new(t, style)])]
        }
    }
}

/// The (line, column) of the conversation under `at`, or None outside it;
/// `clamp` keeps a drag past the edges on the first or last line shown.
fn page_position(page: &Page, at: Position, clamp: bool) -> Option<(usize, u16)> {
    let (top, x, start, rows) = page.view?;
    if page.rendered.is_empty() || rows == 0 {
        return None;
    }
    let inside = at.y >= top && at.y < top + rows && at.x >= x;
    if !inside && !clamp {
        return None;
    }
    let row = at.y.clamp(top, top + rows - 1) - top;
    let line = (start + row as usize).min(page.rendered.len() - 1);
    let col = if at.y < top { 0 } else if at.y >= top + rows { u16::MAX - 1 } else { at.x.saturating_sub(x) };
    Some((line, col))
}

/// What Copy Message copies for a row: what was said, as it was written.
fn source_text(row: &Row) -> Option<String> {
    match row {
        Row::User { text, .. } | Row::Agent { text, .. } | Row::Narration { text, .. } | Row::Thinking { text, .. } => Some(text.clone()),
        Row::Output { text, .. } | Row::Note { text, .. } => Some(text.clone()),
        Row::Tool { name, summary, detail, result, .. } => {
            let mut t = format!("{name}  {summary}");
            if !detail.is_empty() {
                t.push_str(&format!("\n{detail}"));
            }
            if let Some(r) = result {
                t.push_str(&format!("\n{r}"));
            }
            Some(t)
        }
    }
}

/// The characters of a line with the column each starts at, and whether a
/// selection copies it.
fn cells_of(line: &Line) -> Vec<(char, u16, bool)> {
    let mut out = Vec::new();
    let mut col = 0u16;
    for run in &line.runs {
        for c in run.text.chars() {
            let w = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0) as u16;
            out.push((c, col, run.copy));
            col += w;
        }
    }
    out
}

/// The selected text: what was said, without the page's own decoration,
/// lines the column wrapped joined back the way they were written.
pub fn selected_text(lines: &[Line], sel: ((usize, u16), (usize, u16))) -> String {
    let ((l0, c0), (l1, c1)) = if sel.0 <= sel.1 { sel } else { (sel.1, sel.0) };
    let mut out = String::new();
    for abs in l0..=l1.min(lines.len().saturating_sub(1)) {
        let line = &lines[abs];
        let from = if abs == l0 { c0 } else { 0 };
        let to = if abs == l1 { c1 } else { u16::MAX };
        let piece: String = cells_of(line).into_iter().filter(|(_, col, copy)| *copy && *col >= from && *col <= to).map(|(c, _, _)| c).collect();
        if abs > l0 {
            match line.join {
                Some(j) => out.push_str(j),
                None => out.push('\n'),
            }
        }
        out.push_str(piece.trim_end());
    }
    out
}

/// The word under column `col`: a run of letters and digits, or of CJK.
fn word_at(line: &Line, col: u16) -> (u16, u16) {
    let cells = cells_of(line);
    let Some(i) = cells.iter().rposition(|(_, c, _)| *c <= col) else { return (col, col) };
    let kind = |ch: char| {
        if ch.is_whitespace() {
            0
        } else if unicode_width::UnicodeWidthChar::width(ch) == Some(2) {
            2
        } else if ch.is_alphanumeric() || ch == '_' || ch == '-' || ch == '.' || ch == '/' {
            1
        } else {
            3
        }
    };
    let k = kind(cells[i].0);
    let mut a = i;
    while a > 0 && kind(cells[a - 1].0) == k {
        a -= 1;
    }
    let mut b = i;
    while b + 1 < cells.len() && kind(cells[b + 1].0) == k {
        b += 1;
    }
    let end = cells[b].1 + unicode_width::UnicodeWidthChar::width(cells[b].0).unwrap_or(1).max(1) as u16 - 1;
    (cells[a].1, end)
}

/// Rows inside an open fold sit tight under it: no blank line before them.
/// Alt+Up and Alt+Down: put the previous or next of the person's own
/// messages at the top of the view, measured from the line at the top now.
/// Past the last one Down goes to the bottom, where the page follows new
/// rows again; before the first one Up goes to the top. A message that
/// starts inside the last screenful cannot reach the top, so it counts as
/// the bottom. True when Up ended at the top, where there may be earlier
/// messages to read.
fn jump_to_prompt(page: &mut Page, up: bool) -> bool {
    let Some((y, x, start, rows)) = page.view else { return false };
    let bottom = page.rendered.len().saturating_sub(rows as usize);
    let target = if up {
        page.prompts.iter().rev().copied().find(|&l| l < start).unwrap_or(0)
    } else {
        page.prompts.iter().copied().find(|&l| l > start && l < bottom).unwrap_or(bottom)
    };
    page.scroll = bottom.saturating_sub(target);
    // Two presses before the next frame start from where the first left.
    page.view = Some((y, x, target, rows));
    up && target == 0
}

fn tight(el: &Element) -> bool {
    matches!(el, Element::Row(Row::Tool { .. } | Row::Thinking { .. }))
}

/// A picture in half-block characters: the upper half of each cell is the
/// foreground, the lower half the background, so a cell holds two pixels.
/// Transparent pixels show the terminal's own background.
fn draw_blocks(buf: &mut Buffer, images: &mut super::images::Images, p: &super::images::Placement, paint: Paint) {
    let Some(small) = images.blocks(&p.key, p.cols, p.rows_total) else { return };
    let over = |px: &image::Rgba<u8>| {
        let a = px[3] as f64 / 255.0;
        let m = |c: u8, b: u8| (c as f64 * a + b as f64 * (1.0 - a)).round() as u8;
        paint.rgb(m(px[0], paint.bg.r), m(px[1], paint.bg.g), m(px[2], paint.bg.b))
    };
    for r in 0..p.rows {
        let py = (p.from + r) as u32 * 2;
        for c in 0..p.cols {
            let (top, bottom) = (small.get_pixel(c as u32, py), small.get_pixel(c as u32, py + 1));
            if let Some(cell) = buf.cell_mut((p.x + c, p.y + r)) {
                cell.set_symbol("▀").set_fg(over(top)).set_bg(over(bottom));
            }
        }
    }
}

/// Write one line at `y` from `x`, no further than `right`, and note where
/// each clickable run landed.
fn draw_line(buf: &mut Buffer, x: u16, y: u16, right: u16, line: &Line, hits: &mut Vec<(Rect, Target)>) {
    let mut at = x;
    for run in &line.runs {
        let start = at;
        crate::overlay::put(buf, &mut at, y, right, &run.text, run.style);
        if let Some(t) = &run.target {
            if at > start {
                hits.push((Rect { x: start, y, width: at - start, height: 1 }, t.clone()));
            }
        }
    }
}

fn card_line(runs: Vec<Run>, width: usize, card: Style) -> Line {
    let mut all = vec![Run::decor(" ", card)];
    all.extend(runs.into_iter().map(|r| Run { style: r.style.bg(card.bg.unwrap_or_default()), ..r }));
    Line::of(cut(all, width)).fill(width, card)
}

/// An answer row: its button, then a label that wraps under itself rather
/// than being cut — on a narrow screen the end of an answer is often the
/// part that matters ("…from this project").
fn option_lines(lead: Vec<Run>, body: Vec<Run>, width: usize, card: Style) -> Vec<Line> {
    let bg = card.bg.unwrap_or_default();
    let mut first = vec![Run::new(" ", card)];
    first.extend(lead.into_iter().map(|r| Run { style: r.style.bg(bg), ..r }));
    let indent: usize = first.iter().map(Run::width).sum();
    let rest = vec![Run::new(" ".repeat(indent), card)];
    let body: Vec<Run> = body.into_iter().map(|r| Run { style: r.style.bg(bg), ..r }).collect();
    wrap(&body, width, &first, &rest).into_iter().map(|l| l.fill(width, card)).collect()
}

fn wrapped_card(text: &str, width: usize, style: Style, card: Style, g: &mut Ctx) -> Vec<Line> {
    let runs = g.apply(plain(text, style.bg(card.bg.unwrap_or_default())));
    let lead = vec![Run::new(" ", card)];
    wrap(&runs, width.saturating_sub(1), &lead, &lead).into_iter().map(|l| l.fill(width, card)).collect()
}

/// The docks over the composer: whatever the agent's screen is asking.
fn dock_lines(page: &Page, width: usize, g: &mut Ctx) -> Vec<Line> {
    let card = Style::new().bg(g.paint.card());
    let dim = Style::new().fg(g.paint.dim());
    let accent = Style::new().fg(g.paint.accent());
    let mut out = Vec::new();
    let button = |label: &str, t: Target| Run::new(format!("[{label}]"), bold(accent)).on(t);
    if let Some(menu) = page.approval() {
        out.extend(wrapped_card(&menu.question, width, bold(Style::new().fg(g.paint.amber())), card, g));
        for s in menu.subject.iter().take(8) {
            out.push(card_line(g.apply(plain(&format!("  {s}"), dim)), width, card));
        }
        for o in &menu.options {
            let lead = vec![Run::new("  ", Style::new()), button(&o.number.to_string(), Target::Approve(o.number)), Run::new(" ", Style::new())];
            let mut runs: Vec<Run> = g.apply(plain(&o.label, Style::new())).into_iter().map(|r| r.on(Target::Approve(o.number))).collect();
            if o.risk.is_some() {
                let armed = page.armed.as_ref().is_some_and(|(_, n)| *n == o.number);
                runs.push(Run::new(if armed { "  ⚠ press again" } else { "  ⚠" }, Style::new().fg(g.paint.amber())));
            }
            out.extend(option_lines(lead, runs, width, card));
        }
        return out;
    }
    if let Some(q) = page.question() {
        if q.tabs.len() > 1 {
            let mut runs = Vec::new();
            for (title, answered) in &q.tabs {
                runs.push(Run::new(format!("{} {title}  ", if *answered { "☑" } else { "☐" }), dim));
            }
            out.push(card_line(runs, width, card));
        }
        if !q.header.is_empty() {
            out.push(card_line(plain(&q.header, bold(dim)), width, card));
        }
        out.extend(wrapped_card(&q.question, width, bold(Style::new().fg(g.paint.amber())), card, g));
        for (question, answer) in &q.answers {
            out.push(card_line(g.apply(plain(&format!("  {question} → {answer}"), dim)), width, card));
        }
        for o in &q.options {
            let target = Target::Choose(o.number);
            let mut lead = vec![Run::new("  ", Style::new()), button(&o.number.to_string(), target.clone()), Run::new(" ", Style::new())];
            if q.multi {
                lead.push(Run::new(if o.checked { "☑ " } else { "☐ " }, Style::new()));
            }
            let mut runs = Vec::new();
            let label_style = if o.typed { dim } else { Style::new() };
            runs.extend(g.apply(plain(&o.label, label_style)).into_iter().map(|r| r.on(target.clone())));
            if o.typed {
                runs.push(Run::new("  (type it in the terminal)", dim));
            } else if !o.description.is_empty() {
                runs.push(Run::new("  ", Style::new()));
                runs.extend(g.apply(plain(&o.description, dim)));
            }
            out.extend(option_lines(lead, runs, width, card));
        }
        if q.submit_row {
            out.push(card_line(vec![Run::new("  ", Style::new()), button("Enter: Submit", Target::Submit)], width, card));
        }
        return out;
    }
    if page.phase() == Some(Phase::NeedsYou) {
        out.push(card_line(
            plain("The agent is asking something this page does not read. Ctrl-] t shows the terminal.", Style::new().fg(g.paint.amber())),
            width,
            card,
        ));
        return out;
    }
    if let Some(panel) = page.panel() {
        for row in panel.iter().rev().take(10).collect::<Vec<_>>().into_iter().rev() {
            out.push(card_line(g.apply(plain(row, dim)), width, card));
        }
        let mut runs = vec![Run::new(" ", Style::new())];
        for (label, key) in [("↑", "Up"), ("↓", "Down"), ("←", "Left"), ("→", "Right"), ("Tab", "Tab"), ("Enter", "Enter"), ("Esc", "Escape")] {
            runs.push(button(label, Target::PanelKey(key)));
            runs.push(Run::new(" ", Style::new()));
        }
        out.push(card_line(runs, width, card));
        return out;
    }
    if let Some((verb, detail)) = page.activity() {
        let mut runs = vec![Run::new("✻ ", Style::new().fg(g.paint.amber())), Run::new(verb.clone(), bold(Style::new().fg(g.paint.amber())))];
        if let Some(d) = detail {
            runs.push(Run::new(format!("  {d}"), dim));
        }
        if page.can_stop() {
            let stop = " [Esc: Stop] ";
            let room = width.saturating_sub(str_width(stop) + 1);
            let mut line = cut(runs, room);
            let used: usize = line.iter().map(Run::width).sum::<usize>() + 1;
            line.push(Run::new(" ".repeat(room.saturating_sub(used - 1)), Style::new()));
            line.push(Run::new(stop, bold(accent)).on(Target::Stop));
            out.push(card_line(line, width, card));
        } else {
            out.push(card_line(cut(runs, width.saturating_sub(1)), width, card));
        }
    }
    // The plan, a step a row the way agy draws it, whole where agy cuts
    // each title to the pane.
    for (title, status) in page.working_plan() {
        let (glyph, mark, text) = match status.as_str() {
            "done" => ("✓", Style::new().fg(g.paint.green()), dim),
            "in_progress" => ("●", Style::new().fg(g.paint.amber()), bold(Style::new())),
            "failed" => ("✗", Style::new().fg(g.paint.red()), Style::new()),
            "skipped" => ("–", dim, dim),
            _ => ("○", dim, dim),
        };
        let mut runs = vec![Run::new(format!("  {glyph} "), mark)];
        runs.extend(g.apply(plain(title, text)));
        out.push(card_line(cut(runs, width.saturating_sub(1)), width, card));
    }
    out
}

impl App {
    pub fn paint(&self) -> Paint {
        Paint::new(self.outer.foreground, self.outer.background, self.outer.truecolor)
    }

    /// Draws the page for `pane` into `area`; the cursor, when the composer
    /// has the keyboard.
    pub fn draw_chat(&mut self, buf: &mut Buffer, area: Rect, pane: &str) -> Option<Position> {
        let paint = self.paint();
        let focused = self.focus == crate::Focus::Tmux && self.overlay.is_none() && !self.prefix_pending;
        let cell = self.cell_px;
        let cwd = self.current_window().map(|w| w.path.clone());
        let graphics = self.outer.graphics;
        let chat = &mut self.chat;
        chat.hits.clear();
        let mut hits = Vec::new();
        let Some(page) = chat.pages.get_mut(pane) else { return None };
        let mut g = Ctx::new(&chat.values, paint);
        g.images = Some(&chat.images);
        g.cwd = page.agent.as_ref().and_then(|a| a.cwd.clone()).or(cwd);
        g.cell = if cell.0 > 0 && cell.1 > 0 { cell } else { (8, 16) };
        g.blocks = graphics == crate::outer::Graphics::Blocks;
        let images_version = chat.images.version;
        let margin: u16 = if area.width >= 60 { 2 } else { 1 };
        let x = area.x + margin;
        let right = area.right().saturating_sub(margin);
        let width = right.saturating_sub(x) as usize;
        let dim = Style::new().fg(paint.dim());

        // The header: the agent and what its status line says, and the way
        // to its terminal.
        let mut head = Vec::new();
        let (dot, color) = match page.phase() {
            Some(Phase::NeedsYou) => ("● ", paint.amber()),
            Some(Phase::Working) => ("● ", paint.accent()),
            Some(Phase::Done) => ("● ", paint.green()),
            _ => ("○ ", paint.dim()),
        };
        head.push(Run::new(dot, Style::new().fg(color)));
        head.push(Run::new(page.agent.as_ref().map(|a| a.label().to_string()).unwrap_or_else(|| "Agent".into()), bold(Style::new())));
        let mut facts = Vec::new();
        if let Some(s) = &page.status {
            if let Some(m) = s.model.clone().or_else(|| page.agent.as_ref().and_then(|a| a.model.clone())) {
                facts.push(m);
            }
            if let Some(e) = &s.effort {
                facts.push(e.clone());
            }
            if let Some(c) = s.context_percent {
                facts.push(format!("context {c}%"));
            }
            if let Some(c) = s.cost_usd {
                facts.push(format!("${c:.2}"));
            }
            match s.cache_warm {
                Some(true) => facts.push("cache warm".into()),
                Some(false) => facts.push("cache cold".into()),
                None => {}
            }
        } else if let Some(m) = page.agent.as_ref().and_then(|a| a.model.clone()) {
            facts.push(m);
        }
        if !facts.is_empty() {
            head.push(Run::new(format!("  {}", facts.join(" · ")), dim));
        }
        let button = " Terminal ";
        let room = width.saturating_sub(str_width(button) + 1);
        let head = cut(head, room);
        // The status line goes under the composer, where a terminal
        // program keeps its own (the owner's call, 2026-11-29).
        let status_y = area.bottom().saturating_sub(1);
        draw_line(buf, x, status_y, right, &Line::of(head), &mut hits);
        let mut bx = right.saturating_sub(str_width(button) as u16);
        let start = bx;
        crate::overlay::put(buf, &mut bx, status_y, right, button, Style::new().fg(paint.accent()).bg(paint.card()));
        hits.push((Rect { x: start, y: status_y, width: bx - start, height: 1 }, Target::Terminal));

        // The composer, from the bottom up.
        let can_type = page.can_type();
        let inner_w = width.saturating_sub(4).max(4);
        let (lines, (crow, ccol)) = page.composer.layout(inner_w);
        let shown_rows = lines.len().clamp(1, 6);
        let box_h = shown_rows as u16 + 2;
        let box_top = status_y.saturating_sub(box_h);
        let border = Style::new().fg(if can_type && focused { paint.accent() } else { paint.faint() });
        let top_line = format!("╭{}╮", "─".repeat(width.saturating_sub(2)));
        let mut tx = x;
        crate::overlay::put(buf, &mut tx, box_top, right, &top_line, border);
        let first = crow.saturating_sub(shown_rows - 1).min(lines.len().saturating_sub(shown_rows));
        for r in 0..shown_rows {
            let y = box_top + 1 + r as u16;
            let mut lx = x;
            crate::overlay::put(buf, &mut lx, y, right, "│", border);
            let mut ex = right.saturating_sub(1);
            crate::overlay::put(buf, &mut ex, y, right, "│", border);
            let mut cx = x + 2;
            if page.composer.text.is_empty() && r == 0 {
                let hint = if can_type {
                    format!("Message {}…", page.agent.as_ref().map(|a| a.label()).unwrap_or("the agent"))
                } else if page.phase() == Some(Phase::NeedsYou) {
                    "Answer above first".into()
                } else if page.panel().is_some() {
                    "A panel is open over the agent's input box".into()
                } else {
                    "The agent is not there to take a message".into()
                };
                crate::overlay::put(buf, &mut cx, y, right.saturating_sub(2), &hint, Style::new().fg(paint.faint()));
            } else if let Some(text) = lines.get(first + r) {
                crate::overlay::put(buf, &mut cx, y, right.saturating_sub(2), text, Style::new());
            }
        }
        let bottom = box_top + box_h - 1;
        let mut bxx = x;
        crate::overlay::put(buf, &mut bxx, bottom, right, &format!("╰{}╯", "─".repeat(width.saturating_sub(2))), border);
        // Both keys together at the right of the bottom edge: the one that
        // sends, and just before it the one that does not.
        let hint = " Shift+Enter: new line · ";
        let send = "Enter: Send ";
        let mut sx = right.saturating_sub(str_width(send) as u16 + 2);
        let s0 = sx;
        let mut hx = s0.saturating_sub(str_width(hint) as u16).max(x + 2);
        crate::overlay::put(buf, &mut hx, bottom, s0, hint, Style::new().fg(paint.faint()));
        crate::overlay::put(buf, &mut sx, bottom, right, send, Style::new().fg(if can_type { paint.accent() } else { paint.faint() }));
        hits.push((Rect { x: s0, y: bottom, width: sx - s0, height: 1 }, Target::Send));
        let cursor = (can_type && focused)
            .then(|| Position { x: x + 2 + ccol as u16, y: box_top + 1 + (crow - first) as u16 })
            .filter(|p| p.x < right && p.y < bottom);

        // The docks and the notice above it.
        let mut dock = dock_lines(page, width, &mut g);
        if let Some(n) = &page.notice {
            let mut lines = wrap(&g.apply(plain(n, Style::new().fg(paint.amber()))), width, &[], &[]);
            lines.truncate(3);
            lines.extend(dock);
            dock = lines;
        }
        let top = area.y;
        let room = box_top.saturating_sub(top);
        dock.truncate((room / 2) as usize);
        let dock_top = box_top.saturating_sub(dock.len() as u16);
        for (i, line) in dock.iter().enumerate() {
            draw_line(buf, x, dock_top + i as u16, right, line, &mut hits);
        }

        // The conversation.
        let view_h = dock_top.saturating_sub(top) as usize;
        let working = page.phase() == Some(Phase::Working);
        let elements = rows::elements(&page.rows, &page.pending, working, &page.open);
        let mut all: Vec<Line> = Vec::new();
        if page.earlier {
            let text = if page.loading_earlier { "Reading earlier messages…" } else { "↑ Earlier messages" };
            let mut run = Run::new(text, Style::new().fg(paint.accent()));
            if !page.loading_earlier {
                run = run.on(Target::Earlier);
            }
            all.push(Line::of(vec![run]));
            all.push(Line::blank());
        }
        let mut seen = HashSet::new();
        // Which message each line belongs to, for Copy Message.
        let mut origins: Vec<Option<usize>> = vec![None; all.len()];
        let mut sources: Vec<String> = Vec::new();
        let mut prompts: Vec<usize> = Vec::new();
        for (i, el) in elements.iter().enumerate() {
            let key = el.key();
            seen.insert(key.clone());
            let h = hash_of(el, width, g.values.len() as u64 ^ (images_version << 20), paint.dark, &page.open);
            let lines = match page.cache.entries.get(&key) {
                Some((hh, lines)) if *hh == h => lines.clone(),
                _ => {
                    let lines = element_lines(el, width, &mut g, &page.open);
                    page.cache.entries.insert(key, (h, lines.clone()));
                    lines
                }
            };
            if i > 0 && !tight(el) {
                all.push(Line::blank());
                origins.push(None);
            }
            let source = match el {
                Element::Row(r) | Element::Reply(r, _) => source_text(r),
                Element::Pending(p) => Some(p.text.clone()),
                Element::Fold(_) => None,
            };
            // Copied with the real values, as the page shows them and as
            // every copy from a conversation does (the owner's choice).
            let origin = source.map(|t| {
                sources.push(super::text::reveal(&t, g.values));
                sources.len() - 1
            });
            if matches!(el, Element::Row(Row::User { .. }) | Element::Pending(_)) {
                prompts.push(all.len());
            }
            origins.extend(std::iter::repeat_n(origin, lines.len()));
            all.extend(lines);
        }
        page.cache.entries.retain(|k, _| seen.contains(k));
        if elements.is_empty() {
            let text = match page.transcript {
                Transcript::Loading => "Reading the conversation…",
                Transcript::Missing | Transcript::Live => "Nothing said yet. Type below, or Ctrl-] t for the terminal.",
            };
            all.push(Line::of(vec![Run::new(text, dim)]));
        }
        // Scrolled up, the view stays on what it showed while rows arrive.
        let total = all.len();
        if page.scroll > 0 && total > page.last_height {
            page.scroll += total - page.last_height;
        }
        page.last_height = total;
        page.scroll = page.scroll.min(total.saturating_sub(view_h));
        let start = total.saturating_sub(view_h + page.scroll);
        // Each picture's visible rows: where its top shows and how much of it.
        let mut placements: Vec<super::images::Placement> = Vec::new();
        let sel = page.selection.map(|(a, b)| if a <= b { (a, b) } else { (b, a) });
        let sel_bg = paint.selection();
        for (i, line) in all[start..(start + view_h).min(total)].iter().enumerate() {
            let y = top + i as u16;
            draw_line(buf, x, y, right, line, &mut hits);
            if let Some(((l0, c0), (l1, c1))) = sel {
                let abs = start + i;
                if abs >= l0 && abs <= l1 {
                    let lw = line.width().max(1) as u16;
                    let from = if abs == l0 { c0 } else { 0 };
                    let to = if abs == l1 { (c1 + 1).min(lw) } else { lw };
                    for cx in from..to {
                        if let Some(cell) = buf.cell_mut((x + cx, y)) {
                            cell.set_bg(sel_bg);
                        }
                    }
                }
            }
            if let Some(slot) = &line.image {
                match placements.last_mut() {
                    Some(p) if p.key == slot.key && p.from + p.rows == slot.row => p.rows += 1,
                    _ => placements.push(super::images::Placement {
                        key: slot.key.clone(),
                        x: x + slot.indent,
                        y,
                        cols: slot.cols,
                        rows: 1,
                        from: slot.row,
                        rows_total: slot.rows,
                    }),
                }
            }
        }
        // How far up, when not at the bottom.
        if page.scroll > 0 {
            let label = format!(" ↓ {} more ", page.scroll);
            let mut lx = right.saturating_sub(str_width(&label) as u16);
            let y = dock_top.saturating_sub(1);
            crate::overlay::put(buf, &mut lx, y, right, &label, Style::new().fg(paint.accent()).bg(paint.card()));
        }
        while origins.len() < all.len() {
            origins.push(None);
        }
        page.view = Some((top, x, start, view_h as u16));
        page.rendered = all;
        page.origins = origins;
        page.sources = sources;
        page.prompts = prompts;
        let wanted = g.wanted;
        let want_images = g.want_images;
        chat.hits = hits;
        chat.wanted = wanted;
        chat.want_images.extend(want_images);
        if graphics == crate::outer::Graphics::Blocks {
            for p in &placements {
                draw_blocks(buf, &mut chat.images, p, paint);
            }
        } else {
            chat.placements = placements;
        }
        cursor
    }

    pub fn chat_hit(&self, at: Position) -> Option<Target> {
        self.chat.hits.iter().rev().find(|(r, _)| r.contains(at)).map(|(_, t)| t.clone())
    }

    fn act(&mut self, pane: &str, target: Target) {
        match target {
            Target::Fold(key) | Target::Row(key) => {
                if let Some(page) = self.chat.pages.get_mut(pane) {
                    if !page.open.remove(&key) {
                        page.open.insert(key);
                    }
                }
            }
            Target::Link(url) => {
                let local = std::env::var_os("SSH_CONNECTION").is_none();
                let web = url.starts_with("https://") || url.starts_with("http://");
                if local && web {
                    let _ = std::process::Command::new("/usr/bin/open")
                        .arg(&url)
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .spawn()
                        .map(|mut c| std::thread::spawn(move || c.wait()));
                } else {
                    self.copy_to_clipboard(&url);
                    self.status = Some(("Link copied".into(), false));
                }
            }
            Target::Copy(text) => {
                self.copy_to_clipboard(&text);
                self.status = Some(("Copied".into(), false));
            }
            Target::OpenFile(path) => {
                if std::env::var_os("SSH_CONNECTION").is_none() {
                    let _ = std::process::Command::new("/usr/bin/open")
                        .arg("--")
                        .arg(&path)
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .spawn()
                        .map(|mut c| std::thread::spawn(move || c.wait()));
                } else {
                    self.copy_to_clipboard(&path);
                    self.status = Some(("Path copied".into(), false));
                }
            }
            Target::Guard(token) => {
                if let Some(value) = self.chat.values.get(&token).cloned() {
                    self.copy_to_clipboard(&value);
                    self.status = Some(("Copied the real value".into(), false));
                }
            }
            Target::Earlier => self.load_earlier(pane),
            Target::Terminal => {
                if let Some(w) = self.current_window().map(|w| w.id.clone()) {
                    self.toggle_chat(&w);
                }
            }
            Target::Stop => self.interrupt(pane),
            Target::Approve(n) => self.answer(pane, n),
            Target::Choose(n) => self.choose(pane, Some(n)),
            Target::Submit => self.choose(pane, None),
            Target::PanelKey(k) => self.panel_key(pane, k),
            Target::Send => self.send_message(pane),
        }
    }

    pub fn chat_mouse(&mut self, pane: &str, mouse: MouseEvent, area: Rect) {
        let at = Position { x: mouse.column, y: mouse.row };
        match mouse.kind {
            MouseEventKind::ScrollUp => {
                if let Some(page) = self.chat.pages.get_mut(pane) {
                    page.scroll += 3;
                    let at_top = page.scroll + 3 >= page.last_height.saturating_sub(area.height as usize / 2);
                    if at_top && page.earlier {
                        self.load_earlier(pane);
                    }
                }
            }
            MouseEventKind::ScrollDown => {
                if let Some(page) = self.chat.pages.get_mut(pane) {
                    page.scroll = page.scroll.saturating_sub(3);
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(page) = self.chat.pages.get_mut(pane) {
                    page.notice = None;
                }
                if let Some(target) = self.chat_hit(at) {
                    if let Some(page) = self.chat.pages.get_mut(pane) {
                        page.selection = None;
                    }
                    return self.act(pane, target);
                }
                let Some(page) = self.chat.pages.get_mut(pane) else { return };
                let Some(pos) = page_position(page, at, false) else {
                    page.selection = None;
                    return;
                };
                // Clicks in a row on the same place: one starts a selection,
                // two take the word, three the whole line as it was written.
                let count = match page.last_press {
                    Some((when, was, n)) if was == pos && when.elapsed() < std::time::Duration::from_millis(400) => n % 3 + 1,
                    _ => 1,
                };
                page.last_press = Some((std::time::Instant::now(), pos, count));
                match count {
                    1 => {
                        page.selection = Some((pos, pos));
                        page.selecting = true;
                    }
                    2 => {
                        let (a, b) = page.rendered.get(pos.0).map(|l| word_at(l, pos.1)).unwrap_or((pos.1, pos.1));
                        page.selection = Some(((pos.0, a), (pos.0, b)));
                        page.selecting = false;
                        self.copy_selection(pane);
                    }
                    _ => {
                        let mut first = pos.0;
                        while first > 0 && page.rendered.get(first).is_some_and(|l| l.join.is_some()) {
                            first -= 1;
                        }
                        let mut last = pos.0;
                        while page.rendered.get(last + 1).is_some_and(|l| l.join.is_some()) {
                            last += 1;
                        }
                        page.selection = Some(((first, 0), (last, u16::MAX - 1)));
                        page.selecting = false;
                        self.copy_selection(pane);
                    }
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let Some(page) = self.chat.pages.get_mut(pane) else { return };
                if !page.selecting {
                    return;
                }
                // Past the top or the bottom, the page scrolls under the
                // selection, a line per movement.
                if let Some((top, _, _, rows)) = page.view {
                    if at.y < top {
                        page.scroll += 1;
                    } else if at.y >= top + rows {
                        page.scroll = page.scroll.saturating_sub(1);
                    }
                }
                if let (Some(pos), Some((anchor, _))) = (page_position(page, at, true), page.selection) {
                    page.selection = Some((anchor, pos));
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let Some(page) = self.chat.pages.get_mut(pane) else { return };
                if !page.selecting {
                    return;
                }
                page.selecting = false;
                match page.selection {
                    Some((a, b)) if a != b => self.copy_selection(pane),
                    _ => page.selection = None,
                }
            }
            MouseEventKind::Down(MouseButton::Right) => {
                let Some(w) = self.current_window() else { return };
                let (session, window) = (w.session.clone(), w.id.clone());
                let (selected, message) = match self.chat.pages.get(pane) {
                    Some(page) => {
                        let message = page_position(page, at, false)
                            .and_then(|(line, _)| page.origins.get(line).copied().flatten())
                            .and_then(|i| page.sources.get(i).cloned());
                        (page.selection.is_some_and(|(a, b)| a != b), message)
                    }
                    None => (false, None),
                };
                let target = MenuFor::Chat { session, window, pane: pane.to_string(), selected, message };
                self.reload_projects();
                self.overlay = Some(Overlay::Menu(Menu::new(at), target, Some(at)));
            }
            _ => {}
        }
    }

    /// Copies the selection to the clipboard (OSC 52, which reaches the
    /// machine the terminal is on, over ssh too) and says how much.
    pub fn copy_selection(&mut self, pane: &str) {
        let Some(page) = self.chat.pages.get(pane) else { return };
        let Some(sel) = page.selection else { return };
        let text = selected_text(&page.rendered, sel);
        if text.is_empty() {
            return;
        }
        let n = text.chars().count();
        self.copy_to_clipboard(&text);
        self.status = Some((format!("Copied {n} character{}", if n == 1 { "" } else { "s" }), false));
    }

    /// A key while the page has the keyboard. Every key that could reach
    /// the agent names the screen it is for; the rest edit the draft.
    pub fn chat_key(&mut self, pane: &str, key: &KeyEvent) {
        let Some(page) = self.chat.pages.get_mut(pane) else { return };
        page.notice = None;
        if key.code != KeyCode::Esc {
            page.esc_armed = false;
        }
        // With text selected, Ctrl+C copies it (the draft is not cleared);
        // any other key lets the selection go.
        if page.selection.is_some_and(|(a, b)| a != b) {
            let ctrl_c = key.code == KeyCode::Char('c') && key.modifiers.contains(ratatui::crossterm::event::KeyModifiers::CONTROL);
            if ctrl_c {
                return self.copy_selection(pane);
            }
            page.selection = None;
        }
        let page_h = 10;
        let alt = key.modifiers.contains(ratatui::crossterm::event::KeyModifiers::ALT);
        match key.code {
            KeyCode::Up | KeyCode::Down if alt => {
                let top = jump_to_prompt(page, key.code == KeyCode::Up);
                if top && page.earlier {
                    self.load_earlier(pane);
                }
                return;
            }
            KeyCode::PageUp => {
                page.scroll += page_h;
                return;
            }
            KeyCode::PageDown => {
                page.scroll = page.scroll.saturating_sub(page_h);
                return;
            }
            _ => {}
        }
        if page.approval().is_some() {
            if let KeyCode::Char(d @ '1'..='8') = key.code {
                return self.answer(pane, d as u32 - '0' as u32);
            }
            return;
        }
        if page.question().is_some() {
            match key.code {
                KeyCode::Char(d @ '1'..='9') => return self.choose(pane, Some(d as u32 - '0' as u32)),
                KeyCode::Enter => return self.choose(pane, None),
                _ => return,
            }
        }
        if page.panel().is_some() {
            let k = match key.code {
                KeyCode::Up => "Up",
                KeyCode::Down => "Down",
                KeyCode::Left => "Left",
                KeyCode::Right => "Right",
                KeyCode::Tab => "Tab",
                KeyCode::Enter => "Enter",
                KeyCode::Esc => "Escape",
                _ => return,
            };
            return self.panel_key(pane, k);
        }
        if key.code == KeyCode::Esc {
            // While the agent works, Esc stops the turn and never counts
            // toward clearing: two Escs meant as "stop" must not also wipe
            // the draft. On an idle page Esc is the draft's alone — none
            // reaches the agent, where two on the idle prompt open the
            // rewind menu.
            if page.can_stop() {
                page.esc_armed = false;
                return self.interrupt(pane);
            }
            if page.composer.text.is_empty() {
                page.esc_armed = false;
            } else if page.esc_armed {
                page.esc_armed = false;
                page.composer.clear();
            } else {
                page.esc_armed = true;
                page.notice = Some("Press Esc again to clear the draft".into());
            }
            return;
        }
        if let Edit::Send = page.composer.on_key(key) {
            self.send_message(pane);
        }
    }

    pub fn chat_paste(&mut self, pane: &str, text: &str) {
        if let Some(page) = self.chat.pages.get_mut(pane) {
            page.composer.insert(text);
        }
    }

    pub fn chat_tooltip(&self, at: Position) -> Vec<(String, Style)> {
        match self.chat_hit(at) {
            Some(Target::Guard(token)) => vec![
                (format!("The model saw {token}"), Style::new()),
                ("Click to copy the real value".into(), Style::new().fg(self.paint().dim())),
            ],
            Some(Target::Terminal) => vec![("Show this window's terminal (Ctrl-] t)".into(), Style::new())],
            Some(Target::Link(url)) => vec![(url, Style::new())],
            Some(Target::OpenFile(path)) => vec![(path, Style::new()), ("Click to open it".into(), Style::new().fg(self.paint().dim()))],
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 100-line conversation shown 20 rows at a time, with the person's
    /// messages starting at lines 10, 40 and 90 — the last inside the final
    /// screenful, so it can never reach the top.
    fn page() -> Page {
        let mut page = Page::new("%1".into(), None);
        page.rendered = vec![Line::blank(); 100];
        page.prompts = vec![10, 40, 90];
        page.view = Some((0, 0, 80, 20));
        page
    }

    fn top(page: &Page) -> usize {
        page.view.unwrap().2
    }

    #[test]
    fn alt_down_steps_through_the_prompts_then_lands_on_the_bottom() {
        let mut p = page();
        p.view = Some((0, 0, 0, 20));
        jump_to_prompt(&mut p, false);
        assert_eq!((top(&p), p.scroll), (10, 70));
        jump_to_prompt(&mut p, false);
        assert_eq!((top(&p), p.scroll), (40, 40));
        jump_to_prompt(&mut p, false);
        assert_eq!((top(&p), p.scroll), (80, 0));
        jump_to_prompt(&mut p, false);
        assert_eq!((top(&p), p.scroll), (80, 0));
    }

    #[test]
    fn alt_up_from_the_bottom_steps_back_and_ends_at_the_top() {
        let mut p = page();
        assert!(!jump_to_prompt(&mut p, true));
        assert_eq!((top(&p), p.scroll), (40, 40));
        assert!(!jump_to_prompt(&mut p, true));
        assert_eq!(top(&p), 10);
        assert!(jump_to_prompt(&mut p, true));
        assert_eq!((top(&p), p.scroll), (0, 80));
    }

    #[test]
    fn a_prompt_already_at_the_top_is_passed_over() {
        let mut p = page();
        p.view = Some((0, 0, 40, 20));
        jump_to_prompt(&mut p, true);
        assert_eq!(top(&p), 10);
    }
}
