//
//  FileListing.swift
//  Attache
//

import Foundation

/// One entry of a folder the Files tool shows, on this Mac or on a host.
nonisolated struct FileEntry: Equatable {
    enum Kind: Equatable {
        case file
        case directory
        case linkToFile
        case linkToDirectory
        /// A symlink whose target is not there.
        case brokenLink
        /// A socket, a fifo, a device: listed, never opened or moved.
        case other
    }

    let name: String
    let kind: Kind
    /// nil when the host could not say (a name that vanished mid-listing).
    /// For a link to a file, the target's size: that is what a download
    /// reads and what a downloaded copy is compared against.
    let size: UInt64?
    /// Seconds since the epoch, whole: the same precision on both sides, so
    /// the mirror's copy can be stamped with exactly the host's value.
    let modified: Int64?
    /// False when the host's name was not valid UTF-8. Such a name is shown
    /// with replacement characters, and a path built from it would name a
    /// different file — so nothing is ever transferred by it.
    var nameIsExact = true

    var isDirectoryLike: Bool { kind == .directory || kind == .linkToDirectory }
    var isFileLike: Bool { kind == .file || kind == .linkToFile }
    var isHidden: Bool { name.hasPrefix(".") }
}

nonisolated enum FileListing {

    /// Why a folder could not be shown. Kept apart because the fix differs:
    /// a folder that is gone wants a different folder, an unreadable one
    /// wants permissions, and a host that did not answer wants the network.
    enum Failure: Error, Equatable {
        case absent
        case unreadable(String)
        case unavailable(String)

        var message: String {
            switch self {
            case .absent: "This folder does not exist."
            case .unreadable(let why): "This folder cannot be read (\(why))."
            case .unavailable(let why): "The host did not answer (\(why))."
            }
        }
    }

    /// `path` joined with one entry name. A name never holds `/`, and the
    /// root is the one folder that already ends in one.
    static func join(_ folder: String, _ name: String) -> String {
        folder.hasSuffix("/") ? folder + name : folder + "/" + name
    }

    /// The folder holding `path`, or nil at the root.
    static func parent(of path: String) -> String? {
        var trimmed = path
        while trimmed.count > 1, trimmed.hasSuffix("/") { trimmed.removeLast() }
        guard trimmed != "/", let slash = trimmed.lastIndex(of: "/") else { return nil }
        let head = String(trimmed[..<slash])
        return head.isEmpty ? "/" : head
    }

    // MARK: - A host's answer

    /// Reads a `LIST` frame (`RemoteHelperScript`): `NAMES <n>` and a blob of
    /// n NUL-terminated names, `KINDS <one letter per name>`, a blob of one
    /// stat line per name (`dev ino size mtime`, or `- - - -`), and — when
    /// any entry is a symlink to a file — `LINKS` with a blob of those
    /// targets' stat lines, in the order the links were named.
    ///
    /// Every count is checked against every other. A frame that disagrees
    /// with itself is refused whole, and stat lines that do not pair up are
    /// dropped rather than guessed, because the failure this guards against
    /// is a size or a date drawn beside the wrong name — which reads as a
    /// fact.
    static func parseHelperList(headers: [String], blobs: [Data]) -> Result<[FileEntry], Failure> {
        guard let namesLine = headers.first(where: { $0.hasPrefix("NAMES ") }),
              let count = Int(namesLine.dropFirst("NAMES ".count)), count >= 0
        else { return .failure(.unavailable("the listing had no names")) }
        guard let kindsLine = headers.first(where: { $0.hasPrefix("KINDS ") })
        else { return .failure(.unavailable("the listing had no kinds")) }
        guard blobs.count >= 2 else { return .failure(.unavailable("the listing was cut short")) }

        let kinds = Array(kindsLine.dropFirst("KINDS ".count))
        var names = blobs[0].split(separator: 0, omittingEmptySubsequences: false)
        // Every name ends with its NUL, so the split leaves one empty tail.
        if names.last?.isEmpty == true { names.removeLast() }
        guard names.count == count, kinds.count == count else {
            return .failure(.unavailable(
                "the listing named \(names.count) entries and \(kinds.count) kinds for \(count)"
            ))
        }

        let statText = String(decoding: blobs[1], as: UTF8.self)
        var statLines = statText.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        if statLines.last == "" { statLines.removeLast() }
        // Sizes that cannot be paired with names are dropped, never guessed.
        let stats: [(UInt64?, Int64?)] = statLines.count == count
            ? statLines.map(parseStat)
            : Array(repeating: (nil, nil), count: count)

        // The LINKS blob, when there is one, is the third, in link order.
        let linkIndexes = kinds.indices.filter { kinds[$0] == "l" }
        var linkTargets = [Int: (UInt64?, Int64?)]()
        if headers.contains("LINKS"), blobs.count >= 3 {
            var lines = String(decoding: blobs[2], as: UTF8.self)
                .split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
            if lines.last == "" { lines.removeLast() }
            if lines.count == linkIndexes.count {
                for (index, line) in zip(linkIndexes, lines) { linkTargets[index] = parseStat(line) }
            }
        }

        var entries: [FileEntry] = []
        entries.reserveCapacity(count)
        for i in 0..<count {
            let raw = Data(names[i])
            let exact = String(data: raw, encoding: .utf8)
            let name = exact ?? String(decoding: raw, as: UTF8.self)
            guard !name.isEmpty, name != ".", name != "..", !name.contains("/") else { continue }
            // Gone between the host's glob and its tests.
            if kinds[i] == "-" { continue }
            let kind: FileEntry.Kind = switch kinds[i] {
            case "f": .file
            case "d": .directory
            case "l": .linkToFile
            case "L": .linkToDirectory
            case "x": .brokenLink
            default: .other
            }
            var (size, modified) = stats[i]
            if kind == .linkToFile, let target = linkTargets[i] { (size, modified) = target }
            entries.append(FileEntry(
                name: name, kind: kind, size: size, modified: modified, nameIsExact: exact != nil
            ))
        }
        return .success(entries)
    }

    /// `dev ino size mtime` → (size, mtime); `- - - -` → unknown.
    private static func parseStat(_ line: String) -> (UInt64?, Int64?) {
        let words = line.split(separator: " ")
        guard words.count == 4 else { return (nil, nil) }
        return (UInt64(words[2]), Int64(words[3]))
    }

    // MARK: - This Mac

    /// A folder on this Mac, read straight from the file system: no process,
    /// no shell. Blocking — call it off the main thread.
    static func listLocal(path: String, fileManager: FileManager = .default) -> Result<[FileEntry], Failure> {
        var isDirectory: ObjCBool = false
        guard fileManager.fileExists(atPath: path, isDirectory: &isDirectory) else {
            return .failure(.absent)
        }
        guard isDirectory.boolValue else { return .failure(.unreadable("not a folder")) }
        let names: [String]
        do {
            names = try fileManager.contentsOfDirectory(atPath: path)
        } catch {
            return .failure(.unreadable((error as NSError).localizedDescription))
        }
        var entries: [FileEntry] = []
        entries.reserveCapacity(names.count)
        for name in names {
            let full = join(path, name)
            // lstat first: the link itself says whether it is one.
            guard let own = try? fileManager.attributesOfItem(atPath: full) else { continue }
            let ownType = own[.type] as? FileAttributeType
            var kind: FileEntry.Kind
            var size = (own[.size] as? NSNumber)?.uint64Value
            var modified = (own[.modificationDate] as? Date).map { Int64(floor($0.timeIntervalSince1970)) }
            if ownType == .typeSymbolicLink {
                // stat(2) follows the link; `resolvingSymlinksInPath` does
                // not help here, because for a broken link it hands back the
                // link itself, which then reads as a file.
                var target = stat()
                if stat(full, &target) != 0 {
                    kind = .brokenLink
                } else {
                    switch target.st_mode & S_IFMT {
                    case S_IFDIR: kind = .linkToDirectory
                    case S_IFREG: kind = .linkToFile
                    default: kind = .other
                    }
                    size = UInt64(target.st_size)
                    modified = Int64(target.st_mtimespec.tv_sec)
                }
            } else if ownType == .typeDirectory {
                kind = .directory
            } else if ownType == .typeRegular {
                kind = .file
            } else {
                kind = .other
            }
            entries.append(FileEntry(name: name, kind: kind, size: size, modified: modified))
        }
        return .success(entries)
    }
}
