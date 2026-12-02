// HostSetupCheck, first-connection half: run on a second Mac, it walks the
// steps a new Mac meets the first time it adds a host — over the real path,
// through the Attaché app running on that Mac and its embedded Tailscale —
// with `HostSetup` as it ships. remote.sh builds it here, copies it over and
// passes:
//
//   CHECK_DEST     user@host to reach (never printed)
//   CHECK_PROXY    the ProxyCommand the running app gives such a host
//   CHECK_SCRATCH  a scratch directory on that Mac; the ssh wrappers in it
//                  point known_hosts and the new key at scratch files
//   CHECK_FPS      the far host's own host key fingerprints, one per line
//
// The far host accepts keys only. The scratch key is never authorized there,
// so the check ends by logging in with the key that Mac already has, read
// only. Nothing in either Mac's ~/.ssh is written.
import Foundation

var failures = 0
func check(_ name: String, _ condition: Bool, _ detail: String = "") {
    if condition { print("  ok \(name)") } else { failures += 1; print("FAIL \(name)\(detail.isEmpty ? "" : " — \(detail)")") }
}
let env = ProcessInfo.processInfo.environment
guard let dest = env["CHECK_DEST"], let proxy = env["CHECK_PROXY"], let scratch = env["CHECK_SCRATCH"],
      let fps = env["CHECK_FPS"]
else { print("run this through Tools/HostSetupCheck/remote.sh"); exit(2) }
let newKey = scratch + "/id_ed25519"
let knownHosts = scratch + "/known_hosts"
let route = HostSetup.Route(destination: dest, sshPath: scratch + "/ssh-new", proxyCommand: proxy)

/// As the app's own connections are made: BatchMode, the ProxyCommand, no master.
func appConnect(_ ssh: String, _ words: [String] = ["true"]) -> HostSetup.Run {
    HostSetup.runProcess([ssh, "-T", "-o", "BatchMode=yes", "-o", "ProxyCommand=\(proxy)",
                          "-o", "ControlPath=none", "-o", "ConnectTimeout=45", "--", dest] + words, timeout: 90)
}
func timed<T>(_ label: String, _ body: () -> T) -> T {
    let t0 = Date(); let r = body()
    print(String(format: "     (%@: %.1fs)", label, Date().timeIntervalSince(t0))); return r
}

let first = timed("first connection") { appConnect(route.sshPath) }
check("a new Mac's first connection stops at the host key", HostSetupProblem.diagnose(first.stderr) == .unknownHostKey,
      String(first.stderr.prefix(200)))
check("known_hosts is the scratch one, through ssh -G", HostSetup.knownHostsFile(route) == knownHosts)

let fetched = timed("fetching the host key") { HostSetup.fetchHostKey(route) }
switch fetched {
case .failed(let why):
    check("the host key is fetched through Attaché's Tailscale", false, why)
case .key(let key):
    let expected = fps.split(separator: "\n").map(String.init)
    check("the fingerprint shown is one of the far host's own",
          !key.fingerprints.isEmpty && key.fingerprints.allSatisfy { fp in expected.contains { fp.hasPrefix($0) } },
          "\(key.fingerprints.count) fingerprint(s), none matching")
    check("fetching wrote nothing to known_hosts", !FileManager.default.fileExists(atPath: knownHosts))
    check("trust succeeds", HostSetup.trust(key) == nil)
}

let second = timed("second connection") { appConnect(route.sshPath) }
check("after trusting, the next step is the key, and the host takes no password",
      HostSetupProblem.diagnose(second.stderr) == .keyRejected(passwordAllowed: false), String(second.stderr.prefix(200)))
check("this Mac has no key ssh would offer yet", HostSetup.localKey(route) == nil)
check("Create a Key makes one", HostSetup.createKey(comment: "attache-check", at: newKey) == nil)
let local = HostSetup.localKey(route)
check("and ssh now offers it", local?.privatePath == newKey, local?.privatePath ?? "nil")
let third = appConnect(route.sshPath)
check("until it is authorized there, the step stays the key",
      HostSetupProblem.diagnose(third.stderr) == .keyRejected(passwordAllowed: false))
if let local {
    let command = HostSetup.authorizeCommand(local, host: dest)
    check("the copy-paste line names this key", command.contains(local.publicKey) && !command.contains("\n"))
    // Pasted on this Mac — where the key was just made — it must refuse.
    let ak = scratch + "/ak-probe"
    let here = HostSetup.runProcess(["/bin/zsh", "-c", command.replacingOccurrences(of: "~/.ssh/authorized_keys", with: ak)],
                                    timeout: 5)
    check("pasted on this Mac by mistake, it writes nothing and says where to run it",
          !FileManager.default.fileExists(atPath: ak) && here.stdout.contains("Run this on"), here.stdout + here.stderr)
}

// The key that Mac already has stands in for the step the person takes on
// the far host; with the host trusted above, the app's connection logs in.
let done = timed("connection with an authorized key") { appConnect(scratch + "/ssh-existing", ["echo", "in"]) }
check("with the host trusted and an authorized key, the app's connection logs in",
      done.status == 0 && done.stdout == "in\n", String(done.stderr.prefix(200)))

print(failures == 0 ? "all first-connection checks passed" : "\(failures) first-connection check(s) FAILED")
exit(failures == 0 ? 0 : 1)
