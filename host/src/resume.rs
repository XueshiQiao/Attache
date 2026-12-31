//! `attache-host conversations <%pane>`: the saved conversations the agent in
//! a pane can go back to, newest first. `attache-host resume <%pane> --to
//! <id>`: makes that agent go back to one.
//!
//! Which ones: those of the folder the agent is in, as each agent's own
//! `/resume` list opens on. Claude's are the transcripts in its folder for
//! that project; what its list leaves out is left out here too, compared
//! with 2.1.358 on made-up transcripts, 2026-12-31: those of `claude -p` and
//! the SDK (`entrypoint` `sdk-…`) and those that began with `/loop`. A title
//! is, in its order, the name the person gave, Claude's own, the last thing
//! the person said, the first. agy's are the ones the person typed in
//! (`history.jsonl`, which `agy -p` does not write to) that `agy
//! conversations list` still has.
//!
//! **Resuming types `/resume <id>`, never the list's keys.** Both agents take
//! the id (Claude Code's docs, commands; agy 1.6.6), so no picker is opened
//! and no key can land on the wrong row. Whether it happened is read from
//! the agent's own record of which conversation it is on — Claude's session
//! file, agy's presence lock — since on success neither prints anything, nor
//! writes a word about it in either transcript.

use crate::agents::{agy_transcript, claude_transcript, discover, Agent};
use crate::chat::{Item, Transcript};
use crate::claude_transcript::ClaudeTranscript;
use crate::fsutil::{safe_id, Lock};
use crate::host::RealHost;
use crate::{input, model, paths, screen, time, tmux};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The most conversations listed, the newest.
const MOST_LISTED: usize = 300;
/// How far into a transcript its first message is looked for.
const HEAD_BYTES: u64 = 256 * 1024;
/// How much of a transcript's end is read for its title. Claude writes the
/// title again near the end each time it is opened or left; a long tool
/// result can still push it out of the first of these.
const TAIL_BYTES: [u64; 2] = [64 * 1024, 1024 * 1024];
/// How long the agent has to load a conversation. The largest transcript
/// here is 372 MB.
const LOADING_TIME: Duration = Duration::from_secs(30);

#[derive(Debug, PartialEq)]
pub(crate) struct SavedConversation {
    conversation_id: String,
    pub(crate) title_text: String,
    /// When it last moved, epoch seconds.
    moved_at: u64,
    branch_name: Option<String>,
}

// MARK: the list

pub fn run_list(args: &[String]) -> i32 {
    let [pane_id] = args else { return list_usage() };
    if !screen::is_pane(pane_id) {
        return list_usage();
    }
    match list_conversations(pane_id) {
        Ok(list_line) => {
            println!("{list_line}");
            0
        }
        Err(why_not) => {
            println!("{}", json!({ "conversations": null, "why": why_not }));
            1
        }
    }
}

fn list_usage() -> i32 {
    eprintln!("Usage: attache-host conversations <%pane>");
    2
}

fn list_conversations(pane_id: &str) -> Result<Value, &'static str> {
    let all_agents = discover(&RealHost, None);
    let this_agent = all_agents.iter().find(|one_agent| one_agent.pane.id == pane_id).ok_or("no_agent")?;
    let saved_list = match this_agent.kind {
        "claude" => claude_saved(&claude_folder(this_agent).ok_or("no_agent")?),
        "agy" => agy_saved(&this_agent.pane.path)?,
        _ => return Err("not_supported"),
    };
    let list_rows: Vec<Value> = saved_list
        .iter()
        .map(|saved_one| {
            let on_it = all_agents
                .iter()
                .find(|one_agent| one_agent.kind == this_agent.kind && one_agent.conversation.as_deref() == Some(&saved_one.conversation_id));
            // Open in another pane: going there is what the person wants,
            // since two agents on one conversation do not see each other's
            // work (Claude's own warning).
            let open_in = on_it
                .filter(|one_agent| one_agent.pane.id != pane_id)
                .map(|one_agent| json!({ "pane": one_agent.pane.id, "window": one_agent.pane.window_id }));
            json!({
                "id": saved_one.conversation_id,
                "title": saved_one.title_text,
                "at": saved_one.moved_at,
                "branch": saved_one.branch_name,
                "here": on_it.is_some_and(|one_agent| one_agent.pane.id == pane_id),
                "open": open_in,
            })
        })
        .collect();
    Ok(json!({ "kind": this_agent.kind, "conversations": list_rows }))
}

/// Claude's folder of transcripts for the project the agent is in.
fn claude_folder(this_agent: &Agent) -> Option<PathBuf> {
    let current_file = this_agent.transcript.as_ref().map(PathBuf::from);
    let any_file = current_file.or_else(|| this_agent.cwd.as_ref().map(|work_folder| claude_transcript(work_folder, "x")))?;
    any_file.parent().map(Path::to_path_buf)
}

fn epoch_seconds(system_time: SystemTime) -> u64 {
    system_time.duration_since(UNIX_EPOCH).map_or(0, |since_epoch| since_epoch.as_secs())
}

pub(crate) fn claude_saved(project_folder: &Path) -> Vec<SavedConversation> {
    let mut transcript_files: Vec<(u64, PathBuf)> = fs::read_dir(project_folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|dir_entry| dir_entry.path())
        .filter(|file_path| file_path.extension().is_some_and(|file_suffix| file_suffix == "jsonl"))
        .filter_map(|file_path| Some((epoch_seconds(fs::metadata(&file_path).ok()?.modified().ok()?), file_path)))
        .collect();
    transcript_files.sort_by(|left_file, right_file| right_file.cmp(left_file));
    transcript_files.truncate(MOST_LISTED);
    let mut saved_list: Vec<SavedConversation> =
        transcript_files.iter().filter_map(|(modified_at, file_path)| claude_one(file_path, *modified_at)).collect();
    saved_list.sort_by_key(|saved_one| std::cmp::Reverse(saved_one.moved_at));
    saved_list
}

/// What a list calls the conversation in this transcript.
pub(crate) fn claude_title(file_path: &Path) -> Option<String> {
    claude_one(file_path, 0).map(|saved_one| saved_one.title_text)
}

/// What the end of a transcript says about it.
#[derive(Default)]
struct TranscriptEnd {
    own_name: Option<String>,
    ai_title: Option<String>,
    last_said: Option<String>,
    branch_name: Option<String>,
    moved_at: Option<u64>,
    has_answer: bool,
}

fn claude_end(file_path: &Path, window_bytes: u64) -> Option<TranscriptEnd> {
    let mut transcript_file = File::open(file_path).ok()?;
    let read_from = transcript_file.metadata().ok()?.len().saturating_sub(window_bytes);
    transcript_file.seek(SeekFrom::Start(read_from)).ok()?;
    let mut tail_bytes = Vec::new();
    transcript_file.read_to_end(&mut tail_bytes).ok()?;
    let tail_text = String::from_utf8_lossy(&tail_bytes);
    let mut found_end = TranscriptEnd::default();
    // The first piece may be the rest of a line cut by the window.
    for record_line in tail_text.split('\n').skip(usize::from(read_from > 0)).filter(|one_line| !one_line.is_empty()) {
        let was_said = record_line.contains("\"type\":\"user\"") || record_line.contains("\"type\":\"assistant\"");
        let names_it = ["\"custom-title\"", "\"ai-title\"", "\"last-prompt\""].iter().any(|record_kind| record_line.contains(record_kind));
        if !was_said && !names_it {
            continue;
        }
        let Ok(record_value) = serde_json::from_str::<Value>(record_line) else { continue };
        let text_of = |key_name: &str| record_value[key_name].as_str().map(on_one_line).filter(|found_text| !found_text.is_empty());
        match record_value["type"].as_str() {
            Some("custom-title") => found_end.own_name = text_of("customTitle"),
            Some("ai-title") => found_end.ai_title = text_of("aiTitle").or(found_end.ai_title),
            Some("last-prompt") => found_end.last_said = text_of("lastPrompt").or(found_end.last_said),
            Some(record_kind @ ("user" | "assistant")) => {
                found_end.has_answer |= record_kind == "assistant";
                found_end.branch_name = text_of("gitBranch").or(found_end.branch_name);
                found_end.moved_at = record_value["timestamp"].as_str().and_then(time::parse_iso).or(found_end.moved_at);
            }
            _ => {}
        }
    }
    Some(found_end)
}

fn claude_one(file_path: &Path, modified_at: u64) -> Option<SavedConversation> {
    let conversation_id = file_path.file_stem()?.to_str().filter(|file_stem| safe_id(file_stem))?.to_owned();
    let mut found_end = claude_end(file_path, TAIL_BYTES[0])?;
    if found_end.own_name.is_none() && found_end.ai_title.is_none() {
        found_end = claude_end(file_path, TAIL_BYTES[1])?;
    }
    let end_title = found_end.own_name.or(found_end.ai_title).or(found_end.last_said);
    let (started_by, first_said) = claude_start(file_path, end_title.is_some())?;
    let is_command = |said_text: &String| said_text.starts_with('/');
    let by_program = started_by.is_some_and(|entry_point| entry_point.starts_with("sdk-"));
    let is_loop = first_said.as_ref().is_some_and(|said_text| said_text == "/loop" || said_text.starts_with("/loop "));
    if by_program || is_loop {
        return None;
    }
    // Opened and left again, with nothing but commands in it.
    let only_commands = first_said.as_ref().is_none_or(is_command) && !found_end.has_answer;
    let title_text = end_title.or(first_said.filter(|_| !only_commands))?;
    Some(SavedConversation { conversation_id, title_text, moved_at: found_end.moved_at.unwrap_or(modified_at), branch_name: found_end.branch_name })
}

/// From a transcript's beginning: who started it (`entrypoint`), and what the
/// person said first, read by what reads the conversation itself, which knows
/// a command from the bookkeeping around it. With no title to go by, a
/// command is passed over for the first real message, where there is one.
fn claude_start(file_path: &Path, has_title: bool) -> Option<(Option<String>, Option<String>)> {
    let mut started_by = None;
    let mut first_said: Option<String> = None;
    let mut row_reader = ClaudeTranscript::new();
    let mut rows_seen = 0;
    let head_reader = BufReader::new(File::open(file_path).ok()?.take(HEAD_BYTES));
    for line_bytes in head_reader.split(b'\n').map_while(Result::ok) {
        let record_line = String::from_utf8_lossy(&line_bytes);
        if started_by.is_none() && record_line.contains("\"entrypoint\"") {
            let record_value: Value = serde_json::from_str(&record_line).unwrap_or_default();
            started_by = record_value["entrypoint"].as_str().map(str::to_owned);
        }
        if !record_line.contains("\"type\":\"user\"") && !record_line.contains("local_command") {
            continue;
        }
        row_reader.accept(&record_line);
        for one_row in &row_reader.items()[rows_seen..] {
            let Item::User { text: said_text, .. } = one_row else { continue };
            let said_text = on_one_line(said_text);
            match &first_said {
                None => first_said = Some(said_text),
                Some(earlier_text) if earlier_text.starts_with('/') && !said_text.starts_with('/') => first_said = Some(said_text),
                Some(_) => {}
            }
        }
        rows_seen = row_reader.items().len();
        let is_enough = first_said.as_ref().is_some_and(|said_text| has_title || !said_text.starts_with('/'));
        if is_enough && started_by.is_some() {
            break;
        }
    }
    Some((started_by, first_said))
}

/// One line, no control characters, and no longer than a row can show.
fn on_one_line(any_text: &str) -> String {
    let word_list: Vec<&str> =
        any_text.split(|one_char: char| one_char.is_whitespace() || one_char.is_control()).filter(|one_word| !one_word.is_empty()).collect();
    word_list.join(" ").chars().take(200).collect()
}

fn agy_saved(work_folder: &str) -> Result<Vec<SavedConversation>, &'static str> {
    let history_text = fs::read_to_string(paths::home().join(".gemini/antigravity-cli/history.jsonl")).unwrap_or_default();
    let typed_here = agy_typed(&history_text, work_folder);
    if typed_here.is_empty() {
        return Ok(Vec::new());
    }
    let agy_program = model::binary("agy").ok_or("not_installed")?;
    let listed_text = model::output(&agy_program, &["conversations", "list", "--limit", "0"], "").ok_or("no_answer")?;
    let known_titles = agy_titles(&listed_text);
    let mut saved_list: Vec<SavedConversation> = typed_here
        .into_iter()
        .filter_map(|(conversation_id, (moved_at, last_said))| {
            let known_title = known_titles.get(&conversation_id)?;
            let title_text = if known_title.is_empty() { last_said } else { known_title.clone() };
            Some(SavedConversation { conversation_id, title_text, moved_at, branch_name: None })
        })
        .collect();
    saved_list.sort_by_key(|saved_one| std::cmp::Reverse(saved_one.moved_at));
    saved_list.truncate(MOST_LISTED);
    Ok(saved_list)
}

/// Each conversation typed in from this folder: when last, and what.
fn agy_typed(history_text: &str, work_folder: &str) -> HashMap<String, (u64, String)> {
    let mut typed_here: HashMap<String, (u64, String)> = HashMap::new();
    for history_line in history_text.lines() {
        let Ok(history_entry) = serde_json::from_str::<Value>(history_line) else { continue };
        let known_id = history_entry["conversationId"].as_str().filter(|entry_id| safe_id(entry_id));
        let (Some(conversation_id), Some(typed_ms)) = (known_id, history_entry["timestamp"].as_u64()) else { continue };
        if history_entry["workspace"].as_str() != Some(work_folder) {
            continue;
        }
        let newer_entry = (typed_ms / 1000, on_one_line(history_entry["display"].as_str().unwrap_or("")));
        let kept_entry = typed_here.entry(conversation_id.to_owned()).or_default();
        if newer_entry.0 >= kept_entry.0 {
            *kept_entry = newer_entry;
        }
    }
    typed_here
}

/// `agy conversations list`: a row per conversation, its columns two spaces
/// or more apart, the title last.
fn agy_titles(listed_text: &str) -> HashMap<String, String> {
    let mut known_titles = HashMap::new();
    for listed_row in listed_text.lines() {
        let mut row_rest = listed_row;
        let mut column_list = Vec::new();
        while column_list.len() < 4 {
            let Some((one_column, after_it)) = row_rest.split_once("  ") else { break };
            column_list.push(one_column);
            row_rest = after_it.trim_start();
        }
        // The heading's first column is `ID`, not one.
        if column_list.len() == 4 && column_list[0].len() == 36 && safe_id(column_list[0]) {
            known_titles.insert(column_list[0].to_owned(), on_one_line(row_rest));
        }
    }
    known_titles
}

// MARK: going back to one

/// Why not, and the agent's own words when it had some.
type NotResumed = (&'static str, Option<String>);

pub fn run_resume(args: &[String]) -> i32 {
    let [pane_id, option_name, conversation_id] = args else { return resume_usage() };
    if !screen::is_pane(pane_id) || option_name != "--to" || !safe_id(conversation_id) {
        return resume_usage();
    }
    match resume_conversation(pane_id, conversation_id) {
        Ok(()) => {
            println!("{}", json!({ "resumed": true }));
            0
        }
        Err((why_not, agent_words)) => {
            println!("{}", json!({ "resumed": false, "why": why_not, "said": agent_words }));
            if matches!(why_not, "tmux" | "busy") { 1 } else { 3 }
        }
    }
}

fn resume_usage() -> i32 {
    eprintln!("Usage: attache-host resume <%pane> --to <conversation>");
    2
}

fn resume_conversation(pane_id: &str, conversation_id: &str) -> Result<(), NotResumed> {
    let refuse_for = |why_not: &'static str| Err((why_not, None));
    let lock_path = paths::state_dir().join("input").join(format!("{}.lock", &pane_id[1..]));
    let Ok(Some(_pane_lock)) = Lock::acquire(&lock_path, Duration::from_secs(10)) else { return refuse_for("busy") };
    let all_agents = discover(&RealHost, None);
    let Some(this_agent) = all_agents.iter().find(|one_agent| one_agent.pane.id == pane_id) else { return refuse_for("no_agent") };
    let is_on_it = |one_agent: &Agent| one_agent.kind == this_agent.kind && one_agent.conversation.as_deref() == Some(conversation_id);
    if is_on_it(this_agent) {
        return Ok(());
    }
    if all_agents.iter().any(is_on_it) {
        return refuse_for("open");
    }
    let saved_file = match this_agent.kind {
        "claude" => claude_folder(this_agent).map(|project_folder| project_folder.join(format!("{conversation_id}.jsonl"))),
        "agy" => Some(agy_transcript(conversation_id)),
        _ => return refuse_for("not_supported"),
    };
    if !saved_file.is_some_and(|file_path| file_path.is_file()) {
        return refuse_for("no_such_conversation");
    }
    input::leave_copy_mode(pane_id);
    model::may_type_into(this_agent).map_err(|why_not| (why_not, None))?;

    let is_agy = this_agent.kind == "agy";
    let command_text = format!("/resume {conversation_id}");
    let earlier_answers = screen::resume_answers(&screen::capture(pane_id), is_agy);
    if tmux::run(&["send-keys", "-t", pane_id, "-l", "--", &command_text]).is_none() {
        return refuse_for("tmux");
    }
    let has_arrived = || screen::box_holds_only(&screen::capture(pane_id), is_agy, &command_text).then_some(());
    if model::wait(Duration::from_secs(3), has_arrived).is_none() {
        return refuse_for("enter_withheld");
    }
    if tmux::run(&["send-keys", "-t", pane_id, "Enter"]).is_none() {
        return refuse_for("tmux");
    }
    wait_until_resumed(pane_id, conversation_id, is_agy, &earlier_answers)
}

/// Waits for the agent to be on the conversation, to say why not, or to ask:
/// Claude can ask first whether a long one, left for long, is worth what
/// resuming it uses ("Resume this conversation?" in its docs, sessions).
/// That is the person's to answer, so it is left on the screen.
fn wait_until_resumed(pane_id: &str, conversation_id: &str, is_agy: bool, earlier_answers: &[String]) -> Result<(), NotResumed> {
    let give_up_at = Instant::now() + LOADING_TIME;
    let mut answered_at: Option<Instant> = None;
    let mut times_asking = 0;
    while Instant::now() < give_up_at {
        if discover(&RealHost, Some(pane_id)).first().and_then(|this_agent| this_agent.conversation.as_deref()) == Some(conversation_id) {
            return Ok(());
        }
        let screen_rows = screen::capture(pane_id);
        // One running in the background is opened with a line about it, so
        // a line alone is a no only when the conversation does not follow.
        if let Some(agent_words) = model::newer(earlier_answers, screen::resume_answers(&screen_rows, is_agy)) {
            if answered_at.get_or_insert_with(Instant::now).elapsed() > Duration::from_millis(1500) {
                return Err(("refused", Some(agent_words.chars().take(200).collect())));
            }
        }
        // Twice, since a screen caught while it is drawn can look like one.
        times_asking = if !is_agy && screen::waits_for_a_key(&screen_rows) { times_asking + 1 } else { 0 };
        if times_asking >= 2 {
            return Err(("asks", None));
        }
        thread::sleep(Duration::from_millis(100));
    }
    Err(("unconfirmed", None))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_transcript(record_lines: &[&str]) -> Option<SavedConversation> {
        let temp_folder = tempfile::tempdir().unwrap();
        let file_path = temp_folder.path().join("c-1.jsonl");
        fs::write(&file_path, record_lines.join("\n") + "\n").unwrap();
        claude_one(&file_path, 7)
    }

    fn said_by(role_name: &str, said_text: &str, entry_point: &str) -> String {
        json!({ "type": role_name, "uuid": said_text, "entrypoint": entry_point, "gitBranch": "main", "timestamp": "2026-12-31T03:04:05.000Z",
                "message": { "role": role_name, "content": said_text } })
        .to_string()
    }

    #[test]
    fn a_title_is_the_persons_then_claudes_then_what_was_said() {
        let (first_message, first_reply) = (said_by("user", "first words", "cli"), said_by("assistant", "ok", "cli"));
        let ai_title = r#"{"type":"ai-title","aiTitle":"By Claude"}"#;
        let own_name = r#"{"type":"custom-title","customTitle":"By me"}"#;
        let last_prompt = r#"{"type":"last-prompt","lastPrompt":"the\n newest"}"#;
        let title_of = |record_lines: &[&str]| read_transcript(record_lines).unwrap().title_text;
        assert_eq!(title_of(&[&first_message, &first_reply, own_name, ai_title, last_prompt]), "By me");
        assert_eq!(title_of(&[&first_message, &first_reply, ai_title, last_prompt]), "By Claude");
        assert_eq!(title_of(&[&first_message, &first_reply, last_prompt]), "the newest");
        let without_title = read_transcript(&[&first_message, &first_reply]).unwrap();
        let expected_one = SavedConversation {
            conversation_id: "c-1".into(),
            title_text: "first words".into(),
            moved_at: 1_798_686_245,
            branch_name: Some("main".into()),
        };
        assert_eq!(without_title, expected_one);
    }

    #[test]
    fn what_claudes_own_list_leaves_out_is_left_out() {
        let as_command = |command_name: &str, command_args: &str| {
            let command_text = format!(
                "<command-name>/{command_name}</command-name>\n<command-message>{command_name}</command-message>\n<command-args>{command_args}</command-args>"
            );
            said_by("user", &command_text, "cli")
        };
        let first_reply = said_by("assistant", "ok", "cli");
        assert!(read_transcript(&[&said_by("user", "hi", "sdk-cli"), &first_reply]).is_none());
        assert!(read_transcript(&[&said_by("user", "hi", "claude-desktop"), &first_reply]).is_some());
        assert!(read_transcript(&[&as_command("loop", "5m check"), &first_reply]).is_none());
        assert!(read_transcript(&[&as_command("clear", "")]).is_none(), "nothing was ever said in it");
        assert_eq!(read_transcript(&[&as_command("review", "the parser"), &first_reply]).unwrap().title_text, "/review the parser");
        // Begun by a `/clear`: named after what was said, not after that.
        let after_clear = read_transcript(&[&as_command("clear", ""), &said_by("user", "the work", "cli"), &first_reply]);
        assert_eq!(after_clear.unwrap().title_text, "the work");
        assert!(read_transcript(&[]).is_none());
    }

    #[test]
    fn a_title_behind_a_long_result_is_found() {
        let long_result = said_by("user", &"x".repeat(200 * 1024), "cli");
        let ai_title = r#"{"type":"ai-title","aiTitle":"Far back"}"#;
        assert_eq!(read_transcript(&[&said_by("user", "first", "cli"), ai_title, &long_result]).unwrap().title_text, "Far back");
    }

    #[test]
    fn agys_are_the_ones_typed_here_that_it_still_has() {
        let titled_id = "50eeaffa-f0ad-4765-a434-750a0f647d5d";
        let deleted_id = "ce850c7b-0000-4765-a434-750a0f647d5d";
        let untitled_id = "cc9fa44a-0000-4765-a434-750a0f647d5d";
        let history_line = |conversation_id: &str, typed_ms: u64, typed_text: &str, work_folder: &str| {
            json!({ "conversationId": conversation_id, "timestamp": typed_ms, "display": typed_text, "workspace": work_folder }).to_string()
        };
        let history_text = [
            history_line(titled_id, 2000, "one", "/w"),
            history_line(titled_id, 5000, "two", "/w"),
            history_line(deleted_id, 3000, "other", "/w"),
            history_line(untitled_id, 1, "x", "/v"),
            "{".into(),
        ]
        .join("\n");
        let typed_here = agy_typed(&history_text, "/w");
        assert_eq!(typed_here.len(), 2);
        assert_eq!(typed_here[titled_id], (5, "two".into()));
        let known_titles = agy_titles(&format!(
            "Saved conversations: 2 (total 1 GB)\n\nID                                    SIZE      MODIFIED          STATUS  TITLE\n{titled_id}  608.0 KB  2026-11-06 18:22  idle    A title  with  gaps\n{untitled_id}  3.1 MB    2026-11-06 18:39  idle    \n"
        ));
        assert_eq!(known_titles.len(), 2);
        assert_eq!((known_titles[titled_id].as_str(), known_titles[untitled_id].as_str()), ("A title with gaps", ""));
    }
}
