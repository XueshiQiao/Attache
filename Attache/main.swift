//
//  main.swift
//  GhosttyTerminalApp
//
//  Created by qaq on 19/3/2026.
//

import AppKit

MainActor.assumeIsolated {
    // Before anything else runs: see the function for why it may exec.
    if AppSettings.embeddedTailscale {
        EmbeddedTailscale.dropKeyLogFileAndReexecIfNeeded()
    }
    let delegate = AppDelegate()
    let app = NSApplication.shared
    app.setActivationPolicy(.regular)
    app.delegate = delegate
    app.run()
    fatalError()
}
