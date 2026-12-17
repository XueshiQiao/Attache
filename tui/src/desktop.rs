//! Answering the phone's `usage.refresh`, as the Mac app's
//! `DesktopCallServer` does, so the TUI alone is enough.
//!
//! The phone reads usage through attache-host, which it starts over SSH, and a
//! process that came in over SSH cannot read the login keychain Claude keeps
//! its sign-in in (XueshiQiao/Attache#39). So attache-host asks a program in
//! the desktop login to refresh AIUsageKit's shared cache, over the Unix
//! socket `~/.local/state/attache/desktop.sock`; the numbers themselves
//! travel through that cache, which attache-host already watches. The Mac app
//! used to be the only one listening. This is the same socket and the same
//! protocol — one line of JSON each way, one request per connection — so
//! neither attache-host nor the phone changes:
//!
//! ```text
//! → {"call":"usage.refresh","max_age":240}
//! ← {"ok":true,"providers":{"claude":"ok via …",…}}
//! ```
//!
//! Who answers: whoever got there first. A TUI that finds someone already
//! listening (the Mac app, another TUI, the other half of a split) leaves
//! the socket alone, and tries again whenever its terminal gains the focus —
//! so when the one answering quits, the next TUI looked at takes over,
//! without a timer. A TUI started over SSH never listens: its asks would
//! fail on the keychain, and a failure is written to the shared cache with
//! a back-off that holds every other program off too (`aiusage::Off`).
//!
//! Serving a request is not a breach of "ask only while someone is looking":
//! the phone asking is someone looking. AIUsageKit starts no process at all
//! when the cache is younger than `max_age`, whoever wrote it.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Map, Value, json};

/// One `usage.refresh`: per provider, `ok via <source>` or `error: <message>`
/// — the Mac app's words, for the logs on both sides. A stand-in in the
/// tests, which must not start the providers' CLIs.
pub type Refresh = fn(max_age: Duration) -> Vec<(String, String)>;

/// AIUsageKit's per-provider limit, as in `aiusage.rs`.
const TIMEOUT: Duration = Duration::from_secs(60);
/// attache-host's default, and the Mac app's.
const DEFAULT_MAX_AGE: f64 = 240.0;

pub fn socket_path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state/attache/desktop.sock"))
}

pub struct Server {
    path: PathBuf,
    refresh: Refresh,
    /// The listener's descriptor and the inode of the socket file it bound,
    /// so `stop` removes only its own file, never one another program put
    /// there since.
    bound: Option<(i32, u64)>,
}

impl Server {
    pub fn new(path: PathBuf, refresh: Refresh) -> Self {
        Server { path, refresh, bound: None }
    }

    /// The real one: AIUsageKit, in this process.
    pub fn for_this_machine() -> Option<Self> {
        Some(Server::new(socket_path()?, refresh_aiusagekit))
    }

    /// Listen, unless this TUI already does or someone else answers there.
    /// One `connect` when someone does; nothing is started either way.
    pub fn try_start(&mut self) -> Result<bool, String> {
        if self.bound.is_some() {
            return Ok(true);
        }
        if UnixStream::connect(&self.path).is_ok() {
            // Connected and gone without a word: the listener reads that as
            // a check and answers nothing (both the app and `serve` below).
            return Ok(false);
        }
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        // A file nobody answers on: a listener that went without removing it.
        let _ = std::fs::remove_file(&self.path);
        let listener = UnixListener::bind(&self.path).map_err(|e| format!("bind {}: {e}", self.path.display()))?;
        let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o600));
        let inode = std::fs::metadata(&self.path).map(|m| m.ino()).unwrap_or(0);
        let fd = listener.as_raw_fd();
        // Not inherited by lazygit, attache-host or a restart's exec.
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
        self.bound = Some((fd, inode));
        let refresh = self.refresh;
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                match conn {
                    Ok(conn) => {
                        std::thread::spawn(move || serve(conn, refresh));
                    }
                    // `stop` shut the listener down.
                    Err(_) => return,
                }
            }
        });
        Ok(true)
    }

    /// As the TUI quits: the file goes before the process does, so
    /// attache-host finds nobody rather than a socket nobody answers.
    pub fn stop(&mut self) {
        let Some((fd, inode)) = self.bound.take() else { return };
        unsafe { libc::shutdown(fd, libc::SHUT_RDWR) };
        if std::fs::metadata(&self.path).is_ok_and(|m| m.ino() == inode) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

fn serve(conn: UnixStream, refresh: Refresh) {
    // A client that says nothing, or never reads its answer, must not hold
    // a thread for long.
    let _ = conn.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = conn.set_write_timeout(Some(Duration::from_secs(10)));
    let mut line = String::new();
    let mut reader = BufReader::new((&conn).take(64 * 1024));
    let answer = match reader.read_line(&mut line) {
        // Gone without a word: someone checking whether this one listens.
        Ok(0) => return,
        Ok(_) => answer(&line, refresh),
        Err(e) => json!({ "ok": false, "error": format!("no request: {e}") }),
    };
    let _ = (&conn).write_all(format!("{answer}\n").as_bytes());
}

fn answer(line: &str, refresh: Refresh) -> Value {
    let Ok(request) = serde_json::from_str::<Value>(line) else {
        return json!({ "ok": false, "error": "unreadable request" });
    };
    match request.get("call").and_then(Value::as_str) {
        Some("usage.refresh") => {
            let max_age = request.get("max_age").and_then(Value::as_f64).filter(|s| *s >= 0.0).unwrap_or(DEFAULT_MAX_AGE);
            let providers: Map<String, Value> =
                refresh(Duration::from_secs_f64(max_age)).into_iter().map(|(p, said)| (p, Value::String(said))).collect();
            json!({ "ok": true, "providers": providers })
        }
        Some("ping") => json!({ "ok": true, "app": "attache-tui", "version": crate::VERSION }),
        Some(other) => json!({ "ok": false, "error": format!("no such call: {other}") }),
        None => json!({ "ok": false, "error": "unreadable request" }),
    }
}

fn refresh_aiusagekit(max_age: Duration) -> Vec<(String, String)> {
    aiusagekit::fetch_all(&aiusagekit::Provider::ALL, max_age, TIMEOUT)
        .into_iter()
        .map(|(p, result)| {
            let said = match result {
                Ok(usage) => format!("ok via {}", usage.source),
                Err(e) => format!("error: {}", e.message),
            };
            (p.raw().to_string(), said)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn stand_in(max_age: Duration) -> Vec<(String, String)> {
        vec![("claude".into(), format!("ok via stand-in {}", max_age.as_secs()))]
    }

    fn call(path: &Path, request: &str) -> Value {
        let mut s = UnixStream::connect(path).unwrap();
        s.write_all(format!("{request}\n").as_bytes()).unwrap();
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn temp_socket(name: &str) -> PathBuf {
        // sun_path is 104 bytes on macOS: a short folder, not the test's
        // own long one.
        let dir = PathBuf::from(format!("/tmp/attache-desktop-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("state/desktop.sock")
    }

    #[test]
    fn answers_as_the_mac_app_does() {
        let path = temp_socket("answers");
        let mut server = Server::new(path.clone(), stand_in);
        assert_eq!(server.try_start(), Ok(true));
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let v = call(&path, r#"{"call":"usage.refresh","max_age":120}"#);
        assert_eq!(v, json!({ "ok": true, "providers": { "claude": "ok via stand-in 120" } }));
        let v = call(&path, r#"{"call":"usage.refresh"}"#);
        assert_eq!(v["providers"]["claude"], "ok via stand-in 240");
        assert_eq!(call(&path, r#"{"call":"ping"}"#)["app"], "attache-tui");
        assert_eq!(call(&path, r#"{"call":"nope"}"#)["error"], "no such call: nope");
        assert_eq!(call(&path, "not json")["ok"], false);
        // A check that says nothing is answered with nothing.
        drop(UnixStream::connect(&path).unwrap());

        // A second one finds the first and leaves it be.
        let mut second = Server::new(path.clone(), stand_in);
        assert_eq!(second.try_start(), Ok(false));
        drop(second);
        assert!(path.exists(), "the one not listening removed the socket");

        server.stop();
        assert!(!path.exists());
        assert!(UnixStream::connect(&path).is_err());
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    /// The real client: the attache-host installed on this machine, with a
    /// HOME of the test's own, against this server with the stand-in. It
    /// says `ok` only when it understood the answer (`call_desktop`).
    #[test]
    fn attache_host_hears_ok() {
        let Some(cli) = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/bin/attache-host")).filter(|p| p.exists())
        else {
            eprintln!("skipped: no ~/.local/bin/attache-host");
            return;
        };
        let home = PathBuf::from(format!("/tmp/attache-desktop-test-{}-cli", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let path = home.join(".local/state/attache/desktop.sock");
        let mut server = Server::new(path.clone(), stand_in);
        assert_eq!(server.try_start(), Ok(true));
        let out = std::process::Command::new(&cli).arg("usage").env("HOME", &home).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let line = text.lines().find(|l| l.contains("usage_desktop")).unwrap_or_else(|| panic!("no usage_desktop line in {text:?}"));
        let v: Value = serde_json::from_str(line).unwrap();
        assert_eq!(v["state"], "ok", "{line}");
        server.stop();
        // And with nobody listening it says so, as it does for a Mac app
        // that is not running.
        let out = std::process::Command::new(&cli).arg("usage").env("HOME", &home).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains(r#""state":"not_running""#), "{text}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn takes_over_a_socket_nobody_answers_and_never_removes_anothers() {
        let path = temp_socket("takeover");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // Left behind by a listener that went without removing it.
        drop(UnixListener::bind(&path).unwrap());
        assert!(path.exists());
        let mut server = Server::new(path.clone(), stand_in);
        assert_eq!(server.try_start(), Ok(true));
        assert_eq!(call(&path, r#"{"call":"ping"}"#)["ok"], true);

        // Someone else replaced the file since: stopping leaves theirs.
        std::fs::remove_file(&path).unwrap();
        let theirs = UnixListener::bind(&path).unwrap();
        server.stop();
        assert!(path.exists(), "stop removed a socket it did not bind");
        drop(theirs);
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }
}
