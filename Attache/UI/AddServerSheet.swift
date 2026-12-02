//
//  AddServerSheet.swift
//  Attache
//

import SwiftUI

/// The rail's "+ Add server…" sheet: the three fields a working host needs,
/// the advanced ones folded away, and a Test Connection that runs the draft
/// before anything is written. Saving goes through `AppSettings.saveHost`
/// like every other path — the sheet never touches a connection; the settings
/// change is what makes `MainViewController` connect.
struct AddServerSheet: View {
    var onClose: () -> Void

    @State private var draft = HostDraft()
    @State private var problem: String?
    @State private var probing = false
    @State private var probeMessage: String?
    @State private var probeFailed = false
    /// Ties a probe's answer to the draft it ran against; an edit mid-probe
    /// bumps it and the stale answer is dropped instead of landing on a
    /// draft it never tested. Same rule as the Hosts page.
    @State private var probeGeneration = 0
    /// The probe writing its discovered tmux path into the draft, told
    /// apart from the person typing — same rule as the Hosts page.
    @State private var fillingFromProbe = false
    /// Set once Add & Connect found a first-connection step in the way:
    /// the step is on screen, and pressing again saves without asking.
    @State private var addAnyway = false

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Add Server")
                .font(.headline)

            Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: 10, verticalSpacing: 8) {
                GridRow {
                    fieldLabel("Name")
                    TextField("mini", text: $draft.name)
                        .textFieldStyle(.roundedBorder)
                }
                GridRow {
                    fieldLabel("SSH destination")
                    TextField("user@host, or an ~/.ssh/config alias", text: $draft.ssh)
                        .textFieldStyle(.roundedBorder)
                        .font(.system(.body, design: .monospaced))
                }
                GridRow {
                    Color.clear.gridCellUnsizedAxes([.horizontal, .vertical])
                    Text(
                        "Logs in with this Mac's ssh key. If the machine does not know this Mac yet, "
                            + "Test Connection shows the next step."
                    )
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                GridRow {
                    Color.clear.gridCellUnsizedAxes([.horizontal, .vertical])
                    Toggle("Connect through Attaché's Tailscale", isOn: $draft.viaTailscale)
                        .accessibilityIdentifier("addServer.viaTailscale")
                }
                GridRow {
                    Color.clear.gridCellUnsizedAxes([.horizontal, .vertical])
                    Text(
                        "For a machine on your tailnet when this Mac has no Tailscale of its own. "
                            + "Turn on Attaché's Tailscale in Settings → Tailscale first."
                    )
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                }
                GridRow {
                    fieldLabel("tmux path")
                    TextField("found automatically", text: $draft.tmuxPath)
                        .textFieldStyle(.roundedBorder)
                        .font(.system(.body, design: .monospaced))
                }
                GridRow {
                    Color.clear.gridCellUnsizedAxes([.horizontal, .vertical])
                    Text(
                        "Left empty, Attaché finds tmux on that machine when you test or "
                            + "connect and fills this in."
                    )
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                }
            }

            DisclosureGroup("Advanced options") {
                Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: 10, verticalSpacing: 8) {
                    GridRow {
                        fieldLabel("tmux socket")
                        TextField("default", text: $draft.tmuxSocket)
                            .textFieldStyle(.roundedBorder)
                            .font(.system(.body, design: .monospaced))
                    }
                    GridRow {
                        fieldLabel("Git tool")
                        TextField("lazygit", text: $draft.gitToolCommand)
                            .textFieldStyle(.roundedBorder)
                            .font(.system(.body, design: .monospaced))
                    }
                    GridRow {
                        fieldLabel("Open files with")
                        TextField("code --remote ssh-remote+%h %p", text: $draft.remoteOpenCommand)
                            .textFieldStyle(.roundedBorder)
                            .font(.system(.body, design: .monospaced))
                    }
                }
                .padding(.top, 6)
            }
            .font(.callout)

            if let problem {
                Label(problem, systemImage: "exclamationmark.triangle.fill")
                    .font(.caption)
                    .foregroundStyle(.red)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if probing || probeMessage != nil {
                HStack(spacing: 6) {
                    if probing {
                        ProgressView().controlSize(.small)
                        Text("Trying \(draft.ssh)…").font(.caption).foregroundStyle(.secondary)
                    } else if let probeMessage {
                        let explained = probeFailed && HostSetupProblem.diagnose(probeMessage) != nil
                        Label(
                            probeMessage,
                            systemImage: explained ? "info.circle" : probeFailed
                                ? "exclamationmark.triangle.fill" : "checkmark.circle.fill"
                        )
                        .font(.caption)
                        .foregroundStyle(probeFailed && !explained ? .red : .secondary)
                        .fixedSize(horizontal: false, vertical: true)
                    }
                }
            }

            if !probing, probeFailed, let probeMessage,
               let setupProblem = HostSetupProblem.diagnose(probeMessage), let config = draft.config
            {
                HostSetupPanel(problem: setupProblem, config: config) { testConnection() }
            }

            HStack {
                Button("Test Connection") { testConnection() }
                    .disabled(probing)
                Spacer()
                Button("Cancel") { onClose() }
                    .keyboardShortcut(.cancelAction)
                Button(addAnyway ? "Add Anyway" : "Add & Connect") { save() }
                    .keyboardShortcut(.defaultAction)
            }
        }
        .padding(20)
        .frame(width: 460)
        .onChange(of: draft) { _ in
            addAnyway = false
            if fillingFromProbe {
                fillingFromProbe = false
                return
            }
            guard probing || probeMessage != nil else { return }
            probeGeneration &+= 1
            probing = false
            probeMessage = nil
        }
    }

    private func fieldLabel(_ text: String) -> some View {
        Text(text)
            .gridColumnAlignment(.trailing)
            .foregroundStyle(.secondary)
    }

    /// The same validation a save runs, so "test" can never pass a draft
    /// that "add" would refuse.
    private func validated() -> HostConfig? {
        let others = AppSettings.hostDrafts.map(\.name)
        if let found = draft.problem(otherNames: others) {
            problem = found
            return nil
        }
        problem = nil
        return draft.config
    }

    private func testConnection() {
        guard let config = validated() else { return }
        let discover = draft.tmuxPath.trimmingCharacters(in: .whitespaces).isEmpty
        probeGeneration &+= 1
        let generation = probeGeneration
        probing = true
        probeMessage = nil
        HostProbe.run(config: config, sshPath: AppSettings.sshPath, discoverPath: discover) { outcome in
            guard generation == probeGeneration else { return }
            probing = false
            if case .connected(_, let foundAt, _) = outcome, let foundAt {
                fillingFromProbe = true
                draft.tmuxPath = foundAt
            }
            probeMessage = outcome.message
            probeFailed = outcome.isFailure
        }
    }

    private func save() {
        guard let config = validated() else { return }
        // An empty tmux path is discovered before the block is written, so
        // the saved config carries the real location. Best effort: a
        // machine that is offline still saves, with bare "tmux" and the
        // connection error to say what to do next.
        if draft.tmuxPath.trimmingCharacters(in: .whitespaces).isEmpty, !addAnyway {
            probeGeneration &+= 1
            let generation = probeGeneration
            probing = true
            probeMessage = nil
            HostProbe.run(config: config, sshPath: AppSettings.sshPath, discoverPath: true) { outcome in
                guard generation == probeGeneration else { return }
                probing = false
                if case .connected(_, let foundAt, _) = outcome, let foundAt {
                    fillingFromProbe = true
                    draft.tmuxPath = foundAt
                }
                // A step the panel can walk through is shown rather than
                // saved past: the sheet stays, and pressing again adds it.
                if outcome.isFailure, HostSetupProblem.diagnose(outcome.message) != nil {
                    probeMessage = outcome.message
                    probeFailed = true
                    addAnyway = true
                    return
                }
                finishSave()
            }
            return
        }
        finishSave()
    }

    private func finishSave() {
        if let refused = AppSettings.saveHost(draft, replacingName: nil) {
            problem = refused
            return
        }
        onClose()
    }
}

/// The AppKit door `MainViewController.presentAsSheet` needs. The weak
/// dance exists because the view is built before `self` is: the closure
/// captures a slot the initialiser fills one line later.
@MainActor
final class AddServerSheetController: NSHostingController<AddServerSheet> {
    init() {
        weak var controller: AddServerSheetController?
        super.init(rootView: AddServerSheet(onClose: { controller?.dismiss(nil) }))
        controller = self
    }

    @available(*, unavailable)
    @MainActor required dynamic init?(coder _: NSCoder) { fatalError("not supported") }
}
