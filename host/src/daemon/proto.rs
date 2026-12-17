//! The decisions of the daemon protocol that need no socket: which revision
//! two sides speak, whether a running daemon gives way to a newer build,
//! which commands a client may run and what environment they get.

use serde_json::{json, Map, Value};
use std::ffi::OsString;
use std::path::Path;

/// The revisions of the daemon protocol this build speaks, oldest and
/// newest. Fields and ops are only ever added within a revision; anything
/// else is a new one, and a side that knows none of the other's says so.
pub const REVISIONS: (u32, u32) = (1, 1);

/// How many streams one client may have open at once. A phone has a
/// handful (the agent list, usage, two per open chat page, a few short
/// questions); the limit is only there so a broken client cannot make the
/// daemon start processes without end.
pub const MAX_STREAMS: usize = 64;

/// The newest revision both sides speak, or None.
pub fn agree(theirs: (u32, u32), ours: (u32, u32)) -> Option<u32> {
    let low = theirs.0.max(ours.0);
    let high = theirs.1.min(ours.1);
    (low <= high).then_some(high)
}

/// A `[oldest, newest]` pair from a hello, or None when it is not one.
pub fn revisions(v: Option<&Value>) -> Option<(u32, u32)> {
    let a = v?.as_array()?;
    if a.len() != 2 {
        return None;
    }
    let low = u32::try_from(a[0].as_u64()?).ok()?;
    let high = u32::try_from(a[1].as_u64()?).ok()?;
    (low <= high).then_some((low, high))
}

/// Which build of attache-host a daemon runs: its version, and the file it
/// was started from as it was then (modified time and inode), which tells
/// two builds of one version apart while it is being developed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Build {
    pub version: String,
    pub modified_ns: u128,
    pub inode: u64,
}

impl Build {
    pub fn of(exe: &Path) -> Build {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(exe).ok();
        Build {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            modified_ns: meta.as_ref().map_or(0, |m| m.mtime() as u128 * 1_000_000_000 + m.mtime_nsec() as u128),
            inode: meta.map_or(0, |m| m.ino()),
        }
    }

    /// The fields a hello carries. The path is left out on purpose: it
    /// names the account's home folder.
    pub fn to_json(&self) -> Value {
        json!({"version": self.version, "modified_ns": self.modified_ns.to_string(), "inode": self.inode})
    }

    pub fn from_hello(m: &Map<String, Value>) -> Option<Build> {
        Some(Build {
            version: m.get("version")?.as_str()?.to_owned(),
            modified_ns: m.get("modified_ns")?.as_str()?.parse().ok()?,
            inode: m.get("inode")?.as_u64()?,
        })
    }
}

/// `0.3.54` as numbers, so 0.3.100 is newer than 0.3.99; parts that are
/// not numbers count as 0.
fn version_parts(v: &str) -> Vec<u64> {
    v.split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

/// Whether `connect`, being `mine`, should have the daemon running as
/// `running` stop and start its own:
///
/// ```text
/// mine is a newer version                          → replace
/// mine is an older version                         → keep it (never go back)
/// same version, my file is newer than its file was → replace (a rebuild)
/// otherwise                                        → keep it
/// ```
///
/// Only a newer file wins a tie, so two copies of one version (a build
/// tree and the installed one) cannot take turns replacing each other.
pub fn should_replace(running: &Build, mine: &Build) -> bool {
    match version_parts(&mine.version).cmp(&version_parts(&running.version)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => mine.modified_ns > running.modified_ns,
    }
}

/// Why a client may not run `args`, or None when it may. `agent` is the
/// agent mark `connect` found in its own environment, if any.
///
/// `daemon` and `connect` would start a daemon inside the daemon. `guard
/// reveal` is refused to a connection made from inside an agent, as the
/// command itself refuses to run inside one (the daemon's own environment
/// has no mark, since `connect` removes them before starting it).
pub fn refusal(args: &[String], agent: Option<&str>) -> Option<String> {
    let first = match args.first() {
        None => return Some("no command".into()),
        Some(a) => a.as_str(),
    };
    if matches!(first, "daemon" | "connect") {
        return Some(format!("{first} cannot be run through the daemon"));
    }
    if let (Some(mark), "guard", Some("reveal")) = (agent, first, args.get(1).map(String::as_str)) {
        return Some(format!("refused: asked from inside an agent ({mark} is set)"));
    }
    None
}

/// The environment a daemon, and each command it runs, gets: the one it
/// was started with, without the marks of an agent's shell and without
/// `TMUX_PANE`, which names the pane `connect` happened to be run from.
pub fn clean_env(vars: impl Iterator<Item = (OsString, OsString)>) -> Vec<(OsString, OsString)> {
    vars.filter(|(k, _)| k != "TMUX_PANE" && !crate::guard::AGENT_MARKS.iter().any(|m| k == m)).collect()
}

/// The first agent mark set in `vars`, if any.
pub fn agent_mark(vars: impl Iterator<Item = (OsString, OsString)>) -> Option<String> {
    let names: Vec<OsString> = vars.map(|(k, _)| k).collect();
    crate::guard::AGENT_MARKS.iter().find(|m| names.iter().any(|k| k == *m)).map(|m| (*m).to_owned())
}

/// A different value each time a daemon starts, so a client can tell a
/// restarted daemon from the one it subscribed with.
pub fn instance_id() -> String {
    use std::io::Read;
    let mut b = [0u8; 8];
    if std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).is_err() {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        b = ((t as u64) ^ std::process::id() as u64).to_be_bytes();
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(version: &str, modified_ns: u128, inode: u64) -> Build {
        Build { version: version.into(), modified_ns, inode }
    }

    fn s(a: &[&str]) -> Vec<String> {
        a.iter().map(|x| x.to_string()).collect()
    }

    fn vars(names: &[&str]) -> Vec<(OsString, OsString)> {
        names.iter().map(|n| (OsString::from(n), OsString::from("1"))).collect()
    }

    #[test]
    fn two_sides_speak_the_newest_revision_they_share() {
        assert_eq!(agree((1, 1), (1, 1)), Some(1));
        assert_eq!(agree((1, 3), (2, 5)), Some(3));
        assert_eq!(agree((2, 5), (1, 3)), Some(3));
        assert_eq!(agree((1, 9), (4, 4)), Some(4));
        assert_eq!(agree((1, 1), (2, 2)), None);
        assert_eq!(agree((3, 4), (1, 2)), None);
    }

    #[test]
    fn revisions_are_read_only_from_a_pair_in_order() {
        assert_eq!(revisions(Some(&json!([1, 2]))), Some((1, 2)));
        assert_eq!(revisions(Some(&json!([2, 1]))), None);
        assert_eq!(revisions(Some(&json!([1]))), None);
        assert_eq!(revisions(Some(&json!([1, 2, 3]))), None);
        assert_eq!(revisions(Some(&json!(["1", 2]))), None);
        assert_eq!(revisions(Some(&json!([1, -2]))), None);
        assert_eq!(revisions(Some(&json!([1, 1u64 << 40]))), None);
        assert_eq!(revisions(Some(&json!({"a": 1}))), None);
        assert_eq!(revisions(None), None);
    }

    #[test]
    fn a_newer_version_replaces_and_an_older_never_does() {
        assert!(should_replace(&build("0.3.53", 9, 1), &build("0.3.54", 1, 2)));
        assert!(should_replace(&build("0.3.99", 9, 1), &build("0.3.100", 1, 2)));
        assert!(should_replace(&build("0.3", 9, 1), &build("0.3.1", 1, 2)));
        assert!(!should_replace(&build("0.3.54", 1, 1), &build("0.3.53", 9, 2)));
        assert!(!should_replace(&build("1.0.0", 1, 1), &build("0.9.9", 9, 2)));
    }

    #[test]
    fn the_same_version_is_replaced_only_by_a_newer_file() {
        assert!(should_replace(&build("0.3.54", 100, 1), &build("0.3.54", 200, 2)), "a rebuild");
        assert!(should_replace(&build("0.3.54", 100, 1), &build("0.3.54", 200, 1)), "rewritten in place");
        assert!(!should_replace(&build("0.3.54", 200, 1), &build("0.3.54", 100, 2)), "an older copy");
        assert!(!should_replace(&build("0.3.54", 100, 1), &build("0.3.54", 100, 1)), "the same file");
        assert!(!should_replace(&build("0.3.54", 100, 1), &build("0.3.54", 100, 2)), "same time, other file");
    }

    #[test]
    fn a_version_part_that_is_not_a_number_counts_as_zero() {
        assert_eq!(version_parts("0.3.x"), vec![0, 3, 0]);
        assert!(should_replace(&build("0.3.x", 1, 1), &build("0.3.1", 1, 1)));
    }

    #[test]
    fn a_build_goes_through_a_hello_and_back() {
        let b = build("0.3.54", 1_765_000_000_123_456_789, 42);
        let v = b.to_json();
        assert_eq!(Build::from_hello(v.as_object().unwrap()), Some(b));
        assert!(Build::from_hello(json!({"version": "1"}).as_object().unwrap()).is_none());
        assert!(Build::from_hello(json!({"version": "1", "modified_ns": "x", "inode": 1}).as_object().unwrap()).is_none());
    }

    #[test]
    fn the_build_of_a_file_reads_its_time_and_inode() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("exe");
        std::fs::write(&f, b"x").unwrap();
        let b = Build::of(&f);
        assert_eq!(b.version, env!("CARGO_PKG_VERSION"));
        assert!(b.modified_ns > 0 && b.inode > 0);
        let missing = Build::of(&dir.path().join("gone"));
        assert_eq!((missing.modified_ns, missing.inode), (0, 0));
    }

    #[test]
    fn the_daemon_refuses_to_start_itself_or_nothing() {
        assert!(refusal(&[], None).is_some());
        assert!(refusal(&s(&["daemon"]), None).is_some());
        assert!(refusal(&s(&["connect"]), None).is_some());
        assert!(refusal(&s(&["daemon", "stop"]), None).is_some());
        assert_eq!(refusal(&s(&["agents", "--watch"]), None), None);
        assert_eq!(refusal(&s(&["version"]), Some("CLAUDECODE")), None);
    }

    #[test]
    fn reveal_is_refused_only_to_a_connection_from_an_agent() {
        let why = refusal(&s(&["guard", "reveal", "⟦ip:1⟧"]), Some("CLAUDECODE")).unwrap();
        assert!(why.contains("CLAUDECODE"));
        assert_eq!(refusal(&s(&["guard", "reveal", "⟦ip:1⟧"]), None), None);
        assert_eq!(refusal(&s(&["guard", "rules"]), Some("CLAUDECODE")), None);
        assert_eq!(refusal(&s(&["guard"]), Some("CLAUDECODE")), None);
    }

    #[test]
    fn the_environment_loses_agent_marks_and_the_pane() {
        let mut v = vars(&["HOME", "PATH", "TMUX", "TMUX_PANE", "ATTACHE_TMUX_SOCKET"]);
        v.extend(vars(&crate::guard::AGENT_MARKS));
        let kept: Vec<String> = clean_env(v.into_iter()).into_iter().map(|(k, _)| k.into_string().unwrap()).collect();
        assert_eq!(kept, ["HOME", "PATH", "TMUX", "ATTACHE_TMUX_SOCKET"]);
    }

    #[test]
    fn the_first_agent_mark_is_found() {
        assert_eq!(agent_mark(vars(&["HOME", "AI_AGENT", "CLAUDECODE"]).into_iter()).as_deref(), Some("CLAUDECODE"));
        assert_eq!(agent_mark(vars(&["HOME", "_AGY_CMD"]).into_iter()).as_deref(), Some("_AGY_CMD"));
        assert_eq!(agent_mark(vars(&["HOME"]).into_iter()), None);
    }

    #[test]
    fn instance_ids_differ_and_are_hex() {
        let a = instance_id();
        let b = instance_id();
        assert_eq!(a.len(), 16);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }
}
