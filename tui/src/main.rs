//! Attaché in a terminal: a rail of tmux sessions and windows on the left,
//! a real `tmux attach` in the middle, and a tool on the right.
//!
//! tmux owns everything. The rail draws what the control client was told and
//! turns clicks into tmux commands; the content half is tmux's own drawing,
//! read by an embedded emulator and copied into this program's screen.

mod actions;
mod aiusage;
mod agents;
mod avatar;
mod chat;
mod cluster;
mod control;
mod dashboard;
mod desktop;
mod embed;
mod ending;
mod github;
mod grid;
mod host;
mod hosts;
mod input;
mod install;
mod model;
mod offmain;
mod pty;
mod outer;
mod overlay;
mod rail;
mod snapshot;
mod summon;
mod remote;
mod restart;
mod settings;
mod sidebar;
mod tag_filter;
mod tmux;

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Instant;

use alacritty_terminal::event::Event as TermEvent;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::{CursorShape, CursorStyle};
use ratatui::Frame;
use ratatui::crossterm::event::{
    self as cevent, DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
    KeyboardEnhancementFlags, MouseButton, MouseEvent, MouseEventKind, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::{cursor, execute, terminal};
use ratatui::layout::{Position, Rect};
use ratatui::style::Color;

use control::{Control, ControlEvent, Tag};
use embed::Embedded;
use model::{Client, Session, Window};
use overlay::{Dialog, DialogOutcome, Menu, Outcome};
use tmux::Tmux;

type Screen = ratatui::Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>;

pub enum AppEvent {
    Input(Event),
    Term(u64, TermEvent),
    Control(u64, ControlEvent),
    /// An attache-host answer, with the name of the host it ran on.
    Cli(String, host::Request, Result<Vec<String>, String>),
    /// A remote host's connection made in the background, or why not.
    HostReady(String, Result<remote::Ready, String>),
    Usage(String),
    /// The TUI's own asks of AIUsageKit (`aiusage.rs`).
    AiUsage(aiusage::Event),
    /// A line from a long-lived attache-host child, or None when it ended.
    Stream(u64, Option<String>),
    Later(String, chat::Later),
    /// A picture read and decoded, or why it could not be.
    Image(String, Result<(image::RgbaImage, Vec<u8>), String>),
    /// SIGUSR1: quit tidily and exec the binary again (`restart.rs`).
    Restart,
    /// SIGTERM or SIGHUP: quit the way Ctrl-] q does, so every child is
    /// ended by its handle (`ending.rs`).
    Ended,
    /// SIGUSR2, from `attache-tui --dashboard`: show the dashboard, or put
    /// it away when it is up in front of the person (`summon.rs`).
    /// With a window (`$1`, `@31`), from `attache-tui --show`: that one.
    Summon(Option<(String, String)>),
    /// The outer terminal answered a colour query asked on focus gained
    /// (`outer::Replies`): 10 for its text colour, 11 for its background.
    OuterColour(u8, alacritty_terminal::vte::ansi::Rgb),
    /// A second has passed while a turn's clock is on screen.
    Tick,
    /// The next step of something moving on the chat page.
    Moving,
    /// Time to redraw the rail's ages ("2m" → "3m").
    RailTick,
    /// Work that could wait, done on a thread (`App::off_main`), and what
    /// to do with its answer back on the main thread.
    Then(Box<dyn FnOnce(&mut App) + Send>),
}

/// How `run` ended.
enum Exit {
    /// With a message to print, or none.
    Quit(Option<String>),
    /// Asked to restart, carrying this program's own state across.
    Restart(restart::Carried),
}

/// Something a menu item does. Carries ids only: what it acts on is looked
/// up again when it runs, so a list that changed meanwhile is not acted on
/// from a stale copy.
#[derive(Clone, Debug)]
pub enum Action {
    /// Renames `pane`, else the pane the window is named after.
    RenameWindow { window: String, pane: Option<String> },
    /// Gives a renamed pane's title back to the program in it.
    RestoreTitle { pane: String },
    ToggleTag { window: String, tag: String },
    NewTag { window: Option<String> },
    RenameTag { tag: String },
    TagColor { tag: String, color: String },
    DeleteTag { tag: String },
    OpenPath { window: String },
    CopyPath { window: String },
    SaveProject { window: String },
    Hide { session: String, window: String },
    Kill { window: String },
    RenameSession { session: String },
    NewWindow { session: String },
    OpenProject { session: String, project: String },
    EditProject { project: String },
    NewProject,
    /// A folder made now, and a window in it; `window` is the one whose
    /// folder is offered as a place for it.
    NewFolder { session: String, window: Option<String> },
    NewSession,
    ShowHidden,
    ShowTool(sidebar::Tool),
    AddTool,
    ShowKeys,
    AddHost,
    /// What the rail calls a host, kept in the settings file.
    RenameHost { name: String },
    /// Folds or unfolds a host under its heading.
    FoldHost { name: String },
    PassRightClick { col: u16, row: u16 },
    ToggleChat { window: String },
    CopySelection { pane: String },
    CopyText { text: String },
    RemoveProject { project: String },
    /// A card's conversation, from before tmux restarted, in its pane.
    ResumeCard { card: String },
    /// Every conversation waiting to be resumed.
    ResumeAll,
    /// A card no pane holds, opened again as a window in `session`.
    Reopen { card: String, session: String },
    /// A new pane beside `pane` (below with `down`): its agent again as a
    /// new conversation (`attache-host split`), or with `shell` the shell
    /// in its folder (docs/split-panes.md).
    Split { pane: String, down: bool, shell: bool },
    /// A copy of the conversation in `pane`, opened as a window or a pane
    /// (`attache-host fork`, docs/fork-conversation.md).
    Fork { pane: String, cut: chat::rows::ForkCut, place: ForkPlace },
    /// tmux's zoom of `pane` (`resize-pane -Z`): it alone fills the
    /// window, or the window has all its panes back.
    Zoom { pane: String },
    /// Asks first, then ends the pane and what runs in it.
    ClosePane { pane: String },
}

impl Action {
    /// The symbol a menu row shows before its label. Every row of every menu
    /// has one, so the labels line up and a row can be recognised at a
    /// glance. Every symbol is one cell wide (`overlay::tests`), because a
    /// wider one would push its label out of line with the rest.
    pub fn symbol(&self) -> &'static str {
        match self {
            Action::RenameWindow { .. } | Action::RenameSession { .. } | Action::RenameTag { .. } => "✎",
            Action::RenameHost { .. } | Action::EditProject { .. } => "✎",
            Action::RestoreTitle { .. } => "↺",
            Action::ToggleTag { .. } => "◆",
            Action::NewTag { .. } | Action::NewWindow { .. } | Action::NewProject | Action::NewSession => "+",
            Action::NewFolder { .. } => "+",
            Action::AddTool | Action::AddHost => "+",
            Action::TagColor { .. } => "◉",
            Action::DeleteTag { .. } | Action::RemoveProject { .. } => "✕",
            Action::OpenPath { .. } => "⌂",
            Action::CopyPath { .. } | Action::CopySelection { .. } | Action::CopyText { .. } => "⎘",
            Action::SaveProject { .. } => "✦",
            Action::Hide { .. } => "⊟",
            Action::Kill { .. } => "⚠",
            Action::OpenProject { .. } => "▤",
            Action::ShowHidden => "◌",
            Action::ShowTool(_) => "⊡",
            Action::ShowKeys => "⌨",
            Action::FoldHost { .. } => "▾",
            Action::PassRightClick { .. } => "↗",
            Action::ToggleChat { .. } => "⇄",
            Action::ResumeCard { .. } | Action::ResumeAll => "↻",
            Action::Reopen { .. } => "⊕",
            Action::Split { .. } => "⊞",
            Action::Fork { .. } => "⑂",
            Action::Zoom { .. } => "⤢",
            Action::ClosePane { .. } => "⊗",
        }
    }

    /// Ends or removes something, so its row is drawn in red. Each such
    /// action asks first; the red is a warning on top of that, not a guard.
    pub fn destructive(&self) -> bool {
        matches!(
            self,
            Action::DeleteTag { .. } | Action::RemoveProject { .. } | Action::Kill { .. } | Action::ClosePane { .. }
        )
    }
}

/// Where a copy of a conversation opens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ForkPlace {
    Window,
    Right,
    Down,
}

/// What New Folder… asks, filled in as far as it is.
#[derive(Clone, Debug)]
pub struct NewFolder {
    pub session: String,
    pub name: String,
    /// The folder to make it in: any path, `places` being the ones offered.
    pub inside: String,
    pub places: Vec<String>,
    /// What to start; `start` past the last one is the shell alone.
    pub commands: Vec<String>,
    pub start: usize,
}

/// What a dialog's confirm button does.
#[derive(Clone, Debug)]
pub enum Purpose {
    /// A window is named by its pane's title, so renaming one names the pane.
    /// `was` is the name the field was seeded with: Return on it unchanged
    /// must not rename the pane, which would stop the agent retitling it.
    RenamePane { pane: String, was: String },
    RenameSession { session: String },
    NewTag { window: Option<String> },
    RenameTag { tag: String },
    DeleteTag { tag: String },
    SaveProject { id: Option<String> },
    RemoveProject { project: String },
    NewFolder(NewFolder),
    KillWindow { window: String },
    ClosePane { pane: String },
    /// Moving a session's only window into another, which ends the session.
    NewSession,
    AddHost,
    RenameHost { name: String },
    AddTool,
}

#[derive(Clone)]
pub enum MenuFor {
    /// `pane`: the agent's line it was opened on, in a window with agents
    /// in several panes; Rename and Restore Title are then that pane's.
    Window { session: String, window: String, pane: Option<String> },
    Session { session: String },
    /// A host's heading, when there are several.
    Host { name: String },
    /// A right-click on tmux itself: the current window's menu, plus a way
    /// to hand that click back to tmux. `col`/`row` are where it was, in
    /// the content's own cells.
    Pane { session: String, window: String, col: u16, row: u16 },
    /// A right-click anywhere else on the rail: making things.
    Rail,
    /// Every tool, from a `⋯` or Ctrl-] T.
    Tools,
    /// A right-click on the chat page: copying, then the window's menu.
    /// `fork`: what Fork From Here copies for the message clicked, or why
    /// it cannot.
    Chat {
        session: String,
        window: String,
        pane: String,
        selected: bool,
        message: Option<String>,
        fork: Option<Result<chat::rows::ForkCut, &'static str>>,
    },
}

pub enum Overlay {
    /// The menu, what it is for, and where the press that opened it was —
    /// that press's release lands on the menu and must not choose anything.
    Menu(Menu, MenuFor, Option<Position>),
    Dialog(Dialog),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Focus {
    Tmux,
    Side,
}

/// What a held mouse button is doing.
#[derive(Clone, PartialEq)]
pub enum Drag {
    None,
    RailEdge,
    SideEdge,
    /// A press on a window row: a click if it ends on the same row, a
    /// reorder if it moved.
    Window { host: String, session: String, window: String, start: usize, over: Option<usize>, moved: bool },
    Content,
    Side,
    /// A press that has done all it does: the rest of it, up to the
    /// release, belongs to nothing else.
    Done,
    /// A press on the chat page: a selection, until the release. The
    /// pane it started on: in a split window there is a page per agent
    /// pane, and the selection stays on the one it began in.
    Chat(String),
}

/// One row of the rail, and what a click on it means.
#[derive(Clone, PartialEq, Debug)]
pub enum Row {
    /// The briefcase and the name, which open the dashboard, and the tools'
    /// buttons.
    Title,
    Blank,
    /// A host's heading, when the rail lists more than one.
    Host(String),
    /// The heading's second line: how the connection is, and what is on it.
    HostInfo(String),
    /// A line of the tag chips under the title (`tag_filter::layout`).
    Chips(usize),
    Session(String),
    Window(String, String),
    /// A window's second or third line (1 or 2): what its conversation is
    /// about, its folder and branch, what its agent is doing — and the lower
    /// half of its picture. Clicks on it are clicks on the window.
    Detail(String, String, u8),
    /// One agent of a window split into panes with an agent in more than
    /// one (session, window, pane), listed under the window's entry. A
    /// click makes that pane tmux's active one, which is the pane the
    /// window's chat page shows.
    Pane(String, String, String),
    /// The empty row above and below each window's entry, one shared
    /// between two: the room the selection's card reaches into, so the
    /// text in it does not touch its edges, and the gap between entries.
    /// A row of cells is the smallest room text can be given (2026-12-04).
    Gap,
    Hidden(String, usize),
}

pub struct Layout {
    pub rail: Option<Rect>,
    pub content: Rect,
    /// The right tool, its header row included.
    pub side: Option<Rect>,
    /// With a grid's cards beside the window in front: all of what is
    /// between the rail and the tool, of which `content` is the middle.
    pub stage: Option<grid::Stage>,
}

impl Layout {
    pub fn side_body(&self) -> Option<Rect> {
        self.side.map(|s| Rect { y: s.y + 1, height: s.height.saturating_sub(1), ..s })
    }
}

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// See `App::hold_drawing`.
struct Held {
    /// The window asked for.
    to: String,
    since: std::time::Instant,
    drawing: ratatui::buffer::Buffer,
}

/// Everything this program knows about one host — this machine or a
/// `[[host]]` — and every connection it holds there. The rail lists every
/// host; the one in front is the one the content half shows.
pub struct HostState {
    /// "local" for this machine, else the `[[host]]` block's name.
    pub name: String,
    /// The `[[host]]` block, for a remote host.
    pub config: Option<settings::HostConfig>,
    pub tmux: Tmux,
    pub control: Option<Control>,
    /// The session `tmux attach` was started on, until `list-clients` says
    /// where it actually is.
    pub first_session: Option<String>,
    /// The session this program's client was last seen in. Kept apart from
    /// `clients` because a destroyed session's client has already left that
    /// list by the time `tmux attach` exits.
    pub last_session: Option<String>,
    pub decode_octal: bool,
    pub report_colours: bool,
    pub subscriptions: bool,

    pub sessions: Vec<Session>,
    pub windows: Vec<Window>,
    pub pane_titles: HashMap<String, model::PaneTitle>,
    /// Each window's tags and each pane's name, from attache-host's cards.
    pub cards: model::Cards,
    pub clients: Vec<Client>,
    pub reported_panes: HashSet<String>,
    pub refresh_wanted: bool,

    pub cli: Option<host::Cli>,
    pub tags: Vec<host::Tag>,
    pub projects: Vec<host::Project>,
    /// The person's often-used commands, and the folders their projects are
    /// in: what New Folder… offers. No folders: an older attache-host.
    pub commands: Vec<String>,
    pub parents: Vec<String>,
    /// The pictures the person chose for their projects' folders.
    pub icons: Vec<host::ProjectIcon>,
    /// Each window's repository — its folder's name and the branch — read
    /// from the HEAD file when the lists are read again: a file read, no
    /// `git` process.
    pub repos: std::collections::HashMap<String, rail::Repo>,
    /// Which read of `repos` is the latest (`after_lists_changed`).
    pub repos_asked: u64,

    /// Authored here and nowhere else — tmux has no opinion about either:
    /// which sessions are folded and which windows are hidden from the rail.
    pub collapsed: HashSet<String>,
    pub hidden: HashSet<String>,
    /// The whole host folded under its heading on the rail: its chips and
    /// windows are not listed. The client's own, like a folded session.
    pub folded: bool,
    /// What the rail's heading calls this host, when the person named it
    /// (`settings::save_label`); else `title` falls back to the default.
    pub label: Option<String>,
    /// Which windows the rail lists, by their tags (`tag_filter`).
    pub tag_filter: tag_filter::TagFilter,
    /// The rail's order of windows, by id, as the person dragged them.
    /// This program's own: the rail has no sessions, and dragging moves
    /// nothing in tmux (the owner's rule, 2026-12-08). A window it has not
    /// met goes at the end, in tmux's order.
    pub order: Vec<String>,
    /// The order has been read from attache-host's cards once (`restore`):
    /// after that the rail's own is the one that counts.
    pub order_loaded: bool,
    /// The last `attache-host restore`: conversations to resume and windows
    /// to open again after a restart of tmux.
    pub restore: Option<host::Restore>,
    /// Cards this program has already asked attache-host to resume on its
    /// own, so a refusal is not asked again on every cards line.
    pub resume_tried: std::collections::HashSet<String>,
    /// Those resumes so far: asked, answered, resumed. The status line
    /// says the count when the last answer is in; it is the rail's width,
    /// so the words are few and a reason is left to the rail's menu.
    pub resume_count: (usize, usize, usize),
    /// A window hidden while it was the active one, until tmux reports the
    /// selection has moved off it — otherwise "tmux made a hidden window
    /// active, so show it again" would undo the hide at once (AGENTS.md).
    pub hiding_active: Option<String>,
    /// The host's agents and the chat pages of its panes.
    pub chat: chat::HostChat,
    pub link: hosts::Link,
    /// When the control client was started: one that ends at once is a
    /// connection that does not work, and is not started again by itself.
    pub control_started: Option<Instant>,
}

/// A host's title when the person has not named it.
pub fn default_title(name: &str) -> String {
    if name == "local" { "This machine".into() } else { name.to_string() }
}

impl HostState {
    /// What the rail and the dashboard call this host: the person's name
    /// for it, else "This machine" or the `[[host]]` block's name.
    pub fn title(&self) -> String {
        match &self.label {
            Some(label) => label.clone(),
            None => default_title(&self.name),
        }
    }

    pub fn new(name: String, config: Option<settings::HostConfig>, tmux: Tmux) -> HostState {
        let label = config.as_ref().and_then(|c| c.label.clone());
        HostState {
            name,
            config,
            tmux,
            control: None,
            first_session: None,
            last_session: None,
            decode_octal: false,
            report_colours: false,
            subscriptions: false,
            sessions: Vec::new(),
            windows: Vec::new(),
            pane_titles: HashMap::new(),
            cards: model::Cards::default(),
            clients: Vec::new(),
            reported_panes: HashSet::new(),
            refresh_wanted: false,
            cli: None,
            tags: Vec::new(),
            projects: Vec::new(),
            commands: Vec::new(),
            parents: Vec::new(),
            icons: Vec::new(),
            repos: HashMap::new(),
            repos_asked: 0,
            collapsed: HashSet::new(),
            hidden: HashSet::new(),
            folded: false,
            label,
            tag_filter: tag_filter::TagFilter::All,
            order: Vec::new(),
            order_loaded: false,
            restore: None,
            resume_tried: std::collections::HashSet::new(),
            resume_count: (0, 0, 0),
            hiding_active: None,
            chat: chat::HostChat::default(),
            link: hosts::Link::Up,
            control_started: None,
        }
    }

    /// What the server's version allows, from `#{version}`.
    pub fn set_version(&mut self, version: Option<&str>) {
        let (major, minor) = tmux::version_tuple(version.unwrap_or(""));
        self.decode_octal = (major, minor) < (3, 6);
        // `refresh-client -r` is tmux ≥ 3.5; `refresh-client -B` ≥ 3.2.
        self.report_colours = (major, minor) >= (3, 5);
        self.subscriptions = (major, minor) >= (3, 2);
    }
}

/// One TUI, or half of one split across two panes of another program
/// (Rex, a terminal's own splits): `--rail-only` in one, `--content-only`
/// in the other. The two never talk to each other — tmux carries it: the
/// content half writes the pid of its `tmux attach` into the global option
/// `@attache_tui_content`, and the rail treats the client with that pid as
/// its own, so every click is the same `select-window` / `switch-client -c`
/// it always sends. One pair per tmux server.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Split {
    Whole,
    Rail,
    Content,
}

pub struct App {
    /// The host in front, or — while `with_host` runs something for
    /// another one — that one.
    h: HostState,
    /// Every other host (`hosts.rs`).
    others: Vec<HostState>,
    /// The hosts' names in rail order.
    order: Vec<String>,
    /// The name of the host in front.
    front: String,
    /// The host each rail row belongs to, row for row.
    row_hosts: Vec<String>,
    /// The rail's rows as drawn this frame, host by host, before the frame.
    rail_rows: ratatui::buffer::Buffer,
    /// The host a menu or dialog on screen was opened for, when it is not
    /// the one in front.
    overlay_host: Option<String>,
    /// A window of another host was selected: brought to the front once the
    /// event that selected it is done.
    pending_front: Option<(String, String, Option<String>)>,
    /// The host a restart was on, brought back to the front once its
    /// connection is made.
    restore_front: Option<String>,
    /// ssh asking its questions in the content half (`hosts.rs`): the host
    /// it connects, and the terminal set aside meanwhile.
    signin: Option<(String, Embedded)>,
    events: Sender<AppEvent>,
    /// Shared with the input thread: until when a colour reply is expected.
    colour_query: std::sync::Arc<std::sync::atomic::AtomicU64>,
    outer: outer::Outer,
    embedded: Embedded,
    /// One counter for every embedded terminal and control client, so an
    /// event names exactly the one it came from.
    next_generation: u64,

    usage_child: Option<std::process::Child>,
    refresher: aiusage::Refresher,
    /// The phone's `usage.refresh`, answered here when nobody else does
    /// (`desktop.rs`); None when this TUI came in over SSH.
    desktop: Option<desktop::Server>,
    /// Where the rail put its pictures this frame, gathered while drawing
    /// (which borrows the app immutably) and placed after it.
    rail_pictures: std::cell::RefCell<Vec<chat::images::Placement>>,
    /// DESIGN STUDY (`snapshot.rs`): the last frame's cells.
    snapshot_buf: Option<ratatui::buffer::Buffer>,
    /// Each picture's average colour, for a terminal that cannot show it.
    icon_colours: std::cell::RefCell<std::collections::HashMap<String, (u8, u8, u8)>>,
    usage: host::Usage,

    /// Authored here and nowhere else — tmux has no opinion about any of
    /// them: the widths, which tool is up and which half has the keyboard.
    show_rail: bool,
    rail_width: u16,
    side_open: bool,
    side_width: u16,
    side: sidebar::Sidebar,
    /// attache-host's last answers about the repository on GitHub.
    github: github::GitHub,
    chat: chat::Chat,
    /// The agents dashboard (Ctrl-] a, `dashboard.rs`).
    dash: dashboard::Dash,
    /// A tag's windows at once (Ctrl-] w, `grid.rs`).
    grid: Option<grid::Grid>,
    /// tmux's drawing of the window being left, until tmux says the one
    /// asked for is the current one (`hold_drawing`).
    held: Option<Held>,
    focus: Focus,
    rail_scroll: u16,
    /// What a window row's second line shows: `sidebar_shows_git` and
    /// `sidebar_shows_agent_text` from `~/.config/attache/config.toml`, read at
    /// startup.
    rail_git: bool,
    rail_agent_text: bool,
    /// `resume_after_tmux_restart` from the settings, read at startup.
    resume_after_restart: bool,
    /// A wake is on its way to move the rail's "2m" on (`AppEvent::RailTick`).
    rail_tick_armed: bool,

    overlay: Option<Overlay>,
    drag: Drag,
    hover: Option<Position>,
    last_click: Option<(Row, Instant)>,
    prefix_pending: bool,
    rows: Vec<Row>,
    /// Bytes for the outer terminal that are not drawing: OSC 52, the bell.
    passthrough: Vec<u8>,
    cursor_style: Option<CursorStyle>,
    size: (u16, u16),
    cell_px: (u16, u16),
    /// The footer's message, and whether it is an error.
    status: Option<(String, bool)>,
    quit: Option<String>,
    /// Set with `quit` when SIGUSR1 asked for a restart.
    restart: bool,
    /// A tooltip was drawn in this frame, and in the one before.
    tooltip_shown: bool,
    tip_was: bool,
    split: Split,
    /// The `tmux attach` set aside during a sign-in ended meanwhile.
    parked_exited: bool,
    /// The content half's client pid: for `Split::Rail` the one read from
    /// `@attache_tui_content`, for `Split::Content` the one last written there.
    paired: Option<u32>,
}

fn main() {
    // Before anything else starts a thread or a child.
    let carried = restart::take_carried();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut server = Vec::new();
    let mut host = None;
    let mut split = Split::Whole;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--host" if i + 1 < args.len() => {
                host = Some(args[i + 1].clone());
                i += 2;
            }
            "-L" | "-S" if i + 1 < args.len() => {
                server = vec![args[i].clone(), args[i + 1].clone()];
                i += 2;
            }
            "--rail-only" => {
                split = Split::Rail;
                i += 1;
            }
            "--content-only" => {
                split = Split::Content;
                i += 1;
            }
            "--dashboard" => std::process::exit(summon::run_cli()),
            "--show" if i + 2 < args.len() => std::process::exit(summon::run_show(&args[i + 1], &args[i + 2])),
            "-V" | "--version" => {
                println!("attache-tui {VERSION}");
                return;
            }
            "-h" | "--help" => {
                println!(
                    "usage: attache-tui [-L socket-name | -S socket-path | --host name] [--rail-only | --content-only]\n\n\
                     --host name      a [[host]] of ~/.config/attache/config.toml, over ssh\n\
                     --rail-only      only the rail; it drives the --content-only one beside it\n\
                     --content-only   only the content half (chat page or tmux), no rail\n\
                     --dashboard      open the agents dashboard in the attache-tui looked at last\n\
                     \x20                and bring its terminal forward (for a global shortcut)\n\
                     --show $1 @31    show that window of this machine's tmux the same way\n\
                     \x20                (what attache-host show runs)\n\n{}",
                    rail::KEYS_HELP
                );
                return;
            }
            other => {
                eprintln!("attache-tui: unknown argument {other:?} (try --help)");
                std::process::exit(2);
            }
        }
    }
    if host.is_some() && !server.is_empty() {
        eprintln!("attache-tui: --host takes its tmux server from its [[host]] block, not from -L or -S");
        std::process::exit(2);
    }
    let result = run(server, host, split, carried);
    // The screen is given back by now. A thread does not survive `exec`, so
    // a child its reaper has not waited for yet would stay a zombie of the
    // new program: give them a bounded moment (hang-up grace included).
    offmain::settle(std::time::Duration::from_secs(3));
    match result {
        Ok(Exit::Quit(Some(message))) => println!("{message}"),
        Ok(Exit::Quit(None)) => {}
        Ok(Exit::Restart(carried)) => {
            let why = restart::exec(&carried);
            eprintln!("attache-tui: {why}");
            std::process::exit(1);
        }
        Err(message) => {
            eprintln!("attache-tui: {message}");
            std::process::exit(1);
        }
    }
}

/// tmux on the host `--host` names, over ssh: the master connection made
/// first, in this terminal before it is taken over, so ssh can ask what it
/// needs to (an unknown host key, a password) the way it always does.
fn remote_tmux(name: &str, settings: &settings::Settings) -> Result<Tmux, String> {
    let host = settings.hosts.iter().find(|h| h.name == name).ok_or_else(|| {
        let known: Vec<&str> = settings.hosts.iter().map(|h| h.name.as_str()).collect();
        let problems = settings.problems.iter().map(|p| format!("\n  ~/.config/attache/config.toml {p}")).collect::<String>();
        format!("no [[host]] named {name:?} in ~/.config/attache/config.toml (there: {known:?}){problems}")
    })?;
    let ssh = remote::Ssh::for_host(host);
    if !ssh.master_alive() {
        eprintln!("attache-tui: connecting to {} …", host.name);
        let status = std::process::Command::new(remote::SSH)
            .args(ssh.master_argv()?)
            .status()
            .map_err(|e| format!("could not start ssh: {e}"))?;
        if !status.success() || !ssh.master_alive() {
            return Err(format!("could not connect to {} over ssh", host.name));
        }
    }
    let bin = remote::find_tmux(&ssh, host.tmux_path.as_deref())?;
    match install::ensure(Some(&ssh)) {
        Ok(install::Outcome::Installed { version, .. }) => eprintln!("attache-tui: installed attache-host {version} on {}", host.name),
        Ok(install::Outcome::Current(_)) => {}
        Err(why) => eprintln!("attache-tui: attache-host on {}: {why}", host.name),
    }
    Ok(Tmux { bin: bin.into(), server: host.tmux_server.clone(), ssh: Some(ssh) })
}

fn run(server: Vec<String>, host: Option<String>, split: Split, carried: Option<restart::Carried>) -> Result<Exit, String> {
    let settings = settings::load();
    let tmux = match &host {
        Some(name) => remote_tmux(name, &settings)?,
        // `-L`/`-S` on the command line, else the settings' tmux_socket.
        None if server.is_empty() => Tmux::locate(settings.local_server.clone())?,
        None => Tmux::locate(server.clone())?,
    };
    let socket = (tmux.server.first().map(String::as_str) == Some("-L")).then(|| tmux.server[1].clone());
    let server_args = tmux.server.clone();
    preflight(&tmux)?;
    // This machine's attache-host, as the Mac app and the phone would make
    // sure of it — so the TUI needs neither.
    let installed_here = install::ensure(None);
    let server_version = tmux.server_version();

    // The session to open first: the one attached most recently. A server
    // with none gets one, which is what `tmux` on its own would do.
    let first = match latest_session(&tmux) {
        Some(id) => id,
        // A named server (`-L`, `-S`) with no session is not given one.
        // `new-session` would start it, loading ~/.tmux.conf — whose
        // tmux-resurrect restores every saved session into it and starts a
        // fresh copy of every agent, some resuming the owner's real
        // conversations. Happened 2026-12-03: a test copy of this program,
        // left running on an `-L` server that was then killed, ran this
        // start again and brought six Claudes and three Antigravitys up in
        // it. A test server is made by whoever runs the test, with
        // `-f /dev/null` (AGENTS.md); this program never makes one.
        None if !server_args.is_empty() || tmux.is_remote() => {
            return Err(if tmux.is_remote() {
                "tmux on that host has no session; start one there first".into()
            } else {
                "that tmux server has no session; start one first (a test server with -f /dev/null)".into()
            });
        }
        None => {
            tmux.run(&["new-session", "-d"])?;
            tmux.run(&["display-message", "-p", "#{session_id}"])?.trim().to_string()
        }
    };
    if !tmux::is_id(&first, '$') {
        return Err(format!("tmux gave an unexpected session id {first:?}"));
    }

    // Everything that asks tmux or ssh before the screen is taken over:
    // stuck here it is a terminal still showing what it said, and Ctrl-C
    // still ends it (Frank's review, 2026-12-06).
    // Usage is the account's, not a host's: always read on this machine.
    let front_name = host.clone().unwrap_or_else(|| "local".into());
    let usage_cli = host::locate_cli().map(|path| host::Cli { path, socket: None, ssh: None, host: "local".into() });
    let cli = match &tmux.ssh {
        None => host::locate_cli().map(|path| host::Cli { path, socket, ssh: None, host: front_name.clone() }),
        Some(ssh) => ssh.script(&format!("[ -x {} ]", remote::quote(host::REMOTE_PATH))).ok().map(|_| host::Cli {
            path: host::REMOTE_PATH.into(),
            socket,
            ssh: Some(ssh.clone()),
            host: front_name.clone(),
        }),
    };
    // A test server (`-L`, `-S`) is shown alone: the hosts of the settings
    // file are real machines.
    // Split in two, each half shows one host: the pair is found through
    // that host's tmux server.
    let others = if split == Split::Whole && (server.is_empty() || host.is_some()) {
        hosts::other_hosts(&front_name, &settings)
    } else {
        Vec::new()
    };
    terminal::enable_raw_mode().map_err(|e| e.to_string())?;
    let outer = outer::probe();
    // Autowrap off for as long as this program draws. With it on, a
    // character that does not fit in the last column goes onto the next
    // row's first cells — a wide one there always does, and so does a row
    // the outer terminal measures wider than we do — where the rail's
    // first column is: the frame believes those cells blank and never
    // writes them again, so stray characters piled up down the rail's
    // left edge (reported 2026-12-04 in Ghostty, and before in another
    // terminal). With it off, the overflow lands on the last cell instead.
    let _ = execute!(std::io::stdout(), terminal::EnterAlternateScreen, terminal::DisableLineWrap);
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(std::io::stdout(), terminal::EnableLineWrap);
        ratatui::restore();
        hook(info);
    }));
    let backend = ratatui::backend::CrosstermBackend::new(std::io::stdout());
    let mut screen = ratatui::Terminal::new(backend).map_err(|e| e.to_string())?;
    let _ = execute!(std::io::stdout(), EnableMouseCapture, EnableBracketedPaste, EnableFocusChange);
    // The kitty keyboard protocol's first level: modified keys that a legacy
    // terminal sends as plain bytes (Shift+Enter is CR) or in a form crossterm
    // cannot read (`ESC[27;2;13~`, which it drops — Shift+Enter did nothing
    // at all) come as CSI u. A terminal without the protocol ignores the
    // request and stays legacy.
    let _ = execute!(std::io::stdout(), PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES));
    let _ = execute!(std::io::stdout(), terminal::SetTitle("Attaché"));

    let (tx, rx) = mpsc::channel();
    // Dropped when `run` returns: gone on a quit, made again by the new
    // process on a restart.
    let _restartable = restart::install(tx.clone());
    let _summonable = summon::install(tx.clone());
    ending::install(tx.clone());
    let input_tx = tx.clone();
    // Until when (ms since the epoch) a colour reply is expected: set by the
    // main thread when it asks, on focus gained.
    let colour_query = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let expected = colour_query.clone();
    std::thread::spawn(move || {
        let mut replies = outer::Replies::default();
        loop {
            // While keys are held as a possible reply, a pause gives them
            // back: a terminal's reply comes in one read, a person's Alt+_
            // alone does not continue (`Replies::flush`).
            let wait = if replies.holding() { std::time::Duration::from_millis(50) } else { std::time::Duration::from_secs(3600) };
            let out = match cevent::poll(wait) {
                Ok(true) => match cevent::read() {
                    Ok(event) => {
                        let expecting = expected.load(std::sync::atomic::Ordering::Relaxed) > now_ms();
                        replies.feed(event, expecting)
                    }
                    Err(_) => return,
                },
                Ok(false) => replies.flush(),
                Err(_) => return,
            };
            for reply in out {
                let sent = match reply {
                    outer::Reply::Pass(event) => input_tx.send(AppEvent::Input(event)),
                    outer::Reply::Colour(which, rgb) => input_tx.send(AppEvent::OuterColour(which, rgb)),
                };
                if sent.is_err() {
                    return;
                }
            }
        }
    });

    let size = terminal::size().unwrap_or((80, 24));
    let cell_px = terminal::window_size()
        .ok()
        .filter(|w| w.columns > 0 && w.rows > 0)
        .map(|w| (w.width / w.columns, w.height / w.rows))
        .filter(|(w, h)| *w > 0 && *h > 0)
        // Over some connections the window size carries no pixels; the
        // terminal's own answer to `CSI 16 t` then says how big a cell is.
        .or(outer.cell_px)
        .unwrap_or((0, 0));
    let side_width = (size.0 * 2 / 5).max(40);
    let content = compute_layout(size, true, 30, false, side_width).content;
    if outer.answered_colours {
        let bg = outer.background;
        overlay::set_ground(if outer.truecolor { Color::Rgb(bg.r, bg.g, bg.b) } else { Color::Indexed(embed::nearest_256(bg)) });
    }
    // The rail alone attaches no client: an invisible one would still count
    // in tmux's window sizing. A `sleep` stands in, so everything that
    // expects a terminal there has one; nothing is drawn from it.
    let embedded = match split {
        Split::Rail => Embedded::spawn_program(
            "/bin/sleep".into(),
            vec!["2147483647".into()],
            None,
            content.width,
            content.height,
            cell_px,
            1,
            tx.clone(),
        ),
        _ => Embedded::spawn(&tmux, &first, content.width, content.height, cell_px, 1, tx.clone()),
    }
    .map_err(|e| format!("could not start tmux attach: {e}"))?;

    let remote_host = host.as_ref().and_then(|name| settings.hosts.iter().find(|h| &h.name == name).cloned());
    let mut order = vec![front_name.clone()];
    order.extend(others.iter().map(|h| h.name.clone()));
    // This machine first, then the [[host]] blocks as written.
    order.sort_by_key(|n| if n == "local" { 0 } else { 1 + settings.hosts.iter().position(|h| &h.name == n).unwrap_or(0) });
    let mut front = HostState::new(front_name.clone(), remote_host, tmux);
    front.set_version(server_version.as_deref());
    front.first_session = Some(first.clone());
    front.last_session = Some(first);
    front.cli = cli;
    let mut app = App {
        h: front,
        others,
        order,
        front: front_name,
        row_hosts: Vec::new(),
        rail_rows: ratatui::buffer::Buffer::empty(Rect::default()),
        overlay_host: None,
        pending_front: None,
        restore_front: None,
        signin: None,
        events: tx.clone(),
        colour_query,
        outer,
        embedded,
        next_generation: 1,
        usage_child: None,
        refresher: aiusage::Refresher::new(),
        desktop: None,
        rail_pictures: Default::default(),
        snapshot_buf: None,
        icon_colours: Default::default(),
        usage: host::Usage::default(),
        show_rail: split != Split::Content,
        rail_width: 34,
        side_open: false,
        side_width,
        side: sidebar::Sidebar::with_tools(settings.tools.clone()),
        github: github::GitHub::default(),
        chat: chat::Chat::default(),
        dash: dashboard::Dash::default(),
        grid: None,
        held: None,
        focus: Focus::Tmux,
        rail_scroll: 0,
        rail_git: settings.rail_git,
        rail_agent_text: settings.rail_agent_text,
        resume_after_restart: settings.resume_after_restart,
        rail_tick_armed: false,
        overlay: None,
        drag: Drag::None,
        hover: None,
        last_click: None,
        prefix_pending: false,
        rows: Vec::new(),
        passthrough: Vec::new(),
        cursor_style: None,
        size,
        cell_px,
        // A block that could not be used is said, not skipped quietly.
        status: settings.problems.first().map(|p| (format!("~/.config/attache/config.toml {p}"), true)).or(match &installed_here {
            Ok(install::Outcome::Installed { version, .. }) => Some((format!("Installed attache-host {version}"), false)),
            Ok(install::Outcome::Current(_)) => None,
            Err(why) => Some((format!("attache-host: {why}"), true)),
        }),
        quit: None,
        restart: false,
        tooltip_shown: false,
        tip_was: false,
        split,
        parked_exited: false,
        paired: None,
    };
    // macOS only: the keychain the phone cannot reach is the Mac's, and
    // there a `connect` to a listener that is not accepting is refused at
    // once rather than waited on (Frank measured it, 2026-12-06), which is
    // what lets `try_start` run on the main thread.
    if cfg!(target_os = "macos") && app.refresher.off().is_none() {
        app.desktop = desktop::Server::for_this_machine();
        app.listen_for_desktop_calls();
    }
    if let Some(cli) = usage_cli.filter(|_| split != Split::Content) {
        app.usage_child = cli.watch_usage(app.events.clone());
        let events = app.events.clone();
        app.refresher.start(&events);
    }
    if let Some(cli) = app.h.cli.clone() {
        cli.run(vec!["tags".into()], host::Request::Tags, app.events.clone());
        cli.run(vec!["projects".into()], host::Request::Projects, app.events.clone());
        cli.run(vec!["restore".into()], host::Request::Restore, app.events.clone());
        app.reload_icons();
        app.start_agents();
    }
    let front_now = app.front.clone();
    for name in app.host_names().into_iter().filter(|n| *n != front_now) {
        let remote = app.host_ref(&name).is_some_and(|h| h.config.is_some());
        if remote {
            app.connect_in_background(&name);
        } else {
            app.with_host(&name, |a| a.start_reading());
        }
    }
    app.load_badges();
    app.load_dash_marks();
    // The rail alone has no `tmux attach` whose first frame would start its
    // control client (`on_term`). That ordering only keeps a control client
    // from being the first in a session; this one reports the real colours
    // (`refresh-client -r`), as the Mac app's do.
    if split == Split::Rail {
        app.start_control();
    }

    if let Some(label) = settings.local_label.clone() {
        app.with_host("local", |a| a.h.label = Some(label));
    }
    if let Some(mut c) = carried {
        for name in app.host_names() {
            // "" is a build from before hosts: its sets were the front's.
            let mine = |map: &mut HashMap<String, HashSet<String>>| {
                map.remove(&name).or_else(|| (name == front_now).then(|| map.remove("")).flatten()).unwrap_or_default()
            };
            let (hidden, collapsed, terminal) = (mine(&mut c.hidden), mine(&mut c.collapsed), mine(&mut c.terminal));
            let filter = c.tag_filter.remove(&name).unwrap_or_default();
            let order = c.order.remove(&name).unwrap_or_default();
            let folded = c.folded.contains(&name);
            app.with_host(&name, |a| {
                a.h.folded = folded;
                a.h.tag_filter = filter;
                a.h.order = order;
                a.h.hidden = hidden;
                a.h.collapsed = collapsed;
                a.h.chat.terminal = terminal;
            });
        }
        if let Some((view, which)) = c.grid.take().filter(|_| c.front.as_ref().is_none_or(|f| *f == app.front)) {
            app.grid = Some(grid::Grid::new(which, view));
        }
        app.show_rail = c.show_rail.unwrap_or(app.show_rail);
        app.rail_width = c.rail_width.unwrap_or(app.rail_width);
        if let Some(look) = c.rail_look {
            rail::look::set_rail_look(look);
        }
        // Back to the host the person was on: at once for this machine,
        // once its connection is made for another.
        if let Some(front) = c.front.filter(|f| *f != app.front) {
            let ready = app.host_ref(&front).filter(|h| h.link == hosts::Link::Up).and_then(|h| h.first_session.clone());
            match ready {
                Some(session) => app.switch_front(&front, &session, None),
                None => app.restore_front = Some(front),
            }
        }
    }

    // The first `tmux attach` was sized from a guessed rail width (30),
    // before the app's own (34, or the one a restart carried) was known.
    // Left alone, tmux kept drawing that many columns wider than the
    // content half until the terminal was resized: its right edge out of
    // sight, and a split window's chat pages never lined up with tmux's
    // panes, so they fell back to one page with tabs and Restore seemed to
    // do nothing (the owner, 2026-12-12, after two restarts).
    app.relayout();
    let result = app.event_loop(&mut screen, rx);
    let carry = app.restart.then(|| {
        let mut c = restart::Carried {
            front: Some(app.front.clone()),
            show_rail: Some(app.show_rail),
            rail_width: Some(app.rail_width),
            rail_look: Some(rail::look::rail_look()),
            grid: app.grid.as_ref().map(|g| (g.view, g.which.clone())),
            ..Default::default()
        };
        for name in app.host_names() {
            app.with_host(&name, |a| {
                if a.h.folded {
                    c.folded.insert(name.clone());
                }
                c.hidden.insert(name.clone(), std::mem::take(&mut a.h.hidden));
                c.collapsed.insert(name.clone(), std::mem::take(&mut a.h.collapsed));
                c.tag_filter.insert(name.clone(), std::mem::take(&mut a.h.tag_filter));
                c.order.insert(name.clone(), std::mem::take(&mut a.h.order));
                c.terminal.insert(name.clone(), std::mem::take(&mut a.h.chat.terminal));
            });
        }
        c
    });

    drop(app.h.control.take());
    app.side.end_all();
    let mut out = Vec::new();
    app.chat.images.clear(&mut out);
    let _ = std::io::stdout().write_all(&out);
    app.chat = chat::Chat::default();
    if let Some(child) = app.usage_child.take() {
        offmain::reap(child);
    }
    let _ = execute!(
        std::io::stdout(),
        PopKeyboardEnhancementFlags,
        DisableMouseCapture,
        DisableBracketedPaste,
        DisableFocusChange,
        cursor::SetCursorStyle::DefaultUserShape,
        terminal::EnableLineWrap
    );
    ratatui::restore();
    // The master ends with a quit; a restart keeps it, so the new process
    // does not authenticate again. Its clients are killed first.
    if carry.is_none() {
        let mut masters: Vec<remote::Ssh> = app.h.tmux.ssh.iter().cloned().collect();
        masters.extend(app.others.iter().filter_map(|h| h.tmux.ssh.clone()));
        drop(app.h.control.take());
        app.h.chat = chat::HostChat::default();
        for h in app.others.iter_mut() {
            drop(h.control.take());
            h.chat = chat::HostChat::default();
        }
        for ssh in masters {
            ssh.master_exit();
        }
    }
    // `app` is dropped on the way out, and with it every child: the `tmux
    // attach` pty is hung up, the control client and the attache-host streams
    // are killed. Each is reaped on a thread; `main` settles them before it
    // returns or execs the new binary.
    result.map(|message| match carry {
        Some(c) => Exit::Restart(c),
        None => Exit::Quit(message),
    })
}

/// The refusals, each of which would otherwise fail later and quietly.
fn preflight(tmux: &Tmux) -> Result<(), String> {
    if tmux.is_remote() {
        unsafe {
            std::env::remove_var("TMUX");
            std::env::remove_var("TMUX_PANE");
        }
        return version_check(tmux);
    }
    // Inside a pane of the very server it would show, attache would attach
    // to itself and draw an endless tunnel. Inside a different server it
    // works, so that is allowed — but it is not how this is meant to run.
    if let Ok(inside) = std::env::var("TMUX") {
        let inside_socket = inside.split(',').next().unwrap_or("").to_string();
        if let Some(target) = tmux.server_socket() {
            let same = std::fs::canonicalize(&inside_socket).ok() == std::fs::canonicalize(&target).ok();
            if same {
                return Err("this terminal is a pane of the tmux server attache would show.\n\
                     Run attache directly in Terminal, Ghostty or iTerm2, not inside tmux."
                    .into());
            }
        }
        // The children must not think they are nested in that other server.
        unsafe {
            std::env::remove_var("TMUX");
            std::env::remove_var("TMUX_PANE");
        }
    }
    version_check(tmux)
}

/// The session attached most recently, if the server has any.
pub fn latest_session(tmux: &Tmux) -> Option<String> {
    let listed = tmux.run(&["list-sessions", "-F", "#{session_last_attached} #{session_id}"]).unwrap_or_default();
    listed
        .lines()
        .filter_map(|l| {
            let (last, id) = l.split_once(' ')?;
            Some((last.parse::<u64>().unwrap_or(0), id.to_string()))
        })
        .max_by_key(|(last, _)| *last)
        .map(|(_, id)| id)
        .filter(|id| tmux::is_id(id, '$'))
}

pub fn version_check(tmux: &Tmux) -> Result<(), String> {
    // A client of one version talking to a server of another can hang
    // silently or make the server exit (measured, AGENTS.md); tmux's own word
    // is to restart it after upgrading.
    if let (Some(binary), Some(server)) = (tmux.binary_version(), tmux.server_version()) {
        if binary != server {
            return Err(format!(
                "the tmux server running is {server} but the tmux binary is {binary}.\n\
                 tmux has to be restarted after an upgrade (that ends every session in it); \
                 attache will not connect until the two agree."
            ));
        }
    }
    Ok(())
}

/// Rail, separator, tmux, separator, tool — left to right, each optional
/// but tmux, which always keeps at least 24 columns once a tool is open.
fn compute_layout(size: (u16, u16), show_rail: bool, rail_width: u16, side_open: bool, side_width: u16) -> Layout {
    let (w, h) = size;
    let h = h.max(1);
    let rail_w = if show_rail && w >= 50 { rail_width.clamp(18, w / 2) } else { 0 };
    let rail = (rail_w > 0).then_some(Rect { x: 0, y: 0, width: rail_w, height: h });
    let content_x = if rail_w > 0 { rail_w + 1 } else { 0 };
    let room = w.saturating_sub(content_x);
    let side_w = if side_open && room >= 50 { side_width.clamp(24, room - 24) } else { 0 };
    let content_w = if side_w > 0 { room - side_w - 1 } else { room };
    let content = Rect { x: content_x, y: 0, width: content_w.max(1), height: h };
    let side = (side_w > 0).then_some(Rect { x: content.right() + 1, y: 0, width: side_w, height: h });
    Layout { rail, content, side, stage: None }
}

impl App {
    fn take_generation(&mut self) -> u64 {
        self.next_generation += 1;
        self.next_generation
    }

    pub fn layout(&self) -> Layout {
        if self.split == Split::Rail {
            // The rail is the whole screen; the content rect sits just past
            // its right edge, where nothing draws and no click lands.
            let (w, h) = (self.size.0.max(1), self.size.1.max(1));
            return Layout {
                rail: Some(Rect { x: 0, y: 0, width: w, height: h }),
                content: Rect { x: w, y: 0, width: 1, height: h },
                side: None,
                stage: None,
            };
        }
        let mut layout = compute_layout(self.size, self.show_rail, self.rail_width, self.side_open, self.side_width);
        if let Some(stage) = self.cards_up().then(|| grid::stage(layout.content)).flatten() {
            layout.content = stage.page;
            layout.stage = Some(stage);
        }
        layout
    }

    /// Everything between the rail and the tool, whatever a grid makes of it.
    pub fn content_half(&self) -> Rect {
        compute_layout(self.size, self.show_rail, self.rail_width, self.side_open, self.side_width).content
    }

    fn event_loop(&mut self, screen: &mut Screen, rx: Receiver<AppEvent>) -> Result<Option<String>, String> {
        self.draw(screen);
        while let Ok(event) = rx.recv() {
            self.handle(event);
            // Everything already queued is folded into one frame: a burst of
            // output is many wakeups and one redraw.
            while let Ok(event) = rx.try_recv() {
                self.handle(event);
            }
            if let Some(reason) = self.quit.take() {
                return Ok(Some(reason).filter(|r| !r.is_empty()));
            }
            self.flush_all();
            self.draw(screen);
            // A running turn's clock moves each second. Only while one is
            // drawn, and one wake at a time: a thread that sleeps a second
            // and says so — no process is started, and nothing runs once
            // the clock is off the screen.
            if self.chat.tick && !self.chat.tick_armed {
                self.chat.tick_armed = true;
                let events = self.events.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                    let _ = events.send(AppEvent::Tick);
                });
            }
            // The model card's bars glide, and pulse while a switch is under
            // way: the same sleeping thread, 25 wakes a second, and only
            // while a frame has something mid-movement.
            if self.chat.moving && !self.chat.moving_armed {
                self.chat.moving_armed = true;
                let events = self.events.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(40));
                    let _ = events.send(AppEvent::Moving);
                });
            }
            // The rail's ages count minutes: one wake every half minute while
            // any is shown, by the same kind of sleeping thread — no process.
            if self.rail_shows_ages() && !self.rail_tick_armed {
                self.rail_tick_armed = true;
                let events = self.events.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(30));
                    let _ = events.send(AppEvent::RailTick);
                });
            }
            self.arm_dashboard_tick();
            let wanted = std::mem::take(&mut self.chat.wanted);
            if !wanted.is_empty() {
                self.want_values(wanted);
            }
            let pictures = std::mem::take(&mut self.chat.want_images);
            if !pictures.is_empty() {
                let cli = self.h.cli.clone();
                self.chat.images.want(pictures, cli.as_ref(), &self.events);
            }
        }
        Ok(None)
    }

    fn handle(&mut self, event: AppEvent) {
        match event {
            AppEvent::Input(event) => self.on_input(event),
            AppEvent::OuterColour(which, rgb) => self.outer_colour(which, rgb),
            AppEvent::Term(generation, event) => {
                if generation == self.embedded.generation {
                    self.on_term(Focus::Tmux, event);
                } else if self.side.term.as_ref().is_some_and(|t| t.generation == generation) {
                    self.on_term(Focus::Side, event);
                } else if self.parked_term_event(generation, &event) {
                } else if self.signin.as_ref().is_some_and(|(_, parked)| parked.generation == generation)
                    && matches!(event, TermEvent::ChildExit(_) | TermEvent::Exit)
                {
                    // The terminal set aside while ssh signs in ended: dealt
                    // with once it is back (`finish_signin`).
                    self.parked_exited = true;
                }
            }
            AppEvent::Control(generation, event) => {
                if let Some(name) = self.host_names().into_iter().find(|n| {
                    self.host_ref(n).and_then(|h| h.control.as_ref()).is_some_and(|c| c.generation == generation)
                }) {
                    self.with_host(&name, |app| app.on_control(event));
                }
            }
            AppEvent::Cli(host, request, result) => {
                self.with_host(&host, |app| app.on_cli(request, result));
            }
            AppEvent::HostReady(name, result) => self.host_ready(&name, result),
            AppEvent::Usage(line) => self.usage.apply(&line),
            AppEvent::Tick => self.chat.tick_armed = false,
            AppEvent::Moving => self.chat.moving_armed = false,
            AppEvent::RailTick => self.rail_tick_armed = false,
            AppEvent::Then(then) => then(self),
            AppEvent::AiUsage(event) => {
                let events = self.events.clone();
                self.refresher.on_event(event, &events);
            }
            AppEvent::Stream(id, line) => {
                if let Some(name) =
                    self.host_names().into_iter().find(|n| self.host_ref(n).is_some_and(|h| h.chat.streams.contains_key(&id)))
                {
                    self.with_host(&name, |app| app.on_stream(id, line));
                }
            }
            AppEvent::Later(host, what) => {
                self.with_host(&host, |app| app.on_later(what));
            }
            AppEvent::Image(key, result) => {
                let icon = key.starts_with(rail::ICON_PREFIX) && result.is_ok();
                self.chat.images.arrived(key.clone(), result);
                if icon {
                    self.icon_arrived(&key);
                }
            }
            AppEvent::Restart => {
                self.restart = true;
                self.quit = Some(String::new());
            }
            AppEvent::Ended => self.quit = Some(String::new()),
            AppEvent::Summon(Some((session, window))) => self.show_asked(&session, &window),
            AppEvent::Summon(None) => {
                if !self.dash.open || self.refresher.focused() {
                    self.toggle_dashboard();
                }
            }
        }
    }

    // MARK: the embedded terminals

    fn term_mut(&mut self, which: Focus) -> Option<&mut Embedded> {
        match which {
            Focus::Tmux => Some(&mut self.embedded),
            Focus::Side => self.side.term.as_mut(),
        }
    }

    fn on_term(&mut self, which: Focus, event: TermEvent) {
        match event {
            TermEvent::Wakeup => {
                if let Some(t) = self.term_mut(which) {
                    t.wake_pending.store(false, std::sync::atomic::Ordering::Release);
                }
                // The control client is attached only once `tmux attach` has
                // drawn, so in the session it opens on, this program's
                // terminal is the first client: tmux answers a pane's
                // background-colour question from the first client, and a
                // control client counts as black (AGENTS.md).
                if which == Focus::Tmux && self.h.control.is_none() && self.h.first_session.is_some() {
                    self.start_control();
                }
            }
            TermEvent::PtyWrite(text) => {
                if let Some(t) = self.term_mut(which) {
                    t.write(text.into_bytes());
                }
            }
            TermEvent::ColorRequest(index, format) => {
                // Only colours the outer terminal actually told us. A made-up
                // answer is worse than none: a dark terminal that ignores
                // OSC 11 would have every pane told "light".
                let rgb = match index {
                    256 | 258 if self.outer.answered_colours => self.outer.foreground,
                    257 if self.outer.answered_colours => self.outer.background,
                    0..=255 if self.outer.answered_colours => embed::xterm_palette(index),
                    _ => return,
                };
                if let Some(t) = self.term_mut(which) {
                    t.write(format(rgb).into_bytes());
                }
            }
            TermEvent::TextAreaSizeRequest(format) => {
                let cell = self.cell_px;
                if let Some(t) = self.term_mut(which) {
                    let size = alacritty_terminal::event::WindowSize {
                        num_cols: t.cols,
                        num_lines: t.lines,
                        cell_width: cell.0,
                        cell_height: cell.1,
                    };
                    t.write(format(size).into_bytes());
                }
            }
            TermEvent::ClipboardStore(_, text) => self.copy_to_clipboard(&text),
            TermEvent::Bell => self.passthrough.push(0x07),
            TermEvent::Title(title) if which == Focus::Tmux => {
                let clean: String = title.chars().filter(|c| !c.is_control()).collect();
                let _ = execute!(std::io::stdout(), terminal::SetTitle(format!("Attaché · {clean}")));
            }
            TermEvent::ChildExit(_) | TermEvent::Exit => match which {
                Focus::Tmux => self.on_attach_exit(),
                Focus::Side => self.on_side_exit(),
            },
            _ => {}
        }
    }

    /// `tmux attach` ended: the user detached, the session was destroyed, or
    /// the server went away. Only the second has somewhere else to go.
    fn on_attach_exit(&mut self) {
        if self.quit.is_some() {
            return;
        }
        // It was ssh signing in, not `tmux attach`, that ended.
        if self.signin.is_some() {
            return self.finish_signin();
        }
        // Which sessions are left is asked on a thread — over ssh it is the
        // network — and only acted on if nothing replaced this terminal
        // or moved the front meanwhile.
        let tmux = self.h.tmux.clone();
        let (generation, front) = (self.embedded.generation, self.front.clone());
        self.off_main(
            move || {
                tmux.run(&["list-sessions", "-F", "#{session_id}"])
                    .unwrap_or_default()
                    .lines()
                    .map(str::to_string)
                    .collect::<Vec<String>>()
            },
            move |app, alive| {
                if app.status.as_ref().is_some_and(|(s, _)| s.starts_with("tmux ended; asking ")) {
                    app.status = None;
                }
                if app.front != front || app.quit.is_some() {
                    return;
                }
                if app.embedded.generation == generation {
                    app.after_attach_exit(alive);
                } else if app.signin.as_ref().is_some_and(|(_, parked)| parked.generation == generation) {
                    // Set aside for a sign-in meanwhile: asked again once
                    // it is back.
                    app.parked_exited = true;
                }
            },
        );
        if self.h.tmux.is_remote() {
            self.status = Some((format!("tmux ended; asking {} which sessions are left…", self.h.name), false));
        }
    }

    /// Runs `work` on a thread of its own and `then` with its answer on the
    /// main thread, which waits on nothing (`offmain.rs`).
    pub fn off_main<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
        then: impl FnOnce(&mut App, T) + Send + 'static,
    ) {
        let events = self.events.clone();
        std::thread::spawn(move || {
            let answer = work();
            let _ = events.send(AppEvent::Then(Box::new(move |app: &mut App| then(app, answer))));
        });
    }

    fn after_attach_exit(&mut self, alive: Vec<String>) {
        let current = self.current_session().or_else(|| self.h.last_session.clone());
        let session_gone = current.as_ref().is_some_and(|c| !alive.contains(c));
        match alive.first() {
            Some(next) if session_gone && tmux::is_id(next, '$') => {
                let content = self.layout().content;
                let generation = self.take_generation();
                match Embedded::spawn(&self.h.tmux, next, content.width, content.height, self.cell_px, generation, self.events.clone()) {
                    Ok(embedded) => {
                        self.embedded = embedded;
                        self.h.last_session = Some(next.clone());
                        self.cursor_style = None;
                        self.h.refresh_wanted = true;
                    }
                    Err(e) => self.quit = Some(format!("could not reattach: {e}")),
                }
            }
            _ if alive.is_empty() => {
                if self.h.config.is_some() {
                    self.h.link = hosts::Link::Down("the connection ended".into());
                }
                if !self.front_elsewhere() {
                    self.quit = Some("[the tmux server has no sessions left]".into());
                }
            }
            _ => self.quit = Some("[detached]".into()),
        }
    }

    pub fn copy_to_clipboard(&mut self, text: &str) {
        // OSC 52 reaches the clipboard of whatever machine the outer
        // terminal is on, over ssh too. Terminal.app ignores it, so there, and
        // only when this machine is that machine, pbcopy does it instead.
        self.passthrough.extend_from_slice(format!("\x1b]52;c;{}\x07", outer::base64(text.as_bytes())).as_bytes());
        if self.outer.apple_terminal && std::env::var_os("SSH_CONNECTION").is_none() {
            if let Ok(mut child) =
                std::process::Command::new("/usr/bin/pbcopy").stdin(std::process::Stdio::piped()).spawn()
            {
                // Written and waited for on a thread: the main thread waits
                // on nothing (`offmain.rs`).
                let stdin = child.stdin.take();
                let text = text.to_string();
                std::thread::spawn(move || {
                    if let Some(mut stdin) = stdin {
                        let _ = stdin.write_all(text.as_bytes());
                    }
                    let _ = child.wait();
                });
            }
        }
    }

    // MARK: the control client

    fn start_control(&mut self) {
        let session = self
            .current_session()
            .or_else(|| self.h.first_session.clone())
            .or_else(|| self.h.sessions.first().map(|s| s.id.clone()));
        let Some(session) = session.filter(|s| tmux::is_id(s, '$')) else { return };
        let generation = self.take_generation();
        match Control::start(&self.h.tmux, &session, generation, self.h.decode_octal, self.events.clone()) {
            Ok(mut control) => {
                self.h.control_started = Some(Instant::now());
                if self.h.subscriptions {
                    // Tags and names arrive in the `cards` and `tags` lines of
                    // the host's `agents --watch` (chat/mod.rs), not here.
                    // The rail alone hears when its content half (re)starts.
                    if self.split == Split::Rail {
                        control.send("refresh-client -B 'attache_tui_content::#{@attache_tui_content}'", Tag::Ignore);
                    }
                }
                self.h.control = Some(control);
                self.h.reported_panes.clear();
                self.h.refresh_wanted = true;
                self.grid_control_restarted();
            }
            Err(e) => self.status = Some((format!("no control client: {e}"), true)),
        }
    }

    fn on_control(&mut self, event: ControlEvent) {
        match event {
            ControlEvent::Reply { ok, lines } => {
                let Some(control) = self.h.control.as_mut() else { return };
                let tag = control.take_tag();
                if !ok {
                    if matches!(tag, Tag::Ignore | Tag::NewSession | Tag::NewWindow { .. }) {
                        self.status = lines.first().map(|l| (l.clone(), true));
                    }
                    return;
                }
                match tag {
                    Tag::Sessions => self.h.sessions = model::parse_sessions(&lines),
                    Tag::Windows => {
                        self.h.windows = model::parse_windows(&lines);
                        self.h.cards.apply_windows(&mut self.h.windows);
                    }
                    Tag::Titles => {
                        self.h.pane_titles = model::parse_titles(&lines);
                        self.h.cards.apply_titles(&mut self.h.pane_titles);
                    }
                    Tag::Clients => {
                        self.h.clients = model::parse_clients(&lines);
                        self.pair_from_clients(&lines);
                        if let Some(session) = self.current_session() {
                            self.h.last_session = Some(session);
                        }
                        // The last of the three lists has landed.
                        self.after_lists_changed();
                    }
                    Tag::Panes => self.report_pane_colours(&lines),
                    Tag::Screen(pane) => self.captured(pane, lines),
                    Tag::NewWindow { tags } => {
                        // Made to be used now: by itself, not on a tile.
                        if self.grid_up() {
                            self.grid_enlarge();
                        }
                        // The window new-window just made carries the tags
                        // the rail was showing, on attache-host's cards.
                        if let Some(id) = lines.first().map(|l| l.trim().to_string()).filter(|id| tmux::is_id(id, '@')) {
                            self.set_window_tags(&id, tags);
                        }
                    }
                    Tag::NewSession => {
                        if let Some(id) = lines.first().map(|l| l.trim().to_string()).filter(|id| tmux::is_id(id, '$')) {
                            self.select(&id, None);
                        }
                    }
                    Tag::Ignore => {}
                }
            }
            ControlEvent::Notify(line) => {
                if self.on_activity(&line) {
                    return;
                }
                let mut words = line.split(' ');
                let kind = words.next().unwrap_or("");
                match (kind, words.next()) {
                    _ => {}
                }
                // Anything that can change a list is answered by reading the
                // lists again — through this client, so it costs no process.
                if !matches!(kind, "%output" | "%extended-output" | "%pause" | "%continue" | "%exit") {
                    self.h.refresh_wanted = true;
                }
            }
            ControlEvent::Exit => {
                // Its session was destroyed, most likely; attach a new one.
                // One that ended at once is a connection that does not
                // work — starting it again would start a process after
                // process — so that host is marked down until asked again.
                let settled = hosts::settled(self.h.control_started);
                self.h.control = None;
                self.h.first_session = None;
                if settled {
                    self.start_control();
                } else {
                    self.h.link = hosts::Link::Down("the tmux control client ended at once".into());
                }
            }
        }
    }

    /// Read the lists again, unless a read is already on its way — in which
    /// case the change will be in it or will ask again once it lands.
    fn flush_refresh(&mut self) {
        if !self.h.refresh_wanted {
            return;
        }
        let Some(control) = self.h.control.as_mut() else { return };
        if control.in_flight(Tag::Windows) {
            return;
        }
        self.h.refresh_wanted = false;
        control.send(&format!("list-sessions -F '{}'", model::SESSIONS_FORMAT), Tag::Sessions);
        control.send(&format!("list-windows -a -F '{}'", model::WINDOWS_FORMAT), Tag::Windows);
        control.send(&format!("list-panes -a -F '{}'", model::TITLES_FORMAT), Tag::Titles);
        control.send(&format!("list-clients -F '{}'", model::CLIENTS_FORMAT), Tag::Clients);
        if self.h.report_colours {
            control.send("list-panes -s -F '#{pane_id}'", Tag::Panes);
        }
    }

    /// Tell tmux the outer terminal's colours for every pane of the control
    /// client's session, which is the one session where that client could be
    /// the first and answer "black". A report outranks every client.
    fn report_pane_colours(&mut self, lines: &[String]) {
        if !self.outer.answered_colours {
            return;
        }
        let Some(control) = self.h.control.as_mut() else { return };
        let hex = |c: alacritty_terminal::vte::ansi::Rgb| {
            format!("rgb:{0:02x}{0:02x}/{1:02x}{1:02x}/{2:02x}{2:02x}", c.r, c.g, c.b)
        };
        for pane in lines.iter().map(|l| l.trim()) {
            if !tmux::is_id(pane, '%') || !self.h.reported_panes.insert(pane.to_string()) {
                continue;
            }
            for (code, rgb) in [(10, self.outer.foreground), (11, self.outer.background)] {
                // Double quotes: tmux turns \033 into ESC only inside them.
                control.send(&format!("refresh-client -r \"{pane}:\\033]{code};{}\\033\\\\\"", hex(rgb)), Tag::Ignore);
            }
        }
    }

    /// Whether this frame's pictures are left off the screen. A menu, a
    /// dialog or the key panel covers the pictures under it when boxes have
    /// a ground (kitty pictures sit below it); without one, and always in
    /// iTerm2, where pictures are in the cells, the pictures are hidden
    /// while it is open.
    pub fn pictures_hidden(&self) -> bool {
        let covered = self.overlay.is_some() || self.prefix_pending;
        covered && (self.outer.graphics == outer::Graphics::Iterm || !overlay::has_ground())
    }

    /// The selected row's colours: the outer terminal's own, swapped.
    pub fn highlight(&self) -> overlay::Highlight {
        if !self.outer.answered_colours {
            return overlay::Highlight(None);
        }
        let c = |rgb: alacritty_terminal::vte::ansi::Rgb| {
            if self.outer.truecolor { Color::Rgb(rgb.r, rgb.g, rgb.b) } else { Color::Indexed(embed::nearest_256(rgb)) }
        };
        overlay::Highlight(Some((c(self.outer.background), c(self.outer.foreground))))
    }

    /// Whether a window's folder can be worked in: on this machine, one
    /// that exists; on a remote host, any absolute path tmux gave (its disk
    /// is not this one's to look at).
    pub fn is_folder(&self, path: &str) -> bool {
        if self.h.tmux.is_remote() { path.starts_with('/') } else { std::path::Path::new(path).is_dir() }
    }

    /// The project icons, with the pictures' bytes when they are on another
    /// machine.
    pub fn reload_icons(&mut self) {
        let mut args = vec!["icons".to_string()];
        if self.h.tmux.is_remote() {
            args.push("--data".into());
        }
        if let Some(cli) = self.h.cli.clone() {
            cli.run(args, host::Request::Icons, self.events.clone());
        }
    }

    pub fn command(&mut self, command: String) {
        if let Some(control) = self.h.control.as_mut() {
            control.send(&command, Tag::Ignore);
        }
    }

    // MARK: what is current

    /// `Split`: the content half says which client is its own, the rail
    /// reads it. The option is global, so every client line carries it.
    fn pair_from_clients(&mut self, lines: &[String]) {
        match self.split {
            Split::Whole => {}
            Split::Rail => {
                self.paired = lines.first().and_then(|l| l.split(model::SEP).nth(3)).and_then(|p| p.trim().parse().ok());
            }
            Split::Content => {
                let pid = self.embedded.client_pid();
                if self.paired != Some(pid) && self.h.clients.iter().any(|c| c.pid == pid) {
                    self.paired = Some(pid);
                    self.command(format!("set-option -g @attache_tui_content {pid}"));
                }
            }
        }
    }

    pub fn own_client(&self) -> Option<&Client> {
        // This program's client is on the host in front only; a pid on
        // another machine can equal it by chance.
        if !self.in_front() {
            return None;
        }
        let pid = match self.split {
            Split::Rail => self.paired?,
            _ => self.embedded.client_pid(),
        };
        self.h.clients.iter().find(|c| c.pid == pid)
    }

    pub fn current_session(&self) -> Option<String> {
        self.own_client().map(|c| c.session.clone())
    }

    pub fn current_window(&self) -> Option<&Window> {
        let session = self.current_session()?;
        self.h.windows.iter().find(|w| w.session == session && w.active)
    }

    pub fn window(&self, id: &str) -> Option<&Window> {
        self.h.windows.iter().find(|w| w.id == id)
    }

    /// Every window in the rail's order: as dragged (`HostState::order`),
    /// then the ones it has not met in tmux's order — session, then index.
    pub fn ordered_windows(&self) -> Vec<&Window> {
        let mut by_tmux = Vec::new();
        for session in &self.h.sessions {
            by_tmux.extend(self.h.windows.iter().filter(|w| w.session == session.id));
        }
        let at = |w: &Window| self.h.order.iter().position(|id| *id == w.id);
        let mut out: Vec<&Window> = by_tmux.iter().copied().filter(|w| at(w).is_some()).collect();
        out.sort_by_key(|w| at(w));
        out.extend(by_tmux.into_iter().filter(|w| at(w).is_none()));
        out
    }

    /// Visible windows in rail order.
    pub fn window_order(&self) -> Vec<&Window> {
        self.ordered_windows().into_iter().filter(|w| !self.h.hidden.contains(&w.id)).collect()
    }

    /// Puts `window` just before or after `target` in the rail's order,
    /// writing the whole order down, so a window closed since drops out.
    pub fn reorder(&mut self, window: &str, target: &str, after: bool) {
        let mut ids: Vec<String> = self.ordered_windows().iter().map(|w| w.id.clone()).collect();
        if !ids.iter().any(|id| id == window) {
            return;
        }
        ids.retain(|id| id != window);
        let Some(at) = ids.iter().position(|id| id == target) else { return };
        ids.insert(if after { at + 1 } else { at }, window.to_string());
        self.h.order = ids;
    }

    // MARK: input

    fn on_input(&mut self, event: Event) {
        // A key, a click, the wheel or a paste is someone looking, whatever
        // the terminal last said about the focus: measured 2026-11-30, the TUI
        // in Otty was told the focus was lost and never told it came back,
        // and stopped refreshing usage while the owner typed into it.
        if matches!(event, Event::Key(_) | Event::Mouse(_) | Event::Paste(_)) {
            let events = self.events.clone();
            self.refresher.focus(true, &events);
        }
        match event {
            Event::Key(key) => self.on_key(key),
            Event::Mouse(mouse) => {
                let asked = matches!(self.overlay, Some(Overlay::Dialog(_)));
                self.on_mouse(mouse);
                // A dialog this click opened, from whichever menu or button.
                if let Some(Overlay::Dialog(dialog)) = self.overlay.as_mut().filter(|_| !asked) {
                    dialog.opened_by_click(Position { x: mouse.column, y: mouse.row });
                }
            }
            Event::Paste(text) => {
                if self.dash.open && self.overlay.is_none() {
                    return;
                }
                if let Some(Overlay::Dialog(dialog)) = self.overlay.as_mut() {
                    dialog.on_paste(&text);
                    return;
                }
                if self.focus == Focus::Tmux {
                    if let Some(pane) = self.chat_pane() {
                        return self.chat_paste(&pane, &text);
                    }
                    if self.grid_up() {
                        return;
                    }
                }
                let which = self.focus;
                if let Some(t) = self.term_mut(which) {
                    let bytes = input::paste(&text, t.mode());
                    t.write(bytes);
                }
            }
            Event::Resize(w, h) => {
                self.size = (w, h);
                self.chat.images.screen_cleared();
                self.relayout();
            }
            Event::FocusGained | Event::FocusLost => {
                let gained = matches!(event, Event::FocusGained);
                if gained {
                    // The TUI looked at last is the one a global shortcut
                    // opens the dashboard in; a file's time, off the main
                    // thread.
                    std::thread::spawn(summon::touch);
                    self.listen_for_desktop_calls();
                    self.ask_outer_colours();
                    // Back at the desktop after the phone or another
                    // terminal sized the window: it is this TUI's again.
                    self.claim_size();
                }
                let events = self.events.clone();
                self.refresher.focus(gained, &events);
                let which = self.focus;
                if let Some(t) = self.term_mut(which) {
                    if t.mode().contains(TermMode::FOCUS_IN_OUT) {
                        t.write(if gained { b"\x1b[I".to_vec() } else { b"\x1b[O".to_vec() });
                    }
                }
            }
        }
    }

    /// Ask the outer terminal its colours again: its theme may have changed
    /// while the person was elsewhere (Ghostty's config, the system going
    /// dark). Only a terminal that answered at start is asked; the answer
    /// is picked out of the input by `outer::Replies`. Writing to the
    /// terminal is the one kind of output the main thread does itself.
    fn ask_outer_colours(&mut self) {
        if !self.outer.answered_colours {
            return;
        }
        self.colour_query.store(now_ms() + 1000, std::sync::atomic::Ordering::Relaxed);
        let mut out = std::io::stdout();
        let _ = out.write_all(b"\x1b]10;?\x1b\\\x1b]11;?\x1b\\");
        let _ = out.flush();
    }

    /// A colour the terminal answered: when it changed, everything drawn
    /// from it is drawn again, and every pane's program is told the new
    /// colours (`report_pane_colours`) by reporting them afresh.
    fn outer_colour(&mut self, which: u8, rgb: alacritty_terminal::vte::ansi::Rgb) {
        let slot = if which == 10 { &mut self.outer.foreground } else { &mut self.outer.background };
        if *slot == rgb {
            return;
        }
        *slot = rgb;
        if which == 11 {
            let bg = self.outer.background;
            overlay::set_ground(if self.outer.truecolor { Color::Rgb(bg.r, bg.g, bg.b) } else { Color::Indexed(embed::nearest_256(bg)) });
        }
        self.icons_on_new_ground();
        for name in self.host_names() {
            self.with_host(&name, |app| {
                app.h.reported_panes.clear();
                app.h.refresh_wanted = true;
                for page in app.h.chat.pages.values_mut() {
                    page.cache = Default::default();
                    page.brief = Default::default();
                }
            });
        }
    }

    /// Take over answering the phone's `usage.refresh` if nobody answers it:
    /// at start and on every focus gained, never on a timer (`desktop.rs`).
    fn listen_for_desktop_calls(&mut self) {
        let Some(server) = self.desktop.as_mut() else { return };
        if let Err(why) = server.try_start() {
            self.status = Some((format!("usage for the phone: {why}"), true));
        }
    }

    pub fn relayout(&mut self) {
        let layout = self.layout();
        self.embedded.resize(layout.content.width, layout.content.height, self.cell_px);
        if let (Some(body), Some(t)) = (layout.side_body(), self.side.term.as_mut()) {
            t.resize(body.width, body.height.max(1), self.cell_px);
        }
    }

    fn is_prefix(key: &KeyEvent) -> bool {
        key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char(']') | KeyCode::Char('5'))
    }

    fn on_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        let host = self.overlay_host();
        match self.overlay.take() {
            Some(Overlay::Dialog(mut dialog)) => {
                match dialog.on_key(&key) {
                    DialogOutcome::Cancel => {}
                    DialogOutcome::Submit => {
                        self.with_host(&host, |app| app.submit_dialog(dialog));
                    }
                    DialogOutcome::Nothing => self.overlay = Some(Overlay::Dialog(dialog)),
                }
                return;
            }
            Some(Overlay::Menu(mut menu, target, press)) => {
                let items = self.with_host(&host, |app| app.menu_items(&target)).unwrap_or_default();
                match menu.on_key(&items, &key) {
                    Outcome::Close => {}
                    Outcome::Run(action) => {
                        self.with_host(&host, |app| app.run_action(action));
                    }
                    Outcome::Nothing => self.overlay = Some(Overlay::Menu(menu, target, press)),
                }
                return;
            }
            None => {}
        }
        if self.prefix_pending {
            self.prefix_pending = false;
            if Self::is_prefix(&key) {
                self.run_prefix_code(KeyCode::Null);
                return;
            }
            self.on_prefix_key(&key);
            return;
        }
        if Self::is_prefix(&key) {
            self.prefix_pending = true;
            self.status = None;
            return;
        }
        if self.dash.open {
            return self.dash_key(&key);
        }
        if self.focus == Focus::Tmux {
            if self.grid_key(&key) {
                return;
            }
            if let Some(pane) = self.chat_pane() {
                return self.chat_key(&pane, &key);
            }
        }
        // The GitHub tabs are this program's own drawing: their keys are
        // read here, not written to a terminal.
        if self.focus == Focus::Side && self.side_open && self.side.tool.is_github() {
            return self.github_key(&key);
        }
        if self.focus == Focus::Side && self.side_open && self.side_key_when_stopped(&key) {
            return;
        }
        let which = self.focus;
        if let Some(t) = self.term_mut(which) {
            if let Some(bytes) = input::key(&key, t.mode()) {
                t.write(bytes);
            }
        }
    }

    /// A key chosen in the panel by a click, or Ctrl-] twice (`Null`): a
    /// literal Ctrl-] for the focused program.
    fn run_prefix_code(&mut self, code: KeyCode) {
        match code {
            KeyCode::Null => {
                let which = self.focus;
                if let Some(t) = self.term_mut(which) {
                    t.write(vec![0x1d]);
                }
            }
            KeyCode::Esc => {}
            code => self.on_prefix_key(&KeyEvent::from(code)),
        }
    }

    fn on_prefix_key(&mut self, key: &KeyEvent) {
        let current = self.current_window().map(|w| (w.session.clone(), w.id.clone()));
        match key.code {
            KeyCode::Char('q') => self.quit = Some(String::new()),
            KeyCode::Char('a') => self.toggle_dashboard(),
            KeyCode::Char('w') => self.toggle_grid(),
            KeyCode::Char('n') | KeyCode::Down => self.step_window(true),
            KeyCode::Char('p') | KeyCode::Up => self.step_window(false),
            KeyCode::Char('s') => self.step_session(true),
            KeyCode::Char('S') => self.step_session(false),
            KeyCode::Char('c') => {
                if let Some(session) = self.current_session() {
                    self.run_action(Action::NewWindow { session });
                }
            }
            KeyCode::Char('b') => {
                self.show_rail = !self.show_rail;
                self.relayout();
            }
            KeyCode::Char('L') => {
                // DESIGN STUDY: the next of the rail's candidate looks, live.
                let look = (rail::look::rail_look() + 1) % 4;
                rail::look::set_rail_look(look);
                self.build_all_rows();
                let name = rail::look::LOOK_NAMES[look as usize];
                self.status = Some((format!("Rail: {name} · Ctrl-] L next"), false));
            }
            KeyCode::Char('g') => self.show_tool(sidebar::Tool::Git),
            KeyCode::Char('P') => self.show_tool(sidebar::Tool::Prs),
            KeyCode::Char('i') => self.show_tool(sidebar::Tool::Issues),
            KeyCode::Char('T') => {
                // Under the side's ⋯ when the side is open, else under the
                // rail's title.
                let at = match self.layout().side {
                    Some(side) => Position { x: side.right().saturating_sub(24), y: side.y + 1 },
                    None => Position { x: 2, y: 1 },
                };
                self.open_tools_menu(at);
            }
            // Splitting from the pane in front: its agent again when its
            // chat page is showing, else the shell (docs/split-panes.md).
            KeyCode::Char('%') | KeyCode::Char('"') => {
                if let Some(pane) = self.current_window().map(|w| w.pane.clone()) {
                    let shell = self.split_makes_shell(&pane);
                    self.run_action(Action::Split { pane, down: key.code == KeyCode::Char('"'), shell });
                }
            }
            KeyCode::Char('z') | KeyCode::Char('X') => match self.current_window().map(|w| (w.id.clone(), w.pane.clone())) {
                Some((w, pane)) if self.pane_count(&w) > 1 => {
                    let action = if key.code == KeyCode::Char('z') { Action::Zoom { pane } } else { Action::ClosePane { pane } };
                    self.run_action(action);
                }
                _ => self.status = Some(("This window has one pane".into(), false)),
            },
            // From the grid: that window's terminal, large.
            KeyCode::Char('t') if self.grid_up() => {
                if let Some(spot) = self.grid_focus() {
                    if spot.page {
                        self.h.chat.terminal.insert(spot.window);
                    }
                    self.grid_enlarge();
                }
            }
            KeyCode::Char('t') => match self.current_window().map(|w| (w.id.clone(), w.pane.clone())) {
                // Split into panes: the active pane alone turns between its
                // page and its terminal.
                Some((_, pane))
                    if self.tiles().is_some()
                        && self.h.chat.agents.iter().any(|a| a.pane == pane && a.is_followed()) =>
                {
                    self.toggle_pane_view(&pane)
                }
                Some((w, _)) if self.window_agent(&w).is_some_and(|a| a.is_followed()) => self.toggle_chat(&w),
                _ => self.status = Some(("No agent conversation in this window".into(), false)),
            },
            KeyCode::Tab | KeyCode::Char('o') => {
                if self.side_open {
                    self.focus = if self.focus == Focus::Tmux { Focus::Side } else { Focus::Tmux };
                }
            }
            KeyCode::Char('r') => {
                if let Some((_, window)) = current {
                    self.run_action(Action::RenameWindow { window, pane: None });
                }
            }
            KeyCode::Char('h') => {
                if let Some((session, window)) = current {
                    self.run_action(Action::Hide { session, window });
                }
            }
            KeyCode::Char('e') => {
                let shown = match self.tiles() {
                    Some(tiles) => {
                        let active = self.current_window().map(|w| w.pane.clone());
                        tiles.into_iter().find(|t| t.chat && Some(&t.pane) == active.as_ref()).map(|t| t.pane)
                    }
                    None => self.chat_pane(),
                };
                match shown {
                    Some(pane) => {
                        self.focus = Focus::Tmux;
                        self.tune(&pane, chat::tuner::Tune::Open);
                    }
                    None => self.status = Some(("The model is switched on an agent's chat page (Ctrl-] t)".into(), true)),
                }
            }
            KeyCode::Char('x') => {
                if let Some((_, window)) = current {
                    self.run_action(Action::Kill { window });
                }
            }
            KeyCode::Char('m') => {
                // The current window's menu, from the keyboard, at its row.
                if let Some((session, window)) = current {
                    let front = self.front.clone();
                    let row = self
                        .rows
                        .iter()
                        .zip(&self.row_hosts)
                        .position(|(r, h)| *r == Row::Window(session.clone(), window.clone()) && *h == front);
                    let y = row.map(|r| (r as u16).saturating_sub(self.rail_scroll)).unwrap_or(2);
                    let mut menu = Menu::new(Position { x: 4, y });
                    let target = MenuFor::Window { session, window, pane: None };
                    let items = self.menu_items(&target);
                    menu.on_key(&items, &KeyEvent::from(KeyCode::Down));
                    self.overlay = Some(Overlay::Menu(menu, target, None));
                }
            }
            KeyCode::Char(d @ '1'..='9') => self.nth_window(d as usize - '1' as usize),
            _ => {}
        }
    }

    fn on_mouse(&mut self, mouse: MouseEvent) {
        let at = Position { x: mouse.column, y: mouse.row };
        let screen = Rect { x: 0, y: 0, width: self.size.0, height: self.size.1 };
        if matches!(mouse.kind, MouseEventKind::Moved | MouseEventKind::Drag(_)) {
            self.hover = Some(at);
            // Lit again by `chat_mouse` if the pointer is still over a
            // click target of the page; anywhere else nothing is.
            self.chat.hover = None;
        }
        if matches!(mouse.kind, MouseEventKind::Down(_)) {
            self.status = None;
        }

        // A dialog takes every click; a menu takes every click and, outside
        // it, the click only closes it.
        if self.prefix_pending {
            // The command-key panel is up: a click on a row is that key,
            // a click anywhere else puts the panel away.
            if let MouseEventKind::Down(_) = mouse.kind {
                self.prefix_pending = false;
                let mut scratch = ratatui::buffer::Buffer::empty(screen);
                let hit = overlay::draw_command_keys(&mut scratch, screen).into_iter().find(|(r, _)| r.contains(at));
                if let Some((_, code)) = hit {
                    self.run_prefix_code(code);
                }
            }
            return;
        }
        let host = self.overlay_host();
        match self.overlay.take() {
            Some(Overlay::Dialog(mut dialog)) => {
                if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
                    // A button closes the dialog on the press; its release
                    // is not for the program under it.
                    match dialog.on_click(screen, at) {
                        DialogOutcome::Cancel => {
                            self.drag = Drag::Done;
                            return;
                        }
                        DialogOutcome::Submit => {
                            self.drag = Drag::Done;
                            self.with_host(&host, |app| app.submit_dialog(dialog));
                            return;
                        }
                        DialogOutcome::Nothing => {}
                    }
                }
                self.overlay = Some(Overlay::Dialog(dialog));
                return;
            }
            Some(Overlay::Menu(mut menu, target, press)) => {
                let items = self.with_host(&host, |app| app.menu_items(&target)).unwrap_or_default();
                match mouse.kind {
                    MouseEventKind::Moved | MouseEventKind::Drag(_) => menu.on_move(&items, screen, at),
                    MouseEventKind::Down(_) if !menu.contains(&items, screen, at) => return,
                    MouseEventKind::Up(_) if press == Some(at) => {}
                    MouseEventKind::Up(_) => match menu.on_click(&items, screen, at) {
                        Outcome::Run(action) => {
                            self.with_host(&host, |app| app.run_action(action));
                            return;
                        }
                        Outcome::Close => return,
                        Outcome::Nothing => {}
                    },
                    _ => {}
                }
                self.overlay = Some(Overlay::Menu(menu, target, press));
                return;
            }
            None => {}
        }

        if self.dash.open {
            return self.dash_mouse(mouse);
        }
        let layout = self.layout();
        // A held button keeps going where it started.
        match self.drag.clone() {
            Drag::RailEdge => {
                if let MouseEventKind::Drag(_) = mouse.kind {
                    self.rail_width = mouse.column.max(18);
                    self.relayout();
                }
                if let MouseEventKind::Up(_) = mouse.kind {
                    self.drag = Drag::None;
                }
                return;
            }
            Drag::SideEdge => {
                if let MouseEventKind::Drag(_) = mouse.kind {
                    self.side_width = self.size.0.saturating_sub(mouse.column + 1).max(24);
                    self.relayout();
                }
                if let MouseEventKind::Up(_) = mouse.kind {
                    self.drag = Drag::None;
                }
                return;
            }
            Drag::Content if !matches!(mouse.kind, MouseEventKind::Down(_)) => {
                self.mouse_to_term(Focus::Tmux, layout.content, mouse);
                if let MouseEventKind::Up(_) = mouse.kind {
                    self.drag = Drag::None;
                }
                return;
            }
            Drag::Side if !matches!(mouse.kind, MouseEventKind::Down(_)) => {
                if let Some(body) = layout.side_body() {
                    self.mouse_to_term(Focus::Side, body, mouse);
                }
                if let MouseEventKind::Up(_) = mouse.kind {
                    self.drag = Drag::None;
                }
                return;
            }
            // A selection keeps going wherever the pointer goes.
            Drag::Chat(ref pane) if !matches!(mouse.kind, MouseEventKind::Down(_)) => {
                let pane = pane.clone();
                let area = match (self.grid_spots(), self.tiles()) {
                    (Some(spots), _) => spots.into_iter().find(|s| s.pane == pane).map(|s| s.rect),
                    (_, Some(tiles)) => tiles.into_iter().find(|t| t.pane == pane).map(|t| t.rect),
                    _ => Some(self.page_area(layout.content)),
                };
                if let Some(area) = area {
                    self.chat_mouse(&pane, mouse, area);
                }
                if let MouseEventKind::Up(_) = mouse.kind {
                    self.drag = Drag::None;
                }
                return;
            }
            Drag::Done if !matches!(mouse.kind, MouseEventKind::Down(_)) => {
                if !matches!(mouse.kind, MouseEventKind::Drag(_)) {
                    self.drag = Drag::None;
                }
                return;
            }
            Drag::Window { .. } if !matches!(mouse.kind, MouseEventKind::Down(_)) => {
                return self.rail_mouse(mouse, &layout);
            }
            _ => {}
        }

        let on_rail_edge = layout.rail.is_some_and(|r| mouse.column == r.right());
        let on_side_edge = layout.side.is_some_and(|s| mouse.column + 1 == s.x);
        if mouse.kind == MouseEventKind::Down(MouseButton::Left) && (on_rail_edge || on_side_edge) {
            self.drag = if on_rail_edge { Drag::RailEdge } else { Drag::SideEdge };
            return;
        }
        if layout.rail.is_some_and(|r| r.contains(at)) {
            return self.rail_mouse(mouse, &layout);
        }
        if let Some(side) = layout.side.filter(|s| s.contains(at)) {
            return self.side_mouse(mouse, side, &layout);
        }
        if layout.stage.is_some_and(|s| s.half.contains(at) && !s.page.contains(at)) {
            return self.stage_mouse(mouse);
        }
        if layout.content.contains(at) {
            if self.grid_up() {
                return self.grid_mouse(mouse);
            }
            if self.grid_back_click(&mouse) {
                return;
            }
            // A window split into panes: a page answers inside its own pane;
            // a press on it makes that pane tmux's active one, as a click
            // in tmux would. Everywhere else — a pane showing its terminal,
            // a border to drag, the status line — is tmux's.
            if let Some(tiles) = self.tiles() {
                if let Some(tile) = tiles.into_iter().find(|t| t.chat && t.rect.contains(at)) {
                    if let MouseEventKind::Down(button) = mouse.kind {
                        self.focus = Focus::Tmux;
                        if button == MouseButton::Left {
                            self.drag = Drag::Chat(tile.pane.clone());
                        }
                        if let Some(w) = self.current_window().filter(|w| w.pane != tile.pane).cloned() {
                            self.select_pane(&w.session, &w.id, &tile.pane);
                        }
                    }
                    return self.chat_mouse(&tile.pane, mouse, tile.rect);
                }
                self.chat.hover = None;
            } else if let Some(pane) = self.chat_pane() {
                if let MouseEventKind::Down(button) = mouse.kind {
                    self.focus = Focus::Tmux;
                    if button == MouseButton::Left {
                        self.drag = Drag::Chat(pane.clone());
                    }
                }
                return self.chat_mouse(&pane, mouse, self.page_area(layout.content));
            }
            // A plain right-click on tmux opens the current window's menu —
            // the owner's "session" is the agent conversation in front of
            // them, and that is where they right-click. The menu's last item
            // gives the click back to tmux, so tmux's own menu is still one
            // step away.
            if mouse.kind == MouseEventKind::Down(MouseButton::Right) && mouse.modifiers.is_empty() {
                if let Some(w) = self.current_window() {
                    let target = MenuFor::Pane {
                        session: w.session.clone(),
                        window: w.id.clone(),
                        col: mouse.column - layout.content.x,
                        row: mouse.row - layout.content.y,
                    };
                    self.reload_projects();
                    self.overlay = Some(Overlay::Menu(Menu::new(at), target, Some(at)));
                    return;
                }
            }
            if let MouseEventKind::Down(_) = mouse.kind {
                self.focus = Focus::Tmux;
                self.drag = Drag::Content;
            }
            self.mouse_to_term(Focus::Tmux, layout.content, mouse);
        }
    }

    /// A mouse event inside one of the embedded terminals, in its own
    /// coordinates, encoded the way the program in it asked for.
    pub fn mouse_to_term(&mut self, which: Focus, area: Rect, mouse: MouseEvent) {
        let col = mouse.column.saturating_sub(area.x).min(area.width.saturating_sub(1));
        let row = mouse.row.saturating_sub(area.y).min(area.height.saturating_sub(1));
        let Some(t) = self.term_mut(which) else { return };
        let mode = t.mode();
        if let Some(bytes) = input::mouse(mouse.kind, col, row, mouse.modifiers, mode) {
            t.write(bytes);
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            // No mouse reporting, but a full-screen program: the wheel
            // becomes arrow keys, the way terminals do it.
            let app = mode.contains(TermMode::APP_CURSOR);
            let arrow: Option<&[u8]> = match mouse.kind {
                MouseEventKind::ScrollUp => Some(if app { b"\x1bOA" } else { b"\x1b[A" }),
                MouseEventKind::ScrollDown => Some(if app { b"\x1bOB" } else { b"\x1b[B" }),
                _ => None,
            };
            if let Some(arrow) = arrow {
                t.write(arrow.repeat(3));
            }
        }
    }

    // MARK: drawing

    /// The frame, then the pictures over it.
    fn draw(&mut self, screen: &mut Screen) {
        self.chat.placements.clear();
        self.chat.hits.clear();
        // Set again by the chat page if this frame draws a running clock.
        self.chat.tick = false;
        self.chat.moving = false;
        self.draw_frame(screen);
        let hidden = self.pictures_hidden();
        // iTerm2: a tooltip drawn over a picture replaced those cells; once
        // it is gone they are blank, so the picture is put back.
        let tip = self.tooltip_shown;
        if self.outer.graphics == outer::Graphics::Iterm && self.tip_was && !tip {
            self.chat.images.placed.clear();
        }
        self.tip_was = tip;
        // The dashboard covers the chat page, so only its own pictures (laid
        // among the rail's) are shown while it is up.
        let mut now = if hidden || self.dash.open { Vec::new() } else { self.chat.placements.clone() };
        let rail_pictures = std::mem::take(&mut *self.rail_pictures.borrow_mut());
        self.make_rail_pictures(&rail_pictures);
        if !hidden {
            now.extend(rail_pictures);
        }
        if let (Some(dir), Some(buf)) = (snapshot::dir(), self.snapshot_buf.take()) {
            let (f, b) = (self.outer.foreground, self.outer.background);
            snapshot::write(&dir, &buf, &now, &self.chat.images, (f.r, f.g, f.b), (b.r, b.g, b.b));
        }
        let mut out = Vec::new();
        if self.chat.images.emit(self.outer.graphics, now.clone(), &mut out) {
            // iTerm2's pictures are in the cells: the old ones stay until
            // the screen is cleared and drawn again.
            let _ = screen.clear();
            self.draw_frame(screen);
            out.clear();
            self.chat.images.screen_cleared();
            self.chat.images.emit(self.outer.graphics, now, &mut out);
        }
        if !out.is_empty() {
            let mut stdout = std::io::stdout();
            let _ = stdout.write_all(&out);
            let _ = stdout.flush();
        }
    }

    /// Another window is asked for. tmux draws it in the embedded terminal
    /// before its word that it is the current one arrives on the control
    /// client, and for a frame in between the new window's drawing stood
    /// under the old one's name — an agent's own screen, where its page was
    /// about to be (seen frame by frame, 2026-12-31). So what tmux had drawn
    /// is kept, and shown until it says so. Only a drawing is held back:
    /// which window is current is still tmux's to say.
    pub fn hold_drawing(&mut self, to: &str) {
        let shows_tmux = !self.grid_up() && (self.tiles().is_some() || self.chat_pane().is_none());
        if !shows_tmux || self.current_window().is_none_or(|w| w.id == to) {
            return;
        }
        let content = self.layout().content;
        let mut drawing = ratatui::buffer::Buffer::empty(content);
        embed::draw(&self.embedded.term.lock(), &mut drawing, content, self.outer.truecolor);
        self.held = Some(Held { to: to.to_string(), since: std::time::Instant::now(), drawing });
    }

    /// tmux's drawing of the current window; the cursor, when it shows one.
    fn draw_tmux(&mut self, buf: &mut ratatui::buffer::Buffer, area: Rect) -> Option<Position> {
        // A window that never comes — closed as it was asked for — holds
        // nothing back for longer than a switch takes.
        let current = self.current_window().map(|w| w.id.clone());
        let waiting = |h: &Held| {
            h.drawing.area == area && h.since.elapsed() < std::time::Duration::from_millis(400) && current.as_ref().is_some_and(|c| *c != h.to)
        };
        if let Some(held) = self.held.take().filter(waiting) {
            for y in area.top()..area.bottom() {
                for x in area.left()..area.right() {
                    if let (Some(to), Some(from)) = (buf.cell_mut((x, y)), held.drawing.cell((x, y))) {
                        *to = from.clone();
                    }
                }
            }
            self.held = Some(held);
            return None;
        }
        embed::draw(&self.embedded.term.lock(), buf, area, self.outer.truecolor)
    }

    fn draw_frame(&mut self, screen: &mut Screen) {
        self.tooltip_shown = false;
        self.build_all_rows();
        let menu_host = self.overlay_host();
        let menu_items = match self.overlay.take() {
            Some(Overlay::Menu(menu, target, press)) => {
                let items = self.with_host(&menu_host, |app| app.menu_items(&target)).unwrap_or_default();
                self.overlay = Some(Overlay::Menu(menu, target, press));
                items
            }
            other => {
                self.overlay = other;
                Vec::new()
            }
        };
        let layout = self.layout();
        if let Some(rail) = layout.rail {
            self.render_rail_rows(rail);
        }
        let mut cursor: Option<Position> = None;
        let mut frame_result = None;
        let drawn = screen.draw(|frame: &mut Frame| {
            let area = frame.area();
            let buf = frame.buffer_mut();
            let dim = Color::Indexed(240);
            let lit = Color::Indexed(67);
            if let Some(rail) = layout.rail {
                self.draw_rail(buf, rail);
                for y in 0..area.height {
                    if let Some(cell) = buf.cell_mut((rail.right(), y)) {
                        cell.set_symbol("│").set_fg(dim);
                    }
                }
            }
            if let Some(side) = layout.side {
                let edge = if self.focus == Focus::Side { lit } else { dim };
                for y in 0..area.height {
                    if let Some(cell) = buf.cell_mut((side.x - 1, y)) {
                        cell.set_symbol("│").set_fg(edge);
                    }
                }
                cursor = self.draw_side(buf, side, layout.side_body().unwrap());
            }
            if let Some(stage) = &layout.stage {
                self.draw_stage(buf, stage);
            }
            if self.split == Split::Rail {
                cursor = None;
            } else if self.grid_up() {
                let at = self.draw_grid(buf, layout.content);
                if self.focus == Focus::Tmux {
                    cursor = at;
                }
            } else if let Some(tiles) = self.tiles() {
                // A window split into panes: tmux's drawing of all of it,
                // then a page over each agent pane that shows one.
                let at = self.draw_tmux(buf, layout.content);
                let keyboard = self.chat_pane();
                if self.focus == Focus::Tmux && keyboard.is_none() {
                    cursor = at;
                }
                let paged: Vec<_> = tiles.into_iter().filter(|t| t.chat && self.h.chat.pages.contains_key(&t.pane)).collect();
                for tile in paged {
                    for y in tile.rect.top()..tile.rect.bottom() {
                        for x in tile.rect.left()..tile.rect.right() {
                            if let Some(cell) = buf.cell_mut((x, y)) {
                                cell.reset();
                            }
                        }
                    }
                    let at = self.draw_chat(buf, tile.rect, &tile.pane, true);
                    if self.focus == Focus::Tmux && keyboard.as_ref() == Some(&tile.pane) {
                        cursor = at;
                    }
                }
            } else if let Some(pane) = self.chat_pane().filter(|p| self.h.chat.pages.contains_key(p)) {
                let at = self.draw_chat(buf, self.page_area(layout.content), &pane, false);
                if self.focus == Focus::Tmux {
                    cursor = at;
                }
            } else {
                let at = self.draw_tmux(buf, layout.content);
                if self.focus == Focus::Tmux {
                    cursor = at;
                }
            }
            self.draw_grid_back(buf, layout.content);
            if self.focus == Focus::Side && layout.side.is_none() {
                cursor = None;
            }
            if self.dash.open {
                self.draw_dashboard(buf, area);
                cursor = None;
            }
            let screen_rect = area;
            match &self.overlay {
                Some(Overlay::Menu(menu, _, _)) => {
                    for p in menu.draw(&menu_items, buf, screen_rect, self.highlight()) {
                        // Above the menu's ground and under its text: a
                        // menu's pictures are the only ones over a cell
                        // with a background (`menu_pictures`).
                        self.add_rail_picture(chat::images::Placement { key: p.key, x: p.x, y: p.y, cols: 2, rows: 1, from: 0, rows_total: 1, z: chat::images::MENU_Z });
                    }
                    cursor = None;
                }
                Some(Overlay::Dialog(dialog)) => cursor = dialog.draw(buf, screen_rect),
                None if self.prefix_pending => {
                    overlay::draw_command_keys(buf, screen_rect);
                    cursor = None;
                }
                None => {
                    if let Some(hover) = self.hover.filter(|_| !self.dash.open) {
                        let lines = self.tooltip_at(hover, &layout);
                        self.tooltip_shown = !lines.is_empty();
                        if !lines.is_empty() {
                            overlay::draw_tooltip(buf, screen_rect, hover, &lines);
                        }
                    }
                }
            }
            if let Some(position) = cursor {
                frame.set_cursor_position(position);
            }
            frame_result = Some(());
        });
        if snapshot::dir().is_some() {
            if let Ok(done) = drawn {
                self.snapshot_buf = Some(done.buffer.clone());
            }
        }
        // The cursor's shape is the focused program's choice, passed on as
        // it made it.
        let style = match self.focus {
            Focus::Side => self.side.term.as_ref().map(|t| t.term.lock().cursor_style()),
            Focus::Tmux if self.chat_pane().is_some() => Some(CursorStyle { shape: CursorShape::Beam, blinking: true }),
            Focus::Tmux => Some(self.embedded.term.lock().cursor_style()),
        };
        if let Some(style) = style {
            if self.cursor_style != Some(style) {
                self.cursor_style = Some(style);
                let shape = match (style.shape, style.blinking) {
                    (CursorShape::Underline, true) => cursor::SetCursorStyle::BlinkingUnderScore,
                    (CursorShape::Underline, false) => cursor::SetCursorStyle::SteadyUnderScore,
                    (CursorShape::Beam, true) => cursor::SetCursorStyle::BlinkingBar,
                    (CursorShape::Beam, false) => cursor::SetCursorStyle::SteadyBar,
                    (_, true) => cursor::SetCursorStyle::BlinkingBlock,
                    (_, false) => cursor::SetCursorStyle::SteadyBlock,
                };
                let _ = execute!(std::io::stdout(), shape);
            }
        }
        if !self.passthrough.is_empty() {
            let mut out = std::io::stdout();
            let _ = out.write_all(&std::mem::take(&mut self.passthrough));
            let _ = out.flush();
        }
    }
}

/// Milliseconds since the epoch.
fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}
