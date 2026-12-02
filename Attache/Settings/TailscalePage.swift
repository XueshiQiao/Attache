//
//  TailscalePage.swift
//  Attache
//

import AppKit
import Combine
import SwiftUI

// The app's own Tailscale node: on or off, how it joins, and what it is
// doing. Hosts opt in one by one on the Hosts page.

/// Mirrors `EmbeddedTailscale.state` for SwiftUI.
@MainActor
final class TailscaleStatus: ObservableObject {
    @Published private(set) var state = EmbeddedTailscale.shared.state
    private var token: NSObjectProtocol?

    init() {
        token = NotificationCenter.default.addObserver(
            forName: EmbeddedTailscale.didChange, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.state = EmbeddedTailscale.shared.state }
        }
    }

    deinit {
        if let token { NotificationCenter.default.removeObserver(token) }
    }
}

struct TailscalePage: View {
    @StateObject private var status = TailscaleStatus()
    @State private var enabled = AppSettings.embeddedTailscale
    @State private var authKey = ""
    @State private var confirmForget = false

    private var tailscale: EmbeddedTailscale { .shared }

    var body: some View {
        Form {
            Section {
                Toggle(isOn: $enabled) {
                    featureLabel(
                        "point.3.connected.trianglepath.dotted", .gray,
                        "Use Attaché's own Tailscale",
                        "Reach your hosts from a Mac with no Tailscale installed, on any network."
                    )
                }
                .accessibilityIdentifier("tailscale.enabled")
                .onChange(of: enabled) { _, on in
                    AppSettings.embeddedTailscale = on
                    if on { tailscale.start() } else { tailscale.stop() }
                }
                if enabled {
                    LabeledContent("Status") {
                        Text(statusText)
                            .foregroundStyle(statusColor)
                            .textSelection(.enabled)
                            .accessibilityIdentifier("tailscale.status")
                    }
                    LabeledContent("Appears in your tailnet as") {
                        Text(EmbeddedTailscale.deviceName)
                            .font(.system(.body, design: .monospaced))
                            .textSelection(.enabled)
                    }
                }
            } header: {
                Text("Tailscale")
            } footer: {
                Text(
                    "This Mac joins your tailnet as a device of its own, inside Attaché only: "
                        + "nothing else on this Mac uses it, and the Tailscale app is not needed. "
                        + "Then turn on \"Connect through Attaché's Tailscale\" for each host on the "
                        + "Hosts page. Your ~/.ssh/config is not changed."
                )
                .font(.caption).foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            }

            if enabled, case .needsLogin(let url) = status.state {
                loginSection(url: url)
            }

            if enabled, case .failed = status.state {
                Section {
                    Button("Try Again") {
                        tailscale.stop()
                        tailscale.start()
                    }
                }
            }

            if EmbeddedTailscale.hasSavedLogin || status.state != .off {
                Section {
                    Button("Forget This Mac's Login…", role: .destructive) { confirmForget = true }
                        .accessibilityIdentifier("tailscale.forget")
                } footer: {
                    Text(
                        "Logs this Mac out of Attaché's Tailscale. Joining again needs a new key or "
                            + "a browser login. The device stays in your tailnet's machine list until "
                            + "you remove it there."
                    )
                    .font(.caption).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
        .formStyle(.grouped)
        .navigationTitle("Tailscale")
        .alert("Forget this Mac's Tailscale login?", isPresented: $confirmForget) {
            Button("Forget Login", role: .destructive) {
                tailscale.forgetLogin()
                if enabled { tailscale.start() }
            }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Hosts that connect through Attaché's Tailscale stop working until this Mac joins again.")
        }
    }

    private func loginSection(url: String?) -> some View {
        Section {
            VStack(alignment: .leading, spacing: 6) {
                SecureField("Auth key", text: $authKey, prompt: Text("tskey-auth-…"))
                    .font(.system(.body, design: .monospaced))
                    .accessibilityIdentifier("tailscale.authKey")
                HStack {
                    Button("Join with Key") {
                        let key = authKey
                        authKey = ""
                        tailscale.stop()
                        tailscale.start(authKey: key)
                    }
                    .disabled(authKey.trimmingCharacters(in: .whitespaces).isEmpty)
                    Spacer()
                    Button("Log In with Browser") {
                        if let url, let link = URL(string: url) { NSWorkspace.shared.open(link) }
                    }
                    .disabled(url == nil)
                    .help(url == nil ? "Waiting for Tailscale to send a login link" : "Opens the login page in your browser")
                    .accessibilityIdentifier("tailscale.browserLogin")
                }
            }
        } header: {
            Text("Join your tailnet")
        } footer: {
            Text(
                "Either paste an auth key from the Keys page of the Tailscale admin console, "
                    + "or log in with your browser. The key is used once to join and is not saved; "
                    + "after that this Mac stays logged in."
            )
            .font(.caption).foregroundStyle(.secondary)
            .fixedSize(horizontal: false, vertical: true)
        }
    }

    private var statusText: String {
        switch status.state {
        case .off: "Off"
        case .starting: "Connecting…"
        case .needsLogin(let url): url == nil ? "Not logged in" : "Not logged in — waiting for you to log in"
        case .running(let ipv4): ipv4.map { "Connected, \($0)" } ?? "Connected"
        case .failed(let why): "Failed: \(why)"
        }
    }

    private var statusColor: Color {
        switch status.state {
        case .running: .green
        case .failed: .red
        case .needsLogin: .orange
        default: .secondary
        }
    }
}
