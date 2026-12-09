//! The right-hand tool: one up at a time, chosen by the tabs in its header
//! row. Git, PRs and Issues are built in; any terminal program can be added
//! as a `[[tool]]` (`docs/tui-tools.md`). Git and the added tools are
//! programs in an emulator of their own, this program's children and not
//! tmux windows — inside tmux they would show up in every client's window
//! list and outlive attache there, the reason the Mac app's Git tool is its
//! own process too. PRs and Issues are the repository's on GitHub
//! (`github.rs`).
//!
//! A program out of sight is paused (SIGSTOP on its process group), not
//! ended: a `host` or `local` tool must not restart when the window
//! changes, and a hidden one must not go on redrawing or fetching for
//! nobody. A folder tool keeps a few paused copies, one per folder.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Instant;

use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use unicode_width::UnicodeWidthStr;

use crate::embed::{self, Embedded};
use crate::overlay::{Menu, MenuItem, put};
use crate::settings::{Scope, ToolConfig};
use crate::{Action, App, Drag, Focus, Layout, MenuFor, Overlay};

#[derive(Clone, PartialEq, Debug, Default)]
pub enum Tool {
    #[default]
    Git,
    Prs,
    Issues,
    /// A `[[tool]]` block, by its name.
    Custom(String),
}

impl Tool {
    pub fn is_github(&self) -> bool {
        matches!(self, Tool::Prs | Tool::Issues)
    }

    pub fn label(&self) -> &str {
        match self {
            Tool::Git => "Git",
            Tool::Prs => "PRs",
            Tool::Issues => "Issues",
            Tool::Custom(name) => name,
        }
    }

    /// Which tool a copy belongs to, as part of its key: a `[[tool]]` may
    /// be called anything, so it never collides with a built-in's.
    fn id(&self) -> String {
        match self {
            Tool::Custom(name) => format!("tool:{name}"),
            other => other.label().to_string(),
        }
    }
}

/// A folder tool keeps at most this many copies, the one shown included.
const FOLDER_COPIES: usize = 3;

/// How long a new copy is still starting. A program asks the terminal
/// things as it starts and gives up waiting after about a second (yazi:
/// "Terminal response timeout"); paused in the middle, it gives up as soon
/// as it is continued, and the answers then arrive as typed keys — the `;`
/// in `11;rgb:…` opened yazi's shell prompt. Measured with yazi 26.1 on
/// 2026-12-09: a window passed through 10–50 ms after the copy started did
/// it every time. A copy that young holds nothing worth keeping, so it is
/// ended rather than paused.
const STARTING: std::time::Duration = std::time::Duration::from_secs(3);

/// A copy out of sight.
struct Parked {
    tool: String,
    key: String,
    context: Option<String>,
    /// Always there; an Option only so `resume` can take it out of a copy
    /// whose `Drop` then has nothing to continue.
    term: Option<Embedded>,
    folder_scope: bool,
    /// Stopped, as opposed to left running (`keep_running`).
    paused: bool,
    since: Instant,
}

impl Drop for Parked {
    /// A stopped process holds a SIGHUP pending until it runs again, so
    /// the hang-up that dropping its pty sends would never be acted on and
    /// its reaper would wait for ever. Continued first, then hung up.
    fn drop(&mut self) {
        if let (true, Some(term)) = (self.paused, &self.term) {
            term.signal_group(libc::SIGCONT);
        }
    }
}

#[derive(Default)]
pub struct Sidebar {
    /// Which tool is up. Authored here: tmux has no opinion about it.
    pub tool: Tool,
    /// The copy on screen.
    pub term: Option<Embedded>,
    /// Which copy `term` is: the tool and what it follows.
    key: Option<String>,
    /// What the shown copy follows, as the header says it.
    context: Option<String>,
    folder_scope: bool,
    keep_running: bool,
    /// When the shown copy was started; None for one continued from paused,
    /// which was past starting when it was paused.
    started: Option<Instant>,
    /// The shown program quit: its last screen stays, and Enter or a click
    /// runs it again.
    exited: bool,
    /// Shown instead of the tool when it is not running.
    pub message: Option<String>,
    /// A click on the message looks this tool's full path up on this host:
    /// (tool name, host name).
    look_up: Option<(String, String)>,
    parked: Vec<Parked>,
    /// The `[[tool]]` blocks, read at start and again after a change.
    pub tools: Vec<ToolConfig>,
}

impl Sidebar {
    pub fn with_tools(tools: Vec<ToolConfig>) -> Sidebar {
        Sidebar { tools, ..Default::default() }
    }

    /// Every copy, shown and paused, ended: at a restart.
    pub fn end_all(&mut self) {
        self.term = None;
        self.key = None;
        self.parked.clear();
    }
}

/// What the current window wants the shown tool to be.
enum Want {
    /// Whatever is shown stays: a folder tool on a window with no folder.
    Keep,
    /// A line in the tool's place, and what a click on it looks up.
    Say(String, Option<(String, String)>),
    Run(Launch),
}

struct Launch {
    key: String,
    context: Option<String>,
    program: String,
    args: Vec<String>,
    cwd: Option<PathBuf>,
    folder_scope: bool,
    keep_running: bool,
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(name)).find(|p| {
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

/// The Git tool's command: `git_tool_command` in `~/.config/attache/config.toml`
/// when set, read each time the tool starts, else lazygit. The first word is
/// the program, found by its full path.
fn git_tool_command() -> (String, Vec<String>) {
    let configured = crate::settings::load().git_tool_command.unwrap_or_else(|| "lazygit".into());
    let mut words = configured.split_whitespace().map(str::to_string);
    let program = words.next().unwrap_or_else(|| "lazygit".into());
    (program, words.collect())
}

fn folder_name(path: &str) -> String {
    std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string())
}

/// `program` and its arguments for a host's login shell, in `folder` when
/// there is one. The folder is tmux's text and the rest the person's, so
/// every word is quoted. Through the login shell because a command ssh runs
/// directly gets a PATH and an environment without what the person's
/// profile adds — measured 2026-12-05, `command -v lazygit` found nothing
/// that way and Homebrew's lazygit through `$SHELL -lc`.
fn remote_script(folder: Option<&str>, command: &str) -> String {
    let script = match folder {
        Some(folder) => format!("cd {} && exec {command}", crate::remote::quote(folder)),
        None => format!("exec {command}"),
    };
    format!("exec \"$SHELL\" -lc {}", crate::remote::quote(&script))
}

/// Finds `name`'s full path on `host` ("local" for this machine). Off the
/// main thread: it stats every PATH folder here, and asks over ssh there.
/// A full path is checked, not searched. The path keeps its symlink:
/// `/opt/homebrew/bin/htop` survives `brew upgrade`, the Cellar path does not.
pub fn look_up_program(name: &str, host: &str, ssh: Option<&crate::remote::Ssh>) -> Result<String, String> {
    if host == "local" {
        if name.starts_with('/') {
            let ok = std::fs::metadata(name).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
            return if ok { Ok(name.to_string()) } else { Err(format!("{name} is not a program on this machine")) };
        }
        return find_on_path(name)
            .map(|p| p.to_string_lossy().into_owned())
            .ok_or_else(|| format!("{name} was not found on this machine"));
    }
    let ssh = ssh.ok_or_else(|| format!("{host} is not connected"))?;
    // The login shell, for the PATH the person's profile makes; a profile
    // that prints a greeting is why only a line that is a full path counts.
    let probe = if name.starts_with('/') {
        format!("test -x {0} && test -f {0} && printf '%s\\n' {0}", crate::remote::quote(name))
    } else {
        format!("command -v {}", crate::remote::quote(name))
    };
    let out = ssh.script(&format!("exec \"$SHELL\" -lc {}", crate::remote::quote(&probe)))?;
    out.lines()
        .map(str::trim)
        .rfind(|l| l.starts_with('/') && !l.chars().any(char::is_control))
        .map(str::to_string)
        .ok_or_else(|| format!("{name} was not found on {host}"))
}

impl App {
    /// Every tool, in the order the tabs show them: what follows the
    /// folder, then what follows the host, then what stays on this machine.
    pub fn tool_list(&self) -> Vec<(Tool, Scope)> {
        let mut out = vec![(Tool::Git, Scope::Folder), (Tool::Prs, Scope::Folder), (Tool::Issues, Scope::Folder)];
        for scope in Scope::ALL {
            out.extend(self.side.tools.iter().filter(|t| t.scope == scope).map(|t| (Tool::Custom(t.name.clone()), scope)));
        }
        out
    }

    /// A tool's key, button or menu item: puts that tool up with the
    /// keyboard in it, or closes the right side when it is up already.
    pub fn show_tool(&mut self, tool: Tool) {
        if self.side_open && self.side.tool == tool {
            self.close_side();
        } else {
            self.switch_tool(tool);
        }
    }

    /// The right side goes away; the program on it is paused, not ended,
    /// so opening it again is instant.
    pub fn close_side(&mut self) {
        self.side_open = false;
        self.park_shown();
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
        self.park_shown();
        self.side_open = true;
        self.side.tool = tool.clone();
        self.focus = Focus::Side;
        if tool.is_github() {
            self.github_show(!was_open);
        } else {
            self.show_wanted(true);
        }
        self.cursor_style = None;
        self.relayout();
    }

    /// The tools menu: every tool, grouped by what it follows, and Add Tool….
    pub fn open_tools_menu(&mut self, at: Position) {
        let mut menu = Menu::new(at);
        let items = self.tools_menu();
        menu.on_key(&items, &KeyEvent::from(KeyCode::Down));
        self.overlay = Some(Overlay::Menu(menu, MenuFor::Tools, None));
    }

    pub fn tools_menu(&self) -> Vec<MenuItem> {
        let mut items = Vec::new();
        let mut last = None;
        for (tool, scope) in self.tool_list() {
            if last != Some(scope) {
                if last.is_some() {
                    items.push(MenuItem::separator());
                }
                items.push(MenuItem::disabled(match scope {
                    Scope::Folder => "Follow the window's folder",
                    Scope::Host => "Follow the window's host",
                    Scope::Local => "On this machine",
                }));
                last = Some(scope);
            }
            let up = self.side_open && self.side.tool == tool;
            let name = match &tool {
                Tool::Git => "Git".to_string(),
                Tool::Prs => "Pull Requests".to_string(),
                Tool::Issues => "Issues".to_string(),
                Tool::Custom(name) => name.clone(),
            };
            let mut item = MenuItem::action(format!("{} {name}", if up { "Close" } else { "Open" }), Action::ShowTool(tool.clone()));
            item.hint = match tool {
                Tool::Git => Some("g".into()),
                Tool::Prs => Some("P".into()),
                Tool::Issues => Some("i".into()),
                Tool::Custom(_) => None,
            };
            items.push(item);
        }
        items.push(MenuItem::separator());
        items.push(MenuItem::action("Add Tool…", Action::AddTool));
        items
    }

    // MARK: copies

    /// Takes the shown copy off screen: paused and kept, unless it had
    /// quit (then ended). A folder tool keeps only its latest few.
    fn park_shown(&mut self) {
        let key = self.side.key.take();
        let context = self.side.context.take();
        let exited = std::mem::take(&mut self.side.exited);
        self.side.message = None;
        self.side.look_up = None;
        let Some(term) = self.side.term.take() else { return };
        let Some(key) = key.filter(|_| !exited) else { return };
        let paused = !self.side.keep_running;
        if paused && self.side.started.take().is_some_and(|t| t.elapsed() < STARTING) {
            // Dropping it hangs it up, off the main thread.
            drop(term);
            return;
        }
        if paused {
            term.signal_group(libc::SIGSTOP);
        }
        let tool = key.split('\u{1}').next().unwrap_or("").to_string();
        let folder_scope = self.side.folder_scope;
        self.side.parked.push(Parked { tool: tool.clone(), key, context, term: Some(term), folder_scope, paused, since: Instant::now() });
        if folder_scope {
            // The one shown counts too, so FOLDER_COPIES - 1 waiting.
            loop {
                let same: Vec<usize> = (0..self.side.parked.len()).filter(|&i| self.side.parked[i].tool == tool).collect();
                if same.len() < FOLDER_COPIES {
                    break;
                }
                let oldest = same.into_iter().min_by_key(|&i| self.side.parked[i].since).unwrap();
                self.side.parked.remove(oldest);
            }
        }
    }

    /// Makes the shown copy the one the current window wants: kept when it
    /// already is (htop and macmon never restart on a window change), a
    /// paused one continued, or a new one started. `asked` when the person
    /// put the tool up just now: a folder tool with no folder then still
    /// starts.
    fn show_wanted(&mut self, asked: bool) {
        let want = self.wanted();
        match want {
            Want::Keep if self.side.term.is_some() || !asked => {}
            Want::Keep => self.side.message = Some("This window has no folder.".into()),
            Want::Say(message, look_up) => {
                self.park_shown();
                self.side.message = Some(message);
                self.side.look_up = look_up;
            }
            Want::Run(launch) => {
                if self.side.key.as_deref() == Some(launch.key.as_str()) && self.side.term.is_some() && !self.side.exited {
                    return;
                }
                self.park_shown();
                match self.side.parked.iter().position(|p| p.key == launch.key) {
                    Some(i) => self.resume(i),
                    None => self.launch(launch),
                }
            }
        }
    }

    fn resume(&mut self, i: usize) {
        let mut parked = self.side.parked.remove(i);
        let paused = parked.paused;
        self.side.key = Some(parked.key.clone());
        self.side.context = parked.context.clone();
        self.side.folder_scope = parked.folder_scope;
        self.side.keep_running = !paused;
        self.side.started = None;
        let Some(mut term) = parked.term.take() else { return };
        drop(parked);
        let Some(body) = self.layout().side_body() else {
            self.side.term = Some(term);
            return;
        };
        if paused {
            term.signal_group(libc::SIGCONT);
        }
        term.wake_pending.store(false, std::sync::atomic::Ordering::Release);
        // A program that was paused has drawn nothing since; a resize sends
        // it SIGWINCH by itself, and when the size did not change one is
        // sent here, which every full-screen program answers by redrawing.
        let (cols, lines) = (body.width.max(1), body.height.max(1));
        if (term.cols, term.lines) == (cols, lines) {
            term.signal_group(libc::SIGWINCH);
        } else {
            term.resize(cols, lines, self.cell_px);
        }
        self.side.term = Some(term);
    }

    fn launch(&mut self, launch: Launch) {
        let Some(body) = self.layout().side_body() else { return };
        let generation = self.take_generation();
        let name = std::path::Path::new(&launch.program).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        match Embedded::spawn_program(
            launch.program,
            launch.args,
            launch.cwd,
            body.width.max(1),
            body.height.max(1),
            self.cell_px,
            generation,
            self.events.clone(),
        ) {
            Ok(term) => {
                self.side.term = Some(term);
                self.side.key = Some(launch.key);
                self.side.context = launch.context;
                self.side.folder_scope = launch.folder_scope;
                self.side.keep_running = launch.keep_running;
                self.side.started = Some(Instant::now());
                self.side.message = None;
                self.side.look_up = None;
            }
            Err(e) => self.side.message = Some(format!("could not start {name}: {e}")),
        }
    }

    /// What the shown tool should be for the current window.
    fn wanted(&self) -> Want {
        let host = self.h.name.clone();
        let remote = self.h.tmux.is_remote();
        let folder = self.current_window().map(|w| w.path.clone()).filter(|p| self.is_folder(p));
        let tool = self.side.tool.clone();
        let id = tool.id();
        let key = |follows: &str| format!("{id}\u{1}{follows}");
        let host_title = || {
            self.h.config.as_ref().and_then(|c| c.label.clone()).unwrap_or_else(|| crate::default_title(&host))
        };
        match &tool {
            Tool::Prs | Tool::Issues => Want::Keep,
            Tool::Git => {
                if remote {
                    let Some(path) = folder else { return Want::Keep };
                    let Some(ssh) = self.h.tmux.ssh.clone() else { return Want::Keep };
                    // The person's own text from their settings, so it goes
                    // to that host's shell as written.
                    let command = self
                        .h.config
                        .as_ref()
                        .and_then(|h| h.git_tool_command.clone())
                        .or_else(|| crate::settings::load().git_tool_command)
                        .unwrap_or_else(|| "lazygit".into());
                    return Want::Run(Launch {
                        key: key(&format!("{host}\u{1}{path}")),
                        context: Some(folder_name(&path)),
                        program: crate::remote::SSH.into(),
                        args: ssh.argv(&remote_script(Some(&path), &command), true),
                        cwd: None,
                        folder_scope: true,
                        keep_running: false,
                    });
                }
                let (name, args) = git_tool_command();
                let found = if name.contains('/') { Some(PathBuf::from(&name)).filter(|p| p.is_file()) } else { find_on_path(&name) };
                let Some(program) = found else {
                    return Want::Say(
                        format!("{name} was not found. Install it, or set git_tool_command in ~/.config/attache/config.toml."),
                        None,
                    );
                };
                if folder.is_none() && self.side.term.is_some() {
                    return Want::Keep;
                }
                Want::Run(Launch {
                    key: key(&format!("{host}\u{1}{}", folder.clone().unwrap_or_default())),
                    context: folder.as_deref().map(folder_name),
                    program: program.to_string_lossy().into_owned(),
                    args,
                    cwd: folder.map(PathBuf::from),
                    folder_scope: true,
                    keep_running: false,
                })
            }
            Tool::Custom(name) => {
                let Some(config) = self.side.tools.iter().find(|t| &t.name == name) else {
                    return Want::Say(format!("There is no tool named {name} in ~/.config/attache/config.toml any more."), None);
                };
                let home = std::env::var_os("HOME").map(PathBuf::from);
                let local = |program: &str, cwd: Option<PathBuf>, key: String, context: Option<String>| {
                    Want::Run(Launch {
                        key,
                        context,
                        program: program.to_string(),
                        args: config.args.clone(),
                        cwd,
                        folder_scope: config.scope == Scope::Folder,
                        keep_running: config.keep_running,
                    })
                };
                let missing = |on: &str, title: String| {
                    Want::Say(
                        format!(
                            "{name} has no full path on {title} yet. Click here (or press Enter) to look it up there; \
                             the path is written into ~/.config/attache/config.toml."
                        ),
                        Some((name.clone(), on.to_string())),
                    )
                };
                if config.scope == Scope::Local {
                    let Some(program) = config.program.as_deref() else { return missing("local", "this machine".into()) };
                    return local(program, home, key(""), Some("this machine".into()));
                }
                let (follows, context, cwd_folder) = match config.scope {
                    Scope::Folder => {
                        let Some(path) = folder else { return Want::Keep };
                        (format!("{host}\u{1}{path}"), Some(folder_name(&path)), Some(path))
                    }
                    _ => (host.clone(), Some(host_title()), None),
                };
                let Some(program) = config.program_for(&host) else { return missing(&host, host_title()) };
                if !remote {
                    return local(program, cwd_folder.map(PathBuf::from).or(home), key(&follows), context);
                }
                let Some(ssh) = self.h.tmux.ssh.clone() else { return Want::Keep };
                let command = crate::remote::line(&std::iter::once(program.to_string()).chain(config.args.iter().cloned()).collect::<Vec<_>>());
                Want::Run(Launch {
                    key: key(&follows),
                    context,
                    program: crate::remote::SSH.into(),
                    args: ssh.argv(&remote_script(cwd_folder.as_deref(), &command), true),
                    cwd: None,
                    folder_scope: config.scope == Scope::Folder,
                    keep_running: config.keep_running,
                })
            }
        }
    }

    /// The shown program, ended and started again: Enter or a click after
    /// it quit, or on a line that says it is not running.
    fn run_again(&mut self) {
        if let Some((name, host)) = self.side.look_up.clone() {
            return self.look_up_tool(&name, &host);
        }
        self.side.term = None;
        self.side.key = None;
        self.side.exited = false;
        self.show_wanted(true);
    }

    /// Keep the tool on what it follows: a different folder or host shows
    /// the copy for it. Only on a fresh list from tmux, never on a timer.
    pub fn follow_window(&mut self) {
        if !self.side_open {
            return;
        }
        if self.side.tool.is_github() {
            return self.github_follow();
        }
        self.show_wanted(false);
    }

    /// Another host came to the front: what the tool showed was the other
    /// host's, unless it stays on this machine.
    pub fn tool_after_host_switch(&mut self) {
        if !self.side_open {
            return;
        }
        if self.side.tool.is_github() {
            return self.github_show(true);
        }
        let local = matches!(&self.side.tool, Tool::Custom(n) if self.side.tools.iter().any(|t| &t.name == n && t.scope == Scope::Local));
        if !local {
            self.park_shown();
        }
        self.show_wanted(false);
    }

    /// The shown program quit (lazygit's own `q`): its last screen stays.
    pub fn on_side_exit(&mut self) {
        self.side.exited = true;
    }

    /// An event from a paused copy's terminal: `true` when it was one.
    pub fn parked_term_event(&mut self, generation: u64, event: &alacritty_terminal::event::Event) -> bool {
        use alacritty_terminal::event::Event as TermEvent;
        let Some(i) = self.side.parked.iter().position(|p| p.term.as_ref().is_some_and(|t| t.generation == generation)) else { return false };
        match event {
            TermEvent::ChildExit(_) | TermEvent::Exit => {
                self.side.parked.remove(i);
            }
            TermEvent::PtyWrite(text) => {
                if let Some(t) = self.side.parked[i].term.as_mut() {
                    t.write(text.clone().into_bytes());
                }
            }
            TermEvent::Wakeup => {
                if let Some(t) = self.side.parked[i].term.as_ref() {
                    t.wake_pending.store(false, std::sync::atomic::Ordering::Release);
                }
            }
            _ => {}
        }
        true
    }

    /// A key for the tool while it is not running: Enter runs it again (or
    /// looks its path up). `true` when the key was taken.
    pub fn side_key_when_stopped(&mut self, key: &KeyEvent) -> bool {
        if self.side.term.is_some() && !self.side.exited {
            return false;
        }
        if key.code == KeyCode::Enter {
            self.run_again();
        }
        true
    }

    // MARK: Add Tool…

    /// The tool `name`'s full path on `host`, looked up there and written
    /// into the settings file, then the tool shown again.
    fn look_up_tool(&mut self, name: &str, host: &str) {
        let Some(config) = self.side.tools.iter().find(|t| t.name == name) else { return };
        let Some(program) = config.program_name() else { return };
        let ssh = self.host_ref(host).and_then(|h| h.tmux.ssh.clone());
        self.side.message = Some(format!("Looking for {program} on {}…", crate::default_title(host)));
        self.side.look_up = None;
        let (name, host) = (name.to_string(), host.to_string());
        self.off_main(
            move || {
                let path = look_up_program(&program, &host, ssh.as_ref())?;
                crate::settings::edit_file(|text| crate::settings::with_tool_path(text, &name, &host, &path))?;
                Ok::<_, String>(path)
            },
            move |app, result| {
                match result {
                    Ok(_) => app.reload_tools(),
                    Err(why) => {
                        app.side.message = Some(format!("{why}. Click here (or press Enter) to try again."));
                        app.side.look_up = Some((app.side.tool.label().to_string(), app.h.name.clone()));
                        return;
                    }
                }
                app.side.message = None;
                if app.side_open && !app.side.tool.is_github() {
                    app.show_wanted(true);
                }
            },
        );
    }

    /// The `[[tool]]` blocks read again. A copy whose tool is gone ends.
    pub fn reload_tools(&mut self) {
        let settings = crate::settings::load();
        let problems: Vec<String> = settings.problems.iter().filter(|p| p.contains("tool")).cloned().collect();
        if let Some(problem) = problems.first() {
            self.status = Some((format!("config.toml {problem}"), true));
        }
        self.side.tools = settings.tools;
        let names: Vec<String> = self.side.tools.iter().map(|t| format!("tool:{}", t.name)).collect();
        self.side.parked.retain(|p| !p.tool.starts_with("tool:") || names.contains(&p.tool));
    }

    /// Add Tool…'s answers: the program found on this machine and on every
    /// host that is connected, written as a `[[tool]]` block, and the tool
    /// put up. `command` is a name or a full path, then its arguments.
    pub fn add_tool(&mut self, name: &str, command: &str, scope: Scope) -> Result<(), String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("A tool needs a name.".into());
        }
        if name.chars().any(char::is_control) {
            return Err("A name cannot have a control character in it.".into());
        }
        if crate::settings::BUILT_IN_TOOLS.iter().any(|b| b.eq_ignore_ascii_case(name))
            || self.side.tools.iter().any(|t| t.name.eq_ignore_ascii_case(name))
        {
            return Err(format!("There is a tool named {name} already."));
        }
        let mut words = command.split_whitespace().map(str::to_string);
        let Some(program) = words.next() else { return Err("A tool needs a command.".into()) };
        if program.contains('/') && !program.starts_with('/') {
            return Err("Give the program by its name or by its full path (starting with /).".into());
        }
        let args: Vec<String> = words.collect();
        if args.iter().any(|a| a.chars().any(char::is_control)) {
            return Err("The command cannot have a control character in it.".into());
        }
        // Where it will run: this machine always, and for a tool that
        // follows the window, every host that is connected now. A host that
        // is down is looked up later, when the tool is shown there.
        let mut hosts: Vec<(String, Option<crate::remote::Ssh>)> = vec![("local".into(), None)];
        if scope != Scope::Local {
            for name in self.host_names() {
                let Some(h) = self.host_ref(&name) else { continue };
                if h.link == crate::hosts::Link::Up && h.tmux.is_remote() {
                    hosts.push((name.clone(), h.tmux.ssh.clone()));
                }
            }
        }
        self.status = Some((format!("Looking for {program}…"), false));
        let name = name.to_string();
        self.off_main(
            move || {
                let mut tool = ToolConfig {
                    name: name.clone(),
                    program: None,
                    args,
                    scope,
                    keep_running: false,
                    program_on: Default::default(),
                };
                let mut missing = Vec::new();
                for (host, ssh) in hosts {
                    match look_up_program(&program, &host, ssh.as_ref()) {
                        Ok(path) if host == "local" => tool.program = Some(path),
                        Ok(path) => {
                            tool.program_on.insert(host, path);
                        }
                        Err(_) => missing.push(crate::default_title(&host)),
                    }
                }
                if tool.program.is_none() && (scope == Scope::Local || tool.program_on.is_empty()) {
                    return Err(format!("{program} was not found on {}.", missing.join(" or ")));
                }
                crate::settings::edit_file(|text| crate::settings::with_tool(text, &tool))?;
                Ok((tool.name, missing))
            },
            |app, result: Result<(String, Vec<String>), String>| match result {
                Ok((name, missing)) => {
                    app.reload_tools();
                    app.status = Some(if missing.is_empty() {
                        (format!("Added {name} to ~/.config/attache/config.toml"), false)
                    } else {
                        (format!("Added {name}; not found on {} (it is looked up again there when shown)", missing.join(", ")), false)
                    });
                    app.switch_tool(Tool::Custom(name));
                }
                Err(why) => app.status = Some((why, true)),
            },
        );
        Ok(())
    }

    // MARK: drawing

    /// Each tab's cells in the header row, with the count it carries (how
    /// many pull requests and issues are open, once GitHub has said), as
    /// many as fit, and the `⋯` that opens the tools menu after them.
    fn side_tabs(&self, side: Rect) -> (Vec<(Rect, Tool, String)>, Rect) {
        let labels: Vec<(Tool, String)> = self
            .tool_list()
            .into_iter()
            .map(|(tool, _)| {
                let count = match (&tool, &self.github.repo) {
                    (Tool::Prs, Some(repo)) => format!(" {}", repo.open_prs),
                    (Tool::Issues, Some(repo)) => format!(" {}", repo.open_issues),
                    _ => String::new(),
                };
                let label = format!(" {}{count} ", tool.label());
                (tool, label)
            })
            .collect();
        // The ⋯ and the close button keep their room.
        let room = side.width.saturating_sub(3 + 3);
        let shown = fit(&labels.iter().map(|(_, l)| l.width() as u16 + 1).collect::<Vec<_>>(), room, labels.iter().position(|(t, _)| *t == self.side.tool));
        let mut x = side.x;
        let mut tabs = Vec::new();
        for i in shown {
            let (tool, label) = labels[i].clone();
            let width = label.width() as u16;
            tabs.push((Rect { x, y: side.y, width, height: 1 }, tool, label));
            x += width + 1;
        }
        (tabs, Rect { x, y: side.y, width: 3, height: 1 })
    }

    /// The header (tabs, what the tool follows, ⋯, a close button) and the
    /// tool. Returns where the cursor goes when the tool has the keyboard.
    pub fn draw_side(&mut self, buf: &mut Buffer, side: Rect, body: Rect) -> Option<Position> {
        let focused = self.focus == Focus::Side;
        let dim = Style::new().fg(Color::Indexed(244));
        let limit = side.right().saturating_sub(3);
        let (tabs, more) = self.side_tabs(side);
        for (rect, tool, label) in &tabs {
            let style = match (*tool == self.side.tool, focused) {
                (true, true) => Style::new().add_modifier(Modifier::REVERSED),
                (true, false) => Style::new().add_modifier(Modifier::BOLD),
                _ => dim,
            };
            let mut x = rect.x;
            put(buf, &mut x, side.y, limit, label, style);
        }
        let mut x = more.x;
        put(buf, &mut x, side.y, limit, " ⋯ ", dim);
        if let (false, Some(context)) = (self.side.tool.is_github(), &self.side.context) {
            put(buf, &mut x, side.y, limit, &format!(" {context}"), dim);
        }
        let mut cx = side.right().saturating_sub(2);
        put(buf, &mut cx, side.y, side.right(), "×", dim);
        if self.side.tool.is_github() {
            self.draw_github(buf, body, focused && self.overlay.is_none() && !self.prefix_pending);
            return None;
        }
        match &self.side.term {
            Some(term) => {
                let at = {
                    let term = term.term.lock();
                    embed::draw(&term, buf, body, self.outer.truecolor)
                };
                if self.side.exited {
                    let name = self.side.tool.label().to_string();
                    let line = format!(" {name} has quit · Enter or a click runs it again ");
                    let y = body.bottom().saturating_sub(1);
                    for cx in body.x..body.right() {
                        if let Some(cell) = buf.cell_mut((cx, y)) {
                            cell.set_symbol(" ").set_style(Style::new().add_modifier(Modifier::REVERSED));
                        }
                    }
                    let mut x = body.x;
                    put(buf, &mut x, y, body.right(), &line, Style::new().add_modifier(Modifier::REVERSED));
                    return None;
                }
                if focused { at } else { None }
            }
            None => {
                let text = self.side.message.clone().unwrap_or_default();
                let lines = wrap_words(&text, body.width.saturating_sub(2).max(1) as usize);
                for (y, line) in (body.y + 1..body.bottom()).zip(lines) {
                    let mut x = body.x + 1;
                    put(buf, &mut x, y, body.right(), &line, dim);
                }
                None
            }
        }
    }

    pub fn side_mouse(&mut self, mouse: MouseEvent, side: Rect, layout: &Layout) {
        let Some(body) = layout.side_body() else { return };
        if mouse.row == side.y {
            if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
                let at = Position { x: mouse.column, y: mouse.row };
                let (tabs, more) = self.side_tabs(side);
                let tab = tabs.into_iter().find(|(r, _, _)| r.contains(at)).map(|(_, tool, _)| tool);
                if mouse.column + 3 >= side.right() {
                    self.close_side();
                } else if let Some(tool) = tab {
                    self.switch_tool(tool);
                } else if more.contains(at) {
                    self.open_tools_menu(Position { x: more.x, y: side.y + 1 });
                } else {
                    self.focus = Focus::Side;
                }
            }
            return;
        }
        if self.side.tool.is_github() {
            return self.github_mouse(mouse);
        }
        if self.side.term.is_none() || self.side.exited {
            if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
                self.focus = Focus::Side;
                self.run_again();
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

/// `text` cut into lines of at most `width` columns, at spaces.
fn wrap_words(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split(' ') {
        if !line.is_empty() && line.width() + 1 + word.width() > width {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// Which of `widths` fit in `room`, in order, always including `must`.
pub fn fit(widths: &[u16], room: u16, must: Option<usize>) -> Vec<usize> {
    let mut left = room.saturating_sub(must.map(|i| widths[i]).unwrap_or(0));
    let mut out = Vec::new();
    for (i, &w) in widths.iter().enumerate() {
        if Some(i) == must {
            out.push(i);
        } else if w <= left {
            left -= w;
            out.push(i);
        } else {
            // Order is kept: once one does not fit, none after it is
            // squeezed in ahead of the ones before.
            left = 0;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::fit;

    #[test]
    fn fitting_keeps_order_and_the_one_that_must_show() {
        assert_eq!(fit(&[4, 4, 4], 12, None), vec![0, 1, 2]);
        assert_eq!(fit(&[4, 4, 4], 9, None), vec![0, 1]);
        assert_eq!(fit(&[4, 4, 4], 9, Some(2)), vec![0, 2]);
        assert_eq!(fit(&[4, 4, 4], 3, Some(1)), vec![1]);
    }
}
