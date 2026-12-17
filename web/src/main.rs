//! attache-web: the TUI in a browser.
//!
//! Each browser tab gets an attache-tui of its own on a pty, and the bytes
//! between the two cross a WebSocket untouched: what the TUI writes goes to
//! xterm.js, which parses and draws it; what xterm.js turns a key into goes
//! back down the pty. Nothing here knows what the TUI draws. The one thing a
//! byte stream cannot carry is the terminal's size, so that travels as a
//! text message beside it and becomes a `TIOCSWINSZ` on the pty.
//!
//! It listens on 127.0.0.1 unless told otherwise and has no TLS: another
//! machine reaches it through `ssh -L` (or a tunnel like it), which brings
//! its own encryption and login. `--listen 0.0.0.0` opens it to the network
//! for a quick try from a phone, in plain text, and says so when it starts. Since anything that reaches the socket can type into every
//! pane, three checks stand in front of the pty, each against a different
//! intruder: the Host header (a public site rebinding its name to
//! 127.0.0.1), the WebSocket's Origin (any page in the browser opening
//! `ws://127.0.0.1`), and a token (another local user or program).

mod pty;

use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::{SinkExt, StreamExt};

const DEFAULT_PORT: u16 = 7380;

/// Close codes the page tells apart (4000–4999 are the application's).
const CLOSE_EXITED: u16 = 4000;
const CLOSE_TOKEN: u16 = 4001;
const CLOSE_FAILED: u16 = 4002;

struct App {
    token: String,
    tui: PathBuf,
    tui_args: Vec<String>,
}

struct Args {
    listen: std::net::IpAddr,
    port: u16,
    tui: Option<PathBuf>,
    tui_args: Vec<String>,
    new_token: bool,
}

const USAGE: &str = "usage: attache-web [--listen ADDR] [--port N] [--tui PATH] [--new-token] [-- TUI-ARGS...]

Serves attache-tui to a browser on http://127.0.0.1:PORT (default 7380).
Open the address it prints, token included. From another machine:
  ssh -L 7380:127.0.0.1:7380 <this host>     then open the same address there.

  --listen ADDR  the address to listen on (default 127.0.0.1). 0.0.0.0
                 opens it to every network this machine is on, with no
                 TLS: the token, every key and every screen cross the
                 network in plain text
  --port N       the port to listen on
  --tui PATH     the attache-tui to run (default: next to this program,
                 then ~/.local/bin/attache-tui, then this repository's build)
  --new-token    replace the saved token; every open page has to be
                 opened again from the new address
  -- ARGS        passed to each attache-tui, e.g. `-- -L test` for a
                 throwaway tmux server";

fn parse_args() -> Result<Args, String> {
    let mut args = Args { listen: std::net::Ipv4Addr::LOCALHOST.into(), port: DEFAULT_PORT, tui: None, tui_args: Vec::new(), new_token: false };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--port" => {
                let v = it.next().ok_or("--port needs a number")?;
                args.port = v.parse().map_err(|_| format!("not a port: {v}"))?;
            }
            "--listen" => {
                let v = it.next().ok_or("--listen needs an address")?;
                args.listen = v.parse().map_err(|_| format!("not an IP address: {v}"))?;
            }
            "--tui" => args.tui = Some(PathBuf::from(it.next().ok_or("--tui needs a path")?)),
            "--new-token" => args.new_token = true,
            "--" => {
                args.tui_args = it.collect();
                break;
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}\n\n{USAGE}")),
        }
    }
    Ok(args)
}

/// attache-tui is started by its full path, never by name: a bare name
/// sends posix_spawnp through every PATH folder (AGENTS.md).
fn find_tui(given: Option<PathBuf>) -> Result<PathBuf, String> {
    if let Some(p) = given {
        return if p.is_file() { Ok(p) } else { Err(format!("no attache-tui at {}", p.display())) };
    }
    let mut tried = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            tried.push(dir.join("attache-tui"));
            // web/target/release/attache-web → tui/target/release/attache-tui
            if let Some(repo) = dir.ancestors().nth(3) {
                tried.push(repo.join("tui/target/release/attache-tui"));
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        tried.insert(1.min(tried.len()), Path::new(&home).join(".local/bin/attache-tui"));
    }
    for p in &tried {
        if p.is_file() {
            return Ok(p.clone());
        }
    }
    let list: Vec<String> = tried.iter().map(|p| format!("  {}", p.display())).collect();
    Err(format!("attache-tui not found; looked at:\n{}\nbuild it (tui/: cargo build --release) or pass --tui", list.join("\n")))
}

/// Kept between runs so a bookmarked address keeps working, in the same
/// place attache-host keeps the guard's own secrets, readable by the owner
/// alone.
fn load_token(renew: bool) -> Result<String, String> {
    let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
    let dir = Path::new(&home).join(".local/state/attache");
    let path = dir.join("web-token");
    if !renew {
        if let Ok(mut f) = std::fs::File::open(&path) {
            let mut s = String::new();
            let _ = f.read_to_string(&mut s);
            let s = s.trim().to_string();
            if s.len() >= 32 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Ok(s);
            }
        }
    }
    let mut raw = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut raw))
        .map_err(|e| format!("reading /dev/urandom: {e}"))?;
    let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let tmp = dir.join("web-token.new");
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| format!("{}: {e}", tmp.display()))?;
    // `mode` applies only when the file is created; a leftover from an
    // earlier failed run keeps whatever it had.
    let _ = f.set_permissions(std::fs::Permissions::from_mode(0o600));
    f.write_all(token.as_bytes()).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(token)
}

#[tokio::main]
async fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let setup = find_tui(args.tui).and_then(|tui| load_token(args.new_token).map(|t| (tui, t)));
    let (tui, token) = match setup {
        Ok(v) => v,
        Err(e) => {
            eprintln!("attache-web: {e}");
            std::process::exit(1);
        }
    };
    let listener = match tokio::net::TcpListener::bind((args.listen, args.port)).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("attache-web: cannot listen on {}:{}: {e}", args.listen, args.port);
            std::process::exit(1);
        }
    };
    eprintln!("attache-web: running {}", tui.display());
    if !args.listen.is_loopback() {
        eprintln!(
            "attache-web: WARNING: listening on {} with no TLS. Anyone on the same network can read\n\
             the token, every key and every screen, and with the token type into every pane.\n\
             Stop it when you are done.",
            args.listen
        );
    }
    println!("Open http://127.0.0.1:{}/#token={token}", args.port);
    if !args.listen.is_loopback() {
        println!("From another device, put this machine's address on that network in place of 127.0.0.1.");
    }

    let app = Arc::new(App { token, tui, tui_args: args.tui_args });
    let router = Router::new()
        .route("/", get(index))
        .route("/assets/{name}", get(asset))
        .route("/ws", get(ws))
        .with_state(app);
    if let Err(e) = axum::serve(listener, router).await {
        eprintln!("attache-web: {e}");
        std::process::exit(1);
    }
}

/// The Host header is `localhost` or an IP address, whatever the port:
/// through `ssh -L 9000:127.0.0.1:7380` the browser says `127.0.0.1:9000`,
/// and a phone on the network says this machine's address. What it must
/// never be is a domain name: a page that rebinds its own domain to this
/// machine still sends that domain here, and that is the attack this stops.
fn local_host(headers: &HeaderMap) -> Option<String> {
    let host = headers.get(header::HOST)?.to_str().ok()?;
    let name = match host.rfind(':') {
        Some(i) if !host.ends_with(']') => &host[..i],
        _ => host,
    };
    let bare = name.strip_prefix('[').and_then(|n| n.strip_suffix(']')).unwrap_or(name);
    (name == "localhost" || bare.parse::<std::net::IpAddr>().is_ok()).then(|| host.to_string())
}

fn forbidden() -> Response {
    (StatusCode::FORBIDDEN, "attache-web answers only to an IP address or localhost\n").into_response()
}

/// The page is no secret — it is a terminal and nothing else. The token
/// rides in the address's fragment, which the browser never sends to a
/// server or puts in a Referer, and the page hands it over the WebSocket.
async fn index(headers: HeaderMap) -> Response {
    if local_host(&headers).is_none() {
        return forbidden();
    }
    (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-store")],
        include_str!("../assets/index.html"),
    )
        .into_response()
}

async fn asset(headers: HeaderMap, axum::extract::Path(name): axum::extract::Path<String>) -> Response {
    if local_host(&headers).is_none() {
        return forbidden();
    }
    let (body, kind): (&'static [u8], &str) = match name.as_str() {
        "app.js" => (include_bytes!("../assets/app.js"), "text/javascript"),
        "xterm.js" => (include_bytes!("../assets/vendor/xterm.js"), "text/javascript"),
        "xterm.css" => (include_bytes!("../assets/vendor/xterm.css"), "text/css"),
        "addon-fit.js" => (include_bytes!("../assets/vendor/addon-fit.js"), "text/javascript"),
        "addon-image.js" => (include_bytes!("../assets/vendor/addon-image.js"), "text/javascript"),
        "addon-clipboard.js" => (include_bytes!("../assets/vendor/addon-clipboard.js"), "text/javascript"),
        "addon-unicode11.js" => (include_bytes!("../assets/vendor/addon-unicode11.js"), "text/javascript"),
        "addon-webgl.js" => (include_bytes!("../assets/vendor/addon-webgl.js"), "text/javascript"),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    ([(header::CONTENT_TYPE, kind)], body).into_response()
}

async fn ws(State(app): State<Arc<App>>, headers: HeaderMap, up: WebSocketUpgrade) -> Response {
    let Some(host) = local_host(&headers) else { return forbidden() };
    // Browsers always send Origin on a WebSocket, and a page cannot forge
    // it; only this server's own page may open one.
    let origin = headers.get(header::ORIGIN).and_then(|o| o.to_str().ok()).unwrap_or("");
    if origin != format!("http://{host}") {
        return (StatusCode::FORBIDDEN, "cross-origin WebSocket refused\n").into_response();
    }
    up.on_upgrade(move |socket| session(socket, app))
}

fn same_secret(a: &str, b: &str) -> bool {
    // No early exit on the first differing byte.
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn parse_resize(text: &str) -> Option<(u16, u16)> {
    let mut w = text.strip_prefix("resize ")?.split(' ');
    let cols = w.next()?.parse().ok()?;
    let rows = w.next()?.parse().ok()?;
    Some((cols, rows))
}

async fn close(socket: &mut WebSocket, code: u16, reason: &str) {
    let _ = socket.send(Message::Close(Some(CloseFrame { code, reason: reason.into() }))).await;
}

/// The next text message, within the time a page that just opened needs to
/// send it.
async fn next_text(socket: &mut WebSocket) -> Option<String> {
    let msg = tokio::time::timeout(Duration::from_secs(10), socket.recv()).await.ok()??.ok()?;
    match msg {
        Message::Text(t) => Some(t.as_str().to_string()),
        _ => None,
    }
}

async fn session(mut socket: WebSocket, app: Arc<App>) {
    // The page sends `auth <token>` and then `resize <cols> <rows>` before
    // anything else; the TUI is started only after both, so its first look
    // at its terminal already sees the browser's size.
    let authed = next_text(&mut socket)
        .await
        .and_then(|t| t.strip_prefix("auth ").map(|s| same_secret(s, &app.token)))
        .unwrap_or(false);
    if !authed {
        close(&mut socket, CLOSE_TOKEN, "token").await;
        return;
    }
    let Some((cols, rows)) = next_text(&mut socket).await.as_deref().and_then(parse_resize) else {
        close(&mut socket, CLOSE_FAILED, "no size").await;
        return;
    };
    let spawned = match pty::spawn(&app.tui, &app.tui_args, cols, rows) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("attache-web: starting {}: {e}", app.tui.display());
            close(&mut socket, CLOSE_FAILED, "attache-tui could not be started").await;
            return;
        }
    };
    let pty::Spawned { pty, mut output, input } = spawned;
    eprintln!("attache-web: tab opened, attache-tui pid {}", pty.pid);

    let (mut tx, mut rx) = socket.split();
    let mut tui_exited = false;
    loop {
        tokio::select! {
            out = output.recv() => match out {
                Some(bytes) => {
                    if tx.send(Message::Binary(bytes.into())).await.is_err() {
                        break;
                    }
                }
                None => {
                    tui_exited = true;
                    let _ = tx.send(Message::Close(Some(CloseFrame {
                        code: CLOSE_EXITED,
                        reason: "attache-tui exited".into(),
                    }))).await;
                    break;
                }
            },
            msg = rx.next() => match msg {
                Some(Ok(Message::Binary(b))) => {
                    let _ = input.send(b.to_vec());
                }
                Some(Ok(Message::Text(t))) => {
                    if let Some((c, r)) = parse_resize(t.as_str()) {
                        pty.resize(c, r);
                    }
                }
                Some(Ok(_)) => {}
                Some(Err(_)) | None => break,
            },
        }
    }
    drop(input);
    if tui_exited {
        eprintln!("attache-web: attache-tui pid {} exited", pty.pid);
        return;
    }
    // The tab went away: what a terminal does when its tab is closed —
    // SIGHUP, which ends the TUI and with it its own `tmux attach`, while
    // tmux and every agent in it keep running. SIGKILL only if it is still
    // there five seconds later.
    eprintln!("attache-web: tab closed, ending attache-tui pid {}", pty.pid);
    pty.signal(libc::SIGHUP);
    tokio::spawn(async move {
        // Keeps `output` alive so the reader thread is never stuck on a
        // full channel while the TUI writes its last frame.
        let drain = async { while output.recv().await.is_some() {} };
        if tokio::time::timeout(Duration::from_secs(5), drain).await.is_err() && !pty.exited() {
            eprintln!("attache-web: attache-tui pid {} outlived SIGHUP by 5 s; SIGKILL", pty.pid);
            pty.signal(libc::SIGKILL);
        } else {
            eprintln!("attache-web: attache-tui pid {} ended", pty.pid);
        }
    });
}
