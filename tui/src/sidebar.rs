//! The right-hand tool. One tool so far, Git: lazygit in an emulator of its
//! own, opened on the current window's folder. It is this program's child,
//! not a tmux window — inside tmux it would show up in every client's window
//! list and outlive attache there, the reason the Mac app's Git tool is its
//! own process too.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};

use crate::embed::{self, Embedded};
use crate::overlay::put;
use crate::{App, Drag, Focus, Layout};

#[derive(Default)]
pub struct Sidebar {
    pub term: Option<Embedded>,
    /// The folder lazygit was started in.
    pub path: Option<String>,
    /// Shown instead of the tool when it is not running.
    pub message: Option<String>,
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(name)).find(|p| {
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

/// The Git tool's command: `git_tool_command` in `~/.config/attache.toml`
/// when set — the Mac app's setting, read and never written here — else
/// lazygit. The first word is the program, found by its full path.
fn git_tool_command() -> (String, Vec<String>) {
    let configured = std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".config/attache.toml"))
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|t| t.get("git_tool_command").and_then(|v| v.as_str()).map(str::to_string))
        .filter(|c| !c.trim().is_empty())
        .unwrap_or_else(|| "lazygit".into());
    let mut words = configured.split_whitespace().map(str::to_string);
    let program = words.next().unwrap_or_else(|| "lazygit".into());
    (program, words.collect())
}

impl App {
    pub fn toggle_side(&mut self) {
        if self.side_open {
            self.side_open = false;
            self.side.term = None;
            self.side.path = None;
            self.focus = Focus::Tmux;
        } else {
            self.side_open = true;
            self.focus = Focus::Side;
            self.start_side();
        }
        self.cursor_style = None;
        self.relayout();
    }

    /// Start lazygit in the current window's folder. A previous one, if
    /// any, is hung up first (dropping it closes its pty).
    fn start_side(&mut self) {
        self.side.term = None;
        let (name, args) = git_tool_command();
        let found = if name.contains('/') { Some(PathBuf::from(&name)).filter(|p| p.is_file()) } else { find_on_path(&name) };
        let Some(program) = found else {
            self.side.message = Some(format!("{name} was not found. Install it, or set git_tool_command in ~/.config/attache.toml."));
            return;
        };
        let path = self.current_window().map(|w| w.path.clone()).filter(|p| std::path::Path::new(p).is_dir());
        let Some(body) = self.layout().side_body() else { return };
        let generation = self.take_generation();
        match Embedded::spawn_program(
            program.to_string_lossy().into_owned(),
            args,
            path.clone().map(PathBuf::from),
            body.width.max(1),
            body.height.max(1),
            self.cell_px,
            generation,
            self.events.clone(),
        ) {
            Ok(term) => {
                self.side.term = Some(term);
                self.side.path = path;
                self.side.message = None;
            }
            Err(e) => self.side.message = Some(format!("could not start lazygit: {e}")),
        }
    }

    /// Keep the tool on the current window's folder: a different folder
    /// starts it again there. Only on a fresh list from tmux, never on a
    /// timer.
    pub fn follow_window(&mut self) {
        if !self.side_open || self.side.term.is_none() {
            return;
        }
        let path = self.current_window().map(|w| w.path.clone()).filter(|p| std::path::Path::new(p).is_dir());
        if path.is_some() && path != self.side.path {
            self.start_side();
        }
    }

    /// lazygit quit (its own `q`): the tool goes away with it.
    pub fn on_side_exit(&mut self) {
        self.side.term = None;
        self.side.path = None;
        self.side.message = Some("lazygit has quit. Click here to start it again.".into());
        if self.focus == Focus::Side {
            self.focus = Focus::Tmux;
        }
    }

    /// The header (tabs, the folder, a close button) and the tool. Returns
    /// where the cursor goes when the tool has the keyboard.
    pub fn draw_side(&self, buf: &mut Buffer, side: Rect, body: Rect) -> Option<Position> {
        let focused = self.focus == Focus::Side;
        let mut x = side.x;
        let tab = if focused { Style::new().add_modifier(Modifier::REVERSED) } else { Style::new().add_modifier(Modifier::BOLD) };
        put(buf, &mut x, side.y, side.right(), " Git ", tab);
        if let Some(path) = &self.side.path {
            let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            put(buf, &mut x, side.y, side.right().saturating_sub(3), &format!("  {name}"), Style::new().fg(Color::Indexed(244)));
        }
        let mut cx = side.right().saturating_sub(2);
        put(buf, &mut cx, side.y, side.right(), "×", Style::new().fg(Color::Indexed(244)));
        match &self.side.term {
            Some(term) => {
                let term = term.term.lock();
                let at = embed::draw(&term, buf, body, self.outer.truecolor);
                if focused { at } else { None }
            }
            None => {
                let mut x = body.x + 1;
                let text = self.side.message.as_deref().unwrap_or("");
                put(buf, &mut x, body.y + 1, body.right(), text, Style::new().fg(Color::Indexed(244)));
                None
            }
        }
    }

    pub fn side_mouse(&mut self, mouse: MouseEvent, side: Rect, layout: &Layout) {
        let Some(body) = layout.side_body() else { return };
        if mouse.row == side.y {
            if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
                if mouse.column + 3 >= side.right() {
                    self.toggle_side();
                } else {
                    self.focus = Focus::Side;
                }
            }
            return;
        }
        if self.side.term.is_none() {
            if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
                self.focus = Focus::Side;
                self.start_side();
            }
            return;
        }
        if let MouseEventKind::Down(_) = mouse.kind {
            self.focus = Focus::Side;
            self.drag = Drag::Side;
        }
        self.mouse_to_term(Focus::Side, body, mouse);
    }
}
