//! What the host itself does with a `post`, by its kind. A kind with no
//! handler here is only passed on to the clients subscribed to it; adding
//! a kind the host keeps is one arm of [`handle`].
//!
//! ```text
//! log     from a device: its log lines, appended to
//!         ~/.local/state/attache/devices/<id>/log, which is moved to log.1
//!         (replacing the one before) once it passes LOG_LIMIT
//! timing  from a device: interactions it timed, step by step ({flows:
//!         [{name, label?, start, outcome, total_ms, steps: [{step, ms}],
//!         attrs?}]}), one JSON line each in devices/<id>/timing.jsonl,
//!         moved aside the same way
//! ```

use crate::paths;
use serde_json::Value;
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

/// How big a device's log grows before it is moved aside: two of these on
/// disk at most.
pub const LOG_LIMIT: u64 = 8 * 1024 * 1024;

/// Whether `id` may name a device: it becomes a folder name.
pub fn valid_device_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn devices_dir() -> PathBuf {
    paths::state_dir().join("devices")
}

pub fn log_path(device: &str) -> PathBuf {
    devices_dir().join(device).join("log")
}

pub fn timing_path(device: &str) -> PathBuf {
    devices_dir().join(device).join("timing.jsonl")
}

/// Hands `post` (as the daemon sends it on: kind, from, at, body) to the
/// host's handler for its kind, if there is one.
pub fn handle(post: &Value) {
    let from = post.get("from").and_then(Value::as_str);
    match (post.get("kind").and_then(Value::as_str), from) {
        (Some("log"), Some(device)) => {
            if let Some(lines) = post.pointer("/body/lines").and_then(Value::as_array) {
                let text: String = lines.iter().map(|l| log_line(l) + "\n").collect();
                let _ = append(device, &log_path(device), &text);
            }
        }
        (Some("timing"), Some(device)) => {
            if let Some(flows) = post.pointer("/body/flows").and_then(Value::as_array) {
                let text: String = flows.iter().map(|f| f.to_string() + "\n").collect();
                let _ = append(device, &timing_path(device), &text);
            }
        }
        _ => {}
    }
}

/// Appends `text` to one of a device's files, moving the file to `<name>.1`
/// first once it has passed LOG_LIMIT.
fn append(device: &str, path: &std::path::Path, text: &str) -> std::io::Result<()> {
    if !valid_device_id(device) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if std::fs::metadata(path).is_ok_and(|m| m.len() >= LOG_LIMIT) {
        std::fs::rename(path, older(path))?;
    }
    // One write per post, in append mode: a reader never sees half a line
    // of one post mixed into another's.
    OpenOptions::new().create(true).append(true).mode(0o600).open(path)?.write_all(text.as_bytes())
}

/// Where a full file of a device's is moved: `log` → `log.1`.
pub fn older(path: &std::path::Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".1");
    path.with_file_name(name)
}

/// A timed flow as lines for a person: the flow, then each step with the
/// time since the start and since the step before.
///
/// ```text
/// 12-17 12:16:55.322 open host · tmux Dev — 9.84 s, done
///    0.55 s   +0.55 s  dialling
///    1.31 s   +0.76 s  connected
///   attrs: uploaded=12081424
/// ```
pub fn timing_lines(flow: &Value) -> String {
    let name = flow.get("name").and_then(Value::as_str).unwrap_or("?");
    let label = flow.get("label").and_then(Value::as_str).map(|l| format!(" · {l}")).unwrap_or_default();
    let total = flow.get("total_ms").and_then(Value::as_i64).unwrap_or(0);
    let outcome = flow.get("outcome").and_then(Value::as_str).unwrap_or("?");
    let start = flow.get("start").and_then(Value::as_i64).unwrap_or(0);
    let mut out = format!("{} {name}{label} — {}, {outcome}\n", local_time(start), secs(total));
    let mut prev = 0;
    for step in flow.get("steps").and_then(Value::as_array).into_iter().flatten() {
        let ms = step.get("ms").and_then(Value::as_i64).unwrap_or(0);
        let what = step.get("step").and_then(Value::as_str).unwrap_or("?");
        out += &format!("  {:>8}  {:>9}  {what}\n", secs(ms), format!("+{}", secs(ms - prev)));
        prev = ms;
    }
    if let Some(attrs) = flow.get("attrs").and_then(Value::as_object).filter(|a| !a.is_empty()) {
        let pairs: Vec<String> = attrs.iter().map(|(k, v)| format!("{k}={}", v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string()))).collect();
        out += &format!("  {}\n", pairs.join("  "));
    }
    out
}

fn secs(ms: i64) -> String {
    format!("{:.2} s", ms as f64 / 1000.0)
}

/// One log entry as a line: `12-17 11:30:01.123 I Tag: message`, the time
/// the device stamped it, in this host's time zone. A message of several
/// lines keeps them, each after the first indented by a tab.
pub fn log_line(entry: &Value) -> String {
    let t = entry.get("t").and_then(Value::as_i64).unwrap_or(0);
    let level = entry.get("l").and_then(Value::as_str).unwrap_or("?");
    let tag = entry.get("tag").and_then(Value::as_str).unwrap_or("");
    let msg = entry.get("msg").and_then(Value::as_str).unwrap_or("");
    format!("{} {level} {tag}: {}", local_time(t), msg.trim_end().replace('\n', "\n\t"))
}

fn local_time(ms: i64) -> String {
    let secs = ms.div_euclid(1000) as libc::time_t;
    // SAFETY: localtime_r fills the tm given; an all-zero tm is valid.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&secs, &mut tm) }.is_null() {
        return ms.to_string();
    }
    format!(
        "{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec,
        ms.rem_euclid(1000)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn with_home<T>(f: impl FnOnce() -> T) -> T {
        let dir = tempfile::tempdir().unwrap();
        paths::TEST_HOME.with(|h| *h.borrow_mut() = Some(dir.path().to_path_buf()));
        let out = f();
        paths::TEST_HOME.with(|h| *h.borrow_mut() = None);
        out
    }

    #[test]
    fn device_ids_are_folder_names_and_nothing_else() {
        assert!(valid_device_id("a1-B_2"));
        for bad in ["", "../x", "a/b", "a b", ".", "é", &"x".repeat(65)] {
            assert!(!valid_device_id(bad), "{bad:?}");
        }
        assert!(valid_device_id(&"x".repeat(64)));
    }

    #[test]
    fn a_line_has_the_time_the_level_the_tag_and_the_message() {
        let line = log_line(&json!({"t": 1_700_000_000_123i64, "l": "W", "tag": "SSH", "msg": "slow\nsecond line\n"}));
        let (time, rest) = line.split_at(18);
        assert!(time.ends_with(".123"), "{line}");
        assert_eq!(time.as_bytes()[2], b'-');
        assert_eq!(rest, " W SSH: slow\n\tsecond line");
        assert_eq!(log_line(&json!({})), format!("{} ? : ", local_time(0)));
    }

    #[test]
    fn a_devices_log_lines_are_appended_and_other_posts_are_not_kept() {
        with_home(|| {
            let post = |kind: &str, from: Option<&str>, lines: Value| json!({"kind": kind, "from": from, "at": 1, "body": {"lines": lines}});
            handle(&post("log", Some("p1"), json!([{"t": 0, "l": "I", "tag": "A", "msg": "one"}])));
            handle(&post("log", Some("p1"), json!([{"t": 0, "l": "E", "tag": "B", "msg": "two"}, {"t": 0, "l": "D", "tag": "C", "msg": "three"}])));
            let text = std::fs::read_to_string(log_path("p1")).unwrap();
            let got: Vec<&str> = text.lines().map(|l| &l[19..]).collect();
            assert_eq!(got, ["I A: one", "E B: two", "D C: three"]);
            // Not a device, a bad id, another kind, no lines: nothing kept.
            handle(&post("log", None, json!([{"msg": "x"}])));
            handle(&post("log", Some("../p1"), json!([{"msg": "x"}])));
            handle(&post("state", Some("p2"), json!([{"msg": "x"}])));
            handle(&json!({"kind": "log", "from": "p3", "body": {}}));
            assert_eq!(std::fs::read_dir(devices_dir()).unwrap().count(), 1);
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(log_path("p1")).unwrap().permissions().mode() & 0o777, 0o600);
        });
    }

    #[test]
    fn timed_flows_are_kept_one_a_line_and_read_step_by_step() {
        with_home(|| {
            let flow = json!({"name": "open host", "label": "Dev", "start": 1_700_000_000_000i64, "outcome": "done", "total_ms": 9840,
                "steps": [{"step": "dialling", "ms": 550}, {"step": "connected", "ms": 1310}], "attrs": {"uploaded": 12, "via": "tsnet"}});
            handle(&json!({"kind": "timing", "from": "p1", "body": {"flows": [flow, {"name": "x"}]}}));
            let text = std::fs::read_to_string(timing_path("p1")).unwrap();
            assert_eq!(text.lines().count(), 2);
            assert_eq!(serde_json::from_str::<Value>(text.lines().next().unwrap()).unwrap(), flow);
            let shown = timing_lines(&flow);
            let lines: Vec<&str> = shown.lines().collect();
            assert!(lines[0].ends_with(" open host · Dev — 9.84 s, done"), "{shown}");
            assert_eq!(lines[1], "    0.55 s    +0.55 s  dialling");
            assert_eq!(lines[2], "    1.31 s    +0.76 s  connected");
            assert_eq!(lines[3], "  uploaded=12  via=tsnet");
            assert!(timing_lines(&json!({"name": "x"})).contains(" x — 0.00 s, ?"));
        });
    }

    #[test]
    fn a_full_file_is_moved_to_its_name_and_1() {
        assert_eq!(older(std::path::Path::new("/a/timing.jsonl")), PathBuf::from("/a/timing.jsonl.1"));
        assert_eq!(older(std::path::Path::new("/a/log")), PathBuf::from("/a/log.1"));
    }

    #[test]
    fn a_full_log_is_moved_aside_and_a_new_one_begun() {
        with_home(|| {
            let path = log_path("p1");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, vec![b'x'; LOG_LIMIT as usize]).unwrap();
            std::fs::write(path.with_file_name("log.1"), "older").unwrap();
            handle(&json!({"kind": "log", "from": "p1", "body": {"lines": [{"msg": "fresh"}]}}));
            assert!(std::fs::read_to_string(&path).unwrap().ends_with(" ? : fresh\n"));
            assert_eq!(std::fs::metadata(path.with_file_name("log.1")).unwrap().len(), LOG_LIMIT);
        });
    }
}
