//! `attache-host storage` against a stand-in for the cloud: a small HTTP
//! server that keeps objects in memory the way an S3 service does. The
//! signature itself is held to Amazon's worked example in `storage.rs`; what
//! is held here is everything around it — setup on a real terminal, what is
//! saved and how privately, and that nothing printed names the account.
//!
//! The bucket is `files-1250000000` on `localhost`, so requests go to
//! `files-1250000000.localhost`, which curl takes to this machine by itself.

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_attache-host");
const BUCKET: &str = "files-1250000000";
const ID: &str = "made-up-key-id";
const SECRET: &str = "made-up-secret-0123456789";

#[derive(Default)]
struct Cloud {
    objects: HashMap<String, Vec<u8>>,
    seen: Vec<String>,
    refuse: bool,
}

fn cloud() -> (u16, Arc<Mutex<Cloud>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let state = Arc::new(Mutex::new(Cloud::default()));
    let shared = state.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = answer(stream, &shared);
        }
    });
    (port, state)
}

fn answer(stream: TcpStream, state: &Mutex<Cloud>) -> std::io::Result<()> {
    let mut out = stream.try_clone()?;
    let mut input = BufReader::new(stream);
    let mut first = String::new();
    input.read_line(&mut first)?;
    let (mut length, mut host, mut waits) = (0usize, String::new(), false);
    loop {
        let mut line = String::new();
        input.read_line(&mut line)?;
        let Some((name, value)) = line.trim().split_once(':') else { break };
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = value.trim().parse().unwrap(),
            "host" => host = value.trim().to_owned(),
            "expect" => waits = true,
            _ => {}
        }
    }
    if waits {
        out.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
    }
    let mut body = vec![0; length];
    input.read_exact(&mut body)?;
    let mut words = first.split(' ');
    let (method, target) = (words.next().unwrap(), words.next().unwrap());
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut cloud = state.lock().unwrap();
    cloud.seen.push(format!("{method} {path}"));
    let signed = host.starts_with(&format!("{BUCKET}.localhost:"))
        && query.contains(&format!("X-Amz-Credential={ID}%2F"))
        && query.contains("%2Fauto%2Fs3%2Faws4_request&")
        && query.contains("&X-Amz-Signature=");
    let (status, said) = if cloud.refuse || !signed {
        ("403 Forbidden", format!("<Error><Code>AccessDenied</Code><Message>{BUCKET} {ID}</Message></Error>").into_bytes())
    } else {
        match method {
            "PUT" => {
                cloud.objects.insert(path.to_owned(), body);
                ("200 OK", Vec::new())
            }
            "GET" => match cloud.objects.get(path) {
                Some(b) => ("200 OK", b.clone()),
                None => ("404 Not Found", b"<Error><Code>NoSuchKey</Code></Error>".to_vec()),
            },
            "DELETE" => {
                cloud.objects.remove(path);
                ("204 No Content", Vec::new())
            }
            _ => ("405 Method Not Allowed", Vec::new()),
        }
    };
    drop(cloud);
    out.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", said.len()).as_bytes())?;
    out.write_all(&said)
}

fn command(home: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(BIN);
    c.arg("storage").args(args).env_clear().env("HOME", home).env("PATH", "/usr/bin:/bin").current_dir(home);
    c
}

fn run(home: &Path, args: &[&str]) -> Output {
    command(home, args).stdin(Stdio::null()).output().unwrap()
}

/// Everything it printed, held to name neither the account nor a key.
fn said(out: &Output) -> String {
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    for private in [BUCKET, ID, SECRET, "localhost", "X-Amz"] {
        assert!(!text.contains(private), "{private} was printed: {text}");
    }
    text
}

fn set_up(home: &Path, port: u16) {
    fs::create_dir_all(home.join(".config/attache")).unwrap();
    fs::write(
        home.join(".config/attache/config.toml"),
        format!("[storage]\ntype = \"s3\"\nendpoint = \"http://localhost:{port}\"\nregion = \"auto\"\nbucket = \"{BUCKET}\"\n"),
    )
    .unwrap();
    let folder = home.join(".local/state/attache/storage");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("keys.json"), format!("{{\"access_key_id\":\"{ID}\",\"secret_access_key\":\"{SECRET}\"}}")).unwrap();
}

/// `setup` on a terminal of its own.
struct Terminal {
    child: Child,
    screen: Arc<Mutex<String>>,
    keyboard: fs::File,
    /// Kept open, so the terminal's settings can be read after the program.
    far: OwnedFd,
}

impl Terminal {
    fn start(home: &Path) -> Terminal {
        let (mut near, mut far) = (0, 0);
        // SAFETY: openpty fills both descriptors, which are owned from here on.
        let (near, far) = unsafe {
            assert_eq!(libc::openpty(&mut near, &mut far, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()), 0);
            // Not for the child: its copies of them are its stdin and stdout.
            libc::fcntl(near, libc::F_SETFD, libc::FD_CLOEXEC);
            libc::fcntl(far, libc::F_SETFD, libc::FD_CLOEXEC);
            (OwnedFd::from_raw_fd(near), OwnedFd::from_raw_fd(far))
        };
        let child = command(home, &["setup"])
            .stdin(far.try_clone().unwrap())
            .stdout(far.try_clone().unwrap())
            .stderr(far.try_clone().unwrap())
            .spawn()
            .unwrap();
        let screen = Arc::new(Mutex::new(String::new()));
        let mut reader = fs::File::from(near.try_clone().unwrap());
        let shown = screen.clone();
        std::thread::spawn(move || {
            let mut buf = [0; 4096];
            while let Ok(n @ 1..) = reader.read(&mut buf) {
                shown.lock().unwrap().push_str(&String::from_utf8_lossy(&buf[..n]));
            }
        });
        Terminal { child, screen, keyboard: near.into(), far }
    }

    /// Waits for `prompt` after what was already answered, then types.
    fn answer(&mut self, from: &mut usize, prompt: &str, text: &str) {
        self.wait_for(from, prompt);
        self.keyboard.write_all(text.as_bytes()).unwrap();
    }

    fn wait_for(&self, from: &mut usize, words: &str) {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let screen = self.screen.lock().unwrap();
            if let Some(at) = screen[*from..].find(words) {
                *from += at + words.len();
                return;
            }
            assert!(Instant::now() < until, "no {words:?} in: {}", &screen[*from..]);
            drop(screen);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn echoes(&self) -> bool {
        // SAFETY: tcgetattr fills the struct it is given.
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            assert_eq!(libc::tcgetattr(self.far.as_raw_fd(), &mut t), 0);
            t.c_lflag & libc::ECHO != 0 && t.c_lflag & libc::ISIG != 0
        }
    }
}

#[test]
fn setup_asks_tries_and_saves_without_showing_the_secret() {
    let (port, state) = cloud();
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join(".config/attache/config.toml");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(&config, "# mine\n[tui]\nx = 1\n").unwrap();
    state.lock().unwrap().refuse = true;

    let mut t = Terminal::start(home.path());
    let mut at = 0;
    t.answer(&mut at, "(1, 2 or 3): ", "3\n");
    t.answer(&mut at, "example.com: ", &format!("http://localhost:{port}\n"));
    t.answer(&mut at, "Region: ", "auto\n");
    t.answer(&mut at, "Bucket: ", &format!("{BUCKET}\n"));
    t.answer(&mut at, "Access Key ID: ", &format!("{ID}\n"));
    t.answer(&mut at, "(not shown as you type): ", &format!(" {SECRET} \n"));
    // Refused: said why, nothing kept, and every answer offered again.
    t.wait_for(&mut at, "AccessDenied");
    assert!(!home.path().join(".local/state/attache/storage/keys.json").exists());
    assert_eq!(fs::read_to_string(&config).unwrap(), "# mine\n[tui]\nx = 1\n");
    state.lock().unwrap().refuse = false;
    for prompt in ["Endpoint", "Region", "Bucket", "Access Key ID", "Enter keeps the one before"] {
        t.answer(&mut at, prompt, "");
        t.answer(&mut at, ": ", "\n");
    }
    t.wait_for(&mut at, "It works, and is saved");
    assert!(t.child.wait().unwrap().success());
    assert!(t.echoes(), "the terminal was left not showing what is typed");
    assert!(!t.screen.lock().unwrap().contains(SECRET), "the secret was shown");

    let folder = home.path().join(".local/state/attache/storage");
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&folder), mode(&folder.join("keys.json"))), (0o700, 0o600));
    assert!(fs::read_to_string(folder.join("keys.json")).unwrap().contains(&format!("\"{SECRET}\"")));
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1, "something else was left in the folder");
    let text = fs::read_to_string(&config).unwrap();
    assert!(text.starts_with("# mine\n[tui]\nx = 1\n") && text.contains("[storage]") && text.contains(BUCKET), "{text}");
    assert!(!text.contains(SECRET) && !text.contains(ID), "{text}");
    assert!(state.lock().unwrap().objects.is_empty(), "the trial file was left in the storage");

    let status = said(&run(home.path(), &["status"]));
    assert_eq!(status.trim(), r#"{"configured":true,"type":"s3","keys":true}"#);
}

#[test]
fn ctrl_c_at_the_secret_gives_the_terminal_back() {
    let home = tempfile::tempdir().unwrap();
    let mut t = Terminal::start(home.path());
    let mut at = 0;
    t.answer(&mut at, "(1, 2 or 3): ", "1\n");
    t.answer(&mut at, "ap-guangzhou: ", "ap-guangzhou\n");
    t.answer(&mut at, "at its end: ", &format!("{BUCKET}\n"));
    t.answer(&mut at, "SecretId: ", &format!("{ID}\n"));
    t.answer(&mut at, "(not shown as you type): ", "half\x03");
    t.wait_for(&mut at, "nothing is saved");
    assert_eq!(t.child.wait().unwrap().code(), Some(1));
    assert!(t.echoes());
    assert!(!home.path().join(".config/attache/config.toml").exists());
}

#[test]
fn setup_wants_a_terminal_and_test_wants_a_setup() {
    let home = tempfile::tempdir().unwrap();
    let out = run(home.path(), &["setup"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(said(&out).contains("run it yourself in a terminal window"));
    assert_eq!(said(&run(home.path(), &["status"])).trim(), r#"{"configured":false}"#);
    let out = run(home.path(), &["test"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(said(&out).contains("storage setup"));
}

#[test]
fn a_test_leaves_nothing_behind_and_a_page_until_it_is_cleaned() {
    let (port, state) = cloud();
    let home = tempfile::tempdir().unwrap();
    set_up(home.path(), port);
    let left = || state.lock().unwrap().objects.len();

    let out = run(home.path(), &["test"]);
    let text = said(&out);
    assert!(out.status.success() && text.contains("Upload from this machine: 27.8 MB in") && text.contains("the same bytes"), "{text}");
    assert_eq!(left(), 0);

    let out = run(home.path(), &["test", "--page", "page.html"]);
    assert!(out.status.success(), "{}", said(&out));
    said(&out);
    assert_eq!(left(), 1);
    let page = fs::read_to_string(home.path().join("page.html")).unwrap();
    assert_eq!(page.matches(&format!("http://{BUCKET}.localhost:{port}/files/test-")).count(), 3, "{page}");
    assert!(!page.contains(SECRET) && !page.contains("__"), "{page}");

    // One from before the folder was called `files` is removed too.
    let noted = home.path().join(".local/state/attache/storage/test-objects");
    let older = "attache/test-0123.bmp";
    fs::write(&noted, format!("{older}\n{}", fs::read_to_string(&noted).unwrap())).unwrap();
    state.lock().unwrap().objects.insert(format!("/{older}"), vec![1]);

    // A test file that cannot be removed now is remembered for the next time.
    state.lock().unwrap().refuse = true;
    assert_eq!(run(home.path(), &["test", "--clean"]).status.code(), Some(1));
    state.lock().unwrap().refuse = false;
    assert_eq!(left(), 2);
    assert!(run(home.path(), &["test", "--clean"]).status.success());
    assert_eq!(left(), 0);
    assert!(said(&run(home.path(), &["test", "--clean"])).contains("No test file is left"));
}

#[test]
fn a_refusal_is_said_without_what_the_storage_wrote() {
    let (port, state) = cloud();
    let home = tempfile::tempdir().unwrap();
    set_up(home.path(), port);
    state.lock().unwrap().refuse = true;
    let out = run(home.path(), &["test"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(said(&out).contains("AccessDenied"));
    let puts = state.lock().unwrap().seen.iter().filter(|s| s.starts_with("PUT")).count();
    assert_eq!(puts, 1, "a refused upload was tried again");
}
