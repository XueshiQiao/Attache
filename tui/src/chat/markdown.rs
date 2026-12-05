//! A reply's Markdown as terminal lines: one font size, so a heading is bold
//! and coloured rather than large; lists with hanging indents; quotes with a
//! bar; inline code on a ground of its own; code blocks highlighted
//! (syntect) on a card with a Copy button; tables drawn with box lines,
//! their cells wrapped when the table is wider than the page. No math, and
//! pictures (`images.rs`) for `![alt](…)` and closed ```` ```mermaid ````
//! blocks, each a run of blank lines the picture is placed over.

use std::sync::OnceLock;

use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::style::{Modifier, Style};
use syntect::easy::HighlightLines;
use syntect::highlighting::{Theme, ThemeSet};
use syntect::parsing::SyntaxSet;

use super::text::{Ctx, Line, Run, Slot, Target, bold, hard_wrap, str_width, wrap};

fn syntaxes() -> &'static SyntaxSet {
    static SET: OnceLock<SyntaxSet> = OnceLock::new();
    SET.get_or_init(SyntaxSet::load_defaults_newlines)
}

fn theme(dark: bool) -> &'static Theme {
    static THEMES: OnceLock<ThemeSet> = OnceLock::new();
    let set = THEMES.get_or_init(ThemeSet::load_defaults);
    &set.themes[if dark { "base16-ocean.dark" } else { "InspiredGitHub" }]
}

enum Container {
    Quote,
    List(Option<u64>),
    /// A list item: its marker, and whether its first line has been drawn.
    Item { marker: String, used: bool },
}

struct Table {
    aligns: Vec<Alignment>,
    rows: Vec<Vec<Vec<Run>>>,
    header_rows: usize,
}

struct Renderer<'g, 'v> {
    width: usize,
    guard: &'g mut Ctx<'v>,
    out: Vec<Line>,
    inline: Vec<Run>,
    styles: Vec<Style>,
    /// Inside `[label](dest)`: what a click on the label does.
    link: Option<Target>,
    containers: Vec<Container>,
    code: Option<(String, String)>,
    table: Option<Table>,
    heading: Option<HeadingLevel>,
    gap: bool,
    /// Inside `![alt](dest)`: the address and the alt text so far.
    image: Option<(String, String)>,
    /// The code block being read ended with its closing fence. A diagram is
    /// drawn only then, so a reply still being written is never drawn
    /// half-made, once per token (the Mac app's rule).
    code_closed: bool,
}

/// `text` as lines `width` cells wide, with every placeholder that the guard
/// knows shown as its value.
pub fn render(text: &str, width: usize, base: Style, guard: &mut Ctx) -> Vec<Line> {
    let mut r = Renderer {
        width: width.max(8),
        guard,
        out: Vec::new(),
        inline: Vec::new(),
        styles: vec![base],
        link: None,
        containers: Vec::new(),
        code: None,
        table: None,
        heading: None,
        gap: false,
        image: None,
        code_closed: false,
    };
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    for (event, range) in Parser::new_ext(text, options).into_offset_iter() {
        if let Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_))) = &event {
            let block = text[range].trim_end();
            r.code_closed = block.lines().count() > 1 && (block.ends_with("```") || block.ends_with("~~~"));
        }
        r.event(event);
    }
    r.flush();
    while r.out.last().is_some_and(|l| l.image.is_none() && l.runs.iter().all(|x| x.text.trim().is_empty())) {
        r.out.pop();
    }
    r.out
}

impl Renderer<'_, '_> {
    fn style(&self) -> Style {
        *self.styles.last().unwrap()
    }

    fn push_style(&mut self, f: impl FnOnce(Style) -> Style) {
        let s = f(self.style());
        self.styles.push(s);
    }

    fn text(&mut self, text: &str) {
        if let Some((_, alt)) = self.image.as_mut() {
            alt.push_str(text);
            return;
        }
        if let Some((_, code)) = self.code.as_mut() {
            code.push_str(text);
            return;
        }
        let mut run = Run::new(text, self.style());
        run.target = self.link.clone();
        self.inline.push(run);
    }

    /// The quote bars and list indents in front of a line: the first line
    /// of an item carries its marker, every later one the marker's width
    /// in spaces.
    fn prefixes(&mut self) -> (Vec<Run>, Vec<Run>) {
        let bar = Style::new().fg(self.guard.paint.faint());
        let mark = Style::new().fg(self.guard.paint.dim());
        let (mut first, mut rest) = (Vec::new(), Vec::new());
        for c in self.containers.iter_mut() {
            match c {
                Container::Quote => {
                    first.push(Run::decor("▎ ", bar));
                    rest.push(Run::decor("▎ ", bar));
                }
                Container::List(_) => {}
                Container::Item { marker, used } => {
                    let pad = " ".repeat(str_width(marker));
                    if *used {
                        first.push(Run::decor(pad.clone(), mark));
                    } else {
                        first.push(Run::new(marker.clone(), mark));
                        *used = true;
                    }
                    rest.push(Run::decor(pad, mark));
                }
            }
        }
        (first, rest)
    }

    fn gap(&mut self) {
        if self.gap && !self.out.is_empty() {
            let (_, rest) = self.prefixes();
            // A blank line between blocks keeps a quote's bar going.
            let bars: Vec<Run> = rest.into_iter().filter(|r| r.text.starts_with('▎')).collect();
            self.out.push(Line::of(bars));
        }
        self.gap = false;
    }

    fn flush(&mut self) {
        if self.inline.is_empty() {
            return;
        }
        let runs = std::mem::take(&mut self.inline);
        let runs = super::autolink::apply(runs, self.guard.paint.accent());
        let runs = self.guard.apply(runs);
        let (first, rest) = self.prefixes();
        let lines = wrap(&runs, self.width, &first, &rest);
        self.out.extend(lines);
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(t) => self.text(&t),
            Event::Code(t) => {
                let style = self.style().fg(self.guard.paint.code()).bg(self.guard.paint.card());
                let mut run = Run::new(t.to_string(), style);
                run.target = self.link.clone();
                self.inline.push(run);
            }
            Event::Html(t) | Event::InlineHtml(t) => {
                let style = self.style().fg(self.guard.paint.dim());
                if self.code.is_some() {
                    self.text(&t);
                } else {
                    self.inline.push(Run::new(t.trim_end_matches('\n').to_string(), style));
                    if t.ends_with('\n') {
                        self.inline.push(Run::new("\n", style));
                    }
                }
            }
            Event::SoftBreak => self.text(" "),
            Event::HardBreak => self.text("\n"),
            Event::Rule => {
                self.flush();
                self.gap();
                let (first, _) = self.prefixes();
                let w = self.width.saturating_sub(first.iter().map(Run::width).sum());
                let mut runs = first;
                runs.push(Run::new("─".repeat(w), Style::new().fg(self.guard.paint.rule())));
                self.out.push(Line::of(runs));
                self.gap = true;
            }
            Event::TaskListMarker(done) => {
                let style = Style::new().fg(if done { self.guard.paint.green() } else { self.guard.paint.dim() });
                self.inline.push(Run::new(if done { "☑ " } else { "☐ " }, style));
            }
            Event::FootnoteReference(t) | Event::InlineMath(t) | Event::DisplayMath(t) => self.text(&t),
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Paragraph => {
                self.flush();
                self.gap();
            }
            Tag::Heading { level, .. } => {
                self.flush();
                self.gap();
                self.heading = Some(level);
                let color = if level <= HeadingLevel::H2 { self.guard.paint.heading() } else { self.guard.paint.accent() };
                self.push_style(|s| bold(s).fg(color));
            }
            Tag::BlockQuote(_) => {
                self.flush();
                self.gap();
                self.containers.push(Container::Quote);
                let dim = self.guard.paint.dim();
                self.push_style(|s| s.fg(dim));
            }
            Tag::CodeBlock(kind) => {
                self.flush();
                self.gap();
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => info.split_whitespace().next().unwrap_or("").to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((lang, String::new()));
            }
            Tag::List(start) => {
                self.flush();
                if !matches!(self.containers.last(), Some(Container::Item { .. })) {
                    self.gap();
                }
                self.containers.push(Container::List(start));
            }
            Tag::Item => {
                self.flush();
                let depth = self.containers.iter().filter(|c| matches!(c, Container::List(_))).count();
                let marker = match self.containers.iter_mut().rev().find(|c| matches!(c, Container::List(_))) {
                    Some(Container::List(Some(n))) => {
                        let m = format!("{n}. ");
                        *n += 1;
                        m
                    }
                    _ => (if depth > 1 { "◦ " } else { "• " }).to_string(),
                };
                self.containers.push(Container::Item { marker, used: false });
                self.gap = false;
            }
            Tag::Table(aligns) => {
                self.flush();
                self.gap();
                self.table = Some(Table { aligns, rows: Vec::new(), header_rows: 0 });
            }
            Tag::TableHead => {
                if let Some(t) = self.table.as_mut() {
                    t.rows.push(Vec::new());
                }
                self.push_style(bold);
            }
            Tag::TableRow => {
                if let Some(t) = self.table.as_mut() {
                    t.rows.push(Vec::new());
                }
            }
            Tag::TableCell => self.inline.clear(),
            Tag::Emphasis => self.push_style(|s| s.add_modifier(Modifier::ITALIC)),
            Tag::Strong => self.push_style(bold),
            Tag::Strikethrough => self.push_style(|s| s.add_modifier(Modifier::CROSSED_OUT)),
            Tag::Link { dest_url, .. } => {
                self.link = Some(link_target(&dest_url, self.guard.cwd.as_deref()));
                let color = self.guard.paint.accent();
                self.push_style(|s| s.fg(color).add_modifier(Modifier::UNDERLINED));
            }
            Tag::Image { dest_url, .. } => {
                if self.table.is_some() {
                    // A picture in a table cell stays its alt text.
                    let dim = self.guard.paint.dim();
                    self.push_style(|s| s.fg(dim));
                    self.text("[image: ");
                } else {
                    self.flush();
                    self.gap();
                    self.image = Some((dest_url.to_string(), String::new()));
                }
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => {
                self.flush();
                self.gap = true;
            }
            TagEnd::Heading(_) => {
                self.flush();
                self.styles.pop();
                self.heading = None;
                self.gap = true;
            }
            TagEnd::BlockQuote(_) => {
                self.flush();
                self.containers.pop();
                self.styles.pop();
                self.gap = true;
            }
            TagEnd::CodeBlock => {
                if let Some((lang, code)) = self.code.take() {
                    self.code_block(&lang, &code);
                }
                self.gap = true;
            }
            TagEnd::List(_) => {
                self.flush();
                self.containers.pop();
                self.gap = true;
            }
            TagEnd::Item => {
                self.flush();
                // An item with nothing drawn still shows its marker.
                if matches!(self.containers.last(), Some(Container::Item { used: false, .. })) {
                    let (first, _) = self.prefixes();
                    self.out.push(Line::of(first));
                }
                self.containers.pop();
                self.gap = false;
            }
            TagEnd::TableCell => {
                let runs = std::mem::take(&mut self.inline);
                let runs = super::autolink::apply(runs, self.guard.paint.accent());
                let runs = self.guard.apply(runs);
                if let Some(row) = self.table.as_mut().and_then(|t| t.rows.last_mut()) {
                    row.push(runs);
                }
            }
            TagEnd::TableHead => {
                self.styles.pop();
                if let Some(t) = self.table.as_mut() {
                    t.header_rows = t.rows.len();
                }
            }
            TagEnd::TableRow => {}
            TagEnd::Table => {
                if let Some(t) = self.table.take() {
                    self.draw_table(t);
                }
                self.gap = true;
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {
                self.styles.pop();
            }
            TagEnd::Link => {
                self.styles.pop();
                self.link = None;
            }
            TagEnd::Image => match self.image.take() {
                Some((dest, alt)) => {
                    self.picture(&dest, &alt);
                    self.gap = true;
                }
                None => {
                    self.text("]");
                    self.styles.pop();
                }
            },
            _ => {}
        }
    }

    /// A picture's rows: blank lines carrying its slot, which the page
    /// places the picture over; or, until it has arrived or when it cannot,
    /// one line saying what it is.
    fn picture(&mut self, dest: &str, alt: &str) {
        let paint = self.guard.paint;
        let dim = Style::new().fg(paint.dim());
        let resolved = super::images::resolve(dest, self.guard.cwd.as_deref());
        let target = match &resolved {
            Some((_, super::images::Source::File(path))) => Some(Target::OpenFile(path.display().to_string())),
            Some((_, super::images::Source::Web(url))) => Some(Target::Link(url.clone())),
            _ => None,
        };
        let name = if alt.trim().is_empty() { dest.rsplit('/').next().unwrap_or(dest).chars().take(60).collect() } else { alt.trim().to_string() };
        let state = resolved.as_ref().and_then(|(key, _)| self.guard.images.and_then(|i| i.states.get(key)));
        let note = match (&resolved, state) {
            (Some((key, _)), Some(super::images::State::Ready(r))) => {
                let (w, h) = r.image.dimensions();
                let (first, rest) = self.prefixes();
                let indent = first.iter().map(Run::width).sum::<usize>();
                let (cols, rows) = super::images::cells(w, h, self.width.saturating_sub(indent) as u16, self.guard.cell);
                for row in 0..rows {
                    let mut runs = if row == 0 { first.clone() } else { rest.clone() };
                    let mut blank = Run::decor(" ".repeat(cols as usize), Style::new());
                    blank.target = target.clone();
                    runs.push(blank);
                    let mut line = Line::of(runs);
                    line.image = Some(Slot { key: key.clone(), row, rows, cols, indent: indent as u16 });
                    self.out.push(line);
                }
                return;
            }
            (Some(_), Some(super::images::State::Failed(why))) => format!(" — {why}"),
            (Some(_), Some(super::images::State::Loading)) => " — loading…".to_string(),
            (Some((key, source)), None) => {
                self.guard.want_images.push((key.clone(), source.clone()));
                " — loading…".to_string()
            }
            (None, _) => String::new(),
        };
        let (first, _) = self.prefixes();
        let mut runs = first;
        let mut label = Run::new(format!("[image: {name}]"), dim.add_modifier(Modifier::UNDERLINED));
        label.target = target;
        runs.push(label);
        runs.push(Run::new(note, Style::new().fg(paint.faint())));
        self.out.push(Line::of(runs));
    }

    fn code_block(&mut self, lang: &str, code: &str) {
        let paint = self.guard.paint;
        if lang == "mermaid" && self.code_closed && !self.guard.blocks {
            let key = super::images::mermaid_key(code, paint.dark);
            match self.guard.images.and_then(|i| i.states.get(&key)) {
                Some(super::images::State::Ready(r)) => {
                    let (w, h) = r.image.dimensions();
                    let (first, rest) = self.prefixes();
                    let indent = first.iter().map(Run::width).sum::<usize>();
                    let mut head = first;
                    head.push(Run::decor("mermaid  ", Style::new().fg(paint.dim())));
                    head.push(Run::decor("Copy", Style::new().fg(paint.accent())).on(Target::Copy(code.trim_end().to_string())));
                    self.out.push(Line::of(head));
                    let (cols, rows) = super::images::cells(w, h, self.width.saturating_sub(indent) as u16, self.guard.cell);
                    for row in 0..rows {
                        let mut line = Line::of(rest.clone());
                        line.runs.push(Run::decor(" ".repeat(cols as usize), Style::new()));
                        line.image = Some(Slot { key: key.clone(), row, rows, cols, indent: indent as u16 });
                        self.out.push(line);
                    }
                    return;
                }
                // Refused: the source cannot be drawn, so it stays code.
                Some(_) => {}
                None => self.guard.want_images.push((key, super::images::Source::Mermaid { source: code.to_string(), dark: paint.dark })),
            }
        }
        let (first, rest) = self.prefixes();
        let indent = first.iter().map(Run::width).sum::<usize>();
        let inner = self.width.saturating_sub(indent).max(8);
        let card = Style::new().bg(paint.card());
        // The header: the language, and Copy at the right.
        let mut head = first.clone();
        let label = if lang.is_empty() { " ".to_string() } else { format!(" {lang}") };
        head.push(Run::decor(label.clone(), card.fg(paint.dim())));
        let copy = " Copy ";
        let room = inner.saturating_sub(str_width(&label) + str_width(copy));
        head.push(Run::decor(" ".repeat(room), card));
        head.push(Run::decor(copy, card.fg(paint.accent())).on(Target::Copy(code.trim_end_matches('\n').to_string())));
        self.out.push(Line::of(head));

        let set = syntaxes();
        let syntax = (!lang.is_empty())
            .then(|| set.find_syntax_by_token(lang))
            .flatten()
            .unwrap_or_else(|| set.find_syntax_plain_text());
        let mut hl = HighlightLines::new(syntax, theme(paint.dark));
        let body = code.strip_suffix('\n').unwrap_or(code);
        for src in body.split('\n') {
            let with_nl = format!("{src}\n");
            let pieces = hl.highlight_line(&with_nl, set).unwrap_or_default();
            let mut runs: Vec<Run> = Vec::new();
            for (s, piece) in pieces {
                let piece = piece.trim_end_matches('\n').replace('\t', "    ");
                if piece.is_empty() {
                    continue;
                }
                let fg = paint.rgb(s.foreground.r, s.foreground.g, s.foreground.b);
                runs.push(Run::new(piece, card.fg(fg)));
            }
            let runs = self.guard.apply(runs);
            // One cell of margin inside the card on either side.
            for (i, piece) in hard_wrap(&runs, inner.saturating_sub(2)).into_iter().enumerate() {
                let mut line = rest.clone();
                line.push(Run::decor(" ", card));
                line.extend(piece);
                let mut line = Line::of(line).fill(indent + inner, card);
                if i > 0 {
                    line.join = Some("");
                }
                self.out.push(line);
            }
        }
        let mut foot = rest;
        foot.push(Run::decor(" ", card));
        self.out.push(Line::of(foot).fill(indent + inner, card));
    }

    fn draw_table(&mut self, t: Table) {
        let paint = self.guard.paint;
        let line_style = Style::new().fg(paint.rule());
        let (first, rest) = self.prefixes();
        let indent = first.iter().map(Run::width).sum::<usize>();
        let cols = t.rows.iter().map(Vec::len).max().unwrap_or(0);
        if cols == 0 {
            return;
        }
        let cell_w = |runs: &Vec<Run>| runs.iter().map(Run::width).sum::<usize>();
        let mut widths: Vec<usize> = (0..cols)
            .map(|c| t.rows.iter().filter_map(|r| r.get(c)).map(cell_w).max().unwrap_or(0).max(1))
            .collect();
        // Borders: one bar per column plus one, and a space each side of a cell.
        let room = self.width.saturating_sub(indent + cols * 3 + 1);
        while widths.iter().sum::<usize>() > room {
            let (i, w) = widths.iter().enumerate().max_by_key(|(_, w)| **w).map(|(i, w)| (i, *w)).unwrap();
            if w <= 4 {
                break;
            }
            widths[i] = w - 1;
        }
        let rule = |l: &str, m: &str, r: &str| {
            let mut s = String::from(l);
            for (i, w) in widths.iter().enumerate() {
                s.push_str(&"─".repeat(w + 2));
                s.push_str(if i + 1 == cols { r } else { m });
            }
            s
        };
        // Copy, over the table's right edge: a selection dragged across a
        // table takes its bars with it, so this is the clean way out. It
        // copies the table as Markdown, rebuilt from the cells as drawn (so
        // with the guard's real values, as every copy here is).
        let table_w = widths.iter().sum::<usize>() + cols * 3 + 1;
        let mut head = first;
        head.push(Run::decor(" ".repeat(table_w.saturating_sub(4)), Style::new()));
        head.push(Run::decor("Copy", Style::new().fg(paint.accent())).on(Target::Copy(table_markdown(&t, cols))));
        self.out.push(Line::of(head));
        let mut top = rest.clone();
        top.push(Run::new(rule("┌", "┬", "┐"), line_style));
        self.out.push(Line::of(top));
        for (ri, row) in t.rows.iter().enumerate() {
            let wrapped: Vec<Vec<Line>> = (0..cols)
                .map(|c| {
                    let runs = row.get(c).cloned().unwrap_or_default();
                    let mut lines = wrap(&runs, widths[c], &[], &[]);
                    for l in lines.iter_mut() {
                        if ri < t.header_rows {
                            for r in l.runs.iter_mut() {
                                r.style = bold(r.style);
                            }
                        }
                    }
                    lines
                })
                .collect();
            let height = wrapped.iter().map(Vec::len).max().unwrap_or(1);
            for li in 0..height {
                let mut line = rest.clone();
                line.push(Run::new("│", line_style));
                for (c, cell) in wrapped.iter().enumerate() {
                    let content = cell.get(li).cloned().unwrap_or_default();
                    let w = content.width().min(widths[c]);
                    let spare = widths[c] - w;
                    let left = match t.aligns.get(c) {
                        Some(Alignment::Right) => spare,
                        Some(Alignment::Center) => spare / 2,
                        _ => 0,
                    };
                    line.push(Run::new(" ".repeat(left + 1), Style::new()));
                    // A cell wider than its column (one long word at the
                    // narrowest) is cut, not let into the next.
                    let mut used = 0;
                    for run in content.runs {
                        let mut text = String::new();
                        for ch in run.text.chars() {
                            let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
                            if used + cw > widths[c] {
                                break;
                            }
                            used += cw;
                            text.push(ch);
                        }
                        line.push(Run { text, ..run });
                    }
                    line.push(Run::new(" ".repeat(widths[c] - left.min(widths[c]) - used.min(widths[c] - left.min(widths[c])) + 1), Style::new()));
                    line.push(Run::new("│", line_style));
                }
                self.out.push(Line::of(line));
            }
            if ri + 1 == t.header_rows && t.rows.len() > t.header_rows {
                let mut mid = rest.clone();
                mid.push(Run::new(rule("├", "┼", "┤"), line_style));
                self.out.push(Line::of(mid));
            }
        }
        let mut bottom = rest;
        bottom.push(Run::new(rule("└", "┴", "┘"), line_style));
        self.out.push(Line::of(bottom));
    }
}

/// A table as Markdown, from its cells' text.
fn table_markdown(t: &Table, cols: usize) -> String {
    let cell = |runs: &Vec<Run>| runs.iter().map(|r| r.text.as_str()).collect::<String>().replace('|', "\\|");
    let row = |r: &Vec<Vec<Run>>| {
        let cells: Vec<String> = (0..cols).map(|c| r.get(c).map(cell).unwrap_or_default()).collect();
        format!("| {} |", cells.join(" | "))
    };
    let mut out: Vec<String> = Vec::new();
    for (i, r) in t.rows.iter().enumerate() {
        out.push(row(r));
        if i + 1 == t.header_rows.max(1) {
            let marks: Vec<&str> = (0..cols)
                .map(|c| match t.aligns.get(c) {
                    Some(Alignment::Left) => ":---",
                    Some(Alignment::Right) => "---:",
                    Some(Alignment::Center) => ":---:",
                    _ => "---",
                })
                .collect();
            out.push(format!("| {} |", marks.join(" | ")));
        }
    }
    out.join("\n")
}

/// What a click on `[label](dest)` does. A web address opens in the
/// browser; a file — `file://`, an absolute or `~/` path, or a name relative
/// to the conversation's folder — opens like a path written as plain text,
/// so `[review.html](file:///…/review.html)` opens the page instead of only
/// copying its address. Anything else (`mailto:`, `#anchor`, a relative name
/// with no folder to read it against) is copied.
fn link_target(dest: &str, cwd: Option<&str>) -> Target {
    let dest = dest.trim();
    let lower = dest.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("file://") {
        // `file:///p` and `file://localhost/p` are this machine; a file URL
        // naming another host is not a path here.
        let skip = if rest.starts_with('/') { 0 } else if rest.starts_with("localhost/") { "localhost".len() } else { return Target::Link(dest.to_string()) };
        return Target::OpenFile(percent_decode(&dest["file://".len() + skip..]));
    }
    if dest.starts_with('/') || dest.starts_with("~/") {
        return Target::OpenFile(percent_decode(dest));
    }
    let has_scheme = dest.split_once(':').is_some_and(|(s, _)| {
        !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) && s.starts_with(|c: char| c.is_ascii_alphabetic())
    }) && (dest.contains("://") || lower.starts_with("mailto:"));
    match cwd {
        Some(cwd) if !has_scheme && !dest.is_empty() && !dest.starts_with('#') => {
            let rel = percent_decode(dest);
            let rel = rel.strip_prefix("./").unwrap_or(&rel);
            Target::OpenFile(format!("{}/{}", cwd.trim_end_matches('/'), rel))
        }
        _ => Target::Link(dest.to_string()),
    }
}

/// `%20` and the like back to their bytes; a `%` not followed by two hex
/// digits, or bytes that are not UTF-8 once decoded, are left as written.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::text::Paint;
    use alacritty_terminal::vte::ansi::Rgb;
    use std::collections::HashMap;

    fn plain(md: &str, width: usize) -> Vec<String> {
        let values = HashMap::new();
        let paint = Paint::new(Rgb { r: 220, g: 220, b: 220 }, Rgb { r: 20, g: 20, b: 20 }, true);
        let mut g = Ctx::new(&values, paint);
        render(md, width, Style::new(), &mut g)
            .iter()
            .map(|l| l.runs.iter().map(|r| r.text.as_str()).collect::<String>().trim_end().to_string())
            .collect()
    }

    #[test]
    fn a_markdown_link_to_a_file_opens_it_and_a_web_address_stays_a_link() {
        let open = |p: &str| Target::OpenFile(p.into());
        let link = |u: &str| Target::Link(u.into());
        let cwd = Some("/work/proj");
        assert_eq!(link_target("file:///Users/tester/out/review.html", cwd), open("/Users/tester/out/review.html"));
        assert_eq!(link_target("file://localhost/tmp/a%20b.png", cwd), open("/tmp/a b.png"));
        assert_eq!(link_target("file://otherhost/tmp/a.png", cwd), link("file://otherhost/tmp/a.png"));
        assert_eq!(link_target("/Users/tester/x.md", cwd), open("/Users/tester/x.md"));
        assert_eq!(link_target("~/notes/x.md", cwd), open("~/notes/x.md"));
        assert_eq!(link_target("out/review.html", cwd), open("/work/proj/out/review.html"));
        assert_eq!(link_target("./src/main.rs:12", cwd), open("/work/proj/src/main.rs:12"));
        assert_eq!(link_target("out/review.html", None), link("out/review.html"));
        assert_eq!(link_target("https://example.com/a", cwd), link("https://example.com/a"));
        assert_eq!(link_target("mailto:someone@example.com", cwd), link("mailto:someone@example.com"));
        assert_eq!(link_target("#usage", cwd), link("#usage"));
        assert_eq!(link_target("/tmp/100%", cwd), open("/tmp/100%"));
        let values = HashMap::new();
        let paint = Paint::new(Rgb { r: 220, g: 220, b: 220 }, Rgb { r: 20, g: 20, b: 20 }, true);
        let mut g = Ctx::new(&values, paint);
        let lines = render("open [review.html](file:///tmp/out/review.html) now", 80, Style::new(), &mut g);
        let targets: Vec<_> = lines.iter().flat_map(|l| l.runs.iter()).filter_map(|r| r.target.clone()).collect();
        assert_eq!(targets, vec![open("/tmp/out/review.html")]);
    }

    #[test]
    fn lists_hang_and_paragraphs_are_spaced() {
        let out = plain("Intro text.\n\n- one two three\n- four\n\nEnd.", 10);
        assert_eq!(out, vec!["Intro", "text.", "", "• one two", "  three", "• four", "", "End."]);
    }

    #[test]
    fn numbered_lists_count_and_nest() {
        let out = plain("1. a\n2. b\n   - c", 20);
        assert_eq!(out, vec!["1. a", "2. b", "   ◦ c"]);
    }

    #[test]
    fn a_table_lines_up_in_its_box() {
        let out = plain("| a | bb |\n|---|---:|\n| ccc | d |", 40);
        assert_eq!(out, vec!["        Copy", "┌─────┬────┐", "│ a   │ bb │", "├─────┼────┤", "│ ccc │  d │", "└─────┴────┘"]);
    }

    #[test]
    fn a_tables_copy_is_the_table_as_markdown() {
        let values = HashMap::new();
        let paint = Paint::new(Rgb { r: 220, g: 220, b: 220 }, Rgb { r: 20, g: 20, b: 20 }, true);
        let mut g = Ctx::new(&values, paint);
        let lines = render("| a | b\\|c |\n|---|---:|\n| ccc | d |", 40, Style::new(), &mut g);
        let copied = lines
            .iter()
            .flat_map(|l| l.runs.iter())
            .find_map(|r| match &r.target {
                Some(Target::Copy(t)) => Some(t.clone()),
                _ => None,
            });
        assert_eq!(copied.as_deref(), Some("| a | b\\|c |\n| --- | ---: |\n| ccc | d |"));
        // The button is not part of what a selection copies.
        assert!(lines[0].runs.iter().all(|r| !r.copy));
    }

    #[test]
    fn a_code_block_is_a_card_with_copy() {
        let out = plain("```rust\nfn main() {}\n```", 30);
        assert!(out[0].starts_with(" rust") && out[0].ends_with("Copy"));
        assert_eq!(out[1].trim(), "fn main() {}");
    }

    #[test]
    fn a_quote_keeps_its_bar() {
        let out = plain("> one\n>\n> two", 20);
        assert_eq!(out, vec!["▎ one", "▎", "▎ two"]);
    }
}
