//! Reaching another machine: every process this program starts for a remote
//! host is `/usr/bin/ssh` riding one master connection per host.
//!
//! A remote command crosses the far side's login shell, which reads the
//! string ssh hands it, so every word is single-quoted here — and a tmux id
//! is `$N`, which any unquoted layer would expand to nothing. The quoting is
//! checked by running it through a real `/bin/sh` (tests below), as the Mac
//! app's `Tools/TransportCheck` does. `docs/tui-remote.md` has the design.

use std::path::PathBuf;
use std::process::{Command, Stdio};

use crate::settings::HostConfig;

pub const SSH: &str = "/usr/bin/ssh";

/// One word for a POSIX shell: single-quoted, with each `'` written as
/// `'\''`. Total: nothing survives it as syntax. (fish reads `'\''` the same
/// way; inside its single quotes only `\\` and `\'` are special, and no
/// command here puts a backslash in a word it quotes.)
pub fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// Words joined into one command line for the far side's shell.
pub fn line<S: AsRef<str>>(words: &[S]) -> String {
    words.iter().map(|w| quote(w.as_ref())).collect::<Vec<_>>().join(" ")
}

/// How the remote process says its pid: the shell prints its own `$$` and
/// then `exec`s the command, which keeps that pid. tmux reports a client's
/// pid as `#{client_pid}`, and that is how this program tells its own two
/// clients from everyone else's — over ssh the local child is ssh, whose pid
/// tmux has never seen. `/bin/sh` explicitly, because `$$` is not fish.
pub enum Announce {
    /// A private OSC on a pty, which the emulator ignores and the pty
    /// reader picks out (`embed.rs`).
    Osc,
    /// A line of its own before the control protocol starts (`control.rs`).
    Line,
}

pub const PID_OSC: &[u8] = b"\x1b]5379;attache-pid=";
pub const PID_LINE: &str = "attache-pid=";

pub fn announcing(words: &[String], how: Announce) -> String {
    let print = match how {
        Announce::Osc => r"printf '\033]5379;attache-pid=%s\007' $$",
        Announce::Line => r"printf 'attache-pid=%s\n' $$",
    };
    let script = format!("{print}; exec {}", line(words));
    format!("exec /bin/sh -c {}", quote(&script))
}

/// Where a host's master listens. A socket path has to fit in 104 bytes on
/// macOS, and ssh adds a 17-byte suffix while it makes one — measured
/// 2026-12-05, ssh's own `%C` (40 hex digits) under a deep home folder was
/// refused as "ControlPath too long". So the name is a short hash of what
/// picks the connection, in `~/.local/state/attache/ssh/` (everything a
/// program makes is under that folder, issue #51), or, when even that
/// is too long, in a folder of this user's own under `/tmp`.
fn control_path(dest: &str, config: Option<&str>) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (dest, config).hash(&mut h);
    let name = format!("{:012x}", h.finish() & 0xffff_ffff_ffff);
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state/attache/ssh");
    let candidate = home.join(&name);
    if candidate.as_os_str().len() + 17 < 104 {
        return candidate;
    }
    let uid = unsafe { libc::getuid() };
    PathBuf::from(format!("/tmp/attache-tui-{uid}")).join(name)
}

/// Makes the master's folder, private. A `/tmp` folder that exists already
/// must be this user's and closed to everyone else, or it is not used: a
/// socket there is a door into every host it reaches.
fn private_folder(dir: &std::path::Path) -> Result<(), String> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    std::fs::create_dir_all(dir).map_err(|e| format!("could not make {}: {e}", dir.display()))?;
    let meta = std::fs::symlink_metadata(dir).map_err(|e| e.to_string())?;
    if !meta.is_dir() || meta.uid() != unsafe { libc::getuid() } {
        return Err(format!("{} is not this user's own folder", dir.display()));
    }
    if meta.mode() & 0o077 != 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct Ssh {
    pub dest: String,
    pub config: Option<String>,
    pub control_path: PathBuf,
}

impl Ssh {
    pub fn for_host(host: &HostConfig) -> Ssh {
        Ssh {
            dest: host.ssh.clone(),
            config: host.ssh_config.clone(),
            control_path: control_path(&host.ssh, host.ssh_config.as_deref()),
        }
    }

    fn options(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(config) = &self.config {
            out.extend(["-F".to_string(), config.clone()]);
        }
        out.extend([
            "-o".into(),
            format!("ControlPath={}", self.control_path.display()),
            // A dead connection is noticed by ssh's own packets: no process
            // is started to ask.
            "-o".into(),
            "ServerAliveInterval=15".into(),
            "-o".into(),
            "ServerAliveCountMax=3".into(),
        ]);
        out
    }

    /// The arguments (after the program) that run `remote` on the host over
    /// the master; `pty` asks for a terminal (`tmux attach`, lazygit).
    pub fn argv(&self, remote: &str, pty: bool) -> Vec<String> {
        let mut out = self.options();
        // Never a master of its own and never a question: a process that
        // finds no master fails, and the person is asked once, by the
        // connection that makes it.
        out.extend(["-o".into(), "ControlMaster=no".into(), "-o".into(), "BatchMode=yes".into()]);
        // With no master these connect by themselves, and a host that went
        // away would hold each for the system's TCP timeout (over a minute).
        out.extend(["-o".into(), "ConnectTimeout=10".into()]);
        out.push(if pty { "-tt".into() } else { "-T".into() });
        out.extend(["--".into(), self.dest.clone(), remote.to_string()]);
        out
    }

    pub fn command(&self, remote: &str) -> Command {
        let mut command = Command::new(SSH);
        command.args(self.argv(remote, false));
        command
    }

    /// Whether a master for this host is up.
    pub fn master_alive(&self) -> bool {
        let mut args = self.options();
        args.extend(["-O".into(), "check".into(), "--".into(), self.dest.clone()]);
        Command::new(SSH)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    /// The arguments for the connection that makes the master. It is run
    /// where the person can answer ssh (an unknown host key, a password),
    /// and with `-f` ssh goes to the background once it has authenticated;
    /// `ControlPersist` keeps it after its last client while this program is
    /// restarted.
    pub fn master_argv(&self) -> Result<Vec<String>, String> {
        if let Some(dir) = self.control_path.parent() {
            private_folder(dir)?;
        }
        let mut out = self.options();
        out.extend([
            "-o".into(),
            "ControlMaster=auto".into(),
            "-o".into(),
            "ControlPersist=10m".into(),
            "-fN".into(),
            "--".into(),
            self.dest.clone(),
        ]);
        Ok(out)
    }

    /// Ends the master (at quit, not at a restart).
    pub fn master_exit(&self) {
        let mut args = self.options();
        args.extend(["-O".into(), "exit".into(), "--".into(), self.dest.clone()]);
        // Waited for on a thread; `offmain::settle` gives it a bounded
        // moment before the process ends.
        if let Ok(child) = Command::new(SSH).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
            crate::offmain::wait_for(child);
        }
    }

    /// A short `sh` script run as it is (not quoted word by word): for the
    /// probes that need the far side's own expansion, like `command -v`.
    pub fn script(&self, script: &str) -> Result<String, String> {
        let out = self
            .command(&format!("exec /bin/sh -c {}", quote(script)))
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("could not start ssh: {e}"))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    }
}

/// A remote host, reached and read far enough to show in the rail.
pub struct Ready {
    /// tmux there, by its full path.
    pub bin: String,
    pub version: Option<String>,
    /// The session attached most recently, if the server has one.
    pub first: Option<String>,
    /// Whether attache-host is installed there.
    pub cli: bool,
    /// What making sure of attache-host there came to.
    pub installed: Result<crate::install::Outcome, String>,
}

/// Connects to a host without asking anyone anything — for the hosts not in
/// front, on a thread of their own. A master that is up is used as it is;
/// otherwise ssh makes one in batch mode, so a host that wants a password or
/// an answer about its key fails with ssh's own words instead of waiting.
pub fn connect(config: &HostConfig) -> Result<Ready, String> {
    let ssh = Ssh::for_host(config);
    if !ssh.master_alive() {
        let mut argv = ssh.master_argv()?;
        let at = argv.iter().position(|a| a == "--").unwrap_or(argv.len());
        argv.splice(at..at, ["-o".to_string(), "BatchMode=yes".into(), "-o".into(), "ConnectTimeout=10".into()]);
        // With -f the master that stays behind sends its standard error to
        // /dev/null, so reading this one's to the end does not wait on it.
        let out = Command::new(SSH)
            .args(argv)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("could not start ssh: {e}"))?;
        if !out.status.success() || !ssh.master_alive() {
            let said = String::from_utf8_lossy(&out.stderr);
            let last = said.lines().map(str::trim).filter(|l| !l.is_empty()).last().unwrap_or("ssh could not connect");
            return Err(last.to_string());
        }
    }
    let bin = find_tmux(&ssh, config.tmux_path.as_deref())?;
    // Not fatal: a host without it is shown without agents, tags and the
    // rest, and says why.
    let installed = crate::install::ensure(Some(&ssh));
    let tmux = crate::tmux::Tmux { bin: bin.clone().into(), server: config.tmux_server.clone(), ssh: Some(ssh.clone()) };
    crate::version_check(&tmux).map_err(|e| e.lines().next().unwrap_or("").to_string())?;
    Ok(Ready {
        version: tmux.server_version(),
        first: crate::latest_session(&tmux),
        cli: ssh.script(&format!("[ -x {} ]", quote(crate::host::REMOTE_PATH))).is_ok(),
        bin,
        installed,
    })
}

/// tmux on the host: the block's `tmux_path`, else the first that is there
/// of what the login shell's PATH finds and where package managers put it —
/// a non-interactive ssh shell's PATH often lacks Homebrew.
pub fn find_tmux(ssh: &Ssh, configured: Option<&str>) -> Result<String, String> {
    if let Some(path) = configured {
        return Ok(path.to_string());
    }
    let found = ssh.script(
        "for p in \"$(command -v tmux 2>/dev/null)\" /opt/homebrew/bin/tmux /usr/local/bin/tmux /usr/bin/tmux /bin/tmux; do \
           [ -n \"$p\" ] && [ -x \"$p\" ] && { echo \"$p\"; exit 0; }; done; exit 1",
    );
    match found {
        Ok(path) if path.trim().starts_with('/') => Ok(path.trim().to_string()),
        Ok(_) => Err(format!("tmux was not found on {} (set tmux_path in its [[host]] block)", ssh.dest)),
        Err(e) if e.is_empty() => Err(format!("tmux was not found on {} (set tmux_path in its [[host]] block)", ssh.dest)),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a POSIX shell makes of a line: its words, one per line, as
    /// `printf '%s\n'` prints them.
    fn through_sh(command_line: &str) -> Vec<String> {
        let out = Command::new("/bin/sh").arg("-c").arg(format!("printf '%s\\n' {command_line}")).output().unwrap();
        String::from_utf8(out.stdout).unwrap().lines().map(str::to_string).collect()
    }

    #[test]
    fn every_word_comes_out_as_it_went_in() {
        let words: Vec<String> = [
            "$3",
            "@25",
            "%42",
            "it's",
            "a b",
            "''",
            "$(touch /tmp/attache-tui-quote-check)",
            "`id`",
            "#{session_id}",
            "x;y",
            "*",
            "~",
            "-t",
            "",
            "日本語",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(through_sh(&line(&words)), words);
        assert!(!std::path::Path::new("/tmp/attache-tui-quote-check").exists());
    }

    /// The announcing wrapper is itself a line for a login shell, and its
    /// `-c` script runs the words — both layers end with the words intact.
    #[test]
    fn the_announcing_wrapper_runs_the_words_unchanged() {
        let words: Vec<String> = ["/usr/bin/printf", "%s|", "$3", "it's", "a b"].iter().map(|s| s.to_string()).collect();
        let out = Command::new("/bin/sh").arg("-c").arg(announcing(&words, Announce::Line)).output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let (first, rest) = text.split_once('\n').unwrap();
        let pid: u32 = first.strip_prefix(PID_LINE).unwrap().parse().unwrap();
        assert!(pid > 0);
        assert_eq!(rest, "$3|it's|a b|");
    }

    /// `exec` keeps the pid the shell printed: the program run is the
    /// process that announced itself.
    #[test]
    fn the_pid_announced_is_the_program_s_own() {
        let words: Vec<String> = ["/bin/sh", "-c", "echo $$"].iter().map(|s| s.to_string()).collect();
        let out = Command::new("/bin/sh").arg("-c").arg(announcing(&words, Announce::Line)).output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let mut lines = text.lines();
        let announced = lines.next().unwrap().strip_prefix(PID_LINE).unwrap().to_string();
        assert_eq!(lines.next().unwrap(), announced);
    }

    #[test]
    fn the_master_socket_always_fits() {
        let path = control_path("some-host-alias", Some("/a/very/long/path/to/an/ssh/config/file/that/goes/on/and/on"));
        assert!(path.as_os_str().len() + 17 < 104, "{}", path.display());
        assert_eq!(path, control_path("some-host-alias", Some("/a/very/long/path/to/an/ssh/config/file/that/goes/on/and/on")));
        assert_ne!(path, control_path("other", None));
    }

    #[test]
    fn a_remote_command_is_one_argument_after_the_destination() {
        let ssh = Ssh { dest: "mini".into(), config: None, control_path: "/c/x".into() };
        let argv = ssh.argv(&line(&["tmux", "attach", "-t", "$3"]), true);
        let at = argv.iter().position(|a| a == "--").unwrap();
        assert_eq!(&argv[at + 1..], ["mini".to_string(), "'tmux' 'attach' '-t' '$3'".to_string()]);
        assert!(argv.contains(&"-tt".to_string()) && argv.contains(&"BatchMode=yes".to_string()));
    }
}
