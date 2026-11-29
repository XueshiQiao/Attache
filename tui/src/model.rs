//! What tmux last said about sessions, windows and clients. Nothing here is
//! authored by this program; every field is a tmux format variable.

pub const SEP: char = '\u{01}';

pub const SESSIONS_FORMAT: &str = "#{session_id}\u{01}#{session_name}";
pub const WINDOWS_FORMAT: &str =
    "#{session_id}\u{01}#{window_id}\u{01}#{window_index}\u{01}#{window_active}\u{01}#{window_name}";
pub const CLIENTS_FORMAT: &str = "#{client_pid}\u{01}#{client_name}\u{01}#{session_id}";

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
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct Client {
    pub pid: u32,
    pub name: String,
    pub session: String,
}

pub fn parse_sessions(lines: &[String]) -> Vec<Session> {
    lines
        .iter()
        .filter_map(|line| {
            let mut f = line.split(SEP);
            Some(Session { id: f.next()?.to_string(), name: printable(f.next()?) })
        })
        .collect()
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
                // The name is the last field so a separator inside it, which
                // tmux would allow, cannot shift the others.
                name: printable(&f.collect::<Vec<_>>().join("\u{01}")),
            })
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
