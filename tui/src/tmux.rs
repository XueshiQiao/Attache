//! Finding tmux and asking it one-shot questions.
//!
//! Every command carries the server arguments (`-L name` or `-S path`), so a
//! prototype pointed at a throwaway server can never reach the owner's.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

#[derive(Clone)]
pub struct Tmux {
    /// Full path, resolved once: a bare name goes to `posix_spawnp`, which on
    /// macOS makes and discards a process for every PATH folder it misses.
    pub bin: PathBuf,
    /// `["-L", name]`, `["-S", path]` or empty for the default server.
    pub server: Vec<String>,
}

impl Tmux {
    pub fn locate(server: Vec<String>) -> Result<Tmux, String> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join("tmux");
            if let Ok(meta) = std::fs::metadata(&candidate) {
                if meta.is_file() && meta.permissions().mode() & 0o111 != 0 {
                    return Ok(Tmux { bin: candidate, server });
                }
            }
        }
        Err("tmux was not found in any PATH folder".into())
    }

    /// The server arguments followed by `rest`.
    pub fn args(&self, rest: &[&str]) -> Vec<String> {
        let mut out = self.server.clone();
        out.extend(rest.iter().map(|s| s.to_string()));
        out
    }

    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.bin);
        command.args(&self.server);
        command
    }

    /// Run one command and return its stdout, or its stderr as the error.
    pub fn run(&self, rest: &[&str]) -> Result<String, String> {
        let out = self
            .command()
            .args(rest)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("could not start tmux: {e}"))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    }

    /// The binary's own version, `tmux -V` without the `tmux ` in front.
    pub fn binary_version(&self) -> Option<String> {
        let out = Command::new(&self.bin).arg("-V").stdin(Stdio::null()).output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        Some(text.trim().trim_start_matches("tmux ").to_string())
    }

    /// The running server's version, or None when no server is running.
    /// `display-message` does not start a server, unlike `new-session`.
    pub fn server_version(&self) -> Option<String> {
        self.run(&["display-message", "-p", "#{version}"]).ok().map(|s| s.trim().to_string())
    }

    pub fn server_socket(&self) -> Option<String> {
        self.run(&["display-message", "-p", "#{socket_path}"]).ok().map(|s| s.trim().to_string())
    }
}

/// `3.6a` → (3, 6). `next-3.7` → (3, 7). Anything unreadable → (0, 0).
pub fn version_tuple(version: &str) -> (u32, u32) {
    let digits = version.trim_start_matches(|c: char| !c.is_ascii_digit());
    let mut parts = digits.split('.');
    let major = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let minor = parts
        .next()
        .map(|p| p.chars().take_while(|c| c.is_ascii_digit()).collect::<String>())
        .and_then(|p| p.parse().ok())
        .unwrap_or(0);
    (major, minor)
}

/// tmux ids are `$N`, `@N` or `%N`: the only things this program ever puts in
/// a command line, so a name can never smuggle a quote or a newline into one.
pub fn is_id(text: &str, sigil: char) -> bool {
    let mut chars = text.chars();
    chars.next() == Some(sigil) && text.len() > 1 && chars.all(|c| c.is_ascii_digit())
}

/// A client name is its tty path, `/dev/ttys012`. Checked the same way an id
/// is, because it too goes into a command line.
pub fn is_client_name(text: &str) -> bool {
    text.starts_with("/dev/") && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '/')
}
