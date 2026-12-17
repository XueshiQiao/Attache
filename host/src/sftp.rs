//! `attache-host sftp`: an SFTP server (version 3, the one OpenSSH speaks)
//! on stdin and stdout, for files between the phone and this host.
//!
//! Why our own and not sshd's subsystem (docs/phone-connection.md, "Files
//! on B"): a host whose sshd has SFTP switched off, or no `sftp-server`, or
//! one in an odd place, still works, and a failure is ours to read. The
//! phone runs this as a command on its second connection and talks to it
//! with its SSH library's SFTP client; OpenSSH's `sftp -D` talks to it too,
//! which is how the tests check it.
//!
//! ```text
//! a packet: u32 length · u8 type · u32 request id (none in INIT) · fields
//! requests are answered in the order they come; several may be in flight
//! (the client matches answers by id), which is what makes it fast
//! paths are this process's: relative ones from its folder (HOME under sshd)
//! ```
//!
//! What it answers: OPEN CLOSE READ WRITE LSTAT FSTAT SETSTAT FSETSTAT
//! OPENDIR READDIR REMOVE MKDIR RMDIR REALPATH STAT RENAME READLINK SYMLINK,
//! and the extensions posix-rename@openssh.com and fsync@openssh.com.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, BufReader, BufWriter, ErrorKind, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

const VERSION: u32 = 3;

const FXP_INIT: u8 = 1;
const FXP_VERSION: u8 = 2;
const FXP_OPEN: u8 = 3;
const FXP_CLOSE: u8 = 4;
const FXP_READ: u8 = 5;
const FXP_WRITE: u8 = 6;
const FXP_LSTAT: u8 = 7;
const FXP_FSTAT: u8 = 8;
const FXP_SETSTAT: u8 = 9;
const FXP_FSETSTAT: u8 = 10;
const FXP_OPENDIR: u8 = 11;
const FXP_READDIR: u8 = 12;
const FXP_REMOVE: u8 = 13;
const FXP_MKDIR: u8 = 14;
const FXP_RMDIR: u8 = 15;
const FXP_REALPATH: u8 = 16;
const FXP_STAT: u8 = 17;
const FXP_RENAME: u8 = 18;
const FXP_READLINK: u8 = 19;
const FXP_SYMLINK: u8 = 20;
const FXP_STATUS: u8 = 101;
const FXP_HANDLE: u8 = 102;
const FXP_DATA: u8 = 103;
const FXP_NAME: u8 = 104;
const FXP_ATTRS: u8 = 105;
const FXP_EXTENDED: u8 = 200;

const FX_OK: u32 = 0;
const FX_EOF: u32 = 1;
const FX_NO_SUCH_FILE: u32 = 2;
const FX_PERMISSION_DENIED: u32 = 3;
const FX_FAILURE: u32 = 4;
const FX_BAD_MESSAGE: u32 = 5;
const FX_OP_UNSUPPORTED: u32 = 8;

const ATTR_SIZE: u32 = 0x1;
const ATTR_UIDGID: u32 = 0x2;
const ATTR_PERMISSIONS: u32 = 0x4;
const ATTR_ACMODTIME: u32 = 0x8;
const ATTR_EXTENDED: u32 = 0x8000_0000;

const OPEN_READ: u32 = 0x1;
const OPEN_WRITE: u32 = 0x2;
const OPEN_APPEND: u32 = 0x4;
const OPEN_CREAT: u32 = 0x8;
const OPEN_TRUNC: u32 = 0x10;
const OPEN_EXCL: u32 = 0x20;

/// The largest packet taken from a client: a write of 256 KB and its
/// header. OpenSSH sends 32 KB; a client sending more is told no.
pub const MAX_PACKET: usize = 256 * 1024 + 1024;
/// The most a READ answers with at once.
pub const MAX_READ: u32 = 256 * 1024;
/// Open handles at once; more is a client leaking them.
const MAX_HANDLES: usize = 256;
/// Directory entries in one READDIR answer.
const DIR_BATCH: usize = 100;

pub fn run(args: &[String]) -> i32 {
    if !args.is_empty() {
        eprintln!("Usage: attache-host sftp   (an SFTP server on stdin and stdout)");
        return 2;
    }
    match serve(io::stdin().lock(), io::stdout().lock()) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("attache-host sftp: {e}");
            1
        }
    }
}

/// Answers packets from `input` on `output` until `input` ends. A packet
/// that cannot be read at all (a length over [`MAX_PACKET`], a stream cut
/// inside one) ends it with an error: nothing after it can be trusted.
pub fn serve(input: impl Read, output: impl Write) -> io::Result<()> {
    let mut input = BufReader::with_capacity(MAX_PACKET, input);
    let mut output = BufWriter::with_capacity(256 * 1024, output);
    let mut server = Server::default();
    loop {
        let mut len = [0u8; 4];
        match input.read_exact(&mut len) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => return output.flush(),
            Err(e) => return Err(e),
        }
        let n = u32::from_be_bytes(len) as usize;
        if n == 0 || n > MAX_PACKET {
            return Err(io::Error::new(ErrorKind::InvalidData, format!("a packet of {n} bytes")));
        }
        let mut body = vec![0u8; n];
        input.read_exact(&mut body)?;
        if let Some(reply) = server.handle(&body) {
            output.write_all(&(reply.len() as u32).to_be_bytes())?;
            output.write_all(&reply)?;
        }
        // Written out once no other request is waiting: requests sent
        // together are answered together.
        if input.buffer().is_empty() {
            output.flush()?;
        }
    }
}

enum Handle {
    File { file: File, path: PathBuf },
    Dir { entries: Vec<(OsString, Option<Metadata>)>, next: usize },
}

#[derive(Default)]
struct Server {
    handles: HashMap<u32, Handle>,
    next_handle: u32,
}

/// Reads the fields of a packet, in order.
struct Fields<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Fields<'a> {
    fn new(b: &'a [u8]) -> Self {
        Fields { b, at: 0 }
    }
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.b.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(s)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|s| s[0])
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4).map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn u64(&mut self) -> Option<u64> {
        self.take(8).map(|s| u64::from_be_bytes(s.try_into().unwrap()))
    }
    fn string(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    fn path(&mut self) -> Option<PathBuf> {
        self.string().map(|s| PathBuf::from(OsStr::from_bytes(s)))
    }
    fn attrs(&mut self) -> Option<Attrs> {
        let flags = self.u32()?;
        let mut a = Attrs::default();
        if flags & ATTR_SIZE != 0 {
            a.size = Some(self.u64()?);
        }
        if flags & ATTR_UIDGID != 0 {
            a.uid_gid = Some((self.u32()?, self.u32()?));
        }
        if flags & ATTR_PERMISSIONS != 0 {
            a.permissions = Some(self.u32()?);
        }
        if flags & ATTR_ACMODTIME != 0 {
            a.times = Some((self.u32()?, self.u32()?));
        }
        if flags & ATTR_EXTENDED != 0 {
            for _ in 0..self.u32()? {
                self.string()?;
                self.string()?;
            }
        }
        Some(a)
    }
}

#[derive(Default, Debug, PartialEq)]
struct Attrs {
    size: Option<u64>,
    uid_gid: Option<(u32, u32)>,
    permissions: Option<u32>,
    times: Option<(u32, u32)>,
}

impl Attrs {
    fn of(m: &Metadata) -> Attrs {
        Attrs {
            size: Some(m.len()),
            uid_gid: Some((m.uid(), m.gid())),
            permissions: Some(m.mode()),
            times: Some((m.atime().max(0) as u32, m.mtime().max(0) as u32)),
        }
    }

    fn put(&self, out: &mut Vec<u8>) {
        let mut flags = 0;
        if self.size.is_some() {
            flags |= ATTR_SIZE;
        }
        if self.uid_gid.is_some() {
            flags |= ATTR_UIDGID;
        }
        if self.permissions.is_some() {
            flags |= ATTR_PERMISSIONS;
        }
        if self.times.is_some() {
            flags |= ATTR_ACMODTIME;
        }
        put_u32(out, flags);
        if let Some(s) = self.size {
            out.extend(s.to_be_bytes());
        }
        if let Some((u, g)) = self.uid_gid {
            put_u32(out, u);
            put_u32(out, g);
        }
        if let Some(p) = self.permissions {
            put_u32(out, p);
        }
        if let Some((a, m)) = self.times {
            put_u32(out, a);
            put_u32(out, m);
        }
    }
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend(v.to_be_bytes());
}

fn put_string(out: &mut Vec<u8>, s: &[u8]) {
    put_u32(out, s.len() as u32);
    out.extend(s);
}

fn start(kind: u8, id: u32) -> Vec<u8> {
    let mut out = vec![kind];
    put_u32(&mut out, id);
    out
}

fn status(id: u32, code: u32, msg: &str) -> Vec<u8> {
    let mut out = start(FXP_STATUS, id);
    put_u32(&mut out, code);
    put_string(&mut out, msg.as_bytes());
    put_string(&mut out, b"en");
    out
}

fn ok(id: u32) -> Vec<u8> {
    status(id, FX_OK, "")
}

fn error(id: u32, e: &io::Error) -> Vec<u8> {
    let code = match e.kind() {
        ErrorKind::NotFound => FX_NO_SUCH_FILE,
        ErrorKind::PermissionDenied => FX_PERMISSION_DENIED,
        _ => FX_FAILURE,
    };
    status(id, code, &e.to_string())
}

fn attrs_reply(id: u32, m: &Metadata) -> Vec<u8> {
    let mut out = start(FXP_ATTRS, id);
    Attrs::of(m).put(&mut out);
    out
}

fn name_reply(id: u32, names: &[(Vec<u8>, Vec<u8>, Attrs)]) -> Vec<u8> {
    let mut out = start(FXP_NAME, id);
    put_u32(&mut out, names.len() as u32);
    for (name, long, attrs) in names {
        put_string(&mut out, name);
        put_string(&mut out, long);
        attrs.put(&mut out);
    }
    out
}

impl Server {
    /// The answer to one packet; None for one that wants none.
    fn handle(&mut self, body: &[u8]) -> Option<Vec<u8>> {
        let mut f = Fields::new(body);
        let kind = f.u8()?;
        if kind == FXP_INIT {
            let mut out = vec![FXP_VERSION];
            put_u32(&mut out, VERSION);
            for (name, data) in [("posix-rename@openssh.com", "1"), ("fsync@openssh.com", "1")] {
                put_string(&mut out, name.as_bytes());
                put_string(&mut out, data.as_bytes());
            }
            return Some(out);
        }
        let id = f.u32()?;
        Some(self.request(kind, id, &mut f).unwrap_or_else(|| status(id, FX_BAD_MESSAGE, "a field is missing")))
    }

    fn request(&mut self, kind: u8, id: u32, f: &mut Fields) -> Option<Vec<u8>> {
        Some(match kind {
            FXP_OPEN => {
                let path = f.path()?;
                let pflags = f.u32()?;
                let attrs = f.attrs()?;
                self.open(id, path, pflags, &attrs)
            }
            FXP_CLOSE => match self.handles.remove(&handle_id(f)?) {
                Some(_) => ok(id),
                None => status(id, FX_FAILURE, "no such handle"),
            },
            FXP_READ => {
                let h = handle_id(f)?;
                let offset = f.u64()?;
                let len = f.u32()?.min(MAX_READ);
                self.read(id, h, offset, len)
            }
            FXP_WRITE => {
                let h = handle_id(f)?;
                let offset = f.u64()?;
                let data = f.string()?;
                match self.handles.get(&h) {
                    Some(Handle::File { file, .. }) => match file.write_all_at(data, offset) {
                        Ok(()) => ok(id),
                        Err(e) => error(id, &e),
                    },
                    _ => status(id, FX_FAILURE, "no such file handle"),
                }
            }
            FXP_LSTAT => match fs::symlink_metadata(f.path()?) {
                Ok(m) => attrs_reply(id, &m),
                Err(e) => error(id, &e),
            },
            FXP_STAT => match fs::metadata(f.path()?) {
                Ok(m) => attrs_reply(id, &m),
                Err(e) => error(id, &e),
            },
            FXP_FSTAT => match self.handles.get(&handle_id(f)?) {
                Some(Handle::File { file, .. }) => match file.metadata() {
                    Ok(m) => attrs_reply(id, &m),
                    Err(e) => error(id, &e),
                },
                _ => status(id, FX_FAILURE, "no such file handle"),
            },
            FXP_SETSTAT => {
                let path = f.path()?;
                let attrs = f.attrs()?;
                result(id, set_attrs(&path, None, &attrs))
            }
            FXP_FSETSTAT => {
                let h = handle_id(f)?;
                let attrs = f.attrs()?;
                match self.handles.get(&h) {
                    Some(Handle::File { file, path }) => result(id, set_attrs(path, Some(file), &attrs)),
                    _ => status(id, FX_FAILURE, "no such file handle"),
                }
            }
            FXP_OPENDIR => self.opendir(id, f.path()?),
            FXP_READDIR => self.readdir(id, handle_id(f)?),
            FXP_REMOVE => result(id, fs::remove_file(f.path()?)),
            FXP_MKDIR => {
                let path = f.path()?;
                let attrs = f.attrs()?;
                result(id, mkdir(&path, attrs.permissions))
            }
            FXP_RMDIR => result(id, fs::remove_dir(f.path()?)),
            FXP_REALPATH => {
                let path = realpath(f.path()?);
                let bytes = path.into_os_string().into_vec();
                name_reply(id, &[(bytes.clone(), bytes, Attrs::default())])
            }
            FXP_RENAME => {
                let from = f.path()?;
                let to = f.path()?;
                // Version 3's rename does not replace: an existing target
                // is an error, as OpenSSH's server makes it.
                if fs::symlink_metadata(&to).is_ok() {
                    status(id, FX_FAILURE, "the target exists")
                } else {
                    result(id, fs::rename(from, to))
                }
            }
            FXP_READLINK => match fs::read_link(f.path()?) {
                Ok(target) => {
                    let bytes = target.into_os_string().into_vec();
                    name_reply(id, &[(bytes.clone(), bytes, Attrs::default())])
                }
                Err(e) => error(id, &e),
            },
            FXP_SYMLINK => {
                // OpenSSH sends the target first, then the link: the draft's
                // order, swapped, which every client now follows.
                let target = f.path()?;
                let link = f.path()?;
                result(id, std::os::unix::fs::symlink(target, link))
            }
            FXP_EXTENDED => {
                let name = f.string()?;
                match name {
                    b"posix-rename@openssh.com" => {
                        let from = f.path()?;
                        let to = f.path()?;
                        result(id, fs::rename(from, to))
                    }
                    b"fsync@openssh.com" => match self.handles.get(&handle_id(f)?) {
                        Some(Handle::File { file, .. }) => result(id, file.sync_all()),
                        _ => status(id, FX_FAILURE, "no such file handle"),
                    },
                    _ => status(id, FX_OP_UNSUPPORTED, "unsupported extension"),
                }
            }
            _ => status(id, FX_OP_UNSUPPORTED, "unsupported request"),
        })
    }

    fn add(&mut self, id: u32, h: Handle) -> Vec<u8> {
        if self.handles.len() >= MAX_HANDLES {
            return status(id, FX_FAILURE, "too many open handles");
        }
        let n = self.next_handle;
        self.next_handle = self.next_handle.wrapping_add(1);
        self.handles.insert(n, h);
        let mut out = start(FXP_HANDLE, id);
        put_string(&mut out, n.to_string().as_bytes());
        out
    }

    fn open(&mut self, id: u32, path: PathBuf, pflags: u32, attrs: &Attrs) -> Vec<u8> {
        let mut o = OpenOptions::new();
        o.read(pflags & OPEN_READ != 0)
            .write(pflags & (OPEN_WRITE | OPEN_APPEND) != 0)
            .append(pflags & OPEN_APPEND != 0)
            .truncate(pflags & OPEN_TRUNC != 0)
            .mode(attrs.permissions.map_or(0o644, |p| p & 0o7777));
        if pflags & OPEN_CREAT != 0 {
            if pflags & OPEN_EXCL != 0 {
                o.create_new(true);
            } else {
                o.create(true);
            }
        }
        match o.open(&path) {
            Ok(file) => self.add(id, Handle::File { file, path }),
            Err(e) => error(id, &e),
        }
    }

    fn read(&mut self, id: u32, h: u32, offset: u64, len: u32) -> Vec<u8> {
        let Some(Handle::File { file, .. }) = self.handles.get(&h) else {
            return status(id, FX_FAILURE, "no such file handle");
        };
        let mut buf = vec![0u8; len as usize];
        let mut got = 0;
        while got < buf.len() {
            match file.read_at(&mut buf[got..], offset + got as u64) {
                Ok(0) => break,
                Ok(n) => got += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return error(id, &e),
            }
        }
        if got == 0 && len > 0 {
            return status(id, FX_EOF, "end of file");
        }
        let mut out = start(FXP_DATA, id);
        put_string(&mut out, &buf[..got]);
        out
    }

    fn opendir(&mut self, id: u32, path: PathBuf) -> Vec<u8> {
        let rd = match fs::read_dir(&path) {
            Ok(rd) => rd,
            Err(e) => return error(id, &e),
        };
        let mut entries: Vec<(OsString, Option<Metadata>)> = vec![
            (".".into(), fs::symlink_metadata(&path).ok()),
            ("..".into(), fs::symlink_metadata(path.join("..")).ok()),
        ];
        for e in rd.flatten() {
            let meta = e.path().symlink_metadata().ok();
            entries.push((e.file_name(), meta));
        }
        self.add(id, Handle::Dir { entries, next: 0 })
    }

    fn readdir(&mut self, id: u32, h: u32) -> Vec<u8> {
        let Some(Handle::Dir { entries, next }) = self.handles.get_mut(&h) else {
            return status(id, FX_FAILURE, "no such directory handle");
        };
        if *next >= entries.len() {
            return status(id, FX_EOF, "end of directory");
        }
        let end = (*next + DIR_BATCH).min(entries.len());
        let names: Vec<(Vec<u8>, Vec<u8>, Attrs)> = entries[*next..end]
            .iter()
            .map(|(name, meta)| {
                let attrs = meta.as_ref().map(Attrs::of).unwrap_or_default();
                let long = long_name(name, meta.as_ref());
                (name.as_bytes().to_vec(), long.into_bytes(), attrs)
            })
            .collect();
        *next = end;
        name_reply(id, &names)
    }
}

/// The request's handle: the decimal number this server handed out.
fn handle_id(f: &mut Fields) -> Option<u32> {
    std::str::from_utf8(f.string()?).ok()?.parse().ok()
}

fn result(id: u32, r: io::Result<()>) -> Vec<u8> {
    match r {
        Ok(()) => ok(id),
        Err(e) => error(id, &e),
    }
}

fn mkdir(path: &Path, permissions: Option<u32>) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(permissions.map_or(0o755, |p| p & 0o7777)).create(path)
}

fn set_attrs(path: &Path, file: Option<&File>, a: &Attrs) -> io::Result<()> {
    if let Some(size) = a.size {
        match file {
            Some(f) => f.set_len(size)?,
            None => OpenOptions::new().write(true).open(path)?.set_len(size)?,
        }
    }
    if let Some(p) = a.permissions {
        fs::set_permissions(path, fs::Permissions::from_mode(p & 0o7777))?;
    }
    if let Some((uid, gid)) = a.uid_gid {
        std::os::unix::fs::chown(path, Some(uid), Some(gid))?;
    }
    if let Some((atime, mtime)) = a.times {
        let t = |s: u32| std::time::UNIX_EPOCH + std::time::Duration::from_secs(s.into());
        let times = fs::FileTimes::new().set_accessed(t(atime)).set_modified(t(mtime));
        match file {
            Some(f) => f.set_times(times)?,
            None => File::options().write(true).open(path).or_else(|_| File::open(path))?.set_times(times)?,
        }
    }
    Ok(())
}

/// An absolute path for `path`, without `.` and `..`: the longest part of
/// it that exists made real (links followed, as macOS's /var is
/// /private/var), the rest added as it was written.
fn realpath(path: PathBuf) -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    let joined = if path.as_os_str().is_empty() { cwd } else if path.is_absolute() { path } else { cwd.join(path) };
    let mut tidy = PathBuf::from("/");
    for c in joined.components() {
        match c {
            Component::ParentDir => {
                tidy.pop();
            }
            Component::Normal(n) => tidy.push(n),
            _ => {}
        }
    }
    let mut head = tidy.clone();
    let mut tail = Vec::new();
    loop {
        if let Ok(real) = fs::canonicalize(&head) {
            return tail.iter().rev().fold(real, |p, n: &OsString| p.join(n));
        }
        match head.file_name() {
            Some(n) => tail.push(n.to_os_string()),
            None => return tidy,
        }
        head.pop();
    }
}

/// What `ls -l` would print for an entry, which is what a version 3
/// client shows for a listing.
fn long_name(name: &OsStr, meta: Option<&Metadata>) -> String {
    let name = name.to_string_lossy();
    let Some(m) = meta else { return format!("?????????? ? ? ? ? ? {name}") };
    let mode = m.mode();
    let kind = match mode & 0o170000 {
        0o040000 => 'd',
        0o120000 => 'l',
        0o020000 => 'c',
        0o060000 => 'b',
        0o010000 => 'p',
        0o140000 => 's',
        _ => '-',
    };
    let mut perms = String::with_capacity(10);
    perms.push(kind);
    for shift in [6, 3, 0] {
        let bits = (mode >> shift) & 7;
        perms.push(if bits & 4 != 0 { 'r' } else { '-' });
        perms.push(if bits & 2 != 0 { 'w' } else { '-' });
        perms.push(if bits & 1 != 0 { 'x' } else { '-' });
    }
    format!("{perms} {:>4} {:<8} {:<8} {:>10} {} {name}", m.nlink(), m.uid(), m.gid(), m.len(), month_day_time(m.mtime()))
}

fn month_day_time(secs: i64) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let t = secs as libc::time_t;
    // SAFETY: localtime_r fills the tm given; an all-zero tm is valid.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return "Jan  1 00:00".into();
    }
    format!("{} {:>2} {:02}:{:02}", MONTHS[tm.tm_mon.clamp(0, 11) as usize], tm.tm_mday, tm.tm_hour, tm.tm_min)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A client: packets in, answers out, through serve().
    struct Client {
        sent: Vec<u8>,
        next: u32,
    }

    impl Client {
        fn new() -> Self {
            let mut c = Client { sent: Vec::new(), next: 1 };
            c.packet(&[FXP_INIT, 0, 0, 0, 3]);
            c
        }
        fn packet(&mut self, body: &[u8]) {
            self.sent.extend((body.len() as u32).to_be_bytes());
            self.sent.extend(body);
        }
        fn request(&mut self, kind: u8, fields: &[u8]) -> u32 {
            let id = self.next;
            self.next += 1;
            let mut body = vec![kind];
            body.extend(id.to_be_bytes());
            body.extend(fields);
            self.packet(&body);
            id
        }
        fn answers(&self) -> Vec<Vec<u8>> {
            let mut out = Vec::new();
            serve(&self.sent[..], &mut out).unwrap();
            let mut at = 0;
            let mut all = Vec::new();
            while at < out.len() {
                let n = u32::from_be_bytes(out[at..at + 4].try_into().unwrap()) as usize;
                all.push(out[at + 4..at + 4 + n].to_vec());
                at += 4 + n;
            }
            all
        }
    }

    fn s(v: &[u8]) -> Vec<u8> {
        let mut out = (v.len() as u32).to_be_bytes().to_vec();
        out.extend(v);
        out
    }

    fn cat(parts: &[&[u8]]) -> Vec<u8> {
        parts.concat()
    }

    fn code(answer: &[u8]) -> u32 {
        assert_eq!(answer[0], FXP_STATUS, "{answer:?}");
        u32::from_be_bytes(answer[5..9].try_into().unwrap())
    }

    #[test]
    fn init_is_answered_with_version_3_and_the_extensions() {
        let a = Client::new().answers();
        assert_eq!(a[0][0], FXP_VERSION);
        assert_eq!(&a[0][1..5], &3u32.to_be_bytes());
        let text = String::from_utf8_lossy(&a[0]);
        assert!(text.contains("posix-rename@openssh.com") && text.contains("fsync@openssh.com"), "{text}");
    }

    #[test]
    fn a_file_written_by_offset_reads_back_and_ends_with_eof() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        let mut c = Client::new();
        let flags = (OPEN_WRITE | OPEN_CREAT | OPEN_TRUNC).to_be_bytes();
        c.request(FXP_OPEN, &cat(&[&s(p.as_os_str().as_bytes()), &flags, &0u32.to_be_bytes()]));
        // Handles are handed out from 0.
        c.request(FXP_WRITE, &cat(&[&s(b"0"), &6u64.to_be_bytes(), &s(b"world")]));
        c.request(FXP_WRITE, &cat(&[&s(b"0"), &0u64.to_be_bytes(), &s(b"hello ")]));
        c.request(FXP_CLOSE, &s(b"0"));
        c.request(FXP_OPEN, &cat(&[&s(p.as_os_str().as_bytes()), &OPEN_READ.to_be_bytes(), &0u32.to_be_bytes()]));
        c.request(FXP_READ, &cat(&[&s(b"1"), &0u64.to_be_bytes(), &100u32.to_be_bytes()]));
        c.request(FXP_READ, &cat(&[&s(b"1"), &11u64.to_be_bytes(), &100u32.to_be_bytes()]));
        c.request(FXP_FSTAT, &s(b"1"));
        let a = c.answers();
        assert_eq!(a[1][0], FXP_HANDLE);
        assert_eq!((code(&a[2]), code(&a[3]), code(&a[4])), (FX_OK, FX_OK, FX_OK));
        assert_eq!(a[6][0], FXP_DATA);
        assert_eq!(&a[6][9..], b"hello world");
        assert_eq!(code(&a[7]), FX_EOF);
        assert_eq!(a[8][0], FXP_ATTRS);
        assert_eq!(&a[8][9..17], &11u64.to_be_bytes(), "the size");
        assert_eq!(fs::read(&p).unwrap(), b"hello world");
    }

    #[test]
    fn errors_say_which_kind() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope");
        let mut c = Client::new();
        c.request(FXP_STAT, &s(missing.as_os_str().as_bytes()));
        c.request(FXP_OPEN, &cat(&[&s(missing.as_os_str().as_bytes()), &OPEN_READ.to_be_bytes(), &0u32.to_be_bytes()]));
        c.request(FXP_READ, &cat(&[&s(b"7"), &0u64.to_be_bytes(), &1u32.to_be_bytes()]));
        c.request(FXP_CLOSE, &s(b"7"));
        c.request(99, &[]);
        c.request(FXP_EXTENDED, &s(b"statvfs@openssh.com"));
        c.request(FXP_OPEN, &s(b"cut short"));
        let a = c.answers();
        assert_eq!(code(&a[1]), FX_NO_SUCH_FILE);
        assert_eq!(code(&a[2]), FX_NO_SUCH_FILE);
        assert_eq!(code(&a[3]), FX_FAILURE);
        assert_eq!(code(&a[4]), FX_FAILURE);
        assert_eq!(code(&a[5]), FX_OP_UNSUPPORTED);
        assert_eq!(code(&a[6]), FX_OP_UNSUPPORTED);
        assert_eq!(code(&a[7]), FX_BAD_MESSAGE);
    }

    #[test]
    fn a_packet_too_long_or_cut_short_ends_the_server() {
        let mut out = Vec::new();
        let long = ((MAX_PACKET + 1) as u32).to_be_bytes();
        assert!(serve(&long[..], &mut out).is_err());
        assert!(serve(&[0u8, 0, 0, 9, 1][..], &mut out).is_err());
        // An end between packets is the end, not an error.
        assert!(serve(&[][..], &mut out).is_ok());
    }

    #[test]
    fn rename_keeps_an_existing_target_and_posix_rename_replaces_it() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        let mut c = Client::new();
        c.request(FXP_RENAME, &cat(&[&s(a.as_os_str().as_bytes()), &s(b.as_os_str().as_bytes())]));
        c.request(FXP_EXTENDED, &cat(&[&s(b"posix-rename@openssh.com"), &s(a.as_os_str().as_bytes()), &s(b.as_os_str().as_bytes())]));
        let ans = c.answers();
        assert_eq!(code(&ans[1]), FX_FAILURE);
        assert_eq!(code(&ans[2]), FX_OK);
        assert_eq!(fs::read_to_string(&b).unwrap(), "a");
        assert!(!a.exists());
    }

    #[test]
    fn realpath_resolves_what_exists_and_tidies_what_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let real = fs::canonicalize(dir.path()).unwrap();
        assert_eq!(realpath(dir.path().join(".")), real);
        fs::create_dir(dir.path().join("x")).unwrap();
        assert_eq!(realpath(dir.path().join("x/../.")), real);
        assert_eq!(realpath(dir.path().join("nope/../other/./f")), real.join("other/f"));
        assert!(realpath(PathBuf::new()).is_absolute());
    }

    #[test]
    fn a_listing_comes_in_batches_and_ends() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..150 {
            fs::write(dir.path().join(format!("f{i}")), "x").unwrap();
        }
        let mut c = Client::new();
        c.request(FXP_OPENDIR, &s(dir.path().as_os_str().as_bytes()));
        for _ in 0..3 {
            c.request(FXP_READDIR, &s(b"0"));
        }
        let a = c.answers();
        let count = |x: &[u8]| u32::from_be_bytes(x[5..9].try_into().unwrap());
        assert_eq!((a[2][0], count(&a[2])), (FXP_NAME, 100));
        assert_eq!((a[3][0], count(&a[3])), (FXP_NAME, 52), "150 files, . and ..");
        assert_eq!(code(&a[4]), FX_EOF);
    }

    #[test]
    fn a_long_name_reads_like_ls() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        fs::write(&p, "abc").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o640)).unwrap();
        let line = long_name(OsStr::new("f"), Some(&fs::metadata(&p).unwrap()));
        assert!(line.starts_with("-rw-r-----    1 "), "{line}");
        assert!(line.ends_with(" f") && line.contains("         3 "), "{line}");
        assert!(long_name(OsStr::new("g"), None).ends_with(" g"));
    }

    #[test]
    fn setstat_changes_size_mode_and_times() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        fs::write(&p, "abcdef").unwrap();
        let a = Attrs { size: Some(3), permissions: Some(0o600), times: Some((1_000_000_000, 1_000_000_000)), uid_gid: None };
        set_attrs(&p, None, &a).unwrap();
        let m = fs::metadata(&p).unwrap();
        assert_eq!((m.len(), m.mode() & 0o777, m.mtime()), (3, 0o600, 1_000_000_000));
    }
}
