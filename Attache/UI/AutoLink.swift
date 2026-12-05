//
//  AutoLink.swift
//  Attache
//

import Foundation

/// Web addresses and absolute paths in a reply's prose and inline code,
/// made clickable without the agent having written them as a Markdown link.
/// The TUI's `tui/src/chat/autolink.rs` holds the same rules and the same
/// cases (`Tools/AutoLinkCheck`); change them together.
///
/// The rules lean towards not linking. A missed link is text the person can
/// still select; a false one is an underline on something that is not a
/// link, in every reply, with a click that does nothing.
///
/// - An address starts with `http://` or `https://`, not straight after a
///   letter or digit, and runs over ASCII only (RFC 3986 addresses are
///   ASCII), so `见http://x.com/再看` stops at 再. A privacy guard
///   placeholder inside it (`http://⟦ip:7f3a9c⟧:5203/`) is part of it.
/// - A path starts with `/` or `~/` at the start of a word, and needs two
///   folders' worth of name for `/` (`/tmp/a`, not `/compact`, `/tmp` or
///   the ` / ` in `45 帧 / 1.50 秒`). Paths are not ASCII by nature, so it
///   runs over any letter and stops at whitespace and CJK punctuation.
/// - Both lose trailing sentence punctuation, and a closing bracket that
///   nothing in the match opened.
nonisolated enum AutoLink {
    enum Kind { case url, path }

    struct Match: Equatable {
        /// UTF-16 range, as `NSAttributedString` counts.
        var range: NSRange
        var kind: Kind
        var text: String
    }

    static func find(in text: String) -> [Match] {
        guard text.contains("/") else { return [] }
        let s = Array(text.unicodeScalars)
        var utf16 = [Int](repeating: 0, count: s.count + 1)
        for (i, c) in s.enumerated() { utf16[i + 1] = utf16[i] + c.utf16.count }

        var out: [Match] = []
        var i = 0
        while i < s.count {
            let prev: Unicode.Scalar? = i > 0 ? s[i - 1] : nil
            let url = urlEnd(s, at: i, prev: prev)
            if let end = url ?? pathEnd(s, at: i, prev: prev) {
                let kind: Kind = url != nil ? .url : .path
                var piece = String.UnicodeScalarView()
                piece.append(contentsOf: s[i..<end])
                out.append(Match(
                    range: NSRange(location: utf16[i], length: utf16[end] - utf16[i]),
                    kind: kind, text: String(piece)
                ))
                i = end
                continue
            }
            i += 1
        }
        return out
    }

    // MARK: - Rules

    private static func urlEnd(_ s: [Unicode.Scalar], at i: Int, prev: Unicode.Scalar?) -> Int? {
        if let prev, isASCIIAlphanumeric(prev) { return nil }
        let scheme: Int
        if hasPrefix(s, at: i, "https://") { scheme = 8 }
        else if hasPrefix(s, at: i, "http://") { scheme = 7 }
        else { return nil }
        var j = i + scheme
        while j < s.count {
            if let end = tokenEnd(s, at: j) { j = end; continue }
            let c = s[j]
            guard c.value > 0x20, c.value < 0x7F, !"<>\"'`".unicodeScalars.contains(c) else { break }
            j += 1
        }
        let end = trim(s, from: i, to: j)
        guard end > i + scheme, s[i + scheme] != "/" else { return nil }
        return end
    }

    private static func pathEnd(_ s: [Unicode.Scalar], at i: Int, prev: Unicode.Scalar?) -> Int? {
        if let c = prev {
            let startsWord = c.properties.isWhitespace
                || !c.isASCII && !isAlphanumeric(c)
                || !c.isASCII && isCJKLetter(c)
                || "([{<\"'`:,;=".unicodeScalars.contains(c)
            guard startsWord else { return nil }
        }
        let lead: Int
        if hasPrefix(s, at: i, "~/") { lead = 2 }
        else if s[i] == "/", i + 1 < s.count, s[i + 1] != "/", s[i + 1] != " " { lead = 1 }
        else { return nil }
        var j = i + lead
        while j < s.count {
            if let end = tokenEnd(s, at: j) { j = end; continue }
            if stopsPath(s[j]) { break }
            j += 1
        }
        let end = trim(s, from: i, to: j)
        guard end > i + lead else { return nil }
        var body = String.UnicodeScalarView()
        body.append(contentsOf: s[(i + lead)..<end])
        let names = String(body).split(separator: "/").count
        return names >= (lead == 2 ? 1 : 2) ? end : nil
    }

    /// A letter of a script written without spaces, after which a path may
    /// begin (`保存在/tmp/a/b`).
    private static func isCJKLetter(_ c: Unicode.Scalar) -> Bool {
        switch c.value {
        case 0x3040...0x30FF, 0x3400...0x4DBF, 0x4E00...0x9FFF, 0xAC00...0xD7AF, 0xF900...0xFAFF: return true
        default: return false
        }
    }

    private static func stopsPath(_ c: Unicode.Scalar) -> Bool {
        if c.properties.isWhitespace || c.value < 0x20 || c.value == 0x7F
            || "<>\"'`|".unicodeScalars.contains(c) { return true }
        // CJK punctuation, fullwidth punctuation, and general punctuation
        // (dashes, curly quotes, the ellipsis).
        switch c.value {
        case 0x3000...0x303F, 0x2010...0x205E: return true
        case 0xFF00...0xFF65: return !isAlphanumeric(c)
        default: return false
        }
    }

    /// Where `s[from..<to]` ends without the punctuation that ends the
    /// sentence it sits in: `.,;:!?` and quotes, and a closing bracket the
    /// match never opened.
    private static func trim(_ s: [Unicode.Scalar], from: Int, to: Int) -> Int {
        var end = to
        while end > from {
            let c = s[end - 1]
            let cut: Bool
            switch c {
            case ".", ",", ";", ":", "!", "?", "'", "\"":
                cut = true
            case ")", "]", "}", ">":
                let open: Unicode.Scalar = c == ")" ? "(" : c == "]" ? "[" : c == "}" ? "{" : "<"
                let body = s[from..<end]
                cut = body.filter { $0 == open }.count < body.filter { $0 == c }.count
            default:
                cut = false
            }
            guard cut else { return end }
            end -= 1
        }
        return end
    }

    /// The end of a privacy guard placeholder starting at `i`:
    /// `⟦[a-z0-9]{1,12}:[0-9a-f]{6,20}⟧`, attache-cli's shape.
    private static func tokenEnd(_ s: [Unicode.Scalar], at i: Int) -> Int? {
        guard s[i] == "⟦" else { return nil }
        var j = i + 1
        var kind = 0
        while j < s.count, kind < 13, isLowerAlnum(s[j]) { j += 1; kind += 1 }
        guard (1...12).contains(kind), j < s.count, s[j] == ":" else { return nil }
        j += 1
        var hash = 0
        while j < s.count, hash < 21, isLowerHex(s[j]) { j += 1; hash += 1 }
        guard (6...20).contains(hash), j < s.count, s[j] == "⟧" else { return nil }
        return j + 1
    }

    // MARK: - Characters

    private static func hasPrefix(_ s: [Unicode.Scalar], at i: Int, _ prefix: String) -> Bool {
        let p = Array(prefix.unicodeScalars)
        guard i + p.count <= s.count else { return false }
        for k in 0..<p.count where lowerASCII(s[i + k]) != p[k] { return false }
        return true
    }

    private static func lowerASCII(_ c: Unicode.Scalar) -> Unicode.Scalar {
        (0x41...0x5A).contains(c.value) ? Unicode.Scalar(c.value + 0x20)! : c
    }

    private static func isASCIIAlphanumeric(_ c: Unicode.Scalar) -> Bool {
        c.isASCII && isAlphanumeric(c)
    }

    private static func isAlphanumeric(_ c: Unicode.Scalar) -> Bool {
        c.properties.isAlphabetic || c.properties.numericType != nil
    }

    private static func isLowerAlnum(_ c: Unicode.Scalar) -> Bool {
        (0x61...0x7A).contains(c.value) || (0x30...0x39).contains(c.value)
    }

    private static func isLowerHex(_ c: Unicode.Scalar) -> Bool {
        (0x61...0x66).contains(c.value) || (0x30...0x39).contains(c.value)
    }
}
