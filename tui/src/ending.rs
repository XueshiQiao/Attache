//! SIGTERM and SIGHUP end this program the way Ctrl-] q does: through the
//! event loop, so the way out kills every child by its handle — the control
//! clients, the `tmux attach` pty, the attache-host streams — and closes
//! the ssh masters.
//!
//! Without this both took their default action and the process simply
//! vanished, leaving each child to notice by itself that its pipes had
//! closed. On 2026-12-09 a SIGTERMed TUI left its control client running
//! (parent 1), and because a tmux server exits only once its last client
//! has gone, the owner's `kill-server` that followed ended every pane but
//! left the server holding its socket: the new server could not start
//! ("server exited unexpectedly") until that client was killed by hand
//! (issue #56). SIGHUP is the same case and the commoner one: it is what
//! closing the terminal tab sends.
//!
//! A program that is wedged must still die when asked, so the thread that
//! hands the signal on gives the way out `LONGEST`; if the process is
//! still here after it, the signal's default action is put back and the
//! signal raised again, which is what happened before this file existed.

use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::Sender;
use std::time::Duration;

use crate::AppEvent;

static WAKE: AtomicI32 = AtomicI32::new(-1);

/// Longer than the way out takes: the 3 s `offmain::settle` gives the
/// children, with the 2 s grace a hung-up one gets inside it.
const LONGEST: Duration = Duration::from_secs(8);

extern "C" fn on_signal(signal: libc::c_int) {
    // Only async-signal-safe work here: the signal's number, one byte, down
    // a pipe. A thread blocked on the other end turns it into an event.
    let fd = WAKE.load(Ordering::Relaxed);
    if fd >= 0 {
        let byte = signal as u8;
        unsafe { libc::write(fd, (&byte as *const u8).cast(), 1) };
    }
}

/// SIGTERM and SIGHUP become `AppEvent::Ended`. Nothing runs on a timer:
/// the thread sleeps in `read` until a signal writes to the pipe.
pub fn install(events: Sender<AppEvent>) {
    let mut fds = [0; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return;
    }
    for fd in fds {
        // Neither end may leak into a child, or into the exec'd program.
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    WAKE.store(fds[1], Ordering::Relaxed);
    for signal in [libc::SIGTERM, libc::SIGHUP] {
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as usize;
            // SA_RESTART: the other threads' blocking reads carry on rather
            // than failing with EINTR because a signal landed on them.
            action.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
    let read_end = fds[0];
    std::thread::spawn(move || {
        let mut byte = [0u8; 1];
        loop {
            let n = unsafe { libc::read(read_end, byte.as_mut_ptr().cast(), 1) };
            if n == 1 {
                let _ = events.send(AppEvent::Ended);
                // A tidy way out ends the process, and this thread with it,
                // well before this sleep is over.
                std::thread::sleep(LONGEST);
                let signal = byte[0] as libc::c_int;
                unsafe {
                    libc::signal(signal, libc::SIG_DFL);
                    libc::raise(signal);
                }
                return;
            } else if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            } else {
                return;
            }
        }
    });
}
