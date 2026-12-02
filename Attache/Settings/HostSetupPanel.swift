//
//  HostSetupPanel.swift
//  Attache
//

import AppKit
import SwiftUI

extension HostSetup.Route {
    init(config: HostConfig, sshPath: String) {
        self.init(destination: config.destination, sshPath: sshPath,
                  proxyCommand: config.viaTailscale ? EmbeddedTailscale.proxyCommand : nil)
    }
}

/// The next step, when a connection failed on something a first connection
/// runs into: an unknown host key, a changed one, or a key the machine does
/// not accept yet. Each comes with the one action that clears it, and after
/// an action that changes what the next connection meets, `onFixed` tests
/// again — so the person walks forward one step at a time instead of being
/// handed ssh's last line and a terminal.
struct HostSetupPanel: View {
    let problem: HostSetupProblem
    let config: HostConfig
    let onFixed: () -> Void

    @State private var hostKey: HostSetup.HostKey?
    @State private var hostKeyError: String?
    /// nil until looked up; `.some(nil)` is "this Mac has no key".
    @State private var localKey: HostSetup.LocalKey??
    @State private var password = ""
    @State private var working = false
    @State private var error: String?
    @State private var copied = false

    private var route: HostSetup.Route { .init(config: config, sshPath: AppSettings.sshPath) }
    private var loadID: String { "\(problem)|\(config.destination)|\(config.viaTailscale)" }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            switch problem {
            case .unknownHostKey: unknownHostKey
            case .changedHostKey: changedHostKey
            case .keyRejected(let passwordAllowed): keyRejected(passwordAllowed: passwordAllowed)
            }
            if working {
                ProgressView().controlSize(.small)
            }
            if let error {
                Label(error, systemImage: "exclamationmark.triangle.fill")
                    .font(.caption).foregroundStyle(.red)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.accentColor.opacity(0.07), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
        .task(id: loadID) { await load() }
    }

    // MARK: - Steps

    private var unknownHostKey: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("Next: trust this machine").font(.headline)
            caption(
                "Attaché has not connected to \(config.destination) before. ssh asks once whether "
                    + "to trust a machine it has not seen, and Attaché cannot answer that question "
                    + "for you. To be sure it is the right machine, compare the fingerprint with "
                    + "the one it shows in its own Terminal: ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub"
            )
            if let hostKey {
                ForEach(hostKey.fingerprints, id: \.self) { line in
                    Text(line)
                        .font(.system(.caption, design: .monospaced))
                        .textSelection(.enabled)
                }
                HStack {
                    Button("Trust This Machine") { trust(hostKey) }
                        .disabled(working)
                        .accessibilityIdentifier("hostSetup.trust")
                    Spacer()
                }
                caption("Adds it to \(abbreviated(hostKey.knownHostsFile)), as answering yes in a terminal does.")
            } else if let hostKeyError {
                Label(hostKeyError, systemImage: "exclamationmark.triangle.fill")
                    .font(.caption).foregroundStyle(.red)
                    .fixedSize(horizontal: false, vertical: true)
            } else {
                HStack(spacing: 6) {
                    ProgressView().controlSize(.small)
                    caption("Asking the machine for its key…")
                }
            }
        }
    }

    private var changedHostKey: some View {
        VStack(alignment: .leading, spacing: 6) {
            Label("This machine's key has changed", systemImage: "exclamationmark.shield.fill")
                .font(.headline).foregroundStyle(.orange)
            caption(
                "\(config.destination) presented a different key from the one recorded for it in "
                    + "~/.ssh/known_hosts. That happens when the machine was reinstalled, or when its "
                    + "name or address now leads to a different machine — and also when something is "
                    + "intercepting the connection, which is what the check is for. Attaché will not "
                    + "replace a recorded key. If you know why it changed, remove the old one in "
                    + "Terminal with ssh-keygen -R followed by the machine's name or address, then "
                    + "test again."
            )
        }
    }

    @ViewBuilder
    private func keyRejected(passwordAllowed: Bool) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            switch localKey {
            case nil:
                HStack(spacing: 6) {
                    ProgressView().controlSize(.small)
                    caption("Looking for this Mac's ssh key…")
                }
            case .some(nil):
                Text("Next: give this Mac an ssh key").font(.headline)
                caption(
                    "\(config.destination) logs people in with ssh keys, and this Mac has none yet. "
                        + "Attaché can make one: ~/.ssh/id_ed25519, with no passphrase, since Attaché "
                        + "has nowhere to type one."
                )
                HStack {
                    Button("Create a Key") { createKey() }
                        .disabled(working)
                        .accessibilityIdentifier("hostSetup.createKey")
                    Spacer()
                }
            case .some(let key?):
                Text("Next: let the machine accept this Mac's key").font(.headline)
                caption(
                    "\(config.destination) did not accept this Mac's key "
                        + "(\(abbreviated(key.privatePath))). It has to be added to "
                        + "~/.ssh/authorized_keys on that machine, once."
                )
                if passwordAllowed {
                    caption("With your password on \(config.destination) — used once to log in and add the key, and not kept:")
                    HStack {
                        SecureField("Password", text: $password)
                            .frame(maxWidth: 260)
                            .onSubmit { install(key) }
                            .accessibilityIdentifier("hostSetup.password")
                        Button("Add Key") { install(key) }
                            .disabled(password.isEmpty || working)
                            .accessibilityIdentifier("hostSetup.installKey")
                        Spacer()
                    }
                    caption(
                        "Or run this once in a terminal on \(config.destination) — the machine you are "
                            + "connecting to, not this Mac:"
                    )
                } else {
                    caption(
                        "\(config.destination) accepts keys only, no passwords, so Attaché cannot add it "
                            + "for you. Run this once in a terminal on \(config.destination) — the machine "
                            + "you are connecting to, not this Mac: at its own keyboard, or over ssh from a "
                            + "computer that can already log in to it. Pasted here by mistake, it only says so."
                    )
                }
                Text(HostSetup.authorizeCommand(key, host: config.destination))
                    .font(.system(.caption, design: .monospaced))
                    .lineLimit(3)
                    .truncationMode(.middle)
                    .textSelection(.enabled)
                HStack {
                    Button(copied ? "Copied" : "Copy Command") {
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(
                            HostSetup.authorizeCommand(key, host: config.destination), forType: .string)
                        copied = true
                    }
                    .accessibilityIdentifier("hostSetup.copyCommand")
                    Button("Test Again") { onFixed() }
                        .accessibilityIdentifier("hostSetup.testAgain")
                    Spacer()
                }
            }
        }
    }

    private func caption(_ text: String) -> some View {
        Text(text)
            .font(.caption).foregroundStyle(.secondary)
            .fixedSize(horizontal: false, vertical: true)
    }

    private func abbreviated(_ path: String) -> String {
        (path as NSString).abbreviatingWithTildeInPath
    }

    // MARK: - Actions

    private func load() async {
        error = nil
        let route = route
        switch problem {
        case .unknownHostKey:
            hostKey = nil
            hostKeyError = nil
            switch await Task.detached(operation: { HostSetup.fetchHostKey(route) }).value {
            case .key(let key):
                if key.fingerprints.isEmpty { hostKeyError = "The machine's key could not be read." } else { hostKey = key }
            case .failed(let why):
                hostKeyError = why
            }
        case .keyRejected:
            localKey = .some(await Task.detached(operation: { HostSetup.localKey(route) }).value)
        case .changedHostKey:
            break
        }
    }

    private func trust(_ key: HostSetup.HostKey) {
        working = true
        error = nil
        Task {
            let refused = await Task.detached(operation: { HostSetup.trust(key) }).value
            working = false
            if let refused { error = refused } else { onFixed() }
        }
    }

    private func createKey() {
        working = true
        error = nil
        let route = route
        let comment = EmbeddedTailscale.deviceName
        Task {
            let refused = await Task.detached(operation: { HostSetup.createKey(comment: comment) }).value
            working = false
            if let refused { error = refused; return }
            localKey = .some(await Task.detached(operation: { HostSetup.localKey(route) }).value)
            if localKey == .some(nil) {
                error = "The key was made at ~/.ssh/id_ed25519, but ssh does not offer it to this machine — "
                    + "an IdentityFile in ~/.ssh/config names another key for it."
            }
        }
    }

    private func install(_ key: HostSetup.LocalKey) {
        guard !password.isEmpty, !working else { return }
        working = true
        error = nil
        let route = route
        let secret = password
        password = ""
        Task {
            let refused = await Task.detached(operation: { HostSetup.installKey(route, key: key, password: secret) }).value
            working = false
            if let refused { error = refused } else { onFixed() }
        }
    }
}
