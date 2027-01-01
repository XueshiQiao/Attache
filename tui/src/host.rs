//! What attache-host knows about this host: window tags, saved projects and
//! the AI subscriptions' usage. Nothing about any of them is worked out or
//! kept here — the lists are a cache of attache-host's last answer, and every
//! change is a command to attache-host (protocol in `host/README.md`).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::Sender;

use serde_json::Value;

use crate::AppEvent;

/// This machine's attache-host: the package's, beside this program, else
/// the one `install::ensure` keeps in `~/.local/bin`. Started by its full
/// path like every program here.
pub fn locate_cli() -> Option<PathBuf> {
    if let Some(cli) = crate::install::beside() {
        return Some(cli);
    }
    let path = PathBuf::from(std::env::var_os("HOME")?).join(".local/bin/attache-host");
    path.is_file().then_some(path)
}

/// What a finished attache-host call was for, so its answer can be applied.
#[derive(Debug, Clone)]
pub enum Request {
    Tags,
    /// `tag window`: a window's tags onto the cards.
    TagWindow,
    Projects,
    Icons,
    ProjectDraft { window: String },
    ProjectSave,
    ProjectRemove,
    ProjectOpen { session: String },
    /// `folder create`, whose dialog is still up, waiting for the answer.
    FolderCreate { session: String },
    /// `split`: a new pane running the same agent.
    Split,
    /// `fork`: a copy of a conversation of `window`'s; `session` when it
    /// opens as a window there.
    Fork { window: String, session: Option<String> },
    /// `ask take`: the words that wait for this pane's draft.
    TakeWords { pane: String },
    /// A new tag; when made from a window's menu, it goes on that window too.
    TagSave { put_on: Option<String> },
    TagRemove,
    /// `rename`: a pane named, or its title given back.
    Rename,
    /// `input` into a chat page's pane; `pending` is the message it typed.
    Input { pane: String, pending: Option<u64> },
    /// `models`: what this pane's agent offers.
    Models { pane: String },
    /// `model`: a switch to this one.
    Model { pane: String, model: String, level: Option<String> },
    /// `conversations`: what this pane's agent can go back to.
    Conversations { pane: String },
    /// `resume`: this pane's agent, to one of them.
    Resume { pane: String },
    Reveal(Vec<String>),
    Seen,
    /// A page of the repository's pull requests or issues; `append` when it
    /// goes after the rows already listed. `serial` names the ask, so a
    /// late answer to an older one is dropped.
    GitHubList { kind: crate::github::Kind, serial: u64, append: bool },
    /// One pull request or issue, opened to read.
    GitHubOne { serial: u64 },
    /// `restore`: the cards kept across a restart of tmux.
    Restore,
    /// `restore order`: the rail's order written onto the cards.
    RestoreOrder,
    /// `restore resume`: a card's conversation, in its pane.
    RestoreResume,
    /// `restore resume` started by the TUI itself after tmux restarted
    /// (`resume_after_tmux_restart`), not by a click: a refusal is said
    /// without the error colour, since nobody asked.
    RestoreResumeAuto,
    /// `restore reopen`: a card no pane holds, as a new window there.
    RestoreReopen { session: String },
}

/// Variables an agent sets in the processes it starts. `guard reveal`
/// refuses where one is set; this program is not an agent, but it may have
/// been started from inside one's shell, so they are taken out of
/// attache-host's environment (the Mac app's `GuardCommands.agentMarks`).
const AGENT_MARKS: [&str; 7] =
    ["CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT", "CODEX_SANDBOX", "CODEX_THREAD_ID", "CODEX_MANAGED_BY_NPM", "_AGY_CMD", "AI_AGENT"];

/// A long-lived attache-host child whose every line comes back as
/// `AppEvent::Stream(id, Some(line))`, and its end as `(id, None)`. Its
/// stdin is held open: attache-host's watches end when it closes, so a
/// dropped `Stream` ends the child even if the kill were missed.
pub struct Stream {
    pub id: u64,
    /// None only on the way out (`Drop`).
    child: Option<std::process::Child>,
    _stdin: Option<std::process::ChildStdin>,
}

impl Drop for Stream {
    /// Killed here, reaped on a thread: the main thread waits on nothing.
    fn drop(&mut self) {
        if let Some(child) = self.child.take() {
            crate::offmain::reap(child);
        }
    }
}

#[derive(Clone)]
pub struct Cli {
    /// On a remote host, relative to the home folder ssh starts commands
    /// in (`REMOTE_PATH`).
    pub path: PathBuf,
    /// `ATTACHE_TMUX_SOCKET`: the `-L` name attache itself was given, so
    /// attache-host talks to the same tmux server — a test server stays a
    /// test server all the way down.
    pub socket: Option<String>,
    /// The host it is on; None for this machine.
    pub ssh: Option<crate::remote::Ssh>,
    /// That host's name in the rail, which every answer is sent back with.
    pub host: String,
}

/// Where the clients install attache-host on a host, from the home folder.
pub const REMOTE_PATH: &str = ".local/bin/attache-host";

impl Cli {
    fn command(&self, args: &[String]) -> Command {
        let mut command = match &self.ssh {
            None => {
                let mut command = Command::new(&self.path);
                if let Some(socket) = &self.socket {
                    command.env("ATTACHE_TMUX_SOCKET", socket);
                }
                for mark in AGENT_MARKS {
                    command.env_remove(mark);
                }
                command.args(args);
                command
            }
            // sshd starts the command with a clean environment of its own,
            // so there are no agent marks to take out on that side.
            Some(ssh) => {
                let mut words: Vec<String> = Vec::new();
                if let Some(socket) = &self.socket {
                    words.extend(["/usr/bin/env".into(), format!("ATTACHE_TMUX_SOCKET={socket}")]);
                }
                words.push(self.path.to_string_lossy().into_owned());
                words.extend(args.iter().cloned());
                ssh.command(&crate::remote::line(&words))
            }
        };
        command.stdin(Stdio::null());
        command
    }

    /// One command run to its end on the calling thread — for a thread of
    /// its own, never the main one.
    pub fn output(&self, args: &[String]) -> Option<String> {
        let out = self.command(args).stderr(Stdio::null()).output().ok()?;
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub fn stream(&self, args: &[String], id: u64, events: Sender<AppEvent>) -> Option<Stream> {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take()?;
        // The reader goes in after the spawn succeeded (AGENTS.md).
        std::thread::spawn(move || {
            use std::io::BufRead;
            let mut reader = std::io::BufReader::new(stdout);
            let mut raw = Vec::new();
            loop {
                raw.clear();
                match reader.read_until(b'\n', &mut raw) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let line = String::from_utf8_lossy(&raw).trim_end().to_string();
                if events.send(AppEvent::Stream(id, Some(line))).is_err() {
                    return;
                }
            }
            let _ = events.send(AppEvent::Stream(id, None));
        });
        Some(Stream { id, child: Some(child), _stdin: stdin })
    }

    /// Run one command on a thread of its own and hand back its output
    /// lines. Started only by something the person did, or by tmux saying a
    /// list changed — never on a timer.
    pub fn run(&self, args: Vec<String>, request: Request, events: Sender<AppEvent>) {
        let mut command = self.command(&args);
        let host = self.host.clone();
        std::thread::spawn(move || {
            let result = match command.stderr(Stdio::piped()).output() {
                Ok(out) => {
                    let lines: Vec<String> =
                        String::from_utf8_lossy(&out.stdout).lines().map(str::to_string).collect();
                    if out.status.success() || !lines.is_empty() {
                        Ok(lines)
                    } else {
                        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
                    }
                }
                Err(e) => Err(format!("could not start attache-host: {e}")),
            };
            let _ = events.send(AppEvent::Cli(host, request, result));
        });
    }

    /// `usage --watch`: one long-lived child that pushes a line whenever the
    /// usage changes. attache-host asks the desktop app for fresh numbers
    /// itself (every 5 minutes, over a Unix socket — no process); nothing
    /// here asks again.
    ///
    /// stdin is a pipe left inside the returned `Child`, not the `/dev/null`
    /// `command()` gives: a watch takes the end of its stdin as "the client
    /// went away", so on `/dev/null` it read the files once and exited two
    /// seconds in, and the rail kept the numbers from launch for good
    /// (measured 2026-11-30 in `usage.log`: every watch this program started
    /// ended 2 s later with "stdin closed"). The write end closes when the
    /// `Child` is dropped or on exec (Rust's pipes are close-on-exec), which
    /// is when the watch should end.
    pub fn watch_usage(&self, events: Sender<AppEvent>) -> Option<std::process::Child> {
        let mut child = self
            .command(&["usage".to_string(), "--watch".to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let stdout = child.stdout.take()?;
        std::thread::spawn(move || {
            use std::io::BufRead;
            for line in std::io::BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if events.send(AppEvent::Usage(line)).is_err() {
                    break;
                }
            }
        });
        Some(child)
    }
}

pub fn b64(text: &str) -> String {
    crate::outer::base64(text.as_bytes())
}

/// attache-host's `safe_id`: what a tag id may be, so ids joined by commas in
/// `@attache_tags` split back into the same ids and never need quoting.
pub fn is_safe_id(s: &str) -> bool {
    (1..=128).contains(&s.len()) && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn object(line: &str) -> Option<serde_json::Map<String, Value>> {
    match serde_json::from_str::<Value>(line).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

fn text(map: &serde_json::Map<String, Value>, key: &str) -> String {
    map.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

/// The first line that is a JSON object with `key` in it.
pub fn find(lines: &[String], key: &str) -> Option<serde_json::Map<String, Value>> {
    lines.iter().filter_map(|l| object(l)).find(|o| o.contains_key(key))
}

// MARK: restore

/// One card of `attache-host restore`: what the person needs to resume a
/// conversation, or open a window again, after tmux restarted.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RestoreCard {
    pub id: String,
    /// On a pane of the running tmux.
    pub here: bool,
    pub window: String,
    /// Its conversation waits to be resumed in its pane.
    pub resume_pending: bool,
    /// On no pane: closed before the restart, or not brought back.
    pub orphaned: bool,
    pub reason: String,
    pub name: String,
    pub path: String,
    pub kind: String,
    pub conversation: String,
}

impl RestoreCard {
    /// How a menu names it: the title the person gave it, else the agent
    /// and the folder.
    pub fn label(&self) -> String {
        let folder = self.path.rsplit('/').find(|p| !p.is_empty()).unwrap_or(&self.path).to_string();
        if !self.name.is_empty() {
            return self.name.clone();
        }
        match self.kind.as_str() {
            "claude" => format!("Claude · {folder}"),
            "agy" => format!("Antigravity · {folder}"),
            "" => folder,
            other => format!("{other} · {folder}"),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Restore {
    /// The windows in the order a client last wrote, on this tmux's ids.
    pub order: Vec<String>,
    pub cards: Vec<RestoreCard>,
    /// A restart whose restore has not been made yet: the order and the
    /// cards are still the old server's.
    pub waiting: bool,
}

pub fn parse_restore(lines: &[String]) -> Option<Restore> {
    let o = find(lines, "cards")?;
    let order = o
        .get("order")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|w| crate::tmux::is_id(w, '@'))
        .map(str::to_string)
        .collect();
    let cards: Vec<RestoreCard> = o
        .get("cards")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let c = c.as_object()?;
            let id = text(c, "id");
            if !is_safe_id(&id) {
                return None;
            }
            let agent = c.get("agent").and_then(Value::as_object);
            let a = |k: &str| agent.map(|a| text(a, k)).unwrap_or_default();
            Some(RestoreCard {
                id,
                here: c.get("here").and_then(Value::as_bool) == Some(true),
                window: text(c, "window"),
                resume_pending: c.get("resume_pending").and_then(Value::as_bool) == Some(true),
                orphaned: c.get("orphaned").is_some_and(|v| !v.is_null()),
                reason: text(c, "orphan_reason"),
                name: text(c, "name"),
                path: text(c, "path"),
                kind: a("kind"),
                conversation: a("conversation"),
            })
        })
        .collect();
    let server = text(&o, "server");
    let restored = text(&o, "restored");
    let waiting = !server.is_empty() && restored != server && cards.iter().any(|c| !c.here && !c.orphaned);
    Some(Restore { order, cards, waiting })
}

// MARK: tags

#[derive(Clone, Debug)]
pub struct Tag {
    pub id: String,
    pub name: String,
    pub color: String,
}

pub const TAG_COLORS: [&str; 9] = ["gray", "red", "orange", "yellow", "green", "teal", "blue", "purple", "pink"];

pub fn parse_tags(lines: &[String]) -> Option<Vec<Tag>> {
    let object = find(lines, "tags")?;
    let list = object.get("tags")?.as_array()?;
    Some(
        list.iter()
            .filter_map(|t| {
                let t = t.as_object()?;
                let id = text(t, "id");
                is_safe_id(&id).then(|| Tag { id, name: printable(&text(t, "name")), color: text(t, "color") })
            })
            .collect(),
    )
}

/// A tag colour as a terminal colour: a 256-colour index, which every
/// terminal here has.
pub fn tag_color(name: &str) -> ratatui::style::Color {
    use ratatui::style::Color::Indexed;
    match name {
        "red" => Indexed(167),
        "orange" => Indexed(208),
        "yellow" => Indexed(178),
        "green" => Indexed(71),
        "teal" => Indexed(37),
        "blue" => Indexed(68),
        "purple" => Indexed(134),
        "pink" => Indexed(211),
        _ => Indexed(246),
    }
}

// MARK: icons

/// A project's picture, as `attache-host icons` lists it: chosen by the
/// person for a folder and everything under it (`docs/project-icons.md`).
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectIcon {
    /// A full path, no trailing slash.
    pub folder: String,
    pub kind: IconKind,
    pub colour: Option<(u8, u8, u8)>,
    /// The picture's bytes, base64, when they were asked for (`icons
    /// --data`, for a host whose disk is not this one).
    pub data: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum IconKind {
    Image(PathBuf),
    Emoji(String),
    Letters(String),
    /// Only a colour: the letters worked out from the name, on it.
    Colour,
}

fn hex_colour(s: &str) -> Option<(u8, u8, u8)> {
    let h = s.strip_prefix('#').filter(|h| h.len() == 6)?;
    let n = u32::from_str_radix(h, 16).ok()?;
    Some(((n >> 16) as u8, (n >> 8) as u8, n as u8))
}

/// The usable entries; one attache-host says why it cannot use is skipped.
pub fn parse_icons(lines: &[String]) -> Vec<ProjectIcon> {
    lines
        .iter()
        .filter_map(|l| object(l))
        .filter(|o| o.contains_key("folder") && !o.contains_key("why"))
        .filter_map(|o| {
            let folder = text(&o, "folder");
            if !folder.starts_with('/') || folder.chars().any(char::is_control) {
                return None;
            }
            let colour = hex_colour(&text(&o, "colour"));
            let kind = if o.contains_key("image") {
                IconKind::Image(PathBuf::from(text(&o, "image")))
            } else if o.contains_key("emoji") {
                IconKind::Emoji(printable(&text(&o, "emoji")))
            } else if o.contains_key("letters") {
                IconKind::Letters(printable(&text(&o, "letters")))
            } else {
                colour?;
                IconKind::Colour
            };
            let data = o.get("data").and_then(|v| v.as_str()).map(str::to_string).filter(|d| !d.is_empty());
            Some(ProjectIcon { folder, kind, colour, data })
        })
        .collect()
}

/// The icon for a folder: the entry for the deepest folder holding it.
pub fn icon_for<'a>(icons: &'a [ProjectIcon], path: &str) -> Option<&'a ProjectIcon> {
    icons
        .iter()
        .filter(|i| {
            path == i.folder
                || i.folder == "/"
                || path.strip_prefix(i.folder.as_str()).is_some_and(|rest| rest.starts_with('/'))
        })
        .max_by_key(|i| i.folder.len())
}

// MARK: projects

#[derive(Clone, Debug)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub path: String,
    pub command: String,
    pub exists: bool,
    /// The folder as a full path on the host (attache-host 0.3.43), how
    /// `icons` names folders; empty from an older attache-host or for a
    /// relative path.
    pub folder: String,
    /// The agent the command starts (`claude`, `codex` …), as attache-host
    /// reads the command; None for a shell or anything else.
    pub agent: Option<String>,
    /// That agent's name for people, from attache-host.
    pub agent_label: Option<String>,
}

pub fn parse_projects(lines: &[String]) -> Vec<Project> {
    lines
        .iter()
        .filter_map(|l| object(l))
        .filter(|o| o.contains_key("id") && o.contains_key("path"))
        .filter_map(|o| {
            let id = text(&o, "id");
            is_safe_id(&id).then(|| Project {
                id,
                name: printable(&text(&o, "name")),
                path: printable(&text(&o, "path")),
                command: printable(&text(&o, "command")),
                exists: o.get("exists").and_then(Value::as_bool).unwrap_or(true),
                folder: Some(printable(&text(&o, "folder"))).filter(|f| f.starts_with('/')).unwrap_or_default(),
                agent: o.get("agent").and_then(Value::as_str).filter(|a| is_safe_id(a)).map(str::to_string),
                agent_label: o.get("agent_label").and_then(Value::as_str).map(printable).filter(|l| !l.is_empty()),
            })
        })
        .collect()
}

/// The last line of `projects`: the person's often-used commands, and the
/// folders their projects are in (empty from an attache-host before 0.6.1,
/// which has no `folder create` either).
pub fn parse_offers(lines: &[String]) -> (Vec<String>, Vec<String>) {
    let Some(o) = find(lines, "commands") else { return Default::default() };
    let list = |key: &str| -> Vec<String> {
        let all = o.get(key).and_then(Value::as_array).into_iter().flatten();
        all.filter_map(Value::as_str).filter(|s| !s.is_empty() && !s.contains(char::is_control)).map(str::to_string).collect()
    };
    (list("commands"), list("parents"))
}

pub struct Draft {
    pub name: String,
    pub path: String,
    pub command: String,
}

pub fn parse_draft(lines: &[String]) -> Result<Draft, String> {
    let o = find(lines, "draft").ok_or("attache-host gave no draft")?;
    if o.get("draft").and_then(Value::as_bool) != Some(true) {
        return Err(text(&o, "why"));
    }
    Ok(Draft { name: text(&o, "name"), path: text(&o, "path"), command: text(&o, "command") })
}

/// `{"saved":false,"why":…}`, `{"removed":false,…}`, `{"opened":false,…}`:
/// the reason, or None when it worked.
pub fn refusal(lines: &[String], key: &str) -> Option<String> {
    match find(lines, key) {
        Some(o) if o.get(key).and_then(Value::as_bool) == Some(true) => None,
        Some(o) => Some(text(&o, "why")).filter(|w| !w.is_empty()).or(Some(format!("{key}: false"))),
        None => Some(format!("attache-host did not answer with {key:?}")),
    }
}

// MARK: usage

#[derive(Clone, Debug)]
pub struct UsageWindow {
    pub title: String,
    pub group: Option<String>,
    pub kind: String,
    pub used: f64,
    pub resets_at: i64,
    pub window_seconds: i64,
}

#[derive(Clone, Debug)]
pub struct ProviderUsage {
    pub provider: String,
    pub plan: Option<String>,
    pub windows: Vec<UsageWindow>,
    pub error: Option<String>,
    /// When the provider was last asked successfully (epoch seconds, 0 when
    /// never): how old every number on its rows is. Shown on hover always,
    /// not only when a refresh failed, because a number that stopped moving
    /// looks exactly like a fresh one.
    pub fetched_at: i64,
    /// When the last attempt failed, 0 when it did not.
    pub failed_at: i64,
}

#[derive(Default)]
pub struct Usage {
    /// `ok`, `not_running` (the desktop app is not listening), `failed`,
    /// `unsupported`; None until attache-host said.
    pub desktop: Option<(String, String)>,
    pub providers: BTreeMap<String, ProviderUsage>,
}

impl Usage {
    pub fn apply(&mut self, line: &str) {
        let Some(o) = object(line) else { return };
        match o.get("t").and_then(Value::as_str) {
            Some("usage_desktop") => self.desktop = Some((text(&o, "state"), text(&o, "why"))),
            Some("usage") => {
                let provider = text(&o, "provider");
                let windows = o
                    .get("windows")
                    .and_then(Value::as_array)
                    .map(|list| {
                        list.iter()
                            .filter_map(|w| {
                                let w = w.as_object()?;
                                Some(UsageWindow {
                                    title: text(w, "title"),
                                    group: w.get("group").and_then(Value::as_str).map(str::to_string),
                                    kind: text(w, "kind"),
                                    used: w.get("used_percent").and_then(Value::as_f64)?,
                                    resets_at: w.get("resets_at").and_then(Value::as_i64).unwrap_or(0),
                                    window_seconds: w.get("window_seconds").and_then(Value::as_i64).unwrap_or(0),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let error = o.get("error").and_then(Value::as_str).map(str::to_string);
                let plan = o.get("plan").and_then(Value::as_str).map(str::to_string);
                let fetched_at = o.get("fetched_at").and_then(Value::as_i64).unwrap_or(0);
                let failed_at = o.get("failed_at").and_then(Value::as_i64).unwrap_or(0);
                self.providers
                    .insert(provider.clone(), ProviderUsage { provider, plan, windows, error, fetched_at, failed_at });
            }
            _ => {}
        }
    }
}

/// The name a provider row goes by: its group when it has one (Antigravity
/// reports Gemini and Claude/GPT as groups), otherwise the provider.
pub fn provider_label(provider: &str) -> &str {
    match provider {
        "claude" => "Claude",
        "antigravity" => "Gemini",
        "grok" => "Grok",
        other => other,
    }
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

impl UsageWindow {
    /// How much of the window's time has gone, 0…1: the other half of the
    /// picture — 13% used with 48% of the time gone is on pace to last.
    /// Worked out at drawing time from the reset time, so it is as fresh as
    /// the last frame; nothing redraws on a timer to move it.
    pub fn elapsed(&self) -> Option<f64> {
        if self.resets_at <= 0 || self.window_seconds <= 0 {
            return None;
        }
        let left = (self.resets_at - now()) as f64 / self.window_seconds as f64;
        Some((1.0 - left).clamp(0.0, 1.0))
    }
}

/// `21:54` on the same day, `11-29 21:54` on another — `at` (epoch seconds)
/// on this machine's clock.
pub fn clock(at: i64) -> String {
    fn local(t: i64) -> Option<libc::tm> {
        let t = t as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        // SAFETY: both pointers are to live locals; localtime_r is reentrant.
        (!unsafe { libc::localtime_r(&t, &mut tm) }.is_null()).then_some(tm)
    }
    let (Some(tm), Some(today)) = (local(at), local(now())) else { return String::new() };
    let time = format!("{:02}:{:02}", tm.tm_hour, tm.tm_min);
    if (tm.tm_year, tm.tm_yday) == (today.tm_year, today.tm_yday) {
        time
    } else {
        format!("{:02}-{:02} {time}", tm.tm_mon + 1, tm.tm_mday)
    }
}

/// `just now`, `12m ago`, `2h05m ago` — how long since `at`.
pub fn ago(at: i64) -> String {
    let s = (now() - at).max(0);
    if s < 60 {
        "just now".into()
    } else if s < 3600 {
        format!("{}m ago", s / 60)
    } else if s < 86_400 {
        format!("{}h{:02}m ago", s / 3600, (s % 3600) / 60)
    } else {
        format!("{}d{}h ago", s / 86_400, (s % 86_400) / 3600)
    }
}

impl ProviderUsage {
    /// `data from 21:54 (12m ago)`, or that there is none yet.
    pub fn data_time(&self) -> String {
        if self.fetched_at > 0 {
            format!("data from {} ({})", clock(self.fetched_at), ago(self.fetched_at))
        } else {
            "no data yet".into()
        }
    }
}

/// "3h12m", "4d", "now" — how long until `at`.
pub fn until(at: i64) -> String {
    if at <= 0 {
        return String::new();
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let s = at - now;
    if s <= 0 {
        "now".into()
    } else if s < 3600 {
        format!("{}m", s / 60)
    } else if s < 86_400 {
        format!("{}h{:02}m", s / 3600, (s % 3600) / 60)
    } else {
        format!("{}d{}h", s / 86_400, (s % 86_400) / 3600)
    }
}

fn printable(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_last_line_of_projects_is_what_to_offer() {
        let lines = |last: &str| vec![r#"{"id":"a1","path":"~/a","command":"x"}"#.to_string(), last.to_string()];
        let (commands, parents) = super::parse_offers(&lines(r#"{"commands":["cyolo","claude --model 'x'"],"parents":["~/Code","~"]}"#));
        assert_eq!((commands.len(), parents), (2, vec!["~/Code".to_string(), "~".to_string()]));
        // An attache-host before 0.6.1.
        assert_eq!(super::parse_offers(&lines(r#"{"commands":["cyolo"]}"#)), (vec!["cyolo".to_string()], Vec::new()));
    }

    #[test]
    fn a_project_carries_its_folder_and_agent() {
        let lines = vec![
            r#"{"id":"a1","name":"Attache","path":"~/Code/Attache","command":"claude","exists":true,"folder":"/home/x/Code/Attache","agent":"claude","agent_label":"Claude"}"#.to_string(),
            r#"{"id":"b2","name":"Old","path":"/w/old","command":"zsh","exists":true}"#.to_string(),
            r#"{"id":"c3","name":"Odd","path":"rel","command":"x","folder":"rel","agent":"no way"}"#.to_string(),
        ];
        let p = super::parse_projects(&lines);
        assert_eq!((p[0].folder.as_str(), p[0].agent.as_deref(), p[0].agent_label.as_deref()), ("/home/x/Code/Attache", Some("claude"), Some("Claude")));
        // An older attache-host: no folder, no agent.
        assert_eq!((p[1].folder.as_str(), p[1].agent.as_deref()), ("", None));
        // A folder that is not a full path, an agent that is not an id.
        assert_eq!((p[2].folder.as_str(), p[2].agent.as_deref()), ("", None));
    }

    #[test]
    fn restore_cards_read_what_the_menus_need() {
        let line = r#"{"server":"200-9","restored":"200-9","order":["@4","@2","x;rm"],"cards":[
            {"id":"aa","here":true,"window":"@4","resume_pending":true,"agent":{"kind":"claude","conversation":"c1"},"path":"/w/alpha","name":"Alpha work"},
            {"id":"bb","here":false,"orphaned":1765000000,"orphan_reason":"closed","agent":{"kind":"agy","conversation":"g1"},"path":"/w/bravo/"},
            {"id":"bad id;","here":true}]}"#.replace('\n', "");
        let r = parse_restore(&[line]).unwrap();
        assert_eq!(r.order, vec!["@4".to_string(), "@2".to_string()]);
        assert_eq!(r.cards.len(), 2, "a card with an id that is not plain is dropped");
        assert!(r.cards[0].resume_pending && r.cards[0].here);
        assert_eq!(r.cards[0].label(), "Alpha work");
        assert!(r.cards[1].orphaned);
        assert_eq!(r.cards[1].label(), "Antigravity · bravo");
        assert!(!r.waiting);
        // A restart not restored yet: a card of the old server on no pane.
        let line = r#"{"server":"300-1","restored":"200-9","order":[],"cards":[{"id":"aa","here":false}]}"#;
        assert!(parse_restore(&[line.to_string()]).unwrap().waiting);
    }

    use super::*;

    #[test]
    fn icons_are_read_and_the_deepest_folder_wins() {
        let lines: Vec<String> = [
            r##"{"folder":"/h/Code","colour":"#102030"}"##,
            r##"{"folder":"/h/Code/A","image":"/h/i/a.png"}"##,
            r##"{"folder":"/h/Code/A/sub","emoji":"🎬"}"##,
            r##"{"folder":"/h/Code/B","why":"`image` does not exist"}"##,
            r##"{"folder":"rel","emoji":"x"}"##,
            r##"{"icons":5}"##,
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let icons = parse_icons(&lines);
        assert_eq!(icons.len(), 3);
        assert_eq!(icons[0].kind, IconKind::Colour);
        assert_eq!(icons[0].colour, Some((0x10, 0x20, 0x30)));
        let at = |p: &str| icon_for(&icons, p).map(|i| i.folder.clone());
        assert_eq!(at("/h/Code/A").as_deref(), Some("/h/Code/A"));
        assert_eq!(at("/h/Code/A/x/y").as_deref(), Some("/h/Code/A"));
        assert_eq!(at("/h/Code/A/sub/z").as_deref(), Some("/h/Code/A/sub"));
        // A sibling whose name starts the same is not inside it.
        assert_eq!(at("/h/Code/AB").as_deref(), Some("/h/Code"));
        assert_eq!(at("/h/Other"), None);
    }

    #[test]
    fn usage_lines_carry_when_the_numbers_are_from() {
        let mut u = Usage::default();
        u.apply(r#"{"t":"usage","provider":"claude","fetched_at":1794114468,"windows":[]}"#);
        assert_eq!(u.providers["claude"].fetched_at, 1_794_114_468);
        assert_eq!(u.providers["claude"].failed_at, 0);
        u.apply(r#"{"t":"usage","provider":"grok","error":"timeout","failed_at":1794114500}"#);
        assert_eq!(u.providers["grok"].fetched_at, 0);
        assert_eq!(u.providers["grok"].data_time(), "no data yet");
    }

    #[test]
    fn data_time_is_a_clock_time_and_an_age() {
        let t = now() - 12 * 60;
        let shown = clock(t);
        // Same day: `HH:MM`; just after midnight it is `MM-DD HH:MM`.
        assert!(shown.len() == 5 || shown.len() == 11, "{shown}");
        assert_eq!(ago(t), "12m ago");
        assert_eq!(ago(now()), "just now");
        assert_eq!(ago(now() - 2 * 3600 - 5 * 60), "2h05m ago");
        let p = ProviderUsage {
            provider: "claude".into(),
            plan: None,
            windows: vec![],
            error: None,
            fetched_at: t,
            failed_at: 0,
        };
        assert_eq!(p.data_time(), format!("data from {shown} (12m ago)"));
    }
}
