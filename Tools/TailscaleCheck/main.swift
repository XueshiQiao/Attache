// TailscaleCheck: the app's own EmbeddedTailscale and TailscaleBridge, compiled
// as they ship, driven against libtailscale's local test control server with
// real /usr/bin/ssh. No auth key, no real tailnet, no window. run.sh starts
// the processes around it (control, fakehost, a throwaway sshd) and passes:
//
//   ATTACHE_TAILSCALE_CONTROL_URL  the local control server
//   ATTACHE_TAILSCALE_STATE        a scratch state directory
//   CHECK_HOST                     fakehost's tailnet IPv4
//   CHECK_SSH                      an ssh wrapper adding the test client key
//   CHECK_RUN                      the scratch directory
import Foundation

// As the app's main.swift does. run.sh starts this with SSLKEYLOGFILE set;
// past this line the process has executed itself without it.
EmbeddedTailscale.dropKeyLogFileAndReexecIfNeeded()

var failures = 0
func check(_ name: String, _ condition: Bool, _ detail: String = "") {
    if condition { print("  ok \(name)") } else { failures += 1; print("FAIL \(name)\(detail.isEmpty ? "" : " — \(detail)")") }
}
let env = ProcessInfo.processInfo.environment
guard let host = env["CHECK_HOST"], let sshWrapper = env["CHECK_SSH"], let run = env["CHECK_RUN"] else {
    print("run this through Tools/TailscaleCheck/run.sh"); exit(2)
}

/// Runs argv to completion; stdout as bytes, stderr as text.
func runProcess(_ argv: [String], timeout: TimeInterval = 60) -> (out: Data, err: String, status: Int32) {
    let p = Process()
    p.executableURL = URL(fileURLWithPath: argv[0])
    p.arguments = Array(argv.dropFirst())
    let out = Pipe(), err = Pipe()
    p.standardOutput = out; p.standardError = err; p.standardInput = FileHandle.nullDevice
    guard (try? p.run()) != nil else { return (Data(), "could not start \(argv[0])", -1) }
    let killer = DispatchWorkItem { if p.isRunning { p.terminate() } }
    DispatchQueue.global().asyncAfter(deadline: .now() + timeout, execute: killer)
    var outData = Data(), errData = Data()
    let group = DispatchGroup()
    group.enter(); DispatchQueue.global().async { outData = out.fileHandleForReading.readDataToEndOfFile(); group.leave() }
    group.enter(); DispatchQueue.global().async { errData = err.fileHandleForReading.readDataToEndOfFile(); group.leave() }
    group.wait(); p.waitUntilExit(); killer.cancel()
    return (outData, String(decoding: errData, as: UTF8.self), p.terminationStatus)
}

func waitFor(_ what: String, seconds: Double, _ condition: () -> Bool) async -> Bool {
    let deadline = Date().addingTimeInterval(seconds)
    while Date() < deadline {
        if condition() { return true }
        try? await Task.sleep(nanoseconds: 100_000_000)
    }
    return condition()
}

func mode(_ path: String) -> Int {
    ((try? FileManager.default.attributesOfItem(atPath: path))?[.posixPermissions] as? Int) ?? -1
}

// MARK: - Text that must never carry a key

check("mask: a whole key", EmbeddedTailscale.mask("using tskey-auth-kAbC123-SeCrEtPaRt now") == "using tskey-… now")
check("mask: the id tsnet quotes",
      !EmbeddedTailscale.mask("tsnet.Up: backend: invalid key: API key kAbC123xyzCNTRL not valid").contains("kAbC123xyz"))
check("mask: ordinary text untouched", EmbeddedTailscale.mask("dial tcp: no route to host") == "dial tcp: no route to host")

// MARK: - Hedged dialing, with stand-in dials (no network)

do {
    // The first dial never returns (the measured stuck dial); the second
    // connects at once. A pipe's end stands in for the connection.
    final class Calls: @unchecked Sendable { var n = 0; let lock = NSLock() }
    let calls = Calls()
    let t0 = Date()
    let result = TailscaleBridge.hedgedDial({ _ in
        calls.lock.lock(); calls.n += 1; let mine = calls.n; calls.lock.unlock()
        if mine == 1 { Thread.sleep(forTimeInterval: 3600) }
        var fds: [Int32] = [-1, -1]; _ = pipe(&fds); close(fds[1])
        return .connected(fds[0])
    }, "stand-in:22")
    let took = Date().timeIntervalSince(t0)
    if case .connected(let fd) = result { close(fd) }
    check("hedge: a stuck first dial is overtaken by a second",
          { if case .connected = result { return true }; return false }() && took < TailscaleBridge.hedgeInterval + 2,
          String(format: "%.1fs", took))

    let t1 = Date()
    let failed = TailscaleBridge.hedgedDial({ _ in .failed("no route") }, "stand-in:22")
    let tookFail = Date().timeIntervalSince(t1)
    check("hedge: dials that all fail end in the failure, at the deadline, not in a spin",
          { if case .failed("no route") = failed { return true }; return false }()
          && abs(tookFail - TailscaleBridge.dialDeadline) < 2,
          String(format: "%.1fs", tookFail))
}

// MARK: - Bring-up

let tailscale = EmbeddedTailscale.shared
check("helper sits beside the executable", FileManager.default.isExecutableFile(atPath: EmbeddedTailscale.helperPath),
      EmbeddedTailscale.helperPath)
// On the real tailnet (run.sh --real) the state directory is kept between
// runs, so the auth key is spent once and later runs log in from the state.
let real = env["CHECK_REAL"] == "1"
let authKey = env["CHECK_AUTHKEY_FILE"].flatMap { try? String(contentsOfFile: $0, encoding: .utf8) }
if !real { check("no saved login before the first start", !EmbeddedTailscale.hasSavedLogin) }

let target = SSHTarget(destination: host, sshPath: sshWrapper, controlPath: run + "/cm",
                       proxyCommand: EmbeddedTailscale.proxyCommand)
let transport = TmuxTransport(kind: .ssh(target), tmuxPath: "tmux", socket: .standard)

// A connection that arrives before the node is up waits for it: started
// first, it must still succeed once the node comes up.
tailscale.start(authKey: EmbeddedTailscale.hasSavedLogin ? nil : authKey)
let earlyStart = Date()
let early = Task.detached { runProcess(transport.execArgv(["/bin/echo", "early"])) }
let up = await waitFor("running", seconds: 60) { if case .running = tailscale.state { return true }; return false }
check(real ? "the node comes up on the real tailnet" : "the node comes up with no key on the local control",
      up, "\(tailscale.state)")
let earlyResult = await early.value
print(String(format: "     (that first connection took %.1fs from ssh starting)", Date().timeIntervalSince(earlyStart)))
check("a connection made before the node was up waited and went through",
      earlyResult.status == 0 && String(decoding: earlyResult.out, as: UTF8.self) == "early\n",
      "status \(earlyResult.status): \(earlyResult.err.prefix(200))")
check("state directory is 0700", mode(EmbeddedTailscale.stateDirectory.path) == 0o700)
check("bridge socket is 0600", mode(EmbeddedTailscale.socketPath) == 0o600)
check("saved login exists after the first start", EmbeddedTailscale.hasSavedLogin)

// MARK: - ssh the way the app runs it: a master, then data connections riding it

let master = Process()
master.executableURL = URL(fileURLWithPath: target.masterArgv[0])
master.arguments = Array(target.masterArgv.dropFirst())
master.standardInput = FileHandle.nullDevice
master.standardOutput = FileHandle.nullDevice
master.standardError = FileHandle.nullDevice
try master.run()
let masterUp = await waitFor("master", seconds: 30) {
    runProcess([sshWrapper, "-o", "ControlPath=\(target.controlPath)", "-O", "check", "--", host], timeout: 5).status == 0
}
check("the ssh master comes up through the ProxyCommand", masterUp)
let beforeRides = tailscale.bridge.dialedCount
var rides: [String] = []
for i in 1...5 {
    let r = runProcess(transport.execArgv(["/bin/echo", "ride-\(i)"]))
    rides.append(String(decoding: r.out, as: UTF8.self).trimmingCharacters(in: .newlines))
}
check("five commands over the master all answer", rides == (1...5).map { "ride-\($0)" }, "\(rides)")
check("and none of them cost a bridge connection", tailscale.bridge.dialedCount == beforeRides,
      "\(tailscale.bridge.dialedCount - beforeRides) extra")
let bulk = runProcess(transport.execArgv(["/usr/bin/head", "-c", "52428800", "/dev/zero"]), timeout: 120)
check("50 MB arrive byte-exact", bulk.status == 0 && bulk.out.count == 52_428_800, "\(bulk.out.count) bytes")
master.terminate()
master.waitUntilExit()
unlink(target.controlPath)

// With no master to ride, a data connection goes through the ProxyCommand on its own.
let alone = runProcess(transport.execArgv(["/bin/echo", "alone"]))
check("a data connection with no master still goes through the node",
      alone.status == 0 && String(decoding: alone.out, as: UTF8.self) == "alone\n", alone.err)

// MARK: - The bridge's answers

do {
    let fd = socket(AF_UNIX, SOCK_STREAM, 0)
    var addr = sockaddr_un(); addr.sun_family = sa_family_t(AF_UNIX)
    let path = Array(EmbeddedTailscale.socketPath.utf8)
    withUnsafeMutableBytes(of: &addr.sun_path) { $0.copyBytes(from: path); $0[path.count] = 0 }
    _ = withUnsafePointer(to: &addr) { $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size)) } }
    let request = Array("not-a-request\n".utf8)
    _ = request.withUnsafeBytes { write(fd, $0.baseAddress, request.count) }
    var buf = [UInt8](repeating: 0, count: 256)
    let n = read(fd, &buf, buf.count)
    close(fd)
    check("a malformed request is answered with ERR", n > 0 && String(decoding: buf[0..<max(n, 0)], as: UTF8.self).hasPrefix("ERR "))
}
check("parseTarget: host and port", TailscaleBridge.parseTarget("mini 22") == "mini:22")
check("parseTarget: IPv6 literal is bracketed", TailscaleBridge.parseTarget("fd7a::1 22") == "[fd7a::1]:22")
check("parseTarget: refuses junk", TailscaleBridge.parseTarget("a b 22") == nil
      && TailscaleBridge.parseTarget("mini 0") == nil && TailscaleBridge.parseTarget("mi/ni 22") == nil
      && TailscaleBridge.parseTarget(" 22") == nil)

// MARK: - Off, and on again from the saved login

tailscale.stop()
check("stop says off", tailscale.state == .off)
let offRun = runProcess(transport.execArgv(["/bin/echo", "nope"]), timeout: 20)
check("with the node off, ssh fails and says why",
      offRun.status != 0 && offRun.err.contains("Attaché's Tailscale is not running"), offRun.err.prefix(300).description)
check("stop removes the socket", !FileManager.default.fileExists(atPath: EmbeddedTailscale.socketPath))

tailscale.start()
let again = await waitFor("running again", seconds: 60) { if case .running = tailscale.state { return true }; return false }
check("starts again from the saved login, with no key", again, "\(tailscale.state)")
let restartStart = Date()
let afterRestart = runProcess(transport.execArgv(["/bin/echo", "back"]))
print(String(format: "     (first connection after the restart took %.1fs)", Date().timeIntervalSince(restartStart)))
check("and connects again", afterRestart.status == 0 && String(decoding: afterRestart.out, as: UTF8.self) == "back\n", afterRestart.err)
tailscale.stop()

// MARK: - What was written

let log = (try? String(contentsOfFile: EmbeddedTailscale.stateDirectory.appendingPathComponent("tsnet.log").path,
                       encoding: .utf8)) ?? ""
check("tsnet's log was captured to the state directory", !log.isEmpty)
check("and holds no key", !log.contains("tskey-"))
// run.sh exported SSLKEYLOGFILE=$CHECK_RUN/keylog for this process; tsnet
// writes it on its first TLS connection unless the re-exec dropped it.
check("tsnet wrote no TLS key log", !FileManager.default.fileExists(atPath: run + "/keylog"))

print(failures == 0 ? "all tailscale checks passed" : "\(failures) tailscale check(s) FAILED")
exit(failures == 0 ? 0 : 1)
