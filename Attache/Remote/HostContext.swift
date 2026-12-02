//
//  HostContext.swift
//  Attache
//

import Foundation

/// One (host, session) pair — the key everything session-scoped is stored
/// under once more than one machine's sessions share the rail. Session ids
/// are unique only within one server: `$1` exists on every machine.
nonisolated struct SessionKey: Hashable {
    let host: String
    let session: String

    /// One string, for call sites that already key by strings (the sidebar's
    /// entry ids, dictionary keys). `\u{01}` because a host name is validated
    /// against control characters and a session id matches `[$@%]\d+`.
    var composite: String { "\(host)\u{01}\(session)" }

    init(host: String, session: String) {
        self.host = host
        self.session = session
    }

    init?(composite: String) {
        let parts = composite.split(separator: "\u{01}", maxSplits: 1)
        guard parts.count == 2 else { return nil }
        host = String(parts[0])
        session = String(parts[1])
    }
}

/// Everything the app holds for one machine whose tmux it shows: the
/// transport, the `TmuxServer`, and — for a remote host — the ssh pre-flight
/// and the helper channel. The local machine is a `HostContext` too, with
/// the remote pieces absent, so everything above this file iterates hosts
/// instead of special-casing "the" server.
@MainActor
final class HostContext {
    /// "local", or the `[[host]]` name. The first half of every `SessionKey`.
    static let localID = "local"

    let id: String
    let displayName: String
    let transport: TmuxTransport
    let server: TmuxServer
    /// nil on the local host: local features read the disk directly.
    let helper: RemoteHelper?
    let config: HostConfig?
    /// This machine's repositories, resolved and read on this machine. One
    /// service per host because both are caches over one file system, and
    /// paths collide across machines by design — `/Users/me` exists
    /// everywhere.
    let gitStatus: GitStatusService
    /// Prompt-cache estimates for this machine's transcripts, read the same
    /// side of the wire the transcripts live on — a remote path that also
    /// exists locally is the wrong session with the right name.
    let cacheStatus: CacheStatusService
    /// Installs the agent hooks over there. nil locally — the local
    /// installers already exist and write through `FileManager`.
    let agentSetup: RemoteAgentSetup?
    private let preflight: SSHPreflight?

    /// What the rail's host row says.
    enum State: Equatable {
        case connecting
        case ready
        case down(String)
    }

    private(set) var state: State {
        didSet { if state != oldValue { onStateChange?() } }
    }

    var onStateChange: (() -> Void)?

    /// Set once by `retire()`, and checked on every path that could bring
    /// this host back to life. It exists because the ssh pre-flight is
    /// *shared* per ControlPath and its observers are append-only: a context
    /// replaced by an edit still hears the shared master come up, and
    /// without this flag its `probeTmux` would restart the helper and the
    /// server of a host the rail no longer lists — two live connections for
    /// one machine, one of them invisible.
    private(set) var retired = false
    /// Set once this context has gone looking for tmux itself; see
    /// `discoverTmuxPath`.
    private var lookedForTmux = false

    /// False until `start()`. The other half of sharing a pre-flight: its
    /// `addObserver` delivers the *current* state at registration, so a
    /// replacement context built while its predecessor still holds the
    /// master up would probe immediately — against a master retirement is
    /// about to tear down. The failed probe then parks `state` on `.down`,
    /// and the guard in `probeAnswered` discards the real probe that
    /// follows reconnection: a reachable host stuck reading as down, found
    /// in review. Until `start()`, this context only listens.
    private var started = false

    /// Which `probeTmux` the next `probeAnswered` belongs to. Two probes
    /// can be in flight across a reconnect, and their answers can cross;
    /// only the latest may set the state. Also bumped whenever the
    /// pre-flight *leaves* `.up` and on `stop()`/`reconnect()`: a probe
    /// launched against a master that has since died must not hand back a
    /// `.ready` over a connection that is not there.
    private var probeGeneration = 0

    /// One retain on the shared pre-flight, held from `start()` to the
    /// first `stop()`. Tracked so the pair balances exactly once whatever
    /// path teardown takes — the count is shared across hosts on one
    /// master, and an unbalanced pair either strands the master or kills
    /// it under another host.
    private var preflightRetained = false

    /// The remote server's version, once probed. nil until known — and
    /// callers gate *loudly* on the definite no, not on the unknown.
    private(set) var tmuxVersion: TmuxVersion?
    /// False only when a probe *answered* with a version below 3.2. The rail
    /// badges stay quiet rather than wrong, and one warning notice says why.
    private(set) var supportsSubscriptions = true

    var isLocal: Bool { preflight == nil }

    // MARK: - Construction

    static func local(transport: TmuxTransport) -> HostContext {
        HostContext(
            id: localID, displayName: "This Mac", transport: transport,
            config: nil, preflight: nil, helper: nil, state: .ready
        )
    }

    static func remote(config: HostConfig, sshPath: String) -> HostContext {
        let target = SSHTarget(
            destination: config.destination,
            sshPath: sshPath,
            controlPath: Self.controlPath(destination: config.destination,
                                          viaTailscale: config.viaTailscale),
            proxyCommand: config.viaTailscale ? EmbeddedTailscale.proxyCommand : nil
        )
        let transport = TmuxTransport(
            kind: .ssh(target), tmuxPath: config.tmuxPath, socket: config.socket
        )
        let helper = RemoteHelper(label: config.name) {
            transport.helperArgv(script: RemoteHelperScript.script)
        }
        return HostContext(
            id: config.name, displayName: config.name, transport: transport,
            config: config,
            // Shared per ControlPath: two blocks naming one machine ride one
            // master instead of unlinking each other's sockets.
            preflight: SSHPreflight.shared(target: target, label: config.name),
            helper: helper, state: .connecting
        )
    }

    private init(
        id: String, displayName: String, transport: TmuxTransport,
        config: HostConfig?, preflight: SSHPreflight?, helper: RemoteHelper?,
        state: State
    ) {
        self.id = id
        self.displayName = displayName
        self.transport = transport
        self.config = config
        self.preflight = preflight
        self.helper = helper
        self.state = state
        gitStatus = GitStatusService(
            backend: helper.map { RemoteGitStatusBackend(helper: $0) } ?? LocalGitStatusBackend()
        )
        cacheStatus = helper.map { CacheStatusService(helper: $0) } ?? CacheStatusService()
        agentSetup = helper.map {
            RemoteAgentSetup(helper: $0, transport: transport, hostName: displayName)
        }
        server = TmuxServer(transport: transport)
        server.onVersionChange = { [weak self] version in
            self?.tmuxVersion = version
            self?.supportsSubscriptions = version.supportsSubscriptions
        }
        server.onVersionMismatchChange = { [weak self] mismatch in
            self?.versionMismatchChanged(mismatch)
        }

        preflight?.addObserver { [weak self] preflightState in
            self?.preflightChanged(preflightState)
        }
    }

    /// `~/.config/attache/ssh/<destination>` — beside the settings file, not
    /// under `/tmp`, and 0700 because ssh refuses a ControlPath directory
    /// others can write.
    ///
    /// The app's own name rather than ssh's `%C` hash, and that difference is
    /// load-bearing: a master killed uncleanly leaves its socket file behind,
    /// a fresh `ControlMaster=yes` refuses to bind over it, and the only
    /// thing that can clear a socket is code that knows its path — which `%C`
    /// keeps secret by design. The destination is already validated
    /// (no whitespace, quotes or control characters, and `/` cannot appear in
    /// an ssh destination), so it is filesystem-safe verbatim; only a
    /// pathological length falls back to a digest, because `sun_path` caps at
    /// 104 bytes on macOS.
    ///
    /// A host reached through the embedded Tailscale node gets a master of
    /// its own (`+ts`): turning the switch on or off must not leave the host
    /// riding a master that was opened the other way.
    static func controlPath(destination: String, viaTailscale: Bool = false) -> String {
        let directory = FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent(".config/attache/ssh", isDirectory: true)
        try? FileManager.default.createDirectory(
            at: directory, withIntermediateDirectories: true,
            attributes: [.posixPermissions: 0o700]
        )
        var name = viaTailscale ? destination + "+ts" : destination
        if directory.path.utf8.count + 1 + name.utf8.count > 96 {
            // Stable, collision-resistant enough for socket naming, and with
            // a readable prefix so the directory stays diagnosable.
            let digest = destination.utf8.reduce(into: UInt64(1_099_511_628_211)) {
                $0 = ($0 ^ UInt64($1)) &* 1_099_511_628_211
            }
            name = String(name.prefix(24)) + "-" + String(digest, radix: 16) + (viaTailscale ? "+ts" : "")
        }
        return directory.appendingPathComponent(name).path
    }

    // MARK: - Lifecycle

    func start() {
        // Idempotent, and not as a nicety: every unguarded call would
        // increment the shared pre-flight's retain count, and retirement
        // balances exactly one — a double start leaves the master running
        // after its last host is gone (Codex review, round 4).
        guard !retired, !started else { return }
        started = true
        if let preflight {
            preflightRetained = true
            preflight.start()
            // The observer's initial delivery arrived before `started` and
            // was dropped on purpose; ask again now. A master another host
            // already holds up delivers no transition on `start()`, so
            // without this a replacement context would sit connecting
            // forever under a healthy master.
            preflightChanged(preflight.state)
        } else {
            // The local host probes too: the version decides whether reply
            // blocks need the `\ooo` decode, and that is as true of a local
            // 3.5 as a remote one. AppDelegate has already proven a tmux
            // exists here, so the probe failing is news worth a notice.
            probeTmux()
        }
    }

    func stop() {
        // Anything still in flight answers to nobody now.
        probeGeneration &+= 1
        cacheStatus.stop()
        helper?.stop()
        // Exactly one decrement per start, however many times stop runs:
        // the count is shared with every other host on this master, and an
        // extra decrement here takes the master out from under *them*.
        if preflightRetained {
            preflightRetained = false
            preflight?.stop()
        }
        server.stop()
    }

    /// Take this host out of service for good — the settings said so, either
    /// by deleting its block or by replacing it with an edited one. `stop()`
    /// alone is not retirement: the shared pre-flight keeps this context on
    /// its observer list, and the flag is what makes every later callback a
    /// no-op. A retired context is never restarted; an edit builds a fresh
    /// one.
    func retire() {
        guard !retired else { return }
        retired = true
        stop()
    }

    /// The host row was clicked while down: skip the backoff and try now.
    func retry() {
        guard !retired else { return }
        // A version mismatch is down with ssh still up, and `retryNow` only
        // acts on a pre-flight that is down — so clicking the row did nothing.
        // Ask both versions again instead; a fixed host comes back from here.
        if server.versionMismatch != nil {
            probeTmux()
            return
        }
        preflight?.retryNow()
    }

    /// Tear this host's own machinery down and bring it up again, on request
    /// — the "Reconnect" menu item and nothing else. The shared ssh master is
    /// deliberately left alone: it may be carrying another host to the same
    /// machine, it has its own heartbeat for the case where it is the broken
    /// part, and `stop()`/`start()` on a master someone else holds would not
    /// cycle it anyway — the refcount just dips and returns with no observer
    /// ever hearing a change, which is exactly the silence that would leave
    /// this host stopped forever.
    func reconnect() {
        guard !retired, !isLocal else { return }
        probeGeneration &+= 1
        helper?.stop()
        server.stop()
        state = .connecting
        if let preflight, preflight.state == .up {
            probeTmux()
        } else {
            // Down: retry now instead of waiting out the backoff. Still
            // connecting: the pre-flight's own observer will land in
            // `preflightChanged` and probe from there.
            preflight?.retryNow()
        }
    }

    private func preflightChanged(_ preflightState: SSHPreflight.State) {
        guard !retired, started else { return }
        switch preflightState {
        case .idle:
            break
        case .connecting:
            // The master is gone or going; whatever a probe over the old
            // one answers is about a connection that no longer exists.
            probeGeneration &+= 1
            state = .connecting
        case .up:
            probeTmux()
        case .down(let reason):
            probeGeneration &+= 1
            // The mux refusal has a text all its own, and it must read as
            // what it is — the *host's* limit, not tmux going away.
            let said = reason.contains("refused by peer")
                ? "the host's ssh session limit (MaxSessions) is exhausted: \(reason)"
                : reason
            state = .down(said)
            server.stop()
            helper?.stop()
        }
    }

    /// The binary and the running server are different tmux versions, or
    /// agree again. Said loudly, because the symptom on its own is an empty
    /// rail with nothing to explain it — and named precisely, because one of
    /// the two fixes ends every session on the server.
    private func versionMismatchChanged(_ mismatch: TmuxServer.VersionMismatch?) {
        let path = transport.tmuxPath
        guard let mismatch else {
            if case .down = state, server.versionMismatch == nil { state = .ready }
            return
        }
        let reason = "The tmux server on \(displayName) is \(mismatch.serverDescription), but \(path) is tmux"
            + " \(mismatch.binary). tmux cannot attach a control client across versions, so"
            + " this app is not connecting. Either restart the tmux server with \(path) —"
            + " this ends every session on it — or set tmux_path to a tmux"
            + " \(mismatch.server.flatMap { $0.isEmpty ? nil : $0 } ?? "of the server's version")."
        DiagnosticsCenter.shared.notice(AppNotice(
            severity: .error,
            title: "tmux server and binary are different versions",
            body: reason
        ))
        if !isLocal { state = .down(reason) }
    }

    /// One version probe between auth and attach. It answers two different
    /// questions: is there a tmux at `tmux_path` at all — the failure that
    /// must name its fix, because bare `tmux` is missing from most
    /// non-interactive PATHs — and how new the *server* is, which is what
    /// every version gate is about.
    private func probeTmux() {
        state = .connecting
        probeGeneration &+= 1
        let generation = probeGeneration
        let serverArgv = transport.oneShotArgv(TmuxVersion.serverQuery)
        let binaryArgv = transport.oneShotArgv(["-V"])
        DispatchQueue.global(qos: .utility).async { [weak self] in
            func ask(_ argv: [String]) -> (status: Int32, answer: String, problem: String, timedOut: Bool) {
                let process = Process()
                process.executableURL = URL(fileURLWithPath: argv[0])
                process.arguments = Array(argv.dropFirst())
                let out = Pipe(), err = Pipe()
                process.standardInput = FileHandle.nullDevice
                process.standardOutput = out
                process.standardError = err
                guard (try? process.run()) != nil else { return (-1, "", "", false) }
                // A remote shell or half-open ssh mux socket that hangs after
                // sleep/wake must not hold this thread and the child forever.
                final class TimeoutFlag: @unchecked Sendable { var value = false }
                let flag = TimeoutFlag()
                DispatchQueue.global().asyncAfter(deadline: .now() + 8) {
                    if process.isRunning {
                        flag.value = true
                        process.terminate()
                    }
                }
                let group = DispatchGroup()
                let drain = DispatchQueue(label: "attache.probe.drain", attributes: .concurrent)
                nonisolated(unsafe) var outData = Data()
                nonisolated(unsafe) var errData = Data()
                drain.async(group: group) { outData = out.fileHandleForReading.readDataToEndOfFile() }
                drain.async(group: group) { errData = err.fileHandleForReading.readDataToEndOfFile() }
                group.wait()
                process.waitUntilExit()
                let answer = String(decoding: outData, as: UTF8.self)
                    .trimmingCharacters(in: .whitespacesAndNewlines)
                let problem = String(decoding: errData, as: UTF8.self)
                    .trimmingCharacters(in: .whitespacesAndNewlines)
                return (process.terminationStatus, answer, problem, flag.value)
            }
            // The running server first — see `TmuxVersion` for why `-V` is
            // the wrong question while one exists. No server (`no server
            // running`, exit 1) means the next one will be started by this
            // binary, so `-V` is then the right answer. A failure `-V` would
            // only repeat — no tmux there, ssh down, a timeout — is reported
            // from the first answer instead of waiting for a second.
            let server = ask(serverArgv)
            let fromServer = server.status == 0 ? TmuxVersion.parseServerAnswer(server.answer) : nil
            // `-V` too, whenever it can answer: the binary has to *match* the
            // server, and `TmuxServer` makes no control connection while it
            // does not (see `TmuxVersion`).
            let binary = (!server.timedOut && TmuxVersion.binaryMightAnswer(afterServerQueryExited: server.status))
                ? ask(binaryArgv) : nil
            let reply = fromServer != nil ? server : binary ?? server
            let binaryText = binary.flatMap { $0.status == 0 ? TmuxVersion.bareText($0.answer) : nil }
            let transportWedged = server.timedOut || binary?.timedOut == true || reply.status == 255
            TmuxLog.lifecycle(
                "tmux server: \(fromServer != nil ? server.answer : "not answering (\(server.problem))")"
                    + " — binary: \(binary?.answer ?? "not asked")"
            )
            let incompatible = TmuxVersion.meansIncompatibleClient(server.problem)
            DispatchQueue.main.async { [weak self] in
                self?.probeAnswered(
                    generation: generation, status: reply.status, version: reply.answer,
                    problem: reply.problem, fromServer: fromServer, binaryText: binaryText,
                    serverText: fromServer != nil ? TmuxVersion.bareText(server.answer) : nil,
                    incompatible: incompatible, transportWedged: transportWedged
                )
            }
        }
    }

    /// A host saved with no tmux path — because the Apply that should have
    /// found one could not reach the machine yet (the first connection was
    /// still stopped at a host key, say) — runs bare `tmux`, which a
    /// non-interactive shell rarely finds. Rather than leave it down for
    /// good, look once, as Apply would have, and write what is found into
    /// its `[[host]]` block; saving rebuilds this host with it. Returns
    /// whether a look was started.
    private func discoverTmuxPath(after problem: String) -> Bool {
        guard !isLocal, !lookedForTmux, let config, let ssh = transport.ssh,
              problem.localizedCaseInsensitiveContains("not found"),
              var saved = AppSettings.hostDrafts.first(where: { $0.name == config.name }),
              saved.tmuxPath.trimmingCharacters(in: .whitespaces).isEmpty
        else { return false }
        lookedForTmux = true
        TmuxLog.lifecycle("tmux not found at bare \"tmux\" — looking for it", session: config.name)
        HostProbe.run(config: config, sshPath: ssh.sshPath, discoverPath: true) { [weak self] outcome in
            guard let self, !self.retired else { return }
            if case .connected(_, let foundAt?, _) = outcome {
                saved.tmuxPath = foundAt
                if AppSettings.saveHost(saved, replacingName: config.name) == nil {
                    TmuxLog.lifecycle("found tmux at \(foundAt); saved to the host block", session: config.name)
                    return
                }
            }
            self.state = .down(
                "tmux did not answer at \"\(self.transport.tmuxPath)\" on \(self.displayName), and Attaché"
                    + " could not find it there either — \(outcome.message). Set tmux path for this host"
                    + " on the Hosts page."
            )
        }
        return true
    }

    private func probeAnswered(
        generation: Int, status: Int32, version: String, problem: String,
        fromServer: TmuxVersion?, binaryText: String?, serverText: String?,
        incompatible: Bool, transportWedged: Bool = false
    ) {
        guard !retired, generation == probeGeneration, case .connecting = state else { return }
        // Belt to the generation's braces: a remote host's result only
        // counts while the master it rode is still up. The local host has
        // no pre-flight and no such condition.
        if let preflight, preflight.state != .up { return }
        if transportWedged, let preflight {
            preflight.cycleWedgedMaster(
                reason: problem.isEmpty ? "tmux probe timed out over ssh" : problem
            )
            return
        }
        guard status == 0,
              let parsed = fromServer ?? TmuxVersion.parse(version) ?? TmuxVersion.unnumbered(version)
        else {
            let path = transport.tmuxPath
            if discoverTmuxPath(after: problem) { return }
            if isLocal {
                // The rail draws no host tier for a lone local machine, so
                // this state has nowhere to be seen there — say it loudly.
                DiagnosticsCenter.shared.notice(AppNotice(
                    severity: .error,
                    title: "tmux stopped answering",
                    body: "\(path) -V failed" + (problem.isEmpty ? "" : ": \(problem)")
                ))
            }
            state = .down(
                "tmux did not answer at \"\(path)\" on \(displayName)"
                    + (problem.isEmpty ? "" : " — \(problem)")
                    + ". Set tmux_path for this host in ~/.config/attache.toml"
                    + " to where tmux is installed there."
            )
            return
        }
        // A server that answered with a binary that did not: the mismatch
        // guard needs both, and connecting without it is the one risk it
        // exists to remove.
        if fromServer != nil, binaryText == nil {
            state = .down(
                "tmux at \"\(transport.tmuxPath)\" on \(displayName) did not report its version"
                    + " (tmux -V), so this app cannot check it matches the running server."
                    + (problem.isEmpty ? "" : " \(problem)")
            )
            return
        }
        tmuxVersion = parsed
        server.tmuxVersion = parsed
        server.binaryVersionText = binaryText
        if !parsed.supportsSubscriptions {
            supportsSubscriptions = false
            DiagnosticsCenter.shared.notice(AppNotice(
                severity: .warning,
                title: "\(displayName) runs tmux \(parsed.text)",
                body: "Live badges (activity, agent state, git paths) need tmux 3.2's"
                    + " subscriptions. Sessions and windows still work; the rail's"
                    + " decorations stay blank on this host."
            ))
        }
        state = .ready
        // What the probe already knows, before the first listing could say
        // it — so the host never reads as ready, and + Session is refused,
        // in that gap. The listing keeps the verdict current from here on.
        if let binaryText {
            let verdict: TmuxServer.VersionMismatch? =
                if incompatible {
                    .init(server: nil, binary: binaryText)
                } else if let serverText,
                          TmuxVersion.serverDiffers(serverText: serverText, binaryText: binaryText)
                {
                    .init(server: serverText, binary: binaryText)
                } else {
                    nil
                }
            let before = server.versionMismatch
            server.setVersionMismatch(verdict)
            // An unchanged verdict fires no change — but `.ready` was just
            // set above, so a retry that finds the same mismatch has to put
            // the host back down itself, or it reads as connected with
            // nothing behind it and no row to click again.
            if let verdict, verdict == before { versionMismatchChanged(verdict) }
        }
        helper?.start()
        server.start()
    }

}
