//! The TUI's own settings: `~/.config/attache-tui.toml`.
//!
//! Its own file and not the Mac app's (`attache.toml`): the owner decided on
//! 2026-12-05 that the TUI stands as a client of its own. `[[host]]` blocks
//! use the Mac app's field names, so one can be copied between the two
//! files. What a host *holds* — tags, projects, icons, the guard — is not a
//! setting of any client; it stays on the host, read through attache-cli.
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

#[derive(Debug)]
pub struct Settings {
    pub rail_git: bool,
    pub rail_agent_text: bool,
    pub git_tool_command: Option<String>,
    /// This machine's tmux server: `-L name` or `-S path` from the top-level
    /// `tmux_socket` (the Mac app's key of the same name), empty for the
    /// default one.
    pub local_server: Vec<String>,
    pub hosts: Vec<HostConfig>,
    /// What the rail's heading calls this machine instead of "This
    /// machine" (`local_label`).
    pub local_label: Option<String>,
    /// What could not be used, each completing "attache-tui.toml …". Said
    /// out loud, never skipped quietly: a host that silently fails to
    /// appear reads as data loss to whoever wrote its block.
    pub problems: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            rail_git: true,
            rail_agent_text: true,
            git_tool_command: None,
            local_server: Vec::new(),
            hosts: Vec::new(),
            local_label: None,
            problems: Vec::new(),
        }
    }
}

pub fn path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("HOME")?).join(".config/attache-tui.toml"))
}

/// The file as it is now; a missing file is every default.
pub fn load() -> Settings {
    match path().map(std::fs::read_to_string) {
        Some(Ok(text)) => parse(&text),
        _ => Settings::default(),
    }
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
    out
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
    let path = path().ok_or("There is no home folder.")?;
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("Could not read {}: {e}", path.display())),
    };
    let out = with_label(&text, host, label)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, out).map_err(|e| format!("Could not write {}: {e}", path.display()))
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
    fn an_empty_file_is_every_default() {
        let s = parse("");
        assert!(s.rail_git && s.rail_agent_text);
        assert!(s.hosts.is_empty() && s.problems.is_empty());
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
