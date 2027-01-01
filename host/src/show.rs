//! `attache-host show <@window>`: this window in front of the person, in the
//! attache-tui they looked at last, with its terminal brought forward.
//!
//! How a TUI is told and its terminal found is the TUI's own business
//! (`tui/src/summon.rs`); this only finds the program, from the markers the
//! running ones keep, and runs its `--show`.

use crate::{paths, projects, tmux};
use serde_json::json;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::SystemTime;

pub fn run(args: &[String]) -> i32 {
    let [window_id] = args else {
        eprintln!("Usage: attache-host show <@window>");
        return 2;
    };
    if !projects::is_id(window_id, '@') {
        eprintln!("attache-host show: a window is written @31");
        return 2;
    }
    let session_id = tmux::lines(&["display-message", "-p", "-t", window_id, "#{session_id}"])
        .into_iter()
        .find(|session_id| projects::is_id(session_id, '$'));
    let shown = match session_id {
        Some(session_id) => bring_forward(&session_id, window_id),
        None => Err("that window is closed"),
    };
    match shown {
        Ok(()) => {
            println!("{}", json!({ "shown": true, "window": window_id }));
            0
        }
        Err(why_not) => projects::fail("shown", why_not),
    }
}

pub fn bring_forward(session_id: &str, window_id: &str) -> Result<(), &'static str> {
    let tui_program = latest_tui().ok_or("no attache-tui is running to show it in")?;
    let was_shown = Command::new(tui_program)
        .args(["--show", session_id, window_id])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|exit_status| exit_status.success());
    was_shown.then_some(()).ok_or("attache-tui could not show it")
}

/// The program of the attache-tui whose terminal had the focus last. The
/// markers are the TUI's, which reads no `XDG_STATE_HOME`.
fn latest_tui() -> Option<PathBuf> {
    let marker_folder = paths::home().join(".local/state/attache/summon");
    let mut running_ones: Vec<(SystemTime, PathBuf)> = std::fs::read_dir(marker_folder)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let process_id = entry.file_name().to_str()?.parse::<i32>().ok()?;
            let program_path = program_of(process_id).filter(|path| path.file_name().is_some_and(|name| name == "attache-tui"))?;
            Some((entry.metadata().ok()?.modified().ok()?, program_path))
        })
        .collect();
    running_ones.sort();
    running_ones.pop().map(|(_, program_path)| program_path)
}

#[cfg(target_os = "macos")]
fn program_of(process_id: i32) -> Option<PathBuf> {
    let mut path_bytes = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is as long as the length given.
    let path_length = unsafe { libc::proc_pidpath(process_id, path_bytes.as_mut_ptr().cast(), path_bytes.len() as u32) };
    path_bytes.truncate(usize::try_from(path_length).ok().filter(|length| *length > 0)?);
    String::from_utf8(path_bytes).ok().map(PathBuf::from)
}

#[cfg(not(target_os = "macos"))]
fn program_of(process_id: i32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{process_id}/exe")).ok()
}
