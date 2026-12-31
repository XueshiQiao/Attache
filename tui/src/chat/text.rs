//! Styled text for the chat page: runs of one style, wrapped into lines of a
//! given width, with the clickable things on them marked; the page's colours,
//! worked out from the outer terminal's own; and the privacy guard's
//! placeholders swapped for their values where they are known.

use std::collections::HashMap;

use alacritty_terminal::vte::ansi::Rgb;
use ratatui::style::{Color, Modifier, Style};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// What a click on a run does.
#[derive(Clone, PartialEq, Debug)]
pub enum Target {
    /// Open or shut a fold of thinking and tool steps.
    Fold(String),
    /// Open or shut one long row (a tool step's detail, output, thinking).
    Row(String),
    Link(String),
    Copy(String),
    /// A value the guard put back: hovering names the placeholder, a click
    /// copies the value.
    Guard(String),
    /// A picture on this machine, opened with the system's viewer.
    OpenFile(String),
    Earlier,
    Terminal,
    /// tmux's zoom of the page's pane, or the window's panes back.
    Zoom,
    /// One of the window's agent panes, in the tabs over a window split
    /// into panes with an agent in more than one: a click makes it tmux's
    /// active pane, and the page follows.
    Pane(String),
    Stop,
    Approve(u32),
    Choose(u32),
    Submit,
    PanelKey(&'static str),
    Send,
    /// The model and effort card, and what opens it.
    Tune(super::tuner::Tune),
    /// Another conversation, by its id: the window it is open in.
    Conversation(String),
    /// The card of earlier conversations.
    ResumeCard(super::resume_card::CardAction),
}

#[derive(Clone, Debug)]
pub struct Run {
    pub text: String,
    pub style: Style,
    pub target: Option<Target>,
    /// Part of what was said, so a selection copies it; false for what the
    /// page draws around it — a quote's bar, a bubble's or a card's margin,
    /// a hanging indent, the padding out to a card's edge.
    pub copy: bool,
}

impl Run {
    pub fn new(text: impl Into<String>, style: Style) -> Run {
        Run { text: text.into(), style, target: None, copy: true }
    }
    /// Drawn, never copied.
    pub fn decor(text: impl Into<String>, style: Style) -> Run {
        Run { text: text.into(), style, target: None, copy: false }
    }
    pub fn on(mut self, target: Target) -> Run {
        self.target = Some(target);
        self
    }
    pub fn width(&self) -> usize {
        str_width(&self.text)
    }
}

/// One row of a picture: which picture, which of its rows, and its size.
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    pub key: String,
    pub row: u16,
    pub rows: u16,
    pub cols: u16,
    /// Cells from the line's start to the picture's left edge.
    pub indent: u16,
}

#[derive(Clone, Debug, Default)]
pub struct Line {
    pub runs: Vec<Run>,
    pub image: Option<Slot>,
    /// This line goes on from the one above, wrapped only because the
    /// column ended: copied, the two join with this between them (a space
    /// where the break took one, nothing inside a word or between CJK)
    /// instead of a newline.
    pub join: Option<&'static str>,
}

impl Line {
    pub fn blank() -> Line {
        Line::default()
    }
    pub fn of(runs: Vec<Run>) -> Line {
        Line { runs, image: None, join: None }
    }
    pub fn width(&self) -> usize {
        self.runs.iter().map(Run::width).sum()
    }
    /// Pad with `style` out to `width`: a card's or a code block's ground.
    pub fn fill(mut self, width: usize, style: Style) -> Line {
        let w = self.width();
        if w < width {
            self.runs.push(Run::decor(" ".repeat(width - w), style));
        }
        self
    }
}

pub fn str_width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

/// The page's colours, from the outer terminal's text and background:
/// every tint is a step from the background toward something, so it reads
/// on a light scheme and a dark one alike.
#[derive(Clone, Copy)]
pub struct Paint {
    pub fg: Rgb,
    pub bg: Rgb,
    pub truecolor: bool,
    pub dark: bool,
}

impl Paint {
    pub fn new(fg: Rgb, bg: Rgb, truecolor: bool) -> Paint {
        let luma = 0.2126 * bg.r as f64 + 0.7152 * bg.g as f64 + 0.0722 * bg.b as f64;
        Paint { fg, bg, truecolor, dark: luma < 128.0 }
    }

    pub fn rgb(&self, r: u8, g: u8, b: u8) -> Color {
        if self.truecolor { Color::Rgb(r, g, b) } else { Color::Indexed(crate::embed::nearest_256(Rgb { r, g, b })) }
    }

    fn blend(&self, to: (u8, u8, u8), t: f64) -> Color {
        let m = |a: u8, b: u8| (a as f64 + (b as f64 - a as f64) * t).round() as u8;
        self.rgb(m(self.bg.r, to.0), m(self.bg.g, to.1), m(self.bg.b, to.2))
    }

    /// A step from the background toward the text.
    pub fn mix(&self, t: f64) -> Color {
        self.blend((self.fg.r, self.fg.g, self.fg.b), t)
    }

    pub fn dim(&self) -> Color {
        self.mix(0.55)
    }
    pub fn faint(&self) -> Color {
        self.mix(0.35)
    }
    pub fn rule(&self) -> Color {
        self.mix(0.18)
    }
    pub fn card(&self) -> Color {
        self.mix(0.07)
    }
    /// Between the grid's tiles: a step away from the page, so a tile is a
    /// card on it and needs no border.
    pub fn desk(&self) -> Color {
        if self.dark { self.mix(0.13) } else { self.mix(0.09) }
    }
    /// The ground of a question on a tile.
    pub fn asking(&self) -> Color {
        self.blend(if self.dark { (226, 176, 90) } else { (224, 140, 10) }, 0.18)
    }
    pub fn accent(&self) -> Color {
        if self.dark { self.rgb(110, 160, 230) } else { self.rgb(40, 100, 190) }
    }
    pub fn heading(&self) -> Color {
        if self.dark { self.rgb(222, 140, 106) } else { self.rgb(176, 84, 48) }
    }
    pub fn code(&self) -> Color {
        if self.dark { self.rgb(232, 168, 124) } else { self.rgb(160, 70, 30) }
    }
    pub fn red(&self) -> Color {
        if self.dark { self.rgb(230, 110, 110) } else { self.rgb(190, 40, 40) }
    }
    pub fn green(&self) -> Color {
        if self.dark { self.rgb(130, 190, 120) } else { self.rgb(40, 130, 50) }
    }
    pub fn amber(&self) -> Color {
        if self.dark { self.rgb(226, 176, 90) } else { self.rgb(160, 110, 20) }
    }
    /// Louder than amber, for what cost money just now: a turn whose
    /// requests found the prompt cache gone. Amber already marks quieter
    /// things (queued, "cache expired" on a message), and on a light
    /// ground it reads as brown.
    pub fn warn(&self) -> Color {
        if self.dark { self.rgb(255, 150, 40) } else { self.rgb(222, 100, 0) }
    }
    /// A selection's ground.
    pub fn selection(&self) -> Color {
        self.blend((110, 160, 230), if self.dark { 0.40 } else { 0.30 })
    }
    /// The ground of whatever a click would act on, while the pointer is
    /// over it: lighter than a selection, so the two are never confused.
    pub fn hover(&self) -> Color {
        self.blend((110, 160, 230), if self.dark { 0.30 } else { 0.24 })
    }
    pub fn user_bg(&self) -> Color {
        self.blend(if self.dark { (110, 160, 230) } else { (40, 100, 190) }, if self.dark { 0.22 } else { 0.14 })
    }
    pub fn guard_bg(&self) -> Color {
        self.blend((226, 176, 90), if self.dark { 0.30 } else { 0.28 })
    }
    pub fn added_bg(&self) -> Color {
        self.blend((90, 180, 90), 0.22)
    }
    pub fn removed_bg(&self) -> Color {
        self.blend((220, 90, 90), 0.22)
    }
}

/// What laying out a row needs besides the row: the guard's values on this
/// host (and the placeholders a frame found unknown), the colours, and the
/// pictures.
pub struct Ctx<'a> {
    pub values: &'a HashMap<String, String>,
    pub wanted: Vec<String>,
    pub paint: Paint,
    /// The pictures known so far, and those a frame asked for.
    pub images: Option<&'a super::images::Images>,
    pub want_images: Vec<(String, super::images::Source)>,
    /// The agent's folder, for a picture named by a relative path.
    pub cwd: Option<String>,
    /// One cell in pixels.
    pub cell: (u16, u16),
    /// Pictures are half-block characters here: a diagram's lettering is
    /// unreadable at two pixels a cell, so a diagram stays code.
    pub blocks: bool,
}

/// `⟦kind:hash⟧`, attache-host's placeholder shape: `[a-z0-9]{1,12}:[0-9a-f]{6,20}`.
pub fn is_token(s: &str) -> bool {
    let Some(inner) = s.strip_prefix('⟦').and_then(|s| s.strip_suffix('⟧')) else { return false };
    let Some((kind, hash)) = inner.split_once(':') else { return false };
    (1..=12).contains(&kind.len())
        && kind.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && (6..=20).contains(&hash.len())
        && hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `text` with every placeholder whose value is known replaced by it.
pub fn reveal(text: &str, values: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for range in tokens(text) {
        out.push_str(&text[at..range.start]);
        match values.get(&text[range.clone()]) {
            Some(v) => out.push_str(v),
            None => out.push_str(&text[range.clone()]),
        }
        at = range.end;
    }
    out.push_str(&text[at..]);
    out
}

/// Byte ranges of the placeholders in `text`.
pub fn tokens(text: &str) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = text[from..].find('⟦') {
        let start = from + i;
        match text[start..].find('⟧') {
            Some(j) => {
                let end = start + j + '⟧'.len_utf8();
                if is_token(&text[start..end]) {
                    out.push(start..end);
                    from = end;
                } else {
                    from = start + '⟦'.len_utf8();
                }
            }
            None => break,
        }
    }
    out
}

impl<'a> Ctx<'a> {
    pub fn new(values: &'a HashMap<String, String>, paint: Paint) -> Ctx<'a> {
        Ctx { values, wanted: Vec::new(), paint, images: None, want_images: Vec::new(), cwd: None, cell: (8, 16), blocks: false }
    }

    /// The runs with every placeholder in them swapped for its value, on a
    /// tint, the placeholder in its hover text: the person sees what was
    /// really there and the model saw the placeholder (the owner's choice,
    /// 2026-11-16). A placeholder not known yet stays as it is, on the same
    /// tint, and is asked for.
    pub fn apply(&mut self, runs: Vec<Run>) -> Vec<Run> {
        let joined: String = runs.iter().map(|r| r.text.as_str()).collect();
        let found = tokens(&joined);
        if found.is_empty() {
            return runs;
        }
        let mut out = Vec::new();
        let mut offset = 0;
        let mut t = 0;
        for run in runs {
            let (start, end) = (offset, offset + run.text.len());
            offset = end;
            let mut at = start;
            while at < end {
                // Skip tokens already passed.
                while t < found.len() && found[t].end <= at {
                    t += 1;
                }
                match found.get(t) {
                    Some(tok) if tok.start <= at => {
                        // Inside a token: the value goes out where it begins.
                        if tok.start >= start {
                            let token = &joined[tok.clone()];
                            out.push(self.value_run(token, run.style));
                        }
                        at = tok.end.min(end);
                    }
                    Some(tok) if tok.start < end => {
                        out.push(Run { text: joined[at..tok.start].to_string(), target: run.target.clone(), ..run.clone() });
                        at = tok.start;
                    }
                    _ => {
                        out.push(Run { text: joined[at..end].to_string(), target: run.target.clone(), ..run.clone() });
                        at = end;
                    }
                }
            }
        }
        out
    }

    fn value_run(&mut self, token: &str, style: Style) -> Run {
        let style = style.bg(self.paint.guard_bg());
        match self.values.get(token) {
            Some(value) => {
                let clean: String = value.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
                Run { text: clean, style, target: Some(Target::Guard(token.to_string())), copy: true }
            }
            None => {
                if !self.wanted.iter().any(|w| w == token) {
                    self.wanted.push(token.to_string());
                }
                Run { text: token.to_string(), style: style.fg(self.paint.dim()), target: None, copy: true }
            }
        }
    }
}

struct Ch<'a> {
    c: char,
    w: usize,
    run: &'a Run,
}

fn push_char(line: &mut Vec<Run>, ch: &Ch) {
    if let Some(last) = line.last_mut() {
        if last.style == ch.run.style && last.target == ch.run.target && last.copy == ch.run.copy {
            last.text.push(ch.c);
            return;
        }
    }
    line.push(Run { text: ch.c.to_string(), style: ch.run.style, target: ch.run.target.clone(), copy: ch.run.copy });
}

/// Marks that never start a line, and those that never end one, in Chinese
/// and Japanese setting: a full stop alone on a row of its own was what a
/// narrow page was full of (the owner's screenshot, 2026-12-30).
fn closes(c: char) -> bool {
    "，。、；：？！）」』】》〉”’…,.;:?!)]}".contains(c)
}
fn opens(c: char) -> bool {
    "（「『【《〈“‘".contains(c)
}

fn is_wide_break(c: char) -> bool {
    // A CJK character is a word of its own: Chinese and Japanese break
    // between any two.
    c.width() == Some(2)
}

/// Wrap `runs` into lines no wider than `width`, words kept whole where
/// they fit, the first line led by `first` and the rest by `rest` (a list
/// marker and its hanging indent, a quote's bar). `\n` in a run breaks.
pub fn wrap(runs: &[Run], width: usize, first: &[Run], rest: &[Run]) -> Vec<Line> {
    let chars: Vec<Ch> = runs
        .iter()
        .flat_map(|run| run.text.chars().map(move |c| Ch { c, w: c.width().unwrap_or(0), run }))
        .collect();
    // Words: a break may come at a space, a newline, or either side of a
    // wide character.
    let mut words: Vec<&[Ch]> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i].c;
        if c == ' ' || c == '\n' || is_wide_break(c) {
            words.push(&chars[i..i + 1]);
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && !matches!(chars[i].c, ' ' | '\n') && !is_wide_break(chars[i].c) {
            i += 1;
        }
        words.push(&chars[start..i]);
    }
    // A closing mark goes with the word before it, and an opening one with
    // the word after.
    let blank = |w: &[Ch]| matches!(w[0].c, ' ' | '\n');
    let mut joined: Vec<&[Ch]> = Vec::with_capacity(words.len());
    let mut at = 0;
    for word in words {
        let end = at + word.len();
        match joined.last_mut() {
            Some(last) if !blank(last) && !blank(word) && (closes(word[0].c) || opens(last[last.len() - 1].c)) => {
                *last = &chars[at - last.len()..end];
            }
            _ => joined.push(word),
        }
        at = end;
    }
    let words = joined;

    let prefix_w = |p: &[Run]| p.iter().map(Run::width).sum::<usize>();
    struct State {
        lines: Vec<Line>,
        line: Vec<Run>,
        used: usize,
        empty: bool,
        avail: usize,
        /// How the line being built joins the one before it.
        join: Option<&'static str>,
        after_space: bool,
    }
    let mut st = State {
        lines: Vec::new(),
        line: first.to_vec(),
        used: prefix_w(first),
        empty: true,
        avail: width.max(prefix_w(first) + 1),
        join: None,
        after_space: false,
    };
    let new_line = |st: &mut State, next: Option<&'static str>| {
        // Trailing spaces never reach the screen.
        if let Some(last) = st.line.last_mut() {
            let trimmed = last.text.trim_end_matches(' ').len();
            last.text.truncate(trimmed);
        }
        let mut done = Line::of(std::mem::take(&mut st.line));
        done.join = st.join;
        st.lines.push(done);
        st.line = rest.to_vec();
        st.used = prefix_w(rest);
        st.empty = true;
        st.avail = width.max(prefix_w(rest) + 1);
        st.join = next;
        st.after_space = false;
    };
    for word in words {
        let c = word[0].c;
        if c == '\n' {
            new_line(&mut st, None);
            continue;
        }
        if c == ' ' && word.len() == 1 {
            if st.empty {
                continue;
            }
            if st.used + 1 > st.avail {
                new_line(&mut st, Some(" "));
                continue;
            }
            push_char(&mut st.line, &word[0]);
            st.used += 1;
            st.after_space = true;
            continue;
        }
        let ww: usize = word.iter().map(|c| c.w).sum();
        if st.used + ww > st.avail && !st.empty {
            let join = if st.after_space { " " } else { "" };
            new_line(&mut st, Some(join));
        }
        for ch in word {
            if st.used + ch.w > st.avail && !st.empty {
                new_line(&mut st, Some(""));
            }
            push_char(&mut st.line, ch);
            st.used += ch.w;
            st.empty = false;
            st.after_space = false;
        }
    }
    if !st.empty || st.lines.is_empty() {
        new_line(&mut st, None);
    }
    st.lines
}

/// Preformatted text: cut at the width, never at words.
pub fn hard_wrap(runs: &[Run], width: usize) -> Vec<Vec<Run>> {
    let width = width.max(1);
    let mut lines = vec![Vec::new()];
    let mut used = 0;
    for run in runs {
        for c in run.text.chars() {
            let w = c.width().unwrap_or(0);
            if used + w > width {
                lines.push(Vec::new());
                used = 0;
            }
            let ch = Ch { c, w, run };
            push_char(lines.last_mut().unwrap(), &ch);
            used += w;
        }
    }
    lines
}

pub fn bold(style: Style) -> Style {
    style.add_modifier(Modifier::BOLD)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(lines: &[Line]) -> Vec<String> {
        lines.iter().map(|l| l.runs.iter().map(|r| r.text.as_str()).collect()).collect()
    }

    #[test]
    fn a_line_neither_starts_with_a_closing_mark_nor_ends_with_an_opening_one() {
        let lines = |text: &str, width| -> Vec<String> {
            wrap(&[Run::new(text, Style::new())], width, &[], &[]).iter().map(|l| l.runs.iter().map(|r| r.text.as_str()).collect()).collect()
        };
        assert_eq!(lines("你好世界。再见", 8), ["你好世", "界。再见"]);
        assert_eq!(lines("他说「好」", 6), ["他说", "「好」"]);
        assert_eq!(lines("用 a.rs，好", 7), ["用", "a.rs，", "好"]);
        // One with nowhere else to go still goes somewhere.
        assert_eq!(lines("。。。。", 4).concat(), "。。。。");
    }

    #[test]
    fn words_stay_whole_and_cjk_breaks_anywhere() {
        let runs = vec![Run::new("hello wonderful world", Style::new())];
        assert_eq!(plain(&wrap(&runs, 11, &[], &[])), vec!["hello", "wonderful", "world"]);
        let runs = vec![Run::new("中文可以在任何地方换行", Style::new())];
        assert_eq!(plain(&wrap(&runs, 8, &[], &[])), vec!["中文可以", "在任何地", "方换行"]);
    }

    #[test]
    fn a_hanging_indent_follows_the_marker() {
        let runs = vec![Run::new("one two three", Style::new())];
        let first = vec![Run::new("• ", Style::new())];
        let rest = vec![Run::new("  ", Style::new())];
        assert_eq!(plain(&wrap(&runs, 9, &first, &rest)), vec!["• one two", "  three"]);
    }

    #[test]
    fn a_wrapped_line_knows_how_it_joins_the_one_above() {
        let runs = vec![Run::new("hello wonderful world", Style::new())];
        let lines = wrap(&runs, 11, &[], &[]);
        assert_eq!(lines.iter().map(|l| l.join).collect::<Vec<_>>(), vec![None, Some(" "), Some(" ")]);
        let runs = vec![Run::new("中文可以在任何地方换行\nnext", Style::new())];
        let lines = wrap(&runs, 8, &[], &[]);
        assert_eq!(lines.iter().map(|l| l.join).collect::<Vec<_>>(), vec![None, Some(""), Some(""), None]);
    }

    #[test]
    fn placeholders_are_found_by_their_exact_shape() {
        assert!(is_token("⟦ip:7f3a9c⟧"));
        assert!(!is_token("⟦IP:7f3a9c⟧"));
        assert!(!is_token("⟦ip:7f3⟧"));
        let t = "a ⟦ip:7f3a9c⟧ b ⟦x⟧ ⟦email:0011223344⟧";
        let found: Vec<&str> = tokens(t).into_iter().map(|r| &t[r]).collect();
        assert_eq!(found, vec!["⟦ip:7f3a9c⟧", "⟦email:0011223344⟧"]);
    }

    #[test]
    fn a_known_value_replaces_its_placeholder_even_across_runs() {
        let mut values = HashMap::new();
        values.insert("⟦ip:7f3a9c⟧".to_string(), "VALUE".to_string());
        let paint = Paint::new(Rgb { r: 255, g: 255, b: 255 }, Rgb { r: 0, g: 0, b: 0 }, true);
        let mut g = Ctx::new(&values, paint);
        let runs = vec![Run::new("x ⟦ip:", Style::new()), Run::new("7f3a9c⟧ y ⟦ip:aaaaaa⟧", Style::new())];
        let out = g.apply(runs);
        let text: String = out.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(text, "x VALUE y ⟦ip:aaaaaa⟧");
        assert_eq!(g.wanted, vec!["⟦ip:aaaaaa⟧"]);
    }
}
