//! The one configuration file on this machine: `~/.config/attache/config.toml`.
//!
//! Everything a person writes for Attaché goes in it, each kind under its
//! own table: `[[tag]]` (which tags there are), `[[project]]` (saved
//! projects), `[[icon]]` (project icons), `[guard]` (the privacy guard's
//! rules), beside the Mac app's own keys,
//! the TUI's `[tui]` and the `[[host]]` list both clients read. On a remote
//! host the file holds only what attache-host reads there. One file per
//! machine, not one per feature, is the owner's rule (2026-12-09, issue
//! #51); what has to survive a restart of tmux but is not written by a
//! person (a window's tags, its renamed title, …) is on the cards
//! (`restore.rs`), not here.
//!
//! Several programs write the file — the Mac app, the TUI and this one —
//! and each changes only the lines it owns, so every change here is a
//! read-modify-write under `config.lock` in the state folder, the lock the
//! other writers take too. The table code (`tags.rs`, `projects.rs`) keeps
//! every line it does not recognise byte for byte.
//!
//! Beside it, `~/.config/attache/icons/` holds the pictures `[[icon]]`
//! entries name; everything a program makes is under `~/.local/state/
//! attache/` (the owner's layout, 2026-12-09).
//!
//! Until 0.3.34 each kind had a file of its own directly in `~/.config`.
//! The first time anything here reads the file, those older files are moved
//! into it, once, and then removed (only the link, when one points into a
//! dotfiles folder: that copy is in someone's repository and is theirs to
//! delete). The icon pictures' folder `~/.config/attache-icons/` moves to
//! `icons/` at the same time, and the `image` paths that named it follow.

use crate::fsutil::{write_atomic, Lock};
use crate::{paths, projects};
use sha2::{Digest, Sha256};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// What a new file starts with, whichever kind of table was saved first.
pub const PREAMBLE: &str = "# Attaché on this machine: its tags, projects, icons and settings.\n#\n# Yours to edit. Attaché rewrites only the lines it recognises, so comments\n# and anything else you put here survive.\n";

/// The files this one replaced, in the order they are moved in. Each holds
/// only its own kind of table, so moving one in is appending its text.
const OLDER: [&str; 5] = [
    "attache-tags.toml",
    "attache-projects.toml",
    // What 0.3.9 and 0.3.10 called projects; its `[[workspace]]` headers
    // are renamed on the way in.
    "attache-workspaces.toml",
    "attache-icons.toml",
    // Rules only, at the top level: moved in as `[guard]` tables
    // (`guard::rules::Rules::written_into`), and left where it is, still
    // read, when it does not parse as rules.
    "attache-guard.toml",
];

/// Lock files of the older files, taken away with them.
const OLDER_LOCKS: [&str; 3] = ["tags.lock", "projects.lock", "workspaces.lock"];

fn config_dir() -> PathBuf {
    paths::home().join(".config")
}

/// `~/.config/attache/`: the file and the icon pictures.
pub fn folder() -> PathBuf {
    config_dir().join("attache")
}

/// The file's path as it is to be read and written: through a link into a
/// dotfiles folder, so a rename lands on the real file, not over the link.
pub fn file() -> PathBuf {
    let path = folder().join("config.toml");
    fs::canonicalize(&path).unwrap_or(path)
}

/// Where the pictures named by `[[icon]]` are kept.
pub fn icons_folder() -> PathBuf {
    folder().join("icons")
}

/// The lock every writer of the file holds while it reads and writes.
pub fn lock_path() -> PathBuf {
    paths::state_dir().join("config.lock")
}

fn read_file(path: &Path) -> Result<Option<String>, String> {
    match fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| format!("{} is not UTF-8 text", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

fn lock() -> Result<Lock, String> {
    Lock::acquire(&lock_path(), Duration::from_secs(2))
        .map_err(|e| format!("cannot lock {}: {e}", file().display()))?
        .ok_or_else(|| format!("another change to {} is still running", file().display()))
}

/// The file's text, empty when there is none yet.
pub fn read() -> Result<String, String> {
    if older_files_present() {
        let _lock = lock()?;
        move_older_in()?;
    }
    Ok(read_file(&file())?.unwrap_or_default())
}

/// Reads the file, lets `change` make the new text, and writes it, all
/// under the lock, so two programs saving at once both land.
pub fn update<T>(change: impl FnOnce(&str) -> Result<(String, T), String>) -> Result<T, String> {
    let _lock = lock()?;
    move_older_in()?;
    let text = read_file(&file())?.unwrap_or_default();
    let (new, value) = change(&text)?;
    if new != text {
        write_atomic(&file(), new.as_bytes()).map_err(|e| format!("cannot write {}: {e}", file().display()))?;
    }
    Ok(value)
}

fn older_files_present() -> bool {
    OLDER.iter().any(|name| fs::symlink_metadata(config_dir().join(name)).is_ok())
        || fs::symlink_metadata(config_dir().join(OLDER_ICONS)).is_ok()
}

/// The icon pictures' folder until 0.3.34.
const OLDER_ICONS: &str = "attache-icons";

/// Moves every older file there still is into the file. Called holding the
/// lock. A file that cannot be read stays where it is and stops the move,
/// so nothing it holds is lost; it is said, and tried again next time.
///
/// What was moved is remembered by its digest, so the same file turning up
/// again — a dotfiles tool putting its link back — is taken away without
/// being added a second time. A file the person made private keeps the
/// merged file at least as private.
fn move_older_in() -> Result<(), String> {
    let dir = config_dir();
    let mut text: Option<String> = None;
    let mut moved: Vec<(PathBuf, Option<String>)> = Vec::new();
    let mut mode: Option<u32> = None;
    for name in OLDER {
        let old = dir.join(name);
        if fs::symlink_metadata(&old).is_err() {
            continue;
        }
        // A dangling link reads as missing: it holds nothing and only goes.
        let Some(old_text) = read_file(&old)? else {
            moved.push((old, None));
            continue;
        };
        let digest = hex(&Sha256::digest(old_text.as_bytes()));
        if fs::read_to_string(moved_path(name)).is_ok_and(|d| d.trim() == digest) {
            moved.push((old, None));
            continue;
        }
        if let Ok(meta) = fs::metadata(&old) {
            mode = Some(mode.unwrap_or(0o777) & meta.permissions().mode());
        }
        let current = match text.take() {
            Some(t) => t,
            None => read_file(&file())?.unwrap_or_default(),
        };
        if name == "attache-guard.toml" {
            match crate::guard::rules::Rules::parse(&old_text) {
                Ok(rules) => text = Some(rules.written_into(&current)?),
                Err(_) => {
                    text = Some(current);
                    continue;
                }
            }
        } else {
            text = Some(appended(&current, name, &old_text));
        }
        moved.push((old, Some(format!("{name}\t{digest}"))));
    }
    // The pictures' folder, once nothing is in the way; then every `image`
    // that named it names the new place.
    let old_icons = dir.join(OLDER_ICONS);
    if fs::symlink_metadata(&old_icons).is_ok() && fs::symlink_metadata(icons_folder()).is_err() {
        fs::create_dir_all(folder()).map_err(|e| format!("cannot make {}: {e}", folder().display()))?;
        if fs::rename(&old_icons, icons_folder()).is_ok() {
            let current = match text.take() {
                Some(t) => t,
                None => read_file(&file())?.unwrap_or_default(),
            };
            text = Some(icons_moved(&current, &paths::home().to_string_lossy()));
        }
    }
    if let Some(text) = text {
        let path = file();
        // A file that read before the move must read after it; otherwise
        // nothing is written and nothing is removed, and the reason is said.
        let before = read_file(&path)?.unwrap_or_default();
        if before.parse::<toml::Table>().is_ok() {
            if let Err(e) = text.parse::<toml::Table>() {
                return Err(format!("moving the older files into {} would leave it unreadable ({}); nothing was moved", path.display(), e.message()));
            }
        }
        write_atomic(&path, text.as_bytes()).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        if let (Some(old_mode), Ok(meta)) = (mode, fs::metadata(&path)) {
            let now = meta.permissions().mode() & 0o777;
            if now & !old_mode != 0 {
                let _ = fs::set_permissions(&path, fs::Permissions::from_mode(now & old_mode & 0o777));
            }
        }
    }
    for (old, record) in moved {
        if let Some((name, digest)) = record.as_deref().and_then(|r| r.split_once('\t')) {
            let _ = write_atomic(&moved_path(name), format!("{digest}\n").as_bytes());
        }
        let _ = fs::remove_file(&old);
    }
    for lock in OLDER_LOCKS {
        let _ = fs::remove_file(paths::state_dir().join(lock));
    }
    Ok(())
}

/// `text` with every `image = "…"` that named the older pictures' folder
/// naming `~/.config/attache/icons/` instead, written the way it was (with
/// `~` or with the home folder spelled out).
pub fn icons_moved(text: &str, home: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let strings = projects::in_strings(&lines);
    let old_tilde = format!("~/.config/{OLDER_ICONS}/");
    let old_full = format!("{home}/.config/{OLDER_ICONS}/");
    lines
        .iter()
        .enumerate()
        .map(|(i, line)| {
            let is_image = !strings[i] && line.trim_start().strip_prefix("image").is_some_and(|r| r.trim_start().starts_with('='));
            if !is_image {
                return (*line).to_owned();
            }
            line.replacen(&old_tilde, "~/.config/attache/icons/", 1)
                .replacen(&old_full, &format!("{home}/.config/attache/icons/"), 1)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn moved_path(name: &str) -> PathBuf {
    paths::state_dir().join("config-moved").join(format!("{name}.sha256"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `current` with an older file's text moved into it.
///
/// The older files are tables, which may simply follow whatever `current`
/// ends with. Their keys above the first table (the projects file's
/// `commands`) are another matter: appended, they would land inside the
/// last table of `current`, so they go in above `current`'s first table.
/// A key `current` already has there is kept as a comment — TOML allows a
/// key once, and the one already in force wins.
pub fn appended(current: &str, name: &str, old: &str) -> String {
    let old: Vec<&str> = old.trim_end_matches('\n').split('\n').collect();
    let old_text = projects::in_strings(&old);
    let split = projects::top_level_end(&old);

    let mut lines: Vec<String> = if current.is_empty() {
        Vec::new()
    } else {
        current.trim_end_matches('\n').split('\n').map(str::to_owned).collect()
    };
    let have = top_level_keys(&lines.iter().map(String::as_str).collect::<Vec<_>>());

    // Above the first table: its keys, each with the lines of a multi-line
    // value it opens, and the comments, which stay with the tables below.
    let mut keys: Vec<String> = Vec::new();
    let mut comments: Vec<&str> = Vec::new();
    let mut shadowed = false;
    for (i, line) in old[..split].iter().enumerate() {
        let bare = line.trim();
        if old_text[i] {
            keys.push(if shadowed { format!("# {line}") } else { (*line).to_owned() });
        } else if bare.is_empty() || bare.starts_with('#') {
            comments.push(line);
        } else {
            shadowed = key_of(bare).is_some_and(|k| have.contains(&k));
            keys.push(if shadowed { format!("# {line}") } else { (*line).to_owned() });
        }
    }
    if !keys.is_empty() {
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let mut at = projects::top_level_end(&refs);
        // Above the comment that introduces the first table, not between.
        while at > 0 && lines[at - 1].trim_start().starts_with('#') && !projects::in_strings(&refs)[at - 1] {
            at -= 1;
        }
        let mut block = vec![format!("# moved here from ~/.config/{name}")];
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
    out.push_str(&format!("# ---- moved here from ~/.config/{name} ----\n"));
    for line in comments {
        out.push_str(line);
        out.push('\n');
    }
    for (i, line) in old.iter().enumerate().skip(split) {
        let header = !old_text[i] && line.trim().starts_with("[[workspace]]");
        if name == "attache-workspaces.toml" && header {
            out.push_str(&line.replacen("[[workspace]]", "[[project]]", 1));
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

/// `name = …` → `name`, for a bare or quoted key.
fn key_of(line: &str) -> Option<String> {
    let (key, _) = line.split_once('=')?;
    Some(key.trim().trim_matches(|c| c == '"' || c == '\'').to_owned())
}

fn top_level_keys(lines: &[&str]) -> Vec<String> {
    let text = projects::in_strings(lines);
    lines[..projects::top_level_end(lines)]
        .iter()
        .enumerate()
        .filter(|(i, l)| !text[*i] && !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .filter_map(|(_, l)| key_of(l.trim()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_older_file_is_appended_after_a_blank_line_and_a_marker() {
        let out = appended("font_size = 13\n", "attache-tags.toml", "# tags\n[[tag]]\nid = \"a1\"\n");
        assert_eq!(
            out,
            "font_size = 13\n\n# ---- moved here from ~/.config/attache-tags.toml ----\n# tags\n[[tag]]\nid = \"a1\"\n"
        );
    }

    #[test]
    fn into_an_empty_file_it_starts_with_the_marker() {
        assert_eq!(
            appended("", "attache-icons.toml", "[[icon]]\nfolder = \"~/a\""),
            "# ---- moved here from ~/.config/attache-icons.toml ----\n[[icon]]\nfolder = \"~/a\"\n"
        );
    }

    #[test]
    fn a_key_above_the_first_table_goes_above_the_first_table_here() {
        let current = "font_size = 13\n\n# my hosts\n[[host]]\nname = \"a\"\n";
        let old = "# Attache projects\ncommands = [\"cyolo\"]\n\n[[project]]\npath = \"/a\"\n";
        let out = appended(current, "attache-projects.toml", old);
        assert_eq!(
            out,
            "font_size = 13\n\n# moved here from ~/.config/attache-projects.toml\ncommands = [\"cyolo\"]\n\n# my hosts\n[[host]]\nname = \"a\"\n\n\
             # ---- moved here from ~/.config/attache-projects.toml ----\n# Attache projects\n\n[[project]]\npath = \"/a\"\n"
        );
        let parsed: toml::Table = out.parse().unwrap();
        assert!(parsed["host"][0].get("commands").is_none());
        assert_eq!(crate::projects::commands(&out), ["cyolo"]);
    }

    #[test]
    fn a_key_the_file_already_has_stays_as_it_was() {
        let out = appended("commands = [\"a\"]\n", "attache-projects.toml", "commands = [\"b\"]\n");
        assert!(out.contains("\n# commands = [\"b\"]\n"));
        assert_eq!(crate::projects::commands(&out), ["a"]);
        assert!(out.parse::<toml::Table>().is_ok());
    }

    #[test]
    fn a_multi_line_value_moves_whole_and_its_lines_are_not_tables() {
        let old = "note = \"\"\"\n[[workspace]]\n\"\"\"\n[[workspace]]\npath = \"/a\"\n";
        let out = appended("[[host]]\nname = \"a\"\n", "attache-workspaces.toml", old);
        let parsed: toml::Table = out.parse().unwrap();
        assert_eq!(parsed["note"].as_str(), Some("[[workspace]]\n"));
        assert_eq!(parsed["project"].as_array().map(Vec::len), Some(1));
    }

    #[test]
    fn image_paths_follow_the_pictures_folder() {
        let text = "[[icon]]\nfolder = \"~/.config/attache-icons/x\"\nimage = \"~/.config/attache-icons/a.png\"\n\n[[icon]]\nimage = \"/h/.config/attache-icons/b.png\" # mine\nnote = \"\"\"\nimage = \"~/.config/attache-icons/c.png\"\n\"\"\"\n";
        let out = icons_moved(text, "/h");
        assert_eq!(
            out,
            text.replace("image = \"~/.config/attache-icons/a.png\"", "image = \"~/.config/attache/icons/a.png\"")
                .replace("image = \"/h/.config/attache-icons/b.png\"", "image = \"/h/.config/attache/icons/b.png\"")
        );
    }

    #[test]
    fn a_move_that_would_not_read_is_refused_and_moves_nothing() {
        crate::paths::TEST_HOME.with(|h| *h.borrow_mut() = Some(tempfile::tempdir().unwrap().keep()));
        let config = crate::paths::home().join(".config");
        fs::create_dir_all(config.join("attache")).unwrap();
        fs::write(config.join("attache/config.toml"), "tag = 1\n").unwrap();
        fs::write(config.join("attache-tags.toml"), "[[tag]]\nid = \"a1\"\n").unwrap();
        let why = read().unwrap_err();
        assert!(why.contains("nothing was moved"), "{why}");
        assert_eq!(fs::read_to_string(config.join("attache/config.toml")).unwrap(), "tag = 1\n");
        assert!(config.join("attache-tags.toml").exists());
        crate::paths::TEST_HOME.with(|h| *h.borrow_mut() = None);
    }

    #[test]
    fn workspace_headers_become_project_headers() {
        let out = appended("", "attache-workspaces.toml", "[[workspace]]\nname = \"a\"\n");
        assert!(out.contains("\n[[project]]\nname = \"a\"\n"));
    }

    #[test]
    fn every_older_kind_lands_where_its_reader_looks() {
        let mut text = "font_size = 13\n\n[[host]]\nname = \"mini\"\n".to_owned();
        text = appended(&text, "attache-tags.toml", "[[tag]]\nid = \"a1\"\nname = \"Daily\"\n");
        text = appended(&text, "attache-projects.toml", "[[project]]\nid = \"p1\"\nname = \"A\"\npath = \"~/a\"\n");
        text = appended(&text, "attache-icons.toml", "[[icon]]\nfolder = \"~/a\"\nemoji = \"x\"\n");
        let parsed: toml::Table = text.parse().unwrap();
        assert_eq!(parsed["font_size"].as_integer(), Some(13));
        assert_eq!(parsed["tag"].as_array().map(Vec::len), Some(1));
        assert_eq!(parsed["project"].as_array().map(Vec::len), Some(1));
        assert_eq!(parsed["icon"].as_array().map(Vec::len), Some(1));
        assert_eq!(crate::tags::list(&text).len(), 1);
        assert_eq!(crate::projects::list(&text).len(), 1);
        assert_eq!(crate::icons::list(&text).map(|i| i.len()), Ok(1));
    }
}
