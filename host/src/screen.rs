//! `attache-host screen <%pane>`: what Claude Code has on screen that a
//! client may act on, read from `capture-pane`.
//!
//! ```text
//! {"pane","kind","prompt":<bool>,"approval":{…}|null,"panel":[…]|null,"activity":{…}|null,"suggestion":"…"|null}
//! ```
//!
//! These readers decide which keys reach an agent, and a key in the wrong
//! place is the one mistake a client cannot take back: an Esc that lands on
//! Claude's idle prompt is half of the two that open its rewind menu, a Tab
//! there turns thinking on or off, and either can cost the session its
//! prompt cache. So they are deliberately narrow (a miss costs a trip to the
//! terminal), they live here once rather than in every client, and `input`
//! runs them again itself, holding the pane, immediately before it presses
//! anything: what a client was shown is a request, not a permission.
//!
//! Ported from the phone's `ApprovalPrompts`, `ScreenPanels` and
//! `AgentActivities` (AttacheAndroid, 2026-11-05/06), which were read from
//! real captures of Claude Code 2.1.x. Only Claude's screen is read: the
//! layouts are Claude's, and on any other agent every reading is null.

use crate::agents::{discover, Agent};
use crate::host::RealHost;
use crate::tmux;
use serde_json::{json, Value};

/// Rows of history above the visible screen read with it: an approval's
/// subject can start above the top of a short pane.
const HISTORY: &str = "-40";

pub fn run(args: &[String]) -> i32 {
    let [pane] = args else {
        return usage();
    };
    if !is_pane(pane) {
        return usage();
    }
    let Some(agent) = discover(&RealHost, Some(pane)).into_iter().next() else {
        println!("{}", json!({ "pane": pane, "kind": null }));
        return 0;
    };
    let read = Reading::of(&agent);
    println!("{}", read.to_json(&agent));
    0
}

fn usage() -> i32 {
    eprintln!("Usage: attache-host screen <%pane>");
    2
}

pub fn is_pane(p: &str) -> bool {
    p.starts_with('%') && p.len() > 1 && p[1..].chars().all(|c| c.is_ascii_digit())
}

/// The pane's screen, as the readers here want it.
pub fn capture(pane: &str) -> Vec<String> {
    tmux::lines(&["capture-pane", "-p", "-J", "-t", pane, "-S", HISTORY])
}

/// The same with its styles (`-e`): only for `suggestion`, and only when the
/// plain screen could be showing one (`Reading::may_suggest`).
pub fn capture_styled(pane: &str) -> Vec<String> {
    tmux::lines(&["capture-pane", "-p", "-e", "-J", "-t", pane, "-S", HISTORY])
}

/// Everything read off one capture of one Claude pane.
pub struct Reading {
    pub prompt: bool,
    pub approval: Option<Approval>,
    pub panel: Option<Vec<String>>,
    /// A hash of `panel`: an Enter, the key that chooses, is pressed only
    /// on the very panel the person was shown.
    pub panel_fingerprint: Option<String>,
    /// A question Claude asked with `AskUserQuestion`, as a menu to pick from.
    pub question: Option<Question>,
    pub activity: Option<Activity>,
    /// The next message Claude suggests, dim in its empty input box once a
    /// turn has ended (Tab or → takes it there). Only ever offered: a client
    /// puts it in its own composer, and nothing is sent to the pane for it.
    pub suggestion: Option<String>,
}

impl Reading {
    pub fn of(agent: &Agent) -> Reading {
        match agent.kind {
            "claude" => {
                let rows = capture(&agent.pane.id);
                let mut read = Reading::from_lines(&rows);
                if read.may_suggest(&rows) {
                    read.suggestion = suggestion(&capture_styled(&agent.pane.id));
                }
                read
            }
            "agy" => Reading::from_agy_lines(&capture(&agent.pane.id)),
            _ => Reading::nothing(),
        }
    }

    /// An agy pane: its status line and nothing else. Its menus and its
    /// input box are not Claude's, and every key to agy is decided
    /// elsewhere (`input`), so only what is being done is read here.
    pub fn from_agy_lines(rows: &[String]) -> Reading {
        Reading {
            activity: agy_activity(rows),
            ..Reading::nothing()
        }
    }

    pub fn nothing() -> Reading {
        Reading {
            prompt: false,
            approval: None,
            panel: None,
            panel_fingerprint: None,
            question: None,
            activity: None,
            suggestion: None,
        }
    }

    /// Whether the plain screen could be showing a suggestion: the idle input
    /// box with text in it, nothing over it and no turn running. Which is
    /// typed and which is offered only the styles tell, so only then is a
    /// second, styled capture worth a process.
    pub fn may_suggest(&self, rows: &[String]) -> bool {
        if !self.prompt || self.activity.is_some() || self.approval.is_some() || self.question.is_some() || self.panel.is_some() {
            return false;
        }
        let lines = trimmed(rows);
        input_box(&lines).is_some_and(|(top, bottom)| {
            bottom == top + 2 && lines[top + 1].trim_start().strip_prefix('❯').is_some_and(|rest| !rest.trim().is_empty())
        })
    }

    pub fn from_lines(rows: &[String]) -> Reading {
        let approval = approval(rows);
        let question = if approval.is_some() { None } else { question(rows) };
        // A menu has no input box either; it is the menu, not a panel.
        let panel = if approval.is_some() || question.is_some() { None } else { panel(rows) };
        Reading {
            prompt: input_box(&trimmed(rows)).is_some(),
            panel_fingerprint: panel.as_ref().map(|p| fnv(&p.join("\n"))),
            panel,
            question,
            activity: activity(rows),
            approval,
            suggestion: None,
        }
    }

    pub fn to_json(&self, agent: &Agent) -> Value {
        json!({
            "pane": agent.pane.id,
            "kind": agent.kind,
            "prompt": self.prompt,
            "approval": self.approval.as_ref().map(Approval::to_json),
            "panel": self.panel,
            "panel_fingerprint": self.panel_fingerprint,
            "question": self.question.as_ref().map(Question::to_json),
            "activity": self.activity.as_ref().map(|a| json!({ "verb": a.verb, "detail": a.detail })),
            "suggestion": self.suggestion,
        })
    }
}

fn trimmed(rows: &[String]) -> Vec<&str> {
    let mut lines: Vec<&str> = rows.iter().map(|r| r.trim_end()).collect();
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    lines
}

/// A run of `─` from the left edge, with anything after it: a named session
/// writes its name into the rule above the box (`──── Herdr 手机端 ─`), and a
/// rule that had to be all `─` missed that box and called the bare prompt a
/// panel.
fn is_box_rule(line: &str) -> bool {
    line.trim().chars().take_while(|&c| c == '─').count() >= 20 || rule_label(line).is_some()
}

/// What Claude writes near the left end of a rule of its box, when that is
/// all the rule says: a draft taller than the rows the box may take scrolls
/// inside it, and the rules count what is out of sight. Measured on Claude
/// Code 2.1.358 (2026-12-29): the box takes 3 rows of a pane of 17 and 7 of
/// one of 24, so on a phone's pane a message of a few lines is enough.
///
/// ```text
/// ─── ↑ 1 more ────────────────────────────────
/// ─── ↓ 1 more line ───────────────────────────
/// ─── History 100/100 · ↑ 1 more line ─────────
/// ```
fn rule_label(line: &str) -> Option<&str> {
    let line = line.trim();
    let inner = line.trim_start_matches('─');
    let label = inner.trim_end_matches('─');
    if line.len() - inner.len() < 3 * '─'.len_utf8() || inner.len() == label.len() {
        return None;
    }
    let label = label.strip_prefix(' ')?.strip_suffix(' ')?;
    let number = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    let known = |part: &str| {
        let words: Vec<&str> = part.split(' ').collect();
        match words[..] {
            ["↑" | "↓", n, "more"] | ["↑" | "↓", n, "more", "line" | "lines"] => number(n),
            ["History", at] => at.split_once('/').is_some_and(|(a, b)| number(a) && number(b)),
            _ => false,
        }
    };
    label.split(" · ").all(known).then_some(label)
}

/// Whether a rule says rows of the draft are out of sight above it.
fn hides_rows_above(rule: &str) -> bool {
    rule_label(rule).is_some_and(|l| l.contains('↑'))
}

/// Claude's input box, as the indices of its two rules: a `❯` line between
/// two rules, the lower one near the bottom.
///
/// The upper rule may be anywhere above: a draft of many lines pushes it
/// up the screen, and a box looked for only in the bottom rows was missed
/// under a long draft, which made the screen read as a panel and let its
/// keys through (found by review, 2026-11-06). Only the nearest rule above
/// the lower one is its top: a draft holds no rules.
///
/// In shell mode the box's first row starts with `!` in place of the `❯`, and
/// a box missed there withheld the Enter of every `!` message a client sent:
/// the command went into the box and was never run (measured 2026-11-30 on
/// Claude Code 2.1.332). Only the first row counts, so a draft line of the
/// person's own that starts with `!` does not make a box.
///
/// A draft that scrolls in the box takes the `❯` row out of sight with it;
/// the upper rule then counts the rows above (`rule_label`), and that stands
/// for the `❯`. Missed, the box read as a panel and the Enter of a long
/// message from the phone was withheld (2026-12-29).
fn input_box(lines: &[&str]) -> Option<(usize, usize)> {
    const BOTTOM_SEARCH: usize = 14;
    let from = lines.len().saturating_sub(BOTTOM_SEARCH);
    let rules: Vec<usize> = (0..lines.len()).filter(|&i| is_box_rule(lines[i])).collect();
    rules.windows(2).rev().find_map(|pair| {
        let (top, bottom) = (pair[0], pair[1]);
        // Claude draws a no-break space after the `!`, as after the `❯`.
        let shell_mode = top + 1 < bottom
            && lines[top + 1].strip_prefix('!').and_then(|r| r.chars().next()).is_some_and(char::is_whitespace);
        let scrolled = top + 1 < bottom && hides_rows_above(lines[top]);
        (bottom >= from && (shell_mode || scrolled || (top + 1..bottom).any(|i| lines[i].trim_start().starts_with('❯'))))
            .then_some((top, bottom))
    })
}

// ---------------------------------------------------------------- suggestion

/// Claude's suggested next message, from a styled capture: the one row of
/// its input box after `❯`, every visible character of it faint (SGR 2).
/// Measured on Claude Code 2.1.33x, 2026-12-06: `\e[39m❯\u{a0}\e[2m看到了\e[0m`
/// for a suggestion, the same `❯` with plain text for what was typed. An
/// empty session's placeholder is faint too (`Try "fix lint errors"`), and
/// is not a suggestion. Narrow on purpose: text the person typed must never
/// come back to them as Claude's.
pub fn suggestion(styled: &[String]) -> Option<String> {
    let rows: Vec<Vec<(char, bool)>> = styled.iter().map(|r| faint_chars(r)).collect();
    let plain: Vec<String> = rows.iter().map(|r| r.iter().map(|(c, _)| *c).collect::<String>()).collect();
    let lines = trimmed(&plain);
    let (top, bottom) = input_box(&lines)?;
    if bottom != top + 2 {
        return None;
    }
    let row = &rows[top + 1];
    let at = row.iter().position(|(c, _)| !c.is_whitespace())?;
    if row[at].0 != '❯' {
        return None;
    }
    let rest = &row[at + 1..];
    if rest.iter().any(|(c, faint)| !c.is_whitespace() && !faint) {
        return None;
    }
    let text: String = rest.iter().map(|(c, _)| if *c == '\u{a0}' { ' ' } else { *c }).collect();
    let text = text.trim();
    if text.is_empty() || (text.starts_with("Try \"") && text.ends_with('"')) {
        return None;
    }
    Some(text.to_string())
}

/// A styled row as characters, each with whether it is drawn faint.
fn faint_chars(row: &str) -> Vec<(char, bool)> {
    styled_chars(row).into_iter().map(|(c, faint, _)| (c, faint)).collect()
}

/// A styled row as characters, each with whether it is drawn faint and
/// whether in a colour of its own. Only SGR is understood; colours' own
/// parameters (`38;5;n`, `38;2;r;g;b`) are skipped so their numbers are not
/// read as attributes.
fn styled_chars(row: &str) -> Vec<(char, bool, bool)> {
    let mut out = Vec::new();
    let mut faint = false;
    let mut coloured = false;
    let mut chars = row.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push((c, faint, coloured));
            continue;
        }
        if chars.peek() != Some(&'[') {
            chars.next();
            continue;
        }
        chars.next();
        let mut params = String::new();
        let mut last = None;
        for c in chars.by_ref() {
            if ('\x40'..='\x7e').contains(&c) {
                last = Some(c);
                break;
            }
            params.push(c);
        }
        if last != Some('m') {
            continue;
        }
        let ps: Vec<&str> = params.split(';').collect();
        let mut i = 0;
        while i < ps.len() {
            match ps[i] {
                "" | "0" => (faint, coloured) = (false, false),
                "22" => faint = false,
                "2" => faint = true,
                "39" => coloured = false,
                "30" | "31" | "32" | "33" | "34" | "35" | "36" | "37" | "90" | "91" | "92" | "93" | "94" | "95" | "96"
                | "97" => coloured = true,
                "38" | "48" | "58" => {
                    coloured |= ps[i] == "38";
                    i += match ps.get(i + 1) {
                        Some(&"5") => 2,
                        Some(&"2") => 4,
                        _ => 0,
                    };
                }
                _ => {}
            }
            i += 1;
        }
    }
    out
}

// ---------------------------------------------------------------- panel

/// A panel or picker over the input box, the way `/usage`, `/model`,
/// `/resume` and `/effort` open one: the input box is not drawn, or the
/// bottom of the screen names the keys a dialog takes. Measured with
/// `/usage` on Claude Code 2.1, 2026-11-05: the panel took the whole screen
/// and the input box came back only after Esc. Hands back the last rows.
pub fn panel(rows: &[String]) -> Option<Vec<String>> {
    const SHOWN: usize = 40;
    let mut lines = trimmed(rows);
    while lines.first().is_some_and(|l| l.trim().is_empty()) {
        lines.remove(0);
    }
    if lines.is_empty() {
        return None;
    }
    // With the box drawn, only what is below it can name a dialog's keys
    // (a picker opened under it): the person's own draft, inside the box,
    // can say "press enter to confirm" too.
    if let Some((_, bottom)) = input_box(&lines) {
        if !names_dialog_keys(&lines[bottom + 1..]) {
            return None;
        }
    }
    Some(
        lines[lines.len().saturating_sub(SHOWN)..]
            .iter()
            .map(|l| l.to_string())
            .collect(),
    )
}

fn names_dialog_keys(screen_rows: &[&str]) -> bool {
    let last_rows = screen_rows[screen_rows.len().saturating_sub(3)..].join(" ").to_lowercase();
    (last_rows.contains("esc to") && !last_rows.contains("esc to interrupt")) || last_rows.contains("enter to")
}

/// Whether Claude waits for a key of the person's: a panel that names the
/// keys it takes, or a menu. A screen without the input box alone is not
/// one; Claude has none either while it loads a conversation.
pub fn waits_for_a_key(screen_rows: &[String]) -> bool {
    approval(screen_rows).is_some()
        || question(screen_rows).is_some()
        || panel(screen_rows).is_some_and(|panel_rows| names_dialog_keys(&panel_rows.iter().map(String::as_str).collect::<Vec<_>>()))
}

// ---------------------------------------------------------------- activity

/// Claude Code's live status line: `✻ Jitterbugging… (13s · ↓ 649 tokens)`.
#[derive(Debug, PartialEq)]
pub struct Activity {
    pub verb: String,
    pub detail: Option<String>,
}

/// The status line Claude draws while a turn runs. It sits a few rows above
/// the input box, with only Claude's tips between, and is looked for there
/// and nowhere else: an agent's own output can hold a bullet that ends in an
/// ellipsis.
///
/// ```text
/// ✻ Jitterbugging… (13s · ↓ 649 tokens · thought for 7s)
///   ⎿  Tip: Run Claude Code locally or remotely using the Claude desktop app
///
/// ────────────────────────────────
/// ❯
/// ────────────────────────────────
/// ```
pub fn activity(rows: &[String]) -> Option<Activity> {
    const SEARCH_ROWS: usize = 8;
    let lines: Vec<&str> = rows.iter().map(|r| r.trim_end()).collect();
    let rules: Vec<usize> = (0..lines.len()).filter(|&i| is_box_rule(lines[i])).collect();
    // The box's top rule is where to look up from; with one rule, that one.
    let box_top = match rules.len() {
        0 => return None,
        1 => rules[0],
        n => rules[n - 2],
    };
    (box_top.saturating_sub(SEARCH_ROWS)..box_top)
        .rev()
        .find_map(|i| activity_line(lines[i]))
}

fn activity_line(line: &str) -> Option<Activity> {
    // The glyphs Claude cycles through for its spinner.
    const SPINNER: &[char] = &['*', '·', '✢', '✳', '✶', '✻', '✽'];
    let rest = line.trim_start();
    let glyph = rest.chars().next()?;
    if !SPINNER.contains(&glyph) {
        return None;
    }
    let after = &rest[glyph.len_utf8()..];
    // At least one space between the glyph and the word.
    if !after.starts_with(char::is_whitespace) {
        return None;
    }
    let after = after.trim_start();
    let (word, brackets) = match after.find('(') {
        Some(open) => {
            let inner = after[open + 1..].trim_end().strip_suffix(')')?;
            (&after[..open], Some(inner))
        }
        None => (after, None),
    };
    let verb = word.trim();
    if verb.is_empty() || !verb.ends_with('…') {
        return None;
    }
    let detail = brackets
        .map(|b| {
            b.split('·')
                .map(str::trim)
                .filter(|p| !p.is_empty() && !p.starts_with("esc to"))
                .collect::<Vec<_>>()
                .join(" · ")
        })
        .filter(|d| !d.is_empty());
    Some(Activity {
        verb: verb.to_owned(),
        detail,
    })
}

/// agy's status line while a turn runs, measured on agy 1.5.20
/// (2026-11-30): a braille spinner, then what it is doing and for how long,
/// with the plan's progress in front once it has one, and the plan's rows
/// (or a tip) between it and the input box.
///
/// ```text
/// ⣯  Running command... 2s
/// ⣷  Initial presumption favors direct plan execution, yet workspace… 3s
/// ⣯  0/12 steps · Running command... 13s
///   ⎿  ● Audit regional database replicatio...
///      ○ Migrate legacy authentication toke...
///      ⋮ 6 more
/// └ Tip: Press shift+tab to cycle modes (default, accept-edits, plan).
/// ──────────────────────────────────────────
/// >
/// ──────────────────────────────────────────
///   ● [18:52:47] sleep 12                       ← a background task, if any
/// ──────────────────────────────────────────
/// ```
///
/// Read as verb `Running command…` and detail `0/12 steps · 13s`. The rows
/// of the plan are not read here: they are cut to the pane's width and to
/// six, and `follow` has them whole from agy's own record.
pub fn agy_activity(rows: &[String]) -> Option<Activity> {
    // The plan's six rows and its "more" row, a tip, and a blank or two.
    const SEARCH_ROWS: usize = 12;
    let lines: Vec<&str> = rows.iter().map(|r| r.trim_end()).collect();
    let rules: Vec<usize> = (0..lines.len()).filter(|&i| is_box_rule(lines[i])).collect();
    // The box is the pair of rules with `>` on the row under the upper one;
    // a background task gets a strip of its own below it, ruled the same.
    let box_top = rules
        .windows(2)
        .rev()
        .find(|pair| lines.get(pair[0] + 1).is_some_and(|l| l.starts_with('>')))?[0];
    for i in (box_top.saturating_sub(SEARCH_ROWS)..box_top).rev() {
        let line = lines[i];
        let first = line.trim_start().chars().next();
        match first {
            Some(c) if is_braille(c) => return agy_activity_line(line),
            // A plan row or a tip under the spinner, or a blank.
            None | Some('⎿' | '└') => continue,
            Some(_) if line.starts_with(char::is_whitespace) => continue,
            // Anything else at the left edge is output, not the status.
            Some(_) => return None,
        }
    }
    None
}

/// Whether agy shows a background task still running, in the strip under
/// its input box. Measured on agy 1.5.27 (2026-12-10): a turn that starts
/// a long command in the background ends — no spinner, the prompt empty —
/// with `  ● [00:41:43] '/Users/…/.local... running` under the box, and
/// when the command finishes agy takes the turn up again by itself (the
/// strip gone). So the agent is still at work, and reading the empty
/// prompt as Idle put it among the idle ones, with no Done to follow.
/// Only a row that ends in `running` counts: agy also has a
/// `completed (exit %d)` to write there, and a finished task left on
/// screen is not work.
pub fn agy_background_running(rows: &[String]) -> bool {
    let lines: Vec<&str> = rows.iter().map(|r| r.trim_end()).collect();
    let rules: Vec<usize> = (0..lines.len()).filter(|&i| is_box_rule(lines[i])).collect();
    let Some(bottom) = rules
        .windows(2)
        .rev()
        .find(|pair| lines.get(pair[0] + 1).is_some_and(|l| l.starts_with('>')))
        .map(|pair| pair[1])
    else {
        return false;
    };
    lines[bottom + 1..]
        .iter()
        .take_while(|l| !is_box_rule(l))
        .any(|l| {
            let l = l.trim();
            l.starts_with("● [") && l.ends_with(" running")
        })
}

fn is_braille(c: char) -> bool {
    ('\u{2801}'..='\u{28FF}').contains(&c)
}

fn agy_activity_line(line: &str) -> Option<Activity> {
    let rest = line.trim_start();
    let glyph = rest.chars().next()?;
    let rest = rest[glyph.len_utf8()..].trim();
    let mut detail: Vec<String> = Vec::new();
    let mut words: Vec<&str> = Vec::new();
    for part in rest.split(" · ").map(str::trim).filter(|p| !p.is_empty()) {
        let progress = part
            .strip_suffix(" steps")
            .and_then(|n| n.split_once('/'))
            .is_some_and(|(a, b)| a.parse::<u32>().is_ok() && b.parse::<u32>().is_ok());
        if progress {
            detail.push(part.to_owned());
        } else if !part.to_lowercase().starts_with("esc to") {
            words.push(part);
        }
    }
    let joined = words.join(" · ");
    let mut text = joined.as_str();
    // The time goes last: `13s`, `1m 3s`, `17.4s`.
    let mut time: Vec<&str> = Vec::new();
    while let Some((head, last)) = text.rsplit_once(' ') {
        if !is_duration(last) {
            break;
        }
        time.insert(0, last);
        text = head.trim_end();
    }
    if !time.is_empty() {
        detail.push(time.join(" "));
    }
    let text = text.to_owned();
    let verb = match text.strip_suffix("...") {
        Some(t) => format!("{t}…"),
        None => text,
    };
    if verb.is_empty() {
        return None;
    }
    Some(Activity {
        verb,
        detail: (!detail.is_empty()).then(|| detail.join(" · ")),
    })
}

fn is_duration(word: &str) -> bool {
    let Some(unit) = word.chars().last().filter(|c| matches!(c, 'h' | 'm' | 's')) else {
        return false;
    };
    let n = &word[..word.len() - unit.len_utf8()];
    !n.is_empty() && n.parse::<f64>().is_ok() && n.chars().all(|c| c.is_ascii_digit() || c == '.')
}

// ---------------------------------------------------------------- question

/// A question Claude asked with `AskUserQuestion`, read from real captures of
/// Claude Code 2.1 (2026-11-06). Three screens, one shape:
///
/// ```text
/// ────────────────────────────────            ← one question: a header chip
///  ☐ 选项说明
///
/// （测试单选题）选择卡片里……？                     (sometimes `│ `-prefixed)
///
/// ❯ 1. 始终显示
///      每个选项下面都写出说明
///   2. 鼠标悬停才显示
///   3. Type something.
/// ────────────────────────────────
///   4. Chat about this
///
/// Enter to select · ↑/↓ to navigate · Esc to cancel
/// ──────────────────────────────── Herdr …    ← the input box's rule, below
///
/// ←  ☒ 卡片位置  ☐ 卡片内容  ✔ Submit  →         ← several: tabs, ☒ answered
///   1. [✔] 问题的标题                            ← multiple choice
///          比如「卡片位置」
/// ❯ 2. [ ] 选项编号
///   3. [ ] Type something
///      Submit                                    ← an unnumbered row: done
///
/// Review your answers                            ← the last tab
///  ● （测试题 1）……？
///    → 输入框上方
/// Ready to submit your answers?
/// ❯ 1. Submit answers
///   2. Cancel
/// ```
///
///
/// Claude Code 2.1.345 (captured 2026-12-11; already so on 2.1.340) draws
/// the same form with other words, and both shapes are read:
///
/// ```text
///   Ask · Color                                  ← one question
///   Which color do you prefer?                   (sometimes `│ `-prefixed)
///   ❯ 1. Red
///        warm
///     4. Type something else                     ← the last row; no "Chat about this"
///        Submit                                  ← a multiple choice's, after it
///   ↑/↓ to navigate · enter to select · esc to cancel
///
///   Ask  Size ✔   Drink   Submit                 ← several: ✔ answered
///   Size:   Small                                ← the last tab
///   Drink:  Coffee
///   ❯ 1. Submit answers
///     2. Cancel
/// ```
///
/// Rows are what the cursor moves through: the numbered answers and, in a
/// multiple choice, the Submit row before "Chat about this". The answers
/// that need typing are the terminal's. Where the current tab is shows only
/// in colour; the first one not yet answered is taken for it, as
/// herdr-web-ui does.
#[derive(Debug)]
pub struct Question {
    /// The tabs, when several questions are asked: (title, answered).
    pub tabs: Vec<(String, bool)>,
    pub header: String,
    pub text: String,
    pub multi: bool,
    pub review: bool,
    /// On the review tab: each question and the answer given.
    pub answers: Vec<(String, String)>,
    pub options: Vec<QuestionOption>,
    /// The row the cursor is on: an option's number, or 0 for Submit.
    pub cursor: u32,
    /// Whether a multiple choice has its Submit row.
    pub submit_row: bool,
    /// A hash of the question and its rows, leaving out where the cursor is.
    pub fingerprint: String,
}

#[derive(Debug)]
pub struct QuestionOption {
    pub number: u32,
    pub label: String,
    pub description: String,
    /// `Type something.` (or a draft typed there) and `Chat about this`.
    pub typed: bool,
    /// A multiple choice's box is ticked.
    pub checked: bool,
}

impl Question {
    fn to_json(&self) -> Value {
        json!({
            "header": self.header,
            "question": self.text,
            "tabs": self.tabs.iter().map(|(t, a)| json!({ "title": t, "answered": a })).collect::<Vec<_>>(),
            "multi": self.multi,
            "review": self.review,
            "answers": self.answers.iter().map(|(q, a)| json!({ "question": q, "answer": a })).collect::<Vec<_>>(),
            "cursor": self.cursor,
            "submit_row": self.submit_row,
            "fingerprint": self.fingerprint,
            "options": self.options.iter().map(|o| json!({
                "number": o.number, "label": o.label, "description": o.description,
                "typed": o.typed, "checked": o.checked,
            })).collect::<Vec<_>>(),
        })
    }

    /// Where row `target` (an option's number, or 0 for Submit) is among the
    /// rows the cursor moves through, and where the cursor is.
    pub fn positions(&self, target: u32) -> Option<(usize, usize)> {
        let mut order: Vec<u32> = self.options.iter().map(|o| o.number).collect();
        if self.submit_row {
            // Submit sits before "Chat about this", the last numbered row;
            // with no "Chat about this" (2.1.345) it is the last row.
            if self.options.last().is_some_and(|o| o.label.starts_with("Chat about this")) {
                let at = order.len().saturating_sub(1);
                order.insert(at, 0);
            } else {
                order.push(0);
            }
        }
        let to = order.iter().position(|&n| n == target)?;
        let from = order.iter().position(|&n| n == self.cursor)?;
        Some((from, to))
    }
}

fn is_any_rule(line: &str) -> bool {
    is_dialog_rule(line) || is_box_rule(line)
}

pub fn question(rows: &[String]) -> Option<Question> {
    let mut lines = trimmed(rows);
    // The input box's rule (and the box) can follow the form; what matters
    // is the last line of the form itself.
    while lines.last().is_some_and(|l| l.trim().is_empty() || is_any_rule(l)) {
        lines.pop();
    }
    let last = lines.last()?.to_lowercase();
    // The hint changes with the row the cursor is on: `enter to select`,
    // `enter to submit` on the typed answer, `space to toggle` on a
    // multiple choice's box, `enter to confirm` on its Submit (2.1.345).
    let footer = last.contains("navigate") && (last.contains("enter to") || last.contains("space to toggle"));
    // The header: the tab bar, or a single question's chip.
    let top = (0..lines.len()).rev().find(|&i| {
        let t = lines[i].trim_start();
        t.starts_with('☐')
            || t.starts_with('☒')
            || (t.starts_with('←') && t.contains("Submit"))
            || t.starts_with("Ask · ")
            || (t.starts_with("Ask  ") && t.trim_end().ends_with("Submit"))
    })?;
    let header_line = lines[top].trim();
    let mut tabs = Vec::new();
    let header = if header_line.starts_with('←') {
        for part in header_line.split("  ") {
            let p = part.trim();
            if let Some(title) = p.strip_prefix('☐') {
                tabs.push((title.trim().to_owned(), false));
            } else if let Some(title) = p.strip_prefix('☒') {
                tabs.push((title.trim().to_owned(), true));
            }
        }
        if tabs.is_empty() {
            return None;
        }
        tabs.iter().find(|t| !t.1).or(tabs.last()).map(|t| t.0.clone()).unwrap_or_default()
    } else if let Some(bar) = header_line.strip_prefix("Ask  ") {
        // 2.1.345's tab bar: `Ask  Size ✔   Drink   Submit`, ✔ after an
        // answered title; the current tab is only reverse video.
        for part in bar.split("  ").map(str::trim).filter(|p| !p.is_empty() && *p != "Submit") {
            match part.strip_suffix('✔') {
                Some(title) => tabs.push((title.trim().to_owned(), true)),
                None => tabs.push((part.to_owned(), false)),
            }
        }
        if tabs.is_empty() {
            return None;
        }
        tabs.iter().find(|t| !t.1).or(tabs.last()).map(|t| t.0.clone()).unwrap_or_default()
    } else if let Some(title) = header_line.strip_prefix("Ask · ") {
        title.trim().to_owned()
    } else {
        header_line.trim_start_matches(['☐', '☒']).trim().to_owned()
    };
    let body = &lines[top + 1..if footer { lines.len() - 1 } else { lines.len() }];
    let submit_answers = body.iter().any(|l| option_line(l).is_some_and(|(_, label)| label == "Submit answers"));
    if body.iter().any(|l| l.trim() == "Review your answers") || submit_answers {
        return review(&lines[top..], tabs, header);
    }
    if !footer {
        return None;
    }
    let mut text: Vec<String> = Vec::new();
    let mut options: Vec<QuestionOption> = Vec::new();
    let mut cursor = None;
    let mut submit_row = false;
    let mut multi = false;
    for line in body {
        let t = line.trim();
        if t.is_empty() || is_any_rule(line) {
            continue;
        }
        if let Some((n, label)) = option_line(line) {
            let (checked, label) = match label.strip_prefix("[✔] ").or_else(|| label.strip_prefix("[✓] ")) {
                Some(rest) => (Some(true), rest.to_owned()),
                None => match label.strip_prefix("[ ] ") {
                    Some(rest) => (Some(false), rest.to_owned()),
                    None => (None, label),
                },
            };
            multi |= checked.is_some();
            if line.trim_start().starts_with('❯') {
                cursor = Some(n);
            }
            let typed = label.starts_with("Type something") || label.starts_with("Chat about this");
            options.push(QuestionOption { number: n, label, description: String::new(), typed, checked: checked == Some(true) });
            continue;
        }
        // A multiple choice's unnumbered Submit row.
        let plain = t.trim_start_matches('❯').trim();
        if !options.is_empty() && plain == "Submit" {
            submit_row = true;
            if t.starts_with('❯') {
                cursor = Some(0);
            }
            continue;
        }
        // An answer's description, indented under it.
        if !options.is_empty() && line.starts_with("     ") {
            let last = options.last_mut()?;
            if !last.description.is_empty() {
                last.description.push(' ');
            }
            last.description.push_str(t);
            continue;
        }
        if options.is_empty() {
            text.push(t.strip_prefix('│').unwrap_or(t).trim().to_owned());
            continue;
        }
        return None;
    }
    if text.is_empty() || options.len() < 2 {
        return None;
    }
    if options.iter().enumerate().any(|(k, o)| o.number as usize != k + 1) {
        return None;
    }
    // A draft typed into the typed answer's row shows instead of its label:
    // the row before "Chat about this" is the typed answer whatever it says,
    // and with no "Chat about this" (2.1.345) it is the last row.
    let n = options.len();
    if options[n - 1].label.starts_with("Chat about this") {
        options[n - 2].typed = true;
    } else {
        options[n - 1].typed = true;
    }
    // Not the hint line: it changes with the cursor (`ctrl+g to edit in
    // Vim` appears on the typed answer's row), and moving the cursor is not
    // another question.
    let canonical: Vec<String> = lines[top..lines.len() - 1].iter().map(|l| l.replacen('❯', " ", 1)).collect();
    Some(Question {
        tabs,
        header,
        text: text.join("\n"),
        multi,
        review: false,
        answers: Vec::new(),
        cursor: cursor?,
        submit_row,
        fingerprint: fnv(&canonical.join("\n")),
        options,
    })
}

/// The last tab of several questions: the answers given, Submit or Cancel.
fn review(lines: &[&str], tabs: Vec<(String, bool)>, header: String) -> Option<Question> {
    let mut answers: Vec<(String, String)> = Vec::new();
    let mut options = Vec::new();
    let mut cursor = None;
    let mut text = String::new();
    for line in &lines[1..] {
        let t = line.trim();
        if let Some(q) = t.strip_prefix('●') {
            answers.push((q.trim().to_owned(), String::new()));
        } else if let Some(a) = t.strip_prefix('→') {
            if let Some(last) = answers.last_mut() {
                last.1 = a.trim().to_owned();
            }
        } else if let Some((title, a)) =
            tabs.iter().find_map(|(title, _)| t.strip_prefix(title.as_str()).and_then(|r| r.strip_prefix(':')).map(|a| (title, a)))
        {
            // 2.1.345 lists `Size:   Small`, one line per tab, by its title.
            answers.push((title.clone(), a.trim().to_owned()));
        } else if t.ends_with('?') && !t.starts_with('❯') && option_line(line).is_none() && t != "Review your answers" {
            text = t.to_owned();
        } else if let Some((n, label)) = option_line(line) {
            if line.trim_start().starts_with('❯') {
                cursor = Some(n);
            }
            options.push(QuestionOption { number: n, label, description: String::new(), typed: false, checked: false });
        }
    }
    let labels: Vec<&str> = options.iter().map(|o| o.label.as_str()).collect();
    if labels != ["Submit answers", "Cancel"] || answers.is_empty() {
        return None;
    }
    let canonical: Vec<String> = lines.iter().map(|l| l.replacen('❯', " ", 1)).collect();
    Some(Question {
        tabs,
        header,
        text: if text.is_empty() { "Ready to submit your answers?".into() } else { text },
        multi: false,
        review: true,
        answers,
        cursor: cursor?,
        submit_row: false,
        fingerprint: fnv(&canonical.join("\n")),
        options,
    })
}

// ---------------------------------------------------------------- approval

/// A Claude Code permission menu read off the bottom of its pane.
#[derive(Debug)]
pub struct Approval {
    pub subject: Vec<String>,
    pub question: String,
    pub options: Vec<ApprovalOption>,
    /// A hash of the rows it was read from: `input` presses a digit only
    /// while the very same menu is on screen.
    pub fingerprint: String,
}

#[derive(Debug)]
pub struct ApprovalOption {
    pub number: u32,
    pub label: String,
    /// Why this answer needs a second tap; None when one is enough.
    pub risk: Option<&'static str>,
}

impl Approval {
    fn to_json(&self) -> Value {
        json!({
            "subject": self.subject,
            "question": self.question,
            "fingerprint": self.fingerprint,
            "options": self.options.iter().map(|o| json!({
                "number": o.number, "label": o.label, "risk": o.risk,
            })).collect::<Vec<_>>(),
        })
    }
}

/// Recognises the menu only when every part is where Claude draws it: the
/// `Esc to cancel` footer at the very bottom, options numbered 1..n directly
/// above it, and a question ending in `?` directly above those. Anything
/// else, Claude's multi-question form included, is left to the terminal.
///
/// A dialog taller than the pane is cut by Claude itself, not scrolled: the
/// top of it (the rule, `Bash command`, the start of the command) is gone,
/// an `↑ 121 more lines` row sits between the options and the footer, and
/// the footer reads `tab to amend · esc to cancel` (seen on the phone with
/// Claude Code 2.1.349, 2026-12-17: a 130-line heredoc on a narrow pane).
/// That menu used to be left to the terminal. It is read now, with the
/// subject taken from the rows just above the question and led by the
/// `↑` row, and every Yes asks twice: the part of the command that is not
/// on screen cannot be checked for risk.
///
/// ```text
///  Bash command
///  Create empty file x.txt
/// ╌╌╌╌╌╌
///  touch /tmp/x.txt
/// ╌╌╌╌╌╌
///  Do you want to proceed?
///  ❯ 1. Yes
///    2. Yes, and always allow access to /tmp from this project
///    3. No
///
///  Esc to cancel · Tab to amend
/// ```
pub fn approval(rows: &[String]) -> Option<Approval> {
    const SUBJECT_LIMIT: usize = 14;
    let lines = trimmed(rows);
    // Either case: 2.1.345 lowered it. The question form's footer also ends
    // in `esc to cancel`, and it names `navigate`, which this one never does.
    let footer = lines.last()?.to_lowercase();
    if !footer.contains("esc to cancel") || footer.contains("navigate") {
        return None;
    }

    // Options sit directly above the footer, optionally after one blank,
    // or after the row that says the dialog was cut.
    let mut i = lines.len() as isize - 2;
    while i >= 0 && lines[i as usize].trim().is_empty() {
        i -= 1;
    }
    let cut = if i >= 0 { cut_row(lines[i as usize]) } else { None };
    if cut.is_some() {
        i -= 1;
        while i >= 0 && lines[i as usize].trim().is_empty() {
            i -= 1;
        }
    }
    // Read bottom-up; a wrapped option line (`(shift+tab)` under its label)
    // comes before the option it belongs to and is marked with None.
    let mut raw: Vec<(Option<u32>, String)> = Vec::new();
    while i >= 0 {
        let line = lines[i as usize];
        if let Some((n, label)) = option_line(line) {
            raw.insert(0, (Some(n), label));
        } else if !line.trim().is_empty() && line.starts_with("    ") {
            raw.insert(0, (None, line.trim().to_owned()));
        } else {
            break;
        }
        i -= 1;
    }
    // A continuation with no option above it is not this menu.
    if raw.first().is_some_and(|(n, _)| n.is_none()) {
        return None;
    }
    let mut folded: Vec<(u32, String)> = Vec::new();
    for (n, label) in raw {
        match n {
            Some(n) => folded.push((n, label)),
            None => {
                let last = folded.last_mut()?;
                last.1 = format!("{} {label}", last.1);
            }
        }
    }
    if folded.len() < 2 || folded.iter().enumerate().any(|(k, (n, _))| *n as usize != k + 1) {
        return None;
    }

    while i >= 0 && lines[i as usize].trim().is_empty() {
        i -= 1;
    }
    if i < 0 {
        return None;
    }
    let question = lines[i as usize].trim().to_owned();
    if !question.ends_with('?') {
        return None;
    }

    // The subject runs up from the question to the solid rule Claude draws
    // across the top of the dialog.
    let mut subject: Vec<String> = Vec::new();
    let mut j = i - 1;
    while j >= 0 && subject.len() < SUBJECT_LIMIT * 2 {
        let line = lines[j as usize];
        let rule = is_dialog_rule(line);
        if rule && line.trim().starts_with('─') {
            break;
        }
        if !rule && !line.trim().is_empty() && !line.trim().starts_with("Tip:") {
            let t = line.trim();
            subject.insert(0, t.strip_prefix('│').unwrap_or(t).trim().to_owned());
        }
        j -= 1;
    }
    let mut command_risk = risky_command(&subject);
    if let Some(cut) = cut {
        // Without the dialog's top there is no rule to stop at: keep the
        // rows nearest the question, where Claude's description and its
        // own warning are, and say first that more is hidden.
        let tail = subject.split_off(subject.len().saturating_sub(SUBJECT_LIMIT - 1));
        subject = std::iter::once(cut).chain(tail).collect();
        command_risk = command_risk.or(Some("part of the command is not on the screen"));
    }
    let shown = if subject.len() > SUBJECT_LIMIT {
        let mut s: Vec<String> = subject[..SUBJECT_LIMIT].to_vec();
        s.push("…".into());
        s
    } else {
        subject
    };
    // The whole dialog, from the rule across its top: two menus that ask
    // the same question with the same answers about different commands are
    // different menus. Hashing only the rows from the question down let a
    // digit meant for `touch` approve an `rm -rf` that replaced it in the
    // meantime (found by review, 2026-11-06).
    let top = (0..i as usize)
        .rev()
        .find(|&k| is_dialog_rule(lines[k]) && lines[k].trim().starts_with('─'))
        .unwrap_or(0);
    Some(Approval {
        subject: shown,
        question,
        fingerprint: fnv(&lines[top..].join("\n")),
        options: folded
            .into_iter()
            .map(|(number, label)| ApprovalOption {
                risk: risk_of(&label, command_risk),
                number,
                label,
            })
            .collect(),
    })
}

/// `↑ 121 more lines`, the row Claude puts under a dialog it had to cut.
fn cut_row(line: &str) -> Option<String> {
    let t = line.trim();
    let rest = t.strip_prefix('↑').or_else(|| t.strip_prefix('↓'))?.trim_start();
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    let words = rest[digits..].trim();
    (digits > 0 && (words == "more lines" || words == "more line")).then(|| t.to_owned())
}

/// `❯ 1. Yes` or `  2. No`: the number (one or two digits) and the label.
fn option_line(line: &str) -> Option<(u32, String)> {
    let mut rest = line.trim_start();
    if let Some(r) = rest.strip_prefix('❯') {
        rest = r.trim_start();
    }
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() || digits.len() > 2 {
        return None;
    }
    let after = rest[digits.len()..].strip_prefix('.')?;
    if !after.starts_with(char::is_whitespace) {
        return None;
    }
    let label = after.trim();
    if label.is_empty() {
        return None;
    }
    Some((digits.parse().ok()?, label.to_owned()))
}

/// `─`, `━`, `╌`, `┄` or `-`, eight or more, and nothing else on the line.
fn is_dialog_rule(line: &str) -> bool {
    let t = line.trim();
    t.chars().count() >= 8 && t.chars().all(|c| matches!(c, '─' | '━' | '╌' | '┄' | '-'))
}

fn risky_command(subject: &[String]) -> Option<&'static str> {
    let text = subject.join("\n");
    // Shell words, with `;`, `&` and `|` splitting commands; `git` is also
    // `/usr/bin/git`.
    let words: Vec<&str> = text
        // Quotes too: `bash -c "rm -rf /tmp/x"` runs an `rm`.
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')' | '"' | '\'' | '`'))
        .filter(|w| !w.is_empty())
        .collect();
    let is = |w: &str, name: &str| w == name || w.ends_with(&format!("/{name}"));
    let git = |sub: &[&str]| {
        words
            .windows(sub.len() + 1)
            .any(|w| is(w[0], "git") && w[1..].iter().zip(sub).all(|(a, b)| a == b))
    };
    // Words as a regex's `\b` sees them: `kill-server` holds `kill`.
    let parts: Vec<String> = text
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    let part = |name: &str| parts.iter().any(|p| p == name);
    let follows = |a: &str, b: &str| parts.windows(2).any(|w| w[0] == a && w[1] == b);
    if git(&["push"]) {
        return Some("pushes to a remote");
    }
    if git(&["reset", "--hard"]) || git(&["clean"]) || git(&["restore"]) || git(&["checkout", "--"]) {
        return Some("throws away local changes");
    }
    if words.windows(2).any(|w| {
        is(w[0], "rm")
            && w[1].len() > 1
            && w[1].starts_with('-')
            && w[1][1..].chars().all(|c| c.is_ascii_alphabetic())
            && w[1].contains(['r', 'f'])
    }) {
        return Some("deletes files");
    }
    if part("sudo") {
        return Some("runs as root");
    }
    if ["drop", "truncate"]
        .iter()
        .any(|v| follows(v, "table") || follows(v, "database"))
    {
        return Some("deletes data");
    }
    if part("kill") || part("killall") || part("pkill") {
        return Some("stops processes");
    }
    if text.contains("--force") {
        return Some("forces past a safety check");
    }
    None
}

fn risk_of(label: &str, command_risk: Option<&'static str>) -> Option<&'static str> {
    let lower = label.to_lowercase();
    if !lower.starts_with("yes") {
        return None;
    }
    if lower.contains("auto mode") {
        return Some("turns off these questions for the rest of the session");
    }
    if lower.contains("always") || lower.contains("don't ask again") || lower.contains("accept edits") {
        return Some("stops asking about this from now on");
    }
    command_risk
}

// ---------------------------------------------------------------- /model

/// Claude's `/model` picker, as captured from Claude Code 2.1.358
/// (2026-12-27; `tests/fixtures/model-*.txt`).
#[derive(Debug, PartialEq)]
pub struct Picker {
    pub rows: Vec<PickerRow>,
    /// The level on the `● High effort ←/→ to adjust` line, lower case; none
    /// for a model without one.
    pub effort: Option<String>,
    /// The footer names `s` as the key for this session only.
    pub session_key: bool,
}

#[derive(Debug, PartialEq)]
pub struct PickerRow {
    pub label: String,
    pub cursor: bool,
    /// "More models", shut (`▸`) or open (`▾`).
    pub folded: Option<bool>,
}

impl Picker {
    pub fn cursor_label(&self) -> Option<&str> {
        self.rows.iter().find(|r| r.cursor).map(|r| r.label.as_str())
    }
}

fn is_overlay_rule(line: &str) -> bool {
    line.trim().chars().take_while(|&c| c == '▔').count() >= 20
}

/// What is under the last `▔▔▔` rule when its first line is `title`: the
/// place Claude draws the picker and its question in. An agent's own output
/// can hold every word of either, but not under that rule at the bottom of
/// a screen with no input box.
fn overlay<'a>(lines: &'a [&'a str], title: &str) -> Option<&'a [&'a str]> {
    if input_box(lines).is_some() {
        return None;
    }
    let rule = lines.iter().rposition(|l| is_overlay_rule(l))?;
    let body = &lines[rule + 1..];
    (body.iter().find(|l| !l.trim().is_empty())?.trim() == title).then_some(body)
}

pub fn picker(rows: &[String]) -> Option<Picker> {
    let lines = trimmed(rows);
    let body = overlay(&lines, "Select model")?;
    let footer = body.last()?.trim();
    if !footer.contains("esc to cancel") {
        return None;
    }
    let mut out = Picker { rows: Vec::new(), effort: None, session_key: footer.contains("s to use this session only") };
    for line in &body[..body.len() - 1] {
        let text = line.trim();
        let (cursor, text) = match text.strip_prefix('❯') {
            Some(rest) => (true, rest.trim_start()),
            None => (false, text),
        };
        if let Some(rest) = text.strip_prefix(['▸', '▾']).map(str::trim) {
            if rest == "More models" {
                out.rows.push(PickerRow { label: rest.into(), cursor, folded: Some(text.starts_with('▸')) });
            }
            continue;
        }
        if let Some((n, rest)) = text.split_once(". ") {
            if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) {
                // The name, a tick on the current one, then two spaces or
                // more and what the model is for.
                let name = rest.trim_start().split("  ").next().unwrap_or("");
                let label = name.trim().trim_end_matches('✔').trim().to_owned();
                out.rows.push(PickerRow { label, cursor, folded: None });
                continue;
            }
        }
        if let Some((level, _)) = text.strip_prefix(['○', '◐', '●', '◉', '◈']).and_then(|r| r.trim().split_once(" effort")) {
            out.effort = Some(level.to_lowercase());
        }
    }
    (out.rows.iter().filter(|r| r.cursor).count() == 1).then_some(out)
}

/// "Switch model?", which Claude asks while the conversation is still in
/// the current model's cache: its words, and the row under the cursor.
fn switch_dialog(rows: &[String]) -> Option<(String, String)> {
    let lines = trimmed(rows);
    let body = overlay(&lines, "Switch model?")?;
    if !body.last()?.trim().starts_with("enter to confirm") {
        return None;
    }
    let text: Vec<&str> = body.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).skip(1).collect();
    let choices = text.iter().position(|l| l.trim_start_matches('❯').trim_start().starts_with("1. "))?;
    let cursor = text[choices..].iter().find_map(|l| l.strip_prefix('❯'))?.trim();
    // Its first line is a sentence without its full stop.
    let (first, rest) = text[..choices].split_first()?;
    Some((format!("{first}. {}", rest.join(" ")).trim().to_owned(), cursor.to_owned()))
}

/// The question when it is about switching to `label` and its cursor is on
/// yes, so that an Enter means that and nothing else.
pub fn switch_question(rows: &[String], label: &str) -> Option<String> {
    let (words, cursor) = switch_dialog(rows)?;
    (cursor == format!("1. Yes, switch to {label}")).then_some(words)
}

pub fn any_switch_question(rows: &[String]) -> Option<String> {
    switch_dialog(rows).map(|(words, _)| words)
}

/// What each such command on the screen was answered with, oldest first:
/// `❯ /model` (`>` in agy) and the `⎿` under it, wrapped lines joined. In a
/// narrow pane the command itself takes several rows.
fn command_answers(lines: &[&str], prompt: char, is_command: impl Fn(&str) -> bool) -> Vec<String> {
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if !line.trim().strip_prefix(prompt).map(str::trim).is_some_and(&is_command) {
            continue;
        }
        let folded_rows = lines[i + 1..].iter().take(3).take_while(|l| l.starts_with("  ") && !l.trim().is_empty() && !l.trim().starts_with('⎿')).count();
        let answer_row = i + 1 + folded_rows;
        let Some(first) = lines.get(answer_row).and_then(|l| l.trim().strip_prefix('⎿')) else { continue };
        let mut said = first.trim().to_owned();
        for more in lines[answer_row + 1..].iter().take_while(|l| l.starts_with("     ") && !l.trim().is_empty()) {
            said = format!("{said} {}", more.trim());
        }
        out.push(said);
    }
    out
}

pub fn claude_model_answers(rows: &[String]) -> Vec<String> {
    command_answers(&trimmed(rows), '❯', |typed_text| typed_text == "/model")
}

pub fn agy_model_answers(rows: &[String]) -> Vec<String> {
    command_answers(&trimmed(rows), '>', |typed_text| typed_text == "/model")
}

/// The same for `/resume <id>`, which Claude keeps whole on its line and
/// agy (1.6.6) shows without the id.
pub fn resume_answers(screen_rows: &[String], is_agy: bool) -> Vec<String> {
    command_answers(&trimmed(screen_rows), if is_agy { '>' } else { '❯' }, |typed_text| typed_text == "/resume" || typed_text.starts_with("/resume "))
}

/// agy's input box: a row that starts with `>` between two rules.
fn agy_box(lines: &[&str]) -> Option<(usize, usize)> {
    let rules: Vec<usize> = (0..lines.len()).filter(|&i| is_box_rule(lines[i])).collect();
    rules.windows(2).rev().map(|p| (p[0], p[1])).find(|(top, _)| lines.get(top + 1).is_some_and(|l| l.starts_with('>')))
}

/// The one row in a box, without its prompt; none for no box or a draft of
/// several rows.
fn box_text(lines: &[&str], (top, bottom): (usize, usize), prompt: char) -> Option<String> {
    (bottom == top + 2).then(|| lines[top + 1].trim_start().strip_prefix(prompt)).flatten().map(|t| t.trim().to_owned())
}

/// Whether the agent's box holds `wanted_text` and nothing else, on however many
/// rows a narrow pane folds it over.
pub fn box_holds_only(screen_rows: &[String], is_agy: bool, wanted_text: &str) -> bool {
    let shown_rows = trimmed(screen_rows);
    let (found_box, prompt_mark) = if is_agy { (agy_box(&shown_rows), '>') } else { (input_box(&shown_rows), '❯') };
    let Some((top_rule, bottom_rule)) = found_box else { return false };
    let without_spaces = |any_text: &str| any_text.chars().filter(|one_char| !one_char.is_whitespace()).collect::<String>();
    without_spaces(&shown_rows[top_rule + 1..bottom_rule].concat()).strip_prefix(prompt_mark) == Some(without_spaces(wanted_text).as_str())
}

pub fn claude_box_text(rows: &[String]) -> Option<String> {
    let lines = trimmed(rows);
    box_text(&lines, input_box(&lines)?, '❯')
}

/// Whether what is in Claude's box is `text`, put there and never sent: as
/// much of it as the box shows. Spaces and line ends are not compared, since
/// the box folds lines; and Claude shows a long paste, or the path of a
/// picture, as a chip (`[Pasted text #1 +8 lines]`, `[Image #1]`), so around
/// chips only the pieces between them are looked for, in their order.
pub fn claude_box_holds(rows: &[String], text: &str) -> bool {
    let lines = trimmed(rows);
    let Some((top, bottom)) = input_box(&lines) else { return false };
    let bare = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let shown = bare(&lines[top + 1..bottom].concat());
    let scrolled = hides_rows_above(lines[top]);
    let shown = if scrolled { shown.as_str() } else { shown.trim_start_matches('❯') };
    let text = bare(text);
    let below = rule_label(lines[bottom]).is_some_and(|l| l.contains('↓'));
    let mut pieces = vec![];
    let mut chips = 0;
    let mut rest = shown;
    while let Some(at) = ["[Pastedtext#", "[Image#"].iter().filter_map(|c| rest.find(c)).min() {
        let Some(end) = rest[at..].find(']') else { break };
        pieces.push(&rest[..at]);
        rest = &rest[at + end + 1..];
        chips += 1;
    }
    pieces.push(rest);
    if shown.is_empty() || below {
        return false;
    }
    if chips == 0 {
        return if scrolled { text.ends_with(shown) } else { text == shown };
    }
    let mut from = 0;
    pieces.iter().all(|p| text[from..].find(p).map(|at| from += at + p.len()).is_some())
}

pub fn agy_box_text(rows: &[String]) -> Option<String> {
    let lines = trimmed(rows);
    box_text(&lines, agy_box(&lines)?, '>')
}

/// Whether nothing of the person's is in Claude's box, from a styled
/// capture: what Claude puts there itself is faint.
pub fn claude_box_is_empty(styled: &[String]) -> bool {
    box_is_empty(styled, '❯', input_box, |faint, _| faint).unwrap_or(false)
}

/// The same for agy, whose own words in the box have a colour; none when
/// there is no box. A `/command` typed there could have one too, so what
/// `model` types is read back before its Enter.
pub fn agy_box_is_empty(styled: &[String]) -> Option<bool> {
    box_is_empty(styled, '>', agy_box, |faint, coloured| faint || coloured)
}

fn box_is_empty(
    styled: &[String],
    prompt: char,
    find: impl Fn(&[&str]) -> Option<(usize, usize)>,
    theirs: impl Fn(bool, bool) -> bool,
) -> Option<bool> {
    let rows: Vec<Vec<(char, bool, bool)>> = styled.iter().map(|r| styled_chars(r)).collect();
    let plain: Vec<String> = rows.iter().map(|r| r.iter().map(|(c, ..)| *c).collect()).collect();
    let lines = trimmed(&plain);
    let (top, bottom) = find(&lines)?;
    let mut inside = rows[top + 1..bottom].iter().flatten().filter(|(c, ..)| !c.is_whitespace());
    if inside.next().is_none_or(|(c, ..)| *c != prompt) {
        return Some(false);
    }
    Some(inside.all(|(_, faint, coloured)| theirs(*faint, *coloured)))
}

/// FNV-1a, 64 bits, as hex: short enough for a command line, and only ever
/// compared with itself.
pub fn fnv(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(s: &str) -> Vec<String> {
        s.lines().map(str::to_owned).collect()
    }

    const RULE: &str = "────────────────────────────────────────";

    fn idle() -> Vec<String> {
        rows(&format!("● Done.\n\n{RULE}\n❯ \n{RULE}\n  ? for shortcuts\n\n\n"))
    }

    fn working() -> Vec<String> {
        rows(&format!(
            "● Reading files\n\n✻ Jitterbugging… (13s · ↓ 649 tokens · esc to interrupt)\n  ⎿  Tip: Run Claude Code locally\n\n{RULE}\n❯ \n{RULE}\n  esc to interrupt\n"
        ))
    }

    const MENU: &str = "────────────────────────────────────────\n Bash command\n\n   touch /tmp/x.txt\n   Create empty file x.txt\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and always allow access to /tmp from this project\n   3. No\n\n Esc to cancel · Tab to amend\n";

    /// A styled box as tmux's `capture-pane -e` gives it, `row` inside.
    fn styled_box(row: &str) -> Vec<String> {
        rows(&format!("● Done.\n\n\x1b[38;5;244m{RULE}\x1b[39m\n{row}\n\x1b[38;5;244m{RULE}\x1b[39m\n  ? for shortcuts\n"))
    }

    /// Real captures of Claude Code 2.1.358 in a pane 45 by 17, 2026-12-29:
    /// drafts of 8 lines and of 20, the box scrolled to their ends.
    const SCROLLED: &str = include_str!("../tests/fixtures/draft-scrolled.txt");
    const SCROLLED_PASTED: &str = include_str!("../tests/fixtures/draft-scrolled-pasted.txt");

    #[test]
    fn a_draft_scrolled_in_its_box_is_still_in_the_box() {
        for screen in [SCROLLED, SCROLLED_PASTED] {
            assert!(!screen.contains('❯'), "the capture is of a box with its first row out of sight");
            let read = Reading::from_lines(&rows(screen));
            assert!(read.prompt && read.panel.is_none() && read.approval.is_none());
        }
        for (rule, known) in [
            ("─── ↑ 1 more ────────────────────────────────", true),
            ("─── ↓ 1 more line ───────────────────────────", true),
            ("─── History 100/100 · ↑ 1 more line ─────────", true),
            ("─── ↑ more ──────", false),
            ("─── Summary ───", false),
            ("↑ 121 more lines", false),
        ] {
            assert_eq!(is_box_rule(rule), known, "{rule}");
        }
    }

    #[test]
    fn a_message_left_in_the_box_is_known_again() {
        let eight = (1..=8).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n");
        assert!(claude_box_holds(&rows(SCROLLED), &eight));
        assert!(!claude_box_holds(&rows(SCROLLED), &format!("{eight} and more")));
        assert!(!claude_box_holds(&rows(SCROLLED), "something else"));
        let twenty = (1..=20).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n");
        assert!(claude_box_holds(&rows(SCROLLED_PASTED), &twenty));
        assert!(!claude_box_holds(&rows(SCROLLED_PASTED), "line 1"));
        let rule = "─".repeat(45);
        let boxed = |draft: &str| rows(&format!("● Done.\n\n{rule}\n❯\u{a0}{draft}\n{rule}\n  ⏵⏵ auto mode on\n"));
        assert!(claude_box_holds(&boxed("fix the\n  build"), "fix the build"));
        // Added to at the desk, or empty: not the message as it was sent.
        assert!(!claude_box_holds(&boxed("fix the build now"), "fix the build"));
        assert!(!claude_box_holds(&boxed(""), "fix the build"));
        assert!(claude_box_holds(&boxed("[Image #1] what is this"), "/tmp/a.png what is this"));
    }

    const PICKER: &str = include_str!("../tests/fixtures/model-picker.txt");
    const PICKER_OPEN: &str = include_str!("../tests/fixtures/model-picker-open.txt");
    const PICKER_SHORT: &str = include_str!("../tests/fixtures/model-picker-short.txt");
    const SWITCH: &str = include_str!("../tests/fixtures/model-switch.txt");
    const SWITCH_NARROW: &str = include_str!("../tests/fixtures/model-switch-narrow.txt");
    const MODEL_SET: &str = include_str!("../tests/fixtures/model-set.txt");
    const AGY_MODEL: &str = include_str!("../tests/fixtures/model-agy.txt");

    #[test]
    fn a_real_picker_is_read() {
        let p = picker(&rows(PICKER)).unwrap();
        let labels: Vec<&str> = p.rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(labels, ["Default (recommended)", "Opus 5.6", "Fable 5.2", "Sonnet 5.6", "Haiku 5.5", "More models"]);
        assert_eq!(p.cursor_label(), Some("Haiku 5.5"));
        assert_eq!(p.rows[5].folded, Some(true));
        assert_eq!(p.effort.as_deref(), Some("medium"));
        assert!(p.session_key);
    }

    #[test]
    fn a_real_picker_opened_out_and_in_a_short_pane() {
        let p = picker(&rows(PICKER_OPEN)).unwrap();
        assert_eq!(p.rows.len(), 16);
        assert_eq!((p.rows[5].folded, p.rows[5].cursor), (Some(false), true));
        assert!(p.rows.iter().any(|r| r.label == "Opus 4.6"));
        assert_eq!(p.effort, None);
        // Descriptions wrap there; the rows below the edge are not drawn.
        let p = picker(&rows(PICKER_SHORT)).unwrap();
        assert_eq!(p.rows.len(), 6);
        assert_eq!(p.cursor_label(), Some("More models"));
    }

    #[test]
    fn the_question_names_the_model_it_is_about() {
        for text in [SWITCH, SWITCH_NARROW] {
            let words = switch_question(&rows(text), "Opus 5.6").unwrap();
            assert_eq!(words, "Your next response will be slower and use more tokens. This conversation is cached for the current model. Switching to Opus 5.6 means the full history gets re-read.");
            assert_eq!(switch_question(&rows(text), "Sonnet 5.6"), None);
            assert!(picker(&rows(text)).is_none());
            let no = text.replace("❯ 1. Yes", "  1. Yes").replace("  2. No", "❯ 2. No");
            assert_eq!(switch_question(&rows(&no), "Opus 5.6"), None);
            assert!(any_switch_question(&rows(&no)).is_some());
        }
    }

    #[test]
    fn a_picker_quoted_in_the_conversation_is_not_one() {
        assert!(picker(&rows(&format!("{PICKER}\n{RULE}\n❯ \n{RULE}\n  ? for shortcuts\n"))).is_none());
    }

    #[test]
    fn what_model_was_answered_with() {
        let said = claude_model_answers(&rows(MODEL_SET));
        assert_eq!(said.last().unwrap(), "Set model to Sonnet 5.6 for this session only with medium effort");
        assert_eq!(said.len(), 3);
        let said = agy_model_answers(&rows(AGY_MODEL));
        assert_eq!(said[..2], ["Model set to Gemini Neon (Low)", "Model already set to Gemini Neon (Medium)"]);
        assert!(said[2].starts_with("Invalid model \"no-such-model\"") && said[2].ends_with("claude-sonnet-5-5-high)"));
    }

    #[test]
    fn a_box_with_the_persons_words_is_not_empty() {
        for (row, empty) in [
            ("\x1b[39m❯\u{a0}", true),
            ("\x1b[39m❯\u{a0}\x1b[2mTry \"fix lint errors\"\x1b[0m", true),
            ("\x1b[39m❯\u{a0}hello", false),
            ("!\u{a0}", false),
        ] {
            assert_eq!(claude_box_is_empty(&styled_box(row)), empty, "{row}");
        }
        for (row, empty) in [
            ("\x1b[94m>\x1b[39m", true),
            ("\x1b[94m>\x1b[39m \x1b[90mAuto mode: edits\x1b[39m", true),
            ("\x1b[94m>\x1b[39m draft words", false),
        ] {
            assert_eq!(agy_box_is_empty(&styled_box(row)), Some(empty), "{row}");
        }
        assert_eq!(agy_box_is_empty(&rows("no box")), None);
    }

    #[test]
    fn a_faint_row_in_the_box_is_claudes_suggestion() {
        // As captured from Claude Code 2.1.33x, 2026-12-06.
        let s = styled_box("\x1b[39m❯\u{a0}\x1b[2m看到了\x1b[0m");
        assert_eq!(suggestion(&s).as_deref(), Some("看到了"));
        let s = styled_box("\x1b[39m❯\u{a0}\x1b[2mrun the tests again\x1b[0m");
        assert_eq!(suggestion(&s).as_deref(), Some("run the tests again"));
    }

    #[test]
    fn what_was_typed_is_never_a_suggestion() {
        assert_eq!(suggestion(&styled_box("\x1b[39m❯\u{a0}看到了")), None);
        // Partly faint: not all of it is Claude's.
        assert_eq!(suggestion(&styled_box("\x1b[39m❯\u{a0}\x1b[2m看到\x1b[0m了")), None);
        // A colour's own numbers are not attributes: 38;2;2;2;2 is not faint.
        assert_eq!(suggestion(&styled_box("\x1b[38;2;2;2;2m❯\u{a0}typed")), None);
        assert_eq!(suggestion(&styled_box("\x1b[38;5;2m❯\u{a0}typed")), None);
        // Faint switched off again before the text (22).
        assert_eq!(suggestion(&styled_box("\x1b[2m❯\u{a0}\x1b[22mtyped")), None);
    }

    #[test]
    fn an_empty_sessions_placeholder_and_an_empty_box_are_not_suggestions() {
        assert_eq!(suggestion(&styled_box("\x1b[39m❯\u{a0}\x1b[2mTry \"fix lint errors\"\x1b[0m")), None);
        assert_eq!(suggestion(&styled_box("\x1b[39m❯\u{a0}")), None);
    }

    /// Real captures of the owner's Claude panes on 2026-12-06 (Claude Code
    /// 2.1.329–2.1.333), the bottom seven rows of each, folder names
    /// replaced. Each is read the way `watch.rs` reads a pane: the plain
    /// capture decides whether to look, the styled one says what is there.
    /// When Claude Code changes how it draws its box and this fails,
    /// capture a pane showing a suggestion again and compare:
    ///
    /// ```text
    /// tmux capture-pane -p -J    -t %N > suggestion-shown.plain.txt
    /// tmux capture-pane -p -e -J -t %N > suggestion-shown.styled.txt
    /// ```
    fn read_like_watch(plain: &str, styled: &str) -> (bool, Option<String>) {
        let (plain, styled) = (fixture(plain), fixture(styled));
        assert_eq!(plain.len(), styled.len(), "the two captures are of one screen");
        let looks = Reading::from_lines(&plain).may_suggest(&plain);
        (looks, if looks { suggestion(&styled) } else { None })
    }

    #[test]
    fn real_captures_claudes_suggestion_and_its_placeholder() {
        let shown = read_like_watch(
            include_str!("../tests/fixtures/suggestion-shown.plain.txt"),
            include_str!("../tests/fixtures/suggestion-shown.styled.txt"),
        );
        assert_eq!(shown, (true, Some("看到了".to_string())));
        // A fresh session's placeholder is faint too: looked at, not offered.
        let placeholder = read_like_watch(
            include_str!("../tests/fixtures/suggestion-try-placeholder.plain.txt"),
            include_str!("../tests/fixtures/suggestion-try-placeholder.styled.txt"),
        );
        assert_eq!(placeholder, (true, None));
        // An empty box costs no second capture at all.
        let empty = read_like_watch(
            include_str!("../tests/fixtures/suggestion-empty-box.plain.txt"),
            include_str!("../tests/fixtures/suggestion-empty-box.styled.txt"),
        );
        assert_eq!(empty, (false, None));
    }

    /// What was typed is never offered, on the real screen: the same capture
    /// with the faint switched off, as the box draws a person's own text.
    #[test]
    fn real_capture_with_the_text_typed_is_not_a_suggestion() {
        let styled = include_str!("../tests/fixtures/suggestion-shown.styled.txt").replace("\x1b[2m看到了", "看到了");
        let typed = read_like_watch(include_str!("../tests/fixtures/suggestion-shown.plain.txt"), &styled);
        assert_eq!(typed, (true, None));
    }

    #[test]
    fn a_box_of_two_rows_is_not_read() {
        let s = rows(&format!("{RULE}\n\x1b[39m❯\u{a0}\x1b[2mfirst\x1b[0m\n\x1b[2msecond\x1b[0m\n{RULE}\n"));
        assert_eq!(suggestion(&s), None);
    }

    #[test]
    fn a_second_capture_only_for_an_idle_box_with_text() {
        let with_text = rows(&format!("● Done.\n\n{RULE}\n❯\u{a0}看到了\n{RULE}\n  ? for shortcuts\n"));
        assert!(Reading::from_lines(&with_text).may_suggest(&with_text));
        let empty = idle();
        assert!(!Reading::from_lines(&empty).may_suggest(&empty));
        let busy = rows(&format!("✻ Jitterbugging… (13s · esc to interrupt)\n\n{RULE}\n❯\u{a0}看到了\n{RULE}\n  esc to interrupt\n"));
        assert!(!Reading::from_lines(&busy).may_suggest(&busy));
    }

    #[test]
    fn the_idle_prompt_is_a_prompt_and_nothing_else() {
        let r = Reading::from_lines(&idle());
        assert!(r.prompt);
        assert!(r.approval.is_none() && r.panel.is_none() && r.activity.is_none());
    }

    #[test]
    fn the_shell_mode_box_is_a_prompt() {
        // The bytes of the box as captured: a no-break space after the `!`.
        let s = rows(&format!("{RULE}\n!\u{a0}echo one\n  echo two\n{RULE}\n  ! for shell mode\n"));
        let r = Reading::from_lines(&s);
        assert!(r.prompt && r.panel.is_none());
    }

    #[test]
    fn a_named_session_rule_is_still_the_box() {
        let s = rows(&format!("──────────────────────── Herdr 手机端通信 ─\n❯ \n{RULE}\n"));
        let r = Reading::from_lines(&s);
        assert!(r.prompt && r.panel.is_none());
    }

    #[test]
    fn the_working_line_is_read_above_the_box_only() {
        let a = activity(&working()).unwrap();
        assert_eq!(a.verb, "Jitterbugging…");
        assert_eq!(a.detail.as_deref(), Some("13s · ↓ 649 tokens"));
        // A bullet in the agent's own output that ends in an ellipsis, far
        // above the box, is not a status.
        let mut s = rows("* Thinking about it…\n");
        s.extend(std::iter::repeat_n(String::from("text"), 10));
        s.extend(idle());
        assert!(activity(&s).is_none());
        assert!(activity(&idle()).is_none());
    }

    #[test]
    fn the_permission_menu_is_read_whole() {
        let a = approval(&rows(MENU)).unwrap();
        assert_eq!(a.question, "Do you want to proceed?");
        assert_eq!(a.options.len(), 3);
        assert_eq!(a.options[1].risk, Some("stops asking about this from now on"));
        assert_eq!(a.options[0].risk, None);
        assert_eq!(a.subject, vec!["Bash command", "touch /tmp/x.txt", "Create empty file x.txt"]);
        let r = Reading::from_lines(&rows(MENU));
        assert!(r.panel.is_none(), "an approval is not also a panel");
        assert!(!r.prompt);
    }

    #[test]
    fn a_risky_command_marks_yes_but_not_no() {
        let m = MENU.replace("touch /tmp/x.txt", "git push --force origin main");
        let a = approval(&rows(&m)).unwrap();
        assert_eq!(a.options[0].risk, Some("pushes to a remote"));
        assert_eq!(a.options[2].risk, None);
        let m = MENU.replace("touch /tmp/x.txt", "rm -rf build");
        assert_eq!(approval(&rows(&m)).unwrap().options[0].risk, Some("deletes files"));
    }

    #[test]
    fn a_wrapped_option_is_folded_into_its_option() {
        let m = MENU.replace(
            "   2. Yes, and always allow access to /tmp from this project\n",
            "   2. Yes, and always allow access to /tmp from this\n      project (shift+tab)\n",
        );
        let a = approval(&rows(&m)).unwrap();
        assert_eq!(a.options[1].label, "Yes, and always allow access to /tmp from this project (shift+tab)");
    }

    #[test]
    fn anything_unlike_the_menu_is_not_one() {
        // No question mark.
        assert!(approval(&rows(&MENU.replace("proceed?", "proceed"))).is_none());
        // Numbers out of order.
        assert!(approval(&rows(&MENU.replace("3. No", "4. No"))).is_none());
        // Footer not at the bottom.
        assert!(approval(&rows(&format!("{MENU}more\n"))).is_none());
        assert!(approval(&idle()).is_none());
    }

    #[test]
    fn the_fingerprint_follows_the_menu() {
        let a = approval(&rows(MENU)).unwrap();
        let b = approval(&rows(&format!("other history\n{MENU}"))).unwrap();
        assert_eq!(a.fingerprint, b.fingerprint);
        let c = approval(&rows(&MENU.replace("3. No", "3. No, tell Claude"))).unwrap();
        assert_ne!(a.fingerprint, c.fingerprint);
    }

    #[test]
    fn the_same_question_about_another_command_is_another_menu() {
        let a = approval(&rows(MENU)).unwrap();
        let b = approval(&rows(&MENU.replace("touch /tmp/x.txt", "rm -rf /tmp/*"))).unwrap();
        assert_ne!(a.fingerprint, b.fingerprint);
    }

    #[test]
    fn a_long_draft_is_still_the_box_and_its_words_are_not_keys() {
        let mut s = rows(&format!("● Done.\n\n{RULE}\n❯ first line of a long draft"));
        s.extend((0..20).map(|i| format!("  line {i} of it, press enter to confirm, esc to cancel")));
        s.extend(rows(&format!("{RULE}\n  ? for shortcuts\n")));
        let r = Reading::from_lines(&s);
        assert!(r.prompt, "the box under a long draft");
        assert!(r.panel.is_none());
    }

    #[test]
    fn a_quoted_command_is_still_risky() {
        for cmd in ["bash -c \"rm -rf /tmp/foo\"", "sh -c 'git push --force'", "rm -rf\"build\""] {
            let a = approval(&rows(&MENU.replace("touch /tmp/x.txt", cmd))).unwrap();
            assert!(a.options[0].risk.is_some(), "{cmd}");
        }
    }

    #[test]
    fn a_panel_is_a_screen_without_the_box_or_with_dialog_keys() {
        let usage = rows("Settings  Status  Config  Usage\n\nCurrent session  3% used\n\nEsc to exit\n");
        assert!(panel(&usage).is_some());
        let mut with_box = idle();
        with_box.push("Enter to select · Esc to go back".into());
        assert!(panel(&with_box).is_some());
        // Working shows `esc to interrupt`, which is not a dialog key.
        assert!(panel(&working()).is_none());
        assert!(panel(&idle()).is_none());
        assert!(panel(&rows("\n\n")).is_none());
    }

    // ------------------------------------------------------------------
    // The phone's own cases, from captures of Claude Code 2.1 on the owner's
    // machine (AttacheAndroid ApprovalPromptsTest, ScreenPanelsTest and
    // AgentActivitiesTest, 2026-11-05/06), carried over when the readers
    // moved here.

    fn v(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|s| s.to_string()).collect()
    }

    fn bash(command: &str, options: &[&str]) -> Vec<String> {
        let rule = "─".repeat(60);
        let dash = "╌".repeat(60);
        let mut s = v(&["⏺ Creating the branch", "", &rule, " Bash command",
            " Tip: auto mode handles these prompts for you — choose \"switch to auto mode\" below",
            " Push the fix branch", &dash]);
        s.push(format!(" {command}"));
        s.push(dash.clone());
        s.push(" Do you want to proceed?".into());
        for (i, o) in options.iter().enumerate() {
            s.push(format!("{}{}. {o}", if i == 0 { " ❯ " } else { "   " }, i + 1));
        }
        s.extend(v(&["", " Esc to cancel · Tab to amend", "", ""]));
        s
    }

    #[test]
    fn phone_reads_a_bash_permission_menu() {
        let p = approval(&bash("touch /tmp/x.txt", &["Yes", "Yes, and always allow access to /tmp from this project", "No"])).unwrap();
        assert_eq!(p.question, "Do you want to proceed?");
        assert_eq!(p.subject, vec!["Bash command", "Push the fix branch", "touch /tmp/x.txt"]);
        assert_eq!(p.options.iter().map(|o| o.number).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert!(p.options[0].risk.is_none() && p.options[1].risk.is_some() && p.options[2].risk.is_none());
    }

    #[test]
    fn phone_a_risky_command_makes_every_yes_ask_twice() {
        let p = approval(&bash("git push origin fix/rail", &["Yes", "No"])).unwrap();
        assert_eq!(p.options[0].risk, Some("pushes to a remote"));
        assert!(p.options[1].risk.is_none());
    }

    #[test]
    fn phone_a_wrapped_option_is_folded_into_its_label() {
        let rule = "─".repeat(60);
        let s = v(&[&rule, " Edit file", " note.txt", " Do you want to make this edit to note.txt?", " ❯ 1. Yes",
            "   2. Yes, and switch to accept edits (auto-approve file edits) for this session", "      (shift+tab)",
            "   3. No", "", " Esc to cancel · Tab to amend"]);
        let p = approval(&s).unwrap();
        assert_eq!(p.options.len(), 3);
        assert_eq!(p.options[1].label, "Yes, and switch to accept edits (auto-approve file edits) for this session (shift+tab)");
        assert!(p.options[1].risk.is_some());
    }

    /// The menu as Claude Code 2.1.349 drew it on the phone (2026-12-17):
    /// a heredoc too long for the pane, so the dialog's top is cut off.
    #[test]
    fn a_dialog_cut_by_claude_is_still_a_menu() {
        let dash = "╌".repeat(60);
        let mut s = v(&["⏺ Swap the helper:", ""]);
        for k in 0..20 {
            s.push(format!("  val x{k} = a.split('.').map {{ it.toIntOrNull() ?: 0 }}"));
        }
        s.extend(v(&["EOF", "grep -n 'probe' app/src/main/java/Finder.kt | head -8", &dash,
            " Dangerous rm operation not ruled out — the shell may read this command differently than it was parsed",
            "", "Do you want to proceed?", "❯ 1. Yes", "  2. No", "↑ 121 more lines", "tab to amend · esc to cancel", ""]));
        let p = approval(&s).unwrap();
        assert_eq!(p.question, "Do you want to proceed?");
        assert_eq!(p.options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(), vec!["Yes", "No"]);
        assert_eq!(p.subject.len(), 14);
        assert_eq!(p.subject[0], "↑ 121 more lines");
        assert!(p.subject.last().unwrap().starts_with("Dangerous rm operation"));
        assert!(p.options[0].risk.is_some() && p.options[1].risk.is_none());
        // The hidden part makes Yes ask twice even when what shows is harmless.
        let mut calm = v(&["  echo hello", "Do you want to proceed?", "❯ 1. Yes", "  2. No"]);
        calm.extend(v(&["↑ 3 more lines", "tab to amend · esc to cancel"]));
        assert_eq!(approval(&calm).unwrap().options[0].risk, Some("part of the command is not on the screen"));
        // A row that only looks like the cut row is not skipped.
        let odd = v(&["Do you want to proceed?", "❯ 1. Yes", "  2. No", "↑ more", "tab to amend · esc to cancel"]);
        assert!(approval(&odd).is_none());
    }

    #[test]
    fn phone_no_footer_no_menu() {
        let mut s = bash("ls", &["Yes", "No"]);
        while s.last().is_some_and(|l| l.trim().is_empty()) {
            s.pop();
        }
        s.pop();
        assert!(approval(&s).is_none());
    }

    #[test]
    fn phone_a_numbered_list_or_the_multi_question_form_is_not_a_menu() {
        assert!(approval(&v(&["Here is the plan:", "1. Fix the parser", "2. Add a test", "", "❯ ", " ? for shortcuts"])).is_none());
        let rule = "─".repeat(60);
        let form = v(&["Which fruits do I like?", "  1. [✔] Apple", "  2. [ ] Banana", &rule, "❯ 3. Chat about this", "",
            "Enter to select · ↑/↓ to navigate · Esc to cancel"]);
        assert!(approval(&form).is_none());
        assert!(approval(&v(&[" Do you want to proceed?", " ❯ 1. Yes", "   3. No", "", " Esc to cancel"])).is_none());
    }

    fn phone_idle() -> Vec<String> {
        let rule = "─".repeat(100);
        v(&["⏺ Rendering the full film now.", "", &rule, "❯ Try \"fix typecheck errors\"", &rule,
            "  …/cmdtest  |  Opus 5.5                     20:09", "  ⏵⏵ auto mode on (shift+tab to cycle) · ← 1 agent", ""])
    }

    #[test]
    fn phone_panels() {
        assert!(panel(&phone_idle()).is_none());
        let rule = "─".repeat(100);
        let named = v(&["", &format!("{} Herdr 手机端通信与显示 ─", "─".repeat(80)), "❯ ", &rule,
            "  ~/Code/Attache  main  |  Opus 5.5  |  5h ███  used 15%", "  ⏵⏵ bypass permissions on (shift+tab to cycle) · ← 1 agent"]);
        assert!(panel(&named).is_none());
        let mut working = v(&["✻ Jitterbugging… (13s · ↓ 649 tokens · esc to interrupt)", ""]);
        working.extend(phone_idle()[2..].iter().cloned());
        assert!(panel(&working).is_none());
        let usage = v(&["   Total cost:            $0.0000", "   Current session",
            "   ██████████▌                                        21% used", "   Resets 9pm (Asia/Singapore)",
            "   Current week (all models)", "   █▌                                                 3% used",
            "   Subagents               % of usage                                                             ↓", "", ""]);
        let p = panel(&usage).unwrap();
        assert_eq!(p.first().unwrap(), "   Total cost:            $0.0000");
        assert_eq!(p.len(), 7);
        let mut picker = phone_idle();
        picker.pop();
        picker.extend(v(&[" Select model", " ❯ 1. Opus 5.5 (default)", "   2. Sonnet 5.5", "", " Enter to confirm · Esc to exit"]));
        assert_eq!(panel(&picker).unwrap().last().unwrap(), " Enter to confirm · Esc to exit");
    }

    fn phone_working(status: &str, above: &[&str]) -> Vec<String> {
        let rule = "─".repeat(80);
        let mut s = v(above);
        s.extend(v(&[status, "  ⎿  Tip: Run Claude Code locally or remotely using the Claude desktop app · run", "     /desktop", "",
            &rule, "❯ ", &rule, "  ~/Code/Attache   main  |  Opus 5.5  ctx 36%", "  ⏵⏵ bypass permissions on (shift+tab to cycle) · ← 1 agent"]));
        s
    }

    #[test]
    fn phone_activities() {
        let a = |s: &str| activity(&phone_working(s, &[]));
        assert_eq!(a("✻ Jitterbugging… (13s · ↓ 649 tokens · thought for 7s)"),
            Some(Activity { verb: "Jitterbugging…".into(), detail: Some("13s · ↓ 649 tokens · thought for 7s".into()) }));
        assert_eq!(a("✶ Pondering… (2m 4s · ↑ 1.2k tokens · esc to interrupt)"),
            Some(Activity { verb: "Pondering…".into(), detail: Some("2m 4s · ↑ 1.2k tokens".into()) }));
        assert_eq!(a("· Thinking…"), Some(Activity { verb: "Thinking…".into(), detail: None }));
        assert_eq!(a("⏺ All tests pass."), None);
        let rule = "─".repeat(80);
        let mut rows = v(&["* Loading the config…", "", "⏺ Done."]);
        rows.extend((0..10).map(|i| format!("  output line {i}")));
        rows.extend(v(&["", &rule, "❯ ", &rule, "  status line"]));
        assert_eq!(activity(&rows), None);
    }

    fn agy_screen(above: &[&str], below_box: &[&str]) -> Vec<String> {
        let rule = "─".repeat(60);
        let mut s = v(&["● Ran 2 commands (ctrl+o to expand)"]);
        s.extend(v(above));
        s.extend(v(&[&rule, ">", &rule]));
        if !below_box.is_empty() {
            s.extend(v(below_box));
            s.push(rule.clone());
        }
        s.extend(v(&["[Orchestrator·Neon] | Ctx: 30.8% | Gemini: 5h"]));
        s
    }

    #[test]
    fn agy_status_lines_as_measured() {
        let a = |above: &[&str]| agy_activity(&agy_screen(above, &[]));
        let act = |verb: &str, detail: Option<&str>| Some(Activity { verb: verb.into(), detail: detail.map(Into::into) });
        assert_eq!(a(&["⣾  Generating..."]), act("Generating…", None));
        assert_eq!(a(&["⣯  Running command... 2s"]), act("Running command…", Some("2s")));
        assert_eq!(a(&["⣷  Initial reliance on backgrounding parameters proves ineffective because workspace guideline... 7s"]),
            act("Initial reliance on backgrounding parameters proves ineffective because workspace guideline…", Some("7s")));
        assert_eq!(a(&["⣯  0/3 steps · Running command... 1m 3s", "  ⎿  ● A", "     ○ B", "     ○ C"]),
            act("Running command…", Some("0/3 steps · 1m 3s")));
        assert_eq!(a(&["⣯  Generating...", "└ Tip: Press shift+tab to cycle modes (default, accept-edits, plan)."]),
            act("Generating…", None));
        // Six rows, the "more" row and a background task under the box.
        let rows = agy_screen(&["⣟  0/12 steps · Running command... 13s", "  ⎿  ● Audit regional database replicatio...",
            "     ○ b...", "     ○ c...", "     ○ d...", "     ○ e...", "     ○ f...", "     ⋮ 6 more"], &["  ● [18:52:47] sleep 12"]);
        assert_eq!(agy_activity(&rows), act("Running command…", Some("0/12 steps · 13s")));
        assert_eq!(crate::agents::agy_state(&rows), crate::agents::State::Working);
        // Idle: the reply above the box, a bullet at the left edge before it.
        assert_eq!(a(&["● Ran 3 commands", "  Marked A done.", "  OK"]), None);
        assert_eq!(agy_activity(&agy_screen(&["  OK"], &["  ● [18:52:47] sleep 12"])), None);
    }

    /// The screen of an agy turn that left a render running in the
    /// background, as it was on 2026-12-10 (agy 1.5.27), and the same
    /// screen once the task has finished.
    #[test]
    fn agy_background_task_is_work_until_it_ends() {
        use crate::agents::{agy_state, State};
        let reply = ["  现在正在后台重渲竖版 4K 母带。大约两分多钟渲染", "  完后，我会立刻混音、转出 1080P。"];
        let running = agy_screen(&reply, &["  ● [00:41:43] '/Users/someone/.local... running"]);
        assert!(agy_background_running(&running));
        assert_eq!(agy_state(&running), State::Working);
        // Finished and still listed, or gone: the turn is over.
        let completed = agy_screen(&reply, &["  ● [00:41:43] '/Users/someone/.local... completed (exit 0)"]);
        assert!(!agy_background_running(&completed));
        assert_eq!(agy_state(&completed), State::Idle);
        assert_eq!(agy_state(&agy_screen(&reply, &[])), State::Idle);
        // A reply that only talks about something running is not the strip.
        let said = agy_screen(&["● [00:41:43] the render is running"], &[]);
        assert_eq!(agy_state(&said), State::Idle);
    }

    fn asked() -> Vec<String> {
        let rule = "─".repeat(80);
        v(&[
            "⏺ Bash(cd /Users/joey/Code/PastePaw; rm pnpm-workspace.yaml && git status --short)",
            "  ⎿  M  .github/workflows/release.yml",
            &rule,
            " ☐ 提交钩子 ",
            "",
            "│ 提交 release.yml 时，pre-commit 钩子失败了。原因是你本机的 pnpm 是 11.7.0，它要求先决定「允不允许 esbuild ",
            "│ 在安装时运行自己的安装脚本」，没决定就直接报错退出。你想怎么处理？",
            "",
            "❯ 1. 这次跳过钩子 (Recommended)",
            "     用 git commit --no-verify 提交并推送 release.yml。钩子只负责格式化 src-tauri 和 frontend/src 里的文件，这次提交没有改这些文件。",
            "  2. 允许 esbuild 运行安装脚本",
            "     在仓库根目录新建 pnpm-workspace.yaml，写上 allowBuilds: esbuild: true，和 release.yml 一起提交。",
            "  3. 先不提交",
            "     release.yml 的改动先留在暂存区，你自己处理 pnpm 的问题后再提交。",
            "  4. Type something.",
            &rule,
            "  5. Chat about this",
            "",
            "Enter to select · ↑/↓ to navigate · Esc to cancel",
            "",
        ])
    }

    #[test]
    fn a_question_claude_asked_is_read_whole() {
        let q = question(&asked()).unwrap();
        assert_eq!(q.header, "提交钩子");
        assert!(q.text.ends_with("你想怎么处理？"));
        assert_eq!(q.options.len(), 5);
        assert_eq!(q.cursor, 1);
        assert_eq!(q.options[0].label, "这次跳过钩子 (Recommended)");
        assert!(q.options[1].description.starts_with("在仓库根目录新建"));
        assert!(!q.options[2].typed && q.options[3].typed && q.options[4].typed);
        let r = Reading::from_lines(&asked());
        assert!(r.question.is_some() && r.panel.is_none() && r.approval.is_none());
    }

    #[test]
    fn moving_the_cursor_keeps_the_question_and_changing_it_does_not() {
        let a = question(&asked()).unwrap();
        let moved: Vec<String> = asked()
            .into_iter()
            .map(|l| match l.as_str() {
                "❯ 1. 这次跳过钩子 (Recommended)" => "  1. 这次跳过钩子 (Recommended)".to_owned(),
                "  3. 先不提交" => "❯ 3. 先不提交".to_owned(),
                _ => l,
            })
            .collect();
        let b = question(&moved).unwrap();
        assert_eq!(b.cursor, 3);
        assert_eq!(a.fingerprint, b.fingerprint);
        let other: Vec<String> = asked().into_iter().map(|l| l.replace("先不提交", "现在就提交")).collect();
        assert_ne!(a.fingerprint, question(&other).unwrap().fingerprint);
    }

    // Real captures of Claude Code 2.1, 2026-11-06: one question, the first
    // of two, a multiple choice, the cursor on its typed answer, the review.
    fn fixture(text: &str) -> Vec<String> {
        text.lines().map(str::to_owned).collect()
    }

    #[test]
    fn a_real_single_question_is_read_with_its_trailing_rule() {
        let q = question(&fixture(include_str!("../tests/fixtures/ask-single.txt"))).unwrap();
        assert_eq!(q.header, "选项说明");
        assert!(q.tabs.is_empty() && !q.multi && !q.review);
        assert!(q.text.starts_with("（测试单选题）"));
        assert_eq!(q.options.len(), 5);
        assert_eq!(q.cursor, 1);
        assert_eq!(q.options[0].description, "每个选项下面都写出说明");
        assert!(q.options[3].typed && q.options[4].typed && !q.options[2].typed);
    }

    #[test]
    fn several_questions_read_their_tabs() {
        let q = question(&fixture(include_str!("../tests/fixtures/ask-tabs-first.txt"))).unwrap();
        assert_eq!(q.tabs, vec![("卡片位置".to_owned(), false), ("卡片内容".to_owned(), false)]);
        assert_eq!(q.header, "卡片位置");
        assert_eq!(q.options.len(), 4);
        assert!(!q.multi);
    }

    #[test]
    fn a_multiple_choice_reads_its_boxes_and_its_submit_row() {
        let q = question(&fixture(include_str!("../tests/fixtures/ask-multi.txt"))).unwrap();
        assert!(q.multi && q.submit_row);
        assert_eq!(q.options.iter().map(|o| o.checked).collect::<Vec<_>>(), vec![true, true, false, false, false]);
        assert_eq!(q.options[0].label, "问题的标题");
        assert_eq!(q.cursor, 2);
        // Submit is a row between the typed answer and "Chat about this".
        assert_eq!(q.positions(0), Some((1, 4)));
        assert_eq!(q.positions(5), Some((1, 5)));
        let typed = question(&fixture(include_str!("../tests/fixtures/ask-multi-typed.txt"))).unwrap();
        assert_eq!(typed.cursor, 4);
        assert!(typed.options[3].typed);
        // Moving the cursor is not another question.
        assert_eq!(q.fingerprint, typed.fingerprint);
    }

    #[test]
    fn the_review_tab_reads_the_answers() {
        let q = question(&fixture(include_str!("../tests/fixtures/ask-review.txt"))).unwrap();
        assert!(q.review);
        assert_eq!(q.answers.len(), 2);
        assert_eq!(q.answers[1].1, "问题的标题, 选项编号");
        assert_eq!(q.options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(), vec!["Submit answers", "Cancel"]);
        assert_eq!(q.cursor, 1);
    }

    // Real captures of Claude Code 2.1.345, 2026-12-11, whose form says
    // `Ask · <header>`, has no "Chat about this" and whose hint changes
    // with the row the cursor is on.
    #[test]
    fn a_2_1_345_single_question_is_read() {
        let q = question(&fixture(include_str!("../tests/fixtures/ask345-single.txt"))).unwrap();
        assert_eq!(q.header, "Color");
        assert!(q.tabs.is_empty() && !q.multi && !q.review && !q.submit_row);
        assert_eq!(q.text, "Which color do you prefer?");
        assert_eq!(q.options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(), vec!["Red", "Blue", "Green", "Type something else"]);
        assert_eq!(q.options[1].description, "cool");
        assert_eq!(q.options.iter().map(|o| o.typed).collect::<Vec<_>>(), vec![false, false, false, true]);
        assert_eq!(q.cursor, 1);
        assert_eq!(q.positions(3), Some((0, 2)));
        // On the typed answer the hint says `enter to submit`; a draft
        // typed there shows instead of the label and is still that row.
        let row = question(&fixture(include_str!("../tests/fixtures/ask345-typed-row.txt"))).unwrap();
        assert_eq!(row.cursor, 4);
        assert_eq!(row.fingerprint, q.fingerprint);
        let draft = question(&fixture(include_str!("../tests/fixtures/ask345-typed-draft.txt"))).unwrap();
        assert_eq!(draft.options[3].label, "my draft");
        assert!(draft.options[3].typed);
        let r = Reading::from_lines(&fixture(include_str!("../tests/fixtures/ask345-single.txt")));
        assert!(r.question.is_some() && r.panel.is_none() && r.approval.is_none());
    }

    #[test]
    fn a_2_1_345_multiple_choice_has_its_submit_row_last() {
        let q = question(&fixture(include_str!("../tests/fixtures/ask345-multi.txt"))).unwrap();
        assert!(q.multi && q.submit_row);
        assert_eq!(q.header, "Toppings");
        assert_eq!(q.options.len(), 4);
        assert!(q.options[3].typed);
        assert_eq!(q.cursor, 1);
        // Rows: 1, 2, 3, 4 (typed), Submit.
        assert_eq!(q.positions(0), Some((0, 4)));
        let at = question(&fixture(include_str!("../tests/fixtures/ask345-multi-submit.txt"))).unwrap();
        assert_eq!(at.cursor, 0);
        assert_eq!(at.options.iter().map(|o| o.checked).collect::<Vec<_>>(), vec![true, false, false, false]);
        assert_eq!(at.positions(2), Some((4, 1)));
    }

    #[test]
    fn a_2_1_345_form_of_several_questions_reads_its_tabs_and_review() {
        let first = question(&fixture(include_str!("../tests/fixtures/ask345-tabs-first.txt"))).unwrap();
        assert_eq!(first.tabs, vec![("Size".to_owned(), false), ("Drink".to_owned(), false)]);
        assert_eq!(first.header, "Size");
        assert_eq!(first.text, "Which size?");
        let second = question(&fixture(include_str!("../tests/fixtures/ask345-tabs-second.txt"))).unwrap();
        assert_eq!(second.tabs, vec![("Size".to_owned(), true), ("Drink".to_owned(), false)]);
        assert_eq!(second.header, "Drink");
        assert_ne!(first.fingerprint, second.fingerprint);
        let review = question(&fixture(include_str!("../tests/fixtures/ask345-review.txt"))).unwrap();
        assert!(review.review);
        assert_eq!(review.answers, vec![("Size".to_owned(), "Small".to_owned()), ("Drink".to_owned(), "Coffee".to_owned())]);
        assert_eq!(review.options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(), vec!["Submit answers", "Cancel"]);
        assert_eq!(review.cursor, 1);
    }

    #[test]
    fn a_permission_menu_is_no_question() {
        assert!(question(&rows(MENU)).is_none());
    }
}
