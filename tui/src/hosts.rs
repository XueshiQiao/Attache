//! Several hosts in one rail: this machine and every `[[host]]` of
//! `attache-tui.toml`, each a `HostState` with its own connections.
//!
//! The code that reads tmux and attache-cli works on `self.h`, one host. The
//! host in front — the one the content half shows — sits there; the others
//! wait in `others`, and `with_host` swaps one of them in for as long as an
//! event of its own is handled or its rows are drawn. A window of another
//! host that gets selected is not acted on there and then: `select` records
//! it in `pending_front`, and the main loop brings that host to the front
//! once the event is done. `docs/tui-remote.md` has the design.

use std::time::Instant;

use crate::embed::Embedded;
use crate::remote::{self, Ready};
use crate::tmux::Tmux;
use crate::{App, AppEvent, HostState, host, settings};

/// Where a host's connection stands, for its heading in the rail.
#[derive(Clone, Debug, PartialEq)]
pub enum Link {
    Up,
    Connecting,
    /// Why not, in ssh's or tmux's words.
    Down(String),
}

impl App {
    /// The hosts in rail order: this machine first, then the `[[host]]`
    /// blocks in the order they are written.
    pub fn host_names(&self) -> Vec<String> {
        self.order.clone()
    }

    pub fn host_ref(&self, name: &str) -> Option<&HostState> {
        if self.h.name == name { Some(&self.h) } else { self.others.iter().find(|h| h.name == name) }
    }

    /// Runs `f` with `name` as `self.h`. A menu or a dialog `f` opens for a
    /// host not in front remembers that host, so what is chosen in it later
    /// runs there too.
    pub fn with_host<R>(&mut self, name: &str, f: impl FnOnce(&mut App) -> R) -> Option<R> {
        if self.h.name == name {
            return Some(f(self));
        }
        let i = self.others.iter().position(|h| h.name == name)?;
        std::mem::swap(&mut self.h, &mut self.others[i]);
        let had_overlay = self.overlay.is_some();
        let out = f(self);
        if !had_overlay && self.overlay.is_some() {
            self.overlay_host = Some(name.to_string());
        }
        std::mem::swap(&mut self.h, &mut self.others[i]);
        Some(out)
    }

    /// Whether `self.h` is the host in front, rather than one swapped in.
    pub fn in_front(&self) -> bool {
        self.h.name == self.front
    }

    /// The host a menu or dialog on screen acts on.
    pub fn overlay_host(&self) -> String {
        self.overlay_host.clone().unwrap_or_else(|| self.front.clone())
    }

    /// Starts every remote host that is not in front connecting, each on a
    /// thread of its own: ssh in batch mode, so a host that needs a
    /// password or an answer says so instead of waiting for one.
    pub fn connect_in_background(&mut self, name: &str) {
        let Some(config) = self.host_ref(name).and_then(|h| h.config.clone()) else { return };
        self.with_host(name, |app| app.h.link = Link::Connecting);
        let events = self.events.clone();
        let name = name.to_string();
        std::thread::spawn(move || {
            let result = remote::connect(&config);
            let _ = events.send(AppEvent::HostReady(name, result));
        });
    }

    /// A remote host's connection is made, or is not: it starts reading
    /// the host the way the host in front was read at start.
    pub fn host_ready(&mut self, name: &str, result: Result<Ready, String>) {
        self.with_host(name, |app| match result {
            Err(why) => app.h.link = Link::Down(why),
            Ok(ready) => {
                match &ready.installed {
                    Ok(crate::install::Outcome::Installed { version, .. }) => {
                        app.status = Some((format!("Installed attache-cli {version} on {}", app.h.name), false))
                    }
                    Err(why) if !ready.cli => app.status = Some((format!("attache-cli on {}: {why}", app.h.name), true)),
                    _ => {}
                }
                app.h.tmux.bin = ready.bin.into();
                app.h.set_version(ready.version.as_deref());
                app.h.first_session = ready.first.clone();
                app.h.last_session = ready.first;
                app.h.cli = ready.cli.then(|| host::Cli {
                    path: host::REMOTE_PATH.into(),
                    socket: app.h.tmux.server.first().filter(|f| *f == "-L").map(|_| app.h.tmux.server[1].clone()),
                    ssh: app.h.tmux.ssh.clone(),
                    host: app.h.name.clone(),
                });
                app.h.link = Link::Up;
                app.start_reading();
            }
        });
        if self.restore_front.as_deref() == Some(name) {
            self.restore_front = None;
            if let Some(session) = self.host_ref(name).and_then(|h| h.first_session.clone()) {
                self.switch_front(name, &session, None);
            }
        }
    }

    /// The control client and attache-cli's lists, for `self.h`.
    pub fn start_reading(&mut self) {
        if self.h.control.is_none() && self.h.first_session.is_some() {
            self.start_control();
        }
        if let Some(cli) = self.h.cli.clone() {
            cli.run(vec!["tags".into()], host::Request::Tags, self.events.clone());
            cli.run(vec!["projects".into()], host::Request::Projects, self.events.clone());
            cli.run(vec!["restore".into()], host::Request::Restore, self.events.clone());
            self.reload_icons();
            self.start_agents();
        }
    }

    /// A click on a host's heading: one that is down is connected again,
    /// with ssh in the content half so it can ask what it needs to. Never on
    /// a timer — only when the person asks (AGENTS.md).
    /// A click on a host's heading: a host that is down is connected
    /// again, any other is folded or unfolded under its heading.
    pub fn click_host(&mut self, name: &str) {
        let down = self.host_ref(name).is_some_and(|h| matches!(h.link, Link::Down(_)));
        if down {
            self.start_signin(name);
        } else {
            self.with_host(name, |app| app.h.folded = !app.h.folded);
            // Rows above the scroll position may have gone; never leave the
            // rail scrolled past its end.
            self.rail_scroll = 0;
        }
    }

    /// What the rail calls `name`, written to the settings file on a
    /// thread (the main thread waits on no IO) and shown once it is saved.
    /// The default's own words, or nothing, remove the person's name.
    pub fn rename_host(&mut self, name: &str, label: &str) {
        let Some(title) = self.host_ref(name).map(|h| h.title()) else { return };
        if label == title {
            return;
        }
        let label = if label == crate::default_title(name) { String::new() } else { label.to_string() };
        let (host, saved) = (name.to_string(), label.clone());
        self.off_main(
            move || crate::settings::save_label(&host, &saved),
            {
                let name = name.to_string();
                move |app, result| match result {
                    Ok(()) => {
                        app.with_host(&name, |a| a.h.label = (!label.is_empty()).then_some(label));
                    }
                    Err(why) => app.status = Some((why, true)),
                }
            },
        );
    }

    /// The connection to `name` made where the person can answer ssh: its
    /// pty takes the content half's place, and the terminal that was there
    /// is set aside until ssh is done. With `-f`, ssh leaves the master
    /// behind once it has authenticated and exits, which ends the pty.
    pub fn start_signin(&mut self, name: &str) {
        if self.signin.is_some() {
            return;
        }
        let Some(config) = self.host_ref(name).and_then(|h| h.config.clone()) else { return };
        let ssh = remote::Ssh::for_host(&config);
        // Connecting from the click on, so a second click while the check
        // runs does not start a second one.
        self.with_host(name, |app| app.h.link = Link::Connecting);
        // `ssh -O check` on a thread: the main thread waits on nothing.
        let (name, check) = (name.to_string(), ssh.clone());
        self.off_main(move || check.master_alive(), move |app, alive| app.open_signin(&name, ssh, alive));
    }

    fn open_signin(&mut self, name: &str, ssh: remote::Ssh, alive: bool) {
        if self.signin.is_some() {
            let why = "another host is signing in; click again once it is done".to_string();
            self.with_host(name, |app| app.h.link = Link::Down(why));
            return;
        }
        if alive {
            return self.connect_in_background(name);
        }
        let mut argv = match ssh.master_argv() {
            Ok(argv) => argv,
            Err(why) => {
                self.with_host(name, |app| app.h.link = Link::Down(why));
                return;
            }
        };
        let at = argv.iter().position(|a| a == "--").unwrap_or(argv.len());
        argv.splice(at..at, ["-o".to_string(), "ConnectTimeout=10".into()]);
        let content = self.layout().content;
        let generation = self.take_generation();
        match Embedded::spawn_program(
            remote::SSH.into(),
            argv,
            None,
            content.width,
            content.height,
            self.cell_px,
            generation,
            self.events.clone(),
        ) {
            Ok(pty) => {
                let parked = std::mem::replace(&mut self.embedded, pty);
                self.signin = Some((name.to_string(), parked));
                self.with_host(name, |app| app.h.link = Link::Connecting);
                self.focus = crate::Focus::Tmux;
                self.cursor_style = None;
                self.status = Some((format!("Connecting to {name}: answer ssh here"), false));
            }
            Err(e) => {
                self.with_host(name, |app| app.h.link = Link::Down(format!("could not start ssh: {e}")));
            }
        }
    }

    /// ssh in the content half ended: the terminal set aside comes back,
    /// and the host is read if the connection is up.
    pub fn finish_signin(&mut self) {
        let Some((name, parked)) = self.signin.take() else { return };
        let said = self.embedded.last_line();
        self.embedded = parked;
        self.cursor_style = None;
        self.relayout();
        if std::mem::take(&mut self.parked_exited) {
            self.on_attach_exit();
        }
        let Some(ssh) = self.host_ref(&name).and_then(|h| h.tmux.ssh.clone()) else {
            let why = said.unwrap_or_else(|| "ssh ended without connecting".into());
            self.with_host(&name, |app| app.h.link = Link::Down(why));
            return;
        };
        self.off_main(move || ssh.master_alive(), move |app, alive| app.signin_ended(&name, said, alive));
    }

    fn signin_ended(&mut self, name: &str, said: Option<String>, alive: bool) {
        let name = name.to_string();
        if alive {
            self.status = None;
            self.connect_in_background(&name);
        } else {
            self.status = None;
            let why = said.unwrap_or_else(|| "ssh ended without connecting".into());
            self.with_host(&name, |app| app.h.link = Link::Down(why));
        }
    }

    /// A new `[[host]]`: appended to the settings file — everything above
    /// it, comments included, stays as it was — added to the rail, and
    /// connected with ssh in the content half.
    pub fn add_host(&mut self, name: &str, destination: &str) -> Result<(), String> {
        let quoted = |s: &str| toml::Value::String(s.to_string()).to_string();
        let block = format!("[[host]]\nname = {}\nssh = {}\n", quoted(name), quoted(destination));
        let parsed = settings::parse(&block);
        let config = match (parsed.hosts.first(), parsed.problems.first()) {
            (Some(h), None) => h.clone(),
            (_, Some(p)) => return Err(format!("That host {}.", p.trim_start_matches("has a host ").trim_start_matches("has "))),
            _ => return Err("That host could not be read.".into()),
        };
        if self.order.iter().any(|n| n.eq_ignore_ascii_case(name)) {
            return Err(format!("There is a host named {name} already."));
        }
        let path = settings::path().ok_or("There is no home folder.")?;
        let mut text = std::fs::read_to_string(&path).unwrap_or_default();
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&block);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, text).map_err(|e| format!("Could not write {}: {e}", path.display()))?;
        let tmux = Tmux { bin: "tmux".into(), server: config.tmux_server.clone(), ssh: Some(remote::Ssh::for_host(&config)) };
        let mut state = HostState::new(config.name.clone(), Some(config), tmux);
        state.link = Link::Connecting;
        self.others.push(state);
        self.order.push(name.to_string());
        self.start_signin(name);
        Ok(())
    }

    /// Brings `name` to the front showing `session` (and `window` in it):
    /// the content half's `tmux attach` is replaced by one on that host.
    /// The host that was in front keeps its control client and its watches,
    /// and goes back among the others.
    pub fn switch_front(&mut self, name: &str, session: &str, window: Option<&str>) {
        if name == self.front {
            return self.select(session, window);
        }
        let Some(i) = self.others.iter().position(|h| h.name == name) else { return };
        if self.others[i].link != Link::Up {
            self.status = Some((format!("{name} is not connected"), true));
            return;
        }
        if let Some(w) = window.filter(|w| crate::tmux::is_id(w, '@')) {
            let w = w.to_string();
            self.with_host(name, |app| app.command(format!("select-window -t {w}")));
        }
        let content = self.layout().content;
        let generation = self.take_generation();
        let tmux = self.others[i].tmux.clone();
        let embedded = match Embedded::spawn(&tmux, session, content.width, content.height, self.cell_px, generation, self.events.clone()) {
            Ok(e) => e,
            Err(e) => {
                self.status = Some((format!("could not attach on {name}: {e}"), true));
                return;
            }
        };
        std::mem::swap(&mut self.h, &mut self.others[i]);
        self.front = name.to_string();
        self.embedded = embedded;
        self.h.first_session = Some(session.to_string());
        self.h.last_session = Some(session.to_string());
        self.h.refresh_wanted = true;
        self.cursor_style = None;
        // What the tool showed was the other host's.
        self.github = crate::github::GitHub::default();
        if self.side_open {
            match self.side.tool {
                crate::sidebar::Tool::Git => {
                    self.side.term = None;
                    self.side.path = None;
                    self.side.message = None;
                }
                _ => self.github_show(true),
            }
            self.follow_window();
        }
    }

    /// The front host's `tmux attach` ended with nothing left to show there:
    /// another host with a session takes the front, or there is none.
    pub fn front_elsewhere(&mut self) -> bool {
        let next = self.others.iter().find(|h| h.link == Link::Up && !h.sessions.is_empty()).map(|h| {
            let session = h.last_session.clone().filter(|s| h.sessions.iter().any(|x| &x.id == s));
            (h.name.clone(), session.unwrap_or_else(|| h.sessions[0].id.clone()))
        });
        match next {
            Some((name, session)) => {
                self.switch_front(&name, &session, None);
                self.front == name
            }
            None => false,
        }
    }

    /// Every host's lists read again where tmux said something changed, and
    /// every host's chat pages kept in line with what is in front.
    pub fn flush_all(&mut self) {
        for name in self.host_names() {
            self.with_host(&name, |app| {
                app.flush_refresh();
                app.sync_chat();
            });
        }
        if let Some((name, session, window)) = self.pending_front.take() {
            self.switch_front(&name, &session, window.as_deref());
        }
        if self.overlay.is_none() {
            self.overlay_host = None;
        }
    }
}

/// The hosts besides the one in front, in rail order: this machine when it
/// is not in front, then every `[[host]]`.
pub fn other_hosts(front: &str, settings: &settings::Settings) -> Vec<HostState> {
    let mut out = Vec::new();
    if front != "local" {
        if let Ok(tmux) = Tmux::locate(settings.local_server.clone()) {
            let mut local = HostState::new("local".into(), None, tmux);
            let first = crate::latest_session(&local.tmux);
            local.set_version(local.tmux.server_version().as_deref());
            local.first_session = first.clone();
            local.last_session = first;
            let socket = settings.local_server.first().filter(|f| *f == "-L").map(|_| settings.local_server[1].clone());
            local.cli = host::locate_cli().map(|path| host::Cli { path, socket, ssh: None, host: "local".into() });
            local.link = if crate::version_check(&local.tmux).is_ok() {
                Link::Up
            } else {
                Link::Down("tmux's binary and server differ".into())
            };
            out.push(local);
        }
    }
    for config in settings.hosts.iter().filter(|h| h.name != front) {
        let ssh = remote::Ssh::for_host(config);
        let tmux = Tmux {
            bin: config.tmux_path.clone().unwrap_or_else(|| "tmux".into()).into(),
            server: config.tmux_server.clone(),
            ssh: Some(ssh),
        };
        let mut state = HostState::new(config.name.clone(), Some(config.clone()), tmux);
        state.link = Link::Connecting;
        out.push(state);
    }
    out
}

/// How long a control client has to have lived for its end to be taken as
/// its session ending rather than as a connection that does not work.
pub const CONTROL_SETTLE: std::time::Duration = std::time::Duration::from_secs(3);

pub fn settled(started: Option<Instant>) -> bool {
    started.is_some_and(|t| t.elapsed() >= CONTROL_SETTLE)
}
