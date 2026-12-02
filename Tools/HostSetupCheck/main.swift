// HostSetupCheck: the first-connection steps in `HostSetup`, against a
// throwaway sshd on a loopback port with real /usr/bin/ssh. run.sh starts the
// sshd and passes:
//
//   CHECK_SSH      an ssh wrapper with -F pointing at a scratch ssh_config,
//                  whose UserKnownHostsFile and IdentityFile are scratch files
//   CHECK_RUN      the scratch directory
//
// Nothing here reads or writes ~/.ssh: every known_hosts and key path comes
// from the scratch config through `ssh -G`, the way the app finds the
// person's real ones.
import Foundation

var failures = 0
func check(_ name: String, _ condition: Bool, _ detail: String = "") {
    if condition { print("  ok \(name)") } else { failures += 1; print("FAIL \(name)\(detail.isEmpty ? "" : " — \(detail)")") }
}
let env = ProcessInfo.processInfo.environment
guard let ssh = env["CHECK_SSH"], let run = env["CHECK_RUN"] else {
    print("run this through Tools/HostSetupCheck/run.sh"); exit(2)
}
let route = HostSetup.Route(destination: "t", sshPath: ssh, proxyCommand: nil)
let knownHosts = run + "/known_hosts"

/// What the app's own connections do: BatchMode, no prompt.
func appConnect() -> String {
    HostSetup.runProcess([ssh, "-T", "-o", "BatchMode=yes", "-o", "ControlPath=none", "--", "t", "true"],
                         timeout: 20).stderr
}

// MARK: - Reading ssh's words

check("diagnose: unknown host", HostSetupProblem.diagnose("Host key verification failed.") == .unknownHostKey)
check("diagnose: changed key wins over the line under it",
      HostSetupProblem.diagnose("@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @\nHost key verification failed.")
          == .changedHostKey)
check("diagnose: keys only", HostSetupProblem.diagnose("me@h: Permission denied (publickey).")
      == .keyRejected(passwordAllowed: false))
check("diagnose: password allowed", HostSetupProblem.diagnose("me@h: Permission denied (publickey,password).")
      == .keyRejected(passwordAllowed: true))
check("diagnose: keyboard-interactive counts as a password",
      HostSetupProblem.diagnose("Permission denied (publickey,keyboard-interactive). — stopped retrying")
          == .keyRejected(passwordAllowed: true))
check("diagnose: anything else is not a setup step", HostSetupProblem.diagnose("Connection refused") == nil)
check("public key: comment cut to safe characters",
      HostSetup.sanitizedPublicKey("ssh-ed25519 AAAAC3Nza+/= it's me $(x)\n") == "ssh-ed25519 AAAAC3Nza+/= itsmex")
check("public key: not a key", HostSetup.sanitizedPublicKey("hello world") == nil
      && HostSetup.sanitizedPublicKey("ssh-ed25519 AA'AA") == nil)

// MARK: - An unknown host, its key fetched and trusted

let first = appConnect()
check("a first connection fails on the host key", HostSetupProblem.diagnose(first) == .unknownHostKey, first)
check("known_hosts is found through ssh -G", HostSetup.knownHostsFile(route) == knownHosts,
      HostSetup.knownHostsFile(route) ?? "nil")

let expected = HostSetup.runProcess(["/usr/bin/ssh-keygen", "-l", "-f", run + "/hostkey.pub"], timeout: 5).stdout
    .split(separator: " ")[1]
switch HostSetup.fetchHostKey(route) {
case .failed(let why):
    check("the host key is fetched", false, why)
case .key(let key):
    check("the fingerprint is the sshd's own", key.fingerprints.count == 1
          && key.fingerprints[0].hasPrefix(String(expected)) && key.fingerprints[0].hasSuffix("(ED25519)"),
          "\(key.fingerprints)")
    check("fetching wrote nothing to known_hosts", !FileManager.default.fileExists(atPath: knownHosts))
    // A last line with no newline, as a hand edit leaves it.
    try! "# kept\nsomehost ssh-ed25519 AAAA".write(toFile: knownHosts, atomically: true, encoding: .utf8)
    check("trust succeeds", HostSetup.trust(key) == nil)
    let written = (try? String(contentsOfFile: knownHosts, encoding: .utf8)) ?? ""
    check("trust appends on a line of its own and keeps what was there",
          written.hasPrefix("# kept\nsomehost ssh-ed25519 AAAA\n") && written.hasSuffix("\n")
              && written.components(separatedBy: "\n").filter { $0.contains("ssh-ed25519") }.count == 2,
          written.debugDescription)
}
let second = appConnect()
check("after trusting, the next step is the key", HostSetupProblem.diagnose(second) == .keyRejected(passwordAllowed: true),
      second)

// MARK: - A changed key is not offered as a trust

let saved = (try? String(contentsOfFile: knownHosts, encoding: .utf8)) ?? ""
let other = HostSetup.runProcess(["/bin/cat", run + "/otherkey.pub"], timeout: 5).stdout
    .split(separator: " ").prefix(2).joined(separator: " ")
let port = (try? String(contentsOfFile: run + "/port", encoding: .utf8))?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
try! "[127.0.0.1]:\(port) \(other)\n".write(toFile: knownHosts, atomically: true, encoding: .utf8)
check("a changed key reads as changed", HostSetupProblem.diagnose(appConnect()) == .changedHostKey)
try! saved.write(toFile: knownHosts, atomically: true, encoding: .utf8)

// MARK: - This Mac's key

let local = HostSetup.localKey(route)
check("the identity comes from ssh -G", local?.privatePath == run + "/clientkey", local?.privatePath ?? "nil")

let made = run + "/newkey/id_ed25519"
check("createKey makes a key", HostSetup.createKey(comment: "attache@it's a test", at: made) == nil)
let madePub = (try? String(contentsOfFile: made + ".pub", encoding: .utf8)) ?? ""
check("with no passphrase and a safe comment", madePub.hasSuffix(" attache@itsatest\n")
      && HostSetup.runProcess(["/usr/bin/ssh-keygen", "-y", "-P", "", "-f", made], timeout: 5).status == 0, madePub)
let before = (try? Data(contentsOf: URL(fileURLWithPath: made))) ?? Data()
check("createKey never replaces a key", HostSetup.createKey(comment: "x", at: made) != nil
      && (try? Data(contentsOf: URL(fileURLWithPath: made))) == before)

// MARK: - Adding the key on the host

if let local {
    // The install script, run by sh against a scratch home, three times:
    // to a file without a final newline, then twice more.
    let home = run + "/home"
    try! FileManager.default.createDirectory(atPath: home + "/.ssh", withIntermediateDirectories: true)
    try! "ssh-ed25519 AAAAexisting old".write(toFile: home + "/.ssh/authorized_keys", atomically: true, encoding: .utf8)
    var shEnv = env; shEnv["HOME"] = home
    for _ in 1...2 {
        _ = HostSetup.runProcess(["/bin/sh", "-c", HostSetup.installScript(local)], timeout: 5, environment: shEnv)
    }
    let ak = (try? String(contentsOfFile: home + "/.ssh/authorized_keys", encoding: .utf8)) ?? ""
    check("install script: after the old last line, once, however often it runs",
          ak == "ssh-ed25519 AAAAexisting old\n\(local.publicKey)\n", ak.debugDescription)
    let mode = (try? FileManager.default.attributesOfItem(atPath: home + "/.ssh/authorized_keys"))?[.posixPermissions] as? Int
    check("install script: a new file is 0600", {
        try? FileManager.default.removeItem(atPath: home + "/.ssh/authorized_keys")
        _ = HostSetup.runProcess(["/bin/sh", "-c", HostSetup.installScript(local)], timeout: 5, environment: shEnv)
        let m = (try? FileManager.default.attributesOfItem(atPath: home + "/.ssh/authorized_keys"))?[.posixPermissions] as? Int
        return m == 0o600
    }(), "\(String(describing: mode))")

    // The copy-paste line, run by sh and by zsh the way a person pastes it.
    // On the far host the key's own .pub is not there; on the Mac it was
    // made on it is, and the line must refuse — the mistake made the first
    // time it was tried. Both run against the scratch home, so the key's
    // path is put under it.
    try! FileManager.default.createDirectory(atPath: home + "/.ssh", withIntermediateDirectories: true)
    let homeKey = HostSetup.LocalKey(privatePath: NSHomeDirectory() + "/.ssh/id_check", publicKey: local.publicKey)
    for shell in ["/bin/sh", "/bin/zsh"] {
        try? FileManager.default.removeItem(atPath: home + "/.ssh/id_check.pub")
        try! "ssh-ed25519 AAAAexisting old".write(toFile: home + "/.ssh/authorized_keys", atomically: true, encoding: .utf8)
        let far = HostSetup.runProcess([shell, "-c", HostSetup.authorizeCommand(homeKey, host: "me@far")],
                                       timeout: 5, environment: shEnv)
        let pasted = (try? String(contentsOfFile: home + "/.ssh/authorized_keys", encoding: .utf8)) ?? ""
        check("\(shell): the copy-paste line adds the key on a line of its own, and says so",
              pasted.components(separatedBy: "\n").contains(local.publicKey)
                  && pasted.hasPrefix("ssh-ed25519 AAAAexisting old\n") && far.stdout.hasPrefix("Done."),
              pasted.debugDescription + far.stderr)
        try! (local.publicKey + "\n").write(toFile: home + "/.ssh/id_check.pub", atomically: true, encoding: .utf8)
        try! "ssh-ed25519 AAAAexisting old".write(toFile: home + "/.ssh/authorized_keys", atomically: true, encoding: .utf8)
        let mine = HostSetup.runProcess([shell, "-c", HostSetup.authorizeCommand(homeKey, host: "me@far")],
                                        timeout: 5, environment: shEnv)
        let untouched = (try? String(contentsOfFile: home + "/.ssh/authorized_keys", encoding: .utf8)) ?? ""
        check("\(shell): on the Mac the key belongs to, it writes nothing and names the right machine",
              untouched == "ssh-ed25519 AAAAexisting old" && mine.stdout.contains("Run this on me@far instead"),
              mine.stdout + mine.stderr)
    }

    // The password route, over real ssh: the sshd checks this account's real
    // password, which this check does not have, so it proves the plumbing —
    // ssh asked SSH_ASKPASS, got the wrong password, and said so — and that
    // no scratch file is left behind.
    let leftBefore = (try? FileManager.default.contentsOfDirectory(atPath: NSTemporaryDirectory()))?
        .filter { $0.hasPrefix("attache-setup-") }.count ?? 0
    let wrong = HostSetup.installKey(route, key: local, password: "not-the-password")
    check("a wrong password comes back as a sentence", wrong == "The password was not accepted.", wrong ?? "nil")
    let sshdLog = (try? String(contentsOfFile: run + "/sshd.log", encoding: .utf8)) ?? ""
    check("and it was a password ssh typed, through askpass", sshdLog.contains("Failed password"))
    let leftAfter = (try? FileManager.default.contentsOfDirectory(atPath: NSTemporaryDirectory()))?
        .filter { $0.hasPrefix("attache-setup-") }.count ?? 0
    check("no scratch directory is left", leftAfter == leftBefore)

    // The host gets the key the way the script would put it there, and the
    // app's own connection then logs in.
    _ = HostSetup.runProcess(["/bin/sh", "-c", "printf '%s\\n' \"$1\" >> \"$2\"", "sh", local.publicKey,
                              run + "/authorized_keys"], timeout: 5)
    let last = HostSetup.runProcess([ssh, "-T", "-o", "BatchMode=yes", "-o", "ControlPath=none", "--", "t",
                                     "echo", "in"], timeout: 20)
    check("with the host trusted and the key added, the app's connection logs in",
          last.status == 0 && last.stdout == "in\n", last.stderr)
}

print(failures == 0 ? "all host setup checks passed" : "\(failures) host setup check(s) FAILED")
exit(failures == 0 ? 0 : 1)
