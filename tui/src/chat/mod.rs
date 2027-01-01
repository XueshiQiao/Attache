//! The chat page: an agent's conversation over its window's terminal, the
//! content half's default face for a window with Claude or Antigravity in
//! it, as in the Mac app. The terminal keeps running underneath, so
//! `Ctrl-] t` switches back instantly and shows exactly what this page did.
//!
//! Nothing here is authored by this program. The conversation is the
//! agent's own transcript, followed by attache-host (`follow`); what the
//! agent is doing and what is on its screen come from attache-host too
//! (`agents --watch`, and `agents --watch --pane` for the page in front);
//! and everything the person does reaches the agent through `attache-host
//! input`, which presses a key only after reading the screen again itself.
//! The Mac app's `AgentChatModel` is the reference for every rule here.

pub mod autolink;
pub mod composer;
pub mod images;
pub mod markdown;
pub mod resume_card;
pub mod rows;
pub mod text;
pub mod tile;
pub mod tuner;
pub mod view;

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::agents::{self, AgentRow, Condition, Phase, Screen};
use crate::host::{Request, Stream};
use crate::{App, AppEvent};
use rows::{Pending, Row, Status};

/// How long to wait before starting a stream again: 3 s, doubling to a
/// minute while it keeps ending with nothing said, back to 3 s once it says
/// something. A wait, not a poll: it only runs after a stream ended.
#[derive(Default)]
struct Retry(u64);

impl Retry {
    fn next(&mut self) -> Duration {
        self.0 = if self.0 == 0 { 3 } else { (self.0 * 2).min(60) };
        Duration::from_secs(self.0)
    }
    fn reset(&mut self) {
        self.0 = 0;
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Transcript {
    Loading,
    Live,
    Missing,
}

/// Something to do after a wait, sent back as an event by a sleeping
/// thread. No process is started by the wait itself.
#[derive(Clone, Debug)]
pub enum Later {
    HostAgents,
    Watch { pane: String, generation: u64 },
    Follow { pane: String, generation: u64 },
    Unconfirmed { pane: String, id: u64 },
    /// A terminal on the grid, read once more (`grid.rs`).
    Screen { pane: String },
}

pub enum Owner {
    Host,
    Watch(String),
    Follow(String),
}

/// One agent's conversation and everything a click can do to it.
pub struct Page {
    pub agent: Option<AgentRow>,
    pub screen: Screen,
    pub rows: Vec<Row>,
    /// Indexed as attache-host indexes its rows: a row this program cannot
    /// read keeps its place as None, because `from` counts it. Dropping it
    /// made every later `from` land one row early or late (the Mac app, the
    /// day `narration` was added).
    from_here: Vec<Option<Row>>,
    pub status: Option<Status>,
    /// The running turn's plan as attache-host last sent it (`follow`'s
    /// `plan`, 0.3.26): (title, status), status in the agent's own words.
    pub plan: Vec<(String, String)>,
    pub transcript: Transcript,
    /// Reading began part-way into the file; older turns are not shown.
    pub earlier: bool,
    pub loading_earlier: bool,
    pub pending: Vec<Pending>,
    pub notice: Option<String>,

    watch: Option<Stream>,
    follow: Option<Stream>,
    watch_generation: u64,
    follow_generation: u64,
    watch_retry: Retry,
    follow_retry: Retry,
    followed: Option<(String, String)>,
    /// Files the followed conversation went on from (`switched`): the agent
    /// list can still name one for a moment afterwards, and that is not
    /// another conversation to go back to.
    continued_from: HashSet<String>,
    history_start: Option<i64>,
    before: Option<i64>,
    fresh: bool,
    next_pending: u64,

    /// What the page itself holds, as the Mac page does: which folds and
    /// long rows are open, where it is scrolled to, the draft.
    pub open: HashSet<String>,
    /// Lines up from the bottom; 0 follows new rows as they come.
    pub scroll: usize,
    pub last_height: usize,
    /// On a tile of the grid (`tile.rs`): how far it is scrolled, and what
    /// that counts from — the question shown, and whether from the answer's
    /// end.
    pub tile_scroll: usize,
    pub tile_of: (String, bool),
    pub composer: composer::Composer,
    /// A risky answer pressed once, waiting for its second press.
    pub armed: Option<(String, u32)>,
    /// Esc pressed once on an idle page with a draft: a second Esc, with
    /// no other key between, clears the draft. Nothing is sent either time.
    pub esc_armed: bool,
    pub cache: view::Cache,
    /// The same for the page's tile or card (`tile.rs`).
    pub brief: view::Cache,
    /// The last frame's conversation lines, which message each came from
    /// and those messages' text, and where they were drawn: (top, left,
    /// first line shown, rows).
    pub rendered: Vec<text::Line>,
    pub origins: Vec<Option<usize>>,
    pub sources: Vec<String>,
    /// What Fork From Here means on each of those messages.
    pub fork_cuts: Vec<Option<Result<rows::ForkCut, &'static str>>>,
    pub view: Option<(u16, u16, usize, u16)>,
    /// The first line of each of the person's own messages in `rendered`,
    /// top to bottom, for Alt+Up and Alt+Down.
    pub prompts: Vec<usize>,
    /// The line Alt+Up or Alt+Down last put at the top: while the view
    /// still starts there, that message is drawn picked out, with its
    /// place among the person's messages.
    pub jumped: Option<usize>,
    /// A selection in the conversation, as (line, column) of where it began
    /// and where it is now; lines count from the conversation's top, so it
    /// stays on its text as the page scrolls.
    pub selection: Option<((usize, u16), (usize, u16))>,
    pub selecting: bool,
    /// The last press: when, where, and how many in a row (double and
    /// triple clicks).
    pub last_press: Option<(std::time::Instant, (usize, u16), u8)>,
    /// Where the last frame drew the draft's text — the box inside its
    /// border — and which of the draft's rows is the box's first, so a
    /// click there can put the cursor where it landed.
    pub composer_area: Option<(ratatui::layout::Rect, usize)>,
    /// A press in the draft is being dragged to select.
    pub composer_selecting: bool,
    /// The last press in the draft: when, at which character, and how many
    /// in a row (a double click takes the word, a triple the line).
    pub composer_press: Option<(std::time::Instant, usize, u8)>,
    /// The card that switches the model and effort, while it is open; and
    /// the last switch the agent confirmed, until its status says so itself.
    pub tuner: Option<tuner::Tuner>,
    /// The card that goes back to an earlier conversation, while it is open;
    /// never with the other one.
    pub resume_card: Option<resume_card::ResumeCard>,
    pub picked: Option<tuner::Picked>,
}

impl Page {
    fn new(pane: String, agent: Option<AgentRow>) -> Page {
        let _ = pane;
        Page {
            agent,
            screen: Screen::default(),
            rows: Vec::new(),
            from_here: Vec::new(),
            status: None,
            plan: Vec::new(),
            transcript: Transcript::Loading,
            earlier: false,
            loading_earlier: false,
            pending: Vec::new(),
            notice: None,
            watch: None,
            follow: None,
            watch_generation: 0,
            follow_generation: 0,
            watch_retry: Retry::default(),
            follow_retry: Retry::default(),
            followed: None,
            continued_from: HashSet::new(),
            history_start: None,
            before: None,
            fresh: true,
            next_pending: 1,
            open: HashSet::new(),
            scroll: 0,
            last_height: 0,
            tile_scroll: 0,
            tile_of: Default::default(),
            composer: composer::Composer::default(),
            armed: None,
            esc_armed: false,
            cache: view::Cache::default(),
            brief: view::Cache::default(),
            rendered: Vec::new(),
            origins: Vec::new(),
            sources: Vec::new(),
            fork_cuts: Vec::new(),
            view: None,
            jumped: None,
            prompts: Vec::new(),
            selection: None,
            selecting: false,
            last_press: None,
            composer_area: None,
            composer_selecting: false,
            composer_press: None,
            tuner: None,
            resume_card: None,
            picked: None,
        }
    }

    pub fn phase(&self) -> Option<Phase> {
        self.agent.as_ref().map(|a| a.phase)
    }

    /// The docks follow the agent's phase: a menu is never one while a turn
    /// runs, when a screen can be read halfway, and a panel is offered only
    /// while the agent neither waits nor works. A menu does not need Claude
    /// to say it waits: what it asks outside a turn ("Resume this
    /// conversation?") is one too, and read as a menu it was not a panel
    /// either, so a page with an idle agent showed nothing of it. The key is
    /// pressed only on the very menu shown (`approval:<fp>`).
    pub fn approval(&self) -> Option<&agents::Approval> {
        self.screen.approval.as_ref().filter(|_| !matches!(self.phase(), Some(Phase::Working) | None))
    }
    /// Whether the person has something to answer before anything is sent.
    pub fn is_asking(&self) -> bool {
        self.phase() == Some(Phase::NeedsYou) || self.approval().is_some()
    }
    pub fn question(&self) -> Option<&agents::Question> {
        (self.phase() == Some(Phase::NeedsYou)).then_some(self.screen.question.as_ref()).flatten()
    }
    pub fn activity(&self) -> Option<&(String, Option<String>)> {
        (self.phase() == Some(Phase::Working)).then_some(self.screen.activity.as_ref()).flatten()
    }
    /// agy draws its plan under its spinner only while the turn runs.
    pub fn working_plan(&self) -> &[(String, String)] {
        if self.phase() == Some(Phase::Working) { &self.plan } else { &[] }
    }
    /// Esc stops a turn on Claude only: attache-host presses no key on any
    /// other agent (`not_claude`), and agy has had a working line since
    /// 0.3.26, which must not turn Esc into a stop that is always refused.
    pub fn can_stop(&self) -> bool {
        self.activity().is_some() && self.agent.as_ref().is_some_and(|a| a.kind == "claude")
    }
    pub fn panel(&self) -> Option<&Vec<String>> {
        // A switch goes through Claude's own picker, which is on its screen
        // for that moment: attache-host's to answer, nothing for the person.
        // So is what it draws while it opens another conversation.
        let is_resuming = self.resume_card.as_ref().is_some_and(|resume_card| resume_card.is_resuming());
        if is_resuming || self.tuner.as_ref().is_some_and(|t| t.switching()) {
            return None;
        }
        match self.phase() {
            Some(Phase::NeedsYou | Phase::Working) | None => None,
            _ => self.screen.panel.as_ref(),
        }
    }

    pub fn can_type(&self) -> bool {
        self.agent.is_some() && !self.is_asking() && self.panel().is_none()
    }

    /// Claude's suggested next message, while the composer is empty and a
    /// message could be sent: what Tab or → puts in the composer.
    pub fn suggestion(&self) -> Option<&str> {
        self.screen.suggestion.as_deref().filter(|_| self.composer.text.is_empty() && self.can_type())
    }

    /// A key or a message did not go through. A message's words go back into
    /// the composer: they were cleared as it was sent, and a long one typed
    /// once must not have to be typed again (the owner, 2026-12-29). Not
    /// `sure`, nothing answered: it may have been sent, so it also stays in
    /// the conversation as not confirmed.
    fn not_sent(&mut self, pending: Option<u64>, why: String, sure: bool) {
        self.notice = Some(why);
        let Some(at) = self.pending.iter().position(|p| Some(p.id) == pending) else { return };
        self.composer.put_back(&self.pending[at].text);
        if sure {
            self.pending.remove(at);
        } else {
            self.pending[at].unconfirmed = true;
            self.pending[at].put_back = true;
        }
    }

    fn publish(&mut self) {
        self.rows = self.from_here.iter().flatten().cloned().collect();
        self.transcript = Transcript::Live;
        self.earlier = self.history_start.unwrap_or(0) > 0;
        // One nobody answered for did arrive: its text, put back in the
        // composer in case it had not, goes unless it was changed since.
        if self.pending.iter().any(|p| p.put_back && p.confirmed_by(&self.rows) && self.composer.text.trim() == p.text) {
            self.composer.clear();
        }
        // A sent message is confirmed once the agent has written it down.
        self.pending = rows::unconfirmed(&self.pending, &self.rows);
    }
}

pub fn is_followable(path: &str) -> bool {
    path.starts_with('/') && path.ends_with(".jsonl") && path.len() <= 4096 && !path.chars().any(|c| c.is_control())
}

/// One host's agents, the pages of its panes and the guard's values there.
/// Kept per host because every id in it is that host's: `%3` here and `%3`
/// on another machine are two panes.
#[derive(Default)]
pub struct HostChat {
    pub agents: Vec<AgentRow>,
    /// The host's `agents --watch`.
    watch: Option<Stream>,
    host_retry: Retry,
    pub pages: HashMap<String, Page>,
    /// Words waiting for the page of a pane just made (`give_draft`).
    first_drafts: HashMap<String, String>,
    /// Panes whose waiting words have been asked for, until attache-host
    /// says none wait there.
    words_asked: HashSet<String>,
    /// Most recently shown last; the oldest go beyond `KEEP`.
    recent: Vec<String>,
    /// Windows switched to their terminal: this program's own, like the
    /// Mac app's `terminalWindows` — tmux has no opinion about it.
    pub terminal: HashSet<String>,
    /// Panes of a window split into panes that show their terminal while
    /// the window shows chat pages (`tiles`): this program's own, like
    /// `terminal`.
    pub terminal_panes: HashSet<String>,
    /// The values behind the guard's placeholders, in memory only — never
    /// a file or a log: the vault on the host is the one place a value is
    /// kept.
    pub values: HashMap<String, String>,
    asked: HashMap<String, Instant>,
    /// The streams this host's pages and watch read, by id.
    pub streams: HashMap<u64, Owner>,
    seen: HashSet<(String, i64)>,
    /// This host's page in front, whose pane is watched: None on every host
    /// not in front. Kept per host, never once for the whole program —
    /// `sync_chat` runs for each host in turn, and one shared value was set
    /// to the front host's pane and back to None by the next host on every
    /// frame, so each frame killed one `agents --watch --pane` and started
    /// another, whose first line asked for the next frame (2026-12-06: a
    /// second host was enough; ~8192 children in minutes). Several when
    /// the window in front is split into panes and shows a page over each
    /// agent's pane (`tiles`).
    pub shown: Vec<String>,
}

/// What is on the screen, whichever host it came from.
#[derive(Default)]
pub struct Chat {
    next_stream: u64,
    /// Where each clickable thing was drawn in the last frame.
    pub hits: Vec<(ratatui::layout::Rect, text::Target)>,
    /// What a click would act on where the pointer is now: drawn on a
    /// lighter ground, so a click target answers before it is clicked
    /// (the owner, 2026-12-11: "only after a click does anything react").
    pub hover: Option<text::Target>,
    /// Placeholders the last frame drew without a value.
    pub wanted: Vec<String>,
    pub images: images::Images,
    /// Pictures the last frame asked for, and where it placed the visible
    /// ones (kitty and iTerm2; half-blocks are drawn into the frame).
    pub want_images: Vec<(String, images::Source)>,
    pub placements: Vec<images::Placement>,
    /// The last frame drew a turn's running clock, which moves each
    /// second; and whether a one-second wake is already on its way.
    pub tick: bool,
    pub tick_armed: bool,
    /// The last frame drew something mid-movement (the model card's bars),
    /// and whether the wake for the next step is on its way.
    pub moving: bool,
    pub moving_armed: bool,
}

/// Pages kept following their conversation while not in front: switching
/// back to one of them is instant.
const KEEP: usize = 6;

/// The smallest pane a page is drawn over; a narrower one shows its
/// terminal, which tmux has drawn there anyway.
const TILE_MIN_WIDTH: u16 = 30;
const TILE_MIN_HEIGHT: u16 = 8;

/// A pane of the window in front, where it is in the content half, and
/// whether a page is drawn over it.
#[derive(Clone, Debug)]
pub struct Tile {
    pub pane: String,
    pub rect: ratatui::layout::Rect,
    pub chat: bool,
}

impl App {
    fn stream(&mut self, args: Vec<String>, owner: Owner) -> Option<Stream> {
        let cli = self.h.cli.clone()?;
        self.chat.next_stream += 1;
        let id = self.chat.next_stream;
        let stream = cli.stream(&args, id, self.events.clone())?;
        self.h.chat.streams.insert(id, owner);
        Some(stream)
    }

    pub fn later(&self, after: Duration, what: Later) {
        let events = self.events.clone();
        let host = self.h.name.clone();
        std::thread::spawn(move || {
            std::thread::sleep(after);
            let _ = events.send(AppEvent::Later(host, what));
        });
    }

    /// One `agents --watch` for the host, for as long as this program runs:
    /// attache-host reads the host when the kernel says something changed
    /// and sends the list only when it did.
    pub fn start_agents(&mut self) {
        self.h.chat.watch = self.stream(vec!["agents".into(), "--watch".into()], Owner::Host);
    }

    pub fn on_later(&mut self, what: Later) {
        match what {
            Later::Screen { pane } => self.capture_again(&pane),
            Later::HostAgents => {
                if self.h.chat.watch.is_none() {
                    self.start_agents();
                }
            }
            Later::Watch { pane, generation } => {
                let wanted = self.h.chat.shown.contains(&pane);
                if let Some(page) = self.h.chat.pages.get(&pane) {
                    if page.watch_generation == generation && page.watch.is_none() && wanted {
                        self.start_watch(&pane);
                    }
                }
            }
            Later::Follow { pane, generation } => {
                let Some(page) = self.h.chat.pages.get_mut(&pane) else { return };
                if page.follow_generation != generation || page.follow.is_some() {
                    return;
                }
                if page.rows.is_empty() {
                    page.transcript = Transcript::Missing;
                }
                if let Some((path, kind)) = page.followed.clone() {
                    self.start_follow(&pane, &path, &kind);
                }
            }
            Later::Unconfirmed { pane, id } => {
                if let Some(p) = self.h.chat.pages.get_mut(&pane).and_then(|page| page.pending.iter_mut().find(|p| p.id == id)) {
                    p.unconfirmed = true;
                }
            }
        }
    }

    pub fn on_stream(&mut self, id: u64, line: Option<String>) {
        let Some(owner) = self.h.chat.streams.get(&id) else { return };
        let owner = match owner {
            Owner::Host => Owner::Host,
            Owner::Watch(p) => Owner::Watch(p.clone()),
            Owner::Follow(p) => Owner::Follow(p.clone()),
        };
        match (owner, line) {
            (Owner::Host, Some(line)) => {
                if self.h.chat.watch.as_ref().map(|s| s.id) != Some(id) {
                    return;
                }
                let Some(o) = agents::object(&line) else { return };
                match o.get("t").and_then(|t| t.as_str()) {
                    Some("agents") => {
                        self.h.chat.host_retry.reset();
                        self.h.chat.agents = agents::parse_agents(&o);
                    }
                    // Each window's tags and each pane's name, whenever the
                    // cards change (issue #51); also when a restore, resume
                    // or reopen moved them, so the menus read them again.
                    Some("cards") => {
                        let cards = crate::model::Cards::parse(&o);
                        if cards != self.h.cards {
                            self.h.cards = cards;
                            self.h.cards.apply_windows(&mut self.h.windows);
                            self.h.cards.apply_titles(&mut self.h.pane_titles);
                            self.h.refresh_wanted = true;
                        }
                        self.reload_restore();
                    }
                    Some("tags") => {
                        if let Some(tags) = crate::host::parse_tags(&[line.clone()]) {
                            self.h.tag_filter.keep_known(&tags);
                            self.h.tags = tags;
                        }
                    }
                    _ => {}
                }
            }
            (Owner::Host, None) => {
                self.h.chat.streams.remove(&id);
                if self.h.chat.watch.as_ref().map(|s| s.id) == Some(id) {
                    self.h.chat.watch = None;
                    let wait = self.h.chat.host_retry.next();
                    self.later(wait, Later::HostAgents);
                }
            }
            (Owner::Watch(pane), Some(line)) => self.on_watch(&pane, id, &line),
            (Owner::Watch(pane), None) => {
                self.h.chat.streams.remove(&id);
                let Some(page) = self.h.chat.pages.get_mut(&pane) else { return };
                if page.watch.as_ref().map(|s| s.id) != Some(id) {
                    return;
                }
                page.watch = None;
                let (wait, generation) = (page.watch_retry.next(), page.watch_generation);
                self.later(wait, Later::Watch { pane, generation });
            }
            (Owner::Follow(pane), Some(line)) => self.on_follow(&pane, id, &line),
            (Owner::Follow(pane), None) => {
                self.h.chat.streams.remove(&id);
                let Some(page) = self.h.chat.pages.get_mut(&pane) else { return };
                if page.follow.as_ref().map(|s| s.id) != Some(id) {
                    return;
                }
                page.follow = None;
                let (wait, generation) = (page.follow_retry.next(), page.follow_generation);
                self.later(wait, Later::Follow { pane, generation });
            }
        }
    }

    /// The pane whose chat is in front: the current window's agent, when
    /// attache-host reads a conversation for it and the window was not
    /// switched to its terminal.
    pub fn chat_pane(&self) -> Option<String> {
        // The rail alone shows no page, so it follows no conversation.
        if self.split == crate::Split::Rail {
            return None;
        }
        // On the grid, the page of the tile with the keyboard.
        if self.grid_up() {
            return self.grid_focus().filter(|s| s.page).map(|s| s.pane);
        }
        let window = self.current_window()?;
        if self.h.chat.terminal.contains(&window.id) {
            return None;
        }
        // Split into panes: the keyboard is the active pane's, a page when
        // that pane shows one, tmux's otherwise.
        if let Some(tiles) = self.tiles() {
            return tiles.into_iter().find(|t| t.chat && t.pane == window.pane).map(|t| t.pane);
        }
        self.window_agent(&window.id).filter(|a| a.is_followed()).map(|a| a.pane.clone())
    }

    /// Every page in view: one per agent pane shown as a page when the
    /// window is split into panes, else the one page in front.
    pub fn shown_panes(&self) -> Vec<String> {
        if let Some(spots) = self.grid_spots() {
            return spots.into_iter().filter(|s| s.page).map(|s| s.pane).collect();
        }
        match self.tiles() {
            Some(tiles) => tiles.into_iter().filter(|t| t.chat).map(|t| t.pane).collect(),
            None => self.chat_pane().into_iter().collect(),
        }
    }

    /// The pages kept live, and of those the ones whose screen is watched
    /// too: every one in view, and the grid's while one of its windows is
    /// shown large, so going back to it finds them as they are instead of
    /// starting every one again. A card shows a conversation; of the screen
    /// it needs only what the window asks of the person and what an agent at
    /// work says of itself, so its screen is watched while there is either —
    /// with thirty cards, most of them idle, a process less for each.
    fn live_panes(&self) -> (Vec<String>, Vec<String>) {
        let mut watched = self.shown_panes();
        let (spots, _) = if self.grid_behind() || self.cards_up() { self.grid_layout().unwrap_or_default() } else { Default::default() };
        let says = |pane: &str| self.h.chat.agents.iter().any(|a| a.pane == pane && matches!(a.phase, Phase::NeedsYou | Phase::Working));
        let mut kept = watched.clone();
        for s in spots.into_iter().filter(|s| s.page) {
            // A card can turn to another agent of its window, and the page in
            // the middle has a tab for each: all of them are at hand.
            let others = if self.cards_up() { self.window_agents(&s.window) } else { Vec::new() };
            let others = others.into_iter().filter(|a| a.is_followed()).map(|a| a.pane.clone());
            for pane in std::iter::once(s.pane.clone()).chain(others) {
                if kept.contains(&pane) {
                    continue;
                }
                if self.grid_behind() || says(&pane) {
                    watched.push(pane.clone());
                }
                kept.push(pane);
            }
        }
        (kept, watched)
    }

    /// The window a page's agent is in; the current one when the agent is
    /// gone from the host's list.
    pub fn page_window(&self, pane: &str) -> Option<&crate::model::Window> {
        let theirs = self.h.chat.agents.iter().find(|a| a.pane == pane).and_then(|a| self.window(&a.window));
        theirs.or_else(|| self.current_window())
    }

    /// The current window's panes where tmux draws them in the content
    /// half, when it has more than one and its chat pages are in front: a
    /// page over each agent pane wide enough for one, tmux's own drawing
    /// everywhere else — borders, status line, the other panes. The embedded
    /// `tmux attach` is always the content half's size, so tmux has drawn
    /// every pane exactly there underneath. None when the window has one
    /// pane, shows its terminal, or does not fit the content half (another
    /// client made it bigger): then the page is drawn the old way, one at a
    /// time with tabs. So it is in the middle beside the grid's cards too: two
    /// pages side by side there had 63 columns each (the owner, 2026-12-31);
    /// its terminal still shows every pane.
    pub fn tiles(&self) -> Option<Vec<Tile>> {
        if self.split == crate::Split::Rail || self.grid_up() || self.cards_up() {
            return None;
        }
        let window = self.current_window()?;
        if self.h.chat.terminal.contains(&window.id) {
            return None;
        }
        let mut panes: Vec<(&String, &crate::model::PaneTitle)> =
            self.h.pane_titles.iter().filter(|(_, t)| t.place.window == window.id).collect();
        if panes.len() < 2 {
            return None;
        }
        panes.sort_by_key(|(_, t)| t.index);
        let content = self.layout().content;
        let p = &panes[0].1.place;
        if p.window_width > content.width || p.window_height + p.status_rows > content.height {
            return None;
        }
        let top = content.y + if p.status_top { p.status_rows } else { 0 };
        let mut tiles = Vec::new();
        for (pane, t) in panes {
            let place = &t.place;
            // Zoomed, only the active pane is on the screen.
            if place.zoomed && **pane != window.pane {
                continue;
            }
            let rect = ratatui::layout::Rect {
                x: content.x + place.left,
                y: top + place.top,
                width: place.width.min(content.right().saturating_sub(content.x + place.left)),
                height: place.height.min(content.bottom().saturating_sub(top + place.top)),
            };
            let followed = self.h.chat.agents.iter().any(|a| &a.pane == pane && a.is_followed());
            let roomy = rect.width >= TILE_MIN_WIDTH && rect.height >= TILE_MIN_HEIGHT;
            let chat = followed && roomy && !self.h.chat.terminal_panes.contains(pane.as_str());
            tiles.push(Tile { pane: pane.clone(), rect, chat });
        }
        Some(tiles)
    }

    /// One pane's page or terminal, in a window split into panes.
    pub fn toggle_pane_view(&mut self, pane: &str) {
        if !self.h.chat.terminal_panes.remove(pane) {
            self.h.chat.terminal_panes.insert(pane.to_string());
        }
        self.cursor_style = None;
    }

    /// The agent that speaks for a window: the one in its active pane, when
    /// that pane has one — tmux's active pane is what the person last chose,
    /// in the rail, the page's tabs or tmux itself — else the most urgent of
    /// its panes (attache-host's list is in that order).
    pub fn window_agent(&self, window: &str) -> Option<&AgentRow> {
        let active = self.h.windows.iter().find(|w| w.id == window).map(|w| w.pane.as_str());
        let mut theirs = self.h.chat.agents.iter().filter(|a| a.window == window);
        let first = theirs.next()?;
        if active == Some(first.pane.as_str()) {
            return Some(first);
        }
        Some(theirs.find(|a| Some(a.pane.as_str()) == active).unwrap_or(first))
    }

    /// Puts words in the draft of a pane's page, which a pane just made has
    /// only once its agent is seen. Nothing is typed into the agent.
    pub fn give_draft(&mut self, pane: &str, draft_text: String) {
        match self.h.chat.pages.get_mut(pane) {
            Some(page) => page.composer.put_back(&draft_text),
            None => {
                self.h.chat.first_drafts.insert(pane.to_string(), draft_text);
            }
        }
    }

    /// Every agent in a window's panes, in tmux's pane order. A window
    /// split into panes can hold a conversation in each.
    pub fn window_agents(&self, window: &str) -> Vec<&AgentRow> {
        let mut theirs: Vec<&AgentRow> = self.h.chat.agents.iter().filter(|a| a.window == window).collect();
        let place = |a: &AgentRow| {
            let index = self.h.pane_titles.get(&a.pane).map_or(u32::MAX, |t| t.index);
            (index, a.pane.trim_start_matches('%').parse::<u64>().unwrap_or(u64::MAX))
        };
        theirs.sort_by_key(|a| place(a));
        theirs
    }

    /// Bring the pages in line with what is in front: the page shown has
    /// its pane watched, every other page has not; pages beyond the few
    /// kept are dropped with their streams. Run before every frame; it
    /// starts something only when what is in front changed.
    pub fn sync_chat(&mut self) {
        // The person is looking at this window: an agent in it that
        // finished becomes Idle (attache-host keeps that).
        // Not while the dashboard covers the window, and not while the
        // terminal is in the background: a turn that ends in the window in
        // front while the person is in another app is one they have not
        // seen, and calling it seen took it off every client before they
        // came back. It is seen on the first frame after the terminal gains
        // the focus. A terminal that never reports focus counts as focused.
        // On the grid only the tile with the keyboard counts: nine at once
        // are glanced at, and a finished one that lost its mark for that
        // would be missed.
        let looking = !self.dash.open && self.refresher.focused() && (!self.grid_up() || self.grid_focus().is_some());
        if let Some(window) = self.current_window().map(|w| w.id.clone()).filter(|_| looking) {
            // On a chat page only its own agent is in view; the terminal
            // shows every pane, and so does a window split into panes.
            let page = if self.tiles().is_some() { None } else { self.chat_pane() };
            let done: Vec<Vec<String>> = self
                .h.chat
                .agents
                .iter()
                .filter(|a| a.window == window)
                .filter(|a| page.as_ref().is_none_or(|p| *p == a.pane))
                .filter(|a| self.h.chat.seen.insert((a.conversation.clone().unwrap_or_default(), a.since)))
                .filter_map(AgentRow::seen_args)
                .collect();
            if let Some(cli) = self.h.cli.clone() {
                for args in done {
                    cli.run(args, Request::Seen, self.events.clone());
                }
            }
        }

        let (kept, shown) = self.live_panes();
        let agents = self.h.chat.agents.clone();
        for (pane, page) in self.h.chat.pages.iter_mut() {
            if let Some(found) = agents.iter().find(|a| &a.pane == pane) {
                page.agent = Some(found.clone());
            }
        }
        for pane in kept.iter().cloned() {
            if !self.h.chat.pages.contains_key(&pane) {
                let agent = agents.iter().find(|a| a.pane == pane).cloned();
                let mut page = Page::new(pane.clone(), agent);
                if let Some(first_draft) = self.h.chat.first_drafts.remove(&pane) {
                    page.composer.put_back(&first_draft);
                }
                self.h.chat.pages.insert(pane.clone(), page);
            }
            self.h.chat.recent.retain(|p| p != &pane);
            self.h.chat.recent.push(pane.clone());
            if let Some(agent) = self.h.chat.pages[&pane].agent.clone() {
                if let Some(path) = agent.transcript.clone().filter(|_| agent.is_followed()) {
                    self.follow_transcript(&pane, &path, &agent.kind);
                } else if self.h.chat.pages[&pane].transcript == Transcript::Loading && agent.transcript.is_none() {
                    self.h.chat.pages.get_mut(&pane).unwrap().transcript = Transcript::Missing;
                }
            }
        }
        if shown != self.h.chat.shown {
            let old = std::mem::take(&mut self.h.chat.shown);
            for gone in old.iter().filter(|p| !shown.contains(p)) {
                if let Some(page) = self.h.chat.pages.get_mut(gone) {
                    page.watch_generation += 1;
                    page.watch = None;
                }
            }
            self.h.chat.shown = shown.clone();
            for pane in shown.iter().filter(|p| !old.contains(p)) {
                self.start_watch(pane);
            }
        }
        self.take_waiting_words(&agents, &shown);
        // Pages whose agent is gone from the host go too, and the oldest
        // beyond the few kept.
        let alive: HashSet<&str> = self.h.chat.agents.iter().map(|a| a.pane.as_str()).collect();
        let mut drop: Vec<String> =
            self.h.chat.pages.keys().filter(|p| !alive.contains(p.as_str()) && !kept.contains(p)).cloned().collect();
        // Every page in view is kept, however many a split window shows.
        let keep = KEEP.max(kept.len());
        while self.h.chat.recent.len() > keep {
            drop.push(self.h.chat.recent.remove(0));
        }
        for pane in drop {
            if kept.contains(&pane) {
                continue;
            }
            self.h.chat.pages.remove(&pane);
            self.h.chat.recent.retain(|p| p != &pane);
        }
    }

    /// Words another app left for a pane (`attache-host ask`) go to the page
    /// the person is looking at. They are given once, so a TUI in the
    /// background, showing the same window, leaves them to the one in front.
    fn take_waiting_words(&mut self, agents: &[AgentRow], shown: &[String]) {
        self.h.chat.words_asked.retain(|asked_pane| agents.iter().any(|a| a.words_waiting && a.pane == *asked_pane));
        if self.dash.open || !self.refresher.focused() {
            return;
        }
        for waiting_agent in agents.iter().filter(|a| a.words_waiting && shown.contains(&a.pane)) {
            let pane = waiting_agent.pane.clone();
            if self.h.chat.words_asked.insert(pane.clone()) {
                if let Some(cli) = self.h.cli.clone() {
                    cli.run(vec!["ask".into(), "take".into(), pane.clone()], Request::TakeWords { pane }, self.events.clone());
                }
            }
        }
    }

    fn start_watch(&mut self, pane: &str) {
        let args = vec!["agents".into(), "--watch".into(), "--pane".into(), pane.to_string()];
        let stream = self.stream(args, Owner::Watch(pane.to_string()));
        if let Some(page) = self.h.chat.pages.get_mut(pane) {
            page.watch_generation += 1;
            page.watch = stream;
        }
    }

    fn on_watch(&mut self, pane: &str, id: u64, line: &str) {
        let Some(page) = self.h.chat.pages.get_mut(pane) else { return };
        if page.watch.as_ref().map(|s| s.id) != Some(id) {
            return;
        }
        page.watch_retry.reset();
        let Some(o) = agents::object(line) else { return };
        match o.get("t").and_then(|t| t.as_str()) {
            Some("agents") => {
                if let Some(found) = agents::parse_agents(&o).into_iter().next() {
                    page.agent = Some(found);
                }
            }
            Some("screen") => {
                page.screen = Screen::parse(&o);
                if page.approval().map(|a| &a.fingerprint) != page.armed.as_ref().map(|(fp, _)| fp) {
                    page.armed = None;
                }
            }
            _ => {}
        }
    }

    fn follow_transcript(&mut self, pane: &str, path: &str, kind: &str) {
        let Some(page) = self.h.chat.pages.get_mut(pane) else { return };
        if !is_followable(path) || !(kind == "claude" || kind == "agy") {
            return;
        }
        let same = page.followed.as_ref().is_some_and(|(p, _)| p == path);
        if (same && page.follow.is_some()) || page.continued_from.contains(path) {
            return;
        }
        if same {
            // Its stream ended and a restart is already waiting.
            return;
        }
        let another = page.followed.is_some();
        page.followed = Some((path.to_string(), kind.to_string()));
        page.before = None;
        if another {
            // Another conversation in the same pane — a `/clear` starts a
            // new file — shows only itself, at once.
            page.continued_from.clear();
            page.rows.clear();
            page.from_here.clear();
            page.history_start = None;
            page.earlier = false;
            page.loading_earlier = false;
            page.status = None;
            page.picked = None;
            page.transcript = Transcript::Loading;
            page.open.clear();
            page.scroll = 0;
            // What was sent to the one before is not said in this one. A
            // command that moved the agent here is over and nothing will
            // write it down: Claude puts a `/resume` that worked in neither
            // transcript, and it stood under the whole of the resumed
            // conversation as "not confirmed yet" (the owner, 2026-12-31). A
            // message may still arrive here, as one sent right after a
            // `/clear` does, so it waits on.
            page.pending.retain(|sent_one| !sent_one.text.starts_with('/'));
        }
        self.start_follow(pane, path, kind);
    }

    fn start_follow(&mut self, pane: &str, path: &str, kind: &str) {
        let before = self.h.chat.pages.get(pane).and_then(|p| p.before);
        let mut args = vec!["follow".to_string(), kind.to_string(), path.to_string()];
        if let Some(before) = before {
            args.push("--before".into());
            args.push(before.to_string());
        }
        let stream = self.stream(args, Owner::Follow(pane.to_string()));
        if let Some(page) = self.h.chat.pages.get_mut(pane) {
            page.follow_generation += 1;
            page.fresh = true;
            page.follow = stream;
        }
    }

    fn on_follow(&mut self, pane: &str, id: u64, line: &str) {
        let Some(page) = self.h.chat.pages.get_mut(pane) else { return };
        if page.follow.as_ref().map(|s| s.id) != Some(id) {
            return;
        }
        page.follow_retry.reset();
        let Some(o) = agents::object(line) else { return };
        match o.get("t").and_then(|t| t.as_str()) {
            Some("switched") => {
                // attache-host follows the conversation into its new file and
                // says so with a fresh `hello`; a restart must start there.
                if let Some(moved) = o.get("path").and_then(|p| p.as_str()).filter(|p| is_followable(p)) {
                    if let Some((from, kind)) = page.followed.clone() {
                        page.continued_from.insert(from);
                        page.followed = Some((moved.to_string(), kind));
                    }
                }
            }
            // There is no file until something is said: not one being read.
            Some("waiting") => {
                if page.rows.is_empty() {
                    page.transcript = Transcript::Missing;
                }
            }
            Some("hello") => {
                page.history_start = o.get("start").and_then(|s| s.as_i64());
                page.fresh = true;
            }
            Some("items") => {
                let from = o.get("from").and_then(|f| f.as_u64()).unwrap_or(0) as usize;
                let items: Vec<Option<Row>> = o
                    .get("items")
                    .and_then(|i| i.as_array())
                    .map(|list| list.iter().map(|i| i.as_object().and_then(Row::parse)).collect())
                    .unwrap_or_default();
                if page.fresh {
                    page.from_here = items;
                } else {
                    page.from_here.truncate(from);
                    page.from_here.extend(items);
                }
                page.fresh = false;
                page.before = None;
                page.loading_earlier = false;
                page.publish();
            }
            Some("status") => {
                let status = Status::parse(&o);
                if page.picked.as_ref().is_some_and(|p| p.was != (status.model.clone(), status.effort.clone())) {
                    page.picked = None;
                }
                page.status = Some(status);
            }
            Some("plan") => {
                page.plan = o
                    .get("steps")
                    .and_then(|s| s.as_array())
                    .map(|list| {
                        list.iter()
                            .filter_map(|s| {
                                let title = s.get("title")?.as_str()?.trim();
                                let status = s.get("status").and_then(|x| x.as_str()).unwrap_or("pending");
                                (!title.is_empty()).then(|| (title.to_string(), status.to_string()))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
            }
            _ => {}
        }
    }

    /// Reads from further back: a new follow from before where this one
    /// started, which sends every row again with the earlier ones in front.
    pub fn load_earlier(&mut self, pane: &str) {
        let Some(page) = self.h.chat.pages.get_mut(pane) else { return };
        let (Some(start), Some((path, kind))) = (page.history_start, page.followed.clone()) else { return };
        if page.loading_earlier || start <= 0 {
            return;
        }
        page.loading_earlier = true;
        page.before = Some(start);
        self.start_follow(pane, &path, &kind);
    }

    // MARK: what a click or a key does

    /// Types the message and Enter. attache-host puts it in only if Claude's
    /// own input box is on screen with nothing over it. The lines go as they
    /// were written: attache-host pastes them, and a pasted newline is a new
    /// line in the agent's box, not a send — joining them with spaces turned
    /// a two-line `!` command into one command with an argument.
    pub fn send_message(&mut self, pane: &str) {
        let Some(page) = self.h.chat.pages.get_mut(pane) else { return };
        let words = page.composer.text.replace("\r\n", "\n").trim().to_string();
        if words.is_empty() {
            return;
        }
        // Bare, these two open the agent's own picker in its terminal; here
        // they open this page's.
        if matches!(words.as_str(), "/model" | "/effort") && page.agent.as_ref().is_some_and(|a| a.kind == "claude" || a.kind == "agy") {
            page.composer.clear();
            return self.open_tuner(pane);
        }
        // So is the agent's list of conversations. With an id or a name after
        // it, the command is the agent's own.
        if matches!(words.as_str(), "/resume" | "/continue") && page.agent.as_ref().is_some_and(|this_agent| this_agent.is_followed()) {
            page.composer.clear();
            return self.open_resume_card(pane);
        }
        if page.is_asking() {
            page.notice = Some("Answer the question first".into());
            return;
        }
        if !page.can_type() {
            page.notice =
                Some(if page.panel().is_some() { "Close the panel first" } else { "The agent is not there to take it" }.into());
            return;
        }
        let id = page.next_pending;
        page.next_pending += 1;
        page.pending.push(Pending { id, text: words.clone(), unconfirmed: false, put_back: false, anchor: page.rows.last().map(|r| r.key().to_string()) });
        page.composer.clear();
        page.scroll = 0;
        let args = vec!["input".into(), pane.to_string(), "--text".into(), crate::host::b64(&words), "--enter".into()];
        self.cli_input(args, pane, Some(id));
    }

    fn cli_input(&mut self, args: Vec<String>, pane: &str, pending: Option<u64>) {
        let Some(cli) = self.h.cli.clone() else {
            if let Some(page) = self.h.chat.pages.get_mut(pane) {
                page.not_sent(pending, "attache-host is not on this host yet, so nothing was sent".into(), true);
            }
            return;
        };
        cli.run(args, Request::Input { pane: pane.to_string(), pending }, self.events.clone());
    }

    pub fn on_input_result(&mut self, pane: String, pending: Option<u64>, result: Result<Vec<String>, String>) {
        let (outcome, sure) = match result {
            Ok(lines) => (agents::input_result(&lines), lines.iter().any(|l| agents::object(l).is_some())),
            Err(_) => (Err(agents::refusal("unreachable")), false),
        };
        let Some(page) = self.h.chat.pages.get_mut(&pane) else { return };
        match outcome {
            Ok(()) => {
                if let Some(id) = pending {
                    self.later(Duration::from_secs(15), Later::Unconfirmed { pane, id });
                }
            }
            Err(why) => page.not_sent(pending, why, sure),
        }
    }

    fn press(&mut self, pane: &str, key: &str, condition: Condition) {
        if !condition.allows(key) {
            return;
        }
        let args = vec!["input".into(), pane.to_string(), "--key".into(), key.to_string(), "--if".into(), condition.word()];
        self.cli_input(args, pane, None);
    }

    /// Claude stops a turn on Esc. attache-host presses it only while the
    /// working line is up: an Esc after the turn ended lands on the idle
    /// prompt, and two of those open the rewind menu.
    pub fn interrupt(&mut self, pane: &str) {
        if self.h.chat.pages.get(pane).is_some_and(|p| p.can_stop()) {
            self.press(pane, "Escape", Condition::Working);
        }
    }

    /// Answers the menu by its number, on that very menu only. No Enter
    /// follows: Claude selects on the digit. An answer with a risk needs a
    /// second press.
    pub fn answer(&mut self, pane: &str, number: u32) {
        let Some(page) = self.h.chat.pages.get_mut(pane) else { return };
        let Some(menu) = page.approval().cloned() else { return };
        let Some(option) = menu.options.iter().find(|o| o.number == number) else { return };
        if let Some(risk) = &option.risk {
            if page.armed != Some((menu.fingerprint.clone(), number)) {
                page.armed = Some((menu.fingerprint.clone(), number));
                page.notice = Some(format!("{risk} — press {number} again to choose it"));
                return;
            }
        }
        page.armed = None;
        self.press(pane, &number.to_string(), Condition::Approval(menu.fingerprint));
    }

    /// Picks an answer to the question Claude asked: attache-host moves the
    /// cursor there, reads the screen again, and presses Enter only if the
    /// cursor arrived on that very question.
    pub fn choose(&mut self, pane: &str, row: Option<u32>) {
        let Some(page) = self.h.chat.pages.get_mut(pane) else { return };
        let Some(q) = page.question().cloned() else { return };
        let row = match row {
            Some(n) => match q.options.iter().find(|o| o.number == n) {
                Some(o) if o.typed => {
                    page.notice = Some("That answer needs typing; answer it in the terminal (Ctrl-] t)".into());
                    return;
                }
                Some(_) => n.to_string(),
                None => return,
            },
            None if q.submit_row => "submit".into(),
            None => return,
        };
        let args = vec!["input".into(), pane.to_string(), "--choose".into(), row, "--if".into(), format!("question:{}", q.fingerprint)];
        self.cli_input(args, pane, None);
    }

    /// One of a panel's keys, while it is still open. Enter chooses whatever
    /// is selected, so it names the panel the person was looking at.
    pub fn panel_key(&mut self, pane: &str, key: &'static str) {
        let Some(page) = self.h.chat.pages.get_mut(pane) else { return };
        if page.panel().is_none() {
            return;
        }
        let condition = if key == "Enter" {
            match page.screen.panel_fingerprint.clone() {
                Some(fp) => Condition::Panel(Some(fp)),
                None => {
                    page.notice = Some("The panel is still being read, so nothing was sent".into());
                    return;
                }
            }
        } else {
            Condition::Panel(None)
        };
        self.press(pane, key, condition);
    }

    pub fn toggle_chat(&mut self, window: &str) {
        if !self.h.chat.terminal.remove(window) {
            self.h.chat.terminal.insert(window.to_string());
        }
        self.cursor_style = None;
    }

    // MARK: the guard's values

    /// Asks the host for the values of placeholders a frame drew without
    /// one. A token the host had no value for (made on another host,
    /// forgotten) is asked again a minute later, not on every frame.
    pub fn want_values(&mut self, wanted: Vec<String>) {
        let now = Instant::now();
        let fresh: Vec<String> = wanted
            .into_iter()
            .filter(|t| !self.h.chat.values.contains_key(t))
            .filter(|t| self.h.chat.asked.get(t).is_none_or(|at| now.duration_since(*at) > Duration::from_secs(60)))
            .collect();
        let Some(cli) = self.h.cli.clone() else { return };
        for chunk in fresh.chunks(64) {
            for t in chunk {
                self.h.chat.asked.insert(t.clone(), now);
            }
            let mut args = vec!["guard".to_string(), "reveal".to_string()];
            args.extend(chunk.iter().cloned());
            cli.run(args, Request::Reveal(chunk.to_vec()), self.events.clone());
        }
    }

    pub fn on_reveal(&mut self, result: Result<Vec<String>, String>) {
        let Ok(lines) = result else { return };
        let Some(o) = lines.iter().find_map(|l| agents::object(l)) else { return };
        if let Some(values) = o.get("values").and_then(|v| v.as_object()) {
            for (k, v) in values {
                if let (true, Some(v)) = (text::is_token(k), v.as_str()) {
                    self.h.chat.values.insert(k.clone(), v.to_string());
                }
            }
        }
    }
}
