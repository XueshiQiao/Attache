//! What Attaché knows about each pane, kept so that a restart of tmux (a
//! reboot) does not lose it, and put back on the panes tmux-resurrect
//! rebuilds.
//!
//! tmux keeps everything in the server's memory: its ids (`$N`, `@N`, `%N`)
//! start again with a new server, and every user option — a window's tags,
//! a pane's renamed title, the Files tool's pin, the rail's session order —
//! goes with the old one. tmux-resurrect brings sessions, windows, panes,
//! folders and commands back, but none of those options, and re-running a
//! pane's saved `claude …` starts a new, empty conversation.
//!
//! So this keeps a **card** per pane in `~/.local/state/attache/restore/
//! cards.json`. JSON, and every key this program does not know is kept as
//! it was, so more can be added later. While a server lives a card follows
//! its pane by `%N`; it holds the pane's place, folder and command, the
//! agent's conversation, and what the person set.
//!
//! The bridge across a restart is resurrect's save, which this only reads:
//!
//! ```text
//! when resurrect writes a save    agents --watch hears its folder, waits for it to be
//!                                 written, lists the panes once and checks the save
//!                                 against them line by line; where they agree it
//!                                 writes down "line k is card X" (a snapshot)
//! after a restart                 the save the rebuild used is the last one written
//!                                 before the server's start_time (not `last`, which
//!                                 moves on with every later save)
//!                                 resurrect makes panes in the save's order, so line k
//!                                 is the k-th pane the new server made (measured
//!                                 2026-12-08: 23 lines, %1…%23, one for one)
//!                                 line k → card: the snapshot, else the card that was
//!                                 at that place; then folder and command are checked
//!                                 and only a card that checks out is put back
//! ```
//!
//! Since 0.3.36 the cards are the source, not a copy (issue #51): a window's
//! tags (`tags`, on every card of the window) and the title a person gave a
//! pane (`name`) are written only here, through attache-host, and read back
//! from here — `agents --watch` sends them as a `cards` line whenever the
//! file changes. tmux holds none of it. A card that does not check out is
//! never guessed at: it stays, marked `orphaned`, and is listed, for two
//! weeks.

use crate::agents::{self, command_kind, discover, Agent};
use crate::fsutil::{safe_id, write_atomic, Lock};
use crate::host::{Host, Pane, RealHost};

use crate::{paths, tmux};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// An orphaned card is kept this long, then forgotten.
const ORPHAN_KEPT: u64 = 14 * 24 * 3600;
/// The tmux options clients used until 0.3.36, read once more by
/// `migrate_options` and then unset. The `*_rev` ones were change signals;
/// the `cards` and `tags` lines of `agents --watch` replace them.
const OLD_WINDOW_OPTIONS: [&str; 2] = ["@attache_tags", "@attache_files_dir"];
const OLD_GLOBAL_OPTIONS: [&str; 3] = ["@attache_tags_rev", "@attache_window_tags_rev", "@attache_names_rev"];

pub fn dir() -> PathBuf {
    paths::state_dir().join("restore")
}

fn cards_path() -> PathBuf {
    dir().join("cards.json")
}

fn lock_path() -> PathBuf {
    dir().join("cards.lock")
}

fn snapshot_path(save: &str) -> PathBuf {
    dir().join("saves").join(format!("{save}.json"))
}

// ------------------------------------------------------------------ cards

/// The whole file: `{"version":1,"restored":"<server>","cards":[…]}`, and
/// whatever else a later version put there.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Doc {
    pub root: Map<String, Value>,
    pub cards: Vec<Map<String, Value>>,
}

impl Doc {
    pub fn parse(text: &str) -> Doc {
        let mut root = match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(m)) => m,
            _ => Map::new(),
        };
        let cards = match root.remove("cards") {
            Some(Value::Array(a)) => a
                .into_iter()
                .filter_map(|c| match c {
                    Value::Object(m) if m.get("id").and_then(Value::as_str).is_some() => Some(m),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        Doc { root, cards }
    }

    pub fn to_text(&self) -> String {
        let mut root = self.root.clone();
        root.insert("version".into(), json!(1));
        root.insert(
            "cards".into(),
            Value::Array(self.cards.iter().cloned().map(Value::Object).collect()),
        );
        serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_default() + "\n"
    }

    fn load() -> Doc {
        Doc::parse(&fs::read_to_string(cards_path()).unwrap_or_default())
    }

    fn save(&self) -> std::io::Result<()> {
        write_atomic(&cards_path(), self.to_text().as_bytes())
    }

    pub fn restored(&self) -> Option<&str> {
        self.root.get("restored").and_then(Value::as_str)
    }
}

fn s<'a>(card: &'a Map<String, Value>, key: &str) -> &'a str {
    card.get(key).and_then(Value::as_str).unwrap_or("")
}

fn n(card: &Map<String, Value>, key: &str) -> Option<u64> {
    card.get(key).and_then(Value::as_u64)
}

fn set_or_remove(card: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    match value {
        Some(v) => {
            card.insert(key.into(), v);
        }
        None => {
            card.remove(key);
        }
    }
}

fn tag_ids(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|t| safe_id(t))
        .map(str::to_owned)
        .collect()
}

fn ids_of(card: &Map<String, Value>) -> Vec<String> {
    card.get("tags")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|t| safe_id(t))
        .map(str::to_owned)
        .collect()
}

/// The tags of a window, from the cards of its panes on this server; the
/// most recently set when they disagree (a pane joined from another window).
fn window_tags_of(doc: &Doc, server: &str, window: &str) -> Option<Vec<String>> {
    doc.cards
        .iter()
        .filter(|c| s(c, "server") == server && s(c, "window") == window && n(c, "orphaned").is_none())
        .filter(|c| c.contains_key("tags"))
        .max_by_key(|c| n(c, "tags_at").unwrap_or(0))
        .map(ids_of)
}

/// Fills in what the cards say about each pane: its name, when a person
/// gave it one, and its window's tags. tmux holds neither (issue #51).
pub fn overlay(panes: &mut [Pane]) {
    let Some(server) = panes.first().map(|p| p.server.clone()) else { return };
    let doc = Doc::load();
    for pane in panes.iter_mut() {
        let card = doc.cards.iter().find(|c| s(c, "server") == server && s(c, "pane") == pane.id);
        let name = card.and_then(|c| c.get("name")).and_then(Value::as_str).filter(|n| !n.is_empty());
        pane.renamed = name.is_some();
        if let Some(name) = name {
            pane.title = name.to_owned();
        }
        pane.tags = window_tags_of(&doc, &server, &pane.window_id).unwrap_or_default().join(",");
    }
}

/// `{"t":"cards","panes":[…]}`: every pane of this server whose card has a
/// name or tags, as `agents --watch` and `attache-host cards` send it.
pub fn cards_line(doc: &Doc, panes: &[Pane]) -> Value {
    let server = panes.first().map(|p| p.server.as_str()).unwrap_or("");
    let rows: Vec<Value> = panes
        .iter()
        .filter_map(|p| {
            let card = doc.cards.iter().find(|c| s(c, "server") == server && s(c, "pane") == p.id);
            let name = card.and_then(|c| c.get("name")).and_then(Value::as_str).filter(|n| !n.is_empty());
            let tags = window_tags_of(doc, server, &p.window_id).unwrap_or_default();
            (name.is_some() || !tags.is_empty())
                .then(|| json!({ "pane": p.id, "window": p.window_id, "name": name, "tags": tags }))
        })
        .collect();
    json!({ "t": "cards", "panes": rows })
}

/// A card for every pane of `panes` that has none yet, with its place
/// filled in; the next look fills in the rest.
fn ensure_cards(doc: &mut Doc, panes: &[Pane]) {
    for pane in panes {
        if doc.cards.iter().any(|c| s(c, "server") == pane.server && s(c, "pane") == pane.id) {
            continue;
        }
        let mut m = Map::new();
        m.insert("id".into(), json!(crate::projects::new_id()));
        if let Some(tags) = window_tags_of(doc, &pane.server, &pane.window_id) {
            m.insert("tags".into(), json!(tags));
        }
        fill_place(&mut m, pane);
        m.insert("updated".into(), json!(agents::now()));
        doc.cards.push(m);
    }
}

/// Reads the cards under their lock, with this server's panes as tmux lists
/// them now and a card for each, lets `change` work on them, and writes
/// them back when it changed anything.
pub fn with_cards<T>(change: impl FnOnce(&mut Doc, &[Pane]) -> T) -> Result<T, String> {
    let lock = Lock::acquire(&lock_path(), Duration::from_secs(2)).map_err(|e| e.to_string())?;
    if lock.is_none() {
        return Err("the cards are busy".into());
    }
    let panes = RealHost.panes();
    let mut doc = Doc::load();
    let had = doc.clone();
    ensure_cards(&mut doc, &panes);
    let value = change(&mut doc, &panes);
    if doc != had {
        doc.save().map_err(|e| format!("the cards could not be written: {e}"))?;
    }
    Ok(value)
}

/// Sets the tags of `window` (empty clears them) on every card of it.
pub fn set_window_tags(window: &str, ids: &[String]) -> Result<usize, String> {
    with_cards(|doc, panes| {
        let Some(server) = panes.first().map(|p| p.server.clone()) else { return Err("no tmux server".to_owned()) };
        if !panes.iter().any(|p| p.window_id == window) {
            return Err("no such window".to_owned());
        }
        let now = agents::now();
        let mut n_cards = 0;
        for c in doc.cards.iter_mut().filter(|c| s(c, "server") == server && s(c, "window") == window) {
            if ids.is_empty() {
                c.remove("tags");
            } else {
                c.insert("tags".into(), json!(ids));
            }
            c.insert("tags_at".into(), json!(now));
            c.insert("updated".into(), json!(now));
            n_cards += 1;
        }
        Ok(n_cards)
    })?
}

/// Puts the tags of one window on another, just made.
pub fn copy_window_tags(from_window: &str, to_window: &str) -> Result<usize, String> {
    let tag_list = with_cards(|doc, panes| panes.first().and_then(|p| window_tags_of(doc, &p.server, from_window)))?;
    match tag_list.filter(|ids| !ids.is_empty()) {
        Some(ids) => set_window_tags(to_window, &ids),
        None => Ok(0),
    }
}

/// The name a person gave `pane`, from its card.
pub fn name_of(pane: &str) -> Option<String> {
    let panes = RealHost.panes();
    let server = panes.first()?.server.clone();
    Doc::load()
        .cards
        .iter()
        .find(|c| s(c, "server") == server && s(c, "pane") == pane)
        .and_then(|c| c.get("name"))
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
}

/// Sets (or, with None, clears) the name of `pane` on its card.
pub fn set_name(pane: &str, name: Option<&str>) -> Result<(), String> {
    with_cards(|doc, panes| {
        let Some(server) = panes.first().map(|p| p.server.clone()) else { return Err("no tmux server".to_owned()) };
        let Some(c) = doc.cards.iter_mut().find(|c| s(c, "server") == server && s(c, "pane") == pane) else {
            return Err("no such pane".to_owned());
        };
        set_or_remove(c, "name", name.map(|n| json!(n)));
        c.insert("updated".into(), json!(agents::now()));
        Ok(())
    })?
}

/// Takes the tag `id` off every card that carries it; how many windows.
pub fn strip_tag(id: &str) -> Result<usize, String> {
    with_cards(|doc, _| {
        let mut windows: HashSet<(String, String)> = HashSet::new();
        for c in doc.cards.iter_mut() {
            let ids = ids_of(c);
            if !ids.iter().any(|t| t == id) {
                continue;
            }
            windows.insert((s(c, "server").to_owned(), s(c, "window").to_owned()));
            let rest: Vec<String> = ids.into_iter().filter(|t| t != id).collect();
            set_or_remove(c, "tags", (!rest.is_empty()).then(|| json!(rest)));
        }
        windows.len()
    })
}

/// Once, when tmux still holds what clients kept there until 0.3.36: the
/// windows' `@attache_tags` and the panes' `@attache_renamed` titles go onto
/// the cards (tmux was the source until now), and every old option is
/// unset. True when there was anything to move.
pub fn migrate_options() -> bool {
    let probe = tmux::lines(&[
        "list-panes", "-a", "-F",
        "#{pane_id}\t#{window_id}\t#{@attache_renamed}\t#{@attache_tags}\t#{@attache_files_dir}\t#{pane_title}", ";",
        "show-options", "-g", "-q", "@attache_tags_rev", ";",
        "show-options", "-g", "-q", "@attache_window_tags_rev", ";",
        "show-options", "-g", "-q", "@attache_names_rev", ";",
        "list-sessions", "-F", "#{session_id}\t#{@attache_order}",
    ]);
    let rows: Vec<Vec<&str>> = probe
        .iter()
        .filter(|l| l.starts_with('%'))
        .map(|l| l.splitn(6, '\t').collect::<Vec<_>>())
        .filter(|f| f.len() == 6)
        .collect();
    let globals = probe.iter().any(|l| l.starts_with("@attache_"));
    let orders: Vec<&str> = probe
        .iter()
        .filter(|l| l.starts_with('$'))
        .filter_map(|l| l.split_once('\t'))
        .filter(|(_, o)| !o.is_empty())
        .map(|(id, _)| id)
        .collect();
    let any = globals || !orders.is_empty() || rows.iter().any(|f| !f[2].is_empty() || !f[3].is_empty() || !f[4].is_empty());
    if !any {
        return false;
    }
    let moved = with_cards(|doc, panes| {
        let Some(server) = panes.first().map(|p| p.server.clone()) else { return };
        let now = agents::now();
        for f in &rows {
            let Some(c) = doc.cards.iter_mut().find(|c| s(c, "server") == server && s(c, "pane") == f[0]) else { continue };
            // Only what tmux holds is moved: an empty option says nothing
            // about a card a client has already written through attache-host.
            let tags = tag_ids(f[3]);
            if !tags.is_empty() {
                c.insert("tags".into(), json!(tags));
                c.insert("tags_at".into(), json!(now));
            }
            if !f[2].is_empty() {
                c.insert("name".into(), json!(f[5]));
            }
        }
    });
    if moved.is_err() {
        // Left in tmux, to be moved by the next watch that can.
        return false;
    }
    let mut args: Vec<String> = Vec::new();
    let mut add = |a: Vec<String>| {
        if !args.is_empty() {
            args.push(";".into());
        }
        args.extend(a);
    };
    let mut windows: Vec<&str> = rows.iter().map(|f| f[1]).collect();
    windows.sort();
    windows.dedup();
    for w in windows {
        for o in OLD_WINDOW_OPTIONS {
            add(vec!["set-option".into(), "-wqu".into(), "-t".into(), w.into(), o.into()]);
        }
    }
    for f in rows.iter().filter(|f| !f[2].is_empty()) {
        add(vec!["set-option".into(), "-pqu".into(), "-t".into(), f[0].into(), "@attache_renamed".into()]);
    }
    for o in OLD_GLOBAL_OPTIONS {
        add(vec!["set-option".into(), "-gqu".into(), o.into()]);
    }
    for id in orders {
        add(vec!["set-option".into(), "-qu".into(), "-t".into(), id.into(), "@attache_order".into()]);
    }
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let _ = tmux::run(&refs);
    true
}

/// Brings the cards of the server `panes` belong to up to date with them.
/// Cards of another server are not touched here (`apply` decides about
/// them). True when anything but `updated` changed.
pub fn merge(doc: &mut Doc, panes: &[Pane], agents: &[Agent], now: u64) -> bool {
    let Some(server) = panes.first().map(|p| p.server.clone()) else {
        return false;
    };
    let mut changed = false;
    let live: HashSet<&str> = panes.iter().map(|p| p.id.as_str()).collect();
    let before = doc.cards.len();
    doc.cards
        .retain(|c| s(c, "server") != server || live.contains(s(c, "pane")));
    changed |= doc.cards.len() != before;

    for pane in panes {
        let at = doc
            .cards
            .iter()
            .position(|c| s(c, "server") == server && s(c, "pane") == pane.id);
        let mut card = match at {
            Some(i) => doc.cards[i].clone(),
            None => {
                let mut m = Map::new();
                m.insert("id".into(), json!(crate::projects::new_id()));
                // A pane split off in a tagged window is in that window too.
                if let Some(tags) = window_tags_of(doc, &server, &pane.window_id) {
                    m.insert("tags".into(), json!(tags));
                }
                m
            }
        };
        let old = old_of(at, doc);
        fill_place(&mut card, pane);

        let agent = agents.iter().find(|a| a.pane.id == pane.id);
        let previous = card.get("agent").cloned();
        // A restored card waits to be resumed: until the pane's own agent
        // has had a turn (or is the conversation itself), the fresh one
        // resurrect started there does not replace it.
        let pending = card.get("resume_pending") == Some(&json!(true));
        let conversation_now = agent.and_then(|a| a.conversation.as_deref());
        let resumed = conversation_now.is_some()
            && conversation_now == previous.as_ref().and_then(|p| p.get("conversation")?.as_str());
        if pending && !resumed && agent.is_none_or(|a| !has_turns(a)) {
            fill_place(&mut card, pane);
            finish(doc, card, old.clone(), at, now, &mut changed);
            continue;
        }
        card.remove("resume_pending");
        let agent_value = agent.map(|a| {
            // A new agy holds no conversation until its first message, and
            // a moment between reads can miss one: the same process keeps
            // the conversation it was last seen with.
            let kept = previous.as_ref().filter(|p| {
                p.get("kind").and_then(Value::as_str) == Some(a.kind)
                    && p.get("pid").and_then(Value::as_u64) == a.pid.map(u64::from)
            });
            let conversation = a
                .conversation
                .clone()
                .filter(|c| safe_id(c))
                .or_else(|| kept.and_then(|p| p.get("conversation")?.as_str().map(str::to_owned)));
            json!({ "kind": a.kind, "pid": a.pid, "conversation": conversation })
        });
        set_or_remove(&mut card, "agent", agent_value);
        // Kept by the Mac app until it was removed (#52); nothing reads them.
        card.remove("session_order");
        card.remove("files_dir");
        card.remove("orphaned");
        finish(doc, card, old.clone(), at, now, &mut changed);
    }

    let before = doc.cards.len();
    doc.cards.retain(|c| {
        n(c, "orphaned").is_none_or(|t| now.saturating_sub(t) < ORPHAN_KEPT)
    });
    changed |= doc.cards.len() != before;
    changed
}

fn old_of(at: Option<usize>, doc: &Doc) -> Option<Map<String, Value>> {
    at.map(|i| doc.cards[i].clone())
}

/// Where the pane is and what runs in it.
fn fill_place(card: &mut Map<String, Value>, pane: &Pane) {
    card.insert("server".into(), json!(pane.server));
    card.insert("socket".into(), json!(pane.socket));
    card.insert("pane".into(), json!(pane.id));
    card.insert("window".into(), json!(pane.window_id));
    card.insert("session".into(), json!(pane.session_name));
    card.insert("window_index".into(), json!(pane.window_index.parse::<u64>().ok()));
    card.insert("pane_index".into(), json!(pane.pane_index.parse::<u64>().ok()));
    card.insert("path".into(), json!(pane.path));
    card.insert("command".into(), json!(pane.command));
}

/// Stores the card, stamping `updated` only when something else changed.
fn finish(doc: &mut Doc, mut card: Map<String, Value>, old: Option<Map<String, Value>>, at: Option<usize>, now: u64, changed: &mut bool) {
    let differs = match &old {
        Some(o) => {
            let mut a = o.clone();
            let mut b = card.clone();
            a.remove("updated");
            b.remove("updated");
            a != b
        }
        None => true,
    };
    if differs {
        card.insert("updated".into(), json!(now));
        *changed = true;
    }
    match at {
        Some(i) => doc.cards[i] = card,
        None => doc.cards.push(card),
    }
}

/// Cards of an earlier server on the same socket that no restore has
/// decided about yet. Only the same socket: a restart is the same server
/// coming back, and a server on another socket is someone else's. On
/// 2026-12-09 a test's `-L` server, reached with the owner's real HOME,
/// took the owner's server for one before a restart, matched nothing and
/// marked every one of its cards orphaned, and every window tag
/// disappeared (issue #54). A card with no socket written down waits for
/// nobody.
fn waiting<'a>(doc: &'a Doc, pane: &Pane) -> impl Iterator<Item = &'a Map<String, Value>> {
    let server = pane.server.clone();
    let socket = pane.socket.clone();
    doc.cards.iter().filter(move |c| {
        s(c, "server") != server
            && c.get("socket").and_then(Value::as_str) == Some(socket.as_str())
            && n(c, "orphaned").is_none()
    })
}

pub fn needs_restore(doc: &Doc, pane: &Pane) -> bool {
    doc.restored() != Some(pane.server.as_str()) && waiting(doc, pane).next().is_some()
}

// ------------------------------------------------------------- resurrect

/// One `pane` line of a resurrect save.
#[derive(Clone, Debug, PartialEq)]
pub struct SaveLine {
    pub session: String,
    pub window_index: u64,
    pub pane_index: u64,
    pub path: String,
    pub command: String,
    pub full: String,
}

/// The `pane` lines of a save, in order. Fields are tab separated:
/// `pane session window active :flags pane title :dir active command :full`.
/// A title may hold a tab, so the last four are counted from the end. The
/// folder's first space is written `\ ` (resurrect's `sed 's/ /\\ /'`).
pub fn parse_save(text: &str) -> Vec<SaveLine> {
    text.lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split('\t').collect();
            if f.first() != Some(&"pane") || f.len() < 11 {
                return None;
            }
            let k = f.len();
            let strip = |v: &str| v.strip_prefix(':').unwrap_or(v).to_owned();
            Some(SaveLine {
                session: f[1].to_owned(),
                window_index: f[2].parse().ok()?,
                pane_index: f[5].parse().ok()?,
                path: strip(f[k - 4]).replace("\\ ", " "),
                command: f[k - 2].to_owned(),
                full: strip(f[k - 1]),
            })
        })
        .collect()
}

/// `20261208T101202` in the local time zone, as resurrect's `date` wrote it.
pub fn stamp_time(stamp: &str) -> Option<u64> {
    let b = stamp.as_bytes();
    if b.len() != 15 || b[8] != b'T' || !stamp.chars().enumerate().all(|(i, c)| i == 8 || c.is_ascii_digit()) {
        return None;
    }
    let num = |r: std::ops::Range<usize>| stamp[r].parse::<i32>().ok();
    // SAFETY: a zeroed tm is a valid tm; mktime only reads and normalises it.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = num(0..4)? - 1900;
    tm.tm_mon = num(4..6)? - 1;
    tm.tm_mday = num(6..8)?;
    tm.tm_hour = num(9..11)?;
    tm.tm_min = num(11..13)?;
    tm.tm_sec = num(13..15)?;
    tm.tm_isdst = -1;
    let t = unsafe { libc::mktime(&mut tm) };
    (t >= 0).then_some(t as u64)
}

/// Every save in the folder, oldest first: (file name, its time).
pub fn saves(dir: &Path) -> Vec<(String, u64)> {
    let mut out: Vec<(String, u64)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let stamp = name.strip_prefix("tmux_resurrect_")?.strip_suffix(".txt")?;
            Some((name.clone(), stamp_time(stamp)?))
        })
        .collect();
    out.sort_by_key(|(_, t)| *t);
    out
}

/// The save a rebuild of a server started at `start` used: the last one
/// written before it.
pub fn save_before(saves: &[(String, u64)], start: u64) -> Option<&(String, u64)> {
    saves.iter().rfind(|(_, t)| *t < start)
}

/// Where resurrect keeps its saves: its `@resurrect-dir` option with `~`,
/// `$HOME` and `$HOSTNAME` expanded as resurrect does, else its default.
pub fn saves_dir() -> PathBuf {
    let home = paths::home();
    let option = tmux::lines(&["show-options", "-gqv", "@resurrect-dir"])
        .into_iter()
        .next()
        .filter(|v| !v.trim().is_empty());
    if let Some(v) = option {
        let host = std::process::Command::new("/bin/hostname")
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_default();
        let home = home.to_string_lossy();
        return PathBuf::from(
            v.trim()
                .replace("$HOME", &home)
                .replace("$HOSTNAME", &host)
                .replace('~', &home),
        );
    }
    let dotted = home.join(".tmux/resurrect");
    if dotted.is_dir() {
        return dotted;
    }
    std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share"))
        .join("tmux/resurrect")
}

/// How far the new server's pane ids are from the save's line numbers:
/// line k (from 0) is `%(base + k)`. Usually 1 — a server starts with one
/// pane, and resurrect makes line 1's pane before closing that one — but
/// anything made before the rebuild moves it on. The base where the most
/// lines find a pane in the same session and folder wins.
pub fn find_base(lines: &[SaveLine], panes: &[Pane]) -> Option<u64> {
    let by_id: HashMap<u64, &Pane> = panes
        .iter()
        .filter_map(|p| Some((p.id.strip_prefix('%')?.parse().ok()?, p)))
        .collect();
    let score = |base: u64| {
        lines
            .iter()
            .enumerate()
            .filter(|(k, l)| {
                by_id
                    .get(&(base + *k as u64))
                    .is_some_and(|p| p.session_name == l.session && p.path == l.path)
            })
            .count()
    };
    (0..=16u64)
        .map(|b| (score(b), b))
        .filter(|(sc, _)| *sc > 0)
        .max_by_key(|(sc, b)| (*sc, std::cmp::Reverse(*b)))
        .map(|(_, b)| b)
}

// -------------------------------------------------------------- snapshot

/// Line k of the save is card X, written down while the save is fresh.
/// Only lines whose place and folder agree with a pane right now are kept.
pub fn snapshot(save: &str, lines: &[SaveLine], panes: &[Pane], doc: &Doc) -> Option<Value> {
    let server = panes.first()?.server.clone();
    let mut out = Vec::new();
    for (k, l) in lines.iter().enumerate() {
        let pane = panes.iter().find(|p| {
            p.session_name == l.session
                && p.window_index == l.window_index.to_string()
                && p.pane_index == l.pane_index.to_string()
                && p.path == l.path
        });
        let card = pane.and_then(|p| {
            doc.cards
                .iter()
                .find(|c| s(c, "server") == server && s(c, "pane") == p.id)
        });
        if let (Some(p), Some(c)) = (pane, card) {
            out.push(json!({ "line": k + 1, "pane": p.id, "card": s(c, "id") }));
        }
    }
    (!out.is_empty()).then(|| json!({ "save": save, "server": server, "lines": out }))
}

/// Takes the snapshot of the newest save, and forgets the snapshots of saves
/// resurrect has deleted. `fresh` lists the panes now, not from a cache: the
/// panes have to be the ones the save was written from.
fn snapshot_newest(doc: &mut Doc, folder: &Path, fresh: &[Pane], agents: &[Agent], only_missing: bool) {
    let all = saves(folder);
    let Some((name, _)) = all.last() else { return };
    let path = snapshot_path(name);
    if !(only_missing && path.exists()) {
        // A pane opened since the last read has no card yet.
        merge(doc, fresh, agents, agents::now());
        let lines = parse_save(&fs::read_to_string(folder.join(name)).unwrap_or_default());
        if let Some(v) = snapshot(name, &lines, fresh, doc) {
            let _ = write_atomic(&path, (v.to_string() + "\n").as_bytes());
        }
    }
    let keep: HashSet<String> = all.iter().map(|(n, _)| format!("{n}.json")).collect();
    for e in fs::read_dir(dir().join("saves")).into_iter().flatten().flatten() {
        let file = e.file_name().to_string_lossy().into_owned();
        if file.ends_with(".json") && !keep.contains(&file) {
            let _ = fs::remove_file(e.path());
        }
    }
}

// ----------------------------------------------------------------- apply

#[derive(Debug, Default)]
pub struct Matched {
    pub card: String,
    pub pane: String,
    pub line: usize,
}

/// Pairs the cards of the old server with the panes resurrect rebuilt.
/// Pure: what to do, not doing it. `snap` is the snapshot of `lines`' save.
pub fn pair(doc: &Doc, server: &str, lines: &[SaveLine], snap: Option<&Value>, panes: &[Pane]) -> (Vec<Matched>, Vec<(String, String)>) {
    let mut matched = Vec::new();
    let mut taken: HashSet<String> = HashSet::new();
    let by_id: HashMap<&str, &Pane> = panes.iter().map(|p| (p.id.as_str(), p)).collect();
    let base = find_base(lines, panes);
    let snapped: HashMap<usize, &str> = snap
        .and_then(|v| v.get("lines")?.as_array())
        .into_iter()
        .flatten()
        .filter_map(|l| Some((l.get("line")?.as_u64()? as usize, l.get("card")?.as_str()?)))
        .collect();
    let probe = Pane { server: server.into(), socket: panes.first().map(|p| p.socket.clone()).unwrap_or_default(), ..Pane::default() };
    let old: Vec<&Map<String, Value>> = waiting(doc, &probe).collect();
    let mut why: HashMap<String, String> = HashMap::new();

    for (k, line) in lines.iter().enumerate() {
        let by_snapshot = snapped
            .get(&(k + 1))
            .and_then(|id| old.iter().find(|c| s(c, "id") == *id));
        let card = by_snapshot.or_else(|| {
            let at: Vec<&&Map<String, Value>> = old
                .iter()
                .filter(|c| {
                    s(c, "session") == line.session
                        && n(c, "window_index") == Some(line.window_index)
                        && n(c, "pane_index") == Some(line.pane_index)
                })
                .collect();
            // Two cards at one place are two servers' worth of history: no guess.
            (at.len() == 1).then(|| at[0])
        });
        let Some(card) = card else { continue };
        let id = s(card, "id").to_owned();
        if taken.contains(&id) {
            continue;
        }
        // The card was this line: by the snapshot, or by its folder and program.
        let card_is_line = by_snapshot.is_some()
            || (s(card, "path") == line.path && command_kind(s(card, "command")) == command_kind(&line.command));
        if !card_is_line {
            why.insert(id, "its folder or program differs from the save's line at its place".into());
            continue;
        }
        let Some(base) = base else {
            why.insert(id, "no rebuilt pane lines up with the save".into());
            continue;
        };
        let pane_id = format!("%{}", base + k as u64);
        match by_id.get(pane_id.as_str()) {
            Some(p) if p.path == line.path && p.session_name == line.session => {
                taken.insert(id.clone());
                matched.push(Matched { card: id, pane: pane_id, line: k + 1 });
            }
            Some(_) => {
                why.insert(id, format!("{pane_id}, made from line {}, is in another folder or session now", k + 1));
            }
            None => {
                why.insert(id, format!("{pane_id}, made from line {}, has been closed", k + 1));
            }
        }
    }
    let unmatched = old
        .iter()
        .map(|c| s(c, "id").to_owned())
        .filter(|id| !taken.contains(id))
        .map(|id| {
            let reason = why.remove(&id).unwrap_or_else(|| "not in the save the rebuild used (opened after it, or no resurrect)".into());
            (id, reason)
        })
        .collect();
    (matched, unmatched)
}

/// The save's line a card was, matched or not: the snapshot's word for it,
/// else the one line at its place with its folder and program.
fn line_of_card<'a>(card: &Map<String, Value>, lines: &'a [SaveLine], snap: Option<&Value>) -> Option<&'a SaveLine> {
    let id = s(card, "id");
    let snapped = snap
        .and_then(|v| v.get("lines")?.as_array())
        .into_iter()
        .flatten()
        .find(|l| l.get("card").and_then(Value::as_str) == Some(id))
        .and_then(|l| l.get("line")?.as_u64());
    if let Some(k) = snapped {
        return lines.get((k as usize).checked_sub(1)?);
    }
    let mut at = lines.iter().filter(|l| {
        s(card, "session") == l.session
            && n(card, "window_index") == Some(l.window_index)
            && n(card, "pane_index") == Some(l.pane_index)
            && s(card, "path") == l.path
            && command_kind(s(card, "command")) == command_kind(&l.command)
    });
    let one = at.next()?;
    at.next().is_none().then_some(one)
}

/// Puts a card's title back on its new pane, locked against the program
/// retitling it, as `rename` leaves it. Everything else a card holds stays
/// on the card, which moves to the pane (issue #51).
fn put_back(card: &Map<String, Value>, pane: &Pane) -> bool {
    let Some(name) = card.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()) else {
        return true;
    };
    let title = agents::tmux_literal(&agents::tidy_name(name));
    tmux::run(&[
        "set-option", "-p", "-t", &pane.id, "allow-set-title", "off", ";",
        "select-pane", "-t", &pane.id, "-T", &title,
    ])
    .is_some()
}

/// After a restart: pairs, puts back and moves each card to its new pane;
/// the rest are marked orphaned. The report is kept in the file.
fn apply(doc: &mut Doc, panes: &[Pane], folder: &Path, now: u64) -> Value {
    let server = panes.first().map(|p| p.server.clone()).unwrap_or_default();
    let start: u64 = server.split('-').next().and_then(|t| t.parse().ok()).unwrap_or(0);
    let all = saves(folder);
    let save = save_before(&all, start).cloned();
    let lines = save
        .as_ref()
        .map(|(name, _)| parse_save(&fs::read_to_string(folder.join(name)).unwrap_or_default()))
        .unwrap_or_default();
    let snap: Option<Value> = save.as_ref().and_then(|(name, _)| {
        serde_json::from_str(&fs::read_to_string(snapshot_path(name)).ok()?).ok()
    });
    let (pairs, mut unmatched) = pair(doc, &server, &lines, snap.as_ref(), panes);

    let mut matched = Vec::new();
    let mut any = false;
    for m in pairs {
        let Some(pane) = panes.iter().find(|p| p.id == m.pane) else { continue };
        let Some(i) = doc.cards.iter().position(|c| s(c, "id") == m.card) else { continue };
        if !put_back(&doc.cards[i], pane) {
            unmatched.push((m.card, format!("tmux refused to put it back on {}", m.pane)));
            continue;
        }
        any = true;
        let card = &mut doc.cards[i];
        if let Some(line) = lines.get(m.line - 1) {
            card.insert("command_line".into(), json!(line.full));
        }
        card.insert("server".into(), json!(server));
        card.insert("pane".into(), json!(pane.id));
        card.insert("window".into(), json!(pane.window_id));
        // Its old process is gone; a conversation is only ever resumed.
        if let Some(Value::Object(a)) = card.get_mut("agent") {
            a.insert("pid".into(), Value::Null);
            if a.get("conversation").and_then(Value::as_str).is_some() {
                card.insert("resume_pending".into(), json!(true));
            }
        }
        card.insert("restored_from".into(), json!({ "save": save.as_ref().map(|s| &s.0), "line": m.line }));
        card.insert("updated".into(), json!(now));
        matched.push(json!({ "card": m.card, "pane": m.pane, "line": m.line, "name": card.get("name"), "tags": card.get("tags") }));
    }
    for (id, why) in &unmatched {
        if let Some(c) = doc.cards.iter_mut().find(|c| s(c, "id") == id) {
            c.insert("orphaned".into(), json!(now));
            c.insert("orphan_reason".into(), json!(why));
            // Its line in the save, when it had one, is how it was
            // started: `restore reopen` starts it the same way.
            if let Some(line) = line_of_card(c, &lines, snap.as_ref()) {
                c.insert("command_line".into(), json!(line.full));
            }
        }
    }
    if any {
        let rev = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or_default()
            .to_string();
        // A running `agents --watch` reads the panes again on this, as
        // after `rename`.
        let _ = write_atomic(&paths::state_dir().join("names.changed"), rev.as_bytes());
    }
    let report = json!({
        "server": server,
        "at": now,
        "save": save.as_ref().map(|s| &s.0),
        "matched": matched,
        "unmatched": unmatched.iter().map(|(c, w)| json!({ "card": c, "why": w })).collect::<Vec<_>>(),
    });
    doc.root.insert("restored".into(), json!(server));
    doc.root.insert("last_restore".into(), report.clone());
    report
}

// -------------------------------------------------------------- recorder

/// What a long-running `agents --watch` keeps between looks.
#[derive(Default)]
pub struct Recorder {
    folder: Option<PathBuf>,
    /// What the last look saw that a card holds: the same again is not
    /// even read from the file.
    seen: String,
    /// The newest save the polling loop has dealt with.
    newest: Option<String>,
    /// While a restore waits for resurrect's rebuild: the panes seen, and
    /// since when they have been the same.
    rebuild: Option<(String, std::time::Instant)>,
}

/// How long the pane list has to stay the same before a restore trusts
/// that resurrect has finished rebuilding.
const REBUILD_QUIET: Duration = Duration::from_secs(5);
/// A server older than this restores with the panes it has, even with
/// fewer than its save had lines: a line resurrect could not rebuild must
/// not hold the restore back for ever.
/// Short, since a window closed right after the restart (before any watch
/// looked) also leaves fewer panes than lines, and waits this long.
const REBUILD_LONGEST: u64 = 30;

impl Recorder {
    /// Where resurrect saves, found once.
    pub fn folder(&mut self) -> PathBuf {
        self.folder.get_or_insert_with(saves_dir).clone()
    }

    /// After each read of the pane list: restores first if tmux restarted,
    /// else brings the cards up to date.
    ///
    /// Returns when to look again, when a restore is waiting for the
    /// rebuild to finish.
    pub fn observe(&mut self, panes: &[Pane], agents: &[Agent]) -> Option<Duration> {
        if panes.is_empty() {
            return None;
        }
        let folder = self.folder();
        let seen = signature(panes, agents);
        if seen == self.seen {
            return None;
        }
        self.seen = seen;
        let Ok(Some(_lock)) = Lock::acquire(&lock_path(), Duration::from_secs(2)) else { return None };
        let mut doc = Doc::load();
        let now = agents::now();
        let server = panes[0].server.clone();
        if needs_restore(&doc, &panes[0]) {
            if let Some(wait) = self.rebuilding(panes, &folder, now) {
                // Looked at again even if nothing about the panes changes.
                self.seen.clear();
                return Some(wait);
            }
            self.rebuild = None;
            // The tags and titles just put back reach the cards with the
            // next read of the panes, which `names.changed` asks for.
            apply(&mut doc, panes, &folder, now);
            let _ = doc.save();
            return None;
        }
        if doc.restored() != Some(server.as_str()) && doc.cards.iter().all(|c| s(c, "server") == server) {
            doc.root.insert("restored".into(), json!(server));
        }
        let had = doc.clone();
        merge(&mut doc, panes, agents, now);
        if doc != had {
            let _ = doc.save();
        }
        None
    }

    /// Whether resurrect still looks to be rebuilding, and how long to
    /// wait if so. A watch that runs through the restart (the phone's, or
    /// a TUI opened early) sees the new server one window at a time;
    /// restoring on its first look paired the cards with the few panes
    /// there were and marked every other card orphaned, its tags with it
    /// (found 2026-12-09, before restarting the owner's tmux). So: the
    /// same panes for `REBUILD_QUIET`, and as many panes as the save has
    /// lines, unless the server is older than `REBUILD_LONGEST`.
    fn rebuilding(&mut self, panes: &[Pane], folder: &Path, now: u64) -> Option<Duration> {
        let ids: String = panes.iter().map(|p| format!("{} ", p.id)).collect();
        let at = std::time::Instant::now();
        if self.rebuild.as_ref().is_none_or(|(seen, _)| *seen != ids) {
            self.rebuild = Some((ids, at));
        }
        let quiet = at.duration_since(self.rebuild.as_ref().map_or(at, |r| r.1));
        if quiet < REBUILD_QUIET {
            return Some(REBUILD_QUIET - quiet);
        }
        let start: u64 = panes[0].server.split('-').next().and_then(|t| t.parse().ok()).unwrap_or(0);
        if now.saturating_sub(start) >= REBUILD_LONGEST {
            return None;
        }
        let lines = save_before(&saves(folder), start)
            .map(|(name, _)| parse_save(&fs::read_to_string(folder.join(name)).unwrap_or_default()).len())
            .unwrap_or(0);
        (panes.len() < lines).then_some(REBUILD_QUIET)
    }

    /// resurrect's folder changed and has been quiet since: the newest save
    /// is checked against the panes as they are now.
    /// For the polling loop, which has no folder notifications: a newer
    /// save than the last one dealt with, once it has been quiet a while.
    pub fn poll_saves(&mut self, agents: &[Agent]) {
        let folder = self.folder();
        let Some((name, _)) = saves(&folder).pop() else { return };
        if self.newest.as_deref() == Some(name.as_str()) {
            return;
        }
        let quiet = fs::metadata(folder.join(&name))
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().unwrap_or_default() >= Duration::from_secs(2));
        if quiet {
            self.newest = Some(name);
            self.saves_changed(agents);
        }
    }

    pub fn saves_changed(&mut self, agents: &[Agent]) {
        let folder = self.folder();
        let fresh = RealHost.panes();
        let Ok(Some(_lock)) = Lock::acquire(&lock_path(), Duration::from_secs(2)) else { return };
        let mut doc = Doc::load();
        if fresh.first().is_some_and(|p| needs_restore(&doc, p)) {
            return;
        }
        let had = doc.clone();
        snapshot_newest(&mut doc, &folder, &fresh, agents, false);
        if doc != had {
            let _ = doc.save();
        }
    }
}

/// Everything about the panes and agents a card holds, in one string.
fn signature(panes: &[Pane], agents: &[Agent]) -> String {
    let mut out = String::new();
    for p in panes {
        // Names and tags are written to the cards directly; only the place
        // and the program come from tmux.
        out.push_str(&format!(
            "{}|{}|{}|{}|{}|{}|{}|{}\n",
            p.id, p.server, p.window_id, p.session_name, p.window_index, p.pane_index, p.path, p.command
        ));
    }
    for a in agents {
        out.push_str(&format!("{}|{}|{:?}|{:?}\n", a.pane.id, a.kind, a.pid, a.conversation));
    }
    out
}

// ---------------------------------------------------------------- resume

/// The command that resumes `conversation` with the program and flags the
/// pane was started with. Only words made of plain characters are kept —
/// the command goes through a shell — and an earlier resume is dropped.
pub fn resume_command(kind: &str, conversation: &str, command_line: &str) -> Option<String> {
    if !safe_id(conversation) {
        return None;
    }
    let plain = |w: &str| {
        !w.is_empty()
            && w.chars().all(|c| c.is_ascii_alphanumeric() || "._/=:@%+,-".contains(c))
    };
    let mut words: Vec<&str> = Vec::new();
    let mut skip = false;
    for w in command_line.split_whitespace() {
        if skip {
            skip = false;
            continue;
        }
        match w {
            "--resume" | "-r" | "--session-id" => skip = true,
            // With --fork-session the resume below would be a copy again, and
            // not the conversation this pane was on.
            "--continue" | "-c" | "--fork-session" => {}
            _ if ["--resume=", "--conversation=", "--session-id="].iter().any(|flag| w.starts_with(flag)) => {}
            _ if plain(w) => words.push(w),
            // A word that would need quoting: the saved line is not used.
            _ => {
                words.clear();
                break;
            }
        }
    }
    // The first word must be the agent's own program, by its file name.
    if words.first().and_then(|p| p.rsplit('/').next()) != Some(kind) {
        words = vec![kind];
    }
    let mut cmd = words.join(" ");
    match kind {
        "claude" => cmd.push_str(&format!(" --resume {conversation}")),
        "agy" => cmd.push_str(&format!(" --conversation={conversation}")),
        _ => return None,
    }
    Some(cmd)
}

/// Whether the agent now in the pane has had a turn: one that has must
/// never be replaced. A fresh Claude has a session with no transcript yet;
/// a fresh agy holds no conversation at all.
fn has_turns(agent: &Agent) -> bool {
    match agent.kind {
        "claude" => agent
            .transcript
            .as_ref()
            .is_some_and(|t| fs::metadata(t).is_ok_and(|m| m.len() > 0)),
        "agy" => agent.conversation.is_some(),
        _ => true,
    }
}

fn resume(card_id: &str) -> Value {
    let refuse = |why: &str| json!({ "resumed": false, "card": card_id, "why": why });
    let doc = Doc::load();
    let Some(card) = doc.cards.iter().find(|c| s(c, "id") == card_id) else {
        return refuse("no such card");
    };
    let panes = RealHost.panes();
    let Some(pane) = panes.iter().find(|p| p.id == s(card, "pane") && p.server == s(card, "server")) else {
        return refuse("the card is not on a pane of this tmux (not restored, or its pane closed)");
    };
    let Some(agent) = card.get("agent") else { return refuse("no agent was running in it") };
    let kind = agent.get("kind").and_then(Value::as_str).unwrap_or("");
    let Some(conversation) = agent.get("conversation").and_then(Value::as_str) else {
        return refuse("its conversation is not known");
    };
    if let Some(now) = discover(&RealHost, Some(&pane.id)).into_iter().next() {
        if now.conversation.as_deref() == Some(conversation) {
            return json!({ "resumed": true, "card": card_id, "pane": pane.id, "already": true });
        }
        if has_turns(&now) {
            return refuse("the agent in the pane has had a turn since; it is not replaced");
        }
    }
    let Some(cmd) = resume_command(kind, conversation, s(card, "command_line")) else {
        return refuse("not an agent that can be resumed");
    };
    let shell = default_shell();
    // A login, interactive shell runs it, so the person's PATH and setup
    // are there, and stays when it ends, as the pane's shell did before.
    let line = format!("{shell} -lic '{cmd}; exec {shell} -l'");
    match tmux::run(&["respawn-pane", "-k", "-t", &pane.id, "-c", &pane.path, &line]) {
        Some(_) => json!({ "resumed": true, "card": card_id, "pane": pane.id, "command": cmd }),
        None => refuse("tmux refused to restart the pane"),
    }
}

fn is_window_id(s: &str) -> bool {
    s.strip_prefix('@').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn is_session_id(s: &str) -> bool {
    s.strip_prefix('$').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

// ------------------------------------------------------------- the order

/// Writes a client's order of windows onto the cards: each card on a pane
/// of `windows[i]` gets `rail_order` i, every other card of this server
/// loses it. A window's panes all carry its number. Cards follow their
/// panes through a restart, so the order comes back with the windows.
pub fn set_order(doc: &mut Doc, panes: &[Pane], windows: &[String]) -> bool {
    let Some(server) = panes.first().map(|p| p.server.clone()) else { return false };
    let mut changed = false;
    // A pane the watch has not carded yet — a window made a moment before
    // it was dragged — gets a card with its place alone; the watch's next
    // look fills in the rest, as it does for any card.
    for pane in panes.iter().filter(|p| windows.contains(&p.window_id)) {
        if !doc.cards.iter().any(|c| s(c, "server") == server && s(c, "pane") == pane.id) {
            let mut card = Map::new();
            card.insert("id".into(), json!(crate::projects::new_id()));
            fill_place(&mut card, pane);
            doc.cards.push(card);
            changed = true;
        }
    }
    for card in doc.cards.iter_mut().filter(|c| s(c, "server") == server) {
        let window = panes.iter().find(|p| p.id == s(card, "pane")).map(|p| p.window_id.as_str());
        let at = window.and_then(|w| windows.iter().position(|x| x == w));
        let want = at.map(|i| json!(i));
        if card.get("rail_order") != want.as_ref() {
            set_or_remove(card, "rail_order", want);
            changed = true;
        }
    }
    changed
}

/// The windows of this server in the order the cards hold, for a client to
/// start from: each window at the lowest number its panes' cards carry.
pub fn order_of(doc: &Doc, panes: &[Pane]) -> Vec<String> {
    let Some(server) = panes.first().map(|p| p.server.as_str()) else { return Vec::new() };
    let mut at: Vec<(u64, String)> = Vec::new();
    for card in doc.cards.iter().filter(|c| s(c, "server") == server) {
        let (Some(n), Some(pane)) = (n(card, "rail_order"), panes.iter().find(|p| p.id == s(card, "pane"))) else { continue };
        match at.iter_mut().find(|(_, w)| *w == pane.window_id) {
            Some(entry) => entry.0 = entry.0.min(n),
            None => at.push((n, pane.window_id.clone())),
        }
    }
    at.sort();
    at.into_iter().map(|(_, w)| w).collect()
}

fn order(windows: &[String]) -> Value {
    let refuse = |why: &str| json!({ "ordered": false, "why": why });
    let Ok(Some(_lock)) = Lock::acquire(&lock_path(), Duration::from_secs(2)) else {
        return refuse("the cards are busy");
    };
    let panes = RealHost.panes();
    let mut doc = Doc::load();
    if set_order(&mut doc, &panes, windows) && doc.save().is_err() {
        return refuse("the cards could not be written");
    }
    json!({ "ordered": true, "windows": windows.len() })
}

// ---------------------------------------------------------------- reopen

/// A card no pane of this tmux holds — closed before the restart, or not
/// brought back by resurrect — opened again: a new window in `session`, in
/// the card's folder, its tags, title and Files pin put back, and its
/// conversation resumed when it had one. The card moves to the new pane.
fn reopen(card_id: &str, session: &str) -> Value {
    let refuse = |why: &str| json!({ "reopened": false, "card": card_id, "why": why });
    let Ok(Some(_lock)) = Lock::acquire(&lock_path(), Duration::from_secs(2)) else {
        return refuse("the cards are busy");
    };
    let mut doc = Doc::load();
    let panes = RealHost.panes();
    let server = panes.first().map(|p| p.server.clone()).unwrap_or_default();
    let Some(i) = doc.cards.iter().position(|c| s(c, "id") == card_id) else {
        return refuse("no such card");
    };
    let card = doc.cards[i].clone();
    if s(&card, "server") == server && panes.iter().any(|p| p.id == s(&card, "pane")) {
        return refuse("the card is on a pane of this tmux already");
    }
    let path = s(&card, "path").to_owned();
    if !Path::new(&path).is_dir() {
        return refuse("its folder is not there any more");
    }
    let agent = card.get("agent");
    let kind = agent.and_then(|a| a.get("kind")).and_then(Value::as_str).unwrap_or("");
    let conversation = agent.and_then(|a| a.get("conversation")).and_then(Value::as_str);
    let cmd = conversation.and_then(|c| resume_command(kind, c, s(&card, "command_line")));
    // `session:` — a session id alone would be read as a window there.
    let target = format!("{session}:");
    let mut args = vec!["new-window", "-P", "-F", "#{window_id}\t#{pane_id}", "-t", &target, "-c", &path];
    // A login, interactive shell, as `resume` uses, that stays when the
    // agent ends.
    let line = cmd.as_ref().map(|cmd| {
        let shell = default_shell();
        format!("{shell} -lic '{cmd}; exec {shell} -l'")
    });
    if let Some(line) = &line {
        args.push(line);
    }
    let Some(out) = tmux::run(&args) else { return refuse("tmux refused to make the window") };
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let mut ids = text.trim().split('\t');
    let (Some(window), Some(pane_id)) = (ids.next().map(str::to_owned), ids.next().map(str::to_owned)) else {
        return refuse("tmux did not say which window it made");
    };
    let fresh = RealHost.panes();
    if let Some(pane) = fresh.iter().find(|p| p.id == pane_id) {
        put_back(&card, pane);
    }
    let card = &mut doc.cards[i];
    card.insert("server".into(), json!(server));
    card.insert("pane".into(), json!(pane_id));
    card.insert("window".into(), json!(window));
    card.remove("orphaned");
    card.remove("orphan_reason");
    card.remove("rail_order");
    if let Some(Value::Object(a)) = card.get_mut("agent") {
        a.insert("pid".into(), Value::Null);
    }
    if cmd.is_some() {
        card.insert("resume_pending".into(), json!(true));
    } else {
        card.remove("resume_pending");
    }
    card.insert("updated".into(), json!(agents::now()));
    if doc.save().is_err() {
        return refuse("the window is open, but the cards could not be written");
    }
    let rev = agents::now().to_string();
    let _ = write_atomic(&paths::state_dir().join("names.changed"), rev.as_bytes());
    json!({ "reopened": true, "card": card_id, "window": window, "pane": pane_id, "command": cmd })
}

fn default_shell() -> String {
    tmux::lines(&["show-options", "-gqv", "default-shell"])
        .into_iter()
        .next()
        .filter(|sh| sh.starts_with('/') && sh.chars().all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c)))
        .unwrap_or_else(|| "/bin/sh".into())
}

// ------------------------------------------------------------------- cli

/// One look, as `agents --watch` takes it, for a client or a test that has
/// no watch running: restores if due, else records, and takes the newest
/// save's snapshot if it has none.
fn record() -> Value {
    let mut r = Recorder::default();
    let panes = RealHost.panes();
    let agents = discover(&RealHost, None);
    r.observe(&panes, &agents);
    let folder = r.folder();
    if let Ok(Some(_lock)) = Lock::acquire(&lock_path(), Duration::from_secs(2)) {
        let mut doc = Doc::load();
        let fresh = RealHost.panes();
        if fresh.first().is_some_and(|p| !needs_restore(&doc, p)) {
            let agents = discover(&RealHost, None);
            let had = doc.clone();
            merge(&mut doc, &fresh, &agents, agents::now());
            snapshot_newest(&mut doc, &folder, &fresh, &agents, true);
            if doc != had {
                let _ = doc.save();
            }
        }
    }
    status()
}

fn status() -> Value {
    let doc = Doc::load();
    let panes = RealHost.panes();
    let server = panes.first().map(|p| p.server.clone()).unwrap_or_default();
    let cards: Vec<Value> = doc
        .cards
        .iter()
        .map(|c| {
            let mut v = Value::Object(c.clone());
            let here = s(c, "server") == server && panes.iter().any(|p| p.id == s(c, "pane"));
            v["here"] = json!(here);
            v
        })
        .collect();
    json!({
        "server": server,
        "order": order_of(&doc, &panes),
        "restored": doc.restored(),
        "last_restore": doc.root.get("last_restore"),
        "cards": cards,
    })
}

/// What `agents --watch` sends besides its agents: the `cards` line and the
/// `tags` line (the tag list), each when it changed. A file is read again
/// only when its modification time moved, or for the cards when the panes
/// did (a window opened or closed changes which rows there are).
#[derive(Default)]
pub struct Feed {
    cards_seen: Option<(Option<std::time::SystemTime>, String)>,
    config_seen: Option<Option<std::time::SystemTime>>,
    last_cards: Option<String>,
    last_tags: Option<String>,
}

fn mtime(path: &Path) -> Option<std::time::SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

impl Feed {
    pub fn lines(&mut self, panes: &[Pane]) -> Vec<Value> {
        let mut out = Vec::new();
        let places: String = panes.iter().map(|p| format!("{}{} ", p.id, p.window_id)).collect();
        let seen = (mtime(&cards_path()), places);
        if self.cards_seen.as_ref() != Some(&seen) {
            self.cards_seen = Some(seen);
            let line = cards_line(&Doc::load(), panes);
            let text = line.to_string();
            if self.last_cards.as_deref() != Some(text.as_str()) {
                self.last_cards = Some(text);
                out.push(line);
            }
        }
        let seen = mtime(&crate::config::file());
        if self.config_seen != Some(seen) {
            self.config_seen = Some(seen);
            if let Ok(text) = crate::config::read() {
                let mut line = crate::tags::list_json(&text);
                line["t"] = json!("tags");
                let text = line.to_string();
                if self.last_tags.as_deref() != Some(text.as_str()) {
                    self.last_tags = Some(text);
                    out.push(line);
                }
            }
        }
        out
    }
}

/// `attache-host cards`: the `cards` line once.
pub fn run_cards() -> i32 {
    let panes = RealHost.panes();
    println!("{}", cards_line(&Doc::load(), &panes));
    0
}

/// `restore` — the cards and the last restore.
/// `restore record` — one look (`agents --watch` does this by itself).
/// `restore resume <card>` — the card's conversation, in its pane.
pub fn run(args: &[String]) -> i32 {
    let out = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => status(),
        ["record"] => record(),
        ["order", ref windows @ ..] if windows.iter().all(|w| is_window_id(w)) => {
            let windows: Vec<String> = windows.iter().map(|w| w.to_string()).collect();
            order(&windows)
        }
        ["reopen", card, "--session", session] if safe_id(card) && is_session_id(session) => {
            let v = reopen(card, session);
            let ok = v["reopened"] == json!(true);
            println!("{v}");
            return if ok { 0 } else { 1 };
        }
        ["resume", card] if safe_id(card) => {
            let v = resume(card);
            let ok = v["resumed"] == json!(true);
            println!("{v}");
            return if ok { 0 } else { 1 };
        }
        _ => {
            eprintln!("Usage: attache-host restore [record | resume <card> | order <@window>... | reopen <card> --session <$session>]");
            return 2;
        }
    };
    println!("{out}");
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_order_goes_on_the_cards_and_comes_back_as_windows() {
        // Window 1 has two panes; window 3 has none in the order yet.
        let panes = vec![
            pane("%1", "Dev", 1, 1, "/a", "zsh"),
            pane("%2", "Dev", 1, 2, "/a", "zsh"),
            pane("%3", "Daily", 2, 1, "/b", "zsh"),
            pane("%4", "Daily", 3, 1, "/c", "zsh"),
            pane("%5", "Daily", 4, 1, "/e", "zsh"),
        ];
        let card = |id: &str, server: &str, pane: &str| {
            let mut m = Map::new();
            m.insert("id".into(), json!(id));
            m.insert("server".into(), json!(server));
            m.insert("pane".into(), json!(pane));
            m
        };
        let mut doc = Doc {
            root: Map::new(),
            cards: vec![card("a", "100-1", "%1"), card("b", "100-1", "%2"), card("c", "100-1", "%3"), card("d", "100-1", "%4"), card("old", "50-1", "%1")],
        };
        assert!(set_order(&mut doc, &panes, &["@2".into(), "@1".into()]));
        assert_eq!(doc.cards[0].get("rail_order"), Some(&json!(1)));
        assert_eq!(doc.cards[1].get("rail_order"), Some(&json!(1)));
        assert_eq!(doc.cards[2].get("rail_order"), Some(&json!(0)));
        assert_eq!(doc.cards[3].get("rail_order"), None);
        // A card of an earlier server is not this server's to order.
        assert_eq!(doc.cards[4].get("rail_order"), None);
        assert_eq!(order_of(&doc, &panes), vec!["@2".to_string(), "@1".to_string()]);
        // A pane with no card yet gets one, with its place and its number.
        assert!(set_order(&mut doc, &panes, &["@2".into(), "@1".into(), "@4".into()]));
        let new = doc.cards.iter().find(|c| s(c, "pane") == "%5").expect("a card for %5");
        assert_eq!((s(new, "server"), new.get("rail_order")), ("100-1", Some(&json!(2))));
        assert_eq!(order_of(&doc, &panes), vec!["@2".to_string(), "@1".to_string(), "@4".to_string()]);
        // The same order again changes nothing; a shorter one takes the
        // number off the windows it leaves out.
        assert!(!set_order(&mut doc, &panes, &["@2".into(), "@1".into(), "@4".into()]));
        assert!(set_order(&mut doc, &panes, &["@1".into()]));
        assert_eq!(doc.cards[2].get("rail_order"), None);
        assert_eq!(order_of(&doc, &panes), vec!["@1".to_string()]);
    }

    fn pane(id: &str, session: &str, w: u64, p: u64, path: &str, cmd: &str) -> Pane {
        Pane {
            id: id.into(),
            pid: 1,
            session_name: session.into(),
            window_id: format!("@{w}"),
            window_index: w.to_string(),
            window_name: "w".into(),
            command: cmd.into(),
            path: path.into(),
            tty: String::new(),
            renamed: false,
            pane_index: p.to_string(),
            server: "100-1".into(),
            socket: String::new(),
            tags: String::new(),
            title: String::new(),
            ..Default::default()
        }
    }

    fn line(session: &str, w: u64, p: u64, path: &str, cmd: &str) -> SaveLine {
        SaveLine { session: session.into(), window_index: w, pane_index: p, path: path.into(), command: cmd.into(), full: cmd.into() }
    }

    #[test]
    fn a_save_line_is_read_from_both_ends_and_its_space_unescaped() {
        let text = "pane\tDev\t3\t1\t:*\t1\ta\ttitle\twith tab\t:/Users/x/My\\ Code\t1\t2.1.337\t:claude --dangerously-skip-permissions\n\
                    window\tDev\t3\t:name\t1\t:*\tlayout\t:\n\
                    pane\tDev\t4\t0\t:-\t1\tagy\t:/w\t0\tagy\t:\n";
        let lines = parse_save(text);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], SaveLine {
            session: "Dev".into(), window_index: 3, pane_index: 1, path: "/Users/x/My Code".into(),
            command: "2.1.337".into(), full: "claude --dangerously-skip-permissions".into(),
        });
        assert_eq!(lines[1].full, "");
    }

    #[test]
    fn the_rebuild_used_the_last_save_before_the_server_started() {
        let saves = vec![("a".to_string(), 10), ("b".to_string(), 20), ("c".to_string(), 40)];
        assert_eq!(save_before(&saves, 30).unwrap().0, "b");
        assert_eq!(save_before(&saves, 20).unwrap().0, "a");
        assert!(save_before(&saves, 5).is_none());
        // A stamp is the local time resurrect's `date` wrote.
        let t = stamp_time("20261208T101202").unwrap();
        assert_eq!(stamp_time("20261208T101203").unwrap(), t + 1);
        assert!(stamp_time("20261208-101202").is_none());
        assert!(stamp_time("2026120xT101202").is_none());
    }

    #[test]
    fn line_k_is_the_kth_pane_made_whatever_moved_since() {
        let lines = vec![line("Dev", 1, 1, "/a", "zsh"), line("Dev", 2, 1, "/b", "zsh"), line("Dev", 3, 1, "/c", "agy")];
        // %1 made from line 1; the window of line 2 closed; line 3's moved to index 2.
        let panes = vec![pane("%1", "Dev", 1, 1, "/a", "zsh"), pane("%3", "Dev", 2, 1, "/c", "agy")];
        assert_eq!(find_base(&lines, &panes), Some(1));
        // Something made two panes before the rebuild.
        let shifted = vec![pane("%0", "x", 0, 0, "/", "zsh"), pane("%3", "Dev", 1, 1, "/a", "zsh"), pane("%4", "Dev", 2, 1, "/b", "zsh"), pane("%5", "Dev", 3, 1, "/c", "agy")];
        assert_eq!(find_base(&lines, &shifted), Some(3));
        assert_eq!(find_base(&lines, &[pane("%9", "Other", 1, 1, "/z", "zsh")]), None);
    }

    fn old_card(id: &str, w: u64, path: &str, cmd: &str) -> Map<String, Value> {
        let v = json!({ "id": id, "server": "50-9", "socket": "", "pane": format!("%{}", 40 + w), "session": "Dev",
                         "window_index": w, "pane_index": 1, "path": path, "command": cmd });
        v.as_object().unwrap().clone()
    }

    #[test]
    fn cards_pair_by_snapshot_or_place_and_never_by_guess() {
        let doc = Doc { root: Map::new(), cards: vec![
            old_card("aa", 1, "/a", "2.1.337"),
            old_card("bb", 2, "/b", "agy"),
            old_card("cc", 3, "/c", "2.1.337"),
            old_card("dd", 4, "/d", "zsh"),
            old_card("ee", 9, "/e", "zsh"),
        ]};
        let lines = vec![
            line("Dev", 1, 1, "/a", "2.1.339"),
            line("Dev", 2, 1, "/b", "agy"),
            line("Dev", 3, 1, "/elsewhere", "2.1.337"),
            line("Dev", 4, 1, "/d", "zsh"),
        ];
        let mut panes = vec![
            pane("%1", "Dev", 1, 1, "/a", "2.1.339"),
            pane("%2", "Dev", 2, 1, "/b", "agy"),
            pane("%3", "Dev", 3, 1, "/elsewhere", "2.1.339"),
        ];
        // Line 4's window was closed after the rebuild.
        let (m, un) = pair(&doc, "100-1", &lines, None, &panes);
        let got: Vec<(&str, &str)> = m.iter().map(|x| (x.card.as_str(), x.pane.as_str())).collect();
        assert_eq!(got, vec![("aa", "%1"), ("bb", "%2")]);
        let un: HashMap<String, String> = un.into_iter().collect();
        assert!(un["cc"].contains("folder"), "{}", un["cc"]);
        assert!(un["dd"].contains("closed"), "{}", un["dd"]);
        assert!(un["ee"].contains("not in the save"), "{}", un["ee"]);

        // With a snapshot, line 3 is card cc whatever its place said.
        let snap = json!({ "lines": [{ "line": 3, "card": "cc" }] });
        let (m, _) = pair(&doc, "100-1", &lines, Some(&snap), &panes);
        assert!(m.iter().any(|x| x.card == "cc" && x.pane == "%3"));

        // A pane in another folder than its line is not the line's pane.
        panes[1].path = "/moved".into();
        let (m, _) = pair(&doc, "100-1", &lines, None, &panes);
        assert!(!m.iter().any(|x| x.card == "bb"));
    }

    #[test]
    fn merge_keeps_unknown_keys_and_follows_panes() {
        let mut doc = Doc::parse(r#"{"version":1,"later":{"x":1},"cards":[{"id":"aa","server":"100-1","pane":"%1","future":true,"tags":["t1","t2"],"name":"Mine","files_dir":"/x"}]}"#);
        let p = pane("%1", "Dev", 1, 1, "/a", "zsh");
        assert!(merge(&mut doc, &[p.clone()], &[], 1000));
        let c = &doc.cards[0];
        assert_eq!(c["future"], json!(true));
        // Tags and names are written to the cards, never taken from tmux.
        assert_eq!(c["tags"], json!(["t1", "t2"]));
        assert_eq!(c["name"], json!("Mine"));
        assert!(c.get("files_dir").is_none(), "the Mac app's pin is dropped");
        assert!(doc.to_text().contains("\"later\""));
        // Nothing changed: nothing written.
        assert!(!merge(&mut doc, &[p.clone()], &[], 2000));
        // A pane split off in the same window takes the window's tags.
        let split = pane("%9", "Dev", 1, 2, "/a", "zsh");
        assert!(merge(&mut doc, &[p.clone(), split.clone()], &[], 2500));
        let new = doc.cards.iter().find(|c| s(c, "pane") == "%9").unwrap();
        assert_eq!(new["tags"], json!(["t1", "t2"]));
        assert!(new.get("name").is_none());
        assert_eq!(cards_line(&doc, &[p.clone(), split]), json!({"t":"cards","panes":[
            {"pane":"%1","window":p.window_id,"name":"Mine","tags":["t1","t2"]},
            {"pane":"%9","window":p.window_id,"name":null,"tags":["t1","t2"]}]}));
        // A pane closed while its server lives takes its card with it;
        // another server's card waits for a restore.
        doc.cards.push(old_card("zz", 1, "/a", "zsh"));
        assert!(merge(&mut doc, &[pane("%2", "Dev", 1, 1, "/a", "zsh")], &[], 3000));
        assert!(!doc.cards.iter().any(|c| s(c, "id") == "aa"));
        assert!(doc.cards.iter().any(|c| s(c, "id") == "zz"));
        assert!(needs_restore(&doc, &pane("%2", "Dev", 1, 1, "/a", "zsh")));
    }

    #[test]
    fn a_server_on_another_socket_is_not_one_from_before_a_restart() {
        // The owner's server, tags on its window; then a second server on
        // another socket looks (a test's `-L` server reached with the real
        // HOME did, 2026-12-09, and every tag disappeared: issue #54).
        let mine = Pane { server: "50-9".into(), socket: "/tmp/tmux-501/default".into(), ..pane("%1", "Dev", 1, 0, "/a", "zsh") };
        let mut doc = Doc { root: Map::new(), cards: Vec::new() };
        merge(&mut doc, &[mine.clone()], &[], 1000);
        doc.cards[0].insert("tags".into(), json!(["t1"]));
        let other = Pane { server: "70-3".into(), socket: "/tmp/tmux-501/work".into(), ..pane("%1", "Dev", 1, 0, "/a", "zsh") };
        assert!(!needs_restore(&doc, &other));
        let (m, un) = pair(&doc, "70-3", &[line("Dev", 1, 0, "/a", "zsh")], None, &[other.clone()]);
        assert!(m.is_empty() && un.is_empty());
        merge(&mut doc, &[other], &[], 2000);
        let card = doc.cards.iter().find(|c| s(c, "server") == "50-9").unwrap();
        assert!(card.get("orphaned").is_none());
        assert_eq!(cards_line(&doc, &[mine.clone()])["panes"][0]["tags"], json!(["t1"]));
        // The same socket with a new server is a restart: the card waits.
        let back = Pane { server: "80-4".into(), ..mine };
        assert!(needs_restore(&doc, &back));
    }

    #[test]
    fn a_resume_keeps_plain_flags_and_drops_an_older_resume() {
        assert_eq!(resume_command("claude", "abc-1", "claude --dangerously-skip-permissions").unwrap(),
                   "claude --dangerously-skip-permissions --resume abc-1");
        assert_eq!(resume_command("claude", "abc-1", "/opt/bin/claude --resume old --plugin-dir /x/y").unwrap(),
                   "/opt/bin/claude --plugin-dir /x/y --resume abc-1");
        // Started by hand as a copy: gone back to, not copied again.
        assert_eq!(resume_command("claude", "abc-1", "claude --resume old --fork-session --session-id abc-1 --verbose").unwrap(),
                   "claude --verbose --resume abc-1");
        assert_eq!(resume_command("agy", "c2", "agy --dangerously-skip-permissions --conversation=old").unwrap(),
                   "agy --dangerously-skip-permissions --conversation=c2");
        // A word that would need quoting: back to the bare program.
        assert_eq!(resume_command("claude", "abc", "claude --append 'x; rm -rf ~'").unwrap(), "claude --resume abc");
        assert_eq!(resume_command("claude", "abc", "").unwrap(), "claude --resume abc");
        assert!(resume_command("claude", "a b", "claude").is_none());
        assert!(resume_command("zsh", "abc", "zsh").is_none());
    }
}
