//! The `cards` and `tags` lines of `agents --watch` (issue #51): a window's
//! tags and a pane's name are written through attache-host onto the cards,
//! and every client hears of a change from its watch, with no timer and
//! nothing in tmux. Run once with the kqueue watch and once with the
//! polling loop (`ATTACHE_WATCH=poll`), which other systems use.
//!
//! Nothing here reaches the owner's tmux: every tmux command carries
//! `-L <own socket>`, the server is started with `-f /dev/null`, attache-host
//! is pointed at it with `ATTACHE_TMUX_SOCKET` and an emptied environment,
//! and HOME is a temporary folder. The watch is ended, and its exit waited
//! for, before the server is killed.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

fn tmux_bin() -> Option<PathBuf> {
    ["/opt/homebrew/bin/tmux", "/usr/local/bin/tmux", "/usr/bin/tmux"]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.exists())
}

fn b64(text: &str) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in text.as_bytes().chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= chunk.len() { T[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
    out
}

struct Server {
    tmux: PathBuf,
    socket: String,
    home: tempfile::TempDir,
}

impl Server {
    fn start(tmux: PathBuf, name: &str) -> Server {
        let home = tempfile::tempdir().unwrap();
        let socket = format!("attache-host-cards-{name}-{}", std::process::id());
        let s = Server { tmux, socket, home };
        let ok = Command::new(&s.tmux)
            .args(["-L", &s.socket, "-f", "/dev/null", "new-session", "-d", "-s", "probe", "-x", "120", "-y", "30", "cat"])
            .env("HOME", s.home.path())
            .status()
            .unwrap()
            .success();
        assert!(ok);
        s
    }

    fn tmux(&self, args: &[&str]) -> String {
        let out = Command::new(&self.tmux)
            .args(["-u", "-L", &self.socket, "-f", "/dev/null"])
            .args(args)
            .env("HOME", self.home.path())
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_attache-host"));
        c.args(args)
            .env_clear()
            .env("HOME", self.home.path())
            .env("PATH", format!("{}:/usr/bin:/bin:/usr/sbin", self.tmux.parent().unwrap().display()))
            .env("ATTACHE_TMUX_SOCKET", &self.socket);
        c
    }

    fn json(&self, args: &[&str]) -> Value {
        let o = self.command(args).output().unwrap();
        serde_json::from_slice(&o.stdout).unwrap_or_else(|_| {
            panic!("{args:?}: {} {}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = Command::new(&self.tmux).args(["-L", &self.socket, "-f", "/dev/null", "kill-server"]).output();
    }
}

/// A running `agents --watch` and the lines it has sent.
struct Watch {
    child: Child,
    lines: Receiver<Value>,
    /// Lines that arrived while another kind was waited for: two changes
    /// made one after the other (`tag remove` edits the tag list, then the
    /// cards) may be heard in either order.
    pending: std::cell::RefCell<Vec<Value>>,
}

impl Watch {
    fn start(s: &Server, poll: bool) -> Watch {
        let mut c = s.command(&["agents", "--watch"]);
        if poll {
            c.env("ATTACHE_WATCH", "poll");
        }
        let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    if tx.send(v).is_err() {
                        return;
                    }
                }
            }
        });
        Watch { child, lines, pending: Default::default() }
    }

    /// The next line of kind `t` that `ok` accepts, within `secs`.
    fn wait(&self, t: &str, secs: u64, ok: impl Fn(&Value) -> bool) -> Value {
        let wanted = |v: &Value| v["t"] == t && ok(v);
        let mut pending = self.pending.borrow_mut();
        if let Some(i) = pending.iter().position(|v| wanted(v)) {
            // The newest of its kind is what a client would be showing.
            let later = pending[i + 1..].iter().any(|v| v["t"] == t);
            if !later {
                return pending.remove(i);
            }
        }
        pending.retain(|v| v["t"] != t);
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(v) if wanted(&v) => return v,
                Ok(v) => pending.push(v),
                Err(_) => panic!("no {t} line as wanted within {secs} s; saw:\n{:#?}", *pending),
            }
        }
    }

    /// Stdin closed is how a watch is told to end; waited for, so it is gone
    /// before the server is.
    fn stop(mut self) {
        drop(self.child.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "the watch did not end");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn row<'a>(v: &'a Value, pane: &str) -> Option<&'a Value> {
    v["panes"].as_array()?.iter().find(|r| r["pane"] == pane)
}

fn scenario(poll: bool) {
    let Some(tmux) = tmux_bin() else { return };
    let s = Server::start(tmux, if poll { "poll" } else { "kq" });
    let pane = s.tmux(&["display-message", "-p", "-t", "probe", "#{pane_id}"]);
    let window = s.tmux(&["display-message", "-p", "-t", "probe", "#{window_id}"]);
    let w = Watch::start(&s, poll);
    // Polling reads every 1.5 s; the kqueue watch hears at once.
    let secs = if poll { 8 } else { 4 };

    w.wait("cards", secs, |v| v["panes"] == json!([]));
    w.wait("tags", secs, |v| v["tags"] == json!([]));

    let tag = s.json(&["tag", "save", "--name", &b64("Daily"), "--color", "blue"]);
    let id = tag["id"].as_str().unwrap().to_owned();
    w.wait("tags", secs, |v| v["tags"][0]["name"] == "Daily");

    assert_eq!(s.json(&["tag", "window", &window, &id])["set"], true);
    w.wait("cards", secs, |v| row(v, &pane).is_some_and(|r| r["tags"] == json!([id]) && r["window"] == window.as_str()));
    assert_eq!(s.tmux(&["show-options", "-wqv", "-t", &window, "@attache_tags"]), "", "nothing goes into tmux");

    // A pane split off in the window is in the window's tags too.
    let split = s.tmux(&["split-window", "-d", "-P", "-F", "#{pane_id}", "-t", &pane, "cat"]);
    w.wait("cards", secs, |v| row(v, &split).is_some_and(|r| r["tags"] == json!([id])));

    let v = s.json(&["rename", &pane, "--name", &b64("Mine")]);
    assert_eq!(v["renamed"], true, "{v}");
    w.wait("cards", secs, |v| row(v, &pane).is_some_and(|r| r["name"] == "Mine"));

    assert_eq!(s.json(&["tag", "remove", &id])["removed"], true);
    w.wait("cards", secs, |v| row(v, &pane).is_some_and(|r| r["tags"] == json!([])) && row(v, &split).is_none());
    w.wait("tags", secs, |v| v["tags"] == json!([]));

    // A window that is not there is refused, and an id must be an id.
    assert_eq!(s.json(&["tag", "window", "@999", "x1"])["set"], false);
    assert_eq!(s.json(&["tag", "window", &window, "a b"])["set"], false);

    w.stop();
}

#[test]
fn the_watch_sends_cards_and_tags_when_they_change() {
    scenario(false);
}

#[test]
fn the_polling_watch_sends_them_too() {
    scenario(true);
}
