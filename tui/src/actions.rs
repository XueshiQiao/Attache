//! What the menus offer and what each choice does. Every change is a tmux
//! command (by id) or an attache-host command; nothing is applied here first.
//! The menus mirror the Mac app's rail menus item for item.

use ratatui::style::Color;

use crate::host::{self, Request};
use crate::overlay::{Choice, Dialog, Field, MenuItem};
use crate::settings::Scope;
use crate::chat::rows::ForkCut;
use crate::{Action, App, ForkPlace, MenuFor, Overlay, Purpose, tmux};
use ratatui::layout::Position;

/// Add Tool…'s choice of what a tool follows, as the dialog words it.
const TOOL_SCOPES: [(Scope, &str); 3] = [
    (Scope::Folder, "the window's folder"),
    (Scope::Host, "the window's host"),
    (Scope::Local, "nothing: always this machine"),
];

/// Said while attache-host writes the copy.
const FORKING: &str = "Copying the conversation…";

/// Why attache-host made no copy, in words.
fn fork_refusal(why: &str) -> String {
    match why {
        "nothing_said" => "Nothing to fork yet: no turn of this conversation is finished".into(),
        "unfinished" => "This turn is not finished; fork from it when it is".into(),
        "no_such_message" | "not_a_prompt" => "That message is not in the conversation any more".into(),
        "no_agent" => "No agent runs in this pane any more".into(),
        "not_supported" => "Only Claude's conversations can be forked".into(),
        other => format!("Not forked: {other}"),
    }
}

/// For the one place real text goes to tmux — a name. Control characters
/// are dropped (a newline would split the command line); a single quote
/// closes, is escaped and reopens, the way sh does it. tmux expands nothing
/// inside single quotes.
pub fn quote(text: &str) -> String {
    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
    format!("'{}'", clean.replace('\'', "'\\''"))
}

impl App {
    pub fn menu_items(&self, target: &MenuFor) -> Vec<MenuItem> {
        match target {
            MenuFor::Window { session, window, pane } => self.window_menu(session, window, pane.as_deref()),
            MenuFor::Session { session } => self.session_menu(session),
            MenuFor::Host { name } => {
                let folded = self.host_ref(name).is_some_and(|h| h.folded);
                vec![
                    MenuItem::action("Rename…", Action::RenameHost { name: name.clone() }),
                    MenuItem::action(if folded { "Unfold" } else { "Fold" }, Action::FoldHost { name: name.clone() }),
                ]
            }
            MenuFor::Rail => self.rail_menu(),
            MenuFor::Tools => self.tools_menu(),
            MenuFor::Chat { session, window, pane, selected, message, fork } => {
                let mut items = Vec::new();
                if *selected {
                    items.push(MenuItem::action("Copy", Action::CopySelection { pane: pane.clone() }));
                }
                if let Some(text) = message {
                    items.push(MenuItem::action("Copy Message", Action::CopyText { text: text.clone() }));
                }
                match fork {
                    Some(Ok(cut)) => items.push(self.fork_item("Fork From Here", pane, cut)),
                    Some(Err(why)) => {
                        let mut item = MenuItem::disabled("Fork From Here").with_glyph("⑂");
                        item.hint = Some(why.to_string());
                        items.push(item);
                    }
                    None => {}
                }
                if !items.is_empty() {
                    items.push(MenuItem::separator());
                }
                items.extend(self.window_menu(session, window, Some(pane)));
                items
            }
            MenuFor::Pane { session, window, col, row } => {
                // In a split window, the pane under the click.
                let content = self.layout().content;
                let at = Position { x: content.x + col, y: content.y + row };
                let pane = self.tiles().and_then(|t| t.into_iter().find(|t| t.rect.contains(at))).map(|t| t.pane);
                let mut items = self.window_menu(session, window, pane.as_deref());
                items.push(MenuItem::separator());
                items.push(MenuItem::action("tmux's Own Menu", Action::PassRightClick { col: *col, row: *row }));
                items
            }
        }
    }

    fn window_menu(&self, session: &str, window: &str, pane: Option<&str>) -> Vec<MenuItem> {
        let Some(w) = self.window(window) else { return vec![MenuItem::disabled("This window is gone")] };
        let mut tag_rows = self.tags_menu(window, &w.tags);
        // The tag rows are told apart by their colour dots; a symbol on each
        // would only add to them, so this menu has none.
        crate::overlay::without_symbols(&mut tag_rows);
        let mut tags = MenuItem::submenu("Tags", tag_rows).with_glyph("◆");
        tags.dots = w
            .tags
            .iter()
            .filter_map(|t| self.h.tags.iter().find(|tag| &tag.id == t))
            .map(|t| host::tag_color(&t.color))
            .collect();
        // Splitting, zooming and closing act on the pane the menu was
        // opened on, else tmux's active one.
        let panes = self.pane_group(window, pane.unwrap_or(&w.pane));
        // On one agent's line of a window with several, Rename is that
        // agent's pane; elsewhere the pane the window is named after.
        let pane = pane.filter(|p| self.h.chat.agents.iter().any(|a| a.pane == *p && a.window == window)).map(str::to_string);
        let mut items = vec![MenuItem::action("Rename…", Action::RenameWindow { window: window.into(), pane: pane.clone() })];
        let pane = pane.unwrap_or_else(|| self.heading_pane(&w));
        if self.h.pane_titles.get(&pane).is_some_and(|t| t.renamed) {
            items.push(MenuItem::action("Restore Title", Action::RestoreTitle { pane }));
        }
        items.push(tags);
        // A conversation from before tmux restarted, waiting in this window.
        let waiting: Vec<&host::RestoreCard> =
            self.restore_cards().filter(|c| c.here && c.resume_pending && c.window == window).collect();
        if !waiting.is_empty() {
            items.push(MenuItem::separator());
            for c in &waiting {
                let label = if waiting.len() == 1 {
                    "Resume Previous Conversation".to_string()
                } else {
                    format!("Resume Previous Conversation · {}", c.label())
                };
                items.push(MenuItem::action(label, Action::ResumeCard { card: c.id.clone() }));
            }
        }
        // The chat page and the terminal are two faces of one window with an
        // agent in it; this is the way between them besides Ctrl-] t.
        if self.window_agent(window).is_some_and(|a| a.is_followed()) {
            let label = if self.h.chat.terminal.contains(window) { "Show Chat" } else { "Show Terminal" };
            items.insert(0, MenuItem::action(label, Action::ToggleChat { window: window.into() }));
            items.insert(1, MenuItem::separator());
        }
        items.push(MenuItem::separator());
        items.extend(panes);
        items.push(MenuItem::separator());
        // Finder opens on the machine attache runs on; over ssh that is not
        // the screen the person is looking at.
        if std::env::var_os("SSH_CONNECTION").is_none() && !self.h.tmux.is_remote() {
            items.push(MenuItem::action("Open in Finder", Action::OpenPath { window: window.into() }));
        }
        items.push(MenuItem::action("Copy Path", Action::CopyPath { window: window.into() }));
        items.push(MenuItem::separator());
        // Saving is what makes killing the window safe to do, so it sits
        // above the two ways of getting rid of one.
        items.push(MenuItem::action("Save as Project…", Action::SaveProject { window: window.into() }));
        items.push(MenuItem::separator());
        // Making things is here as well as on the rail's own menu: once the
        // rail is full of windows its blank space is hard to find, and the
        // owner asked for these on every row (2026-12-07). New windows go
        // into this row's session.
        items.push(MenuItem::action("New Window", Action::NewWindow { session: session.into() }));
        items.push(self.new_folder_item(session, Some(window)));
        items.push(self.projects_submenu(session));
        items.push(self.new_project_item());
        items.push(MenuItem::action("New Session…", Action::NewSession));
        items.push(MenuItem::separator());
        // Hiding sends tmux nothing; killing ends every process in the
        // window. Never adjacent, worded as what they are.
        items.push(MenuItem::action(
            "Hide From The Sidebar",
            Action::Hide { session: session.into(), window: window.into() },
        ));
        items.push(MenuItem::separator());
        items.push(MenuItem::action("Kill This tmux Window…", Action::Kill { window: window.into() }));
        if self.h.cli.is_none() {
            for item in &mut items {
                if matches!(item.action, Some(Action::SaveProject { .. })) {
                    item.enabled = false;
                    item.hint = Some("needs attache-host".into());
                }
            }
        }
        items
    }

    /// Split ▸, Zoom Pane / Restore Panes and Close Pane… for `pane`. The
    /// split's first two rows are what Ctrl-] % and Ctrl-] " do: the same
    /// agent when the pane shows its chat page, the shell when it shows its
    /// terminal (docs/split-panes.md); the other two are the other kind.
    fn pane_group(&self, window: &str, pane: &str) -> Vec<MenuItem> {
        let pane = pane.to_string();
        let agent = self.h.chat.agents.iter().find(|a| a.pane == pane);
        let mut agent_rows = Vec::new();
        if let Some(a) = agent {
            let label = a.label().to_string();
            for (side, down) in [("Right", false), ("Down", true)] {
                let mut item =
                    MenuItem::action(format!("{side} · New {label}"), Action::Split { pane: pane.clone(), down, shell: false });
                if self.h.cli.is_none() {
                    item.enabled = false;
                    item.hint = Some("needs attache-host".into());
                }
                agent_rows.push(item);
            }
        }
        let shell_rows: Vec<MenuItem> = [("Right", false), ("Down", true)]
            .into_iter()
            .map(|(side, down)| MenuItem::action(format!("{side} · Shell"), Action::Split { pane: pane.clone(), down, shell: true }))
            .collect();
        let agent_first = !agent_rows.is_empty() && !self.split_makes_shell(&pane);
        let (mut first, second) = if agent_first { (agent_rows, shell_rows) } else { (shell_rows, agent_rows) };
        for (item, key) in first.iter_mut().zip(["Ctrl-] %", "Ctrl-] \""]) {
            item.keys.get_or_insert_with(|| key.into());
        }
        let mut sub = first;
        if !second.is_empty() {
            sub.push(MenuItem::separator());
            sub.extend(second);
        }
        let mut items = vec![MenuItem::submenu("Split", sub).with_glyph("⊞")];
        // Only Claude's, so far. One that has said nothing has nothing to
        // copy, which attache-host answers.
        if agent.is_some_and(|a| a.kind == "claude") {
            items.push(self.fork_item("Fork", &pane, &ForkCut::AllTurns));
        }
        if self.pane_count(window) > 1 {
            let mut zoom = MenuItem::action(
                if self.window_zoomed(window) { "Restore Panes" } else { "Zoom Pane" },
                Action::Zoom { pane: pane.clone() },
            );
            zoom.keys = Some("Ctrl-] z".into());
            items.push(zoom);
            let mut close = MenuItem::action("Close Pane…", Action::ClosePane { pane });
            close.keys = Some("Ctrl-] X".into());
            items.push(close);
        }
        items
    }

    /// Fork ▸ and Fork From Here ▸: the same three places.
    fn fork_item(&self, label: &str, pane: &str, cut: &ForkCut) -> MenuItem {
        let places = [("New Window", ForkPlace::Window), ("Right", ForkPlace::Right), ("Down", ForkPlace::Down)];
        let place_rows = places.map(|(place_name, place)| MenuItem::action(place_name, Action::Fork { pane: pane.to_string(), cut: cut.clone(), place }));
        let mut item = MenuItem::submenu(label, place_rows.into()).with_glyph("⑂");
        if self.h.cli.is_none() {
            item = MenuItem::disabled(label).with_glyph("⑂");
            item.hint = Some("needs attache-host".into());
        }
        item
    }

    pub fn pane_count(&self, window: &str) -> usize {
        self.h.pane_titles.values().filter(|t| t.place.window == window).count()
    }

    pub fn window_zoomed(&self, window: &str) -> bool {
        self.h.pane_titles.values().any(|t| t.place.window == window && t.place.zoomed)
    }

    /// What a split from `pane` starts by default: the shell unless the
    /// pane shows its agent's chat page.
    pub fn split_makes_shell(&self, pane: &str) -> bool {
        !self.shown_panes().iter().any(|p| p == pane)
    }

    /// One row per tag, ticked where the window carries it; then making a
    /// tag, and each tag's own Rename, Color and Delete.
    fn tags_menu(&self, window: &str, carried: &[String]) -> Vec<MenuItem> {
        if self.h.cli.is_none() {
            return vec![MenuItem::disabled("Tags need attache-host")];
        }
        let mut items: Vec<MenuItem> = self
            .h.tags
            .iter()
            .map(|tag| {
                let mut item =
                    MenuItem::action(&tag.name, Action::ToggleTag { window: window.into(), tag: tag.id.clone() });
                item.check = Some(carried.contains(&tag.id));
                item.swatch = Some(host::tag_color(&tag.color));
                item
            })
            .collect();
        if items.is_empty() {
            items.push(MenuItem::disabled("No Tags Yet"));
        }
        items.push(MenuItem::separator());
        items.push(MenuItem::action("New Tag…", Action::NewTag { window: Some(window.into()) }));
        if !self.h.tags.is_empty() {
            let edit = self
                .h.tags
                .iter()
                .map(|tag| {
                    let colors = host::TAG_COLORS
                        .iter()
                        .map(|c| {
                            let mut item =
                                MenuItem::action(*c, Action::TagColor { tag: tag.id.clone(), color: c.to_string() });
                            item.swatch = Some(host::tag_color(c));
                            item.check = Some(tag.color == *c);
                            item
                        })
                        .collect();
                    let mut row = MenuItem::submenu(
                        &tag.name,
                        vec![
                            MenuItem::action("Rename…", Action::RenameTag { tag: tag.id.clone() }),
                            MenuItem::submenu("Color", colors).with_glyph("◉"),
                            MenuItem::separator(),
                            MenuItem::action("Delete Tag…", Action::DeleteTag { tag: tag.id.clone() }),
                        ],
                    );
                    row = row.with_glyph("◆");
                    row.swatch = Some(host::tag_color(&tag.color));
                    row
                })
                .collect();
            items.push(MenuItem::submenu("Edit Tags", edit).with_glyph("◆"));
        }
        items
    }

    /// Open Project ▸: the saved projects, each opening a new window in
    /// `session`, with Edit and Remove. Making one is New Project… on the
    /// rail's own menu.
    fn projects_submenu(&self, session: &str) -> MenuItem {
        if self.h.cli.is_none() {
            let mut open = MenuItem::disabled("Open Project");
            open.hint = Some("needs attache-host".into());
            return open;
        }
        let mut projects: Vec<MenuItem> = self
            .h.projects
            .iter()
            .map(|p| {
                let open = Action::OpenProject { session: session.into(), project: p.id.clone() };
                let mut open_item = MenuItem::action("Open", open.clone());
                open_item.enabled = p.exists;
                let mut row = MenuItem::submenu(
                    &p.name,
                    vec![
                        open_item,
                        MenuItem::action("Edit…", Action::EditProject { project: p.id.clone() }),
                        MenuItem::separator(),
                        MenuItem::action("Remove…", Action::RemoveProject { project: p.id.clone() }),
                    ],
                );
                    row = row.with_glyph("▤");
                // The row itself opens the project, as in the Mac app.
                if p.exists {
                    row.action = Some(open);
                }
                row.hint = Some(if p.exists { short_path(&p.path) } else { "folder missing".into() });
                row.icon = Some(self.project_menu_icon(p));
                row.badge = p.agent.as_deref().and_then(|a| self.agent_menu_badge(a, p.agent_label.as_deref()));
                row
            })
            .collect();
        if projects.is_empty() {
            projects.push(MenuItem::disabled("No Saved Projects"));
            projects.push(MenuItem::disabled("Save one from a window's menu, or New Project… on the rail"));
        }
        MenuItem::submenu("Open Project", projects).with_glyph("▤")
    }

    fn rail_menu(&self) -> Vec<MenuItem> {
        let mut items = Vec::new();
        match self.current_session() {
            Some(session) => {
                items.push(MenuItem::action("New Window", Action::NewWindow { session: session.clone() }));
                let window = self.current_window().map(|w| w.id.clone());
                items.push(self.new_folder_item(&session, window.as_deref()));
                items.push(MenuItem::action("New Session…", Action::NewSession));
                items.push(self.projects_submenu(&session));
            }
            None => items.push(MenuItem::action("New Session…", Action::NewSession)),
        }
        items.push(self.new_project_item());
        let restore = self.restore_items(self.current_session().as_deref());
        if !restore.is_empty() {
            items.push(MenuItem::separator());
            items.extend(restore);
        }
        items.push(MenuItem::separator());
        let mut hidden = MenuItem::action("Show Hidden Windows", Action::ShowHidden);
        hidden.enabled = !self.h.hidden.is_empty();
        if !self.h.hidden.is_empty() {
            hidden.hint = Some(self.h.hidden.len().to_string());
        }
        items.push(hidden);
        items.push(MenuItem::submenu("Tools", self.tools_menu()).with_glyph("⊡"));
        items.push(MenuItem::separator());
        items.push(MenuItem::action("Add Host…", Action::AddHost));
        items.push(MenuItem::action("Keyboard Commands…", Action::ShowKeys));
        items
    }

    fn new_project_item(&self) -> MenuItem {
        let mut item = MenuItem::action("New Project…", Action::NewProject);
        item.enabled = self.h.cli.is_some();
        if !item.enabled {
            item.hint = Some("needs attache-host".into());
        }
        item
    }

    /// New Folder…: a folder made now, and a window in it running what the
    /// person picks. Unlike a project it opens at once and saves nothing.
    fn new_folder_item(&self, session: &str, window: Option<&str>) -> MenuItem {
        let action = Action::NewFolder { session: session.into(), window: window.map(str::to_string) };
        let mut item = MenuItem::action("New Folder…", action);
        item.enabled = self.h.cli.is_some() && !self.h.parents.is_empty();
        if !item.enabled {
            item.hint = Some("needs attache-host 0.6.1".into());
        }
        item
    }

    fn session_menu(&self, session: &str) -> Vec<MenuItem> {
        vec![
            MenuItem::action("Rename…", Action::RenameSession { session: session.into() }),
            MenuItem::separator(),
            MenuItem::action("New Window", Action::NewWindow { session: session.into() }),
            self.new_folder_item(session, None),
            self.projects_submenu(session),
            self.new_project_item(),
            MenuItem::action("New Session…", Action::NewSession),
        ]
    }

    // MARK: running a choice

    pub fn run_action(&mut self, action: Action) {
        match action {
            Action::RenameWindow { window, pane } => {
                let Some(w) = self.window(&window).cloned() else { return };
                if self.h.cli.is_none() {
                    self.status = Some(("Renaming needs attache-host".into(), true));
                    return;
                }
                // A window with agents in several panes is named after its
                // folder, which a rename cannot change: renaming it renames
                // the agent in front, the way its chat page is titled.
                let agent = match &pane {
                    Some(p) => self.h.chat.agents.iter().find(|a| &a.pane == p).cloned(),
                    None if !self.child_panes(&w).is_empty() => self.window_agent(&w.id).cloned(),
                    None => None,
                };
                let (pane, was, title) = match agent {
                    Some(a) => (a.pane.clone(), self.agent_heading(&a), format!("Rename {}", a.label())),
                    None => (self.heading_pane(&w), self.heading(&w), format!("Rename window {}", w.index)),
                };
                let mut d = Dialog::new(title, Purpose::RenamePane { pane, was: was.clone() });
                d.fields.push(Field::new("Name", was));
                d.message = vec!["Every client shows this name, and nothing running in the window can change it until you restore its title.".into()];
                d.confirm = "Rename".into();
                self.overlay = Some(Overlay::Dialog(d.ready()));
            }
            // An empty name is attache-host's word for "give it back".
            Action::RestoreTitle { pane } => self.cli_run(vec!["rename", &pane, "--name", ""], Request::Rename),
            Action::RenameSession { session } => {
                let Some(s) = self.h.sessions.iter().find(|s| s.id == session) else { return };
                let mut d = Dialog::new("Rename session", Purpose::RenameSession { session: session.clone() });
                d.fields.push(Field::new("Name", s.name.clone()));
                d.confirm = "Rename".into();
                self.overlay = Some(Overlay::Dialog(d.ready()));
            }
            Action::ToggleTag { window, tag } => {
                let Some(w) = self.window(&window) else { return };
                let mut ids = w.tags.clone();
                if let Some(i) = ids.iter().position(|t| *t == tag) {
                    ids.remove(i);
                } else {
                    ids.push(tag);
                }
                self.set_window_tags(&window, ids);
            }
            Action::NewTag { window } => {
                let mut d = Dialog::new("New tag", Purpose::NewTag { window });
                d.fields.push(Field::new("Name", ""));
                d.choice = Some(color_choice("blue"));
                d.confirm = "Create".into();
                self.overlay = Some(Overlay::Dialog(d.ready()));
            }
            Action::RenameTag { tag } => {
                let Some(t) = self.h.tags.iter().find(|t| t.id == tag) else { return };
                let mut d = Dialog::new("Rename tag", Purpose::RenameTag { tag: tag.clone() });
                d.fields.push(Field::new("Name", t.name.clone()));
                d.confirm = "Rename".into();
                self.overlay = Some(Overlay::Dialog(d.ready()));
            }
            Action::TagColor { tag, color } => {
                let Some(t) = self.h.tags.iter().find(|t| t.id == tag).cloned() else { return };
                self.cli_run(
                    vec!["tag", "save", "--id", &t.id, "--name", &host::b64(&t.name), "--color", &color],
                    Request::TagSave { put_on: None },
                );
            }
            Action::DeleteTag { tag } => {
                let Some(t) = self.h.tags.iter().find(|t| t.id == tag) else { return };
                let mut d = Dialog::new(format!("Delete tag “{}”?", t.name), Purpose::DeleteTag { tag: tag.clone() });
                d.message = vec!["It is taken off every window that carries it.".into()];
                d.confirm = "Delete".into();
                d.destructive = true;
                self.overlay = Some(Overlay::Dialog(d.ready()));
            }
            Action::OpenPath { window } => {
                let Some(path) = self.window(&window).map(|w| w.path.clone()).filter(|p| !p.is_empty()) else { return };
                let _ = std::process::Command::new("/usr/bin/open")
                    .arg(&path)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .map(|mut c| std::thread::spawn(move || c.wait()));
            }
            Action::CopyPath { window } => {
                if let Some(path) = self.window(&window).map(|w| w.path.clone()).filter(|p| !p.is_empty()) {
                    self.copy_to_clipboard(&path);
                    self.status = Some(("Copied the path".into(), false));
                }
            }
            Action::SaveProject { window } => {
                if tmux::is_id(&window, '@') {
                    self.cli_run(vec!["project", "draft", &window], Request::ProjectDraft { window: window.clone() });
                }
            }
            Action::Hide { session, window } => self.hide(&session, &window),
            Action::Kill { window } => {
                let Some(w) = self.window(&window) else { return };
                let mut d =
                    Dialog::new(format!("Kill window {}:{}?", w.index, w.name), Purpose::KillWindow { window: window.clone() });
                d.message = vec![
                    "Every process in the window ends, including any AI agent mid-run.".into(),
                    "To just get it out of the way, use Hide From The Sidebar.".into(),
                ];
                d.confirm = "Kill".into();
                d.destructive = true;
                self.overlay = Some(Overlay::Dialog(d.ready()));
            }
            Action::Split { pane, down, shell } => {
                if !tmux::is_id(&pane, '%') {
                    return;
                }
                if shell || self.h.cli.is_none() {
                    // tmux expands `-c` as a format: the folder of the pane
                    // split from, as tmux knows it now.
                    let side = if down { "-v" } else { "-h" };
                    self.command(format!("split-window {side} -t {pane} -c '#{{pane_current_path}}'"));
                } else {
                    let mut args = vec!["split", pane.as_str()];
                    if down {
                        args.push("--down");
                    }
                    self.cli_run(args, Request::Split);
                }
            }
            Action::Fork { pane, cut, place } => {
                let Some(source) = self.h.chat.agents.iter().find(|a| a.pane == pane).and_then(|a| self.window(&a.window)) else { return };
                let (window, session) = (source.id.clone(), source.session.clone());
                let mut args = vec!["fork", pane.as_str()];
                match &cut {
                    ForkCut::AllTurns => {}
                    ForkCut::Before(key) | ForkCut::Through(key) if !host::is_safe_id(key) => return,
                    ForkCut::Before(key) => args.extend(["--before", key]),
                    ForkCut::Through(key) => args.extend(["--through", key]),
                }
                match place {
                    ForkPlace::Window => args.extend(["--window", &session]),
                    ForkPlace::Right => args.push("--right"),
                    ForkPlace::Down => args.push("--down"),
                }
                let session = (place == ForkPlace::Window).then(|| session.clone());
                self.cli_run(args, Request::Fork { window, session });
                // A long conversation takes seconds to copy.
                self.status = Some((FORKING.into(), false));
            }
            Action::Zoom { pane } => {
                if tmux::is_id(&pane, '%') {
                    self.command(format!("resize-pane -Z -t {pane}"));
                }
            }
            Action::ClosePane { pane } => {
                if !tmux::is_id(&pane, '%') {
                    return;
                }
                let what = match self.h.chat.agents.iter().find(|a| a.pane == pane) {
                    Some(a) => format!("Close this pane and its {}?", a.label()),
                    None => "Close this pane?".to_string(),
                };
                let mut d = Dialog::new(what, Purpose::ClosePane { pane });
                d.message = vec![
                    "Whatever runs in the pane ends, including an AI agent mid-run.".into(),
                    "To see one pane alone without ending the others, use Zoom Pane.".into(),
                ];
                d.confirm = "Close".into();
                d.destructive = true;
                self.overlay = Some(Overlay::Dialog(d.ready()));
            }
            Action::ResumeCard { card } => {
                if host::is_safe_id(&card) {
                    self.cli_run(vec!["restore", "resume", &card], Request::RestoreResume);
                }
            }
            Action::ResumeAll => {
                // attache-host refuses any pane whose agent has had a turn
                // since, so this never replaces a conversation in use.
                let cards: Vec<String> =
                    self.restore_cards().filter(|c| c.here && c.resume_pending).map(|c| c.id.clone()).collect();
                for card in cards.iter().filter(|c| host::is_safe_id(c)) {
                    self.cli_run(vec!["restore", "resume", card], Request::RestoreResume);
                }
            }
            Action::Reopen { card, session } => {
                if host::is_safe_id(&card) && tmux::is_id(&session, '$') {
                    self.cli_run(vec!["restore", "reopen", &card, "--session", &session], Request::RestoreReopen { session: session.clone() });
                }
            }
            Action::NewWindow { session } => {
                if tmux::is_id(&session, '$') {
                    // The new window carries the tags the rail is showing,
                    // so it lands in the list being looked at (the owner's
                    // rule, 2026-12-08): tmux says which window it made,
                    // and attache-host puts the tags on it (`Tag::NewWindow`).
                    let tags = self.lit_tags();
                    if tags.is_empty() {
                        self.command(format!("new-window -t {session}:"));
                    } else if let Some(control) = self.h.control.as_mut() {
                        control.send(&format!("new-window -P -F '#{{window_id}}' -t {session}:"), crate::control::Tag::NewWindow { tags });
                    }
                    if self.current_session().as_deref() != Some(session.as_str()) {
                        self.select(&session, None);
                    }
                }
            }
            Action::OpenProject { session, project } => {
                if tmux::is_id(&session, '$') && host::is_safe_id(&project) {
                    self.cli_run(
                        vec!["project", "open", &project, "--session", &session],
                        Request::ProjectOpen { session: session.clone() },
                    );
                }
            }
            Action::EditProject { project } => {
                let Some(p) = self.h.projects.iter().find(|p| p.id == project).cloned() else { return };
                self.overlay = Some(Overlay::Dialog(project_form("Edit project", Some(p.id), &p.name, &p.path, &p.command)));
            }
            Action::PassRightClick { col, row } => {
                // The click as tmux would have had it: press and release
                // of the right button, where it was.
                use ratatui::crossterm::event::{KeyModifiers, MouseButton, MouseEventKind};
                let mode = self.embedded.mode();
                let press = crate::input::mouse(MouseEventKind::Down(MouseButton::Right), col, row, KeyModifiers::NONE, mode);
                let release = crate::input::mouse(MouseEventKind::Up(MouseButton::Right), col, row, KeyModifiers::NONE, mode);
                match (press, release) {
                    (Some(p), Some(r)) => {
                        self.embedded.write(p);
                        self.embedded.write(r);
                    }
                    _ => self.status = Some(("tmux has its mouse off here".into(), true)),
                }
            }
            Action::NewSession => {
                let mut d = Dialog::new("New session", Purpose::NewSession);
                d.message = vec!["Leave the name empty for tmux's own numbering.".into()];
                d.fields.push(Field::new("Name", ""));
                d.confirm = "Create".into();
                self.overlay = Some(Overlay::Dialog(d.ready()));
            }
            Action::ShowHidden => {
                self.h.hidden.clear();
                self.h.hiding_active = None;
            }
            Action::ShowTool(tool) => self.show_tool(tool),
            Action::ToggleChat { window } => self.toggle_chat(&window),
            Action::CopySelection { pane } => self.copy_selection(&pane),
            Action::CopyText { text } => {
                self.copy_to_clipboard(&text);
                self.status = Some(("Copied the message".into(), false));
            }
            Action::ShowKeys => self.prefix_pending = true,
            Action::FoldHost { name } => {
                self.with_host(&name, |app| app.h.folded = !app.h.folded);
                self.rail_scroll = 0;
            }
            Action::RenameHost { name } => {
                let Some(title) = self.host_ref(&name).map(|h| h.title()) else { return };
                let mut d = Dialog::new("Rename host", Purpose::RenameHost { name: name.clone() });
                d.fields.push(Field::new("Name", title));
                let key = if name == "local" { "local_label".to_string() } else { format!("label in the [[host]] block named {name}") };
                d.message = vec![
                    "Only the rail's heading changes; ssh and the host itself are not touched.".into(),
                    format!("Saved in ~/.config/attache/config.toml as {key}. An empty name gives the default back."),
                ];
                d.confirm = "Rename".into();
                self.overlay = Some(Overlay::Dialog(d.ready()));
            }
            Action::AddTool => {
                let mut d = Dialog::new("Add a tool", Purpose::AddTool);
                d.message = vec![
                    "Any terminal program, shown on the right like Git: macmon, htop, btop, yazi…".into(),
                    "Type its name; its full path is found on this machine and on every connected host,".into(),
                    "and a [[tool]] block is added to ~/.config/attache/config.toml.".into(),
                ];
                d.fields.push(Field::new("Name", ""));
                d.fields.push(Field::new("Command (a name or a full path, then arguments)", ""));
                d.choice = Some(Choice {
                    label: "Follows".into(),
                    names: TOOL_SCOPES.iter().map(|(_, n)| n.to_string()).collect(),
                    selected: 0,
                    colors: Vec::new(),
                });
                d.confirm = "Add".into();
                self.overlay = Some(Overlay::Dialog(d.ready()));
            }
            Action::AddHost => {
                let mut d = Dialog::new("Add a host", Purpose::AddHost);
                d.message = vec![
                    "Another machine, reached over ssh; it needs tmux, and attache-host is put there.".into(),
                    "The block is added at the end of ~/.config/attache/config.toml.".into(),
                ];
                d.fields.push(Field::new("Name", ""));
                d.fields.push(Field::new("ssh (an ~/.ssh/config name, or user@host)", ""));
                d.confirm = "Add".into();
                self.overlay = Some(Overlay::Dialog(d.ready()));
            }
            Action::NewProject => {
                let home = std::env::var("HOME").unwrap_or_default();
                self.overlay = Some(Overlay::Dialog(project_form("New project", None, "", &home, "")));
            }
            Action::NewFolder { session, window } => {
                // First where most projects are, then the window's own
                // folder, then where the other projects are.
                let mut places = self.h.parents.clone();
                let here = window.and_then(|w| self.window(&w).map(|w| w.path.clone())).filter(|p| p.starts_with('/'));
                if let Some(here) = here {
                    let here = if self.h.tmux.is_remote() { here } else { with_tilde(&here) };
                    places.retain(|p| *p != here || Some(p) == self.h.parents.first());
                    if places.first() != Some(&here) {
                        places.insert(places.len().min(1), here);
                    }
                }
                // Someone who has saved no command and no project is still
                // offered the two agents this program reads.
                let mut commands = self.h.commands.clone();
                if commands.is_empty() {
                    commands = vec!["claude".into(), "agy".into()];
                }
                let inside = places.first().cloned().unwrap_or_default();
                let form = crate::NewFolder { session, name: String::new(), inside, places, commands, start: 0 };
                self.overlay = Some(Overlay::Dialog(new_folder_form(form)));
            }
            Action::RemoveProject { project } => {
                let Some(p) = self.h.projects.iter().find(|p| p.id == project) else { return };
                let mut d = Dialog::new(format!("Remove project “{}”?", p.name), Purpose::RemoveProject { project: project.clone() });
                d.message = vec!["Only the saved entry is forgotten. No window and no folder is touched.".into()];
                d.confirm = "Remove".into();
                d.destructive = true;
                self.overlay = Some(Overlay::Dialog(d.ready()));
            }
        }
    }

    pub fn submit_dialog(&mut self, mut dialog: Dialog) {
        let name = dialog.field(0).to_string();
        match dialog.purpose.clone() {
            Purpose::RenamePane { .. } | Purpose::RenameSession { .. } if name.is_empty() => {
                dialog.error = Some("A name cannot be empty.".into());
                self.overlay = Some(Overlay::Dialog(dialog));
            }
            Purpose::RenamePane { pane, was } => {
                if tmux::is_id(&pane, '%') && name != was {
                    self.cli_run(vec!["rename", &pane, "--name", &host::b64(&name)], Request::Rename);
                }
            }
            Purpose::RenameSession { session } => {
                if tmux::is_id(&session, '$') {
                    self.command(format!("rename-session -t {session} {}", quote(&name)));
                }
            }
            Purpose::KillWindow { window } => {
                if tmux::is_id(&window, '@') {
                    self.command(format!("kill-window -t {window}"));
                }
            }
            Purpose::ClosePane { pane } => {
                if tmux::is_id(&pane, '%') {
                    self.command(format!("kill-pane -t {pane}"));
                }
            }
            Purpose::NewTag { window } => {
                if name.is_empty() {
                    dialog.error = Some("A tag needs a name.".into());
                    self.overlay = Some(Overlay::Dialog(dialog));
                    return;
                }
                let color = dialog.chosen().unwrap_or("gray").to_string();
                self.cli_run(
                    vec!["tag", "save", "--name", &host::b64(&name), "--color", &color],
                    Request::TagSave { put_on: window },
                );
            }
            Purpose::RenameTag { tag } => {
                let Some(t) = self.h.tags.iter().find(|t| t.id == tag).cloned() else { return };
                if name.is_empty() {
                    dialog.error = Some("A tag needs a name.".into());
                    self.overlay = Some(Overlay::Dialog(dialog));
                    return;
                }
                self.cli_run(
                    vec!["tag", "save", "--id", &t.id, "--name", &host::b64(&name), "--color", &t.color],
                    Request::TagSave { put_on: None },
                );
            }
            Purpose::DeleteTag { tag } => self.cli_run(vec!["tag", "remove", &tag], Request::TagRemove),
            Purpose::RenameHost { name: host } => self.rename_host(&host, name.trim()),
            Purpose::AddTool => {
                let chosen = dialog.chosen().unwrap_or("").to_string();
                let scope = TOOL_SCOPES.iter().find(|(_, n)| *n == chosen).map(|(s, _)| *s).unwrap_or(Scope::Folder);
                let command = dialog.field(1).to_string();
                if let Err(why) = self.add_tool(&name, &command, scope) {
                    dialog.error = Some(why);
                    self.overlay = Some(Overlay::Dialog(dialog));
                }
            }
            Purpose::AddHost => {
                let destination = dialog.field(1).trim().to_string();
                if let Err(why) = self.add_host(name.trim(), &destination) {
                    dialog.error = Some(why);
                    self.overlay = Some(Overlay::Dialog(dialog));
                }
            }
            Purpose::SaveProject { id } => {
                let (path, command) = (dialog.field(1).to_string(), dialog.field(2).to_string());
                if name.is_empty() || path.is_empty() {
                    dialog.error = Some("A project needs a name and a folder.".into());
                    self.overlay = Some(Overlay::Dialog(dialog));
                    return;
                }
                let mut args = vec!["project".to_string(), "save".into()];
                if let Some(id) = id {
                    args.extend(["--id".into(), id]);
                }
                args.extend([
                    "--name".into(),
                    host::b64(&name),
                    "--path".into(),
                    host::b64(&path),
                    "--command".into(),
                    host::b64(&command),
                ]);
                if let Some(cli) = self.h.cli.clone() {
                    cli.run(args, Request::ProjectSave, self.events.clone());
                }
            }
            Purpose::NewFolder(mut form) => {
                form.name = name;
                form.inside = dialog.field(1).to_string();
                form.start = dialog.choice.as_ref().map_or(0, |c| c.selected);
                let wrong = if form.name.is_empty() {
                    Some("The new folder needs a name.")
                } else if form.name.contains('/') {
                    Some("A name has no / in it; the folder to make it in goes in Inside.")
                } else {
                    None
                };
                if let Some(wrong) = wrong {
                    dialog.error = Some(wrong.into());
                    self.overlay = Some(Overlay::Dialog(dialog));
                } else if tmux::is_id(&form.session, '$') && self.h.cli.is_some() {
                    let command = form.commands.get(form.start).cloned().unwrap_or_default();
                    let (name, inside, command) = (host::b64(&form.name), host::b64(&form.inside), host::b64(&command));
                    let session = form.session.clone();
                    self.cli_run(
                        vec!["folder", "create", "--name", &name, "--in", &inside, "--command", &command, "--session", &session],
                        Request::FolderCreate { session: session.clone() },
                    );
                    dialog.busy = true;
                    dialog.error = None;
                    self.overlay = Some(Overlay::Dialog(dialog));
                }
            }
            Purpose::NewSession => {
                // `-P` prints the new session's id, which the reply hands to
                // `Tag::NewSession` to switch to it. `-d` so the control
                // client itself stays where it is.
                let name = if name.is_empty() { String::new() } else { format!(" -s {}", quote(&name)) };
                if let Some(control) = self.h.control.as_mut() {
                    control.send(&format!("new-session -d{name} -P -F '#{{session_id}}'"), crate::control::Tag::NewSession);
                }
            }
            Purpose::RemoveProject { project } => {
                self.cli_run(vec!["project", "remove", &project], Request::ProjectRemove)
            }
        }
    }

    // MARK: attache-host

    fn cli_run(&mut self, args: Vec<&str>, request: Request) {
        if let Some(cli) = self.h.cli.clone() {
            cli.run(args.into_iter().map(str::to_string).collect(), request, self.events.clone());
        }
    }

    pub fn reload_restore(&mut self) {
        self.cli_run(vec!["restore"], Request::Restore);
    }

    /// The cards, kept for the menus. The first read after a restore also
    /// gives the rail its order back and says, once, what can be resumed.
    fn on_restore(&mut self, result: Result<Vec<String>, String>) {
        let Some(r) = result.ok().and_then(|lines| host::parse_restore(&lines)) else { return };
        // An order naming no window there is now is a tmux that restarted
        // under this program (new ids): the cards' order, carried across
        // by the restore, takes its place.
        // Until the windows are listed nothing can be said either way.
        let listed = !self.h.windows.is_empty();
        let stale = listed && !self.h.order.is_empty() && !self.h.order.iter().any(|id| self.h.windows.iter().any(|w| &w.id == id));
        if (!self.h.order_loaded || stale) && !r.waiting {
            self.h.order_loaded = true;
            if self.h.order.is_empty() || stale {
                self.h.order = r.order.clone();
            } else if listed && self.h.order != r.order {
                // An order carried across this program's own restart that
                // the cards do not have yet.
                self.save_order();
            }
            let pending = r.cards.iter().filter(|c| c.here && c.resume_pending).count();
            if pending > 0 && self.status.is_none() && !self.resume_after_restart {
                // Short: the status line is the rail's width.
                self.status = Some((format!("{} to resume: right-click", conversations(pending)), false));
            }
        }
        if self.resume_after_restart && !r.waiting {
            self.resume_on_its_own(&r);
        }
        self.h.restore = Some(r);
    }

    /// After tmux restarted, every conversation the cards hold goes back
    /// into its pane without a click (`resume_after_tmux_restart`, the
    /// owner's choice, 2026-12-14: the menu was easy to miss). Resuming
    /// only starts the agent on its saved conversation; nothing is sent to
    /// a model until someone writes in it. attache-host refuses a pane whose
    /// agent has had a turn since, and answers "already" for one on its
    /// conversation, so a second TUI or a later cards line does no harm;
    /// each card is asked once per run all the same, so a refusal is not
    /// asked again on every cards line.
    fn resume_on_its_own(&mut self, r: &host::Restore) {
        let cards: Vec<String> = r
            .cards
            .iter()
            .filter(|c| c.here && c.resume_pending && host::is_safe_id(&c.id))
            .map(|c| c.id.clone())
            .filter(|id| !self.h.resume_tried.contains(id))
            .collect();
        if cards.is_empty() {
            return;
        }
        let (asked, answered, _) = &mut self.h.resume_count;
        if *asked == *answered {
            self.h.resume_count = (0, 0, 0);
        }
        self.h.resume_count.0 += cards.len();
        self.status = Some((format!("Resuming {}…", conversations(self.h.resume_count.0)), false));
        for card in cards {
            self.h.resume_tried.insert(card.clone());
            self.cli_run(vec!["restore", "resume", &card], Request::RestoreResumeAuto);
        }
    }

    /// The rail's order, onto attache-host's cards, so it comes back after
    /// tmux restarts and after this program quits.
    pub fn save_order(&mut self) {
        let ids: Vec<String> = self.ordered_windows().iter().map(|w| w.id.clone()).collect();
        // No windows listed yet is not an order: written, it would take
        // every window's number off the cards.
        if ids.is_empty() {
            return;
        }
        let mut args = vec!["restore", "order"];
        args.extend(ids.iter().map(String::as_str));
        self.cli_run(args, Request::RestoreOrder);
    }

    fn restore_cards(&self) -> impl Iterator<Item = &host::RestoreCard> {
        self.h.restore.iter().flat_map(|r| r.cards.iter())
    }

    /// Resuming, and opening windows again, from the cards: on the rail's
    /// own menu, since they are about the host rather than one window.
    fn restore_items(&self, session: Option<&str>) -> Vec<MenuItem> {
        let mut items = Vec::new();
        let pending = self.restore_cards().filter(|c| c.here && c.resume_pending).count();
        if pending > 0 {
            let mut all = MenuItem::action("Resume Conversations From Before the Restart", Action::ResumeAll);
            all.hint = Some(pending.to_string());
            items.push(all);
        }
        let orphans: Vec<MenuItem> = self
            .restore_cards()
            .filter(|c| c.orphaned && !c.path.is_empty())
            .map(|c| match session {
                Some(s) => MenuItem::action(c.label(), Action::Reopen { card: c.id.clone(), session: s.to_string() }),
                None => MenuItem::disabled(c.label()),
            })
            .collect();
        if !orphans.is_empty() {
            items.push(MenuItem::submenu("Reopen From Before the Restart", orphans).with_glyph("⊕"));
        }
        items
    }

    pub fn reload_tags(&mut self) {
        self.cli_run(vec!["tags"], Request::Tags);
    }

    /// Also the icons: a right-click is when the person is looking, and
    /// the file is theirs to edit by hand, with nothing to say it changed.
    pub fn reload_projects(&mut self) {
        self.cli_run(vec!["projects"], Request::Projects);
        self.reload_icons();
    }

    /// The window attache-host made and names under `key` in its answer:
    /// it carries the lit tags, so it lands in the list being looked at,
    /// and comes to the front.
    fn show_made(&mut self, session: &str, lines: &[String], key: &str) {
        let window = host::find(lines, key)
            .and_then(|o| o.get("window").and_then(|w| w.as_str()).map(str::to_string))
            .filter(|w| tmux::is_id(w, '@'));
        let tags = self.lit_tags();
        if let (Some(w), false) = (&window, tags.is_empty()) {
            self.set_window_tags(w, tags);
        }
        self.select(session, window.as_deref());
        self.h.refresh_wanted = true;
    }

    /// A window another program asked for (`attache-host show`), always one
    /// of this machine's: in front, whatever host or screen is in front now.
    pub fn show_asked(&mut self, session: &str, window: &str) {
        if self.dash.open {
            self.toggle_dashboard();
        }
        let Some(this_machine) = self.host_names().into_iter().next() else { return };
        self.with_host(&this_machine, |app| {
            app.select(session, Some(window));
            app.h.refresh_wanted = true;
        });
    }

    /// Words that wait for a pane's draft (`attache-host ask`), now this
    /// program's: in the draft, for the person to finish or send.
    fn on_words(&mut self, pane: &str, result: Result<Vec<String>, String>) {
        let Some(answer) = result.ok().and_then(|lines| host::find(&lines, "taken")) else { return };
        let Some(words) = answer.get("text").and_then(|v| v.as_str()) else { return };
        self.give_draft(pane, words.to_string());
        if let Some(detail) = answer.get("detail").and_then(|v| v.as_str()) {
            self.status = Some((format!("Not sent, and left in the draft: {detail}"), true));
        }
    }

    /// A copy is open: the message it was made from in its draft, when it
    /// was one, and a window of its own just under its original's and in
    /// front. A pane is in front by itself, tmux having made it.
    fn show_fork(&mut self, source_window: &str, session: Option<&str>, lines: &[String]) {
        if self.status.as_ref().is_some_and(|(text, _)| text == FORKING) {
            self.status = None;
        }
        let Some(made) = host::find(lines, "forked") else { return };
        let word = |key: &str| made.get(key).and_then(|v| v.as_str()).map(str::to_string);
        if let (Some(pane), Some(draft)) = (word("pane").filter(|p| tmux::is_id(p, '%')), word("draft")) {
            let draft = crate::chat::text::reveal(&draft, &self.h.chat.values);
            self.give_draft(&pane, draft);
        }
        if let (Some(session), Some(window)) = (session, word("window").filter(|w| tmux::is_id(w, '@'))) {
            // tmux may not have told of the window yet, so it is put in the
            // order by name and not with `reorder`.
            let mut ids: Vec<String> = self.ordered_windows().iter().map(|w| w.id.clone()).filter(|id| *id != window).collect();
            let place = ids.iter().position(|id| id == source_window).map_or(ids.len(), |at| at + 1);
            ids.insert(place, window.clone());
            let mut args = vec!["restore", "order"];
            args.extend(ids.iter().map(String::as_str));
            self.cli_run(args, Request::RestoreOrder);
            self.h.order = ids;
            self.select(session, Some(&window));
        }
        self.h.refresh_wanted = true;
    }

    /// Made, the dialog goes and the window is in front; refused, the
    /// dialog says why, as it was filled in. Someone who left it meanwhile
    /// is told in the status line.
    fn on_folder_created(&mut self, session: &str, result: Result<Vec<String>, String>) {
        let why = match &result {
            Ok(lines) => host::refusal(lines, "created"),
            Err(why) => Some(why.lines().next().unwrap_or("attache-host did not answer").to_string()),
        };
        let waiting = match &mut self.overlay {
            Some(Overlay::Dialog(d)) if d.busy && matches!(d.purpose, Purpose::NewFolder(_)) => Some(d),
            _ => None,
        };
        match (why, waiting) {
            (Some(why), Some(d)) => {
                d.busy = false;
                d.error = Some(why);
            }
            (Some(why), None) => self.status = Some((format!("New folder: {why}"), true)),
            (None, waiting) => {
                if waiting.is_some() {
                    self.overlay = None;
                }
                self.show_made(session, &result.unwrap_or_default(), "created");
            }
        }
    }

    pub fn on_cli(&mut self, request: Request, result: Result<Vec<String>, String>) {
        let request = match request {
            Request::Input { pane, pending } => return self.on_input_result(pane, pending, result),
            Request::Models { pane } => return self.on_models(&pane, result),
            Request::Model { pane, model, level } => return self.on_model_set(&pane, model, level, result),
            Request::Conversations { pane } => return self.on_conversations(&pane, result),
            Request::Resume { pane } => return self.on_resumed(&pane, result),
            Request::Reveal(_) => return self.on_reveal(result),
            Request::Seen => return,
            Request::TakeWords { pane } => return self.on_words(&pane, result),
            Request::FolderCreate { session } => return self.on_folder_created(&session, result),
            Request::GitHubList { kind, serial, append } => return self.github_listed(kind, serial, append, result),
            Request::GitHubOne { serial } => return self.github_read(serial, result),
            // An attache-host from before `restore` answers with an error;
            // that host simply has nothing to restore, and no word of it is
            // put in the status line.
            Request::Restore => return self.on_restore(result),
            Request::RestoreOrder => return,
            Request::TagWindow => {
                if let Some(why) = result.ok().and_then(|lines| host::refusal(&lines, "set")) {
                    self.status = Some((why, true));
                }
                return;
            }
            other => other,
        };
        let lines = match result {
            Ok(lines) => lines,
            Err(why) => {
                self.status = Some((why, true));
                return;
            }
        };
        let fail = |app: &mut App, why: String| app.status = Some((why, true));
        match request {
            Request::TagWindow => {}
            Request::Tags => {
                if let Some(tags) = host::parse_tags(&lines) {
                    self.h.tag_filter.keep_known(&tags);
                    self.h.tags = tags;
                }
            }
            Request::Projects => {
                self.h.projects = host::parse_projects(&lines);
                (self.h.commands, self.h.parents) = host::parse_offers(&lines);
            }
            Request::RestoreResume => match host::refusal(&lines, "resumed") {
                Some(why) => fail(self, why),
                None => {
                    self.status = Some(("Resumed the conversation from before the restart".into(), false));
                    self.reload_restore();
                }
            },
            Request::RestoreResumeAuto => {
                let resumed = host::refusal(&lines, "resumed").is_none();
                let (asked, answered, ok) = &mut self.h.resume_count;
                *answered += 1;
                *ok += usize::from(resumed);
                if *answered >= *asked {
                    let words = if *ok == *asked {
                        format!("Resumed {}", conversations(*asked))
                    } else {
                        format!("Resumed {ok} of {}", conversations(*asked))
                    };
                    self.status = Some((words, false));
                }
                self.reload_restore();
            }
            Request::RestoreReopen { session } => match host::refusal(&lines, "reopened") {
                Some(why) => fail(self, why),
                None => {
                    let window = host::find(&lines, "reopened")
                        .and_then(|o| o.get("window").and_then(|w| w.as_str()).map(str::to_string))
                        .filter(|w| tmux::is_id(w, '@'));
                    self.select(&session, window.as_deref());
                    self.h.refresh_wanted = true;
                    self.reload_restore();
                }
            },
            // The `cards` line brings the name; the lists are read again
            // for tmux's own title.
            Request::Rename => match host::refusal(&lines, "renamed") {
                Some(why) => fail(self, why),
                None => self.h.refresh_wanted = true,
            },
            Request::Icons => {
                // A failed read (an old attache-host without `icons`) leaves
                // whatever was there: the letters stand in.
                if lines.last().is_some_and(|l| l.contains("\"icons\"")) {
                    self.h.icons = host::parse_icons(&lines);
                    // A remote host's pictures come in the answer (`icons
                    // --data`); this machine's are read from their files.
                    let wanted = self
                        .h.icons
                        .iter()
                        .filter_map(|i| match (&i.kind, &i.data) {
                            (host::IconKind::Image(path), Some(data)) => Some((
                                crate::rail::icon_key(&self.h.name, path),
                                crate::chat::images::Source::Data(format!("data:;base64,{data}")),
                            )),
                            (host::IconKind::Image(path), None) if !self.h.tmux.is_remote() => {
                                Some((crate::rail::icon_key(&self.h.name, path), crate::chat::images::Source::File(path.clone())))
                            }
                            _ => None,
                        })
                        .collect();
                    let cli = self.h.cli.clone();
                    self.chat.images.want(wanted, cli.as_ref(), &self.events);
                }
            }
            Request::ProjectDraft { window } => match host::parse_draft(&lines) {
                Ok(draft) if self.overlay.is_none() && self.window(&window).is_some() => {
                    self.overlay =
                        Some(Overlay::Dialog(project_form("Save as project", None, &draft.name, &draft.path, &draft.command)));
                }
                Ok(_) => {}
                Err(why) => fail(self, why),
            },
            Request::ProjectSave | Request::ProjectRemove => {
                let key = if matches!(request, Request::ProjectSave) { "saved" } else { "removed" };
                match host::refusal(&lines, key) {
                    Some(why) => fail(self, why),
                    None => {
                        self.status = Some((if key == "saved" { "Project saved" } else { "Project removed" }.into(), false));
                        self.reload_projects();
                    }
                }
            }
            Request::Split => {
                if let Some(why) = host::refusal(&lines, "split") {
                    fail(self, why);
                }
                self.h.refresh_wanted = true;
            }
            Request::Fork { window, session } => match host::refusal(&lines, "forked") {
                Some(why) => fail(self, fork_refusal(&why)),
                None => self.show_fork(&window, session.as_deref(), &lines),
            },
            Request::ProjectOpen { session } => match host::refusal(&lines, "opened") {
                Some(why) => fail(self, why),
                None => self.show_made(&session, &lines, "opened"),
            },
            Request::TagSave { put_on } => match host::refusal(&lines, "saved") {
                Some(why) => fail(self, why),
                None => {
                    let id = host::find(&lines, "saved")
                        .and_then(|o| o.get("id").and_then(|v| v.as_str()).map(str::to_string))
                        .filter(|id| host::is_safe_id(id));
                    if let (Some(window), Some(id)) = (put_on, id) {
                        if let Some(w) = self.window(&window) {
                            let mut ids = w.tags.clone();
                            if !ids.contains(&id) {
                                ids.push(id);
                            }
                            self.set_window_tags(&window, ids);
                        }
                    }
                    self.reload_tags();
                }
            },
            Request::TagRemove => match host::refusal(&lines, "removed") {
                Some(why) => fail(self, why),
                None => {
                    self.reload_tags();
                    self.h.refresh_wanted = true;
                }
            },
            Request::Input { .. }
            | Request::Models { .. }
            | Request::Model { .. }
            | Request::Conversations { .. }
            | Request::Resume { .. }
            | Request::Reveal(_)
            | Request::Seen
            | Request::TakeWords { .. }
            | Request::FolderCreate { .. }
            | Request::GitHubList { .. }
            | Request::GitHubOne { .. }
            | Request::Restore
            | Request::RestoreOrder => {}
        }
    }

    // MARK: tmux commands

    /// Make `pane` its window's active pane, then bring the window up. The
    /// active pane is tmux's (every attached client sees the change), and
    /// it is what decides which agent the window's chat page shows.
    pub fn select_pane(&mut self, session: &str, window: &str, pane: &str) {
        if !tmux::is_id(pane, '%') {
            return;
        }
        // In a zoomed window, -Z zooms the chosen pane instead of giving
        // the window its panes back (measured on next-3.9: a plain
        // select-pane unzooms, -Z keeps it zoomed on the new pane).
        let zoom = if self.window_zoomed(window) { "-Z " } else { "" };
        self.command(format!("select-pane {zoom}-t {pane}"));
        self.select(session, Some(window));
    }

    pub fn select(&mut self, session: &str, window: Option<&str>) {
        if !tmux::is_id(session, '$') {
            return;
        }
        // A window of a host not in front: that host comes to the front
        // once the event at hand is done (`hosts.rs`).
        if !self.in_front() {
            self.pending_front = Some((self.h.name.clone(), session.to_string(), window.map(str::to_string)));
            return;
        }
        if self.split == crate::Split::Rail && self.own_client().is_none() {
            self.status = Some(("No content pane found: run attache-tui --content-only beside this one".into(), true));
        }
        self.grid_before_select(window);
        if let Some(window) = window.filter(|w| tmux::is_id(w, '@')) {
            self.hold_drawing(window);
            self.command(format!("select-window -t {window}"));
        }
        // Always, even within the session: it also makes this TUI's client
        // the one tmux sizes the window by (`claim_size`).
        if let Some(name) = self.own_client().map(|c| c.name.clone()).filter(|n| tmux::is_client_name(n)) {
            self.command(format!("switch-client -c {name} -t {session}"));
        }
    }

    /// Makes this TUI's own client the one tmux sizes the current window
    /// by. Under `window-size latest` (tmux's default) a window takes the
    /// size of the client most recently used on it, and nothing on a chat
    /// page goes through this client — keys go through attache-host,
    /// choosing a window through the control client — so a window last
    /// used from a bigger terminal or the phone stayed that size, bigger
    /// than the content half: a split window's pages could not line up and
    /// fell back to one page, where Zoom and Restore showed nothing (the
    /// owner, 2026-12-12: the window was 288x77 in a 195x57 content half).
    /// Measured on next-3.9 with two clients: `select-window` from another
    /// client and `refresh-client` leave the size alone; `switch-client -c
    /// <client> -t <its own session>` makes that client the latest, and
    /// the window takes its size. No option is changed.
    pub fn claim_size(&mut self) {
        let Some(session) = self.current_session().filter(|s| tmux::is_id(s, '$')) else { return };
        if let Some(name) = self.own_client().map(|c| c.name.clone()).filter(|n| tmux::is_client_name(n)) {
            self.command(format!("switch-client -c {name} -t {session}"));
        }
    }

    /// The tags lit on the rail, which a window made here is given; none
    /// for All and Untagged.
    pub fn lit_tags(&self) -> Vec<String> {
        match &self.h.tag_filter {
            crate::tag_filter::TagFilter::Tags(ids) => ids.iter().filter(|i| host::is_safe_id(i)).cloned().collect(),
            _ => Vec::new(),
        }
    }

    /// A window's tags are on attache-host's cards (issue #51); the change
    /// comes back to every client, this one included, as a `cards` line.
    pub fn set_window_tags(&mut self, window: &str, ids: Vec<String>) {
        if !tmux::is_id(window, '@') {
            return;
        }
        let kept: Vec<String> = ids.into_iter().filter(|i| host::is_safe_id(i)).collect();
        let joined = kept.join(",");
        let mut args = vec!["tag", "window", window];
        if !joined.is_empty() {
            args.push(&joined);
        }
        self.cli_run(args, Request::TagWindow);
    }

    /// Hiding sends tmux nothing about hiding — at most a `select-window`
    /// for the row to move to — and kills nothing. A session's last visible
    /// window is never hidden: there would be no row left to get it back by.
    fn hide(&mut self, session: &str, window: &str) {
        let visible: Vec<String> = self
            .h.windows
            .iter()
            .filter(|w| w.session == session && !self.h.hidden.contains(&w.id) && w.id != window)
            .map(|w| w.id.clone())
            .collect();
        if visible.is_empty() {
            self.status = Some(("The session's last visible window stays".into(), true));
            return;
        }
        self.h.hidden.insert(window.to_string());
        if self.current_window().map(|w| w.id.as_str()) == Some(window) {
            self.h.hiding_active = Some(window.to_string());
            // The next window along, or the one before when it was last.
            let all: Vec<&str> = self.h.windows.iter().filter(|w| w.session == session).map(|w| w.id.as_str()).collect();
            let at = all.iter().position(|w| *w == window).unwrap_or(0);
            let next = all[at + 1..]
                .iter()
                .chain(all[..at].iter().rev())
                .find(|w| visible.iter().any(|v| v == *w))
                .map(|w| w.to_string());
            if let Some(next) = next {
                self.select(session, Some(&next));
            }
        }
    }

}

fn color_choice(selected: &str) -> Choice {
    let names: Vec<String> = host::TAG_COLORS.iter().map(|c| c.to_string()).collect();
    let colors: Vec<Color> = host::TAG_COLORS.iter().map(|c| host::tag_color(c)).collect();
    let selected = names.iter().position(|n| n == selected).unwrap_or(0);
    Choice { label: "Color".into(), names, selected, colors }
}

fn project_form(title: &str, id: Option<String>, name: &str, path: &str, command: &str) -> Dialog {
    let mut d = Dialog::new(title, Purpose::SaveProject { id });
    d.message = vec!["A folder and the command to start in it. An empty command is a plain shell.".into()];
    d.fields.push(Field::new("Name", name));
    d.fields.push(Field::new("Folder", path));
    d.fields.push(Field::new("Command", command));
    d.confirm = "Save".into();
    d.ready()
}

fn new_folder_form(form: crate::NewFolder) -> Dialog {
    let mut d = Dialog::new("New folder", Purpose::NewFolder(form.clone()));
    d.message = vec!["Makes the folder and opens a window in it, running what you pick.".into()];
    d.fields.push(Field::new("Name", form.name));
    let mut inside = Field::new("Inside", form.inside);
    inside.offers = form.places;
    d.fields.push(inside);
    let mut names: Vec<String> = form.commands.iter().map(|c| elided(c, 40)).collect();
    names.push("a shell, nothing else".into());
    d.choice = Some(Choice { label: "Start".into(), selected: form.start.min(names.len() - 1), names, colors: Vec::new() });
    d.note = Some(|d| {
        let name = if d.field(0).is_empty() { "…" } else { d.field(0) };
        let place = d.field(1).trim_end_matches('/');
        if d.busy { format!("Creating {place}/{name} …") } else { format!("Creates {place}/{name}") }
    });
    d.confirm = "Create".into();
    d.ready()
}

fn elided(text: &str, most: usize) -> String {
    if text.chars().count() <= most { text.into() } else { text.chars().take(most - 1).chain(['…']).collect() }
}

/// A folder of this machine with `~` for the home folder.
fn with_tilde(path: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    match path.strip_prefix(&home) {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => format!("~{rest}"),
        _ => path.to_string(),
    }
}

/// The folder for a menu hint: `~` for the home folder, and at most 36
/// characters — the end of a path is the part that tells projects apart.
fn short_path(path: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let path = if !home.is_empty() && path.starts_with(&home) { format!("~{}", &path[home.len()..]) } else { path.to_string() };
    let chars: Vec<char> = path.chars().collect();
    if chars.len() <= 36 { path } else { format!("…{}", chars[chars.len() - 35..].iter().collect::<String>()) }
}

/// "1 conversation", "19 conversations".
fn conversations(n: usize) -> String {
    if n == 1 { "1 conversation".into() } else { format!("{n} conversations") }
}
