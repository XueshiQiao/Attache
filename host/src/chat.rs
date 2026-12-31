//! The rows of a conversation, as every client draws them, and how a
//! transcript reader hands them out.

use serde_json::{json, Value};

/// One row. `key` is stable across rereads of the same file, so a client
/// can keep what it drew.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    User {
        key: String,
        text: String,
        queued: bool,
        /// When it was sent, epoch seconds.
        at: Option<u64>,
        /// When the conversation last moved before it — the previous turn's
        /// last record — so a client can say how long that turn took and
        /// how long the person was away.
        previous_at: Option<u64>,
        /// Whether the prompt cache had lapsed by the time it was sent: the
        /// last main-thread request was longer ago than the lifetime that
        /// request wrote. Only Claude's transcripts say enough to know.
        cache_expired: Option<bool>,
        /// Which of the person's messages this is in the file, from 1 —
        /// counted from the file's start, not the window read.
        number: Option<u64>,
        /// What the turn before it cost and took, when the person sent it
        /// outside a turn (a queued message arrives inside one).
        previous_turn: Option<Turn>,
    },
    Agent {
        key: String,
        text: String,
    },
    Thinking {
        key: String,
        text: String,
    },
    /// A line the agent wrote to the person along the way that its
    /// transcript files as thinking: Claude Code's narration. Shown like a
    /// reply, not folded with the work.
    Narration {
        key: String,
        text: String,
    },
    /// A tool call, with its result once one has come back.
    Tool {
        key: String,
        name: String,
        summary: String,
        detail: String,
        result: Option<String>,
        error: bool,
        /// For a file change, what changed, line by line.
        diff: Vec<DiffLine>,
    },
    /// What a slash command or a `!` shell command printed; `raw` keeps the
    /// colour codes (`/context` draws its chart in colours).
    Output {
        key: String,
        text: String,
        error: bool,
        raw: String,
    },
    /// `conversation`: the other one it is about, when it is (where a copy
    /// leaves its original).
    Note {
        key: String,
        text: String,
        conversation: Option<String>,
    },
}

/// One line of a file change: `kind` is `+`, `-`, ` ` for context, or `…`
/// where unchanged lines were left out.
#[derive(Clone, Debug, PartialEq)]
pub struct DiffLine {
    pub kind: char,
    pub text: String,
}

impl DiffLine {
    pub fn new(kind: char, text: &str) -> DiffLine {
        DiffLine {
            kind,
            text: text.to_owned(),
        }
    }
}

impl Item {
    pub fn to_json(&self) -> Value {
        match self {
            Item::User {
                key,
                text,
                queued,
                at,
                previous_at,
                cache_expired,
                number,
                previous_turn,
            } => {
                let mut v = json!({ "type": "user", "key": key, "text": text, "queued": queued });
                if let Some(n) = number {
                    v["number"] = json!(n);
                }
                if let Some(t) = previous_turn {
                    v["previous_turn"] = t.to_json();
                }
                if let Some(at) = at {
                    v["at"] = json!(at);
                }
                if let Some(p) = previous_at {
                    v["previous_at"] = json!(p);
                }
                if let Some(c) = cache_expired {
                    v["cache_expired"] = json!(c);
                }
                v
            }
            Item::Agent { key, text } => json!({ "type": "agent", "key": key, "text": text }),
            Item::Thinking { key, text } => json!({ "type": "thinking", "key": key, "text": text }),
            Item::Narration { key, text } => {
                json!({ "type": "narration", "key": key, "text": text })
            }
            Item::Tool {
                key,
                name,
                summary,
                detail,
                result,
                error,
                diff,
            } => json!({
                "type": "tool", "key": key, "name": name, "summary": summary, "detail": detail,
                "result": result, "error": error,
                "diff": diff.iter().map(|d| json!([d.kind.to_string(), d.text])).collect::<Vec<_>>(),
            }),
            Item::Output {
                key,
                text,
                error,
                raw,
            } => json!({ "type": "output", "key": key, "text": text, "error": error, "raw": raw }),
            Item::Note { key, text, conversation } => {
                let mut note_row = json!({ "type": "note", "key": key, "text": text });
                if let Some(other_id) = conversation {
                    note_row["conversation"] = json!(other_id);
                }
                note_row
            }
        }
    }
}

/// What a transcript says about the agent itself, as of its latest reply.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Said {
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The model and effort the agent said it was switched to since its last
    /// reply, in its own words (`Sonnet 5.6`, `high`): what the next request
    /// runs on, where `model` is what the last one did.
    pub switched_model: Option<String>,
    pub switched_effort: Option<String>,
    /// What the latest request put in the window.
    pub context_tokens: Option<u64>,
    pub version: Option<String>,
    /// When the latest main-thread request went out, epoch seconds: the
    /// prompt cache's lifetime runs from the request.
    pub last_request_at: Option<u64>,
    /// The cache lifetime the latest requests wrote, in seconds.
    pub cache_ttl: Option<u64>,
    /// The latest record's time, epoch seconds: once the agent is done,
    /// when its last turn ended.
    pub last_at: Option<u64>,
    /// The running (or last) turn so far.
    pub turn: Option<Turn>,
}

/// What one turn — from a message the person sent outside a turn to the
/// next — cost and took, summed over its requests to the model.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Turn {
    pub requests: u64,
    /// Everything sent, summed over the requests: fresh input, what was read
    /// from the cache and what was written to it. Each request sends the
    /// whole conversation again, so this is large.
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    /// How many of its requests found the prompt cache gone (`judge_cache`).
    /// The share cached cannot say it: summed over a long turn, one request
    /// that sent 170k tokens again hides among sixty that hit.
    pub cache_lost: u64,
    /// What the model wrote, its thinking included.
    pub output: u64,
    pub thinking: u64,
    /// The output of the requests whose start and end are both known, and
    /// how long those took from going out to their last record: a rate is
    /// one over the other. Running tools is in no request, so it is not in
    /// here.
    pub timed_output: u64,
    pub model_ms: u64,
    pub tools: u64,
    pub tools_failed: u64,
    pub files: u64,
    pub added: u64,
    pub removed: u64,
    /// The model of its last step that wrote text for the person — the
    /// answer they read. agy's Orchestrator mode answers with the planner
    /// or the executor, about half each (docs/agy-orchestrator-models.md),
    /// so it is read off the step and never assumed from the mode.
    pub reply_model: Option<String>,
    /// The person stopped it.
    pub interrupted: bool,
    /// What its requests cost at list price (`prices.rs`), in dollars; None
    /// when no request's model is in the price table.
    pub cost_usd: Option<f64>,
}

impl Turn {
    pub fn to_json(&self) -> Value {
        json!({
            "requests": self.requests, "input": self.input, "cache_read": self.cache_read,
            "cache_write": self.cache_write, "cache_lost": self.cache_lost, "output": self.output, "thinking": self.thinking,
            "timed_output": self.timed_output, "model_ms": self.model_ms,
            "tools": self.tools, "tools_failed": self.tools_failed,
            "files": self.files, "added": self.added, "removed": self.removed,
            "interrupted": self.interrupted, "cost_usd": self.cost_usd,
            "reply_model": self.reply_model,
        })
    }

    /// Counts one request (`judge_cache`). Returns what the next request is
    /// judged against.
    pub fn count_cache(&mut self, before: Option<Before>, now: Sent) -> Before {
        let (lost, next) = judge_cache(before, now);
        if lost {
            self.cache_lost += 1;
        }
        next
    }

    /// Counts a file change shown as a diff.
    pub fn count_diff(&mut self, diff: &[DiffLine]) {
        self.added += diff.iter().filter(|d| d.kind == '+').count() as u64;
        self.removed += diff.iter().filter(|d| d.kind == '-').count() as u64;
    }
}

/// One step of the plan an agent keeps while a turn runs: agy's
/// `update_steps`. `status` is the agent's own word — agy's are `pending`,
/// `in_progress`, `done`, `skipped` and `failed` — passed on as it is.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanStep {
    pub title: String,
    pub status: String,
}

impl PlanStep {
    pub fn to_json(&self) -> Value {
        json!({ "title": self.title, "status": self.status })
    }
}

/// A reader for one agent's transcript, fed one line at a time.
pub trait Transcript {
    fn accept(&mut self, line: &str);
    fn items(&self) -> &[Item];
    fn said(&self) -> Said;
    /// The plan of the turn running now, empty when it has none.
    fn plan(&self) -> &[PlanStep] {
        &[]
    }
    /// Called once after the first read, which started at `start` in
    /// `path`: a reader whose plan may have been set before that point
    /// looks back for it.
    fn look_back(&mut self, _path: &std::path::Path, _start: u64) {}
    /// How many of the person's messages came before the window read, so
    /// the ones in it are numbered from the file's start.
    fn count_from(&mut self, _people_before: u64) {}
    /// The session this conversation continues in, when the file says it
    /// moved on (Claude's `continued-in`).
    fn continued_in(&self) -> Option<String> {
        None
    }
}

/// The first row that differs, for sending only what changed: almost
/// always the tail (a new reply, a tool's result, a rewind).
pub fn first_change(old: &[Item], new: &[Item]) -> Option<usize> {
    let same = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    (same < old.len() || same < new.len()).then_some(same)
}

/// Kotlin's `String.lines()`, which the clients' readers were written
/// against: a trailing newline leaves an empty last line.
pub fn lines(s: &str) -> Vec<&str> {
    s.split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect()
}

/// At most `n` characters.
pub fn take(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((i, _)) => s[..i].to_owned(),
        None => s.to_owned(),
    }
}

/// A line diff for a file change, as the terminal draws one: changed lines
/// with two lines of context, and the unchanged stretches between left out.
pub mod line_diff {
    use super::{lines, DiffLine};

    /// Past this many lines a side, the change is shown as removed then
    /// added rather than aligned: the alignment is quadratic.
    pub const MAX_LINES: usize = 400;
    const CONTEXT: usize = 2;

    pub fn of(old: &str, new: &str) -> Vec<DiffLine> {
        let a: Vec<&str> = if old.is_empty() {
            Vec::new()
        } else {
            lines(old)
        };
        let b: Vec<&str> = if new.is_empty() {
            Vec::new()
        } else {
            lines(new)
        };
        if a.len() > MAX_LINES || b.len() > MAX_LINES {
            return a
                .iter()
                .take(MAX_LINES)
                .map(|l| DiffLine::new('-', l))
                .chain(b.iter().take(MAX_LINES).map(|l| DiffLine::new('+', l)))
                .collect();
        }
        // Longest common subsequence, then walked forwards.
        let mut lcs = vec![vec![0u32; b.len() + 1]; a.len() + 1];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                lcs[i][j] = if a[i] == b[j] {
                    lcs[i + 1][j + 1] + 1
                } else {
                    lcs[i + 1][j].max(lcs[i][j + 1])
                };
            }
        }
        let mut all = Vec::new();
        let (mut i, mut j) = (0, 0);
        while i < a.len() || j < b.len() {
            if i < a.len() && j < b.len() && a[i] == b[j] {
                all.push(DiffLine::new(' ', a[i]));
                i += 1;
                j += 1;
            } else if i < a.len() && (j == b.len() || lcs[i + 1][j] >= lcs[i][j + 1]) {
                // Removed before added where both fit, as the terminal draws it.
                all.push(DiffLine::new('-', a[i]));
                i += 1;
            } else {
                all.push(DiffLine::new('+', b[j]));
                j += 1;
            }
        }
        // Keep each change with its context; fold what lies between.
        let mut keep = vec![false; all.len()];
        for (k, line) in all.iter().enumerate() {
            if line.kind != ' ' {
                let around = k.saturating_sub(CONTEXT)..=(k + CONTEXT).min(all.len() - 1);
                keep[around].fill(true);
            }
        }
        let mut out = Vec::new();
        let mut folded = false;
        for (k, line) in all.into_iter().enumerate() {
            if keep[k] {
                out.push(line);
                folded = false;
            } else if !folded {
                out.push(DiffLine::new('…', ""));
                folded = true;
            }
        }
        out
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn render(d: &[DiffLine]) -> Vec<String> {
            d.iter().map(|l| format!("{}{}", l.kind, l.text)).collect()
        }

        #[test]
        fn a_change_keeps_two_lines_of_context_and_folds_the_rest() {
            let old = "1\n2\n3\n4\n5\n6\n7\n8\n9";
            let new = "1\n2\n3\n4\nfive\n6\n7\n8\n9";
            assert_eq!(
                render(&of(old, new)),
                vec!["…", " 3", " 4", "-5", "+five", " 6", " 7", "…"]
            );
        }

        #[test]
        fn a_new_file_is_all_added_and_an_emptied_one_all_removed() {
            assert_eq!(render(&of("", "a\nb")), vec!["+a", "+b"]);
            assert_eq!(render(&of("a", "")), vec!["-a"]);
        }

        #[test]
        fn a_huge_change_is_not_aligned() {
            let old = (0..500)
                .map(|i| i.to_string())
                .collect::<Vec<_>>()
                .join("\n");
            let d = of(&old, "x");
            assert_eq!(d.len(), MAX_LINES + 1);
            assert_eq!(d.last().unwrap().kind, '+');
        }
    }
}

/// The request before, as the next one is judged against it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Before {
    /// Everything it sent.
    pub sent: u64,
    /// It read back what it shared with the request before it: the cache
    /// was there, so it can be lost now.
    pub warm: bool,
    /// When it ended (its last record), epoch milliseconds, if known.
    pub end_ms: Option<u64>,
}

/// A cache is expected to last this long after the request that used it;
/// gone after a longer pause, it lapsed as it should, and that is no news.
/// The owner's figure (2026-12-09): Claude Code writes one-hour caches, and
/// Gemini's "best effort, up to 12 hours" measures at about an hour too.
pub const CACHE_KEPT_MS: u64 = 3_600_000;

/// One request, as `judge_cache` reads it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sent {
    /// Everything it sent: fresh, read from the cache and written to it.
    pub sent: u64,
    /// What it read from the cache.
    pub read: u64,
    /// When it went out and when it ended, epoch milliseconds, if known.
    pub start_ms: Option<u64>,
    pub end_ms: Option<u64>,
}

/// Whether a request found the prompt cache gone, and what the next request
/// is judged against. Lost means the cache was there and is gone: the
/// request before it on the same model read from the cache, and this one,
/// within an hour, read nothing at all.
///
/// Nothing at all, not "less than it shares with the request before": a
/// request that reads part of its prompt back proves the cache alive, and
/// what it did not read is content that changed after that point. Measured
/// over every transcript on the owner's machine (2026-12-09): all 24 such
/// partial reads in 417 Claude conversations followed Claude Code editing
/// what it sends (thinking dropped from the history, a new account or
/// organisation, the tool list changed), reading back exactly the system
/// prompt; in agy, 97 of 138 partial reads stopped at a length read before
/// in the same conversation, and within a minute of the request before a
/// read fell short 0.6% of the time with nothing in between and 8.9% when
/// agy had just inserted a system message (a plan handoff, a task
/// notification) — content changing, not a cache failing. The owner cares
/// whether the cache failed (2026-12-09), so those are not marked.
///
/// So a request is not judged
/// - when the request before it on the same model read nothing: the
///   conversation's first request, Gemini's second as often as not (0 of
///   17.5k ten seconds after the first, a cache still being made), and the
///   request after a loss, which is the same loss (the owner's rule);
/// - when more than `CACHE_KEPT_MS` passed since that request ended: a cache
///   gone two days later lapsed as it should (the owner's rule). Unknown
///   times are judged.
///
/// "The request before" is the one before on the same model: each model
/// has a cache of its own. agy's orchestration alternates Gemini 4 Neon
/// and Hydrogen in one conversation; measured on the owner's, Neon read
/// back 488k of its own last request after a Hydrogen one in between.
/// Callers keep one `Before` per model, and start them all again after a
/// compaction, whose summary no cache holds.
pub fn judge_cache(before: Option<Before>, now: Sent) -> (bool, Before) {
    let next = |warm| Before { sent: now.sent, warm, end_ms: now.end_ms.or(now.start_ms) };
    let warm = now.read > 0;
    let Some(b) = before else {
        return (false, next(warm));
    };
    let paused = match (b.end_ms, now.start_ms.or(now.end_ms)) {
        (Some(a), Some(z)) => z.saturating_sub(a) > CACHE_KEPT_MS,
        _ => false,
    };
    (b.warm && !paused && !warm, next(warm))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(k: &str) -> Item {
        Item::Note {
            key: k.into(),
            text: k.into(),
            conversation: None,
        }
    }

    #[test]
    fn only_what_changed_is_sent() {
        let a = vec![note("1"), note("2")];
        assert_eq!(first_change(&a, &a), None);
        assert_eq!(
            first_change(&a, &[note("1"), note("2"), note("3")]),
            Some(2)
        );
        assert_eq!(first_change(&a, &[note("1"), note("x")]), Some(1));
        // A rewind that removed the tail.
        assert_eq!(first_change(&a, &[note("1")]), Some(1));
        assert_eq!(first_change(&a, &[]), Some(0));
    }

    #[test]
    fn only_a_cache_that_was_there_and_should_still_be_is_lost() {
        let at = |min: u64| Some(min * 60_000);
        let warm = |sent| Some(Before { sent, warm: true, end_ms: at(0) });
        let cold = |sent| Some(Before { sent, warm: false, end_ms: at(0) });
        let req = |sent, read, min| Sent { sent, read, start_ms: at(min), end_ms: at(min) };
        let lost = |b, now| judge_cache(b, now).0;
        // 26 minutes after a hit: nothing read back.
        assert!(lost(warm(168_000), req(170_000, 0, 26)));
        assert!(!lost(warm(168_000), req(170_000, 160_000, 26)));
        // Only the system prompt read back, 15 s after agy inserted a system
        // message: the cache is alive, the content after it changed.
        assert!(!lost(warm(438_000), req(439_000, 19_017, 0)));
        assert!(judge_cache(warm(438_000), req(439_000, 19_017, 0)).1.warm);
        // Two days later it lapsed as it should; an hour is still news.
        assert!(!lost(warm(143_000), req(160_000, 0, 2 * 24 * 60)));
        assert!(!lost(warm(143_000), req(160_000, 0, 61)));
        assert!(lost(warm(143_000), req(160_000, 0, 59)));
        // Times not known: judged.
        assert!(lost(warm(168_000), Sent { sent: 170_000, read: 0, ..Sent::default() }));
        // The conversation's first request, and the one after it.
        assert_eq!(
            judge_cache(None, req(17_580, 0, 0)),
            (false, Before { sent: 17_580, warm: false, end_ms: at(0) })
        );
        assert!(!lost(cold(17_580), req(18_462, 0, 0)));
        // After a request that lost it, reading nothing again is no news.
        assert!(!lost(cold(160_000), req(162_000, 0, 1)));
        // No floor in tokens: a short conversation's cache is lost too.
        assert!(lost(warm(6_000), req(7_000, 0, 1)));
    }

    #[test]
    fn take_counts_characters_not_bytes() {
        assert_eq!(take("中文字", 2), "中文");
        assert_eq!(take("ab", 5), "ab");
    }
}
