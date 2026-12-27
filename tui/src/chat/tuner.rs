//! The model and effort of the page's agent: the card over the composer that
//! picks them, and the two words on the status line that say them and open
//! it.
//!
//! The list and the switch are attache-host's (`models`, `model`); this file
//! draws them and names commands. Nothing here says a switch happened before
//! the agent has: until then the card says it is switching.
//!
//! The effort is a row of bars, one per level, that rise as the level does.
//! What Orca's slider taught (read from its source, 2026-12-27): the levels
//! keep their places whichever model is under the cursor, so the bars do not
//! jump while going down the list, and a level the model lacks is only dimmed.

use std::time::{Duration, Instant};

use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::style::{Color, Modifier, Style};
use serde_json::Value;

use super::text::{str_width, Line, Paint, Run, Target};
use crate::agents;
use crate::host::Request;
use crate::App;

/// From least to most; attache-host's order.
const LEVELS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
/// How long the bars take to a new level, and the light over a new model's
/// name to cross it.
const GLIDE: Duration = Duration::from_millis(180);
const LANDED: Duration = Duration::from_millis(900);
/// Models listed at once.
const ROWS: usize = 6;

fn rank(level: &str) -> usize {
    LEVELS.iter().position(|l| *l == level).unwrap_or(0)
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tune {
    Open,
    Row(usize),
    Level(&'static str),
    Apply,
    Close,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub id: String,
    pub label: String,
    pub about: String,
    pub efforts: Vec<&'static str>,
    pub older: bool,
}

pub struct List {
    models: Vec<Model>,
    /// Every level any of them has, in order: the bars' places.
    scale: Vec<&'static str>,
    /// The agent saves a choice as its default (agy); Claude is switched
    /// for the one conversation.
    saves: bool,
}

impl List {
    pub fn parse(lines: &[String]) -> Result<List, String> {
        let o = lines.iter().find_map(|l| agents::object(l)).ok_or("This host's attache-host is too old to switch models")?;
        let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let Some(rows) = o.get("models").and_then(Value::as_array) else {
            return Err(why(o.get("why").and_then(Value::as_str).unwrap_or(""), None));
        };
        let models: Vec<Model> = rows
            .iter()
            .map(|m| Model {
                id: text(m, "id"),
                label: text(m, "label"),
                about: text(m, "about"),
                efforts: m
                    .get("efforts")
                    .and_then(Value::as_array)
                    .map(|l| LEVELS.into_iter().filter(|k| l.iter().any(|e| e == k)).collect())
                    .unwrap_or_default(),
                older: m.get("older").and_then(Value::as_bool).unwrap_or(false),
            })
            .filter(|m| !m.id.is_empty())
            .collect();
        if models.is_empty() {
            return Err(why("no_answer", None));
        }
        let scale = LEVELS.into_iter().filter(|l| models.iter().any(|m| m.efforts.contains(l))).collect();
        Ok(List { models, scale, saves: o.get("scope").and_then(Value::as_str) == Some("default") })
    }
}

pub enum Stage {
    Choosing,
    Switching(Instant),
    /// Claude asks before it leaves a cached conversation's model: its words.
    Asking(String),
}

pub struct Tuner {
    list: Option<List>,
    row: usize,
    /// None until the page knows the agent's level or the person picks one.
    level: Option<&'static str>,
    /// Where the bars were when the level last changed, and when that was.
    glide: (f32, Instant),
    pub stage: Stage,
    note: Option<String>,
    /// What the agent is on, as the status line said when the card opened.
    now: (Option<String>, Option<String>),
}

/// A switch the agent confirmed, shown until its own record says it.
pub struct Picked {
    pub model: String,
    pub level: Option<String>,
    pub at: Instant,
    /// What the status said then: a status that says anything else is newer.
    pub was: (Option<String>, Option<String>),
}

impl Tuner {
    fn new(now: (Option<String>, Option<String>)) -> Tuner {
        let level = now.1.as_deref().and_then(|l| LEVELS.into_iter().find(|k| *k == l));
        Tuner { list: None, row: 0, level, glide: (0.0, Instant::now()), stage: Stage::Choosing, note: None, now }
    }

    pub fn switching(&self) -> bool {
        matches!(self.stage, Stage::Switching(_))
    }

    fn fill(&mut self, list: Result<List, String>) {
        match list {
            Ok(list) => {
                self.row = list.models.iter().position(|m| Some(&m.label) == self.now.0.as_ref()).unwrap_or(0);
                self.list = Some(list);
                self.glide = (0.0, Instant::now());
            }
            Err(e) => self.note = Some(e),
        }
    }

    fn model(&self) -> Option<&Model> {
        self.list.as_ref()?.models.get(self.row)
    }

    /// The level the model under the cursor would run at: the one picked, or
    /// the nearest below it that this model has.
    fn effective(&self) -> Option<&'static str> {
        let (want, m) = (rank(self.level?), self.model()?);
        m.efforts.iter().rev().find(|e| rank(e) <= want).or(m.efforts.first()).copied()
    }

    /// How many bars are lit, moving smoothly to a new level.
    fn energy(&self, now: Instant) -> f32 {
        let to = self.lit();
        let t = (now.saturating_duration_since(self.glide.1).as_secs_f32() / GLIDE.as_secs_f32()).min(1.0);
        self.glide.0 + (to - self.glide.0) * (1.0 - (1.0 - t).powi(3))
    }

    fn lit(&self) -> f32 {
        let Some(list) = &self.list else { return 0.0 };
        self.effective().and_then(|e| list.scale.iter().position(|l| *l == e)).map_or(0.0, |i| i as f32 + 1.0)
    }

    fn change(&mut self, f: impl FnOnce(&mut Tuner)) {
        let from = self.energy(Instant::now());
        f(self);
        self.glide = (from, Instant::now());
        self.note = None;
    }

    fn step_row(&mut self, down: bool) {
        let n = self.list.as_ref().map_or(0, |l| l.models.len());
        if n > 0 {
            self.change(|t| t.row = if down { (t.row + 1).min(n - 1) } else { t.row.saturating_sub(1) });
        }
    }

    fn step_level(&mut self, up: bool) {
        let Some(m) = self.model() else { return };
        let at = self.effective().and_then(|e| m.efforts.iter().position(|x| *x == e));
        let to = match at {
            Some(i) if up => (i + 1).min(m.efforts.len() - 1),
            Some(i) => i.saturating_sub(1),
            None if m.efforts.is_empty() => return,
            None => m.efforts.len() / 2,
        };
        let level = m.efforts[to];
        self.change(|t| t.level = Some(level));
    }

    fn moving(&self, now: Instant) -> bool {
        self.switching() || (self.list.is_some() && now.saturating_duration_since(self.glide.1) < GLIDE)
    }

    /// The card, `width` cells wide, in at most `room` rows.
    pub fn lines(&self, width: usize, room: usize, paint: Paint, now: Instant) -> Vec<Line> {
        let (dim, faint) = (Style::new().fg(paint.dim()), Style::new().fg(paint.faint()));
        let accent = Style::new().fg(paint.accent());
        let bold = Style::new().add_modifier(Modifier::BOLD);
        // The rest of a row takes the ground of its last run, and a model's is
        // the model's too, so the pointer lights it as far as the choice does.
        let row = |mut runs: Vec<Run>| {
            let ground = runs.last().and_then(|r| r.style.bg).unwrap_or(paint.card());
            let target = runs.last().and_then(|r| r.target.clone()).filter(|t| matches!(t, Target::Tune(Tune::Row(_))));
            runs.insert(0, Run::decor("  ", Style::new()));
            let mut left = width;
            for r in &mut runs {
                r.copy = false;
                r.text = cut_to(&r.text, left);
                left = left.saturating_sub(str_width(&r.text));
                r.style = r.style.bg(r.style.bg.unwrap_or(paint.card()));
            }
            runs.push(Run { target, ..Run::decor(" ".repeat(left), Style::new().bg(ground)) });
            Line::of(runs)
        };
        let mut out = Vec::new();
        let Some(list) = &self.list else {
            let (text, style) = match &self.note {
                Some(n) => (n.clone(), Style::new().fg(paint.amber())),
                None => ("Asking the agent for its models…".into(), dim),
            };
            return vec![row(vec![Run::new(text, style)]), row(vec![Run::new("Esc: Close", accent).on(Target::Tune(Tune::Close))])];
        };
        if let Stage::Asking(words) = &self.stage {
            out.push(row(vec![Run::new(format!("Switch to {}?", self.model().map_or("", |m| &m.label)), bold)]));
            for l in super::text::wrap(&[Run::new(words.clone(), Style::new().fg(paint.amber()))], width.saturating_sub(4).max(10), &[], &[]) {
                out.push(row(l.runs));
            }
            out.push(row(vec![
                Run::new("Enter: Switch", accent.add_modifier(Modifier::BOLD)).on(Target::Tune(Tune::Apply)),
                Run::new("   ", dim),
                Run::new("Esc: Keep this model", accent).on(Target::Tune(Tune::Close)),
            ]));
            return out;
        }

        let scope = if list.saves { "also the default for new sessions" } else { "this session only" };
        out.push(row(vec![Run::new("Model", bold), Run::new(format!("  {scope}"), dim)]));
        // The bars give up their height before the list gives up a row.
        let airy = room >= ROWS + 9;
        let bars = if room >= 13 { 3 } else { 1 };
        let shown = ROWS.min(room.saturating_sub(bars + if airy { 6 } else { 4 }).max(1)).min(list.models.len());
        let first = self.row.saturating_sub(shown - 1).max(self.row.saturating_sub(shown / 2)).min(list.models.len() - shown);
        let name_w = list.models.iter().map(|m| str_width(&m.label)).max().unwrap_or(0);
        for (i, m) in list.models.iter().enumerate().skip(first).take(shown) {
            let on = i == self.row;
            let ground = if on { paint.selection() } else { paint.card() };
            let name = if on { bold } else if m.older { dim } else { Style::new() };
            let current = Some(&m.label) == self.now.0.as_ref();
            let more = match i {
                _ if i == first && first > 0 => format!("  ↑ {first}"),
                _ if i + 1 == first + shown && i + 1 < list.models.len() => format!("  ↓ {}", list.models.len() - i - 1),
                _ => String::new(),
            };
            let target = Target::Tune(Tune::Row(i));
            let pad = " ".repeat(name_w - str_width(&m.label) + 2);
            out.push(row(vec![
                Run::new(if on { "❯ " } else { "  " }, accent.bg(ground)).on(target.clone()),
                Run::new(format!("{}{pad}", m.label), name.bg(ground)).on(target.clone()),
                Run::new(if current { "● now  " } else { "       " }, Style::new().fg(paint.green()).bg(ground)).on(target.clone()),
                Run::new(m.about.clone(), dim.bg(ground)).on(target),
                Run::new(more, faint.bg(ground)).on(Target::Tune(Tune::Row(i))),
            ]));
        }
        let gap = || row(vec![Run::decor("", Style::new())]);
        if airy {
            out.push(gap());
        }
        self.bars(list, bars, width, paint, now, &row, &mut out);
        let note = match (&self.stage, &self.note) {
            (Stage::Switching(_), _) => vec![Run::new("Switching; waiting for the agent to say so…", dim)],
            (_, Some(n)) => vec![Run::new(n.clone(), Style::new().fg(paint.amber()))],
            _ => vec![
                Run::new("↑↓ model   ←→ effort   ", dim),
                Run::new("Enter: Switch", accent.add_modifier(Modifier::BOLD)).on(Target::Tune(Tune::Apply)),
                Run::new("   ", dim),
                Run::new("Esc: Close", accent).on(Target::Tune(Tune::Close)),
            ],
        };
        if airy {
            out.push(gap());
        }
        out.push(row(note));
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn bars(&self, list: &List, height: usize, width: usize, paint: Paint, now: Instant, row: &dyn Fn(Vec<Run>) -> Line, out: &mut Vec<Line>) {
        let n = list.scale.len();
        if n == 0 {
            return;
        }
        const LEAD: &str = "Effort  ";
        let slot = (width.saturating_sub(LEAD.len() + 4) / n).clamp(3, 9);
        let energy = self.energy(now);
        let model = self.model();
        let effective = self.effective();
        let has = |l: &str| model.is_some_and(|m| m.efforts.iter().any(|e| *e == l));
        let wave = match self.stage {
            Stage::Switching(since) => Some(now.saturating_duration_since(since).as_secs_f32()),
            _ => None,
        };
        for r in (0..height).rev() {
            let mut runs = vec![Run::new(if r == 0 { LEAD } else { "        " }, Style::new().add_modifier(Modifier::BOLD))];
            for (i, level) in list.scale.iter().enumerate() {
                let full = (i + 1) as f32 / n as f32 * (height * 8) as f32;
                let lit = (energy - i as f32).clamp(0.0, 1.0);
                // A bar not reached is there, faint, at its own height.
                let eighths = |h: f32| ((h.round() as usize).saturating_sub(r * 8)).min(8);
                let (cells, colour) = if lit > 0.0 {
                    let glow = wave.map_or(1.0, |t| 0.62 + 0.38 * (t * 7.0 - i as f32 * 0.9).sin());
                    (eighths((full * lit).max(1.0)), heat(paint, i, n, glow))
                } else {
                    (eighths(full), paint.mix(if has(level) { 0.20 } else { 0.10 }))
                };
                let glyph = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"][cells];
                let mut bar = Run::new(glyph.repeat(slot - 1), Style::new().fg(colour));
                if has(level) {
                    bar = bar.on(Target::Tune(Tune::Level(level)));
                }
                runs.push(bar);
                runs.push(Run::new(" ", Style::new()));
            }
            out.push(row(runs));
        }
        let mut names = vec![Run::new("        ", Style::new())];
        for (i, level) in list.scale.iter().enumerate() {
            let style = if Some(*level) == effective {
                Style::new().fg(heat(paint, i, n, 1.0)).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(if has(level) { paint.dim() } else { paint.mix(0.22) })
            };
            let word = cut_to(level, slot - 1);
            let pad = (slot - 1).saturating_sub(str_width(&word));
            let mut run = Run::new(format!("{}{word}{}", " ".repeat(pad / 2), " ".repeat(pad - pad / 2)), style);
            if has(level) {
                run = run.on(Target::Tune(Tune::Level(level)));
            }
            names.push(run);
            // Not the level's, as it is not under a bar: the pointer's tint
            // would be a cell wider here than above.
            names.push(Run::new(" ", Style::new()));
        }
        out.push(row(names));
    }
}

/// As much of `s` as `width` cells hold, an ellipsis last when it was cut
/// and there is room for one.
fn cut_to(s: &str, width: usize) -> String {
    if str_width(s) <= width {
        return s.to_string();
    }
    let keep = if width > 4 { width - 1 } else { width };
    let mut out = String::new();
    for c in s.chars() {
        if str_width(&out) + str_width(c.encode_utf8(&mut [0; 4])) > keep {
            break;
        }
        out.push(c);
    }
    if keep < width {
        out.push('…');
    }
    out
}

/// Cool to hot along the levels: teal, blue, violet, rose, orange.
fn heat(paint: Paint, i: usize, n: usize, glow: f32) -> Color {
    const STOPS: [(f32, f32, f32); 5] = [(70., 200., 190.), (90., 150., 250.), (165., 115., 250.), (240., 100., 170.), (255., 140., 60.)];
    let at = if n <= 1 { 0.0 } else { i as f32 / (n - 1) as f32 * 4.0 };
    let (a, b) = (STOPS[at as usize], STOPS[(at as usize + 1).min(4)]);
    let t = at.fract();
    // On a light ground the same hues, deeper; the glow fades toward it.
    let deep = if paint.dark { 1.0 } else { 0.78 };
    let mix = |a: f32, b: f32, ground: u8| {
        let c = (a + (b - a) * t) * deep;
        (ground as f32 + (c - ground as f32) * glow.clamp(0.0, 1.0)).round() as u8
    };
    paint.rgb(mix(a.0, b.0, paint.bg.r), mix(a.1, b.1, paint.bg.g), mix(a.2, b.2, paint.bg.b))
}

/// The model and effort on the status line: the name, five small bars and
/// the level. A click opens the card. A light crosses it when a switch has
/// just landed.
pub fn chip(model: &str, level: Option<&str>, landed: Option<Instant>, paint: Paint, now: Instant) -> Vec<Run> {
    let on = |r: Run| r.on(Target::Tune(Tune::Open));
    let dim = Style::new().fg(paint.dim());
    let sweep = landed.map(|at| now.saturating_duration_since(at)).filter(|d| *d < LANDED);
    let mut out = Vec::new();
    match sweep {
        Some(d) => {
            let n = model.chars().count().max(1);
            let head = d.as_secs_f32() / LANDED.as_secs_f32() * (n as f32 + 6.0) - 3.0;
            for (i, c) in model.chars().enumerate() {
                let near = (1.0 - (i as f32 - head).abs() / 3.0).max(0.0);
                let style = if near > 0.0 { Style::new().fg(heat(paint, i, n, 0.55 + 0.45 * near)).add_modifier(Modifier::BOLD) } else { dim };
                out.push(on(Run::new(c.to_string(), style)));
            }
        }
        None => out.push(on(Run::new(model.to_string(), dim))),
    }
    if let Some(level) = level {
        let lit = rank(level).saturating_sub(1);
        out.push(on(Run::new(" ", dim)));
        for (i, bar) in ["▂", "▃", "▅", "▆", "█"].into_iter().enumerate() {
            let colour = if i < lit { heat(paint, i, 5, 1.0) } else { paint.mix(0.18) };
            out.push(on(Run::new(bar, Style::new().fg(colour))));
        }
        out.push(on(Run::new(format!(" {level}"), dim)));
    }
    out
}

/// attache-host's reasons, in words.
fn why(word: &str, said: Option<&str>) -> String {
    match word {
        "working" => "The agent is working; switch when its turn ends".into(),
        "draft" => "There is unsent text in the agent's own input box; clear it in the terminal first (Ctrl-] t)".into(),
        "no_session_key" => "This Claude Code cannot switch one session alone; update it, or use /model in the terminal".into(),
        "no_such_model" => "The agent does not offer that model any more".into(),
        "no_such_effort" => "This model does not take that effort".into(),
        "no_picker" | "picker_changed" => "Claude's own model list did not answer as expected; nothing was changed".into(),
        "unconfirmed" => "The agent did not say it switched; look at its terminal (Ctrl-] t)".into(),
        "refused" => said.map_or_else(|| "The agent refused".into(), |s| format!("The agent said: {s}")),
        "not_installed" => "The agent's program was not found on this host".into(),
        "no_answer" => "The agent did not list its models; try again".into(),
        "not_supported" => "Only Claude and Antigravity can be switched from here".into(),
        other => agents::refusal(other),
    }
}

impl App {
    /// Opens the card on this pane's page and asks the host for the models.
    pub fn open_tuner(&mut self, pane: &str) {
        let cli = self.h.cli.clone();
        let Some(page) = self.h.chat.pages.get_mut(pane) else { return };
        let Some(kind) = page.agent.as_ref().map(|a| a.kind.clone()) else { return };
        page.notice = None;
        if page.tuner.as_ref().is_some_and(Tuner::switching) {
            return;
        }
        if kind != "claude" && kind != "agy" {
            page.notice = Some(why("not_supported", None));
            return;
        }
        let Some(cli) = cli else {
            page.notice = Some(agents::refusal("unreachable"));
            return;
        };
        page.tuner = Some(Tuner::new(page.model_now()));
        cli.run(vec!["models".into(), kind], Request::Models { pane: pane.to_string() }, self.events.clone());
    }

    pub fn on_models(&mut self, pane: &str, result: Result<Vec<String>, String>) {
        let Some(tuner) = self.h.chat.pages.get_mut(pane).and_then(|p| p.tuner.as_mut()) else { return };
        tuner.fill(List::parse(&result.unwrap_or_default()));
    }

    pub fn tune(&mut self, pane: &str, what: Tune) {
        if what == Tune::Open {
            let open = self.h.chat.pages.get(pane).is_some_and(|p| p.tuner.is_some());
            if !open {
                return self.open_tuner(pane);
            }
        }
        let Some(page) = self.h.chat.pages.get_mut(pane) else { return };
        let Some(tuner) = page.tuner.as_mut().filter(|t| !t.switching()) else { return };
        match what {
            Tune::Close if matches!(tuner.stage, Stage::Asking(_)) => tuner.stage = Stage::Choosing,
            Tune::Open | Tune::Close => page.tuner = None,
            Tune::Row(i) => tuner.change(|t| t.row = i),
            Tune::Level(l) => tuner.change(|t| t.level = Some(l)),
            Tune::Apply => {
                let Some(model) = tuner.model().cloned() else { return };
                let level = tuner.effective();
                let agreed = matches!(tuner.stage, Stage::Asking(_));
                let same = Some(&model.label) == tuner.now.0.as_ref() && level == tuner.now.1.as_deref();
                if same {
                    page.tuner = None;
                    return;
                }
                let Some(cli) = self.h.cli.clone() else {
                    tuner.note = Some(agents::refusal("unreachable"));
                    return;
                };
                tuner.stage = Stage::Switching(Instant::now());
                let mut args = vec!["model".into(), pane.to_string(), "--set".into(), crate::host::b64(&model.id)];
                if let Some(l) = level {
                    args.extend(["--effort".into(), l.to_string()]);
                }
                if agreed {
                    args.push("--reread".into());
                }
                let request = Request::Model { pane: pane.to_string(), model: model.label, level: level.map(str::to_string) };
                cli.run(args, request, self.events.clone());
            }
        }
    }

    pub fn on_model_set(&mut self, pane: &str, model: String, level: Option<String>, result: Result<Vec<String>, String>) {
        let Some(page) = self.h.chat.pages.get_mut(pane) else { return };
        let o = result.unwrap_or_default().iter().find_map(|l| agents::object(l)).unwrap_or_default();
        if o.get("set").and_then(Value::as_bool) == Some(true) {
            let was = page.status.as_ref().map(|s| (s.model.clone(), s.effort.clone())).unwrap_or_default();
            page.picked = Some(Picked { model, level, at: Instant::now(), was });
            page.tuner = None;
            return;
        }
        let said = o.get("said").and_then(Value::as_str);
        let word = o.get("why").and_then(Value::as_str).unwrap_or("unreachable");
        let Some(tuner) = page.tuner.as_mut() else {
            page.notice = Some(why(word, said));
            return;
        };
        tuner.stage = match (word, said) {
            ("reread", Some(words)) => Stage::Asking(words.to_string()),
            _ => {
                tuner.note = Some(why(word, said));
                Stage::Choosing
            }
        };
    }

    /// A key while the card is open; every one is the card's.
    pub fn tuner_key(&mut self, pane: &str, key: &KeyEvent) {
        let Some(tuner) = self.h.chat.pages.get_mut(pane).and_then(|p| p.tuner.as_mut()) else { return };
        if tuner.switching() {
            return;
        }
        match key.code {
            KeyCode::Esc => self.tune(pane, Tune::Close),
            KeyCode::Enter => self.tune(pane, Tune::Apply),
            _ if matches!(tuner.stage, Stage::Asking(_)) => {}
            KeyCode::Up => tuner.step_row(false),
            KeyCode::Down => tuner.step_row(true),
            KeyCode::Left => tuner.step_level(false),
            KeyCode::Right => tuner.step_level(true),
            _ => {}
        }
    }
}

impl super::Page {
    /// The model and effort the agent is on: a switch it just confirmed,
    /// else its own record.
    pub fn model_now(&self) -> (Option<String>, Option<String>) {
        if let Some(p) = &self.picked {
            return (Some(p.model.clone()), p.level.clone());
        }
        let s = self.status.as_ref();
        let model = s.and_then(|s| s.model.clone()).or_else(|| self.agent.as_ref().and_then(|a| a.model.clone()));
        let effort = s.and_then(|s| s.effort.clone());
        // agy's name ends in the level, which is said beside it.
        let model = model.map(|m| match (m.strip_suffix(')').and_then(|m| m.rsplit_once(" (")), &effort) {
            (Some((name, level)), Some(e)) if level.eq_ignore_ascii_case(e) => name.to_string(),
            _ => m,
        });
        (model, effort)
    }

    /// Whether the next frame would differ with nothing but time passing.
    pub fn animating(&self, now: Instant) -> bool {
        self.tuner.as_ref().is_some_and(|t| t.moving(now))
            || self.picked.as_ref().is_some_and(|p| now.saturating_duration_since(p.at) < LANDED)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::vte::ansi::Rgb;

    fn list() -> List {
        List::parse(&[r#"{"kind":"claude","scope":"session","models":[
            {"id":"opus","label":"Opus 5.6","about":"Complex work","efforts":["low","medium","high","xhigh","max"]},
            {"id":"four","label":"Opus 4.6","about":"Older","efforts":["low","medium","high","max"],"older":true},
            {"id":"haiku","label":"Haiku 4.5","about":"Fast","efforts":[]}]}"#
            .replace('\n', "")])
        .unwrap()
    }

    fn tuner() -> Tuner {
        let mut t = Tuner::new((Some("Opus 5.6".into()), Some("xhigh".into())));
        t.fill(Ok(list()));
        t
    }

    #[test]
    fn the_level_picked_outlives_a_model_without_it() {
        let mut t = tuner();
        assert_eq!((t.row, t.effective()), (0, Some("xhigh")));
        t.step_row(true);
        assert_eq!(t.effective(), Some("high"));
        t.step_row(true);
        assert_eq!(t.effective(), None);
        t.step_row(true);
        assert_eq!(t.row, 2, "the list does not wrap");
        t.step_row(false);
        t.step_level(true);
        assert_eq!(t.effective(), Some("max"));
        t.step_level(true);
        assert_eq!(t.effective(), Some("max"));
        t.step_row(false);
        assert_eq!(t.effective(), Some("max"));
    }

    #[test]
    fn the_card_fills_its_width_and_keeps_to_its_room() {
        let paint = Paint::new(Rgb { r: 220, g: 220, b: 220 }, Rgb { r: 20, g: 20, b: 24 }, true);
        let t = tuner();
        let later = Instant::now() + Duration::from_secs(1);
        for (width, room) in [(100, 30), (60, 13), (32, 8)] {
            let lines = t.lines(width, room, paint, later);
            assert!(lines.len() <= room, "{} rows of {room}", lines.len());
            for l in &lines {
                assert_eq!(l.width(), width);
            }
        }
        let text: Vec<String> = t.lines(100, 30, paint, later).iter().map(|l| l.runs.iter().map(|r| r.text.as_str()).collect()).collect();
        assert!(text[1].contains("❯ Opus 5.6") && text[1].contains("● now"));
        assert!(text.iter().any(|l| l.contains("████████")), "the tallest bar is whole: {text:#?}");
    }

    #[test]
    fn what_the_pointer_lights_is_a_whole_block() {
        let paint = Paint::new(Rgb { r: 220, g: 220, b: 220 }, Rgb { r: 20, g: 20, b: 24 }, true);
        for width in [100, 60, 32] {
            let lines = tuner().lines(width, 30, paint, Instant::now() + Duration::from_secs(1));
            // The cells of a row that answer for `what`, first and past the last.
            let span = |l: &Line, what: &Target| {
                let (mut x, mut at) = (0, None);
                for r in &l.runs {
                    let end = x + str_width(&r.text);
                    if r.target.as_ref() == Some(what) && end > x {
                        at = Some((at.map_or(x, |(from, _)| from), end));
                    }
                    x = end;
                }
                at
            };
            for level in ["low", "medium", "high", "xhigh", "max"] {
                let spans: Vec<_> = lines.iter().filter_map(|l| span(l, &Target::Tune(Tune::Level(level)))).collect();
                assert_eq!(spans.len(), 4, "three rows of bar and the name");
                assert!(spans.iter().all(|s| *s == spans[0]), "{level} at {width}: {spans:?}");
            }
            for i in 0..3 {
                let spans: Vec<_> = lines.iter().filter_map(|l| span(l, &Target::Tune(Tune::Row(i)))).collect();
                assert_eq!(spans, [(2, width)], "model {i}");
            }
        }
    }

    #[test]
    fn the_bars_glide_and_then_rest() {
        let mut t = tuner();
        t.glide.1 = Instant::now() - Duration::from_secs(1);
        assert_eq!(t.energy(Instant::now()), 4.0);
        t.step_level(false);
        let start = t.glide.1;
        let half = t.energy(start + GLIDE / 2);
        assert!(half > 3.0 && half < 4.0, "{half}");
        assert_eq!(t.energy(start + GLIDE), 3.0);
        assert!(t.moving(start) && !t.moving(start + GLIDE));
    }

    #[test]
    fn an_older_attache_host_is_said_to_be_one() {
        assert!(List::parse(&[]).err().unwrap().contains("too old"));
        assert!(List::parse(&[r#"{"kind":"agy","models":null,"why":"not_installed"}"#.into()]).err().unwrap().contains("not found"));
    }

    #[test]
    fn agys_level_is_said_once() {
        let mut page = super::super::Page::new("%1".into(), None);
        let mut status = |line: &str| {
            page.status = Some(super::super::rows::Status::parse(&agents::object(line).unwrap()));
            page.model_now()
        };
        assert_eq!(status(r#"{"model":"Gemini Neon (High)","effort":"high"}"#), (Some("Gemini Neon".into()), Some("high".into())));
        assert_eq!(status(r#"{"model":"Orchestrator (Neon)"}"#), (Some("Orchestrator (Neon)".into()), None));
    }
}
