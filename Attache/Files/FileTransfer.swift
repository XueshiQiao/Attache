//
//  FileTransfer.swift
//  Attache
//

import Foundation

/// Moving one file between this Mac and the machine a window runs on.
///
/// Each transfer is its own `ssh … /bin/sh -c <script> sh <path>`, not a
/// request on the remote helper: the helper is one FIFO channel that the git
/// readers and the transcript tails share, a multi-megabyte file on it would
/// hold all of them up behind it, and its fifteen-second request timeout
/// would tear the channel down under a slow link. A transfer is started only
/// by a person asking for it, so its process is not the kind the "nothing on
/// a timer" rule is about.
///
/// The bytes never pass through a shell or a Swift `String`: a download is
/// `cat` on the far side read straight into a file here, and an upload is a
/// file handle given to ssh as its standard input with `cat` writing it out
/// over there. The path rides as its own argv word — `execArgv` quotes it
/// for the remote login shell, and the script reads it as `$1` — so spaces,
/// quotes, newlines and non-ASCII arrive as they left. `Tools/FilesCheck`
/// round-trips every byte value and a set of awkward names through a real
/// `/usr/bin/ssh` to prove it.
///
/// A login shell may print on standard output (`.bashrc` is read even for a
/// command when sshd starts bash), so the script writes a marker line before
/// any payload and everything ahead of it is discarded; the size the far
/// side reported is then compared with what arrived, so a corrupted stream
/// is an error rather than a file.
///
/// Every call blocks until the transfer ends. Call them off the main thread.
nonisolated enum FileTransfer {

    struct Stat: Equatable {
        let size: UInt64
        /// Whole seconds since the epoch, as the host's `stat` gives it.
        let modified: Int64
    }

    enum Failure: Error, Equatable {
        /// Download: there is no such file on the host.
        case absent
        /// Download: the path is a folder, or cannot be read.
        case notAFile
        /// Upload without replacing: a file already has that name.
        case exists
        /// Upload: the folder it was going into is not there.
        case noFolder
        /// Upload or download: a folder sits where the file would go.
        case folderInTheWay
        /// The far side's size and what arrived disagree.
        case incomplete(expected: UInt64, got: UInt64)
        case failed(String)

        var message: String {
            switch self {
            case .absent: "The file is no longer on the host."
            case .notAFile: "That is not a file this app can read."
            case .exists: "A file with that name is already there."
            case .noFolder: "The folder is no longer there."
            case .folderInTheWay: "A folder has that name."
            case let .incomplete(expected, got):
                "The file changed or the connection broke while it was copied (\(got) of \(expected) bytes)."
            case .failed(let why): why
            }
        }
    }

    /// The line the scripts print just before the payload or the result.
    static let marker = "ATTACHE-FILE-7f3c"

    /// `$1` is the host path. Exit 4 for absent, 3 for not a readable file.
    /// `-L` on the stat because `cat` follows a link, and the size has to be
    /// of what `cat` sends.
    static let downloadScript = """
    p=$1
    [ -e "$p" ] || exit 4
    { [ -f "$p" ] && [ -r "$p" ]; } || exit 3
    if stat -f %z / >/dev/null 2>&1; then
      s=$(stat -L -f "%z %m" -- "$p" 2>/dev/null)
    else
      s=$(stat -L -c "%s %Y" -- "$p" 2>/dev/null)
    fi
    printf "STAT %s\\n\(marker)\\n" "$s"
    exec cat -- "$p"
    """

    /// `$1` is the host path to write, `$2` is `new` (refuse an existing
    /// name, exit 17) or `replace`. The bytes are written beside the target
    /// under a fixed short name and moved over it only once complete, so a
    /// broken connection never leaves half a file under the real name; a
    /// replaced file keeps its permission bits, so uploading over a script
    /// does not take away its execute bit.
    static let uploadScript = """
    d=$1
    case $d in /*) ;; *) echo "not an absolute path" >&2; exit 2 ;; esac
    dir=${d%/*}; [ -n "$dir" ] || dir=/
    [ -d "$dir" ] || exit 4
    [ -d "$d" ] && exit 21
    if [ "$2" = new ] && { [ -e "$d" ] || [ -L "$d" ]; }; then exit 17; fi
    if stat -f %z / >/dev/null 2>&1; then bsd=1; else bsd=; fi
    t="$dir/.attache-upload.$$"
    if ! cat > "$t"; then rm -f -- "$t"; echo "could not write in $dir" >&2; exit 5; fi
    if [ -f "$d" ]; then
      if [ -n "$bsd" ]; then m=$(stat -f %Lp -- "$d" 2>/dev/null); else m=$(stat -c %a -- "$d" 2>/dev/null); fi
      [ -n "$m" ] && chmod "$m" "$t" 2>/dev/null
    fi
    if ! mv -f -- "$t" "$d"; then rm -f -- "$t"; echo "could not replace the file" >&2; exit 5; fi
    if [ -n "$bsd" ]; then s=$(stat -f "%z %m" -- "$d" 2>/dev/null); else s=$(stat -c "%s %Y" -- "$d" 2>/dev/null); fi
    printf "\(marker) %s\\n" "$s"
    """

    // MARK: - Download

    /// Copies `remotePath` to `destination`, creating its folders, and stamps
    /// the copy with the host file's modification time (see `FileMirror`).
    /// The bytes land in a temporary file beside the destination and are
    /// renamed over it only when complete and the right size.
    static func download(
        transport: TmuxTransport, remotePath: String, to destination: URL,
        fileManager: FileManager = .default,
        progress: ((UInt64) -> Void)? = nil
    ) -> Result<Stat, Failure> {
        let folder = destination.deletingLastPathComponent()
        var isDirectory: ObjCBool = false
        if fileManager.fileExists(atPath: destination.path, isDirectory: &isDirectory), isDirectory.boolValue {
            return .failure(.folderInTheWay)
        }
        do {
            try fileManager.createDirectory(at: folder, withIntermediateDirectories: true)
        } catch {
            return .failure(.failed("The download folder could not be made: \(error.localizedDescription)"))
        }
        let temporary = folder.appendingPathComponent(".attache-download-\(UUID().uuidString.prefix(8))")
        guard fileManager.createFile(atPath: temporary.path, contents: nil),
              let sink = try? FileHandle(forWritingTo: temporary)
        else { return .failure(.failed("Could not write in \(folder.path).")) }
        var keepTemporary = false
        defer {
            try? sink.close()
            if !keepTemporary { try? fileManager.removeItem(at: temporary) }
        }

        let argv = transport.execArgv(["/bin/sh", "-c", downloadScript, "sh", remotePath])
        var prefix = Data()
        var markerFound = false
        var written: UInt64 = 0
        var writeError: String?
        let markerLine = Data((marker + "\n").utf8)

        let run = runProcess(argv: argv, stdin: nil) { chunk in
            guard writeError == nil else { return }
            var payload = chunk
            if !markerFound {
                prefix.append(chunk)
                guard let range = prefix.range(of: markerLine) else {
                    if prefix.count > 1 << 20 { writeError = "The host printed too much before the file." }
                    return
                }
                markerFound = true
                payload = prefix.subdata(in: range.upperBound..<prefix.endIndex)
                prefix = prefix.subdata(in: prefix.startIndex..<range.lowerBound)
            }
            guard !payload.isEmpty else { return }
            do {
                try sink.write(contentsOf: payload)
                written += UInt64(payload.count)
                progress?(written)
            } catch {
                writeError = "Could not write the copy: \(error.localizedDescription)"
            }
        }
        if let launch = run.launchError { return .failure(.failed(launch)) }
        if let writeError { return .failure(.failed(writeError)) }
        switch run.status {
        case 0: break
        case 4: return .failure(.absent)
        case 3: return .failure(.notAFile)
        default: return .failure(.failed(describe(run)))
        }
        guard markerFound else { return .failure(.failed("The host sent no file.")) }

        // The STAT line is the last line ahead of the marker; anything before
        // it is whatever the login shell printed.
        let head = String(decoding: prefix, as: UTF8.self)
        let statLine = head.split(separator: "\n").last { $0.hasPrefix("STAT ") }
        let words = statLine?.split(separator: " ") ?? []
        let reported = words.count == 3
            ? UInt64(words[1]).flatMap { size in Int64(words[2]).map { Stat(size: size, modified: $0) } }
            : nil
        if let reported, reported.size != written {
            return .failure(.incomplete(expected: reported.size, got: written))
        }
        do {
            try sink.synchronize()
            if let reported {
                try fileManager.setAttributes(
                    [.modificationDate: Date(timeIntervalSince1970: TimeInterval(reported.modified))],
                    ofItemAtPath: temporary.path
                )
            }
        } catch {
            return .failure(.failed("Could not finish the copy: \(error.localizedDescription)"))
        }
        // rename(2) replaces an existing copy in one step; a reader never
        // sees half of the new one.
        guard rename(temporary.path, destination.path) == 0 else {
            return .failure(.failed("Could not put the copy in place: \(String(cString: strerror(errno)))"))
        }
        keepTemporary = true
        return .success(reported ?? Stat(size: written, modified: Int64(Date().timeIntervalSince1970)))
    }

    // MARK: - Upload

    /// Copies the local `file` to `remotePath`. Without `replace`, an
    /// existing name is refused with `.exists` and left untouched.
    static func upload(
        transport: TmuxTransport, file: URL, remotePath: String, replace: Bool
    ) -> Result<Stat, Failure> {
        guard let source = try? FileHandle(forReadingFrom: file) else {
            return .failure(.failed("\(file.lastPathComponent) cannot be read."))
        }
        defer { try? source.close() }
        let argv = transport.execArgv([
            "/bin/sh", "-c", uploadScript, "sh", remotePath, replace ? "replace" : "new",
        ])
        var output = Data()
        let run = runProcess(argv: argv, stdin: source) { output.append($0) }
        if let launch = run.launchError { return .failure(.failed(launch)) }
        switch run.status {
        case 0: break
        case 17: return .failure(.exists)
        case 4: return .failure(.noFolder)
        case 21: return .failure(.folderInTheWay)
        default: return .failure(.failed(describe(run)))
        }
        let text = String(decoding: output, as: UTF8.self)
        let line = text.split(separator: "\n").last { $0.hasPrefix(marker + " ") }
        let words = line?.split(separator: " ") ?? []
        guard words.count == 3, let size = UInt64(words[1]), let modified = Int64(words[2]) else {
            return .failure(.failed("The host did not confirm the upload."))
        }
        let sent = (try? FileManager.default.attributesOfItem(atPath: file.path)[.size] as? NSNumber)?
            .uint64Value
        if let sent, sent != size { return .failure(.incomplete(expected: sent, got: size)) }
        return .success(Stat(size: size, modified: modified))
    }

    /// Uploads under `name` in `folder`, or under "name 2", "name 3"… when
    /// that is taken — Finder's rule for a copy that must not replace
    /// anything. Asking the host is the only way to know a name is free, and
    /// the `new` mode asks in the same breath as the write.
    static func uploadKeepingBoth(
        transport: TmuxTransport, file: URL, folder: String, name: String
    ) -> Result<(path: String, stat: Stat), Failure> {
        for attempt in 1...100 {
            let path = FileListing.join(folder, candidateName(name, attempt: attempt))
            switch upload(transport: transport, file: file, remotePath: path, replace: false) {
            case .success(let stat): return .success((path, stat))
            case .failure(.exists): continue
            case .failure(let failure): return .failure(failure)
            }
        }
        return .failure(.failed("Every name up to \"\(candidateName(name, attempt: 100))\" is taken."))
    }

    /// A file dropped on a chat page, saved into the window's folder: the
    /// path it now has there. A file that already sits in that folder on
    /// this Mac is not copied beside itself — its own path is the answer.
    static func saveDropped(file: URL, into folder: String, transport: TmuxTransport) -> Result<String, Failure> {
        if transport.pathsAreLocal,
           file.deletingLastPathComponent().standardizedFileURL.path
               == URL(fileURLWithPath: folder, isDirectory: true).standardizedFileURL.path
        {
            return .success(file.path)
        }
        return uploadKeepingBoth(transport: transport, file: file, folder: folder, name: file.lastPathComponent)
            .map(\.path)
    }

    /// "report.pdf", "report 2.pdf", "report 3.pdf"…; a name with no
    /// extension (or only a leading dot) gets the number at its end.
    static func candidateName(_ name: String, attempt: Int) -> String {
        guard attempt > 1 else { return name }
        let ns = name as NSString
        let ext = ns.pathExtension
        let stem = ns.deletingPathExtension
        guard !ext.isEmpty, !stem.isEmpty else { return "\(name) \(attempt)" }
        return "\(stem) \(attempt).\(ext)"
    }

    // MARK: - The process

    private struct Run {
        var status: Int32 = -1
        var stderr = Data()
        var launchError: String?
    }

    private static func describe(_ run: Run) -> String {
        let said = String(decoding: run.stderr.suffix(600), as: UTF8.self)
            .trimmingCharacters(in: .whitespacesAndNewlines)
        if !said.isEmpty { return said }
        return run.status == 255 ? "The host could not be reached." : "The copy failed (status \(run.status))."
    }

    /// Starts `argv` (its first word a full path, as every program this app
    /// starts), hands each chunk of standard output to `onOutput` on this
    /// thread, and waits for it to end. Standard error is drained on another
    /// thread at the same time, so a chatty ssh can never fill its pipe and
    /// stall the transfer. Plain blocking reads, not `readabilityHandler` —
    /// see `PipeRead.swift` for why that API is never set directly here.
    private static func runProcess(
        argv: [String], stdin: FileHandle?, onOutput: (Data) -> Void
    ) -> Run {
        var run = Run()
        let process = Process()
        process.executableURL = URL(fileURLWithPath: argv[0])
        process.arguments = Array(argv.dropFirst())
        let out = Pipe(), err = Pipe()
        process.standardOutput = out
        process.standardError = err
        process.standardInput = stdin ?? FileHandle.nullDevice
        do {
            try process.run()
        } catch {
            try? out.fileHandleForReading.close()
            try? err.fileHandleForReading.close()
            run.launchError = "Could not start \(argv[0]): \(error.localizedDescription)"
            return run
        }
        // `Process` closes this side's copies of the write ends once the
        // child is launched, so both reads below end when the child's do.
        let drained = DispatchSemaphore(value: 0)
        let errBox = DataBox()
        DispatchQueue.global(qos: .utility).async {
            errBox.data = err.fileHandleForReading.readDataToEndOfFile()
            drained.signal()
        }
        let reader = out.fileHandleForReading
        while let chunk = try? reader.read(upToCount: 1 << 18), !chunk.isEmpty {
            onOutput(chunk)
        }
        drained.wait()
        process.waitUntilExit()
        try? reader.close()
        try? err.fileHandleForReading.close()
        run.status = process.terminationStatus
        run.stderr = errBox.data
        return run
    }

    private final class DataBox: @unchecked Sendable { var data = Data() }
}
