//! The TUI's own share of refreshing the AI subscriptions' usage.
//!
//! AIUsageKit is built so that every program that shows usage also
//! refreshes it: each asks on its own schedule, the first to take the
//! provider's lock runs the provider's CLI and writes the shared cache, and
//! every other one finds that cache young and starts nothing. The TUI is one
//! of those programs, so it asks too — not only the Mac app, which left the
//! numbers frozen whenever the app was not running (2026-11-30: Gemini's
//! 5-hour window shown at 40% for an hour after it reached 100%).
//!
//! AIUsageKit is Swift and this is Rust, so the TUI asks through the
//! package's own command, `aiusage`, which goes through the same cache, lock
//! and notification (XueshiQiao/AIUsageKit#2 is the Rust version that will
//! replace it). The answer is not read from here: `aiusage` writes the cache
//! file, and attache-cli's `usage --watch` already passes every change of
//! that file on.
//!
//! When it asks — and the reason it asks on a timer at all, which this
//! project's rules otherwise forbid: the numbers move only by asking, and
//! nothing tells anyone they moved. So the timer is limited to a person
//! looking: once at start, every five minutes while the TUI's terminal has
//! the focus, and on regaining the focus when the last ask is five minutes
//! old. A TUI in the background starts nothing. Each ask is one `aiusage`
//! process, plus the providers' CLIs only when the cache is older than
//! `MAX_AGE`, whoever wrote it.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::AppEvent;

/// How often to ask while looked at.
pub const EVERY: Duration = Duration::from_secs(300);
/// How young a cache `aiusage` may answer from without asking again: the
/// Mac app's own figure, so the two take turns rather than both asking.
const MAX_AGE: &str = "240";
/// AIUsageKit's per-provider limit.
const TIMEOUT: &str = "60";

#[derive(Debug)]
pub enum Event {
    /// A timer that was started `generation`; older ones are ignored.
    Tick(u64),
    /// An ask ended: per provider, what went wrong (empty when nothing did),
    /// or why `aiusage` itself could not be run.
    Done(Result<Vec<(String, String)>, String>),
}

/// Why this TUI does not ask, when it does not.
#[derive(Clone, Debug, PartialEq)]
pub enum Off {
    /// No `~/.local/bin/aiusage`.
    NotInstalled(PathBuf),
    /// Started over SSH: such a process cannot read the login keychain
    /// Claude keeps its sign-in in (XueshiQiao/Attache#39), and a failed ask
    /// is written to the shared cache as a failure with a back-off, which
    /// would hold every other program off too.
    OverSsh,
}

pub struct Refresher {
    path: Result<PathBuf, Off>,
    focused: bool,
    running: bool,
    generation: u64,
    started: Option<Instant>,
    /// How long the running timer waits: the rest of the period, not a
    /// whole one (kept for the tests).
    armed_for: Duration,
    /// When the last ask ended (epoch seconds) and what it said.
    pub last: Option<(i64, Result<Vec<(String, String)>, String>)>,
}

impl Refresher {
    pub fn new() -> Self {
        let path = if std::env::var_os("SSH_CONNECTION").is_some() {
            Err(Off::OverSsh)
        } else {
            match std::env::var_os("HOME") {
                Some(home) => {
                    let p = PathBuf::from(home).join(".local/bin/aiusage");
                    if p.is_file() { Ok(p) } else { Err(Off::NotInstalled(p)) }
                }
                None => Err(Off::NotInstalled(PathBuf::from("~/.local/bin/aiusage"))),
            }
        };
        Refresher { path, focused: true, running: false, generation: 0, started: None, armed_for: EVERY, last: None }
    }

    /// Whether the TUI counts as looked at: the terminal's focus reports,
    /// overruled by any input (`App::on_input`).
    pub fn focused(&self) -> bool {
        self.focused
    }

    /// Why this TUI does not ask, or None when it does.
    pub fn off(&self) -> Option<&Off> {
        self.path.as_ref().err()
    }

    /// At start: ask once, and start the timer. The terminal says nothing
    /// about the focus until it changes, and a TUI that was just started is
    /// being looked at.
    pub fn start(&mut self, events: &Sender<AppEvent>) {
        self.ask(events);
        self.arm(events);
    }

    pub fn focus(&mut self, gained: bool, events: &Sender<AppEvent>) {
        if self.focused == gained {
            return;
        }
        self.focused = gained;
        if gained {
            if self.due() {
                self.ask(events);
            }
            self.arm(events);
        } else {
            // Drops the running timer: nothing is asked in the background.
            self.generation += 1;
        }
    }

    pub fn on_event(&mut self, event: Event, events: &Sender<AppEvent>) {
        match event {
            Event::Tick(generation) if generation == self.generation && self.focused => {
                if self.due() {
                    self.ask(events);
                }
                self.arm(events);
            }
            Event::Tick(_) => {}
            Event::Done(result) => {
                self.running = false;
                self.last = Some((now(), result));
            }
        }
    }

    fn due(&self) -> bool {
        // A little short of the period, so a timer that fires a moment early
        // does not skip a whole round.
        self.started.is_none_or(|t| t.elapsed() + Duration::from_secs(5) >= EVERY)
    }

    /// Starts the timer for when the next ask is due: the rest of the period
    /// since the last ask, never a whole new one. A whole one was the first
    /// version, and every focus change inside a period pushed the ask a full
    /// period further — switching windows now and then kept the TUI from
    /// ever asking (2026-11-30: no ask from 22:12 to past 22:19, focused).
    fn arm(&mut self, events: &Sender<AppEvent>) {
        if self.path.is_err() {
            return;
        }
        let gone = self.started.map_or(EVERY, |t| t.elapsed());
        let wait = EVERY.saturating_sub(gone).max(Duration::from_secs(1));
        self.armed_for = wait;
        self.generation += 1;
        let generation = self.generation;
        let events = events.clone();
        std::thread::spawn(move || {
            std::thread::sleep(wait);
            let _ = events.send(AppEvent::AiUsage(Event::Tick(generation)));
        });
    }

    fn ask(&mut self, events: &Sender<AppEvent>) {
        let Ok(path) = self.path.clone() else { return };
        if self.running {
            return;
        }
        self.running = true;
        self.started = Some(Instant::now());
        let events = events.clone();
        std::thread::spawn(move || {
            let result = Command::new(&path)
                .args(["--json", "--max-age", MAX_AGE, "--timeout", TIMEOUT])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .map_err(|e| format!("could not run {}: {e}", path.display()))
                .and_then(|out| failures(&out.stdout));
            let _ = events.send(AppEvent::AiUsage(Event::Done(result)));
        });
    }
}

/// `aiusage --json`'s answer: an array with one object per provider, whose
/// `error` is set when that provider could not be read.
fn failures(stdout: &[u8]) -> Result<Vec<(String, String)>, String> {
    let v: Value = serde_json::from_slice(stdout).map_err(|_| "aiusage gave no answer".to_string())?;
    let list = v.as_array().ok_or_else(|| "aiusage gave no answer".to_string())?;
    Ok(list
        .iter()
        .filter_map(|p| {
            let error = p.get("error")?.as_str()?;
            let provider = p.get("provider").and_then(Value::as_str).unwrap_or("?");
            Some((provider.to_string(), error.to_string()))
        })
        .collect())
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_which_providers_failed() {
        let out = br#"[
          {"provider":"antigravity","windows":[],"error":null},
          {"provider":"claude","windows":[],"error":"No available fetch strategy for claude."},
          {"provider":"grok","windows":[]}
        ]"#;
        assert_eq!(
            failures(out).unwrap(),
            vec![("claude".to_string(), "No available fetch strategy for claude.".to_string())]
        );
        assert!(failures(b"").is_err());
        assert!(failures(b"{}").is_err());
    }

    #[test]
    fn asks_only_while_looked_at() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut r = Refresher {
            // A program that exists and prints nothing: the ask runs and
            // reports "no answer", which is all this test needs.
            path: Ok(PathBuf::from("/usr/bin/true")),
            focused: true,
            running: false,
            generation: 0,
            started: None,
            armed_for: EVERY,
            last: None,
        };
        r.start(&tx);
        assert!(r.armed_for > EVERY - Duration::from_secs(1), "{:?}", r.armed_for);
        assert!(r.running);
        let g = r.generation;
        // Focus lost: the timer that was running is dropped.
        r.focus(false, &tx);
        r.on_event(Event::Tick(g), &tx);
        assert_ne!(g, r.generation);
        // Regained within the period: no second ask, a fresh timer.
        let AppEvent::AiUsage(done) = rx.recv_timeout(Duration::from_secs(5)).unwrap() else { panic!() };
        r.on_event(done, &tx);
        assert!(!r.running);
        // Regained 200 s into the period: the timer waits the remaining
        // 100 s, not a whole new period.
        r.started = Some(Instant::now() - Duration::from_secs(200));
        r.focus(true, &tx);
        assert!(!r.running);
        assert!(r.armed_for <= Duration::from_secs(100) && r.armed_for >= Duration::from_secs(98), "{:?}", r.armed_for);
        // A due tick of the current timer while focused asks again.
        r.started = Some(Instant::now() - EVERY);
        let g = r.generation;
        r.on_event(Event::Tick(g), &tx);
        assert!(r.running);
        // A tick from a dropped timer does nothing.
        r.running = false;
        r.started = Some(Instant::now() - EVERY);
        r.on_event(Event::Tick(g), &tx);
        assert!(!r.running);
    }
}
