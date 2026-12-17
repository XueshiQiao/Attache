//! `attache-host connect`: what a client runs on its one SSH channel. It
//! finds the daemon, replaces it if this build is newer, starts one if
//! there is none, and then passes bytes between the channel and the
//! daemon's socket until either side ends.
//!
//! ```text
//! take daemon-start.lock (two clients arriving together wait in turn)
//! a daemon answers on the socket with its hello:
//!     its build is older than mine (proto::should_replace):
//!         ask it to shut down; wait for its connection to close and for
//!         daemon.lock to come free (the kernel frees it when it is gone)
//!         start mine
//!     else: use it
//! nothing answers (no socket, or one a dead daemon left):
//!     start mine
//! start = run `attache-host daemon` in a session of its own, so it
//!     outlives this SSH channel the way a tmux server started over ssh
//!     does, and read its first line: "ready" once it listens
//! let go of daemon-start.lock
//! from an agent's shell: tell the daemon which mark was set ("origin")
//! write the daemon's hello to stdout, then copy both ways
//! ```

use super::frame::{read_frame, Frame};
use super::proto::{self, Build};
use super::server::{lock_path, socket_path, start_lock_path};
use crate::paths;
use serde_json::json;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::mem::ManuallyDrop;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

/// How long a daemon that accepted the connection has to say hello. Not a
/// poll: one wait on one read, so that a daemon stuck for some reason ends
/// this command with a message instead of holding the channel forever.
const HELLO_WAIT: Duration = Duration::from_secs(10);

pub fn run() -> i32 {
    match reach_daemon() {
        Ok((socket, hello)) => bridge(socket, hello),
        Err(why) => {
            eprintln!("attache-host connect: {why}");
            1
        }
    }
}

/// `attache-host daemon stop`: asks the running daemon to end.
pub fn stop() -> i32 {
    let _start = match take_lock(&start_lock_path()) {
        Ok(l) => l,
        Err(e) => return fail(&e),
    };
    match greet() {
        Ok(Some((socket, _, _))) => match shut_down(socket) {
            Ok(()) => {
                println!("{}", json!({"stopped": true}));
                0
            }
            Err(e) => fail(&e),
        },
        Ok(None) => {
            println!("{}", json!({"stopped": false, "why": "not running"}));
            0
        }
        Err(e) => fail(&e),
    }
}

fn fail(why: &str) -> i32 {
    println!("{}", json!({"stopped": false, "why": why}));
    1
}

fn reach_daemon() -> Result<(UnixStream, Frame), String> {
    let (socket, hello) = running_daemon()?;
    // Sent on every connection, whether this connect found the daemon or
    // started it: the daemon refuses `guard reveal` by this alone.
    if let Some(mark) = proto::agent_mark(std::env::vars_os()) {
        (&socket)
            .write_all(&Frame::control(0, &json!({"op": "origin", "agent": mark})).encode())
            .map_err(|e| e.to_string())?;
    }
    Ok((socket, hello))
}

/// A connection to a daemon of this build or a newer one, started (or
/// put in place of an older one) if need be.
fn running_daemon() -> Result<(UnixStream, Frame), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mine = Build::of(&exe);
    let _start = take_lock(&start_lock_path())?;
    if let Some((socket, hello, running)) = greet()? {
        if !proto::should_replace(&running, &mine) {
            return Ok((socket, hello));
        }
        shut_down(socket)?;
    }
    start_daemon(&exe)?;
    let (socket, hello, _) = greet()?.ok_or("the daemon started but its socket does not answer")?;
    Ok((socket, hello))
}

/// Opens (making it if need be) and locks `path`, waiting for whoever
/// holds it. The lock goes with the returned file.
fn take_lock(path: &Path) -> Result<File, String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
        .map_err(|e| e.to_string())?;
    loop {
        // SAFETY: flock on a descriptor this function owns.
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } == 0 {
            return Ok(f);
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e.to_string());
        }
    }
}

/// Connects and reads the daemon's hello. None when no daemon listens.
fn greet() -> Result<Option<(UnixStream, Frame, Build)>, String> {
    let socket = match UnixStream::connect(socket_path()) {
        Ok(s) => s,
        // No socket, one a dead daemon left, or something else in its
        // place: a daemon started now removes it, or says it is busy.
        Err(_) => return Ok(None),
    };
    // macOS refuses the option (EINVAL) on a socket whose other end has
    // already gone; the read below then says so in words.
    let _ = socket.set_read_timeout(Some(HELLO_WAIT));
    let hello = read_frame(&mut &socket)
        .map_err(|e| format!("the daemon did not say hello: {e}"))?
        .ok_or("the daemon closed the connection before saying hello")?;
    let _ = socket.set_read_timeout(None);
    let build = hello
        .message()
        .filter(|m| m.get("op").and_then(|o| o.as_str()) == Some("hello"))
        .and_then(|m| Build::from_hello(&m))
        .ok_or("the daemon's first message is not a hello")?;
    Ok(Some((socket, hello, build)))
}

/// Asks the daemon on `socket` to end and waits until it has: its end of
/// the connection closes when it exits, and its lock is free once the
/// process is gone.
fn shut_down(socket: UnixStream) -> Result<(), String> {
    (&socket)
        .write_all(&Frame::control(0, &json!({"op": "shutdown"})).encode())
        .map_err(|e| format!("could not ask the daemon to stop: {e}"))?;
    let mut sink = [0u8; 4096];
    while matches!((&socket).read(&mut sink), Ok(n) if n > 0) {}
    drop(take_lock(&lock_path())?);
    Ok(())
}

fn start_daemon(exe: &Path) -> Result<(), String> {
    let mut cmd = Command::new(exe);
    cmd.arg("daemon")
        .env_clear()
        .envs(proto::clean_env(std::env::vars_os()))
        .current_dir(paths::home())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // SAFETY: setsid is async-signal-safe and touches only the child.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = cmd.spawn().map_err(|e| format!("could not start the daemon: {e}"))?;
    let mut line = String::new();
    let _ = BufReader::new(child.stdout.take().expect("piped")).read_line(&mut line);
    match line.trim() {
        // "busy": another daemon took the lock first and is answering.
        "ready" | "busy" => Ok(()),
        "" => Err("the daemon ended before it was ready".into()),
        other => Err(format!("the daemon did not start: {other}")),
    }
}

/// Copies the channel to the daemon and the daemon to the channel. Ends
/// when the daemon's side ends; the channel ending shuts the socket for
/// writing, the daemon then lets the connection go, and that ends it.
fn bridge(socket: UnixStream, hello: Frame) -> i32 {
    // stdout unbuffered: std's is line-buffered, which would hold part of
    // a frame until the next newline byte happened along.
    // SAFETY: fd 1 stays open for the life of the process; ManuallyDrop
    // keeps this File from closing it.
    let mut out = ManuallyDrop::new(unsafe { File::from_raw_fd(1) });
    if out.write_all(&hello.encode()).is_err() {
        return 1;
    }
    let Ok(up) = socket.try_clone() else { return 1 };
    std::thread::spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut &up);
        let _ = up.shutdown(std::net::Shutdown::Write);
    });
    let _ = io::copy(&mut &socket, &mut *out);
    0
}
