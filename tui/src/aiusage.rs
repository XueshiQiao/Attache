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
//! The TUI asks through AIUsageKit's Rust crate, in its own process: the same
//! cache files, the same per-provider lock and the same notification as the
//! Swift package in the Mac app, so a Mac app and a TUI asking at the same
//! moment cost one CLI run between them (measured both ways round when the
//! crate was written, XueshiQiao/AIUsageKit#2). It used to run the package's
//! `~/.local/bin/aiusage` command; the crate needs nothing installed. The
//! answer is not read from here: the crate writes the cache file, and
//! attache-host's `usage --watch` already passes every change of that file on.
//!
//! When it asks — and the reason it asks on a timer at all, which this
//! project's rules otherwise forbid: the numbers move only by asking, and
//! nothing tells anyone they moved. So the timer is limited to a person
//! looking: once at start, every five minutes while the TUI's terminal has
//! the focus, and on regaining the focus when the last ask is five minutes
//! old. A TUI in the background starts nothing. An ask starts no process at
//! all when the cache is younger than `MAX_AGE`, whoever wrote it, and only
//! the providers' own CLIs when it is older.

use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use crate::AppEvent;

/// How often to ask while looked at.
pub const EVERY: Duration = Duration::from_secs(300);
/// How young a cache may answer without asking again: the Mac app's own
/// figure, so the two take turns rather than both asking.
const MAX_AGE: Duration = Duration::from_secs(240);
/// AIUsageKit's per-provider limit.
const TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub enum Event {
    /// A timer that was started `generation`; older ones are ignored.
    Tick(u64),
    /// An ask ended: per provider, what went wrong (empty when nothing did),
    /// or why the ask itself could not be made.
    Done(Result<Vec<(String, String)>, String>),
}

/// Why this TUI does not ask, when it does not.
#[derive(Clone, Debug, PartialEq)]
pub enum Off {
    /// Started over SSH: such a process cannot read the login keychain
    /// Claude keeps its sign-in in (XueshiQiao/Attache#39), and a failed ask
    /// is written to the shared cache as a failure with a back-off, which
    /// would hold every other program off too.
    OverSsh,
}

/// One ask of every provider: per provider, what went wrong.
type Ask = fn() -> Result<Vec<(String, String)>, String>;

pub struct Refresher {
    off: Option<Off>,
    /// The real ask, or a stand-in in the tests (which must not start the
    /// providers' CLIs).
    ask_fn: Ask,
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
        let off = std::env::var_os("SSH_CONNECTION").is_some().then_some(Off::OverSsh);
        Refresher { off, ask_fn: ask_aiusagekit, focused: true, running: false, generation: 0, started: None, armed_for: EVERY, last: None }
    }

    /// Whether the TUI counts as looked at: the terminal's focus reports,
    /// overruled by any input (`App::on_input`).
    pub fn focused(&self) -> bool {
        self.focused
    }

    /// Why this TUI does not ask, or None when it does.
    pub fn off(&self) -> Option<&Off> {
        self.off.as_ref()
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
        if self.off.is_some() {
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
        if self.off.is_some() || self.running {
            return;
        }
        self.running = true;
        self.started = Some(Instant::now());
        let events = events.clone();
        let ask = self.ask_fn;
        std::thread::spawn(move || {
            let _ = events.send(AppEvent::AiUsage(Event::Done(ask())));
        });
    }
}

/// Every provider at once, through AIUsageKit: from the shared cache when it
/// is young, from the provider's own CLI otherwise, one process on the Mac at
/// a time. Per provider, what went wrong.
fn ask_aiusagekit() -> Result<Vec<(String, String)>, String> {
    Ok(failures(aiusagekit::fetch_all(&aiusagekit::Provider::ALL, MAX_AGE, TIMEOUT)))
}

fn failures(results: Vec<(aiusagekit::Provider, Result<aiusagekit::ProviderUsage, aiusagekit::Error>)>) -> Vec<(String, String)> {
    results
        .into_iter()
        .filter_map(|(provider, result)| result.err().map(|e| (provider.raw().to_string(), e.message)))
        .collect()
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_which_providers_failed() {
        use aiusagekit::{Error, ErrorKind, Provider};
        let err = |p, m: &str| Err(Error { provider: p, message: m.to_string(), kind: ErrorKind::Failed });
        let out = failures(vec![(Provider::Claude, err(Provider::Claude, "claude not found in PATH")), (Provider::Grok, err(Provider::Grok, "x"))]);
        assert_eq!(out, vec![("claude".to_string(), "claude not found in PATH".to_string()), ("grok".to_string(), "x".to_string())]);
        assert!(failures(vec![]).is_empty());
    }

    #[test]
    fn asks_only_while_looked_at() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut r = Refresher {
            // A stand-in that answers at once: the real ask would start the
            // providers' CLIs.
            off: None,
            ask_fn: || Ok(vec![]),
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
