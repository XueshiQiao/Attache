//! Opening the agents dashboard from outside the terminal:
//! `attache-tui --dashboard`, for a global shortcut (the owner's ask,
//! 2026-12-08: a key that works whichever terminal the TUI is in, bound
//! with HyperCapsLock or any launcher that can run a command).
//!
//! It goes to the TUI looked at last — each running one keeps
//! `~/.local/state/attache/summon/<pid>` and touches it whenever its terminal
//! gains the focus — sends it SIGUSR2, and brings the terminal app it runs
//! in to the front. The TUI opens its dashboard, or puts it away when it is
//! already up in front of the person, so the same key opens and closes it.
//!
//! The signal is turned into an event the way SIGUSR1 is for restarts
//! (`restart.rs`): the handler writes one byte down a pipe and a thread
//! asleep on the other end sends the event. Nothing runs on a timer. The
//! pipe's writing end does not block, so a handler that lands on the main
//! thread can never wait there (`pty.rs` has the freeze that rule comes
//! from): a byte that does not fit is a press already waiting.
//!
//! `attache-tui --show <$session> <@window>` is the same road for a window
//! (`attache-host show` and `ask --show` run it): a signal carries no words,
//! so which window is written to `<pid>.show` beside the marker first, and the
//! thread that hears the signal takes it from there.
//!
//! Only a pid with a marker is signalled: SIGUSR2's default action kills a
//! process, which is what a TUI from before this existed would do with it.

use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::Sender;

use crate::{AppEvent, tmux};

static WAKE: AtomicI32 = AtomicI32::new(-1);

extern "C" fn on_usr2(_: libc::c_int) {
    let fd = WAKE.load(Ordering::Relaxed);
    if fd >= 0 {
        unsafe { libc::write(fd, b"d".as_ptr().cast(), 1) };
    }
}

fn dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state/attache/summon"))
}

/// The window a TUI is asked to show, `$1 @31`.
fn asked_path(process_id: u32) -> Option<PathBuf> {
    Some(dir()?.join(format!("{process_id}.show")))
}

fn take_asked_window(process_id: u32) -> Option<(String, String)> {
    let asked_file = asked_path(process_id)?;
    let asked_text = std::fs::read_to_string(&asked_file).ok()?;
    let _ = std::fs::remove_file(&asked_file);
    parse_asked(&asked_text)
}

fn parse_asked(asked_text: &str) -> Option<(String, String)> {
    let (session_id, window_id) = asked_text.trim().split_once(' ')?;
    (tmux::is_id(session_id, '$') && tmux::is_id(window_id, '@')).then(|| (session_id.to_string(), window_id.to_string()))
}

/// This process's marker; removed when the TUI quits, and before a restart
/// execs (the new image makes its own).
pub struct Marker(PathBuf);

impl Drop for Marker {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Take the marker away by hand: `exec` runs no destructor.
pub fn unmark() {
    if let Some(dir) = dir() {
        let _ = std::fs::remove_file(dir.join(std::process::id().to_string()));
    }
}

/// SIGUSR2 becomes `AppEvent::Summon`. Before the screen is taken over.
pub fn install(events: Sender<AppEvent>) -> Option<Marker> {
    let mut fds = [0; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return None;
    }
    for fd in fds {
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    unsafe {
        let flags = libc::fcntl(fds[1], libc::F_GETFL);
        libc::fcntl(fds[1], libc::F_SETFL, flags | libc::O_NONBLOCK);
    }
    WAKE.store(fds[1], Ordering::Relaxed);
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = on_usr2 as extern "C" fn(libc::c_int) as usize;
        action.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&mut action.sa_mask);
        libc::sigaction(libc::SIGUSR2, &action, std::ptr::null_mut());
    }
    let read_end = fds[0];
    std::thread::spawn(move || {
        let mut byte = [0u8; 1];
        loop {
            let n = unsafe { libc::read(read_end, byte.as_mut_ptr().cast(), 1) };
            if n == 1 {
                // Here and not where the event is handled: a file is not
                // read on the main thread.
                if events.send(AppEvent::Summon(take_asked_window(std::process::id()))).is_err() {
                    return;
                }
            } else if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            } else {
                return;
            }
        }
    });
    let dir = dir()?;
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(std::process::id().to_string());
    std::fs::write(&path, b"").ok()?;
    Some(Marker(path))
}

/// The terminal gained the focus: this TUI is the one looked at last. A
/// file's time is written off the main thread, by the caller.
pub fn touch() {
    if let Some(dir) = dir() {
        let path = dir.join(std::process::id().to_string());
        if path.exists() {
            let _ = std::fs::write(&path, b"");
        }
    }
}

/// The program a pid runs, by path; None when it is gone.
fn exe(pid: i32) -> Option<String> {
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 {
        return None;
    }
    buf.truncate(n as usize);
    String::from_utf8(buf).ok()
}

fn parent(pid: i32) -> Option<i32> {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
    let n = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&mut info as *mut libc::proc_bsdinfo).cast(), size) };
    (n == size).then_some(info.pbi_ppid as i32).filter(|p| *p > 1)
}

/// The app bundle a process runs under: the nearest ancestor whose program
/// is inside a `.app` — the terminal (Ghostty, iTerm2, Terminal, WezTerm…).
fn app_of(pid: i32) -> Option<String> {
    let mut at = parent(pid);
    for _ in 0..32 {
        let p = at?;
        if let Some(path) = exe(p) {
            if let Some(i) = path.find(".app/Contents/MacOS/") {
                return Some(path[..i + 4].to_string());
            }
        }
        at = parent(p);
    }
    None
}

/// Which TUI a press goes to: of the markers whose process is still an
/// attache-tui, the one touched last.
fn target() -> Option<i32> {
    let mut best: Option<(std::time::SystemTime, i32)> = None;
    for entry in std::fs::read_dir(dir()?).ok()?.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<i32>().ok()) else { continue };
        let alive = exe(pid).is_some_and(|p| p.ends_with("/attache-tui"));
        if !alive {
            // Left by a TUI killed with its tab.
            let _ = std::fs::remove_file(entry.path());
            continue;
        }
        let Ok(when) = entry.metadata().and_then(|m| m.modified()) else { continue };
        if best.is_none_or(|(t, _)| when > t) {
            best = Some((when, pid));
        }
    }
    best.map(|(_, pid)| pid)
}

/// `attache-tui --dashboard`: the exit status.
pub fn run_cli() -> i32 {
    let Some(pid) = target() else {
        eprintln!("attache-tui: no running attache-tui to show the dashboard in");
        return 1;
    };
    call_forward(pid)
}

/// `attache-tui --show <$session> <@window>`: the exit status.
pub fn run_show(session_id: &str, window_id: &str) -> i32 {
    let asked_text = format!("{session_id} {window_id}");
    if parse_asked(&asked_text).is_none() {
        eprintln!("attache-tui: --show takes a session and a window, $1 @31");
        return 2;
    }
    let Some(pid) = target() else {
        eprintln!("attache-tui: no running attache-tui to show it in");
        return 1;
    };
    let is_written = asked_path(pid as u32).is_some_and(|asked_file| std::fs::write(asked_file, asked_text).is_ok());
    if !is_written {
        eprintln!("attache-tui: could not say which window to show");
        return 1;
    }
    call_forward(pid)
}

fn call_forward(pid: i32) -> i32 {
    if unsafe { libc::kill(pid, libc::SIGUSR2) } != 0 {
        eprintln!("attache-tui: could not signal pid {pid}: {}", std::io::Error::last_os_error());
        return 1;
    }
    // Then its terminal to the front. `open -a` brings the app forward with
    // its last window; it cannot pick the tab, so a TUI in a tab behind
    // another one opens its dashboard there.
    if let Some(app) = app_of(pid) {
        let _ = std::process::Command::new("/usr/bin/open").arg("-a").arg(&app).status();
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_session_and_a_window_are_shown() {
        assert_eq!(parse_asked("$1 @31\n"), Some(("$1".into(), "@31".into())));
        for wrong_text in ["", "@31", "@31 $1", "$1 @31; kill-server", "$1 name"] {
            assert_eq!(parse_asked(wrong_text), None, "{wrong_text}");
        }
    }
}
