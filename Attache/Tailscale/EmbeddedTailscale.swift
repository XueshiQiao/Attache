//
//  EmbeddedTailscale.swift
//  Attache
//
//  The app's own Tailscale node (TailscaleKit, which wraps tsnet), so a Mac
//  with no Tailscale installed, on any network, reaches the owner's hosts.
//  No AppKit here; the settings page and the hosts page only call into it.
//  docs/embedded-tailscale.md has the design and what was measured.
//

import Foundation
import SystemConfiguration
import TailscaleKit

/// One node for the whole app, joined to the tailnet with an auth key or a
/// browser login, and the bridge ssh's `ProxyCommand` reaches it through.
///
/// The node is **not ephemeral**. Measured 2026-12-02: an ephemeral node's
/// saved identity was back to `NeedsLogin` four minutes after it went
/// offline, so every launch would need a new key. Persistent, the login is
/// asked for once and kept in `stateDirectory`.
final class EmbeddedTailscale {
    static let shared = EmbeddedTailscale()

    enum State: Equatable {
        case off
        case starting
        /// Waiting for a login. `url` is where to log in, once tsnet has one.
        case needsLogin(url: String?)
        case running(ipv4: String?)
        case failed(String)
    }

    /// Posted on the main queue whenever `state` changes.
    static let didChange = Notification.Name("EmbeddedTailscale.didChange")

    private(set) var state: State = .off {
        didSet {
            guard state != oldValue else { return }
            NotificationCenter.default.post(name: Self.didChange, object: self)
        }
    }

    private var node: TailscaleNode?
    private var processor: MessageProcessor?
    private var watcher: BusWatcher?
    let bridge = TailscaleBridge()
    /// Bumped by every start and stop, so a bring-up that finishes after the
    /// person turned the node off cannot turn it back on in the UI.
    private var generation = 0

    // MARK: - Where things are

    /// `~/.local/state/attache/tailscale` (honouring `XDG_STATE_HOME`, as
    /// attache-cli does): tsnet's state, which is this node's identity once
    /// it has logged in. `ATTACHE_TAILSCALE_STATE` points a test elsewhere.
    nonisolated static var stateDirectory: URL {
        let environment = ProcessInfo.processInfo.environment
        if let override = environment["ATTACHE_TAILSCALE_STATE"], !override.isEmpty {
            return URL(fileURLWithPath: (override as NSString).expandingTildeInPath, isDirectory: true)
        }
        let base: URL
        if let xdg = environment["XDG_STATE_HOME"], xdg.hasPrefix("/") {
            base = URL(fileURLWithPath: xdg, isDirectory: true)
        } else {
            base = FileManager.default.homeDirectoryForCurrentUser
                .appendingPathComponent(".local/state", isDirectory: true)
        }
        return base.appendingPathComponent("attache/tailscale", isDirectory: true)
    }

    /// Where ssh's ProxyCommand reaches the bridge. Beside the state, in the
    /// same 0700 directory.
    nonisolated static var socketPath: String {
        stateDirectory.appendingPathComponent("proxy.sock").path
    }

    /// The helper ssh runs as its ProxyCommand, beside the app's executable.
    nonisolated static var helperPath: String {
        let executable = Bundle.main.executableURL ?? URL(fileURLWithPath: CommandLine.arguments[0])
        return executable.deletingLastPathComponent().appendingPathComponent("attache-ts-proxy").path
    }

    /// The value of `-o ProxyCommand=` for a host with the switch on. ssh
    /// runs it through the person's shell and expands `%` tokens in all of
    /// it, so both paths are shell-quoted and their own `%` doubled.
    nonisolated static var proxyCommand: String {
        SSHTarget.proxyCommand(helperPath: helperPath, socketPath: socketPath)
    }

    /// tsnet's own control server, unless a test names its local one.
    nonisolated static var controlURL: String {
        let override = ProcessInfo.processInfo.environment["ATTACHE_TAILSCALE_CONTROL_URL"] ?? ""
        return override.isEmpty ? kDefaultControlURL : override
    }

    /// Whether this Mac has logged in before, so starting needs no key.
    nonisolated static var hasSavedLogin: Bool {
        FileManager.default.fileExists(atPath: stateDirectory.appendingPathComponent("tailscaled.state").path)
    }

    /// How the node appears in the tailnet's machine list: "attache-" and
    /// this Mac's local host name, as DNS allows.
    nonisolated static var deviceName: String {
        // TailscaleCheck's real-tailnet run names its node apart from the app's.
        if let name = ProcessInfo.processInfo.environment["ATTACHE_TAILSCALE_HOSTNAME"], !name.isEmpty {
            return name
        }
        let local = (SCDynamicStoreCopyLocalHostName(nil) as String?) ?? "mac"
        let cleaned = local.lowercased().map { $0.isLetter || $0.isNumber ? $0 : "-" }
        let trimmed = String(cleaned).trimmingCharacters(in: CharacterSet(charactersIn: "-"))
        return "attache-" + String((trimmed.isEmpty ? "mac" : trimmed).prefix(40))
    }

    // MARK: - The process environment

    /// tsnet honours `SSLKEYLOGFILE` and writes its TLS session keys to that
    /// file, and the owner's shell sets it — so an app started from a
    /// terminal would log the keys of its connection to Tailscale's servers.
    /// `unsetenv` cannot stop it: TailscaleKit's Go runtime copies the
    /// environment when the framework loads, before `main` (measured
    /// 2026-12-02 — after `unsetenv` tsnet still warned it was writing to the
    /// shell's file). So the variable is dropped and the app executes itself
    /// again, once, and Go starts from the clean copy. The second run finds
    /// the variable gone and goes on. If exec fails the run carries on as it
    /// was, and tsnet keeps writing the file.
    nonisolated static func dropKeyLogFileAndReexecIfNeeded() {
        guard getenv("SSLKEYLOGFILE") != nil else { return }
        unsetenv("SSLKEYLOGFILE")
        var size: UInt32 = 0
        _ = _NSGetExecutablePath(nil, &size)
        var path = [CChar](repeating: 0, count: Int(size) + 1)
        guard _NSGetExecutablePath(&path, &size) == 0 else { return }
        execv(path, CommandLine.unsafeArgv)
    }

    // MARK: - Lifecycle

    /// Starts the bridge and the node. `authKey` is used only when this Mac
    /// has no saved login; it is handed to tsnet and kept nowhere.
    func start(authKey: String? = nil) {
        guard node == nil else { return }
        generation += 1
        let mine = generation
        state = .starting

        let directory = Self.stateDirectory
        do {
            try FileManager.default.createDirectory(
                at: directory, withIntermediateDirectories: true,
                attributes: [.posixPermissions: 0o700])
            // An existing directory keeps its mode through createDirectory.
            chmod(directory.path, 0o700)
        } catch {
            state = .failed("Could not create \(directory.path): \(error.localizedDescription)")
            return
        }
        if let problem = bridge.start(socketPath: Self.socketPath) {
            state = .failed(problem)
            return
        }

        let key = authKey?.trimmingCharacters(in: .whitespacesAndNewlines)
        let config = Configuration(
            hostName: Self.deviceName, path: directory.path,
            authKey: (key?.isEmpty ?? true) ? nil : key,
            controlURL: Self.controlURL, ephemeral: false)
        let node: TailscaleNode
        do {
            node = try TailscaleNode(config: config, logger: TailscaleLog.shared)
        } catch {
            bridge.stop()
            state = .failed(Self.mask("\(error)"))
            return
        }
        self.node = node
        Task { await self.bringUp(node, generation: mine) }
    }

    /// Ends the node and the bridge; the saved login stays.
    func stop() {
        generation += 1
        processor?.cancel()
        processor = nil
        watcher = nil
        bridge.stop()
        if let node {
            Task.detached { try? await node.close() }
        }
        node = nil
        state = .off
    }

    /// Stops, and forgets this Mac's login: the next start needs a key or a
    /// browser login again, and the tailnet's machine list keeps the old
    /// entry until someone removes it there.
    func forgetLogin() {
        stop()
        let directory = Self.stateDirectory
        let names = (try? FileManager.default.contentsOfDirectory(atPath: directory.path)) ?? []
        for name in names {
            try? FileManager.default.removeItem(at: directory.appendingPathComponent(name))
        }
    }

    private func bringUp(_ node: TailscaleNode, generation mine: Int) async {
        guard let handle = await node.tailscale else {
            finish(.failed("TailscaleKit returned no handle."), generation: mine)
            return
        }
        // TailscaleNode's init already ran tailscale_start, which does not
        // wait for a login, so the bus can say where to log in now; `up()`
        // below then waits for the login however long it takes.
        let watcher = BusWatcher { [weak self] notify in
            Task { @MainActor in self?.apply(notify, generation: mine) }
        }
        let api = LocalAPIClient(localNode: node, logger: TailscaleLog.shared)
        let processor = try? await api.watchIPNBus(mask: [.initialState, .noPrivateKeys], consumer: watcher)
        guard mine == generation else { processor?.cancel(); return }
        self.watcher = watcher
        self.processor = processor

        do {
            try await node.up()
            let ipv4 = try? await node.addrs().ip4
            guard mine == generation else { return }
            bridge.setReady { target in
                var conn: Int32 = -1
                guard tailscale_dial(handle, "tcp", target, &conn) == 0, conn >= 0 else {
                    return .failed(Self.mask(Self.errorMessage(handle)))
                }
                return .connected(conn)
            }
            state = .running(ipv4: ipv4)
        } catch {
            finish(.failed(Self.mask("\(error)")), generation: mine)
        }
    }

    private func apply(_ notify: Ipn.Notify, generation mine: Int) {
        guard mine == generation else { return }
        if case .running = state { return }
        if let url = notify.BrowseToURL, !url.isEmpty {
            state = .needsLogin(url: url)
        } else if notify.State == .NeedsLogin || notify.State == .NeedsMachineAuth {
            if case .needsLogin = state { return }
            state = .needsLogin(url: nil)
        }
    }

    private func finish(_ failure: State, generation mine: Int) {
        guard mine == generation else { return }
        stop()
        state = failure
    }

    // MARK: - Text

    nonisolated private static func errorMessage(_ handle: TailscaleHandle) -> String {
        var buf = [CChar](repeating: 0, count: 1024)
        _ = tailscale_errmsg(handle, &buf, buf.count)
        return String(cString: buf)
    }

    /// tsnet's errors quote an auth key's id (`invalid key: API key <id> not
    /// valid`, measured 2026-12-02), and a whole key can appear in a log
    /// line. Neither may reach a log, a notice or the screen.
    nonisolated static func mask(_ text: String) -> String {
        text.replacingOccurrences(of: #"tskey-[A-Za-z0-9-]+"#, with: "tskey-…", options: .regularExpression)
            .replacingOccurrences(of: #"(?i)\b(key:?)\s+[A-Za-z0-9]{6,}"#, with: "$1 …",
                                  options: .regularExpression)
    }
}

/// Hands IPN bus notifications to the main actor.
private actor BusWatcher: MessageConsumer {
    let onNotify: @Sendable (Ipn.Notify) -> Void
    init(_ onNotify: @escaping @Sendable (Ipn.Notify) -> Void) { self.onNotify = onNotify }
    func notify(_ notify: Ipn.Notify) { onNotify(notify) }
    func error(_ error: any Error) {}
}

/// tsnet's log, masked, to `tsnet.log` in the state directory — for
/// diagnosis, and never to stdout, where an agent's shell would read it.
///
/// tsnet writes its own lines straight to `logFileHandle`, past `log(_:)`,
/// so that descriptor is a pipe this reads and masks before anything lands
/// in the file: a failed login's error quotes the key's id.
private final class TailscaleLog: LogSink, @unchecked Sendable {
    static let shared = TailscaleLog()

    let logFileHandle: Int32?
    private let lock = NSLock()

    private init() {
        var fds: [Int32] = [-1, -1]
        if pipe(&fds) == 0 {
            logFileHandle = fds[1]
            let reader = fds[0]
            let thread = Thread { [weak self] in self?.drain(reader) }
            thread.name = "Tailscale log"
            thread.start()
        } else {
            logFileHandle = nil
        }
    }

    func log(_ message: String) { append(message) }

    private func drain(_ fd: Int32) {
        var pending = Data()
        var buf = [UInt8](repeating: 0, count: 8192)
        while true {
            let n = read(fd, &buf, buf.count)
            if n < 0, errno == EINTR { continue }
            if n <= 0 { return }
            pending.append(contentsOf: buf[0..<n])
            while let newline = pending.firstIndex(of: 0x0a) {
                append(String(decoding: pending[pending.startIndex..<newline], as: UTF8.self))
                pending.removeSubrange(pending.startIndex...newline)
            }
        }
    }

    private func append(_ line: String) {
        lock.lock(); defer { lock.unlock() }
        let path = EmbeddedTailscale.stateDirectory.appendingPathComponent("tsnet.log").path
        if !FileManager.default.fileExists(atPath: path) {
            FileManager.default.createFile(atPath: path, contents: nil, attributes: [.posixPermissions: 0o600])
        }
        guard let handle = FileHandle(forWritingAtPath: path) else { return }
        defer { try? handle.close() }
        // A day of a chatty node is a few MB; start over past 4 MB.
        if ((try? handle.seekToEnd()) ?? 0) > 4 << 20 { try? handle.truncate(atOffset: 0) }
        handle.write(Data((EmbeddedTailscale.mask(line) + "\n").utf8))
    }
}
