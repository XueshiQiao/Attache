//! Saved projects: a folder and the command to start in it, kept on the
//! host so a window can be closed and made again with one click from either
//! client.
//!
//! They are the `[[project]]` tables of `~/.config/attache/config.toml`
//! (`config.rs`), a file the person can read, edit and keep in their
//! dotfiles:
//!
//! ```toml
//! [[project]]
//! id = "3f9a1c0e"
//! name = "PastePaw"
//! path = "~/Code/PastePawX"
//! command = "cyolo"
//! ```
//!
//! This program changes only the lines it has to: a save rewrites the value
//! of the keys it knows inside the one block, a remove takes out that block's
//! header and key lines, and every comment, unknown key and other table
//! stays byte for byte. A block written by hand needs no `id`; it gets one
//! worked out from its contents until the first save writes a real one.
//!
//! The folder and the command are the person's own text and never leave this
//! host as anything but data: a client names a project by id, and `open`
//! hands the text to tmux as separate arguments, never through a shell of
//! this program's making.

use crate::agents::{self, tidy_name, tmux_literal};
use crate::fsutil::safe_id;
use crate::host::RealHost;
use crate::input::decode;
use crate::{config, folder, paths, tmux};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

const HEADER: &str = "[[project]]";
/// The longest command kept, in characters.
pub(crate) const COMMAND_MAX: usize = 4000;

#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub path: String,
    pub command: String,
}

impl Project {
    /// `aliases`: what the person's shell expands words to
    /// (`shell_aliases`), for a command that is an alias.
    fn to_json(&self, aliases: &HashMap<String, String>) -> Value {
        let agent = agent_of(&self.command, aliases);
        json!({
            "id": self.id,
            "name": self.name,
            "path": self.path,
            "command": self.command,
            "exists": is_full_path(&self.path) && expand(&self.path).is_dir(),
            // The folder as a full path on this host, which is how `icons`
            // names folders, so a client can find the project's picture.
            "folder": if is_full_path(&self.path) { expand(&self.path).display().to_string() } else { String::new() },
            "agent": agent,
            "agent_label": agent.map(agents::label),
        })
    }
}

/// One `key = "value"` line inside a block.
pub(crate) struct KeyLine {
    pub(crate) key: String,
    pub(crate) line: usize,
    /// Byte range of the value, quotes included, within the line.
    pub(crate) span: (usize, usize),
    pub(crate) value: String,
}

pub(crate) struct Block {
    pub(crate) header: usize,
    /// One past the block's last key line (the header's own, if it has none).
    pub(crate) end: usize,
    pub(crate) keys: Vec<KeyLine>,
    /// One of the four keys this program knows is written in a way it does
    /// not read: a multi-line string, a number, the same key twice. The
    /// block is then the person's alone — not listed, so never edited or
    /// removed from a client. Listing it with that key taken for absent
    /// would run a plain shell where a command was written, and a save
    /// would add the key a second time, which is not TOML any more.
    pub(crate) unreadable: bool,
}

const KNOWN: [&str; 4] = ["id", "name", "path", "command"];

impl Block {
    pub(crate) fn get(&self, key: &str) -> Option<&KeyLine> {
        self.keys.iter().find(|k| k.key == key)
    }

    pub(crate) fn text(&self, key: &str) -> String {
        self.get(key).map(|k| k.value.clone()).unwrap_or_default()
    }

    /// `None` for a block with no folder: there is nothing to open.
    fn project(&self) -> Option<Project> {
        let path = self.text("path");
        if self.unreadable || path.trim().is_empty() {
            return None;
        }
        let command = self.text("command");
        let mut name = self.text("name");
        if name.trim().is_empty() {
            name = path.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_owned();
            if name.is_empty() {
                name = path.clone();
            }
        }
        let id = match self.get("id") {
            Some(k) if safe_id(&k.value) => k.value.clone(),
            _ => derived_id(&name, &path, &command),
        };
        Some(Project { id, name, path, command })
    }
}

/// The id of a block that has none written: the same until the block is
/// edited, which is all a client needs between listing and acting.
fn derived_id(name: &str, path: &str, command: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in [name, path, command].join("\0").bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("x{h:016x}")
}

/// Reads a TOML basic (`"…"`) or literal (`'…'`) string at the start of
/// `s`: the text and how many bytes it took. Multi-line strings are not
/// read; such a key is left alone as one this program does not know.
pub(crate) fn parse_string(s: &str) -> Option<(String, usize)> {
    if s.starts_with("\"\"\"") || s.starts_with("'''") {
        return None;
    }
    let mut chars = s.char_indices();
    match chars.next()?.1 {
        '\'' => {
            let end = s[1..].find('\'')?;
            Some((s[1..1 + end].to_owned(), end + 2))
        }
        '"' => {
            let mut out = String::new();
            while let Some((i, c)) = chars.next() {
                match c {
                    '"' => return Some((out, i + 1)),
                    '\\' => match chars.next()?.1 {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        'r' => out.push('\r'),
                        'b' => out.push('\u{8}'),
                        'f' => out.push('\u{c}'),
                        e @ ('u' | 'U') => {
                            let n = if e == 'u' { 4 } else { 8 };
                            let hex: String = chars.by_ref().take(n).map(|(_, c)| c).collect();
                            if hex.len() != n {
                                return None;
                            }
                            out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                        }
                        _ => return None,
                    },
                    c => out.push(c),
                }
            }
            None
        }
        _ => None,
    }
}

pub(crate) fn encode_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A line with its comment taken off, for telling headers apart. Only used
/// on lines that start with `[`, where a `#` cannot be inside a string.
pub(crate) fn bare(line: &str) -> &str {
    line.split('#').next().unwrap_or("").trim()
}

/// Where a multi-line string that opens in `value` (the text after `=`)
/// closes: `Some(None)` on the same line, `Some(Some(delimiter))` on a later
/// one, `None` when `value` opens no such string.
pub(crate) fn opens_multiline(value: &str) -> Option<Option<&'static str>> {
    let delimiter = if value.starts_with("\"\"\"") {
        "\"\"\""
    } else if value.starts_with("'''") {
        "'''"
    } else {
        return None;
    };
    Some((!value[3..].contains(delimiter)).then_some(delimiter))
}

fn parse_blocks(lines: &[&str]) -> Vec<Block> {
    parse_blocks_of(lines, HEADER, &KNOWN)
}

/// The `header` tables in `lines`, with `known` the keys whose values the
/// caller reads: one of those written in a way this does not read makes the
/// block unreadable. Shared with the tag list (`tags.rs`), which keeps its
/// file the same way.
pub(crate) fn parse_blocks_of(lines: &[&str], header: &str, known: &[&str]) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut inside = false;
    // The delimiter a multi-line string is waiting for. Its lines are
    // nobody's headers or keys, whatever they look like, in any table.
    let mut closing: Option<&'static str> = None;
    for (i, raw) in lines.iter().enumerate() {
        if let Some(delimiter) = closing {
            if raw.contains(delimiter) {
                closing = None;
            }
            if inside {
                blocks.last_mut().expect("inside a block").end = i + 1;
            }
            continue;
        }
        let line = raw.trim_start();
        if line.starts_with('[') {
            inside = bare(line) == header;
            if inside {
                blocks.push(Block { header: i, end: i + 1, keys: Vec::new(), unreadable: false });
            }
            continue;
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let indent = raw.len() - line.len();
        let key_len = line
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
            .unwrap_or(line.len());
        let key = &line[..key_len];
        let after_key = line[key_len..].trim_start();
        let value_text = after_key.strip_prefix('=').map(str::trim_start);
        if let Some(Some(delimiter)) = value_text.and_then(opens_multiline) {
            closing = Some(delimiter);
        }
        if !inside {
            continue;
        }
        let block = blocks.last_mut().expect("inside a block");
        // Any line that is not blank or a comment belongs to the block, read
        // or not: a remove takes it out with the rest.
        block.end = i + 1;
        let Some(value_text) = value_text.filter(|_| key_len > 0) else {
            continue;
        };
        let start = indent + (line.len() - value_text.len());
        let read = parse_string(value_text).filter(|(_, used)| {
            let rest = value_text[*used..].trim();
            rest.is_empty() || rest.starts_with('#')
        });
        let Some((value, used)) = read else {
            block.unreadable |= known.contains(&key);
            continue;
        };
        // A key written twice is not TOML; which one a reader takes is
        // anyone's guess, so the block is left alone too.
        block.unreadable |= known.contains(&key) && block.keys.iter().any(|k| k.key == key);
        block.keys.push(KeyLine {
            key: key.to_owned(),
            line: i,
            span: (start, start + used),
            value,
        });
    }
    blocks
}

pub fn list(text: &str) -> Vec<Project> {
    let lines: Vec<&str> = text.split('\n').collect();
    parse_blocks(&lines).iter().filter_map(Block::project).collect()
}

use crate::config::PREAMBLE;

/// The file with `ws` saved, and the project as it now is. With
/// `existing`, the block that has that id is changed in place and keeps the
/// id written in it; `ws.id` is used only for a block that had none, and
/// for a new block, which goes at the end. `None` when `existing` names no
/// block.
pub fn save(text: &str, existing: Option<&str>, ws: &Project) -> Option<(String, Project)> {
    let mut ws = ws.clone();
    let lines: Vec<&str> = text.split('\n').collect();
    let blocks = parse_blocks(&lines);
    let block = match existing {
        Some(id) => Some(blocks.iter().find(|b| b.project().is_some_and(|w| w.id == id))?),
        None => None,
    };
    if let Some(written) = block.and_then(|b| b.get("id")).filter(|k| safe_id(&k.value)) {
        ws.id = written.value.clone();
    }
    let fields = [
        ("id", &ws.id),
        ("name", &ws.name),
        ("path", &ws.path),
        ("command", &ws.command),
    ];
    let Some(block) = block else {
        let mut out = if text.trim().is_empty() { PREAMBLE.to_owned() } else { text.to_owned() };
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push('\n');
        out.push_str(HEADER);
        out.push('\n');
        for (key, value) in fields {
            out.push_str(&format!("{key} = {}\n", encode_string(value)));
        }
        return Some((out, ws));
    };
    let mut out: Vec<String> = lines.iter().map(|l| (*l).to_owned()).collect();
    let mut missing = Vec::new();
    for (key, value) in fields {
        match block.get(key) {
            Some(k) => {
                let line = lines[k.line];
                out[k.line] = format!("{}{}{}", &line[..k.span.0], encode_string(value), &line[k.span.1..]);
            }
            None => missing.push(format!("{key} = {}", encode_string(value))),
        }
    }
    // `id` is first in `fields`, so a block that had none gets it at the top
    // of what is added.
    out.splice(block.end..block.end, missing);
    Some((out.join("\n"), ws))
}

/// The file without the block that has `id`; `None` when there is none.
pub fn remove(text: &str, id: &str) -> Option<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    let blocks = parse_blocks(&lines);
    let block = blocks.iter().find(|b| b.project().is_some_and(|w| w.id == id))?;
    let mut out: Vec<&str> = lines.clone();
    out.drain(block.header..block.end);
    // The blank line that separated the block from the one before it.
    let at = block.header;
    if at > 0 && out[at - 1].trim().is_empty() && out.get(at).is_none_or(|l| l.trim().is_empty()) {
        out.remove(at - 1);
    }
    Some(out.join("\n"))
}

/// The person's often-used commands: `commands = ["cyolo", "gemini"]` at the
/// top of the file, before any table, which is the only place TOML lets a
/// plain key be. A client offers them when a project is saved, so a command
/// is picked rather than typed again; nothing is looked up in them when a
/// project is opened, which runs the command written in its own block.
enum Commands {
    /// No such key.
    Absent,
    /// On this line, readable; with what follows the array on it (a
    /// comment), which a rewrite keeps.
    At(usize, Vec<String>, String),
    /// On this line, written in a way this program does not read (an array
    /// over several lines, something that is not a string in it).
    Unreadable,
}

/// For each line, whether it is the inside or the end of a multi-line
/// string that opened on an earlier line: text, whatever it looks like. A
/// line of one that starts with `[` is not a table, and one that reads
/// `commands = …` is not a key.
pub(crate) fn in_strings(lines: &[&str]) -> Vec<bool> {
    let mut closing: Option<&'static str> = None;
    lines
        .iter()
        .map(|raw| {
            if let Some(delimiter) = closing {
                if raw.contains(delimiter) {
                    closing = None;
                }
                return true;
            }
            let line = raw.trim_start();
            if !(line.starts_with('[') || line.starts_with('#')) {
                if let Some((_, value)) = line.split_once('=') {
                    if let Some(Some(delimiter)) = opens_multiline(value.trim_start()) {
                        closing = Some(delimiter);
                    }
                }
            }
            false
        })
        .collect()
}

/// One past the last line that belongs to no table.
pub(crate) fn top_level_end(lines: &[&str]) -> usize {
    let text = in_strings(lines);
    (0..lines.len())
        .find(|&i| !text[i] && lines[i].trim_start().starts_with('['))
        .unwrap_or(lines.len())
}

/// `["a", 'b']`, with an optional trailing comma and comment: the strings,
/// and what follows the `]` on the line.
fn parse_array(value: &str) -> Option<(Vec<String>, String)> {
    let mut rest = value.strip_prefix('[')?.trim_start();
    let mut out = Vec::new();
    loop {
        if let Some(after) = rest.strip_prefix(']') {
            let comment = after.trim();
            return (comment.is_empty() || comment.starts_with('#')).then(|| (out, after.trim_end().to_owned()));
        }
        let (text, used) = parse_string(rest)?;
        out.push(text);
        rest = rest[used..].trim_start();
        match rest.strip_prefix(',') {
            Some(after) => rest = after.trim_start(),
            None if rest.starts_with(']') => {}
            None => return None,
        }
    }
}

fn find_commands(lines: &[&str]) -> Commands {
    let text = in_strings(lines);
    for (i, raw) in lines[..top_level_end(lines)].iter().enumerate() {
        if text[i] {
            continue;
        }
        let Some(value) = raw.trim_start().strip_prefix("commands") else {
            continue;
        };
        let Some(value) = value.trim_start().strip_prefix('=') else {
            continue;
        };
        return match parse_array(value.trim()) {
            Some((list, after)) => Commands::At(i, list, after),
            None => Commands::Unreadable,
        };
    }
    Commands::Absent
}

/// The list as written; and until the person has written one, the commands
/// their saved projects already run, in the file's order. So the list is
/// never empty in front of someone who has plainly been using two commands,
/// and the first time they edit it they start from those. Once the key is
/// there it is exactly what it says, an empty list included.
pub fn commands(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    match find_commands(&lines) {
        Commands::At(_, list, _) => list,
        Commands::Unreadable => Vec::new(),
        Commands::Absent => {
            let mut used: Vec<String> = Vec::new();
            for project in list(text) {
                if !project.command.is_empty() && !used.contains(&project.command) {
                    used.push(project.command);
                }
            }
            used
        }
    }
}

/// The file with `list` as its commands. A list the person wrote in a way
/// this program does not read is theirs: refused, not rewritten.
pub fn set_commands(text: &str, list: &[String]) -> Result<String, String> {
    let line = format!(
        "commands = [{}]",
        list.iter().map(|c| encode_string(c)).collect::<Vec<_>>().join(", ")
    );
    if text.trim().is_empty() {
        return Ok(format!("{PREAMBLE}\n{line}\n"));
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out: Vec<String> = lines.iter().map(|l| (*l).to_owned()).collect();
    match find_commands(&lines) {
        Commands::At(i, _, after) => out[i] = line + &after,
        Commands::Unreadable => return Err(UNREADABLE_COMMANDS.into()),
        Commands::Absent => {
            // Above the first table, and above the comment that sits on it:
            // comment lines with no blank line before the header are that
            // table's, and stay with it. The file's own opening comment ends
            // in a blank line and so stays on top.
            let mut at = top_level_end(&lines);
            while at > 0 && lines[at - 1].trim_start().starts_with('#') {
                at -= 1;
            }
            let mut added = vec![line, String::new()];
            if at > 0 && !lines[at - 1].trim().is_empty() {
                added.insert(0, String::new());
            }
            out.splice(at..at, added);
        }
    }
    Ok(out.join("\n"))
}

const UNREADABLE_COMMANDS: &str =
    "the commands list in the file is written in a way Attaché does not read (over several lines?); edit it there";

/// Why the list cannot be edited from a client, when it cannot.
fn commands_refusal(text: &str) -> Option<&'static str> {
    let lines: Vec<&str> = text.split('\n').collect();
    matches!(find_commands(&lines), Commands::Unreadable).then_some(UNREADABLE_COMMANDS)
}

/// One command a line, tidied the way a project's own is, without blanks
/// or repeats.
fn tidy_commands(text: &str) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if line.chars().any(char::is_control) || line.chars().count() > COMMAND_MAX {
            return Err("a command has to be one line".into());
        }
        if !out.iter().any(|c| c == line) {
            out.push(line.to_owned());
        }
    }
    Ok(out)
}

/// `attache-host project commands [--set <base64 of one command a line>]`:
/// prints `{"commands":[…]}`, after replacing the list when `--set` is
/// given; `{"commands":false,"why"}` when it could not.
fn run_commands(args: &[String]) -> Option<i32> {
    let answer = match args {
        [] => read().map(|text| commands(&text)),
        [flag, b64] if flag == "--set" => {
            let text = String::from_utf8(decode(b64)?).ok()?;
            tidy_commands(&text).and_then(|list| {
                update(|file| set_commands(file, &list).map(|t| (t, list.clone())))
            })
        }
        _ => return None,
    };
    Some(match answer {
        Ok(list) => {
            println!("{}", json!({ "commands": list }));
            0
        }
        Err(why) => fail("commands", &why),
    })
}

fn read() -> Result<String, String> {
    config::read()
}

fn update<T>(change: impl FnOnce(&str) -> Result<(String, T), String>) -> Result<T, String> {
    config::update(change)
}

/// The agent a project's command starts: by what the person's shell expands
/// its program to, else by the program — `cyolo` is an alias for `claude
/// --dangerously-skip-permissions`, and the project runs in that shell
/// (`run_open`), so the alias is what really starts. It goes before a name
/// known here: the owner's `gemini` is an alias for agy, and was called Gemini
/// until 0.6.5.
fn agent_of(command: &str, aliases: &HashMap<String, String>) -> Option<&'static str> {
    let mut command_line = command.to_owned();
    // An alias may name another alias, or itself (`claude='claude --x'`),
    // which a shell expands once.
    let mut expanded_words: Vec<String> = Vec::new();
    while let Some(program_word) = agents::command_line_program(&command_line).map(str::to_owned) {
        match aliases.get(&program_word).filter(|_| !expanded_words.contains(&program_word)) {
            Some(expansion) => {
                command_line = expansion.clone();
                expanded_words.push(program_word);
            }
            None => return agents::command_line_agent(&command_line),
        }
    }
    None
}

/// Every saved project whose folder is there, with the agent it starts.
pub(crate) fn with_agents(config_text: &str) -> Vec<(Project, Option<&'static str>)> {
    let project_list = list(config_text);
    let aliases = shell_aliases(&project_list.iter().map(|project| project.command.as_str()).collect::<Vec<_>>());
    project_list
        .into_iter()
        .filter(|project| is_full_path(&project.path) && expand(&project.path).is_dir())
        .map(|project| {
            let agent_kind = agent_of(&project.command, &aliases);
            (project, agent_kind)
        })
        .collect()
}

/// The agent a command line starts, an alias of the person's looked up.
pub(crate) fn agent_started_by(command: &str) -> Option<&'static str> {
    agent_of(command, &shell_aliases(&[command]))
}

/// How long the shell's aliases are trusted once read. Each read starts
/// the person's interactive shell, which reads all of their startup files
/// (1.2 s and a few dozen processes for one zsh, measured 2026-12-09), and
/// a client asks for the projects every time a menu opens; aliases change
/// rarely, and a word not read before is read at once.
const ALIASES_KEPT: u64 = 3600;
/// The longest an interactive shell is given to list its aliases.
const ALIASES_WAIT: Duration = Duration::from_secs(5);

/// What the person's shell expands the program words of `commands` to,
/// for the words that are no path: read by starting the
/// shell a project opens in, interactive and login as `run_open` starts
/// it (only that shell has read the file defining an alias), and kept in
/// the state folder for `ALIASES_KEPT`. Empty when no word needs it.
fn shell_aliases(commands: &[&str]) -> HashMap<String, String> {
    let mut words: Vec<String> = commands
        .iter()
        .filter_map(|c| agents::command_line_program(c))
        .filter(|w| !w.contains('/') && w.chars().all(|c| c.is_alphanumeric() || "_-.+".contains(c)))
        .map(str::to_owned)
        .collect();
    words.sort();
    words.dedup();
    if words.is_empty() {
        return HashMap::new();
    }
    let shell = default_shell();
    let file = paths::state_dir().join("shell-aliases.json");
    let kept: Value = fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
    let fresh = kept["shell"].as_str() == Some(shell.as_str())
        && agents::now().saturating_sub(kept["read_at"].as_u64().unwrap_or(0)) < ALIASES_KEPT;
    let known = |w: &String| kept["words"].get(w).is_some();
    let table = if fresh && words.iter().all(known) {
        kept["words"].clone()
    } else {
        let listed = read_aliases(&shell).unwrap_or_default();
        // A word the shell has no alias for is kept as null, so it is not
        // asked about again on every menu.
        let mut table = serde_json::Map::new();
        // The words asked about before stay: `ask` asks about one command and
        // a menu about all of them, and each would undo the other's reading.
        let asked_before = kept["words"].as_object().into_iter().flat_map(|kept_words| kept_words.keys());
        for w in asked_before.chain(&words) {
            table.insert(w.clone(), listed.get(w).map_or(Value::Null, |e| json!(e)));
        }
        let record = json!({ "shell": shell, "read_at": agents::now(), "words": table });
        let _ = fs::create_dir_all(paths::state_dir());
        let _ = crate::fsutil::write_atomic(&file, record.to_string().as_bytes());
        Value::Object(table)
    };
    words
        .into_iter()
        .filter_map(|w| table.get(&w).and_then(Value::as_str).map(|e| (w.clone(), e.to_owned())))
        .collect()
}

/// `<shell> -l -i -c alias`, parsed, or None when it did not answer in
/// time. Its startup files may print anything; only lines shaped like an
/// alias are read.
fn read_aliases(shell: &str) -> Option<HashMap<String, String>> {
    use std::os::unix::process::CommandExt;
    let mut command = std::process::Command::new(shell);
    command
        .args(["-l", "-i", "-c", "alias"])
        .current_dir(paths::home())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // The shell gets a session of its own, so it has no controlling
    // terminal to take. An interactive zsh reaches the caller's terminal
    // even with stdin on /dev/null and makes its own job the terminal's
    // foreground process group while it runs the startup files. Started
    // from attache-tui, whose thread reads that terminal, a mouse move
    // arriving then was a read from the background: SIGTTIN stopped the
    // TUI's whole process group, and the terminal came back with mouse
    // tracking still on, so every move printed `35;22;45M` (seen on the
    // owner's Mac 2026-12-09: the TUI and every attache-host in state T,
    // the alias lookup's zsh a zombie under the newest one).
    // A process group of its own is no cure: in the same session the zsh
    // wants the foreground, stops itself waiting for it, and never lists
    // anything. Measured in a pty, a job-control shell starting a reader
    // like the TUI's with mouse bytes written meanwhile: as before, the
    // reader stopped 3 runs of 3; with `process_group(0)` the reader ran
    // on but the zsh sat in state T until killed; with setsid, 0 of 3
    // stopped and the alias list came back the same.
    // setsid is async-signal-safe, as pre_exec requires.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut out = String::new();
        let _ = std::io::Read::read_to_string(&mut stdout, &mut out);
        out
    });
    let deadline = Instant::now() + ALIASES_WAIT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    Some(parse_aliases(&reader.join().ok()?))
}

/// zsh's `name=value`, bash's `alias name='value'`, fish's `alias name
/// 'value'`; the value with its quoting taken off.
fn parse_aliases(text: &str) -> HashMap<String, String> {
    let unquote = |v: &str| -> String {
        let v = v.trim();
        if v.len() >= 2 && v.starts_with('\'') && v.ends_with('\'') {
            v[1..v.len() - 1].replace("'\\''", "'")
        } else if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
            v[1..v.len() - 1].to_owned()
        } else {
            v.to_owned()
        }
    };
    text.lines()
        .filter_map(|line| {
            let line = line.strip_prefix("alias ").unwrap_or(line);
            let at = line.find(|c: char| c == '=' || c == ' ')?;
            let (name, value) = (&line[..at], &line[at + 1..]);
            (!name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || "_-.+".contains(c)))
                .then(|| (name.to_owned(), unquote(value)))
        })
        .collect()
}

/// `~` and `~/…` are the home folder of whoever runs this, so one file can
/// be shared between hosts whose home folders differ.
pub(crate) fn expand(path: &str) -> PathBuf {
    if path == "~" {
        paths::home()
    } else if let Some(rest) = path.strip_prefix("~/") {
        paths::home().join(rest)
    } else {
        PathBuf::from(path)
    }
}

/// A path that means the same folder whoever resolves it. A relative one,
/// which only a hand-written block can hold, would be checked against this
/// process's folder and then opened against the session's.
pub(crate) fn is_full_path(path: &str) -> bool {
    path.starts_with('/') || path == "~" || path.starts_with("~/")
}

pub(crate) fn new_id() -> String {
    let mut bytes = [0u8; 4];
    let random = fs::File::open("/dev/urandom")
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut bytes))
        .is_ok();
    if !random {
        let n = agents::now() as u32 ^ std::process::id().rotate_left(16);
        bytes = n.to_be_bytes();
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn fail(what: &str, why: &str) -> i32 {
    println!("{}", json!({ what: false, "why": why }));
    1
}

/// The value after `flag`, base64-decoded into text.
pub(crate) fn text_arg(args: &[String], flag: &str) -> Option<String> {
    let at = args.iter().position(|a| a == flag)?;
    String::from_utf8(decode(args.get(at + 1)?)?).ok()
}

pub(crate) fn plain_arg<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let at = args.iter().position(|a| a == flag)?;
    args.get(at + 1).map(String::as_str)
}

/// `attache-host projects`: one JSON line per saved project, in the
/// file's order: `id`, `name`, `path`, `command`, and `exists` (whether the
/// folder is there now); then `{"commands":[…]}`, the person's often-used
/// commands, so one read fills a client's whole menu and form.
pub fn run_list(_args: &[String]) -> i32 {
    match read() {
        Ok(text) => {
            let projects = list(&text);
            let aliases = shell_aliases(&projects.iter().map(|p| p.command.as_str()).collect::<Vec<_>>());
            for ws in projects {
                println!("{}", ws.to_json(&aliases));
            }
            // Always the last line, so a client can tell a whole answer
            // from one cut short. `commands_why` is there when the list is
            // the person's own writing and cannot be edited from a client.
            let mut last = json!({ "commands": commands(&text), "parents": folder::parents(&list(&text)) });
            if let Some(why) = commands_refusal(&text) {
                last["commands_why"] = json!(why);
            }
            println!("{last}");
            0
        }
        Err(why) => {
            eprintln!("attache-host projects: {why}");
            1
        }
    }
}

pub fn run(args: &[String]) -> i32 {
    let usage = || {
        eprintln!("Usage:\n  attache-host project save [--id <id>] --name <base64> --path <base64> --command <base64>\n  attache-host project remove <id>\n  attache-host project open <id> --session <$N>\n  attache-host project draft <@window>\n  attache-host project commands [--set <base64>]");
        2
    };
    let Some((verb, rest)) = args.split_first() else {
        return usage();
    };
    match (verb.as_str(), rest) {
        ("save", rest) => run_save(rest).unwrap_or_else(usage),
        ("remove", [id]) if safe_id(id) => match update(|text| {
            remove(text, id).map(|t| (t, ())).ok_or_else(|| "there is no such project".to_owned())
        }) {
            Ok(()) => {
                println!("{}", json!({ "removed": true, "id": id }));
                0
            }
            Err(why) => fail("removed", &why),
        },
        ("open", [id, flag, session]) if safe_id(id) && flag == "--session" && is_id(session, '$') => {
            run_open(id, session)
        }
        ("draft", [window]) if is_id(window, '@') => run_draft(window),
        ("commands", rest) => run_commands(rest).unwrap_or_else(usage),
        _ => usage(),
    }
}

/// `$3`, `@12`: a tmux id, which cannot carry anything but digits.
pub(crate) fn is_id(s: &str, sigil: char) -> bool {
    s.strip_prefix(sigil)
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Prints `{"saved":true,"id",…}` with the project as kept, or
/// `{"saved":false,"why"}`. `None` when the arguments are not a save.
fn run_save(args: &[String]) -> Option<i32> {
    let existing = plain_arg(args, "--id");
    if existing.is_some_and(|id| !safe_id(id)) {
        return None;
    }
    let name = tidy_name(&text_arg(args, "--name")?);
    let path = text_arg(args, "--path")?.trim().to_owned();
    let command = text_arg(args, "--command")?.trim().to_owned();
    if name.is_empty() {
        return Some(fail("saved", "the name is empty"));
    }
    if !is_full_path(&path) || path.chars().any(char::is_control) {
        return Some(fail("saved", "the folder has to be a full path, or start with ~/"));
    }
    if command.chars().any(char::is_control) || command.chars().count() > COMMAND_MAX {
        return Some(fail("saved", "the command has to be one line"));
    }
    let saved = update(|text| {
        let ws = Project { id: new_id(), name, path, command };
        save(text, existing, &ws).ok_or_else(|| "there is no such project".to_owned())
    });
    Some(match saved {
        Ok(ws) => {
            let mut v = ws.to_json(&shell_aliases(&[ws.command.as_str()]));
            v["saved"] = json!(true);
            println!("{v}");
            0
        }
        Err(why) => fail("saved", &why),
    })
}

/// One argument of a shell command line, quoted so the shell reads it back
/// as exactly this text.
pub(crate) fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// [`sh_quote`] for the shell that will read it. fish is the one shell in
/// use that is not POSIX here: inside single quotes it reads `\\` as one
/// backslash and `\'` as a quote (fish's documentation, "Quotes"; not run
/// here, there was no fish on the machine this was written on), so a
/// backslash is doubled and a quote escaped in place.
pub(crate) fn quote_for(shell: &str, s: &str) -> String {
    if shell.rsplit('/').next() == Some("fish") {
        format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
    } else {
        sh_quote(s)
    }
}

/// The shell tmux starts in a new pane.
pub(crate) fn default_shell() -> String {
    tmux::lines(&["show-options", "-gv", "default-shell"])
        .into_iter()
        .next()
        .filter(|s| s.starts_with('/'))
        .or_else(|| std::env::var("SHELL").ok().filter(|s| s.starts_with('/')))
        .unwrap_or_else(|| "/bin/sh".into())
}

/// `attache-host project open <id> --session <$N>`: a new window in that
/// session, in the project's folder, named after it and selected, running
/// its command. Prints `{"opened":true,"window","pane"}` or
/// `{"opened":false,"why"}`. Opening the same project again makes another
/// window: several of one are an ordinary thing to want.
///
/// The command runs in the person's own shell, started the way tmux starts
/// it but with the command to run first: `<shell> -l -i -c 'eval <command>;
/// exec <shell> -l'`. Interactive, because `cyolo` is an alias and only an
/// interactive shell has read the file that defines it (measured 2026-11-11
/// on zsh 5.9 and bash 3.2: the alias ran). `eval`, so a command with a
/// mistake in it prints the shell's error and leaves a prompt, where the
/// same text put straight into `-c` would not parse and the window would be
/// gone before anything could be read. The `exec` afterwards is what leaves
/// a shell in the window when the command ends, as if it had been typed.
///
/// tmux expands `-c` and `-n` as formats (measured on 3.6a: a folder named
/// `h#{pane_id}x` opened the home folder instead), so every `#` in them is
/// doubled. The command is a separate argument, which tmux does not expand.
fn run_open(id: &str, session: &str) -> i32 {
    let ws = match read() {
        Ok(text) => list(&text).into_iter().find(|w| w.id == id),
        Err(why) => return fail("opened", &why),
    };
    let Some(ws) = ws else {
        return fail("opened", "there is no such project");
    };
    if !is_full_path(&ws.path) {
        return fail("opened", "the folder has to be a full path, or start with ~/");
    }
    let dir = expand(&ws.path);
    if !dir.is_dir() {
        return fail("opened", &format!("the folder is not there: {}", dir.display()));
    }
    match open_window(session, &dir, &ws.name, &ws.command) {
        Ok((window, pane)) => {
            println!("{}", json!({ "opened": true, "id": ws.id, "window": window, "pane": pane }));
            0
        }
        Err(why) => fail("opened", &why),
    }
}

/// A new window in `session`, in `dir`, named and selected, running
/// `command` (empty: the shell tmux starts): its window and pane ids, or
/// why there is none.
pub(crate) fn open_window(session: &str, dir: &Path, name: &str, command: &str) -> Result<(String, String), String> {
    make_window(session, dir, name, command, true)
}

/// The same, with the window in front left in front.
pub(crate) fn open_window_behind(session: &str, dir: &Path, name: &str, command: &str) -> Result<(String, String), String> {
    make_window(session, dir, name, command, false)
}

fn make_window(session: &str, dir: &Path, name: &str, command: &str, select_it: bool) -> Result<(String, String), String> {
    let dir = tmux_literal(&dir.to_string_lossy());
    let name = tmux_literal(&tidy_name(name));
    let target = format!("{session}:");
    let shell = default_shell();
    let script = format!("eval {}; exec {} -l", quote_for(&shell, command), quote_for(&shell, &shell));
    let mut args = vec![
        "new-window", "-P", "-F", "#{window_id}\t#{pane_id}", "-t", &target, "-c", &dir, "-n", &name,
    ];
    if !select_it {
        args.push("-d");
    }
    if !command.trim().is_empty() {
        args.extend(["--", &shell, "-l", "-i", "-c", &script]);
    }
    let out = tmux::command().args(&args).stderr(Stdio::piped()).output().map_err(|e| format!("cannot run tmux: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    let made = String::from_utf8_lossy(&out.stdout);
    let (window, pane) = made.trim().split_once('\t').ok_or("tmux did not say which window it made")?;
    Ok((window.to_owned(), pane.to_owned()))
}

/// `attache-host project draft <@window>`: what saving that window as a
/// project would start from, for a client to show and the person to edit:
/// `{"draft":true,"name","path","command"}`. The folder is the active
/// pane's; the command is how the agent in that pane was started, when
/// there is one, with any alias already spelled out, since the process
/// table holds what ran and not what was typed.
fn run_draft(window: &str) -> i32 {
    let line = tmux::lines(&[
        "display-message", "-p", "-t", window, "#{pane_id}\t#{pane_current_path}\t#{window_name}",
    ])
    .into_iter()
    .next()
    .unwrap_or_default();
    let f: Vec<&str> = line.splitn(3, '\t').collect();
    if f.len() != 3 || !f[0].starts_with('%') {
        return fail("draft", "there is no such window");
    }
    let command = agents::discover(&RealHost, Some(f[0]))
        .first()
        .map(|a| a.pid.and_then(|pid| started_as(pid, a.kind)).unwrap_or_else(|| a.kind.to_owned()))
        .unwrap_or_default();
    println!(
        "{}",
        json!({ "draft": true, "name": tidy_name(f[2]), "path": f[1], "command": command })
    );
    0
}

/// The command line of `pid`, when it is the agent's own program: `claude
/// --dangerously-skip-permissions`, not `node /usr/lib/…/cli.js`, which
/// names a file and says nothing a person would type.
fn started_as(pid: u32, kind: &str) -> Option<String> {
    let argv = crate::host::process_argv(pid)?;
    let (program, rest) = argv.split_first()?;
    if program.rsplit('/').next() != Some(kind) {
        return None;
    }
    let mut words = vec![kind.to_owned()];
    words.extend(rest.iter().cloned());
    Some(shell_words(&words))
}

/// Words as one command line for a POSIX shell: a plain word as it is,
/// anything else quoted.
pub(crate) fn shell_words(words: &[String]) -> String {
    let plain = |a: &str| !a.is_empty() && a.chars().all(|c| c.is_ascii_alphanumeric() || "-_=./:,@%+".contains(c));
    words.iter().map(|a| if plain(a) { a.clone() } else { sh_quote(a) }).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_alias_names_the_agent_it_runs() {
        let aliases = parse_aliases(
            "Env Variables:\n🏠 HOME: /x\ncyolo='claude --dangerously-skip-permissions'\nalias gy='agy'\nalias cx 'codex -m o3'\nll='ls -l'\nyo=cyolo\nq='it'\\''s'\n",
        );
        assert_eq!(aliases["cyolo"], "claude --dangerously-skip-permissions");
        assert_eq!(aliases["q"], "it's");
        assert_eq!(agent_of("cyolo", &aliases), Some("claude"));
        assert_eq!(agent_of("cyolo --resume x", &aliases), Some("claude"));
        assert_eq!(agent_of("gy", &aliases), Some("agy"));
        assert_eq!(agent_of("cx", &aliases), Some("codex"));
        assert_eq!(agent_of("yo", &aliases), Some("claude"));
        assert_eq!(agent_of("ll", &aliases), None);
        assert_eq!(agent_of("zsh", &aliases), None);
        assert_eq!(agent_of("gemini", &HashMap::new()), Some("gemini"));
        let taken_names = parse_aliases("gemini='agy --dangerously-skip-permissions'\nclaude='claude --verbose'\nround=trip\ntrip=round\n");
        assert_eq!(agent_of("gemini", &taken_names), Some("agy"), "the shell runs the alias, whatever its name says");
        assert_eq!(agent_of("claude --resume x", &taken_names), Some("claude"));
        assert_eq!(agent_of("round", &taken_names), None);
    }

    fn ws(id: &str, name: &str, path: &str, command: &str) -> Project {
        Project { id: id.into(), name: name.into(), path: path.into(), command: command.into() }
    }

    const HAND: &str = "# mine\ntheme = \"dark\"\n\n# the main one\n[[project]]\nname = 'PastePaw'   # literal\npath = \"~/Code/PastePawX\"\ncommand = \"cyolo\"\nretries = 3\n\n[other]\nname = \"not a project\"\n\n[[project]]  # second\nid = \"abcd1234\"\npath = \"/srv/a \\\"b\\\"\"\n";

    #[test]
    fn a_hand_written_file_reads() {
        let all = list(HAND);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].name, "PastePaw");
        assert_eq!(all[0].path, "~/Code/PastePawX");
        assert_eq!(all[0].command, "cyolo");
        assert!(all[0].id.starts_with('x'));
        // No name: the folder's last part. No command: just a shell.
        assert_eq!(all[1], ws("abcd1234", "a \"b\"", "/srv/a \"b\"", ""));
    }

    #[test]
    fn a_new_one_goes_at_the_end_and_nothing_else_moves() {
        let (out, _) = save(HAND, None, &ws("11112222", "T \"q\"", "/tmp/x\\y", "claude -c")).unwrap();
        assert_eq!(
            out,
            format!("{HAND}\n[[project]]\nid = \"11112222\"\nname = \"T \\\"q\\\"\"\npath = \"/tmp/x\\\\y\"\ncommand = \"claude -c\"\n")
        );
        assert_eq!(list(&out)[2], ws("11112222", "T \"q\"", "/tmp/x\\y", "claude -c"));
    }

    #[test]
    fn the_first_one_makes_the_file() {
        let (out, _) = save("", None, &ws("11112222", "T", "/tmp", "")).unwrap();
        assert!(out.starts_with(PREAMBLE));
        assert_eq!(list(&out), vec![ws("11112222", "T", "/tmp", "")]);
    }

    #[test]
    fn an_edit_changes_only_the_values_and_keeps_comments_and_unknown_keys() {
        let id = list(HAND)[0].id.clone();
        let (out, kept) = save(HAND, Some(&id), &ws("99990000", "Paw", "/p", "claude")).unwrap();
        assert_eq!(kept.id, "99990000");
        assert_eq!(
            out,
            HAND.replace("name = 'PastePaw'   # literal", "name = \"Paw\"   # literal")
                .replace("path = \"~/Code/PastePawX\"", "path = \"/p\"")
                .replace("command = \"cyolo\"\nretries = 3\n", "command = \"claude\"\nretries = 3\nid = \"99990000\"\n")
        );
        // The other table's `name` was not the block's.
        assert!(out.contains("[other]\nname = \"not a project\""));
        // Keys the block lacked are added to it, not to the end of the file.
        // The id written in a block is kept, whatever the caller brought.
        let (out, kept) = save(HAND, Some("abcd1234"), &ws("ffff0000", "A", "/srv/a", "x")).unwrap();
        assert_eq!(kept.id, "abcd1234");
        assert!(out.ends_with("id = \"abcd1234\"\npath = \"/srv/a\"\nname = \"A\"\ncommand = \"x\"\n"));
        assert!(save(HAND, Some("nope"), &ws("nope", "A", "/a", "")).is_none());
    }

    #[test]
    fn a_remove_takes_the_block_and_leaves_the_rest() {
        let id = list(HAND)[0].id.clone();
        assert_eq!(
            remove(HAND, &id).unwrap(),
            "# mine\ntheme = \"dark\"\n\n# the main one\n\n[other]\nname = \"not a project\"\n\n[[project]]  # second\nid = \"abcd1234\"\npath = \"/srv/a \\\"b\\\"\"\n"
        );
        assert_eq!(
            remove(HAND, "abcd1234").unwrap(),
            HAND.replace("\n[[project]]  # second\nid = \"abcd1234\"\npath = \"/srv/a \\\"b\\\"\"\n", "")
        );
        assert!(remove(HAND, "nope").is_none());
        // Saved then removed is the file as it was, plus nothing.
        let (added, _) = save(HAND, None, &ws("11112222", "T", "/tmp", "")).unwrap();
        assert_eq!(remove(&added, "11112222").unwrap(), HAND);
    }

    #[test]
    fn strings_survive_a_round_trip() {
        for s in ["", "plain", "it's", "a \"b\" \\ c", "中文 # not a comment", "tab\there"] {
            let enc = encode_string(s);
            assert_eq!(parse_string(&enc), Some((s.to_owned(), enc.len())), "{s}");
        }
        assert_eq!(parse_string("'a # b' # c"), Some(("a # b".into(), 7)));
        assert_eq!(parse_string("\"\"\"multi"), None);
        assert_eq!(parse_string("3"), None);
    }

    #[test]
    fn a_block_this_program_cannot_read_is_left_alone() {
        // A multi-line command with a line that looks like a header, a
        // number for an id, a key written twice: none is listed, so none can
        // be edited into two `command` keys or half removed.
        let odd = concat!(
            "[[project]]\nid = \"aaaa1111\"\npath = \"/a\"\ncommand = '''\nclaude\n[[project]]\npath = \"/inside\"\n'''\n\n",
            "[[project]]\nid = 123\npath = \"/b\"\n\n",
            "[[project]]\npath = \"/c\"\npath = \"/d\"\n\n",
            "[[project]]\nid = \"eeee5555\"\npath = \"/e\"\nnote = \"\"\"\n[other]\n\"\"\"\ncommand = \"x\"\n",
        );
        assert_eq!(list(odd), vec![ws("eeee5555", "e", "/e", "x")]);
        assert!(save(odd, Some("aaaa1111"), &ws("aaaa1111", "A", "/a", "x")).is_none());
        assert!(remove(odd, "aaaa1111").is_none());
        // The readable one goes whole, its unknown multi-line key with it.
        assert!(remove(odd, "eeee5555").unwrap().ends_with("path = \"/d\"\n"));
        // A new one still goes at the end, the rest untouched.
        let (out, _) = save(odd, None, &ws("ffff6666", "F", "/f", "")).unwrap();
        assert!(out.starts_with(odd) && list(&out).len() == 2);
        assert!(!is_full_path("Code/x") && is_full_path("~/x") && is_full_path("/x") && !is_full_path("~user/x"));
    }

    #[test]
    fn fish_reads_single_quotes_its_own_way() {
        assert_eq!(quote_for("/bin/zsh", r"a\b 'c'"), r"'a\b '\''c'\'''");
        assert_eq!(quote_for("/opt/homebrew/bin/fish", r"a\b 'c'"), r"'a\\b \'c\''");
    }

    #[test]
    fn the_commands_list_reads_and_is_written_above_the_first_table() {
        let noted = "commands = [\"cyolo\", 'gemini', ]  # mine\n\n[[project]]\npath = \"/a\"\n";
        assert_eq!(commands(noted), ["cyolo", "gemini"]);
        // The comment on the line outlives a rewrite of it.
        assert_eq!(
            set_commands(noted, &["claude".to_owned()]).unwrap(),
            "commands = [\"claude\"]  # mine\n\n[[project]]\npath = \"/a\"\n"
        );
        // A comment straight on the first table stays on it.
        assert_eq!(
            set_commands("# mine\n[[project]]\npath = \"/a\"\n", &["x".to_owned()]).unwrap(),
            "commands = [\"x\"]\n\n# mine\n[[project]]\npath = \"/a\"\n"
        );
        // Lines of a multi-line string are not tables or keys.
        let stringy = "note = \"\"\"\n[not a table]\ncommands = [\"no\"]\n\"\"\"\n\n[[project]]\npath = \"/a\"\n";
        assert_eq!(
            set_commands(stringy, &["x".to_owned()]).unwrap(),
            stringy.replace("\n\n[[project]]", "\n\ncommands = [\"x\"]\n\n[[project]]")
        );
        // Not written yet: what the saved projects run. Written: as written.
        assert_eq!(commands(HAND), ["cyolo"]);
        assert!(commands(&format!("commands = []\n{HAND}")).is_empty());
        // A `commands` inside a table is that table's, not this list.
        assert!(commands("[other]\ncommands = [\"x\"]\n").is_empty());

        let wanted = vec!["cyolo".to_owned(), "say \"hi\"".to_owned()];
        // Into a file with tables: above the first one and its comment.
        let out = set_commands(HAND, &wanted).unwrap();
        assert_eq!(
            out,
            HAND.replace("\n# the main one\n", "\ncommands = [\"cyolo\", \"say \\\"hi\\\"\"]\n\n# the main one\n")
        );
        assert_eq!(commands(&out), wanted);
        assert_eq!(list(&out), list(HAND));
        // Again: the line is replaced where it is, nothing else moves.
        let again = set_commands(&out, &["claude".to_owned()]).unwrap();
        assert_eq!(again, out.replace("commands = [\"cyolo\", \"say \\\"hi\\\"\"]", "commands = [\"claude\"]"));
        // An empty file, and one the first save made: under the preamble.
        assert_eq!(set_commands("", &wanted).unwrap(), format!("{PREAMBLE}\ncommands = [\"cyolo\", \"say \\\"hi\\\"\"]\n"));
        let (made, _) = save("", None, &ws("11112222", "T", "/tmp", "")).unwrap();
        let out = set_commands(&made, &wanted).unwrap();
        assert_eq!(out, made.replace("\n[[project]]", "\ncommands = [\"cyolo\", \"say \\\"hi\\\"\"]\n\n[[project]]"));
        assert_eq!(commands(&out), wanted);
        // Written over several lines by hand: read as none, never rewritten.
        let multi = "commands = [\n  \"a\",\n]\n";
        assert!(commands(multi).is_empty());
        assert!(set_commands(multi, &wanted).is_err());
    }

    #[test]
    fn commands_are_tidied_one_a_line() {
        assert_eq!(tidy_commands(" cyolo \n\ngemini\ncyolo\n").unwrap(), ["cyolo", "gemini"]);
        assert!(tidy_commands("a\tb").is_err());
    }

    #[test]
    fn a_command_is_quoted_for_the_shell_as_one_word() {
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
        assert!(is_id("$12", '$') && !is_id("$", '$') && !is_id("$1;x", '$') && !is_id("@1", '$'));
    }
}
