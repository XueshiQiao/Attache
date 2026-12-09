//! A child on a pseudo-terminal: `tmux attach`, ssh signing in, lazygit.
//!
//! Made here rather than with `alacritty_terminal::tty::new`, which also
//! installs a signal-hook SIGCHLD handler per pty that writes a byte into a
//! socket pair for alacritty's own event loop to read. This program reads
//! its ptys with a loop of its own (`embed.rs`), so nothing read that
//! socket: at 8192 unread bytes it was full, and the next SIGCHLD's handler
//! blocked in `send` — `MSG_DONTWAIT` does not stop that on macOS (Frank's
//! experiment, 2026-12-06: only `O_NONBLOCK` on the sending end does) — on
//! whichever thread it had interrupted. On 2026-12-06 that was the main
//! thread, and the TUI froze for good (`Recv-Q 8192` on the frozen process).
//! Reading that socket down instead was tried and dropped: alacritty's
//! reader also reaps the child, after which its `Drop` sends SIGHUP to a pid
//! that may by then be someone else's.
//!
//! So: no signal handler at all. The child is reaped by its own `Child`, on
//! a thread (`offmain::hang_up`), and signalled only through that handle,
//! before it is reaped, so the pid is still its own.
//!
//! Everything else is what alacritty does: a UTF-8 line discipline, a new
//! session with the pty as its controlling terminal, the signals a terminal
//! program expects at their defaults, and a non-blocking master — which
//! `embed.rs`'s reader and writer both rely on.

use std::fs::File;
use std::io::{Error, Result};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

pub struct Pty {
    /// None only on the way out (`Drop`).
    child: Option<Child>,
    pid: u32,
    file: File,
}

impl Pty {
    pub fn spawn(program: &str, args: &[String], cwd: Option<PathBuf>, env: &[(&str, &str)], size: libc::winsize) -> Result<Pty> {
        let (mut master, mut slave) = (-1, -1);
        let mut size = size;
        let r = unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), &mut size) };
        if r != 0 {
            return Err(Error::last_os_error());
        }
        let master = unsafe { OwnedFd::from_raw_fd(master) };
        let slave = unsafe { OwnedFd::from_raw_fd(slave) };
        for fd in [master.as_raw_fd(), slave.as_raw_fd()] {
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
        }
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(master.as_raw_fd(), &mut t) == 0 {
                t.c_iflag |= libc::IUTF8;
                libc::tcsetattr(master.as_raw_fd(), libc::TCSANOW, &t);
            }
        }

        let mut command = Command::new(program);
        command.args(args);
        command.stdin(Stdio::from(slave.try_clone()?));
        command.stdout(Stdio::from(slave.try_clone()?));
        command.stderr(Stdio::from(slave.try_clone()?));
        for (k, v) in env {
            command.env(k, v);
        }
        // A shell keeps the folder it is in in PWD as well, and some programs
        // believe PWD over getcwd (yazi does, to keep a symlinked path as
        // typed): left as inherited it names the folder this program was
        // started in, and yazi opened there instead of in the window's folder.
        if let Some(dir) = cwd.as_ref() {
            command.env("PWD", dir);
        }
        // Changed into in the child, and a folder that is gone is not a
        // reason not to start: no `stat` here, on the main thread.
        let cwd = cwd.and_then(|d| std::ffi::CString::new(d.into_os_string().into_vec()).ok());
        unsafe {
            command.pre_exec(move || {
                if let Some(dir) = cwd.as_ref() {
                    libc::chdir(dir.as_ptr());
                }
                // Only async-signal-safe calls between fork and exec.
                if libc::setsid() == -1 {
                    return Err(Error::last_os_error());
                }
                // stdin is the slave: make it this session's terminal.
                if libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(Error::last_os_error());
                }
                for sig in [libc::SIGCHLD, libc::SIGHUP, libc::SIGINT, libc::SIGQUIT, libc::SIGTERM, libc::SIGALRM, libc::SIGPIPE, libc::SIGUSR1] {
                    libc::signal(sig, libc::SIG_DFL);
                }
                Ok(())
            });
        }
        let child = command.spawn()?;
        drop(slave);
        let flags = unsafe { libc::fcntl(master.as_raw_fd(), libc::F_GETFL) };
        unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) };
        Ok(Pty { pid: child.id(), child: Some(child), file: File::from(master) })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn file(&self) -> &File {
        &self.file
    }

    pub fn resize(&self, size: libc::winsize) {
        unsafe { libc::ioctl(self.file.as_raw_fd(), libc::TIOCSWINSZ, &size) };
    }
}

impl Drop for Pty {
    /// Hung up and reaped on a thread; the master closes with `file`.
    fn drop(&mut self) {
        if let Some(child) = self.child.take() {
            crate::offmain::hang_up(child);
        }
    }
}

pub fn winsize(cols: u16, lines: u16, cell: (u16, u16)) -> libc::winsize {
    libc::winsize {
        ws_row: lines,
        ws_col: cols,
        ws_xpixel: cols.saturating_mul(cell.0),
        ws_ypixel: lines.saturating_mul(cell.1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::time::{Duration, Instant};

    fn read_until(file: &File, needle: &str, within: Duration) -> String {
        let mut file = file.try_clone().unwrap();
        let mut got = Vec::new();
        let deadline = Instant::now() + within;
        let mut buf = [0u8; 4096];
        while Instant::now() < deadline && !String::from_utf8_lossy(&got).contains(needle) {
            match file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => got.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(10)),
                Err(_) => break,
            }
        }
        String::from_utf8_lossy(&got).into_owned()
    }

    /// The child has the pty as its controlling terminal, at the size given,
    /// with the environment given.
    #[test]
    fn a_child_gets_its_own_terminal() {
        let pty = Pty::spawn(
            "/bin/sh",
            &["-c".into(), "printf 'tty=%s size=%s term=%s\\n' \"$(tty)\" \"$(stty size)\" \"$TERM\"; sleep 5".into()],
            None,
            &[("TERM", "xterm-256color")],
            winsize(100, 30, (8, 16)),
        )
        .unwrap();
        let out = read_until(pty.file(), "term=", Duration::from_secs(5));
        assert!(out.contains("tty=/dev/ttys"), "{out}");
        assert!(out.contains("size=30 100"), "{out}");
        assert!(out.contains("term=xterm-256color"), "{out}");
    }

    /// No SIGCHLD handler is installed: the cause of the 2026-12-06 freeze
    /// was one per pty, writing into a socket nobody read.
    #[test]
    fn no_sigchld_handler_is_installed() {
        let pty = Pty::spawn("/bin/sh", &["-c".into(), "exit 0".into()], None, &[], winsize(80, 24, (0, 0))).unwrap();
        let mut old: libc::sigaction = unsafe { std::mem::zeroed() };
        unsafe { libc::sigaction(libc::SIGCHLD, std::ptr::null(), &mut old) };
        assert_eq!(old.sa_sigaction, libc::SIG_DFL, "a SIGCHLD handler is installed");
        drop(pty);
    }

    /// Dropping hangs the child up without waiting here, and it is reaped.
    #[test]
    fn drop_hangs_up_and_reaps_off_this_thread() {
        let pty = Pty::spawn("/bin/sleep", &["30".into()], None, &[], winsize(80, 24, (0, 0))).unwrap();
        let pid = pty.pid() as i32;
        let started = Instant::now();
        drop(pty);
        assert!(started.elapsed() < Duration::from_millis(50));
        let deadline = Instant::now() + Duration::from_secs(5);
        while unsafe { libc::kill(pid, 0) } == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "the child is still there, or a zombie");
    }
}
