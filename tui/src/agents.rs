//! What attache-host says about agents, read into values: which pane runs
//! which agent and what it is doing (`agents --watch`), what is on a Claude
//! screen that may be acted on (`screen`), and what `input` answered.
//!
//! Nothing here knows where a transcript lives or what a Claude screen looks
//! like — that is attache-host's (`host/README.md`), so the phone, the Mac app
//! and this program read the same thing. The Mac app's reader of the same
//! lines is `Attache/Agents/AttacheCliProtocol.swift`, and the two are meant
//! to read alike.

use serde_json::{Map, Value};

pub type Object = Map<String, Value>;

pub fn object(line: &str) -> Option<Object> {
    match serde_json::from_str::<Value>(line).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

pub fn text(o: &Object, key: &str) -> String {
    o.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

fn opt_text(o: &Object, key: &str) -> Option<String> {
    o.get(key).and_then(Value::as_str).map(str::to_string)
}

fn flag(o: &Object, key: &str) -> bool {
    o.get(key).and_then(Value::as_bool).unwrap_or(false)
}

pub fn is_pane(s: &str) -> bool {
    s.len() > 1 && s.starts_with('%') && s[1..].bytes().all(|b| b.is_ascii_digit())
}

fn is_word_id(s: &str) -> bool {
    (1..=128).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

// MARK: agents

/// In the order the rail ranks them.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Phase {
    NeedsYou,
    Working,
    Done,
    Idle,
}

impl Phase {
    fn from_word(word: &str) -> Phase {
        match word {
            "needs_you" => Phase::NeedsYou,
            "working" => Phase::Working,
            "done" => Phase::Done,
            // `unknown` too: running, but nothing it writes says what it does.
            _ => Phase::Idle,
        }
    }
}

/// One agent in one pane, as `agents` prints it.
#[derive(Clone, PartialEq, Debug)]
pub struct AgentRow {
    pub pane: String,
    pub window: String,
    pub kind: String,
    pub phase: Phase,
    pub unknown: bool,
    pub since: i64,
    pub conversation: Option<String>,
    pub transcript: Option<String>,
    pub model: Option<String>,
    pub cwd: Option<String>,
    /// The pane's title as tmux has it: what the agent calls the
    /// conversation (Claude puts its own title there, behind a status mark),
    /// or whatever the person gave it with `rename`.
    pub title: String,
    /// The program tmux sees in the pane (`pane_current_command`).
    pub command: String,
    /// What the agent calls the conversation, as attache-host read it from
    /// the title (0.3.31); None when it has said nothing yet.
    pub topic: Option<String>,
    /// attache-host's name for the agent (0.3.31), when it gave one.
    pub cli_label: Option<String>,
    /// What the program reported about itself with OSC 7501, as tmux keeps
    /// it (attache-host 0.3.49, `program.state`: `idle`, `working`,
    /// `blocked`, `done`, `error`); None on a tmux that keeps none. Drawn
    /// beside `phase` for comparison, never mixed into it (issue #46).
    pub program_state: Option<String>,
    /// What a `blocked` report waits for (attache-host 0.3.53,
    /// `program.kind`): `permission`, `question`, `auth`, or a word a later
    /// protocol adds; None when the report has none or tmux keeps none.
    pub program_kind: Option<String>,
    /// The report's one-line message, when it has one.
    pub program_message: Option<String>,
    /// Words from `attache-host ask` wait for this pane's draft (0.6.4).
    pub words_waiting: bool,
}

impl AgentRow {
    fn parse(o: &Object) -> Option<AgentRow> {
        let pane = text(o, "pane");
        if !is_pane(&pane) {
            return None;
        }
        let state = text(o, "state");
        Some(AgentRow {
            pane,
            window: text(o, "window"),
            kind: text(o, "kind"),
            phase: Phase::from_word(&state),
            unknown: state == "unknown",
            since: o.get("since").and_then(Value::as_i64).unwrap_or(0),
            conversation: opt_text(o, "conversation"),
            transcript: opt_text(o, "transcript"),
            model: opt_text(o, "model"),
            cwd: opt_text(o, "cwd"),
            title: text(o, "title"),
            command: text(o, "command"),
            topic: opt_text(o, "topic"),
            cli_label: opt_text(o, "label"),
            program_state: o.get("program").and_then(Value::as_object).map(|p| text(p, "state")).filter(|s| !s.is_empty()),
            program_kind: o.get("program").and_then(Value::as_object).and_then(|p| opt_text(p, "kind")),
            program_message: o.get("program").and_then(Value::as_object).and_then(|p| opt_text(p, "message")),
            words_waiting: flag(o, "words_waiting"),
        })
    }

    /// The agents attache-host reads a conversation for.
    pub fn is_followed(&self) -> bool {
        self.kind == "claude" || self.kind == "agy"
    }

    pub fn label(&self) -> &str {
        if let Some(label) = &self.cli_label {
            return label;
        }
        // An attache-host from before 0.3.31 names no agent.
        match self.kind.as_str() {
            "claude" => "Claude",
            "agy" => "Antigravity",
            "codex" => "Codex",
            "gemini" => "Gemini",
            "grok" => "Grok",
            other => other,
        }
    }

    /// The `attache-host seen` that turns this agent from Done to Idle.
    pub fn seen_args(&self) -> Option<Vec<String>> {
        let conversation = self.conversation.as_ref()?;
        (self.phase == Phase::Done && is_word_id(&self.kind) && is_word_id(conversation))
            .then(|| vec!["seen".into(), self.kind.clone(), conversation.clone()])
    }
}

/// `{"t":"agents","agents":[…]}`, most urgent first: within idle a known
/// idle before `unknown`, and the most recent first — a window's first row
/// is the one that speaks for it.
pub fn parse_agents(o: &Object) -> Vec<AgentRow> {
    let mut rows: Vec<AgentRow> = o
        .get("agents")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(|a| a.as_object().and_then(AgentRow::parse)).collect())
        .unwrap_or_default();
    rows.sort_by(|a, b| a.phase.cmp(&b.phase).then(a.unknown.cmp(&b.unknown)).then(b.since.cmp(&a.since)));
    rows
}

// MARK: the screen

pub fn is_fingerprint(s: &str) -> bool {
    s.len() == 16 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[derive(Clone, PartialEq, Debug)]
pub struct ApprovalOption {
    pub number: u32,
    pub label: String,
    /// Why this answer needs a second press; None when one is enough.
    pub risk: Option<String>,
}

/// A Claude Code permission menu, as attache-host read it off the pane.
#[derive(Clone, PartialEq, Debug)]
pub struct Approval {
    pub subject: Vec<String>,
    pub question: String,
    pub options: Vec<ApprovalOption>,
    /// attache-host's hash of the menu: an answer names it, and the host
    /// presses the digit only while that very menu is up.
    pub fingerprint: String,
}

#[derive(Clone, PartialEq, Debug)]
pub struct QuestionOption {
    pub number: u32,
    pub label: String,
    pub description: String,
    /// Answered by typing: the terminal's.
    pub typed: bool,
    pub checked: bool,
}

/// A question Claude asked with `AskUserQuestion`.
#[derive(Clone, PartialEq, Debug)]
pub struct Question {
    pub header: String,
    pub question: String,
    pub tabs: Vec<(String, bool)>,
    pub multi: bool,
    pub review: bool,
    pub answers: Vec<(String, String)>,
    pub options: Vec<QuestionOption>,
    pub submit_row: bool,
    pub fingerprint: String,
}

impl Question {
    fn parse(q: &Object) -> Option<Question> {
        let fingerprint = text(q, "fingerprint");
        let options: Vec<QuestionOption> = q
            .get("options")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|o| {
                        let o = o.as_object()?;
                        Some(QuestionOption {
                            number: o.get("number")?.as_u64()? as u32,
                            label: text(o, "label"),
                            description: text(o, "description"),
                            typed: flag(o, "typed"),
                            checked: flag(o, "checked"),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !is_fingerprint(&fingerprint) || options.is_empty() {
            return None;
        }
        let list = |key: &str| q.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
        Some(Question {
            header: text(q, "header"),
            question: text(q, "question"),
            tabs: list("tabs")
                .iter()
                .filter_map(|t| t.as_object().map(|t| (text(t, "title"), flag(t, "answered"))))
                .collect(),
            multi: flag(q, "multi"),
            review: flag(q, "review"),
            answers: list("answers")
                .iter()
                .filter_map(|a| a.as_object().map(|a| (text(a, "question"), text(a, "answer"))))
                .collect(),
            options,
            submit_row: flag(q, "submit_row"),
            fingerprint,
        })
    }
}

/// What attache-host read off a Claude pane; all empty on any other agent.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Screen {
    pub prompt: bool,
    pub approval: Option<Approval>,
    pub panel: Option<Vec<String>>,
    pub panel_fingerprint: Option<String>,
    pub question: Option<Question>,
    /// Claude's `✻ Verb… (13s · ↓ 649 tokens)` line: the verb and the rest.
    pub activity: Option<(String, Option<String>)>,
    /// The next message Claude suggests in its idle input box (attache-host
    /// 0.3.32): offered in the composer, taken with Tab or →.
    pub suggestion: Option<String>,
}

impl Screen {
    pub fn parse(o: &Object) -> Screen {
        let approval = o.get("approval").and_then(Value::as_object).and_then(|a| {
            let options: Vec<ApprovalOption> = a
                .get("options")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(|opt| {
                            let opt = opt.as_object()?;
                            Some(ApprovalOption {
                                number: opt.get("number")?.as_u64()? as u32,
                                label: text(opt, "label"),
                                risk: opt_text(opt, "risk"),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let fingerprint = text(a, "fingerprint");
            (!options.is_empty() && is_fingerprint(&fingerprint)).then(|| Approval {
                subject: a
                    .get("subject")
                    .and_then(Value::as_array)
                    .map(|l| l.iter().filter_map(|s| s.as_str().map(str::to_string)).collect())
                    .unwrap_or_default(),
                question: text(a, "question"),
                options,
                fingerprint,
            })
        });
        Screen {
            prompt: flag(o, "prompt"),
            approval,
            panel: o
                .get("panel")
                .and_then(Value::as_array)
                .map(|l| l.iter().filter_map(|s| s.as_str().map(str::to_string)).collect()),
            panel_fingerprint: opt_text(o, "panel_fingerprint").filter(|f| is_fingerprint(f)),
            question: o.get("question").and_then(Value::as_object).and_then(Question::parse),
            activity: o
                .get("activity")
                .and_then(Value::as_object)
                .and_then(|a| opt_text(a, "verb").map(|v| (v, opt_text(a, "detail")))),
            suggestion: opt_text(o, "suggestion").filter(|s| !s.trim().is_empty()),
        }
    }
}

// MARK: input

/// The screen a key is for. **A key always names one**, and attache-host
/// reads the screen again holding the pane just before pressing it: what
/// this program was shown is a request, not a permission. A key in the
/// wrong place can cost the session its prompt cache — an Esc on the idle
/// prompt is half of the two that open Claude's rewind menu, a Tab there
/// turns thinking on or off, a message typed into a picker ends with an
/// Enter that chooses (AGENTS.md: never `send-keys` to an agent pane).
#[derive(Clone, PartialEq, Debug)]
pub enum Condition {
    /// A digit, on the menu with this fingerprint.
    Approval(String),
    /// Arrows, Tab or Esc while a panel is open; with its fingerprint,
    /// Enter too, on that very panel only.
    Panel(Option<String>),
    /// Esc, while the working line is up.
    Working,
}

impl Condition {
    pub fn word(&self) -> String {
        match self {
            Condition::Approval(fp) => format!("approval:{fp}"),
            Condition::Panel(Some(fp)) => format!("panel:{fp}"),
            Condition::Panel(None) => "panel".into(),
            Condition::Working => "working".into(),
        }
    }

    pub fn allows(&self, key: &str) -> bool {
        match self {
            Condition::Approval(_) => key.len() == 1 && ("1"..="8").contains(&key),
            Condition::Panel(fp) => {
                ["Up", "Down", "Left", "Right", "Enter", "Escape", "Tab"].contains(&key) && (key != "Enter" || fp.is_some())
            }
            Condition::Working => key == "Escape",
        }
    }
}

/// What `input` printed: sent, or why not. A host that printed nothing —
/// attache-host missing, or one from before protocol 2 — sent nothing.
pub fn input_result(lines: &[String]) -> Result<(), String> {
    let Some(o) = lines.iter().rev().find_map(|l| object(l)) else { return Err(refusal("unreachable")) };
    if flag(&o, "sent") { Ok(()) } else { Err(refusal(&text(&o, "why"))) }
}

pub fn refusal(why: &str) -> String {
    let reason = match why {
        "question" => "Answer the question first",
        "panel" => "Close the panel first",
        "no_prompt" => "Claude's input box is not on screen",
        "no_agent" => "No agent runs in this pane",
        "enter_withheld" => {
            return "A menu came up in Claude as it was typed, so it was not sent; answer it, then send again".into();
        }
        "panel_changed" => "The panel changed",
        "typed_answer" => "That answer needs typing; answer it in the terminal",
        "question_gone" => "The question was answered already",
        "question_changed" => "The question changed",
        "no_such_option" => "That answer is not on the menu",
        "panel_closed" => "The panel has closed",
        "not_working" => "It has already stopped",
        "not_claude" => "Only Claude's screen can be answered from here",
        "busy" => "Another device is typing into this pane",
        "unreachable" => return "attache-host did not answer, so this may or may not have been sent".into(),
        _ => "tmux did not take it",
    };
    format!("{reason}, so nothing was sent")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_only_allowed_on_their_own_screen() {
        assert!(Condition::Approval("0123456789abcdef".into()).allows("1"));
        assert!(!Condition::Approval("0123456789abcdef".into()).allows("9"));
        assert!(!Condition::Approval("0123456789abcdef".into()).allows("Enter"));
        assert!(Condition::Panel(None).allows("Escape"));
        assert!(!Condition::Panel(None).allows("Enter"));
        assert!(Condition::Panel(Some("0123456789abcdef".into())).allows("Enter"));
        assert!(Condition::Working.allows("Escape"));
        assert!(!Condition::Working.allows("Tab"));
    }

    #[test]
    fn agents_sort_most_urgent_first() {
        let o = object(
            r#"{"t":"agents","agents":[
            {"pane":"%1","window":"@1","kind":"claude","state":"idle","since":5},
            {"pane":"%2","window":"@1","kind":"claude","state":"needs_you","since":1},
            {"pane":"bad","window":"@1","kind":"claude","state":"working"}]}"#,
        )
        .unwrap();
        let rows = parse_agents(&o);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].pane, "%2");
    }
}
