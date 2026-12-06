//! The main thread never waits on a child or on I/O (the owner's rule,
//! 2026-12-06, `~/AGENTS.md` §12). It draws and reads keys; anything that
//! can block — a `wait`, a write into a pipe or a pty whose reader has
//! stopped, a command run to its end, the network behind ssh above all —
//! happens on a thread of its own and comes back as an event
//! (`App::off_main`).
//!
//! Two exceptions, both outside the event loop or unavoidable: the work
//! before the screen is taken over (settings, the ssh master for `--host`,
//! the first tmux checks), and writing frames to the terminal this program
//! runs in, which every terminal program does synchronously. `settle` is
//! the one bounded wait, after the screen is given back on a quit or a
//! restart.
//!
//! What prompted it: the TUI froze for good on 2026-12-06. A SIGCHLD
//! handler alacritty had installed blocked on a full socket, on whichever
//! thread it interrupted — the main thread (`pty.rs` has the cause, and why
//! there is no such handler any more). That handler could have stopped the
//! main thread anywhere; it happened to be inside a `Child::wait`, which is
//! one more reason this file exists, not the root of that freeze.

use std::io::Write;
use std::process::Child;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// Children killed and not yet reaped, each by a thread of its own.
static PENDING: AtomicUsize = AtomicUsize::new(0);
static SETTLED: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());

/// How long a child that was hung up gets before SIGKILL.
const GRACE: Duration = Duration::from_secs(2);

/// `first` is sent now (0: none); a child still there after `GRACE` is
/// killed, unless `first` was none, in which case it is waited for.
fn reaping(child: Child, first: libc::c_int) {
    // Sent here, by the handle: nothing in this program reaps a child
    // except its own `Child`, so until the wait below the pid cannot have
    // been given to anyone else.
    if first != 0 {
        unsafe { libc::kill(child.id() as libc::pid_t, first) };
    }
    PENDING.fetch_add(1, Ordering::SeqCst);
    std::thread::spawn(move || {
        let mut child = child;
        if first == libc::SIGHUP {
            let deadline = Instant::now() + GRACE;
            while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            if matches!(child.try_wait(), Ok(None)) {
                let _ = child.kill();
            }
        }
        let _ = child.wait();
        PENDING.fetch_sub(1, Ordering::SeqCst);
        SETTLED.1.notify_all();
    });
}

/// Ends a child now and reaps it on a thread.
pub fn reap(child: Child) {
    reaping(child, libc::SIGKILL);
}

/// A terminal's child is hung up, as closing a terminal does, and killed if
/// it is still there after `GRACE` — a program that ignores SIGHUP would
/// otherwise hold its reaper and its pty for good.
pub fn hang_up(child: Child) {
    reaping(child, libc::SIGHUP);
}

/// A child that ends by itself — `ssh -O exit` at a quit — waited for on a
/// thread, and counted by `settle`.
pub fn wait_for(child: Child) {
    reaping(child, 0);
}

/// Waits, at most `limit`, for every child handed to `reap`, `hang_up` or
/// `wait_for` to
/// be reaped. Only once the screen is given back, before a quit returns or
/// a restart execs: a thread does not survive `exec`, and a child its
/// reaper had not waited for yet would stay a zombie of the new program,
/// which has no handle on it (Frank's review, 2026-12-06: 6, 1 and 1 left
/// in three runs).
pub fn settle(limit: Duration) {
    let deadline = Instant::now() + limit;
    let mut guard = SETTLED.0.lock().unwrap_or_else(|e| e.into_inner());
    while PENDING.load(Ordering::SeqCst) > 0 {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        guard = SETTLED.1.wait_timeout(guard, left.min(Duration::from_millis(50))).unwrap_or_else(|e| e.into_inner()).0;
    }
}

/// Bytes for a pipe or a pty, written in order by a thread of their own, so
/// a reader that stopped reading — a wedged child, ssh on a network that
/// went quiet — holds up that thread and never the main one. The thread ends
/// when the queue is dropped or a write fails.
pub struct Queue {
    tx: Sender<Vec<u8>>,
}

impl Queue {
    /// `write` returns false when the far end is gone.
    pub fn new(mut write: impl FnMut(&[u8]) -> bool + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            while let Ok(bytes) = rx.recv() {
                if !write(&bytes) {
                    return;
                }
            }
        });
        Queue { tx }
    }

    /// For a blocking writer, such as a child's stdin.
    pub fn for_writer(mut w: impl Write + Send + 'static) -> Self {
        Queue::new(move |bytes| w.write_all(bytes).is_ok() && w.flush().is_ok())
    }

    /// Never blocks. False once the writing thread has ended.
    pub fn send(&self, bytes: Vec<u8>) -> bool {
        self.tx.send(bytes).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pipe nobody reads fills at 64 KiB; sending a megabyte into it must
    /// still return at once.
    #[test]
    fn a_full_pipe_never_holds_the_sender() {
        let mut fds = [0; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let writer = unsafe { <std::fs::File as std::os::fd::FromRawFd>::from_raw_fd(fds[1]) };
        let q = Queue::for_writer(writer);
        let started = Instant::now();
        for _ in 0..16 {
            assert!(q.send(vec![b'x'; 64 * 1024]));
        }
        assert!(started.elapsed() < Duration::from_millis(200), "{:?}", started.elapsed());
        unsafe { libc::close(fds[0]) };
    }

    fn gone(pid: i32, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        while Instant::now() < deadline {
            // Reaped, not merely dead: a zombie still answers kill(pid, 0).
            if unsafe { libc::kill(pid, 0) } != 0 {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    /// The caller does not wait, and the child is reaped, not left a zombie.
    #[test]
    fn reaping_does_not_wait_here() {
        let child = std::process::Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let pid = child.id() as i32;
        let started = Instant::now();
        reap(child);
        assert!(started.elapsed() < Duration::from_millis(50));
        assert!(gone(pid, Duration::from_secs(5)), "the child is still there");
    }

    /// A child that ignores SIGHUP is killed once the grace is over, and
    /// `settle` waits for that and returns.
    #[test]
    fn a_child_that_ignores_the_hang_up_is_killed_and_settled() {
        let child = std::process::Command::new("/bin/sh").args(["-c", "trap '' HUP; sleep 30"]).spawn().unwrap();
        let pid = child.id() as i32;
        std::thread::sleep(Duration::from_millis(200));
        let started = Instant::now();
        hang_up(child);
        assert!(started.elapsed() < Duration::from_millis(50));
        settle(Duration::from_secs(10));
        assert!(started.elapsed() >= GRACE, "{:?}", started.elapsed());
        assert!(gone(pid, Duration::from_millis(500)), "the child outlived its grace");
    }
}
