//! Restarting in place: `kill -USR1 <pid>` makes attache tidy the terminal
//! exactly as quitting does and then exec the binary at the path it was
//! started from — a fresh build, in the same terminal tab, with no tab to
//! close and nothing to retype. tmux keeps every session and window across
//! it, as it does across any quit.
//!
//! What the new process cannot ask tmux for is carried over in one
//! environment variable: the state that is this program's own (hidden
//! windows, folded sessions, windows switched to their terminal, the rail).
//! It is read and removed before any thread or child exists, so nothing this
//! program starts inherits it.

use std::collections::{HashMap, HashSet};
use std::os::unix::process::CommandExt;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::Sender;

use crate::AppEvent;

const CARRY: &str = "ATTACHE_CARRY";

static WAKE: AtomicI32 = AtomicI32::new(-1);

extern "C" fn on_usr1(_: libc::c_int) {
    // Only async-signal-safe work here: one byte down a pipe. A thread
    // blocked on the other end turns it into an event.
    let fd = WAKE.load(Ordering::Relaxed);
    if fd >= 0 {
        unsafe { libc::write(fd, b"r".as_ptr().cast(), 1) };
    }
}

/// `~/.local/state/attache/restartable/<pid>` exists while this process handles
/// SIGUSR1. A build from before restarting existed takes SIGUSR1's default
/// action and simply dies, leaving its tab at a shell prompt — so
/// `reload.sh` signals only a process that has this file.
pub struct Marker(std::path::PathBuf);

impl Drop for Marker {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn mark() -> Option<Marker> {
    let dir = std::path::PathBuf::from(std::env::var_os("HOME")?).join(".local/state/attache/restartable");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(std::process::id().to_string());
    std::fs::write(&path, b"").ok()?;
    Some(Marker(path))
}

/// SIGUSR1 becomes `AppEvent::Restart`. Nothing runs on a timer: the
/// thread sleeps in `read` until a signal writes to the pipe. Keep the
/// marker alive for as long as the handler should be advertised.
pub fn install(events: Sender<AppEvent>) -> Option<Marker> {
    let mut fds = [0; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return None;
    }
    for fd in fds {
        // Neither end may leak into a child, or into the exec'd program.
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    WAKE.store(fds[1], Ordering::Relaxed);
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = on_usr1 as extern "C" fn(libc::c_int) as usize;
        // SA_RESTART: the other threads' blocking reads carry on rather than
        // failing with EINTR because a signal happened to land on them.
        action.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&mut action.sa_mask);
        libc::sigaction(libc::SIGUSR1, &action, std::ptr::null_mut());
    }
    let read_end = fds[0];
    std::thread::spawn(move || {
        let mut byte = [0u8; 1];
        loop {
            let n = unsafe { libc::read(read_end, byte.as_mut_ptr().cast(), 1) };
            if n == 1 {
                if events.send(AppEvent::Restart).is_err() {
                    return;
                }
            } else if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            } else {
                return;
            }
        }
    });
    mark()
}

/// This program's own state, the part tmux holds no copy of. The sets are
/// per host, since every id in them is one host's; the host in front is
/// carried too, so a restart comes back to the host the person was on.
#[derive(Default, Debug, PartialEq)]
pub struct Carried {
    pub hidden: HashMap<String, HashSet<String>>,
    pub collapsed: HashMap<String, HashSet<String>>,
    pub terminal: HashMap<String, HashSet<String>>,
    pub front: Option<String>,
    pub show_rail: Option<bool>,
    pub rail_width: Option<u16>,
    pub rail_look: Option<u8>,
    pub tag_filter: HashMap<String, crate::tag_filter::TagFilter>,
    /// The rail's order of windows per host, kept in order.
    pub order: HashMap<String, Vec<String>>,
    /// The hosts folded under their headings on the rail.
    pub folded: HashSet<String>,
    /// The grid: how its windows were shown, and the chips it was opened
    /// with. It is the front host's.
    pub grid: Option<(crate::grid::View, crate::tag_filter::TagFilter)>,
}

/// A host's name as one word of the carried text: its bytes in hex, so a
/// name with a space in it stays one word.
fn hex(name: &str) -> String {
    name.bytes().map(|b| format!("{b:02x}")).collect()
}

fn unhex(word: &str) -> Option<String> {
    if word.len() % 2 != 0 {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..word.len()).step_by(2).map(|i| u8::from_str_radix(word.get(i..i + 2)?, 16).ok()).collect();
    String::from_utf8(bytes?).ok().filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
}

impl Carried {
    pub fn encode(&self) -> String {
        let mut out = String::new();
        for (key, map) in [("hidden", &self.hidden), ("collapsed", &self.collapsed), ("terminal", &self.terminal)] {
            let mut hosts: Vec<&String> = map.keys().collect();
            hosts.sort();
            for host in hosts {
                let mut v: Vec<&str> = map[host].iter().map(String::as_str).collect();
                v.sort();
                out += &format!("{key} {} {}\n", hex(host), v.join(" "));
            }
        }
        let mut hosts: Vec<&String> = self.order.keys().collect();
        hosts.sort();
        for host in hosts {
            out += &format!("order {} {}\n", hex(host), self.order[host].join(" "));
        }
        let mut hosts: Vec<&String> = self.tag_filter.keys().collect();
        hosts.sort();
        for host in hosts {
            out += &format!("tag_filter {} {}\n", hex(host), self.tag_filter[host].encode());
        }
        if !self.folded.is_empty() {
            let mut hosts: Vec<String> = self.folded.iter().map(|h| hex(h)).collect();
            hosts.sort();
            out += &format!("folded {}\n", hosts.join(" "));
        }
        if let Some(front) = &self.front {
            out += &format!("front {}\n", hex(front));
        }
        if let Some(show) = self.show_rail {
            out += &format!("show_rail {show}\n");
        }
        if let Some(width) = self.rail_width {
            out += &format!("rail_width {width}\n");
        }
        if let Some(look) = self.rail_look {
            out += &format!("rail_look {look}\n");
        }
        if let Some((view, which)) = &self.grid {
            let view = match view {
                crate::grid::View::Cards => "cards",
                crate::grid::View::Tiles => "tiles",
                crate::grid::View::Large => "large",
            };
            out += &format!("grid {view} {}\n", which.encode());
        }
        out
    }

    /// Only tmux ids get through: the value is our own, but it arrives in
    /// the environment, and every id is used to build a tmux command. A
    /// line from a build before hosts (`hidden @3 @4`, no host) is the
    /// front host's, filed under "".
    pub fn decode(text: &str) -> Carried {
        let mut c = Carried::default();
        let id = |s: &str| {
            let mut chars = s.chars();
            matches!(chars.next(), Some('$' | '@' | '%')) && s.len() > 1 && chars.all(|ch| ch.is_ascii_digit())
        };
        for line in text.lines() {
            let (key, rest) = line.split_once(' ').unwrap_or((line, ""));
            match key {
                "front" => c.front = unhex(rest.trim()),
                "folded" => {
                    c.folded = rest.split(' ').filter_map(unhex).collect();
                    continue;
                }
                "show_rail" => c.show_rail = rest.parse().ok(),
                "rail_width" => c.rail_width = rest.parse().ok(),
                "grid" => {
                    let (view, words) = rest.split_once(' ').unwrap_or((rest, ""));
                    let view = match view {
                        // A build from before the cards said whether the
                        // tiles were in front.
                        "cards" | "true" | "false" => Some(crate::grid::View::Cards),
                        "tiles" => Some(crate::grid::View::Tiles),
                        "large" => Some(crate::grid::View::Large),
                        _ => None,
                    };
                    c.grid = view.map(|view| (view, crate::tag_filter::TagFilter::decode(words)));
                    continue;
                }
                "rail_look" => c.rail_look = rest.parse().ok().filter(|n: &u8| *n < 4),
                "tag_filter" => {
                    let (host, words) = rest.split_once(' ').unwrap_or((rest, ""));
                    if let Some(host) = unhex(host) {
                        c.tag_filter.insert(host, crate::tag_filter::TagFilter::decode(words));
                    }
                    continue;
                }
                _ => {}
            }
            let mut words = rest.split(' ').filter(|w| !w.is_empty()).peekable();
            let host = match words.peek() {
                Some(w) if id(w) => String::new(),
                Some(w) => match unhex(w) {
                    Some(h) => {
                        words.next();
                        h
                    }
                    None => continue,
                },
                None => String::new(),
            };
            let listed: Vec<String> = words.filter(|s| id(s)).map(str::to_string).collect();
            let set = || listed.iter().cloned().collect::<HashSet<_>>();
            match key {
                "hidden" => {
                    c.hidden.insert(host, set());
                }
                "collapsed" => {
                    c.collapsed.insert(host, set());
                }
                "terminal" => {
                    c.terminal.insert(host, set());
                }
                "order" => {
                    c.order.insert(host, listed.clone());
                }

                _ => {}
            }
        }
        c
    }
}

/// The carried state, removed from the environment. Call before any thread
/// is started: changing the environment is only sound while nothing else
/// can be reading it.
pub fn take_carried() -> Option<Carried> {
    let text = std::env::var(CARRY).ok()?;
    unsafe { std::env::remove_var(CARRY) };
    Some(Carried::decode(&text))
}

/// Replaces this process with the binary at the path it was started from.
/// Returns only when that failed.
pub fn exec(carried: &Carried) -> String {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => return format!("could not find my own binary: {e}"),
    };
    // Every descriptor still open is closed by the exec rather than handed
    // to the new program: a pty or pipe end kept open would keep a child of
    // the old program from ever seeing its end.
    let max = unsafe { libc::getdtablesize() }.min(4096);
    for fd in 3..max {
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    // `exec` runs no destructor: the new image makes its own marker.
    crate::summon::unmark();
    let err = std::process::Command::new(&exe).args(std::env::args_os().skip(1)).env(CARRY, carried.encode()).exec();
    format!("could not restart {}: {err}", exe.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn carried_state_round_trips_and_drops_anything_but_ids() {
        let c = Carried {
            hidden: [("local".to_string(), set(&["@3", "@12"])), ("my mini".to_string(), set(&["@3"]))].into(),
            collapsed: [("local".to_string(), set(&["$2"]))].into(),
            terminal: [("mini".to_string(), set(&["@40"]))].into(),
            front: Some("my mini".into()),
            show_rail: Some(false),
            rail_width: Some(36),
            rail_look: Some(2),
            tag_filter: [
                ("local".to_string(), crate::tag_filter::TagFilter::Tags(["74759900".to_string(), "cc6b1a1f".to_string()].into())),
                ("my mini".to_string(), crate::tag_filter::TagFilter::Untagged),
            ]
            .into(),
            order: [("local".to_string(), vec!["@12".to_string(), "@3".to_string(), "@40".to_string()])].into(),
            folded: ["my mini".to_string(), "local".to_string()].into(),
            grid: Some((crate::grid::View::Large, crate::tag_filter::TagFilter::Tags(["74759900".to_string()].into()))),
        };
        assert_eq!(Carried::decode(&c.encode()), c);
        let hostile = Carried::decode("hidden 6d696e69 @1 x;rm @2' @ $\ncollapsed $1\nrail_width wide\n");
        assert_eq!(hostile.hidden, [("mini".to_string(), set(&["@1"]))].into());
        assert_eq!(hostile.rail_width, None);
    }

    /// What a build from before hosts hands the new one on a restart.
    #[test]
    fn the_old_form_is_the_front_host_s() {
        let old = Carried::decode("hidden @3 @4\ncollapsed \nterminal @9\nshow_rail true\n");
        assert_eq!(old.hidden, [(String::new(), set(&["@3", "@4"]))].into());
        assert_eq!(old.terminal, [(String::new(), set(&["@9"]))].into());
        assert_eq!(old.front, None);
    }
}
