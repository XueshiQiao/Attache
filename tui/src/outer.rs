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
    /// How a picture can be shown.
    pub graphics: Graphics,
    /// One cell in pixels, when the terminal said (`CSI 16 t`).
    pub cell_px: Option<(u16, u16)>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Graphics {
    /// The kitty graphics protocol: Ghostty, kitty, WezTerm — asked, not
    /// guessed from a name, so it holds over ssh where TERM_PROGRAM is not
    /// passed on.
    Kitty,
    /// iTerm2's inline images (OSC 1337).
    Iterm,
    /// Neither: pictures drawn in half-block characters, two pixels a cell,
    /// which every terminal can show (Terminal.app).
    Blocks,
}

/// Must be called in raw mode, before anything else reads stdin.
pub fn probe() -> Outer {
    let mut out = std::io::stdout();
    // DA1 last: every terminal answers it, so its reply marks the end of the
    // answers and no timeout has to be waited out on a terminal that ignores
    // the colour queries.
    // The kitty graphics query asks for a 1x1 picture to be checked, not
    // shown; a terminal without the protocol ignores it.
    let _ = out.write_all(b"\x1b]10;?\x1b\\\x1b]11;?\x1b\\\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[16t\x1b[c");
    let _ = out.flush();
    let reply = read_until_da1(Duration::from_millis(500));

    let foreground = osc_colour(&reply, b"\x1b]10;");
    let background = osc_colour(&reply, b"\x1b]11;");
    let env = |k: &str| std::env::var(k).unwrap_or_default();
    let term_program = env("TERM_PROGRAM");
    let truecolor = matches!(env("COLORTERM").as_str(), "truecolor" | "24bit")
        || matches!(term_program.as_str(), "ghostty" | "iTerm.app" | "WezTerm" | "vscode" | "attache-web")
        || env("TERM").contains("ghostty")
        || env("TERM").contains("kitty");
    let kitty = reply.windows(9).any(|w| w == b"_Gi=31;OK");
    // attache-web names itself: xterm.js in a browser cannot be asked, and
    // its image addon draws iTerm2's OSC 1337 (web/assets/app.js).
    let iterm = term_program == "iTerm.app" || env("LC_TERMINAL") == "iTerm2" || term_program == "attache-web";
    let graphics = if kitty {
        Graphics::Kitty
    } else if iterm {
        Graphics::Iterm
    } else {
        Graphics::Blocks
    };
    let cell_px = cell_size(&reply);
    Outer {
        graphics,
        cell_px,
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

/// `ESC [ 6 ; height ; width t`
fn cell_size(buf: &[u8]) -> Option<(u16, u16)> {
    let start = buf.windows(4).position(|w| w == b"\x1b[6;")? + 4;
    let rest = &buf[start..];
    let end = rest.iter().position(|b| *b == b't')?;
    let text = std::str::from_utf8(&rest[..end]).ok()?;
    let (h, w) = text.split_once(';')?;
    let (h, w) = (h.parse::<u16>().ok()?, w.parse::<u16>().ok()?);
    (h > 0 && w > 0).then_some((w, h))
}

pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0;
    for b in text.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\n' | b'\r' | b' ' => continue,
            _ => return None,
        } as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}
