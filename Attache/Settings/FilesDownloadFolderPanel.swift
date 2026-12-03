//
//  FilesDownloadFolderPanel.swift
//  Attache
//

import AppKit

/// The one question behind both places the download folder is chosen: the
/// Settings page's button, and the Files tool's first download.
enum FilesDownloadFolderPanel {
    /// Asks, modally, and answers the folder picked or nil for Cancel.
    /// Saving it is the caller's — the Files tool goes on to download, the
    /// Settings page only records it.
    static func run(current: URL?, reason: String? = nil) -> URL? {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.canCreateDirectories = true
        panel.allowsMultipleSelection = false
        panel.prompt = "Use This Folder"
        panel.title = "Download Folder"
        panel.message = (reason.map { $0 + " " } ?? "")
            + "Files from a host are kept here as <folder>/<host name>/<path on the host>, "
            + "so the same file always lands in the same place."
        panel.directoryURL = current
            ?? FileManager.default.urls(for: .downloadsDirectory, in: .userDomainMask).first
        guard panel.runModal() == .OK else { return nil }
        return panel.url
    }
}
