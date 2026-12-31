//! The right-hand tool's two GitHub tabs: the pull requests and the issues
//! of the repository the current window's folder belongs to, and one of
//! them opened to read.
//!
//! Nothing about GitHub is worked out here. Every list and every opened item
//! is `attache-host github …` (protocol in `host/README.md`), the same lines
//! the Mac app and the phone are to read, and what is kept here is a cache
//! of its last answer. attache-host starts one `gh` per ask, so an ask
//! happens only when the person does something — puts the tab up, changes
//! the filter, presses `r`, opens an item, asks for more — or when tmux says
//! the current window is now in another repository. Never on a timer.

use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use serde_json::Value;

use crate::chat::markdown;
use crate::chat::text::{Ctx, Line, Paint, Run, Target, bold, str_width, wrap};
use crate::host::{self, Request};
use crate::overlay::put;
use crate::sidebar::Tool;
use crate::{App, Focus};

/// The attache-host that first has `github`.
const NEEDS: &str = "0.3.24";
const PAGE: usize = 30;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Prs,
    Issues,
}

impl Kind {
    pub fn of(tool: &Tool) -> Option<Kind> {
        match tool {
            Tool::Prs => Some(Kind::Prs),
            Tool::Issues => Some(Kind::Issues),
            Tool::Git | Tool::Custom(_) => None,
        }
    }
    fn list_verb(self) -> &'static str {
        match self {
            Kind::Prs => "prs",
            Kind::Issues => "issues",
        }
    }
    fn one_verb(self) -> &'static str {
        match self {
            Kind::Prs => "pr",
            Kind::Issues => "issue",
        }
    }
    fn noun(self) -> &'static str {
        match self {
            Kind::Prs => "pull requests",
            Kind::Issues => "issues",
        }
    }
    /// The filters, as attache-host's `--state` takes them.
    fn states(self) -> &'static [&'static str] {
        match self {
            Kind::Prs => &["open", "closed", "merged", "all"],
            Kind::Issues => &["open", "closed", "all"],
        }
    }
}

#[derive(Clone, Default, Debug)]
pub struct Item {
    pub number: u64,
    pub title: String,
    pub state: String,
    pub draft: bool,
    pub author: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub url: String,
    /// Name and colour (six hex digits, GitHub's own).
    pub labels: Vec<(String, String)>,
    pub comments: u64,
    pub head: String,
    pub base: String,
    pub review: String,
    pub checks: String,
    pub additions: u64,
    pub deletions: u64,
    pub changed_files: u64,
    pub reason: String,
    pub assignees: Vec<String>,
    pub body: String,
    pub mergeable: String,
}

#[derive(Clone, Default, Debug)]
pub struct Comment {
    /// A review's verdict; None for a plain comment.
    pub review: Option<String>,
    pub author: String,
    pub created_at: i64,
    pub body: String,
}

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Repo {
    pub name: String,
    pub url: String,
    pub open_prs: u64,
    pub open_issues: u64,
}

#[derive(Default)]
pub struct List {
    pub items: Vec<Item>,
    /// Which of `Kind::states` is shown.
    pub filter: usize,
    pub loading: bool,
    /// An answer has arrived since this was last asked to be fresh.
    pub loaded: bool,
    pub error: Option<String>,
    pub selected: usize,
    pub scroll: usize,
    /// GitHub has more than these, and where they start.
    pub more: bool,
    pub cursor: Option<String>,
    /// The ask whose answer this list is waiting for; an older answer that
    /// arrives late is dropped.
    serial: u64,
}

pub struct Detail {
    pub kind: Kind,
    pub number: u64,
    /// The list's row at first, then the whole item with its body.
    pub item: Option<Item>,
    pub comments: Vec<Comment>,
    pub more: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub scroll: usize,
    serial: u64,
    /// The page laid out for one width, until the item or the width changes.
    lines: Option<(u16, Vec<Line>)>,
}

/// What a click on a spot of the tool does.
#[derive(Clone, PartialEq, Debug)]
pub enum Hit {
    Item(usize),
    More,
    Filter(usize),
    Back,
    Open,
    CopyLink,
    Link(String),
    Copy(String),
}

#[derive(Default)]
pub struct GitHub {
    /// The folder the lists were asked in: the current window's repository
    /// root, or its folder when it is in none.
    pub root: Option<String>,
    pub repo: Option<Repo>,
    pub prs: List,
    pub issues: List,
    pub detail: Option<Detail>,
    serial: u64,
    /// Where the last frame put each clickable thing.
    hits: Vec<(Rect, Hit)>,
    /// How many items, or lines of an opened one, the last frame had room
    /// for: a page, for PageUp and PageDown.
    page: usize,
}

impl GitHub {
    pub fn list(&self, kind: Kind) -> &List {
        match kind {
            Kind::Prs => &self.prs,
            Kind::Issues => &self.issues,
        }
    }
    fn list_mut(&mut self, kind: Kind) -> &mut List {
        match kind {
            Kind::Prs => &mut self.prs,
            Kind::Issues => &mut self.issues,
        }
    }
}

// MARK: attache-host's lines

fn text(o: &serde_json::Map<String, Value>, key: &str) -> String {
    o.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

fn number(o: &serde_json::Map<String, Value>, key: &str) -> u64 {
    o.get(key).and_then(Value::as_u64).unwrap_or(0)
}

fn item_of(o: &serde_json::Map<String, Value>) -> Item {
    let labels = o
        .get("labels")
        .and_then(Value::as_array)
        .map(|l| {
            l.iter()
                .filter_map(Value::as_object)
                .map(|l| (text(l, "name"), text(l, "color")))
                .filter(|(name, _)| !name.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let assignees = o
        .get("assignees")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    Item {
        number: number(o, "number"),
        title: one_line(&text(o, "title")),
        state: text(o, "state"),
        draft: o.get("draft").and_then(Value::as_bool).unwrap_or(false),
        author: text(o, "author"),
        created_at: number(o, "created_at") as i64,
        updated_at: number(o, "updated_at") as i64,
        url: text(o, "url"),
        labels,
        comments: number(o, "comments"),
        head: text(o, "head"),
        base: text(o, "base"),
        review: text(o, "review"),
        checks: text(o, "checks"),
        additions: number(o, "additions"),
        deletions: number(o, "deletions"),
        changed_files: number(o, "changed_files"),
        reason: text(o, "reason"),
        assignees,
        body: text(o, "body"),
        mergeable: text(o, "mergeable"),
    }
}

/// A title is one line whatever was typed into it, and never moves the
/// cursor.
fn one_line(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// One whole answer of attache-host's, or why there is none.
#[derive(Default, Debug)]
pub struct Answer {
    pub repo: Option<Repo>,
    pub items: Vec<Item>,
    pub comments: Vec<Comment>,
    pub more: bool,
    pub cursor: Option<String>,
}

pub fn parse(lines: &[String]) -> Result<Answer, String> {
    let mut answer = Answer::default();
    let mut ended = false;
    for line in lines {
        let Ok(Value::Object(o)) = serde_json::from_str::<Value>(line) else { continue };
        match o.get("t").and_then(Value::as_str).unwrap_or("") {
            "error" => return Err(explain(&text(&o, "why"), &text(&o, "detail"))),
            "repo" => {
                answer.repo = Some(Repo {
                    name: text(&o, "name"),
                    url: text(&o, "url"),
                    open_prs: number(&o, "open_prs"),
                    open_issues: number(&o, "open_issues"),
                })
            }
            "pr" | "issue" => answer.items.push(item_of(&o)),
            "comment" => answer.comments.push(Comment {
                review: o.get("review").and_then(Value::as_str).map(str::to_string),
                author: text(&o, "author"),
                created_at: number(&o, "created_at") as i64,
                body: text(&o, "body"),
            }),
            "end" => {
                ended = true;
                answer.more = o.get("more").and_then(Value::as_bool).unwrap_or(false);
                answer.cursor = o.get("cursor").and_then(Value::as_str).map(str::to_string);
            }
            _ => {}
        }
    }
    // attache-host's last line is always `end`; without it the answer was
    // cut short and what there is of it is not the list.
    if ended { Ok(answer) } else { Err("The answer from attache-host was cut short.".into()) }
}

/// attache-host's `why`, as a sentence that says what to do about it.
fn explain(why: &str, detail: &str) -> String {
    match why {
        "no_gh" => "gh, GitHub's command line program, is not installed on this machine. Install it (brew install gh), then run: gh auth login".into(),
        "not_logged_in" => "gh is not logged in to GitHub on this machine. Run: gh auth login".into(),
        "no_repo" => "This window's folder is not in a repository that GitHub hosts.".into(),
        "no_folder" => "This window's folder is not there any more.".into(),
        "not_found" => "GitHub has no such number in this repository.".into(),
        "timeout" => "GitHub did not answer in time.".into(),
        "network" => format!("GitHub could not be reached. {detail}"),
        _ if detail.is_empty() => "GitHub could not be read.".into(),
        _ => detail.to_string(),
    }
}

/// How long ago, short: `now`, `5m`, `3h`, `2d`, `6w`, `4mo`, `2y`.
pub(crate) fn ago(at: i64, now: i64) -> String {
    if at <= 0 {
        return String::new();
    }
    let s = (now - at).max(0);
    match s {
        0..=59 => "now".into(),
        60..=3_599 => format!("{}m", s / 60),
        3_600..=86_399 => format!("{}h", s / 3_600),
        86_400..=1_209_599 => format!("{}d", s / 86_400),
        1_209_600..=5_183_999 => format!("{}w", s / 604_800),
        5_184_000..=31_535_999 => format!("{}mo", s / 2_592_000),
        _ => format!("{}y", s / 31_536_000),
    }
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// The repository holding `path`: the nearest folder upward with a `.git`
/// in it (a folder, or a worktree's file). A file check, no `git` started.
fn repo_root(path: &str) -> Option<String> {
    let mut dir = std::path::Path::new(path);
    loop {
        if std::fs::metadata(dir.join(".git")).is_ok() {
            return Some(dir.to_string_lossy().into_owned());
        }
        dir = dir.parent()?;
    }
}

// MARK: how things look

fn purple(paint: &Paint) -> Color {
    if paint.dark { paint.rgb(170, 125, 245) } else { paint.rgb(130, 80, 223) }
}

/// The dot before an item, and the word for a state worth saying (an open
/// item says nothing: most of them are).
fn state_mark(kind: Kind, item: &Item, paint: &Paint) -> (&'static str, Color, &'static str) {
    match (kind, item.state.as_str()) {
        (Kind::Prs, "open") if item.draft => ("○", paint.dim(), "draft"),
        (_, "open") => ("●", paint.green(), ""),
        (Kind::Prs, "merged") => ("●", purple(paint), "merged"),
        (Kind::Prs, _) => ("●", paint.red(), "closed"),
        (Kind::Issues, _) if item.reason == "not_planned" => ("●", paint.dim(), "not planned"),
        (Kind::Issues, _) => ("●", purple(paint), "closed"),
    }
}

fn checks_mark(item: &Item, paint: &Paint) -> Option<(&'static str, Color)> {
    match item.checks.as_str() {
        "success" => Some(("✓ checks", paint.green())),
        "failure" | "error" => Some(("✗ checks", paint.red())),
        "pending" | "expected" => Some(("• checks", paint.amber())),
        _ => None,
    }
}

fn review_mark(item: &Item, paint: &Paint) -> Option<(&'static str, Color)> {
    match item.review.as_str() {
        "approved" => Some(("approved", paint.green())),
        "changes_requested" => Some(("changes requested", paint.red())),
        "review_required" => Some(("review required", paint.dim())),
        _ => None,
    }
}

/// A label as GitHub draws it: its own colour as the ground, and black or
/// white on it, whichever reads.
fn label_run(name: &str, hex: &str, paint: &Paint) -> Run {
    let channel = |i: usize| hex.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok());
    let style = match (channel(0), channel(2), channel(4)) {
        (Some(r), Some(g), Some(b)) if hex.len() == 6 => {
            let luma = 0.2126 * r as f64 + 0.7152 * g as f64 + 0.0722 * b as f64;
            let ink = if luma > 140.0 { paint.rgb(0, 0, 0) } else { paint.rgb(255, 255, 255) };
            Style::new().fg(ink).bg(paint.rgb(r, g, b))
        }
        _ => Style::new().fg(paint.dim()),
    };
    Run::decor(format!(" {name} "), style)
}

/// `runs` cut to `width` cells, the last one an ellipsis when something
/// was left out.
fn fit(runs: Vec<Run>, width: usize) -> Vec<Run> {
    let total: usize = runs.iter().map(Run::width).sum();
    if total <= width {
        return runs;
    }
    let mut out = Vec::new();
    let mut room = width.saturating_sub(1);
    for run in runs {
        if room == 0 {
            break;
        }
        if run.width() <= room {
            room -= run.width();
            out.push(run);
            continue;
        }
        let mut kept = String::new();
        let mut used = 0;
        for c in run.text.chars() {
            let w = str_width(c.encode_utf8(&mut [0u8; 4]));
            if used + w > room {
                break;
            }
            used += w;
            kept.push(c);
        }
        out.push(Run { text: kept, ..run.clone() });
        room = 0;
    }
    let style = out.last().map(|r| r.style).unwrap_or_default();
    out.push(Run::decor("…", style));
    out
}

/// The second line of a list row: who, when, and what stands out.
fn detail_runs(kind: Kind, item: &Item, paint: &Paint, now: i64) -> Vec<Run> {
    let dim = Style::new().fg(paint.dim());
    let sep = || Run::decor(" · ", dim);
    let mut runs = Vec::new();
    let (_, color, word) = state_mark(kind, item, paint);
    if !word.is_empty() {
        runs.push(Run::decor(word, Style::new().fg(color)));
        runs.push(sep());
    }
    if !item.author.is_empty() {
        runs.push(Run::decor(item.author.clone(), dim));
        runs.push(sep());
    }
    runs.push(Run::decor(ago(item.updated_at, now), dim));
    if kind == Kind::Prs {
        for (mark, color) in [checks_mark(item, paint), review_mark(item, paint)].into_iter().flatten() {
            runs.push(sep());
            runs.push(Run::decor(mark, Style::new().fg(color)));
        }
    }
    if item.comments > 0 {
        runs.push(sep());
        runs.push(Run::decor(format!("{} comment{}", item.comments, if item.comments == 1 { "" } else { "s" }), dim));
    }
    for (name, hex) in &item.labels {
        runs.push(Run::decor(" ", dim));
        runs.push(label_run(name, hex, paint));
    }
    runs
}

fn rule(width: usize, paint: &Paint) -> Line {
    Line::of(vec![Run::decor("─".repeat(width), Style::new().fg(paint.rule()))])
}

/// An opened item as lines `width` cells wide: what it is, its description,
/// then what was said under it, oldest first.
fn detail_lines(detail: &Detail, width: usize, paint: Paint, now: i64) -> Vec<Line> {
    let dim = Style::new().fg(paint.dim());
    let mut out = Vec::new();
    let Some(item) = &detail.item else {
        if let Some(why) = &detail.error {
            out.extend(wrap(&[Run::new(why.clone(), Style::new().fg(paint.red()))], width, &[], &[]));
        } else {
            out.push(Line::of(vec![Run::decor("Loading…", dim)]));
        }
        return out;
    };
    let kind = detail.kind;
    out.extend(wrap(&[Run::new(item.title.clone(), bold(Style::new()))], width, &[], &[]));

    let (dot, color, word) = state_mark(kind, item, &paint);
    let state = if word.is_empty() { "open" } else { word };
    let mut facts = vec![Run::decor(format!("{dot} {state}"), Style::new().fg(color))];
    let mut fact = |text: String| {
        facts.push(Run::decor(" · ", dim));
        facts.push(Run::new(text, dim));
    };
    fact(format!("#{}", item.number));
    if !item.author.is_empty() {
        fact(item.author.clone());
    }
    if item.created_at > 0 {
        fact(format!("opened {}", ago(item.created_at, now)));
    }
    if item.updated_at > item.created_at {
        fact(format!("updated {}", ago(item.updated_at, now)));
    }
    out.extend(wrap(&facts, width, &[], &[]));

    if kind == Kind::Prs {
        let mut line = vec![Run::new(format!("{} → {}", item.head, item.base), Style::new().fg(paint.accent()))];
        line.push(Run::decor(" · ", dim));
        line.push(Run::new(format!("+{}", item.additions), Style::new().fg(paint.green())));
        line.push(Run::new(format!(" −{}", item.deletions), Style::new().fg(paint.red())));
        line.push(Run::new(format!(" in {} file{}", item.changed_files, if item.changed_files == 1 { "" } else { "s" }), dim));
        out.extend(wrap(&line, width, &[], &[]));
        let mut marks: Vec<Run> = Vec::new();
        let mut mark = |text: &str, color: Color| {
            if !marks.is_empty() {
                marks.push(Run::decor(" · ", dim));
            }
            marks.push(Run::new(text.to_string(), Style::new().fg(color)));
        };
        if let Some((text, color)) = checks_mark(item, &paint) {
            mark(text, color);
        }
        if let Some((text, color)) = review_mark(item, &paint) {
            mark(text, color);
        }
        if item.state == "open" && item.mergeable == "conflicting" {
            mark("has conflicts", paint.red());
        }
        if !marks.is_empty() {
            out.extend(wrap(&marks, width, &[], &[]));
        }
    }
    if !item.labels.is_empty() {
        let mut labels = Vec::new();
        for (name, hex) in &item.labels {
            if !labels.is_empty() {
                labels.push(Run::decor(" ", Style::new()));
            }
            labels.push(label_run(name, hex, &paint));
        }
        out.extend(wrap(&labels, width, &[], &[]));
    }
    if !item.assignees.is_empty() {
        out.extend(wrap(&[Run::new(format!("assigned to {}", item.assignees.join(", ")), dim)], width, &[], &[]));
    }
    out.push(rule(width, &paint));

    let empty = std::collections::HashMap::new();
    let mut ctx = Ctx::new(&empty, paint);
    if detail.loading && item.body.is_empty() {
        out.push(Line::of(vec![Run::decor("Loading…", dim)]));
    } else if item.body.trim().is_empty() {
        out.push(Line::of(vec![Run::decor("No description.", dim)]));
    } else {
        out.extend(markdown::render(&item.body, width, Style::new(), &mut ctx));
    }
    if let Some(why) = &detail.error {
        out.push(Line::blank());
        out.extend(wrap(&[Run::new(why.clone(), Style::new().fg(paint.red()))], width, &[], &[]));
    }
    for comment in &detail.comments {
        out.push(Line::blank());
        out.push(rule(width, &paint));
        let mut head = vec![Run::new(comment.author.clone(), bold(Style::new()))];
        head.push(Run::decor(format!(" · {}", ago(comment.created_at, now)), dim));
        if let Some(review) = &comment.review {
            let (word, color) = match review.as_str() {
                "approved" => ("approved", paint.green()),
                "changes_requested" => ("requested changes", paint.red()),
                "dismissed" => ("review dismissed", paint.dim()),
                _ => ("reviewed", paint.dim()),
            };
            head.push(Run::decor(" · ", dim));
            head.push(Run::new(word, Style::new().fg(color)));
        }
        out.extend(wrap(&head, width, &[], &[]));
        if !comment.body.trim().is_empty() {
            out.extend(markdown::render(&comment.body, width, Style::new(), &mut ctx));
        }
    }
    if detail.more {
        out.push(Line::blank());
        out.extend(wrap(&[Run::new("There is more of this on GitHub — press o.", dim)], width, &[], &[]));
    }
    out
}

fn draw_runs(buf: &mut Buffer, x: u16, y: u16, right: u16, runs: &[Run], hits: &mut Vec<(Rect, Hit)>) {
    let mut at = x;
    for run in runs {
        let start = at;
        put(buf, &mut at, y, right, &run.text, run.style);
        let hit = match &run.target {
            Some(Target::Link(url)) => Some(Hit::Link(url.clone())),
            Some(Target::Copy(text)) => Some(Hit::Copy(text.clone())),
            _ => None,
        };
        if let (Some(hit), true) = (hit, at > start) {
            hits.push((Rect { x: start, y, width: at - start, height: 1 }, hit));
        }
    }
}

fn fill(buf: &mut Buffer, x: u16, y: u16, right: u16, style: Style) {
    for cx in x..right {
        if let Some(cell) = buf.cell_mut((cx, y)) {
            cell.set_symbol(" ").set_style(style);
        }
    }
}

impl App {
    fn github_kind(&self) -> Option<Kind> {
        Kind::of(&self.side.tool)
    }

    /// The folder to ask in for the current window.
    fn github_root(&self) -> Option<String> {
        let path = self.current_window().map(|w| w.path.clone()).filter(|p| self.is_folder(p))?;
        // On a remote host attache-host finds the repository there itself.
        if self.h.tmux.is_remote() {
            return Some(path);
        }
        Some(repo_root(&path).unwrap_or(path))
    }

    /// A GitHub tab was put up. `fresh` when the tool was closed until now:
    /// what was listed before is shown at once and asked for again.
    pub fn github_show(&mut self, fresh: bool) {
        let Some(kind) = self.github_kind() else { return };
        let root = self.github_root();
        if root != self.github.root {
            self.github = GitHub { root, ..GitHub::default() };
        } else if fresh {
            self.github.prs.loaded = false;
            self.github.issues.loaded = false;
        }
        let list = self.github.list(kind);
        if !list.loaded && !list.loading {
            self.github_load(kind, false);
        }
    }

    /// tmux sent its lists again: when the current window is now in another
    /// repository, the tab follows it there.
    pub fn github_follow(&mut self) {
        if self.github_kind().is_some() && self.github_root() != self.github.root {
            self.github_show(false);
        }
    }

    fn github_cli(&self) -> Result<(host::Cli, String), String> {
        let cli = self.h.cli.clone().ok_or_else(|| {
            "attache-host is not installed (~/.local/bin/attache-host; the desktop app installs it).".to_string()
        })?;
        let root = self.github.root.clone().ok_or_else(|| "This window has no folder.".to_string())?;
        Ok((cli, root))
    }

    /// Ask for a list again, or (`append`) for the rows after the ones here.
    fn github_load(&mut self, kind: Kind, append: bool) {
        let ready = self.github_cli();
        self.github.serial += 1;
        let serial = self.github.serial;
        let list = self.github.list_mut(kind);
        list.serial = serial;
        let (cli, root) = match ready {
            Ok(ready) => ready,
            Err(why) => {
                list.loading = false;
                list.error = Some(why);
                return;
            }
        };
        let state = kind.states().get(list.filter).copied().unwrap_or("open");
        let mut args: Vec<String> = ["github", kind.list_verb(), "--path"].iter().map(|s| s.to_string()).collect();
        args.extend([host::b64(&root), "--state".into(), state.into(), "--limit".into(), PAGE.to_string()]);
        if append {
            match list.cursor.clone() {
                Some(cursor) => args.extend(["--after".into(), cursor]),
                None => return,
            }
        }
        list.loading = true;
        list.error = None;
        cli.run(args, Request::GitHubList { kind, serial, append }, self.events.clone());
    }

    pub fn github_listed(&mut self, kind: Kind, serial: u64, append: bool, result: Result<Vec<String>, String>) {
        if self.github.list(kind).serial != serial {
            return;
        }
        let answer = result.map_err(|why| too_old(&why)).and_then(|lines| parse(&lines));
        let list = self.github.list_mut(kind);
        list.loading = false;
        match answer {
            Ok(answer) => {
                if append {
                    list.items.extend(answer.items);
                } else {
                    list.items = answer.items;
                    list.scroll = 0;
                }
                list.more = answer.more && answer.cursor.is_some();
                list.cursor = answer.cursor;
                list.loaded = true;
                list.error = None;
                list.selected = list.selected.min(list.items.len().saturating_sub(1));
                if answer.repo.is_some() {
                    self.github.repo = answer.repo;
                }
            }
            Err(why) => list.error = Some(why),
        }
    }

    fn github_open(&mut self, kind: Kind, index: usize) {
        let Some(item) = self.github.list(kind).items.get(index).cloned() else { return };
        self.github.serial += 1;
        let serial = self.github.serial;
        let number = item.number;
        self.github.detail = Some(Detail {
            kind,
            number,
            item: Some(item),
            comments: Vec::new(),
            more: false,
            loading: true,
            error: None,
            scroll: 0,
            serial,
            lines: None,
        });
        self.github_read_again();
    }

    /// Ask for the opened item: its description and what was said under it.
    fn github_read_again(&mut self) {
        let ready = self.github_cli();
        self.github.serial += 1;
        let serial = self.github.serial;
        let Some(detail) = self.github.detail.as_mut() else { return };
        detail.serial = serial;
        detail.lines = None;
        match ready {
            Ok((cli, root)) => {
                detail.loading = true;
                detail.error = None;
                let args = vec![
                    "github".to_string(),
                    detail.kind.one_verb().to_string(),
                    detail.number.to_string(),
                    "--path".to_string(),
                    host::b64(&root),
                ];
                cli.run(args, Request::GitHubOne { serial }, self.events.clone());
            }
            Err(why) => {
                detail.loading = false;
                detail.error = Some(why);
            }
        }
    }

    pub fn github_read(&mut self, serial: u64, result: Result<Vec<String>, String>) {
        let answer = result.map_err(|why| too_old(&why)).and_then(|lines| parse(&lines));
        let Some(detail) = self.github.detail.as_mut().filter(|d| d.serial == serial) else { return };
        detail.loading = false;
        detail.lines = None;
        match answer {
            Ok(mut answer) => {
                if let Some(item) = answer.items.pop() {
                    detail.item = Some(item);
                }
                detail.comments = answer.comments;
                detail.more = answer.more;
                detail.error = None;
                if answer.repo.is_some() {
                    self.github.repo = answer.repo;
                }
            }
            Err(why) => detail.error = Some(why),
        }
    }

    /// The address of what is opened, or else of the selected row.
    fn github_url(&self) -> Option<String> {
        let kind = self.github_kind()?;
        let item = match &self.github.detail {
            Some(detail) => detail.item.as_ref(),
            None => {
                let list = self.github.list(kind);
                list.items.get(list.selected)
            }
        };
        item.map(|i| i.url.clone()).filter(|u| !u.is_empty())
    }

    /// A browser on this machine when this machine is the one in front of
    /// the person; over ssh the address goes to their clipboard instead.
    pub fn open_url(&mut self, url: &str) {
        let local = std::env::var_os("SSH_CONNECTION").is_none() && std::path::Path::new("/usr/bin/open").is_file();
        if local && (url.starts_with("https://") || url.starts_with("http://")) {
            let _ = std::process::Command::new("/usr/bin/open")
                .arg(url)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map(|mut c| std::thread::spawn(move || c.wait()));
        } else {
            self.copy_to_clipboard(url);
            self.status = Some(("Link copied".into(), false));
        }
    }

    // MARK: keys and clicks

    pub fn github_key(&mut self, key: &KeyEvent) {
        let Some(kind) = self.github_kind() else { return };
        let page = self.github.page.max(1);
        match key.code {
            KeyCode::Char('o') => {
                if let Some(url) = self.github_url() {
                    self.open_url(&url);
                }
                return;
            }
            KeyCode::Char('y') => {
                if let Some(url) = self.github_url() {
                    self.copy_to_clipboard(&url);
                    self.status = Some(("Link copied".into(), false));
                }
                return;
            }
            _ => {}
        }
        if let Some(detail) = self.github.detail.as_mut() {
            match key.code {
                KeyCode::Esc | KeyCode::Left | KeyCode::Backspace | KeyCode::Char('h') | KeyCode::Char('q') => {
                    self.github.detail = None
                }
                KeyCode::Up | KeyCode::Char('k') => detail.scroll = detail.scroll.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => detail.scroll += 1,
                KeyCode::PageUp => detail.scroll = detail.scroll.saturating_sub(page),
                KeyCode::PageDown | KeyCode::Char(' ') => detail.scroll += page,
                KeyCode::Home | KeyCode::Char('g') => detail.scroll = 0,
                KeyCode::End | KeyCode::Char('G') => detail.scroll = usize::MAX / 2,
                KeyCode::Char('r') => self.github_read_again(),
                _ => {}
            }
            return;
        }
        let list = self.github.list_mut(kind);
        // One past the last item is the row that asks for more.
        let last = if list.more { list.items.len() } else { list.items.len().saturating_sub(1) };
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => list.selected = list.selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => list.selected = (list.selected + 1).min(last),
            KeyCode::PageUp => list.selected = list.selected.saturating_sub(page),
            KeyCode::PageDown | KeyCode::Char(' ') => list.selected = (list.selected + page).min(last),
            KeyCode::Home | KeyCode::Char('g') => list.selected = 0,
            KeyCode::End | KeyCode::Char('G') => list.selected = last,
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                let selected = list.selected;
                if selected < list.items.len() {
                    self.github_open(kind, selected);
                } else if list.more && !list.loading {
                    self.github_load(kind, true);
                }
                return;
            }
            KeyCode::Char('f') => {
                let next = (list.filter + 1) % kind.states().len();
                return self.github_filter(kind, next);
            }
            KeyCode::Char('r') => return self.github_load(kind, false),
            KeyCode::Tab | KeyCode::BackTab => {
                return self.switch_tool(if kind == Kind::Prs { Tool::Issues } else { Tool::Prs });
            }
            KeyCode::Esc => {
                self.focus = Focus::Tmux;
                return;
            }
            _ => return,
        }
        // Keep the selected row on the page.
        let list = self.github.list_mut(kind);
        if list.selected < list.scroll {
            list.scroll = list.selected;
        } else if list.selected >= list.scroll + page {
            list.scroll = list.selected + 1 - page;
        }
    }

    fn github_filter(&mut self, kind: Kind, filter: usize) {
        let list = self.github.list_mut(kind);
        if list.filter == filter {
            return;
        }
        list.filter = filter;
        list.items.clear();
        list.selected = 0;
        list.scroll = 0;
        list.more = false;
        list.cursor = None;
        self.github_load(kind, false);
    }

    pub fn github_mouse(&mut self, mouse: MouseEvent) {
        let Some(kind) = self.github_kind() else { return };
        match mouse.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let up = mouse.kind == MouseEventKind::ScrollUp;
                match self.github.detail.as_mut() {
                    Some(detail) => {
                        detail.scroll = if up { detail.scroll.saturating_sub(3) } else { detail.scroll + 3 }
                    }
                    None => {
                        let list = self.github.list_mut(kind);
                        let rows = list.items.len() + usize::from(list.more);
                        list.scroll = if up { list.scroll.saturating_sub(1) } else { (list.scroll + 1).min(rows.saturating_sub(1)) };
                    }
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                self.focus = Focus::Side;
                let at = Position { x: mouse.column, y: mouse.row };
                let hit = self.github.hits.iter().rev().find(|(r, _)| r.contains(at)).map(|(_, h)| h.clone());
                match hit {
                    Some(Hit::Item(i)) => {
                        self.github.list_mut(kind).selected = i;
                        self.github_open(kind, i);
                    }
                    Some(Hit::More) => {
                        if !self.github.list(kind).loading {
                            self.github_load(kind, true);
                        }
                    }
                    Some(Hit::Filter(i)) => self.github_filter(kind, i),
                    Some(Hit::Back) => self.github.detail = None,
                    Some(Hit::Open) => {
                        if let Some(url) = self.github_url() {
                            self.open_url(&url);
                        }
                    }
                    Some(Hit::CopyLink) => {
                        if let Some(url) = self.github_url() {
                            self.copy_to_clipboard(&url);
                            self.status = Some(("Link copied".into(), false));
                        }
                    }
                    Some(Hit::Link(url)) => self.open_url(&url),
                    Some(Hit::Copy(text)) => {
                        self.copy_to_clipboard(&text);
                        self.status = Some(("Copied".into(), false));
                    }
                    None => {}
                }
            }
            _ => {}
        }
    }

    /// A row's whole title, which the list cuts short, or a link's address.
    pub fn github_tooltip(&self, at: Position) -> Vec<(String, Style)> {
        let Some(kind) = self.github_kind() else { return Vec::new() };
        match self.github.hits.iter().rev().find(|(r, _)| r.contains(at)) {
            Some((row, Hit::Item(i))) => match self.github.list(kind).items.get(*i) {
                // Only when the row had to cut it: the dot, the number and
                // the title between the two margins.
                Some(item) => {
                    let whole = format!("#{} {}", item.number, item.title);
                    let cut = 2 + str_width(&whole) > row.width.saturating_sub(2) as usize;
                    if cut { vec![(whole, Style::new())] } else { Vec::new() }
                }
                None => Vec::new(),
            },
            Some((_, Hit::Link(url))) => vec![(url.clone(), Style::new())],
            _ => Vec::new(),
        }
    }

    // MARK: drawing

    pub fn draw_github(&mut self, buf: &mut Buffer, body: Rect, focused: bool) {
        let Some(kind) = self.github_kind() else { return };
        let paint = self.paint();
        let hl = self.highlight();
        let mut hits = Vec::new();
        if body.height < 3 || body.width < 8 {
            self.github.hits = hits;
            return;
        }
        let dim = Style::new().fg(paint.dim());
        let (left, right) = (body.x + 1, body.right().saturating_sub(1));
        let width = (right - left) as usize;
        let bottom = body.bottom() - 1;
        let now = now();
        let mut hint: Vec<Run>;

        if let Some(detail) = self.github.detail.as_mut() {
            // The bar: back, then what can be done with the item.
            let mut x = left;
            let start = x;
            put(buf, &mut x, body.y, right, "← Back", Style::new().fg(paint.accent()));
            hits.push((Rect { x: start, y: body.y, width: x - start, height: 1 }, Hit::Back));
            let label = format!("{} #{}", if detail.kind == Kind::Prs { "Pull request" } else { "Issue" }, detail.number);
            put(buf, &mut x, body.y, right, &format!("   {label}"), dim);
            let mut bx = right.saturating_sub(18);
            if bx > x + 1 {
                for (text, hit) in [("Open ↗", Hit::Open), ("Copy link", Hit::CopyLink)] {
                    let start = bx;
                    put(buf, &mut bx, body.y, right, text, Style::new().fg(paint.accent()));
                    hits.push((Rect { x: start, y: body.y, width: bx - start, height: 1 }, hit));
                    bx += 2;
                }
            }
            let rows = (bottom - body.y - 1) as usize;
            if detail.lines.as_ref().is_none_or(|(w, _)| *w as usize != width) {
                detail.lines = Some((width as u16, detail_lines(detail, width, paint, now)));
            }
            let lines = &detail.lines.as_ref().unwrap().1;
            detail.scroll = detail.scroll.min(lines.len().saturating_sub(rows));
            for (i, line) in lines.iter().skip(detail.scroll).take(rows).enumerate() {
                draw_runs(buf, left, body.y + 1 + i as u16, right, &line.runs, &mut hits);
            }
            self.github.page = rows.saturating_sub(1).max(1);
            hint = vec![Run::decor("Esc back · ↑↓ scroll · o browser · y copy link · r reload", dim)];
            if detail.loading {
                hint = vec![Run::decor("Loading…", dim)];
            } else if lines.len() > rows {
                let seen = ((detail.scroll + rows).min(lines.len()) * 100) / lines.len();
                hint.insert(0, Run::decor(format!("{seen}% · "), dim));
            }
        } else {
            let repo = self.github.repo.clone();
            let list = self.github.list_mut(kind);
            // The repository on the left, the filters on the right.
            let chips: usize = kind.states().iter().map(|s| s.len() + 3).sum();
            let mut x = left;
            let name = repo.as_ref().map(|r| r.name.as_str()).unwrap_or("");
            let name_room = right.saturating_sub(chips as u16 + 1);
            put(buf, &mut x, body.y, name_room.max(left), name, bold(Style::new()));
            let mut cx = right.saturating_sub(chips as u16).max(left);
            for (i, state) in kind.states().iter().enumerate() {
                let style = if i == list.filter { Style::new().add_modifier(Modifier::BOLD | Modifier::UNDERLINED) } else { dim };
                let start = cx;
                put(buf, &mut cx, body.y, right, &format!(" {state} "), style);
                hits.push((Rect { x: start, y: body.y, width: cx - start, height: 1 }, Hit::Filter(i)));
                cx += 1;
            }

            let top = body.y + 1;
            let rows = (bottom - top) as usize;
            let per_page = (rows / 2).max(1);
            let total = list.items.len() + usize::from(list.more);
            list.scroll = list.scroll.min(total.saturating_sub(1));
            if list.items.is_empty() {
                let (text, style) = match (&list.error, list.loading) {
                    (Some(why), _) => (format!("{why} Press r to try again."), Style::new().fg(paint.red())),
                    (None, true) => ("Loading…".to_string(), dim),
                    (None, false) if !list.loaded => (String::new(), dim),
                    (None, false) => {
                        let state = kind.states()[list.filter];
                        (format!("No {}{}.", if state == "all" { String::new() } else { format!("{state} ") }, kind.noun()), dim)
                    }
                };
                for (i, line) in wrap(&[Run::new(text, style)], width, &[], &[]).iter().take(rows.saturating_sub(1)).enumerate() {
                    draw_runs(buf, left, top + 1 + i as u16, right, &line.runs, &mut hits);
                }
            }
            for (slot, index) in (list.scroll..total).take(per_page).enumerate() {
                let y = top + (slot * 2) as u16;
                if y >= bottom {
                    break;
                }
                let selected = index == list.selected;
                let ground = match (selected, focused) {
                    (true, true) => hl.base(Style::new()),
                    (true, false) => Style::new().bg(paint.card()),
                    _ => Style::new(),
                };
                if selected {
                    fill(buf, body.x, y, body.right(), ground);
                }
                let Some(item) = list.items.get(index) else {
                    // The row past the last item: ask for the next page.
                    let text = if list.loading { "Loading…".to_string() } else { format!("Load {PAGE} more…") };
                    let mut x = left + 2;
                    put(buf, &mut x, y, right, &text, ground.patch(Style::new().fg(paint.accent())));
                    hits.push((Rect { x: body.x, y, width: body.width, height: 2 }, Hit::More));
                    continue;
                };
                let (dot, color, _) = state_mark(kind, item, &paint);
                let on = |style: Style| if selected { ground.patch(style.bg(ground.bg.unwrap_or_default())) } else { style };
                let dot_style = if selected && focused { hl.mark(ground, color) } else { on(Style::new().fg(color)) };
                let number_style = if selected && focused { ground } else { on(dim) };
                let head = vec![
                    Run::decor(format!("{dot} "), dot_style),
                    Run::decor(format!("#{} ", item.number), number_style),
                    Run::new(item.title.clone(), if selected { ground.add_modifier(Modifier::BOLD) } else { Style::new() }),
                ];
                draw_runs(buf, left, y, right, &fit(head, width), &mut hits);
                if y + 1 < bottom {
                    let second = fit(detail_runs(kind, item, &paint, now), width.saturating_sub(2));
                    draw_runs(buf, left + 2, y + 1, right, &second, &mut hits);
                }
                hits.push((Rect { x: body.x, y, width: body.width, height: 2 }, Hit::Item(index)));
            }
            self.github.page = per_page;
            let list = self.github.list(kind);
            hint = vec![Run::decor("Enter read · o open · f filter · r refresh · Tab PRs/Issues", dim)];
            if list.loading && !list.items.is_empty() {
                hint = vec![Run::decor("Loading…", dim)];
            } else if let (Some(why), false) = (&list.error, list.items.is_empty()) {
                hint = vec![Run::decor(why.clone(), Style::new().fg(paint.red()))];
            } else if !list.items.is_empty() {
                let count = format!("{}{} · ", list.items.len(), if list.more { "+" } else { "" });
                hint.insert(0, Run::decor(count, dim));
            }
        }
        draw_runs(buf, left, bottom, right, &fit(hint, width), &mut hits);
        self.github.hits = hits;
    }
}

/// An attache-host from before `github` answers with its usage and nothing
/// else; say what is needed instead of printing that.
fn too_old(why: &str) -> String {
    if why.contains("Usage:") {
        format!("This needs attache-host {NEEDS} or newer; the one in ~/.local/bin is older.")
    } else if why.is_empty() {
        "attache-host gave no answer.".into()
    } else {
        why.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &[&str]) -> Vec<String> {
        text.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_list_is_read_between_repo_and_end() {
        let answer = parse(&lines(&[
            r#"{"t":"repo","name":"octo/demo","url":"https://github.com/octo/demo","open_prs":2,"open_issues":7}"#,
            r#"{"t":"pr","number":12,"title":"Draw\nthe list","state":"open","draft":true,"author":"mona","created_at":10,"updated_at":20,"url":"https://github.com/octo/demo/pull/12","labels":[{"name":"bug","color":"d73a4a"}],"comments":4,"head":"list","base":"main","review":"approved","checks":"failure","additions":1,"deletions":2,"changed_files":3}"#,
            r#"{"t":"end","more":true,"cursor":"abc="}"#,
        ]))
        .unwrap();
        assert_eq!(answer.repo.unwrap(), Repo { name: "octo/demo".into(), url: "https://github.com/octo/demo".into(), open_prs: 2, open_issues: 7 });
        let pr = &answer.items[0];
        // A title never carries a line break onto the screen.
        assert_eq!((pr.number, pr.title.as_str(), pr.draft), (12, "Draw the list", true));
        assert_eq!(pr.labels, vec![("bug".to_string(), "d73a4a".to_string())]);
        assert_eq!((pr.review.as_str(), pr.checks.as_str()), ("approved", "failure"));
        assert!(answer.more);
        assert_eq!(answer.cursor.as_deref(), Some("abc="));
    }

    #[test]
    fn an_answer_without_its_last_line_is_not_a_list() {
        let cut = parse(&lines(&[r#"{"t":"repo","name":"octo/demo"}"#, r#"{"t":"issue","number":1,"title":"t"}"#]));
        assert!(cut.unwrap_err().contains("cut short"));
    }

    #[test]
    fn a_refusal_says_what_to_do() {
        let no_gh = parse(&lines(&[r#"{"t":"error","why":"no_gh","detail":"x"}"#])).unwrap_err();
        assert!(no_gh.contains("gh auth login"));
        let unknown = parse(&lines(&[r#"{"t":"error","why":"failed","detail":"gh said this"}"#])).unwrap_err();
        assert_eq!(unknown, "gh said this");
        assert!(too_old("Usage:\n  attache-host version").contains(NEEDS));
    }

    #[test]
    fn ages_are_short() {
        let now = 100_000_000;
        let at = |s: i64| ago(now - s, now);
        assert_eq!(at(5), "now");
        assert_eq!(at(5 * 60), "5m");
        assert_eq!(at(3 * 3_600), "3h");
        assert_eq!(at(2 * 86_400), "2d");
        assert_eq!(at(21 * 86_400), "3w");
        assert_eq!(at(120 * 86_400), "4mo");
        assert_eq!(at(800 * 86_400), "2y");
        assert_eq!(ago(0, now), "");
    }

    #[test]
    fn a_row_is_cut_with_an_ellipsis_and_never_wider_than_asked() {
        let runs = vec![Run::new("#12 ", Style::new()), Run::new("一个很长的标题 and more", Style::new())];
        let cut = fit(runs.clone(), 12);
        let width: usize = cut.iter().map(Run::width).sum();
        assert!(width <= 12, "{width}");
        assert_eq!(cut.last().unwrap().text, "…");
        assert_eq!(fit(runs, 80).len(), 2);
    }

    #[test]
    fn an_opened_item_is_title_facts_body_then_comments() {
        let paint = Paint::new(
            alacritty_terminal::vte::ansi::Rgb { r: 220, g: 220, b: 220 },
            alacritty_terminal::vte::ansi::Rgb { r: 20, g: 20, b: 20 },
            true,
        );
        let detail = Detail {
            kind: Kind::Prs,
            number: 12,
            item: Some(Item {
                number: 12,
                title: "Draw the list".into(),
                state: "open".into(),
                author: "mona".into(),
                head: "list".into(),
                base: "main".into(),
                mergeable: "conflicting".into(),
                body: "Some **words**.".into(),
                ..Item::default()
            }),
            comments: vec![Comment { review: Some("approved".into()), author: "hubot".into(), created_at: 5, body: String::new() }],
            more: true,
            loading: false,
            error: None,
            scroll: 0,
            serial: 0,
            lines: None,
        };
        let text: Vec<String> = detail_lines(&detail, 40, paint, 100)
            .iter()
            .map(|l| l.runs.iter().map(|r| r.text.as_str()).collect::<String>())
            .collect();
        let find = |needle: &str| text.iter().position(|l| l.contains(needle)).unwrap_or_else(|| panic!("{needle}: {text:?}"));
        assert_eq!(find("Draw the list"), 0);
        assert!(find("list → main") < find("has conflicts"));
        assert!(find("has conflicts") < find("Some words."));
        assert!(find("Some words.") < find("hubot"));
        assert!(text[find("hubot")].contains("approved"));
        assert!(find("hubot") < find("more of this on GitHub"));
        assert!(text.iter().all(|l| str_width(l) <= 40), "{text:?}");
    }
}
