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
    // DESIGN STUDY: pictures for `snapshot.rs` are drawn as on kitty even
    // where the terminal cannot show them.
    let kitty = kitty || std::env::var_os("ATTACHE_TUI_FORCE_KITTY").is_some();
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

/// The terminal's answer to an OSC 10/11 query asked while the program
/// runs, picked out of the key events crossterm makes of it.
///
/// crossterm owns stdin once the program runs and has no parser for these
/// replies: `ESC ] 11 ; rgb:fafa/f4f4/f2f2 ESC \` arrives as Alt+`]`, the
/// characters one key each, and Alt+`\` (or Ctrl+G for a BEL). So a reply
/// is recognised as that run of keys — only while one is expected, only
/// when it starts with Alt+`]`, and only while every key so far could
/// still be a reply. Anything else is handed on unchanged, held keys
/// included, in order: a key the person typed must never be eaten
/// (`~/AGENTS.md` and this project's rule about keys). Mode 2031, which
/// would tell the program when the theme changes, cannot be used: crossterm
/// reads `CSI ? 997 ; 1 n` as the start of a sequence that never ends and
/// keeps swallowing the keys after it.
#[derive(Default)]
pub struct Replies {
    held: Vec<ratatui::crossterm::event::Event>,
    text: String,
    /// What is held began `ESC _`: a Kitty graphics reply, not a colour.
    image: bool,
}

#[derive(Debug, PartialEq)]
pub enum Reply {
    Pass(ratatui::crossterm::event::Event),
    /// 10 for the text colour, 11 for the background.
    Colour(u8, Rgb),
}

impl Replies {
    pub fn feed(&mut self, event: ratatui::crossterm::event::Event, expecting: bool) -> Vec<Reply> {
        use ratatui::crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
        let key = match &event {
            Event::Key(k) if k.kind == KeyEventKind::Press => Some((k.code, k.modifiers)),
            _ => None,
        };
        if self.held.is_empty() {
            if expecting && key == Some((KeyCode::Char(']'), KeyModifiers::ALT)) {
                self.held.push(event);
                return Vec::new();
            }
            // A Kitty graphics reply (`ESC _ G … ; … ESC \`) can come at any
            // time, not only while one is expected: the start-up query's
            // answer when it came late, and anything else's. Typed out as
            // keys it put `Gi=31;OK` into a chat page's composer (the owner,
            // 2026-12-12). A person's own Alt+_ is given back by the next key
            // that does not continue a reply, or by `flush` 50 ms on.
            if key == Some((KeyCode::Char('_'), KeyModifiers::ALT)) {
                self.image = true;
                self.held.push(event);
                return Vec::new();
            }
            return vec![Reply::Pass(event)];
        }
        match key {
            Some((KeyCode::Char('\\'), KeyModifiers::ALT)) if self.image => {
                let text = std::mem::take(&mut self.text);
                if text.starts_with('G') && text.contains(';') {
                    self.held.clear();
                    self.image = false;
                    return Vec::new();
                }
                self.held.push(event);
                self.give_back()
            }
            Some((KeyCode::Char(c), m)) if self.image && (m - KeyModifiers::SHIFT).is_empty() && could_be_image_reply(&format!("{}{c}", self.text)) => {
                self.text.push(c);
                self.held.push(event);
                Vec::new()
            }
            _ if self.image => {
                self.held.push(event);
                self.give_back()
            }
            Some((KeyCode::Char('\\'), KeyModifiers::ALT)) | Some((KeyCode::Char('g'), KeyModifiers::CONTROL)) => {
                let text = std::mem::take(&mut self.text);
                let parsed = text
                    .split_once(';')
                    .and_then(|(which, spec)| Some((which.parse::<u8>().ok()?, osc_colour(format!("x{spec}\x07").as_bytes(), b"x")?)));
                if let Some((which, rgb)) = parsed.filter(|(w, _)| *w == 10 || *w == 11) {
                    self.held.clear();
                    return vec![Reply::Colour(which, rgb)];
                }
                self.held.push(event);
                self.give_back()
            }
            Some((KeyCode::Char(c), m)) if (m - KeyModifiers::SHIFT).is_empty() && could_be_reply(&format!("{}{c}", self.text)) => {
                self.text.push(c);
                self.held.push(event);
                Vec::new()
            }
            _ => {
                self.held.push(event);
                self.give_back()
            }
        }
    }

    fn give_back(&mut self) -> Vec<Reply> {
        self.text.clear();
        self.image = false;
        std::mem::take(&mut self.held).into_iter().map(Reply::Pass).collect()
    }

    /// Whether keys are held, waiting to be told a reply from keys.
    pub fn holding(&self) -> bool {
        !self.held.is_empty()
    }

    /// Nothing more came: what is held was typed, and is given back. A
    /// terminal's reply arrives in one read, so a pause means a person.
    pub fn flush(&mut self) -> Vec<Reply> {
        self.give_back()
    }
}

/// Whether `text` could be the start of a Kitty graphics reply's body:
/// `G`, then keys and values (`i=31`) and, after `;`, a status (`OK`,
/// `ENOENT:…`).
fn could_be_image_reply(text: &str) -> bool {
    text.starts_with('G')
        && text.len() <= 200
        && text.chars().all(|c| c.is_ascii_alphanumeric() || "=,;:_- .".contains(c))
}

/// Whether `text` is the start of `1N;rgb:` followed by hex digits and
/// slashes.
fn could_be_reply(text: &str) -> bool {
    const HEAD: &str = "1?;rgb:";
    for (i, c) in text.chars().enumerate() {
        let ok = match HEAD.chars().nth(i) {
            Some('?') => c == '0' || c == '1',
            Some(h) => c == h,
            None => c.is_ascii_hexdigit() || c == '/',
        };
        if !ok || i > 40 {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    fn key(c: char, m: KeyModifiers) -> Event {
        Event::Key(KeyEvent::new(KeyCode::Char(c), m))
    }
    fn typed(text: &str) -> Vec<Event> {
        text.chars().map(|c| key(c, KeyModifiers::NONE)).collect()
    }
    fn reply(body: &str, end: Event) -> Vec<Event> {
        let mut v = vec![key(']', KeyModifiers::ALT)];
        v.extend(typed(body));
        v.push(end);
        v
    }
    fn run(events: Vec<Event>, expecting: bool) -> Vec<Reply> {
        let mut r = Replies::default();
        events.into_iter().flat_map(|e| r.feed(e, expecting)).collect()
    }

    #[test]
    fn a_reply_becomes_a_colour_and_nothing_else() {
        let out = run(reply("11;rgb:fafa/f4f4/f2f2", key('\\', KeyModifiers::ALT)), true);
        assert_eq!(out, vec![Reply::Colour(11, Rgb { r: 250, g: 244, b: 242 })]);
        let out = run(reply("10;rgb:29/24/2a", key('g', KeyModifiers::CONTROL)), true);
        assert_eq!(out, vec![Reply::Colour(10, Rgb { r: 0x29, g: 0x24, b: 0x2a })]);
    }

    #[test]
    fn keys_the_person_typed_all_come_through_in_order() {
        let cases: Vec<Vec<Event>> = vec![
            // Alt+] then ordinary typing.
            [vec![key(']', KeyModifiers::ALT)], typed("hello")].concat(),
            // Something that looks like a reply for a while, then is not.
            [vec![key(']', KeyModifiers::ALT)], typed("11;rgb:zz")].concat(),
            // A reply's text with the wrong ending.
            [vec![key(']', KeyModifiers::ALT)], typed("11;rgb:ff/ff/ff"), vec![Event::Key(KeyCode::Enter.into())]].concat(),
            // A terminator on something that does not parse.
            [vec![key(']', KeyModifiers::ALT)], typed("11;"), vec![key('\\', KeyModifiers::ALT)]].concat(),
            // A mouse event in the middle.
            [vec![key(']', KeyModifiers::ALT)], typed("1"), vec![Event::FocusLost], typed("x")].concat(),
            typed("plain text"),
        ];
        for events in cases {
            let out = run(events.clone(), true);
            let passed: Vec<Event> = out
                .into_iter()
                .map(|r| match r {
                    Reply::Pass(e) => e,
                    other => panic!("not a key: {other:?}"),
                })
                .collect();
            assert_eq!(passed, events);
        }
    }

    fn image_reply(body: &str) -> Vec<Event> {
        let mut v = vec![key('_', KeyModifiers::ALT)];
        v.extend(body.chars().map(|c| key(c, if c.is_ascii_uppercase() { KeyModifiers::SHIFT } else { KeyModifiers::NONE })));
        v.push(key('\\', KeyModifiers::ALT));
        v
    }

    #[test]
    fn a_late_image_reply_is_dropped_even_unasked() {
        let mut r = Replies::default();
        let mut out = Vec::new();
        for e in image_reply("Gi=31;OK").into_iter().chain(typed("hi")) {
            out.extend(r.feed(e, false));
        }
        assert_eq!(out, typed("hi").into_iter().map(Reply::Pass).collect::<Vec<_>>());
    }

    #[test]
    fn a_persons_alt_underscore_is_given_back() {
        let mut r = Replies::default();
        // Followed by a key that cannot continue a reply.
        let mut out = r.feed(key('_', KeyModifiers::ALT), false);
        assert!(out.is_empty() && r.holding());
        out.extend(r.feed(key('x', KeyModifiers::NONE), false));
        assert_eq!(out, vec![Reply::Pass(key('_', KeyModifiers::ALT)), Reply::Pass(key('x', KeyModifiers::NONE))]);
        // Alone: the pause gives it back.
        assert!(r.feed(key('_', KeyModifiers::ALT), false).is_empty());
        assert_eq!(r.flush(), vec![Reply::Pass(key('_', KeyModifiers::ALT))]);
        assert!(!r.holding());
    }

    #[test]
    fn nothing_is_held_when_no_reply_is_expected() {
        let events = reply("11;rgb:fafa/f4f4/f2f2", key('\\', KeyModifiers::ALT));
        let out = run(events.clone(), false);
        assert_eq!(out, events.into_iter().map(Reply::Pass).collect::<Vec<_>>());
    }
}
