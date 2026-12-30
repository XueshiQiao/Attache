//! `attache-host storage`: the person's own cloud storage, for files too big
//! for a slow relay between the phone and this machine.
//!
//! Optional, and set up on this machine only. One kind, `s3`: Amazon's
//! interface, which Cloudflare R2, Tencent COS, Alibaba OSS and Google Cloud
//! Storage answer too, so no service needs code of its own. The phone never
//! holds a key: it is given a link to one object that stops working by
//! itself (a presigned URL), made here.
//!
//! ```text
//! ~/.config/attache/config.toml          [storage] type, endpoint, region, bucket
//! ~/.local/state/attache/storage/keys.json   the two keys, 0600
//! ```
//!
//! Every object is under `files/`, so anything else kept in the bucket later
//! has a folder of its own.
//!
//! The keys are not in config.toml because that file is meant for a dotfiles
//! repository. Nothing here prints an endpoint, a bucket or a link: on R2 and
//! COS they carry the account's number, and what this prints often lands in
//! an agent's conversation.

mod files;

use crate::guard::vault::{hex, hmac};
use crate::{config, fsutil, paths, time};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{IsTerminal, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Where files between the phone and this machine are put in the bucket.
const FILES: &str = "files";
/// How long a link works: 12 hours, the owner's choice (2026-12-31). It is
/// made when the phone comes for the file, not when the file is sent, and the
/// object is removed as soon as it has arrived, so this only bounds a
/// transfer that was broken off.
const LINK_SECS: u64 = 12 * 3600;
/// The size of the file the relay was measured with (27.8 MB, 66 s).
const TEST_BYTES: usize = 27_800_000;

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Place {
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    endpoint: String,
    #[serde(default)]
    region: String,
    #[serde(default)]
    bucket: String,
    /// `endpoint/bucket/key` instead of `bucket.endpoint/key`, for a server
    /// that has no name per bucket (a MinIO at home). COS refuses it for
    /// buckets made since 2024, so it is off unless asked for.
    #[serde(default)]
    path_style: bool,
    /// `false` turns it off without forgetting it.
    enabled: Option<bool>,
    /// Files smaller than this go over SSH; 5 when not said.
    min_size_mb: Option<u64>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Keys {
    access_key_id: String,
    secret_access_key: String,
}

fn folder() -> PathBuf {
    paths::state_dir().join("storage")
}

fn keys_path() -> PathBuf {
    folder().join("keys.json")
}

/// The names of test objects not removed yet, one a line.
fn left_path() -> PathBuf {
    folder().join("test-objects")
}

fn make_folder() -> Result<(), String> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder())
        .map_err(|e| format!("cannot make the storage folder: {e}"))
}

impl Place {
    /// What `[storage]` says; `None` when there is no such table.
    fn from_config(text: &str) -> Result<Option<Place>, String> {
        #[derive(Deserialize)]
        struct File {
            storage: Option<Place>,
        }
        // The parser's own message quotes the line, which may be the bucket.
        let file: File = toml::from_str(text).map_err(|_| "config.toml is not valid TOML".to_string())?;
        file.storage.map(Place::checked).transpose()
    }

    fn checked(mut self) -> Result<Place, String> {
        if self.kind != "s3" {
            return Err("[storage] type must be \"s3\"".into());
        }
        self.endpoint = self.endpoint.trim().trim_end_matches('/').to_owned();
        if !self.endpoint.contains("://") {
            self.endpoint = format!("https://{}", self.endpoint);
        }
        let host = self.endpoint.split_once("://").filter(|(s, _)| matches!(*s, "https" | "http")).map(|(_, h)| h);
        let plain = |s: &str, more: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || more.contains(c));
        // These go into a URL and into curl's config: only what a host name,
        // a region and a bucket can be made of.
        if !host.is_some_and(|h| plain(h, ".-:")) {
            return Err("[storage] endpoint is not a server's address".into());
        }
        if !plain(&self.region, "-") {
            return Err("[storage] region is missing or has a character a region cannot have".into());
        }
        if !plain(&self.bucket, ".-_") {
            return Err("[storage] bucket is missing or has a character a bucket cannot have".into());
        }
        Ok(self)
    }

    /// Host and path of an object, the path already encoded.
    fn locate(&self, key: &str) -> (String, String, String) {
        let (scheme, host) = self.endpoint.split_once("://").unwrap_or(("https", &self.endpoint));
        let key = encode(key, true);
        if self.path_style {
            (scheme.into(), host.into(), format!("/{}/{key}", self.bucket))
        } else {
            (scheme.into(), format!("{}.{host}", self.bucket), format!("/{key}"))
        }
    }

    /// A link that lets whoever has it do `method` to `key`, for `secs`
    /// from `now` (Signature Version 4 in the query; only the host is
    /// signed, so any client can use it as it is).
    fn link(&self, keys: &Keys, method: &str, key: &str, secs: u64, now: u64) -> String {
        let (scheme, host, path) = self.locate(key);
        let stamp: String = time::iso(now).chars().filter(|c| !matches!(c, '-' | ':')).collect();
        let day = &stamp[..8];
        let scope = format!("{day}/{}/s3/aws4_request", self.region);
        // In the order of their names, which the signature is over.
        let query = [
            ("X-Amz-Algorithm", "AWS4-HMAC-SHA256".to_owned()),
            ("X-Amz-Credential", format!("{}/{scope}", keys.access_key_id)),
            ("X-Amz-Date", stamp.clone()),
            ("X-Amz-Expires", secs.to_string()),
            ("X-Amz-SignedHeaders", "host".to_owned()),
        ]
        .map(|(k, v)| format!("{k}={}", encode(&v, false)))
        .join("&");
        let request = format!("{method}\n{path}\n{query}\nhost:{host}\n\nhost\nUNSIGNED-PAYLOAD");
        let to_sign = format!("AWS4-HMAC-SHA256\n{stamp}\n{scope}\n{}", hex(&Sha256::digest(request.as_bytes())));
        let mut k = hmac(format!("AWS4{}", keys.secret_access_key).as_bytes(), day.as_bytes());
        for part in [self.region.as_str(), "s3", "aws4_request"] {
            k = hmac(&k, part.as_bytes());
        }
        let signature = hex(&hmac(&k, to_sign.as_bytes()));
        format!("{scheme}://{host}{path}?{query}&X-Amz-Signature={signature}")
    }
}

/// Percent-encoding as the signature wants it: everything but the
/// unreserved characters, and `/` too unless it separates a path.
fn encode(s: &str, path: bool) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            b'/' if path => "/".into(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn random(n: usize) -> Result<Vec<u8>, String> {
    let mut bytes = vec![0; n];
    fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes)).map_err(|e| format!("no random data: {e}"))?;
    Ok(bytes)
}

/// The settings and the keys together, ready to be used.
struct Store {
    place: Place,
    keys: Keys,
}

impl Store {
    fn open() -> Result<Store, String> {
        let place = Place::from_config(&config::read()?)?.ok_or("no storage is set up: run `attache-host storage setup`")?;
        let keys = read_keys().ok_or("the storage has no keys on this machine: run `attache-host storage setup`")?;
        Ok(Store { place, keys })
    }

    fn put(&self, key: &str, file: &Path) -> Result<(), String> {
        self.curl("PUT", key, Some(file), None)
    }

    fn get(&self, key: &str, into: &Path) -> Result<(), String> {
        self.curl("GET", key, None, Some(into))
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        self.curl("DELETE", key, None, None)
    }

    /// One request, by the system's curl: this program has no TLS of its
    /// own. The link goes in on stdin, since arguments are readable by every
    /// user of the machine, and curl's own messages are not passed on, since
    /// they name the host.
    fn curl(&self, method: &str, key: &str, send: Option<&Path>, into: Option<&Path>) -> Result<(), String> {
        make_folder()?;
        let answer = folder().join(format!(".answer.{}", std::process::id()));
        let body = into.unwrap_or(&answer);
        let mut cmd = curl_command()?;
        cmd.args(["-K", "-", "-o"]).arg(body);
        match send {
            Some(file) => {
                let kind = if key.ends_with(".bmp") { "image/bmp" } else { "application/octet-stream" };
                cmd.arg("-H").arg(format!("Content-Type: {kind}")).arg("-T").arg(file)
            }
            None => cmd.args(["-X", method]),
        };
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot start curl: {e}"))?;
        let line = format!("url = \"{}\"\n", self.place.link(&self.keys, method, key, LINK_SECS, now()));
        let wrote = child.stdin.take().map(|mut i| i.write_all(line.as_bytes()));
        let out = child.wait_with_output().map_err(|e| format!("curl: {e}"))?;
        let said = fs::read(body).map(|b| String::from_utf8_lossy(&b[..b.len().min(4096)]).into_owned()).unwrap_or_default();
        let _ = fs::remove_file(&answer);
        if !matches!(wrote, Some(Ok(()))) && out.status.success() {
            return Err("curl did not take the request".into());
        }
        judge(out.status, &out.stdout, &said).inspect_err(|_| {
            if let Some(into) = into {
                let _ = fs::remove_file(into);
            }
        })
    }
}

/// curl, saying nothing but the HTTP status. No limit on the whole: a big
/// file on a slow line takes what it takes. One that has moved nothing for
/// 30 s is given up.
fn curl_command() -> Result<Command, String> {
    let curl = ["/usr/bin/curl", "/bin/curl", "/opt/homebrew/bin/curl", "/usr/local/bin/curl"]
        .into_iter()
        .find(|p| Path::new(p).exists())
        .ok_or("there is no curl on this machine")?;
    let mut cmd = Command::new(curl);
    cmd.args(["-q", "-s", "--connect-timeout", "15", "--speed-limit", "1", "--speed-time", "30", "-w", "%{http_code}"]);
    Ok(cmd)
}

/// Whether a request worked: how curl ended, the status it wrote, and what
/// the storage said.
fn judge(ended: std::process::ExitStatus, status: &[u8], said: &str) -> Result<(), String> {
    if !ended.success() {
        return Err(curl_words(ended.code()));
    }
    match String::from_utf8_lossy(status).trim() {
        "200" | "204" => Ok(()),
        code => Err(refusal(code, said)),
    }
}

fn curl_words(code: Option<i32>) -> String {
    match code {
        Some(6) => "the storage's address does not exist: check the region or account, and the bucket's name".into(),
        Some(7) => "the storage's server cannot be reached from this machine".into(),
        Some(28) => "the storage stopped answering".into(),
        Some(35 | 51 | 58 | 60) => "no secure connection to the storage could be made".into(),
        Some(n) => format!("the transfer failed (curl {n})"),
        None => "the transfer was stopped".into(),
    }
}

/// What the storage answered, from the `<Code>` of its XML. The message
/// beside it is left out: it can hold the bucket, the key ID or the request.
fn refusal(status: &str, body: &str) -> String {
    let code = body
        .split_once("<Code>")
        .and_then(|(_, r)| r.split_once("</Code>"))
        .map(|(c, _)| c)
        .filter(|c| !c.is_empty() && c.len() < 60 && c.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or("no reason given");
    let hint = match code {
        "InvalidAccessKeyId" => ": the key ID is not known there",
        "SignatureDoesNotMatch" => ": the secret key or the region is wrong",
        "AccessDenied" => ": the key may not do this in this bucket",
        "NoSuchBucket" => ": there is no such bucket in that region",
        "RequestTimeTooSkewed" => ": this machine's clock is wrong",
        _ => "",
    };
    format!("the storage refused it ({status}, {code}){hint}")
}

fn read_keys() -> Option<Keys> {
    let keys: Keys = serde_json::from_slice(&fs::read(keys_path()).ok()?).ok()?;
    (!keys.access_key_id.is_empty() && !keys.secret_access_key.is_empty()).then_some(keys)
}

/// Written through a private file of its own: `write_atomic` makes a new
/// file as open as the umask says, and this one must never be.
fn write_keys(keys: &Keys) -> Result<(), String> {
    make_folder()?;
    let text = serde_json::to_string_pretty(keys).map_err(|e| e.to_string())?;
    let part = folder().join(format!(".keys.{}", std::process::id()));
    let _ = fs::remove_file(&part);
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&part)
        .and_then(|mut f| f.write_all(format!("{text}\n").as_bytes()).and_then(|_| f.sync_all()))
        .and_then(|_| fs::rename(&part, keys_path()))
        .map_err(|e| format!("cannot keep the keys: {e}"))
}

/// `text` with `[storage]` saying `place`: only the lines of the keys this
/// writes are changed, so comments and everything else stay.
fn written_into(text: &str, place: &Place) -> String {
    let set = [("type", &place.kind), ("endpoint", &place.endpoint), ("region", &place.region), ("bucket", &place.bucket)];
    let line = |k: &str, v: &str| format!("{k} = {}", toml::Value::String(v.to_owned()));
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let is_header = |l: &str| l.trim_start().starts_with('[');
    let Some(at) = lines.iter().position(|l| l.split('#').next().unwrap_or("").trim() == "[storage]") else {
        let start = if text.trim().is_empty() { config::PREAMBLE.to_owned() } else { format!("{}\n", text.trim_end()) };
        let body: Vec<String> = set.iter().map(|(k, v)| line(k, v)).collect();
        return format!(
            "{start}\n# Your own cloud storage, for big files between this machine and the phone.\n# The keys are not here: `attache-host storage setup` keeps them apart.\n[storage]\n{}\n",
            body.join("\n")
        );
    };
    let mut end = lines[at + 1..].iter().position(|l| is_header(l)).map_or(lines.len(), |n| at + 1 + n);
    let mut next = at + 1;
    for (k, v) in set {
        let found = (at + 1..end).find(|i| lines[*i].split_once('=').is_some_and(|(name, _)| name.trim() == k));
        match found {
            Some(i) => lines[i] = line(k, v),
            None => {
                lines.insert(next, line(k, v));
                next += 1;
                end += 1;
            }
        }
    }
    lines.join("\n") + "\n"
}

pub fn run(args: &[String]) -> i32 {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match words.as_slice() {
        ["status"] => status(),
        ["setup"] => setup(),
        ["test"] => test(None),
        ["test", "--page", page] => test(Some(Path::new(page))),
        ["test", "--clean"] => clean(),
        ["give", "--path", path] => files::give(path),
        ["done", id] => files::done(id),
        ["take", "--name", name, "--size", size] => files::take(name, size),
        ["fetch", id] => files::fetch(id),
        _ => {
            eprintln!("Usage: attache-host storage setup | status | test [--page <file.html>] | test --clean | give --path <base64> | done <id> | take --name <base64> --size N | fetch <id>");
            return 1;
        }
    };
    match done {
        Ok(()) => 0,
        Err(why) => {
            eprintln!("attache-host storage: {why}");
            1
        }
    }
}

fn status() -> Result<(), String> {
    let said = match Place::from_config(&config::read()?) {
        Ok(None) => json!({ "configured": false }),
        Ok(Some(p)) => json!({ "configured": read_keys().is_some(), "type": p.kind, "keys": read_keys().is_some(), "enabled": p.enabled != Some(false) }),
        Err(why) => json!({ "configured": false, "error": why }),
    };
    println!("{said}");
    Ok(())
}

// ---- test ----

/// A picture of `bytes` bytes of noise. A picture, because that is what a
/// page opened from a file may load from another site and be told when all of
/// it has arrived, without the bucket being set up for it; noise, so nothing
/// on the way can make it smaller.
fn picture(bytes: usize) -> Result<Vec<u8>, String> {
    const WIDTH: usize = 3040;
    let rows = (bytes / (WIDTH * 3)).max(1);
    let size = 54 + rows * WIDTH * 3;
    let mut out = Vec::with_capacity(size);
    out.extend(b"BM");
    for n in [size as u32, 0, 54, 40, WIDTH as u32, rows as u32, 1 | 24 << 16, 0, (size - 54) as u32, 2835, 2835, 0, 0] {
        out.extend(n.to_le_bytes());
    }
    out.extend(random(size - 54)?);
    Ok(out)
}

fn speed(bytes: usize, secs: f64) -> String {
    format!("{secs:.1} s, {:.2} MB/s", bytes as f64 / 1e6 / secs.max(0.001))
}

fn test(page: Option<&Path>) -> Result<(), String> {
    let store = Store::open()?;
    make_folder()?;
    let data = picture(TEST_BYTES)?;
    let file = folder().join(format!(".test.{}", std::process::id()));
    let back = folder().join(format!(".back.{}", std::process::id()));
    let key = format!("{FILES}/test-{}.bmp", hex(&random(16)?));
    let result = (|| {
        fs::write(&file, &data).map_err(|e| format!("cannot write the test file: {e}"))?;
        // Written down first: an upload that was cut off may still be there.
        remember(&key)?;
        let began = Instant::now();
        store.put(&key, &file)?;
        println!("Upload from this machine: {:.1} MB in {}", data.len() as f64 / 1e6, speed(data.len(), began.elapsed().as_secs_f64()));
        let began = Instant::now();
        store.get(&key, &back)?;
        let took = began.elapsed().as_secs_f64();
        if fs::read(&back).map_err(|e| e.to_string())? != data {
            return Err("what came back is not what was sent".into());
        }
        println!("Download to this machine: the same bytes, in {}", speed(data.len(), took));
        if let Some(page) = page {
            let links: Vec<String> = (0..3).map(|n| store.place.link(&store.keys, "GET", &key, LINK_SECS - n, now())).collect();
            fs::write(page, page_html(&links, data.len())).map_err(|e| format!("cannot write the page: {e}"))?;
            println!("The page for the phone is written; its links work for 12 hours.");
            println!("Afterwards: attache-host storage test --clean");
        }
        Ok(())
    })();
    let _ = fs::remove_file(&file);
    let _ = fs::remove_file(&back);
    if page.is_none() || result.is_err() {
        let cleaned = clean();
        return result.and(cleaned);
    }
    result
}

fn remember(key: &str) -> Result<(), String> {
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(left_path())
        .and_then(|mut f| f.write_all(format!("{key}\n").as_bytes()))
        .map_err(|e| format!("cannot note the test file's name: {e}"))
}

/// Removes every test object noted, keeping the note of one that could not be.
fn clean() -> Result<(), String> {
    let noted = fs::read_to_string(left_path()).unwrap_or_default();
    if noted.trim().is_empty() {
        println!("No test file is left in the storage.");
        return Ok(());
    }
    let store = Store::open()?;
    let mut left = String::new();
    let mut why = None;
    // Whatever folder they were put in: 0.5.3 began with `attache/`.
    for key in noted.lines().filter(|k| k.contains("/test-")) {
        match store.delete(key) {
            Ok(()) => println!("The test file is removed from the storage."),
            Err(e) => {
                left += &format!("{key}\n");
                why = Some(e);
            }
        }
    }
    let _ = fsutil::write_atomic(&left_path(), left.as_bytes());
    match why {
        Some(e) => Err(format!("a test file could not be removed: {e}")),
        None => Ok(()),
    }
}

/// A page that times the download on the device it is opened on.
fn page_html(links: &[String], bytes: usize) -> String {
    include_str!("storage_test.html")
        .replace("__LINKS__", &json!(links).to_string())
        .replace("__BYTES__", &bytes.to_string())
}

// ---- setup ----

fn setup() -> Result<(), String> {
    if !std::io::stdin().is_terminal() {
        return Err("setup asks for keys, so run it yourself in a terminal window".into());
    }
    let mut place = Place::from_config(&config::read()?).ok().flatten().unwrap_or_default();
    let mut keys = read_keys().unwrap_or_default();
    println!("Your own cloud storage, for big files between this machine and the phone.");
    println!("What you type stays on this machine. Ctrl-C stops without saving.\n");
    println!("  1  Tencent Cloud COS\n  2  Cloudflare R2\n  3  another service with an S3 interface\n");
    let which = loop {
        match ask("Which one (1, 2 or 3)", "", false)?.as_str() {
            "1" => break 1,
            "2" => break 2,
            "3" => break 3,
            _ => println!("Type 1, 2 or 3."),
        }
    };
    let mut account = String::new();
    loop {
        let mut new = Place { kind: "s3".into(), ..Place::default() };
        match which {
            1 => {
                new.region = ask("Region, for example ap-guangzhou", &place.region, false)?;
                new.endpoint = format!("https://cos.{}.myqcloud.com", new.region);
                new.bucket = ask("Bucket, with the number at its end", &place.bucket, false)?;
            }
            2 => {
                account = ask("Account ID", &account, false)?;
                new.region = "auto".into();
                new.endpoint = format!("https://{account}.r2.cloudflarestorage.com");
                new.bucket = ask("Bucket", &place.bucket, false)?;
            }
            _ => {
                new.endpoint = ask("Endpoint, for example https://s3.example.com", &place.endpoint, false)?;
                new.region = ask("Region", &place.region, false)?;
                new.bucket = ask("Bucket", &place.bucket, false)?;
                new.path_style = place.path_style;
            }
        }
        keys.access_key_id = ask(if which == 1 { "SecretId" } else { "Access Key ID" }, &keys.access_key_id, false)?;
        keys.secret_access_key = ask(if which == 1 { "SecretKey" } else { "Secret Access Key" }, &keys.secret_access_key, true)?;
        place = new.clone();
        println!("\nTrying it with a small file…");
        match new.checked().and_then(|p| try_it(Store { place: p, keys: keys.clone() })) {
            Ok(store) => {
                write_keys(&store.keys)?;
                config::update(|text| Ok((written_into(text, &store.place), ())))?;
                println!("It works, and is saved: a file was written, read back and removed.");
                return Ok(());
            }
            Err(why) => println!("It did not work: {why}.\nNothing is saved. Try again; Enter keeps what you typed before.\n"),
        }
    }
}

/// Writes, reads back and removes a small object.
fn try_it(store: Store) -> Result<Store, String> {
    make_folder()?;
    let data = hex(&random(32)?);
    let file = folder().join(format!(".try.{}", std::process::id()));
    let back = folder().join(format!(".tried.{}", std::process::id()));
    let key = format!("{FILES}/try-{}", hex(&random(16)?));
    let result = (|| {
        fs::write(&file, &data).map_err(|e| e.to_string())?;
        store.put(&key, &file).map_err(|e| format!("writing: {e}"))?;
        let read = store.get(&key, &back).map_err(|e| format!("reading: {e}"));
        let removed = store.delete(&key).map_err(|e| format!("removing: {e}"));
        read?;
        if fs::read_to_string(&back).unwrap_or_default() != data {
            return Err("what came back is not what was sent".into());
        }
        removed
    })();
    let _ = fs::remove_file(&file);
    let _ = fs::remove_file(&back);
    result.map(|()| store)
}

/// One answer. An empty one keeps `before`; a hidden one is read without
/// being shown, and what is kept for it is only said to exist.
fn ask(what: &str, before: &str, hidden: bool) -> Result<String, String> {
    loop {
        // Before the prompt: what is typed from the moment it shows is hidden.
        let quiet = hidden.then(Quiet::start);
        match (before.is_empty(), hidden) {
            (true, true) => print!("{what} (not shown as you type): "),
            (true, false) => print!("{what}: "),
            (false, true) => print!("{what} (not shown; Enter keeps the one before): "),
            (false, false) => print!("{what} [{before}]: "),
        }
        let _ = std::io::stdout().flush();
        let line = read_line();
        if quiet.is_some() {
            println!();
        }
        drop(quiet);
        let line = line.ok_or("stopped; nothing is saved")?;
        // A key pasted with a space or a line end around it is the usual
        // reason for a signature that does not match.
        match line.trim() {
            "" if before.is_empty() => println!("This one is needed."),
            "" => return Ok(before.to_owned()),
            typed => return Ok(typed.to_owned()),
        }
    }
}

/// A line from the terminal; `None` at its end or on a Ctrl-C read as a key.
fn read_line() -> Option<String> {
    let mut line = Vec::new();
    for byte in std::io::stdin().lock().bytes() {
        match byte.ok()? {
            b'\n' => return Some(String::from_utf8_lossy(&line).into_owned()),
            CTRL_C => return None,
            b => line.push(b),
        }
    }
    None
}

const CTRL_C: u8 = 3;

/// The terminal not showing what is typed, until this is dropped. Ctrl-C is
/// a key meanwhile that ends the line, because the signal would end this
/// program and leave the person's shell without echo.
struct Quiet(Option<libc::termios>);

impl Quiet {
    fn start() -> Quiet {
        // SAFETY: plain calls on stdin with a struct they fill themselves.
        unsafe {
            let mut now: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(0, &mut now) != 0 {
                return Quiet(None);
            }
            let before = now;
            now.c_lflag &= !(libc::ECHO | libc::ISIG);
            now.c_cc[libc::VEOL] = CTRL_C;
            libc::tcsetattr(0, libc::TCSAFLUSH, &now);
            Quiet(Some(before))
        }
    }
}

impl Drop for Quiet {
    fn drop(&mut self) {
        if let Some(before) = &self.0 {
            // SAFETY: gives back what `start` read.
            unsafe { libc::tcsetattr(0, libc::TCSANOW, before) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place() -> Place {
        Place {
            kind: "s3".into(),
            endpoint: "https://s3.amazonaws.com".into(),
            region: "us-east-1".into(),
            bucket: "examplebucket".into(),
            ..Place::default()
        }
    }

    /// Amazon's own worked example ("Authenticating Requests: Using Query
    /// Parameters"), with the keys its documentation uses everywhere.
    #[test]
    fn a_link_is_signed_as_amazons_example_is() {
        let keys = Keys {
            access_key_id: concat!("AKIAIOSFODNN7", "EXAMPLE").into(),
            secret_access_key: concat!("wJalrXUtnFEMI/K7MDENG/", "bPxRfiCYEXAMPLEKEY").into(),
        };
        let at = time::parse_iso("2013-05-24T00:00:00Z").unwrap();
        let link = place().link(&keys, "GET", "test.txt", 86400, at);
        assert!(link.starts_with("https://examplebucket.s3.amazonaws.com/test.txt?X-Amz-Algorithm=AWS4-HMAC-SHA256&"), "{link}");
        assert!(link.ends_with("&X-Amz-Signature=aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404"), "{link}");
    }

    #[test]
    fn the_bucket_is_in_the_host_or_in_the_path() {
        let mut p = place();
        assert_eq!(p.locate("a/b c+é"), ("https".into(), "examplebucket.s3.amazonaws.com".into(), "/a/b%20c%2B%C3%A9".into()));
        p.path_style = true;
        assert_eq!(p.locate("a"), ("https".into(), "s3.amazonaws.com".into(), "/examplebucket/a".into()));
    }

    #[test]
    fn settings_that_could_not_be_an_address_are_refused() {
        let read = |t: &str| Place::from_config(t);
        let good = "[storage]\ntype = \"s3\"\nendpoint = \"s3.example.com/\"\nregion = \"auto\"\nbucket = \"b-1\"\n";
        assert_eq!(read(good).unwrap().unwrap().endpoint, "https://s3.example.com");
        assert_eq!(read("[tui]\nx = 1\n"), Ok(None));
        for (from, to) in [
            ("type = \"s3\"", "type = \"ftp\""),
            ("s3.example.com/", "s3.example.com/x\\\"\\noutput = \\\"y"),
            ("s3.example.com/", "file://etc"),
            ("\"auto\"", "\"\""),
            ("b-1", "b/../c"),
        ] {
            assert!(read(&good.replace(from, to)).is_err(), "{to}");
        }
        // The parser would quote the line, and with it the bucket.
        assert!(!read("[storage]\nbucket = my-secret-bucket\n").unwrap_err().contains("my-secret"));
    }

    #[test]
    fn only_the_storage_lines_of_the_file_change() {
        let p = place();
        let before = "# mine\ncommands = [\"x\"]\n\n[storage] # cloud\n# keep me\nregion = \"old\"\nmin_size_mb = 5\n\n[tui]\nregion = \"not this\"\n";
        let after = written_into(before, &p);
        assert_eq!(
            after,
            "# mine\ncommands = [\"x\"]\n\n[storage] # cloud\ntype = \"s3\"\nendpoint = \"https://s3.amazonaws.com\"\nbucket = \"examplebucket\"\n# keep me\nregion = \"us-east-1\"\nmin_size_mb = 5\n\n[tui]\nregion = \"not this\"\n"
        );
        assert_eq!(written_into(&after, &p), after);
        for start in ["", "[tui]\na = 1\n"] {
            let made = written_into(start, &p);
            assert_eq!(Place::from_config(&made).unwrap().unwrap(), p, "{made}");
            assert_eq!(written_into(&made, &p), made);
        }
    }

    #[test]
    fn a_refusal_gives_the_reason_and_nothing_that_names_the_account() {
        let body = "<Error><Code>AccessDenied</Code><Message>no</Message><Resource>files-1250000000</Resource></Error>";
        assert_eq!(refusal("403", body), "the storage refused it (403, AccessDenied): the key may not do this in this bucket");
        assert_eq!(refusal("500", "<Code>a b</Code>"), "the storage refused it (500, no reason given)");
    }

    #[test]
    fn the_test_picture_says_its_own_size() {
        let p = picture(100_000).unwrap();
        assert_eq!(&p[..2], b"BM");
        let at = |i: usize| u32::from_le_bytes(p[i..i + 4].try_into().unwrap()) as usize;
        assert_eq!(at(2), p.len());
        assert_eq!(at(18) * at(22) * 3 + 54, p.len());
    }
}
