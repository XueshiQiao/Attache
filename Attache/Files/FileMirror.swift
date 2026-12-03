//
//  FileMirror.swift
//  Attache
//

import Foundation

/// Where a host's files land on this Mac, and what the copy there says about
/// the original.
///
/// The layout is `<download folder>/<host name>/<path on the host>`, so the
/// state of every file is read off the disk — whether a copy exists, its size
/// and its modification time — and nothing about downloads is remembered
/// anywhere else. A copy is stamped with the host file's own modification
/// time when it lands, which is what lets a later listing tell "the host
/// changed it" from "it was edited here" without a database.
nonisolated enum FileMirror {

    /// What a host's file is, as far as this Mac is concerned.
    enum State: Equatable {
        /// No copy here. Double-click downloads it.
        case hostOnly
        /// A copy here with the host's size and modification time.
        case downloaded
        /// The host's file is newer than the copy: downloading again is safe,
        /// because the copy is not newer than what was downloaded.
        case changedOnHost
        /// The copy is newer than the host's file, or the same age with a
        /// different size: it was edited here, and downloading again would
        /// throw that edit away.
        case changedHere
    }

    /// The host's name as one folder name. Host names are validated against
    /// quotes and control characters but may hold a `/`, which would make
    /// two folders; and a leading dot would hide the folder in Finder.
    static func hostFolderName(_ host: String) -> String {
        var name = host.replacingOccurrences(of: "/", with: "_")
        if name.hasPrefix(".") { name = "_" + name.dropFirst() }
        return name.isEmpty ? "host" : name
    }

    /// The copy's place for `remotePath` on `host`, or nil when the path is
    /// not one this layout can hold: not absolute, or with a `.`/`..`
    /// component that would climb out of the host's folder. A host path is
    /// tmux's or a listing's and should never carry either — refusing them is
    /// what keeps a strange one from writing outside the download folder.
    static func localURL(root: URL, host: String, remotePath: String) -> URL? {
        guard remotePath.hasPrefix("/") else { return nil }
        let parts = remotePath.split(separator: "/", omittingEmptySubsequences: true)
        guard !parts.isEmpty, !parts.contains(where: { $0 == "." || $0 == ".." }) else { return nil }
        var url = root.appendingPathComponent(hostFolderName(host), isDirectory: true)
        for (i, part) in parts.enumerated() {
            url.appendPathComponent(String(part), isDirectory: i < parts.count - 1)
        }
        return url
    }

    /// The rule, on the four numbers it needs. `remote*` nil means the host
    /// could not stat the file this time; a copy then counts as downloaded,
    /// because nothing says otherwise.
    static func state(
        remoteSize: UInt64?, remoteModified: Int64?,
        localSize: UInt64?, localModified: Int64?
    ) -> State {
        guard let localSize, let localModified else { return .hostOnly }
        guard let remoteSize, let remoteModified else { return .downloaded }
        if localModified == remoteModified, localSize == remoteSize { return .downloaded }
        if remoteModified > localModified { return .changedOnHost }
        return .changedHere
    }

    /// The copy's size and modification time, or nil when there is none.
    /// A folder where the file should be is "no copy": it is not a copy of
    /// a file, and the download refuses to replace it.
    static func localStat(_ url: URL, fileManager: FileManager = .default) -> (size: UInt64, modified: Int64)? {
        guard let attributes = try? fileManager.attributesOfItem(atPath: url.path),
              (attributes[.type] as? FileAttributeType) == .typeRegular,
              let size = (attributes[.size] as? NSNumber)?.uint64Value,
              let date = attributes[.modificationDate] as? Date
        else { return nil }
        return (size, Int64(floor(date.timeIntervalSince1970)))
    }

    /// `state` for one entry of a host folder, reading the disk.
    static func state(of entry: FileEntry, at url: URL, fileManager: FileManager = .default) -> State {
        let local = localStat(url, fileManager: fileManager)
        return state(
            remoteSize: entry.size, remoteModified: entry.modified,
            localSize: local?.size, localModified: local?.modified
        )
    }
}
