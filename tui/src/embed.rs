//! The content half: a terminal emulator (alacritty_terminal) running a plain
//! `tmux attach` on a pty it owns, and the copy of its screen into ours.
//!
//! The emulator is what reads tmux's escape sequences and keeps the grid; the
//! drawing is ratatui's. tmux believes it owns a whole terminal of exactly the
//! content half's size, so every "row 1, column 1" it sends lands in the
//! emulator's grid and never on the rail.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::time::Instant;

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{self, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color as AColor, CursorShape, NamedColor, Processor, Rgb, StdSyncHandler};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier};

use crate::AppEvent;
use crate::pty::Pty;
use crate::cluster::{ClusterState, Clustering};
use crate::tmux::Tmux;

/// Every event carries which `Embedded` it came from. When the session is
/// destroyed and a new `tmux attach` replaces the old one, the old emulator
/// still has events in flight — its exit, and replies to tmux's queries that
/// would otherwise be written into the *new* pty and reach the pane as typed
/// text (seen: `6c0;2600;1c` at a fresh prompt).
#[derive(Clone)]
pub struct Proxy {
    tx: Sender<AppEvent>,
    generation: u64,
}

impl EventListener for Proxy {
    fn send_event(&self, event: Event) {
        let _ = self.tx.send(AppEvent::Term(self.generation, event));
    }
}

struct TermSize {
    cols: usize,
    lines: usize,
}

impl Dimensions for TermSize {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

pub struct Embedded {
    pub term: Arc<FairMutex<Term<Proxy>>>,
    /// Kept for resizing, and because dropping it hangs up `tmux attach`
    /// (SIGHUP by its handle, reaped on a thread: `pty.rs`) — the tmux
    /// session itself is untouched.
    pty: Pty,
    /// The keyboard's bytes, written by a thread of their own: over ssh the
    /// pty's reader is the network, and a write into a full pty waited on
    /// the main thread until it drained.
    writer: crate::offmain::Queue,
    /// Set by the reader when it sends a wakeup, cleared when a frame is
    /// drawn: a burst of output is one wakeup in the queue, not thousands.
    pub wake_pending: Arc<AtomicBool>,
    /// The `tmux attach` process, which is also `#{client_pid}` of the client
    /// it becomes: how this program finds its own client in `list-clients`.
    /// Over ssh this is ssh's pid, and `remote_pid` is the one tmux knows.
    pub pid: u32,
    /// The far side's `tmux attach`, as it announced itself on the pty
    /// (`remote::Announce::Osc`); 0 until then, and always 0 on this machine.
    remote_pid: Arc<AtomicU32>,
    pub generation: u64,
    pub cols: u16,
    pub lines: u16,
}

impl Embedded {
    /// `tmux attach -t <session>` on a pty of its own.
    pub fn spawn(
        tmux: &Tmux,
        session: &str,
        cols: u16,
        lines: u16,
        cell: (u16, u16),
        generation: u64,
        events: Sender<AppEvent>,
    ) -> std::io::Result<Embedded> {
        let (program, args) = tmux.attach_argv(session);
        Self::spawn_program(program, args, None, cols, lines, cell, generation, events)
    }

    /// Any program on a pty of its own — the Git tool's lazygit, which is
    /// this program's child and not tmux's, so it never shows up in another
    /// client's session list and ends when attache does.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_program(
        program: String,
        args: Vec<String>,
        cwd: Option<std::path::PathBuf>,
        cols: u16,
        lines: u16,
        cell: (u16, u16),
        generation: u64,
        events: Sender<AppEvent>,
    ) -> std::io::Result<Embedded> {
        let proxy = Proxy { tx: events, generation };
        // What the emulator actually is. tmux picks its output from this.
        let env = [("TERM", "xterm-256color"), ("COLORTERM", "truecolor")];
        let over_ssh = program == crate::remote::SSH;
        let pty = Pty::spawn(&program, &args, cwd, &env, crate::pty::winsize(cols, lines, cell))?;
        let pid = pty.pid();

        // tmux keeps the scrollback; the emulator only ever needs the screen.
        let config = term::Config { scrolling_history: 0, ..Default::default() };
        let size = TermSize { cols: cols as usize, lines: lines as usize };
        let term = Arc::new(FairMutex::new(Term::new(config, &size, proxy.clone())));
        let reader = pty.file().try_clone()?;
        let mut file = pty.file().try_clone()?;
        let writer = crate::offmain::Queue::new(move |bytes| write_all_nonblocking(&mut file, bytes));
        let wake_pending = Arc::new(AtomicBool::new(false));
        // Our own read loop rather than alacritty's EventLoop, because the
        // bytes have to pass through `Clustering` on the way to the emulator.
        let (t, w) = (term.clone(), wake_pending.clone());
        let remote_pid = Arc::new(AtomicU32::new(0));
        let scan = over_ssh.then(|| PidScan { found: remote_pid.clone(), seen: Vec::new() });
        std::thread::spawn(move || read_loop(reader, t, w, proxy, scan));
        Ok(Embedded { term, pty, writer, wake_pending, pid, remote_pid, generation, cols, lines })
    }

    /// A signal to the program's whole process group: `pty.rs` starts each
    /// child with `setsid`, so its group is its pid, and the pid is still
    /// its own until this is dropped (it is reaped only then).
    pub fn signal_group(&self, signal: i32) {
        unsafe { libc::killpg(self.pid as i32, signal) };
    }

    /// Queued, never written here (`writer`).
    pub fn write(&mut self, bytes: Vec<u8>) {
        self.writer.send(bytes);
    }


    pub fn resize(&mut self, cols: u16, lines: u16, cell: (u16, u16)) {
        if cols == self.cols && lines == self.lines {
            return;
        }
        self.cols = cols;
        self.lines = lines;
        self.term.lock().resize(TermSize { cols: cols as usize, lines: lines as usize });
        self.pty.resize(crate::pty::winsize(cols, lines, cell));
    }

    pub fn mode(&self) -> TermMode {
        *self.term.lock().mode()
    }

    /// The last line on the screen with something on it — what ssh said
    /// last, when a sign-in ends without connecting.
    pub fn last_line(&self) -> Option<String> {
        let term = self.term.lock();
        let content = term.renderable_content();
        let mut lines: std::collections::BTreeMap<i32, String> = std::collections::BTreeMap::new();
        for indexed in content.display_iter {
            let c = indexed.cell.c;
            lines.entry(indexed.point.line.0).or_default().push(if c < ' ' { ' ' } else { c });
        }
        lines.into_values().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).last()
    }

    /// The pid tmux reports for this terminal's client: the far side's when
    /// it said one, else the local child's.
    pub fn client_pid(&self) -> u32 {
        match self.remote_pid.load(Ordering::Acquire) {
            0 => self.pid,
            remote => remote,
        }
    }

}

/// The pty is non-blocking (alacritty sets it so), so a full buffer is
/// waited out rather than dropped: these bytes are someone's keystrokes.
/// Runs on the writer's own thread.
fn write_all_nonblocking(file: &mut File, bytes: &[u8]) -> bool {
    let mut rest = bytes;
    while !rest.is_empty() {
        match file.write(rest) {
            Ok(0) => return false,
            Ok(n) => rest = &rest[n..],
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                wait(file.as_raw_fd(), libc::POLLOUT, -1);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return false,
        }
    }
    true
}

fn wait(fd: i32, events: i16, timeout_ms: i32) -> bool {
    let mut pfd = libc::pollfd { fd, events, revents: 0 };
    unsafe { libc::poll(&mut pfd, 1, timeout_ms) > 0 }
}

/// Read `tmux attach`'s output until the pty closes, feeding it to the
/// emulator through the clustering layer. Blocks in `poll`; the only timeout
/// is a synchronized update (DEC mode 2026) left open, which the parser holds
/// back until its deadline.
/// Looks through the start of an ssh pty's output for the far side's pid
/// (`remote::PID_OSC`, then digits, then BEL). The bytes are not changed:
/// the emulator ignores an OSC it does not know.
struct PidScan {
    found: Arc<AtomicU32>,
    seen: Vec<u8>,
}

impl PidScan {
    /// Whether to keep looking after this chunk.
    fn feed(&mut self, bytes: &[u8]) -> bool {
        self.seen.extend_from_slice(bytes);
        let marker = crate::remote::PID_OSC;
        if let Some(at) = self.seen.windows(marker.len()).position(|w| w == marker) {
            let rest = &self.seen[at + marker.len()..];
            match rest.iter().position(|&b| b == 0x07) {
                Some(end) => {
                    let pid = std::str::from_utf8(&rest[..end]).ok().and_then(|d| d.parse::<u32>().ok()).unwrap_or(0);
                    self.found.store(pid, Ordering::Release);
                    return false;
                }
                None => return rest.len() < 16,
            }
        }
        // A login banner or ssh's own warnings may come first; past this
        // much, the far side said nothing and never will.
        self.seen.len() < 16 * 1024
    }
}

fn read_loop(mut reader: File, term: Arc<FairMutex<Term<Proxy>>>, wake: Arc<AtomicBool>, proxy: Proxy, mut scan: Option<PidScan>) {
    let mut parser: Processor<StdSyncHandler> = Processor::new();
    let mut clusters = ClusterState::default();
    let mut buf = vec![0u8; 64 * 1024];
    let fd = reader.as_raw_fd();
    loop {
        let timeout = parser
            .sync_timeout()
            .sync_timeout()
            .map(|deadline| deadline.saturating_duration_since(Instant::now()).as_millis() as i32)
            .unwrap_or(-1);
        if !wait(fd, libc::POLLIN, timeout) && timeout >= 0 {
            let mut t = term.lock();
            parser.stop_sync(&mut Clustering { term: &mut t, state: &mut clusters });
            drop(t);
            notify(&wake, &proxy);
            continue;
        }
        match reader.read(&mut buf) {
            // EOF or EIO: the slave side closed, `tmux attach` is gone.
            Ok(0) => break,
            Ok(n) => {
                if let Some(s) = scan.as_mut() {
                    if !s.feed(&buf[..n]) {
                        scan = None;
                    }
                }
                let mut t = term.lock();
                parser.advance(&mut Clustering { term: &mut t, state: &mut clusters }, &buf[..n]);
                drop(t);
                notify(&wake, &proxy);
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => {}
            Err(_) => break,
        }
    }
    proxy.send_event(Event::Exit);
}

fn notify(wake: &AtomicBool, proxy: &Proxy) {
    if !wake.swap(true, Ordering::AcqRel) {
        proxy.send_event(Event::Wakeup);
    }
}

/// Copy the emulator's screen into `area` of the frame. Returns where the
/// cursor is, when it is shown.
pub fn draw(term: &Term<Proxy>, buf: &mut Buffer, area: Rect, truecolor: bool) -> Option<Position> {
    draw_from(term, 0, buf, area, truecolor)
}

/// The end of a pane's screen as `capture-pane -e` gave it: its last rows
/// that have something on them, cut at the right. For a pane drawn smaller
/// than it is, and never written to (`grid.rs`).
pub fn draw_captured(lines: &[String], cols: u16, buf: &mut Buffer, area: Rect, truecolor: bool) {
    let blank = |l: &String| {
        let mut rest = l.as_str();
        while let Some(at) = rest.find('\x1b') {
            if !rest[..at].trim().is_empty() {
                return false;
            }
            rest = rest[at..].find(|c: char| c.is_ascii_alphabetic()).map_or("", |end| &rest[at + end + 1..]);
        }
        rest.trim().is_empty()
    };
    let rows = lines.iter().rposition(|l| !blank(l)).map_or(0, |i| i + 1);
    if rows == 0 || area.width == 0 || area.height == 0 {
        return;
    }
    // Every row is fed, not only the ones drawn: colours carry over from
    // one captured line to the next. The width is the pane's own, or a long
    // line would wrap.
    let size = TermSize { cols: cols.max(area.width) as usize, lines: rows };
    let config = term::Config { scrolling_history: 0, ..Default::default() };
    // Nothing answers what a screen might ask: the other end is gone.
    let nobody = Proxy { tx: std::sync::mpsc::channel().0, generation: 0 };
    let mut term = Term::new(config, &size, nobody);
    let (mut parser, mut clusters): (Processor<StdSyncHandler>, _) = (Processor::new(), ClusterState::default());
    for (i, line) in lines[..rows].iter().enumerate() {
        let row = format!("\x1b[{};1H{line}", i + 1);
        parser.advance(&mut Clustering { term: &mut term, state: &mut clusters }, row.as_bytes());
    }
    draw_from(&term, rows.saturating_sub(area.height as usize) as i32, buf, area, truecolor);
    // Half a wide character at the edge would lie over what is beside it.
    for y in area.top()..area.bottom() {
        if let Some(cell) = buf.cell_mut((area.right() - 1, y)).filter(|c| unicode_width::UnicodeWidthStr::width(c.symbol()) > 1) {
            cell.set_symbol(" ");
        }
    }
}

/// `draw`, with the first `skip` rows left out.
fn draw_from(term: &Term<Proxy>, skip: i32, buf: &mut Buffer, area: Rect, truecolor: bool) -> Option<Position> {
    let content = term.renderable_content();
    let offset = content.display_offset as i32 - skip;
    for indexed in content.display_iter {
        let line = indexed.point.line.0 + offset;
        let col = indexed.point.column.0;
        if line < 0 || line as u16 >= area.height || col as u16 >= area.width {
            continue;
        }
        let Some(out) = buf.cell_mut((area.x + col as u16, area.y + line as u16)) else { continue };
        let cell = indexed.cell;
        out.reset();
        if cell.flags.intersects(Flags::WIDE_CHAR_SPACER) {
            // The right half of a wide character. ratatui skips the cell after
            // a wide symbol on its own, so a blank here is never drawn.
            out.set_bg(color(cell.bg, truecolor));
            continue;
        }
        let mut symbol = String::new();
        symbol.push(if cell.c < ' ' || cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
            ' '
        } else {
            cell.c
        });
        if let Some(extra) = cell.zerowidth() {
            symbol.extend(extra.iter());
        }
        out.set_symbol(&symbol);
        out.set_fg(color(cell.fg, truecolor));
        out.set_bg(color(cell.bg, truecolor));
        let mut modifier = Modifier::empty();
        let flags = cell.flags;
        if flags.contains(Flags::BOLD) {
            modifier |= Modifier::BOLD;
        }
        if flags.contains(Flags::DIM) {
            modifier |= Modifier::DIM;
        }
        if flags.contains(Flags::ITALIC) {
            modifier |= Modifier::ITALIC;
        }
        if flags.intersects(Flags::ALL_UNDERLINES) {
            modifier |= Modifier::UNDERLINED;
        }
        if flags.contains(Flags::INVERSE) {
            modifier |= Modifier::REVERSED;
        }
        if flags.contains(Flags::HIDDEN) {
            modifier |= Modifier::HIDDEN;
        }
        if flags.contains(Flags::STRIKEOUT) {
            modifier |= Modifier::CROSSED_OUT;
        }
        out.modifier = modifier;
    }
    let cursor = content.cursor;
    if !content.mode.contains(TermMode::SHOW_CURSOR) || cursor.shape == CursorShape::Hidden {
        return None;
    }
    let line = cursor.point.line.0 + offset;
    let col = cursor.point.column.0 as u16;
    if line < 0 || line as u16 >= area.height || col >= area.width {
        return None;
    }
    Some(Position { x: area.x + col, y: area.y + line as u16 })
}

/// The palette stays the outer terminal's: a named or indexed colour goes out
/// as an index, and the default colours as "default", so a pane looks exactly
/// like the terminal it is shown in.
fn color(c: AColor, truecolor: bool) -> Color {
    match c {
        AColor::Named(named) => match named as usize {
            n @ 0..=15 => Color::Indexed(n as u8),
            _ => match named {
                NamedColor::DimBlack => Color::Indexed(0),
                NamedColor::DimRed => Color::Indexed(1),
                NamedColor::DimGreen => Color::Indexed(2),
                NamedColor::DimYellow => Color::Indexed(3),
                NamedColor::DimBlue => Color::Indexed(4),
                NamedColor::DimMagenta => Color::Indexed(5),
                NamedColor::DimCyan => Color::Indexed(6),
                NamedColor::DimWhite => Color::Indexed(7),
                _ => Color::Reset,
            },
        },
        AColor::Indexed(i) => Color::Indexed(i),
        AColor::Spec(rgb) if truecolor => Color::Rgb(rgb.r, rgb.g, rgb.b),
        AColor::Spec(rgb) => Color::Indexed(nearest_256(rgb)),
    }
}

/// For a terminal that only has 256 colours: the nearest of the 6×6×6 cube or
/// the grey ramp.
pub fn nearest_256(rgb: Rgb) -> u8 {
    const STEPS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    let level = |v: u8| -> usize {
        STEPS
            .iter()
            .enumerate()
            .min_by_key(|(_, s)| (**s as i32 - v as i32).abs())
            .map(|(i, _)| i)
            .unwrap()
    };
    let (r, g, b) = (level(rgb.r), level(rgb.g), level(rgb.b));
    let cube = 16 + 36 * r + 6 * g + b;
    let cube_rgb = (STEPS[r], STEPS[g], STEPS[b]);
    let avg = (rgb.r as u32 + rgb.g as u32 + rgb.b as u32) / 3;
    let grey_index = if avg < 8 { 0 } else { ((avg - 8) / 10).min(23) };
    let grey_value = (8 + grey_index * 10) as u8;
    let dist = |(r2, g2, b2): (u8, u8, u8)| {
        let d = |a: u8, b: u8| (a as i32 - b as i32).pow(2);
        d(rgb.r, r2) + d(rgb.g, g2) + d(rgb.b, b2)
    };
    if dist((grey_value, grey_value, grey_value)) < dist(cube_rgb) {
        232 + grey_index as u8
    } else {
        cube as u8
    }
}

/// xterm's default for palette entry `index`, for a program that asks with
/// OSC 4. The outer terminal's own palette is not asked for.
pub fn xterm_palette(index: usize) -> Rgb {
    const BASE: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (205, 0, 0),
        (0, 205, 0),
        (205, 205, 0),
        (0, 0, 238),
        (205, 0, 205),
        (0, 205, 205),
        (229, 229, 229),
        (127, 127, 127),
        (255, 0, 0),
        (0, 255, 0),
        (255, 255, 0),
        (92, 92, 255),
        (255, 0, 255),
        (0, 255, 255),
        (255, 255, 255),
    ];
    let (r, g, b) = match index {
        0..=15 => BASE[index],
        16..=231 => {
            let i = index - 16;
            let step = |v: usize| if v == 0 { 0 } else { (55 + v * 40) as u8 };
            (step(i / 36), step((i / 6) % 6), step(i % 6))
        }
        _ => {
            let v = (8 + (index.min(255) - 232) * 10) as u8;
            (v, v, v)
        }
    };
    Rgb { r, g, b }
}
