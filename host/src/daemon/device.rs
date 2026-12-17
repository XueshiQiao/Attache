//! `attache-host device …`: the devices connected to this host's daemon,
//! for a person or an agent at the host.
//!
//! ```text
//! device list                                    the devices connected now, one JSON line
//! device logs [--device ID] [-n N] [--follow]    a device's log, the last N lines (200);
//!                                                --follow: then each line as it arrives
//! device call <kind> [--args JSON] [--device ID] asks a device; prints what it answers
//! ```
//!
//! Each talks to the daemon over its socket as a client of its own, and
//! none starts a daemon: with none running, no device is connected, and
//! the logs already written can still be read.

use super::frame::{read_frame, Frame, Kind};
use super::kinds;
use super::server::socket_path;
use serde_json::{json, Value};
use std::io::Write;
use std::os::unix::net::UnixStream;

const USAGE: &str = "Usage: attache-host device list\n       attache-host device logs [--device ID] [-n N] [--follow]\n       attache-host device call <kind> [--args JSON] [--device ID]";

pub fn run(args: &[String]) -> i32 {
    let rest = &args[args.len().min(1)..];
    let parsed = Options::parse(rest);
    match (args.first().map(String::as_str), parsed) {
        (Some("list"), Ok(o)) if o.is_empty() => list(),
        (Some("logs"), Ok(o)) if o.kind.is_none() && o.args.is_none() => logs(&o),
        (Some("call"), Ok(o)) if o.kind.is_some() && o.lines.is_none() && !o.follow => call(&o),
        (_, Err(why)) => usage(&why),
        _ => usage(""),
    }
}

fn usage(why: &str) -> i32 {
    if !why.is_empty() {
        eprintln!("attache-host device: {why}");
    }
    eprintln!("{USAGE}");
    2
}

#[derive(Default, Debug, PartialEq)]
struct Options {
    device: Option<String>,
    lines: Option<usize>,
    follow: bool,
    args: Option<Value>,
    kind: Option<String>,
}

impl Options {
    fn parse(args: &[String]) -> Result<Options, String> {
        let mut o = Options::default();
        let mut it = args.iter();
        while let Some(a) = it.next() {
            let mut value = |name: &str| it.next().cloned().ok_or(format!("{name} needs a value"));
            match a.as_str() {
                "--device" => o.device = Some(value("--device")?),
                "-n" => o.lines = Some(value("-n")?.parse().map_err(|_| "-n needs a number".to_string())?),
                "--follow" => o.follow = true,
                "--args" => o.args = Some(serde_json::from_str(&value("--args")?).map_err(|e| format!("--args is not JSON: {e}"))?),
                k if !k.starts_with('-') && o.kind.is_none() => o.kind = Some(k.to_owned()),
                other => return Err(format!("unknown argument {other}")),
            }
        }
        Ok(o)
    }

    fn is_empty(&self) -> bool {
        *self == Options::default()
    }
}

/// A connection to the daemon, greeted; None when no daemon listens.
fn reach() -> Result<Option<UnixStream>, String> {
    let Ok(mut s) = UnixStream::connect(socket_path()) else { return Ok(None) };
    let hello = read_frame(&mut s).map_err(|e| e.to_string())?.ok_or("the daemon closed the connection")?;
    if hello.message().and_then(|m| m.get("op").cloned()) != Some(json!("hello")) {
        return Err("the daemon did not say hello".into());
    }
    send(&mut s, &Frame::control(0, &json!({"op": "hello", "protocol": [1, 1]})))?;
    Ok(Some(s))
}

fn send(s: &mut UnixStream, f: &Frame) -> Result<(), String> {
    s.write_all(&f.encode()).map_err(|e| e.to_string())
}

fn list() -> i32 {
    let list = match reach() {
        Ok(None) => json!([]),
        Ok(Some(mut s)) => match ask_devices(&mut s) {
            Ok(list) => list,
            Err(why) => return fail(&why),
        },
        Err(why) => return fail(&why),
    };
    println!("{list}");
    0
}

fn ask_devices(s: &mut UnixStream) -> Result<Value, String> {
    send(s, &Frame::control(0, &json!({"op": "devices"})))?;
    loop {
        let f = read_frame(s).map_err(|e| e.to_string())?.ok_or("the daemon closed the connection")?;
        if let Some(m) = f.message().filter(|m| m.get("op") == Some(&json!("devices"))) {
            return Ok(m.get("list").cloned().unwrap_or(json!([])));
        }
    }
}

fn fail(why: &str) -> i32 {
    eprintln!("attache-host device: {why}");
    1
}

/// The device whose log was written last, when none is named.
fn latest_logged_device() -> Option<String> {
    let dirs = std::fs::read_dir(kinds::devices_dir()).ok()?;
    dirs.flatten()
        .filter_map(|e| {
            let id = e.file_name().into_string().ok()?;
            let t = std::fs::metadata(kinds::log_path(&id)).ok()?.modified().ok()?;
            Some((t, id))
        })
        .max()
        .map(|(_, id)| id)
}

fn logs(o: &Options) -> i32 {
    let Some(device) = o.device.clone().or_else(latest_logged_device) else {
        if !o.follow {
            return fail("no device has sent a log to this host");
        }
        return follow(None);
    };
    if !kinds::valid_device_id(&device) {
        return fail("not a device id");
    }
    // Subscribed before the file is read, so no line falls between the two;
    // a line may come twice instead.
    let conn = if o.follow {
        match reach() {
            Ok(Some(mut s)) => match send(&mut s, &Frame::control(0, &json!({"op": "subscribe", "kinds": ["log"], "device": device}))) {
                Ok(()) => Some(s),
                Err(why) => return fail(&why),
            },
            Ok(None) => return fail("no daemon is running, so no device is connected"),
            Err(why) => return fail(&why),
        }
    } else {
        None
    };
    let path = kinds::log_path(&device);
    let mut text = std::fs::read_to_string(path.with_file_name("log.1")).unwrap_or_default();
    text.push_str(&std::fs::read_to_string(&path).unwrap_or_default());
    let all: Vec<&str> = text.lines().collect();
    let n = o.lines.unwrap_or(200);
    let mut out = std::io::stdout().lock();
    for line in &all[all.len().saturating_sub(n)..] {
        if writeln!(out, "{line}").is_err() {
            return 0;
        }
    }
    let _ = out.flush();
    drop(out);
    match conn {
        Some(s) => print_posts(s),
        None => 0,
    }
}

fn follow(device: Option<String>) -> i32 {
    match reach() {
        Ok(Some(mut s)) => match send(&mut s, &Frame::control(0, &json!({"op": "subscribe", "kinds": ["log"], "device": device}))) {
            Ok(()) => print_posts(s),
            Err(why) => fail(&why),
        },
        Ok(None) => fail("no daemon is running, so no device is connected"),
        Err(why) => fail(&why),
    }
}

/// Prints the log lines of each post as it arrives, until the daemon or
/// whoever reads this output goes.
fn print_posts(mut s: UnixStream) -> i32 {
    let mut out = std::io::stdout().lock();
    while let Ok(Some(f)) = read_frame(&mut s) {
        let Some(m) = f.message() else { continue };
        if m.get("op") != Some(&json!("post")) {
            continue;
        }
        for entry in m.get("body").and_then(|b| b.get("lines")).and_then(Value::as_array).into_iter().flatten() {
            if writeln!(out, "{}", kinds::log_line(entry)).is_err() {
                return 0;
            }
        }
        let _ = out.flush();
    }
    0
}

fn call(o: &Options) -> i32 {
    let mut s = match reach() {
        Ok(Some(s)) => s,
        Ok(None) => return fail("no daemon is running, so no device is connected"),
        Err(why) => return fail(&why),
    };
    let mut call = json!({"op": "call", "kind": o.kind, "args": o.args});
    if let Some(d) = &o.device {
        call["to"] = json!(d);
    }
    if let Err(why) = send(&mut s, &Frame::control(1, &call)) {
        return fail(&why);
    }
    let mut out = std::io::stdout().lock();
    loop {
        let f = match read_frame(&mut s) {
            Ok(Some(f)) => f,
            Ok(None) => return fail("the daemon closed the connection"),
            Err(e) => return fail(&e.to_string()),
        };
        if f.stream != 1 {
            continue;
        }
        if f.kind == Kind::Data {
            if out.write_all(&f.bytes).is_err() {
                return 0;
            }
            continue;
        }
        let Some(m) = f.message() else { continue };
        if m.get("op") == Some(&json!("exit")) {
            let _ = out.flush();
            if let Some(why) = m.get("why").and_then(Value::as_str) {
                return fail(why);
            }
            return m.get("code").and_then(Value::as_i64).map_or(0, |c| c as i32);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(a: &[&str]) -> Vec<String> {
        a.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn options_are_read_whatever_their_order() {
        let o = Options::parse(&s(&["state", "--device", "p1", "--args", "{\"a\":1}"])).unwrap();
        assert_eq!(o, Options { device: Some("p1".into()), args: Some(json!({"a": 1})), kind: Some("state".into()), ..Default::default() });
        let o = Options::parse(&s(&["-n", "5", "--follow"])).unwrap();
        assert_eq!((o.lines, o.follow), (Some(5), true));
        assert!(Options::parse(&[]).unwrap().is_empty());
    }

    #[test]
    fn a_wrong_option_says_what_is_wrong() {
        assert_eq!(Options::parse(&s(&["--device"])).unwrap_err(), "--device needs a value");
        assert_eq!(Options::parse(&s(&["-n", "x"])).unwrap_err(), "-n needs a number");
        assert!(Options::parse(&s(&["--args", "{"])).unwrap_err().starts_with("--args is not JSON"));
        assert_eq!(Options::parse(&s(&["a", "b"])).unwrap_err(), "unknown argument b");
        assert_eq!(Options::parse(&s(&["--bogus"])).unwrap_err(), "unknown argument --bogus");
    }

    #[test]
    fn each_command_takes_only_its_own_options() {
        assert_eq!(run(&s(&["list", "-n", "3"])), 2);
        assert_eq!(run(&s(&["logs", "state"])), 2);
        assert_eq!(run(&s(&["call"])), 2);
        assert_eq!(run(&s(&["call", "state", "--follow"])), 2);
        assert_eq!(run(&s(&["bogus"])), 2);
        assert_eq!(run(&[]), 2);
    }
}
