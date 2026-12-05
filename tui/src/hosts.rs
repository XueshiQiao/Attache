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
            self.reload_icons();
            self.start_agents();
        }
    }

    /// A click on a host's heading: one that is down is connected again.
    /// Never on a timer — only when the person asks (AGENTS.md).
    pub fn click_host(&mut self, name: &str) {
        let down = self.host_ref(name).is_some_and(|h| matches!(h.link, Link::Down(_)));
        if down {
            self.connect_in_background(name);
        }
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
        self.chat.shown = None;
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
