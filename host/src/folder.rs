//! A new folder, and a new window in it running a command: the start of
//! something that is not a project yet, and may never be one. Nothing is
//! saved; the window's Save as Project does that when it turns out to be
//! worth keeping.
//!
//! The folder is made here rather than by a client because it is a folder
//! on this host, and because either both halves happen or neither: a folder
//! whose window could not be made is taken away again.

use crate::projects::{self, Project};
use crate::paths;
use serde_json::json;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

pub fn run(args: &[String]) -> i32 {
    match args.split_first() {
        Some((verb, rest)) if verb == "create" => run_create(rest),
        _ => None,
    }
    .unwrap_or_else(|| {
        eprintln!("Usage:\n  attache-host folder create --name <base64> --in <base64> --command <base64> --session <$N>");
        2
    })
}

/// Prints `{"created":true,"path","window","pane"}` or
/// `{"created":false,"why"}`; `None` when the arguments make no sense.
fn run_create(args: &[String]) -> Option<i32> {
    let name = projects::text_arg(args, "--name")?.trim().to_owned();
    let parent = projects::text_arg(args, "--in")?.trim().to_owned();
    let command = projects::text_arg(args, "--command")?.trim().to_owned();
    let session = projects::plain_arg(args, "--session").filter(|s| projects::is_id(s, '$'))?;
    Some(match create(&name, &parent, &command, session) {
        Ok((path, window, pane)) => {
            println!("{}", json!({ "created": true, "path": path, "window": window, "pane": pane }));
            0
        }
        Err(why) => projects::fail("created", &why),
    })
}

fn create(name: &str, parent: &str, command: &str, session: &str) -> Result<(String, String, String), String> {
    if let Some(why) = bad_name(name) {
        return Err(why.into());
    }
    if !projects::is_full_path(parent) || parent.chars().any(char::is_control) {
        return Err("the folder to make it in has to be a full path, or start with ~/".into());
    }
    if command.chars().any(char::is_control) || command.chars().count() > projects::COMMAND_MAX {
        return Err("the command has to be one line".into());
    }
    let inside = projects::expand(parent);
    // Never made on the way: a slip in this path would leave a whole wrong
    // branch of folders behind.
    if !inside.is_dir() {
        return Err(format!("no such folder: {}", inside.display()));
    }
    let dir = inside.join(name);
    // `create_dir` is the check as well: it fails on whatever has the name
    // already, a file or a dangling link included, with no moment between
    // looking and making.
    fs::create_dir(&dir).map_err(|e| match e.kind() {
        ErrorKind::AlreadyExists => format!("already there: {}", dir.display()),
        _ => format!("cannot make it ({e}): {}", dir.display()),
    })?;
    match projects::open_window(session, &dir, name, command) {
        Ok((window, pane)) => Ok((dir.to_string_lossy().into_owned(), window, pane)),
        Err(why) => {
            // Only ever an empty folder: `remove_dir` refuses any other.
            let _ = fs::remove_dir(&dir);
            Err(why)
        }
    }
}

/// Why `name` cannot be one new folder's name.
fn bad_name(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        Some("the name is empty")
    } else if name == "." || name == ".." || name.contains('/') || name.chars().any(char::is_control) {
        Some("the name has to be one folder's, with no / in it")
    } else {
        None
    }
}

/// The folders the saved projects are in, the one holding the most first,
/// written with `~`: where a client offers to make a new one. With no
/// project to go by, the home folder.
pub fn parents(projects: &[Project]) -> Vec<String> {
    let home = paths::home();
    let mut held: Vec<(String, usize)> = Vec::new();
    for project in projects.iter().filter(|p| projects::is_full_path(&p.path)) {
        let dir = projects::expand(&project.path);
        // The home folder can be a project; what holds it is no place for one.
        let Some(parent) = dir.parent().filter(|p| dir != home && p.is_dir()) else { continue };
        let written = tilde(parent, &home);
        match held.iter_mut().find(|(p, _)| *p == written) {
            Some((_, n)) => *n += 1,
            None => held.push((written, 1)),
        }
    }
    held.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    let mut all: Vec<String> = held.into_iter().map(|(p, _)| p).collect();
    if all.is_empty() {
        all.push("~".into());
    }
    all
}

fn tilde(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}
