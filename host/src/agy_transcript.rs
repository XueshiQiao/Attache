//! Reads agy's own export of a conversation,
//! `~/.gemini/antigravity-cli/brain/<conversation>/.system_generated/logs/transcript_full.jsonl`,
//! into rows. Ported from the phone's `AgyTranscript.kt`; the shapes were
//! checked against 484 such files, agy 1.4.12, 2026-11-05.
//!
//! One JSON object a line, each a step: `step_index`, `type` (`USER_INPUT`,
//! `PLANNER_RESPONSE`, `GENERIC` for a tool's result, `SYSTEM_MESSAGE`,
//! `CHECKPOINT`), `status` and `content`.
//!
//! - The ledger is appended to, never rewritten. A rewind shows up as a step
//!   whose number is not above the last one; every step numbered from it on
//!   is dropped, as herdr does. The same rule drops a step written twice.
//! - A tool's results follow the planner response that called it, one
//!   `GENERIC` step per call in call order (10,262 of 10,272 calls here);
//!   the ledger carries no call id.
//! - Only `DONE` steps are shown, and `ERROR` for a result.
//! - The plan is the steps of the latest `update_steps` call since the
//!   person last spoke. agy draws it under its spinner, cut to the pane's
//!   width and to six rows ("⋮ 6 more"), and only while the turn runs; the
//!   call's arguments have it whole. A message from the person ends it.

use crate::time::parse_iso;
use crate::chat::{line_diff, lines, take, Before, DiffLine, Sent, Item, PlanStep, Said, Transcript, Turn};
use crate::claude_transcript::str_of;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet, VecDeque};

const RESULT_LIMIT: usize = 4_000;
const DETAIL_LIMIT: usize = 4_000;

#[derive(Default)]
pub struct AgyTranscript {
    steps: Vec<(i64, String)>,
    items: Vec<Item>,
    /// The latest planner response's tool calls still waiting for a result,
    /// as positions in `items`.
    waiting: VecDeque<usize>,
    context_tokens: Option<u64>,
    plan: Vec<PlanStep>,
    /// The plan found before the first read's window (`look_back`), which
    /// a rebuild starts from.
    plan_before: Vec<PlanStep>,
    /// Whether the steps read hold a message from the person: a plan from
    /// before it is over.
    spoke: bool,
    /// The latest step's time, epoch seconds.
    last_at: Option<u64>,
    /// The person's messages before the window, and so far.
    people_before: u64,
    people: u64,
    /// The running turn. agy writes no time a request went out, so it has
    /// no model time and no rate.
    turn: Turn,
    /// The model of the last step that named one, as agy's slug.
    last_model: Option<String>,
    /// Every model that answered in the running (or last) turn: more than
    /// one is Orchestrator mode, a planner and an executor sharing the turn
    /// (docs/agy-orchestrator-models.md), since a person cannot switch
    /// inside one.
    turn_models: std::collections::HashSet<String>,
    /// Each model's last request, which its next is judged against
    /// (`chat::judge_cache`): Orchestrator mode alternates two models, each
    /// with a cache of its own.
    before: HashMap<String, Before>,
    files: HashSet<String>,
}

impl AgyTranscript {
    pub fn new() -> Self {
        Self::default()
    }

    fn rebuild(&mut self) {
        self.items.clear();
        self.waiting.clear();
        self.context_tokens = None;
        self.plan = self.plan_before.clone();
        self.spoke = false;
        self.last_at = None;
        self.people = self.people_before;
        self.turn_models.clear();
        self.turn = Turn::default();
        self.before.clear();
        self.files.clear();
        let steps = std::mem::take(&mut self.steps);
        for (index, line) in &steps {
            if let Ok(Value::Object(step)) = serde_json::from_str::<Value>(line) {
                self.read(&step, *index);
            }
        }
        self.steps = steps;
    }

    fn read(&mut self, step: &Map<String, Value>, index: i64) {
        let status = str_of(step, "status").unwrap_or("");
        let content = str_of(step, "content").unwrap_or("");
        let key = format!("agy-{index}");
        let at = str_of(step, "created_at").and_then(parse_iso);
        let previous_at = self.last_at;
        if at.is_some() {
            self.last_at = at;
        }
        match str_of(step, "type").unwrap_or("") {
            // A compaction ("# Resuming from a compaction"): the context
            // after it is a new summary, so no model's cache could serve it
            // and its first request starts cold, as a conversation's first
            // does. Measured on the owner's: each of the 47 is followed by
            // a request that read 0 of 14k–26k.
            "CHECKPOINT" => {
                self.before.clear();
            }
            "USER_INPUT" => {
                if status != "DONE" {
                    return;
                }
                self.waiting.clear();
                self.plan.clear();
                self.spoke = true;
                let images = step
                    .get("media")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                let mut parts = Vec::new();
                let text = user_text(content);
                if !text.trim().is_empty() {
                    parts.push(text.trim().to_owned());
                }
                if images > 0 {
                    parts.push(if images == 1 {
                        "[1 image]".into()
                    } else {
                        format!("[{images} images]")
                    });
                }
                if !parts.is_empty() {
                    self.people += 1;
                    let mut previous = std::mem::take(&mut self.turn);
                    previous.files = self.files.len() as u64;
                    self.files.clear();
                    // Gemini's cache is not in this file, so whether it had
                    // lapsed is not said.
                    self.items.push(Item::User {
                        key,
                        text: parts.join("\n"),
                        queued: false,
                        at,
                        previous_at,
                        cache_expired: None,
                        number: Some(self.people),
                        previous_turn: (previous.requests > 0).then_some(previous),
                    });
                }
            }
            "PLANNER_RESPONSE" => {
                if status != "DONE" {
                    return;
                }
                self.waiting.clear();
                // What was sent is what the window holds: fresh input plus
                // what was read from the cache.
                let n = |k: &str| step.get(k).and_then(Value::as_u64).unwrap_or(0);
                let in_window = n("input_tokens") + n("cache_read_tokens");
                // Which model answered: since about 2026-11-26 every step
                // says; older transcripts say nothing, and count as one.
                let model = str_of(step, "model").unwrap_or("");
                if !model.is_empty() {
                    self.last_model = Some(model.to_owned());
                    self.turn_models.insert(model.to_owned());
                }
                if !content.trim().is_empty() && !model.is_empty() {
                    self.turn.reply_model = Some(model.to_owned());
                }
                if in_window > 0 {
                    // agy writes one time per step, so a request starts
                    // and ends there.
                    let ms = at.map(|a| a * 1000);
                    let before = self.before.get(model).copied();
                    let next = self.turn.count_cache(
                        before,
                        Sent {
                            sent: in_window,
                            read: n("cache_read_tokens"),
                            start_ms: ms,
                            end_ms: ms,
                        },
                    );
                    self.before.insert(model.to_owned(), next);
                }
                self.turn.requests += 1;
                self.turn.input += in_window;
                self.turn.cache_read += n("cache_read_tokens");
                self.turn.output += n("output_tokens");
                if in_window > 0 {
                    self.context_tokens = Some(in_window);
                }
                let thinking = str_of(step, "thinking").unwrap_or("").trim();
                if !thinking.is_empty() {
                    self.items.push(Item::Thinking {
                        key: format!("{key}-t"),
                        text: thinking.into(),
                    });
                }
                if !content.trim().is_empty() {
                    self.items.push(Item::Agent {
                        key: format!("{key}-a"),
                        text: content.trim().into(),
                    });
                }
                let empty = Map::new();
                for (i, call) in step
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_object)
                    .enumerate()
                {
                    self.waiting.push_back(self.items.len());
                    let args = call
                        .get("args")
                        .and_then(Value::as_object)
                        .unwrap_or(&empty);
                    if str_of(call, "name") == Some("update_steps") {
                        if let Some(plan) = plan_of(args) {
                            self.plan = plan;
                        }
                    }
                    let step = tool_step(format!("{key}-{i}"), str_of(call, "name").unwrap_or(""), args);
                    self.turn.tools += 1;
                    if let Item::Tool { diff, summary, .. } = &step {
                        if !diff.is_empty() {
                            self.turn.count_diff(diff);
                            self.files.insert(summary.clone());
                        }
                    }
                    self.items.push(step);
                }
            }
            "GENERIC" => {
                if status != "DONE" && status != "ERROR" {
                    return;
                }
                let (text, failed) = result(content);
                let error = failed || status == "ERROR";
                if error {
                    self.turn.tools_failed += 1;
                }
                let text = take(&text, RESULT_LIMIT);
                match self.waiting.pop_front() {
                    Some(at) if matches!(self.items.get(at), Some(Item::Tool { .. })) => {
                        if let Some(Item::Tool {
                            result, error: e, ..
                        }) = self.items.get_mut(at)
                        {
                            *result = Some(text);
                            *e = error;
                        }
                    }
                    _ if !text.trim().is_empty() => self.items.push(Item::Tool {
                        key,
                        name: "Tool output".into(),
                        summary: String::new(),
                        detail: String::new(),
                        result: Some(text),
                        error,
                        diff: Vec::new(),
                    }),
                    _ => {}
                }
            }
            // SYSTEM_MESSAGE is the harness talking to the model, CHECKPOINT
            // its own bookkeeping: nothing anybody said.
            _ => {}
        }
    }
}

impl Transcript for AgyTranscript {
    fn accept(&mut self, line: &str) {
        let Ok(Value::Object(step)) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let Some(index) = step
            .get("step_index")
            .and_then(Value::as_i64)
            .filter(|i| *i >= 0)
        else {
            return;
        };
        if self.steps.last().is_some_and(|(last, _)| index <= *last) {
            while self.steps.last().is_some_and(|(last, _)| *last >= index) {
                self.steps.pop();
            }
            self.steps.push((index, line.to_owned()));
            self.rebuild();
        } else {
            self.steps.push((index, line.to_owned()));
            self.read(&step, index);
        }
    }

    fn items(&self) -> &[Item] {
        &self.items
    }

    fn plan(&self) -> &[PlanStep] {
        &self.plan
    }

    fn look_back(&mut self, path: &std::path::Path, start: u64) {
        if self.spoke || !self.plan.is_empty() || start == 0 {
            return;
        }
        self.plan_before = plan_before(path, start);
        if self.plan.is_empty() {
            self.plan = self.plan_before.clone();
        }
    }

    fn said(&self) -> Said {
        // The model of the last step that named one. An older transcript
        // names none, and agy's settings supply that.
        let mut turn = self.turn.clone();
        turn.files = self.files.len() as u64;
        Said {
            model: if self.turn_models.len() > 1 { Some(crate::model::AGY_BOTH.into()) } else { self.last_model.clone() },
            context_tokens: self.context_tokens,
            last_at: self.last_at,
            turn: (turn.requests > 0).then_some(turn),
            ..Said::default()
        }
    }

    fn count_from(&mut self, people_before: u64) {
        self.people_before = people_before;
        self.people = people_before;
    }
}

/// The steps of one `update_steps` call: `{"steps": [{"title", "status"}]}`.
fn plan_of(args: &Map<String, Value>) -> Option<Vec<PlanStep>> {
    let steps = args.get("steps")?.as_array()?;
    Some(
        steps
            .iter()
            .filter_map(Value::as_object)
            .map(|s| PlanStep {
                title: str_of(s, "title").unwrap_or("").trim().to_owned(),
                status: str_of(s, "status").unwrap_or("pending").trim().to_lowercase(),
            })
            .filter(|s| !s.title.is_empty())
            .collect(),
    )
}

/// The plan in force at `start`, read backwards from there: the latest
/// `update_steps`, unless the person spoke after it. The first read keeps
/// only the last rows, and one long turn runs far past them — the
/// FunnyDogHub turn of 2026-11-30 made 84 more calls after its last plan
/// update. Only lines naming either are parsed, and the look stops after
/// `LIMIT` bytes.
fn plan_before(path: &std::path::Path, start: u64) -> Vec<PlanStep> {
    const CHUNK: u64 = 1 << 20;
    const LIMIT: u64 = 32 << 20;
    let mut end = start;
    // The start of a line cut by the previous chunk's lower edge.
    let mut carry: Vec<u8> = Vec::new();
    while end > 0 && start - end < LIMIT {
        let from = end.saturating_sub(CHUNK);
        let Ok(mut bytes) = crate::follow::read_range(path, from, end) else {
            return Vec::new();
        };
        bytes.extend_from_slice(&carry);
        let mut lines: Vec<&[u8]> = bytes.split(|b| *b == b'\n').collect();
        let head = if from > 0 { lines.remove(0).to_vec() } else { Vec::new() };
        for line in lines.iter().rev() {
            let named = |needle: &[u8]| line.windows(needle.len()).any(|w| w == needle);
            if !named(b"update_steps") && !named(b"USER_INPUT") {
                continue;
            }
            let Ok(Value::Object(step)) = serde_json::from_slice::<Value>(line) else {
                continue;
            };
            if str_of(&step, "status") != Some("DONE") {
                continue;
            }
            match str_of(&step, "type") {
                Some("USER_INPUT") => return Vec::new(),
                Some("PLANNER_RESPONSE") => {
                    let found = step
                        .get("tool_calls")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_object)
                        .filter(|c| str_of(c, "name") == Some("update_steps"))
                        .filter_map(|c| c.get("args").and_then(Value::as_object).and_then(plan_of))
                        .last();
                    if let Some(plan) = found {
                        return plan;
                    }
                }
                _ => {}
            }
        }
        carry = head;
        end = from;
    }
    Vec::new()
}

/// agy's tools under the names the clients already draw: a command's output
/// is shown without a tap when the step is called `Bash`, a file change's
/// diff whatever it is called. Anything else keeps agy's name.
fn tool_step(key: String, name: &str, args: &Map<String, Value>) -> Item {
    let s = |f: &str| str_of(args, f).unwrap_or("").to_owned();
    let path = [s("AbsolutePath"), s("TargetFile"), s("Path")]
        .into_iter()
        .find(|p| !p.is_empty())
        .unwrap_or_default();
    let shown = match name {
        "run_command" => "Bash",
        "view_file" | "read_file" => "Read",
        "edit_file" | "replace_file_content" | "multi_replace_file_content" => "Edit",
        "write_file" | "write_to_file" => "Write",
        "grep_search" => "Grep",
        "find_by_name" => "Glob",
        "list_dir" => "List",
        "search_web" => "WebSearch",
        "read_url_content" => "WebFetch",
        "invoke_subagent" => "Agent",
        other => other,
    };
    // agy writes its own one-line summary on most calls.
    let mut summary = s("toolSummary");
    if summary.is_empty() {
        summary = match name {
            "run_command" => lines(&s("CommandLine"))
                .first()
                .map(|l| l.to_string())
                .unwrap_or_default(),
            "grep_search" => s("Query"),
            "find_by_name" => s("Pattern"),
            "list_dir" => s("DirectoryPath")
                .rsplit('/')
                .next()
                .unwrap_or("")
                .to_owned(),
            "search_web" => s("query"),
            "read_url_content" => s("Url"),
            "invoke_subagent" => s("Role"),
            _ => path.rsplit('/').next().unwrap_or("").to_owned(),
        };
    }
    let detail = if name == "run_command" {
        s("CommandLine")
    } else if !path.is_empty() {
        path.clone()
    } else {
        take(
            &serde_json::to_string_pretty(args).unwrap_or_default(),
            DETAIL_LIMIT,
        )
    };
    let diff = match name {
        "edit_file" => line_diff::of(&s("Target"), &s("Replacement")),
        "replace_file_content" => line_diff::of(&s("TargetContent"), &s("ReplacementContent")),
        "write_file" | "write_to_file" => {
            let body = if s("Content").is_empty() {
                s("CodeContent")
            } else {
                s("Content")
            };
            lines(&body)
                .into_iter()
                .take(line_diff::MAX_LINES)
                .map(|l| DiffLine::new('+', l))
                .collect()
        }
        _ => Vec::new(),
    };
    Item::Tool {
        key,
        name: shown.into(),
        summary,
        detail,
        result: None,
        error: false,
        diff,
    }
}

/// A prompt without the wrapper agy puts around it:
/// `<USER_REQUEST>…</USER_REQUEST>` and the metadata after it.
pub fn user_text(text: &str) -> String {
    let Some(rest) = text.strip_prefix("<USER_REQUEST>") else {
        return text.to_owned();
    };
    match rest.rfind("</USER_REQUEST>") {
        Some(end) => rest[..end].trim_matches('\n').to_owned(),
        None => text.to_owned(),
    }
}

/// A tool result without agy's timestamps at the top; for a command, only
/// what it printed, and whether it exited non-zero. As agy writes it:
/// `Command exited with code 0.`, a blank line, `Command output:` and the
/// output.
pub fn result(content: &str) -> (String, bool) {
    // Line by line, which also turns a command's `\r\n` into `\n`.
    let body = lines(content)
        .into_iter()
        .skip_while(|l| l.starts_with("Created At: ") || l.starts_with("Completed At: "))
        .collect::<Vec<_>>()
        .join("\n");
    let body = body.trim();
    let code = body
        .strip_prefix("Command exited with code ")
        .and_then(|rest| {
            rest.chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
                .parse::<i64>()
                .ok()
        });
    let Some(code) = code else {
        return (body.to_owned(), false);
    };
    let output = body
        .split_once("Command output:\n")
        .map(|(_, o)| without_spinner(o))
        .unwrap_or_default();
    (
        if output.is_empty() {
            body.to_owned()
        } else {
            output
        },
        code != 0,
    )
}

/// A command that draws a spinner leaves every frame in its output as a
/// line of its own, one braille cell and a blank line each: hundreds of
/// lines of nothing. Those lines go and the blank runs they leave close up;
/// a braille character inside real text stays.
fn without_spinner(output: &str) -> String {
    let kept: Vec<&str> = lines(output)
        .into_iter()
        .filter(|l| {
            l.trim().is_empty()
                || !l
                    .chars()
                    .all(|c| c.is_whitespace() || ('\u{2800}'..='\u{28FF}').contains(&c))
        })
        .collect();
    let mut out: Vec<&str> = Vec::new();
    let mut blanks = 0;
    for l in kept {
        if l.trim().is_empty() {
            blanks += 1;
            if blanks > 1 {
                continue;
            }
        } else {
            blanks = 0;
        }
        out.push(l);
    }
    out.join("\n").trim().to_owned()
}

#[cfg(test)]
mod tests {
    fn plan_call(index: i64, steps: &[(&str, &str)]) -> String {
        step(index, "PLANNER_RESPONSE", "DONE", json!({ "tool_calls": [{ "name": "update_steps", "args": {
            "steps": steps.iter().map(|(t, s)| json!({ "title": t, "status": s })).collect::<Vec<_>>() } }] }))
    }

    fn titles(t: &AgyTranscript) -> Vec<(String, String)> {
        t.plan().iter().map(|s| (s.title.clone(), s.status.clone())).collect()
    }

    #[test]
    fn a_message_carries_when_it_was_sent_and_when_the_last_turn_ended() {
        let mut t = AgyTranscript::new();
        t.accept(&step(1, "USER_INPUT", "DONE", json!({ "content": "<USER_REQUEST>go</USER_REQUEST>", "created_at": "2026-11-05T14:00:00Z" })));
        t.accept(&step(2, "PLANNER_RESPONSE", "DONE", json!({ "content": "done", "created_at": "2026-11-05T14:03:12Z" })));
        t.accept(&step(3, "USER_INPUT", "DONE", json!({ "content": "<USER_REQUEST>next</USER_REQUEST>", "created_at": "2026-11-05T16:00:00Z" })));
        let stamps: Vec<_> = t
            .items()
            .iter()
            .filter_map(|i| match i {
                Item::User { at, previous_at, cache_expired, .. } => Some((*at, *previous_at, *cache_expired)),
                _ => None,
            })
            .collect();
        let p = |s: &str| parse_iso(s);
        assert_eq!(
            stamps,
            vec![
                (p("2026-11-05T14:00:00Z"), None, None),
                (p("2026-11-05T16:00:00Z"), p("2026-11-05T14:03:12Z"), None),
            ]
        );
        assert_eq!(t.said().last_at, p("2026-11-05T16:00:00Z"));
    }

    #[test]
    fn the_plan_is_the_latest_update_until_the_person_speaks() {
        let mut t = AgyTranscript::new();
        t.accept(&step(1, "USER_INPUT", "DONE", json!({ "content": "<USER_REQUEST>go</USER_REQUEST>" })));
        assert!(t.plan().is_empty());
        t.accept(&plan_call(2, &[("A", "in_progress"), ("B", "pending")]));
        t.accept(&step(3, "GENERIC", "DONE", json!({ "content": "OK" })));
        t.accept(&plan_call(4, &[("A", "done"), ("B", "in_progress")]));
        assert_eq!(titles(&t), vec![("A".into(), "done".into()), ("B".into(), "in_progress".into())]);
        // A rewind to before the second update brings the first back.
        t.accept(&step(4, "GENERIC", "DONE", json!({ "content": "x" })));
        assert_eq!(titles(&t)[0], ("A".into(), "in_progress".into()));
        t.accept(&step(5, "USER_INPUT", "DONE", json!({ "content": "<USER_REQUEST>next</USER_REQUEST>" })));
        assert!(t.plan().is_empty());
    }

    #[test]
    fn a_plan_set_before_the_first_read_is_looked_back_for() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let mut lines = vec![
            step(1, "USER_INPUT", "DONE", json!({ "content": "<USER_REQUEST>go</USER_REQUEST>" })),
            plan_call(2, &[("Scaffold", "in_progress"), ("Ship", "pending")]),
        ];
        // Enough calls after it to cross more than one chunk.
        let big = "x".repeat(300_000);
        for i in 3..12 {
            lines.push(step(i, "GENERIC", "DONE", json!({ "content": big })));
        }
        let text = lines.iter().map(|l| format!("{l}\n")).collect::<String>();
        std::fs::write(&path, &text).unwrap();
        // The first read starts at the last line only.
        let start = text[..text.len() - 1].rfind('\n').unwrap() as u64 + 1;
        let mut t = AgyTranscript::new();
        t.accept(lines.last().unwrap());
        t.look_back(&path, start);
        assert_eq!(titles(&t), vec![("Scaffold".into(), "in_progress".into()), ("Ship".into(), "pending".into())]);
        // The person spoke after it: no plan.
        lines.insert(5, step(5, "USER_INPUT", "DONE", json!({ "content": "<USER_REQUEST>stop</USER_REQUEST>" })));
        let text = lines.iter().map(|l| format!("{l}\n")).collect::<String>();
        std::fs::write(&path, &text).unwrap();
        let start = text[..text.len() - 1].rfind('\n').unwrap() as u64 + 1;
        let mut t = AgyTranscript::new();
        t.accept(lines.last().unwrap());
        t.look_back(&path, start);
        assert!(t.plan().is_empty());
    }

    use super::*;
    use serde_json::json;

    /// Step shapes from agy 1.4.12's exports on this machine, 2026-11-05.
    fn step(index: i64, kind: &str, status: &str, extra: Value) -> String {
        let mut v = json!({ "step_index": index, "type": kind, "status": status, "created_at": "2026-11-05T14:53:57Z" });
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        v.to_string()
    }

    fn user(i: i64, text: &str) -> String {
        step(
            i,
            "USER_INPUT",
            "DONE",
            json!({ "content": format!("<USER_REQUEST>\n{text}\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is: 2026-11-05T22:53:57+08:00.\n</ADDITIONAL_METADATA>") }),
        )
    }

    fn command(i: i64, line: &str, summary: &str) -> String {
        step(
            i,
            "PLANNER_RESPONSE",
            "DONE",
            json!({ "input_tokens": 2873, "cache_read_tokens": 101439, "content": "",
            "tool_calls": [{ "name": "run_command", "args": { "CommandLine": line, "WaitMsBeforeAsync": 10000, "toolSummary": summary } }] }),
        )
    }

    fn output(i: i64, code: i32, printed: &str) -> String {
        step(
            i,
            "GENERIC",
            "DONE",
            json!({ "content": format!("Created At: 2026-10-25T15:08:19+08:00\nCompleted At: 2026-10-25T15:08:19+08:00\nCommand exited with code {code}.\n\nCommand output:\n{printed}") }),
        )
    }

    fn answer(i: i64, text: &str) -> String {
        step(
            i,
            "PLANNER_RESPONSE",
            "DONE",
            json!({ "input_tokens": 3000, "cache_read_tokens": 104313, "content": text }),
        )
    }

    fn read(lines: &[String]) -> AgyTranscript {
        let mut t = AgyTranscript::new();
        for l in lines {
            t.accept(l);
        }
        t
    }

    fn texts(t: &AgyTranscript) -> Vec<String> {
        t.items()
            .iter()
            .map(|i| match i {
                Item::User { text, .. } | Item::Agent { text, .. } => text.clone(),
                Item::Tool { name, .. } => format!("[{name}]"),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn a_turn_reads_as_prompt_command_and_answer() {
        let t = read(&[
            user(0, "现在查询的频率是多少呀？"),
            step(
                1,
                "SYSTEM_MESSAGE",
                "DONE",
                json!({ "content": "The following is a <SYSTEM_MESSAGE> not actually sent by the user." }),
            ),
            command(2, "ls -la", "List the folder"),
            output(3, 0, "total 448\n.git"),
            answer(4, "每 **三秒** 一次。"),
        ]);
        assert_eq!(
            texts(&t),
            vec!["现在查询的频率是多少呀？", "[Bash]", "每 **三秒** 一次。"]
        );
        let Item::Tool {
            summary,
            detail,
            result,
            error,
            ..
        } = &t.items()[1]
        else {
            panic!()
        };
        assert_eq!(
            (summary.as_str(), detail.as_str(), result.as_deref(), *error),
            ("List the folder", "ls -la", Some("total 448\n.git"), false)
        );
        assert_eq!(t.said().context_tokens, Some(107_313));
        assert_eq!(t.said().model, None);
    }

    #[test]
    fn a_request_that_found_the_cache_gone_is_counted_on_its_turn() {
        let cold = |i| {
            step(
                i,
                "PLANNER_RESPONSE",
                "DONE",
                json!({ "input_tokens": 170_000, "cache_read_tokens": 0, "content": "late" }),
            )
        };
        let t = read(&[
            // A new conversation: its first two requests both read nothing
            // (seen on the owner's, 2026-11-30), which is a cache still
            // being made, not one lost.
            user(0, "a"),
            cold(1),
            cold(2),
            answer(3, "one"),
            user(4, "b"),
            // Later the whole conversation is sent again: lost. The request
            // after it reads nothing too, and that is the same loss.
            cold(5),
            cold(6),
            answer(7, "two"),
            user(8, "c"),
        ]);
        let lost: Vec<_> = t
            .items()
            .iter()
            .filter_map(|i| match i {
                Item::User { previous_turn, .. } => Some(previous_turn.as_ref().map(|p| p.cache_lost)),
                _ => None,
            })
            .collect();
        assert_eq!(lost, vec![None, Some(0), Some(1)]);
    }

    #[test]
    fn a_cache_gone_after_a_long_pause_is_not_counted() {
        let at = |i, when: &str, read| {
            step(
                i,
                "PLANNER_RESPONSE",
                "DONE",
                json!({ "input_tokens": 160_000 - read, "cache_read_tokens": read, "content": "x", "created_at": when }),
            )
        };
        let t = read(&[
            user(0, "a"),
            at(1, "2026-12-07T14:50:00Z", 0),
            at(2, "2026-12-07T14:50:10Z", 150_000),
            user(3, "b"),
            // Two days on: lapsed as it should.
            at(4, "2026-12-09T09:59:56Z", 0),
            at(5, "2026-12-09T10:00:05Z", 150_000),
            user(6, "c"),
            // 26 minutes on: news.
            at(7, "2026-12-09T10:26:27Z", 0),
            user(8, "d"),
        ]);
        let lost: Vec<_> = t
            .items()
            .iter()
            .filter_map(|i| match i {
                Item::User { previous_turn, .. } => Some(previous_turn.as_ref().map(|p| p.cache_lost)),
                _ => None,
            })
            .collect();
        assert_eq!(lost, vec![None, Some(0), Some(0), Some(1)]);
    }

    #[test]
    fn each_model_keeps_its_own_cache_and_the_reply_names_its_model() {
        // The owner's conversation, 2026-12-09, Orchestrator (Neon): Neon
        // plans, Hydrogen executes, and each reads back its own cache.
        let ask = |i, model: &str, when: &str, sent: u64, read: u64, text: &str| {
            step(
                i,
                "PLANNER_RESPONSE",
                "DONE",
                json!({ "model": model, "input_tokens": sent - read, "cache_read_tokens": read,
                        "content": text, "created_at": when }),
            )
        };
        let (n, h) = ("gemini-4-neon-high", "gemini-4-hydrogen-high");
        let t = read(&[
            user(0, "a"),
            ask(1, n, "2026-12-09T04:41:00Z", 470_000, 0, ""),
            ask(2, n, "2026-12-09T04:41:30Z", 472_000, 469_000, ""),
            ask(3, h, "2026-12-09T04:41:50Z", 419_000, 0, ""),
            ask(4, h, "2026-12-09T04:42:24Z", 421_000, 418_000, "done"),
            user(5, "b"),
            // 77 minutes on: both caches lapsed as they should.
            ask(6, n, "2026-12-09T05:59:00Z", 478_000, 0, ""),
            ask(7, n, "2026-12-09T05:59:38Z", 488_000, 481_000, ""),
            // Hydrogen's own last request was 78 minutes ago: not a loss,
            // though Neon's, 22 s ago, was warm.
            ask(8, h, "2026-12-09T06:00:00Z", 436_000, 0, ""),
            ask(9, h, "2026-12-09T06:00:25Z", 438_000, 435_000, "two"),
            user(10, "c"),
            // 15 s after a warm Hydrogen request, only the system prompt,
            // right after agy inserted a system message: content changed,
            // the cache is alive, not a loss.
            ask(11, h, "2026-12-09T06:00:40Z", 439_000, 19_017, ""),
            // Neon after Hydrogen reads back its own.
            ask(12, n, "2026-12-09T06:00:54Z", 496_000, 488_000, "summary"),
            // Hydrogen, 80 s after its own warm request, reads nothing: lost.
            ask(13, h, "2026-12-09T06:02:00Z", 440_000, 0, ""),
            user(14, "d"),
        ]);
        let turns: Vec<_> = t
            .items()
            .iter()
            .filter_map(|i| match i {
                Item::User { previous_turn: Some(p), .. } => Some((p.cache_lost, p.reply_model.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            turns,
            vec![
                (0, Some(h.to_string())),
                (0, Some(h.to_string())),
                (1, Some(n.to_string())),
            ]
        );
    }

    #[test]
    fn the_request_after_a_compaction_starts_cold() {
        let ask = |i, when: &str, sent: u64, read: u64| {
            step(
                i,
                "PLANNER_RESPONSE",
                "DONE",
                json!({ "model": "gemini-4-neon-high", "input_tokens": sent - read, "cache_read_tokens": read,
                        "content": "x", "created_at": when }),
            )
        };
        let t = read(&[
            user(0, "a"),
            ask(1, "2026-12-09T04:00:00Z", 527_000, 0),
            ask(2, "2026-12-09T04:00:20Z", 530_000, 527_000),
            step(3, "CHECKPOINT", "DONE", json!({ "content": "# Resuming from a compaction\n" })),
            ask(4, "2026-12-09T04:00:40Z", 26_444, 0),
            ask(5, "2026-12-09T04:00:50Z", 65_277, 26_445),
            user(6, "b"),
        ]);
        let lost: Vec<_> = t
            .items()
            .iter()
            .filter_map(|i| match i {
                Item::User { previous_turn: Some(p), .. } => Some(p.cache_lost),
                _ => None,
            })
            .collect();
        assert_eq!(lost, vec![0]);
    }

    #[test]
    fn results_land_on_their_calls_in_order_and_a_failed_command_is_an_error() {
        let t = read(&[
            step(
                0,
                "PLANNER_RESPONSE",
                "DONE",
                json!({ "content": "", "tool_calls": [
                { "name": "run_command", "args": { "CommandLine": "false" } },
                { "name": "edit_file", "args": { "Path": "/w/a.txt", "Target": "old", "Replacement": "new" } }] }),
            ),
            output(1, 1, "boom"),
            step(
                2,
                "GENERIC",
                "DONE",
                json!({ "content": "Created At: x\nCompleted At: y\nMade 1 replacement in /w/a.txt starting at line 15 (+1/-1 lines)." }),
            ),
        ]);
        let [Item::Tool {
            result: r1,
            error: e1,
            ..
        }, Item::Tool {
            name,
            summary,
            diff,
            result: r2,
            ..
        }] = t.items()
        else {
            panic!()
        };
        assert_eq!((r1.as_deref(), *e1), (Some("boom"), true));
        assert_eq!((name.as_str(), summary.as_str()), ("Edit", "a.txt"));
        assert_eq!(
            diff,
            &vec![DiffLine::new('-', "old"), DiffLine::new('+', "new")]
        );
        assert!(r2.as_deref().unwrap().starts_with("Made 1 replacement"));
    }

    #[test]
    fn a_spinner_leaves_no_lines_in_a_commands_output() {
        let t = read(&[
            command(0, "gh run watch", "Watch"),
            output(
                1,
                0,
                "\n\n\u{28fe}\n\n\u{28fd}\n\n\n\u{28fb}\n\nrun 123 completed\n\u{28ff} done",
            ),
        ]);
        let Item::Tool { result, .. } = &t.items()[0] else {
            panic!()
        };
        assert_eq!(result.as_deref(), Some("run 123 completed\n\u{28ff} done"));
    }

    #[test]
    fn a_rewind_drops_every_step_from_where_it_restarts() {
        // As in a real export: step 583 written again after 593.
        let t = read(&[
            user(583, "第一次问"),
            answer(584, "第一次答"),
            command(592, "ls", "List"),
            output(593, 0, "x"),
            user(583, "改过的问题"),
            answer(584, "新的回答"),
        ]);
        assert_eq!(texts(&t), vec!["改过的问题", "新的回答"]);
    }

    #[test]
    fn a_step_written_twice_or_after_an_invalid_one_is_shown_once() {
        let t = read(&[
            command(9, "ls", "List"),
            step(
                11,
                "GENERIC",
                "INVALID",
                json!({ "content": "Created At: x" }),
            ),
            output(10, 0, "one"),
            answer(12, "done"),
            answer(12, "done"),
        ]);
        assert_eq!(t.items().len(), 2);
        let Item::Tool { result, .. } = &t.items()[0] else {
            panic!()
        };
        assert_eq!(result.as_deref(), Some("one"));
    }

    #[test]
    fn a_running_step_is_not_shown_and_an_image_is_named() {
        let t = read(&[
            step(
                0,
                "USER_INPUT",
                "DONE",
                json!({ "content": "<USER_REQUEST>\n看这张图\n</USER_REQUEST>",
                "media": [{ "mime_type": "image/png", "uri": "/h/.gemini/antigravity-cli/brain/x/.user_uploaded/uploaded_media_0.png" }] }),
            ),
            command(1, "sleep 100", "Wait"),
            step(
                2,
                "GENERIC",
                "RUNNING",
                json!({ "content": "Created At: x\nCommand is running" }),
            ),
        ]);
        assert_eq!(texts(&t)[0], "看这张图\n[1 image]");
        let Item::Tool { result, .. } = &t.items()[1] else {
            panic!()
        };
        assert_eq!(result, &None);
    }

    #[test]
    fn a_prompt_loses_agys_wrapper() {
        assert_eq!(
            user_text(
                "<USER_REQUEST>\nhi\n</USER_REQUEST>\n<ADDITIONAL_METADATA>x</ADDITIONAL_METADATA>"
            ),
            "hi"
        );
        assert_eq!(user_text("plain"), "plain");
    }
}
