//
//  FilesToolView.swift
//  Attache
//

import AppKit
import UniformTypeIdentifiers

/// The rail's Files tool: the folder of the window on screen, as a list —
/// icon, name, size, date — that a folder can be opened in or expanded.
///
/// **Which folder.** The window's pin when it has one, otherwise the active
/// pane's working directory (`FilesFolder.resolve`); both arrive from tmux
/// on the rail's path subscription, so a `cd` in the pane moves the tool and
/// a pin made from another client is obeyed. Going into a subfolder here is
/// a fact about looking, like which tool is up: it is this view's, resets
/// when the window's folder changes, and tmux never hears of it. Pinning is
/// the one thing this view sends, and it goes to tmux (`FilesPin`).
///
/// **A host's files stay there until someone asks.** A remote listing comes
/// over the host's helper channel (`LIST`); nothing is downloaded on its own.
/// A download lands in the mirror (`FileMirror`), and each file's state —
/// on the host only, downloaded, changed on the host, edited here — is read
/// from that copy on every listing. Dropping files on the list uploads them
/// into the folder shown. This Mac's own folders are browse-only.
///
/// **Nothing here runs on a timer.** The list is read when the tool comes on
/// screen, when the window or its folder changes, after this view's own
/// uploads and downloads, and when Refresh is clicked — never otherwise.
final class FilesToolView: NSView {

    // MARK: - Input

    /// The machine the followed window runs on.
    struct HostEnv {
        let id: String
        let name: String
        let isLocal: Bool
        let transport: TmuxTransport
        let helper: RemoteHelper?
        /// False while the host's connection is down; the list says so
        /// instead of trying.
        let reachable: Bool
    }

    private var host: HostEnv?
    private var folder: FilesFolder?
    /// Which window the folder belongs to, as "session/window" ids — a
    /// different window in the same folder is still a reset of the browse.
    private var windowKey: String?
    /// Pins the window the tool was last fed for. Supplied with each update
    /// by `MainViewController`, bound to that window's own connection, so a
    /// click can never reach whichever window happens to be current later.
    private var setPin: ((String?) -> Bool)?

    /// The folder on screen: the window's folder, or one opened from it.
    private var browsePath: String?
    private var needsReload = true
    /// The folder shown was read successfully; only then does a drop upload.
    private var listedOnce = false
    private var generation = 0

    var isRailVisible = false {
        didSet { if oldValue != isRailVisible { becameVisibleIfNeeded() } }
    }
    var isRevealed = false {
        didSet { if oldValue != isRevealed { becameVisibleIfNeeded() } }
    }
    private var isOnScreen: Bool { isRailVisible && isRevealed }

    // MARK: - Views

    private let titleLabel = NSTextField(labelWithString: "Files")
    private let metaLabel = NSTextField(labelWithString: "")
    private let headerSeparator = NSBox()
    private let titleDragStrip = TitleDragStrip()
    private var headerTop = NSLayoutConstraint()
    private lazy var headerTrailing = titleLabel.superview!.trailingAnchor
        .constraint(equalTo: trailingAnchor, constant: -9)

    private let upButton = RailButton()
    private let homeButton = RailButton()
    private let pathLabel = NSTextField(labelWithString: "")
    private let pinButton = RailButton()
    private let refreshButton = RailButton()

    private let outline = FilesOutlineView()
    private let scroll = NSScrollView()
    private let placeholderLabel = NSTextField(labelWithString: "")
    private let statusLabel = NSTextField(labelWithString: "")

    private var roots: [FileNode] = []
    private var expandedPaths = Set<String>()
    /// Uploads and downloads, one at a time: each is its own ssh channel on
    /// a master that allows ten, and a person dropping twenty files should
    /// not take all of them.
    private let transfers = DispatchQueue(label: "attache.files.transfers", qos: .userInitiated)
    private var transfersInFlight = 0

    // MARK: - Init

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        build()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not from a nib") }

    override var mouseDownCanMoveWindow: Bool { false }

    private func build() {
        translatesAutoresizingMaskIntoConstraints = false

        titleLabel.font = .systemFont(ofSize: 11, weight: .semibold)
        titleLabel.lineBreakMode = .byTruncatingTail
        titleLabel.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        metaLabel.font = .monospacedSystemFont(ofSize: 10, weight: .regular)
        metaLabel.lineBreakMode = .byTruncatingMiddle
        metaLabel.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)

        let header = NSStackView(views: [titleLabel, metaLabel])
        header.orientation = .vertical
        header.alignment = .leading
        header.spacing = 3
        header.translatesAutoresizingMaskIntoConstraints = false
        titleLabel.widthAnchor.constraint(equalTo: header.widthAnchor).isActive = true
        metaLabel.widthAnchor.constraint(lessThanOrEqualTo: header.widthAnchor).isActive = true

        headerSeparator.boxType = .separator
        headerSeparator.translatesAutoresizingMaskIntoConstraints = false

        for (button, symbol, tip, action) in [
            (upButton, "chevron.up", "Enclosing folder", #selector(upClicked)),
            (homeButton, "arrow.uturn.backward", "Back to the window's folder", #selector(homeClicked)),
            (pinButton, "pin", "Pin this window to the folder shown", #selector(pinClicked)),
            (refreshButton, "arrow.clockwise", "List this folder again", #selector(refreshClicked)),
        ] {
            button.image = NSImage(systemSymbolName: symbol, accessibilityDescription: tip)
            button.imageScaling = .scaleProportionallyDown
            button.bezelStyle = .accessoryBarAction
            button.isBordered = false
            button.target = self
            button.action = action
            button.toolTip = tip
            button.translatesAutoresizingMaskIntoConstraints = false
            button.widthAnchor.constraint(equalToConstant: 22).isActive = true
            button.heightAnchor.constraint(equalToConstant: 20).isActive = true
        }
        pathLabel.font = .systemFont(ofSize: 11)
        pathLabel.lineBreakMode = .byTruncatingHead
        pathLabel.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        pathLabel.setContentHuggingPriority(.defaultLow, for: .horizontal)
        let toolbar = NSStackView(views: [upButton, homeButton, pathLabel, pinButton, refreshButton])
        toolbar.orientation = .horizontal
        toolbar.alignment = .centerY
        toolbar.spacing = 2
        toolbar.setCustomSpacing(6, after: homeButton)
        toolbar.setCustomSpacing(6, after: pathLabel)
        toolbar.translatesAutoresizingMaskIntoConstraints = false

        buildOutline()
        scroll.documentView = outline
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.drawsBackground = false
        scroll.contentView.drawsBackground = false
        scroll.translatesAutoresizingMaskIntoConstraints = false

        placeholderLabel.alignment = .center
        placeholderLabel.font = .systemFont(ofSize: 12)
        placeholderLabel.maximumNumberOfLines = 0
        placeholderLabel.translatesAutoresizingMaskIntoConstraints = false

        statusLabel.font = .systemFont(ofSize: 10.5)
        statusLabel.lineBreakMode = .byTruncatingMiddle
        statusLabel.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        statusLabel.translatesAutoresizingMaskIntoConstraints = false

        // The header last, for the macOS 26 overhang (AGENTS.md): the later
        // sibling survives the overlap.
        addSubview(titleDragStrip)
        addSubview(scroll)
        addSubview(placeholderLabel)
        addSubview(statusLabel)
        addSubview(toolbar)
        addSubview(header)
        addSubview(headerSeparator)

        headerTop = header.topAnchor.constraint(equalTo: topAnchor, constant: 30)
        NSLayoutConstraint.activate([
            titleDragStrip.topAnchor.constraint(equalTo: topAnchor),
            titleDragStrip.leadingAnchor.constraint(equalTo: leadingAnchor),
            titleDragStrip.trailingAnchor.constraint(equalTo: trailingAnchor),
            titleDragStrip.heightAnchor.constraint(equalToConstant: 30),

            headerTop,
            header.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 11),
            headerTrailing,

            headerSeparator.topAnchor.constraint(equalTo: header.bottomAnchor, constant: 7),
            headerSeparator.leadingAnchor.constraint(equalTo: leadingAnchor),
            headerSeparator.trailingAnchor.constraint(equalTo: trailingAnchor),

            toolbar.topAnchor.constraint(equalTo: headerSeparator.bottomAnchor, constant: 4),
            toolbar.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 6),
            toolbar.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -6),
            toolbar.heightAnchor.constraint(equalToConstant: 22),

            scroll.topAnchor.constraint(equalTo: toolbar.bottomAnchor, constant: 2),
            scroll.leadingAnchor.constraint(equalTo: leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: trailingAnchor),
            scroll.bottomAnchor.constraint(equalTo: statusLabel.topAnchor, constant: -4),

            statusLabel.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 11),
            statusLabel.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -11),
            statusLabel.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -6),

            placeholderLabel.centerYAnchor.constraint(equalTo: scroll.centerYAnchor),
            placeholderLabel.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 20),
            placeholderLabel.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -20),
        ])

        applyChromeTheme()
        refreshChrome()
    }

    private func buildOutline() {
        let name = NSTableColumn(identifier: Column.name)
        name.title = "Name"
        name.minWidth = 110
        name.sortDescriptorPrototype = NSSortDescriptor(key: Column.name.rawValue, ascending: true)
        let size = NSTableColumn(identifier: Column.size)
        size.title = "Size"
        size.width = 62
        size.minWidth = 44
        size.sortDescriptorPrototype = NSSortDescriptor(key: Column.size.rawValue, ascending: false)
        let date = NSTableColumn(identifier: Column.modified)
        date.title = "Modified"
        date.width = 116
        date.minWidth = 60
        date.sortDescriptorPrototype = NSSortDescriptor(key: Column.modified.rawValue, ascending: false)
        for column in [name, size, date] { outline.addTableColumn(column) }
        outline.outlineTableColumn = name
        outline.columnAutoresizingStyle = .firstColumnOnlyAutoresizingStyle
        outline.sortDescriptors = [name.sortDescriptorPrototype!]
        outline.style = .plain
        outline.backgroundColor = .clear
        outline.rowHeight = 20
        outline.intercellSpacing = NSSize(width: 6, height: 0)
        outline.allowsMultipleSelection = true
        outline.autosaveExpandedItems = false
        outline.indentationPerLevel = 14
        outline.dataSource = self
        outline.delegate = self
        outline.target = self
        outline.doubleAction = #selector(rowDoubleClicked)
        outline.onOpen = { [weak self] in self?.openSelection() }
        outline.onUp = { [weak self] in self?.upClicked() }
        let menu = NSMenu()
        menu.delegate = self
        outline.menu = menu
        outline.registerForDraggedTypes([.fileURL])
        outline.setDraggingSourceOperationMask(.copy, forLocal: false)
    }

    /// The tool tabs sit at the right end of the header row.
    func reserveHeaderSpace(_ width: CGFloat) {
        headerTrailing.constant = -(9 + width)
    }

    func setHeaderTop(_ top: CGFloat) {
        if headerTop.constant != top { headerTop.constant = top }
    }

    func applyChromeTheme() {
        let theme = ChromeTheme.current
        titleLabel.textColor = theme.faintText
        metaLabel.textColor = theme.faintText
        pathLabel.textColor = theme.mutedText
        placeholderLabel.textColor = theme.faintText
        statusLabel.textColor = theme.faintText
        for button in [upButton, homeButton, pinButton, refreshButton] {
            button.contentTintColor = theme.faintText
        }
        outline.reloadData()
        restoreExpansion(in: roots)
    }

    // MARK: - Following the window

    /// Everything the tool follows, from `MainViewController.refreshConversation`
    /// — which already runs on every window switch, path change and pin
    /// change, so this tool keeps no schedule of its own. Cheap when nothing
    /// moved: only a different host, window or folder re-lists.
    func update(host: HostEnv?, windowKey: String?, folder: FilesFolder?, setPin: ((String?) -> Bool)?) {
        let moved = host?.id != self.host?.id || windowKey != self.windowKey || folder != self.folder
        let cameBack = host?.reachable == true && self.host?.reachable == false
        self.host = host
        self.windowKey = windowKey
        self.folder = folder
        self.setPin = setPin
        if moved {
            browsePath = folder?.path
            expandedPaths.removeAll()
            listedOnce = false
            needsReload = true
        }
        if cameBack { needsReload = true }
        refreshChrome()
        reloadIfNeeded()
    }

    private func becameVisibleIfNeeded() {
        // Coming on screen is one of the moments the list is read again: it
        // may have been hidden for an hour.
        if isOnScreen { needsReload = true }
        reloadIfNeeded()
    }

    private func reloadIfNeeded() {
        guard isOnScreen, needsReload else { return }
        reload()
    }

    // MARK: - Listing

    private func reload() {
        needsReload = false
        generation += 1
        let asked = generation
        guard let host, let path = browsePath else {
            show(nodes: [], placeholder: "No window on screen.")
            return
        }
        if !host.isLocal, !host.reachable {
            needsReload = true
            show(nodes: [], placeholder: "Can't reach \(host.name) right now.")
            return
        }
        if !listedOnce || roots.isEmpty { placeholderLabel.stringValue = "Reading…"; placeholderLabel.isHidden = false }
        list(path) { [weak self] result in
            guard let self, asked == self.generation else { return }
            switch result {
            case .success(let nodes):
                self.listedOnce = true
                self.show(nodes: nodes, placeholder: nodes.isEmpty ? "This folder is empty." : nil)
            case .failure(let failure):
                // Nothing to drop into: the folder shown is not a folder
                // that was read.
                self.listedOnce = false
                if case .unavailable = failure { self.needsReload = true }
                self.show(nodes: [], placeholder: failure.message)
            }
        }
    }

    private func show(nodes: [FileNode], placeholder: String?) {
        roots = nodes
        outline.reloadData()
        placeholderLabel.stringValue = placeholder ?? ""
        placeholderLabel.isHidden = placeholder == nil
        refreshChrome()
        restoreExpansion(in: nodes)
    }

    /// One folder's entries as nodes, sorted, hidden names left out unless
    /// asked for, and — for a host — each file's state read off the mirror.
    /// Delivered on the main queue.
    private func list(_ path: String, completion: @escaping (Result<[FileNode], FileListing.Failure>) -> Void) {
        guard let host else { return completion(.failure(.unavailable("no host"))) }
        let showHidden = AppSettings.filesShowHidden
        let sort = currentSort
        if host.isLocal {
            DispatchQueue.global(qos: .userInitiated).async {
                let result = FileListing.listLocal(path: path).map { entries in
                    FileNode.sorted(entries.filter { showHidden || !$0.isHidden }.map {
                        FileNode(entry: $0, path: FileListing.join(path, $0.name), isLocal: true)
                    }, by: sort)
                }
                DispatchQueue.main.async { completion(result) }
            }
            return
        }
        guard let helper = host.helper else { return completion(.failure(.unavailable("no helper for this host"))) }
        let mirrorRoot = AppSettings.filesDownloadFolder
        let hostName = host.name
        helper.list(path: path) { outcome in
            let parsed: Result<[FileEntry], FileListing.Failure> = switch outcome {
            case .answered(let frame): FileListing.parseHelperList(headers: frame.headers, blobs: frame.blobs)
            case .absent: .failure(.absent)
            case .unavailable(let why):
                why.hasPrefix("unreadable") ? .failure(.unreadable(why)) : .failure(.unavailable(why))
            }
            DispatchQueue.global(qos: .userInitiated).async {
                let result = parsed.map { entries in
                    FileNode.sorted(entries.filter { showHidden || !$0.isHidden }.map { entry in
                        let node = FileNode(entry: entry, path: FileListing.join(path, entry.name), isLocal: false)
                        if entry.isFileLike, let mirrorRoot,
                           let url = FileMirror.localURL(root: mirrorRoot, host: hostName, remotePath: node.path) {
                            node.mirrorURL = url
                            node.state = FileMirror.state(of: entry, at: url)
                        } else if entry.isFileLike {
                            node.state = .hostOnly
                        }
                        return node
                    }, by: sort)
                }
                DispatchQueue.main.async { completion(result) }
            }
        }
    }

    private func loadChildren(of node: FileNode, then: (() -> Void)? = nil) {
        guard node.entry.isDirectoryLike, !node.loading else { return }
        node.loading = true
        let asked = generation
        list(node.path) { [weak self] result in
            guard let self, asked == self.generation else { return }
            node.loading = false
            switch result {
            case .success(let children): node.children = children
            case .failure(let failure):
                node.children = []
                self.say("\(node.entry.name): \(failure.message)")
            }
            self.outline.reloadItem(node, reloadChildren: true)
            then?()
        }
    }

    /// Opens again every folder that was open before a re-list, reading each
    /// one's children anew.
    private func restoreExpansion(in nodes: [FileNode]) {
        for node in nodes where node.entry.isDirectoryLike && expandedPaths.contains(node.path) {
            if let children = node.children {
                outline.expandItem(node)
                restoreExpansion(in: children)
            } else {
                loadChildren(of: node) { [weak self] in
                    guard let self else { return }
                    self.outline.expandItem(node)
                    self.restoreExpansion(in: node.children ?? [])
                }
            }
        }
    }

    // MARK: - Chrome

    private func refreshChrome() {
        guard let host, let folder else {
            metaLabel.stringValue = ""
            pathLabel.stringValue = ""
            for button in [upButton, homeButton, pinButton, refreshButton] { button.isEnabled = false }
            homeButton.isHidden = true
            return
        }
        let place = host.isLocal ? "This Mac" : host.name
        metaLabel.stringValue = folder.pinned ? "\(place) · pinned" : "\(place) · shell's folder"
        metaLabel.toolTip = folder.pinned
            ? "This window is pinned to \(folder.path); a cd in it does not move this list."
            : "This list follows the working directory of the window's active pane."
        let shown = browsePath ?? folder.path
        pathLabel.stringValue = host.isLocal ? (shown as NSString).abbreviatingWithTildeInPath : shown
        pathLabel.toolTip = shown
        upButton.isEnabled = FileListing.parent(of: shown) != nil
        homeButton.isHidden = shown == folder.path
        homeButton.isEnabled = true
        refreshButton.isEnabled = true
        let unpins = folder.pinned && shown == folder.path
        pinButton.isEnabled = setPin != nil
        pinButton.image = NSImage(
            systemSymbolName: unpins ? "pin.slash" : (folder.pinned ? "pin.fill" : "pin"),
            accessibilityDescription: nil
        )
        pinButton.toolTip = unpins
            ? "Unpin: follow the shell's folder again"
            : folder.pinned ? "Pin this window to the folder shown instead" : "Pin this window to the folder shown"
        if folder.pinned { pinButton.contentTintColor = ChromeTheme.current.accent }
        else { pinButton.contentTintColor = ChromeTheme.current.faintText }
    }

    private func say(_ message: String) {
        statusLabel.stringValue = message
        statusLabel.toolTip = message
    }

    // MARK: - Actions

    @objc private func upClicked() {
        guard let shown = browsePath, let parent = FileListing.parent(of: shown) else { return }
        go(to: parent)
    }

    @objc private func homeClicked() {
        guard let folder else { return }
        go(to: folder.path)
    }

    private func go(to path: String) {
        browsePath = path
        expandedPaths.removeAll()
        listedOnce = false
        roots = []
        outline.reloadData()
        refreshChrome()
        needsReload = true
        reloadIfNeeded()
    }

    @objc private func refreshClicked() {
        needsReload = true
        reloadIfNeeded()
    }

    @objc private func pinClicked() {
        guard let folder, let shown = browsePath else { return }
        pin(folder.pinned && shown == folder.path ? nil : shown)
    }

    private func pin(_ path: String?) {
        guard let setPin else { return }
        if let path, !FilesPin.isPinnable(path) {
            return say("A folder whose name holds a control character cannot be pinned.")
        }
        if !setPin(path) { say("tmux did not take the pin.") }
    }

    @objc private func rowDoubleClicked() {
        let row = outline.clickedRow
        guard row >= 0, let node = outline.item(atRow: row) as? FileNode else { return }
        open(node)
    }

    private func openSelection() {
        let nodes = outline.selectedRowIndexes.compactMap { outline.item(atRow: $0) as? FileNode }
        if nodes.count == 1, nodes[0].entry.isDirectoryLike { return open(nodes[0]) }
        for node in nodes where !node.entry.isDirectoryLike { open(node) }
    }

    /// What a double-click does: a folder is entered; a file here opens with
    /// its default app; a host's file opens from its downloaded copy, which
    /// is fetched first when there is none or the host's is newer. A copy
    /// edited here is opened as it is — fetching would throw the edit away.
    private func open(_ node: FileNode) {
        if node.entry.isDirectoryLike { return go(to: node.path) }
        guard node.entry.isFileLike else { return NSSound.beep() }
        if node.isLocal { return openLocal(URL(fileURLWithPath: node.path)) }
        switch node.state {
        case .downloaded?, .changedHere?:
            if let url = node.mirrorURL { openLocal(url) }
        default:
            download([node], thenOpen: true)
        }
    }

    private func openLocal(_ url: URL) {
        if !NSWorkspace.shared.open(url) { say("No app opens \(url.lastPathComponent).") }
    }

    // MARK: - Transfers

    /// The download folder, asking for one the first time. Created if it was
    /// chosen and has since gone (an external disk unplugged asks again).
    private func downloadFolder() -> URL? {
        if let folder = AppSettings.filesDownloadFolder,
           (try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)) != nil {
            return folder
        }
        guard let chosen = FilesDownloadFolderPanel.run(
            current: AppSettings.filesDownloadFolder,
            reason: "Choose where files downloaded from a host are kept."
        ) else { return nil }
        AppSettings.filesDownloadFolder = chosen
        AppSettings.notifyChanged()
        return chosen
    }

    private func download(_ nodes: [FileNode], thenOpen: Bool) {
        guard let host, !host.isLocal else { return }
        let files = nodes.filter { $0.entry.isFileLike }
        guard !files.isEmpty else { return }
        if let inexact = files.first(where: { !$0.entry.nameIsExact }) {
            return say("\(inexact.entry.name) is not a UTF-8 name, so it cannot be downloaded from here.")
        }
        guard let root = downloadFolder() else { return }
        let transport = host.transport
        let hostName = host.name
        let jobs: [(name: String, remote: String, local: URL)] = files.compactMap { node in
            FileMirror.localURL(root: root, host: hostName, remotePath: node.path)
                .map { (node.entry.name, node.path, $0) }
        }
        guard !jobs.isEmpty else { return say("That path cannot be mirrored under the download folder.") }
        begin()
        transfers.async { [weak self] in
            var failures: [String] = []
            var done: [URL] = []
            for (index, job) in jobs.enumerated() {
                let label = jobs.count == 1 ? job.name : "\(job.name) (\(index + 1) of \(jobs.count))"
                var last = Date.distantPast
                DispatchQueue.main.async { self?.say("Downloading \(label)…") }
                let result = FileTransfer.download(transport: transport, remotePath: job.remote, to: job.local) { bytes in
                    // A status line, not a stream: four updates a second.
                    guard Date().timeIntervalSince(last) > 0.25 else { return }
                    last = Date()
                    let amount = ByteCountFormatter.string(fromByteCount: Int64(bytes), countStyle: .file)
                    DispatchQueue.main.async { self?.say("Downloading \(label) — \(amount)") }
                }
                switch result {
                case .success: done.append(job.local)
                case .failure(let failure): failures.append("\(job.name): \(failure.message)")
                }
            }
            DispatchQueue.main.async {
                guard let self else { return }
                self.end()
                if failures.isEmpty {
                    self.say(done.count == 1 ? "Downloaded \(jobs[0].name)." : "Downloaded \(done.count) files.")
                } else {
                    self.say(failures.joined(separator: "; "))
                }
                if thenOpen { done.forEach(self.openLocal) }
                self.afterTransfer(onHost: host.id)
            }
        }
    }

    /// Uploads files into the folder shown. A name already there is asked
    /// about once for the whole drop — replace, or keep both — because
    /// replacing a host's file has no undo; a name that turns up on the host
    /// between the listing and the upload is never replaced silently.
    private func upload(_ urls: [URL]) {
        guard let host, !host.isLocal, let folder = browsePath else { return }
        var files: [URL] = []
        var skipped: [String] = []
        for url in urls {
            if (try? url.resourceValues(forKeys: [.isDirectoryKey]))?.isDirectory == true {
                skipped.append(url.lastPathComponent)
            } else {
                files.append(url)
            }
        }
        guard !files.isEmpty else {
            return say(skipped.isEmpty ? "" : "Folders are not uploaded: \(skipped.joined(separator: ", ")).")
        }
        let existing = Set(roots.map(\.entry.name))
        let clashes = files.filter { existing.contains($0.lastPathComponent) }
        var replace = false
        if !clashes.isEmpty {
            let alert = NSAlert()
            alert.messageText = clashes.count == 1
                ? "\"\(clashes[0].lastPathComponent)\" is already in this folder on \(host.name)."
                : "\(clashes.count) of these files are already in this folder on \(host.name)."
            alert.informativeText = "Replacing overwrites the host's copy, and there is no undo. "
                + "Keeping both uploads under a new name, such as \"name 2\"."
            alert.addButton(withTitle: "Keep Both")
            alert.addButton(withTitle: "Replace")
            alert.addButton(withTitle: "Cancel")
            alert.buttons[1].hasDestructiveAction = true
            switch alert.runModal() {
            case .alertFirstButtonReturn: replace = false
            case .alertSecondButtonReturn: replace = true
            default: return
            }
        }
        let transport = host.transport
        let clashNames = Set(clashes.map(\.lastPathComponent))
        begin()
        transfers.async { [weak self] in
            var failures: [String] = []
            var count = 0
            for (index, file) in files.enumerated() {
                let name = file.lastPathComponent
                let label = files.count == 1 ? name : "\(name) (\(index + 1) of \(files.count))"
                DispatchQueue.main.async { self?.say("Uploading \(label)…") }
                let result: Result<Void, FileTransfer.Failure> = replace && clashNames.contains(name)
                    ? FileTransfer.upload(transport: transport, file: file,
                                          remotePath: FileListing.join(folder, name), replace: true).map { _ in }
                    : FileTransfer.uploadKeepingBoth(transport: transport, file: file,
                                                     folder: folder, name: name).map { _ in }
                switch result {
                case .success: count += 1
                case .failure(let failure): failures.append("\(name): \(failure.message)")
                }
            }
            DispatchQueue.main.async {
                guard let self else { return }
                self.end()
                var parts: [String] = []
                if count > 0 { parts.append(count == 1 ? "Uploaded \(files[0].lastPathComponent)." : "Uploaded \(count) files.") }
                if !skipped.isEmpty { parts.append("Folders are not uploaded: \(skipped.joined(separator: ", ")).") }
                parts += failures
                self.say(parts.joined(separator: " "))
                self.afterTransfer(onHost: host.id)
            }
        }
    }

    /// A copy edited here, sent back over the host's file — asked first.
    /// The copy is then stamped with the host's new time so it reads as
    /// downloaded again rather than as a fresh edit.
    private func uploadEditedCopy(_ node: FileNode) {
        guard let host, let local = node.mirrorURL else { return }
        let alert = NSAlert()
        alert.messageText = "Replace \"\(node.entry.name)\" on \(host.name) with the copy edited on this Mac?"
        alert.informativeText = "The host's version is overwritten, and there is no undo."
        alert.addButton(withTitle: "Replace on Host")
        alert.addButton(withTitle: "Cancel")
        alert.buttons[0].hasDestructiveAction = true
        guard alert.runModal() == .alertFirstButtonReturn else { return }
        let transport = host.transport
        let remote = node.path
        begin()
        say("Uploading \(node.entry.name)…")
        transfers.async { [weak self] in
            let result = FileTransfer.upload(transport: transport, file: local, remotePath: remote, replace: true)
            if case .success(let stat) = result {
                try? FileManager.default.setAttributes(
                    [.modificationDate: Date(timeIntervalSince1970: TimeInterval(stat.modified))],
                    ofItemAtPath: local.path
                )
            }
            DispatchQueue.main.async {
                guard let self else { return }
                self.end()
                switch result {
                case .success: self.say("Uploaded \(node.entry.name).")
                case .failure(let failure): self.say("\(node.entry.name): \(failure.message)")
                }
                self.afterTransfer(onHost: host.id)
            }
        }
    }

    /// Downloading over a copy edited here throws the edit away — asked first.
    private func downloadAgain(_ node: FileNode) {
        if node.state == .changedHere {
            let alert = NSAlert()
            alert.messageText = "Replace your edited copy of \"\(node.entry.name)\" with the host's?"
            alert.informativeText = "The copy on this Mac was changed after it was downloaded. "
                + "Downloading again discards that change."
            alert.addButton(withTitle: "Download Again")
            alert.addButton(withTitle: "Cancel")
            alert.buttons[0].hasDestructiveAction = true
            guard alert.runModal() == .alertFirstButtonReturn else { return }
        }
        download([node], thenOpen: false)
    }

    private func begin() { transfersInFlight += 1 }
    private func end() { transfersInFlight -= 1 }

    /// After this view's own transfer, the list is read again — if it is
    /// still showing the same host.
    private func afterTransfer(onHost hostID: String) {
        guard host?.id == hostID else { return }
        needsReload = true
        reloadIfNeeded()
    }

    // MARK: - Sorting

    fileprivate enum Column {
        static let name = NSUserInterfaceItemIdentifier("name")
        static let size = NSUserInterfaceItemIdentifier("size")
        static let modified = NSUserInterfaceItemIdentifier("modified")
    }

    private var currentSort: FileNode.Sort {
        guard let first = outline.sortDescriptors.first, let key = first.key else { return .init(key: .name, ascending: true) }
        let field: FileNode.Sort.Key = switch key {
        case Column.size.rawValue: .size
        case Column.modified.rawValue: .modified
        default: .name
        }
        return .init(key: field, ascending: first.ascending)
    }

    // MARK: - Formatting

    private static let dateFormatter: DateFormatter = {
        let f = DateFormatter()
        f.dateStyle = .short
        f.timeStyle = .short
        f.doesRelativeDateFormatting = true
        return f
    }()

    private var iconCache: [String: NSImage] = [:]

    private func icon(for node: FileNode) -> NSImage {
        // A file on this disk shows its own icon (a document's app, an
        // image's preview); a host's file the icon of its type.
        if let url = node.localFileURL, node.isLocal || node.state != .hostOnly {
            let image = NSWorkspace.shared.icon(forFile: url.path)
            image.size = NSSize(width: 16, height: 16)
            return image
        }
        let key = node.entry.isDirectoryLike ? "/" : (node.entry.name as NSString).pathExtension.lowercased()
        if let cached = iconCache[key] { return cached }
        let type: UTType = node.entry.isDirectoryLike ? .folder : (UTType(filenameExtension: key) ?? .data)
        let image = NSWorkspace.shared.icon(for: type)
        image.size = NSSize(width: 16, height: 16)
        iconCache[key] = image
        return image
    }

    fileprivate static func badge(for state: FileMirror.State?) -> (symbol: String, tip: String)? {
        switch state {
        case .hostOnly?: ("icloud", "On the host only. Double-click to download and open.")
        case .downloaded?: ("checkmark.circle", "Downloaded; the copy here matches the host.")
        case .changedOnHost?: ("arrow.down.circle", "Changed on the host since it was downloaded. Double-click to download it again.")
        case .changedHere?: ("pencil.circle", "Edited on this Mac since it was downloaded.")
        case nil: nil
        }
    }
}

// MARK: - The node

/// One row: an entry and where it is. A class, because the outline view keys
/// expansion and reloads on the item's identity.
final class FileNode {
    let entry: FileEntry
    /// The full path on the window's machine.
    let path: String
    let isLocal: Bool
    var children: [FileNode]?
    var loading = false
    /// A host's file: what the mirror says. nil for folders and local rows.
    var state: FileMirror.State?
    /// A host's file: where its copy is or would be.
    var mirrorURL: URL?

    init(entry: FileEntry, path: String, isLocal: Bool) {
        self.entry = entry
        self.path = path
        self.isLocal = isLocal
    }

    /// The file on this disk the row stands for, if there is one — what a
    /// drag out of the list carries and Show in Finder reveals.
    var localFileURL: URL? {
        if isLocal { return URL(fileURLWithPath: path) }
        guard let state, state != .hostOnly else { return nil }
        return mirrorURL
    }

    struct Sort {
        enum Key { case name, size, modified }
        let key: Key
        let ascending: Bool
    }

    /// Folders first, as Finder does with "Keep folders on top", then the
    /// chosen column; names compare the way Finder sorts them.
    static func sorted(_ nodes: [FileNode], by sort: Sort) -> [FileNode] {
        nodes.sorted { a, b in
            if a.entry.isDirectoryLike != b.entry.isDirectoryLike { return a.entry.isDirectoryLike }
            let byName = a.entry.name.localizedStandardCompare(b.entry.name)
            let order: ComparisonResult = switch sort.key {
            case .name: byName
            case .size:
                a.entry.size == b.entry.size ? byName
                    : ((a.entry.size ?? 0) < (b.entry.size ?? 0) ? .orderedAscending : .orderedDescending)
            case .modified:
                a.entry.modified == b.entry.modified ? byName
                    : ((a.entry.modified ?? 0) < (b.entry.modified ?? 0) ? .orderedAscending : .orderedDescending)
            }
            if order == .orderedSame { return false }
            return (order == .orderedAscending) == sort.ascending
        }
    }
}

// MARK: - Data source and delegate

extension FilesToolView: NSOutlineViewDataSource, NSOutlineViewDelegate {
    func outlineView(_ outlineView: NSOutlineView, numberOfChildrenOfItem item: Any?) -> Int {
        guard let node = item as? FileNode else { return roots.count }
        return node.children?.count ?? 0
    }

    func outlineView(_ outlineView: NSOutlineView, child index: Int, ofItem item: Any?) -> Any {
        guard let node = item as? FileNode else { return roots[index] }
        return node.children![index]
    }

    func outlineView(_ outlineView: NSOutlineView, isItemExpandable item: Any) -> Bool {
        (item as? FileNode)?.entry.isDirectoryLike ?? false
    }

    func outlineView(_ outlineView: NSOutlineView, shouldExpandItem item: Any) -> Bool {
        guard let node = item as? FileNode else { return false }
        if node.children == nil {
            // Read first, then open: an expansion with nothing to show yet
            // would draw an empty disclosure.
            loadChildren(of: node) { [weak self] in self?.outline.expandItem(node) }
            return false
        }
        return true
    }

    func outlineViewItemDidExpand(_ notification: Notification) {
        if let node = notification.userInfo?["NSObject"] as? FileNode { expandedPaths.insert(node.path) }
    }

    func outlineViewItemDidCollapse(_ notification: Notification) {
        guard let node = notification.userInfo?["NSObject"] as? FileNode else { return }
        expandedPaths = expandedPaths.filter { $0 != node.path && !$0.hasPrefix(node.path + "/") }
    }

    func outlineView(_ outlineView: NSOutlineView, sortDescriptorsDidChange oldDescriptors: [NSSortDescriptor]) {
        let sort = currentSort
        func resort(_ nodes: [FileNode]) -> [FileNode] {
            FileNode.sorted(nodes, by: sort).map { node in
                node.children = node.children.map(resort)
                return node
            }
        }
        roots = resort(roots)
        outline.reloadData()
        restoreExpansion(in: roots)
    }

    func outlineView(_ outlineView: NSOutlineView, viewFor tableColumn: NSTableColumn?, item: Any) -> NSView? {
        guard let node = item as? FileNode, let column = tableColumn?.identifier else { return nil }
        let theme = ChromeTheme.current
        switch column {
        case FilesToolView.Column.name:
            let cell = outlineView.makeView(withIdentifier: column, owner: nil) as? FileNameCell ?? FileNameCell()
            cell.identifier = column
            cell.icon.image = icon(for: node)
            cell.label.stringValue = node.entry.name
            cell.label.textColor = node.entry.isHidden || node.entry.kind == .brokenLink ? theme.faintText : theme.text
            if let badge = FilesToolView.badge(for: node.state) {
                cell.badge.image = NSImage(systemSymbolName: badge.symbol, accessibilityDescription: badge.tip)
                cell.badge.contentTintColor = node.state == .hostOnly ? theme.faintText : theme.accent
                cell.badge.isHidden = false
                cell.toolTip = node.path + "\n" + badge.tip
            } else {
                cell.badge.isHidden = true
                cell.toolTip = node.entry.kind == .brokenLink ? node.path + "\nA link to nothing." : node.path
            }
            return cell
        default:
            let cell = outlineView.makeView(withIdentifier: column, owner: nil) as? FileTextCell ?? FileTextCell()
            cell.identifier = column
            if column == FilesToolView.Column.size {
                cell.label.alignment = .right
                cell.label.stringValue = node.entry.isDirectoryLike ? "--"
                    : node.entry.size.map { ByteCountFormatter.string(fromByteCount: Int64($0), countStyle: .file) } ?? ""
            } else {
                cell.label.alignment = .left
                cell.label.stringValue = node.entry.modified.map {
                    Self.dateFormatter.string(from: Date(timeIntervalSince1970: TimeInterval($0)))
                } ?? ""
            }
            cell.label.textColor = theme.faintText
            return cell
        }
    }

    // MARK: Drag out

    /// A file that is on this disk drags out like one from Finder: this
    /// Mac's own files, and a host's files once downloaded.
    func outlineView(_ outlineView: NSOutlineView, pasteboardWriterForItem item: Any) -> NSPasteboardWriting? {
        guard let url = (item as? FileNode)?.localFileURL else { return nil }
        return url as NSURL
    }

    // MARK: Drop in

    private var canUpload: Bool {
        guard let host, !host.isLocal, browsePath != nil, listedOnce else { return false }
        return true
    }

    func outlineView(_ outlineView: NSOutlineView, validateDrop info: NSDraggingInfo,
                     proposedItem item: Any?, proposedChildIndex index: Int) -> NSDragOperation {
        // A row dragged from this list and dropped back on it would upload
        // a host's file over itself.
        guard canUpload, (info.draggingSource as? NSOutlineView) !== outline,
              info.draggingPasteboard.canReadObject(forClasses: [NSURL.self],
                                                    options: [.urlReadingFileURLsOnly: true])
        else { return [] }
        // Into the folder shown, wherever on the list it lands.
        outlineView.setDropItem(nil, dropChildIndex: NSOutlineViewDropOnItemIndex)
        return .copy
    }

    func outlineView(_ outlineView: NSOutlineView, acceptDrop info: NSDraggingInfo,
                     item: Any?, childIndex index: Int) -> Bool {
        guard canUpload, let urls = info.draggingPasteboard.readObjects(
            forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]
        ) as? [URL], !urls.isEmpty else { return false }
        // After the drop has finished animating, so the alert a clash asks
        // is not raised inside the drag session.
        DispatchQueue.main.async { [weak self] in self?.upload(urls) }
        return true
    }
}

// MARK: - The menu

extension FilesToolView: NSMenuDelegate {
    func menuNeedsUpdate(_ menu: NSMenu) {
        menu.removeAllItems()
        let row = outline.clickedRow
        var nodes: [FileNode] = []
        if row >= 0, let clicked = outline.item(atRow: row) as? FileNode {
            // A right-click on a selected row acts on the whole selection, as
            // in Finder; on any other row, on that row alone.
            nodes = outline.selectedRowIndexes.contains(row)
                ? outline.selectedRowIndexes.compactMap { outline.item(atRow: $0) as? FileNode }
                : [clicked]
        }
        func add(_ title: String, _ action: @escaping () -> Void) {
            let item = NSMenuItem(title: title, action: #selector(MenuAction.fire), keyEquivalent: "")
            let box = MenuAction(action)
            item.target = box
            item.representedObject = box
            menu.addItem(item)
        }
        let remote = host.map { !$0.isLocal } ?? false

        if nodes.count == 1, let node = nodes.first {
            if node.entry.isDirectoryLike {
                add("Open") { [weak self] in self?.go(to: node.path) }
                if FilesPin.isPinnable(node.path), setPin != nil {
                    add("Pin Window to This Folder") { [weak self] in self?.pin(node.path) }
                }
            } else if node.entry.isFileLike {
                add(remote && (node.state == .hostOnly || node.state == .changedOnHost) ? "Download and Open" : "Open") {
                    [weak self] in self?.open(node)
                }
                if remote {
                    switch node.state {
                    case .hostOnly?: add("Download") { [weak self] in self?.download([node], thenOpen: false) }
                    case .changedOnHost?, .changedHere?, .downloaded?:
                        add("Download Again") { [weak self] in self?.downloadAgain(node) }
                    case nil: break
                    }
                    if node.state == .changedHere {
                        add("Upload This Version to \(host?.name ?? "the Host")…") { [weak self] in self?.uploadEditedCopy(node) }
                    }
                }
            }
            if let url = node.localFileURL {
                add("Show in Finder") { NSWorkspace.shared.activateFileViewerSelecting([url]) }
            }
            menu.addItem(.separator())
            add(remote ? "Copy Path on \(host?.name ?? "Host")" : "Copy Path") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(node.path, forType: .string)
            }
            menu.addItem(.separator())
        } else if nodes.count > 1 {
            if remote {
                let fetchable = nodes.filter { $0.entry.isFileLike && $0.state != .downloaded && $0.state != .changedHere }
                if !fetchable.isEmpty {
                    add("Download \(fetchable.count) Files") { [weak self] in self?.download(fetchable, thenOpen: false) }
                }
            }
            let urls = nodes.compactMap(\.localFileURL)
            if !urls.isEmpty { add("Show in Finder") { NSWorkspace.shared.activateFileViewerSelecting(urls) } }
            add("Copy Paths") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(nodes.map(\.path).joined(separator: "\n"), forType: .string)
            }
            menu.addItem(.separator())
        }

        if remote, canUpload {
            add("Upload Files Here…") { [weak self] in self?.chooseFilesToUpload() }
        }
        if let folder, let shown = browsePath, setPin != nil {
            if folder.pinned && shown == folder.path {
                add("Unpin This Window") { [weak self] in self?.pin(nil) }
            } else {
                add("Pin Window to the Folder Shown") { [weak self] in self?.pin(shown) }
            }
        }
        if AppSettings.filesDownloadFolder != nil, remote {
            add("Show Download Folder") {
                if let root = AppSettings.filesDownloadFolder { NSWorkspace.shared.activateFileViewerSelecting([root]) }
            }
        }
        let hidden = NSMenuItem(title: "Show Hidden Files", action: #selector(toggleHidden), keyEquivalent: "")
        hidden.target = self
        hidden.state = AppSettings.filesShowHidden ? .on : .off
        menu.addItem(hidden)
        add("Refresh") { [weak self] in self?.refreshClicked() }
    }

    @objc private func toggleHidden() {
        AppSettings.filesShowHidden.toggle()
        AppSettings.notifyChanged()
        needsReload = true
        reloadIfNeeded()
    }

    private func chooseFilesToUpload() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = true
        panel.prompt = "Upload"
        panel.message = "Upload into \(browsePath ?? "this folder") on \(host?.name ?? "the host")."
        guard panel.runModal() == .OK else { return }
        upload(panel.urls)
    }
}

/// A closure as a menu item's target. Held by the item's
/// `representedObject`, since a target is weak.
private final class MenuAction: NSObject {
    let action: () -> Void
    init(_ action: @escaping () -> Void) { self.action = action }
    @objc func fire() { action() }
}

// MARK: - Views the list is made of

/// The list itself, answering the questions every gesture-owning view in
/// this window must (AGENTS.md: `isMovableByWindowBackground`), with Return
/// to open and ⌘↑ to go up, as in Finder.
final class FilesOutlineView: NSOutlineView {
    var onOpen: (() -> Void)?
    var onUp: (() -> Void)?

    override var mouseDownCanMoveWindow: Bool { false }

    override func keyDown(with event: NSEvent) {
        let mods = event.modifierFlags.intersection([.command, .shift, .option, .control])
        switch (event.keyCode, mods) {
        case (36, []), (76, []), (125, [.command]): onOpen?()   // Return, Enter, ⌘↓
        case (126, [.command]): onUp?()                          // ⌘↑
        default: super.keyDown(with: event)
        }
    }
}

/// A label and an image that say no to moving the window, so a press on a
/// row's text reaches the list rather than dragging the window.
private final class RowLabel: NSTextField {
    override var mouseDownCanMoveWindow: Bool { false }
}

private final class RowImage: NSImageView {
    override var mouseDownCanMoveWindow: Bool { false }
}

private final class FileNameCell: NSTableCellView {
    let icon = RowImage()
    let label = RowLabel(labelWithString: "")
    let badge = RowImage()

    override var mouseDownCanMoveWindow: Bool { false }

    init() {
        super.init(frame: .zero)
        label.font = .systemFont(ofSize: 12)
        label.lineBreakMode = .byTruncatingMiddle
        label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        badge.symbolConfiguration = .init(pointSize: 10, weight: .regular)
        for view in [icon, label, badge] as [NSView] {
            view.translatesAutoresizingMaskIntoConstraints = false
            addSubview(view)
        }
        imageView = icon
        textField = label
        NSLayoutConstraint.activate([
            icon.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 2),
            icon.centerYAnchor.constraint(equalTo: centerYAnchor),
            icon.widthAnchor.constraint(equalToConstant: 16),
            icon.heightAnchor.constraint(equalToConstant: 16),
            label.leadingAnchor.constraint(equalTo: icon.trailingAnchor, constant: 5),
            label.centerYAnchor.constraint(equalTo: centerYAnchor),
            badge.leadingAnchor.constraint(greaterThanOrEqualTo: label.trailingAnchor, constant: 4),
            badge.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -2),
            badge.centerYAnchor.constraint(equalTo: centerYAnchor),
            badge.widthAnchor.constraint(equalToConstant: 14),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not from a nib") }
}

private final class FileTextCell: NSTableCellView {
    let label = RowLabel(labelWithString: "")

    override var mouseDownCanMoveWindow: Bool { false }

    init() {
        super.init(frame: .zero)
        label.font = .monospacedDigitSystemFont(ofSize: 11, weight: .regular)
        label.lineBreakMode = .byTruncatingTail
        label.translatesAutoresizingMaskIntoConstraints = false
        addSubview(label)
        textField = label
        NSLayoutConstraint.activate([
            label.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 2),
            label.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -2),
            label.centerYAnchor.constraint(equalTo: centerYAnchor),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not from a nib") }
}
