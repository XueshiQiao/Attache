//! Turning what the outer terminal reported back into the bytes `tmux attach`
//! expects — xterm's encoding, adjusted for the modes tmux has set on the
//! embedded emulator (application cursor keys, mouse reporting, bracketed
//! paste).

use alacritty_terminal::term::TermMode;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};

pub fn key(event: &KeyEvent, mode: TermMode) -> Option<Vec<u8>> {
    if event.kind == KeyEventKind::Release {
        return None;
    }
    let m = event.modifiers;
    // Cmd with a key the terminal kept no binding for (Cmd+A, once
    // Ghostty's select_all is unbound so the chat page's draft can have
    // it): nothing, as Ghostty itself sends for Cmd keys to a program that
    // has not asked for the kitty protocol. Encoded without the modifier,
    // Cmd+A would type an `a` into the agent.
    if m.intersects(KeyModifiers::SUPER | KeyModifiers::HYPER | KeyModifiers::META) {
        return None;
    }
    let alt = m.contains(KeyModifiers::ALT);
    let ctrl = m.contains(KeyModifiers::CONTROL);
    let shift = m.contains(KeyModifiers::SHIFT);
    // xterm's modifier parameter: 1 + shift + 2·alt + 4·ctrl.
    let param = 1 + shift as u8 + 2 * alt as u8 + 4 * ctrl as u8;
    let mut out = Vec::new();
    let esc_if_alt = |out: &mut Vec<u8>| {
        if alt {
            out.push(0x1b);
        }
    };
    match event.code {
        KeyCode::Char(c) => {
            esc_if_alt(&mut out);
            match ctrl.then(|| control_byte(c)).flatten() {
                Some(b) => out.push(b),
                None => push_char(&mut out, c),
            }
        }
        // A legacy terminal has no byte for Shift+Enter or Ctrl+Enter: both
        // are CR, and Shift+Enter is what Claude Code reads as "new line".
        // CSI u carries the modifier, and tmux accepts it from its client and
        // passes it on in the pane's own format (`extended-keys`).
        KeyCode::Enter if shift || ctrl => out.extend_from_slice(format!("\x1b[13;{param}u").as_bytes()),
        KeyCode::Enter => {
            esc_if_alt(&mut out);
            out.push(b'\r');
        }
        KeyCode::Tab if ctrl => out.extend_from_slice(format!("\x1b[9;{param}u").as_bytes()),
        KeyCode::Tab if shift => out.extend_from_slice(b"\x1b[Z"),
        KeyCode::Tab => {
            esc_if_alt(&mut out);
            out.push(b'\t');
        }
        KeyCode::BackTab => out.extend_from_slice(b"\x1b[Z"),
        KeyCode::Backspace => {
            esc_if_alt(&mut out);
            out.push(if ctrl { 0x08 } else { 0x7f });
        }
        KeyCode::Esc => {
            esc_if_alt(&mut out);
            out.push(0x1b);
        }
        KeyCode::Up => cursor_key(&mut out, b'A', param, mode),
        KeyCode::Down => cursor_key(&mut out, b'B', param, mode),
        KeyCode::Right => cursor_key(&mut out, b'C', param, mode),
        KeyCode::Left => cursor_key(&mut out, b'D', param, mode),
        KeyCode::Home => cursor_key(&mut out, b'H', param, mode),
        KeyCode::End => cursor_key(&mut out, b'F', param, mode),
        KeyCode::Insert => tilde(&mut out, 2, param),
        KeyCode::Delete => tilde(&mut out, 3, param),
        KeyCode::PageUp => tilde(&mut out, 5, param),
        KeyCode::PageDown => tilde(&mut out, 6, param),
        KeyCode::F(n @ 1..=4) => {
            let letter = b"PQRS"[n as usize - 1];
            if param == 1 {
                out.extend_from_slice(&[0x1b, b'O', letter]);
            } else {
                out.extend_from_slice(format!("\x1b[1;{param}").as_bytes());
                out.push(letter);
            }
        }
        KeyCode::F(n @ 5..=12) => {
            const CODES: [u8; 8] = [15, 17, 18, 19, 20, 21, 23, 24];
            tilde(&mut out, CODES[n as usize - 5], param);
        }
        _ => return None,
    }
    Some(out)
}

fn push_char(out: &mut Vec<u8>, c: char) {
    let mut buf = [0u8; 4];
    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
}

/// The C0 byte a Ctrl chord produces on a legacy terminal. crossterm reports
/// 0x1c–0x1f as Ctrl+4…7, so both spellings are mapped.
pub fn control_byte(c: char) -> Option<u8> {
    Some(match c {
        'a'..='z' => c as u8 - b'a' + 1,
        'A'..='Z' => c as u8 - b'A' + 1,
        '@' | ' ' | '2' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '7' | '/' => 0x1f,
        '?' | '8' => 0x7f,
        _ => return None,
    })
}

fn cursor_key(out: &mut Vec<u8>, letter: u8, param: u8, mode: TermMode) {
    if param == 1 {
        let intro = if mode.contains(TermMode::APP_CURSOR) { b'O' } else { b'[' };
        out.extend_from_slice(&[0x1b, intro, letter]);
    } else {
        out.extend_from_slice(format!("\x1b[1;{param}").as_bytes());
        out.push(letter);
    }
}

fn tilde(out: &mut Vec<u8>, code: u8, param: u8) {
    if param == 1 {
        out.extend_from_slice(format!("\x1b[{code}~").as_bytes());
    } else {
        out.extend_from_slice(format!("\x1b[{code};{param}~").as_bytes());
    }
}

/// A mouse event at `col`, `row` of the content half (0-based), encoded the
/// way the program in it asked for. None when it asked for no mouse at all or
/// not for this kind of event.
pub fn mouse(kind: MouseEventKind, col: u16, row: u16, mods: KeyModifiers, mode: TermMode) -> Option<Vec<u8>> {
    if !mode.intersects(TermMode::MOUSE_MODE) {
        return None;
    }
    let button = |b: MouseButton| match b {
        MouseButton::Left => 0u32,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    };
    let (mut code, release) = match kind {
        MouseEventKind::Down(b) => (button(b), false),
        MouseEventKind::Up(b) => (button(b), true),
        MouseEventKind::Drag(b) => {
            if !mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) {
                return None;
            }
            (button(b) + 32, false)
        }
        MouseEventKind::Moved => {
            if !mode.contains(TermMode::MOUSE_MOTION) {
                return None;
            }
            (35, false)
        }
        MouseEventKind::ScrollUp => (64, false),
        MouseEventKind::ScrollDown => (65, false),
        MouseEventKind::ScrollLeft => (66, false),
        MouseEventKind::ScrollRight => (67, false),
    };
    if mods.contains(KeyModifiers::SHIFT) {
        code += 4;
    }
    if mods.contains(KeyModifiers::ALT) {
        code += 8;
    }
    if mods.contains(KeyModifiers::CONTROL) {
        code += 16;
    }
    let (x, y) = (col as u32 + 1, row as u32 + 1);
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if release { 'm' } else { 'M' };
        return Some(format!("\x1b[<{code};{x};{y}{end}").into_bytes());
    }
    // The original X10 form: one byte per value, 32 added, so nothing past
    // column 223 can be said at all.
    if x > 223 || y > 223 {
        return None;
    }
    if release {
        code = (code & !3) | 3;
    }
    Some(vec![0x1b, b'[', b'M', (32 + code) as u8, (32 + x) as u8, (32 + y) as u8])
}

pub fn paste(text: &str, mode: TermMode) -> Vec<u8> {
    // A terminal sends Return as CR; a pasted LF would reach a shell as Ctrl-J.
    let body = text.replace("\r\n", "\r").replace('\n', "\r");
    if mode.contains(TermMode::BRACKETED_PASTE) {
        // The closing marker inside the text would end the paste early and
        // run the rest as typed keys.
        let body = body.replace("\x1b[201~", "");
        format!("\x1b[200~{body}\x1b[201~").into_bytes()
    } else {
        body.into_bytes()
    }
}
