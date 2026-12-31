//! One conversation's rows as `follow` sends them, and how the page groups
//! them: each run of thinking and tool steps folded into one line, with
//! everything the agent wrote to the person standing between them as it
//! was written. The grouping is the Mac page's (`ChatPaneView.elements`,
//! design F in `docs/chat-tool-folding-designs.html`), so the two read the
//! same conversation the same way.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::agents::{Object, text};

#[derive(Clone, PartialEq, Debug, Hash)]
pub struct DiffLine {
    /// `-`, `+`, ` ` or `…` (a gap).
    pub mark: char,
    pub text: String,
}

#[derive(Clone, PartialEq, Debug, Hash)]
pub enum Row {
    /// `at`, `previous_at` and `cache_expired` (attache-host 0.3.27): when
    /// it was sent, when the conversation last moved before it, and whether
    /// the prompt cache had lapsed by then. Absent from an older CLI.
    /// `number` and `previous_turn` (0.3.27 too): which of the person's
    /// messages it is in the file, and what the turn before it took.
    User {
        key: String,
        text: String,
        queued: bool,
        at: Option<i64>,
        previous_at: Option<i64>,
        cache_expired: Option<bool>,
        number: Option<u64>,
        previous_turn: Option<Turn>,
    },
    Agent { key: String, text: String },
    /// A line the agent wrote to the person along the way that its
    /// transcript files as thinking (Claude Code's narration): read like
    /// `Agent`, drawn set apart from it.
    Narration { key: String, text: String },
    Thinking { key: String, text: String },
    Tool { key: String, name: String, summary: String, detail: String, result: Option<String>, error: bool, diff: Vec<DiffLine> },
    Output { key: String, text: String, error: bool },
    /// `conversation` (attache-host 0.6.3): the one this was copied from,
    /// on the line where a copy goes on by itself.
    Note { key: String, text: String, conversation: Option<String> },
}

impl Row {
    pub fn key(&self) -> &str {
        match self {
            Row::User { key, .. }
            | Row::Agent { key, .. }
            | Row::Narration { key, .. }
            | Row::Thinking { key, .. }
            | Row::Tool { key, .. }
            | Row::Output { key, .. }
            | Row::Note { key, .. } => key,
        }
    }

    /// None for a row type this program does not know yet: attache-host may
    /// add one within the protocol, and an unknown row is skipped, not an
    /// error.
    pub fn parse(o: &Object) -> Option<Row> {
        let key = text(o, "key");
        if key.is_empty() {
            return None;
        }
        let t = text(o, "text");
        let flag = |k: &str| o.get(k).and_then(Value::as_bool).unwrap_or(false);
        Some(match o.get("type").and_then(Value::as_str)? {
            "user" => Row::User {
                key,
                text: t,
                queued: flag("queued"),
                at: o.get("at").and_then(Value::as_i64),
                previous_at: o.get("previous_at").and_then(Value::as_i64),
                cache_expired: o.get("cache_expired").and_then(Value::as_bool),
                number: o.get("number").and_then(Value::as_u64),
                previous_turn: o.get("previous_turn").and_then(Value::as_object).map(Turn::parse),
            },
            "agent" => Row::Agent { key, text: t },
            "narration" => Row::Narration { key, text: t },
            "thinking" => Row::Thinking { key, text: t },
            "tool" => Row::Tool {
                key,
                name: text(o, "name"),
                summary: text(o, "summary"),
                detail: text(o, "detail"),
                result: o.get("result").and_then(Value::as_str).map(str::to_string),
                error: flag("error"),
                diff: o
                    .get("diff")
                    .and_then(Value::as_array)
                    .map(|pairs| {
                        pairs
                            .iter()
                            .filter_map(|p| {
                                let p = p.as_array()?;
                                let mark = p.first()?.as_str()?.chars().next()?;
                                Some(DiffLine { mark, text: p.get(1)?.as_str()?.to_string() })
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            },
            "output" => Row::Output { key, text: t, error: flag("error") },
            "note" => Row::Note { key, text: t, conversation: Some(text(o, "conversation")).filter(|id| !id.is_empty()) },
            _ => return None,
        })
    }
}

/// What the header shows, from `follow`'s `status` event.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Status {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub context_percent: Option<i64>,
    pub cost_usd: Option<f64>,
    pub cache_warm: Option<bool>,
    pub cache_expires_at: Option<i64>,
    /// The latest record's time (attache-host 0.3.27): once the agent is
    /// done, when its last turn ended.
    pub last_at: Option<i64>,
    /// The running (or last) turn so far.
    pub turn: Option<Turn>,
}

/// What one turn cost and took, as attache-host sums it (`host/README.md`).
#[derive(Clone, PartialEq, Debug, Default, Hash)]
pub struct Turn {
    pub requests: u64,
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    /// Requests that found the prompt cache gone (attache-host 0.3.41).
    pub cache_lost: u64,
    pub output: u64,
    pub thinking: u64,
    pub timed_output: u64,
    pub model_ms: u64,
    pub tools: u64,
    pub tools_failed: u64,
    pub files: u64,
    pub added: u64,
    pub removed: u64,
    pub interrupted: bool,
    /// The model that wrote the turn's last reply (attache-host 0.3.46):
    /// agy's Orchestrator mode answers with Neon or Hydrogen, about half
    /// each, so it is read off the turn and never guessed from the mode.
    pub reply_model: Option<String>,
    /// `cost_usd` in millionths of a dollar (a float cannot be hashed).
    pub cost_micros: Option<u64>,
}

impl Turn {
    pub fn parse(o: &Object) -> Turn {
        let n = |k: &str| o.get(k).and_then(Value::as_u64).unwrap_or(0);
        Turn {
            requests: n("requests"),
            input: n("input"),
            cache_read: n("cache_read"),
            cache_write: n("cache_write"),
            cache_lost: n("cache_lost"),
            output: n("output"),
            thinking: n("thinking"),
            timed_output: n("timed_output"),
            model_ms: n("model_ms"),
            tools: n("tools"),
            tools_failed: n("tools_failed"),
            files: n("files"),
            added: n("added"),
            removed: n("removed"),
            interrupted: o.get("interrupted").and_then(Value::as_bool).unwrap_or(false),
            reply_model: o.get("reply_model").and_then(Value::as_str).filter(|m| !m.is_empty()).map(str::to_string),
            cost_micros: o.get("cost_usd").and_then(Value::as_f64).filter(|c| *c >= 0.0).map(|c| (c * 1e6).round() as u64),
        }
    }
}

impl Status {
    pub fn parse(o: &Object) -> Status {
        let s = |k: &str| o.get(k).and_then(Value::as_str).map(str::to_string);
        Status {
            model: s("model"),
            effort: s("effort"),
            context_percent: o.get("context_percent").and_then(Value::as_i64),
            cost_usd: o.get("cost_usd").and_then(Value::as_f64),
            cache_warm: o.get("cache_warm").and_then(Value::as_bool),
            cache_expires_at: o.get("cache_expires_at").and_then(Value::as_i64),
            last_at: o.get("last_at").and_then(Value::as_i64),
            turn: o.get("turn").and_then(Value::as_object).map(Turn::parse),
        }
    }
}

/// A message this program typed that the transcript has not shown yet.
#[derive(Clone, PartialEq, Debug, Hash)]
pub struct Pending {
    pub id: u64,
    pub text: String,
    /// No prompt matching it arrived in 15 s.
    pub unconfirmed: bool,
    /// Nobody said whether it was sent, so its text is back in the composer
    /// too; it leaves there once the conversation shows it.
    pub put_back: bool,
    /// The last row shown when it went out. It is drawn right after that
    /// row, and only prompts after it can confirm it: matched against the
    /// whole conversation, a second `/context` was confirmed at once by the
    /// first (measured on the phone, 2026-11-05).
    pub anchor: Option<String>,
}

impl Pending {
    /// A slash command is confirmed by any slash command after its anchor,
    /// not only one with its own name: the agent writes a command down
    /// under the name it knows it by, so `/new` arrives as `/clear` (Claude
    /// Code, 2026-12-05), and waiting for the word typed left a `/new`
    /// "not confirmed yet" under the whole new conversation.
    pub fn confirmed_by(&self, rows: &[Row]) -> bool {
        let start = self.anchor.as_ref().and_then(|a| rows.iter().position(|r| r.key() == a)).map(|i| i + 1).unwrap_or(0);
        let command = self.text.starts_with('/');
        rows[start.min(rows.len())..].iter().any(|r| match r {
            Row::User { text, .. } => {
                let said = text.trim();
                self.text.is_empty() || said.contains(&self.text) || (command && said.starts_with('/'))
            }
            _ => false,
        })
    }
}

/// The messages still waiting once `rows` arrived. One sent before a
/// message the transcript has shown either arrived or never will (the
/// agent took it under another wording, or as a command it does not write
/// down), so it is dropped with it rather than left below the conversation.
pub fn unconfirmed(pending: &[Pending], rows: &[Row]) -> Vec<Pending> {
    let newest = pending.iter().filter(|p| p.confirmed_by(rows)).map(|p| p.id).max();
    pending.iter().filter(|p| newest.is_none_or(|n| p.id > n) && !p.confirmed_by(rows)).cloned().collect()
}

/// A run of thinking and tool steps, folded into one line.
#[derive(Clone, PartialEq, Debug, Hash)]
pub struct Fold {
    /// The first folded row's key, or where the run fell: the same as the
    /// work grows, so a fold the person opened stays open.
    pub key: String,
    pub thoughts: usize,
    pub steps: usize,
    pub failed: usize,
    /// The turn is still running and this is the run going on.
    pub live: bool,
    pub open: bool,
    /// While live: the first line of the latest thinking.
    pub progress: Option<String>,
    /// While live: the step still running.
    pub running: Option<String>,
}

#[derive(Clone, PartialEq, Debug, Hash)]
pub enum Element {
    Row(Row),
    Pending(Pending),
    /// A run with no line of the agent's to hang on: its own line.
    Fold(Fold),
    /// A line of the agent's, then the run that came with it.
    Reply(Row, Fold),
}

/// How much of a conversation a copy of it has (docs/fork-conversation.md):
/// whole turns, always.
#[derive(Clone, PartialEq, Debug)]
pub enum ForkCut {
    /// Every finished turn.
    AllTurns,
    /// Those before this message of the person's, which goes in the draft.
    Before(String),
    /// Those up to the end of the one this row is in.
    Through(String),
}

/// What Fork From Here means on each element, or why it cannot be offered
/// there; None where there is nothing to fork from. `is_unfinished`: the
/// last turn is still going.
pub fn fork_cuts(elements: &[Element], is_unfinished: bool) -> Vec<Option<Result<ForkCut, &'static str>>> {
    let prompt_key = |element: &Element| match element {
        Element::Row(Row::User { key, queued: false, .. }) => Some(key.clone()),
        _ => None,
    };
    let last_prompt = elements.iter().rposition(|element| prompt_key(element).is_some());
    let mut turn_key = None;
    let cut_of = |(place, element): (usize, &Element)| {
        if let Some(key) = prompt_key(element) {
            turn_key = Some(key.clone());
            return Some(Ok(ForkCut::Before(key)));
        }
        let row_key = match element {
            Element::Row(Row::User { .. }) => return Some(Err("sent while the agent was working")),
            Element::Row(Row::Note { .. }) | Element::Pending(_) => return None,
            Element::Row(row) | Element::Reply(row, _) => Some(row.key().to_string()),
            // A run has no row of its own; its turn has.
            Element::Fold(_) => turn_key.clone(),
        };
        if is_unfinished && last_prompt.is_none_or(|prompt_place| place > prompt_place) {
            return Some(Err("this turn is not finished"));
        }
        row_key.map(|key| Ok(ForkCut::Through(key)))
    };
    elements.iter().enumerate().map(cut_of).collect()
}

impl Element {
    pub fn key(&self) -> String {
        match self {
            Element::Row(r) | Element::Reply(r, _) => format!("r:{}", r.key()),
            Element::Pending(p) => format!("p:{}", p.id),
            Element::Fold(f) => format!("f:{}", f.key),
        }
    }
}

/// The first line of prose in a text, for a fold's progress line: fences,
/// rules and table rows skipped, heading and list marks taken off.
pub fn first_line(text: &str) -> Option<String> {
    let mut fence = false;
    for raw in text.lines() {
        let mut line = raw.trim();
        if line.starts_with("```") {
            fence = !fence;
            continue;
        }
        if fence || line.starts_with('|') || line.chars().all(|c| "-*_=".contains(c)) {
            continue;
        }
        loop {
            let stripped = ["#", ">", "- ", "* ", "+ "].iter().find_map(|m| line.strip_prefix(m));
            match stripped {
                Some(rest) => line = rest.trim_start(),
                None => break,
            }
        }
        let clean: String = line.chars().filter(|c| !"*_`".contains(*c)).collect();
        if !clean.trim().is_empty() {
            return Some(clean.trim().to_string());
        }
    }
    None
}

fn is_running_tool(r: &Row) -> bool {
    matches!(r, Row::Tool { result: None, .. })
}

/// The rows as drawn. A sent message sits right after the row that was last
/// when it went out; each run of thinking and tools is one fold, attached
/// to the agent's line before it (most often what the agent just said is
/// what it then did), else waiting for the next line, else on its own. The
/// last turn is the running one — unless a message is on its way, in which
/// case its prompt has not reached the transcript yet and the last turn is
/// finished.
pub fn elements(rows: &[Row], pending: &[Pending], working: bool, open: &HashSet<String>) -> Vec<Element> {
    let keys: HashSet<&str> = rows.iter().map(Row::key).collect();
    let mut by_anchor: HashMap<&str, Vec<&Pending>> = HashMap::new();
    for p in pending {
        if let Some(a) = p.anchor.as_deref().filter(|a| keys.contains(a)) {
            by_anchor.entry(a).or_default().push(p);
        }
    }
    let mut out = Vec::new();
    let sent_after = |out: &mut Vec<Element>, key: &str| {
        if let Some(list) = by_anchor.get(key) {
            out.extend(list.iter().map(|p| Element::Pending((*p).clone())));
        }
    };
    let fold = |stretch: &[Row], key: String, live: bool| {
        let (mut thoughts, mut steps, mut failed) = (0, 0, 0);
        let (mut progress, mut running) = (None, None);
        for row in stretch {
            match row {
                Row::Thinking { text, .. } => {
                    thoughts += 1;
                    progress = first_line(text).or(progress);
                }
                Row::Tool { name, summary, result, error, .. } => {
                    steps += 1;
                    if *error {
                        failed += 1;
                    }
                    // Tools run side by side: one that came back does not
                    // mean the one before it did.
                    if result.is_none() {
                        running = Some(format!("{name}  {summary}"));
                    }
                }
                _ => {}
            }
        }
        let is_open = open.contains(&key);
        Fold {
            key,
            thoughts,
            steps,
            failed,
            live,
            open: is_open,
            progress: if live { progress } else { None },
            running: if live { running } else { None },
        }
    };

    enum Item<'a> {
        Text(&'a Row, Vec<Row>, String),
        Other(&'a Row),
        Loose(Vec<Row>, String),
    }

    let mut turns: Vec<Vec<&Row>> = vec![Vec::new()];
    for row in rows {
        if matches!(row, Row::User { .. }) {
            turns.push(vec![row]);
        } else {
            turns.last_mut().unwrap().push(row);
        }
    }
    let turn_count = turns.len();
    for (t, turn) in turns.into_iter().enumerate() {
        let live = working && t == turn_count - 1 && pending.is_empty();
        let turn_key = turn.first().map(|r| r.key().to_string()).unwrap_or_else(|| "start".into());
        let mut items: Vec<Item> = Vec::new();
        let mut stretch: Vec<Row> = Vec::new();
        let mut lead: Option<(Vec<Row>, String)> = None;
        let close_run = |items: &mut Vec<Item>, stretch: &mut Vec<Row>, lead: &mut Option<(Vec<Row>, String)>| {
            if stretch.is_empty() {
                return;
            }
            let taken = std::mem::take(stretch);
            if let Some(Item::Text(_, run, _)) = items.last_mut() {
                run.extend(taken);
            } else if let Some((run, _)) = lead.as_mut() {
                run.extend(taken);
            } else {
                *lead = Some((taken, format!("{turn_key}#{}", items.len())));
            }
        };
        for row in turn {
            match row {
                Row::Thinking { .. } | Row::Tool { .. } => stretch.push(row.clone()),
                Row::Agent { .. } | Row::Narration { .. } => {
                    close_run(&mut items, &mut stretch, &mut lead);
                    let (run, key) = lead.take().unwrap_or_else(|| (Vec::new(), format!("w:{}", row.key())));
                    items.push(Item::Text(row, run, key));
                }
                _ => {
                    close_run(&mut items, &mut stretch, &mut lead);
                    if let Some((run, key)) = lead.take() {
                        items.push(Item::Loose(run, key));
                    }
                    items.push(Item::Other(row));
                }
            }
        }
        let live_run = live && !stretch.is_empty();
        close_run(&mut items, &mut stretch, &mut lead);
        if let Some((run, key)) = lead.take() {
            items.push(Item::Loose(run, key));
        }
        let n = items.len();
        for (i, item) in items.into_iter().enumerate() {
            let holds_running = match &item {
                Item::Text(_, run, _) | Item::Loose(run, _) => run.iter().any(is_running_tool),
                Item::Other(_) => false,
            };
            let is_live = live && i == n - 1 && (live_run || holds_running);
            match item {
                Item::Other(row) => {
                    out.push(Element::Row(row.clone()));
                    sent_after(&mut out, row.key());
                }
                Item::Text(row, run, _) if run.is_empty() => {
                    out.push(Element::Row(row.clone()));
                    sent_after(&mut out, row.key());
                }
                Item::Text(row, run, key) => {
                    let f = fold(&run, key, is_live);
                    let shown = f.open;
                    out.push(Element::Reply(row.clone(), f));
                    if shown {
                        out.extend(run.iter().cloned().map(Element::Row));
                    }
                    for r in &run {
                        sent_after(&mut out, r.key());
                    }
                    sent_after(&mut out, row.key());
                }
                Item::Loose(run, key) => {
                    let f = fold(&run, key, is_live);
                    let shown = f.open;
                    out.push(Element::Fold(f));
                    if shown {
                        out.extend(run.iter().cloned().map(Element::Row));
                    }
                    for r in &run {
                        sent_after(&mut out, r.key());
                    }
                }
            }
        }
    }
    out.extend(
        pending
            .iter()
            .filter(|p| !p.anchor.as_deref().is_some_and(|a| keys.contains(a)))
            .map(|p| Element::Pending(p.clone())),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fork_is_offered_by_whole_turns() {
        let user = |key: &str, queued: bool| {
            Element::Row(Row::User { key: key.into(), text: "x".into(), queued, at: None, previous_at: None, cache_expired: None, number: None, previous_turn: None })
        };
        let agent = |key: &str| Element::Row(Row::Agent { key: key.into(), text: "x".into() });
        let fold = Element::Fold(Fold { key: "where it fell".into(), thoughts: 0, steps: 1, failed: 0, live: false, open: false, progress: None, running: None });
        let note = Element::Row(Row::Note { key: "n".into(), text: "x".into(), conversation: None });
        let elements = [agent("a0"), user("q1", false), agent("a1"), note, user("q2", false), user("late", true), fold, agent("a2")];
        let before = |key: &str| Some(Ok(ForkCut::Before(key.into())));
        let through = |key: &str| Some(Ok(ForkCut::Through(key.into())));
        let late = Some(Err("sent while the agent was working"));
        // A run of steps goes by its turn's prompt: attache-host takes the
        // turn a row is in, whichever row of it is named.
        assert_eq!(
            fork_cuts(&elements, false),
            [through("a0"), before("q1"), through("a1"), None, before("q2"), late.clone(), through("q2"), through("a2")]
        );
        let going = Some(Err("this turn is not finished"));
        assert_eq!(fork_cuts(&elements, true), [through("a0"), before("q1"), through("a1"), None, before("q2"), late, going.clone(), going]);
    }

    fn user(k: &str) -> Row {
        Row::User { key: k.into(), text: "hi".into(), queued: false, at: None, previous_at: None, cache_expired: None, number: None, previous_turn: None }
    }
    fn agent(k: &str) -> Row {
        Row::Agent { key: k.into(), text: "ok".into() }
    }
    fn tool(k: &str, done: bool) -> Row {
        Row::Tool {
            key: k.into(),
            name: "Bash".into(),
            summary: "ls".into(),
            detail: String::new(),
            result: done.then(String::new),
            error: false,
            diff: vec![],
        }
    }

    #[test]
    fn a_run_hangs_on_the_line_before_it() {
        let rows = vec![user("u1"), agent("a1"), tool("t1", true), tool("t2", true), agent("a2")];
        let e = elements(&rows, &[], false, &HashSet::new());
        assert_eq!(e.len(), 3);
        assert!(matches!(&e[1], Element::Reply(Row::Agent { key, .. }, f) if key == "a1" && f.steps == 2));
        assert!(matches!(&e[2], Element::Row(Row::Agent { key, .. }) if key == "a2"));
    }

    #[test]
    fn a_run_before_any_line_waits_for_the_next_one() {
        let rows = vec![user("u1"), tool("t1", true), agent("a1")];
        let e = elements(&rows, &[], false, &HashSet::new());
        assert!(matches!(&e[1], Element::Reply(_, f) if f.key == "u1#1" && f.steps == 1));
    }

    #[test]
    fn the_running_step_is_live_and_open_folds_show_their_rows() {
        let rows = vec![user("u1"), tool("t1", false)];
        let mut open = HashSet::new();
        open.insert("u1#1".to_string());
        let e = elements(&rows, &[], true, &open);
        assert!(matches!(&e[1], Element::Fold(f) if f.live && f.running.as_deref() == Some("Bash  ls")));
        assert!(matches!(&e[2], Element::Row(Row::Tool { .. })));
    }

    #[test]
    fn a_sent_message_sits_after_its_anchor_and_is_confirmed_only_after_it() {
        let rows = vec![user("u1"), agent("a1")];
        let p = Pending { id: 1, text: "hi".into(), unconfirmed: false, put_back: false, anchor: Some("a1".into()) };
        assert!(!p.confirmed_by(&rows));
        let e = elements(&rows, std::slice::from_ref(&p), false, &HashSet::new());
        assert!(matches!(e.last(), Some(Element::Pending(_))));
        let more = vec![user("u1"), agent("a1"), user("u2")];
        assert!(p.confirmed_by(&more));
    }

    fn said(k: &str, text: &str) -> Row {
        Row::User { key: k.into(), text: text.into(), queued: false, at: None, previous_at: None, cache_expired: None, number: None, previous_turn: None }
    }

    // Typed `/new`, then a prompt: Claude wrote the command down as `/clear`
    // in a new transcript, and the `/new` stayed under everything after it.
    #[test]
    fn a_command_written_down_under_another_name_is_confirmed() {
        let new = Pending { id: 1, text: "/new".into(), unconfirmed: true, put_back: false, anchor: Some("old-a9".into()) };
        let prompt = Pending { id: 2, text: "look at this".into(), unconfirmed: false, put_back: false, anchor: Some("c1".into()) };
        assert!(new.confirmed_by(&[said("c1", "/clear")]));
        assert!(!new.confirmed_by(&[agent("a1")]));
        // A plain message is still matched by its words only.
        assert!(!prompt.confirmed_by(&[said("c1", "/clear"), said("u2", "/compact")]));
        let rows = vec![said("c1", "/clear"), said("u2", "look at this")];
        assert!(unconfirmed(&[new.clone(), prompt.clone()], &rows).is_empty());
    }

    #[test]
    fn a_message_sent_before_one_the_transcript_showed_is_dropped() {
        let lost = Pending { id: 1, text: "worded one way".into(), unconfirmed: true, put_back: false, anchor: Some("a1".into()) };
        let next = Pending { id: 2, text: "second".into(), unconfirmed: false, put_back: false, anchor: Some("a1".into()) };
        let later = Pending { id: 3, text: "third".into(), unconfirmed: false, put_back: false, anchor: Some("a1".into()) };
        let rows = vec![agent("a1"), said("u2", "second")];
        let left = unconfirmed(&[lost, next, later.clone()], &rows);
        assert_eq!(left, vec![later]);
    }
}
