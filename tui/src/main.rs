//! Attaché in a terminal: a rail of tmux sessions and windows on the left,
//! and a real `tmux attach` on the right.
//!
//! tmux owns everything. The rail draws what the control client was told and
//! turns clicks into tmux commands; the content half is tmux's own drawing,
//! read by an embedded emulator and copied into this program's screen.

mod cluster;
mod control;
mod embed;
mod input;
mod model;
mod outer;
mod tmux;

use std::collections::HashSet;
use std::io::Write;
use std::sync::mpsc::{self, Receiver, Sender};

use alacritty_terminal::event::Event as TermEvent;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::{CursorShape, CursorStyle};
use ratatui::crossterm::event::{
    self as cevent, DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
    KeyboardEnhancementFlags, MouseButton, MouseEvent, MouseEventKind, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::{cursor, execute, terminal};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

type Screen = ratatui::Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>;

use control::{Control, ControlEvent, Tag};
use embed::Embedded;
use model::{Client, Session, Window};
use tmux::Tmux;

pub enum AppEvent {
    Input(Event),
    Term(u64, TermEvent),
    Control(u64, ControlEvent),
}

const RAIL_WIDTH: u16 = 28;
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// One row of the rail, and what a click on it means.
#[derive(Clone, PartialEq)]
enum Row {
    Title,
    Blank,
    Session(String),
    Window(String, String),
}

struct App {
    tmux: Tmux,
    events: Sender<AppEvent>,
    outer: outer::Outer,
    embedded: Embedded,
    control: Option<Control>,
    control_generation: u64,
    /// The session `tmux attach` was started on, until `list-clients` says
    /// where it actually is.
    first_session: Option<String>,
    /// The session this program's client was last seen in. Kept apart from
    /// `clients` because a destroyed session's client has already left that
    /// list by the time `tmux attach` exits.
    last_session: Option<String>,
    decode_octal: bool,
    report_colours: bool,

    sessions: Vec<Session>,
    windows: Vec<Window>,
    clients: Vec<Client>,
    reported_panes: HashSet<String>,
    refresh_wanted: bool,

    /// Locally authored and nothing else is: which sessions are folded, and
    /// whether the rail is shown. tmux has no opinion about either.
    collapsed: HashSet<String>,
    show_rail: bool,
    rail_scroll: u16,

    prefix_pending: bool,
    /// The rail row a left press started on; acted on at release, because
    /// acting at press would rebuild the rail under a drag.
    press_row: Option<usize>,
    /// A press that started in the content half: its drags and release go
    /// there too, even if the pointer wanders onto the rail.
    content_press: bool,
    rows: Vec<Row>,
    /// Bytes for the outer terminal that are not drawing: OSC 52, the bell.
    passthrough: Vec<u8>,
    cursor_style: Option<CursorStyle>,
    size: (u16, u16),
    cell_px: (u16, u16),
    status: Option<String>,
    quit: Option<String>,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut server = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-L" | "-S" if i + 1 < args.len() => {
                server = vec![args[i].clone(), args[i + 1].clone()];
                i += 2;
            }
            "-V" | "--version" => {
                println!("attache {VERSION}");
                return;
            }
            "-h" | "--help" => {
                println!("usage: attache [-L socket-name | -S socket-path]\n\n\
                    Ctrl-] then:  n/p next/previous window   1-9 window   s/S next/previous session\n\
                    \u{20}             c new window   b show/hide the rail   q quit   Ctrl-] a literal Ctrl-]");
                return;
            }
            other => {
                eprintln!("attache: unknown argument {other:?} (try --help)");
                std::process::exit(2);
            }
        }
    }
    match run(server) {
        Ok(Some(message)) => println!("{message}"),
        Ok(None) => {}
        Err(message) => {
            eprintln!("attache: {message}");
            std::process::exit(1);
        }
    }
}

fn run(server: Vec<String>) -> Result<Option<String>, String> {
    let tmux = Tmux::locate(server)?;
    preflight(&tmux)?;
    let server_version = tmux.server_version();
    let (major, minor) = tmux::version_tuple(server_version.as_deref().unwrap_or(""));

    // The session to open first: the one attached most recently. A server
    // with none gets one, which is what `tmux` on its own would do.
    let listed = tmux.run(&["list-sessions", "-F", "#{session_last_attached} #{session_id}"]).unwrap_or_default();
    let latest = listed
        .lines()
        .filter_map(|l| {
            let (last, id) = l.split_once(' ')?;
            Some((last.parse::<u64>().unwrap_or(0), id.to_string()))
        })
        .max_by_key(|(last, _)| *last)
        .map(|(_, id)| id);
    let first = match latest {
        Some(id) => id,
        None => {
            tmux.run(&["new-session", "-d"])?;
            tmux.run(&["display-message", "-p", "#{session_id}"])?.trim().to_string()
        }
    };
    if !tmux::is_id(&first, '$') {
        return Err(format!("tmux gave an unexpected session id {first:?}"));
    }

    terminal::enable_raw_mode().map_err(|e| e.to_string())?;
    let outer = outer::probe();
    let _ = execute!(std::io::stdout(), terminal::EnterAlternateScreen);
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        ratatui::restore();
        hook(info);
    }));
    let backend = ratatui::backend::CrosstermBackend::new(std::io::stdout());
    let mut terminal = ratatui::Terminal::new(backend).map_err(|e| e.to_string())?;
    let _ = execute!(std::io::stdout(), EnableMouseCapture, EnableBracketedPaste, EnableFocusChange);
    // The kitty keyboard protocol's first level: modified keys that a legacy
    // terminal sends as plain bytes (Shift+Enter is CR) or in a form crossterm
    // cannot read (`ESC[27;2;13~`, which it drops — measured: Shift+Enter did
    // nothing at all) come as CSI u. A terminal without the protocol ignores
    // the request and stays legacy.
    let _ = execute!(std::io::stdout(), PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES));
    let _ = execute!(std::io::stdout(), terminal::SetTitle("Attaché"));

    let (tx, rx) = mpsc::channel();
    let input_tx = tx.clone();
    std::thread::spawn(move || {
        while let Ok(event) = cevent::read() {
            if input_tx.send(AppEvent::Input(event)).is_err() {
                break;
            }
        }
    });

    let size = terminal::size().unwrap_or((80, 24));
    let cell_px = terminal::window_size()
        .ok()
        .filter(|w| w.columns > 0 && w.rows > 0)
        .map(|w| (w.width / w.columns, w.height / w.rows))
        .unwrap_or((0, 0));
    let content = content_rect(size, true);
    let embedded = Embedded::spawn(&tmux, &first, content.width, content.height, cell_px, 1, tx.clone())
        .map_err(|e| format!("could not start tmux attach: {e}"))?;

    let mut app = App {
        tmux,
        events: tx,
        outer,
        embedded,
        control: None,
        control_generation: 0,
        first_session: Some(first.clone()),
        last_session: Some(first),
        decode_octal: (major, minor) < (3, 6),
        // `refresh-client -r` is tmux ≥ 3.5.
        report_colours: (major, minor) >= (3, 5),
        sessions: Vec::new(),
        windows: Vec::new(),
        clients: Vec::new(),
        reported_panes: HashSet::new(),
        refresh_wanted: false,
        collapsed: HashSet::new(),
        show_rail: true,
        rail_scroll: 0,
        prefix_pending: false,
        press_row: None,
        content_press: false,
        rows: Vec::new(),
        passthrough: Vec::new(),
        cursor_style: None,
        size,
        cell_px,
        status: None,
        quit: None,
    };
    let result = app.event_loop(&mut terminal, rx);

    drop(app.control.take());
    let _ = execute!(
        std::io::stdout(),
        PopKeyboardEnhancementFlags,
        DisableMouseCapture,
        DisableBracketedPaste,
        DisableFocusChange,
        cursor::SetCursorStyle::DefaultUserShape
    );
    ratatui::restore();
    result
}

/// The refusals, each of which would otherwise fail later and quietly.
fn preflight(tmux: &Tmux) -> Result<(), String> {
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

fn content_rect(size: (u16, u16), show_rail: bool) -> Rect {
    let (w, h) = size;
    let rail = rail_width(w, show_rail);
    let x = if rail > 0 { rail + 1 } else { 0 };
    Rect { x, y: 0, width: w.saturating_sub(x).max(1), height: h.max(1) }
}

fn rail_width(total: u16, show_rail: bool) -> u16 {
    if !show_rail || total < 50 {
        0
    } else {
        RAIL_WIDTH.min(total / 3)
    }
}

impl App {
    fn event_loop(&mut self, terminal: &mut Screen, rx: Receiver<AppEvent>) -> Result<Option<String>, String> {
        self.draw(terminal);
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
            self.flush_refresh();
            self.draw(terminal);
        }
        Ok(None)
    }

    fn handle(&mut self, event: AppEvent) {
        match event {
            AppEvent::Input(event) => self.on_input(event),
            AppEvent::Term(generation, event) => {
                if generation == self.embedded.generation {
                    self.on_term(event);
                }
            }
            AppEvent::Control(generation, event) => {
                if Some(generation) == self.control.as_ref().map(|c| c.generation) {
                    self.on_control(event);
                }
            }
        }
    }

    // MARK: the embedded terminal

    fn on_term(&mut self, event: TermEvent) {
        match event {
            TermEvent::Wakeup => {
                self.embedded.wake_pending.store(false, std::sync::atomic::Ordering::Release);
                // The control client is attached only once `tmux attach` has
                // drawn, so in the session it opens on, this program's
                // terminal is the first client: tmux answers a pane's
                // background-colour question from the first client, and a
                // control client counts as black (AGENTS.md).
                if self.control.is_none() && self.first_session.is_some() {
                    self.start_control();
                }
            }
            TermEvent::PtyWrite(text) => self.embedded.write(text.into_bytes()),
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
                self.embedded.write(format(rgb).into_bytes());
            }
            TermEvent::TextAreaSizeRequest(format) => {
                let size = alacritty_terminal::event::WindowSize {
                    num_cols: self.embedded.cols,
                    num_lines: self.embedded.lines,
                    cell_width: self.cell_px.0,
                    cell_height: self.cell_px.1,
                };
                self.embedded.write(format(size).into_bytes());
            }
            TermEvent::ClipboardStore(_, text) => self.copy_to_clipboard(&text),
            TermEvent::Bell => self.passthrough.push(0x07),
            TermEvent::Title(title) => {
                let clean: String = title.chars().filter(|c| !c.is_control()).collect();
                let _ = execute!(std::io::stdout(), terminal::SetTitle(format!("Attaché · {clean}")));
            }
            TermEvent::ChildExit(_) | TermEvent::Exit => self.on_attach_exit(),
            _ => {}
        }
    }

    /// `tmux attach` ended: the user detached, the session was destroyed, or
    /// the server went away. Only the second has somewhere else to go.
    fn on_attach_exit(&mut self) {
        if self.quit.is_some() {
            return;
        }
        let current = self.current_session().or_else(|| self.last_session.clone());
        let alive: Vec<String> = self
            .tmux
            .run(&["list-sessions", "-F", "#{session_id}"])
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect();
        let session_gone = current.as_ref().is_some_and(|c| !alive.contains(c));
        match alive.first() {
            Some(next) if session_gone && tmux::is_id(next, '$') => {
                let content = content_rect(self.size, self.show_rail);
                let generation = self.embedded.generation + 1;
                match Embedded::spawn(&self.tmux, next, content.width, content.height, self.cell_px, generation, self.events.clone()) {
                    Ok(embedded) => {
                        self.embedded = embedded;
                        self.last_session = Some(next.clone());
                        self.cursor_style = None;
                        self.refresh_wanted = true;
                    }
                    Err(e) => self.quit = Some(format!("could not reattach: {e}")),
                }
            }
            _ if alive.is_empty() => self.quit = Some("[the tmux server has no sessions left]".into()),
            _ => self.quit = Some("[detached]".into()),
        }
    }

    fn copy_to_clipboard(&mut self, text: &str) {
        // OSC 52 reaches the clipboard of whatever machine the outer
        // terminal is on, over ssh too. Terminal.app ignores it, so there, and
        // only when this machine is that machine, pbcopy does it instead.
        self.passthrough.extend_from_slice(format!("\x1b]52;c;{}\x07", outer::base64(text.as_bytes())).as_bytes());
        if self.outer.apple_terminal && std::env::var_os("SSH_CONNECTION").is_none() {
            if let Ok(mut child) = std::process::Command::new("/usr/bin/pbcopy")
                .stdin(std::process::Stdio::piped())
                .spawn()
            {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(text.as_bytes());
                }
                std::thread::spawn(move || child.wait());
            }
        }
    }

    // MARK: the control client

    fn start_control(&mut self) {
        let session = self
            .current_session()
            .or_else(|| self.first_session.clone())
            .or_else(|| self.sessions.first().map(|s| s.id.clone()));
        let Some(session) = session.filter(|s| tmux::is_id(s, '$')) else { return };
        self.control_generation += 1;
        match Control::start(&self.tmux, &session, self.control_generation, self.decode_octal, self.events.clone()) {
            Ok(control) => {
                self.control = Some(control);
                self.reported_panes.clear();
                self.refresh_wanted = true;
            }
            Err(e) => self.status = Some(format!("no control client: {e}")),
        }
    }

    fn on_control(&mut self, event: ControlEvent) {
        match event {
            ControlEvent::Reply { ok, lines } => {
                let Some(control) = self.control.as_mut() else { return };
                let tag = control.take_tag();
                if !ok {
                    if tag == Tag::Ignore {
                        self.status = lines.first().cloned();
                    }
                    return;
                }
                match tag {
                    Tag::Sessions => self.sessions = model::parse_sessions(&lines),
                    Tag::Windows => self.windows = model::parse_windows(&lines),
                    Tag::Clients => {
                        self.clients = model::parse_clients(&lines);
                        if let Some(session) = self.current_session() {
                            self.last_session = Some(session);
                        }
                    }
                    Tag::Panes => self.report_pane_colours(&lines),
                    Tag::Ignore => {}
                }
            }
            ControlEvent::Notify(line) => {
                let kind = line.split(' ').next().unwrap_or("");
                // Anything that can change a list is answered by reading the
                // lists again — through this client, so it costs no process.
                if !matches!(kind, "%output" | "%extended-output" | "%pause" | "%continue" | "%exit") {
                    self.refresh_wanted = true;
                }
            }
            ControlEvent::Exit => {
                // Its session was destroyed, most likely; attach a new one.
                self.control = None;
                self.first_session = None;
                self.start_control();
            }
        }
    }

    /// Read the lists again, unless a read is already on its way — in which
    /// case the change will be in it or will ask again once it lands.
    fn flush_refresh(&mut self) {
        if !self.refresh_wanted {
            return;
        }
        let Some(control) = self.control.as_mut() else { return };
        if control.in_flight(Tag::Windows) {
            return;
        }
        self.refresh_wanted = false;
        control.send(&format!("list-sessions -F '{}'", model::SESSIONS_FORMAT), Tag::Sessions);
        control.send(&format!("list-windows -a -F '{}'", model::WINDOWS_FORMAT), Tag::Windows);
        control.send(&format!("list-clients -F '{}'", model::CLIENTS_FORMAT), Tag::Clients);
        if self.report_colours {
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
        let Some(control) = self.control.as_mut() else { return };
        let hex = |c: alacritty_terminal::vte::ansi::Rgb| {
            format!("rgb:{0:02x}{0:02x}/{1:02x}{1:02x}/{2:02x}{2:02x}", c.r, c.g, c.b)
        };
        for pane in lines.iter().map(|l| l.trim()) {
            if !tmux::is_id(pane, '%') || !self.reported_panes.insert(pane.to_string()) {
                continue;
            }
            for (code, rgb) in [(10, self.outer.foreground), (11, self.outer.background)] {
                // Double quotes: tmux turns \033 into ESC only inside them.
                control.send(&format!("refresh-client -r \"{pane}:\\033]{code};{}\\033\\\\\"", hex(rgb)), Tag::Ignore);
            }
        }
    }

    fn command(&mut self, command: String) {
        if let Some(control) = self.control.as_mut() {
            control.send(&command, Tag::Ignore);
        }
    }

    // MARK: what is current

    fn own_client(&self) -> Option<&Client> {
        self.clients.iter().find(|c| c.pid == self.embedded.pid)
    }

    fn current_session(&self) -> Option<String> {
        self.own_client().map(|c| c.session.clone())
    }

    /// Windows in rail order: tmux's session order, then window index.
    fn window_order(&self) -> Vec<&Window> {
        let mut out = Vec::new();
        for session in &self.sessions {
            out.extend(self.windows.iter().filter(|w| w.session == session.id));
        }
        out
    }

    fn current_window(&self) -> Option<&Window> {
        let session = self.current_session()?;
        self.windows.iter().find(|w| w.session == session && w.active)
    }

    // MARK: commands

    fn select(&mut self, session: &str, window: Option<&str>) {
        if !tmux::is_id(session, '$') {
            return;
        }
        if let Some(window) = window.filter(|w| tmux::is_id(w, '@')) {
            self.command(format!("select-window -t {window}"));
        }
        if self.current_session().as_deref() != Some(session) {
            if let Some(name) = self.own_client().map(|c| c.name.clone()).filter(|n| tmux::is_client_name(n)) {
                self.command(format!("switch-client -c {name} -t {session}"));
            }
        }
    }

    fn step_window(&mut self, forward: bool) {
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

    fn step_session(&mut self, forward: bool) {
        let ids: Vec<String> = self.sessions.iter().map(|s| s.id.clone()).collect();
        if ids.is_empty() {
            return;
        }
        let at = self.current_session().and_then(|c| ids.iter().position(|i| *i == c)).unwrap_or(0);
        let next = if forward { (at + 1) % ids.len() } else { (at + ids.len() - 1) % ids.len() };
        let id = ids[next].clone();
        self.select(&id, None);
    }

    fn nth_window(&mut self, n: usize) {
        let Some(session) = self.current_session() else { return };
        let target = self.windows.iter().filter(|w| w.session == session).nth(n).map(|w| w.id.clone());
        if let Some(window) = target {
            self.select(&session, Some(&window));
        }
    }

    fn new_window(&mut self) {
        if let Some(session) = self.current_session().filter(|s| tmux::is_id(s, '$')) {
            self.command(format!("new-window -t {session}:"));
        }
    }

    // MARK: input

    fn on_input(&mut self, event: Event) {
        match event {
            Event::Key(key) => self.on_key(key),
            Event::Mouse(mouse) => self.on_mouse(mouse),
            Event::Paste(text) => {
                let bytes = input::paste(&text, self.embedded.mode());
                self.embedded.write(bytes);
            }
            Event::Resize(w, h) => {
                self.size = (w, h);
                self.relayout();
            }
            Event::FocusGained | Event::FocusLost => {
                if self.embedded.mode().contains(TermMode::FOCUS_IN_OUT) {
                    let seq = if matches!(event, Event::FocusGained) { b"\x1b[I" } else { b"\x1b[O" };
                    self.embedded.write(seq.to_vec());
                }
            }
        }
    }

    fn relayout(&mut self) {
        let content = content_rect(self.size, self.show_rail);
        self.embedded.resize(content.width, content.height, self.cell_px);
    }

    fn is_prefix(key: &KeyEvent) -> bool {
        key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char(']') | KeyCode::Char('5'))
    }

    fn on_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        if self.prefix_pending {
            self.prefix_pending = false;
            if Self::is_prefix(&key) {
                self.embedded.write(vec![0x1d]);
                return;
            }
            match key.code {
                KeyCode::Char('q') => self.quit = Some(String::new()),
                KeyCode::Char('n') | KeyCode::Down => self.step_window(true),
                KeyCode::Char('p') | KeyCode::Up => self.step_window(false),
                KeyCode::Char('s') => self.step_session(true),
                KeyCode::Char('S') => self.step_session(false),
                KeyCode::Char('c') => self.new_window(),
                KeyCode::Char('b') => {
                    self.show_rail = !self.show_rail;
                    self.relayout();
                }
                KeyCode::Char(d @ '1'..='9') => self.nth_window(d as usize - '1' as usize),
                _ => {}
            }
            return;
        }
        if Self::is_prefix(&key) {
            self.prefix_pending = true;
            self.status = None;
            return;
        }
        if let Some(bytes) = input::key(&key, self.embedded.mode()) {
            self.embedded.write(bytes);
        }
    }

    fn on_mouse(&mut self, mouse: MouseEvent) {
        let content = content_rect(self.size, self.show_rail);
        let in_content = mouse.column >= content.x;
        let is_press = matches!(mouse.kind, MouseEventKind::Down(_));
        if is_press {
            self.content_press = in_content;
        }
        let to_content = if is_press || matches!(mouse.kind, MouseEventKind::Moved | MouseEventKind::ScrollUp | MouseEventKind::ScrollDown | MouseEventKind::ScrollLeft | MouseEventKind::ScrollRight) {
            in_content
        } else {
            self.content_press
        };
        if matches!(mouse.kind, MouseEventKind::Up(_)) {
            self.content_press = false;
        }

        if to_content {
            let col = mouse.column.saturating_sub(content.x).min(content.width - 1);
            let row = mouse.row.min(content.height - 1);
            let mode = self.embedded.mode();
            if let Some(bytes) = input::mouse(mouse.kind, col, row, mouse.modifiers, mode) {
                self.embedded.write(bytes);
            } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
                // No mouse reporting, but a full-screen program: the wheel
                // becomes arrow keys, the way terminals do it.
                let arrow: Option<&[u8]> = match mouse.kind {
                    MouseEventKind::ScrollUp => Some(if mode.contains(TermMode::APP_CURSOR) { b"\x1bOA" } else { b"\x1b[A" }),
                    MouseEventKind::ScrollDown => Some(if mode.contains(TermMode::APP_CURSOR) { b"\x1bOB" } else { b"\x1b[B" }),
                    _ => None,
                };
                if let Some(arrow) = arrow {
                    self.embedded.write(arrow.repeat(3));
                }
            }
            return;
        }

        let row = (mouse.row + self.rail_scroll) as usize;
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => self.press_row = Some(row),
            MouseEventKind::Up(MouseButton::Left) => {
                if self.press_row.take() == Some(row) {
                    self.click_row(row, mouse.column);
                }
            }
            MouseEventKind::ScrollUp => self.rail_scroll = self.rail_scroll.saturating_sub(1),
            MouseEventKind::ScrollDown => {
                let max = (self.rows.len() as u16).saturating_sub(self.size.1.saturating_sub(2));
                self.rail_scroll = (self.rail_scroll + 1).min(max);
            }
            _ => {}
        }
    }

    fn click_row(&mut self, row: usize, column: u16) {
        match self.rows.get(row).cloned() {
            Some(Row::Session(id)) => {
                // The arrow folds and unfolds; the name opens the session.
                if column < 3 {
                    if !self.collapsed.remove(&id) {
                        self.collapsed.insert(id);
                    }
                } else {
                    self.select(&id, None);
                }
            }
            Some(Row::Window(session, window)) => self.select(&session, Some(&window)),
            _ => {}
        }
    }

    // MARK: drawing

    fn build_rows(&self) -> Vec<(Row, Line<'static>)> {
        let current_session = self.current_session();
        let current_window = self.current_window().map(|w| w.id.clone());
        let mut rows = vec![
            (Row::Title, Line::from(Span::styled(" Attaché", Style::new().add_modifier(Modifier::BOLD)))),
            (Row::Blank, Line::default()),
        ];
        for session in &self.sessions {
            let is_current = current_session.as_deref() == Some(&session.id);
            let folded = self.collapsed.contains(&session.id);
            let arrow = if folded { "▸" } else { "▾" };
            let style = if is_current {
                Style::new().add_modifier(Modifier::BOLD)
            } else {
                Style::new().add_modifier(Modifier::BOLD).fg(Color::Indexed(8))
            };
            rows.push((
                Row::Session(session.id.clone()),
                Line::from(vec![Span::raw(format!(" {arrow} ")), Span::styled(session.name.clone(), style)]),
            ));
            if folded {
                continue;
            }
            for window in self.windows.iter().filter(|w| w.session == session.id) {
                let selected = is_current && current_window.as_deref() == Some(&window.id);
                let marker = if window.active && !is_current { "·" } else { " " };
                let text = format!("  {marker}{:>2} {}", window.index, window.name);
                let style = if selected { Style::new().add_modifier(Modifier::REVERSED) } else { Style::new() };
                // Padded so the highlight runs to the rail's edge.
                let width = RAIL_WIDTH as usize;
                let padded = format!("{text:<width$}");
                rows.push((Row::Window(session.id.clone(), window.id.clone()), Line::from(Span::styled(padded, style))));
            }
        }
        rows
    }

    fn draw(&mut self, terminal: &mut Screen) {
        let rows = self.build_rows();
        self.rows = rows.iter().map(|(r, _)| r.clone()).collect();
        let lines: Vec<Line> = rows.into_iter().map(|(_, l)| l).collect();
        let show_rail = self.show_rail;
        let truecolor = self.outer.truecolor;
        let footer = if self.prefix_pending {
            Line::from(Span::styled(" ^] n p 1-9 s c b q", Style::new().add_modifier(Modifier::REVERSED)))
        } else if let Some(status) = &self.status {
            Line::from(Span::styled(format!(" {status}"), Style::new().fg(Color::Indexed(1))))
        } else {
            Line::from(Span::styled(" ^] for commands", Style::new().fg(Color::Indexed(8))))
        };
        let rail_scroll = self.rail_scroll;
        let term = self.embedded.term.clone();
        let _ = terminal.draw(|frame: &mut Frame| {
            let area = frame.area();
            let rail = rail_width(area.width, show_rail);
            let content = content_rect((area.width, area.height), show_rail);
            if rail > 0 {
                let list = Rect { x: 0, y: 0, width: rail, height: area.height.saturating_sub(1) };
                frame.render_widget(Paragraph::new(lines).scroll((rail_scroll, 0)), list);
                let foot = Rect { x: 0, y: area.height.saturating_sub(1), width: rail, height: 1 };
                frame.render_widget(Paragraph::new(footer), foot);
                let buf = frame.buffer_mut();
                for y in 0..area.height {
                    if let Some(cell) = buf.cell_mut((rail, y)) {
                        cell.set_symbol("│").set_fg(Color::Indexed(8));
                    }
                }
            }
            let term = term.lock();
            if let Some(position) = embed::draw(&term, frame.buffer_mut(), content, truecolor) {
                frame.set_cursor_position(position);
            }
        });
        // The cursor's shape is tmux's choice, passed on as tmux made it.
        let style = self.embedded.term.lock().cursor_style();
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
        if !self.passthrough.is_empty() {
            let mut out = std::io::stdout();
            let _ = out.write_all(&std::mem::take(&mut self.passthrough));
            let _ = out.flush();
        }
    }
}
