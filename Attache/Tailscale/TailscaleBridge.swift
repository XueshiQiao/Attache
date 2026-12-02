//
//  TailscaleBridge.swift
//  Attache
//
//  The Unix socket that ssh's ProxyCommand reaches the embedded Tailscale
//  node through. No AppKit: this is plumbing between two file descriptors.
//

import Foundation

/// Serves `EmbeddedTailscale.socketPath`. The app starts `/usr/bin/ssh` as a
/// child, and the embedded node's network exists only inside this process,
/// so a host with the switch on gets `-o ProxyCommand=attache-ts-proxy …`:
/// that helper connects here and names the target, this dials it through the
/// node, and from then on bytes are copied both ways until either side ends.
///
/// The exchange, one line each way before the copying starts:
///
/// ```
/// helper → bridge   "<host> <port>\n"
/// bridge → helper   "OK\n"  or  "ERR <why>\n"
/// ```
///
/// The answer exists so a failure reaches the person as a sentence — the
/// helper prints `why` on ssh's stderr — rather than as ssh's "Connection
/// closed by UNKNOWN port 65535".
///
/// A connection can arrive before the node is up: the app starts the bridge
/// and the node together at launch, and a host's ssh may be quicker than a
/// login. It waits for the node, up to `readyTimeout`, rather than failing a
/// master that would have worked a few seconds later.
nonisolated final class TailscaleBridge: @unchecked Sendable {
    enum Dialed { case connected(Int32), failed(String) }
    typealias Dial = @Sendable (_ target: String) -> Dialed

    private let lock = NSCondition()
    private var listener: Int32 = -1
    private var dial: Dial?
    private var socketPath = ""
    /// Every descriptor a live connection holds, so `stop` can end them.
    private var open = Set<Int32>()
    private var generation = 0
    private var dialed = 0

    /// How many connections have been dialed through the node since launch.
    /// `TailscaleCheck` reads it to confirm that data connections ride the
    /// ssh master instead of each costing a ProxyCommand.
    var dialedCount: Int {
        lock.lock(); defer { lock.unlock() }
        return dialed
    }

    static let readyTimeout: TimeInterval = 45

    /// Starts listening. Returns why it could not, or nil.
    func start(socketPath: String) -> String? {
        lock.lock(); defer { lock.unlock() }
        guard listener < 0 else { return nil }
        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        let bytes = Array(socketPath.utf8)
        guard bytes.count < MemoryLayout.size(ofValue: addr.sun_path) else {
            return "The socket path is longer than macOS allows (\(bytes.count) bytes)."
        }
        withUnsafeMutableBytes(of: &addr.sun_path) { raw in
            raw.copyBytes(from: bytes)
            raw[bytes.count] = 0
        }
        let fd = socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { return "Could not make a socket (errno \(errno))." }
        // A socket file left by a run that crashed refuses the bind; the
        // directory is this app's own and 0700, so nothing else's is here.
        unlink(socketPath)
        let bound = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                bind(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        guard bound == 0, listen(fd, 16) == 0 else {
            let code = errno
            close(fd)
            return "Could not listen on the socket (errno \(code))."
        }
        chmod(socketPath, 0o600)
        listener = fd
        self.socketPath = socketPath
        generation += 1
        let thread = Thread { [weak self] in self?.acceptLoop(fd) }
        thread.name = "Tailscale bridge"
        thread.start()
        return nil
    }

    /// The node is up: connections waiting for it go ahead.
    func setReady(_ dial: @escaping Dial) {
        lock.lock()
        self.dial = dial
        lock.broadcast()
        lock.unlock()
    }

    /// The node went away; new connections wait again.
    func setNotReady() {
        lock.lock()
        dial = nil
        lock.unlock()
    }

    /// Stops listening and ends every connection.
    func stop() {
        lock.lock()
        let fd = listener
        listener = -1
        dial = nil
        generation += 1
        let live = open
        open.removeAll()
        let path = socketPath
        lock.broadcast()
        lock.unlock()
        if fd >= 0 {
            // shutdown wakes the blocked accept; close alone does not.
            shutdown(fd, SHUT_RDWR)
            close(fd)
            unlink(path)
        }
        for d in live { shutdown(d, SHUT_RDWR) }
    }

    // MARK: - Connections

    private func acceptLoop(_ fd: Int32) {
        while true {
            let client = accept(fd, nil, nil)
            if client < 0 {
                if errno == EINTR { continue }
                return
            }
            // A ProxyCommand that died must not kill the app.
            var on: Int32 = 1
            setsockopt(client, SOL_SOCKET, SO_NOSIGPIPE, &on, socklen_t(MemoryLayout<Int32>.size))
            let thread = Thread { [weak self] in self?.serve(client) }
            thread.name = "Tailscale bridge connection"
            thread.start()
        }
    }

    private func serve(_ client: Int32) {
        guard track(client) else { close(client); return }
        defer { untrack(client); close(client) }

        guard let target = Self.readTarget(client) else {
            Self.reply(client, "ERR The request was not \"<host> <port>\".")
            return
        }
        guard let dial = waitForDial() else {
            Self.reply(client, "ERR Attaché's Tailscale is not connected. Check Settings → Tailscale.")
            return
        }
        let conn: Int32
        switch Self.hedgedDial(dial, target) {
        case .failed(let why):
            Self.reply(client, "ERR Attaché's Tailscale could not reach \(target): \(why)")
            return
        case .connected(let fd):
            conn = fd
        }
        lock.lock(); dialed += 1; lock.unlock()
        guard track(conn) else { close(conn); return }
        defer { untrack(conn); close(conn) }
        Self.reply(client, "OK")

        let upstream = Thread { Self.pump(from: client, to: conn) }
        upstream.start()
        Self.pump(from: conn, to: client)
        while !upstream.isFinished { usleep(10_000) }
    }

    // MARK: - Dialing

    static let hedgeInterval: TimeInterval = 4
    static let dialDeadline: TimeInterval = 25

    /// Dials `target`, and if that attempt has not finished after
    /// `hedgeInterval`, dials again beside it, until one connects or
    /// `dialDeadline` passes. The first to connect wins; any later one is
    /// closed as it arrives.
    ///
    /// Measured 2026-12-02 on the real tailnet: the first dial after the node
    /// came up — while it was still on the netmap cached from its last run,
    /// before control sent a fresh one — never returned within 40 s, while a
    /// second dial made a moment later connected in 0.8 s. tsnet offers no
    /// way to cancel a dial, so the stuck one is left to finish on its own
    /// thread and its connection, if it ever makes one, is closed.
    static func hedgedDial(_ dial: @escaping Dial, _ target: String) -> Dialed {
        final class Race: @unchecked Sendable {
            let lock = NSCondition()
            var winner: Int32?
            var failure: String?
            var finished = 0
            var over = false
            func offer(_ result: Dialed) {
                lock.lock(); defer { lock.unlock() }
                finished += 1
                switch result {
                case .connected(let fd):
                    if winner == nil, !over { winner = fd } else { close(fd) }
                case .failed(let why):
                    failure = why
                }
                lock.broadcast()
            }
        }
        let race = Race()
        let deadline = Date().addingTimeInterval(dialDeadline)
        var started = 0
        race.lock.lock()
        defer { race.lock.unlock() }
        while true {
            started += 1
            let attempt = Thread { race.offer(dial(target)) }
            attempt.name = "Tailscale bridge dial"
            attempt.start()
            let next = min(Date().addingTimeInterval(hedgeInterval), deadline)
            // Wait for a winner, for this round's time, or — when every
            // attempt so far came back failed — no longer than that.
            while race.winner == nil, race.finished < started, Date() < next {
                _ = race.lock.wait(until: next)
            }
            if let fd = race.winner { return .connected(fd) }
            if Date() >= deadline {
                race.over = true
                return .failed(race.failure ?? "no answer within \(Int(dialDeadline)) s")
            }
            if race.finished == started {
                // Every attempt failed outright (no route, refused): try again
                // at the next round rather than at once.
                _ = race.lock.wait(until: next)
            }
        }
    }

    private func waitForDial() -> Dial? {
        lock.lock(); defer { lock.unlock() }
        let mine = generation
        let deadline = Date().addingTimeInterval(Self.readyTimeout)
        while dial == nil, generation == mine, listener >= 0 {
            if !lock.wait(until: deadline) { break }
        }
        return generation == mine ? dial : nil
    }

    private func track(_ fd: Int32) -> Bool {
        lock.lock(); defer { lock.unlock() }
        guard listener >= 0 else { return false }
        open.insert(fd)
        return true
    }

    private func untrack(_ fd: Int32) {
        lock.lock(); open.remove(fd); lock.unlock()
    }

    // MARK: - Wire

    /// "<host> <port>", as a dial target (`[v6]:port` for an IPv6 literal).
    /// The host is ssh's `%h` — the HostName the person's config resolves
    /// to — and is refused if it holds anything a host name cannot.
    static func parseTarget(_ line: String) -> String? {
        let words = line.split(separator: " ", omittingEmptySubsequences: false)
        guard words.count == 2, let port = Int(words[1]), (1...65535).contains(port) else { return nil }
        let host = String(words[0])
        guard !host.isEmpty, host.utf8.count <= 255,
              host.unicodeScalars.allSatisfy({ $0.value > 0x20 && $0.value < 0x7f && $0 != "/" })
        else { return nil }
        return host.contains(":") ? "[\(host)]:\(port)" : "\(host):\(port)"
    }

    private static func readTarget(_ fd: Int32) -> String? {
        var line = [UInt8]()
        var byte: UInt8 = 0
        while line.count < 300 {
            guard read(fd, &byte, 1) == 1 else { return nil }
            if byte == 0x0a { return parseTarget(String(decoding: line, as: UTF8.self)) }
            line.append(byte)
        }
        return nil
    }

    private static func reply(_ fd: Int32, _ line: String) {
        let bytes = Array((line + "\n").utf8)
        _ = bytes.withUnsafeBytes { write(fd, $0.baseAddress, bytes.count) }
    }

    /// Copies until EOF or an error, then half-closes the far side so it sees
    /// the end too.
    static func pump(from a: Int32, to b: Int32) {
        var buf = [UInt8](repeating: 0, count: 65536)
        while true {
            let n = read(a, &buf, buf.count)
            if n < 0, errno == EINTR { continue }
            if n <= 0 { break }
            var off = 0
            while off < n {
                let w = buf[off..<n].withUnsafeBytes { write(b, $0.baseAddress, n - off) }
                if w < 0, errno == EINTR { continue }
                if w <= 0 { shutdown(b, SHUT_WR); return }
                off += w
            }
        }
        shutdown(b, SHUT_WR)
    }
}
