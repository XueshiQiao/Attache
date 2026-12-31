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

impl Cache {
    /// The lines kept under `key`, when they were made from the same thing.
    pub(super) fn get(&self, key: &str, hash: u64) -> Option<Vec<Line>> {
        self.entries.get(key).filter(|(h, _)| *h == hash).map(|(_, lines)| lines.clone())
    }
    pub(super) fn put(&mut self, key: String, hash: u64, lines: Vec<Line>) {
        self.entries.insert(key, (hash, lines));
    }
    pub(super) fn keep(&mut self, keys: &HashSet<String>) {
        self.entries.retain(|k, _| keys.contains(k));
    }
}

const SHUT_LINES: usize = 12;

/// The note attache-host puts where Claude Code compacted the conversation.
const COMPACTED: &str = "Earlier conversation was compacted";

pub(super) fn hash_of(el: &Element, width: usize, values: u64, dark: bool, open: &HashSet<String>) -> u64 {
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
pub(super) fn cut(runs: Vec<Run>, width: usize) -> Vec<Run> {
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

pub(super) fn plain(text: &str, style: Style) -> Vec<Run> {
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
/// What a message's frame says beside the message itself.
///
/// The owner's design (2026-12-01): no ground, a `dim` border, and — the
/// way the composer puts its keys on its bottom edge — the time and Copy at
/// the bottom right. Copy is there because a selection dragged over several
/// lines in the outer terminal takes the frame's bars with it.
#[derive(Clone, Default)]
pub(super) struct Frame {
    /// Drawn dashed, its text dim: not sent yet.
    pending: bool,
    /// Bottom left: mid-turn, sending….
    state: Option<(String, Style)>,
    time: Option<String>,
    /// Top left: its number, and that the cache had lapsed.
    note: Vec<(String, Style)>,
    /// Alt+Up or Alt+Down put it at the top: the frame in the accent.
    picked: bool,
}

fn user_box(text: &str, width: usize, g: &mut Ctx, f: &Frame) -> Vec<Line> {
    let border = Style::new().fg(if f.picked { g.paint.accent() } else { g.paint.dim() });
    let dim = Style::new().fg(g.paint.dim());
    let body = if f.pending { dim } else { Style::new() };
    let (h, v) = if f.pending { ("┄", "┆") } else { ("─", "│") };
    // Text wraps at four fifths of the column, as the bubble did; the frame
    // may grow past that to fit its labels, never past the column.
    let most = (width * 4 / 5).max(12).min(width);
    let runs = g.apply(plain(text.trim(), body));
    let lines = wrap(&runs, most.saturating_sub(4).max(1), &[], &[]);
    let text_w = lines.iter().map(Line::width).max().unwrap_or(0).max(1);
    let copy = Run::decor("Copy", Style::new().fg(g.paint.accent())).on(Target::Copy(super::text::reveal(text.trim(), g.values)));

    // Labels that do not fit go, least needed first; Copy stays.
    let (mut note, mut state, mut time) = (f.note.clone(), f.state.clone(), f.time.clone());
    let right_runs = |time: &Option<String>| {
        let mut r: Vec<Run> = Vec::new();
        if let Some(t) = time {
            r.push(Run::decor(format!("{t} · "), dim));
        }
        r.push(copy.clone());
        r
    };
    let wid = |r: &[Run]| r.iter().map(Run::width).sum::<usize>();
    let label = |l: &Option<(String, Style)>| l.as_ref().map(|(t, st)| vec![Run::decor(t.clone(), *st)]);
    let pieces = |l: &[(String, Style)]| (!l.is_empty()).then(|| l.iter().map(|(t, st)| Run::decor(t.clone(), *st)).collect::<Vec<_>>());
    let need = |left: &Option<Vec<Run>>, right: &Option<Vec<Run>>| {
        left.as_ref().map_or(0, |r| wid(r) + 3) + right.as_ref().map_or(0, |r| wid(r) + 3) + 4
    };
    let bw = loop {
        let top = need(&pieces(&note), &None);
        let bottom = need(&label(&state), &Some(right_runs(&time)));
        let bw = (text_w + 4).max(top).max(bottom);
        if bw <= width {
            break bw;
        }
        if note.len() > 1 {
            note.truncate(1);
        } else if !note.is_empty() {
            note.clear();
        } else if time.is_some() {
            time = None;
        } else if state.is_some() {
            state = None;
        } else {
            break bw.min(width);
        }
    };
    let edge = |l: &str, r: &str, left: Option<Vec<Run>>, right: Option<Vec<Run>>| {
        let mut runs = vec![Run::decor(" ".repeat(width.saturating_sub(bw)), Style::new()), Run::decor(l, border)];
        let mut used = 2;
        if let Some(left) = left {
            used += wid(&left) + 3;
            runs.push(Run::decor(format!("{h} "), border));
            runs.extend(left);
            runs.push(Run::decor(" ", border));
        }
        let right = right.map(|right| {
            used += wid(&right) + 3;
            let mut r = vec![Run::decor(" ", border)];
            r.extend(right);
            r.push(Run::decor(format!(" {h}"), border));
            r
        });
        runs.push(Run::decor(h.repeat(bw.saturating_sub(used)), border));
        runs.extend(right.unwrap_or_default());
        runs.push(Run::decor(r, border));
        Line::of(runs)
    };
    let inner = bw - 4;
    let mut out = vec![edge("╭", "╮", pieces(&note), None)];
    for l in lines {
        let w = l.width();
        let join = l.join;
        let mut runs = vec![Run::decor(" ".repeat(width.saturating_sub(bw)), Style::new()), Run::decor(format!("{v} "), border)];
        runs.extend(l.runs);
        runs.push(Run::decor(" ".repeat(inner.saturating_sub(w) + 1), Style::new()));
        runs.push(Run::decor(v, border));
        let mut line = Line::of(runs);
        line.join = join;
        out.push(line);
    }
    out.push(edge("╰", "╯", label(&state), Some(right_runs(&time))));
    out
}

/// How wide the agent's side of the conversation is drawn. A chat whose
/// replies run the whole width of a wide terminal reads oddly (the owner,
/// 2026-12-01): four fifths of the column, but never under 72 cells — code
/// and tables need the room — nor over 100, about 45 CJK characters or a
/// conventional code line, past which a line is tiring to follow.
fn reply_width(column: usize) -> usize {
    (column * 4 / 5).clamp(72, 100).min(column)
}

/// Epoch seconds now.
pub(super) fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// A send time as the person reads a clock: `14:32` today, `11-30 14:32`
/// earlier this year, `2025-11-30 14:32` before that — in local time.
fn clock(at: i64, now: i64) -> String {
    let local = |t: i64| {
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        let t = t as libc::time_t;
        unsafe { libc::localtime_r(&t, &mut tm) };
        tm
    };
    let (a, n) = (local(at), local(now));
    if (a.tm_year, a.tm_yday) == (n.tm_year, n.tm_yday) {
        format!("{:02}:{:02}", a.tm_hour, a.tm_min)
    } else if a.tm_year == n.tm_year {
        format!("{:02}-{:02} {:02}:{:02}", a.tm_mon + 1, a.tm_mday, a.tm_hour, a.tm_min)
    } else {
        format!("{}-{:02}-{:02} {:02}:{:02}", a.tm_year + 1900, a.tm_mon + 1, a.tm_mday, a.tm_hour, a.tm_min)
    }
}

/// A turn's length: `41s`, `3m12s`, `1h05m`.
fn span(secs: i64) -> String {
    let s = secs.max(0);
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m{:02}s", s / 60, s % 60)
    } else {
        format!("{}h{:02}m", s / 3600, s % 3600 / 60)
    }
}

/// Time away, roughly: `45m`, `2h`, `3d`.
fn away(secs: i64) -> String {
    let s = secs.max(0);
    if s < 3600 {
        format!("{}m", (s / 60).max(1))
    } else if s < 48 * 3600 {
        format!("{}h", s / 3600)
    } else {
        format!("{}d", s / 86_400)
    }
}

/// The bottom edge of one of the agent's turns: how long it took, when it
/// ended, what it cost in tokens — one line, a hook from the left (the
/// owner's choice, 2026-12-01). It sits after the turn's last row, so a
/// turn that answered two messages (the second queued into it) is one
/// turn, not something hung on the first message.
#[derive(Clone)]
pub(super) struct Footer {
    /// `turn:` and the message that started it: what a click opens.
    key: String,
    pub(super) took: Option<(String, Style)>,
    end: Option<String>,
    /// While the turn runs: the rest of what the agent says of itself on
    /// its own working line (`↓ 1.3k tokens`, `thinking with xhigh
    /// effort`), in the agent's words. This edge is the one line that says
    /// an agent is working; a second one over the composer said the same
    /// thing twice (the owner, 2026-12-30).
    pub(super) live: Vec<String>,
    pub(super) running: bool,
    /// Stop, when a click stops the turn (or Esc, which it then says).
    pub(super) stop: Option<&'static str>,
    turn: Option<rows::Turn>,
    /// The agent's words in the turn, for Copy.
    copy: String,
}

/// Each of the person's messages' frame, by its place in `elements`, and
/// each turn's bottom edge, by the place of the turn's last row. A turn
/// starts at a message sent outside a turn and ends where the next one
/// says the conversation last moved (`previous_at`) — or, for the latest,
/// at the status's `last_at` once the agent is done. True when a running
/// clock is drawn.
pub(super) fn frames(
    elements: &[Element],
    working: bool,
    activity: Option<&(String, Option<String>)>,
    stop_label: Option<&'static str>,
    status: Option<&rows::Status>,
    now: i64,
    paint: Paint,
    values: &HashMap<String, String>,
) -> (HashMap<usize, Frame>, HashMap<usize, Footer>, bool) {
    let (dim, accent, amber) = (Style::new().fg(paint.dim()), Style::new().fg(paint.accent()), Style::new().fg(paint.amber()));
    let mut out = HashMap::new();
    for (i, el) in elements.iter().enumerate() {
        let f = match el {
            Element::Row(Row::User { queued, at, previous_at, cache_expired, number, .. }) => {
                // A queued message reaches this page only once the agent
                // was handed it — attache-host reads it from the record Claude
                // Code writes at that moment — so it is drawn as sent, not
                // dashed and "queued", which the owner read as still waiting
                // (2026-12-09). "mid-turn" says why it has no edge of its own:
                // the turn it joined answers it.
                let mut f = Frame { time: at.map(|a| clock(a, now)), ..Frame::default() };
                if *queued {
                    f.state = Some(("mid-turn".into(), dim));
                }
                if let Some(n) = number {
                    f.note.push((format!("#{n}"), dim));
                }
                if *cache_expired == Some(true) {
                    let text = match (at, previous_at) {
                        (Some(a), Some(p)) => format!("{} since last · cache expired", away(a - p)),
                        _ => "cache expired".into(),
                    };
                    let sep = if f.note.is_empty() { "" } else { " · " };
                    f.note.push((format!("{sep}{text}"), amber));
                }
                f
            }
            Element::Pending(p) => Frame {
                pending: true,
                state: Some((if p.unconfirmed { "not confirmed yet" } else { "sending…" }.into(), dim)),
                ..Frame::default()
            },
            _ => continue,
        };
        out.insert(i, f);
    }

    let mut footers = HashMap::new();
    let mut ticking = false;
    let starts: Vec<usize> = elements
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e, Element::Row(Row::User { queued: false, .. })))
        .map(|(i, _)| i)
        .collect();
    let first_pending = elements.iter().position(|e| matches!(e, Element::Pending(_)));
    for (n, &i) in starts.iter().enumerate() {
        let Element::Row(Row::User { key, at, .. }) = &elements[i] else { continue };
        let next = starts.get(n + 1).copied();
        let stop = [next, first_pending.filter(|p| *p > i)].into_iter().flatten().min().unwrap_or(elements.len());
        let last_turn = next.is_none_or(|nx| nx > stop) || next.is_none();
        let (turn, end) = match next.filter(|nx| *nx == stop) {
            Some(nx) => match &elements[nx] {
                Element::Row(Row::User { previous_turn, previous_at, .. }) => (previous_turn.clone(), *previous_at),
                _ => (None, None),
            },
            None => (status.and_then(|s| s.turn.clone()), if working { None } else { status.and_then(|s| s.last_at) }),
        };
        let running = last_turn && working;
        if stop == i + 1 && !running && turn.is_none() {
            continue;
        }
        let mut live = Vec::new();
        let took = if running {
            const SPIN: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
            ticking = true;
            let spin = SPIN[(now % 10) as usize];
            match activity {
                // The agent's own word and clock, as its screen has them.
                Some((verb, detail)) => {
                    let mut said = detail.as_deref().unwrap_or("").split(" · ").map(str::trim).filter(|s| !s.is_empty());
                    let first = said.next().map(|s| format!(" {s}")).unwrap_or_default();
                    live = said.map(str::to_string).collect();
                    Some((format!("{spin} {verb}{first}"), accent))
                }
                None => at.map(|a| (format!("{spin} working {}", span(now - a)), accent)),
            }
        } else {
            match (at, end) {
                (Some(a), Some(e)) if e > *a => {
                    let stopped = turn.as_ref().is_some_and(|t| t.interrupted);
                    Some((format!("{} {}", if stopped { "stopped after" } else { "took" }, span(e - a)), dim))
                }
                _ => None,
            }
        };
        let copy = elements[i + 1..stop]
            .iter()
            .filter_map(|e| match e {
                Element::Row(Row::Agent { text, .. } | Row::Narration { text, .. }) => Some(text.trim().to_string()),
                Element::Reply(Row::Agent { text, .. } | Row::Narration { text, .. }, _) => Some(text.trim().to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        // A compaction at the end of the range happened after the turn — an
        // idle one comes an hour after the last reply — so the edge goes
        // above its note, not below it.
        let last = (i + 1..stop)
            .rev()
            .find(|&k| !matches!(&elements[k], Element::Row(Row::Note { text, conversation, .. }) if text == COMPACTED || conversation.is_some()))
            .unwrap_or(stop - 1);
        footers.insert(
            last,
            Footer {
                key: format!("turn:{key}"),
                took,
                end: if running { None } else { end.map(|e| clock(e, now)) },
                live,
                running,
                stop: stop_label.filter(|_| running),
                turn,
                copy: super::text::reveal(&copy, values),
            },
        );
    }
    (out, footers, ticking)
}

/// A token count as it is read aloud: `980`, `3.1k`, `31k`, `1.2M`, `12M`.
fn tokens(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..10_000 => format!("{:.1}k", n as f64 / 1e3),
        10_000..1_000_000 => format!("{}k", n / 1_000),
        1_000_000..10_000_000 => format!("{:.1}M", n as f64 / 1e6),
        _ => format!("{}M", n / 1_000_000),
    }
}

/// A cost at list price: `$0.42`, `$12.30`, `$140`, and `<$0.01`.
fn dollars(micros: u64) -> String {
    let c = micros as f64 / 1e6;
    if c < 0.01 {
        "<$0.01".into()
    } else if c < 100.0 {
        format!("${c:.2}")
    } else {
        format!("${c:.0}")
    }
}

/// A turn's bottom edge, and under it, when opened, the rest of its numbers.
/// What does not fit the line goes in order of least use; Copy stays.
fn footer_lines(f: &Footer, width: usize, paint: Paint, open: bool) -> Vec<Line> {
    let (dim, faint) = (Style::new().fg(paint.dim()), Style::new().fg(paint.faint()));
    // (text, style, priority: lower stays longer), in the order drawn.
    let mut items: Vec<(String, Style, u8)> = Vec::new();
    if let Some((t, st)) = &f.took {
        items.push((t.clone(), *st, if f.running { 0 } else { 1 }));
    }
    for (k, said) in f.live.iter().enumerate() {
        items.push((said.clone(), dim, 4 + (k as u8).min(4)));
    }
    if let Some(e) = &f.end {
        items.push((e.clone(), dim, 2));
    }
    if let Some(t) = &f.turn {
        // Who wrote the answer above: the owner asked to see it on every
        // turn, for agy's Orchestrator mode switches models by itself.
        if let Some(m) = &t.reply_model {
            // While it runs the status line under the draft names it, and
            // the agent's own words need the room.
            items.push((m.clone(), dim, if f.running { 8 } else { 2 }));
        }
        if t.input > 0 {
            items.push((format!("in {}", tokens(t.input)), dim, 7));
            if t.cache_lost > 0 {
                let n = if t.cache_lost > 1 { format!(" {}×", t.cache_lost) } else { String::new() };
                items.push((format!("cache lost{n}"), dim, 0));
            }
            items.push((format!("{}% cached", t.cache_read * 100 / t.input), dim, 4));
        }
        if t.output > 0 {
            items.push((format!("out {}", tokens(t.output)), dim, 6));
        }
        if t.model_ms > 0 && t.timed_output > 0 {
            items.push((format!("{:.0} tok/s", t.timed_output as f64 * 1000.0 / t.model_ms as f64), dim, 5));
        }
        if let Some(c) = t.cost_micros {
            items.push((dollars(c), dim, 3));
        }
        if t.added + t.removed > 0 {
            items.push((format!("+{} −{}", t.added, t.removed), dim, 8));
        }
        if t.requests > 0 {
            items.push((format!("{} req", t.requests), dim, 9));
        }
    }
    let tail = 4 + f.stop.map_or(0, |s| str_width(s) + 3);
    let line_w = |items: &[(String, Style, u8)]| 3 + items.iter().map(|(t, _, _)| str_width(t) + 3).sum::<usize>() + tail;
    while !items.is_empty() && line_w(&items) > width {
        let worst = items.iter().enumerate().max_by_key(|(_, it)| it.2).map(|(i, _)| i).unwrap_or(0);
        items.remove(worst);
    }
    // A turn that sent the conversation again at full price is drawn in
    // one loud colour, edge and all, so it is seen while scrolling past —
    // the owner asked for a line that warns, not one more word in grey.
    let warn = f.turn.as_ref().is_some_and(|t| t.cache_lost > 0).then(|| Style::new().fg(paint.warn()).add_modifier(Modifier::BOLD));
    let toggle = Target::Row(f.key.clone());
    let mut runs = vec![Run::decor("╰─ ", warn.unwrap_or(faint)).on(toggle.clone())];
    for (t, st, _) in &items {
        runs.push(Run::decor(t.clone(), warn.unwrap_or(*st)).on(toggle.clone()));
        runs.push(Run::decor(" · ", warn.unwrap_or(faint)).on(toggle.clone()));
    }
    if let Some(stop) = f.stop {
        runs.push(Run::decor(stop, bold(Style::new().fg(paint.accent()))).on(Target::Stop));
        runs.push(Run::decor(" · ", warn.unwrap_or(faint)));
    }
    runs.push(Run::decor("Copy", Style::new().fg(paint.accent())).on(Target::Copy(f.copy.clone())));
    let mut out = vec![Line::of(runs)];
    if open {
        if let Some(t) = &f.turn {
            let mut parts = vec![format!("{} request{}", t.requests, if t.requests == 1 { "" } else { "s" })];
            if t.tools > 0 {
                parts.push(if t.tools_failed > 0 { format!("{} tools, {} failed", t.tools, t.tools_failed) } else { format!("{} tools", t.tools) });
            }
            if t.files > 0 {
                parts.push(format!("{} file{} +{} −{}", t.files, if t.files == 1 { "" } else { "s" }, t.added, t.removed));
            }
            if t.thinking > 0 {
                parts.push(format!("thinking {}", tokens(t.thinking)));
            }
            if t.cache_lost > 0 {
                parts.push(format!("cache lost on {} request{}", t.cache_lost, if t.cache_lost == 1 { "" } else { "s" }));
            }
            if t.cache_write > 0 {
                parts.push(format!("cache written {}", tokens(t.cache_write)));
            }
            if t.model_ms > 0 {
                parts.push(format!("model {}", span((t.model_ms / 1000) as i64)));
            }
            let runs = vec![Run::decor(parts.join(" · "), faint).on(toggle)];
            for (k, l) in wrap(&runs, width.saturating_sub(3).max(1), &[], &[]).into_iter().enumerate() {
                let mut r = vec![Run::decor("   ", Style::new())];
                r.extend(l.runs);
                let _ = k;
                out.push(Line::of(r));
            }
        }
    }
    out
}

pub(super) fn fold_line(f: &Fold, width: usize, g: &mut Ctx) -> Line {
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

pub(super) fn element_lines(el: &Element, width: usize, g: &mut Ctx, open: &HashSet<String>) -> Vec<Line> {
    match el {
        // Drawn with their frames by the page itself (`frames`), which
        // knows the turns around them; this is the bare shape.
        Element::Row(Row::User { text, .. }) => user_box(text, width, g, &Frame::default()),
        Element::Pending(p) => user_box(&p.text, width, g, &Frame { pending: true, ..Frame::default() }),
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

/// Where a copy goes on by itself: what it was copied from, by the name the
/// original has now when it is open somewhere, which a click goes to.
fn fork_line(other_id: &str, open_name: Option<&str>, width: usize, paint: Paint) -> Vec<Line> {
    let style = Style::new().fg(paint.dim()).add_modifier(Modifier::ITALIC);
    let name = open_name.map_or_else(|| "another conversation".to_string(), |name| format!("“{}”", crate::rail::truncate_end(name, 40)));
    let name_style = if open_name.is_some() { Style::new().fg(paint.accent()) } else { style };
    let mut runs = vec![Run::decor("— ⑂ Forked from ", style), Run::decor(name, name_style).on(Target::Conversation(other_id.to_string())), Run::decor(" —", style)];
    runs = cut(runs, width);
    let used: usize = runs.iter().map(Run::width).sum();
    runs.insert(0, Run::decor(" ".repeat(width.saturating_sub(used) / 2), Style::new()));
    vec![Line::of(runs)]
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

/// The character of the draft under `at`, when `at` is on the draft's
/// text; with `clamp` (a drag), a point above the box is the draft's start
/// and one below it the draft's end.
fn composer_place(page: &Page, at: Position, clamp: bool) -> Option<usize> {
    let (area, first) = page.composer_area?;
    // The border and the padding beside the text count as its edge: the
    // text starts two cells in, and a click there is meant for it.
    let inside = at.y >= area.y && at.y < area.bottom() && at.x + 2 >= area.x && at.x < area.right() + 2;
    if !inside && !clamp {
        return None;
    }
    if at.y < area.y {
        return Some(0);
    }
    if at.y >= area.bottom() {
        return Some(page.composer.place_at(usize::MAX, 0));
    }
    let row = first + (at.y - area.y) as usize;
    Some(page.composer.place_at(row, at.x.saturating_sub(area.x) as usize))
}

/// What Copy Message copies for a row: what was said, as it was written.
pub(super) fn source_text(row: &Row) -> Option<String> {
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
    page.jumped = Some(target);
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
pub(super) fn draw_blocks(buf: &mut Buffer, images: &mut super::images::Images, p: &super::images::Placement, paint: Paint) {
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
pub(super) fn draw_line(buf: &mut Buffer, x: u16, y: u16, right: u16, line: &Line, hits: &mut Vec<(Rect, Target)>) {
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

/// Lines `first`… of a conversation from row `top`, the selection laid on
/// them, their links collected, and each picture's visible rows placed.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_lines(
    buf: &mut Buffer,
    lines: &[Line],
    first: usize,
    x: u16,
    top: u16,
    right: u16,
    sel: Option<((usize, u16), (usize, u16))>,
    sel_bg: ratatui::style::Color,
    hits: &mut Vec<(Rect, Target)>,
    placements: &mut Vec<super::images::Placement>,
) {
    for (i, line) in lines.iter().enumerate() {
        let y = top + i as u16;
        draw_line(buf, x, y, right, line, hits);
        if let Some(((l0, c0), (l1, c1))) = sel {
            let abs = first + i;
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
                    z: super::images::PAGE_Z,
                }),
            }
        }
    }
}

/// Every cell of what the pointer is over, on a lighter ground.
pub(super) fn light_hover(buf: &mut Buffer, hits: &[(Rect, Target)], hover: Option<&Target>, lit: ratatui::style::Color) {
    let Some(t) = hover else { return };
    for (r, _) in hits.iter().filter(|(_, h)| h == t) {
        for cx in r.x..r.right() {
            if let Some(cell) = buf.cell_mut((cx, r.y)) {
                cell.set_bg(lit);
            }
        }
    }
}

fn card_line(runs: Vec<Run>, width: usize, card: Style) -> Line {
    let mut all = vec![Run::decor(" ", card)];
    all.extend(runs.into_iter().map(|r| Run { style: r.style.bg(card.bg.unwrap_or_default()), ..r }));
    Line::of(cut(all, width)).fill(width, card)
}

/// One answer across the whole card: its mark and number, then its label
/// and description on one row that wraps under itself rather than being
/// cut — on a narrow screen the end of an answer is often the part that
/// matters ("…from this project"). Every cell of it, margins included, is
/// the click target, so the pointer need not find a `[1]`; `bg` is the
/// card's ground, or the hover's, and `bar` a colour for a bar down its
/// left edge while it is lit. One row, not a block with the description
/// under it: the owner found that read oddly (2026-12-11).
fn answer_block(
    lead: Vec<Run>,
    label: Vec<Run>,
    width: usize,
    bg: ratatui::style::Color,
    bar: Option<ratatui::style::Color>,
    target: Option<&Target>,
) -> Vec<Line> {
    let ground = Style::new().bg(bg);
    let on = |runs: Vec<Run>| runs.into_iter().map(|r| Run { style: r.style.bg(bg), ..r }).collect::<Vec<_>>();
    let edge = match bar {
        Some(c) => Run::decor("▌", ground.fg(c)),
        None => Run::decor(" ", ground),
    };
    let mut first = vec![edge.clone()];
    first.extend(on(lead));
    let indent: usize = first.iter().map(Run::width).sum();
    let rest = vec![edge, Run::decor(" ".repeat(indent - 1), ground)];
    wrap(&on(label), width, &first, &rest)
        .into_iter()
        .map(|l| {
            let mut l = l.fill(width, ground);
            if let Some(t) = target {
                for r in &mut l.runs {
                    r.target = Some(t.clone());
                }
            }
            l
        })
        .collect()
}

fn wrapped_card(text: &str, width: usize, style: Style, card: Style, g: &mut Ctx) -> Vec<Line> {
    let runs = g.apply(plain(text, style.bg(card.bg.unwrap_or_default())));
    let lead = vec![Run::new(" ", card)];
    wrap(&runs, width.saturating_sub(1), &lead, &lead).into_iter().map(|l| l.fill(width, card)).collect()
}

/// The docks over the composer: whatever the agent's screen is asking.
/// `hover` is what the pointer is over.
/// `working_line`: whether to say here that the agent is working. The
/// running turn's edge says it (`frames`), so only when that is out of view.
pub(super) fn dock_lines(page: &Page, width: usize, g: &mut Ctx, hover: Option<&Target>, working_line: bool, stop: &str) -> Vec<Line> {
    let card = Style::new().bg(g.paint.card());
    let dim = Style::new().fg(g.paint.dim());
    let accent = Style::new().fg(g.paint.accent());
    let mut out = Vec::new();
    let button = |label: &str, t: Target| Run::new(format!("[{label}]"), bold(accent)).on(t);
    // An answer's mark is hollow, and filled under the pointer, the way a
    // radio button says "this is what a click picks"; its block is lit.
    let (card_bg, hover_bg, accent_c) = (g.paint.card(), g.paint.hover(), g.paint.accent());
    let ground = |t: &Target| if hover == Some(t) { hover_bg } else { card_bg };
    if let Some(menu) = page.approval() {
        out.extend(wrapped_card(&menu.question, width, bold(Style::new().fg(g.paint.amber())), card, g));
        for s in menu.subject.iter().take(8) {
            out.push(card_line(g.apply(plain(&format!("  {s}"), dim)), width, card));
        }
        for o in &menu.options {
            let target = Target::Approve(o.number);
            let lit = hover == Some(&target);
            let lead = vec![
                Run::new(if lit { " ● " } else { " ○ " }, accent),
                Run::new(format!("{}  ", o.number), bold(accent)),
            ];
            let mut runs: Vec<Run> = g.apply(plain(&o.label, if lit { bold(Style::new()) } else { Style::new() }));
            if o.risk.is_some() {
                let armed = page.armed.as_ref().is_some_and(|(_, n)| *n == o.number);
                runs.push(Run::new(if armed { "  ⚠ press again" } else { "  ⚠" }, Style::new().fg(g.paint.amber())));
            }
            out.extend(answer_block(lead, runs, width, ground(&target), lit.then_some(accent_c), Some(&target)));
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
            // The typed answer is the terminal's: no click, no hover.
            let lit = !o.typed && hover == Some(&target);
            let mark = match (o.typed, q.multi, o.checked, lit) {
                (true, ..) => " ✎ ",
                (_, true, true, _) => " ☑ ",
                (_, true, false, _) => " ☐ ",
                (_, false, _, true) => " ● ",
                _ => " ○ ",
            };
            let tone = if o.typed { dim } else { accent };
            let lead = vec![Run::new(mark, tone), Run::new(format!("{}  ", o.number), bold(tone))];
            let label_style = if o.typed { dim } else if lit { bold(Style::new()) } else { Style::new() };
            let mut runs = g.apply(plain(&o.label, label_style));
            if o.typed {
                runs.push(Run::new("  — type it in the terminal (Ctrl-] t)", dim));
            } else if !o.description.is_empty() {
                runs.push(Run::new("  ", Style::new()));
                runs.extend(g.apply(plain(&o.description, dim)));
            }
            let bg = if o.typed { card_bg } else { ground(&target) };
            out.extend(answer_block(lead, runs, width, bg, lit.then_some(accent_c), (!o.typed).then_some(&target)));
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
    if let Some((verb, detail)) = page.activity().filter(|_| working_line) {
        let mut runs = vec![Run::new("✻ ", Style::new().fg(g.paint.amber())), Run::new(verb.clone(), bold(Style::new().fg(g.paint.amber())))];
        if let Some(d) = detail {
            runs.push(Run::new(format!("  {d}"), dim));
        }
        if page.can_stop() {
            let stop = format!(" [{stop}] ");
            let room = width.saturating_sub(str_width(&stop) + 1);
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
    /// has the keyboard. Several pages can be drawn in one frame, one over
    /// each agent pane of a split window (`tiles`), so what a page leaves
    /// for after the frame — its click targets, the values it lacked, its
    /// pictures — is added to, never replaced; `draw` empties them first.
    /// `tiled`: a page over its own pane, with no tabs, and the keyboard
    /// only when its pane is tmux's active one.
    pub fn draw_chat(&mut self, buf: &mut Buffer, area: Rect, pane: &str, tiled: bool) -> Option<Position> {
        let paint = self.paint();
        let window_id = self.current_window().map(|w| w.id.clone()).unwrap_or_default();
        let pane_count = self.pane_count(&window_id);
        let several = pane_count > 1;
        let zoomed = self.window_zoomed(&window_id);
        // Beside the grid's cards a page is alone whatever tmux shows, so
        // there is nothing to zoom to or to restore.
        let zooms = several && !self.cards_up();
        // Zoomed, the page is the one pane on the screen and the tabs are
        // the way to the others; side by side, each agent has its page.
        let tabs = if tiled && !zoomed { Vec::new() } else { self.pane_tabs(pane) };
        let active = !tiled || self.current_window().is_some_and(|w| w.pane == pane);
        // Large over the grid's tiles, Esc is the way back to them and stops
        // nothing.
        let stop_label = if self.grid_behind() { "Stop" } else { "Esc: Stop" };
        let focused = active && self.focus == crate::Focus::Tmux && self.overlay.is_none() && !self.prefix_pending;
        let cell = self.cell_px;
        let cwd = self.current_window().map(|w| w.path.clone());
        let graphics = self.outer.graphics;
        // The original of a copy, by the name it has now.
        let copied_from = self.h.chat.pages.get(pane).and_then(|page| {
            page.rows.iter().find_map(|row| match row {
                Row::Note { conversation: Some(other_id), .. } => Some(other_id.clone()),
                _ => None,
            })
        });
        let original = self.h.chat.agents.iter().find(|a| copied_from.is_some() && a.conversation == copied_from);
        let original_name = original.map(|a| self.agent_heading(a));
        let chat = &mut self.chat;
        let here = &mut self.h.chat;
        // Two pages in one frame can offer the same thing, an answer 1 each.
        let hover = chat.hover.clone().filter(|_| self.hover.is_some_and(|at| area.contains(at)));
        let mut hits = Vec::new();
        let Some(page) = here.pages.get_mut(pane) else { return None };
        let mut g = Ctx::new(&here.values, paint);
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
        let instant = std::time::Instant::now();
        let (model, effort) = page.model_now();
        if let Some(m) = &model {
            head.push(Run::new("  ", dim));
            head.extend(super::tuner::chip(m, effort.as_deref(), page.picked.as_ref().map(|p| p.at), paint, instant));
        }
        chat.moving |= page.animating(instant);
        if let Some(s) = &page.status {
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
        }
        if !facts.is_empty() {
            head.push(Run::new(format!("{}{}", if model.is_some() { " · " } else { "  " }, facts.join(" · ")), dim));
        }
        let button = " Terminal ";
        // In a window of several panes, tmux's zoom: this pane alone, or
        // all of them back.
        let zoom = zooms.then_some(if zoomed { " Restore " } else { " Zoom " });
        let room = width.saturating_sub(str_width(button) + zoom.map_or(0, |z| str_width(z) + 1) + 1);
        let head = cut(head, room);
        // The status line goes under the composer, where a terminal
        // program keeps its own (the owner's call, 2026-11-29).
        let status_y = area.bottom().saturating_sub(1);
        draw_line(buf, x, status_y, right, &Line::of(head), &mut hits);
        let mut bx = right.saturating_sub(str_width(button) as u16);
        let start = bx;
        crate::overlay::put(buf, &mut bx, status_y, right, button, Style::new().fg(paint.accent()).bg(paint.card()));
        hits.push((Rect { x: start, y: status_y, width: bx - start, height: 1 }, Target::Terminal));
        if let Some(z) = zoom {
            let mut zx = start.saturating_sub(str_width(z) as u16 + 1);
            let zstart = zx;
            crate::overlay::put(buf, &mut zx, status_y, start.saturating_sub(1), z, Style::new().fg(paint.accent()).bg(paint.card()));
            hits.push((Rect { x: zstart, y: status_y, width: zx - zstart, height: 1 }, Target::Zoom));
        }

        // The composer, from the bottom up.
        let can_type = page.can_type();
        let inner_w = width.saturating_sub(4).max(4);
        let (lines, (crow, ccol)) = page.composer.layout(inner_w);
        let shown_rows = lines.len().clamp(1, 6);
        let box_h = shown_rows as u16 + 2;
        let box_top = status_y.saturating_sub(box_h);
        // An open card has the keys, so the box is not lit as if it had.
        let takes_keys = can_type && !page.has_card();
        let border = Style::new().fg(if takes_keys && focused { paint.accent() } else { paint.faint() });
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
            if let (Some(offer), 0) = (page.suggestion(), r) {
                // Claude's own suggestion, faint as Claude draws it, and the
                // key that takes it. Taking it fills this composer only.
                let take = "  Tab / → to use";
                let room = right.saturating_sub(2).saturating_sub(str_width(take) as u16);
                crate::overlay::put(buf, &mut cx, y, room, offer, Style::new().fg(paint.faint()).add_modifier(Modifier::ITALIC));
                crate::overlay::put(buf, &mut cx, y, right.saturating_sub(2), take, Style::new().fg(paint.faint()));
            } else if page.composer.text.is_empty() && r == 0 {
                let hint = if can_type {
                    format!("Message {}…", page.agent.as_ref().map(|a| a.label()).unwrap_or("the agent"))
                } else if page.is_asking() {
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
        let text_area = Rect { x: x + 2, y: box_top + 1, width: right.saturating_sub(2).saturating_sub(x + 2), height: shown_rows as u16 };
        page.composer_area = Some((text_area, first));
        let sel_bg = paint.selection();
        for (row, from, to) in page.composer.selected_cells() {
            let Some(r) = row.checked_sub(first).filter(|r| *r < shown_rows) else { continue };
            for c in from..to {
                if (c as u16) < text_area.width {
                    if let Some(cell) = buf.cell_mut((text_area.x + c as u16, text_area.y + r as u16)) {
                        cell.set_bg(sel_bg);
                    }
                }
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
        crate::overlay::put(buf, &mut sx, bottom, right, send, Style::new().fg(if takes_keys { paint.accent() } else { paint.faint() }));
        hits.push((Rect { x: s0, y: bottom, width: sx - s0, height: 1 }, Target::Send));
        let cursor = (can_type && focused)
            .then(|| Position { x: x + 2 + ccol as u16, y: box_top + 1 + (crow - first) as u16 })
            .filter(|p| p.x < right && p.y < bottom);

        // The notice over the docks.
        let mut notice = Vec::new();
        if let Some(n) = &page.notice {
            notice = wrap(&g.apply(plain(n, Style::new().fg(paint.amber()))), width, &[], &[]);
            notice.truncate(3);
        }
        // The tabs of a window with an agent in more than one pane, one
        // per agent, over the conversation.
        let mut top = area.y;
        // Zoomed, the page says so first: the other panes are only out of
        // sight, and Restore brings them back.
        let banner = (zoomed && zooms).then(|| format!("⤢ Zoomed · 1 of {pane_count} panes"));
        if !tabs.is_empty() || banner.is_some() {
            let mut runs = Vec::new();
            if let Some(b) = &banner {
                runs.push(Run::decor(b.clone(), Style::new().fg(paint.amber())));
                runs.push(Run::decor("  ", dim));
                runs.push(Run::decor("Restore", Style::new().fg(paint.accent()).add_modifier(Modifier::UNDERLINED)).on(Target::Zoom));
                if !tabs.is_empty() {
                    runs.push(Run::decor("   ", dim));
                }
            }
            for (i, (tab_pane, mark, heading, phase, shown)) in tabs.iter().enumerate() {
                if i > 0 {
                    runs.push(Run::decor(" │ ", Style::new().fg(paint.faint())));
                }
                let colour = match phase {
                    Phase::NeedsYou => paint.amber(),
                    Phase::Working => paint.accent(),
                    Phase::Done => paint.green(),
                    _ => paint.dim(),
                };
                let target = Target::Pane(tab_pane.clone());
                runs.push(Run::decor("● ", Style::new().fg(colour)).on(target.clone()));
                let label = format!("{mark} {}", crate::rail::truncate_end(heading, 28));
                let style = if *shown { bold(Style::new()).add_modifier(Modifier::UNDERLINED) } else { dim };
                runs.push(Run::decor(label, style).on(target));
            }
            draw_line(buf, x, top, right, &Line::of(cut(runs, width)), &mut hits);
            top += 2;
        }
        let room = box_top.saturating_sub(top) as usize;
        let working = page.phase() == Some(Phase::Working);
        let elements = rows::elements(&page.rows, &page.pending, working, &page.open);
        // The running turn has an edge once one of the person's messages
        // is on the page for it to belong to; it is the last line of the
        // conversation, so scrolled up it is out of view.
        let edged = elements.iter().any(|e| matches!(e, Element::Row(Row::User { queued: false, .. })));
        // Something to answer may take all but four rows of the
        // conversation: an answer cut off the bottom of the card is one
        // that cannot be picked. Anything else keeps to half.
        if page.approval().is_some() || page.question().is_some() {
            page.close_cards();
        }
        let asking = page.approval().is_some() || page.question().is_some() || page.has_card();
        let most = if asking { room.saturating_sub(4).max(room / 2) } else { room / 2 };
        let mut dock = notice;
        let notice_rows = dock.len() as u16;
        match page.card_lines(width, most.saturating_sub(dock.len()), &mut g, instant) {
            Some(card_lines) => dock.extend(card_lines),
            None => dock.extend(dock_lines(page, width, &mut g, hover.as_ref(), page.scroll > 0 || !edged, stop_label)),
        }
        dock.truncate(most);
        let dock_top = box_top.saturating_sub(dock.len() as u16);
        // While the card has the keys, the cursor is in its search.
        let cursor = match &page.resume_card {
            None => cursor,
            Some(resume_card) => resume_card
                .caret_place(width)
                .filter(|_| focused)
                .map(|(caret_column, caret_row)| Position { x: x + caret_column, y: dock_top + notice_rows + caret_row })
                .filter(|caret_position| caret_position.y < box_top),
        };
        for (i, line) in dock.iter().enumerate() {
            draw_line(buf, x, dock_top + i as u16, right, line, &mut hits);
        }

        // The conversation.
        let view_h = dock_top.saturating_sub(top) as usize;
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
        let now = unix_now();
        let (frames, footers, ticking) = frames(&elements, working, page.activity(), page.can_stop().then_some(stop_label), page.status.as_ref(), now, paint, g.values);
        chat.tick |= ticking;
        // Where each of the person's messages starts, and its element.
        let mut prompt_at: Vec<(usize, usize, usize)> = Vec::new();
        let mut seen = HashSet::new();
        // Which message each line belongs to, for Copy Message.
        let mut origins: Vec<Option<usize>> = vec![None; all.len()];
        let mut sources: Vec<String> = Vec::new();
        let forks = page.agent.as_ref().is_some_and(|a| a.kind == "claude");
        let is_unfinished = matches!(page.phase(), Some(Phase::Working | Phase::NeedsYou));
        let mut element_cuts = if forks { rows::fork_cuts(&elements, is_unfinished) } else { Vec::new() };
        let mut fork_cuts = Vec::new();
        let mut prompts: Vec<usize> = Vec::new();
        for (i, el) in elements.iter().enumerate() {
            let key = el.key();
            seen.insert(key.clone());
            // The person's frames sit at the right on the whole column; the
            // agent's side is held to a reading width (`reply_width`).
            let w = if matches!(el, Element::Row(Row::User { .. }) | Element::Pending(_)) { width } else { reply_width(width) };
            let h = hash_of(el, w, g.values.len() as u64 ^ (images_version << 20), paint.dark, &page.open);
            // A message's frame moves with the clock and the turns after it,
            // so it is drawn fresh each frame; there are few, and they are cheap.
            let framed = match (el, frames.get(&i)) {
                (Element::Row(Row::User { text, .. }), Some(f)) => Some(user_box(text, width, &mut g, f)),
                (Element::Pending(p), Some(f)) => Some(user_box(&p.text, width, &mut g, f)),
                (Element::Row(Row::Note { conversation: Some(other_id), .. }), _) => {
                    let open_name = original_name.as_deref().filter(|_| copied_from.as_ref() == Some(other_id));
                    Some(fork_line(other_id, open_name, w, paint))
                }
                _ => None,
            };
            let lines = match page.cache.entries.get(&key) {
                _ if framed.is_some() => framed.unwrap_or_default(),
                Some((hh, lines)) if *hh == h => lines.clone(),
                _ => {
                    let lines = element_lines(el, w, &mut g, &page.open);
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
                // Nothing to copy, but a turn to fork from.
                Element::Fold(_) => Some(String::new()),
            };
            // Copied with the real values, as the page shows them and as
            // every copy from a conversation does (the owner's choice).
            let origin = source.map(|t| {
                sources.push(super::text::reveal(&t, g.values));
                fork_cuts.push(element_cuts.get_mut(i).and_then(Option::take));
                sources.len() - 1
            });
            if matches!(el, Element::Row(Row::User { .. }) | Element::Pending(_)) {
                prompts.push(all.len());
                prompt_at.push((all.len(), i, lines.len()));
            }
            origins.extend(std::iter::repeat_n(origin, lines.len()));
            all.extend(lines);
            if let Some(f) = footers.get(&i) {
                // A running turn's edge carries the agent's own words as well
                // as the figures, so it may have the whole line.
                let w = if f.running { width } else { reply_width(width) };
                let lines = footer_lines(f, w, paint, page.open.contains(&f.key));
                all.push(Line::blank());
                origins.extend(std::iter::repeat_n(None, lines.len() + 1));
                all.extend(lines);
            }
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
        // The message Alt+Up or Alt+Down put at the top, while it is still
        // there: its frame in the accent, and its place among the person's.
        if page.jumped == Some(start) {
            if let Some(k) = prompt_at.iter().position(|(line, _, _)| *line == start) {
                let (line, i, n) = prompt_at[k];
                let mut f = frames.get(&i).cloned().unwrap_or_default();
                f.picked = true;
                if let Some((n, _)) = f.note.first_mut() {
                    // Its number, in the accent like its frame.
                    f.note[0] = (n.clone(), Style::new().fg(paint.accent()));
                }
                let _ = k;
                let picked = match &elements[i] {
                    Element::Row(Row::User { text, .. }) => user_box(text, width, &mut g, &f),
                    Element::Pending(p) => user_box(&p.text, width, &mut g, &f),
                    _ => Vec::new(),
                };
                if picked.len() == n {
                    all.splice(line..line + n, picked);
                }
            }
        }
        // Each picture's visible rows: where its top shows and how much of it.
        let mut placements: Vec<super::images::Placement> = Vec::new();
        let sel = page.selection.map(|(a, b)| if a <= b { (a, b) } else { (b, a) });
        paint_lines(buf, &all[start..(start + view_h).min(total)], start, x, top, right, sel, paint.selection(), &mut hits, &mut placements);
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
        page.fork_cuts = fork_cuts;
        page.prompts = prompts;
        let wanted = g.wanted;
        let want_images = g.want_images;
        // Whatever the pointer is over is lit wherever it was drawn — a
        // button, a link, a fold, every line of an answer — so the page
        // answers the pointer before the click.
        light_hover(buf, &hits, hover.as_ref(), paint.hover());
        chat.hits.extend(hits);
        chat.wanted.extend(wanted);
        chat.want_images.extend(want_images);
        if graphics == crate::outer::Graphics::Blocks {
            for p in &placements {
                draw_blocks(buf, &mut chat.images, p, paint);
            }
        } else {
            chat.placements.extend(placements);
        }
        cursor
    }

    /// (pane, mark, heading, phase, shown) for each agent of the current
    /// window, when there is more than one; nothing otherwise.
    fn pane_tabs(&self, shown: &str) -> Vec<(String, &'static str, String, Phase, bool)> {
        let Some(window) = self.current_window() else { return Vec::new() };
        let agents = self.window_agents(&window.id);
        if agents.len() < 2 {
            return Vec::new();
        }
        agents
            .into_iter()
            .map(|a| (a.pane.clone(), crate::rail::kind_mark(&a.kind).0, self.agent_heading(a), a.phase, a.pane == shown))
            .collect()
    }

    pub fn chat_hit(&self, at: Position) -> Option<Target> {
        self.chat.hits.iter().rev().find(|(r, _)| r.contains(at)).map(|(_, t)| t.clone())
    }

    pub fn act(&mut self, pane: &str, target: Target) {
        match target {
            Target::Fold(key) | Target::Row(key) => {
                if let Some(page) = self.h.chat.pages.get_mut(pane) {
                    if !page.open.remove(&key) {
                        page.open.insert(key);
                    }
                }
            }
            // A link or path may carry a guard placeholder (an address the
            // model saw as `⟦ip:…⟧`); what is opened or copied is the real
            // value, as the page shows it.
            Target::Link(url) => {
                let url = super::text::reveal(&url, &self.h.chat.values);
                let local = std::env::var_os("SSH_CONNECTION").is_none();
                let web = url.to_ascii_lowercase().starts_with("https://") || url.to_ascii_lowercase().starts_with("http://");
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
            // The TUI runs on the host the agent is on, so a path in a reply
            // is a path here. Over ssh the person's screen is elsewhere and
            // `open` would show it to nobody, so it is copied instead.
            Target::OpenFile(path) => {
                let path = super::text::reveal(&path, &self.h.chat.values);
                if std::env::var_os("SSH_CONNECTION").is_some() || self.h.tmux.is_remote() {
                    self.copy_to_clipboard(&path);
                    self.status = Some(("Path copied".into(), false));
                } else if let Some(found) = existing_path(&path) {
                    let _ = std::process::Command::new("/usr/bin/open")
                        .arg("--")
                        .arg(&found)
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .spawn()
                        .map(|mut c| std::thread::spawn(move || c.wait()));
                } else {
                    self.status = Some((format!("{path} does not exist on this machine"), true));
                }
            }
            Target::Guard(token) => {
                if let Some(value) = self.h.chat.values.get(&token).cloned() {
                    self.copy_to_clipboard(&value);
                    self.status = Some(("Copied the real value".into(), false));
                }
            }
            Target::Pane(to) => {
                if let Some(w) = self.current_window().cloned() {
                    self.select_pane(&w.session, &w.id, &to);
                }
            }
            Target::Conversation(other_id) => {
                let found = self.h.chat.agents.iter().find(|a| a.conversation.as_deref() == Some(&other_id)).map(|a| (a.window.clone(), a.pane.clone()));
                match found.and_then(|(window, to)| Some((self.window(&window)?.session.clone(), window, to))) {
                    Some((session, window, to)) => self.select_pane(&session, &window, &to),
                    None => self.status = Some(("The original is not open in any window; /resume lists it".into(), false)),
                }
            }
            Target::Earlier => self.load_earlier(pane),
            // Over one pane of a split window, only that pane's page gives
            // way to its terminal.
            Target::Terminal => {
                if self.tiles().is_some() {
                    self.toggle_pane_view(pane);
                } else if let Some(w) = self.current_window().map(|w| w.id.clone()) {
                    self.toggle_chat(&w);
                }
            }
            Target::Zoom => self.run_action(crate::Action::Zoom { pane: pane.to_string() }),
            Target::Stop => self.interrupt(pane),
            Target::Approve(n) => self.answer(pane, n),
            Target::Choose(n) => self.choose(pane, Some(n)),
            Target::Submit => self.choose(pane, None),
            Target::PanelKey(k) => self.panel_key(pane, k),
            Target::Send => self.send_message(pane),
            Target::Tune(what) => self.tune(pane, what),
            Target::ResumeCard(card_action) => self.do_card_action(pane, card_action),
        }
    }

    pub fn chat_mouse(&mut self, pane: &str, mouse: MouseEvent, area: Rect) {
        let at = Position { x: mouse.column, y: mouse.row };
        match mouse.kind {
            MouseEventKind::Moved => self.chat.hover = self.chat_hit(at),
            MouseEventKind::ScrollUp if self.scroll_card(pane, self.chat_hit(at).as_ref(), -1) => {}
            MouseEventKind::ScrollDown if self.scroll_card(pane, self.chat_hit(at).as_ref(), 1) => {}
            MouseEventKind::ScrollUp => {
                if let Some(page) = self.h.chat.pages.get_mut(pane) {
                    page.scroll += 3;
                    let at_top = page.scroll + 3 >= page.last_height.saturating_sub(area.height as usize / 2);
                    if at_top && page.earlier {
                        self.load_earlier(pane);
                    }
                }
            }
            MouseEventKind::ScrollDown => {
                if let Some(page) = self.h.chat.pages.get_mut(pane) {
                    page.scroll = page.scroll.saturating_sub(3);
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(page) = self.h.chat.pages.get_mut(pane) {
                    page.notice = None;
                }
                if let Some(target) = self.chat_hit(at) {
                    if let Some(page) = self.h.chat.pages.get_mut(pane) {
                        page.selection = None;
                    }
                    return self.act(pane, target);
                }
                let Some(page) = self.h.chat.pages.get_mut(pane) else { return };
                // In the draft: the cursor goes where the click landed, as
                // in an editor, and a drag from there selects.
                if let Some(place) = composer_place(page, at, false) {
                    page.selection = None;
                    page.esc_armed = false;
                    let count = match page.composer_press {
                        Some((when, was, n)) if was == place && when.elapsed() < std::time::Duration::from_millis(400) => n % 3 + 1,
                        _ => 1,
                    };
                    page.composer_press = Some((std::time::Instant::now(), place, count));
                    page.composer_selecting = count == 1;
                    match count {
                        1 => page.composer.press(place, mouse.modifiers.contains(ratatui::crossterm::event::KeyModifiers::SHIFT)),
                        n => page.composer.select_around(place, n == 3),
                    }
                    return;
                }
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
                let Some(page) = self.h.chat.pages.get_mut(pane) else { return };
                if page.composer_selecting {
                    if let Some(place) = composer_place(page, at, true) {
                        page.composer.drag_to(place);
                    }
                    return;
                }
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
                let Some(page) = self.h.chat.pages.get_mut(pane) else { return };
                page.composer_selecting = false;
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
                let Some(w) = self.page_window(pane) else { return };
                let (session, window) = (w.session.clone(), w.id.clone());
                let (selected, message, fork) = match self.h.chat.pages.get(pane) {
                    Some(page) => {
                        let origin = page_position(page, at, false).and_then(|(line, _)| page.origins.get(line).copied().flatten());
                        let message = origin.and_then(|i| page.sources.get(i).cloned()).filter(|text| !text.is_empty());
                        let fork = origin.and_then(|i| page.fork_cuts.get(i).cloned()).flatten();
                        (page.selection.is_some_and(|(a, b)| a != b), message, fork)
                    }
                    None => (false, None, None),
                };
                let target = MenuFor::Chat { session, window, pane: pane.to_string(), selected, message, fork };
                self.reload_projects();
                self.overlay = Some(Overlay::Menu(Menu::new(at), target, Some(at)));
            }
            _ => {}
        }
    }

    /// Copies the selection to the clipboard (OSC 52, which reaches the
    /// machine the terminal is on, over ssh too) and says how much.
    pub fn copy_selection(&mut self, pane: &str) {
        let Some(page) = self.h.chat.pages.get(pane) else { return };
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
        // A Cmd key reaches here only when the terminal has no binding of
        // its own for it. The draft takes Cmd+A, C, X and the arrows; no
        // other one may answer a dock or choose in a picker as if Cmd were
        // not held.
        let cmd = key.modifiers.contains(ratatui::crossterm::event::KeyModifiers::SUPER);
        if cmd && !matches!(key.code, KeyCode::Char('a' | 'c' | 'x') | KeyCode::Left | KeyCode::Right | KeyCode::Up | KeyCode::Down) {
            return;
        }
        let Some(page) = self.h.chat.pages.get_mut(pane) else { return };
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
        // Text selected in the draft: Ctrl+C copies it instead of clearing
        // the draft, and so does Cmd+C when the terminal passes it on; Cmd+X
        // copies it and takes it out.
        if let Some(text) = page.composer.selected_text() {
            use ratatui::crossterm::event::KeyModifiers as M;
            let ctrl = key.modifiers.contains(M::CONTROL);
            let cmd = key.modifiers.contains(M::SUPER);
            match key.code {
                KeyCode::Char('c') if ctrl || cmd => {
                    self.copy_to_clipboard(&text);
                    self.status = Some(("Copied".into(), false));
                    return;
                }
                KeyCode::Char('x') if cmd => {
                    page.composer.delete_selection();
                    self.copy_to_clipboard(&text);
                    self.status = Some(("Cut".into(), false));
                    return;
                }
                _ => {}
            }
        }
        if page.resume_card.is_some() {
            return self.resume_card_key(pane, key);
        }
        if page.tuner.is_some() && !matches!(key.code, KeyCode::PageUp | KeyCode::PageDown) {
            return self.tuner_key(pane, key);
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
            // Esc with part of the draft selected only lets the selection go.
            if page.composer.selection().is_some() {
                page.composer.drop_selection();
                return;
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
        // Tab or → on an empty composer takes Claude's suggestion into it.
        // Only the composer changes: no key goes to the pane, where a Tab
        // would turn thinking on or off.
        if matches!(key.code, KeyCode::Tab | KeyCode::Right) && key.modifiers.is_empty() {
            if let Some(offer) = page.suggestion().map(str::to_string) {
                page.composer.insert(&offer);
                return;
            }
        }
        if let Edit::Send = page.composer.on_key(key) {
            self.send_message(pane);
        }
    }

    pub fn chat_paste(&mut self, pane: &str, text: &str) {
        if self.paste_into_card(pane, text) {
            return;
        }
        if let Some(page) = self.h.chat.pages.get_mut(pane) {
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
            Some(Target::Tune(super::tuner::Tune::Open)) => vec![("Switch the model and effort (Ctrl-] e)".into(), Style::new())],
            Some(Target::Zoom) => vec![("This pane alone, or every pane of the window back — tmux's zoom (Ctrl-] z)".into(), Style::new())],
            Some(Target::Pane(_)) => vec![("Show this pane's conversation (makes it tmux's active pane)".into(), Style::new())],
            Some(Target::Conversation(_)) => vec![("Go to the conversation this one was copied from".into(), Style::new())],
            Some(Target::Link(url)) => vec![(url, Style::new())],
            Some(Target::OpenFile(path)) => vec![(path, Style::new()), ("Click to open it".into(), Style::new().fg(self.paint().dim()))],
            _ => Vec::new(),
        }
    }
}

/// The file or folder `raw` names on this machine: `~/` is the home folder,
/// and a `:12` or `:12:5` (a line, as compilers and grep print it) or a
/// `#L12` is dropped when the name with it is not there.
fn existing_path(raw: &str) -> Option<std::path::PathBuf> {
    let expand = |s: &str| match s.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(rest)),
        None => Some(std::path::PathBuf::from(s)),
    };
    let mut candidates = vec![raw.to_string()];
    if let Some((head, _)) = raw.split_once("#L") {
        candidates.push(head.to_string());
    }
    let mut s = raw;
    for _ in 0..2 {
        match s.rsplit_once(':') {
            Some((head, tail)) if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) => {
                candidates.push(head.to_string());
                s = head;
            }
            _ => break,
        }
    }
    candidates.into_iter().filter_map(|c| expand(&c)).find(|p| p.exists())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::vte::ansi::Rgb;

    fn paint() -> Paint {
        Paint::new(Rgb { r: 220, g: 220, b: 220 }, Rgb { r: 20, g: 20, b: 20 }, true)
    }

    fn text_of(lines: &[Line]) -> Vec<String> {
        lines.iter().map(|l| l.runs.iter().map(|r| r.text.as_str()).collect::<String>()).collect()
    }

    fn user(key: &str, queued: bool, at: i64, previous_at: Option<i64>, cache_expired: Option<bool>) -> Element {
        Element::Row(Row::User { key: key.into(), text: "hi".into(), queued, at: Some(at), previous_at, cache_expired, number: None, previous_turn: None })
    }

    #[test]
    fn a_message_is_a_frame_with_the_time_and_copy_on_its_bottom_edge() {
        let values = HashMap::new();
        let mut g = Ctx::new(&values, paint());
        let f = Frame { time: Some("14:32".into()), ..Frame::default() };
        let lines = user_box("fix the rail", 40, &mut g, &f);
        assert_eq!(
            text_of(&lines),
            vec![
                "                     ╭─────────────────╮",
                "                     │ fix the rail    │",
                "                     ╰── 14:32 · Copy ─╯",
            ]
        );
        // Copy carries the message; the frame is never part of a selection.
        let copy = lines[2].runs.iter().find_map(|r| match &r.target {
            Some(Target::Copy(t)) => Some(t.clone()),
            _ => None,
        });
        assert_eq!(copy.as_deref(), Some("fix the rail"));
        let copied: String = lines[1].runs.iter().filter(|r| r.copy).map(|r| r.text.as_str()).collect();
        assert_eq!(copied, "fix the rail");
    }

    #[test]
    fn labels_that_do_not_fit_go_and_copy_stays() {
        let values = HashMap::new();
        let mut g = Ctx::new(&values, paint());
        let style = Style::new();
        let f = Frame {
            time: Some("14:32".into()),
            note: vec![("#12".into(), style), (" · 2h since last · cache expired".into(), style)],
            ..Frame::default()
        };
        let lines = text_of(&user_box("ok", 20, &mut g, &f));
        assert!(lines.iter().all(|l| str_width(l) <= 20), "{lines:?}");
        assert!(lines[0].contains("#12") && !lines[0].contains("cache"), "{lines:?}");
        assert!(lines[2].contains("14:32 · Copy"), "{lines:?}");
    }

    fn numbered(key: &str, queued: bool, at: i64, previous_at: Option<i64>, n: u64, previous_turn: Option<rows::Turn>) -> Element {
        Element::Row(Row::User { key: key.into(), text: "hi".into(), queued, at: Some(at), previous_at, cache_expired: None, number: Some(n), previous_turn })
    }

    fn reply(key: &str, text: &str) -> Element {
        Element::Row(Row::Agent { key: key.into(), text: text.into() })
    }

    #[test]
    fn a_turn_that_lost_the_cache_is_drawn_in_the_warning_colour() {
        let footer = |lost| Footer {
            key: "turn:u".into(),
            took: None,
            end: None,
            live: Vec::new(),
            running: false,
            stop: None,
            turn: Some(rows::Turn { requests: 1, input: 170_000, output: 1200, cache_lost: lost, ..Default::default() }),
            copy: String::new(),
        };
        let lost = footer_lines(&footer(1), 30, paint(), false);
        // Kept however narrow the page: it is the reason for the colour.
        assert!(text_of(&lost)[0].starts_with("╰─ cache lost · "), "{:?}", text_of(&lost));
        let warn = paint().warn();
        let runs = &lost[0].runs;
        assert!(runs[..runs.len() - 1].iter().all(|r| r.style.fg == Some(warn)));
        // Copy keeps its own colour, and a first turn's 0% is not a loss.
        assert_ne!(runs.last().unwrap().style.fg, Some(warn));
        let first = footer_lines(&footer(0), 100, paint(), false);
        assert_eq!(text_of(&first)[0], "╰─ in 170k · 0% cached · out 1.2k · 1 req · Copy");
        assert!(first[0].runs.iter().all(|r| r.style.fg != Some(warn)));
        assert_eq!(text_of(&footer_lines(&footer(2), 100, paint(), false))[0], "╰─ in 170k · cache lost 2× · 0% cached · out 1.2k · 1 req · Copy");
        // The model that wrote the reply, kept ahead of the token counts.
        let mut f = footer(0);
        f.turn.as_mut().unwrap().reply_model = Some("gemini-4-hydrogen-high".into());
        assert_eq!(text_of(&footer_lines(&f, 100, paint(), false))[0], "╰─ gemini-4-hydrogen-high · in 170k · 0% cached · out 1.2k · 1 req · Copy");
        assert!(text_of(&footer_lines(&f, 40, paint(), false))[0].contains("gemini-4-hydrogen-high"));
    }

    #[test]
    fn a_turn_ends_with_its_own_edge_and_a_queued_message_stays_inside_it() {
        let turn = rows::Turn { requests: 3, input: 1_200_000, cache_read: 1_164_000, output: 3100, timed_output: 3100, model_ms: 50_000, ..Default::default() };
        let els = vec![
            numbered("u1", false, 1000, None, 3, None),
            reply("a1", "looking"),
            numbered("q", true, 1100, Some(1090), 4, None),
            reply("a2", "both done"),
            numbered("u2", false, 9000, Some(1192), 5, Some(turn.clone())),
            reply("a3", "running tests"),
        ];
        let status = rows::Status { last_at: Some(9600), ..Default::default() };
        let values = HashMap::new();
        let (frames, footers, ticking) = frames(&els, true, None, None, Some(&status), 9541, paint(), &values);
        // Numbers on the frames; no length on them any more.
        assert_eq!(frames[&2].note[0].0, "#4");
        // Handed to the agent already: drawn as sent, marked mid-turn.
        assert!(!frames[&2].pending);
        assert_eq!(frames[&2].state.as_ref().map(|(t, _)| t.as_str()), Some("mid-turn"));
        // One edge after the turn's last row — after the queued message's
        // answer, not after the first reply.
        assert!(!footers.contains_key(&1));
        let f = &footers[&3];
        assert_eq!(f.took.as_ref().map(|(t, _)| t.as_str()), Some("took 3m12s"));
        assert_eq!(f.copy, "looking\n\nboth done");
        assert_eq!(f.turn.as_ref(), Some(&turn));
        let line = text_of(&footer_lines(f, 100, paint(), false))[0].clone();
        assert_eq!(line, "╰─ took 3m12s · 00:00 · in 1.2M · 97% cached · out 3.1k · 62 tok/s · 3 req · Copy".replace("00:00", &clock(1192, 9541)));
        // Narrow: the least used go first, Copy stays.
        let narrow = text_of(&footer_lines(f, 40, paint(), false))[0].clone();
        assert!(narrow.starts_with("╰─ took 3m12s") && narrow.ends_with("Copy") && str_width(&narrow) <= 40, "{narrow}");
        // The running turn: a clock, and the page wakes each second.
        assert_eq!(footers[&5].took.as_ref().map(|(t, _)| t.as_str()), Some("⠙ working 9m01s"));
        assert!(ticking);
    }

    /// One line says the agent is working: its own words, then the turn's
    /// figures (the owner, 2026-12-30).
    #[test]
    fn a_running_turns_edge_is_the_agents_own_line_and_the_figures() {
        let turn = rows::Turn { requests: 2, input: 540_000, cache_read: 534_600, output: 930, timed_output: 930, model_ms: 35_800, cost_micros: Some(130_000), ..Default::default() };
        let els = vec![numbered("u1", false, 1000, None, 1, None), reply("a1", "looking")];
        let status = rows::Status { turn: Some(turn), ..Default::default() };
        let values = HashMap::new();
        let said = ("Honking…".to_string(), Some("42s · ↓ 1.3k tokens · thinking with xhigh effort".to_string()));
        let edge = |activity, stop: bool, width| {
            let (_, footers, _) = frames(&els, true, activity, stop.then_some("Esc: Stop"), Some(&status), 1040, paint(), &values);
            let lines = footer_lines(&footers[&1], width, paint(), false);
            (text_of(&lines)[0].clone(), lines[0].runs.iter().any(|r| r.target == Some(Target::Stop)))
        };
        let (line, stops) = edge(Some(&said), true, 160);
        assert_eq!(line, "╰─ ⠋ Honking… 42s · ↓ 1.3k tokens · thinking with xhigh effort · in 540k · 99% cached · out 930 · 26 tok/s · $0.13 · 2 req · Esc: Stop · Copy");
        assert!(stops);
        // Narrow, the figures go before the agent's word, its clock and Stop.
        for width in [100, 75, 40] {
            let (line, stops) = edge(Some(&said), true, width);
            assert!(line.starts_with("╰─ ⠋ Honking… 42s · ") && line.ends_with("Esc: Stop · Copy") && stops, "{line}");
            assert!(str_width(&line) <= width, "{line}");
        }
        // Another agent has no Stop, and with nothing read from the screen
        // the edge keeps its own clock.
        assert!(!edge(Some(&said), false, 160).1);
        assert!(edge(None, false, 160).0.starts_with("╰─ ⠋ working 40s · in 540k · "));
    }

    #[test]
    fn the_edge_goes_above_a_compaction_that_came_after_the_turn() {
        let els = vec![
            numbered("u1", false, 1000, None, 1, None),
            reply("a1", "done"),
            Element::Row(Row::Note { key: "c".into(), text: COMPACTED.into(), conversation: None }),
        ];
        let status = rows::Status { last_at: Some(1070), turn: Some(rows::Turn { requests: 1, ..Default::default() }), ..Default::default() };
        let values = HashMap::new();
        let (_, footers, _) = frames(&els, false, None, None, Some(&status), 5000, paint(), &values);
        assert_eq!(footers.keys().collect::<Vec<_>>(), [&1]);
        assert_eq!(footers[&1].took.as_ref().map(|(t, _)| t.as_str()), Some("took 1m10s"));
    }

    /// Nor is the line where a copy leaves its original: the turn before it
    /// ends above that line.
    #[test]
    fn a_copys_first_line_is_under_the_turn_before_it() {
        let els = [
            numbered("u1", false, 1000, None, 1, None),
            reply("a1", "done"),
            Element::Row(Row::Note { key: "fork-s".into(), text: "Forked".into(), conversation: Some("s".into()) }),
        ];
        let status = rows::Status { last_at: Some(1070), turn: Some(rows::Turn { requests: 1, ..Default::default() }), ..Default::default() };
        let (_, footers, _) = frames(&els, false, None, None, Some(&status), 5000, paint(), &HashMap::new());
        assert_eq!(footers.keys().collect::<Vec<_>>(), [&1]);
    }

    #[test]
    fn dollars_read_short() {
        assert_eq!([4_000, 420_000, 12_300_000, 140_400_000].map(dollars), ["<$0.01", "$0.42", "$12.30", "$140"]);
    }

    #[test]
    fn tokens_read_short() {
        assert_eq!([980, 3_100, 31_000, 1_200_000, 12_000_000].map(tokens), ["980", "3.1k", "31k", "1.2M", "12M"]);
    }

    #[test]
    fn replies_keep_a_reading_width() {
        assert_eq!([140, 100, 80, 60].map(reply_width), [100, 80, 72, 60]);
    }

    #[test]
    fn lengths_read_as_a_person_says_them() {
        assert_eq!((span(41), span(192), span(3900)), ("41s".into(), "3m12s".into(), "1h05m".into()));
        assert_eq!((away(30), away(2700), away(7300), away(3 * 86_400)), ("1m".into(), "45m".into(), "2h".into(), "3d".into()));
    }

    fn screen_line(suggestion: &str) -> crate::agents::Screen {
        let line = format!(r#"{{"t":"screen","pane":"%1","kind":"claude","prompt":true,"suggestion":{suggestion}}}"#);
        crate::agents::Screen::parse(&crate::agents::object(&line).unwrap())
    }

    #[test]
    fn claudes_suggestion_is_offered_only_on_an_empty_composer() {
        let agents = crate::agents::object(r#"{"t":"agents","agents":[{"pane":"%1","window":"@1","kind":"claude","state":"idle","since":5}]}"#).unwrap();
        let agent = crate::agents::parse_agents(&agents).into_iter().next();
        let mut page = Page::new("%1".into(), agent);
        page.screen = screen_line(r#""看到了""#);
        assert_eq!(page.suggestion(), Some("看到了"));
        page.composer.insert("x");
        assert_eq!(page.suggestion(), None, "offered over a draft");
        page.composer.clear();
        page.screen = screen_line("null");
        assert_eq!(page.suggestion(), None);
        page.screen = screen_line(r#""  ""#);
        assert_eq!(page.suggestion(), None, "a blank one");
        // No agent to send to: nothing to offer.
        let mut gone = Page::new("%2".into(), None);
        gone.screen = screen_line(r#""看到了""#);
        assert_eq!(gone.suggestion(), None);
    }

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
