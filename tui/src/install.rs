//! Putting attache-host on a host — this machine or a remote one — the way
//! the Mac app (`AttacheCliInstaller`) and the phone do it, rule for rule:
//! ask what the host is and what it has in one go, install only over
//! nothing or an older version (never over a newer one another client put
//! there), into `~/.local/bin/attache-host` through a temporary name, then
//! run `attache-host setup`.
//!
//! The builds are `host/dist/`, made by `host/build-all.sh`, found beside this
//! program rather than compiled into it: they are about 15 MB each,
//! mostly the Mermaid renderer (`docs/tui-remote.md`). Nothing is downloaded.
//!
//! On this machine, when the package put an attache-host beside this program
//! (Homebrew's `bin/`, issue #53), that one is used as it is and nothing is
//! copied into `~/.local/bin`: one package, one copy, one version. Only a
//! build run from the repository installs this machine's copy, as it does a
//! remote host's.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use crate::remote::{self, Ssh};

/// Where the builds are: `share/attache/dist/` of the package this binary
/// is in (`bin/../share`), `attache-host-dist/` beside it, else `host/dist/`
/// of the repository it was built in.
pub fn dist() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let dir = exe.parent()?;
    [dir.join("../share/attache/dist"), dir.join("attache-host-dist"), dir.join("../../../host/dist")]
        .into_iter()
        .find(|d| d.join("version.txt").is_file())
}

/// The attache-host the package put beside this program, by the path this
/// program was started by (Homebrew's `bin/` link, which outlives an
/// upgrade, rather than the versioned folder it points into).
pub fn beside() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let cli = exe.parent()?.join("attache-host");
    cli.is_file().then_some(cli)
}

pub fn bundled_version(dist: &std::path::Path) -> Option<String> {
    let v = std::fs::read_to_string(dist.join("version.txt")).ok()?;
    Some(v.trim().to_string()).filter(|v| !v.is_empty())
}

/// The build's folder for what `uname -s` and `uname -m` said — the Mac
/// app's `build(os:machine:)` and the phone's `buildFor`.
pub fn build_for(os: &str, machine: &str) -> Option<&'static str> {
    let arm = match machine.trim().to_ascii_lowercase().as_str() {
        "arm64" | "aarch64" => true,
        "x86_64" | "amd64" => false,
        _ => return None,
    };
    match os.trim().to_ascii_lowercase().as_str() {
        "darwin" => Some(if arm { "darwin-arm64" } else { "darwin-x86_64" }),
        "linux" => Some(if arm { "linux-aarch64" } else { "linux-x86_64" }),
        _ => None,
    }
}

/// The folder in `dist` for that host, when a build for it was handed out:
/// one for Linux is not, for now (host/build-all.sh).
fn build_in(dist: &std::path::Path, os: &str, machine: &str) -> Result<&'static str, String> {
    build_for(os, machine)
        .filter(|b| dist.join(b).join("attache-host").is_file())
        .ok_or_else(|| format!("no attache-host build for {os} {machine}"))
}

/// Whether `a` is older than `b`, comparing `x.y.z` numerically.
pub fn is_older(a: &str, than: &str) -> bool {
    let x: Vec<u64> = a.split('.').map(|p| p.trim().parse().unwrap_or(0)).collect();
    let y: Vec<u64> = than.split('.').map(|p| p.trim().parse().unwrap_or(0)).collect();
    for i in 0..x.len().max(y.len()) {
        let (p, q) = (x.get(i).copied().unwrap_or(0), y.get(i).copied().unwrap_or(0));
        if p != q {
            return p < q;
        }
    }
    false
}

/// One `sh` script on the host — this machine when `ssh` is None — with
/// `stdin` fed to it; its standard output, or why it failed.
fn sh(ssh: Option<&Ssh>, script: &str, stdin: Option<&[u8]>) -> Result<String, String> {
    let mut command = match ssh {
        None => {
            let mut c = Command::new("/bin/sh");
            c.arg("-c").arg(script);
            c
        }
        Some(ssh) => ssh.command(&format!("exec /bin/sh -c {}", remote::quote(script))),
    };
    let mut child = command
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    if let (Some(bytes), Some(mut pipe)) = (stdin, child.stdin.take()) {
        pipe.write_all(bytes).map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// What happened, for the footer or a heading.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// It was there and not older: nothing installed.
    Current(String),
    Installed { version: String, was: Option<String> },
}

/// Makes sure the host has an attache-host at least as new as the bundled
/// one, and runs its `setup`. Blocking: for a thread of its own, or before
/// the TUI takes the terminal.
pub fn ensure(ssh: Option<&Ssh>) -> Result<Outcome, String> {
    if ssh.is_none() {
        if let Some(cli) = beside() {
            let out = std::process::Command::new(&cli).arg("version").output().map_err(|e| format!("{}: {e}", cli.display()))?;
            let version = crate::agents::object(String::from_utf8_lossy(&out.stdout).trim())
                .map(|o| crate::agents::text(&o, "version"))
                .filter(|v| !v.is_empty())
                .ok_or_else(|| format!("{} did not say its version", cli.display()))?;
            let _ = std::process::Command::new(&cli).arg("setup").output();
            return Ok(Outcome::Current(version));
        }
    }
    let dist = dist().ok_or("no attache-host builds beside this program (run host/build-all.sh)")?;
    let bundled = bundled_version(&dist).ok_or("host/dist/version.txt is empty")?;
    let probe = r#"printf 'OS:%s\nARCH:%s\nHAVE:%s\n' "$(uname -s)" "$(uname -m)" "$("$HOME/.local/bin/attache-host" version 2>/dev/null)""#;
    let answer = sh(ssh, probe, None).map_err(|e| format!("could not ask the host what it has: {e}"))?;
    let field = |name: &str| {
        answer
            .lines()
            .find_map(|l| l.strip_prefix(&format!("{name}:")))
            .map(|v| v.trim().to_string())
            .unwrap_or_default()
    };
    let installed = crate::agents::object(&field("HAVE")).map(|o| crate::agents::text(&o, "version")).filter(|v| !v.is_empty());
    let outcome = match &installed {
        Some(v) if !is_older(v, &bundled) => Outcome::Current(v.clone()),
        _ => {
            let build = build_in(&dist, &field("OS"), &field("ARCH"))?;
            let binary = std::fs::read(dist.join(build).join("attache-host"))
                .map_err(|e| format!("host/dist/{build}/attache-host: {e}"))?;
            let place = r#"d="$HOME/.local/bin"; t="$d/attache-host.new.$$"; mkdir -p "$d" && cat > "$t" && chmod 755 "$t" && mv -f "$t" "$d/attache-host" && "$d/attache-host" version"#;
            let said = sh(ssh, place, Some(&binary)).map_err(|e| format!("installing attache-host {bundled} failed: {e}"))?;
            if crate::agents::object(said.trim()).is_none_or(|o| !o.contains_key("protocol")) {
                return Err(format!("installing attache-host {bundled} failed"));
            }
            Outcome::Installed { version: bundled, was: installed }
        }
    };
    // What every client does after making sure of it (the Mac app's
    // `setup`): attache-host's status line in Claude Code's settings.
    let _ = sh(ssh, r#"exec "$HOME/.local/bin/attache-host" setup"#, None);
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_and_versions_follow_the_other_clients() {
        assert_eq!(build_for("Darwin", "arm64"), Some("darwin-arm64"));
        assert_eq!(build_for("Linux", "aarch64"), Some("linux-aarch64"));
        assert_eq!(build_for("Linux", "amd64"), Some("linux-x86_64"));
        assert_eq!(build_for("FreeBSD", "amd64"), None);
        let dist = std::env::temp_dir().join(format!("attache-dist-test-{}", std::process::id()));
        std::fs::create_dir_all(dist.join("darwin-arm64")).unwrap();
        std::fs::write(dist.join("darwin-arm64/attache-host"), "").unwrap();
        assert_eq!(build_in(&dist, "Darwin", "arm64"), Ok("darwin-arm64"));
        assert_eq!(build_in(&dist, "Linux", "x86_64"), Err("no attache-host build for Linux x86_64".into()));
        std::fs::remove_dir_all(&dist).unwrap();
        assert!(is_older("0.3.9", "0.3.31"));
        assert!(!is_older("0.3.31", "0.3.31"));
        assert!(!is_older("0.4.0", "0.3.31"));
        assert!(is_older("0.3", "0.3.1"));
    }
}
