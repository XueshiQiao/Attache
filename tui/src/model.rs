//! What tmux last said about sessions, windows and clients. Nothing here is
//! authored by this program; every field is a tmux format variable.

pub const SEP: char = '\u{01}';

/// `@attache_order` is the position the Mac app's rail was dragged into;
/// sessions are drawn in that order so both rails agree.
pub const SESSIONS_FORMAT: &str = "#{session_id}\u{01}#{@attache_order}\u{01}#{session_name}";
/// `@attache_tags` is the window's tag ids, joined by commas (attache-cli's
/// protocol); the three `pane_` fields are the active pane's: its folder,
/// its id (the pane a window with no agent is named after) and the program
/// running in it (the name when nobody gave one).
pub const WINDOWS_FORMAT: &str = "#{session_id}\u{01}#{window_id}\u{01}#{window_index}\u{01}#{window_active}\u{01}#{@attache_tags}\u{01}#{pane_current_path}\u{01}#{pane_id}\u{01}#{pane_current_command}\u{01}#{window_name}";
/// Every pane's title, and whether a person gave it: attache-cli's `rename`
/// marks those panes `@attache_renamed`; and its place in its window, which
/// orders a window's agents the way tmux numbers its panes.
pub const TITLES_FORMAT: &str = "#{pane_id}\u{01}#{@attache_renamed}\u{01}#{pane_index}\u{01}#{pane_title}";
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
    /// Given by a person through `attache-cli rename`; nothing in the pane
    /// can write over it until it is restored.
    pub renamed: bool,
    /// `pane_index`: where the pane is in its window, from 0 (or tmux's
    /// `pane-base-index`).
    pub index: u32,
    pub title: String,
}

#[derive(Clone, Debug)]
pub struct Client {
    pub pid: u32,
    pub name: String,
    pub session: String,
}

/// Sorted the way the Mac app sorts them: by `@attache_order` where it is
/// set, tmux's own order for ties and for sessions that were never dragged.
pub fn parse_sessions(lines: &[String]) -> Vec<Session> {
    let mut listed: Vec<(usize, Option<i64>, Session)> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, line)| {
            let mut f = line.split(SEP);
            let id = f.next()?.to_string();
            let order = f.next()?.trim().parse().ok();
            let name = printable(&f.collect::<Vec<_>>().join("\u{01}"));
            Some((i, order, Session { id, name }))
        })
        .collect();
    listed.sort_by(|a, b| match (a.1, b.1) {
        (Some(x), Some(y)) if x != y => x.cmp(&y),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        _ => a.0.cmp(&b.0),
    });
    listed.into_iter().map(|(_, _, s)| s).collect()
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
                tags: f
                    .next()?
                    .split(',')
                    .filter(|t| crate::host::is_safe_id(t))
                    .map(str::to_string)
                    .collect(),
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
            let renamed = f.next()? == "1";
            let index = f.next()?.parse().unwrap_or(0);
            // Last, so a separator inside it cannot shift the others.
            let title = printable(&f.collect::<Vec<_>>().join("\u{01}"));
            Some((pane, PaneTitle { renamed, index, title }))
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
