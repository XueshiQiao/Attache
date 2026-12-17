//! The TUI's settings: its keys and its `[[host]]` and `[[tool]]` blocks in
//! `~/.config/attache/config.toml`, the one configuration file on a machine
//! (the owner's rule, 2026-12-09, issue #51), which attache-host's tables
//! (`[[tag]]`, `[[project]]`, `[[icon]]`, `[guard]`) share. Every write is a
//! read-modify-write under `~/.local/state/attache/config.lock`, the lock
//! attache-host takes too, and changes only what it means to; until 2026-12-09
//! the settings were `~/.config/attache-tui.toml`, moved in once by `load`.
//! What a host *holds* — tags, projects, icons, the guard — is not a
//! setting of any client; it stays on the host, read through attache-host.
//! `docs/tui-remote.md` has the design.

use std::path::PathBuf;

/// One `[[host]]` block, validated: a machine whose tmux this program
/// reaches over ssh.
#[derive(Clone, Debug, PartialEq)]
pub struct HostConfig {
    /// What the rail calls it. "local" is taken by this machine.
    pub name: String,
    /// The ssh destination, given to ssh after `--`.
    pub ssh: String,
    /// tmux on that host by its full path, when the block names one; else
    /// it is looked for on the first connection.
    pub tmux_path: Option<String>,
    /// `-L name` or `-S path` on that host; empty for its default server.
    pub tmux_server: Vec<String>,
    /// Overrides the global `git_tool_command` on this host.
    pub git_tool_command: Option<String>,
    /// `ssh -F <file>`: for a scratch config in a test.
    pub ssh_config: Option<String>,
    /// What the rail's heading says instead of `name` (`label`). Only a
    /// word on screen: `name` stays the host's identity everywhere else.
    pub label: Option<String>,
}

/// What a tool follows: when it needs a new copy, and which machine runs it
/// (`docs/tui-tools.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// A new copy for each folder, on the current window's host.
    Folder,
    /// One copy per host, on the current window's host.
    Host,
    /// One copy, always on this machine.
    Local,
}

impl Scope {
    pub const ALL: [Scope; 3] = [Scope::Folder, Scope::Host, Scope::Local];

    pub fn word(self) -> &'static str {
        match self {
            Scope::Folder => "folder",
            Scope::Host => "host",
            Scope::Local => "local",
        }
    }

    fn from_word(word: &str) -> Option<Scope> {
        Scope::ALL.into_iter().find(|s| s.word() == word)
    }
}

/// One `[[tool]]` block: a terminal program of the person's choosing on the
/// right-hand side. Paths are full paths, always (the owner's rule,
/// 2026-12-08): Add Tool… finds them, and a block that names a bare program
/// is refused rather than looked up on every start.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolConfig {
    pub name: String,
    /// The program on this machine (`program`), when it has one there.
    pub program: Option<String>,
    pub args: Vec<String>,
    pub scope: Scope,
    /// Left running when out of sight instead of paused.
    pub keep_running: bool,
    /// The program on each other host, by the host's name (`program_on`):
    /// the same tool is at a different path on a Linux box than on a Mac.
    pub program_on: std::collections::BTreeMap<String, String>,
}

impl ToolConfig {
    /// The full path on `host` ("local" for this machine).
    pub fn program_for(&self, host: &str) -> Option<&str> {
        if host == "local" { self.program.as_deref() } else { self.program_on.get(host).map(String::as_str) }
    }

    /// The program's own name, for looking it up on a host that has no
    /// path yet.
    pub fn program_name(&self) -> Option<String> {
        let any = self.program.as_deref().or_else(|| self.program_on.values().next().map(String::as_str))?;
        std::path::Path::new(any).file_name().map(|n| n.to_string_lossy().into_owned())
    }
}

/// The names the built-in tools already have.
pub const BUILT_IN_TOOLS: [&str; 3] = ["Git", "PRs", "Issues"];

#[derive(Debug)]
pub struct Settings {
    pub rail_git: bool,
    pub rail_agent_text: bool,
    /// `resume_after_tmux_restart`: after tmux restarts, resume every
    /// conversation the cards hold without waiting for the menu (the
    /// owner's choice, 2026-12-14). On unless set to false.
    pub resume_after_restart: bool,
    pub git_tool_command: Option<String>,
    /// This machine's tmux server: `-L name` or `-S path` from the top-level
    /// `tmux_socket` (the Mac app's key of the same name), empty for the
    /// default one.
    pub local_server: Vec<String>,
    pub hosts: Vec<HostConfig>,
    pub tools: Vec<ToolConfig>,
    /// What the rail's heading calls this machine instead of "This
    /// machine" (`local_label`).
    pub local_label: Option<String>,
    /// What could not be used, each completing "config.toml …". Said
    /// out loud, never skipped quietly: a host that silently fails to
    /// appear reads as data loss to whoever wrote its block.
    pub problems: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            rail_git: true,
            rail_agent_text: true,
            resume_after_restart: true,
            git_tool_command: None,
            local_server: Vec::new(),
            hosts: Vec::new(),
            tools: Vec::new(),
            local_label: None,
            problems: Vec::new(),
        }
    }
}

fn home() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("HOME")?))
}

/// The file's path, through a link into a dotfiles folder when there is
/// one, so a rename lands on the real file.
pub fn path() -> Option<PathBuf> {
    let path = home()?.join(".config/attache/config.toml");
    Some(std::fs::canonicalize(&path).unwrap_or(path))
}

/// The settings file until 2026-12-09.
fn older_path() -> Option<PathBuf> {
    Some(home()?.join(".config/attache-tui.toml"))
}

/// The lock every writer of the file holds, attache-host included.
fn lock() -> Result<std::fs::File, String> {
    use std::os::unix::io::AsRawFd;
    let path = home().ok_or("There is no home folder.")?.join(".local/state/attache/config.lock");
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&path).map_err(|e| e.to_string())?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        // SAFETY: flock on a descriptor this function owns.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(file);
        }
        if std::time::Instant::now() >= deadline {
            return Err("Another program is still changing the settings file.".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Writes `text` so that no reader ever sees half of it.
fn write_whole(path: &std::path::Path, text: &str) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let dir = path.parent().ok_or("There is no folder for the settings file.")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!(".config.toml.{}.tmp", std::process::id()));
    std::fs::write(&tmp, text).map_err(|e| format!("Could not write {}: {e}", tmp.display()))?;
    if let Ok(meta) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(meta.permissions().mode()));
    }
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("Could not write {}: {e}", path.display())
    })
}

/// The file as it is now; a missing file is every default. The older
/// settings file is moved in first, once.
pub fn load() -> Settings {
    if let Err(why) = move_older_in() {
        let mut s = match path().map(std::fs::read_to_string) {
            Some(Ok(text)) => parse(&text),
            _ => Settings::default(),
        };
        s.problems.push(format!("could not take in ~/.config/attache-tui.toml: {why}"));
        return s;
    }
    match path().map(std::fs::read_to_string) {
        Some(Ok(text)) => parse(&text),
        _ => Settings::default(),
    }
}

/// `~/.config/attache-tui.toml` into the one file, then removed. Run before
/// the interface is up, so its file work is allowed on the main thread.
fn move_older_in() -> Result<(), String> {
    let Some(old_path) = older_path() else { return Ok(()) };
    let Ok(old) = std::fs::read_to_string(&old_path) else { return Ok(()) };
    let _lock = lock()?;
    let path = path().ok_or("There is no home folder.")?;
    let current = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("Could not read {}: {e}", path.display())),
    };
    let merged = merged(&current, &old)?;
    write_whole(&path, &merged)?;
    let _ = std::fs::remove_file(&old_path);
    Ok(())
}

/// `current` with the older file's settings in it, as text: its keys above
/// the first table go in above `current`'s first table (a key `current`
/// already has is kept as a comment — the one in force wins), and its
/// tables — `[[host]]`, `[[tool]]` with each one's `[tool.program_on]` —
/// after everything, in the order they were written. Everything already in
/// `current` stays byte for byte, and the older file's comments come along.
///
/// Text, not a TOML document re-rendered: the first version merged with
/// toml_edit, which kept each `[tool.program_on]`'s position from the older
/// file while the `[[tool]]` above it moved, so the table came out ahead of
/// its tool and the whole file stopped parsing (2026-12-09, on the owner's
/// machine). The result must parse, or nothing is written.
pub fn merged(current: &str, old: &str) -> Result<String, String> {
    let have: toml::Table = if current.trim().is_empty() {
        toml::Table::new()
    } else {
        current.parse().map_err(|e: toml::de::Error| format!("~/.config/attache/config.toml could not be read: {}", e.message()))?
    };
    old.parse::<toml::Table>().map_err(|e| format!("it could not be read: {}", e.message()))?;
    let old_lines: Vec<&str> = old.trim_end_matches('\n').split('\n').collect();
    let is_header = |l: &str| l.trim_start().starts_with('[');
    let split = old_lines.iter().position(|l| is_header(l)).unwrap_or(old_lines.len());
    let mut keys: Vec<String> = Vec::new();
    let mut comments: Vec<&str> = Vec::new();
    for line in &old_lines[..split] {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            comments.push(line);
            continue;
        }
        let key = t.split('=').next().unwrap_or("").trim().trim_matches(|c| c == '"' || c == '\'');
        keys.push(if have.contains_key(key) { format!("# {line}") } else { (*line).to_string() });
    }
    let mut lines: Vec<String> = if current.is_empty() {
        Vec::new()
    } else {
        current.trim_end_matches('\n').split('\n').map(str::to_string).collect()
    };
    if !keys.is_empty() {
        let at = lines.iter().position(|l| is_header(l)).unwrap_or(lines.len());
        let mut block = vec!["# moved here from ~/.config/attache-tui.toml".to_string()];
        block.extend(keys);
        if at < lines.len() {
            block.push(String::new());
        }
        lines.splice(at..at, block);
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str("# ---- moved here from ~/.config/attache-tui.toml ----\n");
    for line in comments.iter().chain(old_lines[split..].iter()) {
        out.push_str(line);
        out.push('\n');
    }
    out.parse::<toml::Table>().map_err(|e| format!("the two files would not make one that reads: {}", e.message()))?;
    Ok(out)
}

pub fn parse(text: &str) -> Settings {
    let mut out = Settings::default();
    let table = match text.parse::<toml::Table>() {
        Ok(t) => t,
        Err(e) => {
            let first = e.to_string().lines().next().unwrap_or("").to_string();
            out.problems.push(format!("could not be read: {first}"));
            return out;
        }
    };
    let flag = |key: &str, problems: &mut Vec<String>| match table.get(key) {
        None => true,
        Some(toml::Value::Boolean(b)) => *b,
        Some(_) => {
            problems.push(format!("has a {key} that is not true or false"));
            true
        }
    };
    out.rail_git = flag("sidebar_shows_git", &mut out.problems);
    out.rail_agent_text = flag("sidebar_shows_agent_text", &mut out.problems);
    out.resume_after_restart = flag("resume_after_tmux_restart", &mut out.problems);
    out.git_tool_command = table
        .get("git_tool_command")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    match table.get("tmux_socket").map(|v| v.as_str().map(str::trim)) {
        None | Some(Some("")) => {}
        Some(Some(s)) if s.contains('\'') || s.chars().any(char::is_control) => {
            out.problems.push("has a tmux_socket with a quote or a control character in it".into())
        }
        Some(Some(s)) => out.local_server = server_args(s),
        Some(None) => out.problems.push("has a tmux_socket that is not text".into()),
    }
    match table.get("local_label") {
        None => {}
        Some(toml::Value::String(s)) if s.chars().any(char::is_control) => {
            out.problems.push("has a local_label with a control character in it".into())
        }
        Some(toml::Value::String(s)) => out.local_label = Some(s.trim().to_string()).filter(|s| !s.is_empty()),
        Some(_) => out.problems.push("has a local_label that is not text".into()),
    }
    match table.get("host") {
        None => {}
        Some(toml::Value::Array(blocks)) => {
            for block in blocks {
                match block.as_table().ok_or_else(|| "has a host that is not a [[host]] block".to_string()).and_then(parse_host) {
                    Ok(host) if out.hosts.iter().any(|h| h.name == host.name) => {
                        out.problems.push(format!("has two hosts named \"{}\"; the second is left out", host.name))
                    }
                    Ok(host) => out.hosts.push(host),
                    Err(why) => out.problems.push(why),
                }
            }
        }
        Some(_) => out.problems.push("has a host that is not a [[host]] block".into()),
    }
    match table.get("tool") {
        None => {}
        Some(toml::Value::Array(blocks)) => {
            for block in blocks {
                match block.as_table().ok_or_else(|| "has a tool that is not a [[tool]] block".to_string()).and_then(parse_tool) {
                    Ok(tool) if out.tools.iter().any(|t| t.name.eq_ignore_ascii_case(&tool.name)) => {
                        out.problems.push(format!("has two tools named \"{}\"; the second is left out", tool.name))
                    }
                    Ok(tool) => out.tools.push(tool),
                    Err(why) => out.problems.push(why),
                }
            }
        }
        Some(_) => out.problems.push("has a tool that is not a [[tool]] block".into()),
    }
    out
}

/// A full path, and nothing a shell or a terminal could read as more.
fn full_path(value: &str) -> bool {
    value.starts_with('/') && !value.chars().any(char::is_control)
}

fn parse_tool(block: &toml::Table) -> Result<ToolConfig, String> {
    let name = match block.get("name") {
        Some(toml::Value::String(s)) => s.trim().to_string(),
        _ => return Err("has a tool with no name".into()),
    };
    if name.is_empty() {
        return Err("has a tool with no name".into());
    }
    if name.chars().any(char::is_control) {
        return Err("has a tool with a control character in its name".into());
    }
    if BUILT_IN_TOOLS.iter().any(|b| b.eq_ignore_ascii_case(&name)) {
        return Err(format!("has a tool named \"{name}\", which a built-in tool is called"));
    }
    let within = |why: &str| format!("has a tool \"{name}\" {why}");
    let program = match block.get("program") {
        None => None,
        Some(toml::Value::String(s)) if full_path(s.trim()) => Some(s.trim().to_string()),
        Some(_) => return Err(within("whose program is not a full path (it must start with /)")),
    };
    let args = match block.get("args") {
        None => Vec::new(),
        Some(toml::Value::Array(items)) => {
            let mut args = Vec::new();
            for item in items {
                match item.as_str() {
                    Some(a) if !a.chars().any(char::is_control) => args.push(a.to_string()),
                    _ => return Err(within("with an argument that is not text, or has a control character in it")),
                }
            }
            args
        }
        Some(_) => return Err(within("whose args is not a list")),
    };
    let scope = match block.get("scope") {
        None => Scope::Folder,
        Some(toml::Value::String(s)) => {
            Scope::from_word(s.trim()).ok_or_else(|| within("whose scope is not \"folder\", \"host\" or \"local\""))?
        }
        Some(_) => return Err(within("whose scope is not text")),
    };
    let keep_running = match block.get("keep_running") {
        None => false,
        Some(toml::Value::Boolean(b)) => *b,
        Some(_) => return Err(within("whose keep_running is not true or false")),
    };
    let mut program_on = std::collections::BTreeMap::new();
    match block.get("program_on") {
        None => {}
        Some(toml::Value::Table(hosts)) => {
            for (host, path) in hosts {
                match path.as_str().map(str::trim) {
                    Some(p) if full_path(p) => {
                        program_on.insert(host.clone(), p.to_string());
                    }
                    _ => return Err(within(&format!("whose program on {host} is not a full path"))),
                }
            }
        }
        Some(_) => return Err(within("whose program_on is not a table")),
    }
    if scope == Scope::Local && program.is_none() {
        return Err(within("that runs on this machine but has no program"));
    }
    if program.is_none() && program_on.is_empty() {
        return Err(within("with no program"));
    }
    Ok(ToolConfig { name, program, args, scope, keep_running, program_on })
}

/// Reads the settings file, applies `edit` to it, and writes it back with
/// everything else, comments included, as it was. Off the main thread only.
pub fn edit_file(edit: impl FnOnce(&str) -> Result<String, String>) -> Result<(), String> {
    let _lock = lock()?;
    let path = path().ok_or("There is no home folder.")?;
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("Could not read {}: {e}", path.display())),
    };
    let out = edit(&text)?;
    if out == text {
        return Ok(());
    }
    write_whole(&path, &out)
}

/// The file's text with `tool` added at the end as a `[[tool]]` block.
pub fn with_tool(text: &str, tool: &ToolConfig) -> Result<String, String> {
    let mut doc: toml_edit::DocumentMut =
        text.parse().map_err(|e: toml_edit::TomlError| format!("The settings file could not be read: {}", e.message()))?;
    let mut block = toml_edit::Table::new();
    block.insert("name", toml_edit::value(tool.name.as_str()));
    if let Some(program) = &tool.program {
        block.insert("program", toml_edit::value(program.as_str()));
    }
    if !tool.args.is_empty() {
        let args: toml_edit::Array = tool.args.iter().map(String::as_str).collect();
        block.insert("args", toml_edit::value(args));
    }
    block.insert("scope", toml_edit::value(tool.scope.word()));
    if tool.keep_running {
        block.insert("keep_running", toml_edit::value(true));
    }
    if !tool.program_on.is_empty() {
        let mut on = toml_edit::Table::new();
        for (host, path) in &tool.program_on {
            on.insert(host, toml_edit::value(path.as_str()));
        }
        block.insert("program_on", toml_edit::Item::Table(on));
    }
    match doc.get_mut("tool") {
        None => {
            let mut blocks = toml_edit::ArrayOfTables::new();
            blocks.push(block);
            doc.insert("tool", toml_edit::Item::ArrayOfTables(blocks));
        }
        Some(item) => item.as_array_of_tables_mut().ok_or("The settings file has a tool that is not a [[tool]] block.")?.push(block),
    }
    Ok(doc.to_string())
}

/// The file's text with the tool `name`'s full path on `host` written in:
/// `program` for this machine ("local"), else `program_on.<host>`.
pub fn with_tool_path(text: &str, name: &str, host: &str, path: &str) -> Result<String, String> {
    if !full_path(path) {
        return Err(format!("{path} is not a full path."));
    }
    let mut doc: toml_edit::DocumentMut =
        text.parse().map_err(|e: toml_edit::TomlError| format!("The settings file could not be read: {}", e.message()))?;
    let block = doc
        .get_mut("tool")
        .and_then(|t| t.as_array_of_tables_mut())
        .and_then(|blocks| blocks.iter_mut().find(|b| b.get("name").and_then(|n| n.as_str()).map(str::trim) == Some(name)))
        .ok_or_else(|| format!("There is no [[tool]] block named {name}."))?;
    if host == "local" {
        block.insert("program", toml_edit::value(path));
    } else {
        let on = block.entry("program_on").or_insert(toml_edit::Item::Table(toml_edit::Table::new()));
        on.as_table_like_mut().ok_or("That tool's program_on is not a table.")?.insert(host, toml_edit::value(path));
    }
    Ok(doc.to_string())
}

fn parse_host(block: &toml::Table) -> Result<HostConfig, String> {
    let text = |key: &str| -> Result<String, String> {
        match block.get(key) {
            None => Ok(String::new()),
            Some(toml::Value::String(s)) => Ok(s.trim().to_string()),
            Some(_) => Err(format!("has a host whose {key} is not text")),
        }
    };
    let name = text("name")?;
    if name.is_empty() {
        return Err("has a host with no name".into());
    }
    refuse(&name, "name")?;
    if name.eq_ignore_ascii_case("local") {
        return Err("has a host named \"local\", which is this machine's name".into());
    }
    let within = |why: String| format!("has a host \"{name}\" {why}");
    let ssh = text("ssh")?;
    if ssh.is_empty() {
        return Err(within("with no ssh destination".into()));
    }
    refuse(&ssh, "ssh destination").map_err(within)?;
    // `--` already stops ssh reading it as an option; refusing the shape too
    // is the same belt-and-braces as the ids.
    if ssh.starts_with('-') || ssh.contains(char::is_whitespace) {
        return Err(within("whose ssh destination starts with \"-\" or has a space in it".into()));
    }
    let tmux_path = text("tmux_path")?;
    refuse(&tmux_path, "tmux_path").map_err(within)?;
    let socket = text("tmux_socket")?;
    refuse(&socket, "tmux_socket").map_err(within)?;
    let tmux_server = server_args(&socket);
    let git = text("git_tool_command")?;
    refuse(&git, "git_tool_command").map_err(within)?;
    let ssh_config = text("ssh_config")?;
    refuse(&ssh_config, "ssh_config").map_err(within)?;
    // Never reaches a shell, so a quote is fine ("Joey's Mac").
    let label = text("label")?;
    if label.chars().any(char::is_control) {
        return Err(within("with a control character in its label".into()));
    }
    let some = |s: String| (!s.is_empty()).then_some(s);
    Ok(HostConfig {
        name: name.clone(),
        ssh,
        tmux_path: some(tmux_path),
        tmux_server,
        git_tool_command: some(git),
        ssh_config: some(ssh_config),
        label: some(label),
    })
}

/// Writes what the rail calls `host` — "local" for this machine — into the
/// settings file: `local_label` at the top, or `label` in the host's
/// `[[host]]` block. An empty label removes the key, giving the default
/// back. Everything else in the file, comments included, stays as it was.
pub fn save_label(host: &str, label: &str) -> Result<(), String> {
    edit_file(|text| with_label(text, host, label))
}

/// `save_label` on the file's text.
pub fn with_label(text: &str, host: &str, label: &str) -> Result<String, String> {
    let label = label.trim();
    if label.chars().any(char::is_control) {
        return Err("A name cannot have a control character in it.".into());
    }
    let mut doc: toml_edit::DocumentMut =
        text.parse().map_err(|e: toml_edit::TomlError| format!("The settings file could not be read: {}", e.message()))?;
    let table = if host == "local" {
        doc.as_table_mut()
    } else {
        doc.get_mut("host")
            .and_then(|h| h.as_array_of_tables_mut())
            .and_then(|blocks| blocks.iter_mut().find(|b| b.get("name").and_then(|n| n.as_str()).map(str::trim) == Some(host)))
            .ok_or_else(|| format!("There is no [[host]] block named {host}."))?
    };
    let key = if host == "local" { "local_label" } else { "label" };
    if label.is_empty() {
        table.remove(key);
    } else {
        table.insert(key, toml_edit::value(label));
    }
    Ok(doc.to_string())
}

/// `tmux_socket` as tmux's arguments: a path for `-S`, a name for `-L`.
fn server_args(socket: &str) -> Vec<String> {
    match socket {
        "" => Vec::new(),
        s if s.contains('/') => vec!["-S".into(), s.into()],
        s => vec!["-L".into(), s.into()],
    }
}

/// What every field refuses. Each value ends up one shell away on the far
/// side; quoting is total, but as everywhere in this project the category is
/// removed first and then everything is quoted as well.
fn refuse(value: &str, field: &str) -> Result<(), String> {
    if value.contains('\'') {
        return Err(format!("with a single quote in its {field}"));
    }
    if value.chars().any(|c| c.is_control()) {
        return Err(format!("with a control character in its {field}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_older_file_moves_in_beside_what_is_there() {
        let current = "# mine\ncommands = [\"cyolo\"]\nlocal_label = \"Kept\"\n\n[[tag]]\nid = \"a1\"\n\n[[host]]\nname = \"one\"\nssh = \"one\"\n";
        let old = "# the TUI's\ntmux_socket = \"x\"\nlocal_label = \"Old\"\n\n[[host]]\nname = \"two\" # note\nssh = \"two\"\n\n[[tool]]\nname = \"t\"\nprogram = \"/bin/t\"\nscope = \"host\"\n\n[tool.program_on]\ntwo = \"/opt/t\"\n\n[[tool]]\nname = \"u\"\nprogram = \"/bin/u\"\nscope = \"folder\"\n\n[tool.program_on]\ntwo = \"/opt/u\"\n";
        let out = merged(current, old).unwrap();
        assert!(out.starts_with("# mine\ncommands = [\"cyolo\"]\nlocal_label = \"Kept\"\n"), "{out}");
        let s = parse(&out);
        assert_eq!(s.local_label.as_deref(), Some("Kept"), "the key already in force wins");
        assert_eq!(s.local_server, vec!["-L".to_string(), "x".to_string()]);
        assert_eq!(s.hosts.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(), ["one", "two"]);
        // Each tool keeps its own `program_on` (the toml_edit version put
        // these ahead of their tools and the file stopped parsing).
        assert_eq!(s.tools.iter().map(|t| (t.name.as_str(), t.program_for("two"))).collect::<Vec<_>>(), [("t", Some("/opt/t")), ("u", Some("/opt/u"))]);
        assert!(s.problems.is_empty(), "{:?}", s.problems);
        assert!(out.contains("[[tag]]\nid = \"a1\""), "attache-host's tables stay: {out}");
        assert!(out.contains("# note"), "a block's comment comes with it: {out}");
        // Into nothing: the older file as it was, give or take spacing.
        let s = parse(&merged("", old).unwrap());
        assert_eq!((s.hosts.len(), s.tools.len()), (1, 2));
        // Two files that cannot make one that reads: nothing is made.
        assert!(merged("tool = 1\n", old).is_err());
    }

    #[test]
    fn a_label_is_written_and_nothing_else_moves() {
        let text = "# my settings\nsidebar_shows_git = false # note\n\n[[host]]\nname = \"M1\" # the studio\nssh = \"m1\"\n\n[[host]]\nname = \"mini\"\nssh = \"mini\"\n";
        let one = with_label(text, "M1", "Joey's Studio").unwrap();
        assert_eq!(
            one,
            "# my settings\nsidebar_shows_git = false # note\n\n[[host]]\nname = \"M1\" # the studio\nssh = \"m1\"\nlabel = \"Joey's Studio\"\n\n[[host]]\nname = \"mini\"\nssh = \"mini\"\n"
        );
        let s = parse(&with_label(&one, "local", "MacBook").unwrap());
        assert_eq!(s.local_label.as_deref(), Some("MacBook"));
        assert_eq!(s.hosts[0].label.as_deref(), Some("Joey's Studio"));
        assert_eq!(s.hosts[1].label, None);
        assert!(!s.rail_git && s.problems.is_empty());
        // Empty gives the default back, byte for byte.
        assert_eq!(with_label(&one, "M1", "  ").unwrap(), text);
        assert_eq!(with_label("", "local", "Air").unwrap(), "local_label = \"Air\"\n");
        assert!(with_label(text, "nope", "x").is_err());
        assert!(with_label(text, "M1", "a\nb").is_err());
    }

    #[test]
    fn tools_are_read_and_bad_blocks_are_named() {
        let s = parse(
            r#"
            [[tool]]
            name = "htop"
            program = "/opt/homebrew/bin/htop"
            args = ["-d", "20"]
            scope = "host"
            [tool.program_on]
            seoul = "/usr/bin/htop"

            [[tool]]
            name = "Mac"
            program = "/opt/homebrew/bin/macmon"
            scope = "local"
            keep_running = true

            [[tool]]
            name = "bare"
            program = "htop"

            [[tool]]
            name = "git"
            program = "/usr/bin/git"

            [[tool]]
            name = "nowhere"
            scope = "local"
            [tool.program_on]
            seoul = "/usr/bin/x"

            [[tool]]
            name = "HTOP"
            program = "/usr/bin/htop"
            "#,
        );
        assert_eq!(s.tools.len(), 2, "{:?}", s.problems);
        assert_eq!(s.tools[0].scope, Scope::Host);
        assert_eq!(s.tools[0].args, vec!["-d", "20"]);
        assert_eq!(s.tools[0].program_for("seoul"), Some("/usr/bin/htop"));
        assert_eq!(s.tools[0].program_for("local"), Some("/opt/homebrew/bin/htop"));
        assert_eq!(s.tools[0].program_for("mini"), None);
        assert_eq!(s.tools[0].program_name().as_deref(), Some("htop"));
        assert!(s.tools[1].keep_running && s.tools[1].scope == Scope::Local);
        // A bare name, a built-in's name, a local tool with no local path,
        // and a second "htop" in other letters.
        assert_eq!(s.problems.len(), 4, "{:?}", s.problems);
    }

    #[test]
    fn a_tool_is_added_and_a_path_written_and_nothing_else_moves() {
        let text = "# mine\nsidebar_shows_git = false # note\n\n[[host]]\nname = \"seoul\"\nssh = \"seoul\"\n";
        let tool = ToolConfig {
            name: "htop".into(),
            program: Some("/opt/homebrew/bin/htop".into()),
            args: vec!["-d".into(), "20".into()],
            scope: Scope::Host,
            keep_running: false,
            program_on: Default::default(),
        };
        let one = with_tool(text, &tool).unwrap();
        assert!(one.starts_with(text), "{one}");
        assert_eq!(parse(&one).tools, vec![tool.clone()]);
        let two = with_tool_path(&one, "htop", "seoul", "/usr/bin/htop").unwrap();
        assert!(two.starts_with(text), "{two}");
        let read = parse(&two);
        assert!(read.problems.is_empty(), "{:?}", read.problems);
        assert_eq!(read.tools[0].program_for("seoul"), Some("/usr/bin/htop"));
        assert_eq!(read.hosts.len(), 1);
        // A host name that is not a bare key is quoted, and read back.
        let three = with_tool_path(&two, "htop", "my box", "/bin/htop").unwrap();
        assert_eq!(parse(&three).tools[0].program_for("my box"), Some("/bin/htop"));
        assert!(with_tool_path(&two, "htop", "seoul", "htop").is_err());
        assert!(with_tool_path(&two, "nope", "seoul", "/x").is_err());
        let local = with_tool_path(&two, "htop", "local", "/usr/local/bin/htop").unwrap();
        assert_eq!(parse(&local).tools[0].program.as_deref(), Some("/usr/local/bin/htop"));
    }

    #[test]
    fn an_empty_file_is_every_default() {
        let s = parse("");
        assert!(s.rail_git && s.rail_agent_text && s.resume_after_restart);
        assert!(s.hosts.is_empty() && s.problems.is_empty());
    }

    #[test]
    fn resuming_after_a_restart_can_be_turned_off() {
        assert!(!parse("resume_after_tmux_restart = false\n").resume_after_restart);
        let s = parse("resume_after_tmux_restart = \"no\"\n");
        assert!(s.resume_after_restart && s.problems.len() == 1);
    }

    #[test]
    fn hosts_are_read_and_bad_blocks_are_named() {
        let s = parse(
            r#"
            sidebar_shows_git = false
            git_tool_command = "gitui"

            [[host]]
            name = "mini"
            ssh = "mini"
            tmux_path = "/opt/homebrew/bin/tmux"
            tmux_socket = "work"

            [[host]]
            name = "mini"
            ssh = "other"

            [[host]]
            name = "local"
            ssh = "x"

            [[host]]
            name = "bad"
            ssh = "-oProxyCommand=evil"

            [[host]]
            name = "quote"
            ssh = "a'b"

            [[host]]
            name = "box"
            ssh = "me@box"
            tmux_socket = "/tmp/s"
            "#,
        );
        assert!(!s.rail_git && s.rail_agent_text);
        assert_eq!(s.git_tool_command.as_deref(), Some("gitui"));
        assert_eq!(s.hosts.len(), 2);
        assert_eq!(s.hosts[0].tmux_server, vec!["-L", "work"]);
        assert_eq!(s.hosts[0].tmux_path.as_deref(), Some("/opt/homebrew/bin/tmux"));
        assert_eq!(s.hosts[1].name, "box");
        assert_eq!(s.hosts[1].tmux_server, vec!["-S", "/tmp/s"]);
        assert_eq!(s.problems.len(), 4, "{:?}", s.problems);
    }

    #[test]
    fn an_unreadable_file_says_so_and_keeps_the_defaults() {
        let s = parse("sidebar_shows_git = ");
        assert!(s.rail_git);
        assert_eq!(s.problems.len(), 1);
    }
}
