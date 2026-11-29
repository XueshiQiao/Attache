//! What the terminal this program runs in can do, asked once at startup.
//!
//! Everything degrades: a terminal that answers nothing gets 256 colours and
//! a dark-on-light guess, and still works.

use std::io::Write;
use std::time::{Duration, Instant};

use alacritty_terminal::vte::ansi::Rgb;

pub struct Outer {
    pub foreground: Rgb,
    pub background: Rgb,
    /// Whether the terminal answered OSC 10/11 at all.
    pub answered_colours: bool,
    pub truecolor: bool,
    /// Terminal.app, where OSC 52 is not honoured and pbcopy is the fallback.
    pub apple_terminal: bool,
}

/// Must be called in raw mode, before anything else reads stdin.
pub fn probe() -> Outer {
    let mut out = std::io::stdout();
    // DA1 last: every terminal answers it, so its reply marks the end of the
    // answers and no timeout has to be waited out on a terminal that ignores
    // the colour queries.
    let _ = out.write_all(b"\x1b]10;?\x1b\\\x1b]11;?\x1b\\\x1b[c");
    let _ = out.flush();
    let reply = read_until_da1(Duration::from_millis(500));

    let foreground = osc_colour(&reply, b"\x1b]10;");
    let background = osc_colour(&reply, b"\x1b]11;");
    let env = |k: &str| std::env::var(k).unwrap_or_default();
    let term_program = env("TERM_PROGRAM");
    let truecolor = matches!(env("COLORTERM").as_str(), "truecolor" | "24bit")
        || matches!(term_program.as_str(), "ghostty" | "iTerm.app" | "WezTerm" | "vscode")
        || env("TERM").contains("ghostty")
        || env("TERM").contains("kitty");
    Outer {
        answered_colours: foreground.is_some() && background.is_some(),
        foreground: foreground.unwrap_or(Rgb { r: 0, g: 0, b: 0 }),
        background: background.unwrap_or(Rgb { r: 255, g: 255, b: 255 }),
        truecolor,
        apple_terminal: term_program == "Apple_Terminal",
    }
}

fn read_until_da1(limit: Duration) -> Vec<u8> {
    let start = Instant::now();
    let mut buf = Vec::new();
    loop {
        let left = limit.saturating_sub(start.elapsed());
        if left.is_zero() || has_da1(&buf) {
            return buf;
        }
        let mut pfd = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
        let ready = unsafe { libc::poll(&mut pfd, 1, left.as_millis() as i32) };
        if ready <= 0 {
            return buf;
        }
        let mut chunk = [0u8; 512];
        let n = unsafe { libc::read(0, chunk.as_mut_ptr().cast(), chunk.len()) };
        if n <= 0 {
            return buf;
        }
        buf.extend_from_slice(&chunk[..n as usize]);
    }
}

/// `ESC [ ? … c`
fn has_da1(buf: &[u8]) -> bool {
    let mut from = 0;
    while let Some(p) = buf[from..].windows(3).position(|w| w == b"\x1b[?") {
        let after = &buf[from + p + 3..];
        if let Some(q) = after.iter().position(|b| !(b.is_ascii_digit() || *b == b';')) {
            if after[q] == b'c' {
                return true;
            }
        }
        from += p + 3;
    }
    false
}

/// `ESC ] 11 ; rgb:RRRR/GGGG/BBBB` followed by BEL or ST. Each channel may
/// have one to four hex digits; it is scaled, not truncated.
fn osc_colour(buf: &[u8], prefix: &[u8]) -> Option<Rgb> {
    let start = buf.windows(prefix.len()).position(|w| w == prefix)? + prefix.len();
    let rest = &buf[start..];
    let end = rest.iter().position(|b| *b == 0x07 || *b == 0x1b)?;
    let text = std::str::from_utf8(&rest[..end]).ok()?;
    let spec = text.strip_prefix("rgb:")?;
    let channels: Vec<u8> = spec
        .split('/')
        .map(|part| {
            let value = u32::from_str_radix(part, 16).ok()?;
            let max = (1u32 << (4 * part.len() as u32)) - 1;
            (part.len() >= 1 && part.len() <= 4).then(|| (value * 255 / max) as u8)
        })
        .collect::<Option<_>>()?;
    match channels[..] {
        [r, g, b] => Some(Rgb { r, g, b }),
        _ => None,
    }
}

pub fn base64(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(TABLE[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}
