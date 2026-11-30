//! The rail: sessions and their windows, the usage block under them and the
//! footer. Everything it lists is what tmux or attache-cli last said; the only
//! things it keeps of its own are which sessions are folded and which windows
//! are hidden.

use std::time::{Duration, Instant};

use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use unicode_width::UnicodeWidthStr;

use crate::overlay::{Menu, put};
use crate::sidebar::{TOOLS, Tool};
use crate::{Action, App, Drag, Layout, MenuFor, Overlay, Row, host};

pub const KEYS_HELP: &str = "Ctrl-] then:\n\
    \x20 n / p    next / previous window      1-9   that window of this session\n\
    \x20 s / S    next / previous session     c     new window\n\
    \x20 r        rename this window          h     hide it from the rail\n\
    \x20 x        kill this window (asks)     m     this window's menu\n\
    \x20 g        the Git tool on the right   Tab   move the keyboard between tmux and the tool\n\
    \x20 P        pull requests on the right  i     issues on the right (the folder's GitHub repository)\n\
    \x20 b        hide / show the rail        q     quit (tmux and everything in it keep running)\n\
    \x20 t        this window's chat / its terminal\n\
    \x20 Ctrl-]   a literal Ctrl-]\n\n\
    Mouse: click a window to open it, double-click to rename it, drag it to reorder\n\
    or into another session, right-click a window or a session for everything else.\n\
    Drag a divider to resize.";

const DIM: Color = Color::Indexed(244);
const TITLE: &str = " Attaché";

/// The tools' buttons on the title row: where each starts, right-aligned,
/// as many as fit beside the name (Git first, so a narrow rail keeps the
/// button it always had).
fn tool_buttons(rail: Rect) -> Vec<(u16, Tool, String)> {
    let room = rail.width.saturating_sub(TITLE.width() as u16 + 1);
    let mut fitting = Vec::new();
    let mut used = 0;
    for (tool, name) in TOOLS {
        let label = format!(" {name} ");
        let width = label.width() as u16;
        if used + width > room {
            break;
        }
        used += width;
        fitting.push((tool, label));
    }
    let mut x = rail.right().saturating_sub(used + 1);
    fitting
        .into_iter()
        .map(|(tool, label)| {
            let at = x;
            x += label.width() as u16;
            (at, tool, label)
        })
        .collect()
}

/// Where a dragged window would land: the session, the window it would go
/// in front of (None for the end of that session), and the row to underline.
struct DropPlan {
    session: String,
    anchor: Option<String>,
    line_row: usize,
}

pub enum UsageLine {
    Text(Vec<(String, Style)>, Option<String>),
    Bar { label: String, short: &'static str, used: f64, elapsed: Option<f64>, provider: String },
}

impl UsageLine {
    fn provider(&self) -> Option<&str> {
        match self {
            UsageLine::Text(_, about) => about.as_deref(),
            UsageLine::Bar { provider, .. } => Some(provider),
        }
    }
}

struct BarColors {
    /// The provider's brand colour: the bar and the name.
    fill: Color,
    track: Color,
    /// The ◆ at how much of the window's time has gone: near the text
    /// colour, so it stands out from both the fill and the track.
    marker: Color,
    /// The number's colour when the pace is a problem; None when it is not.
    pace: Option<Color>,
}

impl App {
    /// The rail's rows, in order, with nothing scrolled away.
    pub fn build_rows(&self) -> Vec<(Row, Line<'static>)> {
        let mut rows = vec![(Row::Title, Line::default()), (Row::Blank, Line::default())];
        for session in &self.sessions {
            rows.push((Row::Session(session.id.clone()), Line::default()));
            if self.collapsed.contains(&session.id) {
                continue;
            }
            let mut hidden = 0;
            for window in self.windows.iter().filter(|w| w.session == session.id) {
                if self.hidden.contains(&window.id) {
                    hidden += 1;
                } else {
                    rows.push((Row::Window(session.id.clone(), window.id.clone()), Line::default()));
                    if self.rail_git || self.rail_agent_text {
                        rows.push((Row::Detail(session.id.clone(), window.id.clone()), Line::default()));
                    }
                }
            }
            if hidden > 0 {
                rows.push((Row::Hidden(session.id.clone(), hidden), Line::default()));
            }
        }
        rows
    }

    fn list_height(&self, rail: Rect) -> u16 {
        let usage = self.usage_block().len() as u16;
        rail.height.saturating_sub(1 + if usage > 0 { usage + 1 } else { 0 })
    }

    pub fn draw_rail(&self, buf: &mut Buffer, rail: Rect) {
        let hl = self.highlight();
        let current_session = self.current_session();
        let current_window = self.current_window().map(|w| w.id.clone());
        let list_h = self.list_height(rail);
        let drop = match &self.drag {
            Drag::Window { session, window, over: Some(over), moved: true, .. } => {
                self.drop_plan(session, window, *over).map(|p| p.line_row)
            }
            _ => None,
        };
        let dragged = match &self.drag {
            Drag::Window { window, moved: true, .. } => Some(window.clone()),
            _ => None,
        };
        for (i, row) in self.rows.iter().enumerate().skip(self.rail_scroll as usize) {
            let y = rail.y + (i as u16 - self.rail_scroll);
            if y >= rail.y + list_h {
                break;
            }
            let right = rail.right();
            let mut x = rail.x;
            let underline = if drop == Some(i) { Modifier::UNDERLINED } else { Modifier::empty() };
            match row {
                Row::Title => {
                    put(buf, &mut x, y, right, TITLE, Style::new().add_modifier(Modifier::BOLD));
                    for (mut bx, tool, label) in tool_buttons(rail) {
                        let style = if self.side_open && self.side.tool == tool {
                            Style::new().add_modifier(Modifier::REVERSED)
                        } else {
                            Style::new().fg(DIM)
                        };
                        put(buf, &mut bx, y, right, &label, style);
                    }
                }
                Row::Blank => {}
                Row::Session(id) => {
                    let Some(session) = self.sessions.iter().find(|s| &s.id == id) else { continue };
                    let arrow = if self.collapsed.contains(id) { " ▸ " } else { " ▾ " };
                    put(buf, &mut x, y, right, arrow, Style::new().fg(DIM));
                    let mut style = Style::new().add_modifier(Modifier::BOLD | underline);
                    if current_session.as_deref() != Some(id.as_str()) {
                        style = style.fg(DIM);
                    }
                    put(buf, &mut x, y, right, &session.name, style);
                    // The underline of a drop line runs to the edge.
                    if !underline.is_empty() {
                        while x < right {
                            put(buf, &mut x, y, right, " ", Style::new().add_modifier(underline));
                        }
                    }
                }
                Row::Window(session, id) => {
                    let Some(window) = self.window(id) else { continue };
                    let is_current = current_session.as_deref() == Some(session.as_str());
                    let selected = is_current && current_window.as_deref() == Some(id.as_str());
                    let mut style = Style::new().add_modifier(underline);
                    if selected {
                        style = hl.base(style);
                    }
                    if dragged.as_deref() == Some(id.as_str()) {
                        style = style.add_modifier(Modifier::DIM);
                    }
                    // Fill first so the highlight runs to the rail's edge.
                    let mut fx = rail.x;
                    while fx < right {
                        put(buf, &mut fx, y, right, " ", style);
                    }
                    let marker = if window.active && !is_current { "·" } else { " " };
                    // What the window's agent is doing: in words on the second
                    // line, or — when the words are switched off — as a dot
                    // before the number. attache-cli's word, nothing worked out here.
                    let dot = self.window_agent(id).filter(|_| !self.rail_agent_text).and_then(|a| match a.phase {
                        crate::agents::Phase::NeedsYou => Some(Color::Indexed(214)),
                        crate::agents::Phase::Working => Some(Color::Indexed(74)),
                        crate::agents::Phase::Done => Some(Color::Indexed(71)),
                        crate::agents::Phase::Idle => None,
                    });
                    if !self.rail_agent_text {
                        match dot {
                            Some(color) => put(buf, &mut x, y, right, "●", hl.mark(style, color)),
                            None => put(buf, &mut x, y, right, " ", style),
                        }
                    }
                    put(buf, &mut x, y, right, &format!("{marker}{:>2} ", window.index), style);
                    let dots: Vec<Color> = window
                        .tags
                        .iter()
                        .filter_map(|t| self.tags.iter().find(|tag| &tag.id == t))
                        .map(|t| host::tag_color(&t.color))
                        .collect();
                    let name_limit = right.saturating_sub(if dots.is_empty() { 1 } else { dots.len() as u16 + 2 });
                    put(buf, &mut x, y, name_limit, &window.name, style);
                    if !dots.is_empty() {
                        let mut dx = right.saturating_sub(dots.len() as u16 + 1);
                        for color in dots {
                            put(buf, &mut dx, y, right, "●", hl.mark(style, color));
                        }
                    }
                }
                Row::Detail(session, id) => {
                    let Some(window) = self.window(id) else { continue };
                    let selected = current_session.as_deref() == Some(session.as_str())
                        && current_window.as_deref() == Some(id.as_str());
                    let mut style = Style::new().add_modifier(underline);
                    if selected {
                        style = hl.base(style);
                    }
                    if dragged.as_deref() == Some(id.as_str()) {
                        style = style.add_modifier(Modifier::DIM);
                    }
                    let mut fx = rail.x;
                    while fx < right {
                        put(buf, &mut fx, y, right, " ", style);
                    }
                    // Lined up under the name.
                    x = rail.x + if self.rail_agent_text { 4 } else { 5 };
                    let state = self.window_agent(id).filter(|_| self.rail_agent_text).map(|a| match a.phase {
                        crate::agents::Phase::NeedsYou => ("needs you", Color::Indexed(214)),
                        crate::agents::Phase::Working => ("working", Color::Indexed(74)),
                        crate::agents::Phase::Done => ("done", Color::Indexed(71)),
                        crate::agents::Phase::Idle => ("idle", DIM),
                    });
                    let state_w = state.map(|(w, _)| w.len() as u16 + 1).unwrap_or(0);
                    if self.rail_git {
                        let place = self.branches.get(id).cloned().unwrap_or_else(|| folder_name(&window.path));
                        let room = right.saturating_sub(x + state_w + 1) as usize;
                        put(buf, &mut x, y, right, &head_truncate(&place, room), hl.mark(style, DIM));
                    }
                    if let Some((word, color)) = state {
                        let mut sx = right.saturating_sub(state_w);
                        put(buf, &mut sx, y, right, word, hl.mark(style, color));
                    }
                }
                Row::Hidden(_, count) => {
                    let text = format!("    {count} hidden · show");
                    put(buf, &mut x, y, right, &text, Style::new().fg(DIM).add_modifier(Modifier::ITALIC | underline));
                }
            }
        }

        // The usage block, above the footer.
        let block = self.usage_block();
        if !block.is_empty() {
            let top = rail.y + list_h;
            let mut x = rail.x;
            let rule: String = format!(" Usage {}", "─".repeat(rail.width as usize));
            put(buf, &mut x, top, rail.right(), &rule, Style::new().fg(DIM));
            for (i, line) in block.iter().enumerate() {
                self.draw_usage_line(buf, rail, top + 1 + i as u16, line);
            }
        }

        let foot_y = rail.bottom().saturating_sub(1);
        let mut x = rail.x;
        let (text, style) = if self.prefix_pending {
            (" Ctrl-] … press a key".to_string(), Style::new().add_modifier(Modifier::REVERSED))
        } else if let Some((status, error)) = &self.status {
            (format!(" {status}"), Style::new().fg(if *error { Color::Indexed(167) } else { Color::Indexed(71) }))
        } else {
            (" Ctrl-] commands · right-click".to_string(), Style::new().fg(DIM))
        };
        put(buf, &mut x, foot_y, rail.right(), &text, style);
    }

    /// The usage block's lines: a message, or one bar per window — each with
    /// the provider it is about, for its tooltip. Empty when there is no
    /// attache-cli to ask.
    fn usage_block(&self) -> Vec<UsageLine> {
        if self.cli.is_none() {
            return Vec::new();
        }
        let dim = Style::new().fg(DIM);
        let text = |t: &str, style: Style, about: Option<&str>| UsageLine::Text(vec![(t.to_string(), style)], about.map(str::to_string));
        match self.usage.desktop.as_ref().map(|(s, w)| (s.as_str(), w.as_str())) {
            // Nothing read yet and the Mac app is not there: only a message
            // when this TUI cannot ask either — otherwise its own first ask is
            // on its way, and the Mac app is not needed for usage.
            Some(("not_running", _)) if self.usage.providers.is_empty() && self.refresher.off().is_some() => {
                return vec![text(" Nothing refreshes usage here", dim, Some("!"))];
            }
            Some(("not_running", _)) if self.usage.providers.is_empty() => return vec![text(" …", dim, None)],
            Some(("failed", _)) if self.usage.providers.is_empty() => {
                return vec![text(" Could not read usage", Style::new().fg(Color::Indexed(167)), Some("!"))];
            }
            Some(("unsupported", _)) => return Vec::new(),
            None if self.usage.providers.is_empty() => return vec![text(" …", dim, None)],
            _ => {}
        }
        let mut out = Vec::new();
        // Claude first, as in the Mac app's usage cards; the rest after.
        let rank = |p: &str| match p {
            "claude" => 0,
            "antigravity" => 1,
            "grok" => 2,
            _ => 3,
        };
        let mut providers: Vec<&host::ProviderUsage> = self.usage.providers.values().collect();
        providers.sort_by_key(|p| (rank(&p.provider), p.provider.clone()));
        for p in providers {
            // The provider's own windows, or its first group's when it has
            // only groups (Antigravity: Gemini, Claude/GPT).
            let group = if p.windows.iter().any(|w| w.group.is_none()) {
                None
            } else {
                p.windows.first().and_then(|w| w.group.clone())
            };
            let mine: Vec<&host::UsageWindow> = p.windows.iter().filter(|w| w.group == group).collect();
            let label = group.clone().unwrap_or_else(|| host::provider_label(&p.provider).to_string());
            let mut first = true;
            for (kind, short) in [("session", "5h"), ("weekly", "wk")] {
                if let Some(w) = mine.iter().find(|w| w.kind == kind) {
                    out.push(UsageLine::Bar {
                        // The name only on a provider's first line.
                        label: if first { label.clone() } else { String::new() },
                        short,
                        used: w.used,
                        elapsed: w.elapsed(),
                        provider: p.provider.clone(),
                    });
                    first = false;
                }
            }
            if first {
                let what = if p.error.is_some() { "unavailable" } else { "—" };
                out.push(UsageLine::Text(
                    vec![(format!(" {:<6} ", truncate(&label, 6)), Style::new()), (what.into(), dim)],
                    Some(p.provider.clone()),
                ));
            }
        }
        out
    }

    /// One usage line. The bar is a line: heavy in the provider's brand
    /// colour for what was used (in whole cells), light in the track
    /// colour for the rest, and a ◆ where the window's time has got to. The
    /// owner picked the diamond on 2026-11-29 over a green background cell,
    /// which read as part of the fill — on a 0% row it stood alone like a
    /// bar — and over full- and half-height ticks. The bar and the name are
    /// in the brand colour, so which is which reads at a glance; whether the
    /// pace is a problem is the number's colour instead — amber when the
    /// fill is past the diamond (the window runs out before it resets at
    /// this rate), red from 90%.
    fn draw_usage_line(&self, buf: &mut Buffer, rail: Rect, y: u16, line: &UsageLine) {
        let mut x = rail.x;
        let right = rail.right();
        match line {
            UsageLine::Text(spans, _) => {
                for (t, style) in spans {
                    put(buf, &mut x, y, right, t, *style);
                }
            }
            UsageLine::Bar { label, short, used, elapsed, provider } => {
                let colors = self.bar_colors(provider, *used, *elapsed);
                put(buf, &mut x, y, right, &format!(" {:<6} ", truncate(label, 6)), Style::new().fg(colors.fill));
                put(buf, &mut x, y, right, &format!("{short} "), Style::new().fg(DIM));
                let width = right.saturating_sub(x + 5) as usize;
                let used_cells = (used / 100.0).clamp(0.0, 1.0) * width as f64;
                // Whole cells only, and at least one when anything was used,
                // so 2% is not drawn as nothing. A half cell (╾) was tried
                // and dropped: a cell has one colour, so its light half came
                // out as a stub of brand-coloured thin line between the fill
                // and the track. The number beside the bar is the exact one.
                let full = if *used > 0.0 { (used_cells.round() as usize).max(1) } else { 0 };
                let marker = elapsed.map(|e| ((e * width as f64) as usize).min(width.saturating_sub(1)));
                for i in 0..width {
                    let Some(cell) = buf.cell_mut((x + i as u16, y)) else { continue };
                    cell.reset();
                    if marker == Some(i) {
                        cell.set_symbol("◆").set_fg(colors.marker);
                    } else if i < full {
                        cell.set_symbol("━").set_fg(colors.fill);
                    } else {
                        cell.set_symbol("─").set_fg(colors.track);
                    }
                }
                x += width as u16;
                let number = match colors.pace {
                    Some(color) => Style::new().fg(color),
                    None => Style::new(),
                };
                put(buf, &mut x, y, right, &format!("{:>4.0}%", used), number);
            }
        }
    }

    fn bar_colors(&self, provider: &str, used: f64, elapsed: Option<f64>) -> BarColors {
        let color = |r: u8, g: u8, b: u8| {
            if self.outer.truecolor {
                Color::Rgb(r, g, b)
            } else {
                Color::Indexed(crate::embed::nearest_256(alacritty_terminal::vte::ansi::Rgb { r, g, b }))
            }
        };
        let mix = |t: f64| {
            let (bg, fg) = (self.outer.background, self.outer.foreground);
            let m = |a: u8, b: u8| (a as f64 + (b as f64 - a as f64) * t).round() as u8;
            color(m(bg.r, fg.r), m(bg.g, fg.g), m(bg.b, fg.b))
        };
        let fill = match provider {
            "claude" => color(217, 119, 87),
            "antigravity" => color(71, 150, 227),
            // Grok's brand is black and white: the terminal's own text
            // colour, a little softened, on either scheme.
            "grok" if self.outer.answered_colours => mix(0.8),
            "grok" => Color::Indexed(250),
            _ => color(167, 155, 214),
        };
        let pace = if used >= 90.0 {
            Some(color(214, 104, 104))
        } else if elapsed.is_some_and(|e| used > e * 100.0 + 0.5) {
            Some(color(219, 160, 90))
        } else {
            None
        };
        // The track is a fifth of the way from the terminal's background to
        // its text, so it reads on a light scheme and a dark one alike.
        let track = if self.outer.answered_colours { mix(0.2) } else { Color::Indexed(239) };
        let marker = if self.outer.answered_colours { mix(0.9) } else { Color::Indexed(254) };
        BarColors { fill, track, marker, pace }
    }

    /// What the pointer is resting on, spelled out: a usage row's every
    /// window and when it resets.
    pub fn tooltip_at(&self, at: Position, layout: &Layout) -> Vec<(String, Style)> {
        if layout.content.contains(at) && self.chat.shown.is_some() {
            return self.chat_tooltip(at);
        }
        if layout.side.is_some_and(|s| s.contains(at)) && self.side.tool != Tool::Git {
            return self.github_tooltip(at);
        }
        let Some(rail) = layout.rail.filter(|r| r.contains(at)) else { return Vec::new() };
        let block = self.usage_block();
        let top = rail.y + self.list_height(rail) + 1;
        if !block.is_empty() && at.y + 1 == top {
            return self.usage_heading_tooltip();
        }
        let Some(i) = at.y.checked_sub(top).map(usize::from) else { return Vec::new() };
        let Some(provider) = block.get(i).and_then(UsageLine::provider) else { return Vec::new() };
        if provider == "!" {
            let why = self.usage.desktop.as_ref().map(|(_, w)| w.clone()).unwrap_or_default();
            let mut lines = vec![(why, Style::new())];
            lines.extend(self.usage_refresher_lines());
            return lines;
        }
        let Some(p) = self.usage.providers.get(provider) else { return Vec::new() };
        let mut lines = vec![(
            format!("{}{}", host::provider_label(&p.provider), p.plan.as_ref().map(|s| format!(" · {s}")).unwrap_or_default()),
            Style::new().add_modifier(Modifier::BOLD),
        )];
        for w in &p.windows {
            let gone = w.elapsed().map(|e| format!(" · {:.0}% of the time gone", e * 100.0)).unwrap_or_default();
            let reset = host::until(w.resets_at);
            let reset = if reset.is_empty() { String::new() } else { format!(" · resets in {reset}") };
            let colors = self.bar_colors(&p.provider, w.used, w.elapsed());
            let color = colors.pace.unwrap_or(colors.fill);
            lines.push((format!("{}: {:.0}% used{gone}{reset}", w.title, w.used), Style::new().fg(color)));
        }
        if let Some(error) = &p.error {
            let when = if p.failed_at > 0 { format!(" (at {})", host::clock(p.failed_at)) } else { String::new() };
            lines.push((format!("{error}{when}"), Style::new().fg(Color::Indexed(167))));
        }
        lines.push((p.data_time(), Style::new().fg(DIM)));
        lines.extend(self.usage_refresher_lines());
        lines
    }

    /// The Usage heading's tooltip: how old each provider's numbers are, and
    /// who is refreshing them — shown always, since a number that stopped
    /// moving looks exactly like a fresh one.
    fn usage_heading_tooltip(&self) -> Vec<(String, Style)> {
        let mut lines = vec![("Usage".to_string(), Style::new().add_modifier(Modifier::BOLD))];
        let rank = |p: &str| match p {
            "claude" => 0,
            "antigravity" => 1,
            "grok" => 2,
            _ => 3,
        };
        let mut providers: Vec<&host::ProviderUsage> = self.usage.providers.values().collect();
        providers.sort_by_key(|p| (rank(&p.provider), p.provider.clone()));
        if providers.is_empty() {
            lines.push(("no data yet".into(), Style::new().fg(DIM)));
        }
        for p in providers {
            lines.push((format!("{}: {}", host::provider_label(&p.provider), p.data_time()), Style::new()));
        }
        lines.extend(self.usage_refresher_lines());
        lines
    }

    /// Who refreshes the numbers: this TUI (through `aiusage`, while it is
    /// in front) and the Mac app. In the warning colour only when neither
    /// does, because then the times above will not move.
    fn usage_refresher_lines(&self) -> Vec<(String, Style)> {
        let dim = Style::new().fg(DIM);
        let warn = Style::new().fg(Color::Indexed(167));
        let mut lines = Vec::new();
        let tui = match self.refresher.off() {
            None => {
                let last = match &self.refresher.last {
                    Some((at, _)) => format!(" · last {}", host::clock(*at)),
                    None => String::new(),
                };
                let now = if self.refresher.focused() { "in front now" } else { "in the background now" };
                lines.push((format!("this TUI refreshes them every 5 minutes while in front ({now}){last}"), dim));
                if let Some((_, result)) = &self.refresher.last {
                    match result {
                        Ok(failed) => {
                            for (provider, why) in failed {
                                lines.push((format!("{}: {why}", host::provider_label(provider)), warn));
                            }
                        }
                        Err(why) => lines.push((why.clone(), warn)),
                    }
                }
                true
            }
            Some(crate::aiusage::Off::NotInstalled(path)) => {
                lines.push((format!("this TUI does not refresh them: no {}", path.display()), dim));
                false
            }
            Some(crate::aiusage::Off::OverSsh) => {
                lines.push(("this TUI does not refresh them: it runs over SSH".into(), dim));
                false
            }
        };
        let quiet = if tui { dim } else { warn };
        match self.usage.desktop.as_ref().map(|(s, w)| (s.as_str(), w.as_str())) {
            Some(("not_running", _)) => lines.push(("the Mac app is not running".into(), quiet)),
            Some(("failed", why)) => lines.push((format!("asking the Mac app failed: {why}"), quiet)),
            Some(("ok", _)) => lines.push(("the Mac app refreshes them every 5 minutes".into(), dim)),
            _ => {}
        }
        lines
    }

    // MARK: mouse

    pub fn rail_mouse(&mut self, mouse: MouseEvent, layout: &Layout) {
        let Some(rail) = layout.rail else { return };
        let list_h = self.list_height(rail);
        let in_list = mouse.row < rail.y + list_h;
        let mut row = (mouse.row.saturating_sub(rail.y) + self.rail_scroll) as usize;
        if matches!(self.rows.get(row), Some(Row::Detail(..))) {
            row -= 1;
        }
        let at = Position { x: mouse.column, y: mouse.row };
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) if in_list => {
                self.drag = match self.rows.get(row) {
                    Some(Row::Window(session, window)) => Drag::Window {
                        session: session.clone(),
                        window: window.clone(),
                        start: row,
                        over: None,
                        moved: false,
                    },
                    _ => Drag::None,
                };
                if !matches!(self.drag, Drag::Window { .. }) {
                    self.click_row(row, mouse.column - rail.x, rail);
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Drag::Window { start, over, moved, .. } = &mut self.drag {
                    if row != *start {
                        *moved = true;
                    }
                    *over = Some(row);
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if let Drag::Window { session, window, start, over, moved } = std::mem::replace(&mut self.drag, Drag::None) {
                    if moved {
                        if let Some(plan) = over.and_then(|o| self.drop_plan(&session, &window, o)) {
                            if plan.session == session {
                                self.move_window(&session, &window, plan.anchor);
                            } else {
                                self.move_into_session(&session, &window, &plan.session, plan.anchor);
                            }
                        }
                    } else if start == row {
                        self.click_row(row, mouse.column - rail.x, rail);
                    }
                }
            }
            MouseEventKind::Down(MouseButton::Right) => {
                // A window or a session row has its own menu; anywhere else
                // on the rail — blank space, the title, the usage block, the
                // footer — the menu for making things.
                let target = match self.rows.get(row).filter(|_| in_list) {
                    Some(Row::Window(session, window)) => {
                        MenuFor::Window { session: session.clone(), window: window.clone() }
                    }
                    Some(Row::Session(session)) => MenuFor::Session { session: session.clone() },
                    _ => MenuFor::Rail,
                };
                self.reload_projects();
                self.overlay = Some(Overlay::Menu(Menu::new(at), target, Some(at)));
            }
            MouseEventKind::ScrollUp => self.rail_scroll = self.rail_scroll.saturating_sub(1),
            MouseEventKind::ScrollDown => {
                let max = (self.rows.len() as u16).saturating_sub(list_h);
                self.rail_scroll = (self.rail_scroll + 1).min(max);
            }
            _ => {}
        }
    }

    fn click_row(&mut self, row: usize, column: u16, rail: Rect) {
        let Some(clicked) = self.rows.get(row).cloned() else { return };
        // A double-click is two releases on the same row within 400 ms; the
        // first has already done the single click's work.
        let double = self
            .last_click
            .as_ref()
            .is_some_and(|(r, t)| *r == clicked && t.elapsed() < Duration::from_millis(400));
        self.last_click = if double { None } else { Some((clicked.clone(), Instant::now())) };
        match clicked {
            Row::Title => {
                let hit = tool_buttons(rail)
                    .into_iter()
                    .find(|(x, _, label)| (*x..*x + label.width() as u16).contains(&(rail.x + column)));
                if let Some((_, tool, _)) = hit {
                    self.show_tool(tool);
                }
            }
            Row::Session(id) => {
                if column < 3 {
                    if !self.collapsed.remove(&id) {
                        self.collapsed.insert(id);
                    }
                } else if double {
                    self.run_action(Action::RenameSession { session: id });
                } else {
                    self.select(&id, None);
                }
            }
            Row::Window(session, window) => {
                if double {
                    self.run_action(Action::RenameWindow { window });
                } else {
                    self.select(&session, Some(&window));
                }
            }
            Row::Hidden(session, _) => {
                let ids: Vec<String> =
                    self.windows.iter().filter(|w| w.session == session).map(|w| w.id.clone()).collect();
                for id in ids {
                    self.hidden.remove(&id);
                }
            }
            Row::Blank | Row::Detail(..) => {}
        }
    }

    /// Dropping on a row of the same session puts the window there: in front
    /// of the row when dragging up, after it when dragging down; on the
    /// session's own row, first. On another session the window leaves its
    /// own: after the row dropped on, or first on that session's row — so
    /// every place in it can be reached. Anywhere else, nowhere.
    fn drop_plan(&self, session: &str, window: &str, over: usize) -> Option<DropPlan> {
        let visible_in = |s: &str| -> Vec<&str> {
            self.windows.iter().filter(|w| w.session == s && !self.hidden.contains(&w.id)).map(|w| w.id.as_str()).collect()
        };
        let visible = visible_in(session);
        let from = visible.iter().position(|w| *w == window)?;
        let here = |anchor: Option<&str>, line_row: usize| DropPlan {
            session: session.to_string(),
            anchor: anchor.map(str::to_string),
            line_row,
        };
        match self.rows.get(over)? {
            Row::Session(s) if s != session => {
                let first = visible_in(s).first().map(|w| w.to_string());
                return Some(DropPlan { session: s.clone(), anchor: first, line_row: over });
            }
            Row::Window(s, t) if s != session => {
                let theirs = visible_in(s);
                let at = theirs.iter().position(|w| w == t)?;
                let last = if matches!(self.rows.get(over + 1), Some(Row::Detail(..))) { over + 1 } else { over };
                let anchor = theirs.get(at + 1).map(|w| w.to_string());
                return Some(DropPlan { session: s.clone(), anchor, line_row: last });
            }
            _ => {}
        }
        let plan = match self.rows.get(over)? {
            Row::Session(s) if s == session => here(visible.first().copied(), over),
            Row::Window(s, t) if s == session => {
                let to = visible.iter().position(|w| w == t)?;
                if to > from {
                    let last = if matches!(self.rows.get(over + 1), Some(Row::Detail(..))) { over + 1 } else { over };
                    here(visible.get(to + 1).copied(), last)
                } else if to < from {
                    here(Some(t.as_str()), over.checked_sub(1)?)
                } else {
                    return None;
                }
            }
            _ => return None,
        };
        // Landing where it already is.
        let next = visible.get(from + 1).map(|s| s.to_string());
        if plan.anchor.as_deref() == Some(window) || plan.anchor == next {
            return None;
        }
        Some(plan)
    }

    // MARK: keyboard navigation

    pub fn step_window(&mut self, forward: bool) {
        let order: Vec<(String, String)> =
            self.window_order().iter().map(|w| (w.session.clone(), w.id.clone())).collect();
        if order.is_empty() {
            return;
        }
        let current = self.current_window().map(|w| (w.session.clone(), w.id.clone()));
        let at = current.and_then(|c| order.iter().position(|o| *o == c)).unwrap_or(0);
        let next = if forward { (at + 1) % order.len() } else { (at + order.len() - 1) % order.len() };
        let (s, w) = order[next].clone();
        self.select(&s, Some(&w));
    }

    pub fn step_session(&mut self, forward: bool) {
        let ids: Vec<String> = self.sessions.iter().map(|s| s.id.clone()).collect();
        if ids.is_empty() {
            return;
        }
        let at = self.current_session().and_then(|c| ids.iter().position(|i| *i == c)).unwrap_or(0);
        let next = if forward { (at + 1) % ids.len() } else { (at + ids.len() - 1) % ids.len() };
        let id = ids[next].clone();
        self.select(&id, None);
    }

    pub fn nth_window(&mut self, n: usize) {
        let Some(session) = self.current_session() else { return };
        let target = self
            .windows
            .iter()
            .filter(|w| w.session == session && !self.hidden.contains(&w.id))
            .nth(n)
            .map(|w| w.id.clone());
        if let Some(window) = target {
            self.select(&session, Some(&window));
        }
    }

    /// After every fresh read of the lists: forget hidden windows that are
    /// gone, show again a hidden window tmux made current (unless it is the
    /// one being hidden right now), and keep the Git tool on the current
    /// window's folder.
    pub fn after_lists_changed(&mut self) {
        if self.rail_git {
            self.branches = self.windows.iter().filter_map(|w| Some((w.id.clone(), branch_of(&w.path)?))).collect();
        }
        let existing: std::collections::HashSet<String> = self.windows.iter().map(|w| w.id.clone()).collect();
        self.hidden.retain(|id| existing.contains(id));
        let current = self.current_window().map(|w| w.id.clone());
        match (&current, &self.hiding_active) {
            (Some(c), Some(h)) if c == h => {}
            (Some(c), _) => {
                self.hiding_active = None;
                self.hidden.remove(c);
            }
            _ => {}
        }
        self.follow_window();
    }
}

fn truncate(s: &str, width: usize) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if (out.clone() + &c.to_string()).width() > width {
            break;
        }
        out.push(c);
    }
    out
}

/// A boolean from `~/.config/attache.toml`, the Mac app's settings file:
/// read here, never written. Missing or unreadable means the Mac app's
/// default, which for every key read this way is on.
pub fn setting(key: &str) -> bool {
    std::env::var_os("HOME")
        .map(|h| std::path::PathBuf::from(h).join(".config/attache.toml"))
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|t| t.get(key).and_then(|v| v.as_bool()))
        .unwrap_or(true)
}

fn folder_name(path: &str) -> String {
    std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string())
}

/// Cut from the front: branches are `type/topic` and the topic is the half
/// that tells one from another, so `…/glass-note` survives where
/// `post/glass…` would not (the Mac rail's rule).
fn head_truncate(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_string();
    }
    let mut out: Vec<char> = Vec::new();
    let mut used = 1;
    for c in s.chars().rev() {
        let w = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
        if used + w > width {
            break;
        }
        used += w;
        out.push(c);
    }
    out.reverse();
    format!("…{}", out.into_iter().collect::<String>())
}

/// The branch checked out in the repository holding `path`, from its HEAD
/// file: `ref: refs/heads/<name>`, or the first seven of a detached commit.
/// A worktree's `.git` is a file naming the real folder.
pub fn branch_of(path: &str) -> Option<String> {
    let mut dir = std::path::Path::new(path);
    loop {
        let dotgit = dir.join(".git");
        if let Ok(meta) = std::fs::metadata(&dotgit) {
            let gitdir = if meta.is_dir() {
                dotgit
            } else {
                let text = std::fs::read_to_string(&dotgit).ok()?;
                let named = text.trim().strip_prefix("gitdir:")?.trim().to_string();
                let named = std::path::PathBuf::from(named);
                if named.is_absolute() { named } else { dir.join(named) }
            };
            let head = std::fs::read_to_string(gitdir.join("HEAD")).ok()?;
            let head = head.trim();
            return Some(match head.strip_prefix("ref: refs/heads/") {
                Some(name) => name.to_string(),
                None => head.chars().take(7).collect(),
            });
        }
        dir = dir.parent()?;
    }
}
