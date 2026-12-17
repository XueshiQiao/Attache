//! `attache-host split` against a real tmux server: the new pane is in the
//! same window, beside or below, in the same folder, and runs the agent the
//! pane runs with its options and without its conversation — or the shell.
//!
//! Nothing here reaches the owner's tmux, and nothing here can start a real
//! agent: every tmux command carries `-L <own socket>`, the server is
//! started with `-f /dev/null`, attache-host is pointed at it with
//! `ATTACHE_TMUX_SOCKET` and an emptied environment, HOME is a temporary
//! folder, and the server's `default-shell` is a script that writes down
//! the arguments it was started with and waits — so the command `split`
//! hands the shell is read, never run.

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

fn tmux_bin() -> Option<PathBuf> {
    ["/opt/homebrew/bin/tmux", "/usr/local/bin/tmux", "/usr/bin/tmux"].iter().map(PathBuf::from).find(|p| p.exists())
}

struct Server {
    tmux: PathBuf,
    socket: String,
    home: PathBuf,
}

impl Server {
    fn tmux(&self, args: &[&str]) -> String {
        let out = Command::new(&self.tmux)
            .args(["-u", "-L", &self.socket, "-f", "/dev/null"])
            .args(args)
            .env("HOME", &self.home)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn split(&self, args: &[&str]) -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_attache-host"))
            .arg("split")
            .args(args)
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", format!("{}:/usr/bin:/bin:/usr/sbin", self.tmux.parent().unwrap().display()))
            .env("ATTACHE_TMUX_SOCKET", &self.socket)
            .output()
            .unwrap();
        serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&out.stdout)))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.tmux(&["kill-server"]);
    }
}

/// What the stand-in shell of `pane` was started with, one argument a line.
fn started_with(home: &Path, pane: &str) -> Vec<String> {
    let file = home.join(format!("shell-{}.args", pane.trim_start_matches('%')));
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(text) = fs::read_to_string(&file) {
            if text.ends_with("--end--\n") {
                return text.lines().filter(|l| *l != "--end--").map(str::to_owned).collect();
            }
        }
        assert!(Instant::now() < until, "the shell of {pane} wrote nothing");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn split_copies_the_agent_or_opens_the_shell() {
    let Some(tmux) = tmux_bin() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let home = fs::canonicalize(tmp.path()).unwrap();
    let bin = home.join("bin");
    let work = home.join("work dir");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&work).unwrap();
    // A bash named `claude` is the agent: attache-host knows Claude by its
    // process name.
    fs::copy("/bin/bash", bin.join("claude")).unwrap();
    if cfg!(target_os = "macos") {
        let out = Command::new("codesign").args(["-s", "-", "-f"]).arg(bin.join("claude")).output().unwrap();
        assert!(out.status.success(), "codesign: {}", String::from_utf8_lossy(&out.stderr));
    }
    let shell = bin.join("stand-in-shell");
    fs::write(
        &shell,
        format!(
            "#!/bin/sh\nf=\"{}/shell-${{TMUX_PANE#%}}.args\"\nfor a in \"$@\"; do printf '%s\\n' \"$a\"; done > \"$f\"\necho --end-- >> \"$f\"\nexec sleep 600\n",
            home.display()
        ),
    )
    .unwrap();
    Command::new("chmod").arg("+x").arg(&shell).status().unwrap();

    let server = Server { tmux, socket: format!("attache-host-split-{}", std::process::id()), home: home.clone() };
    let claude = bin.join("claude");
    // `-c` and the script are Claude's --continue and a first prompt to
    // the reader; `--model opus` and the system prompt with a space are
    // options to keep.
    let agent_line = format!(
        "exec {} -c 'sleep 600; :' --model opus --append-system-prompt 'be brief' --resume abc-123",
        claude.display()
    );
    let ok = Command::new(&server.tmux)
        .args(["-L", &server.socket, "-f", "/dev/null", "new-session", "-d", "-s", "t", "-x", "160", "-y", "40"])
        .arg("-c")
        .arg(&work)
        .arg(&agent_line)
        .env("HOME", &home)
        .status()
        .unwrap()
        .success();
    assert!(ok);
    server.tmux(&["set-option", "-g", "default-shell", &shell.to_string_lossy()]);
    let first = server.tmux(&["list-panes", "-t", "t", "-F", "#{pane_id}"]);
    let window = server.tmux(&["display-message", "-p", "-t", &first, "#{window_id}"]);
    std::thread::sleep(Duration::from_millis(300));

    // From the agent's page: the same agent, a new conversation.
    let made = server.split(&[&first]);
    assert_eq!(made["split"], true, "{made}");
    assert_eq!(made["window"], window.as_str());
    assert_eq!(made["command"], "claude --model opus --append-system-prompt 'be brief'");
    let pane = made["pane"].as_str().unwrap().to_owned();
    let args = started_with(&home, &pane);
    let script = format!(
        "eval 'claude --model opus --append-system-prompt '\\''be brief'\\'''; exec '{}' -l",
        shell.display()
    );
    assert_eq!(args, ["-l", "-i", "-c", script.as_str()]);
    let place = |p: &str| server.tmux(&["display-message", "-p", "-t", p, "#{pane_left} #{pane_top} #{pane_current_path}"]);
    let (a, b) = (place(&first), place(&pane));
    let num = |s: &str, i: usize| s.split(' ').nth(i).unwrap().parse::<u32>().unwrap();
    assert!(num(&b, 0) > num(&a, 0) && num(&b, 1) == num(&a, 1), "beside: {a} / {b}");
    assert!(b.ends_with(&*work.to_string_lossy()), "same folder: {b}");

    // From a terminal: the shell, below, in the same folder.
    let below = server.split(&[&first, "--down", "--shell"]);
    assert_eq!(below["split"], true, "{below}");
    assert!(below["command"].is_null());
    let pane2 = below["pane"].as_str().unwrap().to_owned();
    assert!(started_with(&home, &pane2).is_empty(), "a plain shell has no arguments");
    let (a, c) = (place(&first), place(&pane2));
    assert_eq!(a.split(' ').next(), c.split(' ').next(), "below: {a} / {c}");
    assert_ne!(a.split(' ').nth(1), c.split(' ').nth(1), "below: {a} / {c}");
    assert!(c.ends_with(&*work.to_string_lossy()), "same folder: {c}");

    // A pane with no agent gets the shell even without --shell.
    let from_shell = server.split(&[&pane2]);
    assert_eq!(from_shell["split"], true, "{from_shell}");
    assert!(from_shell["command"].is_null());

    // No such pane, or not a pane id.
    assert_eq!(server.split(&["%999"])["split"], false);
    let bad = Command::new(env!("CARGO_BIN_EXE_attache-host")).args(["split", "@1"]).env_clear().output().unwrap();
    assert_eq!(bad.status.code(), Some(2));
    assert_eq!(server.tmux(&["list-panes", "-t", "t", "-F", "#{pane_id}"]).lines().count(), 4);
}
