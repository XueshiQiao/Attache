//
//  HostSetup.swift
//  Attache
//
//  The steps between "a new host" and "a host ssh can log in to", read from
//  ssh's own words and each cleared by one action — the work a person
//  otherwise does in a terminal the first time: answer yes to a host key,
//  make a key, put it in the other machine's authorized_keys.
//

import Foundation

/// What ssh's stderr says is in the way, when it is one of the things a
/// first connection runs into. Read from the text ssh itself prints, the
/// same text a probe or a down master already carries.
nonisolated enum HostSetupProblem: Equatable {
    /// ssh has no key recorded for the machine, so `BatchMode` refused to
    /// ask whether to trust it.
    case unknownHostKey
    /// A key is recorded and the machine presented a different one. Never
    /// cleared with one click: it is the case host keys exist for.
    case changedHostKey
    /// The machine refused this Mac's key. `passwordAllowed` is whether the
    /// methods it listed include a password, so the key can be added with one.
    case keyRejected(passwordAllowed: Bool)

    static func diagnose(_ said: String) -> HostSetupProblem? {
        if said.contains("REMOTE HOST IDENTIFICATION HAS CHANGED") || said.contains("POSSIBLE DNS SPOOFING") {
            return .changedHostKey
        }
        if said.contains("Host key verification failed") { return .unknownHostKey }
        // "user@host: Permission denied (publickey,password)."
        if let open = said.range(of: "Permission denied ("),
           let close = said[open.upperBound...].firstIndex(of: ")")
        {
            let methods = said[open.upperBound..<close].split(separator: ",").map(String.init)
            return .keyRejected(
                passwordAllowed: methods.contains("password") || methods.contains("keyboard-interactive")
            )
        }
        return nil
    }
}

nonisolated enum HostSetup {
    /// How to reach the host for a setup step: the same destination, the
    /// same ssh and, for a host on Attaché's Tailscale, the same
    /// ProxyCommand as its real connections, so ssh resolves the same name,
    /// port and HostKeyAlias and the key recorded here is the key it checks
    /// later. Never the ControlMaster: a setup step authenticates (or
    /// deliberately fails to) on a connection of its own.
    struct Route: Sendable {
        // Made from a host's config by `init(config:sshPath:)` beside the
        // UI, so this file compiles without the Tailscale framework.
        let destination: String
        let sshPath: String
        let proxyCommand: String?

        init(destination: String, sshPath: String, proxyCommand: String?) {
            self.destination = destination
            self.sshPath = sshPath
            self.proxyCommand = proxyCommand
        }

        func argv(_ options: [String], remote: [String] = []) -> [String] {
            [sshPath, "-T"]
                + (proxyCommand.map { ["-o", "ProxyCommand=\($0)"] } ?? [])
                + options
                + ["-o", "ControlMaster=no", "-o", "ControlPath=none",
                   "-o", "ConnectTimeout=\(proxyCommand == nil ? 10 : 45)",
                   "--", destination]
                + remote.map(TmuxTransport.shellQuote)
        }
    }

    // MARK: - The host's key

    struct HostKey: Sendable, Equatable {
        /// "SHA256:… (ED25519)", one per key the machine presented.
        let fingerprints: [String]
        /// The known_hosts lines ssh wrote for it, exactly as ssh would
        /// have written them on a "yes" — hashed or not per the person's
        /// own `HashKnownHosts`.
        let lines: String
        /// Where ssh will look for them: the first `UserKnownHostsFile`.
        let knownHostsFile: String
    }

    enum Fetched: Sendable {
        case key(HostKey)
        case failed(String)
    }

    /// Asks the machine for its host key without logging in. ssh records it
    /// with `accept-new` into a scratch file — never the person's — and
    /// every authentication method is off, so nothing is tried with a key
    /// or a password before the person has looked at the fingerprint.
    static func fetchHostKey(_ route: Route) -> Fetched {
        guard let knownHostsFile = knownHostsFile(route) else {
            return .failed("ssh -G named no known_hosts file for \(route.destination).")
        }
        let scratch: URL
        do { scratch = try makeScratchDirectory() } catch {
            return .failed("Could not make a scratch directory: \(error.localizedDescription)")
        }
        defer { try? FileManager.default.removeItem(at: scratch) }
        let file = scratch.appendingPathComponent("known_hosts").path
        let run = runProcess(route.argv([
            "-o", "BatchMode=yes",
            "-o", "StrictHostKeyChecking=accept-new",
            "-o", "UserKnownHostsFile=\(file)",
            "-o", "GlobalKnownHostsFile=/dev/null",
            "-o", "PubkeyAuthentication=no",
            "-o", "PasswordAuthentication=no",
            "-o", "KbdInteractiveAuthentication=no",
            "-o", "GSSAPIAuthentication=no",
            "-o", "HostbasedAuthentication=no",
        ], remote: ["true"]), timeout: 60)
        guard let lines = try? String(contentsOfFile: file, encoding: .utf8),
              !lines.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        else {
            let said = run.stderr.trimmingCharacters(in: .whitespacesAndNewlines)
            return .failed(said.isEmpty ? "The machine did not present a host key." : said)
        }
        let listed = runProcess(["/usr/bin/ssh-keygen", "-l", "-f", file], timeout: 10).stdout
        // "256 SHA256:abc… [host]:22 (ED25519)" — the host is the person's
        // own and already on the form; the fingerprint and type are what
        // there is to compare.
        let fingerprints = listed.split(separator: "\n").compactMap { line -> String? in
            let words = line.split(separator: " ")
            guard words.count >= 3, words[1].hasPrefix("SHA256:") else { return nil }
            return "\(words[1]) \(words.last!)"
        }
        return .key(HostKey(fingerprints: fingerprints, lines: lines, knownHostsFile: knownHostsFile))
    }

    /// Appends the lines to the known_hosts file, which is exactly what ssh
    /// does when a person answers "yes". Returns why it could not, or nil.
    static func trust(_ key: HostKey) -> String? {
        let url = URL(fileURLWithPath: key.knownHostsFile)
        let fm = FileManager.default
        do {
            let folder = url.deletingLastPathComponent()
            if !fm.fileExists(atPath: folder.path) {
                try fm.createDirectory(at: folder, withIntermediateDirectories: true,
                                       attributes: [.posixPermissions: 0o700])
            }
            var add = key.lines.hasSuffix("\n") ? key.lines : key.lines + "\n"
            if fm.fileExists(atPath: url.path) {
                let handle = try FileHandle(forUpdating: url)
                defer { try? handle.close() }
                let end = try handle.seekToEnd()
                if end > 0 {
                    try handle.seek(toOffset: end - 1)
                    if handle.readData(ofLength: 1) != Data([0x0a]) { add = "\n" + add }
                }
                try handle.seekToEnd()
                try handle.write(contentsOf: Data(add.utf8))
            } else {
                try Data(add.utf8).write(to: url)
                chmod(url.path, 0o600)
            }
            return nil
        } catch {
            return "Could not write \(key.knownHostsFile): \(error.localizedDescription)"
        }
    }

    // MARK: - This Mac's key

    struct LocalKey: Sendable, Equatable {
        let privatePath: String
        /// "type base64 comment", the comment cut down to characters that
        /// need no quoting anywhere this line is pasted.
        let publicKey: String
    }

    /// The first identity ssh would offer this destination that has a
    /// `.pub` beside it — from `ssh -G`, so an `IdentityFile` in the
    /// person's config wins over the defaults, as it does for ssh.
    static func localKey(_ route: Route) -> LocalKey? {
        let config = runProcess([route.sshPath, "-G", "--", route.destination], timeout: 10).stdout
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        let candidates = config.split(separator: "\n").compactMap { line -> String? in
            guard line.hasPrefix("identityfile ") else { return nil }
            var path = String(line.dropFirst("identityfile ".count))
            if path.hasPrefix("~/") { path = home + path.dropFirst(1) }
            return path
        }
        for path in candidates {
            guard let text = try? String(contentsOfFile: path + ".pub", encoding: .utf8),
                  let key = sanitizedPublicKey(text)
            else { continue }
            return LocalKey(privatePath: path, publicKey: key)
        }
        return nil
    }

    static let newKeyPath = FileManager.default.homeDirectoryForCurrentUser
        .appendingPathComponent(".ssh/id_ed25519").path

    /// Makes `~/.ssh/id_ed25519` with no passphrase — Attaché has nowhere
    /// to type one — and never over a key already there.
    static func createKey(comment: String, at newKeyPath: String = HostSetup.newKeyPath) -> String? {
        let fm = FileManager.default
        if fm.fileExists(atPath: newKeyPath) || fm.fileExists(atPath: newKeyPath + ".pub") {
            return "\(newKeyPath) already exists; Attaché does not replace a key."
        }
        let folder = (newKeyPath as NSString).deletingLastPathComponent
        if !fm.fileExists(atPath: folder) {
            try? fm.createDirectory(atPath: folder, withIntermediateDirectories: true,
                                    attributes: [.posixPermissions: 0o700])
        }
        let run = runProcess(["/usr/bin/ssh-keygen", "-q", "-t", "ed25519", "-N", "",
                              "-C", safeComment(comment), "-f", newKeyPath], timeout: 30)
        guard run.status == 0, fm.fileExists(atPath: newKeyPath + ".pub") else {
            let said = run.stderr.trimmingCharacters(in: .whitespacesAndNewlines)
            return "ssh-keygen failed" + (said.isEmpty ? "." : ": \(said)")
        }
        return nil
    }

    /// The line to paste into a terminal on the host. It refuses on the Mac
    /// the key belongs to — the one place it is most often pasted by
    /// mistake, measured the first time it was tried (2026-12-02), when the
    /// person was in a terminal on the Mac they were setting up — and
    /// otherwise adds the key. A blank line before the key is harmless in
    /// authorized_keys, and saves it from being glued to a last line with
    /// no newline.
    static func authorizeCommand(_ key: LocalKey, host: String) -> String {
        let material = key.publicKey.split(separator: " ")[1]
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        let pub = key.privatePath.hasPrefix(home + "/")
            ? "~/" + TmuxTransport.shellQuote(String(key.privatePath.dropFirst(home.count + 1)) + ".pub")
            : TmuxTransport.shellQuote(key.privatePath + ".pub")
        let wrong = "This is the Mac the key belongs to, not \(safeHost(host)). Run this on \(safeHost(host)) instead."
        return "if grep -qsF '\(material)' \(pub); then echo '\(wrong)'; else "
            + "mkdir -p ~/.ssh && chmod 700 ~/.ssh && printf '\\n%s\\n' '\(key.publicKey)' "
            + ">> ~/.ssh/authorized_keys && chmod 600 ~/.ssh/authorized_keys "
            + "&& echo 'Done. Back in Attaché, click Test Again.'; fi"
    }

    /// A host name as it can sit inside single quotes in the pasted line.
    static func safeHost(_ host: String) -> String {
        String(host.filter { $0.isASCII && ($0.isLetter || $0.isNumber || "@._-:[]".contains($0)) }.prefix(120))
    }

    /// What runs on the host to add the key: once, after a newline if the
    /// file lacks one, with modes sshd's StrictModes accepts.
    static func installScript(_ key: LocalKey) -> String {
        """
        umask 077
        mkdir -p "$HOME/.ssh" || exit 1
        f="$HOME/.ssh/authorized_keys"
        k='\(key.publicKey)'
        if [ -f "$f" ] && grep -qxF "$k" "$f"; then exit 0; fi
        if [ -s "$f" ] && [ -n "$(tail -c1 "$f")" ]; then echo >> "$f"; fi
        printf '%s\\n' "$k" >> "$f"
        """
    }

    /// Logs in once with the password and adds the key. The password goes
    /// to ssh through `SSH_ASKPASS`, from a 0600 file in a 0700 scratch
    /// directory that is removed before this returns; it is never put in an
    /// argument or an environment variable, and never kept. The host key
    /// must already be trusted (`StrictHostKeyChecking=yes`), so a password
    /// only ever goes to the machine whose fingerprint the person accepted.
    static func installKey(_ route: Route, key: LocalKey, password: String) -> String? {
        let scratch: URL
        do { scratch = try makeScratchDirectory() } catch {
            return "Could not make a scratch directory: \(error.localizedDescription)"
        }
        defer { try? FileManager.default.removeItem(at: scratch) }
        let secret = scratch.appendingPathComponent("p")
        let askpass = scratch.appendingPathComponent("askpass")
        guard FileManager.default.createFile(atPath: secret.path, contents: Data(password.utf8),
                                             attributes: [.posixPermissions: 0o600]),
              FileManager.default.createFile(
                  atPath: askpass.path,
                  contents: Data("#!/bin/sh\nexec /bin/cat \(TmuxTransport.shellQuote(secret.path))\n".utf8),
                  attributes: [.posixPermissions: 0o700])
        else { return "Could not prepare the password for ssh." }

        var environment = ProcessInfo.processInfo.environment
        environment["SSH_ASKPASS"] = askpass.path
        environment["SSH_ASKPASS_REQUIRE"] = "force"
        environment["DISPLAY"] = environment["DISPLAY"] ?? ":0"
        let run = runProcess(route.argv([
            "-o", "BatchMode=no",
            "-o", "StrictHostKeyChecking=yes",
            "-o", "PubkeyAuthentication=no",
            "-o", "PreferredAuthentications=keyboard-interactive,password",
            "-o", "NumberOfPasswordPrompts=1",
        ], remote: ["sh", "-c", installScript(key)]), timeout: 60, environment: environment)
        if run.status == 0 { return nil }
        let said = run.stderr.trimmingCharacters(in: .whitespacesAndNewlines)
        if said.contains("Permission denied") { return "The password was not accepted." }
        return said.isEmpty ? "ssh exited with status \(run.status)." : said
    }

    // MARK: - Pieces

    /// "type base64" plus a comment of quote-free characters, or nil when
    /// the text is not one public key line.
    static func sanitizedPublicKey(_ text: String) -> String? {
        let words = text.trimmingCharacters(in: .whitespacesAndNewlines)
            .split(separator: " ", omittingEmptySubsequences: true)
        guard words.count >= 2,
              words[0].hasPrefix("ssh-") || words[0].hasPrefix("ecdsa-") || words[0].hasPrefix("sk-"),
              words[0].allSatisfy({ $0.isLetter || $0.isNumber || "-@.".contains($0) }),
              words[1].allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber || "+/=".contains($0)) })
        else { return nil }
        let comment = safeComment(words.dropFirst(2).joined(separator: " "))
        return "\(words[0]) \(words[1])" + (comment.isEmpty ? "" : " \(comment)")
    }

    static func safeComment(_ text: String) -> String {
        String(text.filter { $0.isASCII && ($0.isLetter || $0.isNumber || "@._-".contains($0)) }.prefix(64))
    }

    static func knownHostsFile(_ route: Route) -> String? {
        let config = runProcess([route.sshPath, "-G", "--", route.destination], timeout: 10).stdout
        guard let line = config.split(separator: "\n").first(where: { $0.hasPrefix("userknownhostsfile ") }),
              var path = line.dropFirst("userknownhostsfile ".count).split(separator: " ").first.map(String.init)
        else { return nil }
        if path.hasPrefix("~/") {
            path = FileManager.default.homeDirectoryForCurrentUser.path + path.dropFirst(1)
        }
        return path
    }

    private static func makeScratchDirectory() throws -> URL {
        let url = FileManager.default.temporaryDirectory
            .appendingPathComponent("attache-setup-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: false,
                                                attributes: [.posixPermissions: 0o700])
        return url
    }

    struct Run { let status: Int32; let stdout: String; let stderr: String }

    static func runProcess(_ argv: [String], timeout: TimeInterval,
                           environment: [String: String]? = nil) -> Run {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: argv[0])
        process.arguments = Array(argv.dropFirst())
        if let environment { process.environment = environment }
        let out = Pipe(), err = Pipe()
        process.standardInput = FileHandle.nullDevice
        process.standardOutput = out
        process.standardError = err
        do { try process.run() } catch {
            return Run(status: -1, stdout: "", stderr: "\(argv[0]) would not start: \(error.localizedDescription)")
        }
        DispatchQueue.global().asyncAfter(deadline: .now() + timeout) {
            if process.isRunning { process.terminate() }
        }
        final class Box: @unchecked Sendable { var data = Data() }
        let outBox = Box(), errBox = Box()
        let group = DispatchGroup()
        DispatchQueue.global().async(group: group) { outBox.data = out.fileHandleForReading.readDataToEndOfFile() }
        DispatchQueue.global().async(group: group) { errBox.data = err.fileHandleForReading.readDataToEndOfFile() }
        group.wait()
        process.waitUntilExit()
        return Run(status: process.terminationStatus,
                   stdout: String(decoding: outBox.data, as: UTF8.self),
                   stderr: String(decoding: errBox.data, as: UTF8.self))
    }
}
