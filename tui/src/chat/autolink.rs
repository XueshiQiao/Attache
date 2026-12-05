//! Web addresses and absolute paths in a reply's prose and inline code,
//! made clickable without the agent having written them as a Markdown link.
//! The Mac app's `AutoLink.swift` holds the same rules and the same cases;
//! change them together.
//!
//! The rules lean towards not linking. A missed link is text the person can
//! still select; a false one is an underline on something that is not a
//! link, in every reply, with a click that does nothing.
//!
//! - An address starts with `http://` or `https://`, not straight after a
//!   letter or digit, and runs over ASCII only (RFC 3986 addresses are
//!   ASCII), so `见http://x.com/再看` stops at 再. A privacy guard
//!   placeholder inside it (`http://⟦ip:7f3a9c⟧:5203/`) is part of it.
//! - A path starts with `/` or `~/` at the start of a word, and needs two
//!   folders' worth of name for `/` (`/tmp/a`, not `/compact`, `/tmp` or
//!   the ` / ` in `45 帧 / 1.50 秒`). Paths are not ASCII by nature, so it
//!   runs over any letter and stops at whitespace and CJK punctuation.
//! - Both lose trailing sentence punctuation, and a closing bracket that
//!   nothing in the match opened.

use std::ops::Range;

use ratatui::style::{Color, Modifier};

use super::text::{Run, Target, tokens};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Url,
    Path,
}

pub fn find(text: &str) -> Vec<(Range<usize>, Kind)> {
    let toks = tokens(text);
    let token_end = |at: usize| toks.iter().find(|r| r.start == at).map(|r| r.end);
    let mut out = Vec::new();
    let mut prev: Option<char> = None;
    let mut i = 0;
    while i < text.len() {
        if let Some(end) = url_at(text, i, prev, &token_end) {
            out.push((i..end, Kind::Url));
            prev = text[..end].chars().next_back();
            i = end;
            continue;
        }
        if let Some(end) = path_at(text, i, prev, &token_end) {
            out.push((i..end, Kind::Path));
            prev = text[..end].chars().next_back();
            i = end;
            continue;
        }
        let c = text[i..].chars().next().unwrap();
        prev = Some(c);
        i += c.len_utf8();
    }
    out
}

fn url_at(text: &str, i: usize, prev: Option<char>, token_end: &dyn Fn(usize) -> Option<usize>) -> Option<usize> {
    if prev.is_some_and(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let bytes = &text.as_bytes()[i..];
    let has = |scheme: &str| bytes.len() >= scheme.len() && bytes[..scheme.len()].eq_ignore_ascii_case(scheme.as_bytes());
    let scheme = if has("https://") {
        8
    } else if has("http://") {
        7
    } else {
        return None;
    };
    let mut j = i + scheme;
    while j < text.len() {
        if let Some(end) = token_end(j) {
            j = end;
            continue;
        }
        let c = text[j..].chars().next().unwrap();
        if !c.is_ascii_graphic() || matches!(c, '<' | '>' | '"' | '\'' | '`') {
            break;
        }
        j += 1;
    }
    let end = i + trim(&text[i..j]);
    let host = &text[i + scheme..end.max(i + scheme)];
    (!host.is_empty() && !host.starts_with('/')).then_some(end)
}

fn path_at(text: &str, i: usize, prev: Option<char>, token_end: &dyn Fn(usize) -> Option<usize>) -> Option<usize> {
    if let Some(c) = prev {
        let starts_word = c.is_whitespace()
            || !c.is_ascii() && !c.is_alphanumeric()
            || !c.is_ascii() && is_cjk_letter(c)
            || matches!(c, '(' | '[' | '{' | '<' | '"' | '\'' | '`' | ':' | ',' | ';' | '=');
        if !starts_word {
            return None;
        }
    }
    let rest = &text[i..];
    let lead = if rest.starts_with("~/") {
        2
    } else if rest.starts_with('/') && !rest[1..].starts_with(['/', ' ']) {
        1
    } else {
        return None;
    };
    let mut j = i + lead;
    while j < text.len() {
        if let Some(end) = token_end(j) {
            j = end;
            continue;
        }
        let c = text[j..].chars().next().unwrap();
        if stops_path(c) {
            break;
        }
        j += c.len_utf8();
    }
    let end = i + trim(&text[i..j]);
    let names = text[i + lead..end.max(i + lead)].split('/').filter(|s| !s.is_empty()).count();
    let needed = if lead == 2 { 1 } else { 2 };
    (names >= needed).then_some(end)
}

/// A letter of a script written without spaces, after which a path may
/// begin (`保存在/tmp/a/b`).
fn is_cjk_letter(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF)
}

fn stops_path(c: char) -> bool {
    if c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | '"' | '\'' | '`' | '|') {
        return true;
    }
    let u = c as u32;
    // CJK punctuation, fullwidth punctuation, and general punctuation
    // (dashes, curly quotes, the ellipsis).
    (0x3000..=0x303F).contains(&u) || (0xFF00..=0xFF65).contains(&u) && !c.is_alphanumeric() || (0x2010..=0x205E).contains(&u)
}

/// The length of `s` without the punctuation that ends the sentence it sits
/// in: `.,;:!?` and quotes, and a closing bracket the match never opened.
fn trim(s: &str) -> usize {
    let mut end = s.len();
    loop {
        let Some(c) = s[..end].chars().next_back() else { return end };
        let cut = match c {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"' => true,
            ')' | ']' | '}' | '>' => {
                let open = match c {
                    ')' => '(',
                    ']' => '[',
                    '}' => '{',
                    _ => '<',
                };
                let body = &s[..end];
                body.matches(open).count() < body.matches(c).count()
            }
            _ => false,
        };
        if !cut {
            return end;
        }
        end -= c.len_utf8();
    }
}

/// `runs` with every address and path in them marked as a link. Only runs
/// that are plain text — no target yet, part of what was said — are looked
/// in, and a match never crosses into a run of another style, so a code
/// span next to prose is read on its own.
pub fn apply(runs: Vec<Run>, accent: Color) -> Vec<Run> {
    let mut out = Vec::with_capacity(runs.len());
    let mut i = 0;
    while i < runs.len() {
        let plain = |r: &Run| r.target.is_none() && r.copy;
        if !plain(&runs[i]) {
            out.push(runs[i].clone());
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < runs.len() && plain(&runs[j]) && runs[j].style == runs[i].style {
            j += 1;
        }
        let joined: String = runs[i..j].iter().map(|r| r.text.as_str()).collect();
        let found = find(&joined);
        if found.is_empty() {
            out.extend_from_slice(&runs[i..j]);
            i = j;
            continue;
        }
        // Inline code keeps its own colour and only gains the underline.
        let style = runs[i].style;
        let linked = if style.bg.is_some() { style } else { style.fg(accent) }.add_modifier(Modifier::UNDERLINED);
        let mut offset = 0;
        let mut f = 0;
        for run in &runs[i..j] {
            let (start, end) = (offset, offset + run.text.len());
            offset = end;
            let mut at = start;
            while at < end {
                while f < found.len() && found[f].0.end <= at {
                    f += 1;
                }
                let (cut, target) = match found.get(f) {
                    Some((r, kind)) if r.start <= at => {
                        let text = joined[r.clone()].to_string();
                        (r.end.min(end), Some(if *kind == Kind::Url { Target::Link(text) } else { Target::OpenFile(text) }))
                    }
                    Some((r, _)) if r.start < end => (r.start, None),
                    _ => (end, None),
                };
                let piece = joined[at..cut].to_string();
                out.push(match target {
                    Some(t) => Run { text: piece, style: linked, target: Some(t), copy: true },
                    None => Run { text: piece, ..run.clone() },
                });
                at = cut;
            }
        }
        i = j;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cases `Tools/AutoLinkCheck` holds for the Mac app: the text, and
    /// what must come out of it as links.
    pub const CASES: &[(&str, &[&str])] = &[
        ("你可以在 http://localhost:5203/?import=project 再看一遍", &["http://localhost:5203/?import=project"]),
        ("see https://example.com/a_b-c?x=1&y=2#top.", &["https://example.com/a_b-c?x=1&y=2#top"]),
        ("(https://example.com/wiki/Foo_(bar))", &["https://example.com/wiki/Foo_(bar)"]),
        ("(see https://example.com/x)", &["https://example.com/x"]),
        ("见http://x.com/再看", &["http://x.com/"]),
        ("打开 https://example.com/a，然后", &["https://example.com/a"]),
        ("HTTPS://EXAMPLE.COM/", &["HTTPS://EXAMPLE.COM/"]),
        ("http://⟦ip:7f3a9c⟧:5203/ 打开", &["http://⟦ip:7f3a9c⟧:5203/"]),
        ("xhttp://example.com", &[]),
        ("http:// nothing", &[]),
        ("http:///path", &[]),
        ("<https://example.com/a>", &["https://example.com/a"]),
        ("'https://example.com/q'", &["https://example.com/q"]),
        ("写到了 /Users/tester/Screenshots/a b.png 里", &["/Users/tester/Screenshots/a"]),
        ("保存在 /tmp/out/文档.md。", &["/tmp/out/文档.md"]),
        ("保存在/tmp/out/x.md", &["/tmp/out/x.md"]),
        ("at /src/main.rs:12:5, then", &["/src/main.rs:12:5"]),
        ("in ~/Code/Attache/tui", &["~/Code/Attache/tui"]),
        ("~/notes", &["~/notes"]),
        ("run /compact now", &[]),
        ("cd /tmp", &[]),
        ("cd /tmp/", &[]),
        ("45 帧 / 1.50 秒", &[]),
        ("and/or, TCP/IP, 12/05/2026, km/h", &[]),
        ("src/config/url.zig and ./a/b and ../c/d", &[]),
        ("// a comment /a/b", &["/a/b"]),
        ("--out=/tmp/a/b", &["/tmp/a/b"]),
        ("（/opt/homebrew/bin）", &["/opt/homebrew/bin"]),
        ("「/var/log/x」", &["/var/log/x"]),
        ("“/a/b”", &["/a/b"]),
        ("example.com/a/b", &[]),
        ("both http://a.io/x and /b/c/d", &["http://a.io/x", "/b/c/d"]),
    ];

    #[test]
    fn cases() {
        let mut failed = Vec::new();
        for (text, want) in CASES {
            let got: Vec<&str> = find(text).into_iter().map(|(r, _)| &text[r]).collect();
            if got != *want {
                failed.push(format!("{text:?}: got {got:?}, want {want:?}"));
            }
        }
        assert!(failed.is_empty(), "{}", failed.join("\n"));
    }

    #[test]
    fn apply_marks_only_plain_runs_and_keeps_boundaries() {
        use ratatui::style::Style;
        let code = Style::new().bg(Color::Black);
        let runs = vec![
            Run::new("open ", Style::new()),
            Run::new("http://localhost:5203/", code),
            Run::new(" or ", Style::new()),
            Run::new("/a/b/c", Style::new()).on(Target::Link("elsewhere".into())),
            Run::new("\n", Style::new()),
        ];
        let out = apply(runs, Color::Blue);
        let texts: Vec<&str> = out.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, ["open ", "http://localhost:5203/", " or ", "/a/b/c", "\n"]);
        assert_eq!(out[1].target, Some(Target::Link("http://localhost:5203/".into())));
        assert_eq!(out[1].style.bg, Some(Color::Black));
        assert!(out[1].style.add_modifier.contains(Modifier::UNDERLINED));
        assert_eq!(out[3].target, Some(Target::Link("elsewhere".into())));
        assert_eq!(out[0].target, None);
    }

    /// The reply that asked for this, through the whole renderer: the
    /// address in inline code and the path in prose come out clickable, and
    /// the Markdown link keeps its own target.
    #[test]
    fn through_the_markdown_renderer() {
        use ratatui::style::Style;
        let values = std::collections::HashMap::new();
        let mut g = super::super::text::Ctx::new(&values, super::super::text::Paint::new(alacritty_terminal::vte::ansi::Rgb { r: 220, g: 220, b: 220 }, alacritty_terminal::vte::ansi::Rgb { r: 20, g: 20, b: 20 }, true));
        let text = "你可以在 `http://localhost:5203/?import=project` 再看一遍，日志在 /tmp/film/out.log。\n\n看 [opening](opening-0-60.jpg) 和 `/compact`";
        let lines = super::super::markdown::render(text, 200, Style::new(), &mut g);
        let targets: Vec<Target> = lines.iter().flat_map(|l| l.runs.iter()).filter_map(|r| r.target.clone()).collect();
        assert_eq!(
            targets,
            [
                Target::Link("http://localhost:5203/?import=project".into()),
                Target::OpenFile("/tmp/film/out.log".into()),
                Target::Link("opening-0-60.jpg".into()),
            ]
        );
    }

    #[test]
    fn a_match_split_across_runs_of_one_style() {
        use ratatui::style::Style;
        let runs = vec![Run::new("see /Users/tester/my", Style::new()), Run::new("_file.txt.", Style::new())];
        let out = apply(runs, Color::Blue);
        let linked: Vec<&str> = out.iter().filter(|r| r.target.is_some()).map(|r| r.text.as_str()).collect();
        assert_eq!(linked, ["/Users/tester/my", "_file.txt"]);
        assert!(out.iter().all(|r| r.target.is_none() || r.target == Some(Target::OpenFile("/Users/tester/my_file.txt".into()))));
    }
}
