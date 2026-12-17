//! What a request to Claude cost, from LiteLLM's price table — the one
//! ccusage and CCSwitcher price Claude Code transcripts with, so the three
//! agree. The rules are CCSwitcher's (`PricingService.swift`), which mirror
//! ccusage's.
//!
//! Two copies of the table, the newer winning model by model:
//! - `prices/claude.json`, its Claude rows compiled in (`prices/fetch.sh`
//!   refreshes it before a release), so pricing never needs the network;
//! - the same rows fetched again on this host (`state/prices/claude.json`),
//!   used while confirmed within 30 days. A fetch happens when a
//!   conversation is opened (`follow`) and the last confirmation is over a
//!   day old — at most one try an hour, one at a time — or by hand with
//!   `prices update`. Never on a timer, and an unreachable GitHub costs only
//!   the fresh prices, never the cost.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

const BUNDLED: &str = include_str!("../prices/claude.json");
const URL: &str = "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";
/// A fetched table is trusted this long after it was last confirmed.
const TRUSTED_FOR: u64 = 30 * 86_400;
/// How often a conversation opening asks again, and how soon after a
/// failed try.
const CHECK_EVERY: u64 = 86_400;
const RETRY_AFTER: u64 = 3_600;
/// Fewer Claude rows than this is not the price table.
const MIN_MODELS: usize = 10;
/// The fields of a LiteLLM row a cost needs.
const FIELDS: [&str; 9] = [
    "input_cost_per_token",
    "output_cost_per_token",
    "cache_creation_input_token_cost",
    "cache_creation_input_token_cost_above_1hr",
    "cache_read_input_token_cost",
    "input_cost_per_token_above_200k_tokens",
    "output_cost_per_token_above_200k_tokens",
    "cache_creation_input_token_cost_above_200k_tokens",
    "cache_read_input_token_cost_above_200k_tokens",
];

/// One model's prices, in dollars per token.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    pub write_5m: f64,
    pub write_1h: f64,
    pub read: f64,
    /// Past 200,000 tokens in one request, where a model defines it.
    pub input_200k: Option<f64>,
    pub output_200k: Option<f64>,
    pub write_200k: Option<f64>,
    pub read_200k: Option<f64>,
    /// Fast mode's multiplier on the whole request.
    pub fast: Option<f64>,
}

/// One request's tokens, as its usage reports them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    /// All cache writes; `write_1h` of them at the one-hour lifetime.
    pub write: u64,
    pub write_1h: u64,
    pub read: u64,
    pub fast: bool,
}

impl Price {
    pub fn cost(&self, u: &Usage) -> f64 {
        let one_hour = u.write_1h.min(u.write);
        let base = tiered(u.input, self.input, self.input_200k)
            + tiered(u.output, self.output, self.output_200k)
            + tiered(u.write - one_hour, self.write_5m, self.write_200k)
            + tiered(one_hour, self.write_1h, self.write_200k)
            + tiered(u.read, self.read, self.read_200k);
        if u.fast {
            base * self.fast.unwrap_or(1.0)
        } else {
            base
        }
    }
}

fn tiered(tokens: u64, rate: f64, above: Option<f64>) -> f64 {
    match above {
        Some(hi) if hi > 0.0 && tokens > 200_000 => {
            200_000.0 * rate + (tokens - 200_000) as f64 * hi
        }
        _ => tokens as f64 * rate,
    }
}

fn table() -> Arc<HashMap<String, Price>> {
    static T: RwLock<Option<Arc<HashMap<String, Price>>>> = RwLock::new(None);
    if let Some(t) = T.read().ok().and_then(|g| g.clone()) {
        if !RELOAD.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return t;
        }
    }
    let t = Arc::new(load(now()));
    if let Ok(mut g) = T.write() {
        *g = Some(t.clone());
    }
    t
}

/// Set when a fetch replaced the host's copy, so a long-running `follow`
/// prices with it from the next request on.
static RELOAD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The compiled table, overlaid with the host's fetched copy while it is
/// trusted.
fn load(now: u64) -> HashMap<String, Price> {
    let mut t = parse(BUNDLED);
    if let Some(fresh) = fresh(now) {
        t.extend(fresh);
    }
    t
}

fn fresh(now: u64) -> Option<HashMap<String, Price>> {
    let meta = Meta::read();
    if now.saturating_sub(meta.verified_at) > TRUSTED_FOR {
        return None;
    }
    let t = parse(&fs::read_to_string(dir().join("claude.json")).ok()?);
    (t.len() >= MIN_MODELS).then_some(t)
}

fn parse(text: &str) -> HashMap<String, Price> {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return HashMap::new();
    };
    let Some(models) = v.get("models").and_then(Value::as_object) else {
        return HashMap::new();
    };
    models
        .iter()
        .filter_map(|(name, e)| {
            let f = |k: &str| e.get(k).and_then(Value::as_f64);
            let input = f("input_cost_per_token").unwrap_or(0.0);
            Some((
                name.clone(),
                Price {
                    input,
                    output: f("output_cost_per_token").unwrap_or(0.0),
                    write_5m: f("cache_creation_input_token_cost").unwrap_or(0.0),
                    // LiteLLM leaves the one-hour rate out for some models;
                    // it is twice the input price, as ccusage assumes.
                    write_1h: f("cache_creation_input_token_cost_above_1hr").unwrap_or(input * 2.0),
                    read: f("cache_read_input_token_cost").unwrap_or(0.0),
                    input_200k: f("input_cost_per_token_above_200k_tokens"),
                    output_200k: f("output_cost_per_token_above_200k_tokens"),
                    write_200k: f("cache_creation_input_token_cost_above_200k_tokens"),
                    read_200k: f("cache_read_input_token_cost_above_200k_tokens"),
                    fast: f("fast"),
                },
            ))
        })
        .collect()
}

/// A model's prices: by its exact id, else the longest id either side of a
/// prefix (`claude-haiku-4-5-20251001` is `claude-haiku-4-5`). `[1m]` names
/// a context length, not a price. None for `<synthetic>` and the unknown,
/// which cost nothing here rather than a guess.
pub fn price(model: &str) -> Option<Price> {
    lookup(&table(), model).cloned()
}

fn dir() -> PathBuf {
    crate::paths::state_dir().join("prices")
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// What the host knows about its fetched copy.
#[derive(Default, Debug, PartialEq)]
struct Meta {
    etag: Option<String>,
    /// The last time the server confirmed the copy (200 or 304).
    verified_at: u64,
    attempted_at: u64,
}

impl Meta {
    fn read() -> Meta {
        let Ok(text) = fs::read_to_string(dir().join("meta.json")) else { return Meta::default() };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { return Meta::default() };
        Meta {
            etag: v.get("etag").and_then(Value::as_str).map(str::to_owned),
            verified_at: v.get("verified_at").and_then(Value::as_u64).unwrap_or(0),
            attempted_at: v.get("attempted_at").and_then(Value::as_u64).unwrap_or(0),
        }
    }

    fn write(&self) {
        let v = json!({ "etag": self.etag, "verified_at": self.verified_at, "attempted_at": self.attempted_at });
        let _ = crate::fsutil::write_atomic(&dir().join("meta.json"), format!("{v}\n").as_bytes());
    }

    fn due(&self, now: u64) -> bool {
        now.saturating_sub(self.verified_at) > CHECK_EVERY && now.saturating_sub(self.attempted_at) > RETRY_AFTER
    }
}

/// A conversation was opened: fetch the table in the background if the
/// host's copy is due. Returns at once.
pub fn refresh_if_due() {
    if !Meta::read().due(now()) {
        return;
    }
    std::thread::spawn(|| {
        let _ = update();
    });
}

/// One fetch, holding the host's lock so concurrent `follow`s fetch once.
/// What happened, for `prices update`.
fn update() -> Result<&'static str, String> {
    let dir = dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let lock = dir.join(".fetching");
    // A lock left by a killed fetch is stale after ten minutes.
    if let Ok(m) = fs::metadata(&lock).and_then(|m| m.modified()) {
        if m.elapsed().map(|e| e.as_secs() < 600).unwrap_or(true) {
            return Err("another fetch is running".into());
        }
        let _ = fs::remove_file(&lock);
    }
    if fs::OpenOptions::new().write(true).create_new(true).open(&lock).is_err() {
        return Err("another fetch is running".into());
    }
    let result = fetch(&dir);
    let _ = fs::remove_file(&lock);
    result
}

fn fetch(dir: &std::path::Path) -> Result<&'static str, String> {
    let mut meta = Meta::read();
    meta.attempted_at = now();
    meta.write();
    let curl = ["/usr/bin/curl", "/bin/curl", "/opt/homebrew/bin/curl", "/usr/local/bin/curl"]
        .into_iter()
        .find(|p| std::path::Path::new(p).exists())
        .ok_or("no curl on this host")?;
    let body = dir.join(format!(".body.{}", std::process::id()));
    let head = dir.join(format!(".head.{}", std::process::id()));
    let mut cmd = std::process::Command::new(curl);
    cmd.args(["-sSL", "--max-time", "30", "-w", "%{http_code}", "-o"])
        .arg(&body)
        .arg("-D")
        .arg(&head);
    if let Some(tag) = &meta.etag {
        cmd.arg("-H").arg(format!("If-None-Match: {tag}"));
    }
    let out = cmd.arg(URL).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output();
    let code = out.as_ref().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    let headers = fs::read_to_string(&head).unwrap_or_default();
    let bytes = fs::read(&body).unwrap_or_default();
    let _ = fs::remove_file(&body);
    let _ = fs::remove_file(&head);
    match code.as_str() {
        "304" => {
            meta.verified_at = now();
            meta.write();
            RELOAD.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok("unchanged")
        }
        "200" => {
            let raw: Value = serde_json::from_slice(&bytes).map_err(|_| "the answer is not JSON".to_string())?;
            let rows = claude_rows(&raw);
            if rows.len() < MIN_MODELS {
                return Err(format!("only {} Claude rows: not the price table", rows.len()));
            }
            let n = rows.len();
            let table = json!({
                "_meta": { "source": URL, "fetched_at": crate::time::iso(now()), "models": n },
                "models": rows,
            });
            let text = serde_json::to_string_pretty(&table).map_err(|e| e.to_string())?;
            crate::fsutil::write_atomic(&dir.join("claude.json"), format!("{text}\n").as_bytes()).map_err(|e| e.to_string())?;
            meta.etag = etag(&headers);
            meta.verified_at = now();
            meta.write();
            RELOAD.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok("updated")
        }
        "" | "000" => Err("could not reach the price table".into()),
        other => Err(format!("the price table answered {other}")),
    }
}

/// The last `ETag` in a header dump (`-L` writes one block per response).
fn etag(headers: &str) -> Option<String> {
    headers
        .lines()
        .filter_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case("etag").then(|| v.trim().to_string())
        })
        .filter(|v| !v.is_empty())
        .last()
}

/// LiteLLM's Claude rows with the fields a cost needs, as `prices/fetch.sh`
/// keeps them. Claude Code writes bare ids; provider-prefixed rows are other
/// routes to the same models.
fn claude_rows(raw: &Value) -> serde_json::Map<String, Value> {
    let mut out = serde_json::Map::new();
    let Some(all) = raw.as_object() else { return out };
    let mut names: Vec<&String> = all.keys().filter(|k| k.starts_with("claude-")).collect();
    names.sort();
    for name in names {
        let Some(e) = all[name].as_object() else { continue };
        let mut row = serde_json::Map::new();
        for f in FIELDS {
            if let Some(v) = e.get(f).filter(|v| v.is_number()) {
                row.insert(f.into(), v.clone());
            }
        }
        if let Some(fast) = e.get("provider_specific_entry").and_then(|p| p.get("fast")).filter(|v| v.is_number()) {
            row.insert("fast".into(), fast.clone());
        }
        let priced = |k: &str| row.get(k).and_then(Value::as_f64).is_some_and(|v| v > 0.0);
        if priced("input_cost_per_token") || priced("output_cost_per_token") {
            out.insert(name.clone(), Value::Object(row));
        }
    }
    out
}

/// `attache-host prices`: which table prices turns here; `prices update`
/// fetches it now.
pub fn run(args: &[String]) -> i32 {
    match args {
        [] => {}
        [u] if u == "update" => {
            let result = update();
            let ok = result.is_ok();
            println!("{}", match result {
                Ok(what) => json!({ "ok": true, "result": what }),
                Err(why) => json!({ "ok": false, "why": why }),
            });
            if !ok {
                return 1;
            }
        }
        _ => {
            eprintln!("Usage: attache-host prices [update]");
            return 2;
        }
    }
    let meta = Meta::read();
    let fetched = fresh(now()).map(|t| t.len());
    let bundled_at = serde_json::from_str::<Value>(BUNDLED)
        .ok()
        .and_then(|v| v.pointer("/_meta/fetched_at").and_then(Value::as_str).map(str::to_owned));
    println!(
        "{}",
        json!({
            "bundled": { "fetched_at": bundled_at, "models": parse(BUNDLED).len() },
            "fetched": fetched.map(|n| json!({ "models": n, "verified_at": meta.verified_at })),
            "attempted_at": (meta.attempted_at > 0).then_some(meta.attempted_at),
            "models": table().len(),
        })
    );
    0
}

fn lookup<'a>(t: &'a HashMap<String, Price>, model: &str) -> Option<&'a Price> {
    let model = model.split('[').next().unwrap_or(model);
    if let Some(p) = t.get(model) {
        return Some(p);
    }
    t.iter()
        .filter(|(k, _)| model.starts_with(k.as_str()) || k.starts_with(model))
        .max_by_key(|(k, _)| k.len())
        .map(|(_, p)| p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn litellm_rows_are_cut_to_claude_and_the_fields_a_cost_needs() {
        let raw: Value = serde_json::from_str(r#"{
            "sample_spec": {"input_cost_per_token": 1},
            "gpt-5": {"input_cost_per_token": 1e-6},
            "anthropic/claude-opus-5-5": {"input_cost_per_token": 4e-6},
            "claude-opus-5-5": {"input_cost_per_token": 4e-6, "output_cost_per_token": 2e-5, "max_tokens": 128000,
                                "provider_specific_entry": {"fast": 2}},
            "claude-metadata-only": {"max_tokens": 1}
        }"#).unwrap();
        let rows = claude_rows(&raw);
        assert_eq!(rows.keys().collect::<Vec<_>>(), ["claude-opus-5-5"]);
        assert_eq!(rows["claude-opus-5-5"], json!({"input_cost_per_token": 4e-6, "output_cost_per_token": 2e-5, "fast": 2}));
        // What is written reads back as the compiled table does.
        let text = json!({ "models": rows }).to_string();
        assert_eq!(parse(&text)["claude-opus-5-5"].fast, Some(2.0));
    }

    #[test]
    fn a_fetch_is_due_a_day_after_the_last_confirmation_and_an_hour_after_a_try() {
        let m = |v, a| Meta { etag: None, verified_at: v, attempted_at: a };
        let now = 10_000_000;
        assert!(m(0, 0).due(now));
        assert!(!m(now - 3600, 0).due(now));
        assert!(m(now - 90_000, now - 7200).due(now));
        assert!(!m(now - 90_000, now - 600).due(now));
    }

    #[test]
    fn the_last_etag_is_the_one_kept() {
        let h = "HTTP/2 301\r\netag: \"a\"\r\n\r\nHTTP/2 200\r\nETag: W/\"b\"\r\ncontent-type: text/plain\r\n";
        assert_eq!(etag(h).as_deref(), Some("W/\"b\""));
        assert_eq!(etag("HTTP/2 200\r\n"), None);
    }

    #[test]
    fn the_compiled_table_reads() {
        let p = lookup(&parse(BUNDLED), "claude-opus-5-5").cloned().expect("opus 5.5 in the table");
        assert!(p.input > 0.0 && p.output > p.input && p.read < p.input);
        assert_eq!(lookup(&parse(BUNDLED), "<synthetic>"), None);
    }

    #[test]
    fn a_model_is_found_by_its_longest_prefix() {
        let t = parse(r#"{"models":{"claude-opus-5":{"input_cost_per_token":5e-6},"claude-opus-5-5":{"input_cost_per_token":4e-6},"claude-haiku-4-5":{"input_cost_per_token":1e-6}}}"#);
        assert_eq!(lookup(&t, "claude-opus-5-5").map(|p| p.input), Some(4e-6));
        assert_eq!(lookup(&t, "claude-opus-5-5[1m]").map(|p| p.input), Some(4e-6));
        assert_eq!(lookup(&t, "claude-haiku-4-5-20251001").map(|p| p.input), Some(1e-6));
        assert_eq!(lookup(&t, "gpt-5"), None);
    }

    #[test]
    fn a_request_is_priced_by_its_parts() {
        let p = Price {
            input: 4e-6,
            output: 20e-6,
            write_5m: 5e-6,
            write_1h: 8e-6,
            read: 0.2e-6,
            fast: Some(2.0),
            ..Price::default()
        };
        let u = Usage { input: 1000, output: 2000, write: 3000, write_1h: 1000, read: 100_000, fast: false };
        let dollars = 1000.0 * 4e-6 + 2000.0 * 20e-6 + 2000.0 * 5e-6 + 1000.0 * 8e-6 + 100_000.0 * 0.2e-6;
        assert!((p.cost(&u) - dollars).abs() < 1e-12);
        assert!((p.cost(&Usage { fast: true, ..u.clone() }) - 2.0 * dollars).abs() < 1e-12);
        // Past 200k in one request, the higher rate, where there is one.
        let tiered = Price { input_200k: Some(8e-6), ..p.clone() };
        let big = Usage { input: 300_000, ..Usage::default() };
        assert!((tiered.cost(&big) - (200_000.0 * 4e-6 + 100_000.0 * 8e-6)).abs() < 1e-12);
        assert!((p.cost(&big) - 300_000.0 * 4e-6).abs() < 1e-12);
    }
}
