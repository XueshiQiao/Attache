//! `restore`, end to end, on tmux servers of its own: a server with fake
//! agents, the tags and titles the person set (some still in the tmux
//! options clients used before 0.3.36, which the watch moves onto the
//! cards), a
//! save written the way tmux-resurrect writes one, the server killed (the
//! reboot), a second server rebuilt from the save the way resurrect
//! rebuilds — line by line, with a pane of its own made first — and a
//! window closed after the rebuild so the windows after it move. Then the
//! cards are matched, put back and resumed.
//!
//! Nothing here reaches the owner's tmux or agents: every tmux command
//! carries `-L <own socket>` and `-f /dev/null` (so a server this happens to
//! start never reads `~/.tmux.conf`, whose resurrect would bring the real
//! sessions back), HOME is a temporary folder, and the agents are copies of
//! bash named `claude` and `agy` running a script, with made-up
//! conversation ids.

use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn tmux_bin() -> Option<PathBuf> {
    // TMUX_BIN runs the test on another tmux (a newer one beside the
    // server in use, before switching to it).
    if let Some(p) = std::env::var_os("TMUX_BIN") {
        return Some(PathBuf::from(p));
    }
    ["/opt/homebrew/bin/tmux", "/usr/local/bin/tmux", "/usr/bin/tmux"]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.exists())
}

/// The fake agent. `kind id [extra…]`: a Claude writes its session file
/// the way Claude Code does; an agy holds its conversation's presence lock
/// open (and holds none when the id is `-`, as a fresh agy does). Whatever
/// it was started with is written to `args-<id>`, which is how a resume is
/// seen to have asked for the right conversation.
const AGENT: &str = r#"kind=$1; id=$2; shift 2
prev=
for a in "$@"; do
  case "$a" in --conversation=*) id="${a#--conversation=}";; esac
  [ "$prev" = "--resume" ] && id="$a"
  prev="$a"
done
printf '%s\n' "$*" > "$HOME/args-$id"
if [ "$kind" = claude ]; then
  mkdir -p "$HOME/.claude/sessions"
  printf '{"pid":%s,"sessionId":"%s","cwd":"%s","status":"idle","statusUpdatedAt":1}' "$$" "$id" "$(pwd -P)" > "$HOME/.claude/sessions/$$.json"
  trap 'rm -f "$HOME/.claude/sessions/$$.json"; exit 0' HUP TERM
fi
if [ "$kind" = agy ] && [ "$id" != "-" ]; then
  p="$HOME/.gemini/antigravity-cli/presence"; mkdir -p "$p"; : > "$p/$id.lock"; exec 3<"$p/$id.lock"
fi
while :; do sleep 1; done
"#;

struct Server {
    tmux: PathBuf,
    socket: String,
    home: PathBuf,
}

impl Server {
    fn new(tmux: &Path, socket: &str, home: &Path) -> Server {
        Server { tmux: tmux.to_owned(), socket: socket.to_owned(), home: home.to_owned() }
    }

    fn env(&self, c: &mut Command) {
        c.env_clear()
            .env("HOME", &self.home)
            .env("PATH", format!("{}:{}:/usr/bin:/bin:/usr/sbin:/sbin", self.home.join("bin").display(), self.tmux.parent().unwrap().display()))
            .env("SHELL", "/bin/sh")
            .env("TERM", "xterm-256color")
            .env("LANG", "en_US.UTF-8");
    }

    /// One tmux command, always `-L` and `-f /dev/null`.
    fn t(&self, args: &[&str]) -> String {
        let mut c = Command::new(&self.tmux);
        self.env(&mut c);
        let out = c.args(["-u", "-L", &self.socket, "-f", "/dev/null"]).args(args).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim_end().to_owned()
    }

    fn cli(&self, args: &[&str]) -> Value {
        let mut c = Command::new(env!("CARGO_BIN_EXE_attache-host"));
        self.env(&mut c);
        let out = c.env("ATTACHE_TMUX_SOCKET", &self.socket).args(args).output().unwrap();
        serde_json::from_slice(&out.stdout).unwrap_or_else(|_| {
            panic!("{args:?}: {} / {}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
        })
    }

    fn watch(&self) -> Watch {
        let mut c = Command::new(env!("CARGO_BIN_EXE_attache-host"));
        self.env(&mut c);
        let mut child = c
            .env("ATTACHE_TMUX_SOCKET", &self.socket)
            .args(["agents", "--watch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        // Read and dropped, so the watch never blocks on a full pipe.
        let out = child.stdout.take().unwrap();
        std::thread::spawn(move || for _ in BufReader::new(out).lines() {});
        Watch { child }
    }

    fn kill(&self) {
        let mut c = Command::new(&self.tmux);
        self.env(&mut c);
        let _ = c.args(["-L", &self.socket, "-f", "/dev/null", "kill-server"]).status();
    }

    /// A window option (`window` true) or a session option.
    fn option(&self, window: bool, target: &str, name: &str) -> String {
        let scope = if window { "-wqv" } else { "-qv" };
        self.t(&["show-options", scope, "-t", target, name])
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.kill();
    }
}

struct Watch {
    child: Child,
}

impl Drop for Watch {
    fn drop(&mut self) {
        // Its stdin ending is what stops a watch.
        drop(self.child.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if self.child.try_wait().ok().flatten().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait_for(what: &str, secs: u64, mut ok: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !ok() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// `20261208T101202` for `epoch`, local time, as resurrect's `date` writes.
fn stamp(epoch: i64) -> String {
    // SAFETY: localtime_r fills the tm it is given.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t: libc::time_t = epoch as libc::time_t;
    unsafe { libc::localtime_r(&t, &mut tm) };
    format!("{:04}{:02}{:02}T{:02}{:02}{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)
}

fn b64(s: &str) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let b = s.as_bytes();
    let mut out = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn cards(v: &Value) -> Vec<Value> {
    v["cards"].as_array().cloned().unwrap_or_default()
}

fn card_with<'a>(cards: &'a [Value], conversation: &str) -> &'a Value {
    cards
        .iter()
        .find(|c| c["agent"]["conversation"] == conversation)
        .unwrap_or_else(|| panic!("no card for {conversation}: {cards:#?}"))
}

#[test]
fn a_restart_puts_tags_titles_and_conversations_back() {
    let Some(tmux) = tmux_bin() else { return };
    let tmp = tempfile::tempdir().unwrap();
    // Resolved, so every folder reads the same from the script and tmux.
    let home = fs::canonicalize(tmp.path()).unwrap();
    let bin = home.join("bin");
    fs::create_dir_all(&bin).unwrap();
    for name in ["claude", "agy"] {
        // Read and written, not `fs::copy`: that one copies the system
        // file's "compressed" flag, and with the other test running beside
        // this one it did so without the compressed data, every time (macOS
        // 27, 2026-12-30). Such a copy cannot be read, and codesign says
        // "Attribute not found".
        fs::write(bin.join(name), fs::read("/bin/bash").unwrap()).unwrap();
        fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o755)).unwrap();
        if cfg!(target_os = "macos") {
            let out = Command::new("codesign").args(["-s", "-", "-f"]).arg(bin.join(name)).output().unwrap();
            assert!(out.status.success(), "codesign: {}", String::from_utf8_lossy(&out.stderr));
        }
    }
    let agent = home.join("agent.sh");
    fs::write(&agent, AGENT).unwrap();
    let saves = home.join(".tmux/resurrect");
    fs::create_dir_all(&saves).unwrap();
    let d = |n: &str| {
        let p = home.join("w").join(n);
        fs::create_dir_all(&p).unwrap();
        p.to_string_lossy().into_owned()
    };
    let claude = |id: &str| format!("{} {} claude {id}", bin.join("claude").display(), agent.display());
    let agy = |id: &str| format!("{} {} agy {id}", bin.join("agy").display(), agent.display());

    // ------------------------------------------------ before the restart
    let a = Server::new(&tmux, &format!("attache-restore-a-{}", std::process::id()), &home);
    // (session, window, folder, command) in the order resurrect lists them.
    let layout: Vec<(&str, u32, String, String)> = vec![
        ("Dev", 0, d("alpha"), claude("c-alpha")),
        ("Dev", 1, d("bravo"), agy("g-bravo")),
        ("Dev", 2, d("my dir"), "sh".into()),
        ("Dev", 3, d("delta"), claude("c-delta")),
        ("Dev", 4, d("echo-left"), "sh".into()),
        ("Dev", 4, d("echo-right"), agy("g-echo")),
        ("Ops", 0, d("ops"), "sh".into()),
    ];
    for (session, window, dir, cmd) in &layout {
        let target = format!("{session}:{window}");
        if a.t(&["has-session", "-t", session]).is_empty() && !a.t(&["list-sessions", "-F", "#{session_name}"]).lines().any(|l| l == *session) {
            a.t(&["new-session", "-d", "-s", session, "-x", "160", "-y", "40", "-c", dir, cmd]);
        } else if a.t(&["list-windows", "-t", session, "-F", "#{window_index}"]).lines().any(|l| l == window.to_string()) {
            a.t(&["split-window", "-h", "-t", &target, "-c", dir, cmd]);
        } else {
            a.t(&["new-window", "-d", "-t", &target, "-c", dir, cmd]);
        }
    }
    a.t(&["set-option", "-g", "renumber-windows", "on"]);
    wait_for("the fake agents to start", 10, || {
        ["c-alpha", "g-bravo", "c-delta", "g-echo"].iter().all(|id| home.join(format!("args-{id}")).exists())
    });
    let pane_at = |s: &Server, target: &str| s.t(&["display-message", "-p", "-t", target, "#{pane_id}"]);
    // What the person set.
    let alpha = pane_at(&a, "Dev:0.0");
    let echo_right = pane_at(&a, "Dev:4.1");
    assert_eq!(a.cli(&["rename", &alpha, "--name", &b64("Alpha work")])["renamed"], true);
    assert_eq!(a.cli(&["rename", &echo_right, "--name", &b64("Echo #{pane_id}")])["renamed"], true);
    let win = |t: &str| a.t(&["display-message", "-p", "-t", t, "#{window_id}"]);
    // Through attache-host, as clients do now (issue #51) …
    assert_eq!(a.cli(&["tag", "window", &win("Dev:0"), "t1"])["set"], true);
    assert_eq!(a.cli(&["tag", "window", &win("Dev:1"), "t2,t3"])["set"], true);
    // … and in the options clients used before, which the watch moves
    // onto the cards and then unsets.
    a.t(&["set-option", "-w", "-t", "Dev:2", "@attache_tags", "t4"]);
    a.t(&["set-option", "-w", "-t", "Dev:2", "@attache_files_dir", "/pins"]);
    a.t(&["set-option", "-w", "-t", "Ops:0", "@attache_tags", "t9"]);
    a.t(&["set-option", "-t", "Ops", "@attache_order", "2"]);
    a.t(&["set-option", "-g", "@attache_tags_rev", "1"]);

    // The watch writes the cards by itself.
    let cards_file = home.join(".local/state/attache/restore/cards.json");
    let snapshot;
    {
        let _w = a.watch();
        let last = std::cell::RefCell::new(String::new());
        let deadline = Instant::now() + Duration::from_secs(15);
        let done = || {
            let text = fs::read_to_string(&cards_file).unwrap_or_default();
            *last.borrow_mut() = text.clone();
            let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            let c = cards(&v);
            c.len() == layout.len()
                && c.iter().any(|c| c["tags"] == serde_json::json!(["t1"]) && c["name"] == "Alpha work")
                && c.iter().any(|c| c["tags"] == serde_json::json!(["t4"]))
                && c.iter().any(|c| c["tags"] == serde_json::json!(["t9"]))
                && c.iter().any(|c| c["agent"]["conversation"] == "g-echo")
        };
        while !done() {
            assert!(Instant::now() < deadline, "timed out: the watch to write a card per pane\n{}", last.borrow());
            std::thread::sleep(Duration::from_millis(100));
        }

        // The old options are gone from tmux once moved.
        assert_eq!(a.option(true, "Dev:2", "@attache_tags"), "");
        assert_eq!(a.option(true, "Dev:2", "@attache_files_dir"), "");
        assert_eq!(a.option(true, "Ops:0", "@attache_tags"), "");
        assert_eq!(a.option(false, "Ops", "@attache_order"), "");
        assert_eq!(a.t(&["show-options", "-gqv", "@attache_tags_rev"]), "");
        assert!(!fs::read_to_string(&cards_file).unwrap().contains("files_dir"));

        // A client's order of windows, which is no order tmux has.
        let mut args = vec!["restore".to_string(), "order".to_string()];
        args.extend(["Ops:0", "Dev:3", "Dev:0", "Dev:1", "Dev:2", "Dev:4"].iter().map(|t| win(t)));
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        assert_eq!(a.cli(&refs)["ordered"], true);
        wait_for("the order to be on the cards", 10, || {
            fs::read_to_string(&cards_file).unwrap_or_default().matches("rail_order").count() == layout.len()
        });

        // resurrect writes its save; the watch takes its snapshot once the
        // folder is quiet.
        let fmt = "pane\t#{session_name}\t#{window_index}\t#{window_active}\t:#{window_flags}\t#{pane_index}\t#{pane_title}\t:#{pane_current_path}\t#{pane_active}\t#{pane_current_command}\t#{pane_pid}";
        let by_dir: HashMap<&str, &str> = layout.iter().map(|(_, _, d, c)| (d.as_str(), c.as_str())).collect();
        let mut text = String::new();
        for l in a.t(&["list-panes", "-a", "-F", fmt]).lines() {
            let mut f: Vec<String> = l.split('\t').map(str::to_owned).collect();
            let dir = f[7].trim_start_matches(':').to_owned();
            let full = by_dir[dir.as_str()];
            f[7] = format!(":{}", dir.replacen(' ', "\\ ", 1));
            f[10] = format!(":{full}");
            text.push_str(&f.join("\t"));
            text.push('\n');
        }
        let name = format!("tmux_resurrect_{}.txt", stamp(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64 - 120));
        let tmp_save = saves.join(".writing");
        fs::write(&tmp_save, &text).unwrap();
        fs::rename(&tmp_save, saves.join(&name)).unwrap();
        snapshot = home.join(".local/state/attache/restore/saves").join(format!("{name}.json"));
        wait_for("the watch to take the save's snapshot", 15, || snapshot.exists());
        let snap: Value = serde_json::from_str(&fs::read_to_string(&snapshot).unwrap()).unwrap();
        assert_eq!(snap["lines"].as_array().unwrap().len(), layout.len(), "{snap}");
    }

    // ------------------------------------------------------- the restart
    a.kill();
    std::thread::sleep(Duration::from_millis(1500));
    for e in fs::read_dir(home.join(".claude/sessions")).unwrap().flatten() {
        let _ = fs::remove_file(e.path());
    }

    // resurrect's rebuild: the server already has a pane of its own; then
    // each line in order, its program started afresh; then that first pane
    // goes.
    // The same socket as before, as a reboot brings it back: only cards of
    // the same socket wait for a restore (issue #54).
    let b = Server::new(&tmux, &format!("attache-restore-a-{}", std::process::id()), &home);
    b.t(&["new-session", "-d", "-s", "first", "-x", "160", "-y", "40", "sh"]);
    let fresh = |i: usize, cmd: &str| -> String {
        if cmd.contains(" claude ") {
            claude(&format!("c-fresh-{i}"))
        } else if cmd.contains(" agy ") {
            agy("-")
        } else {
            "sh".into()
        }
    };
    for (i, (session, window, dir, cmd)) in layout.iter().enumerate() {
        let target = format!("{session}:{window}");
        let cmd = fresh(i, cmd);
        if !b.t(&["list-sessions", "-F", "#{session_name}"]).lines().any(|l| l == *session) {
            b.t(&["new-session", "-d", "-s", session, "-x", "160", "-y", "40", "-c", dir, &cmd]);
        } else if b.t(&["list-windows", "-t", session, "-F", "#{window_index}"]).lines().any(|l| l == window.to_string()) {
            b.t(&["split-window", "-h", "-t", &target, "-c", dir, &cmd]);
        } else {
            b.t(&["new-window", "-d", "-t", &target, "-c", dir, &cmd]);
        }
    }
    b.t(&["kill-session", "-t", "first"]);
    // After the rebuild, Dev:1 closes and the windows after it move up.
    b.t(&["set-option", "-g", "renumber-windows", "on"]);
    wait_for("the fresh agents to start", 10, || home.join("args-c-fresh-3").exists() && home.join("args-c-fresh-0").exists());
    b.t(&["kill-window", "-t", "Dev:1"]);
    assert_eq!(b.t(&["list-windows", "-t", "Dev", "-F", "#{window_index}"]), "0\n1\n2\n3");

    // The new server writes saves of its own (10:31 on 2026-12-08), of the
    // panes as they are after the rebuild: the rebuild did not use them,
    // and a restore that read the newest save would pair line k with the
    // wrong pane.
    let fmt = "pane\t#{session_name}\t#{window_index}\t#{window_active}\t:#{window_flags}\t#{pane_index}\t#{pane_title}\t:#{pane_current_path}\t#{pane_active}\t#{pane_current_command}\t:";
    let later = b.t(&["list-panes", "-a", "-F", fmt]) + "\n";
    let after_start = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64 + 2;
    fs::write(saves.join(format!("tmux_resurrect_{}.txt", stamp(after_start))), later).unwrap();

    // The watch on the new server restores by itself.
    // Tags and names follow the cards to the new panes; tmux holds none.
    let tags_of = |s: &Server, target: &str| -> Value {
        let w = s.t(&["display-message", "-p", "-t", target, "#{window_id}"]);
        let v = s.cli(&["cards"]);
        v["panes"].as_array().unwrap().iter().find(|r| r["window"] == w.as_str()).map(|r| r["tags"].clone()).unwrap_or(serde_json::json!([]))
    };
    {
        // Dev:1 was closed before the watch looked, so the server has
        // fewer panes than the save has lines: the restore waits until the
        // server is 30 s old, in case resurrect is still rebuilding.
        let _w = b.watch();
        wait_for("the cards to move to the new panes", 45, || tags_of(&b, "Dev:0") == serde_json::json!(["t1"]));
    }
    assert_eq!(tags_of(&b, "Dev:1"), serde_json::json!(["t4"]), "the window that moved up keeps its tags");
    assert_eq!(tags_of(&b, "Ops:0"), serde_json::json!(["t9"]));
    assert_eq!(b.option(true, "Dev:0", "@attache_tags"), "", "nothing is written into tmux options");
    assert_eq!(b.t(&["display-message", "-p", "-t", "Dev:0.0", "#{pane_title}"]), "Alpha work");
    assert_eq!(b.t(&["display-message", "-p", "-t", "Dev:3.1", "#{pane_title}|#{@attache_renamed}"]), "Echo #{pane_id}|");
    assert_eq!(tags_of(&b, "Dev:2"), serde_json::json!([]), "no tags appear where there were none");

    let status = b.cli(&["restore", "record"]);
    let report = &status["last_restore"];
    assert_eq!(report["matched"].as_array().unwrap().len(), layout.len() - 1, "{report:#}");
    let unmatched = report["unmatched"].as_array().unwrap();
    assert_eq!(unmatched.len(), 1, "{report:#}");
    let all = cards(&status);
    let bravo = card_with(&all, "g-bravo");
    assert_eq!(unmatched[0]["card"], bravo["id"]);
    assert!(unmatched[0]["why"].as_str().unwrap().contains("closed"), "{report:#}");
    assert!(bravo["orphaned"].is_u64());

    // The order came back with the windows, on the new server's ids, the
    // closed window left out.
    let win_b = |t: &str| b.t(&["display-message", "-p", "-t", t, "#{window_id}"]);
    let want: Vec<String> = ["Ops:0", "Dev:2", "Dev:0", "Dev:1", "Dev:3"].iter().map(|t| win_b(t)).collect();
    assert_eq!(status["order"], serde_json::json!(want), "{status:#}");

    // The fresh Claude resurrect started does not take the card's place.
    let alpha_card = card_with(&all, "c-alpha");
    assert_eq!(alpha_card["here"], true);
    assert_eq!(alpha_card["resume_pending"], true);
    assert_eq!(alpha_card["pane"], b.t(&["display-message", "-p", "-t", "Dev:0.0", "#{pane_id}"]));

    // Resuming: the program and flags the pane was started with, and the
    // conversation.
    let _ = fs::remove_file(home.join("args-c-alpha"));
    let _ = fs::remove_file(home.join("args-g-echo"));
    let r = b.cli(&["restore", "resume", alpha_card["id"].as_str().unwrap()]);
    assert_eq!(r["resumed"], true, "{r}");
    wait_for("Claude to be resumed", 10, || {
        fs::read_to_string(home.join("args-c-alpha")).is_ok_and(|a| a.trim() == "--resume c-alpha")
    });
    let echo = card_with(&all, "g-echo");
    let r = b.cli(&["restore", "resume", echo["id"].as_str().unwrap()]);
    assert_eq!(r["resumed"], true, "{r}");
    wait_for("agy to be resumed", 10, || {
        fs::read_to_string(home.join("args-g-echo")).is_ok_and(|a| a.trim() == "--conversation=g-echo")
    });
    // Once resumed, the card follows the live agent again.
    wait_for("the card to follow the resumed agent", 10, || {
        let v = b.cli(&["restore", "record"]);
        let c = cards(&v);
        let a = card_with(&c, "c-alpha");
        a["resume_pending"].is_null() && a["agent"]["pid"].is_u64()
    });

    // A pane whose agent has had a turn is never replaced.
    let delta = card_with(&all, "c-delta");
    let session = fs::read_dir(home.join(".claude/sessions"))
        .unwrap()
        .flatten()
        .map(|e| fs::read_to_string(e.path()).unwrap())
        .find(|t| t.contains("c-fresh-3"))
        .expect("the fresh Claude in delta's pane");
    let cwd = serde_json::from_str::<Value>(&session).unwrap()["cwd"].as_str().unwrap().to_owned();
    let folder: String = cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let transcript = home.join(".claude/projects").join(folder).join("c-fresh-3.jsonl");
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    fs::write(&transcript, "{\"type\":\"user\"}\n").unwrap();
    let r = b.cli(&["restore", "resume", delta["id"].as_str().unwrap()]);
    assert_eq!(r["resumed"], false, "{r}");
    assert!(r["why"].as_str().unwrap().contains("turn"), "{r}");
    assert!(!fs::read_to_string(home.join("args-c-delta")).unwrap_or_default().contains("--resume"));

    let r = b.cli(&["restore", "resume", "nosuchcard"]);
    assert_eq!(r["resumed"], false);

    // The window closed after the rebuild opens again from its card: in
    // its folder, with its tags, its conversation resumed.
    let dev = b.t(&["display-message", "-p", "-t", "Dev", "#{session_id}"]);
    let _ = fs::remove_file(home.join("args-g-bravo"));
    let r = b.cli(&["restore", "reopen", bravo["id"].as_str().unwrap(), "--session", &dev]);
    assert_eq!(r["reopened"], true, "{r}");
    let window = r["window"].as_str().unwrap().to_owned();
    let reopened = b.cli(&["cards"]);
    assert!(
        reopened["panes"].as_array().unwrap().iter().any(|r| r["window"] == window.as_str() && r["tags"] == serde_json::json!(["t2", "t3"])),
        "{reopened}"
    );
    assert_eq!(b.t(&["display-message", "-p", "-t", &window, "#{session_name}|#{pane_current_path}"]), format!("Dev|{}", d("bravo")));
    wait_for("agy to be resumed in the reopened window", 10, || {
        fs::read_to_string(home.join("args-g-bravo")).is_ok_and(|a| a.trim() == "--conversation=g-bravo")
    });
    let v = b.cli(&["restore", "record"]);
    let c = cards(&v);
    let reopened = c.iter().find(|c| c["id"] == bravo["id"]).unwrap();
    assert_eq!(reopened["here"], true, "{reopened}");
    assert!(reopened["orphaned"].is_null(), "{reopened}");
    let r = b.cli(&["restore", "reopen", bravo["id"].as_str().unwrap(), "--session", &dev]);
    assert_eq!(r["reopened"], false, "a card on a pane is not opened twice: {r}");

    // A restore happens once per server: another look changes nothing.
    let again = b.cli(&["restore", "record"]);
    assert_eq!(again["last_restore"]["at"], status["last_restore"]["at"]);
    drop(a);
    drop(b);
}

/// A watch that runs through the restart — the phone's, or a TUI opened
/// while tmux-resurrect is still rebuilding — sees the new server one
/// window at a time. Restoring on its first look paired the cards with
/// the few panes there were and marked the rest orphaned, so their tags
/// were gone (found before restarting the owner's tmux, 2026-12-09). It
/// waits for the rebuild: the pane list quiet, and as many panes as the
/// save has lines.
#[test]
fn a_watch_running_through_the_rebuild_waits_for_it() {
    let Some(tmux) = tmux_bin() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let home = fs::canonicalize(tmp.path()).unwrap();
    fs::create_dir_all(home.join("bin")).unwrap();
    let saves = home.join(".tmux/resurrect");
    fs::create_dir_all(&saves).unwrap();
    let d = |n: &str| {
        let p = home.join("w").join(n);
        fs::create_dir_all(&p).unwrap();
        p.to_string_lossy().into_owned()
    };
    let names = ["one", "two", "three", "four", "five", "six"];
    let socket = format!("attache-restore-live-{}", std::process::id());

    let a = Server::new(&tmux, &socket, &home);
    for (i, n) in names.iter().enumerate() {
        if i == 0 {
            a.t(&["new-session", "-d", "-s", "Dev", "-x", "160", "-y", "40", "-c", &d(n), "sh"]);
        } else {
            a.t(&["new-window", "-d", "-t", &format!("Dev:{i}"), "-c", &d(n), "sh"]);
        }
    }
    let win = |s: &Server, i: usize| s.t(&["display-message", "-p", "-t", &format!("Dev:{i}"), "#{window_id}"]);
    for i in 0..names.len() {
        assert_eq!(a.cli(&["tag", "window", &win(&a, i), &format!("t{i}")])["set"], true);
    }
    let watch = a.watch();
    let cards_file = home.join(".local/state/attache/restore/cards.json");
    wait_for("a card per pane", 10, || {
        fs::read_to_string(&cards_file).unwrap_or_default().matches("\"socket\"").count() == names.len()
    });
    // A save written before the watch watches resurrect's folder is not
    // heard of; the watch is up once its first look has written the cards.
    std::thread::sleep(Duration::from_secs(2));

    // resurrect's save, written before the restart.
    let fmt = "pane\t#{session_name}\t#{window_index}\t#{window_active}\t:#{window_flags}\t#{pane_index}\t#{pane_title}\t:#{pane_current_path}\t#{pane_active}\t#{pane_current_command}\t:sh";
    let text = a.t(&["list-panes", "-a", "-F", fmt]) + "\n";
    let name = format!("tmux_resurrect_{}.txt", stamp(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64 - 120));
    fs::write(saves.join(".writing"), &text).unwrap();
    fs::rename(saves.join(".writing"), saves.join(&name)).unwrap();
    let snapshot = home.join(".local/state/attache/restore/saves").join(format!("{name}.json"));
    wait_for("the watch to take the save's snapshot", 15, || snapshot.exists());

    // The restart, with the same watch still running; then the rebuild,
    // slowly, as resurrect does on a busy machine.
    a.kill();
    std::thread::sleep(Duration::from_millis(1500));
    let b = Server::new(&tmux, &socket, &home);
    b.t(&["new-session", "-d", "-s", "first", "-x", "160", "-y", "40", "sh"]);
    for (i, n) in names.iter().enumerate() {
        std::thread::sleep(Duration::from_millis(400));
        if i == 0 {
            b.t(&["new-session", "-d", "-s", "Dev", "-x", "160", "-y", "40", "-c", &d(n), "sh"]);
        } else {
            b.t(&["new-window", "-d", "-t", &format!("Dev:{i}"), "-c", &d(n), "sh"]);
        }
    }
    b.t(&["kill-session", "-t", "first"]);

    let tags_of = |i: usize| -> Value {
        let w = win(&b, i);
        let v = b.cli(&["cards"]);
        v["panes"].as_array().unwrap().iter().find(|r| r["window"] == w.as_str()).map(|r| r["tags"].clone()).unwrap_or(serde_json::json!([]))
    };
    wait_for("every window's tags to come back", 30, || (0..names.len()).all(|i| tags_of(i) == serde_json::json!([format!("t{i}")])));
    let status = b.cli(&["restore", "record"]);
    assert_eq!(status["last_restore"]["matched"].as_array().unwrap().len(), names.len(), "{status:#}");
    assert!(cards(&status).iter().all(|c| c.get("orphaned").is_none()), "{status:#}");
    drop(watch);
    b.kill();
}
