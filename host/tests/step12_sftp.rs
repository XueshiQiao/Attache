//! `attache-host sftp` driven by OpenSSH's own client, `sftp -D`, which
//! talks to a local server command directly instead of through ssh: what
//! the phone's SFTP client does over its exec channel, checked against
//! the client every other SFTP server is checked against.
//!
//! Each test has a folder of its own, the server's working folder; the
//! client runs a batch file there (`-b`), and a batch stops at the first
//! command that fails.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_attache-host");
const SFTP: &str = "/usr/bin/sftp";

fn sftp(dir: &Path, batch: &str) -> Output {
    fs::write(dir.join("batch"), batch).unwrap();
    Command::new(SFTP)
        .args(["-q", "-b", "batch", "-D", &format!("{BIN} sftp")])
        .current_dir(dir)
        .output()
        .unwrap()
}

fn have_sftp() -> bool {
    Path::new(SFTP).exists()
}

fn random(n: usize) -> Vec<u8> {
    let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

#[test]
fn files_go_up_and_come_back_byte_for_byte() {
    if !have_sftp() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let data = random(3 * 1024 * 1024 + 17);
    fs::write(dir.path().join("local.bin"), &data).unwrap();
    let out = sftp(dir.path(), "mkdir remote\nput local.bin remote/up.bin\nget remote/up.bin back.bin\nls -l remote\n");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(fs::read(dir.path().join("remote/up.bin")).unwrap(), data);
    assert_eq!(fs::read(dir.path().join("back.bin")).unwrap(), data);
    let listing = String::from_utf8_lossy(&out.stdout);
    assert!(listing.contains("up.bin") && listing.contains(&data.len().to_string()), "{listing}");
}

#[test]
fn a_transfer_cut_short_carries_on_where_it_stopped() {
    if !have_sftp() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let data = random(2 * 1024 * 1024 + 5);
    // Down: the whole file there, half of it here.
    fs::write(dir.path().join("there.bin"), &data).unwrap();
    fs::write(dir.path().join("here.bin"), &data[..1_000_000]).unwrap();
    // Up: the whole file here, a third of it there.
    fs::write(dir.path().join("mine.bin"), &data).unwrap();
    fs::write(dir.path().join("theirs.bin"), &data[..700_000]).unwrap();
    let out = sftp(dir.path(), "reget there.bin here.bin\nreput mine.bin theirs.bin\n");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(fs::read(dir.path().join("here.bin")).unwrap(), data);
    assert_eq!(fs::read(dir.path().join("theirs.bin")).unwrap(), data);
}

#[test]
fn folders_names_modes_and_links_change_as_asked() {
    if !have_sftp() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "a").unwrap();
    let out = sftp(
        dir.path(),
        "mkdir d\nrename a.txt d/b.txt\nchmod 600 d/b.txt\nln -s b.txt d/link\nmkdir gone\nrmdir gone\nput batch d/c.txt\nrm d/c.txt\n",
    );
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let d = dir.path().join("d");
    assert_eq!(fs::read_to_string(d.join("b.txt")).unwrap(), "a");
    assert_eq!(fs::metadata(d.join("b.txt")).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::read_link(d.join("link")).unwrap(), Path::new("b.txt"));
    assert!(!dir.path().join("gone").exists());
    assert!(!d.join("c.txt").exists());
    assert!(!dir.path().join("a.txt").exists());
}

#[test]
fn a_missing_file_is_said_to_be_missing() {
    if !have_sftp() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let out = sftp(dir.path(), "get nothing-here.bin\n");
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr).to_lowercase();
    assert!(err.contains("no such file") || err.contains("not found"), "{err}");
}
