//! What tmux last said about sessions, windows and clients. Nothing here is
//! authored by this program; every field is a tmux format variable.

pub const SEP: char = '\u{01}';

pub const SESSIONS_FORMAT: &str = "#{session_id}\u{01}#{session_name}";
/// The three `pane_` fields are the active pane's: its folder, its id (the
/// pane a window with no agent is named after) and the program running in
/// it (the name when nobody gave one). A window's tags are not tmux's: they
/// come from attache-host's cards (`Cards`).
pub const WINDOWS_FORMAT: &str = "#{session_id}\u{01}#{window_id}\u{01}#{window_index}\u{01}#{window_active}\u{01}#{pane_current_path}\u{01}#{pane_id}\u{01}#{pane_current_command}\u{01}#{window_name}";
/// Every pane's title, and its place in its window, which orders a window's
/// agents the way tmux numbers its panes. Whether a person gave the title
/// comes from the cards. Then where tmux draws the pane (`Place`), so a
/// window split into panes can show a chat page over each agent's pane,
/// exactly where tmux has it — tmux's layout, never one of this program's.
pub const TITLES_FORMAT: &str = "#{pane_id}\u{01}#{pane_index}\u{01}#{window_id}\u{01}#{pane_left}\u{01}#{pane_top}\u{01}#{pane_width}\u{01}#{pane_height}\u{01}#{window_zoomed_flag}\u{01}#{window_width}\u{01}#{window_height}\u{01}#{status}\u{01}#{status-position}\u{01}#{pane_title}";
/// The last field is the global `@attache_tui_content` (`Split` in main.rs),
/// the same on every line; `parse_clients` does not read it.
pub const CLIENTS_FORMAT: &str = "#{client_pid}\u{01}#{client_name}\u{01}#{session_id}\u{01}#{@attache_tui_content}";

#[derive(Clone, Debug)]
pub struct Session {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct Window {
    pub session: String,
    pub id: String,
    pub index: u32,
    pub active: bool,
    pub tags: Vec<String>,
    pub path: String,
    /// The active pane.
    pub pane: String,
    /// The program running in the active pane (`pane_current_command`).
    pub command: String,
    pub name: String,
}

/// A pane's title as tmux has it.
#[derive(Clone, Debug, Default)]
pub struct PaneTitle {
    /// Given by a person through `attache-host rename`; nothing in the pane
    /// can write over it until it is restored.
    pub renamed: bool,
    /// `pane_index`: where the pane is in its window, from 0 (or tmux's
    /// `pane-base-index`).
    pub index: u32,
    pub title: String,
    pub place: Place,
}

/// Where tmux draws a pane in its window, in cells, and what a client
/// attached to the window shows around it. Measured on tmux 3.6a and
/// next-3.9: the four `pane_` numbers are relative to the window's top
/// left, `window_height` leaves out the status line, and while the window
/// is zoomed every other pane keeps its old numbers — only the active
/// pane is on the screen then.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Place {
    pub window: String,
    pub left: u16,
    pub top: u16,
    pub width: u16,
    pub height: u16,
    pub zoomed: bool,
    pub window_width: u16,
    pub window_height: u16,
    /// Rows of tmux's status line (the `status` option: off, on, 2 to 5).
    pub status_rows: u16,
    pub status_top: bool,
}

#[derive(Clone, Debug)]
pub struct Client {
    pub pid: u32,
    pub name: String,
    pub session: String,
}

/// In tmux's own order.
pub fn parse_sessions(lines: &[String]) -> Vec<Session> {
    lines
        .iter()
        .filter_map(|line| {
            let mut f = line.split(SEP);
            let id = f.next()?.to_string();
            let name = printable(&f.collect::<Vec<_>>().join("\u{01}"));
            Some(Session { id, name })
        })
        .collect()
}

/// What attache-host's cards say about this host's panes (the `cards` line
/// of `agents --watch`, issue #51): each window's tags and each name a
/// person gave a pane. tmux holds neither.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cards {
    pub tags: std::collections::HashMap<String, Vec<String>>,
    pub names: std::collections::HashMap<String, String>,
}

impl Cards {
    pub fn parse(o: &serde_json::Map<String, serde_json::Value>) -> Cards {
        let mut cards = Cards::default();
        for row in o.get("panes").and_then(|p| p.as_array()).into_iter().flatten() {
            let text = |k: &str| row.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
            let (pane, window) = (text("pane"), text("window"));
            let tags: Vec<String> = row
                .get("tags")
                .and_then(|t| t.as_array())
                .into_iter()
                .flatten()
                .filter_map(|t| t.as_str())
                .filter(|t| crate::host::is_safe_id(t))
                .map(str::to_string)
                .collect();
            if !tags.is_empty() && !window.is_empty() {
                cards.tags.insert(window, tags);
            }
            let name = text("name");
            if !name.is_empty() && !pane.is_empty() {
                cards.names.insert(pane, printable(&name));
            }
        }
        cards
    }

    pub fn apply_windows(&self, windows: &mut [Window]) {
        for w in windows {
            w.tags = self.tags.get(&w.id).cloned().unwrap_or_default();
        }
    }

    pub fn apply_titles(&self, titles: &mut std::collections::HashMap<String, PaneTitle>) {
        for (pane, t) in titles.iter_mut() {
            match self.names.get(pane) {
                Some(name) => {
                    t.renamed = true;
                    t.title = name.clone();
                }
                None => t.renamed = false,
            }
        }
    }
}

pub fn parse_windows(lines: &[String]) -> Vec<Window> {
    lines
        .iter()
        .filter_map(|line| {
            let mut f = line.split(SEP);
            Some(Window {
                session: f.next()?.to_string(),
                id: f.next()?.to_string(),
                index: f.next()?.parse().ok()?,
                active: f.next()? == "1",
                tags: Vec::new(),
                path: f.next()?.to_string(),
                pane: f.next()?.to_string(),
                command: printable(f.next()?),
                // The name is the last field so a separator inside it, which
                // tmux would allow, cannot shift the others.
                name: printable(&f.collect::<Vec<_>>().join("\u{01}")),
            })
        })
        .collect()
}

pub fn parse_titles(lines: &[String]) -> std::collections::HashMap<String, PaneTitle> {
    lines
        .iter()
        .filter_map(|line| {
            let mut f = line.split(SEP);
            let pane = f.next()?.to_string();
            let index = f.next()?.parse().unwrap_or(0);
            let window = f.next()?.to_string();
            let mut n = || f.next().and_then(|v| v.parse::<u16>().ok()).unwrap_or(0);
            let (left, top, width, height) = (n(), n(), n(), n());
            let zoomed = n() == 1;
            let (window_width, window_height) = (n(), n());
            let status_rows = match f.next()? {
                "off" => 0,
                "on" => 1,
                rows => rows.parse().unwrap_or(1),
            };
            let status_top = f.next()? == "top";
            let place =
                Place { window, left, top, width, height, zoomed, window_width, window_height, status_rows, status_top };
            // Last, so a separator inside it cannot shift the others.
            let title = printable(&f.collect::<Vec<_>>().join("\u{01}"));
            Some((pane, PaneTitle { renamed: false, index, title, place }))
        })
        .collect()
}

pub fn parse_clients(lines: &[String]) -> Vec<Client> {
    lines
        .iter()
        .filter_map(|line| {
            let mut f = line.split(SEP);
            Some(Client {
                pid: f.next()?.parse().ok()?,
                name: f.next()?.to_string(),
                session: f.next()?.to_string(),
            })
        })
        .collect()
}

/// A window name is arbitrary text; a control character in it would be
/// written straight to the outer terminal.
fn printable(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { '?' } else { c }).collect()
}
