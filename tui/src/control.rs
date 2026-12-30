//! One tmux control-mode client: where the rail's session and window lists
//! come from, and what every click in the rail turns into.
//!
//! It is attached with `-f no-output,ignore-size`: no pane output (the
//! embedded `tmux attach` draws the panes), and no say in any window's size.
//! `no-output` has to be given at attach and not by `refresh-client`
//! afterwards — the later form can deadlock the client's stdout (AGENTS.md).

use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::process::{Child, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::Sender;

use crate::AppEvent;
use crate::tmux::Tmux;

#[derive(Debug, Clone, PartialEq)]
pub enum Tag {
    Sessions,
    Windows,
    Clients,
    Panes,
    /// Every pane's title, for the rail's headings.
    Titles,
    /// `capture-pane` of a terminal on the grid, by its pane.
    Screen(String),
    /// `new-session -P`: the new session's id, to switch to it.
    NewSession,
    /// `new-window -P`: the new window's id, to give it these tags.
    NewWindow { tags: Vec<String> },
    Ignore,
}

pub enum ControlEvent {
    /// A reply to a command this client sent (`%begin` flags 1).
    Reply { ok: bool, lines: Vec<String> },
    /// A `%` notification outside any reply block.
    Notify(String),
    Exit,
}

pub struct Control {
    /// None only on the way out (`Drop`).
    child: Option<Child>,
    /// The child's pid, kept for `pid()` once `child` is gone.
    child_pid: u32,
    /// The far side's tmux, as it announced itself before the protocol
    /// (`remote::Announce::Line`); 0 on this machine.
    remote_pid: Arc<AtomicU32>,
    /// Commands, written by a thread of their own: over ssh the far end is
    /// the network, and a full pipe held the main thread until it drained.
    stdin: crate::offmain::Queue,
    pending: VecDeque<Tag>,
    pub generation: u64,
}

impl Control {
    pub fn start(
        tmux: &Tmux,
        session: &str,
        generation: u64,
        decode_octal: bool,
        events: Sender<AppEvent>,
    ) -> std::io::Result<Control> {
        let mut child = tmux
            .control_command(session)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        // The reader goes in only after the spawn succeeded: a launch that
        // fails produces no EOF, so a reader installed before it would wait
        // forever (AGENTS.md, "a reader installed before run()").
        let remote_pid = Arc::new(AtomicU32::new(0));
        let found = remote_pid.clone();
        std::thread::spawn(move || read_loop(stdout, generation, decode_octal, events, found));
        let child_pid = child.id();
        let stdin = crate::offmain::Queue::for_writer(stdin);
        Ok(Control { child: Some(child), child_pid, stdin, remote_pid, pending: VecDeque::new(), generation })
    }

    /// The client's `#{client_pid}`: the tmux process, here or on the far
    /// side.
    pub fn pid(&self) -> u32 {
        match self.remote_pid.load(Ordering::Acquire) {
            0 => self.child_pid,
            remote => remote,
        }
    }

    pub fn send(&mut self, command: &str, tag: Tag) {
        let mut line = command.replace('\n', " ");
        line.push('\n');
        if self.stdin.send(line.into_bytes()) {
            self.pending.push_back(tag);
        }
    }

    /// Which command a reply belongs to. tmux answers in order, and only
    /// blocks flagged 1 are answers, so a FIFO is exact.
    pub fn take_tag(&mut self) -> Tag {
        self.pending.pop_front().unwrap_or(Tag::Ignore)
    }

    pub fn in_flight(&self, tag: Tag) -> bool {
        self.pending.contains(&tag)
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        // Our own child, by its handle: closing stdin ends a control client,
        // the kill is for one that is wedged.
        if let Some(child) = self.child.take() {
            crate::offmain::reap(child);
        }
    }
}

fn read_loop(
    stdout: std::process::ChildStdout,
    generation: u64,
    decode_octal: bool,
    events: Sender<AppEvent>,
    remote_pid: Arc<AtomicU32>,
) {
    let mut reader = BufReader::new(stdout);
    let mut raw = Vec::new();
    // Some(flags) while inside a %begin … %end block.
    let mut block: Option<bool> = None;
    let mut lines = Vec::new();
    loop {
        raw.clear();
        match reader.read_until(b'\n', &mut raw) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        while raw.last() == Some(&b'\n') || raw.last() == Some(&b'\r') {
            raw.pop();
        }
        let line = String::from_utf8_lossy(&raw).into_owned();
        if let Some(ours) = block {
            if line.starts_with("%end ") || line.starts_with("%error ") {
                if ours {
                    let ok = line.starts_with("%end ");
                    let reply = ControlEvent::Reply { ok, lines: std::mem::take(&mut lines) };
                    if events.send(AppEvent::Control(generation, reply)).is_err() {
                        return;
                    }
                }
                lines.clear();
                block = None;
            } else if ours {
                lines.push(if decode_octal { decode(&line) } else { line });
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("%begin ") {
            // `%begin <time> <number> <flags>`: flags 1 is a reply to this
            // client's command, 0 is a block tmux ran on its own behalf (the
            // attach handshake, a hook). Counting the 0s as replies hands
            // every later command its predecessor's answer (AGENTS.md).
            let ours = rest.split(' ').nth(2) == Some("1");
            block = Some(ours);
            continue;
        }
        if let Some(pid) = line.strip_prefix(crate::remote::PID_LINE) {
            remote_pid.store(pid.trim().parse().unwrap_or(0), Ordering::Release);
            continue;
        }
        if line.starts_with('%') {
            let _ = events.send(AppEvent::Control(generation, ControlEvent::Notify(line)));
        }
    }
    let _ = events.send(AppEvent::Control(generation, ControlEvent::Exit));
}

/// tmux ≤ 3.5 octal-escapes reply lines (`\001` as four characters); 3.6
/// sends the raw byte. Only replies, never notifications, and only when the
/// server is older than 3.6 — on 3.6 this would corrupt real backslashes.
fn decode(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..i + 4].iter().all(|b| (b'0'..=b'7').contains(b))
        {
            let value = (bytes[i + 1] - b'0') * 64 + (bytes[i + 2] - b'0') * 8 + (bytes[i + 3] - b'0');
            out.push(value);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
