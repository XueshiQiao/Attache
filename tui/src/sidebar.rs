//! The right-hand tool: one of three up at a time, chosen by the tabs in its
//! header row. Git is lazygit in an emulator of its own, opened on the
//! current window's folder. It is this program's child, not a tmux window —
//! inside tmux it would show up in every client's window list and outlive
//! attache there, the reason the Mac app's Git tool is its own process too.
//! PRs and Issues are the repository's on GitHub (`github.rs`).

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};

use crate::embed::{self, Embedded};
use crate::overlay::put;
use crate::{App, Drag, Focus, Layout};

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Tool {
    #[default]
    Git,
    Prs,
    Issues,
}

/// The tabs, left to right, and what each is called.
pub const TOOLS: [(Tool, &str); 3] = [(Tool::Git, "Git"), (Tool::Prs, "PRs"), (Tool::Issues, "Issues")];

#[derive(Default)]
pub struct Sidebar {
    /// Which tool is up. Authored here: tmux has no opinion about it.
    pub tool: Tool,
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

/// The Git tool's command: `git_tool_command` in `~/.config/attache-tui.toml`
/// when set, read each time the tool starts, else lazygit. The first word is
/// the program, found by its full path.
fn git_tool_command() -> (String, Vec<String>) {
    let configured = crate::settings::load().git_tool_command.unwrap_or_else(|| "lazygit".into());
    let mut words = configured.split_whitespace().map(str::to_string);
    let program = words.next().unwrap_or_else(|| "lazygit".into());
    (program, words.collect())
}

impl App {
    /// A tool's key, button or menu item: puts that tool up with the
    /// keyboard in it, or closes the right side when it is up already.
    pub fn show_tool(&mut self, tool: Tool) {
        if self.side_open && self.side.tool == tool {
            self.close_side();
        } else {
            self.switch_tool(tool);
        }
    }

    pub fn close_side(&mut self) {
        self.side_open = false;
        self.side.term = None;
        self.side.path = None;
        self.focus = Focus::Tmux;
        self.cursor_style = None;
        self.relayout();
    }

    /// Put `tool` up, opening the right side if it is closed.
    pub fn switch_tool(&mut self, tool: Tool) {
        let was_open = self.side_open;
        if was_open && self.side.tool == tool {
            self.focus = Focus::Side;
            return;
        }
        self.side_open = true;
        self.side.tool = tool;
        self.focus = Focus::Side;
        match tool {
            Tool::Git => self.start_side(),
            Tool::Prs | Tool::Issues => {
                // One tool up means one tool running: lazygit behind another
                // tab would go on fetching on its own timer with nobody
                // looking at it. It starts again, in a moment, when asked for.
                self.side.term = None;
                self.side.path = None;
                self.side.message = None;
                self.github_show(!was_open);
            }
        }
        self.cursor_style = None;
        self.relayout();
    }

    /// Each tab's cells in the header row, with the count it carries: how
    /// many pull requests and issues are open, once GitHub has said.
    fn side_tabs(&self, side: Rect) -> Vec<(Rect, Tool, String)> {
        let mut x = side.x;
        let mut tabs = Vec::new();
        for (tool, name) in TOOLS {
            let count = match (tool, &self.github.repo) {
                (Tool::Prs, Some(repo)) => format!(" {}", repo.open_prs),
                (Tool::Issues, Some(repo)) => format!(" {}", repo.open_issues),
                _ => String::new(),
            };
            let label = format!(" {name}{count} ");
            let width = label.chars().count() as u16;
            tabs.push((Rect { x, y: side.y, width, height: 1 }, tool, label));
            x += width + 1;
        }
        tabs
    }

    /// Start lazygit in the current window's folder. A previous one, if
    /// any, is hung up first (dropping it closes its pty).
    fn start_side(&mut self) {
        self.side.term = None;
        if self.h.tmux.is_remote() {
            return self.start_remote_side();
        }
        let (name, args) = git_tool_command();
        let found = if name.contains('/') { Some(PathBuf::from(&name)).filter(|p| p.is_file()) } else { find_on_path(&name) };
        let Some(program) = found else {
            self.side.message = Some(format!("{name} was not found. Install it, or set git_tool_command in ~/.config/attache-tui.toml."));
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

    /// The Git tool on a remote host: its command run there by the login
    /// shell, in the window's folder, on a pty over ssh. The command is the person's own text from
    /// their settings, so it goes to that host's shell as written; the
    /// folder is tmux's and is quoted.
    fn start_remote_side(&mut self) {
        let Some(ssh) = self.h.tmux.ssh.clone() else { return };
        let command = self
            .h.config
            .as_ref()
            .and_then(|h| h.git_tool_command.clone())
            .or_else(|| crate::settings::load().git_tool_command)
            .unwrap_or_else(|| "lazygit".into());
        let Some(path) = self.current_window().map(|w| w.path.clone()).filter(|p| p.starts_with('/')) else {
            self.side.message = Some("This window has no folder.".into());
            return;
        };
        let Some(body) = self.layout().side_body() else { return };
        let generation = self.take_generation();
        // Through the host's login shell: a command ssh runs directly gets
        // a PATH without what the person's profile adds — measured
        // 2026-12-05, `command -v lazygit` found nothing that way and
        // Homebrew's lazygit through `$SHELL -lc`.
        let script = format!("cd {} && exec {command}", crate::remote::quote(&path));
        let script = format!("exec \"$SHELL\" -lc {}", crate::remote::quote(&script));
        match Embedded::spawn_program(
            crate::remote::SSH.into(),
            ssh.argv(&script, true),
            None,
            body.width.max(1),
            body.height.max(1),
            self.cell_px,
            generation,
            self.events.clone(),
        ) {
            Ok(term) => {
                self.side.term = Some(term);
                self.side.path = Some(path);
                self.side.message = None;
            }
            Err(e) => self.side.message = Some(format!("could not start ssh: {e}")),
        }
    }

    /// Keep the tool on the current window's folder: a different folder
    /// starts it again there. Only on a fresh list from tmux, never on a
    /// timer.
    pub fn follow_window(&mut self) {
        if !self.side_open {
            return;
        }
        if self.side.tool != Tool::Git {
            return self.github_follow();
        }
        if self.side.term.is_none() {
            return;
        }
        let path = self.current_window().map(|w| w.path.clone()).filter(|p| self.is_folder(p));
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
    pub fn draw_side(&mut self, buf: &mut Buffer, side: Rect, body: Rect) -> Option<Position> {
        let focused = self.focus == Focus::Side;
        let dim = Style::new().fg(Color::Indexed(244));
        let mut x = side.x;
        for (rect, tool, label) in self.side_tabs(side) {
            let style = match (tool == self.side.tool, focused) {
                (true, true) => Style::new().add_modifier(Modifier::REVERSED),
                (true, false) => Style::new().add_modifier(Modifier::BOLD),
                _ => dim,
            };
            x = rect.x;
            put(buf, &mut x, side.y, side.right().saturating_sub(3), &label, style);
        }
        if let (Tool::Git, Some(path)) = (self.side.tool, &self.side.path) {
            let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            put(buf, &mut x, side.y, side.right().saturating_sub(3), &format!("  {name}"), dim);
        }
        let mut cx = side.right().saturating_sub(2);
        put(buf, &mut cx, side.y, side.right(), "×", dim);
        if self.side.tool != Tool::Git {
            self.draw_github(buf, body, focused && self.overlay.is_none() && !self.prefix_pending);
            return None;
        }
        match &self.side.term {
            Some(term) => {
                let term = term.term.lock();
                let at = embed::draw(&term, buf, body, self.outer.truecolor);
                if focused { at } else { None }
            }
            None => {
                let mut x = body.x + 1;
                let text = self.side.message.as_deref().unwrap_or("");
                put(buf, &mut x, body.y + 1, body.right(), text, dim);
                None
            }
        }
    }

    pub fn side_mouse(&mut self, mouse: MouseEvent, side: Rect, layout: &Layout) {
        let Some(body) = layout.side_body() else { return };
        if mouse.row == side.y {
            if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
                let at = Position { x: mouse.column, y: mouse.row };
                let tab = self.side_tabs(side).into_iter().find(|(r, _, _)| r.contains(at)).map(|(_, tool, _)| tool);
                if mouse.column + 3 >= side.right() {
                    self.close_side();
                } else if let Some(tool) = tab {
                    self.switch_tool(tool);
                } else {
                    self.focus = Focus::Side;
                }
            }
            return;
        }
        if self.side.tool != Tool::Git {
            return self.github_mouse(mouse);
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
