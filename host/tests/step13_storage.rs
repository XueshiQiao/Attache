//! `attache-host storage` against a stand-in for the cloud: a small HTTP
//! server that keeps objects in memory the way an S3 service does. The
//! signature itself is held to Amazon's worked example in `storage.rs`; what
//! is held here is everything around it — setup on a real terminal, what is
//! saved and how privately, and that nothing printed names the account.
//!
//! The bucket is `files-1250000000` on `localhost`, so requests go to
//! `files-1250000000.localhost`, which curl takes to this machine by itself.

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::Aes256Gcm;
use serde_json::Value;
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
            "transfer-encoding" => panic!("S3 takes no upload of unknown length"),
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
    assert_eq!(status.trim(), r#"{"configured":true,"type":"s3","keys":true,"enabled":true}"#);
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

const CHUNK: usize = 1 << 20;

fn b64(bytes: &[u8]) -> String {
    let mut child = Command::new("/usr/bin/base64").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap().split_whitespace().collect()
}

fn unb64(text: &str) -> Vec<u8> {
    let mut child = Command::new("/usr/bin/base64").arg("-d").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    child.wait_with_output().unwrap().stdout
}

fn noise(n: usize) -> Vec<u8> {
    let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
    std::iter::repeat_with(|| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x.to_le_bytes()
    })
    .flatten()
    .take(n)
    .collect()
}

/// The phone's half, written here again from the description of the format.
fn nonce(i: usize, last: bool) -> [u8; 12] {
    let mut n = [0; 12];
    n[0] = last as u8;
    n[8..].copy_from_slice(&(i as u32).to_be_bytes());
    n
}

fn seal(key: &[u8], data: &[u8]) -> Vec<u8> {
    let c = Aes256Gcm::new_from_slice(key).unwrap();
    let count = data.len().div_ceil(CHUNK);
    data.chunks(CHUNK).enumerate().flat_map(|(i, p)| c.encrypt(&nonce(i, i + 1 == count).into(), p).unwrap()).collect()
}

fn unseal(key: &[u8], sealed: &[u8]) -> Vec<u8> {
    let c = Aes256Gcm::new_from_slice(key).unwrap();
    let count = sealed.len().div_ceil(CHUNK + 16);
    sealed.chunks(CHUNK + 16).enumerate().flat_map(|(i, p)| c.decrypt(&nonce(i, i + 1 == count).into(), p).unwrap()).collect()
}

fn lines(out: &Output) -> Vec<Value> {
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

fn moving(home: &Path) -> usize {
    fs::read_dir(home.join(".local/state/attache/storage/moving")).map(|d| d.count()).unwrap_or(0)
}

#[test]
fn a_file_for_the_phone_is_encrypted_there_and_gone_after() {
    let (port, state) = cloud();
    let home = tempfile::tempdir().unwrap();
    set_up(home.path(), port);
    let data = noise(6_000_123);
    fs::write(home.path().join("big file.bin"), &data).unwrap();
    let give = |p: &str| lines(&run(home.path(), &["give", "--path", &b64(p.as_bytes())]));

    let said = give("~/big file.bin");
    assert_eq!(said[0], serde_json::json!({ "via": "storage", "size": data.len() }));
    let ready = &said.last().unwrap()["ready"];
    let id = ready["id"].as_str().unwrap();
    assert!(ready["url"].as_str().unwrap().starts_with(&format!("http://{BUCKET}.localhost:{port}/files/{id}?")), "{ready}");
    assert!(ready["url"].as_str().unwrap().contains("&X-Amz-Expires=43200&"), "{ready}");
    let kept = state.lock().unwrap().objects[&format!("/files/{id}")].clone();
    assert!(!kept.windows(32).any(|w| w == &data[..32]), "the file is in the storage as it is");
    assert_eq!(unseal(&unb64(ready["key"].as_str().unwrap()), &kept), data);
    // The key is nowhere on this machine, and neither is the link.
    let folder = home.path().join(".local/state/attache/storage");
    let mut names: Vec<_> = fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    assert_eq!(names, ["keys.json", "moving"]);
    let note = fs::read_to_string(folder.join(format!("moving/{id}.json"))).unwrap();
    assert!(note.contains(r#""key":"""#), "{note}");

    assert_eq!(lines(&run(home.path(), &["done", id]))[0]["done"], true);
    assert_eq!((state.lock().unwrap().objects.len(), moving(home.path())), (0, 0));

    // What stays with SSH, and says why.
    fs::write(home.path().join("small"), b"x").unwrap();
    assert_eq!(give("small")[0], serde_json::json!({ "via": "ssh", "why": "small" }));
    assert_eq!(give("nothing")[0]["why"], "no file");
    let config = home.path().join(".config/attache/config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(&config, format!("{text}enabled = false\n")).unwrap();
    assert_eq!(give("big file.bin")[0]["why"], "off");
    fs::write(&config, format!("{text}min_size_mb = 7\n")).unwrap();
    assert_eq!(give("big file.bin")[0]["why"], "small");
    assert_eq!(state.lock().unwrap().seen.iter().filter(|s| s.starts_with("PUT")).count(), 1);
}

#[test]
fn a_refused_upload_is_said_so_the_phone_can_use_ssh() {
    let (port, state) = cloud();
    let home = tempfile::tempdir().unwrap();
    set_up(home.path(), port);
    fs::write(home.path().join("big"), noise(6_000_000)).unwrap();
    state.lock().unwrap().refuse = true;
    let out = run(home.path(), &["give", "--path", &b64(b"big")]);
    said(&out);
    assert!(lines(&out).last().unwrap()["failed"].as_str().unwrap().contains("AccessDenied"));
}

#[test]
fn a_file_from_the_phone_arrives_whole_or_not_at_all() {
    let (port, state) = cloud();
    let home = tempfile::tempdir().unwrap();
    set_up(home.path(), port);
    let data = noise(5_000_777);
    let size = data.len().to_string();
    let take = || lines(&run(home.path(), &["take", "--name", &b64("photo é.jpg".as_bytes()), "--size", &size])).remove(0);
    let put = |t: &Value, bytes: Vec<u8>| {
        let id = t["id"].as_str().unwrap().to_owned();
        state.lock().unwrap().objects.insert(format!("/files/{id}"), bytes);
        lines(&run(home.path(), &["fetch", &id])).remove(0)
    };

    let t = take();
    assert_eq!(t["via"], "storage");
    let got = put(&t, seal(&unb64(t["key"].as_str().unwrap()), &data));
    let path = got["path"].as_str().unwrap();
    assert!(path.starts_with("/tmp/attache-") && path.ends_with("-photo é.jpg"), "{path}");
    assert_eq!(fs::read(path).unwrap(), data);
    fs::remove_file(path).unwrap();
    assert_eq!((state.lock().unwrap().objects.len(), moving(home.path())), (0, 0));

    // Cut short: nothing is left where an agent would read half a file.
    let t = take();
    let mut half = seal(&unb64(t["key"].as_str().unwrap()), &data);
    half.truncate(3 * (CHUNK + 16));
    let id = t["id"].as_str().unwrap().to_owned();
    assert!(put(&t, half)["failed"].as_str().unwrap().contains("cut short"));
    assert!(!fs::read_dir("/tmp").unwrap().flatten().any(|e| e.file_name().to_string_lossy().contains(&format!("-{}-photo", &id[..4]))));

    for bad in ["../x", "", "a\nb"] {
        assert_eq!(run(home.path(), &["take", "--name", &b64(bad.as_bytes()), "--size", &size]).status.code(), Some(1), "{bad:?}");
    }
    assert_eq!(run(home.path(), &["fetch", "../../keys"]).status.code(), Some(1));
}

#[test]
fn what_a_phone_that_went_away_left_is_removed_later() {
    let (port, state) = cloud();
    let home = tempfile::tempdir().unwrap();
    set_up(home.path(), port);
    let folder = home.path().join(".local/state/attache/storage/moving");
    fs::create_dir_all(&folder).unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let (old, new, this) = ("0".repeat(32), "1".repeat(32), "2".repeat(32));
    for (id, at) in [(&old, now - 14 * 3600), (&new, now - 12 * 3600), (&this, now)] {
        fs::write(folder.join(format!("{id}.json")), format!("{{\"at\":{at}}}")).unwrap();
        state.lock().unwrap().objects.insert(format!("/files/{id}"), vec![1]);
    }
    run(home.path(), &["done", &this]);
    let left: Vec<String> = state.lock().unwrap().objects.keys().cloned().collect();
    assert_eq!(left, [format!("/files/{new}")]);
    assert_eq!(moving(home.path()), 1);
}
