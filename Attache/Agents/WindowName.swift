//
//  WindowName.swift
//  Attache
//

import Foundation

/// A window's name, by the rule every client follows — the phone, the TUI and
/// this app (`cli/README.md`, "A window's name"; the owner's, 2026-12-04), so
/// one window reads the same everywhere. The pane it is named after is the
/// agent's, else the window's active pane.
///
/// Nothing here reads meaning into a title: whether `✳ Claude Code` names a
/// conversation is attache-cli's to say, in the row's `topic`. The tmux window
/// name stands in only for a window tmux has told us nothing else about yet.
nonisolated enum WindowName {
    static func heading(renamedTitle: String?, agent: AgentRow?, command: String?, windowName: String) -> String {
        if let renamedTitle, !renamedTitle.isEmpty { return renamedTitle }
        if let agent { return agent.topic ?? agent.label }
        if let command, !command.isEmpty { return command }
        return windowName
    }

    /// `attache-cli rename`: names the pane, which names the window on every
    /// client. An empty name gives the title back to the program in the pane;
    /// it goes as `=`, base64 of nothing, because an empty word does not
    /// survive the ssh command line (ssh joins the words with spaces).
    static func renameArguments(pane: String, name: String) -> [String]? {
        guard TmuxIDs.isPane(pane) else { return nil }
        let encoded = name.isEmpty ? "=" : Data(name.utf8).base64EncodedString()
        return ["rename", pane, "--name", encoded]
    }

    /// Nil when it was renamed, else why not.
    static func refusal(_ lines: [String]?) -> String? {
        guard let lines else { return "attache-cli did not answer" }
        for line in lines.reversed() {
            guard let data = line.data(using: .utf8),
                  let o = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
                  let renamed = o["renamed"] as? Bool
            else { continue }
            return renamed ? nil : (o["why"] as? String ?? "attache-cli refused")
        }
        return "attache-cli did not say whether it renamed the pane"
    }

    /// What the names subscription reports for one pane: its title when a
    /// person renamed it, else nil.
    static func renamedTitle(fromSubscriptionValue value: String) -> String? {
        let parts = value.split(separator: "\u{01}", maxSplits: 1, omittingEmptySubsequences: false)
        guard parts.count == 2, parts[0] == "1" else { return nil }
        return String(parts[1])
    }
}
