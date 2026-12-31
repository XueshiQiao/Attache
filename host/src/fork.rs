//! `attache-host fork <%pane> [--before <key> | --through <key>] [--right |
//! --down | --window <$N>]`: a copy of the conversation the pane's agent is
//! on, opened beside the pane, below it, or as a window in that session. The
//! agent in the pane and its conversation are left alone. The rules are in
//! `docs/fork-conversation.md`.
//!
//! **The copy is written here, not by `claude --fork-session`** (measured on
//! 2.1.358, 2026-12-31): that one writes no transcript until something is
//! said in it, so a client has nothing to show; it cannot start from an
//! earlier message; and it is named like the original. The shape is the one
//! `/branch` writes: the messages under a new `sessionId`, each saying where
//! it came from in `forkedFrom`. Nothing in a message is changed, and the
//! order of its keys is kept: what is sent to the model is made from them,
//! and one byte that differs loses the prompt cache for all that follows. A
//! copy made so read back all 64,696 tokens its original had cached.

use crate::agents::{claude_transcript, discover, Agent, State};
use crate::chat::{Item, Said, Transcript};
use crate::claude_transcript::ClaudeTranscript;
use crate::host::{process_argv, RealHost};
use crate::projects::{fail, open_window, shell_words};
use crate::split::{fresh_command, open_beside};
use crate::{restore, resume, screen};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// Before a copy's title, so it is told from its original in every list.
const FORK_MARK: &str = "⑂ ";
/// What `claude --effort` takes (2.1.358, `--help`).
const EFFORT_LEVELS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

#[derive(Debug, PartialEq)]
enum CutPlace {
    /// Every finished turn.
    AllTurns,
    /// The turns before this message of the person's.
    Before(String),
    /// The turns up to the end of the one this is in.
    Through(String),
}

#[derive(Debug, PartialEq)]
enum OpenPlace {
    Right,
    Down,
    Window(String),
}

pub fn run(args: &[String]) -> i32 {
    let Some((pane_id, cut_place, open_place)) = parse_args(args) else {
        eprintln!("usage: attache-host fork <%pane> [--before <key> | --through <key>] [--right | --down | --window <$N>]");
        return 2;
    };
    match fork_conversation(&pane_id, &cut_place, &open_place) {
        Ok(answer_line) => {
            println!("{answer_line}");
            0
        }
        Err(why_not) => fail("forked", &why_not),
    }
}

fn parse_args(args: &[String]) -> Option<(String, CutPlace, OpenPlace)> {
    let (pane_id, more_words) = args.split_first().filter(|(first_word, _)| screen::is_pane(first_word))?;
    let (mut cut_place, mut open_place) = (None, None);
    let mut word_list = more_words.iter();
    while let Some(one_word) = word_list.next() {
        let mut next_value = || word_list.next().filter(|value_text| !value_text.is_empty()).cloned();
        let was_given = match one_word.as_str() {
            "--before" => cut_place.replace(CutPlace::Before(next_value()?)).is_some(),
            "--through" => cut_place.replace(CutPlace::Through(next_value()?)).is_some(),
            "--right" => open_place.replace(OpenPlace::Right).is_some(),
            "--down" => open_place.replace(OpenPlace::Down).is_some(),
            "--window" => open_place.replace(OpenPlace::Window(next_value().filter(|id_text| is_session_id(id_text))?)).is_some(),
            _ => return None,
        };
        if was_given {
            return None;
        }
    }
    Some((pane_id.clone(), cut_place.unwrap_or(CutPlace::AllTurns), open_place.unwrap_or(OpenPlace::Right)))
}

fn is_session_id(id_text: &str) -> bool {
    id_text.strip_prefix('$').is_some_and(|digit_text| !digit_text.is_empty() && digit_text.bytes().all(|one_byte| one_byte.is_ascii_digit()))
}

fn fork_conversation(pane_id: &str, cut_place: &CutPlace, open_place: &OpenPlace) -> Result<Value, String> {
    let all_agents = discover(&RealHost, Some(pane_id));
    let this_agent = all_agents.first().ok_or("no_agent")?;
    if this_agent.kind != "claude" {
        return Err("not_supported".into());
    }
    let source_path = this_agent.transcript.as_ref().map(PathBuf::from).filter(|file_path| file_path.is_file()).ok_or("nothing_said")?;
    let source_id = source_path.file_stem().and_then(|file_stem| file_stem.to_str()).ok_or("nothing_said")?.to_owned();
    let source_records = SourceRecords::read_file(&source_path).map_err(|read_error| format!("the conversation could not be read: {read_error}"))?;
    let is_unfinished = matches!(this_agent.state, State::Working | State::NeedsYou);
    let kept_lines = source_records.lines_to_keep(cut_place, is_unfinished)?;
    let has_turns = source_records.has_prompt(&kept_lines);
    let draft_text = match cut_place {
        CutPlace::Before(row_key) => source_records.prompt_texts.get(row_key).cloned(),
        // Nothing was said before the first message, so before it is a new
        // conversation; anywhere else it is nothing to copy.
        _ if !has_turns => return Err("nothing_said".into()),
        _ => None,
    };

    let start_argv = this_agent.pid.and_then(process_argv).unwrap_or_default();
    let mut command_words = fresh_command(this_agent.kind, &start_argv);
    let mut copy_path = None;
    let mut window_title = this_agent.kind.to_owned();
    if has_turns {
        let project_folder = source_path.parent().ok_or("nothing_said")?;
        let copy_id = new_uuid().map_err(|random_error| format!("no random data: {random_error}"))?;
        window_title = copy_title(this_agent, &source_path, project_folder);
        let new_path = project_folder.join(format!("{copy_id}.jsonl"));
        write_copy(&source_path, &new_path, &source_id, &copy_id, &kept_lines, &window_title)
            .map_err(|write_error| format!("the copy could not be written: {write_error}"))?;
        copy_path = Some(new_path);
        command_words = as_it_is_now(command_words, &source_records.said_last);
        command_words.extend(["--resume".into(), copy_id]);
    }

    let work_folder = folder_of(this_agent, &source_path);
    let command_line = shell_words(&command_words);
    let opened_ids = match open_place {
        OpenPlace::Right => open_beside(pane_id, false, &work_folder, Some(&command_line)),
        OpenPlace::Down => open_beside(pane_id, true, &work_folder, Some(&command_line)),
        OpenPlace::Window(session_id) => open_window(session_id, Path::new(&work_folder), &window_title, &command_line),
    };
    let (window_id, new_pane) = opened_ids.inspect_err(|_| {
        // The copy just written, which nothing will open.
        if let Some(new_path) = &copy_path {
            let _ = fs::remove_file(new_path);
        }
    })?;
    if matches!(open_place, OpenPlace::Window(_)) {
        // The window is there whether or not its tags could be written.
        let _ = restore::copy_window_tags(&this_agent.pane.window_id, &window_id);
    }
    let copy_id = copy_path.as_ref().and_then(|new_path| new_path.file_stem()).and_then(|file_stem| file_stem.to_str());
    Ok(json!({ "forked": true, "window": window_id, "pane": new_pane, "conversation": copy_id, "draft": draft_text, "command": command_line }))
}

/// The folder to start the copy in: the one whose transcripts the copy is
/// among, since `--resume` looks for it there. The agent may have changed
/// folder since it started.
fn folder_of(this_agent: &Agent, source_path: &Path) -> String {
    let known_folders = [this_agent.cwd.as_ref(), Some(&this_agent.pane.path)];
    let is_its_folder = |work_folder: &&String| claude_transcript(work_folder, "x").parent() == source_path.parent();
    let found_folder = known_folders.iter().copied().flatten().find(is_its_folder);
    found_folder.or(this_agent.cwd.as_ref()).unwrap_or(&this_agent.pane.path).clone()
}

/// The command line with the model and effort the conversation is on now, not
/// those it was started with: another model, or on most models another
/// effort, reads none of the cache. Claude goes back to the transcript's
/// model by itself, unless `--model` says another; the effort it does not
/// (both measured on 2.1.358). A `--model` that still names the model in use
/// stays, for what the transcript does not say (`opus[1m]`).
fn as_it_is_now(command_words: Vec<String>, said_last: &Said) -> Vec<String> {
    let used_model = said_last.switched_model.as_ref().or(said_last.model.as_ref()).map(|model_name| model_name.to_lowercase());
    let used_effort = said_last.switched_effort.as_ref().or(said_last.effort.as_ref()).map(|level_name| level_name.to_lowercase());
    let used_effort = used_effort.filter(|level_name| EFFORT_LEVELS.contains(&level_name.as_str()));
    let is_still_used = |flag_value: &str| {
        let plain_name = flag_value.split('[').next().unwrap_or(flag_value).to_lowercase();
        used_model.as_ref().is_none_or(|model_name| model_name.contains(&plain_name))
    };
    let mut kept_words = Vec::new();
    let mut word_list = command_words.into_iter();
    while let Some(one_word) = word_list.next() {
        let (flag_name, inline_value) = match one_word.split_once('=') {
            Some((flag_name, flag_value)) => (flag_name.to_owned(), Some(flag_value.to_owned())),
            None => (one_word.clone(), None),
        };
        let is_dropped = |flag_value: &str| match flag_name.as_str() {
            "--model" => !is_still_used(flag_value),
            _ => used_effort.is_some(),
        };
        if flag_name != "--model" && flag_name != "--effort" {
            kept_words.push(one_word);
            continue;
        }
        let next_value = if inline_value.is_none() { word_list.next() } else { None };
        let flag_value = inline_value.as_ref().or(next_value.as_ref()).cloned().unwrap_or_default();
        if !is_dropped(&flag_value) {
            kept_words.push(one_word);
            kept_words.extend(next_value);
        }
    }
    if let Some(level_name) = used_effort {
        kept_words.extend(["--effort".into(), level_name]);
    }
    kept_words
}

// MARK: the title

fn copy_title(this_agent: &Agent, source_path: &Path, project_folder: &Path) -> String {
    let source_title = this_agent.name.clone().or_else(|| resume::claude_title(source_path)).unwrap_or_else(|| "Claude".into());
    let taken_titles: HashSet<String> = resume::claude_saved(project_folder).into_iter().map(|saved_one| saved_one.title_text).collect();
    free_title(&source_title, &taken_titles)
}

fn free_title(source_title: &str, taken_titles: &HashSet<String>) -> String {
    let plain_title = source_title.trim_start_matches(FORK_MARK).trim();
    let first_title = format!("{FORK_MARK}{plain_title}");
    if !taken_titles.contains(&first_title) {
        return first_title;
    }
    (2..).map(|copy_number| format!("{first_title} {copy_number}")).find(|next_title| !taken_titles.contains(next_title)).unwrap_or(first_title)
}

// MARK: what is copied

/// A record of the conversation: one with a `uuid`, not a subagent's.
#[derive(Debug, Default)]
struct RecordHead {
    line_number: usize,
    record_id: String,
    parent_id: Option<String>,
    is_system: bool,
    /// The agent's last word in a turn.
    ends_turn: bool,
}

#[derive(Default)]
struct SourceRecords {
    record_heads: Vec<RecordHead>,
    /// What the person said that began a turn, by the key its row has.
    prompt_texts: HashMap<String, String>,
    said_last: Said,
}

impl SourceRecords {
    fn read_file(source_path: &Path) -> io::Result<SourceRecords> {
        let mut line_reader = BufReader::new(File::open(source_path)?);
        let mut line_bytes = Vec::new();
        let mut line_list = Vec::new();
        let mut row_reader = ClaudeTranscript::new();
        let mut line_number = 0;
        while line_reader.read_until(b'\n', &mut line_bytes)? > 0 {
            let record_line = String::from_utf8_lossy(&line_bytes);
            row_reader.accept(record_line.trim_end());
            line_list.extend(record_head(&record_line, line_number));
            line_bytes.clear();
            line_number += 1;
        }
        // What counts as the person speaking is decided by what makes the
        // rows a client was clicked on.
        let prompt_texts = row_reader.items().iter().filter_map(|one_row| match one_row {
            Item::User { key, text, queued: false, .. } => Some((key.clone(), text.clone())),
            _ => None,
        });
        Ok(SourceRecords { record_heads: line_list, prompt_texts: prompt_texts.collect(), said_last: row_reader.said() })
    }

    fn is_prompt(&self, record_index: usize) -> bool {
        self.prompt_texts.contains_key(&self.record_heads[record_index].record_id)
    }

    fn has_prompt(&self, kept_lines: &HashSet<usize>) -> bool {
        (0..self.record_heads.len()).any(|record_index| self.is_prompt(record_index) && kept_lines.contains(&self.record_heads[record_index].line_number))
    }

    /// The record a row came from. An answer's rows are its record's id and
    /// the block's place in it.
    fn find_row(&self, row_key: &str) -> Option<usize> {
        let place_of = |record_id: &str| self.record_heads.iter().position(|one_head| one_head.record_id == record_id);
        place_of(row_key).or_else(|| {
            let (record_id, block_place) = row_key.rsplit_once('-')?;
            block_place.parse::<usize>().ok()?;
            place_of(record_id)
        })
    }

    /// The lines the copy has, by their places in the file.
    fn lines_to_keep(&self, cut_place: &CutPlace, is_unfinished: bool) -> Result<HashSet<usize>, &'static str> {
        let record_count = self.record_heads.len();
        let place_by_id: HashMap<&str, usize> =
            self.record_heads.iter().enumerate().map(|(record_index, one_head)| (one_head.record_id.as_str(), record_index)).collect();
        let parent_of = |record_index: usize| {
            let parent_id = self.record_heads[record_index].parent_id.as_deref()?;
            // Only an earlier record: a loop would never end.
            place_by_id.get(parent_id).copied().filter(|parent_index| *parent_index < record_index)
        };
        let (end_index, last_index) = match cut_place {
            CutPlace::Before(row_key) => {
                let prompt_index = self.find_row(row_key).ok_or("no_such_message")?;
                if !self.is_prompt(prompt_index) {
                    return Err("not_a_prompt");
                }
                // What it was said after, which is not the record before it
                // when the person had gone back to an earlier point.
                (prompt_index, parent_of(prompt_index))
            }
            CutPlace::Through(row_key) => {
                let row_index = self.find_row(row_key).ok_or("no_such_message")?;
                let next_prompt = (row_index + 1..record_count).find(|record_index| self.is_prompt(*record_index));
                if next_prompt.is_none() && is_unfinished {
                    return Err("unfinished");
                }
                let end_index = next_prompt.unwrap_or(record_count);
                (end_index, end_index.checked_sub(1))
            }
            CutPlace::AllTurns => {
                let end_index = if is_unfinished { self.last_turn_end() } else { record_count };
                (end_index, end_index.checked_sub(1))
            }
        };

        let mut said_before = HashSet::new();
        let mut next_index = last_index;
        while let Some(record_index) = next_index {
            said_before.insert(record_index);
            next_index = parent_of(record_index);
        }
        let Some(first_index) = said_before.iter().min().copied() else { return Ok(HashSet::new()) };
        // What the person went back on: a message the last one does not come
        // after, and all that followed it. Claude takes up a transcript at
        // its last message, so one of these left in could be where the copy
        // goes on from. Before the first of the chain is what a compaction
        // put away, which stays for the page to show. Records that only lie
        // beside the chain, like the results of tools run together, stay.
        let mut left_out: HashSet<usize> = HashSet::new();
        for record_index in first_index..end_index {
            let was_left = parent_of(record_index).is_some_and(|parent_index| left_out.contains(&parent_index));
            if !said_before.contains(&record_index) && (was_left || self.is_prompt(record_index)) {
                left_out.insert(record_index);
            }
        }
        Ok((0..end_index).filter(|record_index| !left_out.contains(record_index)).map(|record_index| self.record_heads[record_index].line_number).collect())
    }

    /// Just after the last turn the agent finished, with what Claude writes
    /// about a turn once it is over.
    fn last_turn_end(&self) -> usize {
        let Some(last_word) = self.record_heads.iter().rposition(|one_head| one_head.ends_turn) else { return 0 };
        let after_word = &self.record_heads[last_word + 1..];
        last_word + 1 + after_word.iter().take_while(|one_head| one_head.is_system).count()
    }
}

fn record_head(record_line: &str, line_number: usize) -> Option<RecordHead> {
    let record_value: Value = serde_json::from_str(record_line).ok()?;
    if record_value["isSidechain"].as_bool() == Some(true) {
        return None;
    }
    let text_of = |key_name: &str| record_value[key_name].as_str().map(str::to_owned);
    let record_kind = record_value["type"].as_str();
    let stop_reason = record_value["message"]["stop_reason"].as_str();
    Some(RecordHead {
        line_number,
        record_id: text_of("uuid")?,
        parent_id: text_of("parentUuid").or_else(|| text_of("logicalParentUuid")),
        is_system: record_kind == Some("system"),
        ends_turn: record_kind == Some("assistant") && stop_reason.is_some_and(|reason_word| reason_word != "tool_use" && reason_word != "pause_turn"),
    })
}

fn write_copy(source_path: &Path, new_path: &Path, source_id: &str, copy_id: &str, kept_lines: &HashSet<usize>, title_text: &str) -> io::Result<()> {
    // Under another name until it is whole: Claude, and whoever lists the
    // folder, would read half of it.
    let part_path = new_path.with_extension("part");
    let written = write_part(source_path, &part_path, source_id, copy_id, kept_lines, title_text).and_then(|()| fs::rename(&part_path, new_path));
    if written.is_err() {
        let _ = fs::remove_file(&part_path);
    }
    written
}

fn write_part(source_path: &Path, part_path: &Path, source_id: &str, copy_id: &str, kept_lines: &HashSet<usize>, title_text: &str) -> io::Result<()> {
    let mut line_reader = BufReader::new(File::open(source_path)?);
    let mut copy_file = BufWriter::new(OpenOptions::new().write(true).create_new(true).mode(0o600).open(part_path)?);
    let mut line_bytes = Vec::new();
    let mut line_number = 0;
    while line_reader.read_until(b'\n', &mut line_bytes)? > 0 {
        if kept_lines.contains(&line_number) {
            let mut record_value: Value = serde_json::from_str(&String::from_utf8_lossy(&line_bytes))?;
            for key_name in ["sessionId", "session_id"] {
                if record_value.get(key_name).is_some() {
                    record_value[key_name] = json!(copy_id);
                }
            }
            record_value["forkedFrom"] = json!({ "sessionId": source_id, "messageUuid": record_value["uuid"] });
            serde_json::to_writer(&mut copy_file, &record_value)?;
            copy_file.write_all(b"\n")?;
        }
        line_bytes.clear();
        line_number += 1;
    }
    // Both, as /branch writes them: the lists read the first, and the pane's
    // title and the line over Claude's box the second.
    for title_record in [
        json!({ "type": "custom-title", "customTitle": title_text, "sessionId": copy_id }),
        json!({ "type": "agent-name", "agentName": title_text, "sessionId": copy_id }),
    ] {
        writeln!(copy_file, "{title_record}")?;
    }
    copy_file.into_inner().map_err(|flush_error| flush_error.into_error())?.sync_all()
}

/// A version 4 UUID, the only kind of id `--resume` takes.
fn new_uuid() -> io::Result<String> {
    let mut random_bytes = [0u8; 16];
    File::open("/dev/urandom")?.read_exact(&mut random_bytes)?;
    random_bytes[6] = random_bytes[6] & 0x0f | 0x40;
    random_bytes[8] = random_bytes[8] & 0x3f | 0x80;
    let hex_text: String = random_bytes.iter().map(|one_byte| format!("{one_byte:02x}")).collect();
    Ok([&hex_text[..8], &hex_text[8..12], &hex_text[12..16], &hex_text[16..20], &hex_text[20..]].join("-"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `(id, parent, what)`: `ask`, `answer`, `tool`, `result`, `done` (the
    /// record Claude writes after a turn).
    fn made_file(folder_path: &Path, record_list: &[(&str, Option<&str>, &str)]) -> PathBuf {
        let source_path = folder_path.join("source.jsonl");
        let line_list: Vec<String> = record_list
            .iter()
            .map(|(record_id, parent_id, what_kind)| {
                let (record_kind, message_body) = match *what_kind {
                    "ask" => ("user", json!({ "role": "user", "content": format!("say {record_id}") })),
                    "result" => ("user", json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t", "content": "ok" }] })),
                    "tool" => ("assistant", json!({ "role": "assistant", "stop_reason": "tool_use", "content": [{ "type": "tool_use", "id": "t", "name": "Bash", "input": { "zeta": 1, "alpha": 2 } }] })),
                    "answer" => ("assistant", json!({ "role": "assistant", "stop_reason": "end_turn", "content": [{ "type": "text", "text": "yes" }] })),
                    _ => ("system", Value::Null),
                };
                json!({ "parentUuid": parent_id, "type": record_kind, "uuid": record_id, "sessionId": "source", "message": message_body }).to_string()
            })
            .collect();
        fs::write(&source_path, line_list.join("\n") + "\n").unwrap();
        source_path
    }

    fn kept_ids(record_list: &[(&str, Option<&str>, &str)], cut_place: CutPlace, is_unfinished: bool) -> Result<String, &'static str> {
        let made_folder = tempfile::tempdir().unwrap();
        let source_records = SourceRecords::read_file(&made_file(made_folder.path(), record_list)).unwrap();
        let kept_lines = source_records.lines_to_keep(&cut_place, is_unfinished)?;
        let kept_names: Vec<&str> = record_list.iter().enumerate().filter(|(line_number, _)| kept_lines.contains(line_number)).map(|(_, one_record)| one_record.0).collect();
        Ok(kept_names.join(" "))
    }

    const THREE_TURNS: [(&str, Option<&str>, &str); 9] = [
        ("q1", None, "ask"),
        ("a1", Some("q1"), "answer"),
        ("d1", Some("a1"), "done"),
        ("q2", Some("d1"), "ask"),
        ("a2", Some("q2"), "answer"),
        ("q3", Some("a2"), "ask"),
        ("t3", Some("q3"), "tool"),
        ("r3", Some("t3"), "result"),
        ("a3", Some("r3"), "answer"),
    ];

    #[test]
    fn a_prompt_is_not_in_the_copy_and_the_turns_before_it_are() {
        assert_eq!(kept_ids(&THREE_TURNS, CutPlace::Before("q3".into()), false).unwrap(), "q1 a1 d1 q2 a2");
        assert_eq!(kept_ids(&THREE_TURNS, CutPlace::Before("q2".into()), true).unwrap(), "q1 a1 d1");
        assert_eq!(kept_ids(&THREE_TURNS, CutPlace::Before("q1".into()), false).unwrap(), "");
        assert_eq!(kept_ids(&THREE_TURNS, CutPlace::Before("a2-0".into()), false), Err("not_a_prompt"));
        assert_eq!(kept_ids(&THREE_TURNS, CutPlace::Before("q9".into()), false), Err("no_such_message"));
    }

    #[test]
    fn anything_the_agent_did_brings_its_whole_turn() {
        assert_eq!(kept_ids(&THREE_TURNS, CutPlace::Through("a1-0".into()), true).unwrap(), "q1 a1 d1");
        let whole_file = "q1 a1 d1 q2 a2 q3 t3 r3 a3";
        assert_eq!(kept_ids(&THREE_TURNS, CutPlace::Through("t3-0".into()), false).unwrap(), whole_file);
        assert_eq!(kept_ids(&THREE_TURNS, CutPlace::Through("t3-0".into()), true), Err("unfinished"));
        assert_eq!(kept_ids(&THREE_TURNS, CutPlace::AllTurns, false).unwrap(), whole_file);
    }

    #[test]
    fn a_turn_still_going_is_left_out() {
        assert_eq!(kept_ids(&THREE_TURNS[..8], CutPlace::AllTurns, true).unwrap(), "q1 a1 d1 q2 a2");
        assert_eq!(kept_ids(&THREE_TURNS[..6], CutPlace::AllTurns, true).unwrap(), "q1 a1 d1 q2 a2");
        assert_eq!(kept_ids(&THREE_TURNS[..1], CutPlace::AllTurns, true).unwrap(), "");
        // Stopped by the person: over, though the agent never said its last.
        assert_eq!(kept_ids(&THREE_TURNS[..8], CutPlace::AllTurns, false).unwrap(), "q1 a1 d1 q2 a2 q3 t3 r3");
    }

    #[test]
    fn what_the_person_went_back_on_is_left_out() {
        // q2 and its answer, then back to a1 and q3 said instead.
        let went_back = [
            ("q1", None, "ask"),
            ("a1", Some("q1"), "answer"),
            ("q2", Some("a1"), "ask"),
            ("t2", Some("q2"), "tool"),
            ("r2", Some("t2"), "result"),
            ("a2", Some("r2"), "answer"),
            ("q3", Some("a1"), "ask"),
            ("a3", Some("q3"), "answer"),
        ];
        assert_eq!(kept_ids(&went_back, CutPlace::Before("q3".into()), false).unwrap(), "q1 a1");
        assert_eq!(kept_ids(&went_back, CutPlace::AllTurns, false).unwrap(), "q1 a1 q3 a3");
    }

    #[test]
    fn tools_run_together_keep_every_result() {
        // Two calls in one answer: the chain goes through the second, and
        // the first one's result lies beside it.
        let run_together = [
            ("q1", None, "ask"),
            ("t1", Some("q1"), "tool"),
            ("t2", Some("t1"), "tool"),
            ("r1", Some("t1"), "result"),
            ("r2", Some("t2"), "result"),
            ("a1", Some("r2"), "answer"),
            ("q2", Some("a1"), "ask"),
        ];
        assert_eq!(kept_ids(&run_together, CutPlace::Before("q2".into()), false).unwrap(), "q1 t1 t2 r1 r2 a1");
    }

    #[test]
    fn a_copy_changes_whose_it_is_and_nothing_said() {
        let made_folder = tempfile::tempdir().unwrap();
        let source_path = made_file(made_folder.path(), &THREE_TURNS);
        let new_path = made_folder.path().join("copy.jsonl");
        let source_records = SourceRecords::read_file(&source_path).unwrap();
        let kept_lines = source_records.lines_to_keep(&CutPlace::AllTurns, false).unwrap();
        write_copy(&source_path, &new_path, "source", "copy", &kept_lines, "⑂ x").unwrap();
        let (source_text, copy_text) = (fs::read_to_string(&source_path).unwrap(), fs::read_to_string(&new_path).unwrap());
        let copy_lines: Vec<&str> = copy_text.lines().collect();
        assert_eq!(copy_lines.len(), THREE_TURNS.len() + 2);
        for (source_line, copy_line) in source_text.lines().zip(&copy_lines) {
            let record_id = serde_json::from_str::<Value>(source_line).unwrap()["uuid"].as_str().unwrap().to_owned();
            // As text: a value compared would not see its keys in another order.
            let expected_line = source_line.replace(r#""sessionId":"source""#, r#""sessionId":"copy""#);
            let expected_line = format!(r#"{},"forkedFrom":{{"sessionId":"source","messageUuid":"{record_id}"}}}}"#, expected_line.strip_suffix('}').unwrap());
            assert_eq!(*copy_line, expected_line);
        }
        assert!(!made_folder.path().join("copy.part").exists());
    }

    #[test]
    fn the_command_follows_the_model_and_effort_in_use() {
        let now_words = |start_words: &[&str], used_model: &str, used_effort: Option<&str>| {
            let said_last = Said { model: Some(used_model.into()), effort: used_effort.map(str::to_owned), ..Default::default() };
            as_it_is_now(start_words.iter().map(|one_word| one_word.to_string()).collect(), &said_last).join(" ")
        };
        assert_eq!(now_words(&["claude", "--model", "opus[1m]", "--verbose"], "claude-opus-5-6", None), "claude --model opus[1m] --verbose");
        assert_eq!(now_words(&["claude", "--model", "opus", "--verbose"], "claude-haiku-5-5", None), "claude --verbose");
        assert_eq!(now_words(&["claude", "--model=opus"], "claude-haiku-5-5", Some("low")), "claude --effort low");
        assert_eq!(now_words(&["claude", "--effort", "high", "--ide"], "claude-opus-5-6", Some("max")), "claude --ide --effort max");
        assert_eq!(now_words(&["claude", "--effort", "high"], "claude-opus-5-6", None), "claude --effort high");
        assert_eq!(now_words(&["claude", "--effort", "high"], "claude-opus-5-6", Some("a new word")), "claude --effort high");
    }

    #[test]
    fn every_copy_has_a_title_of_its_own() {
        let taken_titles: HashSet<String> = ["⑂ Parser", "⑂ Parser 2"].map(str::to_owned).into();
        assert_eq!(free_title("Lexer", &taken_titles), "⑂ Lexer");
        assert_eq!(free_title("Parser", &taken_titles), "⑂ Parser 3");
        assert_eq!(free_title("⑂ Lexer", &taken_titles), "⑂ Lexer");
    }

    #[test]
    fn the_words_are_read_and_nothing_else_is_taken() {
        let parsed_words = |word_list: &[&str]| parse_args(&word_list.iter().map(|one_word| one_word.to_string()).collect::<Vec<_>>());
        assert_eq!(parsed_words(&["%4"]), Some(("%4".into(), CutPlace::AllTurns, OpenPlace::Right)));
        assert_eq!(parsed_words(&["%4", "--before", "u", "--window", "$2"]), Some(("%4".into(), CutPlace::Before("u".into()), OpenPlace::Window("$2".into()))));
        assert_eq!(parsed_words(&["%4", "--window", "2"]), None);
        assert_eq!(parsed_words(&["%4", "--before", "u", "--through", "v"]), None);
        assert_eq!(parsed_words(&["4"]), None);
        assert_eq!(new_uuid().unwrap().len(), 36);
    }

    /// Its prompts, the cuts tried, those that left a prompt out, and those
    /// that left out every one.
    fn count_cuts(file_path: &Path) -> [usize; 4] {
        let source_records = SourceRecords::read_file(file_path).unwrap();
        let line_of = |record_index: usize| source_records.record_heads[record_index].line_number;
        let prompt_places: Vec<usize> = (0..source_records.record_heads.len()).filter(|record_index| source_records.is_prompt(*record_index)).collect();
        let mut file_counts = [prompt_places.len(), 0, 0, 0];
        for (prompts_before, record_index) in prompt_places.iter().enumerate().rev().take(40) {
            let row_key = source_records.record_heads[*record_index].record_id.clone();
            let kept_lines = source_records.lines_to_keep(&CutPlace::Before(row_key), false).unwrap();
            let kept_count = prompt_places.iter().filter(|other_index| kept_lines.contains(&line_of(**other_index))).count();
            file_counts[1] += 1;
            file_counts[2] += usize::from(kept_count < prompts_before);
            file_counts[3] += usize::from(kept_count == 0 && prompts_before > 0);
        }
        file_counts
    }

    /// Every transcript on this computer, cut at each of its prompts: how
    /// many of the person's messages would be taken for ones they went back
    /// on. Prints counts and no text. `cargo test --release -- --ignored
    /// --nocapture local_transcripts`.
    #[test]
    #[ignore]
    fn local_transcripts() {
        let projects_folder = PathBuf::from(std::env::var("HOME").unwrap()).join(".claude/projects");
        let file_list: Vec<PathBuf> = fs::read_dir(projects_folder).unwrap().flatten().filter_map(|dir_entry| fs::read_dir(dir_entry.path()).ok()).flatten().flatten()
            .map(|dir_entry| dir_entry.path()).filter(|file_path| file_path.extension().is_some_and(|file_suffix| file_suffix == "jsonl")).collect();
        // Half the cores: it reads gigabytes, and someone is working here.
        let thread_count = std::thread::available_parallelism().map_or(1, |core_count| core_count.get() / 2).max(1);
        let next_file = std::sync::atomic::AtomicUsize::new(0);
        let count_files = || {
            let mut thread_counts = [0; 4];
            while let Some(file_path) = file_list.get(next_file.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                let file_counts = count_cuts(file_path);
                (0..4).for_each(|count_index| thread_counts[count_index] += file_counts[count_index]);
            }
            thread_counts
        };
        let [prompt_count, cut_count, left_count, empty_count] = std::thread::scope(|thread_scope| {
            let running_threads: Vec<_> = (0..thread_count).map(|_| thread_scope.spawn(count_files)).collect();
            running_threads.into_iter().map(|one_thread| one_thread.join().unwrap()).fold([0; 4], |sum_so_far, thread_counts| std::array::from_fn(|count_index| sum_so_far[count_index] + thread_counts[count_index]))
        });
        println!("{} files, {prompt_count} prompts, {cut_count} cuts: {left_count} left something out, {empty_count} left everything out", file_list.len());
    }
}
