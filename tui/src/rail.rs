//! The rail: sessions and their windows, the usage block under them and the
//! footer. Everything it lists is what tmux or attache-host last said; the only
//! things it keeps of its own are which sessions are folded and which windows
//! are hidden.

use std::time::{Duration, Instant};

use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use unicode_width::UnicodeWidthStr;

use crate::model::Window;
use crate::chat::images::Placement;
use crate::overlay::{Menu, MenuPic, put};
use crate::sidebar::Tool;
use crate::{Action, App, Drag, Layout, MenuFor, Overlay, Row, host};

#[path = "rail_look.rs"]
pub mod look;

pub const KEYS_HELP: &str = "Ctrl-] then:\n\
    \x20 n / p    next / previous window      1-9   that window of this session\n\
    \x20 s / S    next / previous session     c     new window\n\
    \x20 r        rename this window          h     hide it from the rail\n\
    \x20 x        kill this window (asks)     m     this window's menu\n\
    \x20 g        the Git tool on the right   Tab   move the keyboard between tmux and the tool\n\
    \x20 P        pull requests on the right  i     issues on the right (the folder's GitHub repository)\n\
    \x20 T        every tool on the right, and Add Tool… (your own programs: htop, macmon, …)\n\
    \x20 b        hide / show the rail        q     quit (tmux and everything in it keep running)\n\
    \x20 t        this window's chat / its terminal  L  next rail style (design study)\n\
    \x20 Ctrl-]   a literal Ctrl-]\n\n\
    Mouse: click a window to open it, double-click to rename it, drag it to reorder\n\
    or into another session, right-click a window or a session for everything else.\n\
    Drag a divider to resize.";

const DIM: Color = Color::Indexed(244);
/// Where the title — the briefcase and the name — ends, in columns from
/// the rail's edge.
const TITLE_END: u16 = 11;

/// The Mac app's briefcase: the icon's own layer, without its blue plate
/// (the owner asked for no ground behind it, 2026-12-08).
pub(crate) const BRAND_KEY: &str = "brand:attache";
const BRAND_PNG: &[u8] = include_bytes!("../assets/attache-bag.png");

/// The tools' buttons on the title row: where each starts, right-aligned,
/// as many as fit beside the name (Git first, so a narrow rail keeps the
/// button it always had). When some do not fit, the last button is `⋯`
/// (`None`), which opens the tools menu.
fn tool_buttons(rail: Rect, tools: &[Tool]) -> Vec<(u16, Option<Tool>, String)> {
    let room = rail.width.saturating_sub(TITLE_END + 1);
    let labels: Vec<String> = tools.iter().map(|t| format!(" {} ", t.label())).collect();
    let widths: Vec<u16> = labels.iter().map(|l| l.width() as u16).collect();
    let all = crate::sidebar::fit(&widths, room, None);
    let mut fitting: Vec<(Option<Tool>, String)> = if all.len() == tools.len() {
        all.into_iter().map(|i| (Some(tools[i].clone()), labels[i].clone())).collect()
    } else {
        let more = " ⋯ ".to_string();
        let some = crate::sidebar::fit(&widths, room.saturating_sub(more.width() as u16), None);
        let mut out: Vec<_> = some.into_iter().map(|i| (Some(tools[i].clone()), labels[i].clone())).collect();
        out.push((None, more));
        out
    };
    let used: u16 = fitting.iter().map(|(_, l)| l.width() as u16).sum();
    if used > room {
        fitting.clear();
    }
    let used: u16 = fitting.iter().map(|(_, l)| l.width() as u16).sum();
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

/// A window's repository, as far as the rail needs it.
#[derive(Clone, Debug)]
pub struct Repo {
    /// The repository folder's name: what its picture's letters come from.
    pub name: String,
    pub branch: String,
}

/// What one line of a window's entry says. An entry is at least two lines,
/// because its picture is two rows tall.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Part {
    /// What the conversation is about, else the window's name, with tag
    /// dots and how long ago.
    Title,
    /// The agent's mark, the repository and branch (or the folder), and
    /// what the agent is doing, in words, at the right.
    Detail,
    Blank,
}

/// Where a dragged window would land: the session, the window it would go
/// in front of (None for the end of that session), and the row to underline.
struct DropPlan {
    target: String,
    after: bool,
    /// The gap the drop line is drawn in.
    line_row: usize,
}

#[derive(Clone)]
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
    /// Every tool, for the title row's buttons.
    pub(crate) fn rail_tools(&self) -> Vec<Tool> {
        self.tool_list().into_iter().map(|(t, _)| t).collect()
    }

    /// Whether a title-row button is lit: its tool is up, or, for `⋯`, the
    /// tool up is one without a button of its own.
    pub(crate) fn tool_button_up(&self, tool: Option<&Tool>) -> bool {
        self.side_open && tool.is_none_or(|t| *t == self.side.tool) && (tool.is_some() || !self.tool_has_button())
    }

    fn tool_has_button(&self) -> bool {
        let Some(rail) = self.layout().rail else { return true };
        tool_buttons(rail, &self.rail_tools()).iter().any(|(_, t, _)| t.as_ref() == Some(&self.side.tool))
    }

    /// The rail's rows, in order, with nothing scrolled away.
    /// Every host's rows, and which host each belongs to. A heading per
    /// host only when there is more than one, so a rail of this machine
    /// alone looks as it always has.
    pub fn build_all_rows(&mut self) {
        let mut rows = vec![Row::Title, Row::Blank];
        let mut hosts = vec![self.front.clone(), self.front.clone()];
        let names = self.host_names();
        let several = names.len() > 1;
        for name in names {
            let theirs = self.with_host(&name, |app| app.build_rows()).unwrap_or_default();
            if several {
                // A blank row above every heading but the first (which has
                // the title's), on top of the gap the host above ends with:
                // a machine starts a new part of the rail (the owner's ask,
                // 2026-12-07).
                if !matches!(rows.last(), Some(Row::Blank)) {
                    rows.push(Row::Blank);
                    hosts.push(name.clone());
                }
                rows.push(Row::Host(name.clone()));
                rows.push(Row::HostInfo(name.clone()));
                hosts.push(name.clone());
                hosts.push(name.clone());
                // A folded host is its heading and nothing under it.
                if self.host_ref(&name).is_some_and(|h| h.folded) {
                    continue;
                }
                // The tag chips keep a row away from the heading, as they
                // do from the title (the owner's ask, 2026-12-08).
                if look::rail_look() != 0 || matches!(theirs.first(), Some((Row::Chips(_), _))) {
                    rows.push(Row::Blank);
                    hosts.push(name.clone());
                }
            }
            hosts.extend(std::iter::repeat_n(name, theirs.len()));
            rows.extend(theirs.into_iter().map(|(r, _)| r));
        }
        self.rows = rows;
        self.row_hosts = hosts;
    }

    /// `self.h`'s sessions and windows, without a heading.
    pub fn build_rows(&self) -> Vec<(Row, Line<'static>)> {
        let mut rows = Vec::new();
        let chip_lines = self.chips().iter().map(|c| c.line + 1).max().unwrap_or(0);
        if chip_lines > 0 {
            // The first entry's gap is the room under them.
            rows.extend((0..chip_lines).map(|n| (Row::Chips(n), Line::default())));
        }
        // No sessions on the rail: every window in the rail's own order,
        // whichever tmux session it is in (the owner's rule, 2026-12-08).
        let filter = &self.h.tag_filter;
        let mut hidden = 0;
        for window in self.ordered_windows().into_iter().filter(|w| filter.shows(&w.tags)) {
            if self.h.hidden.contains(&window.id) {
                hidden += 1;
                continue;
            }
            let session = &window.session;
            if !matches!(rows.last(), Some((Row::Gap, _))) {
                rows.push((Row::Gap, Line::default()));
            }
            rows.push((Row::Window(session.clone(), window.id.clone()), Line::default()));
            for line in 1..self.entry_parts(window).len() as u8 {
                rows.push((Row::Detail(session.clone(), window.id.clone(), line), Line::default()));
            }
            // The window's agents, as its children inside its entry, when
            // more than one of its panes has one.
            for pane in self.child_panes(window) {
                rows.push((Row::Pane(session.clone(), window.id.clone(), pane), Line::default()));
            }
            rows.push((Row::Gap, Line::default()));
        }
        if hidden > 0 {
            rows.push((Row::Hidden(String::new(), hidden), Line::default()));
        }
        rows
    }

    /// The rail's selection: the blue of the design study's app-sidebar
    /// look, which the owner picked over the terminal's own colours turned
    /// around (black on a light scheme), 2026-12-08. White text on a light
    /// scheme; on a dark one the accent is light, so the text is the
    /// terminal's background.
    pub fn rail_highlight(&self) -> crate::overlay::Highlight {
        if !self.outer.answered_colours {
            return crate::overlay::Highlight(None);
        }
        let bg = self.outer.background;
        let dark = (bg.r as u32 * 299 + bg.g as u32 * 587 + bg.b as u32 * 114) / 1000 < 128;
        let (accent, ink) = if dark { ((110, 160, 230), (bg.r, bg.g, bg.b)) } else { ((40, 100, 190), (255, 255, 255)) };
        crate::overlay::Highlight(Some((self.rgb(ink), self.rgb(accent))))
    }

    /// The tag chips as they are drawn on this host's rail; none when the
    /// host has no tags.
    pub fn chips(&self) -> Vec<crate::tag_filter::Placed> {
        let width = self.layout().rail.map(|r| r.width).unwrap_or(self.rail_width);
        let windows: Vec<Vec<String>> = self.h.windows.iter().map(|w| w.tags.clone()).collect();
        crate::tag_filter::layout(&self.h.tags, &windows, width)
    }

    /// One line of the tag list: a dot in the tag's colour, the name and
    /// the count at the column's right. Only a lit chip has a ground — its
    /// colour, rounded, white text on it (the owner's choice, 2026-12-08) —
    /// so two lines never run together into one block. All and Untagged
    /// have no colour of their own: a hollow dot, and the selection's blue
    /// when lit.
    pub(super) fn draw_chips(&self, buf: &mut Buffer, rail: Rect, y: u16, line: usize) {
        use crate::tag_filter::Chip;
        let paint = self.paint();
        for placed in self.chips().into_iter().filter(|p| p.line == line) {
            let colour = match &placed.chip {
                Chip::Tag(id) => self.h.tags.iter().find(|t| &t.id == id).map(|t| crate::host::tag_color(&t.color)),
                _ => None,
            };
            let x0 = rail.x + placed.x;
            let end = x0 + placed.width;
            let (dot, name, count) = if self.h.tag_filter.is_lit(&placed.chip) {
                let ground = for_white_text(colour.and_then(colour_rgb).unwrap_or_else(|| self.chip_accent()));
                // White by value: a scheme may define its "white" as
                // anything — Solar Flare's is a dark grey (#46443e), which
                // put dark text on every lit chip.
                let base = self.chip_ground(buf, x0, y, placed.width, ground).fg(self.rgb((255, 255, 255)));
                (base, base.add_modifier(Modifier::BOLD), base.add_modifier(Modifier::BOLD))
            } else {
                (Style::new().fg(colour.unwrap_or(paint.dim())), Style::new(), Style::new().fg(paint.dim()))
            };
            let mut x = x0 + 1;
            put(buf, &mut x, y, end, if colour.is_some() { "● " } else { "○ " }, dot);
            let number = placed.count.to_string();
            // A tag's windows at once (`grid.rs`), at the chip's end.
            let grid_w = if self.chip_has_grid(&placed) { 2 } else { 0 };
            let count_x = end.saturating_sub(1 + grid_w + number.width() as u16);
            let room = count_x.saturating_sub(x + 1) as usize;
            put(buf, &mut x, y, count_x, &truncate_end(&placed.name, room), name);
            let mut cx = count_x;
            put(buf, &mut cx, y, end, &number, count);
            if grid_w > 0 {
                cx += 1;
                put(buf, &mut cx, y, end, "▦", count);
            }
        }
    }

    /// Whether a chip offers its windows as a grid: a tag's, with any
    /// window in it, on the machine the grid can show.
    fn chip_has_grid(&self, placed: &crate::tag_filter::Placed) -> bool {
        matches!(placed.chip, crate::tag_filter::Chip::Tag(_))
            && placed.count > 0
            && placed.width >= 12
            && !self.h.tmux.is_remote()
            && self.split != crate::Split::Rail
    }

    fn list_height(&self, rail: Rect) -> u16 {
        let usage = self.usage_block().len() as u16;
        rail.height.saturating_sub(1 + if usage > 0 { usage + 1 } else { 0 })
    }

    /// The rail: its rows, drawn host by host before the frame
    /// (`render_rail_rows`), then the usage block and the footer.
    pub fn draw_rail(&self, buf: &mut Buffer, rail: Rect) {
        buf.merge(&self.rail_rows);
        self.draw_rail_tail(buf, rail);
    }

    /// Each host's rows drawn with that host as `self.h`, so every lookup a
    /// row makes — its window, agent, tags, icon — is in its own host.
    pub fn render_rail_rows(&mut self, rail: Rect) {
        let mut buf = Buffer::empty(rail);
        for name in self.host_names() {
            self.with_host(&name, |app| app.draw_rail_rows(&mut buf, rail));
        }
        self.rail_rows = buf;
    }

    fn draw_rail_rows(&self, buf: &mut Buffer, rail: Rect) {
        let rail_look = look::rail_look();
        if rail_look != 0 {
            return self.draw_rail_rows_look(buf, rail, rail_look);
        }
        let hl = self.rail_highlight();
        let current_session = self.current_session();
        let current_window = self.current_window().map(|w| w.id.clone());
        let list_h = self.list_height(rail);
        let drop = match &self.drag {
            Drag::Window { host, session, window, over: Some(over), moved: true, .. } if *host == self.h.name => {
                self.drop_plan(session, window, *over).map(|p| p.line_row)
            }
            _ => None,
        };
        let dragged = match &self.drag {
            Drag::Window { host, window, moved: true, .. } if *host == self.h.name => Some(window.clone()),
            _ => None,
        };
        for (i, row) in self.rows.iter().enumerate().skip(self.rail_scroll as usize) {
            let y = rail.y + (i as u16 - self.rail_scroll);
            if y >= rail.y + list_h {
                break;
            }
            if self.row_hosts.get(i) != Some(&self.h.name) {
                continue;
            }
            let right = rail.right();
            let mut x = rail.x;
            let underline = if drop == Some(i) { Modifier::UNDERLINED } else { Modifier::empty() };
            match row {
                Row::Title => {
                    self.draw_brand(buf, rail, y);
                    for (mut bx, tool, label) in tool_buttons(rail, &self.rail_tools()) {
                        let style = if self.tool_button_up(tool.as_ref()) {
                            Style::new().add_modifier(Modifier::REVERSED)
                        } else {
                            Style::new().fg(DIM)
                        };
                        put(buf, &mut bx, y, right, &label, style);
                    }
                }
                Row::Blank => {}
                Row::Chips(line) => self.draw_chips(buf, rail, y, *line),
                Row::Host(name) => self.draw_host_heading(buf, rail, y, name, 0),
                Row::HostInfo(name) => self.draw_host_heading(buf, rail, y, name, 1),
                Row::Gap => {
                    // The selection's card reaches into the gap above its
                    // entry and the gap below it.
                    let card_row = match (i.checked_sub(1).and_then(|p| self.rows.get(p)), self.rows.get(i + 1)) {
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
                    let card_row = card_row.and_then(|(w, below)| self.window(&w).map(|w| (self.card_rows(w), below)));
                    if let Some((total, below)) = card_row {
                        if let Some(key) = self.selection_card(rail.width, total) {
                            self.add_rail_picture(Placement {
                                key,
                                x: rail.x,
                                y,
                                cols: rail.width,
                                rows: 1,
                                from: if below { total - 1 } else { 0 },
                                rows_total: total,
                                z: CARD_Z,
                            });
                        }
                    }
                    if !underline.is_empty() {
                        while x < right {
                            put(buf, &mut x, y, right, " ", Style::new().add_modifier(underline));
                        }
                    }
                }
                Row::Session(id) => {
                    let Some(session) = self.h.sessions.iter().find(|s| &s.id == id) else { continue };
                    self.draw_session_heading(buf, rail, y, session, current_session.as_deref() == Some(id.as_str()), underline);
                }
                Row::Window(session, id) | Row::Detail(session, id, _) => {
                    let Some(window) = self.window(id) else { continue };
                    let line = match row {
                        Row::Detail(_, _, n) => *n as usize,
                        _ => 0,
                    };
                    let is_current = current_session.as_deref() == Some(session.as_str());
                    let selected = self.is_selected(session, id, &current_session, &current_window);
                    let total = self.card_rows(window);
                    let card = if selected { self.selection_card(rail.width, total) } else { None };
                    let mut style = Style::new().add_modifier(underline);
                    if selected {
                        style = match &card {
                            // The text in the highlight's ink on no ground
                            // of its own: the card picture under it is the
                            // ground.
                            Some(_) => hl.base(style).bg(Color::Reset),
                            None => hl.base(style),
                        };
                    }
                    if dragged.as_deref() == Some(id.as_str()) {
                        style = style.add_modifier(Modifier::DIM);
                    }
                    // Fill first so the highlight runs to the rail's edge.
                    let mut fx = rail.x;
                    while fx < right {
                        put(buf, &mut fx, y, right, " ", style);
                    }
                    if let Some(key) = card.clone() {
                        self.add_rail_picture(Placement {
                            key,
                            x: rail.x,
                            y,
                            cols: rail.width,
                            rows: 1,
                            from: line as u16 + 1,
                            rows_total: total,
                            z: CARD_Z,
                        });
                    }
                    if line == 0 && window.active && !is_current {
                        put(buf, &mut x, y, right, "·", style);
                    }
                    let ground = self.draw_picture(buf, rail.x + 1, y, right, window, line, style, selected, card.is_some());
                    if line == 1 {
                        self.draw_badge(buf, rail.x + 1, y, right, window, ground);
                    }
                    x = rail.x + 6;
                    self.draw_entry_line(buf, x, y, right, window, line, style, &hl);
                }
                Row::Pane(session, id, pane) => {
                    let Some(window) = self.window(id) else { continue };
                    let Some(agent) = self.h.chat.agents.iter().find(|a| &a.pane == pane) else { continue };
                    // `      ├▸✳ Fix the rail         needs you`: a child of
                    // the window's entry, inside its card. The pane tmux
                    // has active — the one the chat page shows — is marked
                    // and in full ink, the others dim.
                    let selected = self.is_selected(session, id, &current_session, &current_window);
                    let total = self.card_rows(window);
                    let card = if selected { self.selection_card(rail.width, total) } else { None };
                    let mut style = Style::new().add_modifier(underline);
                    if selected {
                        style = match &card {
                            Some(_) => hl.base(style).bg(Color::Reset),
                            None => hl.base(style),
                        };
                    }
                    if dragged.as_deref() == Some(id.as_str()) {
                        style = style.add_modifier(Modifier::DIM);
                    }
                    let mut fx = rail.x;
                    while fx < right {
                        put(buf, &mut fx, y, right, " ", style);
                    }
                    let children = self.child_panes(window);
                    let k = children.iter().position(|p| p == pane).unwrap_or(0);
                    if let Some(key) = card {
                        self.add_rail_picture(Placement {
                            key,
                            x: rail.x,
                            y,
                            cols: rail.width,
                            rows: 1,
                            from: 1 + self.entry_parts(window).len() as u16 + k as u16,
                            rows_total: total,
                            z: CARD_Z,
                        });
                    }
                    let active = window.pane == *pane;
                    let last = k + 1 == children.len();
                    let edge = right.saturating_sub(1);
                    // The branch hangs from the centre of the picture above
                    // (columns 1-4), not from the title's column: four more
                    // cells for each agent's name (the owner's ask,
                    // 2026-12-08).
                    x = rail.x + 2;
                    let branch = match (last, active) {
                        (false, false) => "├ ",
                        (false, true) => "├▸",
                        (true, false) => "└ ",
                        (true, true) => "└▸",
                    };
                    put(buf, &mut x, y, edge, branch, hl.mark(style, DIM));
                    let (mark, colour) = kind_mark(&agent.kind);
                    put(buf, &mut x, y, edge, mark, colour.map_or(style, |c| hl.mark(style, c)));
                    put(buf, &mut x, y, edge, " ", style);
                    let state = phase_word(agent);
                    let tmux = tmux_word(agent);
                    let tmux_w = tmux.as_ref().map_or(0, |(w, _)| w.width() as u16 + 1);
                    let word_w = state.0.width() as u16 + tmux_w;
                    let limit = edge.saturating_sub(word_w + 1);
                    let mut title = if active { style } else { hl.mark(style, DIM) };
                    if agent.phase == crate::agents::Phase::Done {
                        title = title.add_modifier(Modifier::BOLD);
                    }
                    let heading = truncate_end(&self.agent_heading(agent), limit.saturating_sub(x) as usize);
                    put(buf, &mut x, y, limit, &heading, title);
                    let mut sx = edge.saturating_sub(word_w).max(x + 1);
                    if let Some((word, colour)) = &tmux {
                        put(buf, &mut sx, y, edge, word, hl.mark(style, *colour).add_modifier(Modifier::ITALIC));
                        put(buf, &mut sx, y, edge, " ", style);
                    }
                    put(buf, &mut sx, y, edge, state.0, hl.mark(style, state.1));
                }
                Row::Hidden(_, count) => {
                    let text = format!("    {count} hidden · show");
                    put(buf, &mut x, y, right, &text, Style::new().fg(DIM).add_modifier(Modifier::ITALIC | underline));
                }
            }
        }

    }

    /// A session's heading: a band across the rail, a step lighter than
    /// the panes and a step further for the current session, so a session
    /// reads as the level above the window entries under it (issue #48;
    /// the owner chose this from four drawn side by side, 2026-12-07). At
    /// its right, how many windows it shows and how many of their agents
    /// wait on the person — what matters most on a folded session.
    fn draw_session_heading(&self, buf: &mut Buffer, rail: Rect, y: u16, session: &crate::model::Session, current: bool, underline: Modifier) {
        let paint = self.paint();
        let fg = paint.mix(1.0);
        let arrow = if self.h.collapsed.contains(&session.id) { "▶" } else { "▼" };
        let windows: Vec<&Window> = self
            .h
            .windows
            .iter()
            .filter(|w| w.session == session.id && !self.h.hidden.contains(&w.id) && self.h.tag_filter.shows(&w.tags))
            .collect();
        let waiting = self
            .h.chat
            .agents
            .iter()
            .filter(|a| a.phase == crate::agents::Phase::NeedsYou && windows.iter().any(|w| w.id == a.window))
            .count();
        let right = rail.right();
        let edge = right.saturating_sub(1);
        let band = Style::new().bg(paint.mix(if current { 0.22 } else { 0.12 })).add_modifier(underline);
        let mut x = rail.x;
        while x < right {
            put(buf, &mut x, y, right, " ", band);
        }
        let count = windows.len().to_string();
        let wait = if waiting > 0 { format!("● {waiting} ") } else { String::new() };
        let tail_w = (count.width() + wait.width()) as u16;
        x = rail.x;
        put(buf, &mut x, y, edge, &format!(" {arrow}  "), band.fg(fg));
        let name = truncate_end(&session.name, edge.saturating_sub(tail_w + 1).saturating_sub(x) as usize);
        put(buf, &mut x, y, edge, &name, band.fg(fg).add_modifier(Modifier::BOLD));
        let mut tx = edge.saturating_sub(tail_w);
        if !wait.is_empty() {
            put(buf, &mut tx, y, edge, &wait, band.fg(paint.amber()));
        }
        put(buf, &mut tx, y, edge, &count, band.fg(paint.dim()));
    }

    /// A host's heading, when the rail lists more than one: two rows on a
    /// band tinted toward the accent, so a machine reads as the level
    /// above its sessions' neutral bands (the owner chose the band from
    /// three drawn side by side, and asked for two rows and a picture of a
    /// computer, 2026-12-07). The first row is a laptop for this machine or
    /// a globe for one reached over ssh, and the name in capitals — with
    /// ssh's own words after it when the host is down, which hovering shows
    /// in full. The second is how the connection is and what is on it.
    /// Both are emoji with emoji presentation by default, so every
    /// terminal and `unicode-width` agree they are two cells wide.
    fn draw_host_heading(&self, buf: &mut Buffer, rail: Rect, y: u16, name: &str, line: u8) {
        let paint = self.paint();
        let right = rail.right();
        let mut edge = right.saturating_sub(1);
        let band = Style::new().bg(paint.selection());
        let mut x = rail.x;
        while x < right {
            put(buf, &mut x, y, right, " ", band);
        }
        x = rail.x;
        let down = matches!(self.h.link, crate::hosts::Link::Down(_));
        if line == 0 && !down {
            // Whether the host is folded, at the heading's right end. Not on
            // a host that is down: a click there connects it, and the room
            // is the reason's.
            edge = right.saturating_sub(4);
            let mut ax = right.saturating_sub(3);
            put(buf, &mut ax, y, right, if self.h.folded { "›" } else { "⌄" }, band.fg(paint.dim()));
        }
        if line == 0 {
            let (label, icon) = (self.h.title(), if name == "local" { "💻" } else { "🌐" });
            put(buf, &mut x, y, edge, &format!(" {icon}  "), band);
            put(buf, &mut x, y, edge, &label.to_uppercase(), band.fg(paint.mix(1.0)).add_modifier(Modifier::BOLD));
            if let crate::hosts::Link::Down(why) = &self.h.link {
                put(buf, &mut x, y, edge, " ", band);
                let text = truncate_end(&format!("· {why}"), edge.saturating_sub(x) as usize);
                put(buf, &mut x, y, edge, &text, band.fg(paint.red()));
            }
            return;
        }
        x = rail.x + 5;
        let windows = self.h.windows.iter().filter(|w| !self.h.hidden.contains(&w.id)).count();
        let plural = |n: usize, one: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") };
        let dim = band.fg(paint.dim());
        match &self.h.link {
            crate::hosts::Link::Up => {
                put(buf, &mut x, y, edge, "● ", band.fg(paint.green()));
                let text = if self.h.sessions.is_empty() {
                    "online · no sessions".to_string()
                } else {
                    format!("online · {} · {}", plural(self.h.sessions.len(), "session"), plural(windows, "window"))
                };
                put(buf, &mut x, y, edge, &text, dim);
            }
            crate::hosts::Link::Connecting => put(buf, &mut x, y, edge, "connecting…", band.fg(paint.amber())),
            crate::hosts::Link::Down(_) => {
                put(buf, &mut x, y, edge, "● ", band.fg(paint.red()));
                put(buf, &mut x, y, edge, "not connected · click to try again", dim);
            }
        }
    }

    fn draw_rail_tail(&self, buf: &mut Buffer, rail: Rect) {
        let rail_look = look::rail_look();
        if rail_look != 0 {
            return self.draw_rail_tail_look(buf, rail, rail_look);
        }
        let list_h = self.list_height(rail);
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
    /// attache-host to ask.
    pub(crate) fn usage_block(&self) -> Vec<UsageLine> {
        if self.usage_child.is_none() {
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
    pub(crate) fn draw_usage_line(&self, buf: &mut Buffer, rail: Rect, y: u16, line: &UsageLine) {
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
        if layout.content.contains(at) && !self.h.chat.shown.is_empty() {
            return self.chat_tooltip(at);
        }
        if layout.side.is_some_and(|s| s.contains(at)) && self.side.tool.is_github() {
            return self.github_tooltip(at);
        }
        let Some(rail) = layout.rail.filter(|r| r.contains(at)) else { return Vec::new() };
        // A host's heading: the whole of why it is down, which the rail's
        // width usually cuts short.
        if at.y < rail.y + self.list_height(rail) {
            let i = (at.y - rail.y + self.rail_scroll) as usize;
            if let Some(Row::Host(name) | Row::HostInfo(name)) = self.rows.get(i) {
                if let Some(crate::hosts::Link::Down(why)) = self.host_ref(name).map(|h| &h.link) {
                    let title = self.host_ref(name).map(|h| h.title()).unwrap_or_default();
                    return vec![(format!("{title} is not connected"), Style::new().add_modifier(Modifier::BOLD)), (why.clone(), Style::new()), ("Click to connect again.".into(), Style::new().fg(DIM))];
                }
            }
        }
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

    /// Who refreshes the numbers: this TUI (through AIUsageKit, while it is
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

    /// A mouse event on the rail goes to the host of the row it is on — or,
    /// while a window is being dragged, to the dragged window's host.
    pub fn rail_mouse(&mut self, mouse: MouseEvent, layout: &Layout) {
        let Some(rail) = layout.rail else { return };
        let row = (mouse.row.saturating_sub(rail.y) + self.rail_scroll) as usize;
        let host = match &self.drag {
            Drag::Window { host, .. } => host.clone(),
            _ => self.row_hosts.get(row).cloned().unwrap_or_else(|| self.front.clone()),
        };
        self.with_host(&host, |app| app.rail_mouse_here(mouse, layout));
    }

    fn rail_mouse_here(&mut self, mouse: MouseEvent, layout: &Layout) {
        let Some(rail) = layout.rail else { return };
        let list_h = self.list_height(rail);
        let in_list = mouse.row < rail.y + list_h;
        let mut row = (mouse.row.saturating_sub(rail.y) + self.rail_scroll) as usize;
        while row > 0 && matches!(self.rows.get(row), Some(Row::Detail(..))) {
            row -= 1;
        }
        let at = Position { x: mouse.column, y: mouse.row };
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) if in_list => {
                self.drag = match self.rows.get(row) {
                    Some(Row::Window(session, window)) => Drag::Window {
                        host: self.h.name.clone(),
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
                // Over a gap the drop stays where it was: the line already
                // sits in the gap the pointer is in.
                let on_gap = matches!(self.rows.get(row), Some(Row::Gap));
                if let Drag::Window { start, over, moved, .. } = &mut self.drag {
                    if on_gap {
                        return;
                    }
                    if row != *start {
                        *moved = true;
                    }
                    *over = Some(row);
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if let Drag::Window { session, window, start, over, moved, .. } = std::mem::replace(&mut self.drag, Drag::None) {
                    if moved {
                        if let Some(plan) = over.and_then(|o| self.drop_plan(&session, &window, o)) {
                            self.reorder(&window, &plan.target, plan.after);
                            self.save_order();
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
                        MenuFor::Window { session: session.clone(), window: window.clone(), pane: None }
                    }
                    Some(Row::Pane(session, window, pane)) => {
                        MenuFor::Window { session: session.clone(), window: window.clone(), pane: Some(pane.clone()) }
                    }
                    Some(Row::Session(session)) => MenuFor::Session { session: session.clone() },
                    Some(Row::Host(name) | Row::HostInfo(name)) => MenuFor::Host { name: name.clone() },
                    _ => MenuFor::Rail,
                };
                self.reload_projects();
                self.reload_restore();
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
                let hit = tool_buttons(rail, &self.rail_tools())
                    .into_iter()
                    .find(|(x, _, label)| (*x..*x + label.width() as u16).contains(&(rail.x + column)));
                if let Some((x, tool, _)) = hit {
                    match tool {
                        Some(tool) => self.show_tool(tool),
                        None => self.open_tools_menu(Position { x, y: rail.y + 1 }),
                    }
                } else if column < TITLE_END {
                    // The title is the dashboard's button (the owner's
                    // choice, 2026-12-08, in place of a row of its own).
                    self.toggle_dashboard();
                }
            }
            Row::Session(id) => {
                if column < 3 {
                    if !self.h.collapsed.remove(&id) {
                        self.h.collapsed.insert(id);
                    }
                } else if double {
                    self.run_action(Action::RenameSession { session: id });
                } else {
                    self.select(&id, None);
                }
            }
            Row::Window(session, window) => {
                if double {
                    self.run_action(Action::RenameWindow { window, pane: None });
                } else {
                    self.select(&session, Some(&window));
                }
            }
            Row::Pane(session, window, pane) => {
                if double {
                    self.run_action(Action::RenameWindow { window, pane: Some(pane) });
                } else {
                    self.select_pane(&session, &window, &pane);
                }
            }
            Row::Hidden(session, _) => {
                // The one row under the list: shows again every hidden
                // window the chips let through.
                let ids: Vec<String> = self
                    .h
                    .windows
                    .iter()
                    .filter(|w| (session.is_empty() || w.session == session) && self.h.tag_filter.shows(&w.tags))
                    .map(|w| w.id.clone())
                    .collect();
                for id in ids {
                    self.h.hidden.remove(&id);
                }
            }
            Row::Chips(line) => {
                let hit = self
                    .chips()
                    .into_iter()
                    .find(|p| p.line == line && (p.x..p.x + p.width).contains(&column));
                if let Some(placed) = hit {
                    if self.chip_has_grid(&placed) && column + 2 >= placed.x + placed.width {
                        let mut which = crate::tag_filter::TagFilter::All;
                        which.toggle(&placed.chip);
                        return self.open_grid(which);
                    }
                    self.h.tag_filter.toggle(&placed.chip);
                    self.rail_scroll = 0;
                }
            }
            Row::Host(name) | Row::HostInfo(name) => self.click_host(&name),
            Row::Blank | Row::Gap | Row::Detail(..) => {}
        }
    }

    /// Dropping on another window's entry puts the dragged one in front of
    /// it when dragging up and after it when dragging down, in the rail's
    /// own order — tmux's sessions and indexes are left as they are (the
    /// owner's rule, 2026-12-08). Anywhere else, nowhere.
    fn drop_plan(&self, _session: &str, window: &str, over: usize) -> Option<DropPlan> {
        if self.row_hosts.get(over) != Some(&self.h.name) {
            return None;
        }
        let Row::Window(_, target) = self.rows.get(over)? else { return None };
        let listed: Vec<&str> = self
            .rows
            .iter()
            .zip(&self.row_hosts)
            .filter_map(|(r, h)| match r {
                Row::Window(_, w) if *h == self.h.name => Some(w.as_str()),
                _ => None,
            })
            .collect();
        let from = listed.iter().position(|w| *w == window)?;
        let to = listed.iter().position(|w| w == target)?;
        if to == from {
            return None;
        }
        let after = to > from;
        let line_row = if after { self.line_below(over) } else { over.checked_sub(1)? };
        Some(DropPlan { target: target.clone(), after, line_row })
    }

    // MARK: a window's entry

    /// The pane a window is named after: its agent's, else the active one.
    /// Renaming the window renames this pane.
    pub fn heading_pane(&self, window: &Window) -> String {
        self.window_agent(&window.id).map_or_else(|| window.pane.clone(), |a| a.pane.clone())
    }

    /// The window's heading, by the rule every client follows
    /// (`host/README.md`, "A window's name"; the owner's, 2026-12-04): the
    /// pane's title when tmux says a person renamed it, else the agent's
    /// `topic`, else its `label`, else the program running. Nothing here
    /// reads meaning into a title — attache-host does, so the phone and the
    /// Mac app draw the same words. The tmux window name is not used.
    pub fn heading(&self, window: &Window) -> String {
        // Several agents: none of them names the window, so its folder
        // does (the repository's name, else the folder's).
        if self.child_panes(window).len() > 1 {
            return match self.h.repos.get(&window.id) {
                Some(repo) => repo.name.clone(),
                None => self.place(window),
            };
        }
        if let Some(a) = self.window_agent(&window.id) {
            return self.agent_heading(a);
        }
        if let Some(t) = self.h.pane_titles.get(&window.pane).filter(|t| t.renamed && !t.title.is_empty()) {
            return t.title.clone();
        }
        if window.command.is_empty() { window.name.clone() } else { window.command.clone() }
    }

    /// One agent's pane by the same rule: its title when a person renamed
    /// it, else the agent's `topic`, else its `label`.
    pub fn agent_heading(&self, agent: &crate::agents::AgentRow) -> String {
        if let Some(t) = self.h.pane_titles.get(&agent.pane).filter(|t| t.renamed && !t.title.is_empty()) {
            return t.title.clone();
        }
        agent.topic.clone().unwrap_or_else(|| agent.label().to_string())
    }

    /// Always two lines, the picture's height: a third line under a
    /// two-row picture looked lopsided, and the owner asked for two
    /// (2026-12-03).
    fn entry_parts(&self, window: &Window) -> Vec<Part> {
        let agent = self.window_agent(&window.id).is_some();
        if self.rail_git || agent {
            vec![Part::Title, Part::Detail]
        } else {
            vec![Part::Title, Part::Blank]
        }
    }

    /// Whether a window's entry is the selected one: the current window of
    /// the current session.
    fn is_selected(&self, session: &str, window: &str, current_session: &Option<String>, current_window: &Option<String>) -> bool {
        current_session.as_deref() == Some(session) && current_window.as_deref() == Some(window)
    }

    /// The row a drop line after the entry starting at `row` is drawn on:
    /// the gap below it.
    fn line_below(&self, row: usize) -> usize {
        let end = self.entry_end(row);
        if matches!(self.rows.get(end + 1), Some(Row::Gap)) { end + 1 } else { end }
    }

    /// The last rail row belonging to the entry that starts at `row`.
    fn entry_end(&self, row: usize) -> usize {
        let mut end = row;
        while matches!(self.rows.get(end + 1), Some(Row::Detail(..) | Row::Pane(..))) {
            end += 1;
        }
        end
    }

    /// The panes listed as a window's children: its agents' panes in tmux's
    /// order, when more than one pane has an agent; none when one or none
    /// does, and the entry speaks for that agent alone.
    pub fn child_panes(&self, window: &Window) -> Vec<String> {
        let agents = self.window_agents(&window.id);
        if agents.len() < 2 {
            return Vec::new();
        }
        agents.into_iter().map(|a| a.pane.clone()).collect()
    }

    /// The selection card's height for a window: the gap above, the
    /// entry's lines, its children, the gap below.
    fn card_rows(&self, window: &Window) -> u16 {
        2 + self.entry_parts(window).len() as u16 + self.child_panes(window).len() as u16
    }

    /// Whether any entry on the rail says how long ago, so the clock has
    /// to move it on.
    pub fn rail_shows_ages(&self) -> bool {
        self.show_rail && self.h.chat.agents.iter().any(|a| a.since > 0)
    }

    /// The picture, four cells wide and two rows tall, with the agent's mark
    /// under it on the third line. What it shows, first that applies:
    ///
    /// - the icon the person chose for the folder (`attache-host icons`):
    ///   an image placed over blank cells (kitty, iTerm2) — or, where the
    ///   terminal shows no pictures, its letters on the image's own average
    ///   colour; an emoji; letters and a colour of their choosing;
    /// - the repository's first letter centred on a pale tile in a hue
    ///   worked out from its name, or a folder on a grey tile for a folder in
    ///   no repository (`avatar.rs`) — where pictures cannot be shown, the
    ///   initials on a colour and an outline.
    ///
    /// It keeps its own colours on the selected row, so a window is found by
    /// its picture wherever the highlight is.
    ///
    /// Returns the colour under the picture's bottom-right corner when that
    /// is a colour rather than an image — what the badge is laid on there
    /// (`draw_badge`).
    #[allow(clippy::too_many_arguments)]
    fn draw_picture(
        &self,
        buf: &mut Buffer,
        x: u16,
        y: u16,
        right: u16,
        window: &Window,
        line: usize,
        style: Style,
        selected: bool,
        on_card: bool,
    ) -> Option<(u8, u8, u8)> {
        let mut cx = x;
        if line > 1 {
            return None;
        }
        // The row's own ground: the highlight's on the selected row, the
        // terminal's background elsewhere. Over a card picture there is
        // none to give: the card shows through the badge's corners.
        let row_ground = || {
            if on_card {
                None
            } else if selected {
                self.rail_highlight().0.and_then(|(_, bg)| colour_rgb(bg))
            } else if self.outer.answered_colours {
                let bg = self.outer.background;
                Some((bg.r, bg.g, bg.b))
            } else {
                None
            }
        };
        let repo = self.h.repos.get(&window.id);
        let name = repo.map(|r| r.name.clone()).unwrap_or_else(|| folder_name(&window.path));
        let icon = host::icon_for(&self.h.icons, &window.path);
        let chosen = |icon: &host::ProjectIcon| icon.colour.map(|c| self.rgb(c));
        match icon.map(|i| (i, &i.kind)) {
            Some((icon, host::IconKind::Image(path))) => {
                let key = icon_key(&self.h.name, path);
                // On the selected row, the copy already laid on the row's
                // colour: the picture sits on blank cells of the terminal's
                // own background, so a transparent corner would show that
                // background as a square around a rounded icon.
                // Not over a card picture, which shows through the corners.
                let on_selected = on_selected_key(key.strip_prefix(ICON_PREFIX).unwrap_or(""));
                let shown = if selected && !on_card && self.chat.images.ready(&on_selected).is_some() { on_selected } else { key.clone() };
                match self.chat.images.ready(&key) {
                    Some(_) if self.outer.graphics != crate::outer::Graphics::Blocks => {
                        let key = shown;
                        // Cells with no background of their own: the picture
                        // sits below any cell that has one (`Images::emit`).
                        put(buf, &mut cx, y, right, "    ", Style::reset());
                        self.add_rail_picture(Placement { key, x, y, cols: 4, rows: 1, from: line as u16, rows_total: 2, z: ICON_Z });
                        None
                    }
                    Some(ready) => {
                        let average = self.average_colour(&key, &ready.image);
                        letters_block(buf, x, y, right, line, &initials(&name), self.rgb(average), Some(average))
                    }
                    None => {
                        let colour = chosen(icon).unwrap_or_else(|| picture_colour(&name));
                        self.letters(buf, x, y, right, line, &initials(&name), colour, icon.colour)
                    }
                }
            }
            Some((_, host::IconKind::Emoji(emoji))) => {
                if line == 0 {
                    let pad = 3usize.saturating_sub(emoji.width());
                    put(buf, &mut cx, y, right, &format!(" {emoji}{}", " ".repeat(pad)), style);
                }
                row_ground()
            }
            Some((icon, host::IconKind::Letters(letters))) => {
                let colour = chosen(icon).unwrap_or_else(|| picture_colour(&name));
                self.letters(buf, x, y, right, line, letters, colour, icon.colour)
            }
            Some((icon, host::IconKind::Colour)) => {
                let colour = chosen(icon).unwrap_or_else(|| picture_colour(&name));
                self.letters(buf, x, y, right, line, &initials(&name), colour, icon.colour)
            }
            // No icon chosen: a tile with the repository's letter, or a
            // folder for a folder in no repository, drawn into one picture
            // so the letter is centred (`avatar.rs`).
            None if self.avatar_shown() => {
                let letter = repo.and_then(|_| initials(&name).chars().next());
                let key = crate::avatar::key(self.paint().dark, &name, letter, 4, 2);
                put(buf, &mut cx, y, right, "    ", Style::reset());
                self.add_rail_picture(Placement { key, x, y, cols: 4, rows: 1, from: line as u16, rows_total: 2, z: ICON_Z });
                None
            }
            None if repo.is_some() => self.letters(buf, x, y, right, line, &initials(&name), picture_colour(&name), None),
            None => {
                let outline = if line == 0 { " ┌┐ " } else { " └┘ " };
                put(buf, &mut cx, y, right, outline, style.fg(DIM));
                row_ground()
            }
        }
    }

    /// A window's picture, both its rows, on a ground of another colour than
    /// the terminal's — a tile's heading on the grid. A picture shows only
    /// under cells with no ground, so its transparent corners would be holes
    /// in the heading: it is a copy laid on that colour (`GROUNDED`).
    pub fn draw_picture_on(&self, buf: &mut Buffer, x: u16, y: u16, right: u16, window: &Window, ground: Color) {
        let style = Style::new().bg(ground);
        for line in 0..2 {
            self.draw_picture(buf, x, y + line as u16, right, window, line, style, false, true);
        }
        let Some((r, g, b)) = colour_rgb(ground) else { return };
        if let Some(p) = self.rail_pictures.borrow_mut().last_mut().filter(|p| p.x == x && p.y == y && p.rows == 2) {
            // Until the picture itself is there, it is asked for as it is.
            if self.chat.images.ready(&p.key).is_some() {
                p.key = format!("{}{GROUNDED}{r:02x}{g:02x}{b:02x}", p.key);
            }
        }
    }

    /// The terminal's background, `t` of the way to a window's own colour:
    /// its picture's, else the one its letters stand on.
    pub fn window_tint(&self, window: &Window, t: f64) -> Color {
        let name = self.h.repos.get(&window.id).map_or_else(|| folder_name(&window.path), |r| r.name.clone());
        let icon = host::icon_for(&self.h.icons, &window.path);
        let own = match icon.map(|i| &i.kind) {
            Some(host::IconKind::Image(path)) => {
                let key = icon_key(&self.h.name, path);
                self.chat.images.ready(&key).map(|ready| self.vivid_colour(&key, &ready.image))
            }
            _ => icon.and_then(|i| i.colour),
        };
        let (r, g, b) = own.or_else(|| colour_rgb(picture_colour(&name))).unwrap_or((128, 128, 128));
        let bg = self.paint().bg;
        let mix = |from: u8, to: u8| (from as f64 + (to as f64 - from as f64) * t).round() as u8;
        self.rgb((mix(bg.r, r), mix(bg.g, g), mix(bg.b, b)))
    }

    /// A picture's colour as a person would name it: its pixels weighed by
    /// how colourful they are, where the plain average of an icon is a grey.
    fn vivid_colour(&self, key: &str, image: &image::RgbaImage) -> (u8, u8, u8) {
        let kept = format!("vivid:{key}");
        if let Some(c) = self.icon_colours.borrow().get(&kept) {
            return *c;
        }
        let (mut sum, mut n) = ([0f64; 3], 0f64);
        for px in image.pixels().filter(|p| p[3] > 128) {
            let (most, least) = (px[0].max(px[1]).max(px[2]) as f64, px[0].min(px[1]).min(px[2]) as f64);
            // A little for every pixel, so a grey icon has its grey.
            let weight = 0.001 + if most > 0.0 { ((most - least) / most).powi(2) } else { 0.0 };
            for (s, v) in sum.iter_mut().zip([px[0], px[1], px[2]]) {
                *s += v as f64 * weight;
            }
            n += weight;
        }
        let c = if n == 0.0 { (128, 128, 128) } else { ((sum[0] / n) as u8, (sum[1] / n) as u8, (sum[2] / n) as u8) };
        self.icon_colours.borrow_mut().insert(kept, c);
        c
    }

    /// The agent's badge, two cells on the bottom-right of the picture —
    /// about a square, half the picture's width — when the terminal shows
    /// pictures. It sits above the icon (`BADGE_Z`), whose pixels show
    /// through its rounded corners.
    ///
    /// Its cells are blanked, because a picture shows only under cells with
    /// no background — so over a letters picture, whose colour is the
    /// cells' background, those corners showed the terminal's own
    /// background as a white square inside the coloured block. There the
    /// badge is a copy laid on `ground`, the colour that should be under
    /// it (made in `ground_badges`).
    fn draw_badge(&self, buf: &mut Buffer, x: u16, y: u16, right: u16, window: &Window, ground: Option<(u8, u8, u8)>) -> bool {
        let Some(key) = self.badge_key(window) else { return false };
        let key = match ground {
            // A drawn glyph takes what it is laid on as a field of its own.
            Some((r, g, b)) if key.starts_with(look::GLYPH_PREFIX) => format!("{key}:{r:02x}{g:02x}{b:02x}"),
            Some((r, g, b)) => format!("{key}{GROUNDED}{r:02x}{g:02x}{b:02x}"),
            None => key,
        };
        let mut bx = x + 2;
        put(buf, &mut bx, y, right, "  ", Style::reset());
        self.add_rail_picture(Placement { key, x: x + 2, y, cols: 2, rows: 1, from: 0, rows_total: 1, z: BADGE_Z });
        true
    }

    /// The selected entry's highlight as a picture, when the terminal can
    /// put text over one (kitty's protocol; iTerm2's pictures replace their
    /// cells): a rounded card over the entry that reaches part of the way
    /// into the gap rows above and below it, so the text has room inside
    /// it and the entries beside it stay clear — the card's edges can be
    /// anywhere, the text cannot move off its rows (the owner's choice
    /// among mock-ups, 2026-12-04). Its key, or None for the cells' own
    /// reverse colours.
    fn selection_card(&self, cols: u16, rows: u16) -> Option<String> {
        if !self.cards_shown() {
            return None;
        }
        let (_, ground) = self.rail_highlight().0?;
        let (r, g, b) = colour_rgb(ground)?;
        Some(format!("{CARD_PREFIX}{r:02x}{g:02x}{b:02x}:{cols}:{rows}"))
    }

    /// Whether this frame's rail pictures will be on screen with text over
    /// them: kitty's protocol, and nothing that hides the pictures
    /// (`App::pictures_hidden`).
    pub(crate) fn cards_shown(&self) -> bool {
        self.outer.graphics == crate::outer::Graphics::Kitty && !self.pictures_hidden()
    }

    /// A letters picture: on kitty a rounded tile picture under the letters,
    /// inset as an app icon is, so two above one another do not run into
    /// one block; elsewhere cells in the colour (`letters_block`). Returns
    /// what the badge is laid on there (`draw_picture`).
    #[allow(clippy::too_many_arguments)]
    fn letters(&self, buf: &mut Buffer, x: u16, y: u16, right: u16, line: usize, letters: &str, colour: Color, rgb: Option<(u8, u8, u8)>) -> Option<(u8, u8, u8)> {
        let shown = colour_rgb(colour);
        let Some((r, g, b)) = shown.filter(|_| self.cards_shown()) else {
            return letters_block(buf, x, y, right, line, letters, colour, rgb);
        };
        let style = Style::new().fg(letters_ink(rgb)).bg(Color::Reset).add_modifier(Modifier::BOLD);
        let mut cx = x;
        put(buf, &mut cx, y, right, &letters_text(line, letters), style);
        let key = format!("{TILE_PREFIX}{r:02x}{g:02x}{b:02x}");
        self.add_rail_picture(Placement { key, x, y, cols: 4, rows: 1, from: line as u16, rows_total: 2, z: ICON_Z });
        None
    }

    /// Make the pictures this frame places that are drawn here rather than
    /// read — the badges laid on a colour, the selection's card, the letters
    /// tiles — when they do not exist yet, before the frame's pictures go
    /// out. Each is made once; its key says everything it is made from.
    pub fn make_rail_pictures(&mut self, placed: &[Placement]) {
        let hex = |s: &str| u32::from_str_radix(s, 16).ok().map(|v| ((v >> 16) as u8, (v >> 8) as u8, v as u8));
        let (cw, ch) = self.picture_cell();
        for p in placed {
            if self.chat.images.ready(&p.key).is_some() {
                continue;
            }
            // A copy laid on a colour is made from the drawn one below.
            if p.key.starts_with(crate::avatar::PREFIX) && !p.key.contains(GROUNDED) {
                // Its size in cells ends its key: 4 by 2 on the rail, 2 by 1
                // in a menu.
                let mut f = p.key.rsplit(':').map(|n| n.parse::<u32>().ok());
                let (rows, cols) = (f.next().flatten().unwrap_or(2), f.next().flatten().unwrap_or(4));
                if let Some(image) = crate::avatar::image(&p.key, cols * cw, rows * ch) {
                    self.chat.images.made(p.key.clone(), image);
                }
                continue;
            }
            if p.key.starts_with(crate::dashboard::DASH_PREFIX) {
                self.make_dash_picture(&p.key, cw, ch);
                continue;
            }
            if let Some(rest) = p.key.strip_prefix(look::GLYPH_PREFIX) {
                let f: Vec<&str> = rest.split(':').collect();
                // An optional sixth field: the colour it is laid on, filled
                // in under its rounded corners (`draw_badge`).
                let (name, ink, ground, cols, rows, under) = match f[..] {
                    [n, i, g, c, r] => (n, i, g, c, r, None),
                    [n, i, g, c, r, u] => (n, i, g, c, r, Some(u)),
                    _ => continue,
                };
                let (Some(ink), Some(ground), Ok(cols), Ok(rows)) = (hex(ink), hex(ground), cols.parse::<u32>(), rows.parse::<u32>()) else {
                    continue;
                };
                let mut image = look::glyph_image(name, cols * cw, rows * ch, ink, ground);
                if let Some(under) = under.and_then(hex) {
                    for px in image.pixels_mut() {
                        let a = px[3] as f32 / 255.0;
                        let mix = |top: u8, bottom: u8| (bottom as f32 + (top as f32 - bottom as f32) * a).round() as u8;
                        *px = image::Rgba([mix(px[0], under.0), mix(px[1], under.1), mix(px[2], under.2), 255]);
                    }
                }
                self.chat.images.made(p.key.clone(), image);
            } else if let Some(rest) = p.key.strip_prefix(SHAPE_PREFIX) {
                let f: Vec<&str> = rest.split(':').collect();
                let [colour, cols, rows, radius, ix, iy] = f[..] else { continue };
                let (Some(colour), Ok(cols), Ok(rows), Ok(radius), Ok(ix), Ok(iy)) =
                    (hex(colour), cols.parse::<u32>(), rows.parse::<u32>(), radius.parse::<f32>(), ix.parse::<f32>(), iy.parse::<f32>())
                else {
                    continue;
                };
                let image = rounded_rect(cols * cw, rows * ch, (ix * cw as f32) as u32, (iy * ch as f32) as u32, radius * ch as f32, colour);
                self.chat.images.made(p.key.clone(), image);
            } else if let Some((base, colour)) = p.key.split_once(GROUNDED) {
                let Some(ground) = hex(colour) else { continue };
                let base = base.to_string();
                self.chat.images.derive(&base, p.key.clone(), |image| flatten(image, ground));
            } else if let Some(rest) = p.key.strip_prefix(CARD_PREFIX) {
                let mut parts = rest.split(':');
                let (Some(colour), Some(cols), Some(rows)) = (parts.next(), parts.next(), parts.next()) else { continue };
                let (Some(colour), Ok(cols), Ok(rows)) = (hex(colour), cols.parse::<u32>(), rows.parse::<u32>()) else { continue };
                let (w, h) = (cols * cw, rows * ch);
                // Over the entry and 0.4 of the gap above and below it —
                // room around the text, and 0.6 of a row left between the
                // card and the next entry — short of the rail's edges by a
                // third of a column.
                let image = rounded_rect(w, h, cw / 3, ch * 3 / 5, ch as f32 * ROUND, colour);
                self.chat.images.made(p.key.clone(), image);
            } else if let Some(corner) = Corner::of(&p.key) {
                self.chat.images.made(p.key.clone(), corner.image(cw, ch));
            } else if let Some(colour) = p.key.strip_prefix(TILE_PREFIX) {
                let Some(colour) = hex(colour) else { continue };
                let (w, h) = (4 * cw, 2 * ch);
                // An app icon's proportions (Apple's grid: 824 of 1024),
                // so a tile sits among the image icons as one of them.
                let side = w.min(h) as f32 * 0.805;
                let image = rounded_rect(w, h, ((w as f32 - side) / 2.0) as u32, ((h as f32 - side) / 2.0) as u32, side * 0.225, colour);
                self.chat.images.made(p.key.clone(), image);
            }
        }
    }

    /// One cell in the pixels the drawn pictures are made at: the
    /// terminal's own size, doubled until a row is at least 32 pixels so a
    /// rounded corner stays smooth when the terminal scales the picture.
    fn picture_cell(&self) -> (u32, u32) {
        let (mut w, mut h) = match self.cell_px {
            (w, h) if w > 0 && h > 0 => (w as u32, h as u32),
            _ => (10, 20),
        };
        while h < 32 {
            w *= 2;
            h *= 2;
        }
        (w, h)
    }

    /// The key of the badge this window's agent gets, when there is one and
    /// the terminal can show it.
    fn badge_key(&self, window: &Window) -> Option<String> {
        if self.outer.graphics == crate::outer::Graphics::Blocks {
            return None;
        }
        // Several agents: no one agent speaks for the window, so the badge
        // says "panes" rather than whichever agent's pane is active (the
        // owner's ask, 2026-12-08). Drawn at the cell size when placed.
        if self.child_panes(window).len() > 1 {
            return Some(PANES_BADGE.to_string());
        }
        let agent = self.window_agent(&window.id)?;
        let key = badge_key(&agent.kind)?;
        self.chat.images.ready(&key).map(|_| key)
    }

    /// Put the built-in agent badges among the pictures, once, at start.
    pub fn load_badges(&mut self) {
        for (kind, bytes) in BADGES {
            let Some(key) = badge_key(kind) else { continue };
            let result = image::load_from_memory(bytes).map(|i| (i.to_rgba8(), bytes.to_vec())).map_err(|e| e.to_string());
            self.chat.images.arrived(key, result);
        }
        let brand = image::load_from_memory(BRAND_PNG).map(|i| (i.to_rgba8(), BRAND_PNG.to_vec())).map_err(|e| e.to_string());
        self.chat.images.arrived(BRAND_KEY.to_string(), brand);
        // The default icons' font, read off the main thread; the event that
        // follows only asks for a frame, which draws with it.
        let events = self.events.clone();
        crate::avatar::warm(move || {
            let _ = events.send(crate::AppEvent::Then(Box::new(|_: &mut App| {})));
        });
    }

    /// Whether pictures can be shown over an open menu: kitty's protocol,
    /// which puts a picture above a cell's background and under its text,
    /// and boxes filled with a ground of their own — without one every
    /// picture is hidden while a menu is open (`App::pictures_hidden`).
    pub fn menu_pictures(&self) -> bool {
        self.outer.graphics == crate::outer::Graphics::Kitty && crate::overlay::has_ground()
    }

    /// A saved project's picture in a menu, by the rail's rule for a
    /// window in that folder: the icon the person chose for it, else the
    /// drawn tile with its first letter (`avatar.rs`), else letters on a
    /// colour where pictures cannot be shown.
    pub fn project_menu_icon(&self, p: &host::Project) -> MenuPic {
        let name = folder_name(if p.folder.is_empty() { &p.path } else { &p.folder });
        let pictures = self.menu_pictures();
        let letters = |text: &str, colour: Color| {
            let mut text: String = text.chars().take(2).collect();
            while text.width() < 2 {
                text.push(' ');
            }
            let ink = letters_ink(colour_rgb(colour));
            MenuPic::Text(text, Style::new().fg(ink).bg(colour).add_modifier(Modifier::BOLD))
        };
        let icon = Some(p.folder.as_str()).filter(|f| !f.is_empty()).and_then(|f| host::icon_for(&self.h.icons, f));
        match icon {
            Some(icon) => {
                let colour = icon.colour.map(|c| self.rgb(c)).unwrap_or_else(|| picture_colour(&name));
                match &icon.kind {
                    host::IconKind::Image(file) => {
                        let key = icon_key(&self.h.name, file);
                        if pictures && self.chat.images.ready(&key).is_some() { MenuPic::Picture(key) } else { letters(&initials(&name), colour) }
                    }
                    host::IconKind::Emoji(e) => {
                        let mut e = e.clone();
                        if e.width() < 2 {
                            e.push(' ');
                        }
                        MenuPic::Text(e, Style::new())
                    }
                    host::IconKind::Letters(l) => letters(l, colour),
                    host::IconKind::Colour => letters(&initials(&name), colour),
                }
            }
            None if pictures && crate::avatar::ready() => {
                MenuPic::Picture(crate::avatar::key(self.paint().dark, &name, initials(&name).chars().next(), 2, 1))
            }
            None => letters(&initials(&name), picture_colour(&name)),
        }
    }

    /// The badge of the agent a project starts, as on the rail; its name,
    /// dim, where pictures cannot be shown. None for an agent with no badge.
    pub fn agent_menu_badge(&self, kind: &str, label: Option<&str>) -> Option<MenuPic> {
        let key = badge_key(kind)?;
        if self.menu_pictures() && self.chat.images.ready(&key).is_some() {
            return Some(MenuPic::Picture(key));
        }
        Some(MenuPic::Text(label.unwrap_or(kind).to_string(), Style::new().add_modifier(Modifier::DIM)))
    }

    /// Whether a window with no icon chosen gets its drawn tile
    /// (`avatar.rs`): pictures can be shown and the font has been read.
    fn avatar_shown(&self) -> bool {
        self.outer.graphics != crate::outer::Graphics::Blocks && crate::avatar::ready()
    }

    /// The title: the briefcase and the name, the dashboard's button. Where
    /// pictures cannot be drawn the briefcase is a diamond.
    pub(super) fn draw_brand(&self, buf: &mut Buffer, rail: Rect, y: u16) {
        let right = rail.right();
        if self.cards_shown() && self.chat.images.ready(BRAND_KEY).is_some() {
            self.add_rail_picture(Placement { key: BRAND_KEY.into(), x: rail.x + 1, y, cols: 2, rows: 1, from: 0, rows_total: 1, z: ICON_Z });
        } else {
            let accent = self.rail_highlight().0.map_or(DIM, |(_, accent)| accent);
            let mut x = rail.x + 1;
            put(buf, &mut x, y, right, "◆", Style::new().fg(accent));
        }
        let mut x = rail.x + 4;
        put(buf, &mut x, y, right, "Attaché", Style::new().add_modifier(Modifier::BOLD));
    }

    /// A project icon was read: make its copy for the selected row, laid
    /// on the row's colour — the terminal's text colour, which the
    /// highlight uses as its ground (`Highlight::base`). With the
    /// terminal's colours unknown the highlight is reverse video, whose
    /// colour cannot be matched, and the picture stays as it is.
    /// The terminal's colours changed: lay every icon's selected-row copy
    /// on the new colour.
    pub fn icons_on_new_ground(&mut self) {
        let keys: Vec<String> = self.chat.images.states.keys().filter(|k| k.starts_with(ICON_PREFIX)).cloned().collect();
        for key in keys {
            self.icon_arrived(&key);
        }
    }

    pub fn icon_arrived(&mut self, key: &str) {
        if !self.outer.answered_colours {
            return;
        }
        let Some(tail) = key.strip_prefix(ICON_PREFIX) else { return };
        let ground = self.outer.foreground;
        let to = on_selected_key(tail);
        self.chat.images.derive(key, to, |image| flatten(image, (ground.r, ground.g, ground.b)));
    }

    /// One row of a picture, joined to the row above it when it continues
    /// the same picture, as the chat page joins its rows.
    pub(crate) fn add_rail_picture(&self, p: Placement) {
        let mut placed = self.rail_pictures.borrow_mut();
        if let Some(last) = placed.last_mut() {
            if last.key == p.key && last.x == p.x && last.y + last.rows == p.y && last.from + last.rows == p.from {
                last.rows += 1;
                return;
            }
        }
        placed.push(p);
    }

    pub(crate) fn rgb(&self, (r, g, b): (u8, u8, u8)) -> Color {
        if self.outer.truecolor {
            Color::Rgb(r, g, b)
        } else {
            Color::Indexed(crate::embed::nearest_256(alacritty_terminal::vte::ansi::Rgb { r, g, b }))
        }
    }

    /// The average of a picture's opaque pixels, worked out once.
    fn average_colour(&self, key: &str, image: &image::RgbaImage) -> (u8, u8, u8) {
        if let Some(c) = self.icon_colours.borrow().get(key) {
            return *c;
        }
        let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
        for px in image.pixels().filter(|p| p[3] > 128) {
            r += px[0] as u64;
            g += px[1] as u64;
            b += px[2] as u64;
            n += 1;
        }
        let c = if n == 0 { (128, 128, 128) } else { ((r / n) as u8, (g / n) as u8, (b / n) as u8) };
        self.icon_colours.borrow_mut().insert(key.to_string(), c);
        c
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_entry_line(
        &self,
        buf: &mut Buffer,
        x: u16,
        y: u16,
        right: u16,
        window: &Window,
        line: usize,
        style: Style,
        hl: &crate::overlay::Highlight,
    ) {
        let mut x = x;
        let parts = self.entry_parts(window);
        let Some(part) = parts.get(line) else { return };
        // A window with agents in several panes: the entry is the window's
        // own — its folder, how many agents, the most urgent state (first
        // in attache-host's order) — and each agent is a child line below.
        let children = self.child_panes(window).len();
        let agent = if children > 1 {
            self.h.chat.agents.iter().find(|a| a.window == window.id)
        } else {
            self.window_agent(&window.id)
        };
        let edge = right.saturating_sub(1);
        match part {
            Part::Title => {
                let heading = self.heading(window);
                // Right to left: how long ago, the state's dot, the tags.
                let mut tail: Vec<(String, Style)> = Vec::new();
                if let Some(a) = agent.filter(|a| a.since > 0 && children < 2) {
                    tail.push((format!(" {}", age(a.since, now())), hl.mark(style, DIM)));
                }
                // The state is in words on the second line; a dot only when
                // the words are switched off.
                if let Some(colour) = agent.filter(|_| !self.rail_agent_text).and_then(|a| phase_colour(a.phase)) {
                    tail.push((" ●".into(), hl.mark(style, colour)));
                }
                for tag in window.tags.iter().rev().filter_map(|t| self.h.tags.iter().find(|tag| &tag.id == t)) {
                    tail.push(("●".into(), hl.mark(style, host::tag_color(&tag.color))));
                }
                let tail_w: u16 = tail.iter().map(|(t, _)| t.width() as u16).sum();
                // A finished turn nobody has looked at yet reads as unread.
                let mut title_style = style;
                if self.h.chat.agents.iter().any(|a| a.window == window.id && a.phase == crate::agents::Phase::Done) {
                    title_style = title_style.add_modifier(Modifier::BOLD);
                }
                let limit = edge.saturating_sub(tail_w);
                let text = truncate_end(&heading, limit.saturating_sub(x) as usize);
                put(buf, &mut x, y, limit, &text, title_style);
                let mut tx = edge.saturating_sub(tail_w);
                for (text, st) in tail.iter().rev() {
                    put(buf, &mut tx, y, edge, text, *st);
                }
            }
            Part::Detail => {
                // `✳ Attache · fix/rail-flicker      needs you`
                // The mark in text only where the badge is not drawn.
                if let Some(a) = agent.filter(|_| self.badge_key(window).is_none() && children < 2) {
                    let (mark, colour) = kind_mark(&a.kind);
                    let mark_style = match colour {
                        Some(c) => hl.mark(style, c),
                        None => style,
                    };
                    put(buf, &mut x, y, edge, mark, mark_style);
                    put(buf, &mut x, y, edge, " ", style);
                }
                let state = agent.filter(|_| self.rail_agent_text).map(phase_word);
                // tmux's word is drawn whether or not ours is: it is there
                // to be compared (issue #46).
                let tmux = agent.filter(|_| children < 2).and_then(tmux_word);
                let tmux_w = tmux.as_ref().map_or(0, |(w, _)| w.width() as u16 + 1);
                let state_w = state.map(|(w, _)| w.width() as u16 + 1).unwrap_or(0) + tmux_w;
                // A zoomed window shows one pane of several; said first, so
                // the window does not pass for one with a single pane.
                let zoomed = self.window_zoomed(&window.id);
                if zoomed {
                    put(buf, &mut x, y, edge, ZOOMED_NOTE, hl.mark(style, Color::Indexed(179)));
                }
                if children > 1 {
                    // The heading is already the repository; here its
                    // branch, when it is not the main line, and the count.
                    let mut text = match self.h.repos.get(&window.id) {
                        Some(repo) if repo.branch != "main" && repo.branch != "master" && self.rail_git => {
                            format!("{} · ", repo.branch)
                        }
                        _ => String::new(),
                    };
                    text.push_str(&format!("{children} agents"));
                    let room = edge.saturating_sub(x + state_w);
                    put(buf, &mut x, y, edge, &head_truncate(&text, room as usize), hl.mark(style, DIM));
                } else if self.rail_git {
                    let place = self.place(window);
                    let room = edge.saturating_sub(x + state_w);
                    let text = head_truncate(&place, room as usize);
                    put(buf, &mut x, y, edge, &text, hl.mark(style, DIM));
                }
                let mut sx = edge.saturating_sub(state_w.saturating_sub(1)).max(x + 1);
                if let Some((word, colour)) = &tmux {
                    put(buf, &mut sx, y, edge, word, hl.mark(style, *colour).add_modifier(Modifier::ITALIC));
                    if state.is_some() {
                        put(buf, &mut sx, y, edge, " ", style);
                    }
                }
                if let Some((word, colour)) = state {
                    put(buf, &mut sx, y, edge, word, hl.mark(style, colour));
                }
            }
            Part::Blank => {}
        }
    }

    /// `Attache · fix/rail-flicker`: the repository and its branch, the
    /// branch left out when it is the main line; the folder's name outside
    /// a repository.
    pub fn place(&self, window: &Window) -> String {
        match self.h.repos.get(&window.id) {
            Some(repo) if repo.branch == "main" || repo.branch == "master" => repo.name.clone(),
            Some(repo) => format!("{} · {}", repo.name, repo.branch),
            None => {
                let home = std::env::var("HOME").unwrap_or_default();
                if !home.is_empty() && window.path == home { "~".into() } else { folder_name(&window.path) }
            }
        }
    }

    // MARK: keyboard navigation

    /// The next or previous window in rail order, across every host: past
    /// the last window of one host comes the first of the next.
    pub fn step_window(&mut self, forward: bool) {
        let mut order: Vec<(String, String, String)> = Vec::new();
        for name in self.host_names() {
            let theirs = self
                .with_host(&name, |app| {
                    app.window_order().iter().map(|w| (app.h.name.clone(), w.session.clone(), w.id.clone())).collect::<Vec<_>>()
                })
                .unwrap_or_default();
            order.extend(theirs);
        }
        let current = self.current_window().map(|w| (self.front.clone(), w.session.clone(), w.id.clone()));
        self.step_to(order, current, forward);
    }

    /// The next or previous session in rail order, across every host.
    pub fn step_session(&mut self, forward: bool) {
        let mut order: Vec<(String, String, String)> = Vec::new();
        for name in self.host_names() {
            let theirs = self
                .with_host(&name, |app| {
                    app.h.sessions.iter().map(|s| (app.h.name.clone(), s.id.clone(), String::new())).collect::<Vec<_>>()
                })
                .unwrap_or_default();
            order.extend(theirs);
        }
        let current = self.current_session().map(|s| (self.front.clone(), s, String::new()));
        self.step_to(order, current, forward);
    }

    fn step_to(&mut self, order: Vec<(String, String, String)>, current: Option<(String, String, String)>, forward: bool) {
        if order.is_empty() {
            return;
        }
        let at = current.and_then(|c| order.iter().position(|o| *o == c)).unwrap_or(0);
        let next = if forward { (at + 1) % order.len() } else { (at + order.len() - 1) % order.len() };
        let (host, session, window) = order[next].clone();
        let window = Some(window.as_str()).filter(|w| !w.is_empty());
        self.switch_front(&host, &session, window);
    }

    pub fn nth_window(&mut self, n: usize) {
        let Some(session) = self.current_session() else { return };
        let target = self
            .h.windows
            .iter()
            .filter(|w| w.session == session && !self.h.hidden.contains(&w.id))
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
        // Read from this machine's disk, so only for this machine's windows:
        // the same path on another host could name a different repository.
        if self.h.tmux.is_remote() {
            self.h.repos = Default::default();
        } else {
            // Read on a thread — a folder on a network volume can hold a
            // `stat` for as long as it likes — and kept only if no later
            // read was asked for meanwhile.
            self.h.repos_asked += 1;
            let (asked, host) = (self.h.repos_asked, self.h.name.clone());
            let paths: Vec<(String, String)> = self.h.windows.iter().map(|w| (w.id.clone(), w.path.clone())).collect();
            self.off_main(
                move || paths.into_iter().filter_map(|(id, path)| Some((id, repo_of(&path)?))).collect(),
                move |app, repos| {
                    app.with_host(&host, |a| {
                        if a.h.repos_asked == asked {
                            a.h.repos = repos;
                        }
                    });
                },
            );
        }
        let existing: std::collections::HashSet<String> = self.h.windows.iter().map(|w| w.id.clone()).collect();
        self.h.hidden.retain(|id| existing.contains(id));
        let current = self.current_window().map(|w| w.id.clone());
        match (&current, &self.h.hiding_active) {
            (Some(c), Some(h)) if c == h => {}
            (Some(c), _) => {
                self.h.hiding_active = None;
                self.h.hidden.remove(c);
            }
            _ => {}
        }
        // The tool on the right follows the window in front, not a list
        // another host just sent.
        if self.in_front() {
            self.follow_window();
        }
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

/// The repository holding `path`: its folder's name, and the branch
/// checked out from its HEAD file — `ref: refs/heads/<name>`, or the first
/// seven of a detached commit. A worktree's `.git` is a file naming the
/// real folder.
pub fn repo_of(path: &str) -> Option<Repo> {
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
            let branch = match head.strip_prefix("ref: refs/heads/") {
                Some(name) => name.to_string(),
                None => head.chars().take(7).collect(),
            };
            return Some(Repo { name: folder_name(&dir.to_string_lossy()), branch });
        }
        dir = dir.parent()?;
    }
}

/// Two letters for a repository's picture: the first of each of its first
/// two words (`attache-android`, `AttacheAndroid` → `AA`), or the first two
/// of a single word (`attache` → `At`). A wide first character — a CJK
/// name — is the picture by itself.
pub(crate) fn initials(name: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut prev_lower = false;
    for c in name.chars() {
        if !c.is_alphanumeric() {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            prev_lower = false;
            continue;
        }
        if c.is_uppercase() && prev_lower && !word.is_empty() {
            words.push(std::mem::take(&mut word));
        }
        prev_lower = c.is_lowercase() || c.is_ascii_digit();
        word.push(c);
    }
    if !word.is_empty() {
        words.push(word);
    }
    let Some(first) = words.first().and_then(|w| w.chars().next()) else { return "?".into() };
    if unicode_width::UnicodeWidthChar::width(first).unwrap_or(1) >= 2 {
        return first.to_string();
    }
    let second = match words.get(1) {
        Some(w) => w.chars().next().map(|c| c.to_uppercase().to_string()),
        None => words[0].chars().nth(1).filter(|c| unicode_width::UnicodeWidthChar::width(*c) == Some(1)).map(|c| c.to_lowercase().to_string()),
    };
    format!("{}{}", first.to_uppercase(), second.unwrap_or_default())
}

/// A repository's colour, worked out from its name so the same repository
/// is the same colour in every window, on every run, with nothing stored.
/// Mid-tone 256-colour entries that carry white letters on a dark scheme
/// and a light one alike.
pub(crate) fn picture_colour(name: &str) -> Color {
    const PALETTE: [u8; 16] = [25, 29, 31, 61, 64, 66, 94, 96, 97, 125, 130, 131, 133, 136, 166, 168];
    let hash = name.to_lowercase().bytes().fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
    Color::Indexed(PALETTE[hash as usize % PALETTE.len()])
}

/// Project icons sit below the badges laid on them; both stay below any
/// cell with a background, so a menu or a tooltip covers them.
const ICON_Z: i32 = crate::chat::images::UNDER_GROUNDED_CELLS - 2;
/// The selection's card, below the icons on it.
const CARD_Z: i32 = crate::chat::images::UNDER_GROUNDED_CELLS - 3;
const BADGE_Z: i32 = crate::chat::images::UNDER_GROUNDED_CELLS - 1;

/// The agent badges, built in (`assets/agents/README.md`).
const BADGES: [(&str, &[u8]); 5] = [
    ("claude", include_bytes!("../assets/agents/claude.png")),
    ("codex", include_bytes!("../assets/agents/codex.png")),
    ("agy", include_bytes!("../assets/agents/agy.png")),
    ("gemini", include_bytes!("../assets/agents/gemini.png")),
    ("grok", include_bytes!("../assets/agents/grok.png")),
];

fn badge_key(kind: &str) -> Option<String> {
    BADGES.iter().any(|(k, _)| *k == kind).then(|| format!("badge:{kind}"))
}

/// The badge of a window with several agents: the panes glyph, white on
/// slate, two cells by one.
/// Before the second line of a zoomed window's entry.
pub const ZOOMED_NOTE: &str = "⤢ zoomed · ";

const PANES_BADGE: &str = "glyph:panes:ffffff:5a6478:2:1";

/// Between a badge's key and the colour its copy is laid on
/// (`badge:claude:on:6c3483`).
const GROUNDED: &str = ":on:";
/// The selection's card: `card:<colour>:<columns>`.
const CARD_PREFIX: &str = "card:";
/// How round the selection's card and the grid's cards are, in rows.
const ROUND: f32 = 0.4;
/// A corner of a card on the grid (`Corner`).
const CORNER_PREFIX: &str = "corner:";
/// DESIGN STUDY (`rail_look.rs`): a rounded shape — colour, columns, rows,
/// radius in rows, insets in columns and rows.
const SHAPE_PREFIX: &str = "shape:";
/// A letters picture's tile: `tile:<colour>`.
pub(crate) const TILE_PREFIX: &str = "tile:";

/// A rounded rectangle in `colour`, inset from each side of a `w` × `h`
/// picture by `ix` and `iy`, its edge smoothed over a pixel; transparent
/// around it.
fn rounded_rect(w: u32, h: u32, ix: u32, iy: u32, radius: f32, (r, g, b): (u8, u8, u8)) -> image::RgbaImage {
    let (half_w, half_h) = ((w as f32 - 2.0 * ix as f32) / 2.0, (h as f32 - 2.0 * iy as f32) / 2.0);
    let radius = radius.min(half_w).min(half_h).max(0.0);
    let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
    image::RgbaImage::from_fn(w, h, |x, y| {
        // Distance outside the shape, negative inside.
        let qx = (x as f32 + 0.5 - cx).abs() - (half_w - radius);
        let qy = (y as f32 + 0.5 - cy).abs() - (half_h - radius);
        let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - radius;
        let a = (0.5 - outside).clamp(0.0, 1.0);
        image::Rgba([r, g, b, (a * 255.0).round() as u8])
    })
}

/// Which corner of a grid's card a picture is.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum CornerOf {
    /// The heading's: its colour inside.
    Head,
    /// The card's foot: nothing inside, so the terminal's own background is.
    Foot,
    /// A foot whose row has a ground of its own: that inside.
    Floor,
    /// The foot of the tile with the keyboard: its edge goes round it, into
    /// the row under the card where the edge's bottom is.
    Edge,
}

/// One corner of a card on the grid, a column wide: what is outside the
/// curve in the colour the cards lie on. Four of these and not one picture
/// of the whole card, so that every card of a colour shares them and a
/// tile's size is not in them.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Corner {
    pub of: CornerOf,
    pub right: bool,
    pub desk: (u8, u8, u8),
    /// The heading's colour, or the edge's.
    pub colour: (u8, u8, u8),
}

impl Corner {
    pub fn rows(&self) -> u16 {
        if self.of == CornerOf::Edge { 2 } else { 1 }
    }

    fn key(&self) -> String {
        let of = match self.of {
            CornerOf::Head => "head",
            CornerOf::Foot => "foot",
            CornerOf::Floor => "floor",
            CornerOf::Edge => "edge",
        };
        let hex = |(r, g, b): (u8, u8, u8)| format!("{r:02x}{g:02x}{b:02x}");
        format!("{CORNER_PREFIX}{of}:{}:{}:{}", if self.right { "r" } else { "l" }, hex(self.desk), hex(self.colour))
    }

    fn of(key: &str) -> Option<Corner> {
        let hex = |s: &str| u32::from_str_radix(s, 16).ok().map(|v| ((v >> 16) as u8, (v >> 8) as u8, v as u8));
        let f: Vec<&str> = key.strip_prefix(CORNER_PREFIX)?.split(':').collect();
        let [of, side, desk, colour] = f[..] else { return None };
        let of = match of {
            "head" => CornerOf::Head,
            "foot" => CornerOf::Foot,
            "floor" => CornerOf::Floor,
            "edge" => CornerOf::Edge,
            _ => return None,
        };
        Some(Corner { of, right: side == "r", desk: hex(desk)?, colour: hex(colour)? })
    }

    pub fn placement(&self, x: u16, y: u16) -> Placement {
        Placement { key: self.key(), x, y, cols: 1, rows: self.rows(), from: 0, rows_total: self.rows(), z: ICON_Z }
    }

    fn image(&self, cw: u32, ch: u32) -> image::RgbaImage {
        // The edge's thickness is that of the blocks it joins: ▎ a quarter
        // of a column, ▔ an eighth of a row.
        let (side, under) = ((cw as f32 / 4.0).round(), (ch as f32 / 8.0).round());
        let radius = (ch as f32 * ROUND).min(cw as f32);
        // How much of a pixel is inside the curve, `x` and `y` measured into
        // the card from the corner's two sides.
        let inside = |x: f32, y: f32, radius: f32| {
            let (qx, qy) = (radius - x, radius - y);
            let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - radius;
            (0.5 - outside).clamp(0.0, 1.0)
        };
        image::RgbaImage::from_fn(cw, ch * self.rows() as u32, |px, py| {
            let (x, y) = (px as f32 + 0.5, py as f32 + 0.5);
            let x = if self.right { cw as f32 - x } else { x };
            let (card, colour) = match self.of {
                CornerOf::Head => {
                    let card = inside(x, y, radius);
                    (card, card)
                }
                CornerOf::Foot => (inside(x, ch as f32 - y, radius), 0.0),
                CornerOf::Floor => {
                    let card = inside(x, ch as f32 - y, radius);
                    (card, card)
                }
                CornerOf::Edge => {
                    let y = ch as f32 + under - y;
                    let card = inside(x, y, radius);
                    (card, card - inside(x - side, y - under, (radius - side.max(under)).max(0.0)).min(card))
                }
            };
            let desk = 1.0 - card;
            let alpha = desk + colour;
            let mix = |d: u8, c: u8| if alpha > 0.0 { ((d as f32 * desk + c as f32 * colour) / alpha).round() as u8 } else { d };
            image::Rgba([mix(self.desk.0, self.colour.0), mix(self.desk.1, self.colour.1), mix(self.desk.2, self.colour.2), (alpha * 255.0).round() as u8])
        })
    }
}

/// The colour a cell drawn in `colour` shows, when that is known: an exact
/// colour, or an entry of the 256-colour cube or grey ramp, which every
/// terminal draws as xterm does. The first sixteen are the scheme's own.
/// A colour white text reads on: the colour itself when white already
/// stands out from it by 3:1 (WCAG's bar for bold text), else the colour
/// darkened just until it does — an orange or a yellow tag gets a deeper
/// shade of itself rather than dark text.
pub(crate) fn for_white_text(rgb: (u8, u8, u8)) -> (u8, u8, u8) {
    let luminance = |(r, g, b): (u8, u8, u8)| {
        let lin = |c: u8| {
            let c = c as f64 / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
    };
    let mut shade = rgb;
    for step in 0..=20 {
        let t = 1.0 - step as f64 * 0.04;
        shade = ((rgb.0 as f64 * t) as u8, (rgb.1 as f64 * t) as u8, (rgb.2 as f64 * t) as u8);
        if 1.05 / (luminance(shade) + 0.05) >= 3.0 {
            break;
        }
    }
    shade
}

pub(crate) fn colour_rgb(colour: Color) -> Option<(u8, u8, u8)> {
    match colour {
        Color::Rgb(r, g, b) => Some((r, g, b)),
        Color::Indexed(n) if n >= 16 => {
            let c = crate::embed::xterm_palette(n as usize);
            Some((c.r, c.g, c.b))
        }
        _ => None,
    }
}

/// What every project icon's key starts with among the pictures.
pub const ICON_PREFIX: &str = "icon:";

/// The key a project icon's image is known by among the pictures.
/// A host's picture for a folder: the host is in the key because two hosts
/// can each have a picture at the same path.
pub fn icon_key(host: &str, path: &std::path::Path) -> String {
    format!("{ICON_PREFIX}{host}\u{1f}{}", path.display())
}

/// The key of its copy laid on the selected row's colour.
/// `tail` is what follows `ICON_PREFIX` in the picture's own key.
fn on_selected_key(tail: &str) -> String {
    format!("icon-on-selected:{tail}")
}

/// Lay a picture on an opaque colour, so its transparent parts show that
/// colour wherever it is placed.
fn flatten(image: &image::RgbaImage, (br, bg, bb): (u8, u8, u8)) -> image::RgbaImage {
    let mut out = image.clone();
    for px in out.pixels_mut() {
        let a = px[3] as u32;
        let mix = |c: u8, b: u8| ((c as u32 * a + b as u32 * (255 - a) + 127) / 255) as u8;
        *px = image::Rgba([mix(px[0], br), mix(px[1], bg), mix(px[2], bb), 255]);
    }
    out
}

/// One row of a letters picture: the letters on the top row, the colour on
/// both. The letters are white, or black on a light colour when the colour
/// is known exactly (`rgb`).
#[allow(clippy::too_many_arguments)]
/// Returns the colour the block shows, when it is known (`colour_rgb`).
fn letters_block(buf: &mut Buffer, x: u16, y: u16, right: u16, line: usize, letters: &str, colour: Color, rgb: Option<(u8, u8, u8)>) -> Option<(u8, u8, u8)> {
    let block = Style::new().bg(colour).fg(letters_ink(rgb)).add_modifier(Modifier::BOLD);
    let mut x = x;
    put(buf, &mut x, y, right, &letters_text(line, letters), block);
    colour_rgb(colour)
}

/// White letters, or black on a light colour when the colour is known
/// exactly.
fn letters_ink(rgb: Option<(u8, u8, u8)>) -> Color {
    let light = rgb.is_some_and(|(r, g, b)| 0.299 * r as f64 + 0.587 * g as f64 + 0.114 * b as f64 > 170.0);
    if light { Color::Indexed(16) } else { Color::Indexed(231) }
}

/// A letters picture's row of text, four cells: the letters on the top row.
fn letters_text(line: usize, letters: &str) -> String {
    if line == 0 {
        let pad = 3usize.saturating_sub(letters.width());
        format!(" {letters}{}", " ".repeat(pad))
    } else {
        "    ".to_string()
    }
}

/// The agent's mark under its picture, and its colour (None: the text's).
pub fn kind_mark(kind: &str) -> (&'static str, Option<Color>) {
    match kind {
        "claude" => ("✳", Some(Color::Indexed(173))),
        "agy" | "gemini" => ("✦", Some(Color::Indexed(75))),
        "codex" => ("◎", None),
        "grok" => ("◆", None),
        _ => ("•", None),
    }
}

fn phase_colour(phase: crate::agents::Phase) -> Option<Color> {
    match phase {
        crate::agents::Phase::NeedsYou => Some(Color::Indexed(214)),
        crate::agents::Phase::Working => Some(Color::Indexed(74)),
        crate::agents::Phase::Done => Some(Color::Indexed(71)),
        crate::agents::Phase::Idle => None,
    }
}

/// attache-host's word for what the agent is doing, nothing worked out here.
fn phase_word(agent: &crate::agents::AgentRow) -> (&'static str, Color) {
    match agent.phase {
        crate::agents::Phase::NeedsYou => ("needs you", Color::Indexed(214)),
        crate::agents::Phase::Working => ("working", Color::Indexed(74)),
        crate::agents::Phase::Done => ("done", Color::Indexed(71)),
        crate::agents::Phase::Idle if agent.unknown => ("unknown", DIM),
        crate::agents::Phase::Idle => ("idle", DIM),
    }
}

/// What the program in the pane reported about itself with OSC 7501, as
/// tmux keeps it and attache-host passed it on, in tmux's own words and
/// marked as tmux's: `tmux:blocked`. Drawn beside attache-host's word so the
/// two can be compared (issue #46); None when tmux keeps no report. A
/// blocked report that says what it waits for shows that instead
/// (`tmux:question`), but only for the protocol's three words: tmux passes
/// on any word up to 32 bytes, and the rail has no room for a long one.
fn tmux_word(agent: &crate::agents::AgentRow) -> Option<(String, Color)> {
    let state = agent.program_state.as_deref()?;
    if let ("blocked", Some(kind @ ("permission" | "question" | "auth"))) = (state, agent.program_kind.as_deref()) {
        return Some((format!("tmux:{kind}"), Color::Indexed(214)));
    }
    let colour = match state {
        "blocked" => Color::Indexed(214),
        "working" => Color::Indexed(74),
        "done" => Color::Indexed(71),
        "error" => Color::Indexed(167),
        _ => DIM,
    };
    Some((format!("tmux:{state}"), colour))
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// `now`, `5m`, `3h`, `2d`: how long the agent has been in its state.
pub fn age(since: i64, now: i64) -> String {
    let s = (now - since).max(0);
    match s {
        0..60 => "now".into(),
        60..3600 => format!("{}m", s / 60),
        3600..86400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

/// Cut from the end with an ellipsis, by display width.
pub fn truncate_end(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_string();
    }
    format!("{}…", truncate(s, width.saturating_sub(1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A card's corner: the desk outside the curve, what is the card's
    /// inside it, and an edge that meets the blocks it goes on from.
    #[test]
    fn a_corner_is_the_desk_outside_and_the_card_inside() {
        let (desk, blue) = ((230, 230, 230), (40, 100, 190));
        let (cw, ch) = (16, 34);
        let of = |of, right| {
            let corner = Corner { of, right, desk, colour: blue };
            assert_eq!(Corner::of(&corner.key()), Some(corner));
            corner.image(cw, ch)
        };
        let (d, b) = (image::Rgba([230, 230, 230, 255]), image::Rgba([40, 100, 190, 255]));
        let head = of(CornerOf::Head, false);
        assert_eq!((*head.get_pixel(0, 0), *head.get_pixel(15, 0), *head.get_pixel(0, 33), *head.get_pixel(15, 33)), (d, b, b, b));
        let foot = of(CornerOf::Foot, true);
        assert_eq!((*foot.get_pixel(15, 33), foot.get_pixel(0, 0)[3], foot.get_pixel(0, 33)[3]), (d, 0, 0));
        let floor = of(CornerOf::Floor, false);
        assert_eq!((*floor.get_pixel(0, 33), *floor.get_pixel(15, 33), *floor.get_pixel(0, 0)), (d, b, b));
        let edge = of(CornerOf::Edge, false);
        assert_eq!(edge.dimensions(), (cw, 2 * ch));
        // ▎ comes down into its first four columns, ▔ goes on from the
        // first four rows under the card.
        let top: Vec<u8> = (0..cw).map(|x| edge.get_pixel(x, 0)[3]).collect();
        assert_eq!(top, [vec![255; 4], vec![0; 12]].concat());
        assert_eq!(*edge.get_pixel(0, 0), b);
        let side: Vec<_> = (ch - 1..ch + 5).map(|y| *edge.get_pixel(15, y)).collect();
        assert_eq!((side[0][3], &side[1..]), (0, &[b, b, b, b, d][..]));
        assert_eq!((*edge.get_pixel(0, ch + 3), *edge.get_pixel(0, 2 * ch - 1)), (d, d));
    }

    #[test]
    fn lit_chips_are_dark_enough_for_white_text() {
        // Purple already is; orange and yellow are deepened, not changed.
        assert_eq!(for_white_text((175, 95, 215)), (175, 95, 215));
        for tag in [(255, 135, 0), (215, 175, 0), (95, 175, 95), (0, 175, 175), (255, 135, 175)] {
            let shade = for_white_text(tag);
            assert!(shade != tag && shade.0 <= tag.0 && shade.1 <= tag.1 && shade.2 <= tag.2, "{tag:?} -> {shade:?}");
        }
    }

    #[test]
    fn initials_take_the_first_two_words() {
        assert_eq!(initials("attache"), "At");
        assert_eq!(initials("attache-android"), "AA");
        assert_eq!(initials("AttacheAndroid"), "AA");
        assert_eq!(initials("FunnyDogHub"), "FD");
        assert_eq!(initials("api_server"), "AS");
        assert_eq!(initials("视频下载"), "视");
        assert_eq!(initials("x"), "X");
        assert_eq!(initials("---"), "?");
    }

    #[test]
    fn tmux_word_names_what_a_blocked_report_waits_for() {
        let row = |program: &str| {
            let o = crate::agents::object(&format!(
                r#"{{"t":"agents","agents":[{{"pane":"%1","window":"@1","kind":"claude","state":"needs_you","program":{program}}}]}}"#
            ))
            .unwrap();
            crate::agents::parse_agents(&o).remove(0)
        };
        let word = |program: &str| tmux_word(&row(program)).map(|(w, _)| w);
        assert_eq!(word(r#"{"state":"blocked","kind":"question"}"#).as_deref(), Some("tmux:question"));
        assert_eq!(word(r#"{"state":"blocked","kind":"auth"}"#).as_deref(), Some("tmux:auth"));
        assert_eq!(word(r#"{"state":"blocked"}"#).as_deref(), Some("tmux:blocked"));
        assert_eq!(word(r#"{"state":"blocked","kind":"something-new"}"#).as_deref(), Some("tmux:blocked"));
        assert_eq!(word(r#"{"state":"working","kind":"question"}"#).as_deref(), Some("tmux:working"));
        assert_eq!(word("null"), None);
    }

    #[test]
    fn ages_count_minutes_hours_days() {
        assert_eq!(age(1000, 1030), "now");
        assert_eq!(age(1000, 1000 + 125), "2m");
        assert_eq!(age(1000, 1000 + 3 * 3600 + 5), "3h");
        assert_eq!(age(1000, 1000 + 2 * 86400), "2d");
        assert_eq!(age(2000, 1000), "now");
    }
}
