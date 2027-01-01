//! `attache-host pane …`: panes an agent opens beside its own, to run a
//! command or another agent in where the person can see it, and what it
//! needs to use them without a mouse: open, list, say, wait, read, close.
//!
//! **The agent is never told there is a tmux under this.** The owner's rule
//! (2026-12-31): an agent knows `attache-host pane` and nothing below it. So
//! a pane is `p42` here and never `%42`, no answer and no refusal names tmux
//! or passes its words on, and what an agent needs is a verb here rather
//! than a tmux command in the guide. The guide is the skill
//! (`skill/SKILL.md`, put in the agents' folders by `setup`), and `pane
//! help` prints the same text.
//!
//! Unlike the rest of this program, whose callers are clients, the caller
//! here writes a shell command by hand: text is taken as it is or from
//! stdin (`-`), not base64, and `read` prints text, not JSON.
//!
//! Every pane opened here has a record in `<state>/panes/`, which says who
//! opened it. `say` and `close` work only on the caller's own: a message
//! typed into somebody else's conversation, or a pane closed under the
//! person, cannot be taken back. A record is only good for as long as its
//! tmux server lives, since a pane id means nothing on the next one.
//!
//! What is not here on purpose: answering another agent's permission
//! question. That question is for the person, and an agent that could
//! answer it would be granting itself what it was refused.

use crate::agents::{self, agy_state, discover, tidy_name, tmux_literal, Agent, State};
use crate::fsutil::{write_atomic, Lock};
use crate::host::{process_argv, Host, Pane, Process, RealHost};
use crate::projects::{default_shell, new_id, shell_words};
use crate::screen::{self, Reading};
use crate::split::{fresh_command, in_shell};
use crate::{follow, input, paths, restore, skill, tmux};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

/// The narrowest and lowest a pane is split to. The TUI draws a chat page
/// from 30 by 8 on, and Claude's own input box needs a little more to be
/// read; under this the new pane gets a window of its own.
const MIN_WIDTH: usize = 40;
const MIN_HEIGHT: usize = 10;
/// How many panes opened here may be there at once, whoever opened them. An
/// agent opened here can open panes too, and nothing else would stop agents
/// opening agents.
const MOST: usize = 12;
/// How long a new agent may take to show its input box.
const READY: Duration = Duration::from_secs(60);
/// A turn counts as over once it has looked over twice, this far apart: agy
/// writes its transcript up to a second after its screen goes idle, and the
/// answer has to be there to read when `wait` returns.
const SETTLE: Duration = Duration::from_millis(1500);
/// An agent idle this long after it was spoken to, with no answer, is not
/// going to give one: the turn was stopped, or the message never arrived.
const NO_ANSWER: u64 = 30;
/// Looks are at least this far apart while something keeps happening.
const LOOK_GAP: Duration = Duration::from_secs(1);
/// And at most this far when nothing is heard at all.
const SAFETY_NET: Duration = Duration::from_secs(60);

pub fn run(args: &[String]) -> i32 {
    let (verb, rest) = match args.split_first() {
        Some((v, r)) => (v.as_str(), r),
        None => ("help", &[][..]),
    };
    if rest.iter().any(|a| a == "--help" || a == "-h") {
        return help();
    }
    match verb {
        "open" => open(rest),
        "list" => list(rest),
        "say" => say(rest),
        "wait" => wait(rest),
        "read" => read(rest),
        "close" => close(rest),
        "job" => job(rest),
        "help" | "--help" | "-h" => help(),
        _ => usage(&format!("there is no `pane {verb}`")),
    }
}

fn help() -> i32 {
    print!("{}", skill::guide());
    0
}

const USAGE: &str = "\
attache-host pane open [--agent [<agent>] | --run <command>] [--prompt <text|->] [--name <name>] [--below | --window] [--folder <folder>]
attache-host pane list [--all]
attache-host pane say <pane> <text|->
attache-host pane wait [<pane>...] [--first] [--minutes <n>]
attache-host pane read <pane>... [--screen] [--lines <n>]
attache-host pane close <pane>... [--stop]
attache-host pane help";

fn usage(why: &str) -> i32 {
    eprintln!("attache-host pane: {why}\n\n{USAGE}");
    2
}

fn refuse(what: &str, why: &str, detail: &str) -> i32 {
    println!("{}", json!({ what: false, "why": why, "detail": detail }));
    1
}

const NOT_HERE: &str = "this agent is not running in a pane Attaché shows, so there is nothing to open a pane beside";

// ---------------------------------------------------------------- records

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Record {
    id: String,
    /// `<start_time>-<pid>` of the tmux server, as `Pane::server`.
    server: String,
    /// `%42`; empty until the pane is there.
    pane: String,
    opener: String,
    /// `agent`, `command` or `shell`.
    kind: String,
    /// The agent's command line, or the command.
    running: String,
    folder: String,
    opened_at: u64,
    /// When it was last spoken to, and when its latest turn had ended by
    /// then: a turn that ended since is the answer.
    said_at: Option<u64>,
    turn_before: Option<u64>,
    exit: Option<i32>,
    /// The question `wait` has already told the caller about, so the next
    /// `wait` waits for its answer instead of returning at once.
    told: Option<String>,
}

fn folder() -> PathBuf {
    paths::state_dir().join("panes")
}

fn record_path(id: &str) -> PathBuf {
    folder().join(format!("{id}.json"))
}

fn lock() -> Result<Lock, &'static str> {
    // A command line may hold something private.
    let new = !folder().exists();
    let lock = Lock::acquire(&folder().join("lock"), Duration::from_secs(10)).ok().flatten().ok_or("busy")?;
    if new {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(folder(), fs::Permissions::from_mode(0o700));
    }
    Ok(lock)
}

fn load(id: &str) -> Option<Record> {
    serde_json::from_slice(&fs::read(record_path(id)).ok()?).ok()
}

/// The caller holds the lock.
fn store(r: &Record) -> bool {
    serde_json::to_vec(r).is_ok_and(|b| write_atomic(&record_path(&r.id), &b).is_ok())
}

fn update(id: &str, change: impl FnOnce(&mut Record)) -> bool {
    let Ok(_lock) = lock() else { return false };
    let Some(mut r) = load(id) else { return false };
    let had = r.clone();
    change(&mut r);
    r == had || store(&r)
}

fn records() -> Vec<Record> {
    let mut all: Vec<Record> = fs::read_dir(folder())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_suffix(".json").map(str::to_owned))
        .filter_map(|id| load(&id))
        .collect();
    all.sort_by_key(|r| (r.opened_at, r.pane[1.min(r.pane.len())..].parse::<u64>().unwrap_or(0)));
    all
}

/// Takes away the records of panes that are gone. A record of another
/// server stays while that server lives (`tmux -L work` is one of its own).
/// The caller holds the lock.
fn tidy(panes: &[Pane]) {
    let Some(server) = panes.first().map(|p| p.server.as_str()) else { return };
    for r in records() {
        let gone = if r.server == server {
            // A pane being opened right now has no id yet.
            !r.pane.is_empty() && !panes.iter().any(|p| p.id == r.pane)
        } else {
            let pid = r.server.rsplit('-').next().and_then(|p| p.parse::<u32>().ok());
            pid.is_none_or(|p| !RealHost.alive(p))
        };
        if gone {
            let _ = fs::remove_file(record_path(&r.id));
        }
    }
}

// ------------------------------------------------------------------ panes

/// `%42` as an agent is told it: `p42`.
fn handle(pane: &str) -> String {
    format!("p{}", pane.trim_start_matches('%'))
}

fn pane_of(handle: &str) -> Option<String> {
    let n = handle.strip_prefix('p')?;
    (!n.is_empty() && n.chars().all(|c| c.is_ascii_digit())).then(|| format!("%{n}"))
}

/// The pane this was run from. The environment carries it into everything
/// an agent starts.
fn me(panes: &[Pane]) -> Option<Pane> {
    let id = std::env::var("TMUX_PANE").ok().filter(|p| screen::is_pane(p))?;
    panes.iter().find(|p| p.id == id).cloned()
}

fn mine(me: &Pane) -> Vec<Record> {
    records().into_iter().filter(|r| r.server == me.server && r.opener == me.id && !r.pane.is_empty()).collect()
}

/// The real host with the pane list and the process table read once, for
/// looking at several panes in one go.
struct Once {
    panes: Vec<Pane>,
    processes: Vec<Process>,
}

impl Once {
    fn read() -> Once {
        Once { panes: RealHost.panes(), processes: RealHost.processes() }
    }

    fn agent(&self, pane: &str) -> Option<Agent> {
        discover(self, Some(pane)).into_iter().next()
    }
}

impl Host for Once {
    fn panes(&self) -> Vec<Pane> {
        self.panes.clone()
    }
    fn processes(&self) -> Vec<Process> {
        self.processes.clone()
    }
    fn screen(&self, pane: &str) -> Vec<String> {
        RealHost.screen(pane)
    }
    fn open_files(&self, pids: &[u32]) -> Vec<(u32, String)> {
        RealHost.open_files(pids)
    }
    fn alive(&self, pid: u32) -> bool {
        RealHost.alive(pid)
    }
}

/// Where a pane is in its window.
#[derive(Clone, Debug, PartialEq)]
struct Place {
    pane: String,
    left: usize,
    top: usize,
    width: usize,
    height: usize,
    active: bool,
    zoomed: bool,
}

fn places(window: &str) -> Vec<Place> {
    let format = "#{pane_id}\t#{pane_left}\t#{pane_top}\t#{pane_width}\t#{pane_height}\t#{pane_active}\t#{window_zoomed_flag}";
    tmux::lines(&["list-panes", "-t", window, "-F", format])
        .iter()
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            let n = |i: usize| f.get(i)?.parse::<usize>().ok();
            Some(Place {
                pane: f.first()?.to_string(),
                left: n(1)?,
                top: n(2)?,
                width: n(3)?,
                height: n(4)?,
                active: n(5)? == 1,
                zoomed: n(6)? == 1,
            })
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Asked {
    Anywhere,
    Below,
    Window,
}

#[derive(Clone, Debug, PartialEq)]
enum Spot {
    Beside(String),
    Below(String),
    Window,
}

/// Where the new pane goes: beside the caller, and the ones after it under
/// the first, so the caller keeps its half of the window however many it
/// opens. Where there is no room for a pane that can be read, a window of
/// its own.
fn spot(asked: Asked, me: &str, helpers: &[String], places: &[Place]) -> Spot {
    let find = |p: &str| places.iter().find(|x| x.pane == p);
    let Some(own) = find(me) else { return Spot::Window };
    let halves = |total: usize, least: usize| total > 2 * least;
    if asked == Asked::Window {
        return Spot::Window;
    }
    if asked == Asked::Below {
        return if halves(own.height, MIN_HEIGHT) { Spot::Below(me.to_owned()) } else { Spot::Window };
    }
    let column = column(helpers, places);
    if let Some(last) = column.last() {
        let total: usize = column.iter().map(|p| p.height).sum::<usize>() + column.len() - 1;
        let n = column.len() + 1;
        return if (total + 1 - n) / n >= MIN_HEIGHT { Spot::Below(last.pane.clone()) } else { Spot::Window };
    }
    if halves(own.width, MIN_WIDTH) {
        Spot::Beside(me.to_owned())
    } else if halves(own.height, MIN_HEIGHT) {
        Spot::Below(me.to_owned())
    } else {
        Spot::Window
    }
}

/// The caller's panes that stand in one column with its latest, top first,
/// when nothing else is in that column.
fn column<'a>(helpers: &[String], places: &'a [Place]) -> Vec<&'a Place> {
    let Some(last) = helpers.iter().rev().find_map(|h| places.iter().find(|p| p.pane == *h)) else { return Vec::new() };
    let mut all: Vec<&Place> = places.iter().filter(|p| p.left < last.left + last.width && last.left < p.left + p.width).collect();
    all.sort_by_key(|p| p.top);
    let ours = all.iter().all(|p| p.left == last.left && p.width == last.width && helpers.contains(&p.pane));
    if ours { all } else { Vec::new() }
}

/// Gives the caller's panes in one column the same height. Left alone while
/// the window is zoomed: resizing a pane would end the person's zoom.
fn even(me: &Pane) {
    let places = places(&me.window_id);
    if places.iter().any(|p| p.zoomed) {
        return;
    }
    let helpers: Vec<String> = mine(me).into_iter().map(|r| r.pane).collect();
    let column = column(&helpers, &places);
    if column.len() < 2 {
        return;
    }
    let each = (column.iter().map(|p| p.height).sum::<usize>() / column.len()).to_string();
    for p in &column[..column.len() - 1] {
        tmux::run(&["resize-pane", "-t", &p.pane, "-y", &each]);
    }
}

// ------------------------------------------------------------------- open

/// What stands after `flag`, taken out of `args` with it.
fn take_value(args: &mut Vec<String>, flag: &str) -> Result<Option<String>, String> {
    let Some(at) = args.iter().position(|a| a == flag) else { return Ok(None) };
    if at + 1 >= args.len() {
        return Err(format!("{flag} needs a value"));
    }
    args.remove(at);
    Ok(Some(args.remove(at)))
}

fn take_flag(args: &mut Vec<String>, flag: &str) -> bool {
    let at = args.iter().position(|a| a == flag);
    at.map(|i| args.remove(i)).is_some()
}

/// The text itself, or all of stdin for `-`: a message of several lines
/// goes through a heredoc without the caller's shell reading any of it.
fn text_or_stdin(text: String) -> Result<String, String> {
    if text != "-" {
        return Ok(text);
    }
    let mut all = String::new();
    std::io::stdin().read_to_string(&mut all).map_err(|e| format!("the text on stdin could not be read: {e}"))?;
    Ok(all)
}

struct Opening {
    /// `Some(None)`: the caller's own agent.
    agent: Option<Option<String>>,
    command: Option<String>,
    prompt: Option<String>,
    name: Option<String>,
    folder: Option<String>,
    asked: Asked,
}

fn parse_open(args: &[String]) -> Result<Opening, String> {
    let mut args = args.to_vec();
    // Values first, so a prompt that reads `--window` is a prompt.
    let prompt = take_value(&mut args, "--prompt")?;
    let command = take_value(&mut args, "--run")?;
    let name = take_value(&mut args, "--name")?;
    let folder = take_value(&mut args, "--folder")?;
    let agent = match args.iter().position(|a| a == "--agent") {
        None => None,
        Some(at) => {
            args.remove(at);
            let named = args.get(at).is_some_and(|a| !a.starts_with("--"));
            Some(named.then(|| args.remove(at)))
        }
    };
    let below = take_flag(&mut args, "--below");
    let window = take_flag(&mut args, "--window");
    // Where a pane goes by itself; taken so that saying it is no mistake.
    let beside = take_flag(&mut args, "--beside");
    if let Some(left) = args.first() {
        return Err(format!("`{left}` is not something `open` takes"));
    }
    if [below, window, beside].iter().filter(|b| **b).count() > 1 {
        return Err("--below, --beside and --window exclude each other".into());
    }
    if agent.is_some() && command.is_some() {
        return Err("--agent and --run exclude each other".into());
    }
    if prompt.is_some() && agent.is_none() {
        return Err("--prompt goes with --agent".into());
    }
    if command.as_ref().is_some_and(|c| c.trim().is_empty()) {
        return Err("--run needs a command".into());
    }
    let prompt = prompt.map(text_or_stdin).transpose()?;
    if prompt.as_ref().is_some_and(|p| p.trim().is_empty()) {
        return Err("the prompt is empty".into());
    }
    let asked = if window { Asked::Window } else if below { Asked::Below } else { Asked::Anywhere };
    Ok(Opening { agent, command, prompt, name, folder, asked })
}

/// The command line of the agent asked for: the caller's own, started the
/// way it was, when none is named or its own is; else what was written,
/// which has to start one whose screen can be read here, or its prompt
/// could not be handed over nor its answer waited for.
fn agent_line(asked: Option<&str>, me: &Pane) -> Result<(&'static str, String), (&'static str, String)> {
    const KNOWN: [&str; 2] = ["claude", "agy"];
    let own = || {
        discover(&RealHost, Some(&me.id)).into_iter().next().map(|a| {
            let argv = a.pid.and_then(process_argv).unwrap_or_default();
            (a.kind, shell_words(&fresh_command(a.kind, &argv)))
        })
    };
    let no = |what: &str| {
        Err(("not_supported", format!("{what} cannot be given a prompt or waited for here; name claude or agy, or open it with --run")))
    };
    match asked.map(str::trim) {
        None | Some("") => match own() {
            Some((kind, line)) if KNOWN.contains(&kind) => Ok((kind, line)),
            Some((kind, _)) => no(agents::label(kind)),
            None => Err(("no_agent", "no agent was found in this pane to open another of; name one: --agent claude".into())),
        },
        Some(line) => {
            let Some(kind) = agents::command_line_agent(line).filter(|k| KNOWN.contains(k)) else { return no(line) };
            if line == kind {
                if let Some((_, same)) = own().filter(|(k, _)| *k == kind) {
                    return Ok((kind, same));
                }
            }
            Ok((kind, line.to_owned()))
        }
    }
}

fn open(args: &[String]) -> i32 {
    let o = match parse_open(args) {
        Ok(o) => o,
        Err(why) => return usage(&why),
    };
    let panes = RealHost.panes();
    let Some(me) = me(&panes) else { return refuse("opened", "not_in_attache", NOT_HERE) };
    let dir = match o.folder {
        Some(f) => PathBuf::from(f),
        None => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(&me.path)),
    };
    let Ok(dir) = fs::canonicalize(&dir).and_then(|d| if d.is_dir() { Ok(d) } else { Err(std::io::ErrorKind::NotFound.into()) }) else {
        return refuse("opened", "no_folder", &format!("the folder is not there: {}", dir.display()));
    };
    let (kind, agent, running) = match (&o.agent, &o.command) {
        (Some(asked), _) => match agent_line(asked.as_deref(), &me) {
            Ok((agent, line)) => ("agent", Some(agent), line),
            Err((why, detail)) => return refuse("opened", why, &detail),
        },
        (None, Some(command)) => ("command", None, command.clone()),
        (None, None) => ("shell", None, String::new()),
    };
    let record = Record {
        id: new_id(),
        server: me.server.clone(),
        opener: me.id.clone(),
        kind: kind.into(),
        running: running.clone(),
        folder: dir.to_string_lossy().into_owned(),
        opened_at: agents::now(),
        ..Record::default()
    };
    let (pane, at) = match place(&record, &me, o.asked) {
        Ok(made) => made,
        Err((why, detail)) => return refuse("opened", why, detail),
    };
    if let Some(name) = o.name.map(|n| tidy_name(&n)).filter(|n| !n.is_empty()) {
        let _ = agents::name_pane(&pane, &name);
    }
    let mut answer = json!({ "opened": true, "pane": handle(&pane), "where": at });
    if !running.is_empty() {
        answer["running"] = json!(running);
    }
    let mut code = 0;
    if let (Some(prompt), Some(agent)) = (&o.prompt, agent) {
        let sent = ready(&pane, agent).and_then(|_| deliver(&record.id, &pane, prompt));
        match sent {
            Ok(said) => answer["prompt"] = json!(said),
            Err(why) => {
                answer["prompt"] = json!("not_sent");
                answer["why"] = json!(why);
                answer["detail"] = json!(detail_of(why));
                code = 1;
            }
        }
    }
    println!("{answer}");
    code
}

/// Makes the pane and its record; the pane and where it went. Under the
/// lock from the first look at the window to the record's pane: two opened
/// at once would otherwise both be put beside the caller.
fn place(record: &Record, me: &Pane, asked: Asked) -> Result<(String, &'static str), (&'static str, &'static str)> {
    const FAILED: (&str, &str) = ("failed", "the pane could not be opened");
    let _lock = lock().map_err(|_| ("busy", "another pane is being opened; try again"))?;
    // Read holding the lock: by a list from before it, a pane another `open`
    // has made since is gone, and its record would go with it (three opened
    // at once lost two, 2026-12-31).
    tidy(&RealHost.panes());
    if records().iter().filter(|r| r.server == me.server).count() >= MOST {
        return Err(("too_many", "twelve panes opened by agents are there already; close the ones that are done first"));
    }
    let window = places(&me.window_id);
    let helpers: Vec<String> = mine(me).into_iter().map(|r| r.pane).collect();
    let spot = spot(asked, &me.id, &helpers, &window);
    // `-d`: the keyboard stays where the person has it.
    let mut args: Vec<String> = match &spot {
        Spot::Beside(p) => vec!["split-window".into(), "-d".into(), "-h".into(), "-t".into(), p.clone()],
        Spot::Below(p) => vec!["split-window".into(), "-d".into(), "-v".into(), "-t".into(), p.clone()],
        Spot::Window => vec!["new-window".into(), "-d".into(), "-t".into(), format!("{}:", session_of(me).ok_or(FAILED)?)],
    };
    // A window the person has zoomed stays zoomed (measured on next-3.9:
    // with -d and -Z the pane in front stays in front).
    if spot != Spot::Window && window.iter().any(|p| p.zoomed) {
        args.push("-Z".into());
    }
    args.extend(["-P", "-F", "#{pane_id}\t#{window_id}", "-c"].map(String::from));
    args.push(tmux_literal(&record.folder));
    match record.kind.as_str() {
        "agent" => {
            args.push("--".into());
            args.extend(in_shell(&record.running));
        }
        "command" => {
            let Ok(exe) = std::env::current_exe() else { return Err(FAILED) };
            args.push("--".into());
            args.extend([exe.to_string_lossy().into_owned(), "pane".into(), "job".into(), record.id.clone()]);
        }
        _ => {}
    }
    // Before the pane, whose `job` reads its command from it.
    if !store(record) {
        return Err(("failed", "the pane's record could not be written"));
    }
    let out = tmux::command().args(&args).stderr(Stdio::null()).output();
    let made = out.ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
    let Some((pane, new_window)) = made.as_deref().and_then(|m| m.split_once('\t')) else {
        let _ = fs::remove_file(record_path(&record.id));
        return Err(FAILED);
    };
    store(&Record { pane: pane.to_owned(), ..record.clone() });
    if spot == Spot::Window {
        // The rail lists the windows of the tags being looked at: without
        // the caller's tags the new one would open out of sight.
        let tags: Vec<String> = me.tags.split(',').filter(|t| !t.is_empty()).map(str::to_owned).collect();
        if !tags.is_empty() {
            let _ = restore::set_window_tags(new_window, &tags);
        }
    } else {
        even(me);
    }
    let at = match spot {
        Spot::Beside(_) => "beside",
        Spot::Below(p) if p == me.id => "below",
        Spot::Below(_) => "beside",
        Spot::Window => "window",
    };
    Ok((pane.to_owned(), at))
}

fn session_of(pane: &Pane) -> Option<String> {
    tmux::lines(&["display-message", "-p", "-t", &pane.id, "#{session_id}"]).into_iter().next().filter(|s| s.starts_with('$'))
}

/// `pane job <id>`: what runs in a command's pane. It runs the command in
/// the person's own shell, writes down how it ended, and leaves a shell.
///
/// Not a line of shell around the command, as an agent's pane has: a Ctrl-C
/// typed at the command ends that shell with it, and the pane is gone with
/// everything the command had printed (measured on zsh 5.9).
fn job(args: &[String]) -> i32 {
    let Some(record) = args.first().filter(|id| crate::fsutil::safe_id(id)).and_then(|id| load(id)) else {
        return usage("there is no such job");
    };
    extern "C" fn nothing(_: libc::c_int) {}
    // SAFETY: a handler that does nothing. Caught and not ignored, because
    // an ignored signal would stay ignored in the command itself.
    unsafe {
        libc::signal(libc::SIGINT, nothing as *const () as libc::sighandler_t);
        libc::signal(libc::SIGQUIT, nothing as *const () as libc::sighandler_t);
    }
    let shell = default_shell();
    let status = std::process::Command::new(&shell).args(["-l", "-i", "-c", &record.running]).status();
    let exit = match &status {
        Ok(s) => {
            use std::os::unix::process::ExitStatusExt;
            s.code().unwrap_or_else(|| 128 + s.signal().unwrap_or(0))
        }
        Err(_) => 127,
    };
    // An interactive shell takes the terminal for itself and may leave it
    // with a process group that is gone; the next shell would stop at once.
    // SAFETY: plain calls on this process's own terminal.
    unsafe {
        libc::signal(libc::SIGTTOU, libc::SIG_IGN);
        libc::tcsetpgrp(0, libc::getpgrp());
        libc::signal(libc::SIGTTOU, libc::SIG_DFL);
    }
    println!("\n── ended, exit {exit} ──");
    let _ = std::io::stdout().flush();
    update(&record.id, |r| r.exit = Some(exit));
    use std::os::unix::process::CommandExt;
    let failed = std::process::Command::new(&shell).arg("-l").exec();
    eprintln!("{shell}: {failed}");
    1
}

// -------------------------------------------------------------------- say

/// Whether a message can go into the agent's box now. Never over what the
/// person has typed there: it would be sent along with it.
fn can_take(pane: &str, kind: &str) -> Result<(), &'static str> {
    if kind == "claude" {
        input::text_allowed(&Reading::from_lines(&screen::capture(pane)))?;
        return if screen::claude_box_is_empty(&screen::capture_styled(pane)) { Ok(()) } else { Err("draft") };
    }
    if agy_state(&RealHost.screen(pane)) == State::NeedsYou {
        return Err("question");
    }
    match screen::agy_box_is_empty(&screen::capture_styled(pane)) {
        Some(true) => Ok(()),
        Some(false) => Err("draft"),
        None => Err("no_prompt"),
    }
}

pub(crate) fn detail_of(why: &str) -> &'static str {
    match why {
        "question" => "it is asking the person something first; tell them, and `say` it again once they have answered",
        "panel" => "it has a dialog open that the person has to close; tell them, and `say` it again after that",
        "draft" => "the person has text of their own in its input box; it was left alone",
        "no_prompt" | "not_ready" => "its input box did not appear; look at it with `read --screen`",
        "no_agent" => "no agent is running there any more",
        "enter_withheld" => "the text is in its input box but was not sent, because something came up over the box; `say` the same text again",
        "busy" => "something else is being typed there; try again",
        _ => "it could not be sent",
    }
}

/// Waits until a new agent shows its input box. A dialog it opens with (a
/// folder it does not trust yet) is the person's to answer, so one that
/// stays is a reason to stop waiting.
pub(crate) fn ready(pane: &str, kind: &str) -> Result<(), &'static str> {
    let until = Instant::now() + READY;
    let mut asking: Option<Instant> = None;
    let mut ear = Ears::new();
    let mut tty = Vec::new();
    loop {
        let host = Once::read();
        let here = host.panes.iter().find(|p| p.id == pane).ok_or("no_agent")?;
        if tty.is_empty() && here.tty.starts_with("/dev/") {
            tty.push(PathBuf::from(&here.tty));
        }
        let why = match host.agent(pane) {
            Some(_) => match can_take(pane, kind) {
                Ok(()) => return Ok(()),
                Err(why) => why,
            },
            None => "not_ready",
        };
        if matches!(why, "question" | "panel") {
            if asking.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(4) {
                return Err(why);
            }
        } else {
            asking = None;
        }
        if Instant::now() > until {
            return Err(if why == "draft" { "draft" } else { "not_ready" });
        }
        // It draws while it starts, and each drawing is heard.
        ear.wait(&tty, &[], Duration::from_secs(1), Duration::from_millis(250));
    }
}

/// Sends the message and sees it taken: `sent`, or `unconfirmed` when the
/// agent showed no sign of it.
fn deliver(id: &str, pane: &str, text: &str) -> Result<&'static str, &'static str> {
    let before = Once::read().agent(pane).and_then(|a| a.turn_ended);
    let said_at = agents::now();
    hand_over(pane, text, || {
        update(id, |r| {
            r.said_at = Some(said_at);
            r.turn_before = before;
            r.told = None;
        });
    })
}

/// The same without a record, for a message no agent here sent (`ask`).
/// `once_typed` runs when it is in, before the agent is seen to take it.
pub(crate) fn hand_over(pane: &str, text: &str, once_typed: impl FnOnce()) -> Result<&'static str, &'static str> {
    let before = Once::read().agent(pane).and_then(|a| a.turn_ended);
    input::send_message(pane, text.trim_end())?;
    once_typed();
    let until = Instant::now() + Duration::from_secs(8);
    while Instant::now() < until {
        match Once::read().agent(pane) {
            Some(a) if !matches!(a.state, State::Idle | State::Done) || a.turn_ended != before => return Ok("sent"),
            None => return Err("no_agent"),
            _ => thread::sleep(Duration::from_millis(400)),
        }
    }
    Ok("unconfirmed")
}

/// The caller's own record of the pane it names.
fn own<'a>(records: &'a [Record], named: &str) -> Result<&'a Record, (&'static str, String)> {
    let Some(pane) = pane_of(named) else {
        return Err(("no_such_pane", format!("`{named}` is not a pane; they are written p42, as `open` and `list` print them")));
    };
    records.iter().find(|r| r.pane == pane).ok_or_else(|| ("not_yours", format!("{named} is not a pane you opened")))
}

fn say(args: &[String]) -> i32 {
    let [named, text] = args else {
        return usage("say takes a pane and a text (or - for stdin)");
    };
    let text = match text_or_stdin(text.clone()) {
        Ok(t) if !t.trim().is_empty() => t,
        Ok(_) => return usage("the text is empty"),
        Err(why) => return usage(&why),
    };
    let host = Once::read();
    let Some(me) = me(&host.panes) else { return refuse("sent", "not_in_attache", NOT_HERE) };
    let records = mine(&me);
    let record = match own(&records, named) {
        Ok(r) => r,
        Err((why, detail)) => return refuse("sent", why, &detail),
    };
    let Some(agent) = host.agent(&record.pane) else {
        return refuse("sent", "no_agent", detail_of("no_agent"));
    };
    match can_take(&record.pane, agent.kind).and_then(|_| deliver(&record.id, &record.pane, &text)) {
        Ok("sent") => println!("{}", json!({ "sent": true, "pane": named })),
        Ok(_) => println!("{}", json!({ "sent": true, "pane": named, "confirmed": false })),
        Err(why) => return refuse("sent", why, detail_of(why)),
    }
    0
}

// ------------------------------------------------------------------- look

/// What a pane is doing, in the words the agent is told.
struct Look {
    /// `working`; `needs_person`; `finished`: it has answered; `stopped`:
    /// its turn ended without an answer; `idle`: never spoken to; `ended`:
    /// the command is over; `quit`: the agent's program is; `closed`; `open`
    /// for a plain shell.
    state: &'static str,
    exit: Option<i32>,
    asks: Option<String>,
    agent: Option<Agent>,
}

fn look(r: &Record, host: &Once) -> Look {
    let plain = |state| Look { state, exit: None, asks: None, agent: None };
    if !host.panes.iter().any(|p| p.id == r.pane) {
        return plain("closed");
    }
    match r.kind.as_str() {
        "command" => return Look { exit: r.exit, ..plain(if r.exit.is_some() { "ended" } else { "working" }) },
        "agent" => {}
        _ => return plain("open"),
    }
    let now = agents::now();
    let Some(agent) = host.agent(&r.pane) else {
        // Its shell is still reading its startup files.
        let starting = now.saturating_sub(r.opened_at) < READY.as_secs();
        return plain(if starting && r.said_at.is_none() { "working" } else { "quit" });
    };
    let state = match agent.state {
        State::Working | State::Unknown => "working",
        State::NeedsYou => "needs_person",
        State::Idle | State::Done => after(r.said_at, r.turn_before, agent.turn_ended, now),
    };
    let asks = (state == "needs_person").then(|| question(&agent)).flatten();
    Look { state, exit: None, asks, agent: Some(agent) }
}

/// What an agent with nothing to do means, by when it was spoken to and
/// when its last turn ended.
fn after(said_at: Option<u64>, turn_before: Option<u64>, turn_ended: Option<u64>, now: u64) -> &'static str {
    let Some(said) = said_at else { return "idle" };
    if turn_ended.is_some_and(|t| t >= said) && turn_ended != turn_before {
        "finished"
    } else if now.saturating_sub(said) >= NO_ANSWER {
        "stopped"
    } else {
        // Spoken to a moment ago: it has not begun yet.
        "working"
    }
}

/// What the agent is asking the person, where its screen says.
fn question(agent: &Agent) -> Option<String> {
    if agent.kind != "claude" {
        return None;
    }
    let read = Reading::from_lines(&screen::capture(&agent.pane.id));
    if let Some(a) = read.approval {
        let subject = a.subject.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
        return Some(format!("{subject} — {}", a.question));
    }
    read.question.map(|q| q.text)
}

/// Kernel notifications where there are any; elsewhere, a look every now
/// and then, as `agents --watch` does there.
struct Ears {
    #[cfg(target_os = "macos")]
    ear: Option<crate::watch::Ear>,
}

impl Ears {
    fn new() -> Ears {
        Ears {
            #[cfg(target_os = "macos")]
            ear: crate::watch::Ear::new(),
        }
    }

    /// Returns when one of these changed, or after `most`, and never before
    /// `least`: a program that keeps writing is not looked at each time.
    fn wait(&mut self, files: &[PathBuf], pids: &[u32], most: Duration, least: Duration) {
        let began = Instant::now();
        #[cfg(target_os = "macos")]
        if let Some(ear) = self.ear.as_mut() {
            if ear.listen(files, pids) {
                // What was read before listening began may be old already.
                thread::sleep(least.min(most));
                return;
            }
            ear.hear(most);
            thread::sleep(least.min(most).saturating_sub(began.elapsed()));
            return;
        }
        let _ = (files, pids);
        thread::sleep(most.min(Duration::from_millis(1500)).max(least).saturating_sub(began.elapsed()));
    }
}

/// Everything that is heard when what `look` read about this pane changes.
fn sources(r: &Record, seen: &Look, host: &Once, files: &mut Vec<PathBuf>, pids: &mut Vec<u32>) {
    let Some(pane) = host.panes.iter().find(|p| p.id == r.pane) else { return };
    pids.push(pane.pid);
    let Some(agent) = &seen.agent else {
        if r.kind == "agent" {
            files.push(PathBuf::from(&pane.tty));
        }
        return;
    };
    pids.extend(agent.pid);
    if agent.kind == "claude" {
        let sessions = paths::claude_dir().join("sessions");
        files.extend(agent.pid.map(|p| sessions.join(format!("{p}.json"))));
        files.push(sessions);
    } else {
        // agy says what it is doing only on its screen.
        files.push(PathBuf::from(&pane.tty));
    }
    if seen.state != "working" || agent.kind != "claude" {
        files.extend(agent.transcript.as_ref().map(PathBuf::from));
    }
}

// ------------------------------------------------------------------- wait

fn wait(args: &[String]) -> i32 {
    let mut args = args.to_vec();
    let minutes = match take_value(&mut args, "--minutes").and_then(|m| {
        m.map(|m| m.parse::<f64>().ok().filter(|n| *n >= 0.0 && n.is_finite()).ok_or(format!("--minutes takes a number, not `{m}`"))).transpose()
    }) {
        Ok(m) => m,
        Err(why) => return usage(&why),
    };
    let first = take_flag(&mut args, "--first");
    if let Some(flag) = args.iter().find(|a| a.starts_with('-')) {
        return usage(&format!("`{flag}` is not something `wait` takes"));
    }
    let mut host = Once::read();
    let Some(me) = me(&host.panes) else { return refuse("waited", "not_in_attache", NOT_HERE) };
    let all = mine(&me);
    let mut ids: Vec<String> = Vec::new();
    if args.is_empty() {
        // One the person closed meanwhile is over and done with; named, it
        // would still be told as `closed`.
        let there = |r: &&Record| r.kind != "shell" && host.panes.iter().any(|p| p.id == r.pane);
        ids.extend(all.iter().filter(there).map(|r| r.id.clone()));
    }
    for named in &args {
        match own(&all, named) {
            Ok(r) if r.kind == "shell" => return refuse("waited", "nothing_to_wait_for", &format!("{named} is a shell the person has; it does not end")),
            Ok(r) => ids.push(r.id.clone()),
            Err((why, detail)) => return refuse("waited", why, &detail),
        }
    }
    if ids.is_empty() {
        return refuse("waited", "nothing_to_wait_for", "you have opened no panes that are still there");
    }
    // A record goes with its pane when somebody tidies up; the last one
    // read stands for it then.
    let mut known: HashMap<String, Record> = all.into_iter().map(|r| (r.id.clone(), r)).collect();
    let deadline = minutes.map(|m| Instant::now() + Duration::from_secs_f64(m * 60.0));
    let mut over_since: HashMap<String, Instant> = HashMap::new();
    let mut ears = Ears::new();
    loop {
        let mut looks = Vec::new();
        let mut files = vec![folder()];
        let mut pids = Vec::new();
        let mut next = SAFETY_NET;
        let (mut over, mut asking) = (0, false);
        for id in &ids {
            if let Some(r) = load(id) {
                known.insert(id.clone(), r);
            }
            let r = &known[id];
            let mut seen = look(r, &host);
            sources(r, &seen, &host, &mut files, &mut pids);
            match seen.state {
                "working" => {
                    over_since.remove(id);
                    // Idle and not answering is only told by the clock.
                    if let Some(said) = r.said_at {
                        let left = (said + NO_ANSWER).saturating_sub(agents::now());
                        if left > 0 {
                            next = next.min(Duration::from_secs(left));
                        }
                    }
                    if r.told.is_some() {
                        update(id, |r| r.told = None);
                    }
                }
                "needs_person" => {
                    over_since.remove(id);
                    let question = screen::fnv(seen.asks.as_deref().unwrap_or(""));
                    if r.told.as_deref() != Some(question.as_str()) {
                        asking = true;
                        update(id, |r| r.told = Some(question));
                    }
                }
                "finished" | "stopped" | "idle" => {
                    let since = *over_since.entry(id.clone()).or_insert_with(Instant::now);
                    if since.elapsed() >= SETTLE {
                        over += 1;
                    } else {
                        next = next.min(SETTLE - since.elapsed());
                        seen.state = "working";
                    }
                }
                _ => over += 1,
            }
            looks.push(seen);
        }
        let late = deadline.is_some_and(|d| Instant::now() >= d);
        if asking || late || over == ids.len() || (first && over > 0) {
            for (id, seen) in ids.iter().zip(&looks) {
                println!("{}", row(&known[id], seen, &host));
            }
            return 0;
        }
        if !host.panes.iter().any(|p| p.id == me.id) {
            // Whoever asked is gone.
            return 0;
        }
        if let Some(d) = deadline {
            next = next.min(d.saturating_duration_since(Instant::now()));
        }
        files.sort();
        files.dedup();
        ears.wait(&files, &pids, next, LOOK_GAP);
        host = Once::read();
    }
}

// ------------------------------------------------------------------- list

fn row(r: &Record, seen: &Look, host: &Once) -> Value {
    let pane = host.panes.iter().find(|p| p.id == r.pane);
    let mut v = json!({ "pane": handle(&r.pane) });
    if let Some(name) = name_of(pane, seen.agent.as_ref()) {
        v["name"] = json!(name);
    }
    v["state"] = json!(seen.state);
    if let Some(code) = seen.exit {
        v["exit"] = json!(code);
    }
    if let Some(asks) = &seen.asks {
        v["asks"] = json!(asks);
    }
    v
}

/// What the person sees the pane called, or nothing when it has no name.
fn name_of(pane: Option<&Pane>, agent: Option<&Agent>) -> Option<String> {
    let pane = pane?;
    if pane.renamed {
        return Some(pane.title.clone());
    }
    agent?.topic()
}

fn list(args: &[String]) -> i32 {
    let all = match args {
        [] => false,
        [a] if a == "--all" => true,
        _ => return usage("list takes nothing but --all"),
    };
    let host = Once::read();
    let Some(me) = me(&host.panes) else { return refuse("listed", "not_in_attache", NOT_HERE) };
    let agent = host.agent(&me.id);
    let mut own = json!({ "pane": handle(&me.id), "you": true });
    if let Some(name) = name_of(Some(&me), agent.as_ref()) {
        own["name"] = json!(name);
    }
    println!("{own}");
    let records = mine(&me);
    for r in &records {
        let seen = look(r, &host);
        if seen.state == "closed" {
            continue;
        }
        let mut v = row(r, &seen, &host);
        if !r.running.is_empty() {
            v["running"] = json!(r.running);
        }
        v["folder"] = json!(r.folder);
        println!("{v}");
    }
    if !all {
        return 0;
    }
    for a in discover(&host, None) {
        if a.pane.id == me.id || records.iter().any(|r| r.pane == a.pane.id) {
            continue;
        }
        let state = match a.state {
            State::Working => "working",
            State::NeedsYou => "needs_person",
            State::Done | State::Idle => "idle",
            State::Unknown => "unknown",
        };
        println!(
            "{}",
            json!({ "pane": handle(&a.pane.id), "yours": false, "name": name_of(Some(&a.pane), Some(&a)), "state": state,
                    "running": agents::label(a.kind), "folder": a.pane.path })
        );
    }
    0
}

// ------------------------------------------------------------------- read

fn read(args: &[String]) -> i32 {
    let mut args = args.to_vec();
    let lines = match take_value(&mut args, "--lines") {
        Ok(None) => 200,
        Ok(Some(n)) => match n.parse::<usize>() {
            Ok(n) if n > 0 => n,
            _ => return usage(&format!("--lines takes a number, not `{n}`")),
        },
        Err(why) => return usage(&why),
    };
    let on_screen = take_flag(&mut args, "--screen");
    if args.is_empty() {
        return usage("read takes the panes to read");
    }
    let host = Once::read();
    let mut code = 0;
    for named in &args {
        let pane = pane_of(named).filter(|id| host.panes.iter().any(|p| p.id == *id));
        if args.len() > 1 {
            println!("== {named} ==");
        }
        let said = match pane {
            Some(pane) => text_of(&pane, named, &host, on_screen, lines),
            None => Err(format!("there is no pane {named}")),
        };
        match said {
            Ok(text) => println!("{text}"),
            Err(why) => {
                eprintln!("attache-host pane read: {why}");
                code = 1;
            }
        }
    }
    code
}

/// An agent's last answer from its own transcript, or what a pane shows.
fn text_of(pane: &str, named: &str, host: &Once, on_screen: bool, lines: usize) -> Result<String, String> {
    let agent = host.agent(pane).filter(|_| !on_screen);
    if let Some((a, transcript)) = agent.as_ref().and_then(|a| Some((a, a.transcript.as_ref()?))) {
        let working = a.state == State::Working;
        return match follow::last_reply(a.kind, Path::new(transcript)) {
            Some(text) => {
                if working {
                    eprintln!("attache-host pane read: {named} is still working; this is the last thing it wrote");
                }
                Ok(text)
            }
            None if working => Err(format!("{named} is working and has written nothing yet")),
            None => Err(format!("{named} has not answered anything yet")),
        };
    }
    if let Some(a) = agent.filter(|a| matches!(a.kind, "claude" | "agy")) {
        return Err(format!("{} in {named} has not been spoken to yet", agents::label(a.kind)));
    }
    let history = format!("-{lines}");
    let args: &[&str] = if on_screen { &["capture-pane", "-p", "-J", "-t", pane] } else { &["capture-pane", "-p", "-J", "-t", pane, "-S", &history] };
    let mut rows = tmux::lines(args);
    while rows.last().is_some_and(|l| l.trim().is_empty()) {
        rows.pop();
    }
    let from = rows.len().saturating_sub(lines);
    Ok(rows[from..].iter().map(|l| l.trim_end()).collect::<Vec<_>>().join("\n"))
}

// ------------------------------------------------------------------ close

fn close(args: &[String]) -> i32 {
    let mut args = args.to_vec();
    let stop = take_flag(&mut args, "--stop");
    if args.is_empty() || args.iter().any(|a| a.starts_with('-')) {
        return usage("close takes the panes to close, and --stop to end what is still running in them");
    }
    let host = Once::read();
    let Some(me) = me(&host.panes) else { return refuse("closed", "not_in_attache", NOT_HERE) };
    let records = mine(&me);
    let mut code = 0;
    for named in &args {
        let r = match own(&records, named) {
            Ok(r) => r,
            Err((why, detail)) => {
                code = refuse("closed", why, &detail);
                continue;
            }
        };
        let seen = look(r, &host);
        if matches!(seen.state, "working" | "needs_person") && !stop {
            println!("{}", json!({ "closed": false, "pane": named, "why": seen.state, "detail": "closing it would end that; with --stop it is closed anyway" }));
            code = 1;
            continue;
        }
        if seen.state != "closed" {
            let window = host.panes.iter().find(|p| p.id == r.pane).map(|p| p.window_id.clone()).unwrap_or_default();
            let zoomed = places(&window).into_iter().find(|p| p.zoomed && p.active && p.pane != r.pane);
            if tmux::run(&["kill-pane", "-t", &r.pane]).is_none() {
                code = refuse("closed", "failed", &format!("{named} could not be closed"));
                continue;
            }
            // A pane closing ends the window's zoom, another's too
            // (measured on next-3.9); the person keeps theirs.
            if let Some(front) = zoomed {
                tmux::run(&["resize-pane", "-Z", "-t", &front.pane]);
            }
        }
        if let Ok(_lock) = lock() {
            let _ = fs::remove_file(record_path(&r.id));
        }
        println!("{}", json!({ "closed": true, "pane": named }));
    }
    even(&me);
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(pane: &str, left: usize, top: usize, width: usize, height: usize) -> Place {
        Place { pane: pane.into(), left, top, width, height, active: false, zoomed: false }
    }

    fn ids(l: &[&str]) -> Vec<String> {
        l.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_pane_is_written_without_tmuxs_sign() {
        assert_eq!(handle("%42"), "p42");
        assert_eq!(pane_of("p42").as_deref(), Some("%42"));
        for bad in ["%42", "42", "p", "p4x", "p-1", ""] {
            assert_eq!(pane_of(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_first_goes_beside_and_the_rest_under_it() {
        let alone = [place("%1", 0, 0, 200, 50)];
        assert_eq!(spot(Asked::Anywhere, "%1", &[], &alone), Spot::Beside("%1".into()));
        assert_eq!(spot(Asked::Below, "%1", &[], &alone), Spot::Below("%1".into()));
        assert_eq!(spot(Asked::Window, "%1", &[], &alone), Spot::Window);
        let two = [place("%1", 0, 0, 100, 50), place("%2", 101, 0, 99, 50)];
        assert_eq!(spot(Asked::Anywhere, "%1", &ids(&["%2"]), &two), Spot::Below("%2".into()));
        // Four of eleven rows fit in fifty, five of nine do not.
        let four = [
            place("%1", 0, 0, 100, 50),
            place("%2", 101, 0, 99, 11),
            place("%3", 101, 12, 99, 11),
            place("%4", 101, 24, 99, 11),
            place("%5", 101, 36, 99, 14),
        ];
        assert_eq!(spot(Asked::Anywhere, "%1", &ids(&["%2", "%3", "%4"]), &four[..4]), Spot::Window, "33 rows hold no fourth");
        assert_eq!(spot(Asked::Anywhere, "%1", &ids(&["%2", "%3", "%4", "%5"]), &four), Spot::Window);
    }

    #[test]
    fn a_window_with_no_room_is_left_as_it_is() {
        // As wide as a phone: under it while there are rows for two.
        assert_eq!(spot(Asked::Anywhere, "%1", &[], &[place("%1", 0, 0, 48, 40)]), Spot::Below("%1".into()));
        assert_eq!(spot(Asked::Anywhere, "%1", &[], &[place("%1", 0, 0, 48, 18)]), Spot::Window);
        assert_eq!(spot(Asked::Below, "%1", &[], &[place("%1", 0, 0, 200, 18)]), Spot::Window);
    }

    #[test]
    fn a_column_the_person_is_in_is_not_theirs_to_even_out() {
        let mixed = [place("%1", 0, 0, 100, 50), place("%2", 101, 0, 99, 25), place("%9", 101, 26, 99, 24)];
        assert!(column(&ids(&["%2"]), &mixed).is_empty());
        let split = [place("%2", 101, 0, 99, 25), place("%8", 101, 26, 49, 24), place("%9", 151, 26, 49, 24)];
        assert!(column(&ids(&["%2"]), &split).is_empty());
    }

    #[test]
    fn a_turn_ended_since_it_was_spoken_to_is_the_answer() {
        assert_eq!(after(None, None, Some(50), 100), "idle");
        assert_eq!(after(Some(100), None, None, 101), "working");
        assert_eq!(after(Some(100), Some(40), Some(40), 101), "working", "the turn before it");
        assert_eq!(after(Some(100), Some(100), Some(100), 101), "working", "it ended in the second it was spoken to");
        assert_eq!(after(Some(100), Some(40), Some(160), 161), "finished");
        assert_eq!(after(Some(100), Some(40), Some(40), 130), "stopped");
    }

    #[test]
    fn what_open_is_asked_for() {
        let open = |a: &[&str]| parse_open(&ids(a));
        let o = open(&["--agent", "--prompt", "--window", "--name", "a b"]).ok().unwrap();
        assert_eq!((o.agent, o.prompt.as_deref(), o.name.as_deref(), o.asked), (Some(None), Some("--window"), Some("a b"), Asked::Anywhere));
        let o = open(&["--window", "--agent", "claude --model haiku"]).ok().unwrap();
        assert_eq!((o.agent, o.asked), (Some(Some("claude --model haiku".into())), Asked::Window));
        assert!(open(&["--run", "make", "--below"]).is_ok_and(|o| o.command.as_deref() == Some("make") && o.asked == Asked::Below));
        for bad in [&["--run"][..], &["--run", "a", "--agent"], &["--prompt", "x"], &["make"], &["--below", "--window"], &["--run", " "], &["--agent", "--prompt", " "]] {
            assert!(open(bad).is_err(), "{bad:?}");
        }
    }
}
