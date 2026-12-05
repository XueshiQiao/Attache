//
//  main.swift
//  AutoLinkCheck
//
//  Cross-check for `AutoLink`, which decides what in a reply's prose and
//  inline code becomes a clickable address or path. Run from the repository
//  root (or give the root as argv[1]):
//
//      swiftc -O -o /tmp/autolinkcheck Attache/UI/AutoLink.swift \
//          Tools/AutoLinkCheck/main.swift
//      /tmp/autolinkcheck
//
//  **The cases are the TUI's, read out of `tui/src/chat/autolink.rs`.** The
//  Mac app and the TUI draw the same replies and must underline the same
//  things, so there is one table and both programs are held to it: `cargo
//  test autolink` there, this here. A case added on one side is a case on
//  both.
//
//  The two directions fail differently. A missed link is text the person can
//  still select; a false one is an underline on something that is not a link
//  in every reply that mentions it — `/compact`, `and/or`, the ` / ` between
//  two numbers — with a click that does nothing. Most cases are the second.
//

import Foundation

var failures = 0

func fail(_ what: String) {
    failures += 1
    print("FAIL  \(what)")
}

// MARK: - The shared table

let root = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : FileManager.default.currentDirectoryPath
let source = root + "/tui/src/chat/autolink.rs"
guard let rust = try? String(contentsOfFile: source, encoding: .utf8) else {
    print("FAIL  cannot read \(source): run from the repository root")
    exit(1)
}

/// The string literals on one line of the table, in order. The table holds
/// no escapes, and the parse refuses a line that has one rather than guess.
func literals(_ line: Substring) -> [String]? {
    var out: [String] = []
    var current: String?
    for ch in line {
        if ch == "\\" { return nil }
        if ch == "\"" {
            if let c = current { out.append(c); current = nil } else { current = "" }
        } else if current != nil {
            current!.append(ch)
        }
    }
    return current == nil ? out : nil
}

var cases: [(text: String, want: [String])] = []
if let start = rust.range(of: "pub const CASES"), let end = rust.range(of: "];", range: start.upperBound..<rust.endIndex) {
    for line in rust[start.upperBound..<end.lowerBound].split(separator: "\n") {
        let trimmed = line.trimmingCharacters(in: .whitespaces)
        guard trimmed.hasPrefix("(\"") else { continue }
        guard let found = literals(line), let text = found.first else {
            fail("cannot read the case line \(trimmed)")
            continue
        }
        cases.append((text, Array(found.dropFirst())))
    }
}
if cases.count < 20 {
    fail("read only \(cases.count) cases from \(source): has the table moved?")
}

for (text, want) in cases {
    let got = AutoLink.find(in: text).map(\.text)
    if got != want {
        fail("\(text.debugDescription): got \(got), want \(want)")
    }
}

// MARK: - What only the Mac side has: UTF-16 ranges

// `NSAttributedString` counts UTF-16 units, so a link after an emoji (two
// units) or CJK (one each) must land on the address and not two units off.
do {
    let text = "😀 见 http://a.io/x 与 /b/c/d"
    let ns = text as NSString
    for m in AutoLink.find(in: text) where ns.substring(with: m.range) != m.text {
        fail("range of \(m.text.debugDescription) reads \(ns.substring(with: m.range).debugDescription)")
    }
    let kinds = AutoLink.find(in: text).map(\.kind)
    if kinds != [.url, .path] { fail("kinds \(kinds), want [url, path]") }
}

if failures == 0 {
    print("AutoLinkCheck: \(cases.count) shared cases and the range case, all pass")
} else {
    print("AutoLinkCheck: \(failures) failed")
    exit(1)
}
