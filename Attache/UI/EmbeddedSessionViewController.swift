//
//  EmbeddedSessionViewController.swift
//  Attache
//

import Cocoa
import GhosttyTerminal

/// One session's content half, drawn by tmux instead of by this app.
///
/// The alternative to `SessionViewController`, and the whole difference is who
/// paints: that one parses `%output` and places a surface per pane; this one
/// runs a plain `tmux attach` on a pty ghostty owns and gives tmux a single
/// surface to draw the entire picture into — splitters, every pane, the cursor.
/// Route B of `docs/embed-tmux-evaluation.html`, chosen because two things the
/// owner asked for (copy mode and `display-popup`) were measured to put nothing
/// at all on the control-mode stream, so route A cannot render them at any
/// price.
///
/// Everything outside this view is unchanged: the rail still lists sessions and
/// windows from the control-mode connection, a row click is still a tmux
/// command, and the title band above still says which window is active. That is
/// the point — the app is meant to look identical and differ only in its
/// middle.
@MainActor
final class EmbeddedSessionViewController: NSViewController {
    let model: SessionModel
    var connection: TmuxSessionConnection { model.connection }

    private let titleBand = TitleBandView(frame: .zero)
    /// `TmuxTerminalView`, not a second class of its own.
    ///
    /// It was one at first, carrying copies of the two AppKit overrides the
    /// pane surfaces had already paid for — and the copy silently lacked the
    /// third thing that view does: the right-click handling. Reported as "the
    /// pane menu is gone". Two views that must behave identically are one view.
    private let terminalView: TmuxTerminalView

    private let terminalController: TerminalController
    private var delegateBox: DelegateBox?

    /// Whether the status row is pushed out of sight.
    ///
    /// Off, by the owner's decision, and the reason is that hiding it hid more
    /// than a duplicate rail. tmux's status line is also where tmux *talks*:
    /// `rename-window` draws its input there, `kill-window` asks its `y/n`
    /// there, and every tmux message and the copy-mode indicator land there
    /// too. With the row off screen those prompts were invisible, so the key
    /// bindings that raise them looked dead — you pressed the binding, nothing
    /// appeared, and the keystrokes went into a prompt you could not see.
    ///
    /// The hiding machinery below is kept rather than deleted: the duplication
    /// it was solving is real, and the plan is to answer it by reworking this
    /// app's own tab bar. When that lands, flipping this back is one line.
    private static let hidesStatusRow = false

    /// The band's height, and the reason it exists at all: without it the
    /// window's rounded top corners would clip terminal text, and there would
    /// be nothing on this side of the window to drag it by.
    static let titleBandHeight: CGFloat = 28

    /// How many rows tmux's status line occupies for this session.
    ///
    /// There is no per-client way to turn it off — `status` is a *session*
    /// option, so switching it off here would also strip it from the user's own
    /// `tmux attach` in a terminal (checked, man tmux 3.6a). That is why the
    /// row was never suppressed, only placed outside the clip: the terminal
    /// view is this many cells taller than the container it sits in, and the
    /// window's backing store masks the overhang.
    ///
    /// Read from tmux rather than assumed to be 1, because `status` can be
    /// `off`, `on`, or a count up to 5. Defaulted to 1 and fetched off the
    /// main thread so a slow or wedged ssh mux socket never blocks UI creation.
    private var statusRows: Int = 1

    /// Whether those rows sit above the window instead of below it, which
    /// shifts every pane down the screen by that many rows. `cell(at:)` needs
    /// it to turn a click into a cell, and the pane cards to know what the top
    /// row of cards sits against.
    private var statusAtTop: Bool = false

    /// The machine this session lives on: its transport built the attach
    /// command above, and its helper is what a ⌘-click's existence checks go
    /// through — the local disk must be unreachable for a remote pane's
    /// paths, because a path that exists on both machines is the wrong file
    /// with the right name.
    private let host: HostContext

    /// Set from the surface's own resize callback, which is the only place a
    /// cell height can be had — it is font-derived, so it does not move unless
    /// the font does, and the overhang constraint below can safely depend on
    /// it.
    private var cellHeight: CGFloat = 0

    /// The other half of the same measurement, kept only so a click's position
    /// can be turned into the pane it landed in — see `paneID(at:)`.
    private var cellWidth: CGFloat = 0
    private var overhang: NSLayoutConstraint?

    /// Under the terminal, and only populated while `AppSettings.paneCards`
    /// is on. See `PaneCardsView`.
    private let paneCards = PaneCardsView(frame: .zero)

    /// The active window's agent as a chat, over the terminal: the default
    /// face of any window with an agent in it. The terminal under it keeps
    /// running, so switching is instant and shows what the chat did.
    private let chatView = ChatPaneView(frame: .zero)
    /// The windows the person switched back to the terminal. Authored here
    /// and nowhere else, like the hidden-window set: tmux has no opinion
    /// about how this app shows a window. In memory only — a window id does
    /// not outlive its server, and the default is the chat.
    private var terminalWindows = Set<String>()
    /// The conversations opened in this session, by pane, the most recent
    /// last: going back to one is instant, as on the phone, and the oldest
    /// stops following when there are more than eight.
    private var chatModels: [(pane: String, model: AgentChatModel)] = []
    /// The pane each window's chat is about, kept once chosen. Chosen afresh
    /// every refresh, a second agent in the window that started waiting took
    /// the chat over mid-sentence and got the draft; and an agent that
    /// exited switched the half to the terminal with the keyboard in it, so
    /// the next words typed ran in a shell (both found by review,
    /// 2026-11-06). Dropped only when the pane leaves the window.
    private var chatPaneByWindow: [String: String] = [:]
    private var agentsToken: HostAgentsToken?
    private var terminalTop: NSLayoutConstraint?
    private var terminalLeading: NSLayoutConstraint?
    /// What `overhang` holds for the status row alone, before the cards take
    /// their bottom margin off it.
    private var statusOverhang: CGFloat = 0
    private var terminalTrailing: NSLayoutConstraint?

    /// How far the terminal is pulled in from the sides while cards are on:
    /// the outermost cards' reach past their text, then the gap to the
    /// window's edge. Both live in `PaneCardsView`, which draws in them.
    private static let cardSideInset: CGFloat = PaneCardsView.horizontalReach + PaneCardsView.outerGap

    /// The same at the top and bottom, where the reach is the divider
    /// padding and so depends on the cell height.
    private var cardVerticalInset: CGFloat {
        PaneCardsView.verticalPadding(cellHeight: cellHeight) + PaneCardsView.outerGap
    }

    /// A status line actually drawn above the grid. `statusAtTop` alone is the
    /// option, and `status-position top` with `status off` draws nothing there.
    private var statusLineAbove: Bool { statusAtTop && statusRows > 0 }

    /// The title band's height while cards are on: none. A band of empty
    /// chrome above a field of cards read as a strip belonging to nothing, so
    /// with cards the top gets the same margin as the other three sides. The
    /// window's name is the rail's selected row already, and dragging falls to
    /// the rail and the margins around the cards (mock-up round, 2026-10-24).
    private var titleBandHeight: NSLayoutConstraint?

    /// The windows already asked to draw blank dividers this run, so a model
    /// change does not ask again. Only a cache of requests sent: which windows
    /// actually carry blank dividers is recorded in tmux, by
    /// `TmuxSessionConnection.blankBordersMarker`, and that is what turning
    /// cards off reads.
    private var blankBorderRequests = Set<String>()
    /// Whether the hand-back has run since cards were last off. Runs once on
    /// launch with cards off too, which is what cleans up after a run that
    /// quit with them on.
    private var restoredBlankBorders = false


    init(model: SessionModel, host: HostContext) {
        self.model = model
        self.host = host
        let transport = host.transport
        let connection = model.connection

        let base = TerminalConfiguration(startingFrom: .default) { builder in
            builder.withBackgroundOpacity(0)
            builder.withCustom("window-padding-x", "0")
            builder.withCustom("window-padding-y", "0")
            builder.withCustom("window-padding-balance", "false")
            // libghostty calls the child `xterm-ghostty` and points its
            // `TERMINFO` at whatever `GHOSTTY_RESOURCES_DIR` names — this
            // app's own bundle, since `adoptOwnResourcesAtLaunch` took that
            // variable over. Normally nothing is pinned here. When the entry
            // cannot be found, or the takeover did not take, the attach below
            // would die with `missing or unsuitable terminal` and leave an
            // empty rectangle while the rail carried on from its own
            // connection — so a name every machine can resolve is pinned
            // instead. See `GhosttyTerminfo` for the measurements.
            if let term = GhosttyTerminfo.termForSurface() {
                builder.withCustom("term", term)
            }
            // The transport renders this line, and the quoting in it is not
            // decoration: ghostty hands the value to `/bin/sh -c`, a remote
            // attach adds ssh's own join-and-reparse on top, and a session id
            // *is* `$N` — each unquoted layer is a shell that expands it to
            // nothing, so the attach silently targets whatever is current.
            // `TransportCheck` executes this rendering through both shells
            // and compares the argv that comes out the far end.
            builder.withCustom(
                "command",
                transport.attachShellCommand(sessionID: connection.sessionID)
            )
            // An attach that fails prints one line and exits; without this the
            // surface tears down before anyone can read it.
            builder.withCustom("wait-after-command", "true")
        }
        terminalController = TerminalController(
            configSource: .generated(base.rendered),
            theme: AppSettings.terminalTheme(),
            terminalConfiguration: AppSettings.terminalConfiguration()
        )
        terminalView = TmuxTerminalView(frame: NSRect(x: 0, y: 0, width: 900, height: 600))
        super.init(nibName: nil, bundle: nil)
        refreshStatusOptions()
    }

    /// Query `status` and `status-position` off the main thread so a remote
    /// host whose SSH ControlMaster socket is slow or wedged after sleep can
    /// never freeze the main thread during controller construction.
    private func refreshStatusOptions() {
        let transport = host.transport
        let sessionID = model.connection.sessionID
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            let rows = TmuxStatusOption.lines(transport: transport, sessionID: sessionID)
            let atTop = TmuxStatusOption.isAtTop(transport: transport, sessionID: sessionID)
            DispatchQueue.main.async {
                guard let self else { return }
                guard self.statusRows != rows || self.statusAtTop != atTop else { return }
                self.statusRows = rows
                self.statusAtTop = atTop
                if self.cellHeight > 0 {
                    let hidden = Self.hidesStatusRow ? rows : 0
                    self.statusOverhang = self.cellHeight * CGFloat(hidden)
                }
                if self.isViewLoaded {
                    self.refreshPaneCards()
                }
            }
        }
    }

    @available(*, unavailable)
    required init?(coder _: NSCoder) { fatalError("not supported") }

    override func loadView() {
        // `ContentHalfView` rather than a plain `NSView`: it is the view that
        // answers `mouseDownCanMoveWindow` for this half, and the answer being
        // unwritten is what made every splitter in this app undraggable for a
        // while — the fixed defect recorded in TODO.md, section 0.1.
        let root = ContentHalfView(frame: NSRect(x: 0, y: 0, width: 1100, height: 720))
        root.wantsLayer = true

        for subview in [terminalView, titleBand] {
            subview.translatesAutoresizingMaskIntoConstraints = false
        }
        // The title band goes in last of the two siblings that draw, because on
        // macOS 26 a drawing view gets a backing layer 66pt taller than itself
        // and whichever sibling was added last wins the overlap. See AGENTS.md.
        // The cards go in first: they are the one sibling that must lose every
        // overlap, since the terminal's transparent cells are what they show
        // through. Sized by autoresizing rather than constraints because they
        // cover the whole half, title band included — a top-row card reaches
        // up into the band.
        paneCards.frame = root.bounds
        paneCards.autoresizingMask = [.width, .height]
        root.addSubview(paneCards)
        root.addSubview(terminalView)
        // Over the terminal and under the band, for the same overdraw reason.
        chatView.translatesAutoresizingMaskIntoConstraints = false
        chatView.isHidden = true
        chatView.onShowTerminal = { [weak self] in self?.toggleChat() }
        chatView.onOpenLink = { [weak self] raw in self?.openChatLink(raw) }
        root.addSubview(chatView)
        root.addSubview(titleBand)

        // When the status row IS hidden (see `hidesStatusRow`, currently off) it
        // is pushed past the **bottom of the window**, and that choice was
        // measured rather than picked.
        //
        // The obvious construction is an intermediate view with
        // `masksToBounds`, with the terminal hanging out of it. Built that way
        // first, and tmux's status line stayed on screen: a layer mask does not
        // contain what libghostty draws, which is of a piece with the overhang
        // trap in AGENTS.md — a view in this app can and does paint outside its
        // superview. The window's backing store is the one boundary nothing gets
        // past, so the overhang goes there.
        //
        // Zero to start with: `cellHeight` is only knowable from the surface's
        // first resize, and a guess here would be one frame with a stripe of
        // tmux status line in it. Positive lowers the bottom edge — verified
        // against the inspector's frames after a negative constant moved it the
        // other way and shortened the view instead.
        let overhang = terminalView.bottomAnchor.constraint(equalTo: root.bottomAnchor)
        self.overhang = overhang
        let bandHeight = titleBand.heightAnchor.constraint(equalToConstant: Self.titleBandHeight)
        titleBandHeight = bandHeight
        let top = terminalView.topAnchor.constraint(equalTo: titleBand.bottomAnchor)
        terminalTop = top
        let leading = terminalView.leadingAnchor.constraint(equalTo: root.leadingAnchor)
        let trailing = terminalView.trailingAnchor.constraint(equalTo: root.trailingAnchor)
        terminalLeading = leading
        terminalTrailing = trailing

        NSLayoutConstraint.activate([
            titleBand.topAnchor.constraint(equalTo: root.topAnchor),
            titleBand.leadingAnchor.constraint(equalTo: root.leadingAnchor),
            titleBand.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            bandHeight,

            top,
            leading,
            trailing,
            overhang,

            chatView.topAnchor.constraint(equalTo: titleBand.bottomAnchor),
            chatView.leadingAnchor.constraint(equalTo: root.leadingAnchor),
            chatView.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            chatView.bottomAnchor.constraint(equalTo: root.bottomAnchor),
        ])

        let box = DelegateBox(owner: self)
        delegateBox = box
        terminalView.delegate = box
        terminalView.controller = terminalController
        terminalView.configuration = TerminalSurfaceOptions(backend: .exec)
        terminalView.setAccessibilityElement(true)
        terminalView.setAccessibilityLabel("tmux session \(connection.sessionID), drawn by tmux")
        terminalView.onContextMenu = { [weak self] point in
            guard let self else { return nil }
            return model.activePaneContextMenu(
                copySelection: { [weak self] in self?.copySelection() },
                openWorkingDirectory: { [weak self] in self?.openWorkingDirectory(at: point) },
                copyWorkingDirectory: { [weak self] in self?.copyWorkingDirectory(at: point) }
            )
        }
        // Dropping a file was refused outright until this was wired: the view
        // registers for the drag types and then asks its owner what to do with
        // what it caught, and this half was not answering. Reported as
        // "dragging an image in still does not work" — ⌘V of the same image
        // worked, because that has libghostty's own paste to fall through to
        // and a drop has nothing at all.
        terminalView.onDropText = { [weak self] text in
            guard let self, let paneID = model.activePaneID else { return false }
            return connection.paste(text: text, into: paneID)
        }
        // Read on every event rather than captured, so changing the gesture in
        // the settings file takes effect without rebuilding the surface.
        terminalView.linkGesture = {
            AppSettings.linkClickEnabled ? AppSettings.linkModifier : nil
        }

        view = root
        // The same channel the pane controller uses. tmux still announces
        // structural changes on the control-mode connection whether or not this
        // app is the one painting, and the title band is this app's own — so a
        // window switched from another terminal has to reach it here.
        connection.addModelObserver { [weak self] in self?.syncWithModel() }
        agentsToken = HostAgents.shared(for: host.transport).observe { [weak self] in self?.refreshChat() }
    }

    /// Give up the surface and let the `tmux attach` child exit.
    ///
    /// Not optional politeness: an attached client keeps a claim on the
    /// session's size, so an embedded client left running after the user
    /// switches back to route A would go on arguing with the pane grid over how
    /// many columns the session has — the fight documented at
    /// `reclaimWindowSizeIfTaken`, with nothing on screen to explain it.
    func detach() {
        terminalView.setSurfaceVisible(false)
        terminalView.removeFromSuperview()
        if parent != nil { removeFromParent() }
        for entry in chatModels { entry.model.stop() }
        chatModels = []
        agentsToken = nil
    }

    // Seen is what the person had in front of them: a session switched away
    // from stops marking its agent's finished turns as seen.
    override func viewDidAppear() {
        super.viewDidAppear()
        refreshChat()
    }

    override func viewDidDisappear() {
        super.viewDidDisappear()
        chatView.setOnScreen(false)
    }

    /// The rail and the title band are this app's; the picture is tmux's. So
    /// the only thing to sync here is the band — everything the old controller
    /// did with layouts, pane sets and snapshots is tmux's business now.
    func syncWithModel() {
        titleBand.show(name: connection.windows.first { $0.isActive }?.name)
        refreshPaneCards()
        refreshChat()
    }

    // MARK: - Chat

    /// The pane the active window's chat is about: the one it already
    /// showed while that pane is still in the window, otherwise the agent
    /// attache-cli ranks first there.
    private var activeChatPane: String? {
        guard let window = connection.activeWindowID else { return nil }
        let panes = connection.windows.first { $0.id == window }?.paneIDs ?? []
        if let kept = chatPaneByWindow[window], panes.contains(kept) { return kept }
        return HostAgents.shared(for: host.transport).agent(inWindow: window)?.pane
    }

    /// Whether the content half shows the chat: a window with an agent does,
    /// unless the person asked for its terminal.
    var showsChat: Bool {
        guard let window = connection.activeWindowID, activeChatPane != nil else { return false }
        return !terminalWindows.contains(window)
    }

    /// Whether there is a chat to switch to at all.
    var canShowChat: Bool { activeChatPane != nil }

    /// Between the chat and the terminal, for the active window only.
    func toggleChat() {
        guard let window = connection.activeWindowID else { return }
        if terminalWindows.contains(window) {
            terminalWindows.remove(window)
        } else if activeChatPane != nil {
            terminalWindows.insert(window)
        }
        refreshChat()
        takeKeyboard(evenFromText: true)
    }

    private func refreshChat() {
        guard isViewLoaded else { return }
        let chat = showsChat
        let wasChat = !chatView.isHidden
        chatView.isHidden = !chat
        terminalView.isHidden = chat
        refreshPaneCards()
        guard chat, let window = connection.activeWindowID, let pane = activeChatPane else {
            chatView.setOnScreen(false)
            if wasChat { takeKeyboard(evenFromText: true) }
            return
        }
        chatPaneByWindow[window] = pane
        let known = HostAgents.shared(for: host.transport).agents.first { $0.pane == pane }
        let model = chatModel(pane: pane, known: known)
        if chatView.model !== model {
            chatView.show(model, placeholder: "")
        }
        chatView.setOnScreen(view.window != nil)
        if !wasChat { takeKeyboard(evenFromText: true) }
    }

    private func chatModel(pane: String, known: AgentRow?) -> AgentChatModel {
        if let i = chatModels.firstIndex(where: { $0.pane == pane }) {
            let entry = chatModels.remove(at: i)
            chatModels.append(entry)
            return entry.model
        }
        let model = AgentChatModel(link: HostAgents.shared(for: host.transport).link, pane: pane, known: known)
        // The Files tool's folder for the window this pane is in, read at the
        // moment of the drop — a `cd` or a new pin since the page opened is
        // where the file goes.
        let transport = host.transport
        model.dropDestination = { [weak self] in
            guard AppSettings.chatDropsIntoFilesFolder,
                  let folder = self?.connection.filesFolder(ofPane: pane)?.path
            else { return nil }
            return ChatDropDestination(folder: folder) { file, done in
                DispatchQueue.global(qos: .userInitiated).async {
                    let result = FileTransfer.saveDropped(file: file, into: folder, transport: transport)
                    DispatchQueue.main.async {
                        switch result {
                        case .success(let path): done(path, nil)
                        case .failure(let failure): done(nil, failure.message)
                        }
                    }
                }
            }
        }
        model.start()
        chatModels.append((pane, model))
        while chatModels.count > 8 { chatModels.removeFirst().model.stop() }
        return model
    }

    override func viewDidLayout() {
        super.viewDidLayout()
        refreshPaneCards()
    }

    /// Put the cards where tmux's visible layout says the panes are.
    ///
    /// Run on every model change, every grid resize and every layout pass —
    /// cheap, because `PaneCardsView.show` does nothing when the rectangles
    /// have not moved. The visible layout rather than the saved one, so a
    /// zoomed pane gets one card the size of the window.
    private func refreshPaneCards() {
        let on = AppSettings.paneCards
        let inset = on ? Self.cardSideInset : 0
        if terminalLeading?.constant != inset {
            terminalLeading?.constant = inset
            terminalTrailing?.constant = -inset
        }
        let bandHeight = on ? 0 : Self.titleBandHeight
        if titleBandHeight?.constant != bandHeight {
            titleBandHeight?.constant = bandHeight
        }
        // Hidden as well as flattened: AppKit does not clip a view to its
        // superview, so a zero-height band would still draw its label.
        titleBand.isHidden = on
        // A status line on top is what the window's top edge meets, not a
        // card, so it gets the plain side margin rather than the corners' room.
        let topInset = !on ? 0 : statusLineAbove ? PaneCardsView.outerGap : cardVerticalInset
        if terminalTop?.constant != topInset {
            terminalTop?.constant = topInset
        }
        // With no status line under the grid — `status off`, or the line on
        // top — the bottom row of cards would end on the window's own edge.
        // Lift the terminal by the same margin the sides get. A status line
        // below keeps the terminal where it was: the cards stop just short of
        // it, and the line itself separates them from the edge.
        let nothingBelow = statusRows == 0 || statusAtTop
        let bottom = statusOverhang
            - (on && nothingBelow && !Self.hidesStatusRow ? cardVerticalInset : 0)
        if overhang?.constant != bottom {
            overhang?.constant = bottom
        }
        syncBlankBorders(on)
        paneCards.isHidden = !on || showsChat
        guard on, cellWidth > 0, cellHeight > 0,
              let window = connection.windows.first(where: \.isActive),
              let layout = window.visibleLayout
        else {
            paneCards.show([])
            return
        }
        // The terminal's own rectangle, in the cards' flipped coordinates.
        // libghostty draws with no padding, so its top-left is the first cell.
        let terminal = paneCards.convert(terminalView.bounds, from: terminalView)
        let statusAbove = statusAtTop ? CGFloat(statusRows) * cellHeight : 0
        paneCards.show(PaneCardsView.cards(
            layout: layout,
            activePaneID: window.activePaneID,
            cell: CGSize(width: cellWidth, height: cellHeight),
            gridOrigin: CGPoint(x: terminal.minX, y: terminal.minY + statusAbove),
            rightEdge: terminal.maxX,
            bottomEdge: nothingBelow ? terminal.maxY : nil,
            // A status line below takes the client's last rows, and the client
            // has as many rows as whole cells fit in the view.
            paneAreaBottom: nothingBelow
                ? terminal.maxY
                : terminal.minY + (terminal.height / cellHeight).rounded(.down) * cellHeight
                    - CGFloat(statusRows) * cellHeight,
            statusAbove: statusLineAbove
        ))
    }

    private func syncBlankBorders(_ on: Bool) {
        if on {
            restoredBlankBorders = false
            for window in connection.windows where !blankBorderRequests.contains(window.id) {
                connection.blankPaneBorders(windowID: window.id)
                blankBorderRequests.insert(window.id)
            }
        } else if !restoredBlankBorders {
            restoredBlankBorders = true
            blankBorderRequests.removeAll()
            connection.restoreBlankedPaneBorders { !AppSettings.paneCards }
        }
    }

    /// Hand the keyboard to the terminal. **Only from `show`.**
    ///
    /// This used to be the last line of `syncWithModel`, which runs on every
    /// tmux notification — so anything that had the keyboard lost it the moment
    /// tmux said anything at all. Reported as "renaming a window ends by
    /// itself": double-clicking a row opens a field editor, the click's own
    /// `select-window` comes back as a notification a few milliseconds later,
    /// and the field editor was taken away mid-word. Nothing about a
    /// notification is a reason to move the keyboard; being shown is.
    func takeKeyboard() {
        guard let window = view.window else { return }
        // Never out of a text field, and this is the second half of the same
        // defect. Moving the call out of `syncWithModel` was not enough:
        // double-clicking a row belonging to another session *both* starts the
        // rename and switches session, and the switch calls this — so the field
        // editor opened and was taken away in the same gesture. The rail's
        // editor is a field editor, which is an `NSText`; nothing this app does
        // should ever pull the keyboard out of one.
        guard !(window.firstResponder is NSText) else { return }
        window.makeFirstResponder(showsChat ? chatView.keyView : terminalView)
    }

    /// The same, after this half itself switched between chat and terminal:
    /// then the text that has the keyboard is the chat's own composer, and
    /// leaving it there would type into a view that just went away.
    private func takeKeyboard(evenFromText: Bool) {
        guard let window = view.window else { return }
        // Only a keyboard that is this half's to begin with: the window
        // itself, the terminal or the chat. Anything else — the Git tool's
        // lazygit, the rail — keeps it (found by review, 2026-11-06).
        guard evenFromText, ownsKeyboard(window.firstResponder),
              !Self.isEditingText(window.firstResponder) || window.firstResponder === chatView.keyView
        else { return takeKeyboard() }
        window.makeFirstResponder(showsChat ? chatView.keyView : terminalView)
    }

    /// Whether the keyboard is somewhere this half answers for.
    private func ownsKeyboard(_ responder: NSResponder?) -> Bool {
        guard let responder, responder !== view.window else { return true }
        guard let view = responder as? NSView else { return false }
        return view.isDescendant(of: self.view)
    }

    /// Whether the keyboard is in something the person is typing into. A
    /// selectable reply in the chat also makes an NSTextView first responder
    /// when clicked — read-only, so neither typing nor ⌘V does anything
    /// there, which is how a paste "sometimes" went nowhere (logged
    /// 2026-11-06: first responder NSTextView, not the composer).
    private static func isEditingText(_ responder: NSResponder?) -> Bool {
        guard let text = responder as? NSTextView else { return false }
        return text.isEditable
    }

    /// ⌘V while the chat is up: into the composer, unless the keyboard is in
    /// another field the person is editing (the rail's rename).
    func pasteIntoChat() -> Bool {
        guard showsChat, let window = view.window, window.isKeyWindow else { return false }
        let responder = window.firstResponder
        guard ownsKeyboard(responder) else { return false }
        if Self.isEditingText(responder), responder !== chatView.keyView { return false }
        // A composer that cannot take text (Claude is asking something) takes
        // no paste either: nothing would be inserted, and a file would still
        // have been copied to the host for nothing.
        guard let composer = chatView.keyView as? NSTextView, composer.isEditable else { return false }
        window.makeFirstResponder(composer)
        composer.paste(nil)
        return true
    }

    /// The pane commands the menu bar drives, which have no pointer to take a
    /// pane from and use the one tmux says is active.
    ///
    /// They live here rather than on `SessionModel` for one reason: each has to
    /// answer "is the user actually looking at this" first. A window keeps
    /// naming a first responder while some other window has the keyboard, so
    /// without the `isKeyWindow` test, editing a text field in the settings
    /// window and pressing ⌘V would put the clipboard into a terminal pane.
    ///
    /// Each answers whether it found a pane, so `AppDelegate` can tell "there
    /// was nothing to do" from "done" and fall through to the responder chain.
    private var addressablePane: String? {
        guard view.window?.isKeyWindow == true else { return nil }
        // Not while the chat covers the terminal, and not out of a text
        // field: ⌘V there belongs to the field. Without this the chat's own
        // composer pasted into the agent's prompt hidden under it — and the
        // next message sent was appended to that (found by review,
        // 2026-11-06).
        guard !showsChat, !(view.window?.firstResponder is NSText) else { return nil }
        return model.activePaneID
    }

    func pasteIntoFocusedPane() -> Bool {
        guard let paneID = addressablePane else { return false }
        return model.pastePasteboard(into: paneID)
    }

    /// ⌘Z. Reported not working after tmux took over the drawing, and ⌘V
    /// reported working — which is the whole diagnosis in one pair. Both ask
    /// which pane has the keyboard; paste then falls through the responder
    /// chain to libghostty's own, which writes to the pty, so it survived.
    /// Undo has no such fallback, because a terminal has no undo of its own.
    /// See `SessionModel.sendUndo` for the byte and how it was measured.
    func sendUndo() -> Bool {
        guard let paneID = addressablePane else { return false }
        model.sendUndo(to: paneID)
        return true
    }

    func splitFocusedPane(_ direction: SessionModel.PaneSplit) -> Bool {
        guard let paneID = addressablePane else { return false }
        model.splitPane(paneID, direction)
        return true
    }

    func toggleZoomOnFocusedPane() -> Bool {
        guard let paneID = addressablePane else { return false }
        model.toggleZoom(paneID)
        return true
    }

    func confirmKillFocusedPane() -> Bool {
        guard let paneID = addressablePane else { return false }
        model.confirmKillPane(paneID)
        return true
    }

    func openWorkingDirectoryOfFocusedPane() -> Bool {
        guard addressablePane != nil else { return false }
        openWorkingDirectory(at: nil)
        return true
    }

    func copyWorkingDirectoryOfFocusedPane() -> Bool {
        guard addressablePane != nil else { return false }
        copyWorkingDirectory(at: nil)
        return true
    }

    /// Open the working directory of the pane under `point` (or of the active
    /// pane when `point` is nil or lands on a divider).
    func openWorkingDirectory(at point: NSPoint? = nil) {
        let cell = point.flatMap { self.cell(at: $0) }
        connection.workingDirectory(atCell: cell) { [weak self] path in
            guard let self else { return }
            guard let path else {
                self.connection.showStatusMessage("Attaché: pane did not report a working directory")
                return
            }
            guard self.host.transport.pathsAreLocal else {
                self.openRemoteLink(path, cell: nil)
                return
            }
            DispatchQueue.global(qos: .userInitiated).async { [weak self] in
                let target = TerminalLinkTarget.resolve(path, cwd: nil, existence: Self.existence)
                DispatchQueue.main.async { self?.perform(target, raw: path) }
            }
        }
    }

    /// Copy the working directory of the pane under `point` (or of the active
    /// pane when `point` is nil or lands on a divider) to the system pasteboard.
    func copyWorkingDirectory(at point: NSPoint? = nil) {
        let cell = point.flatMap { self.cell(at: $0) }
        connection.workingDirectory(atCell: cell) { [weak self] path in
            guard let self else { return }
            guard let path else {
                self.connection.showStatusMessage("Attaché: pane did not report a working directory")
                return
            }
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(path, forType: .string)
        }
    }

    /// Copy whatever is selected in the embedded terminal.
    ///
    /// libghostty's selection is internal to the surface, so this is the only
    /// side that can ask for it — which is why the pane menu takes it as a
    /// closure rather than reaching for a surface this half does not have.
    func copySelection() {
        terminalView.copySelectedTextToPasteboard()
    }

    /// A settings change that can move a glyph or a colour.
    ///
    /// One terminal controller per session, so every session has to be told —
    /// not just the one on screen. The font half matters more here than it did
    /// under the pane grid: ghostty sizes the pty from its own grid, so a font
    /// change is what tells tmux the session got wider.
    func applySettings() {
        _ = terminalController.setTheme(AppSettings.terminalTheme())
        _ = terminalController.setTerminalConfiguration(AppSettings.terminalConfiguration())
        // The chrome is `applyChromeTheme`'s, which every settings change
        // calls next: doing it here as well rebuilt each chat page twice.
        refreshPaneCards()
    }

    func applyChromeTheme() {
        titleBand.applyChromeTheme()
        paneCards.applyChromeTheme()
        chatView.applyChromeTheme()
    }

    private func gridDidResize(_ metrics: TerminalGridMetrics) {
        defer { refreshPaneCards() }
        // Device pixels on the way in — the same unit `PaneGridView` counts in,
        // and the same conversion back to points.
        let scale = max(view.window?.backingScaleFactor ?? 1, 1)
        // Assigned before the early return below, which only guards the
        // overhang constraint: the width has its own reader and a resize that
        // changes the width without changing the height would otherwise leave
        // it stale.
        cellWidth = CGFloat(metrics.cellWidthPixels) / scale
        let height = CGFloat(metrics.cellHeightPixels) / scale
        guard height > 0, height != cellHeight else { return }
        cellHeight = height
        let hidden = Self.hidesStatusRow ? statusRows : 0
        statusOverhang = height * CGFloat(hidden)
        // `overhang` itself is set by `refreshPaneCards`, deferred above, which
        // takes the cards' bottom margin off this.
        // Deliberately not `onStatusChange`: that channel writes the window
        // title and the rail's footer, and this app's title says which window
        // is active. A grid size parked there permanently would be this
        // controller redecorating chrome that is supposed to look identical
        // under both halves.
        TmuxLog.lifecycle(
            "tmux draws \(connection.sessionID) — \(metrics.columns)x\(metrics.rows),"
                + " \(statusRows) status row(s), \(hidden) clipped at \(height)pt"
        )
    }

    // MARK: - Opening a link

    /// Act on a link libghostty matched and the user clicked.
    ///
    /// The matching, the underline and the pointing-hand cursor are all
    /// libghostty's; this is the other end of it, and until it existed the
    /// gesture highlighted a path and then did nothing at all.
    ///
    /// Off the main thread because deciding what the string *is* means asking
    /// the file system, and a path on a network volume that has gone away
    /// blocks for as long as the mount takes to give up.
    private func openLink(_ raw: String) {
        // `lastLinkPress` being nil means the click was not the gesture this app
        // offers — ⇧⌘ reaches libghostty's own link handling whatever the
        // settings say, so without this `link_click = false` would not actually
        // switch anything off.
        guard AppSettings.linkClickEnabled, let press = terminalView.lastLinkPress else { return }
        // The *cell* is what gets carried, not a pane id. Which pane covers a
        // cell is tmux's to answer and it is asked below, because this side's
        // window list lags the screen by a notification and a round trip.
        let cell = cell(at: press)

        guard host.transport.pathsAreLocal else {
            openRemoteLink(raw, cell: cell)
            return
        }

        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            let direct = TerminalLinkTarget.resolve(raw, cwd: nil, existence: Self.existence)
            // A URL or an absolute path is already answerable, so it opens
            // without a round trip to tmux. Only a relative match has to ask
            // which directory it belongs to.
            guard direct == .unsupported else {
                DispatchQueue.main.async { self?.perform(direct, raw: raw) }
                return
            }
            guard let cell else {
                DispatchQueue.main.async { self?.perform(.unsupported, raw: raw) }
                return
            }
            DispatchQueue.main.async {
                // A cell no pane covers — a divider, or a window that changed
                // shape in between — answers nil and the click is dropped,
                // which is the right end for it.
                self?.connection.workingDirectory(atColumn: cell.column, row: cell.row) { cwd in
                    DispatchQueue.global(qos: .userInitiated).async {
                        let target = TerminalLinkTarget.resolve(
                            raw, cwd: cwd, existence: Self.existence
                        )
                        DispatchQueue.main.async { self?.perform(target, raw: raw) }
                    }
                }
            }
        }
    }

    /// The remote shape of the same two-step: URLs and absolute paths first,
    /// a tmux ask only for a relative match — but every existence answer
    /// comes from the pane's machine, in one classification round trip.
    private func openRemoteLink(_ raw: String, cell: (column: Int, row: Int)?) {
        guard let helper = host.helper else {
            connection.showStatusMessage("Attaché: can't reach \(host.displayName) right now")
            return
        }
        RemoteLinkResolver.resolve(raw: raw, cwd: nil, helper: helper) { [weak self] first in
            guard let self else { return }
            guard let first else {
                self.connection.showStatusMessage(
                    "Attaché: can't reach \(self.host.displayName) right now"
                )
                return
            }
            guard first == .unsupported, let cell else {
                self.performRemote(first, raw: raw)
                return
            }
            self.connection.workingDirectory(atColumn: cell.column, row: cell.row) { cwd in
                RemoteLinkResolver.resolve(raw: raw, cwd: cwd, helper: helper) { [weak self] target in
                    guard let self else { return }
                    guard let target else {
                        self.connection.showStatusMessage(
                            "Attaché: can't reach \(self.host.displayName) right now"
                        )
                        return
                    }
                    self.performRemote(target, raw: raw)
                }
            }
        }
    }

    private func performRemote(_ target: TerminalLinkTarget, raw: String) {
        switch target {
        case let .url(url):
            // A URL is machine-independent; the person's browser is here.
            NSWorkspace.shared.open(url)
        case let .directory(path), let .file(path):
            RemoteOpener.open(
                path: path,
                host: host.displayName,
                destination: host.transport.ssh?.destination ?? host.displayName,
                template: host.config?.remoteOpenCommand,
                status: { [weak self] message in self?.connection.showStatusMessage(message) }
            )
        case let .missing(path):
            connection.showStatusMessage("Attaché: no such path on \(host.displayName) — \(path)")
        case .unsupported:
            connection.showStatusMessage("Attaché: not a path this app can open — \(raw)")
        }
    }

    private static func existence(_ path: String) -> TerminalLinkTarget.Existence {
        var isDirectory: ObjCBool = false
        guard FileManager.default.fileExists(atPath: path, isDirectory: &isDirectory) else {
            return .absent
        }
        return isDirectory.boolValue ? .directory : .file
    }

    /// A file reveals rather than opens: what a click means is "show me this",
    /// and opening by extension would start an installer for a `.pkg` and a
    /// disk image for a `.dmg` on a gesture the user meant as navigation.
    private func perform(_ target: TerminalLinkTarget, raw: String) {
        switch target {
        case let .url(url):
            NSWorkspace.shared.open(url)
        case let .directory(path):
            NSWorkspace.shared.open(URL(fileURLWithPath: path))
        case let .file(path):
            NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
        case let .missing(path):
            // Said out loud on purpose. libghostty matches on shape and never
            // asks the disk, so it underlines paths that are not there — and a
            // click that silently does nothing reads as the app being broken.
            connection.showStatusMessage("Attaché: no such path — \(path)")
        case .unsupported:
            connection.showStatusMessage("Attaché: not a path this app can open — \(raw)")
        }
    }

    /// Opens a link clicked inside `ChatPaneView`. Unlike a terminal ⌘-click
    /// (which reveals files in Finder), clicking an explicit Markdown link in
    /// chat opens local files directly in their default macOS application
    /// (e.g. Preview for images, editor for source files, Finder for folders).
    private func openChatLink(_ raw: String) {
        let paneDir = chatView.model?.agent?.path
        let cwd = (paneDir?.isEmpty == false) ? paneDir : nil

        guard host.transport.pathsAreLocal else {
            guard let helper = host.helper else {
                chatView.showNotice("Can't reach \(host.displayName) right now.")
                return
            }
            RemoteLinkResolver.resolve(raw: raw, cwd: cwd, helper: helper) { [weak self] target in
                guard let self else { return }
                guard let target else {
                    self.chatView.showNotice("Can't reach \(self.host.displayName) right now.")
                    return
                }
                switch target {
                case let .url(url):
                    NSWorkspace.shared.open(url)
                case let .directory(path), let .file(path):
                    RemoteOpener.open(
                        path: path,
                        host: self.host.displayName,
                        destination: self.host.transport.ssh?.destination ?? self.host.displayName,
                        template: self.host.config?.remoteOpenCommand,
                        status: { [weak self] message in self?.chatView.showNotice(message) }
                    )
                case let .missing(path):
                    self.chatView.showNotice("No such path on \(self.host.displayName) — \(path)")
                case .unsupported:
                    self.chatView.showNotice("Not a link this app can open — \(raw)")
                }
            }
            return
        }

        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            let target = TerminalLinkTarget.resolve(raw, cwd: cwd, existence: Self.existence)
            DispatchQueue.main.async {
                guard let self else { return }
                switch target {
                case let .url(url):
                    NSWorkspace.shared.open(url)
                case let .directory(path), let .file(path):
                    NSWorkspace.shared.open(URL(fileURLWithPath: path))
                case let .missing(path):
                    self.chatView.showNotice("No such path — \(path)")
                case .unsupported:
                    self.chatView.showNotice("Not a link this app can open — \(raw)")
                }
            }
        }
    }

    /// Which cell of tmux's grid a remembered click landed on.
    ///
    /// libghostty's open-URL callback carries the matched string and no
    /// position at all, so the press has to be remembered by the view and read
    /// back here. Answering in cells rather than in panes is deliberate: the
    /// pane covering a cell is a question only tmux can answer without going
    /// stale, and `TmuxSessionConnection.workingDirectory(atColumn:row:)` asks
    /// it at the moment it matters.
    private func cell(at point: NSPoint) -> (column: Int, row: Int)? {
        guard cellWidth > 0, cellHeight > 0 else { return nil }
        // The view's origin is bottom-left and tmux counts rows from the top.
        let screenRow = Int((terminalView.bounds.height - point.y) / cellHeight)
        // A status line above the window is not part of the window, so it has
        // to come off before the row means anything to `pane_top`. Without
        // this, `status-position top` with two rows reads a click two rows
        // lower than it was — past a horizontal divider and into the pane
        // below, which then answers with its own directory and opens the wrong
        // file rather than nothing at all.
        let row = screenRow - (statusAtTop ? statusRows : 0)
        // Negative means the click was on the status line itself.
        guard row >= 0 else { return nil }
        return (column: Int(point.x / cellWidth), row: row)
    }

    /// libghostty holds its delegate unowned-unsafe, so the conformance lives
    /// on an object this controller owns rather than on the controller itself —
    /// the same arrangement `TmuxPaneSurface` uses and for the same reason.
    private final class DelegateBox: NSObject, TerminalSurfaceGridResizeDelegate,
        TerminalSurfaceOpenURLDelegate
    {
        weak var owner: EmbeddedSessionViewController?
        init(owner: EmbeddedSessionViewController) { self.owner = owner }

        func terminalDidResize(_ size: TerminalGridMetrics) {
            owner?.gridDidResize(size)
        }

        func terminalDidRequestOpenURL(_ url: String, kind _: TerminalOpenURLKind) {
            owner?.openLink(url)
        }
    }
}

// The surface class this file used to declare is gone: `TmuxTerminalView` is
// the one view both content halves use. See the comment on `terminalView`.
