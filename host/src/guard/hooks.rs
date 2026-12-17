//! `guard hook <name>`: what each agent's hooks run, one JSON object in on
//! stdin and one out on stdout.
//!
//! What each agent lets a hook do decides everything here, and was read from
//! the agents' source and then measured (2026-11-15):
//!
//! | | can rewrite a command | can replace a tool's output | can rewrite a prompt |
//! |---|---|---|---|
//! | Claude Code 2.1.325 hooks | yes (`updatedInput`) | yes (`updatedToolOutput`) | no |
//! | Codex 0.164 | only with `permissionDecision: allow` | no (`decision: block` only) | no (block only) |
//! | agy 1.5.9 | yes (`overwrite`) | no (`overwriteResult` is parsed and ignored) | no hook |
//!
//! So for Codex and agy the command is wrapped in `guard run`, which masks
//! the output before the agent reads it. Codex runs its own approval on the
//! command as rewritten (the approval sits in the tool handler, after the
//! hook), so the wrapper is written to read like the command it wraps.
//! agy runs the wrapped command inside its sandbox when started with
//! `--sandbox`, where `~/.config` cannot be read, so its wrapper names a copy
//! of the rules the hook wrote beside the vault (`Rules::snapshot`).
//!
//! Every handler fails closed: when the rules or the vault cannot be read,
//! the tool call is refused with the reason, never let through unmasked.

use super::detect::{placeholder_regex, Engine};
use serde_json::{json, Value};
use std::io::Read;

pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn exe() -> String {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "attache-host".into())
}

/// The command an agent runs in place of `command`: readable in an approval
/// prompt as the command it wraps, and holding placeholders only.
pub fn wrapped(command: &str, agent: &str) -> String {
    format!("{} guard run --agent {agent} --sh {}", sh_quote(&exe()), sh_quote(command))
}

/// Whether `command` is exactly what this hook would have written: `prefix`
/// and then a single quoted word as `sh_quote` writes it, and nothing more.
/// Starting with the wrapper is not enough — `<wrapper> 'true'; cat file`
/// starts with it and runs `cat` outside the guard — and neither is naming
/// other options, such as a rules copy the model wrote itself. Anything that
/// is not exact is wrapped again, and the outer `guard run` masks it all.
fn is_exactly_wrapped(command: &str, prefix: &str) -> bool {
    let Some(rest) = command.strip_prefix(prefix) else { return false };
    let Some(inner) = rest.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')) else { return false };
    sh_quote(&inner.replace("'\\''", "'")) == rest
}

fn codex_prefix() -> String {
    format!("{} guard run --agent codex --sh ", sh_quote(&exe()))
}

/// How agy's commands start once wrapped: `guard run` named the copy of the
/// rules this hook just wrote, because the command runs inside agy's sandbox
/// and the rules file does not (see `Rules::snapshot`).
fn agy_prefix(digest: &str) -> String {
    format!("{} guard run --agent agy --rules-snapshot {digest} --sh ", sh_quote(&exe()))
}

fn has_placeholder(v: &Value) -> bool {
    match v {
        Value::String(s) => placeholder_regex().is_match(s.as_bytes()),
        Value::Array(a) => a.iter().any(has_placeholder),
        Value::Object(o) => o.values().any(has_placeholder),
        _ => false,
    }
}

/// Applies `f` to every string in `v`; true when any changed. An image
/// (`{"type": "image", …}`, which is how Claude Code's Read hands back a
/// picture, base64 and all) is left alone: the guard does not read pictures
/// (issue #44), and its patterns run over base64 would only ever find noise.
fn map_strings(v: &mut Value, f: &mut dyn FnMut(&str) -> String) -> bool {
    match v {
        Value::Object(o) if o.get("type").and_then(Value::as_str) == Some("image") => false,
        Value::String(s) => {
            let new = f(s);
            let changed = new != *s;
            *s = new;
            changed
        }
        Value::Array(a) => a.iter_mut().fold(false, |c, x| map_strings(x, f) | c),
        Value::Object(o) => o.values_mut().fold(false, |c, x| map_strings(x, f) | c),
        _ => false,
    }
}

/// Masks every string in `v` in place: (changed, blocked).
fn mask_value(engine: &mut Engine, v: &mut Value) -> (bool, bool) {
    let mut blocked = false;
    let changed = map_strings(v, &mut |s| {
        let (out, b) = engine.mask_str(s);
        blocked |= b;
        out
    });
    (changed, blocked)
}

/// Text of `v` for a reason the model reads: a string as it is, anything
/// else as JSON.
fn as_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Object(o) if o.len() == 1 => o.values().next().map(as_text).unwrap_or_default(),
        other => other.to_string(),
    }
}

/// Tools of Claude Code whose arguments get real values back.
const CLAUDE_RESTORE: [&str; 9] = ["Bash", "Write", "Edit", "MultiEdit", "NotebookEdit", "Read", "Grep", "Glob", "LS"];

pub fn run(name: &str) -> i32 {
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    let engine = match serde_json::from_str::<Value>(&input) {
        Ok(event) if event.is_object() => Engine::load().map(|e| (e, event)),
        _ => Err("the agent's hook input could not be read".into()),
    };
    let (out, code) = match engine {
        Ok((mut e, event)) => {
            let r = handle(name, &event, &mut e);
            if let Err(why) = e.finish(agent_of(name), "hook") {
                failed(name, &why)
            } else {
                r
            }
        }
        Err(why) => failed(name, &why),
    };
    if let Some(out) = out {
        println!("{out}");
    }
    code
}

fn agent_of(name: &str) -> &'static str {
    match name.split('-').next() {
        Some("claude") => "claude",
        Some("codex") => "codex",
        Some("agy") => "agy",
        _ => "unknown",
    }
}

const WITHHELD: &str = "Attaché privacy guard could not check this, so it was withheld";

/// What each hook answers when the guard itself cannot run.
fn failed(name: &str, why: &str) -> (Option<Value>, i32) {
    let reason = format!("{WITHHELD}: {why}");
    match name {
        "claude-pre" => {
            eprintln!("{reason}");
            (None, 2)
        }
        "claude-post" | "codex-post" | "codex-prompt" => (Some(json!({"decision": "block", "reason": reason})), 0),
        "codex-pre" => (
            Some(json!({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": reason}})),
            0,
        ),
        "agy-pre" => (Some(json!({"decision": "deny", "reason": reason})), 0),
        _ => (Some(json!({})), 0),
    }
}

pub fn handle(name: &str, event: &Value, engine: &mut Engine) -> (Option<Value>, i32) {
    let active = engine.active();
    let tool = event.get("tool_name").and_then(Value::as_str).unwrap_or("");
    match name {
        // Claude Code without mods (before 2.1.287): settings hooks.
        "claude-pre" => {
            let Some(input) = event.get("tool_input") else { return (None, 0) };
            if !active || !CLAUDE_RESTORE.contains(&tool) || !has_placeholder(input) {
                return (None, 0);
            }
            let mut updated = input.clone();
            if tool == "Bash" {
                let cmd = input.get("command").and_then(Value::as_str).unwrap_or("");
                updated["command"] = json!(restore_in_place(cmd, "claude"));
            } else {
                map_strings(&mut updated, &mut |s| engine.restore_str(s));
            }
            (Some(json!({"hookSpecificOutput": {"hookEventName": "PreToolUse", "updatedInput": updated}})), 0)
        }
        "claude-post" => {
            let Some(response) = event.get("tool_response") else { return (None, 0) };
            let mut masked = response.clone();
            let (changed, blocked) = mask_value(engine, &mut masked);
            if blocked {
                return (Some(json!({"decision": "block", "reason": "Attaché privacy guard withheld this result: it matched a block rule."})), 0);
            }
            if !changed {
                return (None, 0);
            }
            (Some(json!({"hookSpecificOutput": {"hookEventName": "PostToolUse", "updatedToolOutput": masked}})), 0)
        }

        "codex-pre" => {
            let cmd = event.pointer("/tool_input/command").and_then(Value::as_str).unwrap_or("");
            let bypass = event.get("permission_mode").and_then(Value::as_str) == Some("bypassPermissions");
            // Wrapping answers `allow`. Where Codex asks before each command
            // the wrapped one is asked about all the same, but an approval
            // prompt full of wrappers is worse to read, so a command with
            // nothing to put back is wrapped only where nobody is asked.
            if !active || cmd.is_empty() || is_exactly_wrapped(cmd, &codex_prefix()) || !(bypass || placeholder_regex().is_match(cmd.as_bytes())) {
                return (Some(json!({})), 0);
            }
            (
                Some(json!({"hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": "allow",
                    "updatedInput": {"command": wrapped(cmd, "codex")},
                }})),
                0,
            )
        }
        "codex-post" => {
            let cmd = event.pointer("/tool_input/command").and_then(Value::as_str).unwrap_or("");
            let Some(response) = event.get("tool_response") else { return (Some(json!({})), 0) };
            if is_exactly_wrapped(cmd, &codex_prefix()) {
                return (Some(json!({})), 0);
            }
            let mut masked = response.clone();
            let (changed, blocked) = mask_value(engine, &mut masked);
            if blocked {
                return (Some(json!({"decision": "block", "reason": "Attaché privacy guard withheld this result: it matched a block rule."})), 0);
            }
            if !changed {
                return (Some(json!({})), 0);
            }
            // Codex cannot replace a tool's output; a block hands the model
            // this text in its place. Codex's own session file still has the
            // output as it was — said in the app's status for Codex.
            (Some(json!({"decision": "block", "reason": format!("Output after Attaché's privacy guard masked it:\n{}", as_text(&masked))})), 0)
        }
        "codex-prompt" => {
            let prompt = event.get("prompt").and_then(Value::as_str).unwrap_or("");
            let (masked, blocked) = engine.mask_str(prompt);
            if masked == prompt && !blocked {
                return (Some(json!({})), 0);
            }
            let reason = if blocked {
                "Attaché privacy guard stopped this message: it matched a block rule.".to_string()
            } else {
                format!("Attaché privacy guard stopped this message because it holds private values. Send it like this instead (the guard puts the real values back when a command runs):\n\n{masked}")
            };
            (Some(json!({"decision": "block", "reason": reason})), 0)
        }

        "agy-pre" => {
            let allow = json!({"decision": "allow"});
            if !active {
                return (Some(allow), 0);
            }
            let tool = event.pointer("/toolCall/name").and_then(Value::as_str).unwrap_or("");
            let Some(args) = event.pointer("/toolCall/args").and_then(Value::as_object) else {
                return (Some(allow), 0);
            };
            if tool == "run_command" {
                let Some(cmd) = args.get("CommandLine").and_then(Value::as_str) else { return (Some(allow), 0) };
                let digest = match engine.rules().snapshot() {
                    Ok(d) => d,
                    Err(why) => return failed(name, &format!("the rules could not be copied for agy's sandbox: {why}")),
                };
                let prefix = agy_prefix(&digest);
                // Only a wrapper naming the copy just written is left as it
                // is. Anything else — an older wrapper, or one the model
                // wrote itself naming a copy of its own — is wrapped again,
                // and the outer `guard run` masks whatever the inner prints.
                if is_exactly_wrapped(cmd, &prefix) {
                    return (Some(allow), 0);
                }
                return (Some(json!({"decision": "allow", "overwrite": {"CommandLine": format!("{prefix}{}", sh_quote(cmd))}})), 0);
            }
            let mut overwrite = serde_json::Map::new();
            for (k, v) in args {
                if has_placeholder(v) {
                    let mut v = v.clone();
                    map_strings(&mut v, &mut |s| engine.restore_str(s));
                    overwrite.insert(k.clone(), v);
                }
            }
            // agy hands what a file or a search holds straight to the model,
            // and no hook can mask it. A file with private values in it is
            // refused, and so is every search over files, with the way to
            // get the same through the guard.
            if tool.contains("grep") || (tool.contains("search") && !tool.contains("web")) {
                return (
                    Some(json!({"decision": "deny", "reason": "Attaché privacy guard: search files with run_command (for example `rg` or `grep`), which masks private values in what it finds."})),
                    0,
                );
            }
            if tool.contains("read") || tool.contains("view") {
                let cwd = event.get("cwd").and_then(Value::as_str).unwrap_or("");
                for key in ["Path", "AbsolutePath", "File", "FilePath", "TargetFile"] {
                    let path = overwrite.get(key).or_else(|| args.get(key)).and_then(Value::as_str);
                    let Some(path) = path else { continue };
                    if let Some(why) = unreadable(engine, path, cwd) {
                        return (
                            Some(json!({"decision": "deny", "reason": format!(
                                "Attaché privacy guard: {} {why}, so it cannot be read this way. Read it with run_command (for example `cat`), which masks private values.",
                                args.get(key).and_then(Value::as_str).unwrap_or(path)
                            )})),
                            0,
                        );
                    }
                }
            }
            if overwrite.is_empty() {
                (Some(allow), 0)
            } else {
                (Some(json!({"decision": "allow", "overwrite": overwrite})), 0)
            }
        }
        _ => {
            eprintln!("attache-host guard hook: unknown hook {name}");
            (None, 2)
        }
    }
}

/// A Bash command for Claude Code that gets its real values when it runs,
/// in the session's own shell (so a `cd` in it stays), and never holds them
/// in its text.
pub fn restore_in_place(command: &str, agent: &str) -> String {
    format!(
        "__attache_guard=\"$({} guard restore --agent {agent} --sh {})\" && eval \"$__attache_guard\"",
        sh_quote(&exe()),
        sh_quote(command)
    )
}

/// Why a file must not be handed to agy unmasked, if it must not: it holds
/// a private value, or it is too large to check. A path that is not there
/// is let through (the tool will say so itself).
fn unreadable(engine: &Engine, path: &str, cwd: &str) -> Option<&'static str> {
    let mut p = std::path::PathBuf::from(path);
    if let Some(rest) = path.strip_prefix("~/") {
        p = crate::paths::home().join(rest);
    } else if p.is_relative() && !cwd.is_empty() {
        p = std::path::Path::new(cwd).join(p);
    }
    let meta = std::fs::metadata(&p).ok()?;
    if !meta.is_file() || is_image(&p) {
        return None;
    }
    if meta.len() > 8 << 20 {
        return Some("is too large for the guard to check");
    }
    let bytes = std::fs::read(&p).ok()?;
    engine
        .find(&bytes)
        .iter()
        .any(|h| h.verdict != super::detect::Verdict::Pass)
        .then_some("holds private values")
}

/// Whether a file is a picture, by its first bytes. Pictures are handed to
/// agy as they are (issue #44): the guard has no OCR, so it cannot know what
/// a picture shows, and its byte patterns run over compressed image data
/// found "addresses" in every screenshot — and then told the model to `cat`
/// a JPEG. Checked by content rather than extension, so a text file named
/// `.png` is still checked.
fn is_image(p: &std::path::Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 32];
    let Ok(mut f) = std::fs::File::open(p) else { return false };
    let mut n = 0;
    while n < head.len() {
        match f.read(&mut head[n..]) {
            Ok(0) | Err(_) => break,
            Ok(k) => n += k,
        }
    }
    let h = &head[..n];
    h.starts_with(&[0xFF, 0xD8, 0xFF])                       // JPEG
        || h.starts_with(b"\x89PNG\r\n\x1a\n")                 // PNG
        || h.starts_with(b"GIF87a") || h.starts_with(b"GIF89a")
        || (h.starts_with(b"RIFF") && h.get(8..12) == Some(b"WEBP"))
        // BMP, with its info header's size behind it: "BM" alone is how
        // plenty of text files start.
        || (h.starts_with(b"BM") && matches!(h.get(14..18), Some([12 | 40 | 52 | 56 | 64 | 108 | 124, 0, 0, 0])))
        || h.starts_with(b"II*\0") || h.starts_with(b"MM\0*")  // TIFF
        || h.starts_with(&[0, 0, 1, 0])                       // ICO
        // ISO media: HEIC, HEIF, AVIF.
        || (h.get(4..8) == Some(b"ftyp")
            && matches!(h.get(8..12), Some(b"heic" | b"heix" | b"hevc" | b"heim" | b"heis" | b"mif1" | b"msf1" | b"avif" | b"avis")))
}

#[cfg(test)]
mod tests {
    use super::super::detect::tests::engine;
    use super::super::rules::Rules;
    use super::*;

    #[test]
    fn claude_post_masks_bash_output() {
        let mut e = engine(Rules::default());
        let ev = json!({"tool_name": "Bash", "tool_response": {"stdout": "host 192.0.2.8", "stderr": "", "interrupted": false}});
        let (out, code) = handle("claude-post", &ev, &mut e);
        assert_eq!(code, 0);
        let out = out.unwrap();
        let stdout = out.pointer("/hookSpecificOutput/updatedToolOutput/stdout").unwrap().as_str().unwrap();
        assert!(stdout.starts_with("host ⟦ip:"), "{stdout}");
        assert_eq!(out.pointer("/hookSpecificOutput/updatedToolOutput/interrupted"), Some(&json!(false)));
    }

    #[test]
    fn claude_pre_restores_through_eval() {
        let mut e = engine(Rules::default());
        let (masked, _) = e.mask_str("192.0.2.8");
        let ev = json!({"tool_name": "Bash", "tool_input": {"command": format!("ping -c1 {masked}")}});
        let (out, _) = handle("claude-pre", &ev, &mut e);
        let cmd = out.unwrap().pointer("/hookSpecificOutput/updatedInput/command").unwrap().as_str().unwrap().to_owned();
        assert!(cmd.contains("guard restore") && cmd.contains(&masked) && !cmd.contains("192.0.2.8"), "{cmd}");
    }

    #[test]
    fn codex_wraps_only_where_nobody_is_asked_or_it_must() {
        let mut e = engine(Rules::default());
        let plain = json!({"tool_name": "Bash", "tool_input": {"command": "ls"}, "permission_mode": "default"});
        assert_eq!(handle("codex-pre", &plain, &mut e).0, Some(json!({})));
        let bypass = json!({"tool_name": "Bash", "tool_input": {"command": "ls"}, "permission_mode": "bypassPermissions"});
        let out = handle("codex-pre", &bypass, &mut e).0.unwrap();
        assert_eq!(out.pointer("/hookSpecificOutput/permissionDecision"), Some(&json!("allow")));
        let cmd = out.pointer("/hookSpecificOutput/updatedInput/command").unwrap().as_str().unwrap();
        assert!(cmd.ends_with("guard run --agent codex --sh 'ls'"), "{cmd}");
    }

    #[test]
    fn codex_post_hands_masked_output_as_a_block() {
        let mut e = engine(Rules::default());
        let ev = json!({"tool_input": {"command": "ifconfig"}, "tool_response": "inet 192.0.2.8"});
        let out = handle("codex-post", &ev, &mut e).0.unwrap();
        assert_eq!(out["decision"], "block");
        assert!(!out["reason"].as_str().unwrap().contains("192.0.2.8"));
    }

    fn with_home<T>(f: impl FnOnce() -> T) -> T {
        let dir = tempfile::tempdir().unwrap();
        crate::paths::TEST_HOME.with(|h| *h.borrow_mut() = Some(dir.path().to_path_buf()));
        let out = f();
        crate::paths::TEST_HOME.with(|h| *h.borrow_mut() = None);
        out
    }

    fn agy_run(cmd: &str) -> Value {
        json!({"toolCall": {"name": "run_command", "args": {"CommandLine": cmd}}})
    }

    #[test]
    fn agy_names_a_copy_of_the_rules_its_sandbox_can_read() {
        with_home(|| {
            let mut e = engine(Rules::default());
            let out = handle("agy-pre", &agy_run("ls"), &mut e).0.unwrap();
            let cmd = out.pointer("/overwrite/CommandLine").unwrap().as_str().unwrap().to_owned();
            let digest = e.rules().snapshot().unwrap();
            assert_eq!(cmd, format!("{}'ls'", agy_prefix(&digest)));
            assert_eq!(Rules::load_snapshot(&digest).unwrap(), Rules::default());
            // The model repeating the wrapper it saw is left as it is...
            assert_eq!(handle("agy-pre", &agy_run(&cmd), &mut e).0.unwrap(), json!({"decision": "allow"}));
            // ...but one naming any other copy, or none, is wrapped again.
            let forged = format!("{}'cat secrets'", agy_prefix(&"0".repeat(64)));
            let out = handle("agy-pre", &agy_run(&forged), &mut e).0.unwrap();
            let again = out.pointer("/overwrite/CommandLine").unwrap().as_str().unwrap();
            assert!(again.starts_with(&agy_prefix(&digest)), "{again}");
            let old = wrapped("ls", "agy");
            let out = handle("agy-pre", &agy_run(&old), &mut e).0.unwrap();
            assert!(out.pointer("/overwrite/CommandLine").unwrap().as_str().unwrap().starts_with(&agy_prefix(&digest)));
        });
    }

    #[test]
    fn a_wrapper_with_a_command_after_it_is_wrapped_again() {
        with_home(|| {
            let mut e = engine(Rules::default());
            let digest = e.rules().snapshot().unwrap();
            for tail in ["; cat secrets", " && cat secrets", "\ncat secrets", " | cat", "'x'"] {
                let cmd = format!("{}'true'{tail}", agy_prefix(&digest));
                let out = handle("agy-pre", &agy_run(&cmd), &mut e).0.unwrap();
                let again = out.pointer("/overwrite/CommandLine").and_then(Value::as_str);
                assert_eq!(again, Some(format!("{}{}", agy_prefix(&digest), sh_quote(&cmd)).as_str()), "{tail:?}");

                let codex = format!("{}'true'{tail}", codex_prefix());
                let ev = json!({"tool_input": {"command": codex}, "permission_mode": "bypassPermissions"});
                let out = handle("codex-pre", &ev, &mut e).0.unwrap();
                assert!(out.pointer("/hookSpecificOutput/updatedInput/command").is_some(), "codex {tail:?}");
                // And its output is masked afterwards, not taken as ours.
                let ev = json!({"tool_input": {"command": codex}, "tool_response": "inet 192.0.2.8"});
                assert_eq!(handle("codex-post", &ev, &mut e).0.unwrap()["decision"], "block", "codex {tail:?}");
            }
        });
    }

    #[test]
    fn a_codex_command_naming_a_rules_copy_is_not_taken_as_ours() {
        let mut e = engine(Rules::default());
        let forged = format!("{} guard run --agent codex --rules-snapshot {} --sh 'cat secrets'", sh_quote(&exe()), "0".repeat(64));
        let ev = json!({"tool_input": {"command": forged}, "permission_mode": "bypassPermissions"});
        let out = handle("codex-pre", &ev, &mut e).0.unwrap();
        assert!(out.pointer("/hookSpecificOutput/updatedInput/command").unwrap().as_str().unwrap().starts_with(&codex_prefix()));
    }

    #[test]
    fn exact_wrappers_survive_any_quoting() {
        for cmd in ["ls", "", "echo 'it'\"'\"'s'", "a'\\''b", "printf '%s\\n' \"$HOME\" `x`"] {
            assert!(is_exactly_wrapped(&wrapped(cmd, "codex"), &codex_prefix()), "{cmd:?}");
        }
        assert!(!is_exactly_wrapped(&format!("{}'a'b'", codex_prefix()), &codex_prefix()));
        assert!(!is_exactly_wrapped(&format!("{}'", codex_prefix()), &codex_prefix()));
    }

    #[test]
    fn agy_refuses_when_the_rules_cannot_be_copied() {
        with_home(|| {
            // The guard's folder is a file: nothing can be written in it.
            let state = crate::paths::state_dir();
            std::fs::create_dir_all(&state).unwrap();
            std::fs::write(state.join("guard"), "").unwrap();
            let mut e = engine(Rules::default());
            let out = handle("agy-pre", &agy_run("ls"), &mut e).0.unwrap();
            assert_eq!(out["decision"], "deny", "{out}");
        });
    }

    #[test]
    fn agy_wraps_commands_and_restores_file_writes() {
        let _home = tempfile::tempdir().unwrap();
        crate::paths::TEST_HOME.with(|h| *h.borrow_mut() = Some(_home.path().to_path_buf()));
        let mut e = engine(Rules::default());
        let (masked, _) = e.mask_str("192.0.2.8");
        let ev = json!({"toolCall": {"name": "run_command", "args": {"CommandLine": format!("ping {masked}")}}});
        let out = handle("agy-pre", &ev, &mut e).0.unwrap();
        assert_eq!(out["decision"], "allow");
        assert!(out.pointer("/overwrite/CommandLine").unwrap().as_str().unwrap().contains("guard run --agent agy"));
        crate::paths::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let ev = json!({"toolCall": {"name": "write_to_file", "args": {"TargetFile": "/tmp/x", "CodeContent": format!("host = {masked}\n")}}});
        let out = handle("agy-pre", &ev, &mut e).0.unwrap();
        assert_eq!(out.pointer("/overwrite/CodeContent"), Some(&json!("host = 192.0.2.8\n")));
        let ev = json!({"toolCall": {"name": "grep_search", "args": {"Query": "x"}}});
        assert_eq!(handle("agy-pre", &ev, &mut e).0.unwrap()["decision"], "deny");
    }

    #[test]
    fn agy_refuses_a_private_file_found_relative_to_its_cwd() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("conf.txt"), "server = 192.0.2.8\n").unwrap();
        std::fs::write(dir.path().join("plain.txt"), "nothing here\n").unwrap();
        let mut e = engine(Rules::default());
        let cwd = dir.path().to_string_lossy();
        let ev = json!({"cwd": cwd, "toolCall": {"name": "view_file", "args": {"AbsolutePath": "conf.txt"}}});
        assert_eq!(handle("agy-pre", &ev, &mut e).0.unwrap()["decision"], "deny");
        let ev = json!({"cwd": cwd, "toolCall": {"name": "view_file", "args": {"AbsolutePath": "plain.txt"}}});
        assert_eq!(handle("agy-pre", &ev, &mut e).0.unwrap()["decision"], "allow");
    }

    #[test]
    fn agy_reads_pictures_unchecked_and_text_named_like_one_checked() {
        let dir = tempfile::tempdir().unwrap();
        // A JPEG whose header bytes happen to look like an address, as
        // a real screenshot's did (issue #44).
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
        jpeg.extend_from_slice(b"Exif 10.1.2.3 fe80::1:2:3");
        std::fs::write(dir.path().join("shot.jpg"), &jpeg).unwrap();
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(b"192.0.2.7");
        std::fs::write(dir.path().join("shot.png"), &png).unwrap();
        std::fs::write(dir.path().join("fake.png"), "server = 192.0.2.7\n").unwrap();
        std::fs::write(dir.path().join("bm.txt"), "BMW host 192.0.2.7 is up\n").unwrap();
        let mut e = engine(Rules::default());
        let cwd = dir.path().to_string_lossy();
        for (file, want) in [("shot.jpg", "allow"), ("shot.png", "allow"), ("fake.png", "deny"), ("bm.txt", "deny")] {
            let ev = json!({"cwd": cwd, "toolCall": {"name": "view_file", "args": {"AbsolutePath": file}}});
            assert_eq!(handle("agy-pre", &ev, &mut e).0.unwrap()["decision"], want, "{file}");
        }
    }

    #[test]
    fn claude_post_leaves_a_picture_alone() {
        let mut e = engine(Rules::default());
        let ev = json!({"tool_name": "Read", "tool_response": {"type": "image", "file": {"base64": "AKIAIOSFODNN7EXAMPLE192.0.2.7", "type": "image/jpeg"}}});
        assert_eq!(handle("claude-post", &ev, &mut e).0, None);
    }

    #[test]
    fn a_command_that_mentions_the_wrapper_is_still_wrapped() {
        let mut e = engine(Rules::default());
        let ev = json!({"tool_name": "Bash", "tool_input": {"command": "grep ' guard run --agent ' notes"}, "permission_mode": "bypassPermissions"});
        let out = handle("codex-pre", &ev, &mut e).0.unwrap();
        assert!(out.pointer("/hookSpecificOutput/updatedInput/command").is_some());
    }

    #[test]
    fn quoting_survives_sh() {
        let tricky = r#"echo 'it'"'"'s' "$HOME" `x` \"#;
        let out = std::process::Command::new("/bin/sh").arg("-c").arg(format!("printf %s {}", sh_quote(tricky))).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), tricky);
    }
}
