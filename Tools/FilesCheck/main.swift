// FilesCheck: the Files tool's half that has no view. run.sh compiles the
// app's own files with this one and passes:
//
//   CHECK_SSH          an ssh wrapper with -F pointing at a scratch config
//                      for a throwaway loopback sshd ("t")
//   CHECK_NOISY_SSH    an ssh stand-in whose login shell prints a banner on
//                      standard output before every command
//   CHECK_RUN          the scratch directory
//   CHECK_TMUX         tmux, by full path (empty: the pin cases are skipped
//                      and counted as failures)
//   CHECK_TMUX_SOCKET  the -L name of the throwaway tmux server
//
// What it holds:
//  - LIST, the helper verb, read by FileListing.parseHelperList, agrees with
//    the file system name for name, kind for kind and size for size — over a
//    local /bin/sh and over real ssh — for names with spaces, both quotes, a
//    newline, a tab, non-ASCII, a leading dash, a literal `*`, dotfiles,
//    links of every kind and a fifo; and also for a folder too big for one
//    stat, which takes the one-stat-per-name road.
//  - The reader refuses a frame that disagrees with itself.
//  - The mirror's layout cannot climb out of the download folder, and the
//    state rule says what the Files tool will draw.
//  - Upload and download are byte-exact for every byte value, through
//    awkward names, locally and over ssh, discard what a chatty login shell
//    prints, stamp the copy with the host's time, and refuse what they must.
//  - A window pin set with FilesPin's command reads back from a real tmux
//    exactly as it was given.
import Foundation

nonisolated(unsafe) var failures = 0
func check(_ name: String, _ condition: Bool, _ detail: @autoclosure () -> String = "") {
    if condition { print("  ok \(name)") } else {
        failures += 1
        let said = detail()
        print("FAIL \(name)\(said.isEmpty ? "" : " — \(said)")")
    }
}

let env = ProcessInfo.processInfo.environment
guard let sshPath = env["CHECK_SSH"], let noisyPath = env["CHECK_NOISY_SSH"], let run = env["CHECK_RUN"] else {
    print("run this through Tools/FilesCheck/run.sh"); exit(2)
}
let fm = FileManager.default
let socket = TmuxSocket.standard
let local = TmuxTransport.local(tmuxPath: "/usr/bin/false", socket: socket)
let overSSH = TmuxTransport(
    kind: .ssh(SSHTarget(destination: "t", sshPath: sshPath, controlPath: run + "/cm-%C")),
    tmuxPath: "tmux", socket: socket
)
let noisy = TmuxTransport(
    kind: .ssh(SSHTarget(destination: "t", sshPath: noisyPath, controlPath: run + "/none")),
    tmuxPath: "tmux", socket: socket
)

/// Pump the main queue until `body`'s completion fires; the helper delivers
/// there.
func wait<T>(_ seconds: TimeInterval = 90, _ body: (@escaping (T) -> Void) -> Void) -> T? {
    nonisolated(unsafe) var result: T?
    body { result = $0 }
    let deadline = Date(timeIntervalSinceNow: seconds)
    while result == nil, Date() < deadline {
        RunLoop.main.run(mode: .default, before: Date(timeIntervalSinceNow: 0.02))
    }
    return result
}

func mkdir(_ path: String) { try! fm.createDirectory(atPath: path, withIntermediateDirectories: true) }

// MARK: - The reader on its own

func frame(_ names: [String], kinds: String, stats: [String], links: [String]? = nil) -> ([String], [Data]) {
    let blob = names.reduce(into: Data()) { $0.append(Data($1.utf8)); $0.append(0) }
    let statBlob = Data(stats.map { $0 + "\n" }.joined().utf8)
    guard let links else { return (["NAMES \(names.count)", "KINDS \(kinds)"], [blob, statBlob]) }
    return (["NAMES \(names.count)", "KINDS \(kinds)", "LINKS"],
            [blob, statBlob, Data(links.map { $0 + "\n" }.joined().utf8)])
}

do {
    let (h, b) = frame(["a", "l1", "dir", "l2"], kinds: "fldl",
                       stats: ["1 2 10 100", "1 5 3 150", "1 3 64 200", "1 4 7 300"],
                       links: ["1 9 4096 400", "1 8 512 500"])
    if case .success(let e) = FileListing.parseHelperList(headers: h, blobs: b) {
        check("reader: entries in order", e.map(\.name) == ["a", "l1", "dir", "l2"])
        check("reader: kinds", e.map(\.kind) == [.file, .linkToFile, .directory, .linkToFile])
        check("reader: each link to a file takes its own target's size and time",
              e[1].size == 4096 && e[1].modified == 400 && e[3].size == 512 && e[3].modified == 500, "\(e)")
    } else { check("reader: a well-formed frame parses", false) }

    let (hs, bs) = frame(["l1", "l2"], kinds: "ll", stats: ["1 5 3 150", "1 4 7 300"], links: ["1 9 4096 400"])
    if case .success(let e) = FileListing.parseHelperList(headers: hs, blobs: bs) {
        check("reader: link targets that do not pair up are not used", e[0].size == 3 && e[1].size == 7, "\(e)")
    } else { check("reader: a short LINKS blob still parses", false) }

    let (hv, bv) = frame(["kept", "vanished"], kinds: "f-", stats: ["1 2 3 4", "- - - -"])
    if case .success(let e) = FileListing.parseHelperList(headers: hv, blobs: bv) {
        check("reader: a name that vanished on the host is dropped", e.map(\.name) == ["kept"])
    } else { check("reader: a vanished name parses", false) }

    let (h2, b2) = frame(["a", "b"], kinds: "f", stats: ["1 2 3 4", "1 2 3 4"])
    if case .failure = FileListing.parseHelperList(headers: h2, blobs: b2) {
        check("reader: kinds that do not match the names refuse the frame", true)
    } else { check("reader: kinds that do not match the names refuse the frame", false) }

    let (h3, b3) = frame(["a", "b"], kinds: "ff", stats: ["1 2 3 4"])
    if case .success(let e) = FileListing.parseHelperList(headers: h3, blobs: b3) {
        check("reader: stat lines that do not pair up are dropped, never guessed",
              e.allSatisfy { $0.size == nil && $0.modified == nil })
    } else { check("reader: a short stat blob still lists the names", false) }

    let (h4, b4) = frame(["gone"], kinds: "f", stats: ["- - - -"])
    if case .success(let e) = FileListing.parseHelperList(headers: h4, blobs: b4) {
        check("reader: a name the host could not stat has no size", e.first?.size == nil)
    } else { check("reader: - - - - parses", false) }

    var latin = Data("caf".utf8); latin.append(0xE9); latin.append(0)
    if case .success(let e) = FileListing.parseHelperList(
        headers: ["NAMES 1", "KINDS f"], blobs: [latin, Data("1 2 3 4\n".utf8)]
    ) {
        check("reader: a name that is not UTF-8 is marked inexact", e.first?.nameIsExact == false)
    } else { check("reader: a Latin-1 name parses", false) }

    if case .success(let e) = FileListing.parseHelperList(headers: ["NAMES 0", "KINDS "], blobs: [Data(), Data()]) {
        check("reader: an empty folder", e.isEmpty)
    } else { check("reader: an empty folder parses", false) }

    if case .failure = FileListing.parseHelperList(headers: ["KINDS f"], blobs: [Data(), Data()]) {
        check("reader: no NAMES line is refused", true)
    } else { check("reader: no NAMES line is refused", false) }

    check("join and parent", FileListing.join("/", "a") == "/a" && FileListing.join("/x/", "a") == "/x/a"
          && FileListing.join("/x", "a") == "/x/a" && FileListing.parent(of: "/x/y") == "/x"
          && FileListing.parent(of: "/x") == "/" && FileListing.parent(of: "/") == nil
          && FileListing.parent(of: "/x/y/") == "/x")
}

// MARK: - An awkward folder

let awkward = run + "/awkward folder ' \" é"
mkdir(awkward)
let awkwardNames = [
    "plain.txt", "with space.txt", "quote'single", "double\"quote", "new\nline", "tab\there",
    "naïve-日本.txt", ".hidden", "..dots", "-dash", "*", "trailing newline\n", "back\\slash",
]
for (i, name) in awkwardNames.enumerated() {
    try! Data(repeating: UInt8(i), count: i * 37 + 1).write(to: URL(fileURLWithPath: awkward + "/" + name))
}
mkdir(awkward + "/sub dir")
try! fm.createSymbolicLink(atPath: awkward + "/link to file", withDestinationPath: awkward + "/plain.txt")
try! fm.createSymbolicLink(atPath: awkward + "/link to dir", withDestinationPath: "sub dir")
try! fm.createSymbolicLink(atPath: awkward + "/broken link", withDestinationPath: "/nonexistent/attache")
_ = mkfifo(awkward + "/fifo", 0o600)

let expectedKinds: [String: FileEntry.Kind] = {
    var kinds = Dictionary(uniqueKeysWithValues: awkwardNames.map { ($0, FileEntry.Kind.file) })
    kinds["sub dir"] = .directory
    kinds["link to file"] = .linkToFile
    kinds["link to dir"] = .linkToDirectory
    kinds["broken link"] = .brokenLink
    kinds["fifo"] = .other
    return kinds
}()

func agrees(_ entries: [FileEntry], _ label: String) {
    let byName = Dictionary(entries.map { ($0.name, $0) }, uniquingKeysWith: { a, _ in a })
    check("\(label): every name, nothing more", Set(byName.keys) == Set(expectedKinds.keys),
          "missing \(Set(expectedKinds.keys).subtracting(byName.keys).map(\.debugDescription)), "
              + "extra \(Set(byName.keys).subtracting(expectedKinds.keys).map(\.debugDescription))")
    check("\(label): every kind", expectedKinds.allSatisfy { byName[$0.key]?.kind == $0.value },
          "\(entries.map { "\($0.name.debugDescription)=\($0.kind)" })")
    var sizesOK = true, timesOK = true
    for (name, kind) in expectedKinds where kind == .file || kind == .linkToFile {
        let attributes = try! fm.attributesOfItem(atPath: (awkward + "/" + name as NSString).resolvingSymlinksInPath)
        let size = (attributes[.size] as! NSNumber).uint64Value
        let time = Int64(floor((attributes[.modificationDate] as! Date).timeIntervalSince1970))
        if byName[name]?.size != size { sizesOK = false }
        if byName[name]?.modified != time { timesOK = false }
    }
    check("\(label): every size", sizesOK)
    check("\(label): every modification time", timesOK)
    check("\(label): every name exact", entries.allSatisfy(\.nameIsExact))
}

func listOver(_ helper: RemoteHelper, _ path: String) -> Result<[FileEntry], FileListing.Failure>? {
    let outcome: HelperOutcome<RemoteFolderFrame>? = wait { done in helper.list(path: path) { done($0) } }
    switch outcome {
    case .answered(let f)?: return FileListing.parseHelperList(headers: f.headers, blobs: f.blobs)
    case .absent?: return .failure(.absent)
    case .unavailable(let why)?: return .failure(.unavailable(why))
    case nil: return nil
    }
}

check("helper script still carries no single quote", !RemoteHelperScript.script.contains("'"))

if case .success(let e) = FileListing.listLocal(path: awkward) { agrees(e, "local listing") }
else { check("local listing answers", false) }
check("local listing: absent", FileListing.listLocal(path: run + "/nope") == .failure(.absent))

let localHelper = RemoteHelper(label: "files-local") { ["/bin/sh", "-c", RemoteHelperScript.script] }
localHelper.start()
switch listOver(localHelper, awkward) {
case .success(let e)?: agrees(e, "LIST over /bin/sh")
case let other: check("LIST over /bin/sh answers", false, "\(String(describing: other))")
}
check("LIST: a missing folder is absent", listOver(localHelper, run + "/nope").map { $0 == .failure(.absent) } == true)
if case .failure(.unavailable(let why))? = listOver(localHelper, awkward + "/plain.txt") {
    check("LIST: a file is not listed as a folder", why.contains("unreadable"), why)
} else { check("LIST: a file is not listed as a folder", false) }
mkdir(run + "/locked")
chmod(run + "/locked", 0)
if case .failure(.unavailable)? = listOver(localHelper, run + "/locked") {
    check("LIST: an unreadable folder says so, not \"empty\"", true)
} else { check("LIST: an unreadable folder says so, not \"empty\"", false) }
chmod(run + "/locked", 0o755)
let emptyDir = run + "/empty"
mkdir(emptyDir)
check("LIST: an empty folder", listOver(localHelper, emptyDir).map { (try? $0.get())?.isEmpty == true } == true)

// Long names until one `stat` would overflow the argument list (macOS:
// 1 MiB): the reply has to come from the one-stat-per-name road, and still
// pair every size with its own name.
let big = run + "/big"
mkdir(big)
let longStem = String(repeating: "x", count: 200)
let bigCount = 6000
for i in 0..<bigCount {
    fm.createFile(atPath: "\(big)/\(longStem)-\(i)", contents: Data(count: i % 97))
}
let started = Date()
switch listOver(localHelper, big) {
case .success(let e)?:
    let sizesPair = e.allSatisfy { entry in
        guard let n = Int(entry.name.split(separator: "-").last ?? "") else { return false }
        return entry.size == UInt64(n % 97)
    }
    check("LIST: a folder too big for one stat lists all \(bigCount)", e.count == bigCount, "\(e.count)")
    check("LIST: … with every size beside its own name", sizesPair)
    print("     (\(bigCount) names of 200+ bytes in \(String(format: "%.1f", Date().timeIntervalSince(started))) s)")
case let other: check("LIST: a folder too big for one stat answers", false, "\(String(describing: other))")
}
check("helper still up after the big folder", localHelper.isUp)

let sshHelper = RemoteHelper(label: "files-ssh") { overSSH.helperArgv(script: RemoteHelperScript.script) }
sshHelper.start()
switch listOver(sshHelper, awkward) {
case .success(let e)?: agrees(e, "LIST over ssh")
case let other: check("LIST over ssh answers", false, "\(String(describing: other))")
}

// MARK: - The mirror

do {
    let root = URL(fileURLWithPath: "/tmp/mirror")
    check("mirror: host / path", FileMirror.localURL(root: root, host: "mini", remotePath: "/home/u/a b/c.txt")?.path
          == "/tmp/mirror/mini/home/u/a b/c.txt")
    check("mirror: repeated slashes fold", FileMirror.localURL(root: root, host: "mini", remotePath: "//home//u/")?.path
          == "/tmp/mirror/mini/home/u")
    check("mirror: a host name with a slash is one folder",
          FileMirror.localURL(root: root, host: "a/b", remotePath: "/x")?.path == "/tmp/mirror/a_b/x")
    check("mirror: a dotted host name is not hidden", FileMirror.hostFolderName(".h") == "_h")
    check("mirror: .. cannot climb out", FileMirror.localURL(root: root, host: "h", remotePath: "/a/../../etc") == nil)
    check("mirror: . is refused", FileMirror.localURL(root: root, host: "h", remotePath: "/a/./b") == nil)
    check("mirror: relative is refused", FileMirror.localURL(root: root, host: "h", remotePath: "a/b") == nil)
    check("mirror: the root itself is not a file", FileMirror.localURL(root: root, host: "h", remotePath: "/") == nil)
    check("mirror: a newline is just a byte of a name",
          FileMirror.localURL(root: root, host: "h", remotePath: "/a/new\nline")?.lastPathComponent == "new\nline")

    typealias S = FileMirror.State
    check("state: no copy", FileMirror.state(remoteSize: 5, remoteModified: 9, localSize: nil, localModified: nil) == S.hostOnly)
    check("state: same size and time", FileMirror.state(remoteSize: 5, remoteModified: 9, localSize: 5, localModified: 9) == S.downloaded)
    check("state: host newer", FileMirror.state(remoteSize: 5, remoteModified: 10, localSize: 5, localModified: 9) == S.changedOnHost)
    check("state: copy newer", FileMirror.state(remoteSize: 5, remoteModified: 9, localSize: 6, localModified: 12) == S.changedHere)
    check("state: same time, other size", FileMirror.state(remoteSize: 5, remoteModified: 9, localSize: 6, localModified: 9) == S.changedHere)
    check("state: host could not stat", FileMirror.state(remoteSize: nil, remoteModified: nil, localSize: 6, localModified: 9) == S.downloaded)
}

// MARK: - Transfers

/// Every byte value, many times over, and then some pseudo-random bytes —
/// 3 MiB in all, so a transfer spans many pipe reads.
let payload: Data = {
    var d = Data((0..<256).map(UInt8.init))
    d.append(Data((0..<256).map { UInt8(255 - $0) }))
    var x: UInt64 = 0x9E3779B97F4A7C15
    while d.count < 3 << 20 {
        x ^= x << 13; x ^= x >> 7; x ^= x << 17
        d.append(UInt8(truncatingIfNeeded: x))
    }
    return d
}()
let source = URL(fileURLWithPath: run + "/source.bin")
try! payload.write(to: source)

let transferNames = ["plain.bin", "with space.bin", "quote'single", "double\"quote", "new\nline", "naïve 日本.bin",
                     "-dash", "$HOME", "`date`", "semi;colon", "*"]

func exercise(_ transport: TmuxTransport, _ label: String) {
    let folder = run + "/\(label) up ' \" ü"
    mkdir(folder)
    let mirror = URL(fileURLWithPath: run + "/mirror-\(label)")
    var exact = true, stamped = true, uploaded = true, stateOK = true
    for name in transferNames {
        let remote = FileListing.join(folder, name)
        switch FileTransfer.upload(transport: transport, file: source, remotePath: remote, replace: false) {
        case .success(let stat):
            if stat.size != UInt64(payload.count) || (try? Data(contentsOf: URL(fileURLWithPath: remote))) != payload {
                uploaded = false; print("     upload not exact: \(name.debugDescription)")
            }
        case .failure(let f): uploaded = false; print("     upload failed: \(name.debugDescription) \(f)")
        }
        guard let copy = FileMirror.localURL(root: mirror, host: "t", remotePath: remote) else { exact = false; continue }
        switch FileTransfer.download(transport: transport, remotePath: remote, to: copy) {
        case .success(let stat):
            if (try? Data(contentsOf: copy)) != payload { exact = false; print("     download not exact: \(name.debugDescription)") }
            let hostTime = Int64(floor(((try? fm.attributesOfItem(atPath: remote))?[.modificationDate] as? Date)?
                .timeIntervalSince1970 ?? 0))
            if stat.modified != hostTime || FileMirror.localStat(copy)?.modified != hostTime { stamped = false }
            let entry = FileEntry(name: name, kind: .file, size: stat.size, modified: hostTime)
            if FileMirror.state(of: entry, at: copy) != .downloaded { stateOK = false }
        case .failure(let f): exact = false; print("     download failed: \(name.debugDescription) \(f)")
        }
    }
    check("\(label): upload is byte-exact through every awkward name", uploaded)
    check("\(label): download is byte-exact into the mirror", exact)
    check("\(label): the copy carries the host file's time", stamped)
    check("\(label): a fresh copy reads as downloaded", stateOK)

    let remote = FileListing.join(folder, "plain.bin")
    let copy = FileMirror.localURL(root: mirror, host: "t", remotePath: remote)!
    // The host's file moves on: newer time, different bytes.
    try! Data("changed on the host".utf8).write(to: URL(fileURLWithPath: remote))
    try! fm.setAttributes([.modificationDate: Date().addingTimeInterval(120)], ofItemAtPath: remote)
    let newer = FileEntry(name: "plain.bin", kind: .file, size: 19,
                          modified: Int64(Date().addingTimeInterval(120).timeIntervalSince1970))
    check("\(label): the host changing it reads as changed on the host", FileMirror.state(of: newer, at: copy) == .changedOnHost)
    if case .success = FileTransfer.download(transport: transport, remotePath: remote, to: copy) {
        check("\(label): downloading again brings the new bytes", (try? Data(contentsOf: copy)) == Data("changed on the host".utf8))
    } else { check("\(label): downloading again succeeds", false) }
    try! Data("edited here".utf8).write(to: copy)
    try! fm.setAttributes([.modificationDate: Date().addingTimeInterval(600)], ofItemAtPath: copy.path)
    check("\(label): editing the copy reads as changed here", FileMirror.state(of: newer, at: copy) == .changedHere)

    let before = try! Data(contentsOf: URL(fileURLWithPath: remote))
    check("\(label): an upload that may not replace refuses an existing name",
          FileTransfer.upload(transport: transport, file: source, remotePath: remote, replace: false) == .failure(.exists))
    check("\(label): … and leaves it untouched", (try? Data(contentsOf: URL(fileURLWithPath: remote))) == before)
    switch FileTransfer.uploadKeepingBoth(transport: transport, file: source, folder: folder, name: "plain.bin") {
    case .success(let r): check("\(label): keeping both picks the next free name", r.path == FileListing.join(folder, "plain 2.bin"), r.path)
    case .failure(let f): check("\(label): keeping both succeeds", false, "\(f)")
    }
    chmod(remote, 0o755)
    if case .success = FileTransfer.upload(transport: transport, file: source, remotePath: remote, replace: true) {
        let mode = ((try? fm.attributesOfItem(atPath: remote))?[.posixPermissions] as? NSNumber)?.intValue
        check("\(label): replacing writes the new bytes and keeps the mode",
              (try? Data(contentsOf: URL(fileURLWithPath: remote))) == payload && mode == 0o755, "mode \(String(describing: mode))")
    } else { check("\(label): replacing succeeds", false) }
    let leftovers = (try? fm.contentsOfDirectory(atPath: folder))?.filter { $0.hasPrefix(".attache-upload") } ?? ["?"]
    check("\(label): no temporary file is left on the host", leftovers.isEmpty, "\(leftovers)")
    let mirrorLeft = (try? fm.contentsOfDirectory(atPath: copy.deletingLastPathComponent().path))?
        .filter { $0.hasPrefix(".attache-download") } ?? ["?"]
    check("\(label): no temporary file is left in the mirror", mirrorLeft.isEmpty, "\(mirrorLeft)")

    check("\(label): downloading what is not there is absent",
          FileTransfer.download(transport: transport, remotePath: folder + "/nope", to: mirror.appendingPathComponent("nope"))
              == .failure(.absent))
    check("\(label): a folder is not downloaded",
          FileTransfer.download(transport: transport, remotePath: folder, to: mirror.appendingPathComponent("dir"))
              == .failure(.notAFile))
    check("\(label): uploading into a missing folder says so",
          FileTransfer.upload(transport: transport, file: source, remotePath: folder + "/no/such", replace: true)
              == .failure(.noFolder))
    mkdir(folder + "/a folder")
    check("\(label): a folder of the same name is not replaced",
          FileTransfer.upload(transport: transport, file: source, remotePath: folder + "/a folder", replace: true)
              == .failure(.folderInTheWay))
    let blocked = mirror.appendingPathComponent("blocked")
    mkdir(blocked.path)
    check("\(label): a local folder where the copy would go is not replaced",
          FileTransfer.download(transport: transport, remotePath: remote, to: blocked) == .failure(.folderInTheWay))
}

exercise(local, "local")
exercise(overSSH, "ssh")

do {
    // A login shell that prints first: the banner, and a line that only
    // starts like the marker, are both dropped.
    let folder = run + "/noisy"
    mkdir(folder)
    let remote = folder + "/n.bin"
    if case .success = FileTransfer.upload(transport: noisy, file: source, remotePath: remote, replace: false) {
        check("noisy shell: the upload still lands exactly", (try? Data(contentsOf: URL(fileURLWithPath: remote))) == payload)
    } else { check("noisy shell: the upload succeeds", false) }
    let copy = URL(fileURLWithPath: run + "/noisy-copy/n.bin")
    if case .success = FileTransfer.download(transport: noisy, remotePath: remote, to: copy) {
        check("noisy shell: the banner is not in the download", (try? Data(contentsOf: copy)) == payload)
    } else { check("noisy shell: the download succeeds", false) }
}

do {
    // A chat drop: into the folder beside, never over; a file already in the
    // folder on this Mac is used where it is.
    let folder = run + "/drops ü"
    mkdir(folder)
    let first = FileTransfer.saveDropped(file: source, into: folder, transport: overSSH)
    let second = FileTransfer.saveDropped(file: source, into: folder, transport: overSSH)
    check("chat drop: saved under its own name, then beside it",
          (try? first.get()) == folder + "/source.bin" && (try? second.get()) == folder + "/source 2.bin",
          "\(first) \(second)")
    check("chat drop: the copy is exact", (try? Data(contentsOf: URL(fileURLWithPath: folder + "/source 2.bin"))) == payload)
    let inPlace = URL(fileURLWithPath: folder + "/source.bin")
    check("chat drop: a file already in the folder here is not copied",
          (try? FileTransfer.saveDropped(file: inPlace, into: folder + "/", transport: local).get()) == inPlace.path
              && !fm.fileExists(atPath: folder + "/source 3.bin"))
}

check("names: keep both",FileTransfer.candidateName("a.txt", attempt: 1) == "a.txt"
      && FileTransfer.candidateName("a.txt", attempt: 2) == "a 2.txt"
      && FileTransfer.candidateName(".bashrc", attempt: 3) == ".bashrc 3"
      && FileTransfer.candidateName("Makefile", attempt: 2) == "Makefile 2")

// MARK: - The pin, through a real tmux

let pins = [
    "/plain/path", "/with space/and 'single' and \"double\"", "/naïve/日本語", "/#{pane_id}/#(echo hi)",
    "/$HOME/~/x", "/ends with;", "/semi;colon/\\backslash", "/tab-less/%percent",
]
check("pin: control characters are refused", !FilesPin.isPinnable("/a\nb") && !FilesPin.isPinnable("/a\tb"))
check("pin: relative paths are refused", !FilesPin.isPinnable("a/b") && FilesPin.setCommand(window: "@1", path: "a") == nil)
check("pin: only window ids are targeted", FilesPin.setCommand(window: "main", path: "/x") == nil
      && FilesPin.setCommand(window: "@1; kill-server", path: "/x") == nil)
check("folder: the pin wins, then the pane", FilesFolder.resolve(pin: "/p", panePath: "/q") == FilesFolder(path: "/p", pinned: true)
      && FilesFolder.resolve(pin: nil, panePath: "/q") == FilesFolder(path: "/q", pinned: false)
      && FilesFolder.resolve(pin: "", panePath: nil) == nil)

if let tmux = env["CHECK_TMUX"], !tmux.isEmpty, let name = env["CHECK_TMUX_SOCKET"] {
    func tmuxRun(_ words: [String], input: String? = nil) -> String {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: tmux)
        p.arguments = ["-L", name, "-f", "/dev/null", "-u"] + words
        let out = Pipe()
        p.standardOutput = out
        p.standardError = FileHandle.nullDevice
        let inPipe = Pipe()
        p.standardInput = input == nil ? FileHandle.nullDevice : inPipe
        try! p.run()
        if let input {
            inPipe.fileHandleForWriting.write(Data(input.utf8))
            try? inPipe.fileHandleForWriting.close()
        }
        let data = out.fileHandleForReading.readDataToEndOfFile()
        p.waitUntilExit()
        return String(decoding: data, as: UTF8.self)
    }
    _ = tmuxRun(["new-session", "-d", "-s", "pincheck", "-x", "80", "-y", "24"])
    let window = tmuxRun(["display-message", "-p", "-t", "pincheck", "#{window_id}"])
        .trimmingCharacters(in: .whitespacesAndNewlines)
    /// The command goes through a control client's command parser — the
    /// path the app's own connection takes — and the value comes back from a
    /// format, which is what the rail's subscription expands.
    func viaControl(_ command: String) -> [[String]] {
        let read = FilesPin.readCommand(window: window)!
        let output = tmuxRun(["-C", "attach", "-t", "pincheck"], input: command + "\n" + read + "\n")
        var blocks: [[String]] = [], current: [String]?
        for line in output.components(separatedBy: "\n") {
            if line.hasPrefix("%begin "), line.hasSuffix(" 1") { current = [] }
            else if line.hasPrefix("%end ") || line.hasPrefix("%error ") {
                if let c = current { blocks.append(c) }
                current = nil
            } else if current != nil { current!.append(line) }
        }
        return blocks
    }
    var allBack = true
    for pin in pins {
        let blocks = viaControl(FilesPin.setCommand(window: window, path: pin)!)
        let back = blocks.last?.first
        if back != pin { allBack = false; print("     pin \(pin.debugDescription) came back as \(String(describing: back?.debugDescription))") }
        let shown = tmuxRun(["show-options", "-wv", "-t", window, FilesPin.windowOption])
        if shown != pin + "\n" { allBack = false; print("     show-options gave \(shown.debugDescription) for \(pin.debugDescription)") }
    }
    check("pin: every awkward path reads back from tmux byte for byte", allBack)
    let cleared = viaControl(FilesPin.setCommand(window: window, path: nil)!)
    check("pin: unpinning leaves the option unset", cleared.last?.first ?? "" == ""
          && tmuxRun(["show-options", "-w", "-t", window]).contains(FilesPin.windowOption) == false)
} else {
    check("pin: tmux found for the round trip", false)
}

localHelper.stop()
sshHelper.stop()
print(failures == 0 ? "all pass" : "\(failures) failed")
exit(failures == 0 ? 0 : 1)
