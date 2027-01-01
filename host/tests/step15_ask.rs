//! `attache-host ask`, the way another app runs it, against a real tmux
//! server of its own: a window opened behind the one in front, the message
//! handed over whole, and what could not be sent left for the person.
//!
//! As in `step14_panes.rs`, nothing here reaches the owner's tmux and nothing
//! can start a real agent. Nothing reads or writes the clipboard either.

mod common;

use common::FAKE;
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

struct AskWorld {
    tmux_program: PathBuf,
    socket_name: String,
    home_folder: PathBuf,
    _scratch: tempfile::TempDir,
}

impl Drop for AskWorld {
    fn drop(&mut self) {
        self.run_tmux(&["kill-server"]);
    }
}

impl AskWorld {
    /// `agent_mode`: a word for the stand-in (`trust` asks about the folder
    /// before it shows its box).
    fn start(world_name: &str, agent_mode: &str) -> Option<AskWorld> {
        let tmux_program = ["/opt/homebrew/bin/tmux", "/usr/local/bin/tmux", "/usr/bin/tmux"].iter().map(PathBuf::from).find(|path| path.exists())?;
        let scratch = tempfile::tempdir().unwrap();
        let home_folder = fs::canonicalize(scratch.path()).unwrap();
        for one_folder in ["bin", "asked", ".config/attache"] {
            fs::create_dir_all(home_folder.join(one_folder)).unwrap();
        }
        fs::write(home_folder.join("fake.sh"), FAKE).unwrap();
        fs::copy("/bin/bash", home_folder.join("bin/claude")).unwrap();
        if cfg!(target_os = "macos") {
            static SIGNING: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let _one_at_once = SIGNING.lock().unwrap_or_else(|e| e.into_inner());
            assert!(Command::new("codesign").args(["-s", "-", "-f"]).arg(home_folder.join("bin/claude")).output().unwrap().status.success());
        }
        let config_text = format!(
            "[[tag]]\nid = \"t1\"\nname = \"Daily\"\ncolor = \"blue\"\n\n[[project]]\nid = \"p1\"\nname = \"随手问\"\npath = \"~/asked\"\ncommand = \"{0}/bin/claude {0}/fake.sh {agent_mode}\"\n\n[[project]]\nid = \"p2\"\nname = \"Shell\"\npath = \"~/asked\"\ncommand = \"htop\"\n\n[ask]\nproject = \"随手问\"\n",
            home_folder.display()
        );
        fs::write(home_folder.join(".config/attache/config.toml"), config_text).unwrap();
        Some(AskWorld { tmux_program, socket_name: format!("attache-host-ask-{world_name}-{}", std::process::id()), home_folder, _scratch: scratch })
    }

    fn with_server(self) -> AskWorld {
        self.run_tmux(&["new-session", "-d", "-s", "t", "-x", "160", "-y", "45", "sleep 600"]);
        self.run_tmux(&["set-option", "-g", "default-shell", "/bin/bash"]);
        self
    }

    fn run_tmux(&self, tmux_words: &[&str]) -> String {
        let tmux_output = Command::new(&self.tmux_program)
            .args(["-u", "-L", &self.socket_name, "-f", "/dev/null"])
            .args(tmux_words)
            .env("HOME", &self.home_folder)
            .env("SHELL", "/bin/bash")
            .env("BASH_SILENCE_DEPRECATION_WARNING", "1")
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .env_remove("XDG_STATE_HOME")
            .env_remove("CLAUDE_CONFIG_DIR")
            .output()
            .unwrap();
        String::from_utf8_lossy(&tmux_output.stdout).trim().to_owned()
    }

    /// As a launcher runs it: outside tmux, with next to no environment.
    fn run_host(&self, host_words: &[&str], stdin_text: &str) -> (i32, String, String) {
        let mut host_process = Command::new(env!("CARGO_BIN_EXE_attache-host"))
            .args(host_words)
            .current_dir("/")
            .env_clear()
            .env("HOME", &self.home_folder)
            .env("PATH", "/usr/bin:/bin:/usr/sbin")
            .env("ATTACHE_TMUX", &self.tmux_program)
            .env("ATTACHE_TMUX_SOCKET", &self.socket_name)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        host_process.stdin.take().unwrap().write_all(stdin_text.as_bytes()).unwrap();
        let host_output = host_process.wait_with_output().unwrap();
        let as_text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        (host_output.status.code().unwrap_or(-1), as_text(&host_output.stdout), as_text(&host_output.stderr))
    }

    fn ask_json(&self, ask_words: &[&str], stdin_text: &str) -> (i32, Value) {
        let all_words = [&["ask", "--json"][..], ask_words].concat();
        let (exit_code, stdout_text, stderr_text) = self.run_host(&all_words, stdin_text);
        let answer = serde_json::from_str(stdout_text.trim()).unwrap_or_else(|_| panic!("{ask_words:?}: {stdout_text}{stderr_text}"));
        (exit_code, answer)
    }

    fn wait_until(&self, awaited_thing: &str, is_there: impl Fn() -> bool) {
        let give_up_at = Instant::now() + Duration::from_secs(20);
        while !is_there() {
            assert!(Instant::now() < give_up_at, "{awaited_thing} never came");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Everything the stand-in was told, as it wrote it down: a newline as " / ".
    fn heard_text(&self) -> String {
        let projects_folder = self.home_folder.join(".claude/projects");
        let Ok(folder_entries) = fs::read_dir(projects_folder) else { return String::new() };
        folder_entries
            .flatten()
            .filter_map(|entry| fs::read_dir(entry.path()).ok())
            .flat_map(|files| files.flatten())
            .filter_map(|file| fs::read_to_string(file.path()).ok())
            .collect()
    }

    fn agent_row(&self, pane_id: &str) -> Option<Value> {
        let (_, stdout_text, _) = self.run_host(&["agents", "--pane", pane_id], "");
        serde_json::from_str(stdout_text.lines().next()?).ok()
    }

    fn waiting_files(&self) -> usize {
        fs::read_dir(self.home_folder.join(".local/state/attache/ask"))
            .map(|files| files.flatten().filter(|file| file.path().extension().is_some_and(|ending| ending == "json")).count())
            .unwrap_or(0)
    }
}

#[test]
fn a_question_goes_to_a_new_agent_behind_the_window_in_front() {
    let Some(ask_world) = AskWorld::start("send", "") else { return };
    let ask_world = ask_world.with_server();
    let front_window = ask_world.run_tmux(&["display-message", "-p", "-t", "t", "#{window_id}"]);
    // More than tmux takes as an argument, and everything a shell would read.
    let selected_text = format!("it's $20 `id` $(id) 价格; rm -rf\nsecond line {}\n", "x".repeat(20_000));
    let asked_at = Instant::now();
    let (exit_code, answer) = ask_world.ask_json(
        &["--prompt", "查真假\n两行 question", "--text", "-", "--url", "https://example.com/status/1", "--tag", "daily", "--name", "Check it"],
        &selected_text,
    );
    assert_eq!((exit_code, answer["opened"].as_bool(), answer["prompt"].as_str()), (0, Some(true), Some("sending")), "{answer}");
    assert!(asked_at.elapsed() < Duration::from_secs(5), "QDuo gives a script ten seconds: {:?}", asked_at.elapsed());
    assert_eq!(ask_world.run_tmux(&["display-message", "-p", "-t", "t", "#{window_id}"]), front_window, "the window in front stays");

    ask_world.wait_until("the question", || ask_world.heard_text().contains("Answer to"));
    let heard_text = ask_world.heard_text();
    assert!(heard_text.contains("查真假 / 两行 question /  / --- / Selected text"), "{}", &heard_text[..400.min(heard_text.len())]);
    assert!(heard_text.contains("it's $20 `id` $(id) 价格; rm -rf / second line xxx"));
    assert!(heard_text.contains(&"x".repeat(20_000)));
    assert!(heard_text.contains("Source: https://example.com/status/1"));
    assert_eq!(heard_text.matches("\"role\":\"user\"").count(), 1, "one message, not one a line");

    let pane_id = answer["pane"].as_str().unwrap();
    let agent_row = ask_world.agent_row(pane_id).unwrap();
    assert_eq!((agent_row["name"].as_str(), agent_row["words_waiting"].as_bool()), (Some("Check it"), Some(false)));
    ask_world.wait_until("the end of the message's file", || ask_world.waiting_files() == 0);
    let (_, cards_text, _) = ask_world.run_host(&["cards"], "");
    assert!(cards_text.contains("\"t1\""), "{cards_text}");
}

#[test]
fn a_draft_is_given_once_and_never_typed() {
    let Some(ask_world) = AskWorld::start("draft", "") else { return };
    let ask_world = ask_world.with_server();
    let (exit_code, answer) = ask_world.ask_json(&["--draft", "--text", "-"], "a claim\n");
    assert_eq!((exit_code, answer["prompt"].as_str()), (0, Some("draft")), "{answer}");
    let pane_id = answer["pane"].as_str().unwrap();
    ask_world.wait_until("the agent's line", || ask_world.agent_row(pane_id).is_some_and(|row| row["words_waiting"] == true));
    let (take_code, taken_text, _) = ask_world.run_host(&["ask", "take", pane_id], "");
    let taken: Value = serde_json::from_str(&taken_text).unwrap();
    assert_eq!((take_code, taken["why"].as_str()), (0, None));
    assert!(taken["text"].as_str().unwrap().ends_with("a claim\n\n---\n"), "{taken}");
    assert_eq!(ask_world.run_host(&["ask", "take", pane_id], "").0, 1, "given once");
    assert_eq!(ask_world.agent_row(pane_id).unwrap()["words_waiting"], false);
    assert!(!ask_world.heard_text().contains("a claim"));
    assert!(!ask_world.run_tmux(&["capture-pane", "-p", "-t", pane_id]).contains("a claim"), "nothing is typed into the agent");
}

#[test]
fn what_an_agent_that_asks_first_was_not_told_waits_for_the_person() {
    let Some(ask_world) = AskWorld::start("trust", "trust") else { return };
    let ask_world = ask_world.with_server();
    let (exit_code, answer) = ask_world.ask_json(&["--prompt", "True?", "--wait"], "");
    assert_eq!((exit_code, answer["prompt"].as_str(), answer["why"].as_str()), (1, Some("not_sent"), Some("question")), "{answer}");
    let pane_id = answer["pane"].as_str().unwrap();
    assert_eq!(ask_world.agent_row(pane_id).unwrap()["words_waiting"], true);
    let (_, taken_text, _) = ask_world.run_host(&["ask", "take", pane_id], "");
    let taken: Value = serde_json::from_str(&taken_text).unwrap();
    assert_eq!((taken["text"].as_str(), taken["why"].as_str()), (Some("True?"), Some("question")));
}

#[test]
fn what_cannot_be_done_is_said_and_opens_nothing() {
    let Some(ask_world) = AskWorld::start("refuse", "") else { return };
    let why_refused = |ask_words: &[&str]| {
        let (exit_code, answer) = ask_world.ask_json(ask_words, "");
        assert_eq!((exit_code, answer["opened"].as_bool()), (1, Some(false)), "{answer}");
        answer["why"].as_str().unwrap().to_owned()
    };
    assert_eq!(why_refused(&["--prompt", "q"]), "not_running");
    let ask_world = &ask_world;
    ask_world.run_tmux(&["new-session", "-d", "-s", "t", "sleep 600"]);
    assert_eq!(why_refused(&["--prompt", "q", "--project", "nothing"]), "no_project");
    assert_eq!(why_refused(&["--prompt", "q", "--project", "Shell"]), "not_supported");
    assert_eq!(why_refused(&["--prompt", "q", "--tag", "nothing"]), "no_tag");
    assert_eq!(why_refused(&["--prompt", "q", "--text", "  \n"]), "empty");
    assert_eq!(why_refused(&["--prompt", "q", "--folder", "/no/such", "--agent", "claude"]), "no_folder");
    let (_, choices_text, _) = ask_world.run_host(&["ask", "choices"], "");
    let choices: Value = serde_json::from_str(&choices_text).unwrap();
    assert_eq!(choices["default_project"], "p1");
    let offered: Vec<_> = choices["projects"].as_array().unwrap().iter().map(|row| (row["id"].as_str().unwrap(), row["agent"].as_str())).collect();
    assert_eq!(offered, [("p1", Some("claude")), ("p2", None)], "{choices}");
    assert_eq!(choices["agents"][1]["command"], "agy");
    let (exit_code, _, stderr_text) = ask_world.run_host(&["ask", "--text", "t"], "");
    assert!(exit_code == 2 && stderr_text.contains("--draft"), "{stderr_text}");
    let (exit_code, stdout_text, _) = ask_world.run_host(&["ask", "--dry-run", "--prompt", "q", "--text", "two words"], "");
    assert!(exit_code == 0 && stdout_text.contains("two words"), "{stdout_text}");
    assert_eq!(ask_world.run_tmux(&["list-windows", "-t", "t", "-F", "x"]), "x", "no window was opened");
    assert_eq!(ask_world.run_host(&["show", "@999"], "").0, 1);
}
