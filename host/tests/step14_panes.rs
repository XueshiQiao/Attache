//! `attache-host pane`, the way an agent uses it, against a real tmux
//! server of its own: opening panes, handing over a prompt, waiting,
//! reading, talking, closing.
//!
//! Nothing here reaches the owner's tmux and nothing can start a real agent:
//! every tmux command carries `-L <own socket>` and `-f /dev/null`, HOME is a
//! temporary folder, and the agents are a bash named `claude` running
//! `fake.sh`, which writes the session file and the transcript Claude would.

use serde_json::Value;
use std::cell::RefCell;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Claude as far as attache-host can see. What a message says decides what
/// its turn does: `slow` takes three seconds, `ask` stops at a permission.
const FAKE: &str = r#"
S="s-$$"; R=$(printf '─%.0s' {1..60})
mkdir -p "$HOME/.claude/sessions" "$HOME/.claude/projects/$(pwd -P | sed 's/[^A-Za-z0-9]/-/g')"
T="$HOME/.claude/projects/$(pwd -P | sed 's/[^A-Za-z0-9]/-/g')/$S.jsonl"
say() { printf '{"pid":%s,"sessionId":"%s","cwd":"%s","status":"%s","statusUpdatedAt":%s000}' "$$" "$S" "$(pwd -P)" "$1" "$(date +%s)" > "$HOME/.claude/sessions/$$.json"; }
now() { date -u +%Y-%m-%dT%H:%M:%S.000Z; }
box() { printf '\e[H\e[2J%b%s\n❯ %s\n%s\n  ? for shortcuts\n' "$1" "$R" "$typed" "$R"; }
trap 'rm -f "$HOME/.claude/sessions/$$.json"; exit 0' HUP TERM
stty -echo -icanon -icrnl
printf '\e[?2004h'
typed=""; paste=0; esc=""
sleep 0.5
if [ "$1" = trust ]; then
  say waiting
  printf '%s\n Do you trust the files in this folder?\n\n   %s\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n\n Esc to cancel · Tab to amend\n' "$R" "$PWD"
  while IFS= read -rsn1 k; do [ "$k" = 1 ] && break; done
fi
say idle; box '⏺ Ready.\n\n'
turn() {
  local text=$1 flat=${1//$'\r'/ / }
  flat=${flat//$'\n'/ / }
  typed=""
  printf '{"type":"user","uuid":"u%s","timestamp":"%s","message":{"role":"user","content":"%s"}}\n' "$RANDOM" "$(now)" "$flat" >> "$T"
  say busy; box '✻ Honking… (2s · ↓ 1.3k tokens)\n\n'
  case $text in
  *slow*) sleep 3 ;;
  *ask*)
    say waiting
    printf '\e[H\e[2J%s\n Bash command\n\n   make release\n   Build it\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n\n Esc to cancel · Tab to amend\n' "$R"
    while IFS= read -rsn1 k; do [ "$k" = 1 ] && break; done
    say busy; box '✻ Honking… (9s · ↓ 1.3k tokens)\n\n'; sleep 1 ;;
  *) sleep 1 ;;
  esac
  printf '{"type":"assistant","uuid":"a%s","timestamp":"%s","message":{"role":"assistant","model":"claude-x","content":[{"type":"text","text":"Answer to [%s]"}]}}\n' "$RANDOM" "$(now)" "$flat" >> "$T"
  say idle; box '⏺ Done.\n\n'
}
while IFS= read -rsn1 -d '' k; do
  if [ -n "$esc" ] || [ "$k" = $'\e' ]; then
    esc="$esc$k"
    case $esc in
    *'[200~') paste=1; esc="" ;;
    *'[201~') paste=0; esc=""; box '⏺ Ready.\n\n' ;;
    esac
    continue
  fi
  if [ $paste = 0 ] && { [ "$k" = $'\r' ] || [ "$k" = $'\n' ]; }; then turn "$typed"; continue; fi
  typed="$typed$k"
  [ $paste = 0 ] && box '⏺ Ready.\n\n'
done
"#;

struct World {
    tmux: PathBuf,
    socket: String,
    home: PathBuf,
    /// The caller's pane, `%0`.
    me: String,
    /// Everything `pane` printed, on either stream.
    said: RefCell<String>,
    _tmp: tempfile::TempDir,
}

impl Drop for World {
    fn drop(&mut self) {
        self.tmux(&["kill-server"]);
    }
}

impl World {
    fn new(name: &str) -> Option<World> {
        let tmux = ["/opt/homebrew/bin/tmux", "/usr/local/bin/tmux", "/usr/bin/tmux"].iter().map(PathBuf::from).find(|p| p.exists())?;
        let tmp = tempfile::tempdir().unwrap();
        let home = fs::canonicalize(tmp.path()).unwrap();
        fs::create_dir_all(home.join("bin")).unwrap();
        fs::create_dir_all(home.join("work")).unwrap();
        fs::write(home.join("fake.sh"), FAKE).unwrap();
        fs::copy("/bin/bash", home.join("bin/claude")).unwrap();
        if cfg!(target_os = "macos") {
            static SIGNING: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let _one = SIGNING.lock().unwrap_or_else(|e| e.into_inner());
            assert!(Command::new("codesign").args(["-s", "-", "-f"]).arg(home.join("bin/claude")).output().unwrap().status.success());
        }
        // Counts what attache-host starts of tmux.
        let counted = home.join("bin/counted-tmux");
        fs::write(&counted, format!("#!/bin/sh\necho x >> '{}/tmux-calls'\nexec '{}' \"$@\"\n", home.display(), tmux.display())).unwrap();
        Command::new("chmod").arg("+x").arg(&counted).status().unwrap();
        let mut w = World {
            tmux,
            socket: format!("attache-host-panes-{name}-{}", std::process::id()),
            home,
            me: String::new(),
            said: RefCell::default(),
            _tmp: tmp,
        };
        let work = w.home.join("work");
        w.tmux(&["new-session", "-d", "-s", "t", "-x", "200", "-y", "50", "-c", &work.to_string_lossy(), &format!("exec {}", w.claude())]);
        w.tmux(&["set-option", "-g", "default-shell", "/bin/bash"]);
        w.me = w.tmux(&["list-panes", "-t", "t", "-F", "#{pane_id}"]);
        assert_eq!(w.me, "%0");
        w.until("the caller's own agent", || w.home.join(".claude/sessions").read_dir().is_ok_and(|d| d.count() == 1));
        Some(w)
    }

    fn claude(&self) -> String {
        format!("{0}/bin/claude {0}/fake.sh", self.home.display())
    }

    fn tmux(&self, args: &[&str]) -> String {
        let out = Command::new(&self.tmux)
            .args(["-u", "-L", &self.socket, "-f", "/dev/null"])
            .args(args)
            .env("HOME", &self.home)
            .env("SHELL", "/bin/bash")
            .env("BASH_SILENCE_DEPRECATION_WARNING", "1")
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .env_remove("XDG_STATE_HOME")
            .env_remove("CLAUDE_CONFIG_DIR")
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_attache-host"));
        c.arg("pane")
            .args(args)
            .current_dir(self.home.join("work"))
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", "/usr/bin:/bin:/usr/sbin")
            .env("ATTACHE_TMUX", self.home.join("bin/counted-tmux"))
            .env("ATTACHE_TMUX_SOCKET", &self.socket)
            .env("TMUX_PANE", &self.me)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c
    }

    fn finish(&self, child: Child) -> (i32, String) {
        let out = child.wait_with_output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        self.said.borrow_mut().push_str(&text);
        self.said.borrow_mut().push_str(&String::from_utf8_lossy(&out.stderr));
        (out.status.code().unwrap_or(-1), text)
    }

    fn run_with(&self, args: &[&str], stdin: &str) -> (i32, String) {
        let mut child = self.command(args).spawn().unwrap();
        child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        self.finish(child)
    }

    fn run(&self, args: &[&str]) -> (i32, String) {
        self.run_with(args, "")
    }

    /// The one JSON line it answers.
    fn json(&self, args: &[&str]) -> Value {
        let (_, text) = self.run(args);
        serde_json::from_str(text.trim()).unwrap_or_else(|_| panic!("{args:?}: {text}"))
    }

    fn rows(&self, args: &[&str]) -> Vec<Value> {
        self.run(args).1.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    fn until(&self, what: &str, ready: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(15);
        while !ready() {
            assert!(Instant::now() < end, "{what} never came");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn at(&self, format: &str, pane: &str) -> String {
        self.tmux(&["display-message", "-p", "-t", pane, format])
    }

    fn records(&self) -> usize {
        fs::read_dir(self.home.join(".local/state/attache/panes"))
            .map(|d| d.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "json")).count())
            .unwrap_or(0)
    }

    fn tmux_calls(&self) -> usize {
        fs::read_to_string(self.home.join("tmux-calls")).map(|t| t.lines().count()).unwrap_or(0)
    }

    /// The owner's rule: an agent is never shown what is under the panes.
    fn never_named_tmux(&self) {
        let said = self.said.borrow().to_lowercase();
        assert!(!said.contains("tmux"), "{said}");
        assert!(!said.contains("\"%") && !said.contains("\"@"), "{said}");
    }
}

fn id(v: &Value) -> (String, String) {
    let named = v["pane"].as_str().unwrap_or_else(|| panic!("{v}")).to_owned();
    let pane = format!("%{}", named.strip_prefix('p').unwrap());
    (named, pane)
}

fn started(child: &mut Child) -> bool {
    child.try_wait().unwrap().is_none()
}

#[test]
fn a_command_runs_beside_and_its_end_is_told() {
    let Some(w) = World::new("command") else { return };
    let own = w.rows(&["list"]);
    assert_eq!((own.len(), own[0]["pane"].as_str(), own[0]["you"].as_bool()), (1, Some("p0"), Some(true)));

    let opened = w.json(&["open", "--run", "echo hello; echo \"in $PWD\"; sh -c 'exit 3'", "--name", "Tests; #1"]);
    assert_eq!((opened["opened"].as_bool(), opened["where"].as_str()), (Some(true), Some("beside")), "{opened}");
    let (named, pane) = id(&opened);
    assert_eq!(w.at("#{pane_active}", &w.me), "1", "the keyboard stays with the person");
    assert_eq!(w.at("#{pane_title}", &pane), "Tests; #1");
    let ended = w.json(&["wait", &named]);
    assert_eq!((ended["state"].as_str(), ended["exit"].as_i64(), ended["name"].as_str()), (Some("ended"), Some(3), Some("Tests; #1")), "{ended}");
    let (code, text) = w.run(&["read", &named]);
    assert_eq!(code, 0);
    assert!(text.contains("hello") && text.contains(&format!("in {}/work", w.home.display())) && text.contains("ended, exit 3"), "{text}");
    // A shell is left, one the person can use.
    w.until("the shell", || w.at("#{pane_current_command}", &pane) == "bash");
    w.tmux(&["send-keys", "-t", &pane, "echo $((40+2))x", "Enter"]);
    w.until("the shell's answer", || w.run(&["read", &named, "--lines", "5"]).1.contains("42x"));

    // Ctrl-C ends the command, not its pane.
    let (second, below) = id(&w.json(&["open", "--run", "echo up; sleep 300"]));
    assert!(w.at("#{pane_top}", &below).parse::<u32>().unwrap() > 0, "under the first");
    assert_eq!(w.at("#{pane_left}", &below), w.at("#{pane_left}", &pane));
    w.until("the command", || w.run(&["read", &second]).1.contains("up"));
    let refused = w.json(&["close", &second]);
    assert_eq!((refused["closed"].as_bool(), refused["why"].as_str()), (Some(false), Some("working")));
    let mut waiting = w.command(&["wait", &second]).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    assert!(started(&mut waiting));
    w.tmux(&["send-keys", "-t", &below, "C-c"]);
    let (_, line) = w.finish(waiting);
    let line: Value = serde_json::from_str(line.trim()).unwrap();
    assert_eq!((line["state"].as_str(), line["exit"].as_i64()), (Some("ended"), Some(130)), "{line}");

    // One the person closes is told as that.
    let (third, last) = id(&w.json(&["open", "--run", "sleep 300", "--below"]));
    assert_eq!(w.at("#{pane_left}", &last), "0", "under the caller");
    let waiting = w.command(&["wait", &third]).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    w.tmux(&["kill-pane", "-t", &last]);
    assert!(w.finish(waiting).1.contains("\"closed\""));

    // Only what it opened itself.
    for args in [&["close", "p0"][..], &["say", "p0", "hi"], &["wait", "p0"], &["wait", "p99"]] {
        assert_eq!(w.json(args)["why"], "not_yours", "{args:?}");
    }
    assert_eq!(w.json(&["close", "%0"])["why"], "no_such_pane");
    assert_eq!(w.run(&["close", &named, &second]).0, 0);
    assert_eq!(w.tmux(&["list-panes", "-a", "-F", "#{pane_id}"]), "%0");
    let nothing = w.json(&["wait"]);
    assert_eq!(nothing["why"], "nothing_to_wait_for");
    w.json(&["open"]);
    assert_eq!(w.records(), 1, "the closed panes' records are gone");

    let outside = w.command(&["open", "--run", "true"]).env_remove("TMUX_PANE").spawn().unwrap();
    assert!(w.finish(outside).1.contains("not_in_attache"));
    assert_eq!(w.run(&["fly"]).0, 2);
    assert_eq!(w.run(&["help"]).0, 0);
    w.never_named_tmux();
}

#[test]
fn agents_are_given_tasks_waited_for_read_and_answered() {
    let Some(w) = World::new("agents") else { return };
    let claude = w.claude();
    // Two at once: a prompt of several lines, from stdin, and one the shell
    // would have read.
    let (code, text) = w.run_with(&["open", "--agent", &claude, "--name", "One", "--prompt", "-"], "first line\nsecond `line` $HOME\n");
    let one: Value = serde_json::from_str(text.trim()).unwrap();
    assert_eq!((code, one["prompt"].as_str(), one["where"].as_str()), (0, Some("sent"), Some("beside")), "{one}");
    let two = w.json(&["open", "--agent", &claude, "--name", "Two", "--prompt", "be slow"]);
    let ((one, p1), (two, p2)) = (id(&one), id(&two));
    let height = |p: &str| w.at("#{pane_height}", p).parse::<i32>().unwrap();
    assert!((height(&p1) - height(&p2)).abs() <= 1, "{} and {}", height(&p1), height(&p2));
    assert_eq!(w.at("#{pane_active} #{pane_width}", &w.me), "1 100", "the caller keeps its half and the keyboard");

    let done = w.rows(&["wait"]);
    assert_eq!(done.iter().map(|r| r["state"].as_str().unwrap()).collect::<Vec<_>>(), ["finished", "finished"], "{done:?}");
    let (_, both) = w.run(&["read", &one, &two]);
    assert!(both.contains("Answer to [first line / second `line` $HOME]") && both.contains("Answer to [be slow]"), "{both}");

    // The answer to what was said last, not the one before.
    assert_eq!(w.json(&["say", &one, "now be slow too"])["sent"], true);
    let refused = w.json(&["close", &one]);
    assert_eq!(refused["why"], "working", "{refused}");
    assert_eq!(w.json(&["wait", &one])["state"], "finished");
    assert_eq!(w.run(&["read", &one]).1.trim(), "Answer to [now be slow too]");

    // `--first` returns with the other still at it.
    w.json(&["say", &one, "slow again, slow"]);
    let rows = w.rows(&["wait", &one, &two, "--first"]);
    assert_eq!((rows[0]["state"].as_str(), rows[1]["state"].as_str()), (Some("working"), Some("finished")), "{rows:?}");
    assert_eq!(w.json(&["wait", &one])["state"], "finished");

    assert_eq!(w.run(&["close", &one, &two]).0, 0);
    assert_eq!(w.tmux(&["list-panes", "-a", "-F", "#{pane_id}"]), "%0");
    w.never_named_tmux();
}

#[test]
fn what_is_the_persons_to_answer_is_left_to_them() {
    let Some(w) = World::new("asks") else { return };
    let claude = w.claude();
    let (one, p1) = id(&w.json(&["open", "--agent", &claude, "--name", "One", "--prompt", "hello"]));
    let (two, p2) = id(&w.json(&["open", "--agent", &claude]));
    assert_eq!(w.json(&["wait", &two])["state"], "idle");

    // A question goes to the person: told once, and never answered here.
    w.json(&["say", &two, "ask me"]);
    let asked = w.json(&["wait", &two]);
    assert_eq!(asked["state"], "needs_person", "{asked}");
    assert!(asked["asks"].as_str().unwrap().contains("make release"), "{asked}");
    let refused = w.json(&["say", &two, "go on"]);
    assert_eq!((refused["sent"].as_bool(), refused["why"].as_str()), (Some(false), Some("question")));
    let mut again = w.command(&["wait", &two]).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(3500));
    assert!(started(&mut again), "the same question is not told twice");
    w.tmux(&["send-keys", "-t", &p2, "1"]);
    assert!(w.finish(again).1.contains("\"finished\""));

    // What the person has typed there is not sent for them.
    w.tmux(&["send-keys", "-t", &p1, "-l", "my own words"]);
    w.until("the draft", || w.tmux(&["capture-pane", "-p", "-t", &p1]).contains("❯ my own words"));
    let refused = w.json(&["say", &one, "mine"]);
    assert_eq!((refused["sent"].as_bool(), refused["why"].as_str()), (Some(false), Some("draft")), "{refused}");
    assert!(w.tmux(&["capture-pane", "-p", "-t", &p1]).contains("❯ my own words\n"));

    // An agent that is only there to be looked at.
    let listed = w.rows(&["list"]);
    assert_eq!(listed.len(), 3);
    assert_eq!((listed[1]["name"].as_str(), listed[1]["state"].as_str()), (Some("One"), Some("finished")), "{listed:?}");
    // One that starts by asking the person something: the prompt is not
    // typed into that, and goes in once they have answered.
    let asking = w.json(&["open", "--agent", &format!("{claude} trust"), "--prompt", "go"]);
    assert_eq!((asking["opened"].as_bool(), asking["prompt"].as_str(), asking["why"].as_str()), (Some(true), Some("not_sent"), Some("question")), "{asking}");
    let (three, p3) = id(&asking);
    w.tmux(&["send-keys", "-t", &p3, "1"]);
    w.until("its input box", || w.tmux(&["capture-pane", "-p", "-t", &p3]).contains("❯ \n") || w.tmux(&["capture-pane", "-p", "-t", &p3]).contains("❯\n"));
    assert_eq!(w.json(&["wait", &three])["state"], "idle");
    assert_eq!(w.json(&["say", &three, "go"])["sent"], true);
    assert_eq!(w.json(&["wait", &three])["state"], "finished");
    w.run(&["close", &three]);
    let bare = w.json(&["open", "--agent", "codex", "--prompt", "x"]);
    assert_eq!(bare["why"], "not_supported");

    assert_eq!(w.run(&["close", &one, &two]).0, 0);
    assert_eq!(w.tmux(&["list-panes", "-a", "-F", "#{pane_id}"]), "%0");
    w.never_named_tmux();
}

#[test]
fn waiting_costs_nothing_while_nothing_happens() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let Some(w) = World::new("quiet") else { return };
    let (named, pane) = id(&w.json(&["open", "--agent", &w.claude(), "--prompt", "ask me"]));
    assert_eq!(w.json(&["wait", &named])["state"], "needs_person");
    let waiting = w.command(&["wait", &named]).spawn().unwrap();
    // The first looks: one, and one more once it listens.
    std::thread::sleep(Duration::from_secs(4));
    let before = w.tmux_calls();
    std::thread::sleep(Duration::from_secs(6));
    assert_eq!(w.tmux_calls(), before, "a quiet wait starts nothing");
    w.tmux(&["send-keys", "-t", &pane, "1"]);
    assert!(w.finish(waiting).1.contains("\"finished\""));
}

#[test]
fn three_opened_at_once_stand_in_one_column() {
    let Some(w) = World::new("three") else { return };
    let children: Vec<Child> = (0..3).map(|_| w.command(&["open", "--run", "sleep 300"]).spawn().unwrap()).collect();
    let opened: Vec<String> = children.into_iter().map(|c| w.finish(c).1).collect();
    assert!(opened.iter().all(|o| o.contains("\"where\":\"beside\"")), "{opened:?}");
    assert_eq!(w.rows(&["list"]).len(), 4, "every one of them is the caller's");
    let places = w.tmux(&["list-panes", "-t", "t", "-F", "#{pane_left} #{pane_width} #{pane_height}"]);
    assert_eq!(places, "0 100 50\n101 99 16\n101 99 16\n101 99 16");
}

#[test]
fn a_zoomed_or_narrow_window_is_left_to_the_person() {
    let Some(w) = World::new("room") else { return };
    // Zoomed: the pane opens behind, and the zoom stays, also when it goes.
    let (first, _) = id(&w.json(&["open", "--run", "sleep 300"]));
    w.tmux(&["resize-pane", "-Z", "-t", &w.me]);
    let (second, _) = id(&w.json(&["open", "--run", "sleep 300"]));
    assert_eq!(w.at("#{window_zoomed_flag} #{pane_active} #{window_panes}", &w.me), "1 1 3");
    assert_eq!(w.run(&["close", "--stop", &first, &second]).0, 0);
    assert_eq!(w.at("#{pane_active} #{window_panes}", &w.me), "1 1");

    // No room: a window of its own, in front of nobody, with the caller's
    // tags, or the rail would not list it beside the caller's.
    w.tmux(&["resize-window", "-t", "t", "-x", "60", "-y", "15"]);
    let window = w.at("#{window_id}", &w.me);
    fs::create_dir_all(w.home.join(".config/attache")).unwrap();
    fs::write(w.home.join(".config/attache/config.toml"), "[[tag]]\nid = \"dev\"\nname = \"Dev\"\ncolor = \"blue\"\n").unwrap();
    let tag = |args: &[&str]| {
        let mut c = w.command(&[]);
        let program = c.get_program().to_owned();
        let env: Vec<_> = c.get_envs().filter_map(|(k, v)| Some((k.to_owned(), v?.to_owned()))).collect();
        c = Command::new(program);
        String::from_utf8(c.args(args).env_clear().envs(env).output().unwrap().stdout).unwrap()
    };
    assert!(tag(&["tag", "window", &window, "dev"]).contains("\"set\":true"));
    let opened = w.json(&["open", "--run", "sleep 300"]);
    assert_eq!(opened["where"], "window", "{opened}");
    let (named, pane) = id(&opened);
    assert_ne!(w.at("#{window_id}", &pane), window);
    assert_eq!(w.at("#{window_active}", &w.me), "1");
    let cards: Value = serde_json::from_str(tag(&["cards"]).trim()).unwrap();
    let tags = cards["panes"].as_array().unwrap().iter().find(|p| p["pane"] == pane.as_str()).map(|p| p["tags"].clone());
    assert_eq!(tags, Some(serde_json::json!(["dev"])), "{cards}");

    // There is an end to how many.
    for _ in 0..11 {
        assert_eq!(w.json(&["open", "--run", "sleep 300", "--window"])["opened"], true);
    }
    assert_eq!(w.json(&["open", "--run", "sleep 300", "--window"])["why"], "too_many");
    assert_eq!(w.run(&["close", "--stop", &named]).0, 0);
    assert_eq!(w.json(&["open", "--run", "sleep 300", "--window"])["opened"], true);
    w.never_named_tmux();
}
