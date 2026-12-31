//! `attache-host split <%pane> [--down] [--shell]`: a new pane beside
//! `%pane` (below it with `--down`), in the same window and the same
//! folder, running what that pane runs — the same agent, started the way it
//! was started, as a new conversation — or the person's shell with
//! `--shell`, or when the pane runs no agent. Prints
//! `{"split":true,"window","pane","command"}` (`command` null for a shell)
//! or `{"split":false,"why"}`.
//!
//! The decisions behind it are in `docs/split-panes.md`: a split is a real
//! tmux split, and the new pane copies the pane it was split from — there
//! is no "main pane". What "the same agent, started the way it was" means
//! is decided here and nowhere else, so the TUI and the phone, which both
//! call this, do the same thing.

use crate::agents;
use crate::agents::tmux_literal;
use crate::host::{process_argv, RealHost};
use crate::projects::{default_shell, fail, quote_for, shell_words};
use crate::{screen, tmux};
use serde_json::json;
use std::process::Stdio;

pub fn run(args: &[String]) -> i32 {
    let Some(pane) = args.first().filter(|p| screen::is_pane(p)) else {
        eprintln!("usage: attache-host split <%pane> [--down] [--shell]");
        return 2;
    };
    let down = args.iter().any(|a| a == "--down");
    let shell_only = args.iter().any(|a| a == "--shell");
    let Some(dir) = tmux::lines(&["display-message", "-p", "-t", pane, "#{pane_current_path}"])
        .into_iter()
        .next()
        .filter(|d| d.starts_with('/'))
    else {
        return fail("split", "there is no such pane");
    };
    let command = if shell_only {
        None
    } else {
        agents::discover(&RealHost, Some(pane)).first().map(|a| {
            let argv = a.pid.and_then(process_argv).unwrap_or_default();
            shell_words(&fresh_command(a.kind, &argv))
        })
    };
    match open_beside(pane, down, &dir, command.as_deref()) {
        Ok((window, new_pane)) => {
            println!("{}", json!({ "split": true, "window": window, "pane": new_pane, "command": command }));
            0
        }
        Err(why) => fail("split", &why),
    }
}

/// A new pane beside `pane` (below it with `down`) in the folder `dir`,
/// running `command`, else the shell: its window's id and its own.
pub(crate) fn open_beside(pane: &str, down: bool, dir: &str, command: Option<&str>) -> Result<(String, String), String> {
    let mut tmux_args: Vec<String> = ["split-window", "-P", "-F", "#{window_id}\t#{pane_id}", "-t", pane]
        .iter()
        .map(|s| s.to_string())
        .collect();
    tmux_args.push(if down { "-v" } else { "-h" }.into());
    tmux_args.extend(["-c".into(), tmux_literal(dir)]);
    if let Some(cmd) = command {
        tmux_args.push("--".into());
        tmux_args.extend(in_shell(cmd));
    }
    let out = tmux::command().args(&tmux_args).stderr(Stdio::piped()).output().map_err(|e| format!("cannot run tmux: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    let made = String::from_utf8_lossy(&out.stdout);
    let (window, new_pane) = made.trim().split_once('\t').ok_or("tmux did not say which pane it made")?;
    Ok((window.to_owned(), new_pane.to_owned()))
}

/// The words that start `command` in a new pane, as `project open` starts
/// one: the person's own shell, so their aliases and PATH are there, with a
/// shell left when the agent ends.
pub fn in_shell(command: &str) -> Vec<String> {
    let shell = default_shell();
    let script = format!("eval {}; exec {} -l", quote_for(&shell, command), quote_for(&shell, &shell));
    vec![shell, "-l".into(), "-i".into(), "-c".into(), script]
}

/// How each agent's command line is read: which options take a value,
/// which continue or name a conversation (dropped: the new pane is a new
/// conversation), and which are known to take none. Read from `claude
/// --help` (2.1.346) and `agy --help`, 2026-12-12.
struct Flags {
    /// Continue, resume or name a conversation; dropped with their value.
    drop_with_value: &'static [&'static str],
    /// The same, with a value that may be left out.
    drop_maybe_value: &'static [&'static str],
    /// The same, with no value.
    drop: &'static [&'static str],
    /// Kept, with exactly one value.
    value: &'static [&'static str],
    /// Kept, with every word up to the next option (commander's `<x...>`).
    values: &'static [&'static str],
    /// Kept, with a value that may be left out.
    maybe_value: &'static [&'static str],
    /// Kept, with no value: a plain word after one is the first prompt.
    switch: &'static [&'static str],
}

const CLAUDE: Flags = Flags {
    drop_with_value: &["--session-id", "-n", "--name"],
    drop_maybe_value: &["-r", "--resume", "--from-pr", "--teleport", "-w", "--worktree", "--cloud"],
    drop: &["-c", "--continue", "--fork-session", "--tmux"],
    value: &[
        "--agent", "--agents", "--append-system-prompt", "--append-system-prompt-file", "--system-prompt",
        "--system-prompt-file", "--autocompact", "--debug-file", "--effort", "--environment", "--fallback-model",
        "--input-format", "--json-schema", "--max-budget-usd", "--model", "--output-format", "--permission-mode",
        "--permission-prompts", "--plugin-dir", "--plugin-url", "--remote-control-session-name-prefix", "--settings",
        "--setting-sources", "--system-prompt-snapshot",
    ],
    values: &[
        "--add-dir", "--allowedTools", "--allowed-tools", "--betas", "--disallowedTools", "--disallowed-tools", "--file",
        "--mcp-config", "--tools",
    ],
    maybe_value: &["-d", "--debug", "--prompt-suggestions", "--remote-control"],
    switch: &[
        "--dangerously-skip-permissions", "--allow-dangerously-skip-permissions", "--verbose", "--ide", "--chrome",
        "--no-chrome", "--strict-mcp-config", "--bare", "--brief", "--safe-mode", "--restricted",
        "--disable-slash-commands", "--bg", "--background", "--allow-account-switch", "--ax-screen-reader",
        "--exclude-dynamic-system-prompt-sections", "--no-session-persistence",
    ],
};

const AGY: Flags = Flags {
    drop_with_value: &["--conversation", "-r", "--resume", "-i", "--prompt-interactive"],
    drop_maybe_value: &[],
    drop: &["-c", "--continue", "--new-project"],
    value: &[
        "--add-dir", "--agent", "--effort", "--input-format", "--json-schema", "--log-file", "--mode", "--model",
        "--output-format", "--print-timeout", "--project", "--settings",
    ],
    values: &[],
    maybe_value: &[],
    switch: &["--dangerously-skip-permissions", "--disable-slash-commands", "--remote-agent", "--remote-control", "--sandbox"],
};

/// The command line for a new conversation with the agent `argv` is: the
/// program by its name (`claude`, as typed, not the path it resolved to),
/// every option it was started with, and none that continues, resumes or
/// names a conversation, nor the first prompt given on the line (that
/// question was this pane's; asking it again is not what a split means).
/// An argv that is not the agent's own program (a `node …/cli.js`, or none
/// read) gives the bare name.
///
/// An option this table does not know keeps the word after it unless that
/// word has a space in it: a value usually has none and a prompt usually
/// has, and keeping a value matters more than dropping a prompt.
pub fn fresh_command(kind: &str, argv: &[String]) -> Vec<String> {
    let mut out = vec![kind.to_owned()];
    let Some((program, rest)) = argv.split_first() else { return out };
    if program.rsplit('/').next() != Some(kind) {
        return out;
    }
    let flags = match kind {
        "claude" => &CLAUDE,
        "agy" => &AGY,
        // Codex resumes with a subcommand: `codex resume <id>`.
        "codex" => {
            let mut words = rest.iter().peekable();
            while let Some(w) = words.next() {
                if w == "resume" {
                    words.next_if(|n| !n.starts_with('-'));
                    continue;
                }
                if w == "--last" || w.contains(char::is_whitespace) {
                    continue;
                }
                out.push(w.clone());
            }
            return out;
        }
        _ => {
            out.extend(rest.iter().filter(|w| !w.contains(char::is_whitespace)).cloned());
            return out;
        }
    };
    let is_option = |w: &str| w.starts_with('-') && w.len() > 1;
    let mut i = 0;
    while i < rest.len() {
        let w = &rest[i];
        i += 1;
        if !is_option(w) {
            // A plain word nothing took as a value: the first prompt.
            continue;
        }
        if w == "--" {
            // Everything after is the prompt.
            break;
        }
        let (name, inline) = match w.split_once('=') {
            Some((n, _)) if n.starts_with("--") => (n, true),
            _ => (w.as_str(), false),
        };
        let next_plain = |i: usize| rest.get(i).filter(|n| !is_option(n));
        if flags.drop.contains(&name) {
            continue;
        }
        if flags.drop_with_value.contains(&name) {
            if !inline && next_plain(i).is_some() {
                i += 1;
            }
            continue;
        }
        if flags.drop_maybe_value.contains(&name) {
            if !inline && next_plain(i).is_some_and(|n| !n.contains(char::is_whitespace)) {
                i += 1;
            }
            continue;
        }
        out.push(w.clone());
        if inline {
            continue;
        }
        if flags.value.contains(&name) {
            if let Some(v) = next_plain(i) {
                out.push(v.clone());
                i += 1;
            }
        } else if flags.values.contains(&name) {
            while let Some(v) = next_plain(i) {
                out.push(v.clone());
                i += 1;
            }
        } else if flags.switch.contains(&name) {
        } else if let Some(v) = next_plain(i).filter(|v| !v.contains(char::is_whitespace)) {
            // An optional value, or an option this table does not know.
            out.push(v.clone());
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh(kind: &str, line: &[&str]) -> String {
        let argv: Vec<String> = line.iter().map(|s| s.to_string()).collect();
        shell_words(&fresh_command(kind, &argv))
    }

    #[test]
    fn claude_keeps_its_options_and_drops_the_conversation() {
        assert_eq!(fresh("claude", &["claude"]), "claude");
        assert_eq!(fresh("claude", &["/Users/x/.local/bin/claude", "--model", "opus"]), "claude --model opus");
        assert_eq!(
            fresh("claude", &["claude", "--dangerously-skip-permissions", "--resume", "abc-123", "--effort", "high"]),
            "claude --dangerously-skip-permissions --effort high"
        );
        assert_eq!(fresh("claude", &["claude", "-c", "--model=opus"]), "claude --model=opus");
        assert_eq!(fresh("claude", &["claude", "--resume=abc", "--session-id", "u-1", "--fork-session"]), "claude");
        // `-r` alone opens the picker; its value may be left out.
        assert_eq!(fresh("claude", &["claude", "-r", "--verbose"]), "claude --verbose");
        assert_eq!(fresh("claude", &["claude", "-n", "my session", "--ide"]), "claude --ide");
    }

    #[test]
    fn claude_drops_the_first_prompt_and_keeps_values_with_spaces() {
        assert_eq!(fresh("claude", &["claude", "explain tmux"]), "claude");
        assert_eq!(fresh("claude", &["claude", "--model", "opus", "explain tmux"]), "claude --model opus");
        assert_eq!(
            fresh("claude", &["claude", "--dangerously-skip-permissions", "hi"]),
            "claude --dangerously-skip-permissions"
        );
        assert_eq!(
            fresh("claude", &["claude", "--append-system-prompt", "be brief", "go"]),
            "claude --append-system-prompt 'be brief'"
        );
        assert_eq!(fresh("claude", &["claude", "--add-dir", "/a", "/b", "--verbose"]), "claude --add-dir /a /b --verbose");
        assert_eq!(fresh("claude", &["claude", "--verbose", "--", "a prompt"]), "claude --verbose");
    }

    #[test]
    fn an_unknown_option_keeps_a_value_without_spaces() {
        assert_eq!(fresh("claude", &["claude", "--new-thing", "x", "a prompt"]), "claude --new-thing x");
        assert_eq!(fresh("claude", &["claude", "--new-thing", "a prompt"]), "claude --new-thing");
    }

    #[test]
    fn agy_drops_its_conversation() {
        assert_eq!(
            fresh("agy", &["agy", "--conversation=abc", "--model", "gemini-4", "-c"]),
            "agy --model gemini-4"
        );
        assert_eq!(fresh("agy", &["agy", "-r", "abc", "--sandbox"]), "agy --sandbox");
        assert_eq!(fresh("agy", &["agy", "-i", "do this", "--mode", "plan"]), "agy --mode plan");
    }

    #[test]
    fn codex_drops_its_resume_subcommand() {
        assert_eq!(fresh("codex", &["codex", "resume", "abc", "--model", "o9"]), "codex --model o9");
        assert_eq!(fresh("codex", &["codex", "resume", "--last"]), "codex");
    }

    #[test]
    fn another_program_gives_the_bare_name() {
        assert_eq!(fresh("claude", &["node", "/usr/lib/claude/cli.js", "--model", "x"]), "claude");
        assert_eq!(fresh("claude", &[]), "claude");
    }
}
