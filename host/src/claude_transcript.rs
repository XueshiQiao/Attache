//! Reads a Claude Code transcript (`~/.claude/projects/…/<session>.jsonl`)
//! into rows, one record at a time.
//!
//! Ported from the phone's `ClaudeTranscript.kt`, whose rules are the
//! desktop app's `ClaudeTranscript.swift`, written from a census of real
//! transcripts. It keeps their bias: dropping something the person said is
//! silent and much worse than showing a line of noise, so every exclusion is
//! a named record kind, never a pattern.
//!
//! - A message typed while the agent works is `type: attachment`,
//!   `attachment.type == queued_command`, and only `origin.kind == human`
//!   separates it from the harness's own notifications. The same message is
//!   also written as `queue-operation`, two to four times; those are ignored.
//! - Most `type: user` records are tool results, not the person.
//! - A tool's result can come in a later line than its call, so earlier
//!   history is read by reading again from further back, not patched in.

use crate::chat::{judge_cache, line_diff, lines, take, Before, DiffLine, Sent, Item, Said, Transcript, Turn};
use crate::time::{parse_iso, parse_iso_ms};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

const RESULT_LIMIT: usize = 4_000;
const DETAIL_LIMIT: usize = 4_000;
const RELAYED_FROM_ANOTHER_AGENT: &str = "Another Claude session sent a message";
/// Machine-written bodies wearing a user record, by name; counted across
/// 408 transcripts by the desktop app.
const MACHINE_ENVELOPES: [&str; 2] = ["<task-notification", "<system-reminder"];

#[derive(Default)]
pub struct ClaudeTranscript {
    items: Vec<Item>,
    /// Where each tool call sits in `items`, so its result lands on it.
    steps: HashMap<String, usize>,
    said: Said,
    continued_in: Option<String>,
    /// The conversation the messages being read were copied from.
    forked_from: Option<String>,
    /// The time on the record being read.
    at: Option<u64>,
    at_ms: Option<u64>,
    /// The person's messages so far, counting those before the window.
    people: u64,
    /// The running turn: its requests by id (usage, start, last record),
    /// in the order they went out, and the rest of its counts.
    requests: Vec<(String, Request)>,
    started: HashMap<String, u64>,
    /// Each model's last request before the running turn, which its next
    /// is judged against (`chat::judge_cache`): each model has a cache of
    /// its own, so a `/model` switch and back is not a loss.
    before: HashMap<String, Before>,
    /// A compaction was read and no request has followed it yet.
    compacted: bool,
    turn: Turn,
    files: HashSet<String>,
}

/// One request to the model, as its records say. Every record of a reply
/// repeats the request's usage, so it is kept once, by id, never summed.
#[derive(Default)]
struct Request {
    input: u64,
    cache_read: u64,
    cache_write: u64,
    output: u64,
    thinking: u64,
    write_1h: u64,
    fast: bool,
    model: String,
    start_ms: Option<u64>,
    end_ms: Option<u64>,
    /// The first request after a compaction: judged like a conversation's
    /// first (`chat::judge_cache`).
    after_compaction: bool,
}

impl Request {
    /// Everything the request sent: fresh, read from the cache and written.
    fn sent(&self) -> u64 {
        self.input + self.cache_read + self.cache_write
    }

    fn judged(&self) -> Sent {
        Sent { sent: self.sent(), read: self.cache_read, start_ms: self.start_ms, end_ms: self.end_ms }
    }
}

impl ClaudeTranscript {
    pub fn new() -> Self {
        Self::default()
    }

    fn read(&mut self, line: &str) {
        let Ok(Value::Object(root)) = serde_json::from_str::<Value>(line) else {
            return;
        };
        // A copy (`fork`, or Claude's own /branch) says on each message where
        // it is from; the first record that does not is where it goes on by
        // itself. Both write one right after the last message copied.
        match root.get("forkedFrom").and_then(|from| from.get("sessionId")).and_then(Value::as_str) {
            Some(other_id) => self.forked_from = Some(other_id.to_owned()),
            None => {
                if let Some(other_id) = self.forked_from.take() {
                    self.items.push(Item::Note {
                        key: format!("fork-{other_id}"),
                        text: "Forked from another conversation".into(),
                        conversation: Some(other_id),
                    });
                }
            }
        }
        // A subagent's conversation belongs to whatever spawned it.
        if bool_of(&root, "isSidechain") {
            return;
        }
        let uuid = str_of(&root, "uuid")
            .map(str::to_owned)
            .unwrap_or_else(|| format!("line-{}", self.items.len()));
        let stamp = str_of(&root, "timestamp");
        self.at = stamp.and_then(parse_iso);
        self.at_ms = stamp.and_then(parse_iso_ms);
        let kind = str_of(&root, "type").unwrap_or("");
        match kind {
            "attachment" => self.interjection(&root, &uuid),
            "user" => self.user(&root, &uuid),
            "assistant" => self.assistant(&root, &uuid),
            // A slash command and what it printed, as Claude Code 2.1 writes
            // them: `system` records with subtype `local_command`.
            // The conversation was compacted: what follows is a summary no
            // cache holds, so the next request starts cold. Seen on the
            // owner's, 2026-12-09: the first request after an idle
            // compaction, 58 minutes after the last, read back the 15k system
            // prompt and wrote the 37k summary — the cache was alive, the
            // content was new — and was marked "cache lost".
            "system" if str_of(&root, "subtype") == Some("compact_boundary") => {
                self.compacted = true;
            }
            "system" if str_of(&root, "subtype") == Some("local_command") => {
                let content = str_of(&root, "content").unwrap_or("").to_owned();
                self.said_text(&content, &uuid)
            }
            // The request going out, on the main thread: when the prompt
            // cache was last refreshed.
            "api-request" if str_of(&root, "querySource") == Some("repl_main_thread") => {
                if let Some(at) = self.at {
                    self.said.last_request_at = Some(at);
                }
                // A reply names the request it answers (`requestRef`), so
                // its length runs from here. Measured on 247 replies of one
                // transcript: every one matched.
                if let (Some(id), Some(ms)) = (str_of(&root, "id"), self.at_ms) {
                    self.started.insert(id.to_owned(), ms);
                }
            }
            // The session handed on (to a background process, 2.1.311): the
            // rest of this conversation is in another file.
            "continued-in" => {
                if let Some(next) = str_of(&root, "continuedInSessionId") {
                    self.continued_in = Some(next.to_owned());
                }
            }
            // queue-operation, file-history-snapshot, mode, last-prompt,
            // ai-title and the rest of the bookkeeping: nothing anybody said.
            _ => {}
        }
        // Only what the person and the agent wrote moves the conversation;
        // bookkeeping is written at odd moments — a queue-operation the
        // instant something is typed mid-turn — and would end a turn early.
        // Claude Code also writes while nobody is there, and that would end
        // the turn late: `away_summary` about three minutes after the person
        // left, and an idle compaction's boundary, summary and notice an
        // hour after the last reply — measured on a turn that took 70 s and
        // was shown as 56m54s, ending at the compaction.
        let moves = match kind {
            "user" => !bool_of(&root, "isCompactSummary"),
            "assistant" => true,
            "system" => str_of(&root, "subtype") == Some("local_command"),
            _ => false,
        };
        if moves && self.at.is_some() {
            self.said.last_at = self.at;
        }
    }

    /// The person's message, stamped with when it was sent, when the
    /// conversation last moved before it, and whether the prompt cache had
    /// lapsed by then.
    fn person(&mut self, key: &str, text: String, queued: bool) {
        let cache_expired = match (self.at, self.said.last_request_at) {
            (Some(at), Some(last)) => {
                Some(at.saturating_sub(last) > self.said.cache_ttl.unwrap_or(300))
            }
            _ => None,
        };
        self.people += 1;
        // A message sent inside a turn (queued) is answered as part of it;
        // only one sent outside starts the next.
        let previous_turn = if queued {
            None
        } else {
            let t = self.turn_so_far();
            for (_, r) in &self.requests {
                if r.after_compaction {
                    self.before.clear();
                }
                let next = judge_cache(self.before.get(&r.model).copied(), r.judged()).1;
                self.before.insert(r.model.clone(), next);
            }
            self.requests.clear();
            self.started.clear();
            self.files.clear();
            self.turn = Turn::default();
            (t.requests > 0).then_some(t)
        };
        self.items.push(Item::User {
            key: key.into(),
            text,
            queued,
            at: self.at,
            previous_at: self.said.last_at,
            cache_expired,
            number: Some(self.people),
            previous_turn,
        });
    }

    /// The running turn's counts, its requests summed.
    fn turn_so_far(&self) -> Turn {
        let mut t = self.turn.clone();
        t.requests = self.requests.len() as u64;
        t.files = self.files.len() as u64;
        let mut before = self.before.clone();
        for (_, r) in &self.requests {
            if r.after_compaction {
                before.clear();
            }
            let next = t.count_cache(before.get(&r.model).copied(), r.judged());
            before.insert(r.model.clone(), next);
            t.input += r.sent();
            t.cache_read += r.cache_read;
            t.cache_write += r.cache_write;
            t.output += r.output;
            t.thinking += r.thinking;
            if let Some(p) = crate::prices::price(&r.model) {
                let usage = crate::prices::Usage {
                    input: r.input,
                    output: r.output,
                    write: r.cache_write,
                    write_1h: r.write_1h,
                    read: r.cache_read,
                    fast: r.fast,
                };
                t.cost_usd = Some(t.cost_usd.unwrap_or(0.0) + p.cost(&usage));
            }
            if let (Some(a), Some(b)) = (r.start_ms, r.end_ms) {
                if b > a {
                    t.timed_output += r.output;
                    t.model_ms += b - a;
                }
            }
        }
        t
    }

    /// A reply's record: its request's usage, and how far it has got.
    fn count_request(&mut self, root: &Map<String, Value>, model: &str, usage: &Map<String, Value>) {
        let Some(id) = str_of(root, "requestRef").or_else(|| str_of(root, "requestId")) else {
            return;
        };
        let n = |k: &str| usage.get(k).and_then(Value::as_u64).unwrap_or(0);
        let start = str_of(root, "requestRef").and_then(|r| self.started.get(r).copied());
        let i = match self.requests.iter().position(|(k, _)| k == id) {
            Some(i) => i,
            None => {
                let after_compaction = std::mem::take(&mut self.compacted);
                self.requests.push((id.to_owned(), Request { after_compaction, ..Request::default() }));
                self.requests.len() - 1
            }
        };
        let r = &mut self.requests[i].1;
        r.input = n("input_tokens");
        r.cache_read = n("cache_read_input_tokens");
        r.cache_write = n("cache_creation_input_tokens");
        r.output = n("output_tokens");
        r.thinking = usage
            .get("output_tokens_details")
            .and_then(Value::as_object)
            .and_then(|d| d.get("thinking_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        r.write_1h = usage
            .get("cache_creation")
            .and_then(Value::as_object)
            .and_then(|c| c.get("ephemeral_1h_input_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        r.fast = str_of(usage, "speed") == Some("fast");
        r.model = model.to_owned();
        r.start_ms = r.start_ms.or(start);
        if self.at_ms.is_some() {
            r.end_ms = self.at_ms;
        }
    }

    fn interjection(&mut self, root: &Map<String, Value>, uuid: &str) {
        let Some(a) = root.get("attachment").and_then(Value::as_object) else {
            return;
        };
        if str_of(a, "type") != Some("queued_command") {
            return;
        }
        if a.get("origin")
            .and_then(Value::as_object)
            .and_then(|o| str_of(o, "kind"))
            != Some("human")
        {
            return;
        }
        let prompt = str_of(a, "prompt").unwrap_or("").trim();
        if !prompt.is_empty() {
            self.person(uuid, prompt.into(), true);
        }
    }

    fn user(&mut self, root: &Map<String, Value>, uuid: &str) {
        if bool_of(root, "isCompactSummary") {
            self.items.push(Item::Note {
                key: uuid.into(),
                text: "Earlier conversation was compacted".into(),
                conversation: None,
            });
            return;
        }
        // Skill preambles and the rest of what the harness writes in the
        // user's name; Claude Code marks them itself.
        if bool_of(root, "isMeta") {
            return;
        }
        let Some(message) = root.get("message").and_then(Value::as_object) else {
            return;
        };
        let text = match message.get("content") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Array(blocks)) => {
                if self.attach_results(blocks) {
                    return;
                }
                text_of(blocks)
            }
            _ => return,
        };
        self.said_text(&text, uuid);
    }

    /// A body written in the person's name: what they typed, a command, or
    /// what a command printed.
    fn said_text(&mut self, text: &str, uuid: &str) {
        let mut body = text.trim().to_owned();
        if body.is_empty()
            || body.starts_with("[Image:")
            || body.starts_with(RELAYED_FROM_ANOTHER_AGENT)
        {
            return;
        }
        // What a slash command or a `!` command printed, written right after
        // it; for /usage, /context or /model it is the whole answer.
        if let Some(out) = command_output(&body, uuid) {
            if let Item::Output { text, .. } = &out {
                if let Some((model, effort)) = switched_to(text) {
                    if model.is_some() {
                        self.said.switched_model = model;
                        self.said.switched_effort = None;
                    }
                    if effort.is_some() {
                        self.said.switched_effort = effort;
                    }
                }
                if !text.is_empty() && text != "(no content)" {
                    self.items.push(out);
                }
            }
            return;
        }
        if MACHINE_ENVELOPES.iter().any(|e| body.starts_with(e)) {
            return;
        }
        if body.starts_with('<') {
            let command = tag("command-name", &body);
            let shell = tag("bash-input", &body);
            if !command.is_empty() {
                let args = tag("command-args", &body);
                body = if args.is_empty() {
                    command
                } else {
                    format!("{command} {args}")
                };
            } else if !shell.is_empty() {
                body = format!("!{shell}");
            } else if body.starts_with("<bash-input>") && body.contains("</bash-input>") {
                return;
            }
        }
        // `[Request interrupted by user]` survives on purpose: the person
        // stopping the agent is a real turn, often the most important one.
        if body.starts_with("[Request interrupted") {
            self.turn.interrupted = true;
            self.items.push(Item::Note {
                key: uuid.into(),
                text: "Interrupted".into(),
                conversation: None,
            });
        } else {
            self.person(uuid, body, false);
        }
    }

    /// Tool results come back as user-role records. Each is folded into the
    /// step that asked for it; true when the record held any.
    fn attach_results(&mut self, blocks: &[Value]) -> bool {
        let mut any = false;
        for block in blocks.iter().filter_map(Value::as_object) {
            if str_of(block, "type") != Some("tool_result") {
                continue;
            }
            any = true;
            let Some(&index) = str_of(block, "tool_use_id").and_then(|id| self.steps.get(id))
            else {
                continue;
            };
            let text = match block.get("content") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Array(c)) => text_of(c),
                _ => String::new(),
            };
            if let Some(Item::Tool { result, error, .. }) = self.items.get_mut(index) {
                *result = Some(take(&text, RESULT_LIMIT));
                *error = bool_of(block, "is_error");
                if *error {
                    self.turn.tools_failed += 1;
                }
            }
        }
        any
    }

    fn assistant(&mut self, root: &Map<String, Value>, uuid: &str) {
        let Some(message) = root.get("message").and_then(Value::as_object) else {
            return;
        };
        // Claude Code's `<synthetic>` stand-ins carry no real model.
        if let Some(model) =
            str_of(message, "model").filter(|m| !m.is_empty() && !m.starts_with('<'))
        {
            self.said.model = Some(model.to_owned());
            self.said.switched_model = None;
            self.said.switched_effort = None;
            if let Some(effort) = str_of(root, "effort").filter(|e| !e.is_empty()) {
                self.said.effort = Some(effort.to_owned());
            }
            if let Some(v) = str_of(root, "version") {
                self.said.version = Some(v.to_owned());
            }
            if let Some(u) = message.get("usage").and_then(Value::as_object) {
                self.count_request(root, model, u);
                // What was sent is what the window holds: fresh input, plus
                // what was read from the cache and what was written to it.
                let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
                let in_window = n("input_tokens")
                    + n("cache_read_input_tokens")
                    + n("cache_creation_input_tokens");
                if in_window > 0 {
                    self.said.context_tokens = Some(in_window);
                }
                if let Some(c) = u.get("cache_creation").and_then(Value::as_object) {
                    let n = |k: &str| c.get(k).and_then(Value::as_u64).unwrap_or(0);
                    if n("ephemeral_1h_input_tokens") > 0 {
                        self.said.cache_ttl = Some(3600);
                    } else if n("ephemeral_5m_input_tokens") > 0 {
                        self.said.cache_ttl = Some(300);
                    }
                }
            }
            if self.said.last_request_at.is_none() {
                self.said.last_request_at = str_of(root, "timestamp").and_then(parse_iso);
            }
        }
        let Some(content) = message.get("content").and_then(Value::as_array) else {
            return;
        };
        for (i, block) in content.iter().enumerate() {
            let Some(block) = block.as_object() else {
                continue;
            };
            let key = format!("{uuid}-{i}");
            match str_of(block, "type").unwrap_or("") {
                "text" => {
                    let t = str_of(block, "text").unwrap_or("").trim();
                    if !t.is_empty() {
                        if let Some(m) = str_of(message, "model").filter(|m| !m.is_empty() && !m.starts_with('<')) {
                            self.turn.reply_model = Some(m.to_owned());
                        }
                        self.items.push(Item::Agent {
                            key,
                            text: t.into(),
                        });
                    }
                }
                // Current Claude Code writes its thinking redacted: the text
                // is empty and only the signature is kept, so an empty one is
                // not worth a row. A thinking block that does carry text is
                // not thinking at all but narration — a line written to the
                // person along the way, sometimes the answer to a message
                // they sent mid-turn — and folding it away with the work hid
                // it. Measured 2026-11-15 over 600 local transcripts: of
                // 19,932 thinking blocks, every one with text (3,172) has
                // `narration` as the kind inside its signature, and every
                // one marked `thinking` (16,757) is empty. The signature's
                // format is not published, so the rule keys off the text and
                // not off it: should real thinking ever be written out
                // again, the cost is that it shows, never that a line hides.
                "thinking" => {
                    let t = str_of(block, "thinking").unwrap_or("").trim();
                    if !t.is_empty() {
                        self.items.push(Item::Narration {
                            key,
                            text: t.into(),
                        });
                    }
                }
                "tool_use" => {
                    let empty = Map::new();
                    let input = block
                        .get("input")
                        .and_then(Value::as_object)
                        .unwrap_or(&empty);
                    let step = tool_step(key, str_of(block, "name").unwrap_or(""), input);
                    if let Some(id) = str_of(block, "id").filter(|s| !s.is_empty()) {
                        self.steps.insert(id.to_owned(), self.items.len());
                    }
                    self.turn.tools += 1;
                    if let Item::Tool { diff, summary, .. } = &step {
                        if !diff.is_empty() {
                            self.turn.count_diff(diff);
                            self.files.insert(summary.clone());
                        }
                    }
                    self.items.push(step);
                }
                _ => {}
            }
        }
    }
}

impl Transcript for ClaudeTranscript {
    fn accept(&mut self, line: &str) {
        self.read(line);
    }

    fn items(&self) -> &[Item] {
        &self.items
    }

    fn said(&self) -> Said {
        let mut said = self.said.clone();
        let t = self.turn_so_far();
        said.turn = (t.requests > 0).then_some(t);
        said
    }

    fn count_from(&mut self, people_before: u64) {
        self.people = people_before;
    }

    fn continued_in(&self) -> Option<String> {
        self.continued_in.clone()
    }
}

fn tool_step(key: String, name: &str, input: &Map<String, Value>) -> Item {
    let s = |f: &str| str_of(input, f).unwrap_or("").to_owned();
    let file_name = || s("file_path").rsplit('/').next().unwrap_or("").to_owned();
    let summary = match name {
        "Bash" => {
            let d = s("description");
            if d.is_empty() {
                lines(&s("command"))
                    .first()
                    .map(|l| l.to_string())
                    .unwrap_or_default()
            } else {
                d
            }
        }
        "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => file_name(),
        "Grep" | "Glob" => s("pattern"),
        "Task" | "Agent" => s("description"),
        "WebFetch" => s("url"),
        "WebSearch" => s("query"),
        "TodoWrite" => "Updated the plan".into(),
        _ => String::new(),
    };
    let detail = match name {
        "Bash" => s("command"),
        "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => s("file_path"),
        _ => take(
            &serde_json::to_string_pretty(input).unwrap_or_default(),
            DETAIL_LIMIT,
        ),
    };
    let diff = match name {
        "Edit" => line_diff::of(&s("old_string"), &s("new_string")),
        "Write" => lines(&s("content"))
            .into_iter()
            .take(line_diff::MAX_LINES)
            .map(|l| DiffLine::new('+', l))
            .collect(),
        "MultiEdit" => {
            let mut out = Vec::new();
            for (i, e) in input
                .get("edits")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_object)
                .enumerate()
            {
                if i > 0 {
                    out.push(DiffLine::new('…', ""));
                }
                out.extend(line_diff::of(
                    str_of(e, "old_string").unwrap_or(""),
                    str_of(e, "new_string").unwrap_or(""),
                ));
            }
            out
        }
        _ => Vec::new(),
    };
    Item::Tool {
        key,
        name: name.into(),
        summary,
        detail,
        result: None,
        error: false,
        diff,
    }
}

/// What `/model` and `/effort` print when they changed something, as Claude
/// Code 2.1.358 writes it (2026-12-27): "Set model to `Haiku 5.5` for this
/// session only with `low` effort", "Set effort level to medium (this
/// session only): …". The model, and the effort, each when it is named.
fn switched_to(text: &str) -> Option<(Option<String>, Option<String>)> {
    let plain = text.replace('`', "");
    if let Some(rest) = plain.strip_prefix("Set effort level to ") {
        let level = rest.split(|c: char| !c.is_ascii_alphanumeric()).next().filter(|l| !l.is_empty())?;
        return Some((None, Some(level.to_lowercase())));
    }
    let rest = plain.strip_prefix("Set model to ")?.lines().next()?;
    let model = [" for this session only", " and saved as", " with ", " (default)"]
        .iter()
        .filter_map(|end| rest.find(end))
        .min()
        .map_or(rest, |i| &rest[..i]);
    let effort = rest.rsplit_once(" with ").and_then(|(_, e)| e.split_once(" effort")).map(|(l, _)| l.to_lowercase());
    Some((Some(model.trim().to_owned()), effort))
}

fn command_output(body: &str, uuid: &str) -> Option<Item> {
    let key = uuid.to_owned();
    if body.starts_with("<local-command-stdout>") {
        let t = tag("local-command-stdout", body);
        return Some(Item::Output {
            key,
            text: strip_ansi(&t),
            error: false,
            raw: t.trim_end().into(),
        });
    }
    if body.starts_with("<local-command-stderr>") {
        let t = tag("local-command-stderr", body);
        return Some(Item::Output {
            key,
            text: strip_ansi(&t),
            error: true,
            raw: t.trim_end().into(),
        });
    }
    if body.starts_with("<bash-stdout>") || body.starts_with("<bash-stderr>") {
        let out = strip_ansi(&tag("bash-stdout", body));
        let err = strip_ansi(&tag("bash-stderr", body));
        let text = [out.as_str(), err.as_str()]
            .iter()
            .filter(|s| !s.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join("\n");
        let error = out.is_empty() && !err.is_empty();
        return Some(Item::Output {
            key,
            raw: text.clone(),
            text,
            error,
        });
    }
    None
}

/// Colour and cursor sequences (`ESC [ … final`), and window-title strings
/// (`ESC ] … BEL` or `ESC ] … ESC \`), taken out.
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('[') => {
                chars.next();
                for d in chars.by_ref() {
                    if ('@'..='~').contains(&d) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(d) = chars.next() {
                    if d == '\u{7}' {
                        break;
                    }
                    if d == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => out.push(c),
        }
    }
    out.trim().to_owned()
}

fn text_of(blocks: &[Value]) -> String {
    blocks
        .iter()
        .filter_map(Value::as_object)
        .filter(|b| str_of(b, "type") == Some("text"))
        .filter_map(|b| str_of(b, "text"))
        .collect()
}

fn tag(name: &str, body: &str) -> String {
    let (open, close) = (format!("<{name}>"), format!("</{name}>"));
    match (body.find(&open), body.find(&close)) {
        (Some(o), Some(c)) if c >= o + open.len() => body[o + open.len()..c].trim().to_owned(),
        _ => String::new(),
    }
}

pub fn str_of<'a>(m: &'a Map<String, Value>, k: &str) -> Option<&'a str> {
    m.get(k).and_then(Value::as_str)
}

pub fn bool_of(m: &Map<String, Value>, k: &str) -> bool {
    m.get(k).and_then(Value::as_bool).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(lines: &[&str]) -> Vec<Item> {
        let mut t = ClaudeTranscript::new();
        for l in lines {
            t.accept(l);
        }
        t.items().to_vec()
    }

    /// The first of the person's messages in a test file.
    fn user(k: &str, t: &str) -> Item {
        user_n(k, t, 1)
    }

    fn user_n(k: &str, t: &str, n: u64) -> Item {
        Item::User {
            key: k.into(),
            text: t.into(),
            queued: false,
            at: None,
            previous_at: None,
            cache_expired: None,
            number: Some(n),
            previous_turn: None,
        }
    }

    fn output_text(i: &Item) -> (&str, &str) {
        match i {
            Item::Output { key, text, .. } => (key, text),
            other => panic!("not output: {other:?}"),
        }
    }

    #[test]
    fn prompt_and_reply() {
        let items = parse(&[
            r#"{"type":"user","uuid":"u1","message":{"role":"user","content":"修一下滚动 bug"}}"#,
            r#"{"type":"assistant","uuid":"a1","message":{"role":"assistant","content":[{"type":"text","text":"好的"}]}}"#,
        ]);
        assert_eq!(
            items,
            vec![
                user("u1", "修一下滚动 bug"),
                Item::Agent {
                    key: "a1-0".into(),
                    text: "好的".into()
                }
            ]
        );
    }

    #[test]
    fn a_tool_result_lands_on_its_step_and_is_not_a_prompt() {
        let items = parse(&[
            r#"{"type":"assistant","uuid":"a1","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"swift build","description":"Build it"}}]}}"#,
            r#"{"type":"user","uuid":"u2","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"Build complete","is_error":false}]}}"#,
        ]);
        let [Item::Tool {
            summary,
            detail,
            result,
            error,
            ..
        }] = &items[..]
        else {
            panic!("{items:?}")
        };
        assert_eq!(
            (summary.as_str(), detail.as_str(), result.as_deref(), *error),
            ("Build it", "swift build", Some("Build complete"), false)
        );
    }

    #[test]
    fn a_failed_tool_is_marked() {
        let items = parse(&[
            r#"{"type":"assistant","uuid":"a1","message":{"content":[{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"/x/y.swift"}}]}}"#,
            r#"{"type":"user","uuid":"u2","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":[{"type":"text","text":"no such file"}],"is_error":true}]}}"#,
        ]);
        let [Item::Tool {
            summary,
            result,
            error,
            ..
        }] = &items[..]
        else {
            panic!()
        };
        assert_eq!(
            (summary.as_str(), result.as_deref(), *error),
            ("y.swift", Some("no such file"), true)
        );
    }

    #[test]
    fn a_message_carries_when_it_was_sent_the_last_turns_end_and_the_cache() {
        let items = parse(&[
            r#"{"type":"user","uuid":"u1","timestamp":"2026-11-06T05:00:00.000Z","message":{"content":"first"}}"#,
            r#"{"type":"api-request","querySource":"repl_main_thread","timestamp":"2026-11-06T05:00:01.000Z"}"#,
            r#"{"type":"assistant","uuid":"a1","timestamp":"2026-11-06T05:03:12.000Z","message":{"model":"claude-opus-5-5","usage":{"cache_creation":{"ephemeral_1h_input_tokens":10}},"content":[{"type":"text","text":"done"}]}}"#,
            // Typed mid-turn bookkeeping must not count as the turn moving.
            r#"{"type":"queue-operation","operation":"enqueue","timestamp":"2026-11-06T05:30:00.000Z","content":"x"}"#,
            r#"{"type":"user","uuid":"u2","timestamp":"2026-11-06T05:40:00.000Z","message":{"content":"within the hour"}}"#,
            r#"{"type":"api-request","querySource":"repl_main_thread","timestamp":"2026-11-06T05:40:01.000Z"}"#,
            r#"{"type":"assistant","uuid":"a2","timestamp":"2026-11-06T05:41:00.000Z","message":{"model":"claude-opus-5-5","content":[{"type":"text","text":"ok"}]}}"#,
            // Written while nobody was there: none of it is the turn's end.
            r#"{"type":"system","subtype":"turn_duration","timestamp":"2026-11-06T05:41:00.200Z","durationMs":60000}"#,
            r#"{"type":"system","subtype":"away_summary","timestamp":"2026-11-06T05:44:00.000Z","content":"x"}"#,
            r#"{"type":"system","subtype":"compact_boundary","timestamp":"2026-11-06T06:41:00.000Z","content":"Conversation compacted"}"#,
            r#"{"type":"user","uuid":"c1","isCompactSummary":true,"timestamp":"2026-11-06T06:41:00.000Z","message":{"content":"This session is being continued"}}"#,
            r#"{"type":"system","subtype":"informational","timestamp":"2026-11-06T06:41:01.000Z","content":"Compacted while idle"}"#,
            r#"{"type":"user","uuid":"u3","timestamp":"2026-11-06T07:41:00.000Z","message":{"content":"two hours later"}}"#,
        ]);
        let stamps: Vec<_> = items
            .iter()
            .filter_map(|i| match i {
                Item::User { at, previous_at, cache_expired, .. } => Some((*at, *previous_at, *cache_expired)),
                _ => None,
            })
            .collect();
        let t = |s: &str| parse_iso(s);
        assert_eq!(
            stamps,
            vec![
                (t("2026-11-06T05:00:00Z"), None, None),
                (t("2026-11-06T05:40:00Z"), t("2026-11-06T05:03:12Z"), Some(false)),
                (t("2026-11-06T07:41:00Z"), t("2026-11-06T05:41:00Z"), Some(true)),
            ]
        );
    }

    #[test]
    fn a_turn_is_summed_by_request_and_timed_from_its_request() {
        let mut t = ClaudeTranscript::new();
        t.count_from(4);
        for l in [
            r#"{"type":"user","uuid":"u1","timestamp":"2026-11-06T05:00:00.000Z","message":{"content":"go"}}"#,
            r#"{"type":"api-request","querySource":"repl_main_thread","id":"r1","timestamp":"2026-11-06T05:00:00.500Z"}"#,
            // Two records of one reply repeat its usage: counted once.
            r#"{"type":"assistant","uuid":"a1","requestRef":"r1","requestId":"q1","timestamp":"2026-11-06T05:00:05.000Z","message":{"model":"claude-opus-5-5","usage":{"input_tokens":10,"cache_read_input_tokens":1000,"cache_creation_input_tokens":90,"output_tokens":400,"output_tokens_details":{"thinking_tokens":100}},"content":[{"type":"thinking","thinking":""}]}}"#,
            r#"{"type":"assistant","uuid":"a2","requestRef":"r1","requestId":"q1","timestamp":"2026-11-06T05:00:08.500Z","message":{"model":"claude-opus-5-5","usage":{"input_tokens":10,"cache_read_input_tokens":1000,"cache_creation_input_tokens":90,"output_tokens":400,"output_tokens_details":{"thinking_tokens":100}},"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}"#,
            r#"{"type":"user","uuid":"r","timestamp":"2026-11-06T05:00:09.000Z","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"no","is_error":true}]}}"#,
            r#"{"type":"api-request","querySource":"repl_main_thread","id":"r2","timestamp":"2026-11-06T05:00:09.000Z"}"#,
            r#"{"type":"assistant","uuid":"a3","requestRef":"r2","requestId":"q2","timestamp":"2026-11-06T05:00:11.000Z","message":{"model":"claude-opus-5-5","usage":{"input_tokens":5,"cache_read_input_tokens":1100,"cache_creation_input_tokens":0,"output_tokens":200},"content":[{"type":"text","text":"done"}]}}"#,
            r#"{"type":"user","uuid":"u2","timestamp":"2026-11-06T05:01:00.000Z","message":{"content":"next"}}"#,
        ] {
            t.accept(l);
        }
        let users: Vec<_> = t
            .items()
            .iter()
            .filter_map(|i| match i {
                Item::User { number, previous_turn, .. } => Some((*number, previous_turn.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(users[0], (Some(5), None));
        assert_eq!(
            users[1],
            (
                Some(6),
                Some(Turn {
                    requests: 2,
                    input: 10 + 1000 + 90 + 5 + 1100,
                    cache_read: 2100,
                    cache_write: 90,
                    output: 600,
                    thinking: 100,
                    timed_output: 600,
                    model_ms: 8000 + 2000,
                    tools: 1,
                    tools_failed: 1,
                    // The model that wrote "done".
                    reply_model: Some("claude-opus-5-5".into()),
                    // Each request priced on its own: 5-minute writes, since
                    // these records name no one-hour ones.
                    cost_usd: crate::prices::price("claude-opus-5-5").map(|p| {
                        p.input * 15.0 + p.read * 2100.0 + p.write_5m * 90.0 + p.output * 600.0
                    }),
                    ..Turn::default()
                })
            )
        );
        // The new turn has no request yet.
        assert_eq!(t.said().turn, None);
    }

    #[test]
    fn a_turn_whose_first_request_wrote_everything_again_lost_the_cache() {
        let reply = |u: &str, q: &str, read: u64, write: u64| {
            format!(
                r#"{{"type":"assistant","uuid":"{u}","requestId":"{q}","timestamp":"2026-11-06T05:00:05.000Z","message":{{"model":"claude-opus-5-5","usage":{{"input_tokens":5,"cache_read_input_tokens":{read},"cache_creation_input_tokens":{write},"output_tokens":10}},"content":[{{"type":"text","text":"ok"}}]}}}}"#
            )
        };
        let person = |u: &str| {
            format!(r#"{{"type":"user","uuid":"{u}","timestamp":"2026-11-06T05:00:00.000Z","message":{{"content":"go"}}}}"#)
        };
        let mut t = ClaudeTranscript::new();
        for l in [
            person("u1"),
            reply("a1", "q1", 0, 50_000),
            person("u2"),
            reply("a2", "q2", 50_000, 1_000),
            person("u3"),
            // The cache had lapsed: the whole conversation written again.
            reply("a3", "q3", 0, 51_500),
            reply("a4", "q4", 51_500, 800),
            person("u4"),
        ] {
            t.accept(&l);
        }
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
    fn the_request_after_a_compaction_is_not_a_lost_cache() {
        // The owner's, 2026-12-09: an idle compaction 58 minutes after the
        // last request, then a request that read the 15k system prompt and
        // wrote the 37k summary.
        let reply = |u: &str, q: &str, at: &str, read: u64, write: u64| {
            format!(
                r#"{{"type":"assistant","uuid":"{u}","requestId":"{q}","timestamp":"{at}","message":{{"model":"claude-opus-5-5","usage":{{"input_tokens":2,"cache_read_input_tokens":{read},"cache_creation_input_tokens":{write},"output_tokens":10}},"content":[{{"type":"text","text":"ok"}}]}}}}"#
            )
        };
        let person = |u: &str, at: &str| {
            format!(r#"{{"type":"user","uuid":"{u}","timestamp":"{at}","message":{{"content":"go"}}}}"#)
        };
        let lines = |compact: bool, read_after: u64| {
            let mut v = vec![
                person("u1", "2026-12-09T13:28:00.000Z"),
                reply("a1", "q1", "2026-12-09T13:28:38.000Z", 0, 210_000),
                reply("a2", "q2", "2026-12-09T13:29:04.000Z", 210_000, 1_600),
            ];
            if compact {
                v.push(r#"{"type":"system","subtype":"compact_boundary","uuid":"c","timestamp":"2026-12-09T14:24:17.000Z"}"#.to_string());
            }
            v.push(person("u2", "2026-12-09T14:27:22.000Z"));
            v.push(reply("a3", "q3", "2026-12-09T14:27:26.000Z", read_after, 52_464 - read_after));
            v.push(reply("a4", "q4", "2026-12-09T14:27:31.000Z", 52_464, 2_317));
            v.push(person("u3", "2026-12-09T14:31:00.000Z"));
            v
        };
        let lost = |compact, read_after| {
            let mut t = ClaudeTranscript::new();
            for l in lines(compact, read_after) {
                t.accept(&l);
            }
            t.items()
                .iter()
                .filter_map(|i| match i {
                    Item::User { previous_turn: Some(p), .. } => Some(p.cache_lost),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        // What was measured: the system prompt read back, the summary new.
        assert_eq!(lost(true, 15_362), vec![0, 0]);
        // Had it read nothing, the boundary is what keeps it from being a
        // loss: without the compaction the same request is one.
        assert_eq!(lost(true, 0), vec![0, 0]);
        assert_eq!(lost(false, 0), vec![0, 1]);
    }

    #[test]
    fn a_queued_human_message_is_kept_and_the_harness_ones_are_not() {
        let items = parse(&[
            r#"{"type":"attachment","uuid":"q1","attachment":{"type":"queued_command","prompt":"顺便跑测试","origin":{"kind":"human"}}}"#,
            r#"{"type":"attachment","uuid":"q2","attachment":{"type":"queued_command","prompt":"<task-notification>x","origin":{"kind":"task"}}}"#,
            r#"{"type":"queue-operation","operation":"enqueue","content":"顺便跑测试"}"#,
        ]);
        assert_eq!(
            items,
            vec![Item::User {
                key: "q1".into(),
                text: "顺便跑测试".into(),
                queued: true,
                at: None,
                previous_at: None,
                cache_expired: None,
                number: Some(1),
                previous_turn: None,
            }]
        );
    }

    #[test]
    fn machine_records_in_the_users_name_are_dropped() {
        let items = parse(&[
            r#"{"type":"user","uuid":"m","isMeta":true,"message":{"content":"skill preamble"}}"#,
            r#"{"type":"user","uuid":"n","message":{"content":"<task-notification>done</task-notification>"}}"#,
            r#"{"type":"user","uuid":"s","isSidechain":true,"message":{"content":"subagent prompt"}}"#,
            r#"{"type":"user","uuid":"i","message":{"content":[{"type":"text","text":"[Image: 1200x800]"}]}}"#,
        ]);
        assert!(items.is_empty());
    }

    #[test]
    fn a_question_about_html_is_not_mistaken_for_an_envelope() {
        let items = parse(&[
            r#"{"type":"user","uuid":"h","message":{"content":"<div>why does this break?</div>"}}"#,
        ]);
        assert_eq!(items, vec![user("h", "<div>why does this break?</div>")]);
    }

    #[test]
    fn slash_and_shell_commands_are_unwrapped() {
        let items = parse(&[
            r#"{"type":"user","uuid":"c","message":{"content":"<command-message>clear</command-message><command-name>/clear</command-name><command-args></command-args>"}}"#,
            r#"{"type":"user","uuid":"b","message":{"content":"<bash-input>git status</bash-input>"}}"#,
            r#"{"type":"user","uuid":"o","message":{"content":"<bash-stdout>On branch main</bash-stdout><bash-stderr></bash-stderr>"}}"#,
        ]);
        assert_eq!(items[..2], [user("c", "/clear"), user_n("b", "!git status", 2)]);
        assert_eq!(output_text(&items[2]), ("o", "On branch main"));
    }

    #[test]
    fn an_interruption_is_a_note() {
        let items = parse(&[
            r#"{"type":"user","uuid":"x","message":{"content":[{"type":"text","text":"[Request interrupted by user]"}]}}"#,
        ]);
        assert_eq!(
            items,
            vec![Item::Note {
                key: "x".into(),
                text: "Interrupted".into(),
                conversation: None,
            }]
        );
    }

    #[test]
    fn a_copy_says_where_it_left_its_original() {
        let copied = |uuid: &str, kind: &str| {
            format!(r#"{{"type":"{kind}","uuid":"{uuid}","message":{{"content":[{{"type":"text","text":"{uuid}"}}]}},"forkedFrom":{{"sessionId":"s1","messageUuid":"{uuid}"}}}}"#)
        };
        let title = r#"{"type":"custom-title","customTitle":"x","sessionId":"s2"}"#;
        let own = r#"{"type":"user","uuid":"own","message":{"content":"on my own"}}"#;
        let items = parse(&[&copied("q", "user"), &copied("a", "assistant"), title, own]);
        let note = Item::Note { key: "fork-s1".into(), text: "Forked from another conversation".into(), conversation: Some("s1".into()) };
        assert_eq!(items.len(), 4);
        assert_eq!(items[2], note);
        assert_eq!(note.to_json()["conversation"], "s1");
        assert!(matches!(&items[3], Item::User { key, .. } if key == "own"));
        // Until it goes on by itself there is nothing to say.
        assert_eq!(parse(&[&copied("q", "user"), &copied("a", "assistant")]).len(), 2);
    }

    #[test]
    fn redacted_thinking_is_not_a_row() {
        assert!(parse(&[r#"{"type":"assistant","uuid":"a","message":{"content":[{"type":"thinking","thinking":"","signature":"abc"}]}}"#]).is_empty());
    }

    #[test]
    fn thinking_with_text_is_narration() {
        let items = parse(&[
            r#"{"type":"assistant","uuid":"a","message":{"content":[{"type":"thinking","thinking":"","signature":"x"},{"type":"thinking","thinking":"The rule is in CLAUDE.md; now checking the fonts.\n\n","signature":"y"},{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls","description":"List"}}]}}"#,
        ]);
        assert_eq!(
            items[0],
            Item::Narration {
                key: "a-1".into(),
                text: "The rule is in CLAUDE.md; now checking the fonts.".into()
            }
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].to_json()["type"], "narration");
    }

    #[test]
    fn a_slash_commands_result_is_shown() {
        let items = parse(&[
            r#"{"type":"user","uuid":"c","message":{"content":"<command-name>/usage</command-name><command-message>usage</command-message><command-args></command-args>"}}"#,
            r#"{"type":"user","uuid":"r","message":{"content":"<local-command-stdout>Current session: 21% used\nCurrent week: 3% used</local-command-stdout>"}}"#,
            r#"{"type":"user","uuid":"e","message":{"content":"<local-command-stdout>(no content)</local-command-stdout>"}}"#,
            r#"{"type":"user","uuid":"z","message":{"content":"<local-command-stdout></local-command-stdout>"}}"#,
        ]);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0], user("c", "/usage"));
        assert_eq!(
            output_text(&items[1]),
            ("r", "Current session: 21% used\nCurrent week: 3% used")
        );
    }

    /// `/context` as Claude Code 2.1 recorded it on this machine.
    #[test]
    fn a_command_recorded_as_system_records_is_shown_too() {
        let items = parse(&[
            r#"{"type":"system","subtype":"local_command","uuid":"s1","isMeta":false,"level":"info","content":"<command-name>/context</command-name>\n            <command-message>context</command-message>\n            <command-args></command-args>"}"#,
            r#"{"type":"system","subtype":"local_command","uuid":"s2","isMeta":false,"level":"info","content":"<local-command-stdout> \u001b[1mContext Usage\u001b[22m\n\u001b[38;5;140m⛁ ⛁\u001b[39m  \u001b[38;5;246m513.9k/1m tokens (51%)\u001b[39m</local-command-stdout>"}"#,
            r###"{"type":"user","uuid":"m","isMeta":true,"message":{"role":"user","content":"## Context Usage\n\n**Tokens:** 513.9k / 1m (51%)"}}"###,
            r#"{"type":"system","subtype":"api_error","uuid":"s3","content":"retrying"}"#,
        ]);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0], user("s1", "/context"));
        assert_eq!(
            output_text(&items[1]),
            ("s2", "Context Usage\n⛁ ⛁  513.9k/1m tokens (51%)")
        );
        // The raw form keeps the colours.
        let Item::Output { raw, .. } = &items[1] else {
            panic!()
        };
        assert!(raw.contains("\u{1b}[1m"));
    }

    #[test]
    fn terminal_colours_and_titles_are_taken_out_of_a_result() {
        let items = parse(&[
            r#"{"type":"user","uuid":"r","message":{"content":"<local-command-stdout>\u001b[1mContext Usage\u001b[22m\n\u001b[38;5;244m⛀ \u001b[38;5;246m⛁ ⛶\u001b[0m</local-command-stdout>"}}"#,
        ]);
        assert_eq!(output_text(&items[0]), ("r", "Context Usage\n⛀ ⛁ ⛶"));
        assert_eq!(
            strip_ansi("\u{1b}]0;title\u{7}text\u{1b}]2;t\u{1b}\\!"),
            "text!"
        );
    }

    #[test]
    fn an_edit_tool_call_carries_its_diff() {
        let items = parse(&[
            r#"{"type":"assistant","uuid":"a","message":{"content":[{"type":"tool_use","id":"t","name":"Edit","input":{"file_path":"/x/a.kt","old_string":"val x = 1","new_string":"val x = 2"}}]}}"#,
        ]);
        let [Item::Tool { summary, diff, .. }] = &items[..] else {
            panic!()
        };
        assert_eq!(summary, "a.kt");
        assert_eq!(
            diff,
            &vec![
                DiffLine::new('-', "val x = 1"),
                DiffLine::new('+', "val x = 2")
            ]
        );
    }

    #[test]
    fn garbage_lines_are_skipped() {
        assert!(parse(&["not json", "{\"type\":", ""]).is_empty());
    }

    #[test]
    fn what_the_replies_say_about_the_agent() {
        let mut t = ClaudeTranscript::new();
        for l in [
            r#"{"type":"api-request","querySource":"repl_main_thread","timestamp":"2026-11-06T05:22:58.650Z"}"#,
            r#"{"type":"assistant","uuid":"a","effort":"high","version":"2.1.311","timestamp":"2026-11-06T05:23:10.000Z","message":{"model":"claude-opus-5-5","usage":{"input_tokens":2,"cache_read_input_tokens":538052,"cache_creation_input_tokens":1264,"cache_creation":{"ephemeral_1h_input_tokens":1264,"ephemeral_5m_input_tokens":0}},"content":[]}}"#,
            // A subagent's reply never speaks for the session.
            r#"{"type":"assistant","uuid":"b","isSidechain":true,"message":{"model":"claude-haiku-5-5","usage":{"input_tokens":9},"content":[]}}"#,
            // Nor does a stand-in.
            r#"{"type":"assistant","uuid":"c","message":{"model":"<synthetic>","content":[]}}"#,
            // A subagent's request does not refresh the session's cache.
            r#"{"type":"api-request","querySource":"agent:task","timestamp":"2026-11-06T06:00:00.000Z"}"#,
        ] {
            t.accept(l);
        }
        let s = t.said();
        assert_eq!(s.model.as_deref(), Some("claude-opus-5-5"));
        assert_eq!(s.effort.as_deref(), Some("high"));
        assert_eq!(s.context_tokens, Some(539_318));
        assert_eq!(s.cache_ttl, Some(3600));
        assert_eq!(s.last_request_at, Some(1_793_942_578));
        assert_eq!(s.version.as_deref(), Some("2.1.311"));
    }

    #[test]
    fn a_session_handed_on_names_where_it_went() {
        let mut t = ClaudeTranscript::new();
        t.accept(r#"{"type":"continued-in","sessionId":"old","continuedInSessionId":"c94cb7d8-1e11-4a15-b95d-b432b56207bb"}"#);
        assert_eq!(
            t.continued_in().as_deref(),
            Some("c94cb7d8-1e11-4a15-b95d-b432b56207bb")
        );
    }

    #[test]
    fn a_switch_is_known_before_the_next_reply_and_gone_after_it() {
        let reply = |id: &str| format!(r#"{{"type":"assistant","uuid":"{id}","effort":"high","timestamp":"2026-12-27T05:23:10.000Z","message":{{"model":"claude-opus-5-6","content":[]}}}}"#);
        let said = |text: &str| serde_json::json!({ "type": "user", "uuid": "u", "message": { "role": "user", "content": format!("<local-command-stdout>{text}</local-command-stdout>") } }).to_string();
        let mut t = ClaudeTranscript::new();
        t.accept(&reply("a"));
        t.accept(&said("Set model to `Haiku 5.5` for this session only with `low` effort"));
        assert_eq!((t.said().switched_model.as_deref(), t.said().switched_effort.as_deref()), (Some("Haiku 5.5"), Some("low")));
        t.accept(&said("Set effort level to max (this session only): Maximum capability"));
        assert_eq!((t.said().switched_model.as_deref(), t.said().switched_effort.as_deref()), (Some("Haiku 5.5"), Some("max")));
        t.accept(&said("Set model to `Opus 5.6 (default)` and saved as your default for new sessions"));
        assert_eq!((t.said().switched_model.as_deref(), t.said().switched_effort.as_deref()), (Some("Opus 5.6"), None));
        t.accept(&said("Kept model as `Opus 5.6 (default)`"));
        t.accept(&reply("b"));
        assert_eq!((t.said().switched_model, t.said().switched_effort), (None, None));
    }
}
