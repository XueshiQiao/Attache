//! The daemon and `connect` (docs/phone-connection.md), driven the way a
//! phone drives them: `attache-host connect` as a child whose stdin and
//! stdout stand for the SSH channel, frames written and read on them.
//!
//! Every test has its own HOME, so its own daemon, socket and lock; no
//! tmux is used (the commands run through the daemon are `version`,
//! `follow agy` on a transcript written here, `guard`). Each test stops
//! its daemon at the end, by the pid the daemon itself announced, and
//! checks that it and its children are gone.

use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_attache-host");
const WAIT: Duration = Duration::from_secs(10);

// --- frames, as a client writes and reads them ---------------------------

#[derive(Debug, Clone)]
struct Frame {
    kind: u8,
    stream: u32,
    bytes: Vec<u8>,
}

impl Frame {
    fn control(stream: u32, v: Value) -> Frame {
        Frame { kind: 1, stream, bytes: v.to_string().into_bytes() }
    }
    fn json(&self) -> Value {
        assert_eq!(self.kind, 1, "not a control frame: {self:?}");
        serde_json::from_slice(&self.bytes).unwrap()
    }
    fn op(&self) -> String {
        if self.kind != 1 {
            return String::new();
        }
        self.json()["op"].as_str().unwrap_or("").to_owned()
    }
    fn encode(&self) -> Vec<u8> {
        let mut out = ((5 + self.bytes.len()) as u32).to_be_bytes().to_vec();
        out.push(self.kind);
        out.extend(self.stream.to_be_bytes());
        out.extend(&self.bytes);
        out
    }
}

fn read_frame(r: &mut impl Read) -> Option<Frame> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).ok()?;
    let mut body = vec![0u8; u32::from_be_bytes(len) as usize];
    r.read_exact(&mut body).ok()?;
    Some(Frame { kind: body[0], stream: u32::from_be_bytes([body[1], body[2], body[3], body[4]]), bytes: body[5..].to_vec() })
}

// --- a HOME of its own -----------------------------------------------------

struct Home {
    dir: tempfile::TempDir,
    /// Every daemon pid seen, stopped and checked when the test ends.
    daemons: std::sync::Mutex<Vec<i32>>,
}

impl Home {
    fn new() -> Home {
        Home { dir: tempfile::tempdir().unwrap(), daemons: Default::default() }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn state(&self) -> PathBuf {
        self.path().join(".local/state/attache")
    }

    fn command(&self, bin: &Path, args: &[&str]) -> Command {
        let mut c = Command::new(bin);
        c.args(args).env_clear().env("HOME", self.path()).env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
        // A coverage run names where each process writes its profile.
        if let Some(v) = std::env::var_os("LLVM_PROFILE_FILE") {
            c.env("LLVM_PROFILE_FILE", v);
        }
        c
    }

    fn connect(&self) -> Conn {
        self.connect_with(Path::new(BIN), &[])
    }

    fn connect_with(&self, bin: &Path, env: &[(&str, &str)]) -> Conn {
        let mut c = self.command(bin, &["connect"]);
        c.envs(env.iter().copied()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = c.spawn().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            while let Some(f) = read_frame(&mut stdout) {
                if tx.send(f).is_err() {
                    break;
                }
            }
        });
        let stdin = child.stdin.take();
        let mut conn = Conn { child, stdin, rx, hello: Value::Null };
        let hello = conn.recv();
        assert_eq!(hello.op(), "hello", "{hello:?}");
        assert_eq!(hello.stream, 0);
        conn.hello = hello.json();
        self.daemons.lock().unwrap().push(conn.pid());
        conn
    }

    /// A connection that has said hello back.
    fn client(&self) -> Conn {
        let mut c = self.connect();
        c.send(Frame::control(0, json!({"op": "hello", "protocol": [1, 1], "client": "test"})));
        c
    }

    fn stop(&self) -> Value {
        let out = self.command(Path::new(BIN), &["daemon", "stop"]).output().unwrap();
        serde_json::from_slice(&out.stdout).unwrap()
    }

    /// A transcript `follow agy` reads, of `n` replies of `size` bytes.
    fn transcript(&self, n: usize, size: usize) -> PathBuf {
        let p = self.path().join(".gemini/antigravity-cli/brain/x/.system_generated/logs/transcript_full.jsonl");
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        let mut f = fs::File::create(&p).unwrap();
        for i in 0..n {
            let line = json!({"step_index": i, "type": "PLANNER_RESPONSE", "status": "DONE", "content": format!("{i} {}", "x".repeat(size))});
            writeln!(f, "{line}").unwrap();
        }
        p
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = self.command(Path::new(BIN), &["daemon", "stop"]).output();
        for pid in self.daemons.lock().unwrap().iter() {
            if alive(*pid) {
                // SAFETY: a pid this test's own daemon announced.
                unsafe { libc::kill(*pid, libc::SIGKILL) };
            }
        }
    }
}

struct Conn {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<Frame>,
    hello: Value,
}

impl Conn {
    fn pid(&self) -> i32 {
        self.hello["pid"].as_i64().unwrap() as i32
    }

    fn instance(&self) -> String {
        self.hello["instance"].as_str().unwrap().to_owned()
    }

    fn send(&mut self, f: Frame) {
        self.send_bytes(&f.encode());
    }

    fn send_bytes(&mut self, b: &[u8]) {
        let s = self.stdin.as_mut().unwrap();
        s.write_all(b).unwrap();
        s.flush().unwrap();
    }

    fn open(&mut self, stream: u32, args: &[&str]) {
        self.send(Frame::control(stream, json!({"op": "open", "args": args})));
    }

    fn recv(&self) -> Frame {
        self.rx.recv_timeout(WAIT).expect("no frame in time")
    }

    /// Frames until stream `stream`'s exit: its data, joined, and the exit.
    fn until_exit(&self, stream: u32) -> (Vec<u8>, Value) {
        let mut data = Vec::new();
        loop {
            let f = self.recv();
            if f.stream != stream {
                continue;
            }
            if f.kind == 2 {
                data.extend(f.bytes);
            } else if f.op() == "exit" {
                return (data, f.json());
            }
        }
    }

    fn run(&mut self, stream: u32, args: &[&str]) -> (String, Value) {
        self.open(stream, args);
        let (data, exit) = self.until_exit(stream);
        (String::from_utf8(data).unwrap(), exit)
    }

    /// Data of `stream` until a complete line of it has `"t":"items"`: a
    /// follow has started and sent what it read. It may send other lines
    /// (status) before or after.
    fn first_data(&self, stream: u32) -> String {
        let mut text = String::new();
        loop {
            let f = self.recv();
            if f.stream == stream && f.kind == 2 {
                text.push_str(&String::from_utf8(f.bytes).unwrap());
                if text.lines().any(|l| l.contains("\"items\"")) && text.ends_with('\n') {
                    return text;
                }
            }
        }
    }

    /// Waits for the connection to end: no more frames, connect gone.
    fn ended(&mut self) -> Vec<Frame> {
        let mut rest = Vec::new();
        loop {
            match self.rx.recv_timeout(WAIT) {
                Ok(f) => rest.push(f),
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => panic!("the connection did not end"),
            }
        }
        wait_for(|| self.child.try_wait().unwrap().is_some(), "connect to exit");
        rest
    }
}

impl Drop for Conn {
    /// Closes the channel and lets connect leave on its own, as it does
    /// when the phone hangs up (and so that a coverage run gets its
    /// profile); killed only if it has not gone in time.
    fn drop(&mut self) {
        self.stdin.take();
        let deadline = Instant::now() + WAIT;
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        if !thread::panicking() {
            panic!("connect did not leave when its channel closed");
        }
    }
}

/// Whether `pid` is running. A daemon ended while the `connect` that
/// started it is still there stays a zombie until that `connect` exits,
/// and a zombie runs nothing.
fn alive(pid: i32) -> bool {
    let out = Command::new("/bin/ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().unwrap();
    let stat = String::from_utf8_lossy(&out.stdout);
    !stat.trim().is_empty() && !stat.trim().starts_with('Z')
}

fn wait_for(mut ok: impl FnMut() -> bool, what: &str) {
    let deadline = Instant::now() + WAIT;
    while !ok() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The processes whose parent is `pid`.
fn children(pid: i32) -> Vec<i32> {
    let out = Command::new("/bin/ps").args(["-A", "-o", "pid=,ppid="]).output().unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace().map(|x| x.parse::<i32>().ok());
            let (c, p) = (it.next()??, it.next()??);
            (p == pid).then_some(c)
        })
        .collect()
}

fn mode(p: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(p).unwrap().permissions().mode() & 0o777
}

// --- starting, finding and replacing the daemon ----------------------------

#[test]
fn connect_starts_a_daemon_that_runs_a_command() {
    let home = Home::new();
    let mut c = home.client();
    let h = &c.hello;
    assert_eq!(h["protocol"], json!([1, 1]));
    assert_eq!(h["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(h["cli_protocol"], 2);
    assert_eq!(h["instance"].as_str().unwrap().len(), 16);
    assert!(h["modified_ns"].as_str().unwrap().parse::<u128>().unwrap() > 0);
    assert!(!h.to_string().contains(home.path().to_str().unwrap()), "no path in the hello");
    assert!(alive(c.pid()));

    let (out, exit) = c.run(1, &["version"]);
    assert_eq!(exit, json!({"op": "exit", "code": 0}));
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
}

#[test]
fn the_socket_and_the_lock_are_this_users_alone() {
    let home = Home::new();
    let c = home.client();
    assert_eq!(mode(&home.state().join("daemon.sock")), 0o600);
    assert_eq!(mode(&home.state().join("daemon.lock")), 0o600);
    let info: Value = serde_json::from_str(fs::read_to_string(home.state().join("daemon.lock")).unwrap().trim()).unwrap();
    assert_eq!(info["pid"].as_i64().unwrap() as i32, c.pid());
    assert_eq!(info["instance"], c.hello["instance"]);
}

#[test]
fn a_second_connect_finds_the_same_daemon() {
    let home = Home::new();
    let mut a = home.client();
    let mut b = home.client();
    assert_eq!(a.instance(), b.instance());
    let (_, ea) = a.run(1, &["version"]);
    let (_, eb) = b.run(1, &["version"]);
    assert_eq!((ea["code"].as_i64(), eb["code"].as_i64()), (Some(0), Some(0)));
}

#[test]
fn connects_arriving_together_start_one_daemon() {
    let home = Home::new();
    let instances: Vec<String> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..8).map(|_| s.spawn(|| home.connect().instance())).collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert!(instances.windows(2).all(|w| w[0] == w[1]), "{instances:?}");
}

#[test]
fn a_command_that_cannot_start_says_why_and_the_connection_goes_on() {
    let home = Home::new();
    let copy = home.path().join("bin/attache-host");
    fs::create_dir_all(copy.parent().unwrap()).unwrap();
    fs::copy(BIN, &copy).unwrap();
    let mut c = home.connect_with(&copy, &[]);
    c.send(Frame::control(0, json!({"op": "hello", "protocol": [1, 1]})));
    assert_eq!(c.run(1, &["version"]).1["code"], 0);
    // Its program removed under it, as an uninstall would: every command
    // after that fails to start, and says so on its own stream.
    fs::remove_file(&copy).unwrap();
    let (out, exit) = c.run(2, &["version"]);
    assert_eq!(out, "");
    assert!(exit["why"].as_str().unwrap().starts_with("could not start: "), "{exit}");
    c.send(Frame::control(0, json!({"op": "ping", "n": 7})));
    assert_eq!(c.recv().json(), json!({"op": "pong", "n": 7}));
}

#[test]
fn a_newer_file_of_the_same_version_replaces_the_daemon() {
    let home = Home::new();
    let mut old = home.client();
    let old_pid = old.pid();
    // A copy made now is newer than the build the tests run.
    let newer = home.path().join("bin/attache-host");
    fs::create_dir_all(newer.parent().unwrap()).unwrap();
    fs::copy(BIN, &newer).unwrap();
    // fs::copy keeps the modified time on macOS; this makes it newer.
    assert!(Command::new("/usr/bin/touch").arg(&newer).status().unwrap().success());
    let mut new = home.connect_with(&newer, &[]);
    new.send(Frame::control(0, json!({"op": "hello", "protocol": [1, 1]})));
    assert_ne!(new.instance(), old.instance());
    wait_for(|| !alive(old_pid), "the old daemon to be gone once the new one answers");
    // The old daemon's client sees its connection end, and reconnects.
    old.ended();
    let (_, exit) = new.run(1, &["version"]);
    assert_eq!(exit["code"], 0);
    assert_eq!(home.connect().instance(), new.instance(), "the old file does not take it back");
}

#[test]
fn an_older_file_of_the_same_version_leaves_the_daemon_alone() {
    let home = Home::new();
    let first = home.client();
    let older = home.path().join("bin/attache-host");
    fs::create_dir_all(older.parent().unwrap()).unwrap();
    fs::copy(BIN, &older).unwrap();
    let ok = Command::new("/usr/bin/touch").args(["-t", "200001010000"]).arg(&older).status().unwrap();
    assert!(ok.success());
    let second = home.connect_with(&older, &[]);
    assert_eq!(second.instance(), first.instance());
}

#[test]
fn a_daemon_that_died_is_replaced_and_its_commands_end_with_it() {
    let home = Home::new();
    let t = home.transcript(1, 10);
    let mut c = home.client();
    c.send(Frame::control(1, json!({"op": "open", "args": ["follow", "agy", t.to_str().unwrap()]})));
    assert!(c.first_data(1).contains("items"));
    let kids = children(c.pid());
    assert_eq!(kids.len(), 1, "one follow");
    // SAFETY: the pid this test's daemon announced.
    unsafe { libc::kill(c.pid(), libc::SIGKILL) };
    c.ended();
    // The follow read its stdin's end when the daemon's pipe closed.
    wait_for(|| !alive(kids[0]), "the follow to end with its daemon");
    assert!(home.state().join("daemon.sock").exists(), "a dead daemon leaves its socket behind");
    let mut again = home.client();
    assert_ne!(again.instance(), c.instance());
    assert_eq!(again.run(1, &["version"]).1["code"], 0);
}

#[test]
fn something_else_where_the_socket_goes_is_replaced() {
    let home = Home::new();
    fs::create_dir_all(home.state()).unwrap();
    fs::write(home.state().join("daemon.sock"), b"not a socket").unwrap();
    let mut c = home.client();
    assert_eq!(c.run(1, &["version"]).1["code"], 0);
}

#[test]
fn a_daemon_that_cannot_listen_says_why_and_connect_passes_it_on() {
    let home = Home::new();
    // A folder with something in it: removing it as a stale socket fails,
    // and so does binding over it.
    fs::create_dir_all(home.state().join("daemon.sock/x")).unwrap();
    let out = home.command(Path::new(BIN), &["connect"]).stdin(Stdio::null()).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.starts_with("attache-host connect: the daemon did not start: failed: "), "{err}");
}

#[test]
fn something_answering_on_the_socket_that_is_not_a_daemon_is_reported() {
    let home = Home::new();
    fs::create_dir_all(home.state()).unwrap();
    let listener = std::os::unix::net::UnixListener::bind(home.state().join("daemon.sock")).unwrap();
    // Takes each connection and closes it without a word.
    thread::spawn(move || {
        for conn in listener.incoming() {
            drop(conn);
        }
    });
    let out = home.command(Path::new(BIN), &["connect"]).stdin(Stdio::null()).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("before saying hello"), "{err}");

    let out = home.command(Path::new(BIN), &["daemon", "stop"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["stopped"], false);
    assert!(v["why"].as_str().unwrap().contains("before saying hello"), "{v}");
}

#[test]
fn daemon_stop_ends_it_and_says_so() {
    let home = Home::new();
    let mut c = home.client();
    let pid = c.pid();
    assert_eq!(home.stop(), json!({"stopped": true}));
    // Its lock goes while the process is being torn down, which ps can
    // still show for a moment.
    wait_for(|| !alive(pid), "the daemon to be gone");
    c.ended();
    assert_eq!(home.stop(), json!({"stopped": false, "why": "not running"}));
}

#[test]
fn a_second_daemon_started_by_hand_says_busy_and_leaves() {
    let home = Home::new();
    let c = home.client();
    let out = home.command(Path::new(BIN), &["daemon"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "busy");
    assert!(out.status.success());
    assert!(alive(c.pid()));
}

#[test]
fn wrong_arguments_are_refused() {
    let home = Home::new();
    let out = home.command(Path::new(BIN), &["connect", "x"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let out = home.command(Path::new(BIN), &["daemon", "x"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(!home.state().join("daemon.sock").exists(), "neither started a daemon");
}

// --- streams -------------------------------------------------------------

#[test]
fn a_watch_runs_until_cancelled() {
    let home = Home::new();
    let t = home.transcript(3, 10);
    let mut c = home.client();
    c.open(4, &["follow", "agy", t.to_str().unwrap()]);
    let first = c.first_data(4);
    assert!(first.contains("\"items\""), "{first}");
    let kids = children(c.pid());
    assert_eq!(kids.len(), 1);
    c.send(Frame::control(4, json!({"op": "cancel"})));
    let (_, exit) = c.until_exit(4);
    assert!(exit["code"] == 0 || exit["signal"] == libc::SIGTERM, "{exit}");
    wait_for(|| !alive(kids[0]), "the follow to end");
    // The id is free again.
    assert_eq!(c.run(4, &["version"]).1["code"], 0);
}

#[test]
fn closing_the_channel_ends_that_clients_commands_only() {
    let home = Home::new();
    let t = home.transcript(1, 10);
    let mut a = home.client();
    let mut b = home.client();
    a.open(1, &["follow", "agy", t.to_str().unwrap()]);
    b.open(1, &["follow", "agy", t.to_str().unwrap()]);
    a.first_data(1);
    b.first_data(1);
    assert_eq!(children(a.pid()).len(), 2);
    a.stdin.take();
    a.ended();
    wait_for(|| children(b.pid()).len() == 1, "only a's follow to end");
    assert!(alive(b.pid()));
    b.send(Frame::control(1, json!({"op": "cancel"})));
    b.until_exit(1);
}

#[test]
fn every_stream_gets_its_own_output() {
    let home = Home::new();
    let mut c = home.client();
    for id in 1..=10 {
        c.open(id, &["version"]);
    }
    let mut done = std::collections::BTreeMap::new();
    let mut data: std::collections::BTreeMap<u32, Vec<u8>> = Default::default();
    while done.len() < 10 {
        let f = c.recv();
        if f.kind == 2 {
            data.entry(f.stream).or_default().extend(f.bytes);
        } else if f.op() == "exit" {
            done.insert(f.stream, f.json());
        }
    }
    for id in 1..=10 {
        assert_eq!(done[&id]["code"], 0);
        let v: Value = serde_json::from_slice(&data[&id]).unwrap();
        assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    }
}

#[test]
fn a_failing_command_says_how_and_why() {
    let home = Home::new();
    let mut c = home.client();
    let (out, exit) = c.run(1, &["follow"]);
    assert_eq!(out, "");
    assert_eq!(exit["code"], 2);
    assert!(exit["stderr"].as_str().unwrap().contains("Usage: attache-host follow"));
}

#[test]
fn commands_that_would_start_a_daemon_are_refused_and_the_connection_goes_on() {
    let home = Home::new();
    let mut c = home.client();
    for (id, args) in [(1, json!(["daemon"])), (2, json!(["connect"])), (3, json!([])), (4, json!(["version", 3])), (5, json!("version"))] {
        c.send(Frame::control(id, json!({"op": "open", "args": args})));
        let (data, exit) = c.until_exit(id);
        assert!(data.is_empty());
        assert!(exit["why"].is_string(), "{exit}");
        assert!(exit.get("code").is_none());
    }
    c.send(Frame::control(6, json!({"op": "open"})));
    assert!(c.until_exit(6).1["why"].as_str().unwrap().contains("args"));
    assert_eq!(c.run(7, &["version"]).1["code"], 0);
    assert!(children(c.pid()).is_empty());
}

#[test]
fn a_client_may_keep_at_most_64_streams() {
    let home = Home::new();
    let t = home.transcript(1, 10);
    let mut c = home.client();
    for id in 1..=64 {
        c.open(id, &["follow", "agy", t.to_str().unwrap()]);
    }
    c.open(65, &["version"]);
    assert_eq!(c.until_exit(65).1["why"], "too many streams");
    c.send(Frame::control(1, json!({"op": "cancel"})));
    c.until_exit(1);
    assert_eq!(c.run(66, &["version"]).1["code"], 0, "a free place is used again");
}

#[test]
fn a_conversation_does_not_hold_up_a_short_answer() {
    let home = Home::new();
    // A first window of about 512 KB: more than every buffer between the
    // daemon and here, so most of it waits in the daemon's queue.
    let t = home.transcript(200, 8 * 1024);
    let _first = home.client();
    // This client reads nothing until both streams are open, as a phone
    // on a slow link would be slow to.
    let mut child = home.command(Path::new(BIN), &["connect"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut out = child.stdout.take().unwrap();
    let mut input = child.stdin.take().unwrap();
    assert_eq!(read_frame(&mut out).unwrap().op(), "hello");
    let mut send = |f: Frame| input.write_all(&f.encode()).unwrap();
    send(Frame::control(0, json!({"op": "hello", "protocol": [1, 1]})));
    send(Frame::control(1, json!({"op": "open", "args": ["follow", "agy", t.to_str().unwrap()], "bulk": true})));
    std::thread::sleep(Duration::from_millis(500));
    send(Frame::control(2, json!({"op": "open", "args": ["version"]})));
    std::thread::sleep(Duration::from_millis(300));
    let mut before = 0usize;
    loop {
        let f = read_frame(&mut out).expect("the connection ended");
        if f.stream == 1 && f.kind == 2 {
            assert!(f.bytes.len() <= 16 * 1024, "data comes in pieces of 16 KB at most");
            before += f.bytes.len();
        }
        if f.stream == 2 && f.op() == "exit" {
            break;
        }
    }
    let mut after = 0usize;
    loop {
        let f = read_frame(&mut out).expect("the connection ended");
        if f.stream == 1 && f.kind == 2 {
            after += f.bytes.len();
            // The first window is one line; its end is the newline.
            if f.bytes.ends_with(b"\n") {
                break;
            }
        }
    }
    // Only what was already on its way (the pipes' and the socket's
    // buffers, a piece in hand) came before the answer.
    assert!(before < 200 * 1024, "{before} bytes of the conversation came first");
    assert!(after > 256 * 1024, "the rest ({after} bytes) waited in the queue");
    drop(input);
    let _ = child.wait();
}

#[test]
fn reveal_is_refused_through_a_connect_run_by_an_agent() {
    let home = Home::new();
    // The daemon is started from the agent's shell; its own environment
    // must not keep the mark, or nobody could reveal through it.
    let mut agent = home.connect_with(Path::new(BIN), &[("CLAUDECODE", "1")]);
    agent.send(Frame::control(0, json!({"op": "hello", "protocol": [1, 1]})));
    let (out, exit) = agent.run(1, &["guard", "reveal", "⟦ip:000000⟧"]);
    assert_eq!(out, "");
    assert!(exit["why"].as_str().unwrap().contains("CLAUDECODE"), "{exit}");
    // Other commands still run for it.
    assert_eq!(agent.run(2, &["version"]).1["code"], 0);

    let mut phone = home.client();
    assert_eq!(phone.instance(), agent.instance());
    let (out, exit) = phone.run(1, &["guard", "reveal", "⟦ip:000000⟧"]);
    assert_eq!(exit["code"], 0, "{exit}");
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert!(!v.get("why").and_then(Value::as_str).unwrap_or("").contains("refused"), "{v}");
}

#[test]
fn reveal_is_refused_through_an_agents_connect_to_a_daemon_already_running() {
    let home = Home::new();
    let mut phone = home.client();
    let mut agent = home.connect_with(Path::new(BIN), &[("CLAUDECODE", "1")]);
    agent.send(Frame::control(0, json!({"op": "hello", "protocol": [1, 1]})));
    assert_eq!(agent.instance(), phone.instance());
    let (out, exit) = agent.run(1, &["guard", "reveal", "⟦ip:000000⟧"]);
    assert_eq!(out, "");
    assert!(exit["why"].as_str().unwrap().contains("CLAUDECODE"), "{exit}");
    assert_eq!(phone.run(1, &["version"]).1["code"], 0);
}

// --- the connection itself ---------------------------------------------------

#[test]
fn a_ping_is_answered_with_its_number() {
    let home = Home::new();
    let mut c = home.client();
    c.send(Frame::control(0, json!({"op": "ping", "n": 41})));
    let f = c.recv();
    assert_eq!((f.stream, f.json()), (0, json!({"op": "pong", "n": 41})));
    c.send(Frame::control(0, json!({"op": "ping"})));
    assert_eq!(c.recv().json(), json!({"op": "pong", "n": null}));
}

#[test]
fn unknown_ops_and_cancels_of_nothing_are_ignored() {
    let home = Home::new();
    let mut c = home.client();
    c.send(Frame::control(0, json!({"op": "from-a-later-revision"})));
    c.send(Frame::control(9, json!({"op": "cancel"})));
    c.send(Frame::control(0, json!({"no": "op"})));
    assert_eq!(c.run(1, &["version"]).1["code"], 0);
}

fn ends_with_bye(c: &mut Conn, why: &str) {
    let rest = c.ended();
    let bye = rest.iter().find(|f| f.op() == "bye").unwrap_or_else(|| panic!("no bye in {rest:?}"));
    assert_eq!(bye.json()["why"], why);
    assert_eq!(bye.json()["protocol"], json!([1, 1]));
}

#[test]
fn no_revision_in_common_is_a_bye() {
    let home = Home::new();
    let mut c = home.connect();
    c.send(Frame::control(0, json!({"op": "hello", "protocol": [7, 9]})));
    ends_with_bye(&mut c, "protocol");
    let mut c = home.connect();
    c.send(Frame::control(0, json!({"op": "hello"})));
    ends_with_bye(&mut c, "protocol");
}

#[test]
fn opening_before_hello_is_a_bye() {
    let home = Home::new();
    let mut c = home.connect();
    c.open(1, &["version"]);
    ends_with_bye(&mut c, "hello first");
}

#[test]
fn breaking_the_protocol_ends_only_that_connection() {
    let home = Home::new();
    let t = home.transcript(1, 10);
    let mut other = home.client();
    other.open(1, &["follow", "agy", t.to_str().unwrap()]);
    other.first_data(1);

    let mut c = home.client();
    c.open(0, &["version"]);
    ends_with_bye(&mut c, "open on stream 0");

    let mut c = home.client();
    c.open(3, &["follow", "agy", t.to_str().unwrap()]);
    c.first_data(3);
    c.open(3, &["version"]);
    ends_with_bye(&mut c, "stream in use");

    // Data on a stream no call is waiting on (one cancelled while the
    // answer was on its way) is let go; the connection goes on.
    let mut c = home.client();
    c.send(Frame { kind: 2, stream: 1, bytes: b"typed".to_vec() });
    c.send(Frame::control(0, json!({"op": "ping", "n": 1})));
    assert_eq!(c.recv().json(), json!({"op": "pong", "n": 1}));

    let mut c = home.client();
    c.send(Frame { kind: 1, stream: 0, bytes: b"not json".to_vec() });
    ends_with_bye(&mut c, "bad frame");

    let mut c = home.client();
    c.open(0x8000_0000, &["version"]);
    ends_with_bye(&mut c, "stream numbers from 2^31 are the daemon's");

    let mut c = home.client();
    c.send_bytes(&[0, 0, 0, 5, 7, 0, 0, 0, 0]);
    ends_with_bye(&mut c, "bad frame");

    let mut c = home.client();
    c.send_bytes(&[0xff, 0xff, 0xff, 0xff]);
    ends_with_bye(&mut c, "bad frame");

    // The broken connections' commands ended; the other one's did not.
    wait_for(|| children(other.pid()).len() == 1, "only the good client's follow to remain");
    other.send(Frame::control(1, json!({"op": "cancel"})));
    other.until_exit(1);
}

// --- devices: posts, subscriptions, calls -----------------------------------

impl Home {
    /// A connection that said hello as a device.
    fn device(&self, id: &str, name: &str) -> Conn {
        let mut c = self.connect();
        c.send(Frame::control(0, json!({"op": "hello", "protocol": [1, 1], "device": {"id": id, "name": name, "app": "test 1"}})));
        c
    }

    fn device_cli(&self, args: &[&str]) -> std::process::Output {
        let mut all = vec!["device"];
        all.extend(args);
        self.command(Path::new(BIN), &all).output().unwrap()
    }

    fn log_of(&self, device: &str) -> String {
        fs::read_to_string(self.state().join("devices").join(device).join("log")).unwrap_or_default()
    }
}

impl Conn {
    fn post_log(&mut self, msgs: &[&str]) {
        let lines: Vec<Value> = msgs.iter().map(|m| json!({"t": 1_700_000_000_000i64, "l": "I", "tag": "T", "msg": m})).collect();
        self.send(Frame::control(0, json!({"op": "post", "kind": "log", "body": {"lines": lines}})));
    }

    /// The next frame that is not a pong or a post of another kind.
    fn next_op(&self, op: &str) -> Frame {
        loop {
            let f = self.recv();
            if f.op() == op {
                return f;
            }
        }
    }

    fn sync(&mut self) {
        self.send(Frame::control(0, json!({"op": "ping", "n": 99})));
        self.next_op("pong");
    }
}

/// The lines `child` prints, read on a thread of their own, so a test can
/// wait for one with a time limit.
fn lines_of(child: &mut Child) -> Receiver<String> {
    use std::io::BufRead;
    let out = std::io::BufReader::new(child.stdout.take().unwrap());
    let (tx, rx) = channel();
    thread::spawn(move || {
        for line in out.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

/// Posts `msg` until a line ending with it is printed: the follow may not
/// have subscribed when the first post goes, and that one is then only in
/// the file.
fn post_until_printed(phone: &mut Conn, lines: &Receiver<String>, msg: &str) {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        phone.post_log(&[msg]);
        while let Ok(line) = lines.recv_timeout(Duration::from_millis(200)) {
            if line.ends_with(&format!("I T: {msg}")) {
                return;
            }
        }
    }
    panic!("{msg} was never printed");
}

fn stdout_of(o: &std::process::Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn a_device_is_listed_and_its_log_is_kept_on_the_host() {
    let home = Home::new();
    assert_eq!(home.device_cli(&["list"]).stdout, b"[]\n", "no daemon: no device");
    let out = home.device_cli(&["logs"]);
    assert_eq!(out.status.code(), Some(1));

    let mut phone = home.device("p1", "Pixel");
    phone.sync();
    let list: Value = serde_json::from_slice(&home.device_cli(&["list"]).stdout).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 1, "{list}");
    assert_eq!((list[0]["id"].as_str(), list[0]["name"].as_str(), list[0]["app"].as_str()), (Some("p1"), Some("Pixel"), Some("test 1")));

    phone.post_log(&["one", "two"]);
    phone.post_log(&["three"]);
    phone.sync();
    let got: Vec<String> = home.log_of("p1").lines().map(|l| l[19..].to_owned()).collect();
    assert_eq!(got, ["I T: one", "I T: two", "I T: three"]);
    // Without --device: the device that logged last.
    let out = home.device_cli(&["logs", "-n", "2"]);
    assert!(out.status.success());
    let tail: Vec<String> = stdout_of(&out).lines().map(|l| l[19..].to_owned()).collect();
    assert_eq!(tail, ["I T: two", "I T: three"]);

    drop(phone);
    wait_for(|| home.device_cli(&["list"]).stdout == b"[]\n", "the device to leave the list");
}

#[test]
fn posts_reach_the_clients_subscribed_to_their_kind_and_device() {
    let home = Home::new();
    let mut phone = home.device("p1", "Pixel");
    let mut tablet = home.device("t1", "Tab");
    let mut all = home.client();
    all.send(Frame::control(0, json!({"op": "subscribe", "kinds": "*"})));
    let mut logs_of_tablet = home.client();
    logs_of_tablet.send(Frame::control(0, json!({"op": "subscribe", "kinds": ["log"], "device": "t1"})));
    let mut nothing = home.client();
    for c in [&mut all, &mut logs_of_tablet, &mut nothing, &mut phone, &mut tablet] {
        c.sync();
    }

    phone.post_log(&["from the phone"]);
    phone.send(Frame::control(0, json!({"op": "post", "kind": "event", "body": {"x": 1}})));
    tablet.post_log(&["from the tablet"]);
    tablet.sync();
    phone.sync();

    // One device's posts keep their order; two devices' may interleave.
    let mut got: Vec<(String, String)> = Vec::new();
    for _ in 0..3 {
        let p = all.next_op("post").json();
        assert!(p["at"].as_u64().unwrap() > 0, "{p}");
        if p["kind"] == "log" && p["from"] == "p1" {
            assert_eq!(p["body"]["lines"][0]["msg"], "from the phone");
            assert!(!got.iter().any(|(k, _)| k == "event"), "the phone's log came before its event");
        }
        got.push((p["kind"].as_str().unwrap().to_owned(), p["from"].as_str().unwrap().to_owned()));
    }
    got.sort();
    let want = [("event", "p1"), ("log", "p1"), ("log", "t1")].map(|(k, f)| (k.to_owned(), f.to_owned()));
    assert_eq!(got, want);

    let p = logs_of_tablet.next_op("post").json();
    assert_eq!(p["body"]["lines"][0]["msg"], "from the tablet");
    logs_of_tablet.send(Frame::control(0, json!({"op": "ping", "n": 5})));
    assert_eq!(logs_of_tablet.recv().op(), "pong", "nothing else came before the pong");

    nothing.send(Frame::control(0, json!({"op": "ping", "n": 5})));
    assert_eq!(nothing.recv().op(), "pong");
    // A poster does not get its own posts back.
    phone.send(Frame::control(0, json!({"op": "subscribe"})));
    phone.post_log(&["mine"]);
    phone.send(Frame::control(0, json!({"op": "ping", "n": 5})));
    assert_eq!(phone.recv().op(), "pong");
}

#[test]
fn a_call_goes_to_the_device_and_its_answer_comes_back() {
    let home = Home::new();
    let mut phone = home.device("p1", "Pixel");
    phone.sync();
    let caller = {
        let mut c = home.command(Path::new(BIN), &["device", "call", "state", "--args", "{\"full\":true}"]);
        c.stdout(Stdio::piped()).stderr(Stdio::piped());
        c.spawn().unwrap()
    };
    let call = phone.next_op("call");
    assert!(call.stream >= 0x8000_0000, "{call:?}");
    assert_eq!(call.json(), json!({"op": "call", "kind": "state", "args": {"full": true}}));
    phone.send(Frame { kind: 2, stream: call.stream, bytes: b"{\"screen\":".to_vec() });
    phone.send(Frame { kind: 2, stream: call.stream, bytes: b"\"chat\"}\n".to_vec() });
    phone.send(Frame::control(call.stream, json!({"op": "exit", "code": 0})));
    let out = caller.wait_with_output().unwrap();
    assert_eq!(stdout_of(&out), "{\"screen\":\"chat\"}\n");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    // The device's failure is the command's.
    let caller = home.command(Path::new(BIN), &["device", "call", "state", "--device", "p1"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let call = phone.next_op("call");
    phone.send(Frame::control(call.stream, json!({"op": "exit", "why": "unknown kind"})));
    let out = caller.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown kind"));
}

#[test]
fn a_call_with_no_device_or_no_kind_ends_at_once() {
    let home = Home::new();
    let out = home.device_cli(&["call", "state"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("no daemon is running"));

    let mut c = home.client();
    c.send(Frame::control(1, json!({"op": "call", "kind": "state"})));
    assert_eq!(c.until_exit(1).1, json!({"op": "exit", "why": "no device"}));
    let _phone = home.device("p1", "Pixel");
    c.send(Frame::control(2, json!({"op": "call", "kind": "state", "to": "nobody"})));
    assert_eq!(c.until_exit(2).1, json!({"op": "exit", "why": "no device"}));
    c.send(Frame::control(3, json!({"op": "call"})));
    assert_eq!(c.until_exit(3).1, json!({"op": "exit", "why": "a call needs a kind"}));
    c.send(Frame::control(0, json!({"op": "call", "kind": "state"})));
    ends_with_bye(&mut c, "call on stream 0");
    let mut c = home.client();
    c.send(Frame::control(0x8000_0001, json!({"op": "call", "kind": "state"})));
    ends_with_bye(&mut c, "stream numbers from 2^31 are the daemon's");
    let mut c = home.client();
    c.send(Frame::control(1, json!({"op": "call", "kind": "state"})));
    c.send(Frame::control(1, json!({"op": "call", "kind": "state"})));
    ends_with_bye(&mut c, "stream in use");
}

#[test]
fn a_call_goes_to_the_named_device_else_the_newest() {
    let home = Home::new();
    let mut first = home.device("p1", "Pixel");
    first.sync();
    let mut second = home.device("t1", "Tab");
    second.sync();
    let mut c = home.client();
    c.send(Frame::control(1, json!({"op": "call", "kind": "state"})));
    let call = second.next_op("call");
    second.send(Frame::control(call.stream, json!({"op": "exit", "code": 0})));
    assert_eq!(c.until_exit(1).1["code"], 0);
    c.send(Frame::control(2, json!({"op": "call", "kind": "state", "to": "p1"})));
    let call = first.next_op("call");
    first.send(Frame::control(call.stream, json!({"op": "exit", "code": 3})));
    assert_eq!(c.until_exit(2).1, json!({"op": "exit", "code": 3}));
    // Its streams are the daemon's own: each call a new one.
    c.send(Frame::control(3, json!({"op": "call", "kind": "state", "to": "p1"})));
    let again = first.next_op("call");
    assert_ne!(again.stream, call.stream);
}

#[test]
fn cancelling_a_call_tells_the_device_and_a_device_leaving_ends_its_calls() {
    let home = Home::new();
    let mut phone = home.device("p1", "Pixel");
    phone.sync();
    let mut c = home.client();
    c.send(Frame::control(1, json!({"op": "call", "kind": "logs"})));
    let call = phone.next_op("call");
    phone.send(Frame { kind: 2, stream: call.stream, bytes: b"line\n".to_vec() });
    let f = c.recv();
    assert_eq!((f.kind, f.stream, f.bytes.as_slice()), (2, 1, b"line\n".as_slice()));
    c.send(Frame::control(1, json!({"op": "cancel"})));
    let cancel = phone.next_op("cancel");
    assert_eq!(cancel.stream, call.stream);
    phone.send(Frame::control(call.stream, json!({"op": "exit", "signal": 15})));
    assert_eq!(c.until_exit(1).1, json!({"op": "exit", "signal": 15}));
    // The stream is free again once its exit came.
    c.send(Frame::control(1, json!({"op": "call", "kind": "logs"})));
    phone.next_op("call");
    c.send(Frame::control(1, json!({"op": "open", "args": ["version"]})));
    ends_with_bye(&mut c, "stream in use");

    let mut c = home.client();
    c.send(Frame::control(4, json!({"op": "call", "kind": "logs"})));
    phone.next_op("call");
    drop(phone);
    assert_eq!(c.until_exit(4).1, json!({"op": "exit", "why": "the device left"}));
}

#[test]
fn a_caller_leaving_cancels_its_calls_on_the_device() {
    let home = Home::new();
    let mut phone = home.device("p1", "Pixel");
    phone.sync();
    let mut c = home.client();
    c.send(Frame::control(1, json!({"op": "call", "kind": "logs"})));
    let call = phone.next_op("call");
    drop(c);
    assert_eq!(phone.next_op("cancel").stream, call.stream);
    // Its answer, still on the way, is let go.
    phone.send(Frame { kind: 2, stream: call.stream, bytes: b"late".to_vec() });
    phone.send(Frame::control(call.stream, json!({"op": "exit", "code": 0})));
    phone.sync();
}

#[test]
fn a_device_connecting_again_sends_its_older_connection_away() {
    let home = Home::new();
    let mut old = home.device("p1", "Pixel");
    old.sync();
    let mut other = home.device("t1", "Tab");
    other.sync();
    let mut new = home.device("p1", "Pixel");
    new.sync();
    ends_with_bye(&mut old, "the device connected again");
    let list: Value = serde_json::from_slice(&home.device_cli(&["list"]).stdout).unwrap();
    let ids: Vec<&str> = list.as_array().unwrap().iter().map(|d| d["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["p1", "t1"], "{list}");
    // Calls go to the new connection.
    let caller = home.command(Path::new(BIN), &["device", "call", "state", "--device", "p1"]).stdout(Stdio::piped()).spawn().unwrap();
    let call = new.next_op("call");
    new.send(Frame::control(call.stream, json!({"op": "exit", "code": 0})));
    assert!(caller.wait_with_output().unwrap().status.success());
}

#[test]
fn a_device_id_that_cannot_be_a_folder_name_is_a_bye() {
    let home = Home::new();
    let mut c = home.connect();
    c.send(Frame::control(0, json!({"op": "hello", "protocol": [1, 1], "device": {"id": "../x"}})));
    ends_with_bye(&mut c, "device id");
    let mut c = home.connect();
    c.send(Frame::control(0, json!({"op": "hello", "protocol": [1, 1], "device": {}})));
    ends_with_bye(&mut c, "device id");
}

#[test]
fn logs_follow_prints_what_is_written_and_then_what_arrives() {
    let home = Home::new();
    let mut phone = home.device("p1", "Pixel");
    phone.post_log(&["before"]);
    phone.sync();
    let mut follow = home.command(Path::new(BIN), &["device", "logs", "--follow", "--device", "p1"]);
    let mut follow = follow.stdout(Stdio::piped()).spawn().unwrap();
    let lines = lines_of(&mut follow);
    let first = lines.recv_timeout(WAIT).unwrap();
    assert!(first.ends_with("I T: before"), "{first}");
    // Subscribed before the file was read: a post now arrives.
    post_until_printed(&mut phone, &lines, "after");
    // The daemon going ends the follow, which says nothing more.
    home.stop();
    wait_for(|| follow.try_wait().unwrap().is_some(), "the follow to end with the daemon");
    assert!(follow.wait().unwrap().success());
    let out = home.device_cli(&["logs", "--device", "../p1"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("not a device id"));
}

#[test]
fn logs_follow_before_any_device_logged_waits_for_the_first() {
    let home = Home::new();
    let out = home.device_cli(&["logs", "--follow"]);
    assert_eq!(out.status.code(), Some(1), "no daemon to follow through");
    let mut phone = home.device("p1", "Pixel");
    phone.sync();
    let mut follow = home.command(Path::new(BIN), &["device", "logs", "--follow"]);
    let mut follow = follow.stdout(Stdio::piped()).spawn().unwrap();
    let lines = lines_of(&mut follow);
    post_until_printed(&mut phone, &lines, "first");
    home.stop();
    assert!(follow.wait().unwrap().success());
}

#[test]
fn timings_are_kept_and_shown_step_by_step() {
    let home = Home::new();
    let out = home.device_cli(&["timings"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("no device has sent timings"));
    let mut phone = home.device("p1", "Pixel");
    let flow = |name: &str| json!({"name": name, "start": 1_700_000_000_000i64, "outcome": "done", "total_ms": 1500,
        "steps": [{"step": "dialling", "ms": 500}, {"step": "list drawn", "ms": 1500}], "attrs": {"agents": 19}});
    phone.send(Frame::control(0, json!({"op": "post", "kind": "timing", "body": {"flows": [flow("open host"), flow("open chat")]}})));
    phone.sync();
    let out = home.device_cli(&["timings", "-n", "1"]);
    assert!(out.status.success());
    let text = stdout_of(&out);
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[0].ends_with(" open chat — 1.50 s, done"), "{text}");
    assert_eq!(&lines[1..], ["    0.50 s    +0.50 s  dialling", "    1.50 s    +1.00 s  list drawn", "  agents=19"]);

    let mut follow = home.command(Path::new(BIN), &["device", "timings", "--follow", "-n", "0"]);
    let mut follow = follow.stdout(Stdio::piped()).spawn().unwrap();
    let lines = lines_of(&mut follow);
    let deadline = Instant::now() + WAIT;
    let mut seen = false;
    while !seen && Instant::now() < deadline {
        phone.send(Frame::control(0, json!({"op": "post", "kind": "timing", "body": {"flows": [flow("send file")]}})));
        while let Ok(line) = lines.recv_timeout(Duration::from_millis(200)) {
            seen |= line.ends_with(" send file — 1.50 s, done");
        }
    }
    assert!(seen, "the new flow was printed as it came");
    home.stop();
    assert!(follow.wait().unwrap().success());
}
