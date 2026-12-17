//! `attache-host daemon`: one process per host that clients reach over a
//! Unix socket, each through one connection, instead of one SSH channel per
//! thing they watch.
//!
//! What a client asks for is a stream: an attache-host command line the
//! daemon runs as its own child, whose output it sends back as data frames
//! under the stream's id. A watch is a stream that does not end until it is
//! cancelled; a question is one that ends with its answer. The commands are
//! the same ones a client ran over its own channels before, so what they
//! print is unchanged (`host/README.md`).
//!
//! The daemon starts no process on its own and has no timer: every child
//! is started because a client asked, and every thread waits on a socket
//! or a pipe.
//!
//! ```text
//! a client connects:
//!     the peer is checked to be this user; the daemon says hello
//! the client says hello:
//!     no revision in common → bye, connection closed
//! open (stream N, args, bulk?):
//!     refused (see proto::refusal) → exit {why} on N
//!     else the child runs; its stdout goes out as data on N, in
//!     16 KB pieces; when it ends: exit {code|signal, stderr} on N
//! cancel (stream N):
//!     the child's stdin is closed (every watch ends on that) and its
//!     process group is sent SIGTERM; exit still comes on N
//! the client goes (or breaks the protocol):
//!     every one of its children is cancelled the same way
//! shutdown (from `connect` replacing this build, or `daemon stop`):
//!     every child of every client is cancelled; the process exits
//! the daemon dies however it dies:
//!     its children's stdin pipes close with it, and they end
//! ```

use super::frame::{read_frame, Frame, CHUNK};
use super::outbox::Outbox;
use super::proto::{self, Build};
use crate::paths;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::{Read, Seek, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// How much of a command's stderr its `exit` carries: the end of it.
const STDERR_TAIL: usize = 4096;

pub fn socket_path() -> PathBuf {
    paths::state_dir().join("daemon.sock")
}

/// Held by the running daemon for as long as it runs; the kernel lets go
/// of it when the process ends, however it ends.
pub fn lock_path() -> PathBuf {
    paths::state_dir().join("daemon.lock")
}

/// Held by `connect` while it finds, replaces or starts the daemon, so two
/// clients arriving together start one daemon, not two.
pub fn start_lock_path() -> PathBuf {
    paths::state_dir().join("daemon-start.lock")
}

pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Daemon {
    exe: PathBuf,
    build: Build,
    instance: String,
    env: Vec<(OsString, OsString)>,
    clients: Mutex<HashMap<u64, Arc<Client>>>,
}

struct Client {
    outbox: Outbox,
    streams: Mutex<HashMap<u32, Running>>,
    /// The agent mark `connect` reported from its environment.
    agent: Mutex<Option<String>>,
    greeted: AtomicBool,
}

struct Running {
    pid: i32,
    stdin: Option<ChildStdin>,
}

impl Running {
    /// Closes the child's stdin, which ends every watch, and sends its
    /// process group SIGTERM, which ends a command that reads none.
    fn cancel(&mut self) {
        self.stdin.take();
        // SAFETY: the pid is a child of this process that has not been
        // waited for (its entry is removed before the wait), so the group
        // it leads cannot have been handed to another process.
        unsafe { libc::kill(-self.pid, libc::SIGTERM) };
    }
}

impl Client {
    fn cancel_all(&self) {
        for r in lock(&self.streams).values_mut() {
            r.cancel();
        }
    }

    /// Says why the connection is being closed, then closes it.
    fn bye(&self, why: &str) {
        let bye = json!({"op": "bye", "why": why, "protocol": [proto::REVISIONS.0, proto::REVISIONS.1]});
        self.outbox.with(|q| q.close(Some(Frame::control(0, &bye))));
    }
}

pub fn serve() -> i32 {
    let dir = paths::state_dir();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        println!("failed: {e}");
        return 1;
    }
    let mut lock_file = match OpenOptions::new().read(true).write(true).create(true).truncate(false).mode(0o600).open(lock_path()) {
        Ok(f) => f,
        Err(e) => {
            println!("failed: {e}");
            return 1;
        }
    };
    // SAFETY: flock on a descriptor this function owns.
    if unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        println!("busy");
        return 0;
    }
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            println!("failed: {e}");
            return 1;
        }
    };
    let daemon = Arc::new(Daemon {
        build: Build::of(&exe),
        exe,
        instance: proto::instance_id(),
        env: proto::clean_env(std::env::vars_os()),
        clients: Mutex::new(HashMap::new()),
    });
    let info = json!({"pid": std::process::id(), "instance": daemon.instance, "version": daemon.build.version});
    let _ = lock_file.set_len(0);
    let _ = lock_file.rewind();
    let _ = writeln!(lock_file, "{info}");

    // Only the holder of the lock gets here, so a socket file already there
    // is one a dead daemon left, and no live one can be listening on it.
    let path = socket_path();
    let _ = std::fs::remove_file(&path);
    // SAFETY: umask only changes this process's file creation mask; the
    // socket is made 0600 from its first moment, and the mask put back.
    let old = unsafe { libc::umask(0o077) };
    let listener = UnixListener::bind(&path);
    unsafe { libc::umask(old) };
    let listener = match listener {
        Ok(l) => l,
        Err(e) => {
            println!("failed: {e}");
            return 1;
        }
    };
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    println!("ready");
    let _ = std::io::stdout().flush();
    detach_stdio();

    let mut next_id = 0u64;
    for conn in listener.incoming() {
        let Ok(conn) = conn else { continue };
        if !same_user(&conn) {
            continue;
        }
        next_id += 1;
        daemon.accept(next_id, conn);
    }
    drop(lock_file);
    0
}

/// `connect` read "ready" and went; nothing more is written to its pipe.
fn detach_stdio() {
    if let Ok(null) = OpenOptions::new().read(true).write(true).open("/dev/null") {
        for fd in 0..3 {
            // SAFETY: dup2 onto the standard descriptors of this process.
            unsafe { libc::dup2(null.as_raw_fd(), fd) };
        }
    }
}

/// Whether the other end of `conn` runs as this user. The socket is 0600
/// already; this holds even if its folder's permissions are loose.
fn same_user(conn: &UnixStream) -> bool {
    peer_uid(conn) == Some(unsafe { libc::getuid() })
}

#[cfg(not(target_os = "linux"))]
fn peer_uid(conn: &UnixStream) -> Option<libc::uid_t> {
    let mut uid: libc::uid_t = 0;
    let mut gid: libc::gid_t = 0;
    // SAFETY: getpeereid writes the two ids of a connected socket.
    (unsafe { libc::getpeereid(conn.as_raw_fd(), &mut uid, &mut gid) } == 0).then_some(uid)
}

#[cfg(target_os = "linux")]
fn peer_uid(conn: &UnixStream) -> Option<libc::uid_t> {
    let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: SO_PEERCRED fills a ucred of the given size.
    let r = unsafe {
        libc::getsockopt(conn.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, &mut cred as *mut _ as *mut libc::c_void, &mut len)
    };
    (r == 0).then_some(cred.uid)
}

impl Daemon {
    fn hello(&self) -> Value {
        let mut m = json!({
            "op": "hello",
            "protocol": [proto::REVISIONS.0, proto::REVISIONS.1],
            "instance": self.instance,
            "pid": std::process::id(),
            "cli_protocol": crate::PROTOCOL,
        });
        if let (Some(m), Value::Object(b)) = (m.as_object_mut(), self.build.to_json()) {
            m.extend(b);
        }
        m
    }

    fn accept(self: &Arc<Self>, id: u64, conn: UnixStream) {
        let Ok(writer) = conn.try_clone() else { return };
        let client = Arc::new(Client {
            outbox: Outbox::default(),
            streams: Mutex::new(HashMap::new()),
            agent: Mutex::new(None),
            greeted: AtomicBool::new(false),
        });
        client.outbox.with(|q| q.push_urgent(Frame::control(0, &self.hello())));
        lock(&self.clients).insert(id, client.clone());

        let c = client.clone();
        std::thread::spawn(move || {
            let mut out = writer;
            while let Some(f) = c.outbox.next() {
                if out.write_all(&f.encode()).is_err() {
                    c.outbox.with(|q| q.close(None));
                    break;
                }
            }
            // Wakes the reader too, if it is still waiting.
            let _ = out.shutdown(std::net::Shutdown::Both);
        });

        let d = self.clone();
        std::thread::spawn(move || {
            let mut input = conn;
            d.read_client(&client, &mut input);
            lock(&d.clients).remove(&id);
            client.cancel_all();
            // A bye already queued is still sent, then the writer shuts the
            // connection; nothing else is sent.
            client.outbox.with(|q| {
                if !q.is_closed() {
                    q.close(None)
                }
            });
        });
    }

    fn read_client(&self, c: &Arc<Client>, input: &mut UnixStream) {
        loop {
            let f = match read_frame(input) {
                Ok(Some(f)) => f,
                Ok(None) => return,
                Err(_) => return c.bye("bad frame"),
            };
            let Some(m) = f.message() else { return c.bye("only control frames are read from a client") };
            match m.get("op").and_then(Value::as_str).unwrap_or("") {
                "hello" => match proto::revisions(m.get("protocol")).and_then(|t| proto::agree(t, proto::REVISIONS)) {
                    Some(_) => c.greeted.store(true, Ordering::SeqCst),
                    None => return c.bye("protocol"),
                },
                "origin" => {
                    if let Some(mark) = m.get("agent").and_then(Value::as_str) {
                        *lock(&c.agent) = Some(mark.to_owned());
                    }
                }
                "ping" => {
                    let pong = json!({"op": "pong", "n": m.get("n").cloned().unwrap_or(Value::Null)});
                    c.outbox.with(|q| q.push_urgent(Frame::control(0, &pong)));
                }
                "shutdown" => self.shutdown(),
                _ if !c.greeted.load(Ordering::SeqCst) => return c.bye("hello first"),
                "open" => {
                    if let Err(why) = self.open(c, f.stream, &m) {
                        return c.bye(why);
                    }
                }
                "cancel" => {
                    if let Some(r) = lock(&c.streams).get_mut(&f.stream) {
                        r.cancel();
                    }
                }
                // An op of a revision this build does not know.
                _ => {}
            }
        }
    }

    /// Starts stream `stream`. An Err is the client breaking the protocol
    /// (stream 0, or an id still in use) and ends its connection; a command
    /// that is refused or cannot start is answered with its `exit`.
    fn open(&self, c: &Arc<Client>, stream: u32, m: &Map<String, Value>) -> Result<(), &'static str> {
        if stream == 0 {
            return Err("open on stream 0");
        }
        let mut streams = lock(&c.streams);
        if streams.contains_key(&stream) || c.outbox.with(|q| q.pending(stream) > 0) {
            return Err("stream in use");
        }
        let bulk = m.get("bulk").and_then(Value::as_bool).unwrap_or(false);
        c.outbox.with(|q| q.open(stream, bulk));
        let args: Option<Vec<String>> = m
            .get("args")
            .and_then(Value::as_array)
            .and_then(|a| a.iter().map(|v| v.as_str().map(str::to_owned)).collect());
        let refused = match &args {
            None => Some("args must be a list of strings".to_owned()),
            Some(a) => proto::refusal(a, lock(&c.agent).as_deref()),
        }
        .or_else(|| (streams.len() >= proto::MAX_STREAMS).then(|| "too many streams".to_owned()));
        if let Some(why) = refused {
            c.outbox.with(|q| q.finish(stream, Frame::control(stream, &json!({"op": "exit", "why": why}))));
            return Ok(());
        }
        let mut cmd = Command::new(&self.exe);
        cmd.args(args.unwrap_or_default())
            .env_clear()
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .current_dir(paths::home())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) => {
                let exit = json!({"op": "exit", "why": format!("could not start: {e}")});
                c.outbox.with(|q| q.finish(stream, Frame::control(stream, &exit)));
                return Ok(());
            }
        };
        let (Some(mut stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
            unreachable!("both were asked for as pipes")
        };
        streams.insert(stream, Running { pid: child.id() as i32, stdin: child.stdin.take() });
        drop(streams);

        let errors = std::thread::spawn(move || {
            let mut all = Vec::new();
            let _ = stderr.read_to_end(&mut all);
            all.split_off(all.len().saturating_sub(STDERR_TAIL))
        });
        let c = c.clone();
        std::thread::spawn(move || {
            let mut buf = vec![0u8; CHUNK];
            loop {
                match stdout.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if !c.outbox.push_data(stream, Frame::data(stream, &buf[..n])) {
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            drop(stdout);
            let tail = errors.join().unwrap_or_default();
            // Out of the table before the wait, so no cancel can signal a
            // process group whose pid the wait has let go of.
            lock(&c.streams).remove(&stream);
            let status = child.wait();
            c.outbox.with(|q| q.finish(stream, Frame::control(stream, &exit_message(status, &tail))));
        });
        Ok(())
    }

    fn shutdown(&self) -> ! {
        for c in lock(&self.clients).values() {
            c.cancel_all();
        }
        std::process::exit(0)
    }
}

fn exit_message(status: std::io::Result<ExitStatus>, stderr: &[u8]) -> Value {
    let mut m = json!({"op": "exit"});
    match status {
        Ok(s) => {
            if let Some(code) = s.code() {
                m["code"] = json!(code);
            }
            if let Some(sig) = s.signal() {
                m["signal"] = json!(sig);
            }
        }
        Err(e) => m["why"] = json!(e.to_string()),
    }
    if !stderr.is_empty() {
        m["stderr"] = json!(String::from_utf8_lossy(stderr));
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exit_says_how_the_command_ended() {
        let ok = exit_message(Ok(ExitStatus::from_raw(0)), b"");
        assert_eq!(ok, json!({"op": "exit", "code": 0}));
        let failed = exit_message(Ok(ExitStatus::from_raw(3 << 8)), b"no such pane\n");
        assert_eq!(failed, json!({"op": "exit", "code": 3, "stderr": "no such pane\n"}));
        let killed = exit_message(Ok(ExitStatus::from_raw(libc::SIGTERM)), b"");
        assert_eq!(killed, json!({"op": "exit", "signal": libc::SIGTERM}));
        let lost = exit_message(Err(std::io::Error::other("gone")), b"");
        assert_eq!(lost, json!({"op": "exit", "why": "gone"}));
    }

    #[test]
    fn the_paths_are_in_the_state_folder() {
        let home = tempfile::tempdir().unwrap();
        paths::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.path().to_owned()));
        let state = home.path().join(".local/state/attache");
        assert_eq!(socket_path(), state.join("daemon.sock"));
        assert_eq!(lock_path(), state.join("daemon.lock"));
        assert_eq!(start_lock_path(), state.join("daemon-start.lock"));
        paths::TEST_HOME.with(|h| *h.borrow_mut() = None);
    }
}
