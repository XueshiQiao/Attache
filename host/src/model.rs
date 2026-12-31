//! `attache-host models <claude|agy>`: the models an agent offers and the
//! effort levels each takes. `attache-host model <%pane> --set <base64 id>
//! [--effort <level>] [--reread]`: switches the agent in a pane to one.
//!
//! Both ask the agent itself. The list is Claude's own (`list_models` over
//! `--print` stream-json, which starts no turn; Orca's way, read from its
//! source 2026-12-27) and agy's own (`agy models`); nothing here knows a
//! model's name.
//!
//! **Claude is switched through its picker, never with `/model <name>`.**
//! The typed form also saves the model as the default of every new session
//! (Claude Code's docs, model-config), and so does the picker's Enter; only
//! the picker's `s` changes this conversation alone, which is what the owner
//! asked for (2026-12-27). The picker takes the effort with it, so one path
//! does both. agy has no such key: its choice is always its default too, and
//! `scope` in the list says so for a client to show.
//!
//! Every key is pressed on a screen that was just read, one at a time, and
//! the next waits for the screen to answer. Counting presses is not enough:
//! the picker's cursor wraps, its rows fold under "More models", and an Esc
//! on "Switch model?" goes back to the picker rather than out of it — a
//! probe that assumed otherwise pressed Enter there and changed the owner's
//! default (2026-12-27). Enter is pressed in three places only: after our
//! own `/model`, on "More models", and on "Switch model?" when the person
//! has agreed to it.

use crate::agents::{agy_state, discover, Agent, State};
use crate::fsutil::{write_atomic, Lock};
use crate::host::RealHost;
use crate::input;
use crate::screen::{self, Picker, Reading};
use crate::{paths, tmux};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// From least to most, the order both agents draw them in.
pub const LEVELS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
const LIST_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a list is kept. A new version of the agent is asked again at
/// once (its binary is part of the key); this is for a change on the
/// provider's side.
const LIST_KEPT: u64 = 6 * 3600;

// MARK: the list

pub fn run_list(args: &[String]) -> i32 {
    let [kind] = args else { return list_usage() };
    if kind != "claude" && kind != "agy" {
        return list_usage();
    }
    match list(kind) {
        Ok(v) => {
            println!("{v}");
            0
        }
        Err(why) => {
            println!("{}", json!({ "kind": kind, "models": null, "why": why }));
            1
        }
    }
}

fn list_usage() -> i32 {
    eprintln!("Usage: attache-host models <claude|agy>");
    2
}

fn list(kind: &str) -> Result<Value, &'static str> {
    let bin = binary(kind).ok_or("not_installed")?;
    // `~/.local/bin/claude` is a link to the version it runs.
    let real = std::fs::canonicalize(&bin).unwrap_or_else(|_| bin.clone());
    let changed = std::fs::metadata(&real).and_then(|m| m.modified()).ok();
    let key = format!("{} {:?}", real.display(), changed);
    let kept = paths::state_dir().join("models").join(format!("{kind}.json"));
    let now = now();
    if let Some(v) = std::fs::read(&kept).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
        let at = v["at"].as_u64().unwrap_or(0);
        if v["key"] == json!(key) && now.saturating_sub(at) < LIST_KEPT {
            return Ok(v["list"].clone());
        }
    }
    let models = if kind == "claude" { claude_models(&bin)? } else { agy_models(&bin)? };
    let list = json!({
        "kind": kind,
        "scope": if kind == "claude" { "session" } else { "default" },
        "models": models,
    });
    let _ = write_atomic(&kept, json!({ "key": key, "at": now, "list": list }).to_string().as_bytes());
    Ok(list)
}

/// A full path: a test's stand-in, PATH, then the usual places (an SSH
/// command has the system's bare PATH; see `tmux::binary`).
pub(crate) fn binary(kind: &str) -> Option<PathBuf> {
    if let Some(named) = std::env::var_os(format!("ATTACHE_{}", kind.to_uppercase())).filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(named));
    }
    let on_path = std::env::var_os("PATH")
        .and_then(|p| std::env::split_paths(&p).map(|d| d.join(kind)).find(|b| b.is_file() && b.is_absolute()));
    on_path.or_else(|| {
        [paths::home().join(".local/bin"), "/opt/homebrew/bin".into(), "/usr/local/bin".into(), "/usr/bin".into()]
            .into_iter()
            .map(|d: PathBuf| d.join(kind))
            .find(|b| b.is_file())
    })
}

/// Runs the agent's binary to its end or the timeout; what it printed.
pub(crate) fn output(bin: &PathBuf, args: &[&str], stdin: &str) -> Option<String> {
    let mut child = Command::new(bin)
        .args(args)
        .current_dir(paths::home())
        .env("NO_COLOR", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut input = child.stdin.take()?;
    let _ = input.write_all(stdin.as_bytes());
    drop(input);
    let mut out = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = out.read_to_end(&mut bytes);
        let _ = tx.send(bytes);
    });
    let bytes = rx.recv_timeout(LIST_TIMEOUT).ok();
    if bytes.is_none() {
        let _ = child.kill();
    }
    let _ = child.wait();
    Some(String::from_utf8_lossy(&bytes?).into_owned())
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn claude_models(bin: &PathBuf) -> Result<Vec<Value>, &'static str> {
    let ask = json!({ "type": "control_request", "request_id": "attache-models", "request": { "subtype": "list_models" } });
    // The person's hooks and MCP servers have no part in a list.
    let args = [
        "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose",
        "--no-session-persistence", "--strict-mcp-config", "--settings", "{\"disableAllHooks\":true}",
    ];
    let said = output(bin, &args, &format!("{ask}\n")).ok_or("no_answer")?;
    let models = parse_claude(&said);
    if models.is_empty() { Err("no_answer") } else { Ok(models) }
}

fn parse_claude(said: &str) -> Vec<Value> {
    let rows = said
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find_map(|v| v.pointer("/response/response/models").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    rows.iter()
        // `default` runs one of the others, which has a row of its own.
        .filter(|m| m["value"] != "default" && m["disabled"] != true)
        .filter_map(|m| {
            let id = m["value"].as_str().filter(|s| !s.is_empty())?;
            let label = m["displayName"].as_str().unwrap_or(id);
            let efforts: Vec<&Value> = match m["supportsEffort"].as_bool() {
                Some(true) => m["supportedEffortLevels"].as_array().map(|a| a.iter().collect()).unwrap_or_default(),
                _ => Vec::new(),
            };
            // Older versions are listed by their full id, the current ones
            // by an alias: the picker's own fold, "More models".
            let older = m["resolvedModel"].as_str() == Some(id);
            Some(json!({ "id": id, "label": label, "about": m["description"], "efforts": efforts, "older": older }))
        })
        .collect()
}

fn agy_models(bin: &PathBuf) -> Result<Vec<Value>, &'static str> {
    let models = parse_agy(&output(bin, &["models"], "").ok_or("no_answer")?);
    if models.is_empty() { Err("no_answer") } else { Ok(models) }
}

/// `gemini-4-neon-high<TAB>Gemini Neon (High)`, a line for each level of
/// each model: one row per model, its levels in order.
fn parse_agy(said: &str) -> Vec<Value> {
    let mut rows: Vec<(String, String, Vec<&'static str>)> = Vec::new();
    for line in said.lines() {
        let Some((slug, name)) = line.split_once('\t') else { continue };
        let (id, level) = agy_level(slug.trim());
        let name = name.trim();
        let label = match level {
            Some(_) => name.rfind(" (").map_or(name, |i| &name[..i]),
            None => name,
        };
        match rows.iter_mut().find(|r| r.0 == id) {
            Some(row) => row.2.extend(level),
            None => rows.push((id.to_owned(), label.to_owned(), level.into_iter().collect())),
        }
    }
    rows.into_iter()
        .map(|(id, label, mut efforts)| {
            efforts.sort_by_key(|e| rank(e));
            json!({ "id": id, "label": label, "about": null, "efforts": efforts, "older": false })
        })
        .collect()
}

/// Stands for agy's planner and executor together, which is no slug of its.
pub const AGY_BOTH: &str = "orchestrator";

/// agy's name for a model at a level, taken apart: `gemini-4-neon-high`.
pub fn agy_level(slug: &str) -> (&str, Option<&'static str>) {
    LEVELS
        .iter()
        .find_map(|l| Some((slug.strip_suffix(l)?.strip_suffix('-')?, Some(*l))))
        .unwrap_or((slug, None))
}

fn rank(level: &str) -> Option<usize> {
    LEVELS.iter().position(|l| *l == level)
}

/// agy's own name for one of its slugs, its level in brackets as agy's
/// settings write it (`Gemini Neon (High)`), from the list if it has been
/// read. Never asks agy: this is on the path of every status line.
pub fn agy_label(slug: &str) -> String {
    if slug == AGY_BOTH {
        return "Orchestrator".into();
    }
    let (id, level) = agy_level(slug);
    let name = std::fs::read(paths::state_dir().join("models/agy.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| {
            let rows = v.pointer("/list/models")?.as_array()?;
            Some(rows.iter().find(|m| m["id"] == id)?["label"].as_str()?.to_owned())
        })
        .unwrap_or_else(|| id.split('-').map(capital).collect::<Vec<_>>().join(" "));
    match level {
        Some("xhigh") => format!("{name} (XHigh)"),
        Some(level) => format!("{name} ({})", capital(level)),
        None => name,
    }
}

fn capital(word: &str) -> String {
    let mut c = word.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

// MARK: the switch

/// How a switch ended.
#[derive(Debug, PartialEq)]
enum End {
    /// The agent said it is on the model asked for, in these words.
    Set(String),
    /// Nothing was changed, and the screen is as it was found.
    Not(&'static str, Option<String>),
}

fn not<T>(why: &'static str) -> Result<T, End> {
    Err(End::Not(why, None))
}

pub fn run(args: &[String]) -> i32 {
    let usage = || {
        eprintln!("Usage: attache-host model <%pane> --set <base64 id> [--effort <level>] [--reread]");
        2
    };
    let Some((pane, rest)) = args.split_first().filter(|(p, _)| screen::is_pane(p)) else { return usage() };
    let (mut id, mut effort, mut reread) = (None, None, false);
    let mut words = rest.iter();
    while let Some(w) = words.next() {
        match w.as_str() {
            "--set" => id = words.next().and_then(|b| input::decode(b)).and_then(|b| String::from_utf8(b).ok()),
            "--effort" => match words.next().filter(|e| rank(e).is_some()) {
                Some(e) => effort = Some(e.clone()),
                None => return usage(),
            },
            "--reread" => reread = true,
            _ => return usage(),
        }
    }
    let Some(id) = id else { return usage() };
    let end = switch(pane, &id, effort.as_deref(), reread).unwrap_or_else(|e| e);
    match end {
        End::Set(said) => {
            println!("{}", json!({ "set": true, "said": said }));
            0
        }
        End::Not(why, said) => {
            println!("{}", json!({ "set": false, "why": why, "said": said }));
            if matches!(why, "tmux" | "busy" | "no_answer") { 1 } else { 3 }
        }
    }
}

fn switch(pane: &str, id: &str, effort: Option<&str>, reread: bool) -> Result<End, End> {
    let lock = paths::state_dir().join("input").join(format!("{}.lock", &pane[1..]));
    let Ok(Some(_lock)) = Lock::acquire(&lock, Duration::from_secs(10)) else { return not("busy") };
    let Some(agent) = discover(&RealHost, Some(pane)).into_iter().next() else { return not("no_agent") };
    if agent.kind != "claude" && agent.kind != "agy" {
        return not("not_supported");
    }
    // Only a model the agent lists is ever typed or looked for.
    let list = list(agent.kind).map_err(|why| End::Not(why, None))?;
    let model = list["models"].as_array().and_then(|m| m.iter().find(|m| m["id"] == id)).cloned();
    let Some(model) = model else { return not("no_such_model") };
    let takes = |e: &str| model["efforts"].as_array().is_some_and(|l| l.iter().any(|x| x == e));
    if effort.is_some_and(|e| !takes(e)) {
        return not("no_such_effort");
    }
    input::leave_copy_mode(pane);
    if agent.kind == "claude" {
        claude(&agent, model["label"].as_str().unwrap_or(id), effort, reread)
    } else {
        agy(&agent, id, effort)
    }
}

/// Types a command into an empty input box and presses Enter once the box
/// holds that command and nothing else.
fn command(pane: &str, text: &str, boxed: impl Fn(&[String]) -> Option<String>) -> Result<(), End> {
    if tmux::run(&["send-keys", "-t", pane, "-l", "--", text]).is_none() {
        return not("tmux");
    }
    let arrived = wait(Duration::from_secs(3), || {
        boxed(&screen::capture(pane)).filter(|b| b == text)
    });
    if arrived.is_none() {
        return not("enter_withheld");
    }
    press(pane, "Enter")
}

/// Whether a command of ours may be typed into the agent now: nothing is
/// asked, no turn runs, and its own input box is there and empty — the
/// command would join whatever the person has typed in it.
pub(crate) fn may_type_into(this_agent: &Agent) -> Result<(), &'static str> {
    let pane_id = this_agent.pane.id.as_str();
    if this_agent.kind == "agy" {
        match agy_state(&tmux::lines(&["capture-pane", "-p", "-J", "-t", pane_id])) {
            State::NeedsYou => return Err("question"),
            State::Working => return Err("working"),
            _ => {}
        }
        return match screen::agy_box_is_empty(&screen::capture_styled(pane_id)) {
            None => Err("no_prompt"),
            Some(false) => Err("draft"),
            Some(true) => Ok(()),
        };
    }
    let screen_reading = Reading::from_lines(&screen::capture(pane_id));
    input::text_allowed(&screen_reading)?;
    if screen_reading.activity.is_some() || this_agent.state == State::Working {
        return Err("working");
    }
    if !screen::claude_box_is_empty(&screen::capture_styled(pane_id)) {
        return Err("draft");
    }
    Ok(())
}

fn press(pane: &str, key: &str) -> Result<(), End> {
    tmux::run(&["send-keys", "-t", pane, key]).map(|_| ()).ok_or(End::Not("tmux", None))
}

/// Asks until there is an answer. tmux says nothing to a one-shot command
/// when a pane is redrawn, so the wait is a look every few hundredths of a
/// second, and only while a switch is under way.
pub(crate) fn wait<T>(most: Duration, mut look: impl FnMut() -> Option<T>) -> Option<T> {
    let until = Instant::now() + most;
    loop {
        if let Some(t) = look() {
            return Some(t);
        }
        if Instant::now() >= until {
            return None;
        }
        thread::sleep(Duration::from_millis(40));
    }
}

const ANSWER: Duration = Duration::from_secs(4);

fn claude(agent: &Agent, label: &str, effort: Option<&str>, reread: bool) -> Result<End, End> {
    let pane = agent.pane.id.as_str();
    may_type_into(agent).map_err(|why| End::Not(why, None))?;
    let before = screen::claude_model_answers(&screen::capture(pane));
    command(pane, "/model", screen::claude_box_text)?;
    if wait(ANSWER, || screen::picker(&screen::capture(pane))).is_none() {
        return not("no_picker");
    }
    let done = pick(pane, label, effort, reread, &before);
    if !matches!(done, Ok(End::Set(_))) {
        back_out(pane);
    }
    done
}

/// The answer that was not there before. An earlier `/model` can still be on
/// the screen, answered with the very words this one hopes for.
pub(crate) fn newer(before: &[String], now: Vec<String>) -> Option<String> {
    (now.len() > before.len() || now.last() != before.last()).then(|| now.last().cloned()).flatten()
}

/// In Claude's open picker: to the model's row, to the effort, `s`.
fn pick(pane: &str, label: &str, effort: Option<&str>, reread: bool, before: &[String]) -> Result<End, End> {
    let read = || screen::picker(&screen::capture(pane));
    // One key, then the picker as it looks once it has moved.
    let step = |was: &Picker, key: &str| -> Result<Picker, End> {
        press(pane, key)?;
        wait(ANSWER, || read().filter(|p| p != was)).ok_or(End::Not("picker_changed", None))
    };
    let Some(mut p) = read() else { return not("picker_changed") };
    let mut steps = 0;
    while p.cursor_label() != Some(label) {
        steps += 1;
        if steps > 60 {
            return not("no_such_model");
        }
        let at = p.rows.iter().position(|r| r.cursor);
        let to = p.rows.iter().position(|r| r.label == label);
        let key = match (at, to) {
            (Some(at), Some(to)) if to < at => "Up",
            // Folded away: open the fold when the cursor is on it.
            (Some(at), None) if p.rows[at].folded == Some(true) => "Enter",
            _ => "Down",
        };
        p = step(&p, key)?;
    }
    if let Some(want) = effort {
        steps = 0;
        loop {
            let Some(at) = p.effort.as_deref().and_then(rank) else { return not("no_such_effort") };
            let to = rank(want).unwrap_or(at);
            if at == to {
                break;
            }
            steps += 1;
            if steps > LEVELS.len() {
                return not("no_such_effort");
            }
            p = step(&p, if to > at { "Right" } else { "Left" })?;
        }
    }
    // The key can be bound elsewhere, and Claude Code before 2.1.257 has
    // none; the picker names it when it is `s`.
    if !p.session_key {
        return not("no_session_key");
    }
    // One more look: the key that commits is pressed on the row it is for.
    match read() {
        Some(now) if now == p => {}
        _ => return not("picker_changed"),
    }
    press(pane, "s")?;
    enum After {
        Ask(String),
        Said(String),
    }
    let look = || {
        let rows = screen::capture(pane);
        if let Some(words) = screen::switch_question(&rows, label) {
            return Some(After::Ask(words));
        }
        let answered = Reading::from_lines(&rows).prompt.then(|| screen::claude_model_answers(&rows))?;
        newer(before, answered).map(After::Said)
    };
    let said = match wait(ANSWER, look) {
        Some(After::Said(said)) => said,
        Some(After::Ask(words)) if !reread => return Err(End::Not("reread", Some(words))),
        Some(After::Ask(_)) => {
            press(pane, "Enter")?;
            let answer = wait(ANSWER, || match look() {
                Some(After::Said(said)) => Some(said),
                _ => None,
            });
            answer.ok_or(End::Not("unconfirmed", None))?
        }
        None => return not("unconfirmed"),
    };
    // Claude's own word, for the very model: a hook can refuse a switch.
    if said.starts_with(&format!("Set model to {label}")) {
        Ok(End::Set(said))
    } else {
        Err(End::Not("refused", Some(said)))
    }
}

/// Out of the picker and its question. Esc only while one of them is on
/// screen: on the idle prompt it is half of the rewind menu.
fn back_out(pane: &str) {
    for _ in 0..3 {
        let rows = screen::capture(pane);
        if screen::picker(&rows).is_none() && screen::any_switch_question(&rows).is_none() {
            return;
        }
        if press(pane, "Escape").is_err() {
            return;
        }
        let was = rows;
        wait(ANSWER, || {
            let now = screen::capture(pane);
            let (a, b) = (screen::picker(&was).is_some(), screen::picker(&now).is_some());
            (a != b || screen::any_switch_question(&now).is_some() != screen::any_switch_question(&was).is_some()).then_some(())
        });
    }
}

fn agy(agent: &Agent, id: &str, effort: Option<&str>) -> Result<End, End> {
    let pane = agent.pane.id.as_str();
    may_type_into(agent).map_err(|why| End::Not(why, None))?;
    let slug = effort.map_or_else(|| id.to_owned(), |e| format!("{id}-{e}"));
    let before = screen::agy_model_answers(&screen::capture(pane));
    command(pane, &format!("/model {slug}"), screen::agy_box_text)?;
    let said = wait(ANSWER, || {
        let now = screen::agy_model_answers(&screen::capture(pane));
        newer(&before, now)
    });
    match said {
        Some(s) if s.starts_with("Model set to") || s.starts_with("Model already set to") => Ok(End::Set(s)),
        Some(s) => {
            // The list was out of date, or agy says no for its own reason.
            let _ = std::fs::remove_file(paths::state_dir().join("models/agy.json"));
            Err(End::Not("refused", Some(s.chars().take(200).collect())))
        }
        None => not("unconfirmed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agys_lines_become_a_model_with_its_levels_in_order() {
        let said = "Fetching available models...\ngemini-4-neon-high\tGemini Neon (High)\ngemini-4-neon-xhigh\tGemini Neon (XHigh)\ngemini-4-neon-low\tGemini Neon (Low)\ngemini-pro-orchestrator\tOrchestrator (Carbon)\n";
        let m = parse_agy(said);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0]["id"], "gemini-4-neon");
        assert_eq!(m[0]["label"], "Gemini Neon");
        assert_eq!(m[0]["efforts"], json!(["low", "high", "xhigh"]));
        // Not a level: the name in brackets is the model's own.
        assert_eq!(m[1]["label"], "Orchestrator (Carbon)");
        assert_eq!(m[1]["efforts"], json!([]));
    }

    #[test]
    fn claudes_answer_is_read_and_its_default_row_left_out() {
        let said = concat!(
            "{\"type\":\"system\"}\n",
            r#"{"type":"control_response","response":{"subtype":"success","response":{"models":[{"value":"default","displayName":"Default (recommended)"},{"value":"opus","displayName":"Opus 5.6","description":"x","resolvedModel":"claude-opus-5-6","supportsEffort":true,"supportedEffortLevels":["low","max"]},{"value":"claude-haiku-4-5","displayName":"Haiku 4.5","resolvedModel":"claude-haiku-4-5"},{"value":"gone","disabled":true}]}}}"#
        );
        let m = parse_claude(said);
        assert_eq!(m.len(), 2);
        assert_eq!((&m[0]["id"], &m[0]["older"]), (&json!("opus"), &json!(false)));
        assert_eq!(m[0]["efforts"], json!(["low", "max"]));
        assert_eq!((&m[1]["older"], &m[1]["efforts"]), (&json!(true), &json!([])));
    }
}
