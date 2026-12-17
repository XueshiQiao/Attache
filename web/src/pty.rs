//! One attache-tui on a pseudo-terminal of its own.
//!
//! The TUI is told it runs in a terminal and it does: the slave side of a
//! pty, the same as under Ghostty or sshd. Whoever holds the master side
//! reads every byte it draws and writes every key it is sent; here that is
//! the WebSocket session, and the terminal that finally parses the bytes is
//! xterm.js in the browser.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Variables that describe the terminal attache-web itself was started
/// in. The TUI's terminal is now xterm.js, so a `TERM_PROGRAM=ghostty`
/// inherited from the shell that ran attache-web would make it ask for
/// things the browser cannot do, and a `TERMINFO` pointing into
/// Ghostty.app could leave `xterm-256color` unresolvable.
const OUTER_TERMINAL: [&str; 12] = [
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "LC_TERMINAL",
    "LC_TERMINAL_VERSION",
    "COLORTERM",
    "TERMINFO",
    "GHOSTTY_RESOURCES_DIR",
    "GHOSTTY_SHELL_FEATURES",
    "ITERM_SESSION_ID",
    "KITTY_WINDOW_ID",
    "WEZTERM_PANE",
    "WINDOWID",
];

/// attache-web may well be started from a tmux pane, and the TUI refuses to
/// run inside a pane of the server it shows (it would draw itself inside
/// itself). Its terminal is the browser, not that pane.
const TMUX_VARS: [&str; 2] = ["TMUX", "TMUX_PANE"];

/// The variables an agent's shell sets: attache-host's `guard reveal`
/// refuses wherever one is present, and attache-web started from an agent's
/// shell must not hand that refusal to the TUI. The same list as
/// `host/src/guard/mod.rs` and `tui/src/host.rs`.
const AGENT_MARKS: [&str; 7] =
    ["CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT", "CODEX_SANDBOX", "CODEX_THREAD_ID", "CODEX_MANAGED_BY_NPM", "_AGY_CMD", "AI_AGENT"];

pub struct Pty {
    master: OwnedFd,
    pub pid: i32,
    /// Set by the reader once it has reaped the child, so a later signal
    /// cannot land on a recycled pid.
    reaped: Arc<AtomicBool>,
}

pub struct Spawned {
    pub pty: Pty,
    /// Everything the TUI writes, in chunks; closed once it has exited.
    pub output: tokio::sync::mpsc::Receiver<Vec<u8>>,
    /// Keys for the TUI. Dropping it ends the writer thread.
    pub input: std::sync::mpsc::Sender<Vec<u8>>,
}

pub fn spawn(program: &Path, args: &[String], cols: u16, rows: u16) -> io::Result<Spawned> {
    let size = winsize(cols, rows);
    let (mut m, mut s) = (0, 0);
    if unsafe { libc::openpty(&mut m, &mut s, std::ptr::null_mut(), std::ptr::null_mut(), &size as *const _ as *mut _) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let master = unsafe { OwnedFd::from_raw_fd(m) };
    let slave = unsafe { OwnedFd::from_raw_fd(s) };
    // openpty's descriptors are inherited by default; the child must hold
    // the slave only as its 0/1/2 (dup2 clears the flag on those), never the
    // master — a child holding the master keeps the pty alive after
    // attache-web lets go of it.
    cloexec(&master)?;
    cloexec(&slave)?;

    let mut cmd = Command::new(program);
    cmd.args(args);
    for k in OUTER_TERMINAL.iter().chain(&TMUX_VARS).chain(&AGENT_MARKS) {
        cmd.env_remove(k);
    }
    // xterm.js answers as an xterm; `attache-web` is the name the TUI keys
    // its picture protocol off (iTerm2's OSC 1337, which xterm.js's image
    // addon draws), since the browser cannot be asked for that.
    cmd.env("TERM", "xterm-256color").env("COLORTERM", "truecolor").env("TERM_PROGRAM", "attache-web");
    if let Some(home) = std::env::var_os("HOME") {
        cmd.current_dir(home);
    }
    cmd.stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(slave.try_clone()?))
        .stderr(Stdio::from(slave));
    // A session of its own with the pty as its controlling terminal: that
    // is what makes the kernel deliver SIGWINCH on a resize and SIGHUP when
    // the master closes, exactly as when a terminal tab is closed.
    unsafe {
        cmd.pre_exec(|| {
            // An ignored signal stays ignored across exec. attache-web run
            // under nohup (measured: it was) would hand the TUI an ignored
            // SIGHUP, and a closed tab would then leave it running until the
            // SIGKILL five seconds later, its children orphaned.
            libc::signal(libc::SIGHUP, libc::SIG_DFL);
            libc::signal(libc::SIGINT, libc::SIG_DFL);
            libc::signal(libc::SIGQUIT, libc::SIG_DFL);
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = cmd.spawn()?;
    let pid = child.id() as i32;
    let reaped = Arc::new(AtomicBool::new(false));

    // Blocking reads on a thread of their own: the pty is an ordinary
    // blocking descriptor and the volume is a terminal's, not a socket's.
    let (out_tx, out_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
    let mut reader = File::from(master.try_clone()?);
    let reaped_r = reaped.clone();
    std::thread::spawn(move || {
        let mut child = child;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match reader.read(&mut buf) {
                // macOS answers EIO, not 0, once the last slave holder is gone.
                Ok(0) => break,
                Ok(n) => {
                    if out_tx.blocking_send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        let _ = child.wait();
        reaped_r.store(true, Ordering::SeqCst);
    });

    let (in_tx, in_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let mut writer = File::from(master.try_clone()?);
    // A thread too: a write blocks when the TUI stops reading (the pty
    // buffer is a few KB), and that must not stall the server's runtime.
    std::thread::spawn(move || {
        while let Ok(bytes) = in_rx.recv() {
            if writer.write_all(&bytes).is_err() {
                break;
            }
        }
    });

    Ok(Spawned { pty: Pty { master, pid, reaped }, output: out_rx, input: in_tx })
}

impl Pty {
    /// The kernel sends the TUI SIGWINCH; it asks the size again and
    /// redraws, the same as when a terminal window is dragged.
    pub fn resize(&self, cols: u16, rows: u16) {
        let size = winsize(cols, rows);
        unsafe {
            libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &size);
        }
    }

    pub fn signal(&self, sig: i32) {
        if !self.reaped.load(Ordering::SeqCst) {
            unsafe {
                libc::kill(self.pid, sig);
            }
        }
    }

    pub fn exited(&self) -> bool {
        self.reaped.load(Ordering::SeqCst)
    }
}

fn winsize(cols: u16, rows: u16) -> libc::winsize {
    libc::winsize { ws_row: rows.max(2), ws_col: cols.max(10), ws_xpixel: 0, ws_ypixel: 0 }
}

fn cloexec(fd: &OwnedFd) -> io::Result<()> {
    let raw = fd.as_raw_fd();
    let flags = unsafe { libc::fcntl(raw, libc::F_GETFD) };
    if flags < 0 || unsafe { libc::fcntl(raw, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
