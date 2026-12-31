//! Going back to an earlier conversation from the page: the card over the
//! composer that lists them, opened by a bare `/resume` in the draft.
//!
//! The list and the switch are attache-host's (`conversations`, `resume`);
//! this file draws them and names commands. The agent's own list is a panel
//! in its terminal, which a page can only show as rows of text with arrow
//! keys under it, so it is never opened from here. Nothing here says the
//! conversation changed before the agent has: until then the card says it is
//! resuming, and the page changes when the agent's transcript does.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Color, Style};
use serde_json::Value;

use super::text::{bold, str_width, Ctx, Line, Run, Target};
use super::view::{cut, unix_now};
use crate::agents;
use crate::host::Request;
use crate::App;

/// Conversations listed at once.
const SHOWN_ROWS: usize = 10;
/// The heading, the search and the keys.
const OTHER_ROWS: usize = 3;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum CardAction {
    /// The conversation at this place in the list.
    Choose(usize),
    Resume,
    Close,
}

#[derive(Clone, Debug, PartialEq)]
struct SavedRow {
    conversation_id: String,
    title_text: String,
    moved_at: i64,
    branch_name: Option<String>,
    /// The one this pane is on.
    is_here: bool,
    /// The window and pane of another agent that is on it.
    open_in: Option<(String, String)>,
}

#[derive(Default)]
pub struct ResumeCard {
    /// None until attache-host answered.
    saved_rows: Option<Vec<SavedRow>>,
    search_text: String,
    /// Which of the ones the search lets through.
    chosen_place: usize,
    is_resuming: bool,
    note_text: Option<String>,
}

fn parse_rows(answer_lines: &[String]) -> Result<Vec<SavedRow>, String> {
    let host_answer = answer_lines
        .iter()
        .find_map(|answer_line| agents::object(answer_line))
        .ok_or("This host's attache-host is too old to list conversations")?;
    let Some(listed_rows) = host_answer.get("conversations").and_then(Value::as_array) else {
        return Err(reason_text(host_answer.get("why").and_then(Value::as_str).unwrap_or(""), None));
    };
    let text_of = |row_value: &Value, key_name: &str| row_value.get(key_name).and_then(Value::as_str).unwrap_or("").to_string();
    Ok(listed_rows
        .iter()
        .map(|row_value| SavedRow {
            conversation_id: text_of(row_value, "id"),
            title_text: text_of(row_value, "title"),
            moved_at: row_value.get("at").and_then(Value::as_i64).unwrap_or(0),
            branch_name: Some(text_of(row_value, "branch")).filter(|branch_name| !branch_name.is_empty()),
            is_here: row_value.get("here").and_then(Value::as_bool).unwrap_or(false),
            open_in: row_value
                .get("open")
                .filter(|open_value| open_value.is_object())
                .map(|open_value| (text_of(open_value, "window"), text_of(open_value, "pane"))),
        })
        .filter(|saved_row| !saved_row.conversation_id.is_empty())
        .collect())
}

/// attache-host's reasons, in words.
fn reason_text(why_not: &str, agent_words: Option<&str>) -> String {
    match why_not {
        "working" => "The agent is working; resume when its turn ends".into(),
        "draft" => "There is unsent text in the agent's own input box; clear it in the terminal first (Ctrl-] t)".into(),
        "open" => "It has just been opened in another window".into(),
        "no_such_conversation" => "That conversation is not there any more".into(),
        "refused" => agent_words.map_or_else(|| "The agent refused".into(), |said_text| format!("The agent said: {said_text}")),
        "unconfirmed" => "The agent did not open it in time; look at its terminal (Ctrl-] t)".into(),
        "not_supported" => "Only Claude and Antigravity can resume from here".into(),
        "not_installed" => "The agent's program was not found on this host".into(),
        "no_answer" => "The agent did not list its conversations; try again".into(),
        other_word => agents::refusal(other_word),
    }
}

impl ResumeCard {
    pub fn is_resuming(&self) -> bool {
        self.is_resuming
    }

    fn fill_rows(&mut self, parsed_rows: Result<Vec<SavedRow>, String>) {
        match parsed_rows {
            Ok(saved_rows) => {
                self.saved_rows = Some(saved_rows);
                self.choose_first();
            }
            Err(note_text) => self.note_text = Some(note_text),
        }
    }

    /// The rows every word of the search is in, by their places in the list.
    fn found_places(&self) -> Vec<usize> {
        let search_words: Vec<String> = self.search_text.split_whitespace().map(str::to_lowercase).collect();
        let is_found = |saved_row: &SavedRow| {
            let row_text = format!("{} {}", saved_row.title_text, saved_row.branch_name.as_deref().unwrap_or("")).to_lowercase();
            search_words.iter().all(|search_word| row_text.contains(search_word))
        };
        let saved_rows = self.saved_rows.as_deref().unwrap_or_default();
        saved_rows.iter().enumerate().filter(|(_, saved_row)| is_found(saved_row)).map(|(list_place, _)| list_place).collect()
    }

    fn chosen_row(&self) -> Option<&SavedRow> {
        let list_place = *self.found_places().get(self.chosen_place)?;
        self.saved_rows.as_ref()?.get(list_place)
    }

    /// The newest that is not the one already here, which is what "go back"
    /// most often means.
    fn choose_first(&mut self) {
        let saved_rows = self.saved_rows.as_deref().unwrap_or_default();
        self.chosen_place = self.found_places().iter().position(|list_place| !saved_rows[*list_place].is_here).unwrap_or(0);
    }

    fn search_for(&mut self, change_text: impl FnOnce(&mut String)) {
        change_text(&mut self.search_text);
        self.note_text = None;
        self.choose_first();
    }

    fn move_choice(&mut self, row_steps: isize) {
        let last_place = self.found_places().len().saturating_sub(1);
        self.chosen_place = self.chosen_place.saturating_add_signed(row_steps).min(last_place);
        self.note_text = None;
    }

    /// Where the search's next character goes, from the card's top left: the
    /// terminal's cursor is there, and with it an input method's candidates.
    pub fn caret_place(&self, card_width: usize) -> Option<(u16, u16)> {
        let is_typing = self.saved_rows.is_some() && !self.is_resuming;
        let caret_column = 4 + str_width(&self.search_text);
        is_typing.then_some((caret_column.min(card_width.saturating_sub(1)) as u16, 1))
    }

    /// The card, `card_width` cells wide, in at most `most_rows` rows.
    pub fn drawn_lines(&self, card_width: usize, most_rows: usize, draw_context: &mut Ctx, now_seconds: i64) -> Vec<Line> {
        let paint = draw_context.paint;
        let card_ground = paint.card();
        let (dim_style, accent_style) = (Style::new().fg(paint.dim()), Style::new().fg(paint.accent()));
        let close_button = |button_text: &str| Run::new(button_text, accent_style).on(Target::ResumeCard(CardAction::Close));
        let plain_row = |row_runs: Vec<Run>| card_row(row_runs, card_width, card_ground, None);
        let Some(saved_rows) = &self.saved_rows else {
            let said_run = match &self.note_text {
                Some(note_text) => Run::new(note_text.clone(), Style::new().fg(paint.amber())),
                None => Run::new("Looking for earlier conversations…", dim_style),
            };
            return vec![plain_row(vec![said_run]), plain_row(vec![close_button("Esc: Close")])];
        };

        let found_places = self.found_places();
        let mut card_lines = Vec::new();
        let count_text = if found_places.is_empty() { String::new() } else { format!("  {} of {}", self.chosen_place + 1, found_places.len()) };
        card_lines.push(plain_row(vec![Run::new("Resume a conversation", bold(Style::new())), Run::new(count_text, dim_style)]));
        let search_run = match self.search_text.as_str() {
            "" => Run::new("type to search", Style::new().fg(paint.faint())),
            search_text => Run::new(search_text, Style::new()),
        };
        card_lines.push(plain_row(vec![Run::new("⌕ ", accent_style), search_run]));

        let has_gap = most_rows > SHOWN_ROWS + OTHER_ROWS;
        let shown_count = SHOWN_ROWS.min(most_rows.saturating_sub(OTHER_ROWS).max(1)).min(found_places.len());
        let first_shown = self.chosen_place.saturating_sub(shown_count / 2).min(found_places.len() - shown_count);
        for (found_index, list_place) in found_places.iter().enumerate().skip(first_shown).take(shown_count) {
            card_lines.push(self.saved_line(&saved_rows[*list_place], *list_place, found_index == self.chosen_place, card_width, draw_context, now_seconds));
        }
        if found_places.is_empty() {
            let empty_text = if saved_rows.is_empty() { "No earlier conversation in this folder" } else { "No conversation has these words" };
            card_lines.push(plain_row(vec![Run::new(empty_text, dim_style)]));
        }
        if has_gap {
            card_lines.push(plain_row(Vec::new()));
        }

        let enter_text = match self.chosen_row() {
            Some(saved_row) if saved_row.is_here => "Enter: Stay here",
            Some(saved_row) if saved_row.open_in.is_some() => "Enter: Go to its window",
            _ => "Enter: Resume",
        };
        let key_runs = match &self.note_text {
            _ if self.is_resuming => vec![Run::new("Resuming; waiting for the agent to open it…", dim_style)],
            Some(note_text) => vec![Run::new(note_text.clone(), Style::new().fg(paint.amber()))],
            None => vec![
                Run::new("↑↓ choose   ", dim_style),
                Run::new(enter_text, bold(accent_style)).on(Target::ResumeCard(CardAction::Resume)),
                Run::new("   ", dim_style),
                close_button(if self.search_text.is_empty() { "Esc: Close" } else { "Esc: Clear the search" }),
            ],
        };
        card_lines.push(plain_row(key_runs));
        card_lines
    }

    /// One conversation: its title, and at the right where it is or when it
    /// last moved.
    fn saved_line(&self, saved_row: &SavedRow, list_place: usize, is_chosen: bool, card_width: usize, draw_context: &mut Ctx, now_seconds: i64) -> Line {
        let paint = draw_context.paint;
        let dim_style = Style::new().fg(paint.dim());
        let is_wide = card_width >= 70;
        // Faint is lost on the chosen row's ground.
        let branch_style = if is_chosen { dim_style } else { Style::new().fg(paint.faint()) };
        let mut side_runs = Vec::new();
        if saved_row.is_here {
            side_runs.push(Run::new("● here now", Style::new().fg(paint.green())));
        } else {
            if saved_row.open_in.is_some() {
                side_runs.push(Run::new(if is_wide { "open in another window" } else { "open" }, Style::new().fg(paint.accent())));
            } else if let Some(branch_name) = saved_row.branch_name.as_ref().filter(|_| is_wide) {
                side_runs.push(Run::new(crate::rail::truncate_end(branch_name, 24), branch_style));
            }
            let age_text = crate::github::ago(saved_row.moved_at, now_seconds);
            let space_before = if side_runs.is_empty() { "" } else { "  " };
            side_runs.push(Run::new(format!("{space_before}{age_text:>3}"), dim_style));
        }
        let side_width: usize = side_runs.iter().map(Run::width).sum();
        // The indent, the mark, a gap before the side and a cell after it.
        let title_room = card_width.saturating_sub(2 + 2 + 2 + side_width + 1);
        let title_style = if is_chosen { bold(Style::new()) } else { Style::new() };
        // A title can hold a placeholder of the guard's: the page shows the value.
        let title_runs = cut(draw_context.apply(vec![Run::new(saved_row.title_text.clone(), title_style)]), title_room);
        let title_width: usize = title_runs.iter().map(Run::width).sum();
        let mut row_runs = vec![Run::new(if is_chosen { "❯ " } else { "  " }, Style::new().fg(paint.accent()))];
        row_runs.extend(title_runs);
        row_runs.push(Run::new(" ".repeat(title_room.saturating_sub(title_width) + 2), Style::new()));
        row_runs.extend(side_runs);
        let row_ground = if is_chosen { paint.selection() } else { paint.card() };
        card_row(row_runs, card_width, row_ground, Some(Target::ResumeCard(CardAction::Choose(list_place))))
    }
}

/// A row of the card on one ground, filled to its width; with a target, the
/// whole of it answers a click and the pointer.
fn card_row(row_runs: Vec<Run>, card_width: usize, row_ground: Color, row_target: Option<Target>) -> Line {
    let mut all_runs = vec![Run::new("  ", Style::new())];
    all_runs.extend(row_runs);
    all_runs = cut(all_runs, card_width);
    let used_width: usize = all_runs.iter().map(Run::width).sum();
    all_runs.push(Run::new(" ".repeat(card_width.saturating_sub(used_width)), Style::new()));
    for one_run in &mut all_runs {
        one_run.copy = false;
        one_run.style = one_run.style.bg(row_ground);
        if row_target.is_some() {
            one_run.target = row_target.clone();
        }
    }
    Line::of(all_runs)
}

impl super::Page {
    /// Whether a card of this page's own is over the composer; its keys are
    /// the card's then.
    pub fn has_card(&self) -> bool {
        self.tuner.is_some() || self.resume_card.is_some()
    }

    pub fn close_cards(&mut self) {
        self.tuner = None;
        self.resume_card = None;
    }

    /// The rows of the card that is open; none when none is.
    pub fn card_lines(&self, card_width: usize, most_rows: usize, draw_context: &mut Ctx, drawn_at: std::time::Instant) -> Option<Vec<Line>> {
        if let Some(resume_card) = &self.resume_card {
            return Some(resume_card.drawn_lines(card_width, most_rows, draw_context, unix_now()));
        }
        self.tuner.as_ref().map(|tuner_card| tuner_card.lines(card_width, most_rows, draw_context.paint, drawn_at))
    }
}

impl App {
    /// Opens the card on this pane's page and asks the host for the list.
    pub fn open_resume_card(&mut self, pane_id: &str) {
        let host_cli = self.h.cli.clone();
        let Some(this_page) = self.h.chat.pages.get_mut(pane_id) else { return };
        let can_resume = this_page.agent.as_ref().is_some_and(|this_agent| this_agent.is_followed());
        this_page.notice = None;
        if this_page.tuner.as_ref().is_some_and(|tuner_card| tuner_card.switching()) {
            return;
        }
        if !can_resume {
            this_page.notice = Some(reason_text("not_supported", None));
            return;
        }
        let Some(host_cli) = host_cli else {
            this_page.notice = Some("attache-host is not on this host yet, so there is no list".into());
            return;
        };
        this_page.close_cards();
        this_page.resume_card = Some(ResumeCard::default());
        host_cli.run(vec!["conversations".into(), pane_id.to_string()], Request::Conversations { pane: pane_id.to_string() }, self.events.clone());
    }

    pub fn on_conversations(&mut self, pane_id: &str, host_result: Result<Vec<String>, String>) {
        let Some(this_page) = self.h.chat.pages.get_mut(pane_id) else { return };
        if let Some(resume_card) = &mut this_page.resume_card {
            resume_card.fill_rows(parse_rows(&host_result.unwrap_or_default()));
        }
    }

    pub fn do_card_action(&mut self, pane_id: &str, card_action: CardAction) {
        let Some(this_page) = self.h.chat.pages.get_mut(pane_id) else { return };
        let Some(resume_card) = this_page.resume_card.as_mut() else { return };
        match card_action {
            CardAction::Close if !resume_card.search_text.is_empty() && !resume_card.is_resuming => resume_card.search_for(String::clear),
            // Resuming, this only puts the card away; the agent goes on.
            CardAction::Close => this_page.resume_card = None,
            _ if resume_card.is_resuming => {}
            CardAction::Choose(list_place) => {
                let Some(found_index) = resume_card.found_places().iter().position(|found_place| *found_place == list_place) else { return };
                // A click on the one already chosen is the Enter.
                if found_index == resume_card.chosen_place {
                    return self.do_card_action(pane_id, CardAction::Resume);
                }
                resume_card.chosen_place = found_index;
                resume_card.note_text = None;
            }
            CardAction::Resume => {
                let Some(chosen_row) = resume_card.chosen_row().cloned() else { return };
                if chosen_row.is_here {
                    this_page.resume_card = None;
                    return;
                }
                if let Some((window_id, other_pane)) = chosen_row.open_in {
                    this_page.resume_card = None;
                    if let Some(session_id) = self.window(&window_id).map(|its_window| its_window.session.clone()) {
                        self.select_pane(&session_id, &window_id, &other_pane);
                    }
                    return;
                }
                let Some(host_cli) = self.h.cli.clone() else {
                    resume_card.note_text = Some(agents::refusal("unreachable"));
                    return;
                };
                resume_card.is_resuming = true;
                let host_arguments = vec!["resume".into(), pane_id.to_string(), "--to".into(), chosen_row.conversation_id];
                host_cli.run(host_arguments, Request::Resume { pane: pane_id.to_string() }, self.events.clone());
            }
        }
    }

    pub fn on_resumed(&mut self, pane_id: &str, host_result: Result<Vec<String>, String>) {
        let Some(this_page) = self.h.chat.pages.get_mut(pane_id) else { return };
        let host_answer = host_result.unwrap_or_default().iter().find_map(|answer_line| agents::object(answer_line)).unwrap_or_default();
        if host_answer.get("resumed").and_then(Value::as_bool) == Some(true) {
            this_page.resume_card = None;
            return;
        }
        let why_not = host_answer.get("why").and_then(Value::as_str).unwrap_or("unreachable");
        if why_not == "asks" {
            // Its question is on its screen, which the page shows next.
            this_page.resume_card = None;
            this_page.notice = Some("The agent asks something before it resumes this one; answer it here".into());
            return;
        }
        let note_text = reason_text(why_not, host_answer.get("said").and_then(Value::as_str));
        match &mut this_page.resume_card {
            Some(resume_card) => {
                resume_card.is_resuming = false;
                resume_card.note_text = Some(note_text);
            }
            None => this_page.notice = Some(note_text),
        }
    }

    /// A key while the card is open; every one is the card's.
    pub fn resume_card_key(&mut self, pane_id: &str, key_event: &KeyEvent) {
        let Some(resume_card) = self.h.chat.pages.get_mut(pane_id).and_then(|this_page| this_page.resume_card.as_mut()) else { return };
        let page_step = SHOWN_ROWS as isize;
        let with_control = key_event.modifiers.contains(KeyModifiers::CONTROL);
        let with_other = key_event.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::SUPER);
        match key_event.code {
            KeyCode::Esc => self.do_card_action(pane_id, CardAction::Close),
            _ if resume_card.is_resuming => {}
            KeyCode::Enter => self.do_card_action(pane_id, CardAction::Resume),
            KeyCode::Up => resume_card.move_choice(-1),
            KeyCode::Down => resume_card.move_choice(1),
            KeyCode::PageUp => resume_card.move_choice(-page_step),
            KeyCode::PageDown => resume_card.move_choice(page_step),
            KeyCode::Home => resume_card.move_choice(isize::MIN),
            KeyCode::End => resume_card.move_choice(isize::MAX),
            KeyCode::Backspace if !with_control => resume_card.search_for(|search_text| {
                search_text.pop();
            }),
            KeyCode::Char('u') if with_control => resume_card.search_for(String::clear),
            KeyCode::Char(typed_char) if !with_control && !with_other => resume_card.search_for(|search_text| search_text.push(typed_char)),
            _ => {}
        }
    }

    /// The wheel over the card's rows moves the choice; false when it is not
    /// over them, and is the conversation's.
    pub fn scroll_card(&mut self, pane_id: &str, pointed_at: Option<&Target>, row_steps: isize) -> bool {
        if !matches!(pointed_at, Some(Target::ResumeCard(CardAction::Choose(_)))) {
            return false;
        }
        let Some(resume_card) = self.h.chat.pages.get_mut(pane_id).and_then(|this_page| this_page.resume_card.as_mut()) else { return false };
        if !resume_card.is_resuming {
            resume_card.move_choice(row_steps);
        }
        true
    }

    /// What was pasted while the card is open goes into its search; false
    /// when no card takes it.
    pub fn paste_into_card(&mut self, pane_id: &str, pasted_text: &str) -> bool {
        let Some(resume_card) = self.h.chat.pages.get_mut(pane_id).and_then(|this_page| this_page.resume_card.as_mut()) else { return false };
        if !resume_card.is_resuming {
            let one_line = pasted_text.split_whitespace().collect::<Vec<_>>().join(" ");
            resume_card.search_for(|search_text| search_text.push_str(&one_line));
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::text::Paint;
    use super::*;
    use alacritty_terminal::vte::ansi::Rgb;
    use std::collections::HashMap;

    const NOW_SECONDS: i64 = 1_000_000;

    fn listed_card() -> ResumeCard {
        let answer_line = r#"{"kind":"claude","conversations":[
            {"id":"a","title":"Tidy the build script","at":999700,"branch":"main","here":true,"open":null},
            {"id":"b","title":"看看列表怎么写，一个很长很长很长很长很长很长很长很长很长很长很长的标题","at":990000,"branch":"feature/x","here":false,"open":null},
            {"id":"c","title":"Mask ⟦ip:7f3a9c⟧ everywhere","at":900000,"branch":null,"here":false,"open":{"window":"@4","pane":"%7"}}]}"#
            .replace('\n', "");
        let mut resume_card = ResumeCard::default();
        resume_card.fill_rows(parse_rows(&[answer_line]));
        resume_card
    }

    fn drawn_text(resume_card: &ResumeCard, card_width: usize, most_rows: usize) -> Vec<String> {
        let known_values = HashMap::from([("⟦ip:7f3a9c⟧".to_string(), "192.0.2.1".to_string())]);
        let paint = Paint::new(Rgb { r: 220, g: 220, b: 220 }, Rgb { r: 20, g: 20, b: 24 }, true);
        let card_lines = resume_card.drawn_lines(card_width, most_rows, &mut Ctx::new(&known_values, paint), NOW_SECONDS);
        assert!(card_lines.len() <= most_rows, "{} rows of {most_rows}", card_lines.len());
        for card_line in &card_lines {
            assert_eq!(card_line.width(), card_width);
        }
        card_lines.iter().map(|card_line| card_line.runs.iter().map(|one_run| one_run.text.as_str()).collect()).collect()
    }

    #[test]
    fn it_opens_on_the_newest_that_is_not_here() {
        let resume_card = listed_card();
        assert_eq!(resume_card.chosen_row().unwrap().conversation_id, "b");
        let shown_rows = drawn_text(&resume_card, 100, 30);
        assert!(shown_rows[0].contains("2 of 3"));
        assert!(shown_rows[2].contains("Tidy the build script") && shown_rows[2].contains("● here now"));
        assert!(shown_rows[3].contains("❯ 看看列表怎么写") && shown_rows[3].contains("feature/x") && shown_rows[3].contains("2h"));
        // The value the guard hid, as everywhere on the page.
        assert!(shown_rows[4].contains("Mask 192.0.2.1 everywhere") && shown_rows[4].contains("open in another window"));
        assert!(shown_rows.last().unwrap().contains("Enter: Resume"));
    }

    #[test]
    fn it_fills_its_width_and_keeps_to_its_room() {
        for (card_width, most_rows) in [(100, 30), (60, 8), (30, 4), (21, 5)] {
            drawn_text(&listed_card(), card_width, most_rows);
            drawn_text(&ResumeCard::default(), card_width, most_rows);
        }
        let mut long_card = ResumeCard::default();
        let one_row = listed_card().saved_rows.unwrap()[1].clone();
        long_card.fill_rows(Ok(vec![one_row; 40]));
        long_card.move_choice(isize::MAX);
        let shown_rows = drawn_text(&long_card, 80, 30);
        assert_eq!(shown_rows.len(), SHOWN_ROWS + OTHER_ROWS + 1);
        assert!(shown_rows[0].contains("40 of 40") && shown_rows[SHOWN_ROWS + 1].contains('❯'), "the last one is in view: {shown_rows:#?}");
    }

    #[test]
    fn a_search_takes_every_word_and_either_case() {
        let mut resume_card = listed_card();
        resume_card.search_for(|search_text| search_text.push_str("SCRIPT tidy"));
        assert_eq!(resume_card.found_places(), [0]);
        resume_card.search_for(|search_text| *search_text = "列表".into());
        assert_eq!(resume_card.chosen_row().unwrap().conversation_id, "b");
        assert_eq!(resume_card.caret_place(80), Some((8, 1)));
        resume_card.search_for(|search_text| *search_text = "nowhere".into());
        assert!(resume_card.chosen_row().is_none());
        assert!(drawn_text(&resume_card, 80, 20)[2].contains("No conversation has these words"));
        resume_card.search_for(String::clear);
        assert_eq!(resume_card.found_places().len(), 3);
    }

    #[test]
    fn a_whole_row_answers_the_pointer() {
        let known_values = HashMap::new();
        let paint = Paint::new(Rgb { r: 220, g: 220, b: 220 }, Rgb { r: 20, g: 20, b: 24 }, true);
        let card_lines = listed_card().drawn_lines(80, 20, &mut Ctx::new(&known_values, paint), NOW_SECONDS);
        for (list_place, card_line) in card_lines[2..5].iter().enumerate() {
            let row_target = Some(Target::ResumeCard(CardAction::Choose(list_place)));
            assert!(card_line.runs.iter().all(|one_run| one_run.target == row_target));
        }
    }

    #[test]
    fn an_older_attache_host_is_said_to_be_one() {
        assert!(parse_rows(&[]).unwrap_err().contains("too old"));
        assert!(parse_rows(&[r#"{"conversations":null,"why":"not_installed"}"#.into()]).unwrap_err().contains("not found"));
        assert!(parse_rows(&[r#"{"kind":"agy","conversations":[]}"#.into()]).unwrap().is_empty());
    }
}
