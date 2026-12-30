//! The skill that teaches an agent `attache-host pane`: one text
//! (`skill/SKILL.md`), compiled in, that `setup` puts where each agent looks
//! for skills and `pane help` prints. `setup` runs whenever the TUI starts
//! and after every upgrade, so the text an agent reads is the one that came
//! with the program it is about to run.
//!
//! A file of the same name that this program did not write is left alone.
//! Who does not want the skill sets `skill = false` under `[agents]` in
//! `config.toml`, and the next `setup` takes it out.

use crate::fsutil::write_through;
use crate::{config, paths};
use std::fs;
use std::path::PathBuf;

const TEXT: &str = include_str!("../skill/SKILL.md");
/// What says the file is ours; under the front matter, where agents that
/// parse it do not trip over it.
const MARK: &str = "<!-- Written by `attache-host setup`, which overwrites it. To be without it: [agents] skill = false in ~/.config/attache/config.toml -->";

/// The text without the front matter, which is for choosing the skill.
pub fn guide() -> &'static str {
    TEXT.splitn(3, "---\n").nth(2).unwrap_or(TEXT).trim_start()
}

fn installed_text() -> String {
    match TEXT.splitn(3, "---\n").collect::<Vec<_>>()[..] {
        [before, front, body] => format!("{before}---\n{front}---\n\n{MARK}\n{body}"),
        _ => format!("{TEXT}\n{MARK}\n"),
    }
}

/// Each agent's folder for a person's own skills, for the agents this
/// machine has: Claude Code's, Antigravity's (`config/skills`, from agy's
/// own `agy-customizations` guide) and Codex's.
fn folders() -> Vec<PathBuf> {
    let codex = std::env::var_os("CODEX_HOME").filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or_else(|| paths::home().join(".codex"));
    [paths::claude_dir(), paths::home().join(".gemini/config"), codex]
        .into_iter()
        .filter(|d| d.is_dir())
        .map(|d| d.join("skills/attache"))
        .collect()
}

fn wanted() -> bool {
    let Ok(text) = config::read() else { return true };
    let Ok(all) = toml::from_str::<toml::Table>(&text) else { return true };
    all.get("agents").and_then(|a| a.get("skill")).and_then(toml::Value::as_bool).unwrap_or(true)
}

/// Puts the skill in every agent's folder, or takes it out when the person
/// does not want it; what was done, in words, for whoever ran `setup`.
pub fn install() -> Vec<String> {
    if !wanted() {
        return uninstall();
    }
    let text = installed_text();
    let mut done = Vec::new();
    for dir in folders() {
        let path = dir.join("SKILL.md");
        match fs::read_to_string(&path) {
            Ok(there) if there == text || !there.contains(MARK) => continue,
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => continue,
            // The folder with other things in it is somebody's.
            Err(_) if fs::read_dir(&dir).is_ok_and(|mut d| d.next().is_some()) => continue,
            _ => {}
        }
        match write_through(&path, text.as_bytes()) {
            Ok(()) => done.push(format!("the skill for agents is in {}", dir.display())),
            Err(e) => done.push(format!("the skill for agents could not be written to {}: {e}", dir.display())),
        }
    }
    done
}

pub fn uninstall() -> Vec<String> {
    let mut done = Vec::new();
    for dir in folders() {
        let path = dir.join("SKILL.md");
        if fs::read_to_string(&path).is_ok_and(|t| t.contains(MARK)) && fs::remove_file(&path).is_ok() {
            // Only when nothing else is in it.
            let _ = fs::remove_dir(&dir);
            done.push(format!("the skill for agents was taken out of {}", dir.display()));
        }
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_skill_never_names_what_is_under_the_panes() {
        // The owner's rule: an agent knows `attache-host` and nothing below.
        assert!(!TEXT.to_lowercase().contains("tmux"));
        assert!(!TEXT.contains("%4"));
        assert!(guide().starts_with("# Working in"));
        let text = installed_text();
        assert!(text.starts_with("---\nname: attache\n"));
        assert!(text.contains("---\n\n<!-- Written by"));
        assert!(text.contains(guide().trim_end()));
    }

    #[test]
    fn it_is_put_in_taken_out_and_never_over_somebody_elses() {
        let home = tempfile::tempdir().unwrap();
        paths::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.path().to_owned()));
        let claude = home.path().join(".claude/skills/attache/SKILL.md");
        let agy = home.path().join(".gemini/config/skills/attache/SKILL.md");
        fs::create_dir_all(home.path().join(".claude")).unwrap();
        fs::create_dir_all(agy.parent().unwrap()).unwrap();
        fs::write(&agy, "somebody's own").unwrap();
        assert!(install().iter().any(|d| d.contains(".claude")));
        assert_eq!(fs::read_to_string(&claude).unwrap(), installed_text());
        assert_eq!(fs::read_to_string(&agy).unwrap(), "somebody's own");
        assert!(!install().iter().any(|d| d.contains(".claude")), "nothing to do twice");
        // An older text of ours is replaced.
        fs::write(&claude, format!("old\n{MARK}\n")).unwrap();
        install();
        assert_eq!(fs::read_to_string(&claude).unwrap(), installed_text());

        fs::create_dir_all(config::folder()).unwrap();
        fs::write(config::folder().join("config.toml"), "[agents]\nskill = false\n").unwrap();
        install();
        assert!(!claude.parent().unwrap().exists());
        assert_eq!(fs::read_to_string(&agy).unwrap(), "somebody's own");
        paths::TEST_HOME.with(|h| *h.borrow_mut() = None);
    }
}
