//! A file between the phone and this machine through the person's storage:
//! the phone runs these over its link to the daemon and moves the bytes over
//! plain HTTPS.
//!
//! ```text
//! to the phone    give --path   encrypts and uploads, answers with a link
//!                 done <id>     the phone has it (or gave up): removed
//! from the phone  take --name --size   answers with a link to upload to
//!                 fetch <id>    downloads, decrypts into /tmp, removes
//! ```
//!
//! Every refusal is `{"via":"ssh","why"}` or `{"failed"}` and exit 0: the
//! phone then sends the file over SSH as it always has.
//!
//! What the storage holds is encrypted with a key of the file's own, which
//! travels only over SSH: AES-256-GCM in pieces of [`CHUNK`], each with its
//! number and whether it is the last in its nonce, so a piece moved, dropped
//! or cut off does not decrypt.

use super::{hex, judge, make_folder, now, random, Place, Store, FILES, LINK_SECS};
use crate::{config, input, mermaid, paths};
use aes_gcm::aead::{AeadInOut, KeyInit};
use aes_gcm::Aes256Gcm;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufReader, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const CHUNK: usize = 1 << 20;
const TAG: u64 = 16;
/// What S3 takes in one request.
const MOST: u64 = 5_000_000_000;
/// A transfer older than this was given up without a word. Longer than its
/// link works, so nothing is removed that could still be fetched.
const STALE_SECS: u64 = LINK_SECS + 3600;

/// One file on its way, kept so its object can be removed whatever happens
/// to the phone. The key is here only for a file coming from the phone.
#[derive(Serialize, Deserialize)]
struct Moving {
    at: u64,
    #[serde(default)]
    name: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    key: String,
}

fn moving_folder() -> PathBuf {
    super::folder().join("moving")
}

fn record(id: &str) -> PathBuf {
    moving_folder().join(format!("{id}.json"))
}

/// An id is this program's own 32 hex digits; it becomes a file's name here
/// and in the bucket.
fn checked_id(id: &str) -> Result<&str, String> {
    if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(id)
    } else {
        Err("not a transfer's id".into())
    }
}

fn object(id: &str) -> String {
    format!("{FILES}/{id}")
}

fn private_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut f| f.write_all(bytes))
        .map_err(|e| format!("cannot write in the storage folder: {e}"))
}

fn keep(id: &str, moving: &Moving) -> Result<(), String> {
    make_folder()?;
    fs::create_dir_all(moving_folder()).map_err(|e| e.to_string())?;
    private_file(&record(id), &serde_json::to_vec(moving).map_err(|e| e.to_string())?)
}

struct Seal(Aes256Gcm);

impl Seal {
    fn new(key: &[u8]) -> Result<Seal, String> {
        Aes256Gcm::new_from_slice(key).map(Seal).map_err(|_| "not a file's key".into())
    }

    fn nonce(index: u32, last: bool) -> [u8; 12] {
        let mut n = [0; 12];
        n[0] = last as u8;
        n[8..].copy_from_slice(&index.to_be_bytes());
        n
    }

    fn close(&self, index: u32, last: bool, piece: &mut Vec<u8>) -> Result<(), String> {
        self.0.encrypt_in_place(&Self::nonce(index, last).into(), b"", piece).map_err(|_| "could not encrypt".into())
    }

    fn open(&self, index: u32, last: bool, piece: &mut Vec<u8>) -> Result<(), String> {
        self.0
            .decrypt_in_place(&Self::nonce(index, last).into(), b"", piece)
            .map_err(|_| "what arrived is not what was sent".into())
    }
}

fn pieces(size: u64) -> u64 {
    size.div_ceil(CHUNK as u64).max(1)
}

fn sealed_size(size: u64) -> u64 {
    size + pieces(size) * TAG
}

/// Hands each piece of `size` bytes of `from`, encrypted, to `out`.
fn seal_all(seal: &Seal, mut from: impl Read, size: u64, mut out: impl FnMut(&[u8], u64) -> Result<(), String>) -> Result<(), String> {
    let count = pieces(size);
    let mut done = 0;
    for i in 0..count {
        let mut piece = vec![0; (size - done).min(CHUNK as u64) as usize];
        from.read_exact(&mut piece).map_err(|e| format!("the file changed or cannot be read: {e}"))?;
        done += piece.len() as u64;
        seal.close(i as u32, i + 1 == count, &mut piece)?;
        out(&piece, done)?;
    }
    Ok(())
}

/// The reverse, `size` being that of the file itself.
fn open_all(seal: &Seal, mut from: impl Read, size: u64, mut to: impl Write) -> Result<(), String> {
    let count = pieces(size);
    let mut done = 0;
    for i in 0..count {
        let plain = (size - done).min(CHUNK as u64);
        let mut piece = vec![0; (plain + TAG) as usize];
        from.read_exact(&mut piece).map_err(|_| "it arrived cut short".to_string())?;
        seal.open(i as u32, i + 1 == count, &mut piece)?;
        to.write_all(&piece).map_err(|e| format!("cannot write the file: {e}"))?;
        done += plain;
    }
    match from.read(&mut [0]) {
        Ok(0) => Ok(()),
        _ => Err("more arrived than was sent".into()),
    }
}

fn say(line: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

/// The storage, when a file of `size` bytes is to go through it.
fn wanted(size: u64) -> Result<Store, &'static str> {
    let place = match Place::from_config(&config::read().map_err(|_| "settings")?) {
        Ok(Some(p)) if p.enabled != Some(false) => p,
        Ok(_) => return Err("off"),
        Err(_) => return Err("settings"),
    };
    if size < place.min_size_mb.unwrap_or(5) * 1_000_000 {
        return Err("small");
    }
    if sealed_size(size) > MOST {
        return Err("too big");
    }
    let keys = super::read_keys().ok_or("off")?;
    Ok(Store { place, keys })
}

pub fn give(path: &str) -> Result<(), String> {
    let text = input::decode(path).and_then(|b| String::from_utf8(b).ok()).ok_or("--path is not base64 text")?;
    let path = paths::home().join(text.strip_prefix("~/").unwrap_or(&text));
    // A file that is not there is SSH's to report, as it does now.
    let Some((file, size)) = fs::File::open(&path).ok().and_then(|f| {
        let m = f.metadata().ok()?;
        m.is_file().then_some((f, m.len()))
    }) else {
        say(json!({ "via": "ssh", "why": "no file" }));
        return Ok(());
    };
    let store = match wanted(size) {
        Ok(s) => s,
        Err(why) => {
            say(json!({ "via": "ssh", "why": why }));
            return Ok(());
        }
    };
    say(json!({ "via": "storage", "size": size }));
    let id = hex(&random(16)?);
    let key = random(32)?;
    let sent = keep(&id, &Moving { at: now(), name: String::new(), size, key: String::new() })
        .and_then(|()| store.put_sealed(&object(&id), file, size, &Seal::new(&key)?));
    match sent {
        Ok(()) => say(json!({ "ready": {
            "id": id,
            "url": store.place.link(&store.keys, "GET", &object(&id), LINK_SECS, now()),
            "key": mermaid::base64(&key),
            "size": size,
            "chunk": CHUNK,
        }})),
        Err(why) => {
            remove(&store, &id);
            say(json!({ "failed": why }));
        }
    }
    Ok(())
}

pub fn done(id: &str) -> Result<(), String> {
    let store = Store::open()?;
    remove(&store, checked_id(id)?);
    sweep(&store);
    say(json!({ "done": !record(id).exists() }));
    Ok(())
}

pub fn take(name: &str, size: &str) -> Result<(), String> {
    let name = input::decode(name).and_then(|b| String::from_utf8(b).ok()).ok_or("--name is not base64 text")?;
    let size: u64 = size.parse().map_err(|_| "--size is not a number")?;
    // It becomes part of a file's name in /tmp.
    if name.is_empty() || name.len() > 200 || name.contains('/') || name.chars().any(char::is_control) {
        return Err("--name is not a file's name".into());
    }
    let store = match wanted(size) {
        Ok(s) => s,
        Err(why) => {
            say(json!({ "via": "ssh", "why": why }));
            return Ok(());
        }
    };
    let id = hex(&random(16)?);
    let key = mermaid::base64(&random(32)?);
    keep(&id, &Moving { at: now(), name, size, key: key.clone() })?;
    say(json!({
        "via": "storage",
        "id": id,
        "url": store.place.link(&store.keys, "PUT", &object(&id), LINK_SECS, now()),
        "key": key,
        "chunk": CHUNK,
    }));
    Ok(())
}

pub fn fetch(id: &str) -> Result<(), String> {
    let id = checked_id(id)?;
    let store = Store::open()?;
    let moving: Moving = fs::read(record(id)).ok().and_then(|b| serde_json::from_slice(&b).ok()).ok_or("no such transfer")?;
    let sealed = super::folder().join(format!(".got.{id}"));
    let result = (|| {
        let seal = Seal::new(&input::decode(&moving.key).unwrap_or_default())?;
        store.get(&object(id), &sealed)?;
        let ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        let path = PathBuf::from(format!("/tmp/attache-{ms}-{}-{}", &id[..4], moving.name));
        let to = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path).map_err(|e| format!("cannot make the file: {e}"))?;
        let from = fs::File::open(&sealed).map_err(|e| e.to_string())?;
        open_all(&seal, BufReader::with_capacity(CHUNK, from), moving.size, to).inspect_err(|_| {
            let _ = fs::remove_file(&path);
        })?;
        Ok::<_, String>(path)
    })();
    let _ = fs::remove_file(&sealed);
    remove(&store, id);
    sweep(&store);
    match result {
        Ok(path) => say(json!({ "path": path, "bytes": moving.size })),
        Err(why) => say(json!({ "failed": why })),
    }
    Ok(())
}

/// Takes the object out of the bucket, and forgets it only when that worked.
fn remove(store: &Store, id: &str) {
    if store.delete(&object(id)).is_ok() {
        let _ = fs::remove_file(record(id));
    }
}

/// Removes what earlier transfers left when the phone went away mid-way.
/// After a transfer, never before one, so it delays nobody.
fn sweep(store: &Store) {
    let Ok(entries) = fs::read_dir(moving_folder()) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_suffix(".json").and_then(|i| checked_id(i).ok()) else { continue };
        let at = fs::read(entry.path()).ok().and_then(|b| serde_json::from_slice::<Moving>(&b).ok()).map_or(0, |m| m.at);
        if now().saturating_sub(at) > STALE_SECS {
            remove(store, id);
        }
    }
}

impl Store {
    /// Encrypts `size` bytes of `file` into an upload, saying `{"sent"}` as
    /// they go. curl reads them from its stdin, so nothing decrypted or
    /// encrypted is written to disk; the link is then in a private file
    /// instead, for as long as the upload runs.
    fn put_sealed(&self, key: &str, file: fs::File, size: u64, seal: &Seal) -> Result<(), String> {
        make_folder()?;
        let id = std::process::id();
        let (link, answer) = (super::folder().join(format!(".link.{id}")), super::folder().join(format!(".answer.{id}")));
        let _ = fs::remove_file(&link);
        private_file(&link, format!("url = \"{}\"\n", self.place.link(&self.keys, "PUT", key, LINK_SECS, now())).as_bytes())?;
        let result = (|| {
            let mut child = super::curl_command()?
                .arg("-K")
                .arg(&link)
                .arg("-o")
                .arg(&answer)
                // The size said in advance and no "chunked": S3 takes an
                // upload of unknown length no other way than in parts.
                .args(["-H", "Content-Type: application/octet-stream", "-H", "Transfer-Encoding:"])
                .args(["-H", &format!("Content-Length: {}", sealed_size(size)), "-T", "-"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("cannot start curl: {e}"))?;
            let mut to = child.stdin.take().ok_or("curl has no input")?;
            let mut said = Instant::now();
            let mut cut = false;
            let fed = seal_all(seal, BufReader::with_capacity(CHUNK, file), size, |piece, done| {
                // curl gone: it has the reason, which is asked for below.
                to.write_all(piece).map_err(|_| {
                    cut = true;
                    String::new()
                })?;
                if said.elapsed() > Duration::from_millis(300) {
                    said = Instant::now();
                    say(json!({ "sent": done }));
                }
                Ok(())
            });
            drop(to);
            if fed.is_err() && !cut {
                let _ = child.kill();
                let _ = child.wait();
                return fed;
            }
            let out = child.wait_with_output().map_err(|e| format!("curl: {e}"))?;
            let said = fs::read(&answer).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
            judge(out.status, &out.stdout, &said)?;
            fed.map_err(|_| "the storage stopped taking the file".into())
        })();
        let _ = fs::remove_file(&link);
        let _ = fs::remove_file(&answer);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sealed(key: &[u8], data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        seal_all(&Seal::new(key).unwrap(), data, data.len() as u64, |p, _| {
            out.extend(p);
            Ok(())
        })
        .unwrap();
        assert_eq!(out.len() as u64, sealed_size(data.len() as u64));
        out
    }

    fn opened(key: &[u8], sealed: &[u8], size: usize) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        open_all(&Seal::new(key).unwrap(), sealed, size as u64, &mut out).map(|()| out)
    }

    #[test]
    fn what_is_sealed_opens_and_nothing_else_does() {
        let key = [7; 32];
        for size in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 2 * CHUNK, 2 * CHUNK + 5] {
            let data = random(size).unwrap();
            let s = sealed(&key, &data);
            assert_eq!(opened(&key, &s, size).unwrap(), data, "{size}");
            assert!(opened(&[8; 32], &s, size).is_err());
        }
        let data = random(2 * CHUNK).unwrap();
        let s = sealed(&key, &data);
        let piece = CHUNK + TAG as usize;
        // Cut after a whole piece and said to be that long: the piece was
        // not the last one.
        assert!(opened(&key, &s[..piece], CHUNK).is_err());
        let swapped = [&s[piece..], &s[..piece]].concat();
        assert!(opened(&key, &swapped, 2 * CHUNK).is_err());
        assert!(opened(&key, &[&s[..], b"x"].concat(), 2 * CHUNK).is_err());
        let mut touched = s.clone();
        touched[5] ^= 1;
        assert!(opened(&key, &touched, 2 * CHUNK).is_err());
    }

    /// The phone's own test holds these same bytes (`StorageSealTest`), so
    /// the two sides cannot drift apart unnoticed.
    #[test]
    fn the_bytes_the_phone_is_tested_with() {
        let key: Vec<u8> = (0..32).collect();
        assert_eq!(hex(&sealed(&key, b"attache")), VECTOR);
    }

    const VECTOR: &str = "8358f65ec7c7897b5b6299cca6bdfeae0bffc0ce0b07cd";

    #[test]
    fn an_id_is_only_ever_our_own() {
        assert!(checked_id(&"a1".repeat(16)).is_ok());
        for bad in ["", "../../x", &"a".repeat(31), &"g".repeat(32)] {
            assert!(checked_id(bad).is_err(), "{bad}");
        }
    }
}
