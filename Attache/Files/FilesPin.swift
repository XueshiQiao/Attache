//
//  FilesPin.swift
//  Attache
//

import Foundation

/// The folder the Files tool shows for one window: the window's pin when it
/// has one, otherwise the active pane's working directory.
nonisolated struct FilesFolder: Equatable {
    let path: String
    /// True when `path` came from the window's pin rather than from `cd`.
    let pinned: Bool

    /// The rule in one place, so the Files tool and the chat page's drops
    /// can never disagree about where a window's files go.
    static func resolve(pin: String?, panePath: String?) -> FilesFolder? {
        if let pin, !pin.isEmpty { return FilesFolder(path: pin, pinned: true) }
        if let panePath, !panePath.isEmpty { return FilesFolder(path: panePath, pinned: false) }
        return nil
    }
}

/// A window pinned to a folder, kept in tmux.
///
/// The pin is the window's own option, `@attache_files_dir`, for the reason
/// tags are (`TagCommands`): it goes when the window goes, every client
/// attached to the server can read it, and a plain `tmux show-options -w`
/// shows it. This app holds no copy — the rail's path subscription carries
/// the option beside `pane_current_path`, and a pin takes effect when tmux
/// reports it back.
///
/// Unlike a tag id, a path is the person's own text, so it is the second
/// place in this app that sends real text to tmux's command parser (renaming
/// is the first), through the same `TmuxCommand.quote`. `Tools/FilesCheck`
/// sets awkward paths on a throwaway `-L` server and reads them back byte for
/// byte, including `#{…}`, `$HOME`, `~`, quotes and a trailing `;`.
nonisolated enum FilesPin {
    static let windowOption = "@attache_files_dir"

    /// A path that can be a pin: absolute, and with nothing `TmuxCommand.quote`
    /// would have to drop. A control character would be stripped by the
    /// quote — pinning a different folder than the one asked for — and a
    /// newline would also split the subscription's notification line.
    static func isPinnable(_ path: String) -> Bool {
        path.hasPrefix("/")
            && !path.unicodeScalars.contains { $0.value < 0x20 || $0.value == 0x7f }
    }

    /// The tmux command that pins `window` to `path`, or unpins it when
    /// `path` is nil; nil for anything that is not a window id or a pinnable
    /// path. Unpinning unsets the option rather than leaving an empty one.
    static func setCommand(window: String, path: String?) -> String? {
        guard isWindowID(window) else { return nil }
        guard let path else { return "set-option -wu -t \(window) \(windowOption)" }
        guard isPinnable(path) else { return nil }
        return "set-option -w -t \(window) \(windowOption) \(TmuxCommand.quote(path))"
    }

    /// The read-back after a change, so the tool moves as soon as tmux has
    /// applied it rather than at the subscription's next once-a-second check.
    static func readCommand(window: String) -> String? {
        guard isWindowID(window) else { return nil }
        return "display-message -p -t \(window) '#{\(windowOption)}'"
    }

    private static func isWindowID(_ s: String) -> Bool {
        s.count > 1 && s.hasPrefix("@") && s.dropFirst().allSatisfy { $0.isASCII && $0.isNumber }
    }
}
